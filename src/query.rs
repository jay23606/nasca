//! Read-only query views over stored workspace state (issue #130).
//!
//! These are the functions behind the agent-facing MCP query tools
//! (`nasca_find_operation`, `nasca_impact`, `nasca_unknowns`, `nasca_evidence`,
//! and `nasca_changes`). Every query except `nasca_changes` reads
//! `.nasca/state.db` only - tasks and their payloads, verified fragment drafts
//! and kept-element evidence, the append-only drops log, probe runs, and the
//! derived completeness report - and never reads source files or writes to the
//! workspace. `nasca_changes` delegates to [`crate::changes::run`], which reads
//! committed git revisions (and, in assembly mode, assembles them in throwaway
//! worktrees) without touching the real workspace.
//!
//! Every result is bounded: list sections are truncated to the requested
//! limit and report the total count plus a `truncated` flag, so an agent always
//! knows what it did not see.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app::{
    App, AppError, FragmentEvidence, RequeuePayload, RouteTaskPayload, SchemaTaskPayload,
    TaskPayload,
};
use crate::completeness::{
    CompletenessReport, CompletenessRow, CompletenessStatus, CompletenessTally, derive_completeness,
};
use crate::core::dependency::Dependency;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment};
use crate::explain::{
    DropExplanation, ElementExplanation, ExplainInputs, ExplainQuery, FindingExplanation,
    TaskSummary, explain,
};
use crate::io::pointer::{flatten_fragment, route_pointer, schema_pointer, unescape_token};
use crate::io::store::{DropRecord, Meta, ProbeRun, Task, TaskKind, TaskStatus, VerifiedFragment};

/// Upper bound accepted for one query section's `limit`.
pub const MAX_QUERY_LIMIT: usize = 200;

/// Everything stored state contributes to one query.
pub struct QueryInputs<'a> {
    /// Every task row, in insertion order.
    pub tasks: &'a [Task],
    /// Every append-only drop row, in insertion order.
    pub drops: &'a [DropRecord],
    /// Every verified fragment row, ordered by task id.
    pub fragments: &'a [VerifiedFragment],
    /// Every probe run, ordered by id.
    pub probe_runs: &'a [ProbeRun],
    /// Derived contract-completeness report.
    pub completeness: &'a CompletenessReport,
    /// Workspace metadata (git pin, adapters).
    pub meta: Option<&'a Meta>,
}

/// Stored rows loaded once for one query.
struct StoredInputs {
    tasks: Vec<Task>,
    drops: Vec<DropRecord>,
    fragments: Vec<VerifiedFragment>,
    probe_runs: Vec<ProbeRun>,
    completeness: CompletenessReport,
    meta: Option<Meta>,
}

impl StoredInputs {
    fn inputs(&self) -> QueryInputs<'_> {
        QueryInputs {
            tasks: &self.tasks,
            drops: &self.drops,
            fragments: &self.fragments,
            probe_runs: &self.probe_runs,
            completeness: &self.completeness,
            meta: self.meta.as_ref(),
        }
    }
}

fn load_inputs(app: &App) -> Result<StoredInputs, AppError> {
    let store = app.store().ok_or_else(|| AppError::WorkspaceNotOpen {
        repo_root: app.repo_root().map(Path::to_path_buf),
    })?;
    let tasks = store.list_tasks(None, None)?;
    let drops = store.list_drops()?;
    let fragments = store.list_verified_fragments()?;
    let probe_runs = store.list_probe_runs()?;
    let meta = store.get_meta()?;
    let completeness = derive_completeness(&tasks, &fragments, &probe_runs, meta.as_ref());
    Ok(StoredInputs {
        tasks,
        drops,
        fragments,
        probe_runs,
        completeness,
        meta,
    })
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn payload_of(task: &Task) -> Option<TaskPayload> {
    task.payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
}

fn route_payload(task: &Task) -> Option<RouteTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Route(payload) => Some(payload),
        _ => None,
    }
}

fn schema_payload(task: &Task) -> Option<SchemaTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Schema(payload) => Some(payload),
        _ => None,
    }
}

fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    match payload_of(task)? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

fn draft_of(row: &VerifiedFragment) -> Option<DraftFragment> {
    serde_json::from_str(&row.fragment_json).ok()
}

fn evidence_of(row: &VerifiedFragment) -> Option<FragmentEvidence> {
    serde_json::from_str(&row.evidence_json).ok()
}

fn citation_of_drop(drop: &DropRecord) -> Option<Citation> {
    serde_json::from_str::<Option<Citation>>(&drop.citation_json)
        .ok()
        .flatten()
}

/// Canonical `(METHOD, path)` of a route task's target key.
fn route_parts(task: &Task) -> Option<(String, String)> {
    let (method, path) = task.target_key.split_once(' ')?;
    if method.is_empty() || path.is_empty() {
        return None;
    }
    Some((method.to_ascii_uppercase(), path.to_owned()))
}

/// First non-empty path segment: the derived service grouping.
fn service_of(path: &str) -> String {
    path.split('/')
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "root".to_owned())
}

/// Nearest static resource segment (last segment that is not a `{param}`):
/// the derived tag when no framework view name is stored.
fn resource_of(path: &str) -> String {
    path.split('/')
        .rev()
        .find(|segment| !segment.is_empty() && !segment.starts_with('{'))
        .map(str::to_owned)
        .unwrap_or_else(|| service_of(path))
}

fn tag_of(path: &str, view_name: Option<&str>) -> String {
    view_name
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| resource_of(path))
}

fn grade_family(grade: &str) -> &'static str {
    match grade {
        "static" => "static",
        "cited" => "cited",
        "inferred" => "inferred",
        other if other.starts_with("observed:") => "observed",
        _ => "unknown",
    }
}

