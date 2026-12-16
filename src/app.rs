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
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::adapters::glob::MAX_BRACE_EXPANSIONS;
use crate::adapters::{
    AdapterError, AdapterRegistry, AdapterSchema, GlobPattern, RegistryDiscovery, SecurityHint,
};
use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::fragment::{
    Citation, DraftFragment, FragmentError, FragmentKind, SourceKind, is_valid_route_path,
};
use crate::io::store::{
    DEFAULT_LEASE_TTL_SECS, Meta, Store, StoreError, Task, TaskKind, TaskStatus, VerifiedFragment,
    format_timestamp, unix_now,
};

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

/// Self-contained source excerpt carried in task and claim payloads.
///
/// Same JSON shape as a `DraftFragment` [`Citation`]: `file`, `start_line`,
/// `end_line`, `snippet`.
pub type SourceSpan = Citation;

/// Task kinds in `next` claim-priority order: schema tasks before route tasks
/// before requeue tasks.
pub const CLAIM_PRIORITY_KINDS: [TaskKind; 3] =
    [TaskKind::Schema, TaskKind::Route, TaskKind::Requeue];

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
    /// Optional handler declaration citation. Route sources that cannot
    /// anchor a handler span (for example `register-route` fallback routes)
    /// leave this `None`; a handler span is never fabricated.
    pub handler_citation: Option<SourceSpan>,
    /// Nearby struct/schema declaration spans keyed by schema name.
    pub nearby_schema_spans: BTreeMap<String, SourceSpan>,
    /// Discovery-time auth hint observed in source, when known.
    pub security: Option<SecurityHint>,
    /// Framework operation/view name declared in source, when known.
    pub view_name: Option<String>,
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
        handler_citation: Option<SourceSpan>,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            discovery_source,
            operation_citation,
            handler_citation,
            nearby_schema_spans: BTreeMap::new(),
            security: None,
            view_name: None,
        }
    }

    /// Attach one nearby struct/schema declaration span.
    #[must_use]
    pub fn with_nearby_schema_span(mut self, name: impl Into<String>, span: SourceSpan) -> Self {
        self.nearby_schema_spans.insert(name.into(), span);
        self
    }

    /// Attach a discovery-time auth hint.
    #[must_use]
    pub fn with_security_hint(mut self, hint: SecurityHint) -> Self {
        self.security = Some(hint);
        self
    }

    /// Attach the framework operation/view name declared in source.
    #[must_use]
    pub fn with_view_name(mut self, name: impl Into<String>) -> Self {
        self.view_name = Some(name.into());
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

    /// Source spans for a route task; `handler_span` is optional because some
    /// route sources (fallback registrations) have no handler citation.
    #[must_use]
    pub fn for_route(
        route_span: SourceSpan,
        handler_span: Option<SourceSpan>,
        nearby_schema_spans: BTreeMap<String, SourceSpan>,
    ) -> Self {
        Self {
            route_span: Some(route_span),
            handler_span,
            declaration_span: None,
            property_spans: BTreeMap::new(),
            nearby_schema_spans,
        }
    }

    /// Whether no span of any kind is present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.route_span.is_none()
            && self.handler_span.is_none()
            && self.declaration_span.is_none()
            && self.property_spans.is_empty()
            && self.nearby_schema_spans.is_empty()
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
    /// Discovery-time auth hint observed in source, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityHint>,
    /// Framework operation/view name declared in source, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
}

/// `payload_json` for a `requeue` task (probe mismatch or hygiene finding).
///
/// Serde shape (extensible: new optional fields may be added without breaking
/// older rows; optional fields are omitted rather than serialized as null):
///
/// ```json
/// {
///   "kind": "requeue",
///   "task_id": "requeue:POST /api/runs",
///   "target_key": "POST /api/runs",
///   "reason": "unexpectedStatus",
///   "http_status": 418,
///   "response_json": "{\"error\":\"teapot\"}",
///   "hygiene_finding": "missing-operation-description"
/// }
/// ```
///
/// - `task_id` and `target_key` mirror the `tasks` row.
/// - `reason` is a stable machine-readable classification (`unexpectedStatus`,
///   `typeMismatch`, `missingRequired`, `undocumentedField`, or a hygiene
///   finding code).
/// - `http_status` + `response_json` carry live-probe mismatch evidence (T5.3);
///   `response_json` is sanitized response JSON, never a secret.
/// - `hygiene_finding` carries the vimanam Contract v2 finding code (T5.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequeuePayload {
    /// Owning task id.
    pub task_id: String,
    /// Canonical target key (`METHOD /path` or schema name).
    pub target_key: String,
    /// Stable machine-readable reason the task was requeued.
    pub reason: String,
    /// Observed HTTP status for a probe mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Sanitized response JSON for a probe mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_json: Option<String>,
    /// vimanam Contract v2 hygiene finding code, when requeued by `check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Source spans for the requeued target, when known (omitted when empty).
    #[serde(default, skip_serializing_if = "TaskSourceSpans::is_empty")]
    pub source_spans: TaskSourceSpans,
    /// Verified component schema index at requeue time (omitted when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_index: Vec<SchemaIndexEntry>,
}

impl RequeuePayload {
    /// Construct a minimal requeue payload with no optional evidence.
    #[must_use]
    pub fn new(
        task_id: impl Into<String>,
        target_key: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            target_key: target_key.into(),
            reason: reason.into(),
            http_status: None,
            response_json: None,
            hygiene_finding: None,
            source_spans: TaskSourceSpans::default(),
            schema_index: Vec::new(),
        }
    }
}

