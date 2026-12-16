//! Citation-gated `register-route` fallback adapter.
//!
//! See `docs/implementation.md`, section 4 ("Fallback") and issue #48.
//!
//! The fallback lets an agent register a route missed by deterministic
//! adapters (unsupported frameworks or dynamically computed routes). It is
//! always citation-gated: the operation citation must pass the full rule-5
//! gate through [`CitationReader::verify_element_citation`] with an
//! [`AnchorTarget::Operation`] anchor, and the fallback never overrides an
//! identical canonical `(Method, Path)` already discovered by a deterministic
//! adapter (`core::discovery` gives `AdapterStatic` precedence over
//! `AgentRegistered`).

use std::fmt;

use crate::adapters::{route_key, validate_route_path};
use crate::core::citation::{DropReason, SourceKind};
use crate::core::discovery::{
    Candidate, DiscoveredRoute, DiscoverySource, Method, RouteKey, Transport,
};
use crate::core::evidence::ElementKind;
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationCheck, CitationFailure, CitationReader, ElementRequest,
    ElementResult,
};

/// Which citation of a fallback route failed verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CitedElement {
    /// The route-registration citation (operation anchor).
    Operation,
    /// The optional handler citation (rules 1–4 only).
    Handler,
}

impl CitedElement {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operation => "operation",
            Self::Handler => "handler",
        }
    }
}

/// A request to register one fallback route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterRouteRequest {
    /// HTTP method (canonical enum; parse raw strings with
    /// [`Self::parse`]).
    pub method: Method,
    /// Raw route path, must start with `/`.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Citation of the route registration / router declaration.
    pub operation_citation: Citation,
    /// Optional citation of the handler declaration.
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteRequest {
    /// Construct a request with an operation citation and no handler citation.
    #[must_use]
    pub fn new(
        method: Method,
        path: impl Into<String>,
        transport: Transport,
        operation_citation: Citation,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            operation_citation,
            handler_citation: None,
        }
    }

    /// Attach an optional handler citation.
    #[must_use]
    pub fn with_handler_citation(mut self, citation: Citation) -> Self {
        self.handler_citation = Some(citation);
        self
    }

    /// Parse and validate a request from raw strings.
    ///
    /// `method` is parsed case-insensitively (canonicalized to uppercase
    /// through [`Method`]); `path` must be non-empty, start with `/`, and
    /// contain no whitespace or control characters.
    pub fn parse(
        method: &str,
        path: &str,
        transport: Transport,
        operation_citation: Citation,
    ) -> Result<Self, RegisterRouteError> {
        let method = Method::parse(method).map_err(|_| RegisterRouteError::InvalidMethod {
            value: method.to_owned(),
        })?;
        validate_route_path(path)?;
        Ok(Self {
            method,
            path: path.to_owned(),
            transport,
            operation_citation,
            handler_citation: None,
        })
    }

    /// Canonical route key (see [`crate::adapters::route_key`]).
    #[must_use]
    pub fn route_key(&self) -> RouteKey {
        route_key(self.method, &self.path)
    }

    /// Task id (`route:METHOD /path`) matching `app::build_route_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("route:{} {}", self.method.as_str(), self.path)
    }
}

/// Verification results for one fallback route, produced by
/// [`verify_route_citations`].
///
/// The verification is bound to the request it was produced for: it carries
/// the verified task id and citations, and [`register_verified_route`] rejects
/// a verification whose task id or citations do not match the request being
/// registered. Fields are private so a verification can only be obtained by
/// running the citation gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteVerification {
    task_id: String,
    operation_citation: Citation,
    handler_citation: Option<Citation>,
    operation: ElementResult,
    handler: Option<CitationCheck>,
}

impl RouteVerification {
    /// Task id (`route:METHOD /path`) the verification was produced for.
    #[must_use]
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Operation citation the verification was produced for.
    #[must_use]
    pub fn operation_citation(&self) -> &Citation {
        &self.operation_citation
    }

    /// Handler citation the verification was produced for, if any.
    #[must_use]
    pub fn handler_citation(&self) -> Option<&Citation> {
        self.handler_citation.as_ref()
    }

