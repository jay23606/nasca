//! Ordered HTTP probe runner with variable capture and localhost safety lock.
//!
//! See `docs/implementation.md`, section 9.
//!
//! This module owns the probe-plan parser and the localhost safety lock
//! (T5.1) and the ordered HTTP runner with environment-variable expansion of
//! `[auth]`, `{{var}}` capture/substitution, bounded response handling, and
//! sanitized run summaries (T5.2). Verdict reconciliation against
//! `src/core/probe.rs` belongs to T5.3; [`ProbeRunResult`] exposes the raw
//! in-memory response JSON and saved values for that stage while its
//! `Serialize` implementation emits only the sanitized [`ProbeRunSummary`].
//!
//! # `nasca.probe.toml` rules
//!
//! - **Base URL:** must be an absolute `http` or `https` URL with no embedded
//!   credentials, query string, fragment, or path component other than empty or
//!   `/` (it must be an origin; step paths are always joined at the origin
//!   root). Only `127.0.0.1`, `localhost`, and `[::1]` are allowed by default;
//!   any other host is refused unless both [`BaseUrlPolicy::allow_remote`] and
//!   [`BaseUrlPolicy::confirm_remote`] are set (the CLI pairs `--allow-remote`
//!   with an explicit confirmation flag).
//! - **Auth:** optional `[auth]` table; `header` and `value` must be supplied
//!   together. Header values use `${ENV_VAR}` templates only: a value with no
//!   environment reference, a malformed placeholder, or a literal `$` is
//!   rejected so hardcoded secrets cannot be committed to a plan. Expansion
//!   happens at run time (T5.2); parsed plans retain only the raw template and
//!   never resolve or log secrets.
//! - **Steps:** at least one ordered `[[steps]]` entry. Names are non-empty,
//!   unique, and trimmed. Methods are canonicalized case-insensitively to the
//!   standard HTTP verbs in [`Method`]. Paths must start with `/`, must not
//!   start with `//`, and must not contain `\` (so the base host cannot be
//!   bypassed by URL resolution). The T5.2 runner must additionally re-check
//!   the resolved URL origin after joining and percent-encode substituted
//!   placeholder segments.
//!   `json` and raw `body` are mutually exclusive. `expect_status` defaults to
//!   `[200]` and must contain HTTP status codes in `100..=599`.
//! - **Save and substitution:** `save` maps variable names to JSON paths that
//!   start with `$.` and use dotted fields with optional `[index]` segments
//!   (for example `$.items[0].id`). `{{var}}` placeholders may appear in step
//!   paths, header values, raw bodies, and JSON string values, and may only
//!   reference variables saved by an earlier step (`save` on the same step is
//!   not visible until its response arrives).
//! - **Unknown keys:** unknown fields in the plan, `[auth]`, or a step are
//!   rejected to catch typos early.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use std::time::Duration;
use url::{Host, Url};

/// Structured errors produced when loading or validating a probe plan.
#[derive(Debug)]
pub enum ProbeError {
    /// Reading the plan file from disk failed.
    Io {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The TOML document could not be parsed or had missing/unknown fields.
    Parse(toml::de::Error),
    /// `base_url` is syntactically invalid or not an allowed HTTP(S) base URL.
    InvalidBaseUrl {
        /// Human-readable reason (never includes credentials from the URL).
        reason: String,
    },
    /// A remote host was given without `allow_remote`.
    RemoteNotAllowed {
        /// The host that was refused.
        host: String,
    },
    /// `allow_remote` was set, but explicit confirmation was not.
    RemoteConfirmationRequired {
        /// The host awaiting confirmation.
        host: String,
    },
    /// The optional `[auth]` table is invalid or its value is hardcoded.
    InvalidAuth {
        /// Human-readable reason; never echoes the auth value.
        message: String,
    },
    /// The plan as a whole is invalid (for example, no steps).
    InvalidPlan {
        /// Human-readable reason.
        message: String,
    },
    /// A single step failed validation.
    InvalidStep {
        /// Zero-based index of the step in the plan.
        index: usize,
        /// Step name when it was non-empty enough to display.
        name: Option<String>,
        /// Human-readable reason.
        message: String,
    },
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to read probe plan `{}`: {source}",
                    path.display()
                )
            }
            Self::Parse(err) => write!(f, "failed to parse probe plan TOML: {err}"),
            Self::InvalidBaseUrl { reason } => write!(f, "invalid probe base_url: {reason}"),
            Self::RemoteNotAllowed { host } => write!(
                f,
                "remote probe host `{host}` is refused by default; only 127.0.0.1, \
                 localhost, and [::1] are allowed unless --allow-remote and explicit \
                 confirmation are both provided"
            ),
            Self::RemoteConfirmationRequired { host } => write!(
                f,
                "remote probe host `{host}` requires explicit confirmation in addition \
                 to --allow-remote"
            ),
            Self::InvalidAuth { message } => write!(f, "invalid probe [auth] config: {message}"),
            Self::InvalidPlan { message } => write!(f, "invalid probe plan: {message}"),
            Self::InvalidStep {
                index,
                name,
                message,
            } => match name {
                Some(name) => write!(f, "invalid probe step[{index}] (`{name}`): {message}"),
                None => write!(f, "invalid probe step[{index}]: {message}"),
            },
        }
    }
}

impl std::error::Error for ProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(err) => Some(err),
            Self::InvalidBaseUrl { .. }
            | Self::RemoteNotAllowed { .. }
            | Self::RemoteConfirmationRequired { .. }
            | Self::InvalidAuth { .. }
            | Self::InvalidPlan { .. }
            | Self::InvalidStep { .. } => None,
        }
    }
}

/// Policy controlling whether a probe plan may target non-localhost hosts.
///
/// Defaults to local-only: both `allow_remote` and `confirm_remote` must be set
/// before a remote host is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BaseUrlPolicy {
    /// Whether `--allow-remote` was explicitly passed.
    pub allow_remote: bool,
    /// Whether the caller also recorded explicit confirmation for remote probing.
    pub confirm_remote: bool,
}

impl BaseUrlPolicy {
    /// Localhost-only safety policy (the default).
    pub const LOCAL_ONLY: Self = Self {
        allow_remote: false,
        confirm_remote: false,
    };

    /// Construct a policy from the two independent opt-in flags.
    #[must_use]
    pub const fn new(allow_remote: bool, confirm_remote: bool) -> Self {
        Self {
            allow_remote,
            confirm_remote,
        }
    }
}

/// Whether `url` targets exactly `127.0.0.1`, `localhost`, or `[::1]`.
#[must_use]
pub fn is_localhost_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// Parse and validate a probe `base_url` against the localhost safety lock.
///
/// The URL must be an absolute `http` or `https` URL without surrounding
/// whitespace, credentials, query string, or fragment. Hosts other than
/// `127.0.0.1`, `localhost`, and `[::1]` require both
/// [`BaseUrlPolicy::allow_remote`] and [`BaseUrlPolicy::confirm_remote`].
pub fn validate_base_url(base_url: &str, policy: BaseUrlPolicy) -> Result<Url, ProbeError> {
    if base_url.is_empty() || base_url.trim() != base_url {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must be non-empty and must not have surrounding whitespace"
                .to_string(),
        });
    }
    if base_url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not contain whitespace or control characters".to_string(),
        });
    }
    if base_url.contains('\\') {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not contain `\\`".to_string(),
        });
    }

    let url = Url::parse(base_url).map_err(|err| ProbeError::InvalidBaseUrl {
        reason: err.to_string(),
    })?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProbeError::InvalidBaseUrl {
            reason: format!(
                "unsupported scheme `{}`; only http and https are allowed",
                url.scheme()
            ),
        });
    }

    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "credentials in base_url are not allowed; use [auth] with ${ENV_VAR} \
                     references instead"
                .to_string(),
        });
    }

    if url.query().is_some() || url.fragment().is_some() {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not include a query string or fragment".to_string(),
        });
    }

    if !matches!(url.path(), "" | "/") {
        return Err(ProbeError::InvalidBaseUrl {
            reason: format!(
                "base_url must not include a path component (found `{}`); only an origin \
                 with an empty or `/` path is allowed",
                url.path()
            ),
        });
    }

    let Some(host) = url.host() else {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must include a host".to_string(),
        });
    };

    if !is_localhost_url(&url) {
        let host = match host {
            Host::Domain(domain) => domain.to_string(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => format!("[{ip}]"),
        };
        if !policy.allow_remote {
            return Err(ProbeError::RemoteNotAllowed { host });
        }
        if !policy.confirm_remote {
            return Err(ProbeError::RemoteConfirmationRequired { host });
        }
    }

    Ok(url)
}

/// Standard HTTP methods accepted by probe steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `HEAD`.
    Head,
    /// `OPTIONS`.
    Options,
    /// `TRACE`.
    Trace,
    /// `CONNECT`.
    Connect,
}

impl Method {
    /// Parse a method case-insensitively into its canonical variant.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let candidates = [
            (Self::Get, "GET"),
            (Self::Post, "POST"),
            (Self::Put, "PUT"),
            (Self::Patch, "PATCH"),
            (Self::Delete, "DELETE"),
            (Self::Head, "HEAD"),
            (Self::Options, "OPTIONS"),
            (Self::Trace, "TRACE"),
            (Self::Connect, "CONNECT"),
        ];
        candidates
            .into_iter()
            .find_map(|(method, spelling)| value.eq_ignore_ascii_case(spelling).then_some(method))
    }

    /// Canonical uppercase HTTP method spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Trace => "TRACE",
            Self::Connect => "CONNECT",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One segment of a validated `${ENV_VAR}` auth template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvTemplateSegment {
    /// Literal text (for example the `Bearer ` prefix).
    Literal(String),
    /// Name of an environment variable to expand at run time.
    Var(String),
}

/// Parse and validate an auth value template containing `${ENV_VAR}`
/// references.
///
/// A value must reference at least one environment variable, must not contain
/// control characters, and must not contain a literal `$` outside a valid
/// `${NAME}` placeholder. Error messages never include the template text.
pub fn parse_env_template(template: &str) -> Result<Vec<EnvTemplateSegment>, ProbeError> {
    let invalid = |message: &str| ProbeError::InvalidAuth {
        message: message.to_string(),
    };

    if template.is_empty() {
        return Err(invalid("auth value must not be empty"));
    }
    if template.chars().any(char::is_control) {
        return Err(invalid("auth value must not contain control characters"));
    }

    let mut segments = Vec::new();
    let mut literal = String::new();
    let mut saw_var = false;
    let mut chars = template.chars();

    while let Some(ch) = chars.next() {
        if ch != '$' {
            literal.push(ch);
            continue;
        }

        match chars.next() {
            Some('{') => {
                let mut name = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    name.push(inner);
                }
                if !closed {
                    return Err(invalid("auth value has an unclosed `${...}` placeholder"));
                }
                if !is_valid_identifier(&name) {
                    return Err(invalid(
                        "auth value has an invalid `${...}` environment variable name",
                    ));
                }
                if !literal.is_empty() {
                    segments.push(EnvTemplateSegment::Literal(std::mem::take(&mut literal)));
                }
                segments.push(EnvTemplateSegment::Var(name));
                saw_var = true;
            }
            _ => {
                return Err(invalid(
                    "auth value contains a literal `$`; only `${ENV_VAR}` references are allowed",
                ));
            }
        }
    }

    if !saw_var {
        return Err(invalid(
            "auth value must reference at least one `${ENV_VAR}`; hardcoded auth values are rejected",
        ));
    }
    if !literal.is_empty() {
        segments.push(EnvTemplateSegment::Literal(literal));
    }

    Ok(segments)
}

/// Optional `[auth]` header configuration.
///
/// `value` is retained as the original `${ENV_VAR}` template; expansion happens
/// in the runner (T5.2), never during parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// HTTP header name to send (for example `Authorization`).
    pub header: String,
    /// Validated `${ENV_VAR}` template; never a hardcoded secret.
    pub value: String,
}

impl AuthConfig {
    /// Split [`Self::value`] into literal and environment-variable segments.
    pub fn template_segments(&self) -> Result<Vec<EnvTemplateSegment>, ProbeError> {
        parse_env_template(&self.value)
    }

    /// Environment-variable names referenced by [`Self::value`], in order.
    pub fn env_var_names(&self) -> Result<Vec<String>, ProbeError> {
        Ok(self
            .template_segments()?
            .into_iter()
            .filter_map(|segment| match segment {
                EnvTemplateSegment::Literal(_) => None,
                EnvTemplateSegment::Var(name) => Some(name),
            })
            .collect())
    }
}