fn verification_state(verified_commit: &str, pin: &str) -> &'static str {
    if verified_commit.is_empty() || pin.is_empty() {
        crate::explain::VERIFICATION_UNKNOWN
    } else if verified_commit == pin {
        crate::explain::VERIFICATION_FRESH
    } else {
        crate::explain::VERIFICATION_STALE
    }
}

fn contains_text(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    needle.is_empty() || haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Whether a stored citation file names `target` exactly or is below it as a
/// directory prefix. Backslashes are treated as `/`.
fn file_matches(file: &str, target: &str) -> bool {
    let file = file.replace('\\', "/");
    let target = target.trim().replace('\\', "/");
    if target.is_empty() {
        return false;
    }
    if file == target {
        return true;
    }
    let prefix = target.trim_end_matches('/');
    file.starts_with(&format!("{prefix}/"))
}

/// Split a trailing `:LINE` off a target (`src/server.rs:12`).
fn split_file_line(target: &str) -> (String, Option<u32>) {
    if let Some((file, line)) = target.rsplit_once(':')
        && let Ok(line) = line.parse::<u32>()
    {
        return (file.to_owned(), Some(line));
    }
    (target.to_owned(), None)
}

fn citation_matches(citation: &Citation, file: &str, line: Option<u32>) -> bool {
    if !file_matches(&citation.file, file) {
        return false;
    }
    match line {
        Some(line) => citation.start_line <= line && line <= citation.end_line,
        None => true,
    }
}

fn span_overlaps(start: u32, end: u32, line: u32) -> bool {
    start <= line && line <= end
}

fn dependency_matches(
    dependency: &Dependency,
    file: &str,
    line: Option<u32>,
    names: &BTreeSet<String>,
) -> bool {
    let file_ok = file_matches(&dependency.file, file);
    let span_ok = match (line, dependency.span()) {
        (Some(line), Some((start, end))) => span_overlaps(start, end, line),
        (Some(_), None) => false,
        (None, _) => true,
    };
    let name_ok = dependency
        .name
        .as_deref()
        .is_some_and(|name| names.iter().any(|target| name_matches(name, target)));
    (file_ok && span_ok) || name_ok
}

fn name_matches(name: &str, target: &str) -> bool {
    name.eq_ignore_ascii_case(target)
        || name
            .to_lowercase()
            .starts_with(&format!("{}.", target.to_lowercase()))
}

/// Schema names a target spelling could denote: `User`, `schema:User`, or
/// `/components/schemas/User`.
fn schema_target_names(target: &str) -> Vec<String> {
    let mut names = vec![target.to_owned()];
    if let Some(name) = target.strip_prefix("schema:") {
        names.push(name.to_owned());
    }
    if let Some(pointer) = target.strip_prefix("/components/schemas/") {
        let token = pointer.split('/').next().unwrap_or(pointer);
        if let Ok(name) = unescape_token(token) {
            names.push(name);
        }
    }
    names.retain(|name| !name.trim().is_empty());
    names.sort();
    names.dedup();
    names
}

fn schema_name_from_pointer(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/components/schemas/")?;
    let token = rest.split('/').next()?;
    unescape_token(token).ok()
}

fn route_key_matches(stored: &str, target: &str) -> bool {
    let Some((method, path)) = target.split_once(' ') else {
        return false;
    };
    if method.is_empty() || path.is_empty() {
        return false;
    }
    stored.eq_ignore_ascii_case(&format!("{} {}", method.to_ascii_uppercase(), path))
}

fn pointer_matches(pointer: &str, prefix: &str) -> bool {
    pointer == prefix || pointer.starts_with(&format!("{prefix}/"))
}

/// Cap one list section at `limit`, returning the retained items and whether
/// anything was dropped.
fn take_bounded<T>(items: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let truncated = items.len() > limit;
    let mut items = items;
    items.truncate(limit);
    (items, truncated)
}

/// Skip `offset` items then cap at `limit`, reporting whether more remain.
fn take_page<T>(items: Vec<T>, offset: usize, limit: usize) -> (Vec<T>, bool) {
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let truncated = total > offset.saturating_add(page.len());
    (page, truncated)
}

// ---------------------------------------------------------------------------
// find_operation
// ---------------------------------------------------------------------------

/// Filters for [`find_operations`]. Every set field must match; `text` is a
/// free-text search over all operation fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindOperationQuery {
    /// Free text matched against method, path, handler, summary, tag, service,
    /// schema refs, and task id.
    pub text: Option<String>,
    /// Exact HTTP method (case-insensitive).
    pub method: Option<String>,
    /// Path substring (case-insensitive).
    pub path: Option<String>,
    /// Glob pattern matched against the path with [`crate::adapters::glob`]
    /// semantics.
    pub pattern: Option<String>,
    /// Handler citation file/snippet, view name, or operation citation text.
    pub handler: Option<String>,
    /// Operation summary or description text.
    pub summary: Option<String>,
    /// Derived tag (stored view name, else the nearest static resource
    /// segment).
    pub tag: Option<String>,
    /// Derived service grouping (first path segment).
    pub service: Option<String>,
    /// Maximum matches returned.
    pub limit: usize,
    /// Matches to skip before the returned page.
    pub offset: usize,
}

/// Evidence counts for one operation task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationEvidence {
    /// Kept elements stored for the task.
    pub kept: usize,
    /// Rejected elements recorded for the task.
    pub dropped: usize,
    /// Kept elements by grade family (`static`, `cited`, `inferred`,
    /// `observed`, `unknown`).
    pub grades: BTreeMap<String, usize>,
    /// Probe runs attributed to the operation's route.
    pub observed_runs: usize,
    /// Fragment verification against the workspace pin (`fresh`, `stale`,
    /// `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
}