    /// Operation citation gate result.
    #[must_use]
    pub fn operation(&self) -> &ElementResult {
        &self.operation
    }

    /// Handler rules 1–4 check, if a handler citation was verified.
    #[must_use]
    pub fn handler(&self) -> Option<&CitationCheck> {
        self.handler.as_ref()
    }

    /// Whether the operation citation passed the gate.
    #[must_use]
    pub fn operation_kept(&self) -> bool {
        self.operation.is_kept()
    }

    /// Whether the optional handler check passed (`true` when absent).
    #[must_use]
    pub fn handler_passed(&self) -> bool {
        self.handler.as_ref().is_none_or(CitationCheck::passed)
    }
}

/// Result of registering a fallback route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterRouteResult {
    /// The `AgentRegistered` candidate claim.
    pub candidate: Candidate,
    /// The merged-route view of `candidate` (`Cited` evidence, `Pending`
    /// gate).
    pub route: DiscoveredRoute,
    /// The validated raw route path from the request.
    pub path: String,
    /// The verified operation citation.
    pub operation_citation: Citation,
    /// The verified handler citation, if one was supplied.
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteResult {
    /// Task id (`route:METHOD /path`) matching `app::build_route_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("route:{} {}", self.candidate.key.method.as_str(), self.path)
    }
}

/// Error returned when a fallback route cannot be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterRouteError {
    /// The method spelling is not a recognised HTTP method.
    InvalidMethod {
        /// The rejected spelling.
        value: String,
    },
    /// The route path is empty, relative, or contains whitespace/control
    /// characters.
    InvalidPath {
        /// The rejected path.
        path: String,
    },
    /// A deterministic adapter already discovered the same canonical
    /// `(Method, Path)`; the fallback never overrides it.
    OverridesDeterministicRoute {
        /// HTTP method of the rejected route.
        method: Method,
        /// Raw path of the rejected route.
        path: String,
        /// Transport the deterministic adapter reported.
        existing_transport: Transport,
    },
    /// The agent already registered the same canonical `(Method, Path)`.
    DuplicateAgentRegisteredRoute {
        /// HTTP method of the duplicate route.
        method: Method,
        /// Raw path of the duplicate route.
        path: String,
    },
    /// The citation failed the deterministic citation gate.
    CitationFailed {
        /// Which citation failed.
        which: CitedElement,
        /// Exact core drop reason.
        drop_reason: DropReason,
        /// Concrete gate failure detail, when available.
        failure: Option<CitationFailure>,
    },
    /// Pre-verified citation results were produced for a different request
    /// (different task id, operation citation, or handler citation).
    VerificationMismatch {
        /// Field that disagreed (`"task_id"`, `"operation_citation"`, or
        /// `"handler_citation"`).
        field: &'static str,
        /// Value from the request being registered.
        expected: String,
        /// Value from the verification.
        actual: String,
    },
}

impl fmt::Display for RegisterRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMethod { value } => write!(f, "invalid HTTP method {value:?}"),
            Self::InvalidPath { path } => write!(
                f,
                "invalid route path {path:?}: must start with '/' and contain no whitespace or \
                 control characters"
            ),
            Self::OverridesDeterministicRoute {
                method,
                path,
                existing_transport,
            } => write!(
                f,
                "route {} {} is already discovered deterministically by an adapter (transport \
                 {}) and cannot be overridden by register-route",
                method.as_str(),
                path,
                existing_transport.as_str()
            ),
            Self::DuplicateAgentRegisteredRoute { method, path } => write!(
                f,
                "route {} {} is already registered by the agent",
                method.as_str(),
                path
            ),
            Self::CitationFailed {
                which,
                drop_reason,
                failure,
            } => {
                write!(f, "{} citation failed ({drop_reason:?})", which.as_str())?;
                if let Some(failure) = failure {
                    write!(f, ": {failure}")?;
                }
                Ok(())
            }
            Self::VerificationMismatch {
                field,
                expected,
                actual,
            } => write!(
                f,
                "route verification mismatch on {field}: request has {expected} but verification \
                 has {actual}"
            ),
        }
    }
}