/// Typed task payload stored in `tasks.payload_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskPayload {
    /// Phase 1.5 schema task payload.
    Schema(SchemaTaskPayload),
    /// Phase 2 route task payload.
    Route(RouteTaskPayload),
    /// Requeue task payload (probe mismatch or hygiene finding).
    Requeue(RequeuePayload),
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
            Self::Requeue(_) => TaskKind::Requeue,
        }
    }

    /// Owning task id.
    #[must_use]
    pub fn task_id(&self) -> &str {
        match self {
            Self::Schema(payload) => &payload.task_id,
            Self::Route(payload) => &payload.task_id,
            Self::Requeue(payload) => &payload.task_id,
        }
    }

    /// Self-contained source spans.
    #[must_use]
    pub const fn source_spans(&self) -> &TaskSourceSpans {
        match self {
            Self::Schema(payload) => &payload.source_spans,
            Self::Route(payload) => &payload.source_spans,
            Self::Requeue(payload) => &payload.source_spans,
        }
    }

    /// Verified component schema index.
    #[must_use]
    pub fn schema_index(&self) -> &[SchemaIndexEntry] {
        match self {
            Self::Schema(payload) => &payload.schema_index,
            Self::Route(payload) => &payload.schema_index,
            Self::Requeue(payload) => &payload.schema_index,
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
    /// Draft source kind (`llm_draft` vs `deterministic_static`) from the
    /// task payload, when the task carries one (schema tasks do; route and
    /// requeue tasks do not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<SourceKind>,
    /// Lease/claim id under which the task was claimed.
    pub claim_id: String,
    /// Timestamp at which the task lease was granted, when claimed from the
    /// store (`YYYY-MM-DDTHH:MM:SSZ`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    /// Lease duration in seconds, populated by [`App::next`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_secs: Option<i64>,
    /// Discovery-time auth hint carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityHint>,
    /// Framework operation/view name carried by route payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
    /// Requeue evidence (reason, status, response, hygiene finding) carried
    /// by `requeue` payloads, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requeue: Option<RequeuePayload>,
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
    if !is_valid_route_path(&input.path) {
        return Err(FragmentError::InvalidPath {
            path: input.path.clone(),
        }
        .into());
    }
    input.operation_citation.validate_at("operation_citation")?;
    if let Some(handler_citation) = &input.handler_citation {
        handler_citation.validate_at("handler_citation")?;
    }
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
        security: input.security,
        view_name: input.view_name.clone(),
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
    // A requeue task created before payload passthrough carries no
    // `payload_json`; it claims with empty spans and no schema index.
    let payload = match (&task.kind, task.payload_json.as_deref()) {
        (_, Some(raw)) => Some(TaskPayload::from_json(raw)?),
        (TaskKind::Requeue, None) => None,
        (_, None) => {
            return Err(PayloadError::MissingPayload {
                task_id: task.id.clone(),
            });
        }
    };
    if let Some(payload) = &payload {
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
        match payload {
            TaskPayload::Route(route) => {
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
                if task.transport.as_deref() != Some(route.transport.as_str()) {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "route transport {:?} does not match payload transport {:?}",
                            task.transport,
                            route.transport.as_str()
                        ),
                    });
                }
            }
            TaskPayload::Requeue(requeue) => {
                if requeue.target_key != task.target_key {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "requeue target_key {:?} does not match task row {:?}",
                            requeue.target_key, task.target_key
                        ),
                    });
                }
            }
            TaskPayload::Schema(schema) => {
                if task.target_key != schema.schema_name {
                    return Err(PayloadError::InvalidPayload {
                        task_id: task.id.clone(),
                        reason: format!(
                            "schema target_key {:?} does not match payload schema_name {:?}",
                            task.target_key, schema.schema_name
                        ),
                    });
                }
            }
        }
    }
    let (source_spans, stored_index, source_kind, security, view_name, requeue) = match &payload {
        Some(TaskPayload::Schema(schema)) => (
            schema.source_spans.clone(),
            schema.schema_index.clone(),
            Some(schema.source_kind),
            None,
            None,
            None,
        ),
        Some(TaskPayload::Route(route)) => (
            route.source_spans.clone(),
            route.schema_index.clone(),
            None,
            route.security,
            route.view_name.clone(),
            None,
        ),
        Some(TaskPayload::Requeue(payload)) => (
            payload.source_spans.clone(),
            payload.schema_index.clone(),
            None,
            None,
            None,
            Some(payload.clone()),
        ),
        None => (
            TaskSourceSpans::default(),
            Vec::new(),
            None,
            None,
            None,
            None,
        ),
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
        source_kind,
        claim_id: claim_id.into(),
        claimed_at: task.claimed_at.clone(),
        lease_ttl_secs: None,
        security,
        view_name,
        requeue,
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
        if FragmentKind::parse(&fragment.kind) != Ok(FragmentKind::Schema) {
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

/// Build a [`VerifiedFragment`] row from a verified draft fragment.
///
/// Computes the typed kind spelling ([`FragmentKind::as_str`]), the canonical
/// target key ([`DraftFragment::target_key`]), the fragment JSON, and records
/// `kept_element_count`, so T4.3 does not hand-roll the row. The store keeps
/// `VerifiedFragment::kind` as text; rows read back are interpreted through
/// [`FragmentKind::parse`].
pub fn verified_fragment_from_draft(
    fragment: &DraftFragment,
    evidence_json: impl Into<String>,
    kept_element_count: usize,
    updated_at: impl Into<String>,
) -> Result<VerifiedFragment, PayloadError> {
    Ok(VerifiedFragment {
        task_id: fragment.task_id().to_owned(),
        kind: fragment.kind().as_str().to_owned(),
        target_key: fragment.target_key(),
        fragment_json: serde_json::to_string(fragment)?,
        evidence_json: evidence_json.into(),
        kept_element_count,
        updated_at: updated_at.into(),
    })
}

/// Structured error returned by the shared [`App`] service layer.
#[derive(Debug)]
pub enum AppError {
    /// State store error.
    Store(StoreError),
    /// Filesystem error (for example canonicalizing the repository root).
    Io(std::io::Error),
    /// JSON serialization error while recording metadata or payloads.
    Json(serde_json::Error),
    /// Task/claim payload validation error.
    Payload(PayloadError),
    /// Framework adapter discovery error.
    Adapter(AdapterError),
    /// An `--include` glob pattern is invalid.
    InvalidGlobPattern {
        /// Rejected pattern text.
        pattern: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The app was constructed with [`App::new`] without opening a workspace.
    WorkspaceNotOpen {
        /// Repository root recorded on the app, if any.
        repo_root: Option<PathBuf>,
    },
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "store error: {err}"),
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Json(err) => write!(f, "JSON error: {err}"),
            Self::Payload(err) => write!(f, "payload error: {err}"),
            Self::Adapter(err) => write!(f, "adapter error: {err}"),
            Self::InvalidGlobPattern { pattern, reason } => {
                write!(f, "invalid glob pattern {pattern:?}: {reason}")
            }
            Self::WorkspaceNotOpen { repo_root } => match repo_root {
                Some(root) => write!(
                    f,
                    "workspace for {} is not open; use App::open or App::init",
                    root.display()
                ),
                None => f.write_str("workspace is not open; use App::open or App::init"),
            },
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Payload(err) => Some(err),
            Self::Adapter(err) => Some(err),
            Self::InvalidGlobPattern { .. } | Self::WorkspaceNotOpen { .. } => None,
        }
    }
}

impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<PayloadError> for AppError {
    fn from(err: PayloadError) -> Self {
        Self::Payload(err)
    }
}

impl From<AdapterError> for AppError {
    fn from(err: AdapterError) -> Self {
        Self::Adapter(err)
    }
}

/// Summary returned by [`App::discover`].
///
/// Counts describe the discovery run (idempotent re-runs report the same
/// counts even though existing task rows are updated in place).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSummary {
    /// Adapter ids that detected the repository and ran discovery, in
    /// registration order.
    pub adapters_used: Vec<String>,
    /// Phase 1.5 schema tasks discovered (and enqueued/upserted).
    pub schemas_enqueued: usize,
    /// Phase 2 route tasks discovered (and enqueued/upserted).
    pub routes_enqueued: usize,
    /// Excluded routes recorded as `excluded` task rows.
    pub exclusions: usize,
    /// Total number of task rows in the workspace after discovery.
    pub tasks_total: usize,
}

/// Pending task counts by kind after a [`App::next`] claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskCounts {
    /// Pending schema tasks.
    pub schema: usize,
    /// Pending route tasks.
    pub route: usize,
    /// Pending requeue tasks.
    pub requeue: usize,
    /// Sum of all pending task kinds.
    pub total: usize,
}

/// Result of [`App::next`]: a leased batch of claim payloads plus remaining
/// pending counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextBatch {
    /// Lease/claim id shared by all tasks in this batch.
    pub claim_id: String,
    /// Claimed task payloads.
    pub tasks: Vec<ClaimPayload>,
    /// Pending task counts remaining after this claim.
    pub remaining_counts: TaskCounts,
}