/// A single segment of a JSON path used by a step's `save` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonPathSegment {
    /// Object field access.
    Field(String),
    /// Array index access (`[0]`).
    Index(usize),
}

/// A validated variable-capture instruction from a step's `save` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveSpec {
    /// Original JSON path expression, beginning with `$.`.
    pub path: String,
    /// Parsed path segments.
    pub segments: Vec<JsonPathSegment>,
}

/// One ordered probe request.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Unique non-empty step name.
    pub name: String,
    /// Canonical HTTP method.
    pub method: Method,
    /// Request path beginning with a single `/`.
    pub path: String,
    /// Extra literal/placeholder request headers (excluding `[auth]`).
    pub headers: BTreeMap<String, String>,
    /// Raw request body when `body` was supplied; supports `{{var}}`.
    pub body: Option<String>,
    /// JSON request body when `json` was supplied; string values support
    /// `{{var}}`.
    pub json: Option<serde_json::Value>,
    /// Accepted HTTP status codes; defaults to `[200]`.
    pub expect_status: Vec<u16>,
    /// Variables to capture from the response, keyed by variable name.
    pub save: BTreeMap<String, SaveSpec>,
}

/// A fully parsed and validated `nasca.probe.toml` plan.
///
/// Fields are private so callers cannot bypass parse-time validation. The
/// constructors ([`Self::from_toml_str`], [`Self::from_toml_str_with_policy`],
/// [`Self::from_path`], [`Self::from_path_with_policy`], and [`Self::new`]) are
/// the enforcement boundary for the localhost safety lock: they validate
/// `base_url` against the supplied [`BaseUrlPolicy`] and store that policy on
/// the plan. [`run_plan`] revalidates `base_url` against the stored policy
/// before sending any request.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbePlan {
    base_url: String,
    auth: Option<AuthConfig>,
    steps: Vec<Step>,
    policy: BaseUrlPolicy,
}

impl ProbePlan {
    /// Construct a plan from already-typed parts under `policy`.
    ///
    /// Like the TOML/path constructors, this is an enforcement boundary:
    /// `base_url` is validated against `policy`, the policy is retained for
    /// [`run_plan`]'s revalidation, and any `[auth]` template/header is
    /// rechecked. Step fields are still validated at run time before each
    /// request.
    pub fn new(
        base_url: impl Into<String>,
        auth: Option<AuthConfig>,
        steps: Vec<Step>,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let base_url = base_url.into();
        validate_base_url(&base_url, policy)?;
        if let Some(config) = &auth {
            validate_header_name(&config.header).map_err(|message| ProbeError::InvalidAuth {
                message: format!("invalid auth header name: {message}"),
            })?;
            parse_env_template(&config.value)?;
        }
        if steps.is_empty() {
            return Err(ProbeError::InvalidPlan {
                message: "probe plan must define at least one [[steps]] entry".to_string(),
            });
        }
        Ok(Self {
            base_url,
            auth,
            steps,
            policy,
        })
    }

    /// Validated base URL as written in the plan.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Optional environment-expanded auth header.
    #[must_use]
    pub fn auth(&self) -> Option<&AuthConfig> {
        self.auth.as_ref()
    }

    /// Ordered probe steps.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Policy retained from construction and revalidated by [`run_plan`].
    #[must_use]
    pub const fn policy(&self) -> BaseUrlPolicy {
        self.policy
    }

    /// Load a probe plan from TOML under the localhost-only safety policy.
    pub fn from_toml_str(input: &str) -> Result<Self, ProbeError> {
        Self::from_toml_str_with_policy(input, BaseUrlPolicy::LOCAL_ONLY)
    }

    /// Load a probe plan from TOML under the given remote-host policy.
    pub fn from_toml_str_with_policy(
        input: &str,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let raw: RawProbePlan = toml::from_str(input).map_err(ProbeError::Parse)?;
        Self::from_raw(raw, policy)
    }

    /// Load a probe plan from disk under the localhost-only safety policy.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ProbeError> {
        Self::from_path_with_policy(path, BaseUrlPolicy::LOCAL_ONLY)
    }

    /// Load a probe plan from disk under the given remote-host policy.
    pub fn from_path_with_policy(
        path: impl AsRef<Path>,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let path = path.as_ref();
        let input = fs::read_to_string(path).map_err(|source| ProbeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str_with_policy(&input, policy)
    }

    /// Re-parse the validated base URL as a [`url::Url`].
    pub fn base_url_url(&self) -> Result<Url, ProbeError> {
        Url::parse(&self.base_url).map_err(|err| ProbeError::InvalidBaseUrl {
            reason: err.to_string(),
        })
    }

    fn from_raw(raw: RawProbePlan, policy: BaseUrlPolicy) -> Result<Self, ProbeError> {
        validate_base_url(&raw.base_url, policy)?;
        let auth = raw.auth.map(validate_auth).transpose()?;

        if raw.steps.is_empty() {
            return Err(ProbeError::InvalidPlan {
                message: "probe plan must define at least one [[steps]] entry".to_string(),
            });
        }

        let mut seen_names = BTreeSet::new();
        let mut saved_vars = BTreeSet::new();
        let mut steps = Vec::with_capacity(raw.steps.len());

        for (index, raw_step) in raw.steps.into_iter().enumerate() {
            let display_name = if raw_step.name.trim().is_empty() {
                None
            } else {
                Some(raw_step.name.clone())
            };
            let step = validate_step(raw_step, &seen_names, &saved_vars).map_err(|message| {
                ProbeError::InvalidStep {
                    index,
                    name: display_name,
                    message,
                }
            })?;
            seen_names.insert(step.name.clone());
            for variable in step.save.keys() {
                saved_vars.insert(variable.clone());
            }
            steps.push(step);
        }

        Self::new(raw.base_url, auth, steps, policy)
    }
}

/// Default timeout for one HTTP exchange (connect, response headers, and body).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Default upper bound on a probe response body (1 MiB).
pub const DEFAULT_MAX_RESPONSE_SIZE: usize = 1024 * 1024;

/// Runtime options for executing a [`ProbePlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// End-to-end timeout for each HTTP exchange (connect plus response read).
    pub timeout: Duration,
    /// Maximum number of response-body bytes read for a step.
    pub max_response_size: usize,
    /// When true and the plan has an `[auth]` table, send an unauthenticated
    /// copy of each request first and record its HTTP status in
    /// [`StepOutcome::unauthenticated_status`]. Unauthenticated failures are
    /// ignored and never fail the step.
    pub check_unauthenticated: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_PROBE_TIMEOUT,
            max_response_size: DEFAULT_MAX_RESPONSE_SIZE,
            check_unauthenticated: false,
        }
    }
}

/// Structured errors produced while executing a probe plan.
///
/// Errors never contain expanded `[auth]` header values, response body
/// contents, or saved variable values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbeRunError {
    /// The plan's `base_url` could not be parsed or is not an HTTP(S) origin.
    InvalidBaseUrl {
        /// Human-readable reason.
        reason: String,
    },
    /// The plan cannot be executed as given (for example, it has no steps).
    InvalidPlan {
        /// Human-readable reason.
        reason: String,
    },
    /// The parsed `[auth]` template could not be split into segments.
    InvalidAuthConfig {
        /// Header name (never the value).
        header: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A `${VAR}` referenced by `[auth]` was not present in the injected env.
    MissingEnvVar {
        /// Name of the missing environment variable.
        var: String,
    },
    /// The expanded `[auth]` header value is invalid (for example contains
    /// control characters).
    InvalidAuthHeader {
        /// Header name (never the value).
        header: String,
        /// Human-readable reason (never the expanded value).
        reason: String,
    },
    /// A step header value became invalid after placeholder substitution.
    InvalidHeaderValue {
        /// Step name.
        step: String,
        /// Header name (never the value).
        header: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A placeholder template was malformed at run time.
    InvalidPlaceholder {
        /// Step name.
        step: String,
        /// Human-readable reason.
        message: String,
    },
    /// A placeholder referenced a variable that has not been captured (for
    /// example because an earlier step failed before saving it).
    UnresolvedPlaceholder {
        /// Step name.
        step: String,
        /// Variable name that could not be resolved.
        variable: String,
    },
    /// A substituted path value could not be safely encoded as one path
    /// segment (for example a literal backslash or `.`/`..`).
    UnsafePathValue {
        /// Step name.
        step: String,
        /// Variable whose value was rejected.
        variable: String,
        /// Human-readable reason; never includes the variable's value.
        reason: String,
    },
    /// The request path could not be joined into a valid URL.
    InvalidUrl {
        /// Step name.
        step: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The resolved URL origin differs from the validated `base_url` origin.
    OriginChanged {
        /// Step name.
        step: String,
        /// Origin of the plan's `base_url`.
        base_origin: String,
        /// Origin the request would have targeted; refused.
        resolved_origin: String,
    },
    /// The HTTP request could not be constructed.
    InvalidRequest {
        /// Step name.
        step: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The HTTP exchange failed at the transport layer.
    Http {
        /// Step name.
        step: String,
        /// Sanitized underlying error description (never request headers).
        source: String,
    },
    /// The HTTP exchange exceeded the configured timeout.
    Timeout {
        /// Step name.
        step: String,
    },
    /// The response body exceeded [`RunOptions::max_response_size`].
    ResponseTooLarge {
        /// Step name.
        step: String,
        /// Configured byte limit.
        limit: usize,
    },
    /// A JSON body could not be serialized, or a response that must be parsed
    /// for `save` was not valid JSON.
    Json {
        /// Step name.
        step: String,
        /// Human-readable reason.
        message: String,
    },
    /// A `save` JSON path was missing or did not match the response shape.
    SavePath {
        /// Step name.
        step: String,
        /// Variable that could not be captured.
        variable: String,
        /// Configured JSON path expression.
        path: String,
    },
}

impl fmt::Display for ProbeRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBaseUrl { reason } => write!(f, "invalid probe base_url: {reason}"),
            Self::InvalidPlan { reason } => {
                write!(f, "invalid probe plan for execution: {reason}")
            }
            Self::InvalidAuthConfig { header, reason } => {
                write!(
                    f,
                    "invalid probe [auth] config for header `{header}`: {reason}"
                )
            }
            Self::MissingEnvVar { var } => {
                write!(
                    f,
                    "missing environment variable `{var}` required by probe [auth]"
                )
            }
            Self::InvalidAuthHeader { header, reason } => {
                write!(
                    f,
                    "expanded probe [auth] header `{header}` is invalid: {reason}"
                )
            }
            Self::InvalidHeaderValue {
                step,
                header,
                reason,
            } => write!(
                f,
                "probe step `{step}` header `{header}` is invalid: {reason}"
            ),
            Self::InvalidPlaceholder { step, message } => {
                write!(
                    f,
                    "probe step `{step}` has an invalid placeholder: {message}"
                )
            }
            Self::UnresolvedPlaceholder { step, variable } => write!(
                f,
                "probe step `{step}` references missing or unsaved variable `{variable}`"
            ),
            Self::UnsafePathValue {
                step,
                variable,
                reason,
            } => write!(
                f,
                "probe step `{step}` path value for variable `{variable}` is unsafe: {reason}"
            ),
            Self::InvalidUrl { step, reason } => {
                write!(
                    f,
                    "probe step `{step}` has an invalid resolved URL: {reason}"
                )
            }
            Self::OriginChanged {
                step,
                base_origin,
                resolved_origin,
            } => write!(
                f,
                "probe step `{step}` resolved to origin `{resolved_origin}`, refusing; \
                 base_url origin is `{base_origin}`"
            ),
            Self::InvalidRequest { step, reason } => {
                write!(
                    f,
                    "probe step `{step}` request could not be built: {reason}"
                )
            }
            Self::Http { step, source } => {
                write!(f, "probe step `{step}` HTTP request failed: {source}")
            }
            Self::Timeout { step } => write!(f, "probe step `{step}` timed out"),
            Self::ResponseTooLarge { step, limit } => write!(
                f,
                "probe step `{step}` response body exceeded the {limit}-byte limit"
            ),
            Self::Json { step, message } => {
                write!(f, "probe step `{step}` response JSON error: {message}")
            }
            Self::SavePath {
                step,
                variable,
                path,
            } => write!(
                f,
                "probe step `{step}` could not capture variable `{variable}` from JSON path `{path}`"
            ),
        }
    }
}