/// One operation matching a [`FindOperationQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationMatch {
    /// Canonical task id (`route:GET /api/runs`).
    pub task_id: String,
    /// HTTP method.
    pub method: String,
    /// Route path.
    pub path: String,
    /// Task lifecycle status.
    pub status: String,
    /// Route transport, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Discovery source, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_source: Option<String>,
    /// Derived service grouping.
    pub service: String,
    /// Derived tag.
    pub tag: String,
    /// Verified operation summary, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Verified operation description, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Handler citation `file:line` or stored view name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// Canonical OpenAPI pointer of the operation.
    pub spec_pointer: String,
    /// Component schema names referenced by the operation or its seeds.
    #[serde(default)]
    pub schemas: Vec<String>,
    /// Evidence counts for the operation.
    pub evidence: OperationEvidence,
}

/// Bounded result of [`find_operations`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSearchResult {
    /// Matching operations for this page, sorted by `(path, method, task_id)`.
    pub matches: Vec<OperationMatch>,
    /// Total matches before pagination.
    pub total: usize,
    /// Matches returned.
    pub returned: usize,
    /// Matches skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
}

/// Search stored route tasks and verified route fragments.
pub fn find_operations(
    app: &App,
    query: &FindOperationQuery,
) -> Result<OperationSearchResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(find_operations_in(query, &inputs.inputs()))
}

/// Pure [`find_operations`] over loaded rows.
#[must_use]
pub fn find_operations_in(
    query: &FindOperationQuery,
    inputs: &QueryInputs<'_>,
) -> OperationSearchResult {
    let pin = inputs
        .meta
        .map(|meta| meta.git_commit.as_str())
        .unwrap_or("");
    let mut matches = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let payload = route_payload(task);
        let fragment = inputs.fragments.iter().find(|row| row.task_id == task.id);
        let draft = fragment.and_then(draft_of);
        let route = match &draft {
            Some(DraftFragment::Route(route)) => Some(route.as_ref()),
            _ => None,
        };
        let view_name = payload
            .as_ref()
            .and_then(|payload| payload.view_name.as_deref());
        let service = service_of(&path);
        let tag = tag_of(&path, view_name);
        let summary = route.and_then(|route| route.summary.clone());
        let description = route.and_then(|route| route.description.clone());
        let handler = route
            .map(|route| {
                format!(
                    "{}:{}",
                    route.handler_citation.file, route.handler_citation.start_line
                )
            })
            .or_else(|| view_name.map(str::to_owned));
        let mut schemas: BTreeSet<String> = BTreeSet::new();
        if let Some(route) = route {
            for element in flatten_fragment(&DraftFragment::Route(Box::new(route.clone()))) {
                if let Some(reference) = element.ref_target.as_deref()
                    && let Some(name) = schema_name_from_pointer(reference)
                {
                    schemas.insert(name);
                }
            }
        }
        if let Some(payload) = payload.as_ref() {
            schemas.extend(payload.schema_seeds.iter().cloned());
        }
        let evidence = operation_evidence(
            task,
            &method,
            &path,
            fragment,
            pin,
            inputs.drops,
            inputs.probe_runs,
        );
        let handler_haystack = format!(
            "{} {}",
            view_name.unwrap_or(""),
            route
                .map(|route| format!(
                    "{} {} {}",
                    route.handler_citation.file,
                    route.handler_citation.snippet,
                    route.operation_citation.snippet
                ))
                .unwrap_or_default()
        );
        let summary_haystack = format!(
            "{} {}",
            summary.as_deref().unwrap_or(""),
            description.as_deref().unwrap_or("")
        );
        let text_haystack = format!(
            "{} {} {} {} {} {} {} {} {}",
            method,
            path,
            service,
            tag,
            handler.as_deref().unwrap_or(""),
            handler_haystack,
            summary_haystack,
            schemas.iter().cloned().collect::<Vec<_>>().join(" "),
            task.id
        );

        if let Some(text) = query.text.as_deref()
            && !contains_text(&text_haystack, text)
        {
            continue;
        }
        if let Some(method_filter) = query.method.as_deref()
            && !method.eq_ignore_ascii_case(method_filter.trim())
        {
            continue;
        }
        if let Some(path_filter) = query.path.as_deref()
            && !contains_text(&path, path_filter)
        {
            continue;
        }
        if let Some(pattern) = query.pattern.as_deref()
            && !crate::adapters::glob::glob_pattern_matches(pattern, &path)
        {
            continue;
        }
        if let Some(handler_filter) = query.handler.as_deref()
            && !contains_text(&handler_haystack, handler_filter)
        {
            continue;
        }
        if let Some(summary_filter) = query.summary.as_deref()
            && !contains_text(&summary_haystack, summary_filter)
        {
            continue;
        }
        if let Some(tag_filter) = query.tag.as_deref()
            && !contains_text(&tag, tag_filter)
        {
            continue;
        }
        if let Some(service_filter) = query.service.as_deref()
            && !contains_text(&service, service_filter)
        {
            continue;
        }

        let spec_pointer = if path == crate::io::pointer::STATIC_FALLBACK_PATH
            && route.is_some_and(crate::io::pointer::is_static_fallback_route)
        {
            crate::io::pointer::static_fallback_pointer()
        } else {
            route_pointer(&method, &path)
        };
        matches.push(OperationMatch {
            task_id: task.id.clone(),
            method,
            path,
            status: task.status.as_str().to_owned(),
            transport: task.transport.clone(),
            discovery_source: task.discovery_source.clone(),
            service,
            tag,
            summary,
            description,
            handler,
            spec_pointer,
            schemas: schemas.into_iter().collect(),
            evidence,
        });
    }
    matches.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = matches.len();
    let offset = query.offset.min(total);
    let page: Vec<OperationMatch> = matches.into_iter().skip(offset).collect();
    let (matches, truncated) = take_bounded(page, query.limit.max(1));
    OperationSearchResult {
        returned: matches.len(),
        matches,
        total,
        offset,
        truncated,
    }
}