/// Shared application service over `.nasca/state.db`.
///
/// The CLI and MCP server both delegate to this type so they emit identical
/// payloads.
///
/// # Workspace lifecycle
///
/// - [`App::init`] canonicalizes the repository root, opens/initializes
///   `.nasca/state.db`, and pins `repo_path`, the current git commit (empty
///   string when the repo is not a git repository or `git` fails), detected
///   built-in adapter ids, and `created_at` in the `meta` table. Re-running
///   `init` is idempotent: it updates the pinned metadata in place, preserves
///   the original `created_at`, and never touches `tasks`,
///   `verified_fragments`, or other workspace tables.
/// - [`App::open`] opens an existing workspace (creating the SQLite schema if
///   missing) without rewriting `meta`.
///
/// # Discovery and exclusions
///
/// [`App::discover`] parses `--include` strings into [`GlobPattern`]s
/// (empty/control-character patterns and patterns whose brace expansion
/// exceeds [`MAX_BRACE_EXPANSIONS`] return
/// [`AppError::InvalidGlobPattern`]), runs the built-in adapter registry, and
/// upserts schema tasks before route tasks in one transaction. Task ids are
/// deterministic (`schema:<name>`, `route:<METHOD> <path>`), and
/// `Store::enqueue_task` preserves an existing task's status and lease on
/// re-discovery.
///
/// Excluded routes are recorded as task rows with id
/// `exclude:<METHOD> <path>`, `kind = requeue`, `status = excluded`, and a
/// [`TaskPayload::Requeue`] payload whose `reason` is the adapter's exclusion
/// reason. They are never returned by [`App::next`] (which only claims
/// pending or stale-claimed rows) and can be counted with
/// `Store::list_tasks(None, Some(TaskStatus::Excluded))`.
///
/// # Claim priority and payload errors
///
/// [`App::next`] with an explicit kind filters to that kind. With `kind =
/// None` it claims in strict priority waves: schema tasks first, then routes,
/// then requeues, returning the first non-empty wave. Each claimed task is
/// assembled into a [`ClaimPayload`] with a fresh schema index built from
/// `verified_fragments` (falling back to the payload's stored index when no
/// verified schema fragments exist yet), lease metadata, source spans,
/// `source_kind`, and route `security`/`view_name` (plus requeue evidence for
/// requeue tasks). A malformed stored payload returns [`AppError::Payload`]
/// after releasing the whole claim batch back to `pending` via
/// [`Store::release_claim`], so valid co-claimed tasks are immediately
/// recoverable.
#[derive(Debug, Default)]
pub struct App {
    repo_root: Option<PathBuf>,
    store: Option<Store>,
}

impl App {
    /// Create an `App` rooted at `repo_root` without opening its workspace.
    ///
    /// Use [`App::open`] or [`App::init`] to get an app with a live store.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: Some(repo_root.into()),
            store: None,
        }
    }

    /// Open an existing workspace rooted at `repo_root`.
    ///
    /// The repository root is canonicalized and `<repo>/.nasca/state.db` is
    /// opened (creating/migrating the schema if necessary). Metadata is not
    /// rewritten; use [`App::init`] to pin or refresh it.
    pub fn open(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let store = Store::open_workspace(&repo_root)?;
        Ok(Self {
            repo_root: Some(repo_root),
            store: Some(store),
        })
    }

    /// Initialize (or re-initialize) the workspace rooted at `repo_root`.
    ///
    /// Writes the pinned metadata row (`repo_path`, `git_commit`,
    /// `adapters_json`, `created_at`) via [`Store::set_meta`]. Re-init updates
    /// metadata in place without clobbering tasks or verified fragments.
    pub fn init(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let mut store = Store::open_workspace(&repo_root)?;
        let existing_created_at = store.get_meta()?.map(|meta| meta.created_at);
        let registry = AdapterRegistry::with_builtin_adapters();
        let detected = registry.detect_all(&repo_root);
        let adapters_json = serde_json::to_string(&detected)?;
        let meta = Meta {
            repo_path: repo_root.to_string_lossy().into_owned(),
            git_commit: git_head(&repo_root),
            adapters_json,
            created_at: existing_created_at.unwrap_or_else(|| format_timestamp(unix_now())),
        };
        store.set_meta(&meta)?;
        Ok(Self {
            repo_root: Some(repo_root),
            store: Some(store),
        })
    }

    /// Return the repository root this app was initialized with, if any.
    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }

    /// Borrow the open state store, if this app was opened/initialized.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Mutably borrow the open state store, if this app was opened/initialized.
    pub fn store_mut(&mut self) -> Option<&mut Store> {
        self.store.as_mut()
    }

    fn require_store(&self) -> Result<&Store, AppError> {
        self.store
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }

    fn require_store_mut(&mut self) -> Result<&mut Store, AppError> {
        self.store
            .as_mut()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }

    /// Discover schemas, routes, and exclusions and enqueue them as tasks.
    ///
    /// `includes` are raw `--include` glob patterns; an invalid pattern
    /// returns [`AppError::InvalidGlobPattern`].
    pub fn discover(&mut self, includes: &[String]) -> Result<DiscoverSummary, AppError> {
        let patterns = parse_include_patterns(includes)?;
        self.discover_with_patterns(&patterns)
    }

    /// Discover using already-parsed glob patterns.
    pub fn discover_globs(
        &mut self,
        includes: &[GlobPattern],
    ) -> Result<DiscoverSummary, AppError> {
        self.discover_with_patterns(includes)
    }

    fn discover_with_patterns(
        &mut self,
        includes: &[GlobPattern],
    ) -> Result<DiscoverSummary, AppError> {
        let repo_root = self
            .repo_root
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
            .clone();
        // Fail fast on an un-opened workspace before running any adapter.
        self.require_store()?;
        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover(&repo_root, includes)?;

        let schema_inputs = schema_inputs_from_discovery(&discovery);
        let route_inputs = route_inputs_from_discovery(&discovery);
        let exclusion_tasks = discovery
            .exclusions
            .iter()
            .map(build_exclusion_task)
            .collect::<Result<Vec<_>, PayloadError>>()?;

        let fragments = self.require_store()?.list_verified_fragments()?;
        let schema_index = schema_index_from_verified_fragments(&fragments);

        let schema_tasks = build_schema_tasks(&schema_inputs, &schema_index)?;
        let route_tasks = build_route_tasks(&route_inputs, &schema_index)?;

        let summary = DiscoverSummary {
            adapters_used: discovery
                .adapters_used
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            schemas_enqueued: schema_tasks.len(),
            routes_enqueued: route_tasks.len(),
            exclusions: exclusion_tasks.len(),
            tasks_total: 0,
        };

        let store = self.require_store_mut()?;
        store.with_transaction(|tx| {
            for task in schema_tasks
                .iter()
                .chain(route_tasks.iter())
                .chain(exclusion_tasks.iter())
            {
                tx.enqueue_task(task)?;
            }
            Ok(())
        })?;
        let tasks_total = store.count_tasks()?;
        Ok(DiscoverSummary {
            tasks_total,
            ..summary
        })
    }

    /// Claim the next batch of tasks using the default five-minute lease and
    /// the system clock.
    ///
    /// With `kind = None`, schema tasks are claimed before routes, and routes
    /// before requeues (see [`App`] docs). The claim is strict-wave, not a
    /// cross-kind max-fill: the first priority kind with a claimable task
    /// supplies the whole batch (up to `batch`), even when fewer than `batch`
    /// tasks exist in that wave. Callers that want a mixed, full batch can
    /// issue separate `next(Some(kind), batch)` calls per kind.
    ///
    /// If any claimed task's payload fails validation, the whole claim batch
    /// is released back to `pending` (via [`Store::release_claim`]) before the
    /// error is returned, so a valid co-claimed task is immediately claimable
    /// again rather than waiting for lease expiry.
    pub fn next(&mut self, kind: Option<TaskKind>, batch: usize) -> Result<NextBatch, AppError> {
        self.next_at(kind, batch, DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Claim the next batch of tasks with an explicit lease TTL and clock for
    /// deterministic tests.
    pub fn next_at(
        &mut self,
        kind: Option<TaskKind>,
        batch: usize,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> Result<NextBatch, AppError> {
        let store = self.require_store_mut()?;
        let claim = match kind {
            Some(kind) => store.claim_batch_at(Some(kind), batch, lease_ttl_secs, now_secs)?,
            None => {
                let mut first_empty = None;
                let mut found = None;
                for priority in CLAIM_PRIORITY_KINDS {
                    let candidate =
                        store.claim_batch_at(Some(priority), batch, lease_ttl_secs, now_secs)?;
                    if !candidate.tasks.is_empty() {
                        found = Some(candidate);
                        break;
                    }
                    if first_empty.is_none() {
                        first_empty = Some(candidate);
                    }
                }
                found
                    .or(first_empty)
                    .expect("claim priority list always yields a batch")
            }
        };

        let fragments = store.list_verified_fragments()?;
        let fresh_index = schema_index_from_verified_fragments(&fragments);
        let override_index = if fresh_index.is_empty() {
            None
        } else {
            Some(fresh_index.as_slice())
        };

        let mut tasks = Vec::with_capacity(claim.tasks.len());
        for task in &claim.tasks {
            let mut payload = match build_claim_payload_with_schema_index(
                task,
                &claim.claim_id,
                override_index,
            ) {
                Ok(payload) => payload,
                Err(err) => {
                    store.release_claim(&claim.claim_id)?;
                    return Err(err.into());
                }
            };
            payload.lease_ttl_secs = Some(lease_ttl_secs);
            tasks.push(payload);
        }

        let remaining_counts = TaskCounts {
            schema: store
                .list_tasks(Some(TaskKind::Schema), Some(TaskStatus::Pending))?
                .len(),
            route: store
                .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Pending))?
                .len(),
            requeue: store
                .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Pending))?
                .len(),
            total: 0,
        };
        let remaining_counts = TaskCounts {
            total: remaining_counts.schema + remaining_counts.route + remaining_counts.requeue,
            ..remaining_counts
        };

        Ok(NextBatch {
            claim_id: claim.claim_id,
            tasks,
            remaining_counts,
        })
    }
}