impl std::error::Error for ProbeRunError {}

/// Outcome of executing one probe step.
///
/// This in-memory type keeps captured values and parsed response JSON for
/// downstream reconciliation (T5.3). Its `Serialize` and `Debug`
/// implementations emit only the sanitized [`StepSummary`] view; use
/// [`Self::summary`] for the typed sanitized form.
#[derive(Clone, PartialEq)]
pub struct StepOutcome {
    /// Step name from the plan.
    pub name: String,
    /// Canonical HTTP method.
    pub method: Method,
    /// Original path template from the plan.
    pub path_template: String,
    /// Resolved request path+query actually sent (may embed saved values and
    /// is omitted from the sanitized summary).
    pub path_resolved: Option<String>,
    /// Real HTTP response status, when a response was received.
    pub status: Option<u16>,
    /// Whether [`Self::status`] was one of [`Self::expected_status`].
    pub status_matched: bool,
    /// Accepted statuses from the step's `expect_status`.
    pub expected_status: Vec<u16>,
    /// Status of the optional unauthenticated probe, when requested and
    /// received.
    pub unauthenticated_status: Option<u16>,
    /// Variables captured by this step from its response JSON (in-memory
    /// values; omitted from the sanitized summary).
    pub saved_variables: BTreeMap<String, serde_json::Value>,
    /// Parsed response JSON when the body was non-empty and valid JSON.
    pub response_json: Option<serde_json::Value>,
    /// Response `Content-Type` header value, when present and UTF-8.
    pub response_content_type: Option<String>,
    /// Structured error for this step, if any.
    pub error: Option<ProbeRunError>,
}

/// Sanitized serializable summary of one step outcome.
///
/// Contains no response bodies, no saved variable values, no resolved request
/// path (which can embed saved values), and never any auth header value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSummary {
    /// Step name.
    pub name: String,
    /// Canonical method spelling.
    pub method: String,
    /// Original path template.
    pub path_template: String,
    /// Real HTTP status, when received.
    pub status: Option<u16>,
    /// Whether the status matched `expect_status`.
    pub status_matched: bool,
    /// Accepted statuses.
    pub expected_status: Vec<u16>,
    /// Unauthenticated probe status, when performed.
    pub unauthenticated_status: Option<u16>,
    /// Names of variables captured by this step, sorted; values are omitted.
    pub saved_variables: Vec<String>,
    /// Whether a parsed JSON response body is available in-memory.
    pub response_json_present: bool,
    /// Response content type, when present.
    pub response_content_type: Option<String>,
    /// Step error, if any.
    pub error: Option<ProbeRunError>,
}

impl StepOutcome {
    /// Produce the sanitized summary view of this step.
    #[must_use]
    pub fn summary(&self) -> StepSummary {
        StepSummary {
            name: self.name.clone(),
            method: self.method.as_str().to_string(),
            path_template: self.path_template.clone(),
            status: self.status,
            status_matched: self.status_matched,
            expected_status: self.expected_status.clone(),
            unauthenticated_status: self.unauthenticated_status,
            saved_variables: self.saved_variables.keys().cloned().collect(),
            response_json_present: self.response_json.is_some(),
            response_content_type: self.response_content_type.clone(),
            error: self.error.clone(),
        }
    }
}

impl Serialize for StepOutcome {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.summary().serialize(serializer)
    }
}

impl fmt::Debug for StepOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.summary(), f)
    }
}

/// Sanitized serializable summary of an entire probe run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRunSummary {
    /// Validated base URL as written in the plan.
    pub base_url: String,
    /// Whether `[auth]` was configured (never its header value).
    pub auth_configured: bool,
    /// Per-step sanitized summaries in execution order.
    pub steps: Vec<StepSummary>,
    /// Whether every step received a response whose status matched.
    pub all_statuses_matched: bool,
    /// Whether any step recorded an error.
    pub has_errors: bool,
}

/// Result of executing a [`ProbePlan`].
///
/// `run_plan` returns `Ok(ProbeRunResult)` once preflight succeeds (base URL
/// and auth expansion valid); per-step request, transport, status, JSON, and
/// save failures are recorded in [`StepOutcome::error`] while later steps
/// still run. Its `Serialize` and `Debug` implementations emit only the
/// sanitized [`ProbeRunSummary`].
#[derive(Clone, PartialEq)]
pub struct ProbeRunResult {
    /// Validated base URL as written in the plan.
    pub base_url: String,
    /// Whether `[auth]` was configured (never the expanded value).
    pub auth_configured: bool,
    /// Per-step outcomes in execution order.
    pub steps: Vec<StepOutcome>,
}

impl ProbeRunResult {
    /// Whether any step recorded an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.steps.iter().any(|step| step.error.is_some())
    }

    /// First step error in execution order, if any.
    #[must_use]
    pub fn first_error(&self) -> Option<&ProbeRunError> {
        self.steps.iter().find_map(|step| step.error.as_ref())
    }

    /// Whether every step received a status in its `expect_status`.
    #[must_use]
    pub fn all_statuses_matched(&self) -> bool {
        self.steps.iter().all(|step| step.status_matched)
    }

    /// Produce the sanitized summary view of this run.
    #[must_use]
    pub fn summary(&self) -> ProbeRunSummary {
        ProbeRunSummary {
            base_url: self.base_url.clone(),
            auth_configured: self.auth_configured,
            steps: self.steps.iter().map(StepOutcome::summary).collect(),
            all_statuses_matched: self.all_statuses_matched(),
            has_errors: self.has_errors(),
        }
    }

    /// Serialize the sanitized summary to JSON.
    pub fn summary_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(&self.summary())
    }
}

impl Serialize for ProbeRunResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.summary().serialize(serializer)
    }
}

impl fmt::Debug for ProbeRunResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.summary(), f)
    }
}

/// Executes a validated probe plan.
///
/// ## Runtime policy
///
/// - **Policy revalidation:** `plan`'s `base_url` is revalidated against the
///   [`BaseUrlPolicy`] stored on the plan at construction before any request;
///   a manually assembled or stale plan that targets a remote host without the
///   required policy is refused with [`ProbeRunError::InvalidBaseUrl`].
/// - **Auth:** `[auth]` is expanded from the injected `env` lookup at run
///   time. The expanded header is sent on every authenticated request except
///   when a step header with the same name (case-insensitive) overrides it.
///   Missing environment variables, or expanded values containing control
///   characters, fail preflight with [`ProbeRunError`] before any HTTP request.
/// - **Ordering and continuation:** Steps run strictly in order. Preflight
///   failures (invalid base URL, auth expansion failure) return `Err`; after
///   preflight, every step receives a [`StepOutcome`] and later steps still
///   run. A status mismatch sets `status_matched = false` (it is not itself a
///   step error) and does not prevent parsing/saving from the response. If a
///   step's `save` cannot be captured (invalid JSON or missing path), the
///   step records an error and publishes none of that step's variables;
///   dependent later steps fail with [`ProbeRunError::UnresolvedPlaceholder`].
/// - **Paths:** `{{var}}` values in paths are percent-encoded as a single
///   path segment (only ASCII alphanumerics, `-`, `_`, `.`, `~` remain
///   literal), so `/`, `?`, `#`, `%` and similar cannot inject segments or
///   query text. A value that is exactly `.` or `..`, or that contains `\`,
///   is rejected. The resolved URL origin must equal the base origin.
/// - **Headers/body/JSON:** `{{var}}` values are substituted as raw text
///   (strings use their unquoted contents; numbers/booleans/objects/arrays
///   use compact JSON). Header substitution rejects control characters. JSON
///   string values are substituted before `serde_json` serializes the body,
///   so quotes/newlines in values are escaped correctly. A `json` step gets
///   `Content-Type: application/json` unless it supplies that header. A
///   `body` step sends its raw UTF-8 bytes with no implicit content type.
///   A body or JSON body explicitly set on GET/HEAD is sent as given; no body
///   is synthesized otherwise.
/// - **Redirects / limits / encoding:** Automatic redirects are disabled; a
///   3xx response is recorded as the step status and its `Location` is not
///   followed. Responses are read with a byte cap (`max_response_size`)
///   and non-UTF-8/non-JSON bodies do not error unless `save` requires JSON.
/// - **Unauthenticated probe:** With `check_unauthenticated` and `[auth]`,
///   each step first sends the same request without the `[auth]` header
///   (including omitting any step override of that header name) and records
///   only its status; failures are ignored. Because this duplicates every
///   step, including mutating verbs, it is off by default.
#[derive(Debug, Clone)]
pub struct ProbeRunner {
    options: RunOptions,
}

impl ProbeRunner {
    /// Create a runner with the given options.
    #[must_use]
    pub fn new(options: RunOptions) -> Self {
        Self { options }
    }

    /// Options this runner executes with.
    #[must_use]
    pub fn options(&self) -> &RunOptions {
        &self.options
    }