#[allow(clippy::too_many_arguments)]
fn operation_evidence(
    task: &Task,
    method: &str,
    path: &str,
    fragment: Option<&VerifiedFragment>,
    pin: &str,
    drops: &[DropRecord],
    probe_runs: &[ProbeRun],
) -> OperationEvidence {
    let mut evidence = OperationEvidence {
        dropped: drops
            .iter()
            .filter(|drop| {
                drop.task_id == task.id && drop.drop_reason != crate::app::REASON_REMOVED_SINCE
            })
            .count(),
        ..OperationEvidence::default()
    };
    if let Some(row) = fragment {
        evidence.verification = Some(verification_state(&row.verified_commit, pin).to_owned());
        if let Some(stored) = evidence_of(row) {
            for kept in &stored.kept {
                evidence.kept += 1;
                *evidence
                    .grades
                    .entry(grade_family(&kept.evidence).to_owned())
                    .or_default() += 1;
            }
        }
    }
    evidence.observed_runs =
        crate::explain::matching_probe_runs(probe_runs, &[(method.to_owned(), path.to_owned())])
            .len();
    evidence
}

// ---------------------------------------------------------------------------
// impact
// ---------------------------------------------------------------------------

/// One impact query: a pointer, task id, schema name, route key, or file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImpactQuery {
    /// Target spelling.
    pub target: String,
    /// Optional line narrowing a file target.
    pub line: Option<u32>,
    /// Maximum items per result section.
    pub limit: usize,
    /// Items to skip in every result section before the returned page.
    pub offset: usize,
}

/// One task matched by an [`ImpactQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactTaskRef {
    /// Canonical task id.
    pub task_id: String,
    /// Task kind (`schema`, `route`, `requeue`).
    pub kind: String,
    /// Lifecycle status.
    pub status: String,
    /// Canonical target key.
    pub target_key: String,
}

/// One route depending on an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRoute {
    /// Route task id.
    pub task_id: String,
    /// `METHOD /path`.
    pub operation: String,
    /// Task lifecycle status.
    pub status: String,
    /// Why the route is a dependent, sorted and de-duplicated.
    pub reasons: Vec<String>,
    /// Kept elements stored for the route.
    pub kept: usize,
    /// Probe runs attributed to the route.
    pub observed_runs: usize,
}

/// One declared dependency matching an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactDependency {
    /// Owning task id.
    pub task_id: String,
    /// Pointer of the element carrying the dependency.
    pub pointer: String,
    /// The recorded dependency.
    pub dependency: Dependency,
}

/// One stored fragment element citing the queried file/line/pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCitation {
    /// Owning task id.
    pub task_id: String,
    /// Element pointer, when the citation belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Where the citation was found: `fragment`, `handler`, `kept`, or `drop`.
    pub source: String,
    /// Evidence grade for kept elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    /// Drop reason for rejected elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_reason: Option<String>,
    /// The stored citation.
    pub citation: Citation,
}

/// One requeue task affecting an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRequeue {
    /// Requeue task id.
    pub task_id: String,
    /// Lifecycle status.
    pub status: String,
    /// Stable requeue reason.
    pub reason: String,
    /// Canonical fragment task this requeue answers, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_task_id: Option<String>,
    /// Affected element pointer, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Affected element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Vimanam hygiene finding code, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Why a dependency went stale, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
}

/// Total counts for each [`ImpactResult`] section before truncation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCounts {
    /// Matched tasks.
    pub matched_tasks: usize,
    /// Dependent routes.
    pub dependent_routes: usize,
    /// Matching dependency edges.
    pub dependency_edges: usize,
    /// Matching citations.
    pub citing_fragments: usize,
    /// Matching requeues.
    pub requeues: usize,
    /// Matching completeness unknowns.
    pub completeness_unknowns: usize,
}

/// Bounded result of [`impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Whether anything in stored state matched the target.
    pub resolved: bool,
    /// Matched tasks.
    pub matched_tasks: Vec<ImpactTaskRef>,
    /// Routes depending on the target.
    pub dependent_routes: Vec<ImpactRoute>,
    /// Declared dependencies matching the target.
    pub dependency_edges: Vec<ImpactDependency>,
    /// Stored citations matching the target file/line/pointer.
    pub citing_fragments: Vec<ImpactCitation>,
    /// Requeue tasks affecting the target.
    pub requeues: Vec<ImpactRequeue>,
    /// Completeness rows classified `unknown` for the target.
    pub completeness_unknowns: Vec<CompletenessRow>,
    /// Section totals before truncation.
    pub counts: ImpactCounts,
    /// Whether any section was truncated.
    pub truncated: bool,
    /// Resolution notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Find what depends on a pointer, task, schema, route key, or file.
pub fn impact(app: &App, query: &ImpactQuery) -> Result<ImpactResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(impact_in(query, &inputs.inputs()))
}