fn git_head(repo: &Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.trim().to_owned()
        }
        _ => String::new(),
    }
}

fn parse_include_patterns(includes: &[String]) -> Result<Vec<GlobPattern>, AppError> {
    includes
        .iter()
        .map(|raw| {
            validate_glob_pattern(raw)?;
            Ok(GlobPattern::new(raw.clone()))
        })
        .collect()
}

fn validate_glob_pattern(pattern: &str) -> Result<(), AppError> {
    let invalid = |reason: &str| AppError::InvalidGlobPattern {
        pattern: pattern.to_owned(),
        reason: reason.to_owned(),
    };
    if pattern.trim().is_empty() {
        return Err(invalid("pattern is empty"));
    }
    if pattern.chars().any(char::is_control) {
        return Err(invalid("pattern contains a control character"));
    }
    if brace_alternatives_exceed(pattern, MAX_BRACE_EXPANSIONS) {
        return Err(invalid(&format!(
            "brace expansion exceeds {MAX_BRACE_EXPANSIONS} alternatives"
        )));
    }
    Ok(())
}

fn brace_alternatives_exceed(pattern: &str, limit: usize) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut budget = limit.saturating_add(1);
    let mut count = 0usize;
    expand_brace_count(&chars, &mut budget, &mut count);
    count > limit
}

fn expand_brace_count(pattern: &[char], budget: &mut usize, count: &mut usize) {
    if *budget == 0 {
        return;
    }
    let Some((open, close)) = find_brace_group(pattern) else {
        *budget -= 1;
        *count += 1;
        return;
    };
    let prefix = &pattern[..open];
    let content = &pattern[open + 1..close];
    let suffix = &pattern[close + 1..];
    for part in split_top_level_commas(content) {
        if *budget == 0 {
            return;
        }
        let mut combined = Vec::with_capacity(prefix.len() + part.len() + suffix.len());
        combined.extend_from_slice(prefix);
        combined.extend_from_slice(part);
        combined.extend_from_slice(suffix);
        expand_brace_count(&combined, budget, count);
    }
}