    /// Execute `plan` using the runner's options and the injected environment.
    pub fn run(
        &self,
        plan: &ProbePlan,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeRunResult, ProbeRunError> {
        run_plan(plan, &self.options, env)
    }
}

/// Execute `plan` in step order with `options` and the injected `env` lookup.
///
/// See [`ProbeRunner`] for the full runtime policy.
pub fn run_plan(
    plan: &ProbePlan,
    options: &RunOptions,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<ProbeRunResult, ProbeRunError> {
    let base_url = validate_base_url(plan.base_url(), plan.policy()).map_err(|err| {
        let reason = match err {
            ProbeError::InvalidBaseUrl { reason } => reason,
            other => other.to_string(),
        };
        ProbeRunError::InvalidBaseUrl { reason }
    })?;
    if plan.steps().is_empty() {
        return Err(ProbeRunError::InvalidPlan {
            reason: "probe plan must define at least one step".to_string(),
        });
    }

    let auth = plan
        .auth()
        .map(|config| expand_auth(config, env))
        .transpose()?;

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(options.timeout))
        .timeout_connect(Some(options.timeout))
        .timeout_per_read(Some(options.timeout))
        .user_agent("nasca-probe/0.1")
        .build()
        .into();

    let base_origin = base_url.origin().ascii_serialization();
    let mut variables: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut steps = Vec::with_capacity(plan.steps().len());

    for step in plan.steps() {
        steps.push(execute_step(
            &agent,
            &base_url,
            &base_origin,
            auth.as_ref(),
            step,
            options,
            &mut variables,
        ));
    }

    Ok(ProbeRunResult {
        base_url: plan.base_url().to_string(),
        auth_configured: plan.auth().is_some(),
        steps,
    })
}

/// Expanded `[auth]` header. Deliberately does not derive `Debug` so secret
/// values cannot leak through formatting.
struct PreparedAuth {
    header: String,
    value: String,
}

fn expand_auth(
    auth: &AuthConfig,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<PreparedAuth, ProbeRunError> {
    let segments = auth
        .template_segments()
        .map_err(|err| ProbeRunError::InvalidAuthConfig {
            header: auth.header.clone(),
            reason: err.to_string(),
        })?;
    let mut value = String::new();
    for segment in segments {
        match segment {
            EnvTemplateSegment::Literal(text) => value.push_str(&text),
            EnvTemplateSegment::Var(name) => match env(&name) {
                Some(found) => value.push_str(&found),
                None => return Err(ProbeRunError::MissingEnvVar { var: name }),
            },
        }
    }
    if value.chars().any(char::is_control) {
        return Err(ProbeRunError::InvalidAuthHeader {
            header: auth.header.clone(),
            reason: "expanded value contains control characters".to_string(),
        });
    }
    Ok(PreparedAuth {
        header: auth.header.clone(),
        value,
    })
}

#[derive(Clone)]
struct PreparedRequest {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

fn execute_step(
    agent: &ureq::Agent,
    base_url: &Url,
    base_origin: &str,
    auth: Option<&PreparedAuth>,
    step: &Step,
    options: &RunOptions,
    variables: &mut BTreeMap<String, serde_json::Value>,
) -> StepOutcome {
    let mut outcome = StepOutcome {
        name: step.name.clone(),
        method: step.method,
        path_template: step.path.clone(),
        path_resolved: None,
        status: None,
        status_matched: false,
        expected_status: step.expect_status.clone(),
        unauthenticated_status: None,
        saved_variables: BTreeMap::new(),
        response_json: None,
        response_content_type: None,
        error: None,
    };
    if let Err(error) = execute_step_inner(
        agent,
        base_url,
        base_origin,
        auth,
        step,
        options,
        variables,
        &mut outcome,
    ) {
        outcome.error = Some(error);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn execute_step_inner(
    agent: &ureq::Agent,
    base_url: &Url,
    base_origin: &str,
    auth: Option<&PreparedAuth>,
    step: &Step,
    options: &RunOptions,
    variables: &mut BTreeMap<String, serde_json::Value>,
    outcome: &mut StepOutcome,
) -> Result<(), ProbeRunError> {
    let rendered_path = render_path(&step.path, &step.name, variables)?;
    if rendered_path.contains('\\') {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not contain `\\`".to_string(),
        });
    }
    if !rendered_path.starts_with('/') {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must begin with '/'".to_string(),
        });
    }
    if rendered_path
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not contain control characters or whitespace".to_string(),
        });
    }

    let resolved = base_url
        .join(&rendered_path)
        .map_err(|err| ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: err.to_string(),
        })?;
    if !same_origin(base_url, &resolved) {
        return Err(ProbeRunError::OriginChanged {
            step: step.name.clone(),
            base_origin: base_origin.to_string(),
            resolved_origin: resolved.origin().ascii_serialization(),
        });
    }
    if rendered_path.starts_with("//") {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not start with '//'".to_string(),
        });
    }
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(ProbeRunError::OriginChanged {
            step: step.name.clone(),
            base_origin: base_origin.to_string(),
            resolved_origin: resolved.origin().ascii_serialization(),
        });
    }
    let mut resolved_path = resolved.path().to_string();
    if let Some(query) = resolved.query() {
        resolved_path.push('?');
        resolved_path.push_str(query);
    }
    outcome.path_resolved = Some(resolved_path);

    let mut headers = Vec::new();
    for (name, template) in &step.headers {
        let value = render_template(template, &step.name, variables, |_, text| {
            Ok(text.to_string())
        })?;
        if value.chars().any(char::is_control) {
            return Err(ProbeRunError::InvalidHeaderValue {
                step: step.name.clone(),
                header: name.clone(),
                reason: "substituted value contains control characters".to_string(),
            });
        }
        headers.push((name.clone(), value));
    }
    if let Some(auth) = auth
        && !has_header(&headers, &auth.header)
    {
        headers.push((auth.header.clone(), auth.value.clone()));
    }

    let body = if let Some(json) = &step.json {
        if !has_header(&headers, "content-type") {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        let substituted = substitute_json(json, &step.name, variables)?;
        let bytes = serde_json::to_vec(&substituted).map_err(|err| ProbeRunError::Json {
            step: step.name.clone(),
            message: format!("failed to serialize JSON body: {err}"),
        })?;
        Some(bytes)
    } else if let Some(raw) = &step.body {
        let substituted =
            render_template(raw, &step.name, variables, |_, text| Ok(text.to_string()))?;
        Some(substituted.into_bytes())
    } else {
        None
    };

    let prepared = PreparedRequest {
        method: step.method,
        url: resolved.to_string(),
        headers,
        body,
    };

    if options.check_unauthenticated
        && let Some(auth) = auth
    {
        let mut unauthenticated = prepared.clone();
        unauthenticated
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case(&auth.header));
        if let Ok(response) = send_request(agent, &unauthenticated, &step.name) {
            outcome.unauthenticated_status = Some(response.status().as_u16());
        }
    }

    let response = send_request(agent, &prepared, &step.name)?;
    let status = response.status().as_u16();
    outcome.status = Some(status);
    outcome.status_matched = step.expect_status.contains(&status);
    outcome.response_content_type = response
        .headers()
        .get(ureq::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);

    let mut body = response.into_body();
    let bytes = match body
        .with_config()
        .limit(options.max_response_size as u64)
        .read_to_vec()
    {
        Ok(bytes) => bytes,
        Err(ureq::Error::BodyExceedsLimit(_)) => {
            return Err(ProbeRunError::ResponseTooLarge {
                step: step.name.clone(),
                limit: options.max_response_size,
            });
        }
        Err(err) => return Err(map_ureq_error(&step.name, err)),
    };

    let response_json = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => Some(value),
            Err(err) => {
                if !step.save.is_empty() {
                    return Err(ProbeRunError::Json {
                        step: step.name.clone(),
                        message: format!("response body is not valid JSON: {err}"),
                    });
                }
                None
            }
        }
    };

    outcome.response_json = response_json.clone();
    if !step.save.is_empty() {
        let Some(json) = &response_json else {
            return Err(ProbeRunError::Json {
                step: step.name.clone(),
                message: "response body is empty; cannot capture saved variables".to_string(),
            });
        };
        let mut captured = BTreeMap::new();
        for (variable, spec) in &step.save {
            let value =
                resolve_json_path(json, &spec.segments).ok_or_else(|| ProbeRunError::SavePath {
                    step: step.name.clone(),
                    variable: variable.clone(),
                    path: spec.path.clone(),
                })?;
            captured.insert(variable.clone(), value.clone());
        }
        for (variable, value) in &captured {
            variables.insert(variable.clone(), value.clone());
        }
        outcome.saved_variables = captured;
    }

    Ok(())
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers
        .iter()
        .any(|(header, _)| header.eq_ignore_ascii_case(name))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn value_to_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn render_template<F>(
    template: &str,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
    mut transform: F,
) -> Result<String, ProbeRunError>
where
    F: FnMut(&str, &str) -> Result<String, ProbeRunError>,
{
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    loop {
        let Some(start) = rest.find("{{") else {
            if rest.contains("}}") {
                return Err(ProbeRunError::InvalidPlaceholder {
                    step: step.to_string(),
                    message: "stray `}}` without a matching `{{` placeholder".to_string(),
                });
            }
            output.push_str(rest);
            break;
        };
        let before = &rest[..start];
        if before.contains("}}") {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "stray `}}` without a matching `{{` placeholder".to_string(),
            });
        }
        output.push_str(before);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "unclosed `{{` placeholder".to_string(),
            });
        };
        let name = &after_open[..end];
        if !is_valid_identifier(name) {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "placeholder name must match [A-Za-z_][A-Za-z0-9_]*".to_string(),
            });
        }
        let value = variables
            .get(name)
            .ok_or_else(|| ProbeRunError::UnresolvedPlaceholder {
                step: step.to_string(),
                variable: name.to_string(),
            })?;
        let text = value_to_text(value);
        output.push_str(&transform(name, &text)?);
        rest = &after_open[end + 2..];
    }
    Ok(output)
}

fn render_path(
    template: &str,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
) -> Result<String, ProbeRunError> {
    render_template(template, step, variables, |name, value| {
        if value.contains('\\') {
            return Err(ProbeRunError::UnsafePathValue {
                step: step.to_string(),
                variable: name.to_string(),
                reason: "value must not contain `\\`".to_string(),
            });
        }
        if value == "." || value == ".." {
            return Err(ProbeRunError::UnsafePathValue {
                step: step.to_string(),
                variable: name.to_string(),
                reason: "value must not be a `.` or `..` path segment".to_string(),
            });
        }
        Ok(encode_path_segment(value))
    })
}

fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    encoded
}