impl std::error::Error for RegisterRouteError {}

/// Verify the operation and optional handler citations for `request`.
///
/// The operation citation is checked with the full rule-5 gate
/// ([`CitationReader::verify_element_citation`]) anchored on the declared
/// `METHOD /path` route. The optional handler citation carries handler source
/// context and is checked for rules 1–4 (repo confinement, range, span cap,
/// snippet match); structural anchoring stays on the operation citation.
#[must_use]
pub fn verify_route_citations(
    reader: &CitationReader,
    request: &RegisterRouteRequest,
    rules: &AnchorRules<'_>,
) -> RouteVerification {
    let task_id = request.task_id();
    let operation_request = ElementRequest::new(
        task_id.clone(),
        ElementKind::Operation,
        "/operation",
        SourceKind::LlmDraft,
        to_io_citation(&request.operation_citation),
        AnchorTarget::operation(request.method.as_str(), request.path.as_str()),
    );
    let operation = reader.verify_element_citation(&operation_request, rules);
    let handler = request.handler_citation.as_ref().map(|citation| {
        // Rules 1-4 only: a permissive anchor predicate reports `true` once
        // every earlier rule passes.
        reader.verify_citation(&to_io_citation(citation), &|_| true)
    });
    RouteVerification {
        task_id,
        operation_citation: request.operation_citation.clone(),
        handler_citation: request.handler_citation.clone(),
        operation,
        handler,
    }
}

/// Verify citations and register one fallback route.
///
/// Fails with a structured [`RegisterRouteError`] when the path/method is
/// invalid, the canonical `(Method, Path)` already exists in `existing`
/// (deterministic adapter or prior agent registration), or a citation fails
/// the deterministic gate.
pub fn register_route(
    reader: &CitationReader,
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
    rules: &AnchorRules<'_>,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    let key = validate_and_check_duplicates(request, existing)?;
    let verification = verify_route_citations(reader, request, rules);
    finish_registration(request, key, &verification)
}

/// Register one fallback route from pre-verified citation results.
///
/// Accepts a [`RouteVerification`] produced by [`verify_route_citations`] and
/// enforces the duplicate/override checks, the request-binding check (task id
/// and citations must match `request`), and the kept-citation checks.
pub fn register_verified_route(
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
    verification: &RouteVerification,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    let key = validate_and_check_duplicates(request, existing)?;
    finish_registration(request, key, verification)
}

fn validate_and_check_duplicates(
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
) -> Result<RouteKey, RegisterRouteError> {
    validate_route_path(&request.path)?;
    let key = request.route_key();
    for route in existing {
        if route.key != key {
            continue;
        }
        return Err(match route.source {
            DiscoverySource::AdapterStatic => RegisterRouteError::OverridesDeterministicRoute {
                method: request.method,
                path: request.path.clone(),
                existing_transport: route.transport,
            },
            DiscoverySource::AgentRegistered => RegisterRouteError::DuplicateAgentRegisteredRoute {
                method: request.method,
                path: request.path.clone(),
            },
        });
    }
    Ok(key)
}

fn finish_registration(
    request: &RegisterRouteRequest,
    key: RouteKey,
    verification: &RouteVerification,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    verify_matches_request(request, verification)?;
    ensure_kept(verification.operation(), CitedElement::Operation)?;
    if let Some(handler) = verification.handler()
        && !handler.passed()
    {
        return Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Handler,
            drop_reason: handler.drop_reason().unwrap_or(DropReason::AnchorMismatch),
            failure: handler.failure.clone(),
        });
    }
    let candidate = Candidate {
        key,
        source: DiscoverySource::AgentRegistered,
        transport: request.transport,
    };
    let route = candidate.to_route();
    Ok(RegisterRouteResult {
        candidate,
        route,
        path: request.path.clone(),
        operation_citation: request.operation_citation.clone(),
        handler_citation: request.handler_citation.clone(),
    })
}