fn find_brace_group(pattern: &[char]) -> Option<(usize, usize)> {
    let mut start = 0;
    while start < pattern.len() {
        if pattern[start] == '\\' {
            start += 2;
            continue;
        }
        if pattern[start] != '{' {
            start += 1;
            continue;
        }
        let mut depth = 0usize;
        let mut index = start;
        while index < pattern.len() {
            match pattern[index] {
                '\\' => {
                    index += 2;
                    continue;
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, index));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        start += 1;
    }
    None
}

fn split_top_level_commas(content: &[char]) -> Vec<&[char]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut part_start = 0;
    let mut index = 0;
    while index < content.len() {
        match content[index] {
            '\\' => {
                index += 2;
                continue;
            }
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&content[part_start..index]);
                part_start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(&content[part_start.min(content.len())..]);
    parts
}

fn schema_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<SchemaTaskInput> {
    discovery
        .schemas
        .iter()
        .map(schema_input_from_adapter)
        .collect()
}

fn schema_input_from_adapter(schema: &AdapterSchema) -> SchemaTaskInput {
    SchemaTaskInput {
        name: schema.name.clone(),
        source_kind: schema.source_kind,
        discovery_source: schema.discovery_source,
        declaration_span: schema.declaration_span.clone(),
        property_spans: schema.property_spans.clone(),
    }
}

fn route_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<RouteTaskInput> {
    discovery
        .routes
        .iter()
        .map(|route| {
            let claim = &route.claim;
            RouteTaskInput {
                method: claim.method,
                path: claim.path.clone(),
                transport: claim.transport,
                discovery_source: claim.discovery_source,
                operation_citation: claim.operation_citation.clone(),
                handler_citation: Some(claim.handler_citation.clone()),
                nearby_schema_spans: claim.nearby_schema_spans.clone(),
                security: claim.security,
                view_name: claim.view_name.clone(),
            }
        })
        .collect()
}

fn build_exclusion_task(
    exclusion: &crate::adapters::AdapterExclusion,
) -> Result<Task, PayloadError> {
    let target_key = format!("{} {}", exclusion.method.as_str(), exclusion.path);
    let task_id = format!("exclude:{target_key}");
    let payload = TaskPayload::Requeue(RequeuePayload::new(
        task_id.clone(),
        target_key.clone(),
        exclusion.reason.clone(),
    ));
    let mut task = Task::pending(task_id, TaskKind::Requeue, target_key);
    task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
    task.status = TaskStatus::Excluded;
    task.payload_json = Some(payload.to_json()?);
    Ok(task)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use tempfile::tempdir;

    use super::*;
    use crate::core::fragment::SchemaFragment;
    use crate::io::store::TaskStatus;

    const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

    const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> axum::Json<RunSummary> {
    todo!()
}
"#;

    const AXUM_MULTI_SOURCE: &str = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/a", get(get_a))
        .route("/api/b", get(get_b))
}

async fn get_a() -> axum::Json<RunSummary> {
    todo!()
}

async fn get_b() -> axum::Json<RunSummary> {
    todo!()
}
"#;

    const PYTHON_HA_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"
    requires_auth = False

    async def get(self, request):
        return self.json({"message": "ok"})
"#;

    fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().expect("tempdir");
        for (rel, content) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&path, content).expect("write fixture");
        }
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn axum_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
    }

    fn python_ha_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("homeassistant/components/api/views.py", PYTHON_HA_SOURCE)])
    }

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
            Some(span(
                "sim/src/server.rs",
                480,
                "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>",
            )),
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
                Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                BTreeMap::from([(
                    "CreateRunRequest".to_owned(),
                    span("sim/src/domain.rs", 90, "pub struct CreateRunRequest {}"),
                )]),
            ),
            schema_index: index,
            security: None,
            view_name: None,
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
        assert_eq!(claim.source_kind, None, "route tasks carry no source kind");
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
        assert_eq!(claim.source_kind, Some(SourceKind::DeterministicStatic));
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
    fn requeue_payload_roundtrips_documented_shape() {
        let full = TaskPayload::Requeue(RequeuePayload {
            http_status: Some(418),
            response_json: Some("{\"error\":\"teapot\"}".to_owned()),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        });
        let json = full.to_json().expect("serialize");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("json value"),
            serde_json::json!({
                "kind": "requeue",
                "task_id": "requeue:POST /api/runs",
                "target_key": "POST /api/runs",
                "reason": "unexpectedStatus",
                "http_status": 418,
                "response_json": "{\"error\":\"teapot\"}",
            })
        );
        assert_eq!(TaskPayload::from_json(&json).expect("deserialize"), full);
        assert_eq!(full.kind(), TaskKind::Requeue);
        assert_eq!(full.task_id(), "requeue:POST /api/runs");

        // Minimal payload: optional evidence fields are omitted, not null.
        let minimal = TaskPayload::Requeue(RequeuePayload::new(
            "requeue:GET /health",
            "GET /health",
            "missing-operation-description",
        ));
        let json = minimal.to_json().expect("serialize");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("value"),
            serde_json::json!({
                "kind": "requeue",
                "task_id": "requeue:GET /health",
                "target_key": "GET /health",
                "reason": "missing-operation-description",
            })
        );
        assert_eq!(TaskPayload::from_json(&json).expect("parse"), minimal);
    }

    #[test]
    fn claim_payload_passes_through_requeue_payload_json() {
        let mut store = Store::open(":memory:").expect("open store");
        let index = schema_index();
        let mut with_payload = Task::pending(
            "requeue:POST /api/runs",
            TaskKind::Requeue,
            "POST /api/runs",
        );
        with_payload.discovery_source = Some("agent_registered".to_owned());
        let requeue = RequeuePayload {
            source_spans: TaskSourceSpans::for_route(
                span(
                    "sim/src/server.rs",
                    334,
                    ".route(\"/api/runs\", post(post_run))",
                ),
                Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                BTreeMap::new(),
            ),
            schema_index: index.clone(),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        };
        with_payload.payload_json = Some(TaskPayload::Requeue(requeue).to_json().expect("json"));
        store.enqueue_task(&with_payload).expect("enqueue");
        store
            .enqueue_task(&Task::pending(
                "requeue:GET /health",
                TaskKind::Requeue,
                "GET /health",
            ))
            .expect("enqueue bare");

        let batch = store
            .claim_batch_at(Some(TaskKind::Requeue), 2, 300, 1_000)
            .expect("claim requeues");
        assert_eq!(batch.tasks.len(), 2);

        // With a payload: spans, schema index, and transport-free metadata
        // pass through.
        let claim = build_claim_payload(&batch.tasks[0], &batch.claim_id).expect("claim payload");
        assert_eq!(claim.kind, TaskKind::Requeue);
        assert_eq!(claim.target_key, "POST /api/runs");
        assert_eq!(claim.transport, None);
        assert_eq!(claim.source_kind, None);
        assert_eq!(
            claim.discovery_source,
            Some(DiscoverySource::AgentRegistered)
        );
        assert_eq!(
            claim.source_spans.route_span,
            Some(span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", post(post_run))"
            ))
        );
        assert_eq!(claim.schema_index, index);
        assert_eq!(
            claim.requeue,
            Some(RequeuePayload {
                source_spans: TaskSourceSpans::for_route(
                    span(
                        "sim/src/server.rs",
                        334,
                        ".route(\"/api/runs\", post(post_run))",
                    ),
                    Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                    BTreeMap::new(),
                ),
                schema_index: index,
                ..RequeuePayload::new(
                    "requeue:POST /api/runs",
                    "POST /api/runs",
                    "unexpectedStatus",
                )
            })
        );

        // Without a payload (legacy requeue rows): empty spans and index.
        let bare = build_claim_payload(&batch.tasks[1], &batch.claim_id).expect("bare claim");
        assert_eq!(bare.kind, TaskKind::Requeue);
        assert_eq!(bare.source_spans, TaskSourceSpans::default());
        assert!(bare.schema_index.is_empty());
        assert_eq!(bare.requeue, None);
    }

    #[test]
    fn claim_payload_rejects_requeue_target_key_mismatch() {
        let mut task = Task::pending("requeue:POST /api/runs", TaskKind::Requeue, "POST /other");
        task.payload_json = Some(
            TaskPayload::Requeue(RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            ))
            .to_json()
            .expect("json"),
        );
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("target_key")
        ));
    }

    #[test]
    fn claim_payload_rejects_route_transport_mismatch() {
        let input = route_input(Method::Post, "/api/runs");
        let mut task = build_route_task(&input, &[]).expect("build route");
        task.transport = Some("sse".to_owned());
        assert!(matches!(
            build_claim_payload(&task, "claim-1"),
            Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("transport")
        ));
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
        bad_handler.handler_citation = Some(span("sim/src/server.rs", 480, ""));
        assert!(matches!(
            build_route_task(&bad_handler, &[]),
            Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
                if pointer == "handler_citation"
        ));

        // A route task without a handler citation is valid and carries no
        // fabricated handler span.
        let mut no_handler = route_input(Method::Post, "/api/runs");
        no_handler.handler_citation = None;
        let task = build_route_task(&no_handler, &[]).expect("build without handler");
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
            .expect("parse payload");
        assert_eq!(payload.source_spans().handler_span, None);
        assert!(payload.source_spans().route_span.is_some());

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
    fn route_payload_carries_security_hint_and_view_name() {
        let input = route_input(Method::Get, "/api/status")
            .with_security_hint(SecurityHint {
                requires_auth: false,
            })
            .with_view_name("api:status");
        let task = build_route_task(&input, &[]).expect("build route task");
        let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
            .expect("parse payload");
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(
            route.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(route.view_name.as_deref(), Some("api:status"));

        let json = task.payload_json.expect("payload json");
        assert!(json.contains("\"requires_auth\":false"));
        assert!(json.contains("\"view_name\":\"api:status\""));

        // Absent metadata is omitted from the wire shape.
        let plain =
            build_route_task(&route_input(Method::Get, "/health"), &[]).expect("build plain route");
        let plain_json = plain.payload_json.expect("payload json");
        assert!(!plain_json.contains("requires_auth"));
        assert!(!plain_json.contains("view_name"));
    }

    #[test]
    fn verified_fragment_from_draft_sets_kind_target_and_count() {
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(&schema_fragment, "{}", 3, "2026-01-01T00:00:00Z")
            .expect("verified fragment row");
        assert_eq!(row.task_id, "schema:RunSummary");
        assert_eq!(row.kind, FragmentKind::Schema.as_str());
        assert_eq!(row.target_key, "RunSummary");
        assert_eq!(row.kept_element_count, 3);
        assert_eq!(row.evidence_json, "{}");
        assert_eq!(row.updated_at, "2026-01-01T00:00:00Z");
        assert_eq!(
            serde_json::from_str::<DraftFragment>(&row.fragment_json).expect("roundtrip"),
            schema_fragment
        );
    }

    #[test]
    fn init_pins_canonical_repo_adapters_and_metadata() {
        let (_dir, repo) = axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let canonical = fs::canonicalize(&repo).expect("canonicalize repo");
        assert_eq!(app.repo_root(), Some(canonical.as_path()));
        assert!(canonical.join(".nasca").join("state.db").is_file());

        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("get meta")
            .expect("meta row");
        assert_eq!(meta.repo_path, canonical.to_string_lossy());
        assert_eq!(meta.git_commit, git_head(&canonical));
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters json"),
            vec!["rust-axum".to_owned()]
        );
        assert!(
            meta.created_at.ends_with('Z') && meta.created_at.len() == 20,
            "unexpected timestamp {:?}",
            meta.created_at
        );
    }

    #[test]
    fn init_records_git_commit_when_git_is_available() {
        let (_dir, repo) = axum_repo();
        let git_ok = Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        if !git_ok {
            return;
        }
        let init = Command::new("git").args(["init", "-q"]).arg(&repo).status();
        if !init.is_ok_and(|status| status.success()) {
            return;
        }
        for args in [
            vec![
                "-C",
                repo.to_str().expect("utf8 repo"),
                "config",
                "user.email",
                "test@example.com",
            ],
            vec![
                "-C",
                repo.to_str().expect("utf8 repo"),
                "config",
                "user.name",
                "Test",
            ],
            vec!["-C", repo.to_str().expect("utf8 repo"), "add", "-A"],
            vec![
                "-C",
                repo.to_str().expect("utf8 repo"),
                "commit",
                "-q",
                "-m",
                "initial",
            ],
        ] {
            let ok = Command::new("git")
                .args(args)
                .output()
                .is_ok_and(|output| output.status.success());
            if !ok {
                return;
            }
        }
        let head = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("rev-parse");
        if !head.status.success() {
            return;
        }
        let expected = String::from_utf8_lossy(&head.stdout).trim().to_owned();
        assert_eq!(expected.len(), 40);

        let app = App::init(&repo).expect("init git repo");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("get meta")
            .expect("meta row");
        assert_eq!(meta.git_commit, expected);
    }

    #[test]
    fn init_is_idempotent_and_preserves_tasks_and_fragments() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
        let claimed_task_id = batch.tasks[0].task_id.clone();
        let claim_id = batch.claim_id.clone();

        let schema_claim = &batch.tasks[0];
        let schema_fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: schema_claim
                .source_spans
                .declaration_span
                .clone()
                .expect("declaration span"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(&schema_fragment, "{}", 1, "2026-01-01T00:00:00Z")
            .expect("verified fragment row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert fragment");

        let first_meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        let task_count = app.store().expect("store").count_tasks().expect("count");
        let fragment_count = app
            .store()
            .expect("store")
            .count_verified_fragments()
            .expect("fragment count");

        let app = App::init(&repo).expect("re-init workspace");
        let second_meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(second_meta.created_at, first_meta.created_at);
        assert_eq!(second_meta.repo_path, first_meta.repo_path);
        assert_eq!(
            app.store().expect("store").count_tasks().expect("count"),
            task_count
        );
        assert_eq!(
            app.store()
                .expect("store")
                .count_verified_fragments()
                .expect("fragment count"),
            fragment_count
        );
        let task = app
            .store()
            .expect("store")
            .get_task(&claimed_task_id)
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
        assert!(
            app.store()
                .expect("store")
                .get_verified_fragment("schema:RunSummary")
                .expect("get fragment")
                .is_some()
        );
    }

    #[test]
    fn discover_enqueues_schema_then_routes_and_records_exclusions() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let summary = app.discover(&[]).expect("discover");

        assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);
        assert_eq!(summary.exclusions, 1);
        assert_eq!(
            summary.tasks_total,
            app.store().expect("store").count_tasks().expect("count")
        );
        assert_eq!(summary.tasks_total, 3);

        let tasks = app
            .store()
            .expect("store")
            .list_tasks(None, None)
            .expect("list tasks");
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "schema:RunSummary",
                "route:GET /api/runs",
                "exclude:GET /operator",
            ]
        );
        let schema_task = &tasks[0];
        assert_eq!(schema_task.kind, TaskKind::Schema);
        assert_eq!(schema_task.target_key, "RunSummary");
        assert_eq!(schema_task.status, TaskStatus::Pending);
        assert_eq!(
            schema_task.discovery_source.as_deref(),
            Some("adapter_static")
        );
        assert_eq!(schema_task.transport, None);

        let route_task = &tasks[1];
        assert_eq!(route_task.kind, TaskKind::Route);
        assert_eq!(route_task.target_key, "GET /api/runs");
        assert_eq!(route_task.transport.as_deref(), Some("http"));
        assert_eq!(
            route_task.discovery_source.as_deref(),
            Some("adapter_static")
        );

        let schema_payload =
            TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
                .expect("parse schema payload");
        let TaskPayload::Schema(schema) = schema_payload else {
            panic!("expected schema payload");
        };
        assert_eq!(schema.schema_name, "RunSummary");
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
        assert!(
            schema
                .source_spans
                .declaration_span
                .as_ref()
                .expect("declaration span")
                .snippet
                .contains("struct RunSummary")
        );
        assert!(schema.source_spans.property_spans.contains_key("id"));
        assert!(schema.schema_index.is_empty());

        let route_payload =
            TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
                .expect("parse route payload");
        let TaskPayload::Route(route) = route_payload else {
            panic!("expected route payload");
        };
        assert_eq!(route.method, Method::Get);
        assert_eq!(route.path, "/api/runs");
        assert_eq!(route.transport, Transport::Http);
        let route_span = route.source_spans.route_span.expect("route span");
        assert!(route_span.snippet.contains("/api/runs"));
        let handler_span = route.source_spans.handler_span.expect("handler span");
        assert!(handler_span.snippet.contains("get_runs"));

        let excluded = app
            .store()
            .expect("store")
            .list_tasks(None, Some(TaskStatus::Excluded))
            .expect("list excluded");
        assert_eq!(excluded.len(), 1);
        assert_eq!(excluded[0].id, "exclude:GET /operator");
        assert_eq!(excluded[0].target_key, "GET /operator");
        assert_eq!(excluded[0].status, TaskStatus::Excluded);
        let payload = TaskPayload::from_json(
            excluded[0]
                .payload_json
                .as_deref()
                .expect("exclusion payload"),
        )
        .expect("parse exclusion payload");
        let TaskPayload::Requeue(requeue) = payload else {
            panic!("expected requeue-shaped exclusion payload");
        };
        assert_eq!(requeue.reason, "route_service");
        assert_eq!(requeue.target_key, "GET /operator");
    }

    #[test]
    fn discover_supports_python_ha_fixture_and_route_metadata() {
        let (_dir, repo) = python_ha_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters"),
            vec!["python-ha".to_owned()]
        );

        let summary = app.discover(&[]).expect("discover");
        assert_eq!(summary.adapters_used, vec!["python-ha".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);
        assert_eq!(summary.exclusions, 0);

        let schema_task = app
            .store()
            .expect("store")
            .get_task("schema:RunSummary")
            .expect("get schema")
            .expect("schema task");
        assert_eq!(schema_task.kind, TaskKind::Schema);
        let route_task = app
            .store()
            .expect("store")
            .get_task("route:GET /api/status")
            .expect("get route")
            .expect("route task");
        let payload =
            TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
                .expect("parse route payload");
        let TaskPayload::Route(route) = payload else {
            panic!("expected route payload");
        };
        assert_eq!(
            route.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(route.view_name.as_deref(), Some("api:status"));
        assert!(
            route
                .source_spans
                .handler_span
                .expect("handler span")
                .snippet
                .contains("async def get")
        );
    }

    #[test]
    fn discover_is_idempotent_and_preserves_existing_status() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let first = app.discover(&[]).expect("discover");
        let claimed = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
        let claim_id = claimed.claim_id;
        let task_id = claimed.tasks[0].task_id.clone();

        let second = app.discover(&[]).expect("discover again");
        assert_eq!(second.adapters_used, first.adapters_used);
        assert_eq!(second.schemas_enqueued, first.schemas_enqueued);
        assert_eq!(second.routes_enqueued, first.routes_enqueued);
        assert_eq!(second.exclusions, first.exclusions);
        assert_eq!(second.tasks_total, first.tasks_total);
        assert_eq!(
            app.store().expect("store").count_tasks().expect("count"),
            first.tasks_total
        );

        let task = app
            .store()
            .expect("store")
            .get_task(&task_id)
            .expect("get task")
            .expect("task");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
        let excluded = app
            .store()
            .expect("store")
            .list_tasks(None, Some(TaskStatus::Excluded))
            .expect("excluded");
        assert_eq!(excluded.len(), 1);
    }

    #[test]
    fn discover_rejects_invalid_include_patterns() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");

        let empty = app
            .discover(&["   ".to_owned()])
            .expect_err("empty include");
        assert!(matches!(
            empty,
            AppError::InvalidGlobPattern { ref pattern, .. } if pattern == "   "
        ));
        let control = app
            .discover(&["src/**\n".to_owned()])
            .expect_err("control include");
        assert!(matches!(control, AppError::InvalidGlobPattern { .. }));
        let pathological = format!("{}/x.rs", "{a,b}".repeat(15));
        let too_many = app
            .discover(std::slice::from_ref(&pathological))
            .expect_err("brace overflow");
        assert!(matches!(too_many, AppError::InvalidGlobPattern { .. }));

        // Valid includes still work and are forwarded to adapters.
        let summary = app.discover(&["src/**".to_owned()]).expect("valid include");
        assert_eq!(summary.routes_enqueued, 1);
        let none = App::init(&repo)
            .expect("init")
            .discover(&["docs/**".to_owned()])
            .expect("non-matching include");
        assert_eq!(none.schemas_enqueued, 0);
        assert_eq!(none.routes_enqueued, 0);
    }

    #[test]
    fn next_claims_schema_wave_before_routes_with_spans_and_schema_index() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let schema_task = app
            .store()
            .expect("store")
            .get_task("schema:RunSummary")
            .expect("get schema")
            .expect("schema task");
        let schema_payload =
            TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
                .expect("parse schema payload");
        let TaskPayload::Schema(schema) = schema_payload else {
            panic!("expected schema payload");
        };
        let fragment = DraftFragment::Schema(SchemaFragment {
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: schema
                .source_spans
                .declaration_span
                .clone()
                .expect("declaration span"),
            description: None,
            properties: BTreeMap::new(),
        });
        let row = verified_fragment_from_draft(&fragment, "{}", 1, "2026-01-01T00:00:00Z")
            .expect("verified fragment row");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert fragment");

        let first = app.next(None, 10).expect("first next");
        assert_eq!(first.tasks.len(), 1);
        assert_eq!(first.tasks[0].kind, TaskKind::Schema);
        assert_eq!(first.tasks[0].task_id, "schema:RunSummary");
        assert_eq!(first.tasks[0].claim_id, first.claim_id);
        assert!(first.tasks[0].claimed_at.is_some());
        assert_eq!(first.tasks[0].lease_ttl_secs, Some(DEFAULT_LEASE_TTL_SECS));
        assert_eq!(
            first.tasks[0].source_kind,
            Some(SourceKind::DeterministicStatic)
        );
        assert!(
            first.tasks[0]
                .source_spans
                .declaration_span
                .as_ref()
                .expect("declaration span")
                .snippet
                .contains("RunSummary")
        );
        assert_eq!(first.tasks[0].schema_index.len(), 1);
        assert_eq!(first.tasks[0].schema_index[0].name, "RunSummary");
        assert_eq!(first.remaining_counts.schema, 0);
        assert_eq!(first.remaining_counts.route, 1);

        let second = app.next(None, 10).expect("second next");
        assert_eq!(second.tasks.len(), 1);
        assert_eq!(second.tasks[0].kind, TaskKind::Route);
        assert_eq!(second.tasks[0].task_id, "route:GET /api/runs");
        assert_eq!(second.tasks[0].transport, Some(Transport::Http));
        assert_eq!(second.tasks[0].schema_index.len(), 1);
        assert!(
            second.tasks[0]
                .source_spans
                .handler_span
                .as_ref()
                .expect("handler span")
                .snippet
                .contains("get_runs")
        );
        assert_eq!(second.remaining_counts.total, 0);

        let third = app.next(None, 10).expect("third next");
        assert!(third.tasks.is_empty());
        assert_eq!(third.remaining_counts.total, 0);
    }

    #[test]
    fn next_respects_batch_limit_and_kind_filter() {
        let (_dir, repo) = write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", AXUM_MULTI_SOURCE),
        ]);
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let routes = app.next(Some(TaskKind::Route), 1).expect("one route");
        assert_eq!(routes.tasks.len(), 1);
        assert_eq!(routes.tasks[0].kind, TaskKind::Route);
        let rest = app
            .next(Some(TaskKind::Route), 10)
            .expect("remaining routes");
        assert_eq!(rest.tasks.len(), 1);
        assert_eq!(rest.tasks[0].kind, TaskKind::Route);
        assert_ne!(routes.tasks[0].task_id, rest.tasks[0].task_id);

        let schema = app.next(Some(TaskKind::Schema), 10).expect("schema");
        assert_eq!(schema.tasks.len(), 1);
        assert_eq!(schema.tasks[0].kind, TaskKind::Schema);

        let requeue = app.next(Some(TaskKind::Requeue), 10).expect("requeue");
        assert!(requeue.tasks.is_empty());
    }

    #[test]
    fn next_reports_malformed_payloads_and_target_mismatches() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
        malformed.payload_json = Some("{not json".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&malformed)
            .expect("enqueue malformed");
        let err = app
            .next(Some(TaskKind::Route), 1)
            .expect_err("malformed payload");
        assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

        let (_route_dir, route_repo) = axum_repo();
        let mut route_app = App::init(&route_repo).expect("init route workspace");
        let mut mismatch = build_route_task(&route_input(Method::Post, "/api/runs"), &[])
            .expect("build route task");
        mismatch.target_key = "POST /other".to_owned();
        route_app
            .store_mut()
            .expect("store")
            .enqueue_task(&mismatch)
            .expect("enqueue mismatch");
        let err = route_app
            .next(Some(TaskKind::Route), 1)
            .expect_err("target mismatch");
        assert!(matches!(
            err,
            AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
                if reason.contains("target_key")
        ));

        let (_schema_dir, schema_repo) = axum_repo();
        let mut schema_app = App::init(&schema_repo).expect("init schema workspace");
        let mut schema_mismatch =
            build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
        schema_mismatch.target_key = "Other".to_owned();
        schema_app
            .store_mut()
            .expect("store")
            .enqueue_task(&schema_mismatch)
            .expect("enqueue schema mismatch");
        let err = schema_app
            .next(Some(TaskKind::Schema), 1)
            .expect_err("schema target mismatch");
        assert!(matches!(
            err,
            AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
                if reason.contains("target_key")
        ));
    }

    #[test]
    fn next_concurrent_apps_never_double_claim() {
        let (_dir, repo) = write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", AXUM_MULTI_SOURCE),
        ]);
        let mut setup = App::init(&repo).expect("init workspace");
        setup.discover(&[]).expect("discover");
        let total_tasks = setup.store().expect("store").count_tasks().expect("count");
        assert_eq!(total_tasks, 3);

        let app_a = App::open(&repo).expect("open a");
        let app_b = App::open(&repo).expect("open b");
        let barrier = Arc::new(Barrier::new(2));
        let barrier_a = Arc::clone(&barrier);
        let barrier_b = Arc::clone(&barrier);
        let handle_a = thread::spawn(move || {
            let mut app = app_a;
            barrier_a.wait();
            app.next(None, 2)
                .expect("next a")
                .tasks
                .into_iter()
                .map(|task| task.task_id)
                .collect::<Vec<_>>()
        });
        let handle_b = thread::spawn(move || {
            let mut app = app_b;
            barrier_b.wait();
            app.next(None, 2)
                .expect("next b")
                .tasks
                .into_iter()
                .map(|task| task.task_id)
                .collect::<Vec<_>>()
        });
        let claimed_a = handle_a.join().expect("join a");
        let claimed_b = handle_b.join().expect("join b");
        let mut union: std::collections::HashSet<String> = claimed_a.iter().cloned().collect();
        for id in &claimed_b {
            assert!(union.insert(id.clone()), "task {id} was double-claimed");
        }
        assert_eq!(union.len(), total_tasks);
    }

    #[test]
    fn next_at_reclaims_stale_lease() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");
        let first = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_000)
            .expect("claim");
        assert_eq!(first.tasks.len(), 1);
        let early = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_299)
            .expect("still leased");
        assert!(early.tasks.is_empty());
        let reclaimed = app
            .next_at(Some(TaskKind::Schema), 1, 300, 1_300)
            .expect("reclaim");
        assert_eq!(reclaimed.tasks.len(), 1);
        assert_eq!(reclaimed.tasks[0].task_id, first.tasks[0].task_id);
        assert_ne!(reclaimed.claim_id, first.claim_id);
    }

    #[test]
    fn next_none_claims_requeue_as_third_wave_with_evidence() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        app.discover(&[]).expect("discover");

        let requeue = RequeuePayload {
            http_status: Some(418),
            response_json: Some("{\"error\":\"teapot\"}".to_owned()),
            hygiene_finding: Some("missing-operation-description".to_owned()),
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        };
        let mut task = Task::pending(
            "requeue:POST /api/runs",
            TaskKind::Requeue,
            "POST /api/runs",
        );
        task.discovery_source = Some("agent_registered".to_owned());
        task.payload_json = Some(
            TaskPayload::Requeue(requeue.clone())
                .to_json()
                .expect("json"),
        );
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("enqueue requeue");

        let schema = app.next(None, 10).expect("schema wave");
        assert_eq!(schema.tasks.len(), 1);
        assert_eq!(schema.tasks[0].kind, TaskKind::Schema);
        let route = app.next(None, 10).expect("route wave");
        assert_eq!(route.tasks.len(), 1);
        assert_eq!(route.tasks[0].kind, TaskKind::Route);
        let requeue_batch = app.next(None, 10).expect("requeue wave");
        assert_eq!(requeue_batch.tasks.len(), 1);
        let claim = &requeue_batch.tasks[0];
        assert_eq!(claim.kind, TaskKind::Requeue);
        assert_eq!(claim.task_id, "requeue:POST /api/runs");
        assert_eq!(claim.requeue, Some(requeue));
        let evidence = claim.requeue.as_ref().expect("requeue evidence");
        assert_eq!(evidence.reason, "unexpectedStatus");
        assert_eq!(evidence.http_status, Some(418));
        assert_eq!(
            evidence.response_json.as_deref(),
            Some("{\"error\":\"teapot\"}")
        );
        assert_eq!(
            evidence.hygiene_finding.as_deref(),
            Some("missing-operation-description")
        );
        assert_eq!(
            claim.discovery_source,
            Some(DiscoverySource::AgentRegistered)
        );
        assert_eq!(requeue_batch.remaining_counts.total, 0);

        let json = claim.to_json().expect("claim json");
        assert!(json.contains("\"http_status\":418"));
        assert!(json.contains("missing-operation-description"));

        let route_json = route.tasks[0].to_json().expect("route claim json");
        assert!(!route_json.contains("\"requeue\""));
    }

    #[test]
    fn next_releases_claim_on_malformed_payload_for_immediate_recovery() {
        let (_dir, repo) = axum_repo();
        let mut app = App::init(&repo).expect("init workspace");

        let valid = build_route_task(&route_input(Method::Post, "/api/runs"), &[])
            .expect("build valid route task");
        app.store_mut()
            .expect("store")
            .enqueue_task(&valid)
            .expect("enqueue valid");
        let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
        malformed.payload_json = Some("{not json".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&malformed)
            .expect("enqueue malformed");

        let err = app
            .next(Some(TaskKind::Route), 2)
            .expect_err("malformed payload poisons batch");
        assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

        for task_id in ["route:POST /api/runs", "route:GET /bad"] {
            let task = app
                .store()
                .expect("store")
                .get_task(task_id)
                .expect("get task")
                .expect("task row");
            assert_eq!(task.status, TaskStatus::Pending, "task {task_id}");
            assert_eq!(task.claim_id, None, "task {task_id}");
            assert_eq!(task.claimed_at, None, "task {task_id}");
        }

        let recovered = app
            .next(Some(TaskKind::Route), 1)
            .expect("valid task recoverable immediately");
        assert_eq!(recovered.tasks.len(), 1);
        assert_eq!(recovered.tasks[0].task_id, "route:POST /api/runs");
    }

    #[test]
    fn init_leaves_git_commit_empty_for_non_git_repo() {
        let (_dir, repo) = axum_repo();
        let app = App::init(&repo).expect("init workspace");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("meta row");
        assert_eq!(meta.git_commit, "");
    }

    #[test]
    fn unopened_workspace_is_rejected_before_adapter_discovery() {
        let (_dir, repo) = axum_repo();
        let mut app = App::new(&repo);
        let err = app.discover(&[]).expect_err("workspace not open");
        assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
        let err = app.next(None, 1).expect_err("workspace not open");
        assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
    }
}