/// Pure [`impact`] over loaded rows.
#[must_use]
pub fn impact_in(query: &ImpactQuery, inputs: &QueryInputs<'_>) -> ImpactResult {
    let target = query.target.trim();
    let limit = query.limit.max(1);
    let (file_target, file_line) = split_file_line(target);
    let line = query.line.or(file_line);

    let mut matched_task_ids: BTreeSet<String> = BTreeSet::new();
    let mut schema_names: BTreeSet<String> = BTreeSet::new();
    let mut route_keys: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let pointers: BTreeSet<String> = if target.starts_with('/') {
        BTreeSet::from([target.to_owned()])
    } else {
        BTreeSet::new()
    };

    // Exact task id.
    for task in inputs.tasks {
        if task.id == target {
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Schema name / schema pointer / `schema:` task spelling.
    let schema_candidates = schema_target_names(target);
    for task in inputs.tasks {
        if task.kind == TaskKind::Schema
            && schema_candidates
                .iter()
                .any(|name| task.target_key.eq_ignore_ascii_case(name))
        {
            schema_names.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    for pointer in &pointers {
        if let Some(name) = schema_name_from_pointer(pointer) {
            schema_names.insert(name);
        }
    }
    // A schema pointer denotes the same schema by name for dependency
    // matching as a bare schema name does.
    names.extend(schema_names.iter().cloned());
    // Route key.
    for task in inputs.tasks {
        if task.kind == TaskKind::Route && route_key_matches(&task.target_key, target) {
            route_keys.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Declared dependency names and stored schema names.
    for fragment in inputs.fragments {
        if let Some(stored) = evidence_of(fragment) {
            for kept in &stored.kept {
                for dependency in &kept.depends_on {
                    if let Some(name) = dependency.name.as_deref()
                        && name_matches(name, target)
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
        if let Some(DraftFragment::Schema(schema)) = draft_of(fragment)
            && name_matches(&schema.name, target)
        {
            names.insert(schema.name.clone());
            schema_names.insert(schema.name.clone());
        }
    }

    // Pointer resolution: a canonical-pointer target matches stored element
    // pointers from fragment drafts, kept evidence, and drops. Matching an
    // element marks its owning task, so a route pointer selects that route and
    // a schema pointer selects that schema.
    if !pointers.is_empty() {
        for fragment in inputs.fragments {
            if let Some(draft) = draft_of(fragment)
                && flatten_fragment(&draft).iter().any(|element| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&element.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
            if let Some(stored) = evidence_of(fragment)
                && stored.kept.iter().any(|kept| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&kept.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
        }
        for drop in inputs.drops {
            if pointers
                .iter()
                .any(|prefix| pointer_matches(&drop.pointer, prefix))
            {
                matched_task_ids.insert(drop.task_id.clone());
            }
        }
    }

    // Matched task rows (including requeues whose canonical owner matched).
    for task in inputs.tasks {
        let matched = matched_task_ids.contains(&task.id)
            || (task.kind == TaskKind::Schema && schema_names.contains(&task.target_key))
            || (task.kind == TaskKind::Route && route_keys.contains(&task.target_key));
        if matched {
            matched_task_ids.insert(task.id.clone());
        }
    }
    let requeue_dependents: Vec<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue)
        .filter(|task| {
            requeue_payload(task)
                .and_then(|payload| payload.canonical_task_id)
                .is_some_and(|canonical| matched_task_ids.contains(&canonical))
        })
        .map(|task| task.id.clone())
        .collect();
    matched_task_ids.extend(requeue_dependents);

    let mut matched_tasks: Vec<ImpactTaskRef> = inputs
        .tasks
        .iter()
        .filter(|task| matched_task_ids.contains(&task.id))
        .map(|task| ImpactTaskRef {
            task_id: task.id.clone(),
            kind: task.kind.as_str().to_owned(),
            status: task.status.as_str().to_owned(),
            target_key: task.target_key.clone(),
        })
        .collect();
    matched_tasks.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    // Every route's schemas and citations, plus dependency edges.
    let mut dependent_routes: Vec<ImpactRoute> = Vec::new();
    let mut dependency_edges: Vec<ImpactDependency> = Vec::new();
    let mut citing_fragments: Vec<ImpactCitation> = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let payload = route_payload(task);
        let fragment = inputs.fragments.iter().find(|row| row.task_id == task.id);
        let draft = fragment.and_then(draft_of);
        let route = match &draft {
            Some(DraftFragment::Route(route)) => Some(route.as_ref()),
            _ => None,
        };
        let mut reasons: BTreeSet<String> = BTreeSet::new();
        if matched_task_ids.contains(&task.id) || route_keys.contains(&task.target_key) {
            reasons.insert("target".to_owned());
        }
        if let Some(route) = route {
            for element in flatten_fragment(&DraftFragment::Route(Box::new(route.clone()))) {
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&element.pointer, prefix));
                if pointer_hit {
                    reasons.insert("target".to_owned());
                }
                if let Some(reference) = element.ref_target.as_deref()
                    && let Some(name) = schema_name_from_pointer(reference)
                    && schema_names.contains(&name)
                {
                    reasons.insert(format!("schema {name}"));
                }
                if let Some(citation) = element.citation.as_ref() {
                    let citation_hit = citation_matches(citation, &file_target, line);
                    if citation_hit {
                        reasons.insert("cites target".to_owned());
                    }
                    if citation_hit || pointer_hit {
                        citing_fragments.push(ImpactCitation {
                            task_id: task.id.clone(),
                            pointer: Some(element.pointer.clone()),
                            element_kind: element.kind.map(|kind| kind.as_str().to_owned()),
                            source: "fragment".to_owned(),
                            grade: None,
                            drop_reason: None,
                            citation: citation.clone(),
                        });
                    }
                }
            }
            if citation_matches(&route.handler_citation, &file_target, line) {
                reasons.insert("cites target".to_owned());
                citing_fragments.push(ImpactCitation {
                    task_id: task.id.clone(),
                    pointer: None,
                    element_kind: Some("handler".to_owned()),
                    source: "handler".to_owned(),
                    grade: None,
                    drop_reason: None,
                    citation: route.handler_citation.clone(),
                });
            }
        }
        if let Some(payload) = payload.as_ref() {
            for seed in &payload.schema_seeds {
                if schema_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(seed))
                {
                    reasons.insert(format!("handler seed {seed}"));
                }
            }
        }
        let mut kept_count = 0usize;
        if let Some(row) = fragment
            && let Some(stored) = evidence_of(row)
        {
            for kept in &stored.kept {
                kept_count += 1;
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&kept.pointer, prefix));
                for dependency in &kept.depends_on {
                    if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                        reasons.insert(format!("dependency {}", dependency.kind.as_str()));
                    }
                }
            }
        }
        let observed_runs =
            crate::explain::matching_probe_runs(inputs.probe_runs, &[(method, path.clone())]).len();
        if !reasons.is_empty() {
            dependent_routes.push(ImpactRoute {
                task_id: task.id.clone(),
                operation: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reasons: reasons.into_iter().collect(),
                kept: kept_count,
                observed_runs,
            });
        }
    }
    dependent_routes.sort_by(|left, right| left.operation.cmp(&right.operation));
    // Kept evidence and declared dependencies from every fragment kind, so a
    // schema's own citation and dependencies are included, not only routes'.
    for task in inputs.tasks {
        let Some(row) = inputs.fragments.iter().find(|row| row.task_id == task.id) else {
            continue;
        };
        let Some(stored) = evidence_of(row) else {
            continue;
        };
        for kept in &stored.kept {
            let pointer_hit = pointers
                .iter()
                .any(|prefix| pointer_matches(&kept.pointer, prefix));
            if let Some(citation) = kept.citation.as_ref() {
                let citation_hit = citation_matches(citation, &file_target, line);
                if citation_hit || pointer_hit {
                    citing_fragments.push(ImpactCitation {
                        task_id: task.id.clone(),
                        pointer: Some(kept.pointer.clone()),
                        element_kind: Some(kept.element_kind.clone()),
                        source: "kept".to_owned(),
                        grade: Some(kept.evidence.clone()),
                        drop_reason: None,
                        citation: citation.clone(),
                    });
                }
            }
            for dependency in &kept.depends_on {
                if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                    dependency_edges.push(ImpactDependency {
                        task_id: task.id.clone(),
                        pointer: kept.pointer.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
        }
    }
    dependency_edges.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.dependency.cmp(&right.dependency))
    });
    dependency_edges.dedup();
    for drop in inputs.drops {
        let pointer_hit = pointers
            .iter()
            .any(|prefix| pointer_matches(&drop.pointer, prefix));
        if let Some(citation) = citation_of_drop(drop)
            && (citation_matches(&citation, &file_target, line) || pointer_hit)
        {
            citing_fragments.push(ImpactCitation {
                task_id: drop.task_id.clone(),
                pointer: Some(drop.pointer.clone()),
                element_kind: Some(drop.element_kind.clone()),
                source: "drop".to_owned(),
                grade: None,
                drop_reason: Some(drop.drop_reason.clone()),
                citation,
            });
        }
    }
    citing_fragments.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.citation.file.cmp(&right.citation.file))
            .then_with(|| left.citation.start_line.cmp(&right.citation.start_line))
    });
    citing_fragments.dedup();

    let dependent_route_ids: BTreeSet<String> = dependent_routes
        .iter()
        .map(|route| route.task_id.clone())
        .collect();
    let mut requeues: Vec<ImpactRequeue> = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Requeue {
            continue;
        }
        let Some(payload) = requeue_payload(task) else {
            continue;
        };
        let canonical_matches = payload
            .canonical_task_id
            .as_deref()
            .is_some_and(|canonical| {
                matched_task_ids.contains(canonical) || dependent_route_ids.contains(canonical)
            });
        let pointer_match = payload.pointer.as_deref().is_some_and(|pointer| {
            pointers
                .iter()
                .any(|prefix| pointer_matches(pointer, prefix))
        });
        let target_matches =
            schema_names.contains(&payload.target_key) || route_keys.contains(&payload.target_key);
        let self_match = task.id == target;
        if canonical_matches || pointer_match || target_matches || self_match {
            requeues.push(ImpactRequeue {
                task_id: task.id.clone(),
                status: task.status.as_str().to_owned(),
                reason: payload.reason,
                canonical_task_id: payload.canonical_task_id,
                pointer: payload.pointer,
                element_kind: payload.element_kind,
                hygiene_finding: payload.hygiene_finding,
                dependency_reason: payload.dependency_reason,
            });
        }
    }
    requeues.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    let mut completeness_unknowns: Vec<CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| row.status == CompletenessStatus::Unknown)
        .filter(|row| {
            matched_task_ids.contains(&row.subject)
                || dependent_route_ids.contains(&row.subject)
                || schema_names
                    .iter()
                    .any(|name| row.subject == format!("schema:{name}"))
                || row.pointer.as_deref().is_some_and(|pointer| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(pointer, prefix))
                })
        })
        .cloned()
        .collect();
    completeness_unknowns.sort_by(|left, right| {
        left.subject
            .cmp(&right.subject)
            .then_with(|| left.capability.cmp(&right.capability))
    });

    let counts = ImpactCounts {
        matched_tasks: matched_tasks.len(),
        dependent_routes: dependent_routes.len(),
        dependency_edges: dependency_edges.len(),
        citing_fragments: citing_fragments.len(),
        requeues: requeues.len(),
        completeness_unknowns: completeness_unknowns.len(),
    };
    let resolved = counts.matched_tasks > 0
        || counts.dependent_routes > 0
        || counts.dependency_edges > 0
        || counts.citing_fragments > 0
        || counts.requeues > 0
        || counts.completeness_unknowns > 0;

    let mut notes = Vec::new();
    if !schema_names.is_empty() {
        notes.push(format!(
            "matched schema(s): {}",
            schema_names.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !route_keys.is_empty() {
        notes.push(format!(
            "matched route(s): {}",
            route_keys.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !pointers.is_empty() {
        notes.push(format!(
            "matched pointer prefix(es): {}",
            pointers.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(line) = line {
        notes.push(format!("restricted to line {line} of matching citations"));
    }
    if !resolved {
        notes.push(format!(
            "no stored task, schema, route, pointer, dependency, or citation matched {target:?}"
        ));
    }

    let offset = query.offset;
    let (matched_tasks, a) = take_page(matched_tasks, offset, limit);
    let (dependent_routes, b) = take_page(dependent_routes, offset, limit);
    let (dependency_edges, c) = take_page(dependency_edges, offset, limit);
    let (citing_fragments, d) = take_page(citing_fragments, offset, limit);
    let (requeues, e) = take_page(requeues, offset, limit);
    let (completeness_unknowns, f) = take_page(completeness_unknowns, offset, limit);

    ImpactResult {
        target: target.to_owned(),
        resolved,
        matched_tasks,
        dependent_routes,
        dependency_edges,
        citing_fragments,
        requeues,
        completeness_unknowns,
        counts,
        truncated: a || b || c || d || e || f,
        notes,
    }
}

// ---------------------------------------------------------------------------
// unknowns
// ---------------------------------------------------------------------------

/// Filters for [`unknowns`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnknownsQuery {
    /// Exact capability name (case-insensitive), for example `security`.
    pub capability: Option<String>,
    /// Subject substring (case-insensitive), for example `route:GET`.
    pub subject: Option<String>,
    /// Maximum rows returned.
    pub limit: usize,
    /// Rows to skip before the returned page.
    pub offset: usize,
}

/// Unknown completeness rows grouped by capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownGroup {
    /// Capability name.
    pub capability: String,
    /// Unknown rows in the group.
    pub count: usize,
    /// Rows per reason.
    pub by_reason: BTreeMap<String, usize>,
}

/// One parked (excluded) schema task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedSchema {
    /// Schema task id.
    pub task_id: String,
    /// Schema name.
    pub schema: String,
    /// Lifecycle status (`excluded` today).
    pub status: String,
    /// Recorded parking/exclusion reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Canonical schema pointer.
    pub pointer: String,
}

/// One unresolved route exclusion (for example a dynamic mount).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedMount {
    /// Exclusion task id (`exclude:...`).
    pub task_id: String,
    /// Route target key.
    pub target_key: String,
    /// Lifecycle status.
    pub status: String,
    /// Stable exclusion reason.
    pub reason: String,
}

/// Bounded result of [`unknowns`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownsResult {
    /// Unknown completeness rows for this page, grouped by capability order.
    pub rows: Vec<CompletenessRow>,
    /// Unknown rows grouped by capability (over every filtered row).
    pub groups: Vec<UnknownGroup>,
    /// Total filtered unknown rows.
    pub total_rows: usize,
    /// Rows returned.
    pub returned_rows: usize,
    /// Rows skipped.
    pub offset: usize,
    /// Whether rows were truncated.
    pub truncated: bool,
    /// Overall completeness tally (all statuses).
    pub totals: CompletenessTally,
    /// Parked schema tasks (bounded).
    pub parked_schemas: Vec<ParkedSchema>,
    /// Total parked schema tasks.
    pub parked_schemas_total: usize,
    /// Unresolved route exclusions (bounded).
    pub unresolved_mounts: Vec<UnresolvedMount>,
    /// Total unresolved route exclusions.
    pub unresolved_mounts_total: usize,
    /// Route task ids whose handler schema seeds could not be analyzed
    /// (bounded).
    pub seed_unknown_routes: Vec<String>,
    /// Total seed-unknown route tasks.
    pub seed_unknown_routes_total: usize,
}

/// List what stored state still cannot determine.
pub fn unknowns(app: &App, query: &UnknownsQuery) -> Result<UnknownsResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(unknowns_in(query, &inputs.inputs()))
}

/// Pure [`unknowns`] over loaded rows.
#[must_use]
pub fn unknowns_in(query: &UnknownsQuery, inputs: &QueryInputs<'_>) -> UnknownsResult {
    let limit = query.limit.max(1);
    let mut rows: Vec<CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| row.status == CompletenessStatus::Unknown)
        .filter(|row| {
            query
                .capability
                .as_deref()
                .map(|capability| row.capability.eq_ignore_ascii_case(capability.trim()))
                .unwrap_or(true)
        })
        .filter(|row| {
            query
                .subject
                .as_deref()
                .map(|subject| contains_text(&row.subject, subject))
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    rows.sort_by(|left, right| {
        left.capability
            .cmp(&right.capability)
            .then_with(|| left.subject.cmp(&right.subject))
            .then_with(|| left.reason.cmp(&right.reason))
    });

    let mut group_map: BTreeMap<String, UnknownGroup> = BTreeMap::new();
    for row in &rows {
        let group = group_map
            .entry(row.capability.clone())
            .or_insert_with(|| UnknownGroup {
                capability: row.capability.clone(),
                count: 0,
                by_reason: BTreeMap::new(),
            });
        group.count += 1;
        if let Some(reason) = row.reason.as_deref() {
            *group.by_reason.entry(reason.to_owned()).or_default() += 1;
        }
    }
    let groups: Vec<UnknownGroup> = group_map.into_values().collect();

    let total_rows = rows.len();
    let offset = query.offset.min(total_rows);
    let page: Vec<CompletenessRow> = rows.into_iter().skip(offset).collect();
    let (rows, truncated) = take_bounded(page, limit);
    let rows_len = rows.len();

    let mut parked_schemas: Vec<ParkedSchema> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Schema && task.status == TaskStatus::Excluded)
        .map(|task| {
            let payload = schema_payload(task);
            ParkedSchema {
                task_id: task.id.clone(),
                schema: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reason: payload
                    .as_ref()
                    .and_then(|payload| payload.excluded_reason.clone()),
                pointer: schema_pointer(&task.target_key),
            }
        })
        .collect();
    parked_schemas.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    let parked_schemas_total = parked_schemas.len();
    let (parked_schemas, parked_truncated) = take_bounded(parked_schemas, limit);

    let mut unresolved_mounts: Vec<UnresolvedMount> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue && task.id.starts_with("exclude:"))
        .filter_map(|task| {
            let reason = requeue_payload(task)?.reason;
            let unresolved = reason.contains("mount") || reason.contains("unresolved");
            unresolved.then(|| UnresolvedMount {
                task_id: task.id.clone(),
                target_key: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reason,
            })
        })
        .collect();
    unresolved_mounts.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    let unresolved_mounts_total = unresolved_mounts.len();
    let (unresolved_mounts, mounts_truncated) = take_bounded(unresolved_mounts, limit);

    let mut seed_unknown_routes: Vec<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Route)
        .filter(|task| {
            route_payload(task).and_then(|payload| payload.schema_seed_unknown) == Some(true)
        })
        .map(|task| task.id.clone())
        .collect();
    seed_unknown_routes.sort();
    let seed_unknown_routes_total = seed_unknown_routes.len();
    let (seed_unknown_routes, seeds_truncated) = take_bounded(seed_unknown_routes, limit);

    UnknownsResult {
        rows,
        groups,
        total_rows,
        returned_rows: rows_len,
        offset,
        truncated: truncated || parked_truncated || mounts_truncated || seeds_truncated,
        totals: inputs.completeness.totals.clone(),
        parked_schemas,
        parked_schemas_total,
        unresolved_mounts,
        unresolved_mounts_total,
        seed_unknown_routes,
        seed_unknown_routes_total,
    }
}