fn substitute_json(
    value: &serde_json::Value,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, ProbeRunError> {
    match value {
        serde_json::Value::String(text) => Ok(serde_json::Value::String(render_template(
            text,
            step,
            variables,
            |_, value| Ok(value.to_string()),
        )?)),
        serde_json::Value::Array(items) => {
            let mut output = Vec::with_capacity(items.len());
            for item in items {
                output.push(substitute_json(item, step, variables)?);
            }
            Ok(serde_json::Value::Array(output))
        }
        serde_json::Value::Object(map) => {
            let mut output = serde_json::Map::with_capacity(map.len());
            for (key, item) in map {
                output.insert(key.clone(), substitute_json(item, step, variables)?);
            }
            Ok(serde_json::Value::Object(output))
        }
        other => Ok(other.clone()),
    }
}

fn resolve_json_path<'a>(
    value: &'a serde_json::Value,
    segments: &[JsonPathSegment],
) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for segment in segments {
        current = match (segment, current) {
            (JsonPathSegment::Field(name), serde_json::Value::Object(map)) => map.get(name)?,
            (JsonPathSegment::Index(index), serde_json::Value::Array(items)) => {
                items.get(*index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

fn to_http_method(method: Method) -> ureq::http::Method {
    use ureq::http::Method as HttpMethod;
    match method {
        Method::Get => HttpMethod::GET,
        Method::Post => HttpMethod::POST,
        Method::Put => HttpMethod::PUT,
        Method::Patch => HttpMethod::PATCH,
        Method::Delete => HttpMethod::DELETE,
        Method::Head => HttpMethod::HEAD,
        Method::Options => HttpMethod::OPTIONS,
        Method::Trace => HttpMethod::TRACE,
        Method::Connect => HttpMethod::CONNECT,
    }
}

fn send_request(
    agent: &ureq::Agent,
    request: &PreparedRequest,
    step: &str,
) -> Result<ureq::http::Response<ureq::Body>, ProbeRunError> {
    let mut builder = ureq::http::Request::builder()
        .method(to_http_method(request.method))
        .uri(request.url.as_str());
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let result = match &request.body {
        Some(bytes) => {
            let req = builder
                .body(bytes.clone())
                .map_err(|err| ProbeRunError::InvalidRequest {
                    step: step.to_string(),
                    reason: format!("could not build HTTP request: {err}"),
                })?;
            agent.run(req)
        }
        None => {
            let req = builder
                .body(())
                .map_err(|err| ProbeRunError::InvalidRequest {
                    step: step.to_string(),
                    reason: format!("could not build HTTP request: {err}"),
                })?;
            agent.run(req)
        }
    };
    result.map_err(|err| map_ureq_error(step, err))
}

fn map_ureq_error(step: &str, err: ureq::Error) -> ProbeRunError {
    match err {
        ureq::Error::Timeout(_) => ProbeRunError::Timeout {
            step: step.to_string(),
        },
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            ProbeRunError::Timeout {
                step: step.to_string(),
            }
        }
        other => ProbeRunError::Http {
            step: step.to_string(),
            source: other.to_string(),
        },
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProbePlan {
    base_url: String,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAuth {
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    name: String,
    method: String,
    path: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    json: Option<serde_json::Value>,
    #[serde(default)]
    expect_status: Option<Vec<i64>>,
    #[serde(default)]
    save: BTreeMap<String, String>,
}

/// Validate one step into its typed form.
///
/// `saved_vars` contains only variables saved by earlier steps. Placeholders on
/// this step are checked against that set, and the caller adds this step's save
/// variables only after validation succeeds.
fn validate_step(
    raw: RawStep,
    seen_names: &BTreeSet<String>,
    saved_vars: &BTreeSet<String>,
) -> Result<Step, String> {
    if raw.name.trim().is_empty() {
        return Err("step name must not be empty".to_string());
    }
    if raw.name != raw.name.trim() {
        return Err("step name must not have leading or trailing whitespace".to_string());
    }
    if raw.name.chars().any(char::is_control) {
        return Err("step name must not contain control characters".to_string());
    }
    if seen_names.contains(&raw.name) {
        return Err(format!("duplicate step name `{}`", raw.name));
    }

    let method = Method::parse(&raw.method)
        .ok_or_else(|| format!("invalid HTTP method `{}`", raw.method))?;

    if !raw.path.starts_with('/') {
        return Err("path must start with '/'".to_string());
    }
    if raw.path.starts_with("//") {
        return Err(
            "path must not start with '//' (scheme-relative paths could bypass the base_url \
             host lock)"
                .to_string(),
        );
    }
    if raw.path.contains('\\') {
        return Err(
            "path must not contain `\\` (WHATWG URL resolution treats it as a path separator \
             and could bypass the base_url host lock)"
                .to_string(),
        );
    }
    if raw
        .path
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("path must not contain control characters or whitespace".to_string());
    }
    validate_placeholders(&raw.path, saved_vars, "path")?;

    let mut headers = BTreeMap::new();
    for (name, value) in raw.headers {
        validate_header_name(&name)
            .map_err(|message| format!("invalid header `{name}`: {message}"))?;
        validate_header_value(&value)
            .map_err(|message| format!("invalid value for header `{name}`: {message}"))?;
        validate_placeholders(&value, saved_vars, &format!("header `{name}`"))?;
        headers.insert(name, value);
    }

    if raw.body.is_some() && raw.json.is_some() {
        return Err("step must not set both `json` and `body`".to_string());
    }
    if let Some(body) = &raw.body {
        validate_placeholders(body, saved_vars, "body")?;
    }
    if let Some(json) = &raw.json {
        validate_json_placeholders(json, saved_vars)?;
    }

    let statuses = raw.expect_status.unwrap_or_else(|| vec![200]);
    if statuses.is_empty() {
        return Err("expect_status must not be empty".to_string());
    }
    let mut expect_status = Vec::with_capacity(statuses.len());
    for status in statuses {
        if !(100..=599).contains(&status) {
            return Err(format!(
                "expect_status value {status} is outside the valid HTTP status range 100..=599"
            ));
        }
        expect_status.push(status as u16);
    }

    let mut save = BTreeMap::new();
    for (variable, path) in raw.save {
        if !is_valid_identifier(&variable) {
            return Err(format!(
                "save variable `{variable}` must be an identifier ([A-Za-z_][A-Za-z0-9_]*)"
            ));
        }
        let segments = parse_json_path(&path)?;
        save.insert(variable, SaveSpec { path, segments });
    }

    Ok(Step {
        name: raw.name,
        method,
        path: raw.path,
        headers,
        body: raw.body,
        json: raw.json,
        expect_status,
        save,
    })
}

fn validate_auth(raw: RawAuth) -> Result<AuthConfig, ProbeError> {
    let (header, value) = match (raw.header, raw.value) {
        (Some(header), Some(value)) => (header, value),
        _ => {
            return Err(ProbeError::InvalidAuth {
                message: "[auth] requires both `header` and `value`".to_string(),
            });
        }
    };

    validate_header_name(&header).map_err(|message| ProbeError::InvalidAuth {
        message: format!("invalid auth header name: {message}"),
    })?;
    parse_env_template(&value)?;

    Ok(AuthConfig { header, value })
}

fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_http_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

fn validate_header_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("header name must not be empty");
    }
    if !name.chars().all(is_http_token_char) {
        return Err("header name must be a valid HTTP token");
    }
    Ok(())
}

fn validate_header_value(value: &str) -> Result<(), &'static str> {
    if value.chars().any(char::is_control) {
        return Err("header value must not contain control characters");
    }
    Ok(())
}

/// Extract and validate `{{var}}` references from a template string.
fn scan_placeholders(text: &str) -> Result<Vec<String>, String> {
    let mut variables = Vec::new();
    let mut rest = text;
    loop {
        let Some(start) = rest.find("{{") else {
            if rest.contains("}}") {
                return Err("stray `}}` without a matching `{{` placeholder".to_string());
            }
            break;
        };
        let before = &rest[..start];
        if before.contains("}}") {
            return Err("stray `}}` without a matching `{{` placeholder".to_string());
        }
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err("unclosed `{{` placeholder".to_string());
        };
        let name = &after_open[..end];
        if !is_valid_identifier(name) {
            return Err(format!(
                "invalid placeholder `{{{{{name}}}}}`; names must match [A-Za-z_][A-Za-z0-9_]*"
            ));
        }
        variables.push(name.to_string());
        rest = &after_open[end + 2..];
    }
    Ok(variables)
}

fn validate_placeholders(
    text: &str,
    saved_vars: &BTreeSet<String>,
    context: &str,
) -> Result<(), String> {
    for name in scan_placeholders(text)? {
        if !saved_vars.contains(&name) {
            return Err(format!(
                "placeholder `{{{{{name}}}}}` in {context} references unknown or not-yet-saved \
                 variable `{name}`; only variables saved by earlier steps may be referenced"
            ));
        }
    }
    Ok(())
}

fn validate_json_placeholders(
    value: &serde_json::Value,
    saved_vars: &BTreeSet<String>,
) -> Result<(), String> {
    match value {
        serde_json::Value::String(text) => validate_placeholders(text, saved_vars, "json body"),
        serde_json::Value::Array(items) => {
            for item in items {
                validate_json_placeholders(item, saved_vars)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                if key.contains("{{") || key.contains("}}") {
                    return Err(format!(
                        "json object key `{key}` must not contain placeholder braces"
                    ));
                }
                validate_json_placeholders(item, saved_vars)?;
            }
            Ok(())
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            Ok(())
        }
    }
}

/// Parse a simple JSON path (`$.field`, `$.field[0].nested`).
fn parse_json_path(path: &str) -> Result<Vec<JsonPathSegment>, String> {
    let Some(rest) = path.strip_prefix("$.") else {
        return Err("save JSON path must start with \"$.\"".to_string());
    };
    if rest.is_empty() {
        return Err("save JSON path must name a field after \"$.\"".to_string());
    }

    let bytes = rest.as_bytes();
    let mut index = 0;
    let mut segments = Vec::new();
    let mut expect_field = true;

    while index < bytes.len() {
        if expect_field {
            let start = index;
            while index < bytes.len() && bytes[index] != b'.' && bytes[index] != b'[' {
                index += 1;
            }
            if start == index {
                return Err("save JSON path contains an empty field name".to_string());
            }
            let field = &rest[start..index];
            if field
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace() || ch == ']')
            {
                return Err(format!(
                    "save JSON path field `{field}` contains forbidden characters"
                ));
            }
            segments.push(JsonPathSegment::Field(field.to_string()));
            expect_field = false;
            continue;
        }

        match bytes[index] {
            b'.' => {
                index += 1;
                if index >= bytes.len() {
                    return Err("save JSON path must not end with '.'".to_string());
                }
                expect_field = true;
            }
            b'[' => {
                index += 1;
                let start = index;
                while index < bytes.len() && bytes[index] != b']' {
                    if !bytes[index].is_ascii_digit() {
                        return Err(
                            "save JSON path index must be a non-negative decimal integer"
                                .to_string(),
                        );
                    }
                    index += 1;
                }
                if index >= bytes.len() {
                    return Err("save JSON path has an unclosed '['".to_string());
                }
                if start == index {
                    return Err("save JSON path has an empty index".to_string());
                }
                let parsed = rest[start..index]
                    .parse::<usize>()
                    .map_err(|_| "save JSON path index is too large".to_string())?;
                index += 1;
                segments.push(JsonPathSegment::Index(parsed));
            }
            b']' => return Err("save JSON path has an unexpected ']'".to_string()),
            _ => return Err("save JSON path has invalid syntax".to_string()),
        }
    }

    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    const BLUEPRINT_PLAN: &str = r#"
base_url = "http://127.0.0.1:8080"
# Refuses non-localhost unless `--allow-remote` is passed.

[auth]
# Optional header expansion from environment variables only (never hardcoded secrets)
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#;

    fn minimal_plan_with_steps(steps: &str) -> String {
        format!("base_url = \"http://127.0.0.1:8080\"\n{steps}")
    }

    fn single_step(body: &str) -> String {
        minimal_plan_with_steps(&format!(
            "[[steps]]\nname = \"only\"\nmethod = \"GET\"\npath = \"/ok\"\n{body}\n"
        ))
    }

    fn assert_invalid_step(input: &str, needle: &str) {
        match ProbePlan::from_toml_str(input) {
            Err(ProbeError::InvalidStep { message, .. }) => {
                assert!(
                    message.contains(needle),
                    "expected InvalidStep message containing {needle:?}, got {message:?}"
                );
            }
            other => panic!("expected InvalidStep({needle:?}), got {other:?}"),
        }
    }

    #[test]
    fn parses_full_blueprint_example_exactly() {
        let plan = ProbePlan::from_toml_str(BLUEPRINT_PLAN).expect("blueprint plan parses");
        assert_eq!(plan.base_url(), "http://127.0.0.1:8080");
        assert_eq!(
            plan.auth(),
            Some(&AuthConfig {
                header: "Authorization".to_string(),
                value: "Bearer ${NASCA_PROBE_TOKEN}".to_string(),
            })
        );
        assert_eq!(
            plan.auth().unwrap().env_var_names().unwrap(),
            vec!["NASCA_PROBE_TOKEN".to_string()]
        );
        assert_eq!(plan.steps().len(), 3);

        let create = &plan.steps()[0];
        assert_eq!(create.name, "create-run");
        assert_eq!(create.method, Method::Post);
        assert_eq!(create.path, "/api/runs");
        assert!(create.headers.is_empty());
        assert_eq!(create.body, None);
        assert_eq!(create.json, Some(serde_json::json!({ "seed": 42 })));
        assert_eq!(create.expect_status, vec![200, 201]);
        let save = create.save.get("run_id").expect("run_id save");
        assert_eq!(save.path, "$.id");
        assert_eq!(save.segments, vec![JsonPathSegment::Field("id".into())]);

        let get = &plan.steps()[1];
        assert_eq!(get.name, "get-run-config");
        assert_eq!(get.method, Method::Get);
        assert_eq!(get.path, "/api/runs/{{run_id}}/config");
        assert_eq!(get.expect_status, vec![200]);
        assert!(get.save.is_empty());
        assert_eq!(get.json, None);

        let delete = &plan.steps()[2];
        assert_eq!(delete.name, "delete-run");
        assert_eq!(delete.method, Method::Delete);
        assert_eq!(delete.path, "/api/runs/{{run_id}}");
        assert_eq!(delete.expect_status, vec![200, 204]);

        assert_eq!(
            plan.base_url_url().unwrap().as_str(),
            "http://127.0.0.1:8080/"
        );
    }

    #[test]
    fn auth_env_templates_accept_valid_forms() {
        assert_eq!(
            parse_env_template("${VAR}").unwrap(),
            vec![EnvTemplateSegment::Var("VAR".into())]
        );
        assert_eq!(
            parse_env_template("Bearer ${NASCA_PROBE_TOKEN}").unwrap(),
            vec![
                EnvTemplateSegment::Literal("Bearer ".into()),
                EnvTemplateSegment::Var("NASCA_PROBE_TOKEN".into()),
            ]
        );
        assert_eq!(
            parse_env_template("Basic ${A}-${B_2}").unwrap(),
            vec![
                EnvTemplateSegment::Literal("Basic ".into()),
                EnvTemplateSegment::Var("A".into()),
                EnvTemplateSegment::Literal("-".into()),
                EnvTemplateSegment::Var("B_2".into()),
            ]
        );
        let config = AuthConfig {
            header: "X-Api-Key".into(),
            value: "prefix-${KEY}-suffix".into(),
        };
        assert_eq!(config.env_var_names().unwrap(), vec!["KEY".to_string()]);
    }

    #[test]
    fn auth_env_templates_reject_hardcoded_and_malformed_values() {
        for (value, needle) in [
            ("", "empty"),
            ("hardcoded-secret", "hardcoded"),
            ("Bearer literal-token", "hardcoded"),
            ("Bearer ${UNCLOSED", "unclosed"),
            ("Bearer ${}", "invalid"),
            ("Bearer ${1BAD}", "invalid"),
            ("Bearer ${BAD-NAME}", "invalid"),
            ("Bearer ${VAR} $LITERAL", "literal `$`"),
            ("Bearer $VAR", "literal `$`"),
            ("Bearer ${VAR}\n", "control"),
        ] {
            match parse_env_template(value) {
                Err(ProbeError::InvalidAuth { message }) => {
                    assert!(
                        message.contains(needle),
                        "value {value:?}: expected {needle:?} in {message:?}"
                    );
                    assert!(
                        !message.contains("hardcoded-secret") && !message.contains("literal-token"),
                        "error must not echo auth value: {message:?}"
                    );
                }
                other => panic!("value {value:?}: expected InvalidAuth, got {other:?}"),
            }
        }
    }

    #[test]
    fn auth_table_requires_both_header_and_value() {
        for auth in [
            "[auth]\nheader = \"Authorization\"\n",
            "[auth]\nvalue = \"Bearer ${TOKEN}\"\n",
            "[auth]\n",
        ] {
            let input = format!(
                "base_url = \"http://127.0.0.1:8080\"\n{auth}[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
            );
            match ProbePlan::from_toml_str(&input) {
                Err(ProbeError::InvalidAuth { message }) => {
                    assert!(message.contains("both"), "unexpected message: {message}");
                }
                other => panic!("expected InvalidAuth, got {other:?}"),
            }
        }
    }

    #[test]
    fn auth_table_rejects_bad_header_name_and_hardcoded_value() {
        let bad_header = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Bad Header"
value = "Bearer ${TOKEN}"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        match ProbePlan::from_toml_str(bad_header) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(message.contains("header name"), "{message}");
            }
            other => panic!("expected InvalidAuth, got {other:?}"),
        }

        let hardcoded = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "supersecret-value"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        match ProbePlan::from_toml_str(hardcoded) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(message.contains("hardcoded"), "{message}");
                assert!(!message.contains("supersecret-value"), "{message}");
            }
            other => panic!("expected InvalidAuth, got {other:?}"),
        }
    }

    #[test]
    fn parses_plan_without_auth() {
        let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(plan.auth(), None);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].expect_status, vec![200]);
    }

    #[test]
    fn localhost_base_url_variants_are_accepted() {
        for url in [
            "http://127.0.0.1:8080",
            "http://127.0.0.1",
            "https://localhost",
            "http://localhost:8080",
            "http://LOCALHOST:8080",
            "http://[::1]:8080",
            "https://[::1]",
            "http://127.0.0.1:8080/",
        ] {
            let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
            assert!(is_localhost_url(&parsed), "{url}");
        }
    }

    #[test]
    fn remote_hosts_are_refused_by_default_and_need_both_flags() {
        let remote_input = "base_url = \"https://api.example.com:8443\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n";

        match ProbePlan::from_toml_str(remote_input) {
            Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
            other => panic!("expected RemoteNotAllowed, got {other:?}"),
        }

        match validate_base_url("https://api.example.com", BaseUrlPolicy::new(false, true)) {
            Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
            other => panic!("expected RemoteNotAllowed, got {other:?}"),
        }
        match validate_base_url("https://api.example.com", BaseUrlPolicy::new(true, false)) {
            Err(ProbeError::RemoteConfirmationRequired { host }) => {
                assert_eq!(host, "api.example.com");
            }
            other => panic!("expected RemoteConfirmationRequired, got {other:?}"),
        }

        let allowed =
            ProbePlan::from_toml_str_with_policy(remote_input, BaseUrlPolicy::new(true, true))
                .expect("remote plan allowed with both flags");
        assert_eq!(allowed.base_url(), "https://api.example.com:8443");

        for url in [
            "http://127.0.0.2:8080",
            "http://0.0.0.0:8080",
            "http://localhost.evil.example",
            "http://[::2]:8080",
            "http://example.com",
        ] {
            let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
            assert!(
                matches!(err, ProbeError::RemoteNotAllowed { .. }),
                "{url}: unexpected {err:?}"
            );
        }
        for url in [
            "http://127.0.0.1.example",
            "http://localhost:8080@evil.example",
        ] {
            let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
            assert!(
                matches!(
                    err,
                    ProbeError::RemoteNotAllowed { .. } | ProbeError::InvalidBaseUrl { .. }
                ),
                "{url}: unexpected {err:?}"
            );
        }
    }

    #[test]
    fn invalid_base_urls_are_rejected() {
        for url in [
            "",
            " ",
            " 127.0.0.1:8080",
            "http://127.0.0.1:8080 ",
            "127.0.0.1:8080",
            "http://",
            "ftp://127.0.0.1:8080",
            "ws://localhost:8080",
            "http://user:pass@127.0.0.1:8080",
            "http://user@localhost:8080",
            "http://localhost:8080?x=1",
            "http://localhost:8080/#frag",
            "http://[::1",
            "http://127.0.0.1:65535/base",
            "http://localhost:8080/api/v1",
            "https://localhost/base/",
        ] {
            match validate_base_url(url, BaseUrlPolicy::new(true, true)) {
                Err(ProbeError::InvalidBaseUrl { .. }) => {}
                other => panic!("{url:?}: expected InvalidBaseUrl, got {other:?}"),
            }
        }

        // A non-root path component is rejected with a clear reason rather
        // than being silently discarded by `base_url.join(step.path)`.
        let err = validate_base_url("http://127.0.0.1:65535/base", BaseUrlPolicy::LOCAL_ONLY)
            .unwrap_err();
        match err {
            ProbeError::InvalidBaseUrl { reason } => {
                assert!(reason.contains("path"), "{reason}");
                assert!(reason.contains("/base"), "{reason}");
            }
            other => panic!("expected InvalidBaseUrl, got {other:?}"),
        }

        // Error messages must not leak credentials embedded in a URL.
        let err = validate_base_url(
            "http://user:topsecret@localhost:8080",
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .unwrap_err();
        assert!(!err.to_string().contains("topsecret"), "{err}");
    }

    #[test]
    fn step_names_must_be_nonempty_trimmed_and_unique() {
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \"\""),
            "must not be empty",
        );
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \"  \""),
            "must not be empty",
        );
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \" only \""),
            "leading or trailing",
        );
        let dup = minimal_plan_with_steps(
            r#"
[[steps]]
name = "same"
method = "GET"
path = "/a"
[[steps]]
name = "same"
method = "GET"
path = "/b"
"#,
        );
        assert_invalid_step(&dup, "duplicate");
    }

    #[test]
    fn methods_are_validated_and_canonicalized() {
        assert_eq!(Method::parse("get"), Some(Method::Get));
        assert_eq!(Method::parse("Post"), Some(Method::Post));
        assert_eq!(Method::parse("PATCH"), Some(Method::Patch));
        assert_eq!(Method::parse("fetch"), None);
        assert_eq!(Method::parse(" GET"), None);
        assert_eq!(Method::parse(""), None);
        for method in [
            Method::Get,
            Method::Post,
            Method::Put,
            Method::Patch,
            Method::Delete,
            Method::Head,
            Method::Options,
            Method::Trace,
            Method::Connect,
        ] {
            assert_eq!(Method::parse(method.as_str()), Some(method));
            assert_eq!(method.to_string(), method.as_str());
        }

        let input = single_step("").replace("method = \"GET\"", "method = \"post\"");
        let plan = ProbePlan::from_toml_str(&input).unwrap();
        assert_eq!(plan.steps()[0].method, Method::Post);
        assert_eq!(plan.steps()[0].method.as_str(), "POST");

        assert_invalid_step(
            &single_step("").replace("method = \"GET\"", "method = \"BREW\""),
            "invalid HTTP method",
        );
    }

    #[test]
    fn paths_must_be_absolute_and_not_scheme_relative() {
        for bad in ["api/runs", "", " /a", "//evil.example/a", "/a b"] {
            let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
            assert_invalid_step(&input, "path");
        }
        let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(plan.steps()[0].path, "/ok");
    }

    #[test]
    fn expect_status_range_nonempty_and_default() {
        for bad in ["[]", "[99]", "[600]", "[-1]", "[200, 0]", "[100, 601]"] {
            let input = single_step(&format!("expect_status = {bad}"));
            assert_invalid_step(&input, "expect_status");
        }
        let plan =
            ProbePlan::from_toml_str(&single_step("expect_status = [100, 200, 599]")).unwrap();
        assert_eq!(plan.steps()[0].expect_status, vec![100, 200, 599]);
        let default = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(default.steps()[0].expect_status, vec![200]);
    }

    #[test]
    fn save_paths_and_variable_names_are_validated() {
        let plan = ProbePlan::from_toml_str(&single_step(
            "save = { item = \"$.data.items[0].id\", first = \"$.items[12][0]\" }",
        ))
        .unwrap();
        assert_eq!(
            plan.steps()[0].save["item"].segments,
            vec![
                JsonPathSegment::Field("data".into()),
                JsonPathSegment::Field("items".into()),
                JsonPathSegment::Index(0),
                JsonPathSegment::Field("id".into()),
            ]
        );
        assert_eq!(
            plan.steps()[0].save["first"].segments,
            vec![
                JsonPathSegment::Field("items".into()),
                JsonPathSegment::Index(12),
                JsonPathSegment::Index(0),
            ]
        );

        for bad_path in [
            "id", "$", "$.", "$..id", "$.a..b", "$.a.", "$.a[", "$.a[]", "$.a[x]", "$.a[-1]",
            "$.a[0", "$.a]", "$.a b", "$[0]",
        ] {
            let input = single_step(&format!("save = {{ value = {bad_path:?} }}"));
            assert_invalid_step(&input, "save JSON path");
        }

        for bad_var in ["1bad", "bad-name", "a.b"] {
            let input = single_step(&format!("save = {{ {bad_var:?} = \"$.id\" }}"));
            assert_invalid_step(&input, "save variable");
        }
    }

    #[test]
    fn placeholders_must_reference_earlier_saves() {
        let ok = minimal_plan_with_steps(
            r#"
[[steps]]
name = "create"
method = "POST"
path = "/runs"
expect_status = [201]
save = { run_id = "$.id" }
[[steps]]
name = "fetch"
method = "POST"
path = "/runs/{{run_id}}"
headers = { "X-Run" = "{{run_id}}" }
body = "id={{run_id}}"
"#,
        );
        let plan = ProbePlan::from_toml_str(&ok).unwrap();
        assert_eq!(plan.steps()[1].headers["X-Run"], "{{run_id}}");
        assert_eq!(plan.steps()[1].body.as_deref(), Some("id={{run_id}}"));

        // Unknown in the first step.
        assert_invalid_step(
            &minimal_plan_with_steps(
                "[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/{{missing}}\"\n",
            ),
            "not-yet-saved",
        );

        // Forward reference to a later step's save.
        let forward = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{later}}"
