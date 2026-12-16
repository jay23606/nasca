//! Shared service layer backing both the CLI and the stdio MCP server.
//!
//! See `docs/implementation.md`, sections 2 and 7.
//!
//! # Task payloads
//!
//! Discovery enqueues Phase 1.5 schema tasks before Phase 2 route tasks. The
//! `tasks` table preserves insertion order (`rowid`) and `Store::claim_batch`
//! orders by `rowid`; writing schema tasks first means an unfiltered claim
//! sees schema tasks before route tasks, and `next` can additionally claim
//! with `Some(TaskKind::Schema)` before falling back to
//! `Some(TaskKind::Route)` for strict kind priority.
//!
//! Each task's `payload_json` is a typed [`TaskPayload`] carrying
//! self-contained source spans (file, line range, snippet), handler/route
//! citation context, nearby struct/schema spans, and the verified `$ref`
//! schema index. [`build_claim_payload`] turns a claimed [`Task`] into the
//! uniform [`ClaimPayload`] returned by `next`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::fragment::{Citation, DraftFragment, FragmentError, SourceKind};
use crate::io::store::{Store, StoreError, Task, TaskKind, VerifiedFragment};

impl Serialize for TaskKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TaskKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl From<crate::io::citation_reader::Citation> for Citation {
    fn from(citation: crate::io::citation_reader::Citation) -> Self {
        Self {
            file: citation.file,
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: citation.snippet,
        }
    }
}

impl From<Citation> for crate::io::citation_reader::Citation {
    fn from(citation: Citation) -> Self {
        Self {
            file: citation.file,
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: citation.snippet,
        }
    }
}

/// Self-contained source excerpt carried in task and claim payloads.
///
/// Same JSON shape as a `DraftFragment` [`Citation`]: `file`, `start_line`,
/// `end_line`, `snippet`.
pub type SourceSpan = Citation;

/// Task kinds in `next` claim-priority order: schema tasks before route tasks.
pub const CLAIM_PRIORITY_KINDS: [TaskKind; 2] = [TaskKind::Schema, TaskKind::Route];

/// Error returned by payload construction and claim-payload assembly.
#[derive(Debug)]
pub enum PayloadError {
    /// State store error while enqueuing tasks.
    Store(StoreError),
    /// JSON serialization/deserialization error.
    Json(serde_json::Error),
    /// Contract validation error in a task input.
    Fragment(FragmentError),
    /// A schema/route task has no `payload_json`.
    MissingPayload {
        /// Task id whose payload is missing.
        task_id: String,
    },
    /// A task's payload variant disagrees with the task's `kind` column.
    PayloadKindMismatch {
        /// Task id.
        task_id: String,
        /// Kind recorded on the task row.
        expected: TaskKind,
        /// Kind recorded inside the payload.
        found: TaskKind,
    },
    /// A stored `transport` string is not a known transport.
    InvalidTransport {
        /// The rejected spelling.
        value: String,
    },
    /// A stored `discovery_source` string is not a known discovery source.
    InvalidDiscoverySource {
        /// The rejected spelling.
        value: String,
    },
    /// A stored payload disagrees with the task row.
    InvalidPayload {
        /// Task id.
        task_id: String,
        /// Human-readable reason.
        reason: String,
    },
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "store error: {err}"),
            Self::Json(err) => write!(f, "payload JSON error: {err}"),
            Self::Fragment(err) => write!(f, "fragment error: {err}"),
            Self::MissingPayload { task_id } => {
                write!(f, "task {task_id:?} has no payload_json")
            }
            Self::PayloadKindMismatch {
                task_id,
                expected,
                found,
            } => write!(
                f,
                "task {task_id:?} is kind {expected} but payload is kind {found}"
            ),
            Self::InvalidTransport { value } => write!(f, "invalid transport {value:?}"),
            Self::InvalidDiscoverySource { value } => {
                write!(f, "invalid discovery_source {value:?}")
            }
            Self::InvalidPayload { task_id, reason } => {
                write!(f, "invalid payload for task {task_id:?}: {reason}")
            }
        }
    }
}

impl std::error::Error for PayloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Fragment(err) => Some(err),
            Self::MissingPayload { .. }
            | Self::PayloadKindMismatch { .. }
            | Self::InvalidTransport { .. }
            | Self::InvalidDiscoverySource { .. }
            | Self::InvalidPayload { .. } => None,
        }
    }
}

impl From<StoreError> for PayloadError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<serde_json::Error> for PayloadError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<FragmentError> for PayloadError {
    fn from(err: FragmentError) -> Self {
        Self::Fragment(err)
    }
}

/// One verified component schema available for `$ref` resolution in `next`
/// payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaIndexEntry {
    /// Component schema name (e.g. `RunSummary`).
    pub name: String,
    /// Verified schema task id, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Declaration citation/span of the schema, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<SourceSpan>,
    /// Source kind of the verified schema fragment, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SourceKind>,
}