// ---------------------------------------------------------------------------
// evidence
// ---------------------------------------------------------------------------

/// One evidence query for a pointer, task, schema, route key, or drop target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvidenceQuery {
    /// Target spelling accepted by [`crate::explain`].
    pub target: String,
    /// Optional element-kind filter.
    pub element_kind: Option<ElementKind>,
    /// Maximum items returned per section.
    pub limit: usize,
    /// Items to skip in every section before the returned page.
    pub offset: usize,
}

/// Bounded result of [`evidence`]: the explain answer restricted to the
/// evidence, drops, and findings sections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Whether any stored row matched the target.
    pub resolved: bool,
    /// Owning task summary, when a task matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskSummary>,
    /// Kept evidence entries with grade, citation, stage, and observed runs.
    pub evidence: Vec<ElementExplanation>,
    /// Rejected elements.
    pub drops: Vec<DropExplanation>,
    /// Semantic/type findings.
    pub findings: Vec<FindingExplanation>,
    /// First matching completeness row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completeness: Option<CompletenessRow>,
    /// Total evidence entries before truncation.
    pub total_evidence: usize,
    /// Total drops before truncation.
    pub total_drops: usize,
    /// Total findings before truncation.
    pub total_findings: usize,
    /// Whether any section was truncated.
    pub truncated: bool,
    /// Resolution, staleness, and next-step notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Read stored evidence for one pointer, task, schema, route, or drop.