[[steps]]
name = "second"
method = "GET"
path = "/x"
save = { later = "$.id" }
"#,
        );
        assert_invalid_step(&forward, "not-yet-saved");

        // A step cannot reference a variable it saves itself.
        let same_step = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{mine}}"
save = { mine = "$.id" }
"#,
        );
        assert_invalid_step(&same_step, "not-yet-saved");

        for bad in ["/{{}}", "/{{1bad}}", "/{{unclosed"] {
            let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
            assert_invalid_step(&input, "placeholder");
        }
        let bad_space = single_step("body = \"{{ bad }}\"");
        assert_invalid_step(&bad_space, "placeholder");

        // Placeholders in JSON string values and nested JSON are validated too.
        let bad_json = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
json = { nested = { value = "{{later}}" } }
"#,
        );
        assert_invalid_step(&bad_json, "json body");

        let ok_json = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
save = { id = "$.id" }
[[steps]]
name = "second"
method = "POST"
path = "/y"
json = { nested = [1, "{{id}}", { "k" = "pre-{{id}}" }] }
"#,
        );
        let plan = ProbePlan::from_toml_str(&ok_json).unwrap();
        assert_eq!(
            plan.steps()[1].json,
            Some(serde_json::json!({ "nested": [1, "{{id}}", { "k": "pre-{{id}}" }] }))
        );
    }

    #[test]
    fn headers_and_body_options_are_parsed_and_validated() {
        let with_headers =
            single_step(r#"headers = { "X-Trace" = "abc", "Content-Type" = "application/json" }"#);
        let plan = ProbePlan::from_toml_str(&with_headers).unwrap();
        assert_eq!(plan.steps()[0].headers["X-Trace"], "abc");
        assert_eq!(plan.steps()[0].headers["Content-Type"], "application/json");

        let raw_body = single_step("body = \"\"\"line one\nline two\"\"\"");
        let plan = ProbePlan::from_toml_str(&raw_body).unwrap();
        assert_eq!(plan.steps()[0].body.as_deref(), Some("line one\nline two"));
        assert_eq!(plan.steps()[0].json, None);

        let both = single_step("body = \"raw\"\njson = { a = 1 }");
        assert_invalid_step(&both, "both `json` and `body`");

        for bad_header in ["\"Bad Header\" = \"x\"", "\"X-Ok\" = \"bad\\nvalue\""] {
            let input = single_step(&format!("headers = {{ {bad_header} }}"));
            assert_invalid_step(&input, "header");
        }

        // Inline table, array, booleans, floats and nested values survive.
        let rich_json = single_step(
            "json = { n = 42, f = 1.5, ok = true, items = [1, 2], nested = { a = \"b\" } }",
        );
        let plan = ProbePlan::from_toml_str(&rich_json).unwrap();
        assert_eq!(
            plan.steps()[0].json,
            Some(serde_json::json!({
                "n": 42,
                "f": 1.5,
                "ok": true,
                "items": [1, 2],
                "nested": { "a": "b" }
            }))
        );
    }

    #[test]
    fn null_is_rejected_as_toml_value_and_missing_fields_are_parse_errors() {
        let null_json = single_step("json = { a = null }");
        assert!(matches!(
            ProbePlan::from_toml_str(&null_json),
            Err(ProbeError::Parse(_))
        ));

        assert!(matches!(
            ProbePlan::from_toml_str("[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"),
            Err(ProbeError::Parse(_))
        ));
        assert!(matches!(
            ProbePlan::from_toml_str("base_url = \"http://localhost:1\"\n"),
            Err(ProbeError::InvalidPlan { .. })
        ));
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let unknown_top = format!(
            "base_url = \"http://127.0.0.1:8080\"\nwhat = 1\n{}",
            "[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
        );
        assert!(matches!(
            ProbePlan::from_toml_str(&unknown_top),
            Err(ProbeError::Parse(_))
        ));

        let unknown_step = single_step("bogus = 1");
        assert!(matches!(
            ProbePlan::from_toml_str(&unknown_step),
            Err(ProbeError::Parse(_))
        ));

        let unknown_auth = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"
extra = "no"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        assert!(matches!(
            ProbePlan::from_toml_str(unknown_auth),
            Err(ProbeError::Parse(_))
        ));
    }

    #[test]
    fn from_path_reads_plan_and_reports_missing_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nasca.probe.toml");
        fs::write(&path, BLUEPRINT_PLAN).unwrap();
        let plan = ProbePlan::from_path(&path).unwrap();
        assert_eq!(plan.steps().len(), 3);

        let missing = dir.path().join("does-not-exist.toml");
        match ProbePlan::from_path(&missing) {
            Err(ProbeError::Io { path: reported, .. }) => assert_eq!(reported, missing),
            other => panic!("expected Io, got {other:?}"),
        }

        let remote_path = dir.path().join("remote.toml");
        fs::write(
            &remote_path,
            "base_url = \"https://api.example.com\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n",
        )
        .unwrap();
        assert!(matches!(
            ProbePlan::from_path(&remote_path),
            Err(ProbeError::RemoteNotAllowed { .. })
        ));
        let plan =
            ProbePlan::from_path_with_policy(&remote_path, BaseUrlPolicy::new(true, true)).unwrap();
        assert_eq!(plan.base_url(), "https://api.example.com");
    }

    #[test]
    fn errors_display_clearly() {
        let err = ProbeError::RemoteNotAllowed {
            host: "evil.example".into(),
        };
        let message = err.to_string();
        assert!(message.contains("evil.example"), "{message}");
        assert!(message.contains("--allow-remote"), "{message}");

        let err = ProbeError::InvalidStep {
            index: 2,
            name: Some("create".into()),
            message: "bad".into(),
        };
        assert_eq!(err.to_string(), "invalid probe step[2] (`create`): bad");
    }
    #[test]
    fn backslash_paths_and_stray_braces_are_rejected() {
        for path in ["/\\\\evil.example", "/api/\\\\x"] {
            let toml = format!(
                "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\n"
            );
            let err = ProbePlan::from_toml_str(&toml).expect_err(path);
            assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
        }
        for path in ["/x}}", "/{{a}}}}"] {
            let toml = format!(
                "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\nsave = {{ a = \"$.id\" }}\n"
            );
            let err = ProbePlan::from_toml_str(&toml).expect_err(path);
            assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
        }
        let key_toml = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"POST\"\npath = \"/x\"\njson = { \"{{later}}\" = 1 }\n";
        let err = ProbePlan::from_toml_str(key_toml).expect_err("json key braces");
        assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
    }

    #[test]
    fn base_url_and_localhost_normalization_edges() {
        for bad in [
            "http://local\nhost:8080",
            "http://localhost:8080/a b",
            "http://localhost\t:8080",
        ] {
            assert!(
                matches!(
                    validate_base_url(bad, BaseUrlPolicy::LOCAL_ONLY),
                    Err(ProbeError::InvalidBaseUrl { .. })
                ),
                "{bad}"
            );
        }
        for url in [
            "http://127.1:8080",
            "http://2130706433:8080",
            "http://0x7f.0.0.1:8080",
            "http://0177.0.0.1:8080",
        ] {
            let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
            assert!(is_localhost_url(&parsed), "{url}");
        }
        for url in [
            "http://127.0.0.1.nip.io",
            "http://localhost.",
            "http://[::ffff:127.0.0.1]:8080",
            "http://localhost\\@evil.example",
        ] {
            assert!(
                validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).is_err(),
                "{url} must be refused"
            );
        }
        let duplicate_save = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"/x\"\nsave = { a = \"$.id\", a = \"$.id2\" }\n";
        assert!(ProbePlan::from_toml_str(duplicate_save).is_err());
    }
}