/// Ensure a pre-verified result was produced for this exact request: task id
/// (method + path) and citations must match.
fn verify_matches_request(
    request: &RegisterRouteRequest,
    verification: &RouteVerification,
) -> Result<(), RegisterRouteError> {
    let expected_task_id = request.task_id();
    if verification.task_id != expected_task_id {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "task_id",
            expected: expected_task_id,
            actual: verification.task_id.clone(),
        });
    }
    if verification.operation_citation != request.operation_citation {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "operation_citation",
            expected: format!("{:?}", request.operation_citation),
            actual: format!("{:?}", verification.operation_citation),
        });
    }
    if verification.handler_citation != request.handler_citation {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "handler_citation",
            expected: format!("{:?}", request.handler_citation),
            actual: format!("{:?}", verification.handler_citation),
        });
    }
    Ok(())
}

fn ensure_kept(result: &ElementResult, which: CitedElement) -> Result<(), RegisterRouteError> {
    match result {
        ElementResult::Kept(_) => Ok(()),
        ElementResult::Dropped(dropped) => Err(RegisterRouteError::CitationFailed {
            which,
            drop_reason: dropped.drop_reason,
            failure: dropped.check.failure.clone(),
        }),
    }
}

fn to_io_citation(citation: &Citation) -> crate::io::citation_reader::Citation {
    crate::io::citation_reader::Citation {
        file: citation.file.clone(),
        start_line: citation.start_line,
        end_line: citation.end_line,
        snippet: citation.snippet.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::core::discovery::{GateStatus, merge_discovered};
    use crate::core::evidence::Evidence;
    use tempfile::tempdir;

    const SERVER_RS: &str = "\
use axum::routing::{get, post};

pub fn router() -> Router {
    Router::new()
        .route(\"/api/runs\", get(get_runs).post(post_run))
        .route(\"/api/runs/{id}\", get(get_run))
}

async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {
    todo!()
}

// Filler lines so a citation can exceed the anti-gaming span cap while its
// line range stays inside the file.
// filler 3
// filler 4
// filler 5
// filler 6
// filler 7
// filler 8
// filler 9
// filler 10
// filler 11
// filler 12
";

    fn citation(file: &str, line: u32, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
            snippet: snippet.to_owned(),
        }
    }

    fn operation_citation() -> Citation {
        citation(
            "sim/src/server.rs",
            5,
            "        .route(\"/api/runs\", get(get_runs).post(post_run))",
        )
    }

    fn handler_citation() -> Citation {
        citation(
            "sim/src/server.rs",
            9,
            "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {",
        )
    }

    fn setup() -> (tempfile::TempDir, CitationReader) {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("sim/src")).expect("mkdir");
        fs::write(dir.path().join("sim/src/server.rs"), SERVER_RS).expect("write server");
        let reader = CitationReader::new(dir.path()).expect("reader");
        (dir, reader)
    }

    fn static_route(method: Method, path: &str) -> DiscoveredRoute {
        merge_discovered(&[Candidate {
            key: route_key(method, path),
            source: DiscoverySource::AdapterStatic,
            transport: Transport::Http,
        }])[0]
    }

    #[test]
    fn accepts_valid_cited_route() {
        let (_dir, reader) = setup();
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse request");
        let result = register_route(&reader, &request, &[], &AnchorRules::empty())
            .expect("valid citation accepted");

        assert_eq!(result.candidate.key, route_key(Method::Post, "/api/runs"));
        assert_eq!(result.candidate.source, DiscoverySource::AgentRegistered);
        assert_eq!(result.candidate.transport, Transport::Http);
        assert_eq!(result.route.key, result.candidate.key);
        assert_eq!(result.route.source, DiscoverySource::AgentRegistered);
        assert_eq!(result.route.transport, Transport::Http);
        assert_eq!(result.route.evidence, Evidence::Cited);
        assert_eq!(result.route.gate, GateStatus::Pending);
        assert_eq!(result.task_id(), "route:POST /api/runs");
        assert_eq!(result.path, "/api/runs");
        assert_eq!(result.operation_citation, operation_citation());
        assert_eq!(result.handler_citation, None);
    }

    #[test]
    fn method_parse_is_case_insensitive_and_canonicalizes_uppercase() {
        let request =
            RegisterRouteRequest::parse("post", "/api/runs", Transport::Http, operation_citation())
                .expect("lowercase method accepted");
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.method.as_str(), "POST");
        assert_eq!(request.task_id(), "route:POST /api/runs");
    }

    #[test]
    fn rejects_invalid_method_and_path() {
        assert!(matches!(
            RegisterRouteRequest::parse("FETCH", "/api/runs", Transport::Http, operation_citation()),
            Err(RegisterRouteError::InvalidMethod { ref value }) if value == "FETCH"
        ));
        assert!(matches!(
            RegisterRouteRequest::parse("", "/api/runs", Transport::Http, operation_citation()),
            Err(RegisterRouteError::InvalidMethod { .. })
        ));

        for bad_path in ["api/runs", "", "/api runs", "/api/runs\n", " /api/runs"] {
            assert!(
                matches!(
                    RegisterRouteRequest::parse(
                        "GET",
                        bad_path,
                        Transport::Http,
                        operation_citation()
                    ),
                    Err(RegisterRouteError::InvalidPath { .. })
                ),
                "path {bad_path:?} should be rejected"
            );
        }

        // A raw request built without `parse` is still validated at register time.
        let raw = RegisterRouteRequest::new(
            Method::Get,
            "api/runs",
            Transport::Http,
            operation_citation(),
        );
        assert!(matches!(
            validate_and_check_duplicates(&raw, &[]),
            Err(RegisterRouteError::InvalidPath { .. })
        ));
    }

    #[test]
    fn rejects_invalid_citations() {
        let (_dir, reader) = setup();

        // Snippet mismatch.
        let bad_snippet = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            citation(
                "sim/src/server.rs",
                5,
                ".route(\"/api/runs\", get(get_runs))",
            ),
        );
        match register_route(&reader, &bad_snippet, &[], &AnchorRules::empty()) {
            Err(RegisterRouteError::CitationFailed {
                which: CitedElement::Operation,
                drop_reason: DropReason::SnippetMismatch,
                failure: Some(CitationFailure::SnippetMismatch { .. }),
            }) => {}
            other => panic!("expected snippet mismatch, got {other:?}"),
        }

        // Anchor mismatch: a handler line does not anchor the route declaration.
        let wrong_anchor = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            handler_citation(),
        );
        assert!(matches!(
            register_route(&reader, &wrong_anchor, &[], &AnchorRules::empty()),
            Err(RegisterRouteError::CitationFailed {
                which: CitedElement::Operation,
                drop_reason: DropReason::AnchorMismatch,
                ..
            })
        ));

        // Absolute citation path is rejected by repo confinement (rule 1).
        let absolute = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            citation("/etc/passwd", 1, "root:x:0:0:root:/root:/bin/bash"),
        );
        assert!(matches!(
            register_route(&reader, &absolute, &[], &AnchorRules::empty()),
            Err(RegisterRouteError::CitationFailed {
                which: CitedElement::Operation,
                drop_reason: DropReason::FileMissing,
                failure: Some(CitationFailure::AbsolutePath { .. }),
            })
        ));

        // Missing file.
        let missing = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            citation(
                "sim/src/missing.rs",
                1,
                ".route(\"/api/runs\", get(get_runs))",
            ),
        );
        assert!(matches!(
            register_route(&reader, &missing, &[], &AnchorRules::empty()),
            Err(RegisterRouteError::CitationFailed {
                drop_reason: DropReason::FileMissing,
                ..
            })
        ));

        // Span cap violation (rule 2): 16-line range on a 24-line file.
        let wide = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            Citation {
                file: "sim/src/server.rs".to_owned(),
                start_line: 2,
                end_line: 18,
                snippet: "x".to_owned(),
            },
        );
        assert!(matches!(
            register_route(&reader, &wide, &[], &AnchorRules::empty()),
            Err(RegisterRouteError::CitationFailed {
                drop_reason: DropReason::SpanTooWide,
                ..
            })
        ));
    }

    #[test]
    fn verifies_optional_handler_citation() {
        let (_dir, reader) = setup();
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse")
                .with_handler_citation(handler_citation());
        let result = register_route(&reader, &request, &[], &AnchorRules::empty())
            .expect("handler citation accepted");
        assert_eq!(result.handler_citation, Some(handler_citation()));

        let bad_handler = request.clone().with_handler_citation(citation(
            "sim/src/server.rs",
            9,
            "async fn post_run()",
        ));
        assert!(matches!(
            register_route(&reader, &bad_handler, &[], &AnchorRules::empty()),
            Err(RegisterRouteError::CitationFailed {
                which: CitedElement::Handler,
                drop_reason: DropReason::SnippetMismatch,
                ..
            })
        ));
    }

    #[test]
    fn refuses_to_override_deterministic_route() {
        let (_dir, reader) = setup();
        let existing = vec![static_route(Method::Post, "/api/runs")];
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse");

        assert!(matches!(
            register_route(&reader, &request, &existing, &AnchorRules::empty()),
            Err(RegisterRouteError::OverridesDeterministicRoute {
                method: Method::Post,
                ref path,
                existing_transport: Transport::Http,
            }) if path == "/api/runs"
        ));

        // Same canonical path with a differently named placeholder is the same
        // route identity and is refused as well. The duplicate check runs
        // before citation verification, so the override error is returned even
        // though the citation does not match the repo path text.
        let existing_placeholder = vec![static_route(Method::Get, "/api/runs/{id}")];
        let request_placeholder = RegisterRouteRequest::new(
            Method::Get,
            "/api/runs/{run_id}",
            Transport::Http,
            citation(
                "sim/src/server.rs",
                6,
                "        .route(\"/api/runs/{id}\", get(get_run))",
            ),
        );
        assert!(matches!(
            register_route(
                &reader,
                &request_placeholder,
                &existing_placeholder,
                &AnchorRules::empty()
            ),
            Err(RegisterRouteError::OverridesDeterministicRoute { .. })
        ));

        // Trailing slash is the same canonical route.
        let trailing = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs/",
            Transport::Http,
            operation_citation(),
        );
        assert!(matches!(
            register_route(&reader, &trailing, &existing, &AnchorRules::empty()),
            Err(RegisterRouteError::OverridesDeterministicRoute { .. })
        ));
    }

    #[test]
    fn allows_agent_registered_when_no_deterministic_route_exists() {
        let (_dir, reader) = setup();
        // A deterministic route exists for a *different* method/key.
        let existing = vec![static_route(Method::Get, "/api/runs")];
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse");
        let result = register_route(&reader, &request, &existing, &AnchorRules::empty())
            .expect("agent route allowed");
        assert_eq!(result.route.source, DiscoverySource::AgentRegistered);

        // Re-registering the same agent route is a structured duplicate error.
        let mut with_agent = existing;
        with_agent.push(result.route);
        assert!(matches!(
            register_route(&reader, &request, &with_agent, &AnchorRules::empty()),
            Err(RegisterRouteError::DuplicateAgentRegisteredRoute { .. })
        ));
    }

    #[test]
    fn accepts_pre_verified_results_and_rejects_dropped_ones() {
        let (_dir, reader) = setup();
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse");
        let verification = verify_route_citations(&reader, &request, &AnchorRules::empty());
        assert!(verification.operation_kept());
        assert_eq!(verification.task_id(), "route:POST /api/runs");
        assert_eq!(verification.operation_citation(), &operation_citation());
        assert_eq!(verification.handler_citation(), None);
        assert!(verification.handler().is_none());
        assert!(verification.handler_passed());
        let result = register_verified_route(&request, &[], &verification)
            .expect("pre-verified route accepted");
        assert_eq!(result.route.source, DiscoverySource::AgentRegistered);

        let bad = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            citation("sim/src/server.rs", 5, "not the snippet"),
        );
        let dropped = verify_route_citations(&reader, &bad, &AnchorRules::empty());
        assert!(!dropped.operation_kept());
        assert!(matches!(
            register_verified_route(&bad, &[], &dropped),
            Err(RegisterRouteError::CitationFailed {
                which: CitedElement::Operation,
                drop_reason: DropReason::SnippetMismatch,
                ..
            })
        ));
    }

    #[test]
    fn rejects_verification_bound_to_a_different_request() {
        let (_dir, reader) = setup();
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse");
        let verification = verify_route_citations(&reader, &request, &AnchorRules::empty());

        // Different path: task id mismatch.
        let other_path = RegisterRouteRequest::new(
            Method::Post,
            "/api/other",
            Transport::Http,
            operation_citation(),
        );
        assert!(matches!(
            register_verified_route(&other_path, &[], &verification),
            Err(RegisterRouteError::VerificationMismatch {
                field: "task_id",
                ..
            })
        ));

        // Different method: task id mismatch.
        let other_method = RegisterRouteRequest::new(
            Method::Get,
            "/api/runs",
            Transport::Http,
            operation_citation(),
        );
        assert!(matches!(
            register_verified_route(&other_method, &[], &verification),
            Err(RegisterRouteError::VerificationMismatch {
                field: "task_id",
                ..
            })
        ));

        // Same method and path, different operation citation.
        let other_citation = RegisterRouteRequest::new(
            Method::Post,
            "/api/runs",
            Transport::Http,
            citation(
                "sim/src/server.rs",
                5,
                "        .route(\"/api/runs\", get(get_runs))",
            ),
        );
        assert!(matches!(
            register_verified_route(&other_citation, &[], &verification),
            Err(RegisterRouteError::VerificationMismatch {
                field: "operation_citation",
                ..
            })
        ));

        // Verification produced without a handler citation cannot register a
        // request that carries one.
        let with_handler = request.clone().with_handler_citation(handler_citation());
        assert!(matches!(
            register_verified_route(&with_handler, &[], &verification),
            Err(RegisterRouteError::VerificationMismatch {
                field: "handler_citation",
                ..
            })
        ));

        // The matching request still registers.
        assert!(register_verified_route(&request, &[], &verification).is_ok());
    }

    #[test]
    fn core_merge_gives_deterministic_adapter_precedence_over_fallback() {
        let (_dir, reader) = setup();
        let request =
            RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
                .expect("parse");
        let fallback = register_route(&reader, &request, &[], &AnchorRules::empty())
            .expect("register fallback");

        let static_claim = Candidate {
            key: route_key(Method::Post, "/api/runs"),
            source: DiscoverySource::AdapterStatic,
            transport: Transport::Http,
        };
        for claims in [
            vec![fallback.candidate, static_claim],
            vec![static_claim, fallback.candidate],
        ] {
            let merged = merge_discovered(&claims);
            assert_eq!(merged.len(), 1);
            assert_eq!(merged[0].source, DiscoverySource::AdapterStatic);
            assert_eq!(merged[0].evidence, Evidence::Static);
            assert_eq!(merged[0].gate, GateStatus::Pending);
        }

        // Distinct keys from the fallback and an adapter both survive merge.
        let other = Candidate {
            key: route_key(Method::Get, "/health"),
            source: DiscoverySource::AdapterStatic,
            transport: Transport::Http,
        };
        let merged = merge_discovered(&[fallback.candidate, other]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn error_display_is_human_readable() {
        let err = RegisterRouteError::InvalidMethod {
            value: "FETCH".to_owned(),
        };
        assert!(err.to_string().contains("FETCH"));

        let override_err = RegisterRouteError::OverridesDeterministicRoute {
            method: Method::Post,
            path: "/api/runs".to_owned(),
            existing_transport: Transport::Http,
        };
        let text = override_err.to_string();
        assert!(text.contains("POST /api/runs"));
        assert!(text.contains("register-route"));

        let citation_err = RegisterRouteError::CitationFailed {
            which: CitedElement::Operation,
            drop_reason: DropReason::AnchorMismatch,
            failure: Some(CitationFailure::AnchorMismatch),
        };
        assert!(
            citation_err
                .to_string()
                .contains("operation citation failed")
        );

        let mismatch_err = RegisterRouteError::VerificationMismatch {
            field: "task_id",
            expected: "route:POST /api/runs".to_owned(),
            actual: "route:GET /api/runs".to_owned(),
        };
        let text = mismatch_err.to_string();
        assert!(text.contains("task_id"));
        assert!(text.contains("route:POST /api/runs"));
    }
}