impl SchemaIndexEntry {
    /// Build a minimal index entry for `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            task_id: None,
            citation: None,
            source_kind: None,
        }
    }

    /// Attach the verified schema task id.
    #[must_use]
    pub fn with_task_id(mut self, task_id: impl Into<String>) -> Self {
        self.task_id = Some(task_id.into());
        self
    }

    /// Attach the schema declaration citation/span.
    #[must_use]
    pub fn with_citation(mut self, citation: SourceSpan) -> Self {
        self.citation = Some(citation);
        self
    }

    /// Attach the verified schema source kind.
    #[must_use]
    pub fn with_source_kind(mut self, source_kind: SourceKind) -> Self {
        self.source_kind = Some(source_kind);
        self
    }
}

/// Discovery input for one Phase 1.5 schema task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaTaskInput {
    /// Component schema name.
    pub name: String,
    /// Whether the adapter derived the schema deterministically or an LLM
    /// drafted it.
    pub source_kind: SourceKind,
    /// Where the schema was discovered.
    pub discovery_source: DiscoverySource,
    /// Declaration source span.
    pub declaration_span: SourceSpan,
    /// Property source spans keyed by property name.
    pub property_spans: BTreeMap<String, SourceSpan>,
}

impl SchemaTaskInput {
    /// Construct a schema task input with no property spans yet.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        source_kind: SourceKind,
        declaration_span: SourceSpan,
    ) -> Self {
        Self {
            name: name.into(),
            source_kind,
            discovery_source: DiscoverySource::AdapterStatic,
            declaration_span,
            property_spans: BTreeMap::new(),
        }
    }

    /// Override the discovery source.
    #[must_use]
    pub fn with_discovery_source(mut self, discovery_source: DiscoverySource) -> Self {
        self.discovery_source = discovery_source;
        self
    }

    /// Attach one property source span.
    #[must_use]
    pub fn with_property_span(mut self, name: impl Into<String>, span: SourceSpan) -> Self {
        self.property_spans.insert(name.into(), span);
        self
    }
}

/// Discovery input for one Phase 2 route task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTaskInput {
    /// HTTP method.
    pub method: Method,
    /// Canonical route path.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Where the route was discovered.
    pub discovery_source: DiscoverySource,
    /// Router declaration citation.
    pub operation_citation: SourceSpan,
    /// Handler declaration citation.
    pub handler_citation: SourceSpan,
    /// Nearby struct/schema declaration spans keyed by schema name.
    pub nearby_schema_spans: BTreeMap<String, SourceSpan>,
}

impl RouteTaskInput {
    /// Construct a route task input with no nearby schema spans yet.
    #[must_use]
    pub fn new(
        method: Method,
        path: impl Into<String>,
        transport: Transport,
        discovery_source: DiscoverySource,
        operation_citation: SourceSpan,
        handler_citation: SourceSpan,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            discovery_source,
            operation_citation,
            handler_citation,
            nearby_schema_spans: BTreeMap::new(),
        }
    }

    /// Attach one nearby struct/schema declaration span.
    #[must_use]
    pub fn with_nearby_schema_span(mut self, name: impl Into<String>, span: SourceSpan) -> Self {
        self.nearby_schema_spans.insert(name.into(), span);
        self
    }
}

/// Self-contained source spans carried by task and claim payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TaskSourceSpans {
    /// Route declaration span (route tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_span: Option<SourceSpan>,
    /// Handler declaration span (route tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_span: Option<SourceSpan>,
    /// Schema declaration span (schema tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration_span: Option<SourceSpan>,
    /// Property/field source spans keyed by field name (schema tasks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub property_spans: BTreeMap<String, SourceSpan>,
    /// Nearby struct/schema declaration spans keyed by schema name (route
    /// tasks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub nearby_schema_spans: BTreeMap<String, SourceSpan>,
}

impl TaskSourceSpans {
    /// Source spans for a schema task.
    #[must_use]
    pub fn for_schema(
        declaration_span: SourceSpan,
        property_spans: BTreeMap<String, SourceSpan>,
    ) -> Self {
        Self {
            route_span: None,
            handler_span: None,
            declaration_span: Some(declaration_span),
            property_spans,
            nearby_schema_spans: BTreeMap::new(),
        }
    }

    /// Source spans for a route task.
    #[must_use]
    pub fn for_route(
        route_span: SourceSpan,
        handler_span: SourceSpan,
        nearby_schema_spans: BTreeMap<String, SourceSpan>,
    ) -> Self {
        Self {
            route_span: Some(route_span),
            handler_span: Some(handler_span),
            declaration_span: None,
            property_spans: BTreeMap::new(),
            nearby_schema_spans,
        }
    }
}

