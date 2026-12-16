//! Ordered HTTP probe runner with variable capture and localhost safety lock.
//!
//! See `docs/implementation.md`, section 9.
//!
//! This module owns the probe-plan parser and the localhost safety lock
//! (T5.1). HTTP execution, environment-variable expansion of `[auth]`, variable
//! capture/substitution, response sanitization, and verdict reconciliation
//! against `src/core/probe.rs` belong to the runner stage (T5.2); the parsed
//! types here are the public input contract for that stage.
//!
//! # `nasca.probe.toml` rules
//!
//! - **Base URL:** must be an absolute `http` or `https` URL with no embedded
//!   credentials, query string, or fragment. Only `127.0.0.1`, `localhost`, and
//!   `[::1]` are allowed by default; any other host is refused unless both
//!   [`BaseUrlPolicy::allow_remote`] and [`BaseUrlPolicy::confirm_remote`] are
//!   set (the CLI pairs `--allow-remote` with an explicit confirmation flag).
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

use serde::Deserialize;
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
/// Execution is implemented in T5.2; this type is the public contract between
/// the parser/safety lock and the runner.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbePlan {
    /// Validated base URL as written in the plan (re-parse with
    /// [`Self::base_url_url`] when using the `url` crate).
    pub base_url: String,
    /// Optional environment-expanded auth header.
    pub auth: Option<AuthConfig>,
    /// Ordered probe steps.
    pub steps: Vec<Step>,
}

impl ProbePlan {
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

        Ok(Self {
            base_url: raw.base_url,
            auth,
            steps,
        })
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
        assert_eq!(plan.base_url, "http://127.0.0.1:8080");
        assert_eq!(
            plan.auth,
            Some(AuthConfig {
                header: "Authorization".to_string(),
                value: "Bearer ${NASCA_PROBE_TOKEN}".to_string(),
            })
        );
        assert_eq!(
            plan.auth.as_ref().unwrap().env_var_names().unwrap(),
            vec!["NASCA_PROBE_TOKEN".to_string()]
        );
        assert_eq!(plan.steps.len(), 3);

        let create = &plan.steps[0];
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

        let get = &plan.steps[1];
        assert_eq!(get.name, "get-run-config");
        assert_eq!(get.method, Method::Get);
        assert_eq!(get.path, "/api/runs/{{run_id}}/config");
        assert_eq!(get.expect_status, vec![200]);
        assert!(get.save.is_empty());
        assert_eq!(get.json, None);

        let delete = &plan.steps[2];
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
        assert_eq!(plan.auth, None);
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].expect_status, vec![200]);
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
            "http://127.0.0.1:65535/base",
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
        assert_eq!(allowed.base_url, "https://api.example.com:8443");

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
        ] {
            match validate_base_url(url, BaseUrlPolicy::new(true, true)) {
                Err(ProbeError::InvalidBaseUrl { .. }) => {}
                other => panic!("{url:?}: expected InvalidBaseUrl, got {other:?}"),
            }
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
        assert_eq!(plan.steps[0].method, Method::Post);
        assert_eq!(plan.steps[0].method.as_str(), "POST");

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
        assert_eq!(plan.steps[0].path, "/ok");
    }

    #[test]
    fn expect_status_range_nonempty_and_default() {
        for bad in ["[]", "[99]", "[600]", "[-1]", "[200, 0]", "[100, 601]"] {
            let input = single_step(&format!("expect_status = {bad}"));
            assert_invalid_step(&input, "expect_status");
        }
        let plan =
            ProbePlan::from_toml_str(&single_step("expect_status = [100, 200, 599]")).unwrap();
        assert_eq!(plan.steps[0].expect_status, vec![100, 200, 599]);
        let default = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(default.steps[0].expect_status, vec![200]);
    }

    #[test]
    fn save_paths_and_variable_names_are_validated() {
        let plan = ProbePlan::from_toml_str(&single_step(
            "save = { item = \"$.data.items[0].id\", first = \"$.items[12][0]\" }",
        ))
        .unwrap();
        assert_eq!(
            plan.steps[0].save["item"].segments,
            vec![
                JsonPathSegment::Field("data".into()),
                JsonPathSegment::Field("items".into()),
                JsonPathSegment::Index(0),
                JsonPathSegment::Field("id".into()),
            ]
        );
        assert_eq!(
            plan.steps[0].save["first"].segments,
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
        assert_eq!(plan.steps[1].headers["X-Run"], "{{run_id}}");
        assert_eq!(plan.steps[1].body.as_deref(), Some("id={{run_id}}"));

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
            plan.steps[1].json,
            Some(serde_json::json!({ "nested": [1, "{{id}}", { "k": "pre-{{id}}" }] }))
        );
    }

    #[test]
    fn headers_and_body_options_are_parsed_and_validated() {
        let with_headers =
            single_step(r#"headers = { "X-Trace" = "abc", "Content-Type" = "application/json" }"#);
        let plan = ProbePlan::from_toml_str(&with_headers).unwrap();
        assert_eq!(plan.steps[0].headers["X-Trace"], "abc");
        assert_eq!(plan.steps[0].headers["Content-Type"], "application/json");

        let raw_body = single_step("body = \"\"\"line one\nline two\"\"\"");
        let plan = ProbePlan::from_toml_str(&raw_body).unwrap();
        assert_eq!(plan.steps[0].body.as_deref(), Some("line one\nline two"));
        assert_eq!(plan.steps[0].json, None);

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
            plan.steps[0].json,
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
        assert_eq!(plan.steps.len(), 3);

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
        assert_eq!(plan.base_url, "https://api.example.com");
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