#[cfg(test)]
mod runner_tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }

        fn header_values(&self, name: &str) -> Vec<&str> {
            self.headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
                .collect()
        }
    }

    struct ServerResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        delay: Option<Duration>,
        abort: bool,
    }

    impl ServerResponse {
        fn json(status: u16, value: serde_json::Value) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: serde_json::to_vec(&value).unwrap(),
                delay: None,
                abort: false,
            }
        }

        fn text(status: u16, body: &str) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: body.as_bytes().to_vec(),
                delay: None,
                abort: false,
            }
        }

        fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), content_type.into())],
                body,
                delay: None,
                abort: false,
            }
        }

        fn empty(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: Vec::new(),
                delay: None,
                abort: false,
            }
        }

        fn abort() -> Self {
            Self {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
                delay: None,
                abort: true,
            }
        }

        fn with_header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        fn delayed(mut self, delay: Duration) -> Self {
            self.delay = Some(delay);
            self
        }
    }

    struct TestServer {
        base_url: String,
        recorded: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start<F>(expected_requests: usize, handler: F) -> Self
        where
            F: Fn(&RecordedRequest, usize) -> ServerResponse + Send + Sync + 'static,
        {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind local test server");
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded_thread = Arc::clone(&recorded);
            let stop_thread = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                let mut handled = 0usize;
                while !stop_thread.load(Ordering::SeqCst) && handled < expected_requests {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let Ok(Some(request)) = read_request(&mut stream) else {
                                continue;
                            };
                            let index = handled;
                            handled += 1;
                            recorded_thread.lock().unwrap().push(request.clone());
                            let response = handler(&request, index);
                            if let Some(delay) = response.delay {
                                thread::sleep(delay);
                            }
                            if !response.abort {
                                let _ = write_response(&mut stream, &response);
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                recorded,
                stop,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<RecordedRequest> {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap();
            }
            self.recorded.lock().unwrap().clone()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<RecordedRequest>> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        let header_end = loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                return Ok(None);
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_subslice(&buffer, b"\r\n\r\n") {
                break position;
            }
            if buffer.len() > 64 * 1024 {
                return Ok(None);
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let mut headers = Vec::new();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap_or(0);
                }
                headers.push((name.to_string(), value.to_string()));
            }
        }
        let mut body = buffer[header_end + 4..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(content_length);
        Ok(Some(RecordedRequest {
            method,
            target,
            headers,
            body,
        }))
    }

    fn write_response(stream: &mut TcpStream, response: &ServerResponse) -> std::io::Result<()> {
        let reason = match response.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            302 => "Found",
            401 => "Unauthorized",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Status",
        };
        let mut output = format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            response.status,
            reason,
            response.body.len()
        )
        .into_bytes();
        for (name, value) in &response.headers {
            output.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        output.extend_from_slice(b"\r\n");
        output.extend_from_slice(&response.body);
        stream.write_all(&output)?;
        stream.flush()
    }

    fn env_of<const N: usize>(pairs: [(&str, &str); N]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn no_env() -> impl Fn(&str) -> Option<String> {
        |_| None
    }

    fn make_plan(base_url: &str, rest: &str) -> ProbePlan {
        let input = format!("base_url = \"{base_url}\"\n{rest}");
        ProbePlan::from_toml_str(&input).unwrap_or_else(|err| panic!("plan parse failed: {err}"))
    }

    #[test]
    fn default_options_are_bounded() {
        let options = RunOptions::default();
        assert_eq!(options.timeout, Duration::from_secs(10));
        assert_eq!(options.max_response_size, 1024 * 1024);
        assert!(!options.check_unauthenticated);
    }

    #[test]
    fn ordered_chaining_with_auth_and_summary_sanitization() {
        let server = TestServer::start(3, |request, _| {
            match (request.method.as_str(), request.target.as_str()) {
                ("POST", "/api/runs") => ServerResponse::json(201, json!({"id": "run-42"})),
                ("GET", "/api/runs/run-42/config") => {
                    ServerResponse::json(200, json!({"config": {"value": "cfg-secret"}}))
                }
                ("DELETE", "/api/runs/run-42") => ServerResponse::empty(204),
                _ => ServerResponse::json(404, json!({"error": "unexpected"})),
            }
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]
save = { config_value = "$.config.value" }

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#,
        );
        let env = env_of([("NASCA_PROBE_TOKEN", "tok-secret")]);
        let result = ProbeRunner::new(RunOptions::default())
            .run(&plan, &env)
            .expect("run succeeds");

        assert_eq!(result.steps.len(), 3);
        assert!(!result.has_errors(), "{:?}", result.first_error());
        assert!(result.all_statuses_matched());
        assert_eq!(result.steps[0].status, Some(201));
        assert_eq!(result.steps[1].status, Some(200));
        assert_eq!(result.steps[2].status, Some(204));
        assert_eq!(result.steps[0].saved_variables["run_id"], json!("run-42"));
        assert_eq!(
            result.steps[1].saved_variables["config_value"],
            json!("cfg-secret")
        );
        assert_eq!(result.steps[0].response_json, Some(json!({"id": "run-42"})));
        assert_eq!(result.steps[2].response_json, None);
        assert_eq!(
            result.steps[1].path_resolved.as_deref(),
            Some("/api/runs/run-42/config")
        );

        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.target))
                .collect::<Vec<_>>(),
            vec![
                "POST /api/runs",
                "GET /api/runs/run-42/config",
                "DELETE /api/runs/run-42",
            ]
        );
        for request in &requests {
            assert_eq!(request.header("authorization"), Some("Bearer tok-secret"));
        }
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(sent, json!({"seed": 42}));
        assert!(requests[2].body.is_empty());

        let summary = result.summary();
        assert_eq!(summary.steps[0].saved_variables, vec!["run_id".to_string()]);
        assert_eq!(
            summary.steps[1].saved_variables,
            vec!["config_value".to_string()]
        );
        assert!(summary.steps[0].response_json_present);
        assert!(!summary.steps[2].response_json_present);
        let summary_json = result.summary_json().unwrap();
        for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
            assert!(
                !summary_json.contains(secret),
                "summary leaked {secret}: {summary_json}"
            );
        }
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            serde_json::to_value(&summary).unwrap()
        );
        let debug = format!("{result:?}");
        for step in &result.steps {
            let step_debug = format!("{step:?}");
            for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
                assert!(
                    !step_debug.contains(secret),
                    "step Debug leaked {secret}: {step_debug}"
                );
            }
        }
        for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
            assert!(!debug.contains(secret), "Debug leaked {secret}: {debug}");
        }
        let roundtrip: ProbeRunSummary =
            serde_json::from_str(&serde_json::to_string(&summary).unwrap()).unwrap();
        assert_eq!(roundtrip, summary);
    }

    #[test]
    fn auth_env_expansion_missing_env_invalid_value_and_header_override() {
        let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "probe"
method = "GET"
path = "/secure"
"#;

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
        assert!(
            matches!(&err, ProbeRunError::MissingEnvVar { var } if var == "NASCA_PROBE_TOKEN"),
            "{err:?}"
        );
        assert!(!err.to_string().contains("Bearer"));
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let err = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "supersecret\nvalue")]),
        )
        .unwrap_err();
        assert!(
            matches!(&err, ProbeRunError::InvalidAuthHeader { header, .. } if header == "Authorization"),
            "{err:?}"
        );
        assert!(!err.to_string().contains("supersecret"));
        assert!(!format!("{err:?}").contains("supersecret"));
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "tok-abc")]),
        )
        .unwrap();
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), Some("Bearer tok-abc"));

        let override_plan = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "override"