/// `payload_json` for a Phase 1.5 schema task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaTaskPayload {
    /// Owning task id.
    pub task_id: String,
    /// Component schema name.
    pub schema_name: String,
    /// Whether the schema is deterministic static or an LLM draft.
    pub source_kind: SourceKind,
    /// Where the schema was discovered.
    pub discovery_source: DiscoverySource,
    /// Self-contained declaration and property spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schemas available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
}

/// `payload_json` for a Phase 2 route task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTaskPayload {
    /// Owning task id.
    pub task_id: String,
    /// HTTP method.
    pub method: Method,
    /// Canonical route path.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Where the route was discovered.
    pub discovery_source: DiscoverySource,
    /// Self-contained route, handler, and nearby schema spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schemas available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
}

/// Typed task payload stored in `tasks.payload_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskPayload {
    /// Phase 1.5 schema task payload.
    Schema(SchemaTaskPayload),
    /// Phase 2 route task payload.
    Route(RouteTaskPayload),
}

impl TaskPayload {
    /// Serialize to the `payload_json` string stored in SQLite.
    pub fn to_json(&self) -> Result<String, PayloadError> {
        serde_json::to_string(self).map_err(PayloadError::from)
    }

    /// Parse a stored `payload_json` string.
    pub fn from_json(json: &str) -> Result<Self, PayloadError> {
        serde_json::from_str(json).map_err(PayloadError::from)
    }

    /// Task kind represented by this payload.
    #[must_use]
    pub const fn kind(&self) -> TaskKind {
        match self {
            Self::Schema(_) => TaskKind::Schema,
            Self::Route(_) => TaskKind::Route,
        }
    }

    /// Owning task id.
    #[must_use]
    pub fn task_id(&self) -> &str {
        match self {
            Self::Schema(payload) => &payload.task_id,
            Self::Route(payload) => &payload.task_id,
        }
    }

    /// Self-contained source spans.
    #[must_use]
    pub const fn source_spans(&self) -> &TaskSourceSpans {
        match self {
            Self::Schema(payload) => &payload.source_spans,
            Self::Route(payload) => &payload.source_spans,
        }
    }

    /// Verified component schema index.
    #[must_use]
    pub fn schema_index(&self) -> &[SchemaIndexEntry] {
        match self {
            Self::Schema(payload) => &payload.schema_index,
            Self::Route(payload) => &payload.schema_index,
        }
    }
}

/// Uniform `next` payload returned for a claimed task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimPayload {
    /// Claimed task id.
    pub task_id: String,
    /// Task kind.
    pub kind: TaskKind,
    /// Canonical target key (schema name or `METHOD /path`).
    pub target_key: String,
    /// Route transport, when applicable.
    pub transport: Option<Transport>,
    /// Discovery source, when known.
    pub discovery_source: Option<DiscoverySource>,
    /// Lease/claim id under which the task was claimed.
    pub claim_id: String,
    /// Self-contained route/handler/schema source spans.
    pub source_spans: TaskSourceSpans,
    /// Verified component schema index available for `$ref` resolution.
    pub schema_index: Vec<SchemaIndexEntry>,
}

impl ClaimPayload {
    /// Serialize to JSON for CLI/MCP output.
    pub fn to_json(&self) -> Result<String, PayloadError> {
        serde_json::to_string(self).map_err(PayloadError::from)
    }

    /// Build the claim payload for `task`, using the schema index stored in
    /// its payload.
    pub fn from_task(task: &Task, claim_id: impl Into<String>) -> Result<Self, PayloadError> {
        build_claim_payload(task, claim_id)
    }
}

fn validate_schema_index(schema_index: &[SchemaIndexEntry]) -> Result<(), FragmentError> {
    for (index, entry) in schema_index.iter().enumerate() {
        if entry.name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("schema_index[{index}].name"),
            });
        }
        if let Some(citation) = &entry.citation {
            citation.validate_at(&format!("schema_index[{index}].citation"))?;
        }
    }
    Ok(())
}

/// Build a Phase 1.5 schema task with a self-contained payload.
pub fn build_schema_task(
    input: &SchemaTaskInput,
    schema_index: &[SchemaIndexEntry],
) -> Result<Task, PayloadError> {
    if input.name.trim().is_empty() {
        return Err(FragmentError::MissingField {
            field: "schema name".to_owned(),
        }
        .into());
    }
    input.declaration_span.validate_at("declaration_span")?;
    for (name, span) in &input.property_spans {
        span.validate_at(&format!("property_spans.{name}"))?;
    }
    validate_schema_index(schema_index)?;
    let task_id = format!("schema:{}", input.name);
    let payload = TaskPayload::Schema(SchemaTaskPayload {
        task_id: task_id.clone(),
        schema_name: input.name.clone(),
        source_kind: input.source_kind,
        discovery_source: input.discovery_source,
        source_spans: TaskSourceSpans::for_schema(
            input.declaration_span.clone(),
            input.property_spans.clone(),
        ),
        schema_index: schema_index.to_vec(),
    });
    let payload_json = payload.to_json()?;
    let mut task = Task::pending(task_id, TaskKind::Schema, input.name.clone());
    task.discovery_source = Some(input.discovery_source.as_str().to_owned());
    task.payload_json = Some(payload_json);
    Ok(task)
}