pub fn evidence(app: &App, query: &EvidenceQuery) -> Result<EvidenceResult, AppError> {
    let inputs = load_inputs(app)?;
    let stored = inputs.inputs();
    let mut explain_query = ExplainQuery::new(query.target.clone());
    if let Some(kind) = query.element_kind {
        explain_query = explain_query.with_element_kind(kind);
    }
    let explanation = explain(
        &explain_query,
        &ExplainInputs {
            tasks: stored.tasks,
            drops: stored.drops,
            fragments: stored.fragments,
            probe_runs: stored.probe_runs,
            completeness: stored.completeness,
            meta: stored.meta,
        },
    );
    let limit = query.limit.max(1);
    let total_evidence = explanation.evidence.len();
    let total_drops = explanation.drops.len();
    let total_findings = explanation.findings.len();
    let (evidence, a) = take_page(explanation.evidence, query.offset, limit);
    let (drops, b) = take_page(explanation.drops, query.offset, limit);
    let (findings, c) = take_page(explanation.findings, query.offset, limit);
    Ok(EvidenceResult {
        target: explanation.target,
        resolved: explanation.resolved,
        task: explanation.task,
        evidence,
        drops,
        findings,
        completeness: explanation.completeness,
        total_evidence,
        total_drops,
        total_findings,
        truncated: a || b || c,
        notes: explanation.notes,
    })
}

// ---------------------------------------------------------------------------
// changes
// ---------------------------------------------------------------------------

/// Bounded summary of a [`crate::changes::ChangeReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangesQueryResult {
    /// Full report metadata, with `changes` paged to the requested window.
    pub report: crate::changes::ChangeReport,
    /// Total classified changes before paging.
    pub total_changes: usize,
    /// Changes skipped before this page.
    pub offset: usize,
    /// Changes returned in `report.changes`.
    pub returned_changes: usize,
    /// Whether more changes follow this page.
    pub truncated: bool,
}

impl ChangesQueryResult {
    /// Page `report.changes` to `[offset, offset + limit)`, leaving the
    /// summary counts (which describe the full report) intact and recording
    /// the paging.
    #[must_use]
    pub fn new(mut report: crate::changes::ChangeReport, offset: usize, limit: usize) -> Self {
        let total_changes = report.changes.len();
        let limit = limit.max(1);
        let page: Vec<crate::changes::Change> = report
            .changes
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        let returned_changes = page.len();
        report.changes = page;
        Self {
            report,
            total_changes,
            offset,
            returned_changes,
            truncated: total_changes > offset.saturating_add(returned_changes),
        }
    }
}