method = "GET"
path = "/secure"
headers = { "authorization" = "Custom step token" }
"#;
        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, override_plan);
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "ignored-token")]),
        )
        .unwrap();
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].header_values("authorization"),
            vec!["Custom step token"]
        );
    }

    #[test]
    fn status_mismatch_is_recorded_and_saving_still_occurs() {
        let server = TestServer::start(2, |request, _| match request.target.as_str() {
            "/bad" => ServerResponse::json(500, json!({"id": "x1"})),
            "/next/x1" => ServerResponse::json(200, json!({"ok": true})),
            _ => ServerResponse::json(404, json!({})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "second"
method = "GET"
path = "/next/{{id}}"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].status, Some(500));
        assert!(!result.steps[0].status_matched);
        assert_eq!(result.steps[0].expected_status, vec![200]);
        assert_eq!(result.steps[0].saved_variables["id"], json!("x1"));
        assert!(result.steps[0].error.is_none());
        assert_eq!(result.steps[1].status, Some(200));
        assert!(result.steps[1].status_matched);
        assert_eq!(result.steps[1].path_resolved.as_deref(), Some("/next/x1"));
        assert!(!result.all_statuses_matched());
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.target.as_str())
                .collect::<Vec<_>>(),
            vec!["/bad", "/next/x1"]
        );
    }

    #[test]
    fn save_path_invalid_json_and_unresolved_placeholder_errors() {
        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"other": 1})));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "one"
method = "GET"
path = "/one"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "two"
method = "GET"
path = "/two/{{id}}"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].saved_variables.is_empty());
        assert_eq!(result.steps[0].response_json, Some(json!({"other": 1})));
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::SavePath { ref step, ref variable, ref path })
                if step == "one" && variable == "id" && path == "$.id"
        ));
        assert!(matches!(
            result.steps[1].error,
            Some(ProbeRunError::UnresolvedPlaceholder { ref step, ref variable })
                if step == "two" && variable == "id"
        ));
        assert_eq!(result.steps[1].status, None);
        assert_eq!(result.steps[1].path_resolved, None);
        assert!(result.has_errors());
        assert!(matches!(
            result.first_error(),
            Some(ProbeRunError::SavePath { .. })
        ));
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/one");

        let server = TestServer::start(1, |_, _| ServerResponse::text(200, "not json"));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "bad-json"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Json { ref step, .. }) if step == "bad-json"
        ));
        assert_eq!(result.steps[0].response_json, None);
        assert!(result.steps[0].saved_variables.is_empty());
        server.finish();

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "empty"
method = "GET"
path = "/empty"
expect_status = [200]
save = { id = "$.id" }
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Json { ref step, .. }) if step == "empty"
        ));
        server.finish();
    }

    #[test]
    fn path_placeholder_encoding_dot_segments_backslash_and_origin_change() {
        let server = TestServer::start(2, |request, _| match request.target.as_str() {
            "/seed" => ServerResponse::json(200, json!({"id": "../evil/x?y#z%2F"})),
            "/api/..%2Fevil%2Fx%3Fy%23z%252F/config" => {
                ServerResponse::json(200, json!({"ok": true}))
            }
            _ => ServerResponse::json(404, json!({"error": "wrong path"})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}/config"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        assert!(result.steps[1].status_matched);
        assert_eq!(
            result.steps[1].path_resolved.as_deref(),
            Some("/api/..%2Fevil%2Fx%3Fy%23z%252F/config")
        );
        let requests = server.finish();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.target.as_str())
                .collect::<Vec<_>>(),
            vec!["/seed", "/api/..%2Fevil%2Fx%3Fy%23z%252F/config"]
        );

        for (value, reason_fragment) in [
            (".", "path segment"),
            ("..", "path segment"),
            ("a\\b", "\\"),
        ] {
            let server = TestServer::start(1, move |_, _| {
                ServerResponse::json(200, json!({"id": value}))
            });
            let plan = make_plan(
                &server.base_url,
                r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}"
expect_status = [200]
"#,
            );
            let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
            assert!(result.steps[0].error.is_none());
            match &result.steps[1].error {
                Some(ProbeRunError::UnsafePathValue {
                    step,
                    variable,
                    reason,
                }) => {
                    assert_eq!(step, "use");
                    assert_eq!(variable, "id");
                    assert!(reason.contains(reason_fragment), "{reason}");
                }
                other => panic!("expected UnsafePathValue, got {other:?}"),
            }
            assert_eq!(result.steps[1].status, None);
            let requests = server.finish();
            assert_eq!(requests.len(), 1);
        }

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = ProbePlan::new(
            server.base_url.clone(),
            None,
            vec![Step {
                name: "escape".into(),
                method: Method::Get,
                path: "//evil.example/x".into(),
                headers: BTreeMap::new(),
                body: None,
                json: None,
                expect_status: vec![200],
                save: BTreeMap::new(),
            }],
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .expect("local plan constructs");
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        match &result.steps[0].error {
            Some(ProbeRunError::OriginChanged {
                step,
                base_origin,
                resolved_origin,
            }) => {
                assert_eq!(step, "escape");
                assert!(base_origin.contains("127.0.0.1"), "{base_origin}");
                assert!(
                    resolved_origin.contains("evil.example"),
                    "{resolved_origin}"
                );
            }
            other => panic!("expected OriginChanged, got {other:?}"),
        }
        assert_eq!(result.steps[0].status, None);
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");
    }

    #[test]
    fn raw_and_json_body_substitution_nested_json_and_header_control_rejection() {
        let server = TestServer::start(4, |request, _| match request.target.as_str() {
            "/seed" => ServerResponse::json(
                200,
                json!({
                    "id": "abc",
                    "n": 7,
                    "weird": "a\"b\nc",
                    "bad": "line1\nline2",
                    "obj": {"k": "v"}
                }),
            ),
            "/raw" => ServerResponse::json(200, json!({"ok": true})),
            "/json" => ServerResponse::json(200, json!({"ok": true})),
            "/get-body" => ServerResponse::json(200, json!({"ok": true})),
            _ => ServerResponse::json(404, json!({})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id", n = "$.n", weird = "$.weird", obj = "$.obj" }

[[steps]]
name = "raw"
method = "POST"
path = "/raw"
headers = { "X-Token" = "id-{{id}}", "Content-Type" = "text/plain" }
body = "token={{id}}&n={{n}}&obj={{obj}}"
expect_status = [200]

[[steps]]
name = "json"
method = "POST"
path = "/json"
json = { nested = [1, "{{id}}", { "k" = "pre-{{n}}" }], weird = "{{weird}}", obj = "{{obj}}" }
expect_status = [200]

[[steps]]
name = "get-body"
method = "GET"
path = "/get-body"
body = "hello-get"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        let requests = server.finish();
        assert_eq!(requests.len(), 4);

        assert_eq!(requests[1].header("x-token"), Some("id-abc"));
        assert_eq!(requests[1].header("content-type"), Some("text/plain"));
        assert_eq!(
            String::from_utf8(requests[1].body.clone()).unwrap(),
            "token=abc&n=7&obj={\"k\":\"v\"}"
        );

        assert_eq!(requests[2].header("content-type"), Some("application/json"));
        let sent_json: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
        assert_eq!(
            sent_json,
            json!({
                "nested": [1, "abc", {"k": "pre-7"}],
                "weird": "a\"b\nc",
                "obj": "{\"k\":\"v\"}"
            })
        );

        assert_eq!(
            String::from_utf8(requests[3].body.clone()).unwrap(),
            "hello-get"
        );

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"bad": "line1\nline2"}))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { bad = "$.bad" }

[[steps]]
name = "hdr"
method = "GET"
path = "/hdr"
headers = { "X-Bad" = "{{bad}}" }
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(result.steps[0].error.is_none());
        match &result.steps[1].error {
            Some(ProbeRunError::InvalidHeaderValue {
                step,
                header,
                reason,
            }) => {
                assert_eq!(step, "hdr");
                assert_eq!(header, "X-Bad");
                assert!(reason.contains("control"), "{reason}");
            }
            other => panic!("expected InvalidHeaderValue, got {other:?}"),
        }
        assert_eq!(result.steps[1].status, None);
        let err = result.steps[1].error.clone().unwrap();
        assert!(!err.to_string().contains("line1"));
        assert!(!format!("{err:?}").contains("line2"));
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn redirect_not_followed_response_limit_timeout_and_non_json() {
        let server = TestServer::start(1, |_, _| {
            ServerResponse::empty(302).with_header("Location", "http://evil.example/other")
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "redir"
method = "GET"
path = "/redir"
expect_status = [302]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(302));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/redir");

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"payload": "0123456789abcdef0123456789abcdef"}))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "big"
method = "GET"
path = "/big"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            max_response_size: 16,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::ResponseTooLarge { ref step, limit: 16 }) if step == "big"
        ));
        assert_eq!(result.steps[0].response_json, None);
        server.finish();

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"ok": true})).delayed(Duration::from_millis(400))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "slow"
method = "GET"
path = "/slow"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            timeout: Duration::from_millis(100),
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].status, None);
        assert!(!result.steps[0].status_matched);
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Timeout { ref step }) if step == "slow"
        ));
        server.finish();

        let server = TestServer::start(1, |_, _| {
            ServerResponse::bytes(200, "application/octet-stream", vec![0xff, 0xfe, 0x00])
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "binary"
method = "GET"
path = "/bin"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].error.is_none());
        assert_eq!(result.steps[0].response_json, None);
        assert_eq!(
            result.steps[0].response_content_type.as_deref(),
            Some("application/octet-stream")
        );
        server.finish();
    }

    #[test]
    fn optional_unauthenticated_probe_records_status_without_failing_step() {
        let server = TestServer::start(2, |request, _| {
            if request.header("authorization") == Some("Bearer tok") {
                ServerResponse::json(200, json!({"ok": true}))
            } else {
                ServerResponse::json(401, json!({"error": "unauthorized"}))
            }
        });
        let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#;
        let plan = make_plan(&server.base_url, plan_toml);
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert_eq!(result.steps[0].unauthenticated_status, Some(401));
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/secure");
        assert_eq!(requests[0].header("authorization"), None);
        assert_eq!(requests[1].target, "/secure");
        assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));

        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let plan = make_plan(&server.base_url, plan_toml);
        let result = run_plan(&plan, &RunOptions::default(), &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].unauthenticated_status, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), Some("Bearer tok"));

        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let no_auth_plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "open"
method = "GET"
path = "/open"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&no_auth_plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].unauthenticated_status, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), None);
    }

    #[test]
    fn unauthenticated_probe_failures_are_ignored() {
        let server = TestServer::start(2, |request, _| {
            if request.header("authorization").is_some() {
                ServerResponse::json(200, json!({"ok": true}))
            } else {
                // Close the connection without a response so the
                // unauthenticated probe fails at the transport layer.
                ServerResponse::abort()
            }
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert_eq!(result.steps[0].unauthenticated_status, None);
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].header("authorization"), None);
        assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));
    }

    #[test]
    fn auth_template_expands_multiple_env_segments() {
        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "X-Api-Key"
value = "${A}-${B}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
        );
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("A", "left"), ("B", "right")]),
        )
        .unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("x-api-key"), Some("left-right"));
    }

    #[test]
    fn manually_built_remote_plan_without_remote_policy_is_refused() {
        let step = Step {
            name: "remote".into(),
            method: Method::Get,
            path: "/".into(),
            headers: BTreeMap::new(),
            body: None,
            json: None,
            expect_status: vec![200],
            save: BTreeMap::new(),
        };

        // The public constructor itself enforces the policy boundary.
        let err = ProbePlan::new(
            "https://api.example.com",
            None,
            vec![step.clone()],
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .unwrap_err();
        assert!(
            matches!(&err, ProbeError::RemoteNotAllowed { host } if host == "api.example.com"),
            "{err:?}"
        );

        // Even a plan built inside the crate with a remote URL and a local
        // policy is refused again by `run_plan` before any request.
        let plan = ProbePlan {
            base_url: "https://api.example.com".to_string(),
            auth: None,
            steps: vec![step],
            policy: BaseUrlPolicy::LOCAL_ONLY,
        };
        let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
        match err {
            ProbeRunError::InvalidBaseUrl { reason } => {
                assert!(reason.contains("api.example.com"), "{reason}");
                assert!(reason.contains("--allow-remote"), "{reason}");
            }
            other => panic!("expected InvalidBaseUrl, got {other:?}"),
        }

        let allowed = ProbePlan::new(
            "https://api.example.com",
            None,
            vec![Step {
                name: "remote".into(),
                method: Method::Get,
                path: "/".into(),
                headers: BTreeMap::new(),
                body: None,
                json: None,
                expect_status: vec![200],
                save: BTreeMap::new(),
            }],
            BaseUrlPolicy::new(true, true),
        )
        .expect("remote policy allows remote base_url");
        assert_eq!(allowed.base_url(), "https://api.example.com");
        assert_eq!(allowed.policy(), BaseUrlPolicy::new(true, true));
    }
}