/// Build a Phase 2 route task with a self-contained payload.
pub fn build_route_task(
    input: &RouteTaskInput,
    schema_index: &[SchemaIndexEntry],
) -> Result<Task, PayloadError> {
    if input.path.is_empty()
        || !input.path.starts_with('/')
        || input
            .path
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(FragmentError::InvalidPath {
            path: input.path.clone(),
        }
        .into());
    }
    input.operation_citation.validate_at("operation_citation")?;
    input.handler_citation.validate_at("handler_citation")?;
    for (name, span) in &input.nearby_schema_spans {
        span.validate_at(&format!("nearby_schema_spans.{name}"))?;
    }
    validate_schema_index(schema_index)?;
    let target_key = format!("{} {}", input.method.as_str(), input.path);
    let task_id = format!("route:{target_key}");
    let payload = TaskPayload::Route(RouteTaskPayload {
        task_id: task_id.clone(),
        method: input.method,
        path: input.path.clone(),
        transport: input.transport,
        discovery_source: input.discovery_source,
        source_spans: TaskSourceSpans::for_route(
            input.operation_citation.clone(),
            input.handler_citation.clone(),
            input.nearby_schema_spans.clone(),
        ),
        schema_index: schema_index.to_vec(),
    });
    let payload_json = payload.to_json()?;
    let mut task = Task::pending(task_id, TaskKind::Route, target_key);
    task.transport = Some(input.transport.as_str().to_owned());
    task.discovery_source = Some(input.discovery_source.as_str().to_owned());
    task.payload_json = Some(payload_json);
    Ok(task)
}

/// Build all Phase 1.5 schema tasks in input order.
pub fn build_schema_tasks(
    inputs: &[SchemaTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    inputs
        .iter()
        .map(|input| build_schema_task(input, schema_index))
        .collect()
}

/// Build all Phase 2 route tasks in input order.
pub fn build_route_tasks(
    inputs: &[RouteTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    inputs
        .iter()
        .map(|input| build_route_task(input, schema_index))
        .collect()
}

/// Enqueue discovered tasks, always writing schema tasks before route tasks.
///
/// This gives `next` a deterministic schema-first priority: unfiltered claims
/// follow `rowid` insertion order (schema first), and callers can additionally
/// claim with `Some(TaskKind::Schema)` before `Some(TaskKind::Route)` using the
/// store's kind filter.
pub fn enqueue_discovery_tasks(
    store: &mut Store,
    schema_inputs: &[SchemaTaskInput],
    route_inputs: &[RouteTaskInput],
    schema_index: &[SchemaIndexEntry],
) -> Result<Vec<Task>, PayloadError> {
    let mut ordered = build_schema_tasks(schema_inputs, schema_index)?;
    ordered.extend(build_route_tasks(route_inputs, schema_index)?);
    store.with_transaction(|tx| {
        for task in &ordered {
            tx.enqueue_task(task)?;
        }
        Ok(())
    })?;
    Ok(ordered)
}

/// Build the `next` claim payload for a claimed task.
///
/// Uses the verified schema index stored in the task's `payload_json`.
pub fn build_claim_payload(
    task: &Task,
    claim_id: impl Into<String>,
) -> Result<ClaimPayload, PayloadError> {
    build_claim_payload_with_schema_index(task, claim_id, None)
}

/// Build the `next` claim payload, optionally overriding the stored schema
/// index with a freshly computed verified index at claim time.
pub fn build_claim_payload_with_schema_index(
    task: &Task,
    claim_id: impl Into<String>,
    schema_index: Option<&[SchemaIndexEntry]>,
) -> Result<ClaimPayload, PayloadError> {
    let transport = match task.transport.as_deref() {
        Some(value) => {
            Some(
                Transport::parse(value).map_err(|_| PayloadError::InvalidTransport {
                    value: value.to_owned(),
                })?,
            )
        }
        None => None,
    };
    let discovery_source = match task.discovery_source.as_deref() {
        Some(value) => Some(DiscoverySource::parse(value).map_err(|_| {
            PayloadError::InvalidDiscoverySource {
                value: value.to_owned(),
            }
        })?),
        None => None,
    };
    let (source_spans, stored_index) = match task.kind {
        TaskKind::Schema | TaskKind::Route => {
            let raw = task
                .payload_json
                .as_deref()
                .ok_or_else(|| PayloadError::MissingPayload {
                    task_id: task.id.clone(),
                })?;
            let payload = TaskPayload::from_json(raw)?;
            let found = payload.kind();
            if found != task.kind {
                return Err(PayloadError::PayloadKindMismatch {
                    task_id: task.id.clone(),
                    expected: task.kind,
                    found,
                });
            }
            if payload.task_id() != task.id {
                return Err(PayloadError::InvalidPayload {
                    task_id: task.id.clone(),
                    reason: format!(
                        "payload task_id {:?} does not match task id {:?}",
                        payload.task_id(),
                        task.id
                    ),
                });
            }
            if let TaskPayload::Route(route) = &payload {
                let expected_target = format!("{} {}", route.method.as_str(), route.path);
                if task.target_key != expected_target {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "route target_key {:?} does not match payload {expected_target:?}",
                            task.target_key
                        ),
                    });
                }
            }
            (
                payload.source_spans().clone(),
                payload.schema_index().to_vec(),
            )
        }
        TaskKind::Requeue => (TaskSourceSpans::default(), Vec::new()),
    };
    let schema_index = schema_index
        .map(|index| index.to_vec())
        .unwrap_or(stored_index);
    Ok(ClaimPayload {
        task_id: task.id.clone(),
        kind: task.kind,
        target_key: task.target_key.clone(),
        transport,
        discovery_source,
        claim_id: claim_id.into(),
        source_spans,
        schema_index,
    })
}

/// Build the verified `$ref` schema index from stored verified schema
/// fragments, sorted by schema name.
#[must_use]
pub fn schema_index_from_verified_fragments(
    fragments: &[VerifiedFragment],
) -> Vec<SchemaIndexEntry> {
    let mut entries = Vec::new();
    for fragment in fragments {
        if fragment.kind != "schema" {
            continue;
        }
        let mut entry = SchemaIndexEntry::new(fragment.target_key.clone())
            .with_task_id(fragment.task_id.clone());
        if let Ok(DraftFragment::Schema(schema)) =
            serde_json::from_str::<DraftFragment>(&fragment.fragment_json)
        {
            entry.name = schema.name;
            entry.citation = Some(schema.citation);
            entry.source_kind = Some(schema.source_kind);
        }
        entries.push(entry);
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries.dedup_by(|a, b| a.name == b.name);
    entries
}

/// Shared application service over `.nasca/state.db`.
#[derive(Debug, Default)]
pub struct App {
    repo_root: Option<PathBuf>,
}

impl App {
    /// Create an `App` rooted at `repo_root`.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: Some(repo_root.into()),
        }
    }

    /// Return the repository root this app was initialized with, if any.
    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::SchemaFragment;
    use crate::io::store::TaskStatus;

    fn span(file: &str, line: u32, snippet: &str) -> SourceSpan {
        SourceSpan {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
            snippet: snippet.to_owned(),
        }
    }

    fn schema_input(name: &str, line: u32) -> SchemaTaskInput {
        SchemaTaskInput::new(
            name,
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", line, "pub struct RunSummary {"),
        )
        .with_property_span(
            "id",
            span("sim/src/domain.rs", line + 1, "    pub id: String,"),
        )
    }

    fn route_input(method: Method, path: &str) -> RouteTaskInput {
        RouteTaskInput::new(
            method,
            path,
            Transport::Http,
            DiscoverySource::AdapterStatic,
            span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", get(get_runs).post(post_run))",
            ),
            span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>",
            ),
        )
        .with_nearby_schema_span(
            "CreateRunRequest",
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }",
            ),
        )
    }

    fn schema_index() -> Vec<SchemaIndexEntry> {
        vec![
            SchemaIndexEntry::new("CreateRunRequest")
                .with_task_id("schema:CreateRunRequest")
                .with_citation(span(
                    "sim/src/domain.rs",
                    90,
                    "pub struct CreateRunRequest { pub seed: u64 }",
                ))
                .with_source_kind(SourceKind::DeterministicStatic),
            SchemaIndexEntry::new("RunSummary")
                .with_task_id("schema:RunSummary")
                .with_citation(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
                .with_source_kind(SourceKind::DeterministicStatic),
        ]
    }

    #[test]
    fn app_tracks_repo_root() {
        let app = App::new("/tmp/repo");
        assert_eq!(app.repo_root(), Some(Path::new("/tmp/repo")));
    }

    #[test]
    fn build_schema_task_embeds_spans_and_schema_index() {
        let input = schema_input("RunSummary", 120);
        let index = schema_index();
        let task = build_schema_task(&input, &index).expect("build schema task");

        assert_eq!(task.id, "schema:RunSummary");
        assert_eq!(task.kind, TaskKind::Schema);
        assert_eq!(task.target_key, "RunSummary");
        assert_eq!(task.transport, None);
        assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        assert_eq!(payload.kind(), TaskKind::Schema);
        assert_eq!(payload.task_id(), "schema:RunSummary");
        assert_eq!(payload.schema_index(), index.as_slice());
        let TaskPayload::Schema(schema) = payload else {
            panic!("expected schema payload");
        };
        assert_eq!(schema.schema_name, "RunSummary");
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
        assert_eq!(
            schema.source_spans.declaration_span,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(
            schema.source_spans.property_spans["id"],
            span("sim/src/domain.rs", 121, "    pub id: String,")
        );
    }

    #[test]
    fn build_route_task_embeds_route_handler_and_nearby_spans() {
        let input = route_input(Method::Post, "/api/runs");
        let index = schema_index();
        let task = build_route_task(&input, &index).expect("build route task");

        assert_eq!(task.id, "route:POST /api/runs");
        assert_eq!(task.kind, TaskKind::Route);
        assert_eq!(task.target_key, "POST /api/runs");
        assert_eq!(task.transport.as_deref(), Some("http"));
        assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        assert_eq!(payload.kind(), TaskKind::Route);
        assert_eq!(payload.schema_index(), index.as_slice());
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(route.method, Method::Post);
        assert_eq!(route.path, "/api/runs");
        assert_eq!(route.transport, Transport::Http);
        assert_eq!(
            route.source_spans.route_span,
            Some(span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", get(get_runs).post(post_run))"
            ))
        );
        assert_eq!(
            route.source_spans.handler_span,
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
            ))
        );
        assert_eq!(
            route.source_spans.nearby_schema_spans["CreateRunRequest"],
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }"
            )
        );
    }

    #[test]
    fn task_payload_roundtrips_both_variants() {
        let index = schema_index();
        let schema_payload = TaskPayload::Schema(SchemaTaskPayload {
            task_id: "schema:RunSummary".to_owned(),
            schema_name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_schema(
                span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
                BTreeMap::from([(
                    "id".to_owned(),
                    span("sim/src/domain.rs", 121, "    pub id: String,"),
                )]),
            ),
            schema_index: index.clone(),
        });
        let route_payload = TaskPayload::Route(RouteTaskPayload {
            task_id: "route:POST /api/runs".to_owned(),
            method: Method::Post,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_route(
                span(
                    "sim/src/server.rs",
                    334,
                    ".route(\"/api/runs\", post(post_run))",
                ),
                span("sim/src/server.rs", 480, "async fn post_run()"),
                BTreeMap::from([(
                    "CreateRunRequest".to_owned(),
                    span("sim/src/domain.rs", 90, "pub struct CreateRunRequest {}"),
                )]),
            ),
            schema_index: index,
        });
        for payload in [schema_payload, route_payload] {
            let json = payload.to_json().expect("serialize");
            let parsed = TaskPayload::from_json(&json).expect("deserialize");
            assert_eq!(parsed, payload);
        }
    }

    #[test]
    fn enqueue_writes_schema_tasks_before_route_tasks() {
        let mut store = Store::open(":memory:").expect("open store");
        let schemas = vec![
            schema_input("RunSummary", 120),
            schema_input("CreateRunRequest", 90),
        ];
        let routes = vec![
            route_input(Method::Post, "/api/runs"),
            route_input(Method::Get, "/health"),
        ];
        let index = schema_index();
        let tasks = enqueue_discovery_tasks(&mut store, &schemas, &routes, &index)
            .expect("enqueue discovery tasks");
        assert_eq!(
            tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
            vec![
                TaskKind::Schema,
                TaskKind::Schema,
                TaskKind::Route,
                TaskKind::Route
            ]
        );

        let listed = store
            .list_tasks(None, Some(TaskStatus::Pending))
            .expect("list tasks");
        assert_eq!(
            listed
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "schema:RunSummary",
                "schema:CreateRunRequest",
                "route:POST /api/runs",
                "route:GET /health"
            ]
        );

        // Unfiltered claims follow insertion order, so schemas come first.
        let batch = store
            .claim_batch_at(None, 4, 300, 1_000)
            .expect("claim all");
        assert_eq!(
            batch.tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
            vec![
                TaskKind::Schema,
                TaskKind::Schema,
                TaskKind::Route,
                TaskKind::Route
            ]
        );
    }

    #[test]
    fn kind_filtered_claims_can_prioritise_schema_then_route() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(
            &mut store,
            &[schema_input("RunSummary", 120)],
            &[route_input(Method::Post, "/api/runs")],
            &index,
        )
        .expect("enqueue");

        let schema_batch = store
            .claim_batch_at(Some(TaskKind::Schema), 10, 300, 1_000)
            .expect("claim schemas");
        assert_eq!(schema_batch.tasks.len(), 1);
        assert_eq!(schema_batch.tasks[0].kind, TaskKind::Schema);
        let route_batch = store
            .claim_batch_at(Some(TaskKind::Route), 10, 300, 1_001)
            .expect("claim routes");
        assert_eq!(route_batch.tasks.len(), 1);
        assert_eq!(route_batch.tasks[0].kind, TaskKind::Route);
    }

    #[test]
    fn claim_payload_carries_handler_source_and_nearby_structs() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(
            &mut store,
            &[schema_input("RunSummary", 120)],
            &[route_input(Method::Post, "/api/runs")],
            &index,
        )
        .expect("enqueue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_000)
            .expect("claim route");
        let task = &batch.tasks[0];
        let claim = build_claim_payload(task, &batch.claim_id).expect("claim payload");

        assert_eq!(claim.task_id, "route:POST /api/runs");
        assert_eq!(claim.kind, TaskKind::Route);
        assert_eq!(claim.target_key, "POST /api/runs");
        assert_eq!(claim.transport, Some(Transport::Http));
        assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
        assert_eq!(claim.claim_id, batch.claim_id);
        assert_eq!(claim.schema_index, index);
        assert_eq!(
            claim.source_spans.handler_span,
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
            ))
        );
        assert_eq!(
            claim.source_spans.nearby_schema_spans["CreateRunRequest"],
            span(
                "sim/src/domain.rs",
                90,
                "pub struct CreateRunRequest { pub seed: u64 }"
            )
        );

        let json = claim.to_json().expect("claim json");
        assert!(json.contains("async fn post_run"));
        assert!(json.contains("pub struct CreateRunRequest"));
        assert!(json.contains("CreateRunRequest"));
        assert!(json.contains("RunSummary"));
    }

    #[test]
    fn claim_payload_for_schema_task_carries_declaration_and_fields() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        enqueue_discovery_tasks(&mut store, &[schema_input("RunSummary", 120)], &[], &index)
            .expect("enqueue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Schema), 1, 300, 1_000)
            .expect("claim schema");
        let claim = ClaimPayload::from_task(&batch.tasks[0], &batch.claim_id)
            .expect("schema claim payload");

        assert_eq!(claim.kind, TaskKind::Schema);
        assert_eq!(claim.transport, None);
        assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
        assert_eq!(
            claim.source_spans.declaration_span,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(
            claim.source_spans.property_spans["id"],
            span("sim/src/domain.rs", 121, "    pub id: String,")
        );
        assert_eq!(claim.schema_index, index);
    }

    #[test]
    fn claim_payload_can_override_schema_index_at_claim_time() {
        let index = schema_index();
        let input = schema_input("RunSummary", 120);
        let task = build_schema_task(&input, &index).expect("build");
        let fresh = vec![SchemaIndexEntry::new("FreshSchema")];
        let claim = build_claim_payload_with_schema_index(&task, "claim-9", Some(&fresh))
            .expect("claim payload");
        assert_eq!(claim.schema_index, fresh);
        assert_eq!(claim.claim_id, "claim-9");
    }

    #[test]
    fn claim_payload_rejects_missing_invalid_or_mismatched_payloads() {
        let mut task = Task::pending("route:GET /health", TaskKind::Route, "GET /health");
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::MissingPayload { .. })
        ));

        task.payload_json = Some("{not json".to_owned());
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::Json(_))
        ));

        let schema_task =
            build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
        let mut mismatched = task.clone();
        mismatched.payload_json = schema_task.payload_json.clone();
        assert!(matches!(
            build_claim_payload(&mismatched, "claim-1"),
            Err(PayloadError::PayloadKindMismatch { .. })
        ));

        let mut id_mismatch = schema_task.clone();
        id_mismatch.id = "schema:Other".to_owned();
        assert!(matches!(
            build_claim_payload(&id_mismatch, "claim-1"),
            Err(PayloadError::InvalidPayload { .. })
        ));

        let mut bad_transport = schema_task.clone();
        bad_transport.transport = Some("grpc".to_owned());
        assert!(matches!(
            build_claim_payload(&bad_transport, "claim-1"),
            Err(PayloadError::InvalidTransport { .. })
        ));

        let mut bad_discovery = schema_task;
        bad_discovery.discovery_source = Some("fallback".to_owned());
        assert!(matches!(
            build_claim_payload(&bad_discovery, "claim-1"),
            Err(PayloadError::InvalidDiscoverySource { .. })
        ));
    }

    #[test]
    fn route_payload_target_key_must_match_task_row() {
        let input = route_input(Method::Post, "/api/runs");
        let mut task = build_route_task(&input, &[]).expect("build route");
        task.target_key = "POST /other".to_owned();
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { .. })
        ));
    }

    #[test]
    fn builders_reject_empty_name_and_invalid_path() {
        let bad_schema = SchemaTaskInput::new(
            "   ",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 1, "struct X;"),
        );
        assert!(matches!(
            build_schema_task(&bad_schema, &[]),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));

        let mut bad_route = route_input(Method::Get, "health");
        bad_route.path = "health".to_owned();
        assert!(matches!(
            build_route_task(&bad_route, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidPath { .. }))
        ));
    }

    #[test]
    fn builders_reject_invalid_spans() {
        let empty_snippet = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 120, ""),
        );
        assert!(matches!(
            build_schema_task(&empty_snippet, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "declaration_span"
        ));

        let zero_line = SchemaTaskInput::new(
            "RunSummary",
            SourceKind::DeterministicStatic,
            span("sim/src/domain.rs", 0, "pub struct RunSummary {"),
        );
        assert!(matches!(
            build_schema_task(&zero_line, &[]),
            Err(PayloadError::Fragment(
                FragmentError::InvalidCitation { .. }
            ))
        ));

        let bad_property = schema_input("RunSummary", 120).with_property_span(
            "id",
            SourceSpan {
                file: "sim/src/domain.rs".to_owned(),
                start_line: 122,
                end_line: 121,
                snippet: "    pub id: String,".to_owned(),
            },
        );
        assert!(matches!(
            build_schema_task(&bad_property, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "property_spans.id"
        ));

        let mut bad_handler = route_input(Method::Post, "/api/runs");
        bad_handler.handler_citation = span("sim/src/server.rs", 480, "");
        assert!(matches!(
            build_route_task(&bad_handler, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "handler_citation"
        ));

        let mut bad_nearby = route_input(Method::Post, "/api/runs");
        bad_nearby.nearby_schema_spans.insert(
            "CreateRunRequest".to_owned(),
            span("", 90, "pub struct CreateRunRequest {}"),
        );
        assert!(matches!(
            build_route_task(&bad_nearby, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "nearby_schema_spans.CreateRunRequest"
        ));
    }

    #[test]
    fn builders_reject_invalid_schema_index_entries() {
        let input = schema_input("RunSummary", 120);
        let empty_name = vec![SchemaIndexEntry::new("   ")];
        assert!(matches!(
            build_schema_task(&input, &empty_name),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));

        let bad_citation = vec![SchemaIndexEntry::new("RunSummary").with_citation(span(
            "sim/src/domain.rs",
            0,
            "pub struct RunSummary {",
        ))];
        assert!(matches!(
            build_schema_task(&input, &bad_citation),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "schema_index[0].citation"
        ));

        let route = route_input(Method::Post, "/api/runs");
        assert!(matches!(
            build_route_task(&route, &empty_name),
            Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
        ));
        assert!(matches!(
            build_route_task(&route, &bad_citation),
            Err(PayloadError::Fragment(
                FragmentError::InvalidCitation { .. }
            ))
        ));
    }

    #[test]
    fn schema_index_from_verified_fragments_extracts_names_and_spans() {
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let schema_json = serde_json::to_string(&schema_fragment).expect("schema json");
        let fragments = vec![
            VerifiedFragment {
                task_id: "schema:RunSummary".to_owned(),
                kind: "schema".to_owned(),
                target_key: "RunSummary".to_owned(),
                fragment_json: schema_json,
                evidence_json: "{}".to_owned(),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            VerifiedFragment {
                task_id: "schema:CreateRunRequest".to_owned(),
                kind: "schema".to_owned(),
                target_key: "CreateRunRequest".to_owned(),
                fragment_json: "{}".to_owned(),
                evidence_json: "{}".to_owned(),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            VerifiedFragment {
                task_id: "route:GET /health".to_owned(),
                kind: "route".to_owned(),
                target_key: "GET /health".to_owned(),
                fragment_json: "{}".to_owned(),
                evidence_json: "{}".to_owned(),
                kept_element_count: 1,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            },
        ];
        let index = schema_index_from_verified_fragments(&fragments);
        assert_eq!(
            index
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["CreateRunRequest", "RunSummary"]
        );
        assert_eq!(index[0].task_id.as_deref(), Some("schema:CreateRunRequest"));
        assert_eq!(index[0].citation, None);
        assert_eq!(index[1].task_id.as_deref(), Some("schema:RunSummary"));
        assert_eq!(
            index[1].citation,
            Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
        );
        assert_eq!(index[1].source_kind, Some(SourceKind::DeterministicStatic));
    }

    #[test]
    fn task_kind_serde_matches_store_spellings() {
        for kind in [TaskKind::Schema, TaskKind::Route, TaskKind::Requeue] {
            let json = serde_json::to_string(&kind).expect("serialize kind");
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(
                serde_json::from_str::<TaskKind>(&json).expect("deserialize kind"),
                kind
            );
        }
        assert!(serde_json::from_str::<TaskKind>("\"bogus\"").is_err());
    }

    #[test]
    fn io_citation_converts_to_and_from_source_span() {
        let io_citation = crate::io::citation_reader::Citation {
            file: "src/lib.rs".to_owned(),
            start_line: 1,
            end_line: 2,
            snippet: "fn main() {}".to_owned(),
        };
        let core_citation: Citation = io_citation.clone().into();
        assert_eq!(
            core_citation,
            Citation {
                file: "src/lib.rs".to_owned(),
                start_line: 1,
                end_line: 2,
                snippet: "fn main() {}".to_owned(),
            }
        );
        let roundtripped: crate::io::citation_reader::Citation = core_citation.into();
        assert_eq!(roundtripped, io_citation);
    }
}
