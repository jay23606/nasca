//! Python Home Assistant `aiohttp` adapter (primary target: home-assistant/core).
//!
//! See `docs/implementation.md`, section 4.
//!
//! # Scope
//!
//! Scans `HomeAssistantView` subclasses in `--include`-scoped `.py` files and
//! extracts their `aiohttp` route declarations. Classes are indexed across
//! every parsed file, so base chains resolve globally: a subclass in another
//! included file inherits `url`, `extra_urls`, `requires_auth`, methods and
//! websocket membership when it does not declare them itself (same-file bases
//! win over same-named classes elsewhere). Indentation is compared in columns
//! with tabs expanded to Python's 8-column stops.
//!
//! - `url = "/api/..."` (single/double quotes, raw strings, or one
//!   parenthesized multiline literal), or a module-level string constant /
//!   concat / simple f-string folded to a static path (including standard
//!   `homeassistant.const` `URL_API*` constants). Each static URL produces one
//!   route per declared HTTP method.
//! - `extra_urls = [...]` / `extra_urls = (...)` (multiline lists/tuples): the
//!   bracket region is split on top-level commas and an element is accepted
//!   only when it is exactly static string literal(s) (implicit
//!   concatenation is joined). `PREFIX + "/x"`, f-strings and conditional
//!   expressions are dynamic. The bracket must directly follow `=`.
//! - `requires_auth = False/True` (default `True` when absent) and the
//!   optional `name = "..."` attribute. Both are surfaced on the discovered
//!   [`AdapterRoute`] metadata: `requires_auth` as a
//!   [`SecurityHint`] and `name` as the view name (the verified
//!   `SecurityDraft` citation is drafted and gated later).
//! - HTTP handlers `def get|post|put|patch|delete|head|options(...)` and
//!   `async def ...`, including multiline signatures. A `websocket` handler
//!   maps to the `GET` upgrade handler; because the Python operation anchor
//!   requires a `def get(` definition, a websocket-only handler without `get`
//!   is reported as an exclusion rather than a route (only get-based
//!   websocket views are discovered).
//!
//! Transport classification uses base-class, path and handler evidence only
//! (never a class name): a `HomeAssistantWebSocket` base, the
//! `/api/websocket` path, or a `websocket` handler is
//! [`Transport::Websocket`]. Camera proxy endpoints
//! (`/api/camera_proxy/...`) return binary image payloads (non-JSON media
//! types) over ordinary HTTP, so they stay [`Transport::Http`] and are never
//! classified as SSE/websocket.
//!
//! # Citations
//!
//! The citation gate anchors an `Operation` element on a span that contains
//! both the route path (`url = "..."`, `extra_urls` entries) and a handler
//! definition (`def get(` / `async def post(`). For each `(method, path)` the
//! adapter picks the smallest deterministic window (class header, URL
//! assignment, handler signature) that both fits the 16-line citation cap
//! ([`MAX_SPAN_LINE_DIFF`]) and passes
//! [`operation_anchor_matches_in`] under [`AnchorLanguage::Python`]. Windows
//! ending at the URL line cover URLs declared after their handler. Views whose
//! path and handler cannot be covered fail closed as exclusions:
//! `operation_citation_exceeds_span_cap` when no <=16-line window could
//! contain both, `operation_anchor_unavailable` otherwise. The handler
//! citation is the handler definition through the end of its signature (the
//! opening colon), or a `handler_citation_exceeds_span_cap` exclusion.
//!
//! A path and a handler inherited from different files can never share one
//! citation span, so such views are excluded as `operation_anchor_unavailable`
//! rather than emitting a citation that cannot pass the gate.
//!
//! # Exclusions
//!
//! - a view with no `url`: `GET /*` with reason `missing_url`;
//! - a computed/f-string `url` that cannot be folded: `<declared method>
//!   /<dynamic-url>` with reason `dynamic_url` (multiple dynamic views get a
//!   per-view path suffix so they are not collapsed);
//! - a dynamic `extra_urls` entry: `<declared method> /<dynamic-url>` with
//!   reason `dynamic_url`;
//! - a view with a URL but no HTTP methods: `GET <url>` with reason
//!   `missing_methods`;
//! - a URL that is not a valid route path: `/*` with reason `invalid_url`;
//! - span-cap and anchor failures as described above.
//!
//! By default (issue #86) `.py` files under any `tests/` directory segment and
//! files named `test_*.py`, `*_test.py`, or `conftest.py` are skipped and
//! reported as [`AdapterExclusion::test_code`] entries; `DiscoverOptions
//! { include_tests: true }` scans them normally.
//!
//! Exclusion paths are validated before being reported (an invalid path would
//! abort registry discovery), and an exclusion whose canonical key is also
//! discovered as a route is dropped: a route always wins.
//!
//! # Shared schema discovery (Phase 1.5)
//!
//! Included `.py` files are scanned deterministically for:
//!
//! - `TypedDict` class definitions (`typing.TypedDict`,
//!   `typing_extensions.TypedDict`, `total=True/False`, generic bases such as
//!   `Generic[T]`, and inheritance from another discovered `TypedDict`);
//! - `@dataclass` / `@dataclass(...)` classes (annotated fields with plain
//!   defaults or `field(default=...)` / `field(default_factory=...)`); and
//! - `vol.Schema({...})` / `probatio.Schema({...})` helper definitions assigned
//!   to a variable or returned from a named function, with
//!   literal/`Required`/`Optional` keys and voluptuous/probatio validator type
//!   mapping (`probatio.All`/`Any` wrapping a schema dict is unwrapped).
//!
//! Schemas are deduplicated by name (first in deterministic file/line order
//! wins) and sorted by name. Each schema carries an exact declaration citation,
//! one exact property citation per field/key (clamped to the 16-line citation
//! cap while keeping the field name/key inside the span), and typed
//! [`AdapterProperty`] metadata per property (with `rust_name == wire_name` for
//! Python fields/keys). Property spans cover the annotation/key line so an
//! agent can read the type from the cited source.
//!
//! # Status & OK markers
//!
//! `HTTPStatus.X` spellings are returned for the blueprint status codes
//! (`HTTPStatus.OK`, `HTTPStatus.NOT_FOUND`, ...). `http.HTTPStatus.X` and
//! Django-style `status.HTTP_404_NOT_FOUND` spellings are intentionally not
//! emitted; numeric literals still anchor those statuses. Implicit 200 markers
//! are `self.json(`, `self.json_message(`, and `web.Response(`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, PythonConstMap, eval_python_const_expr,
    eval_python_static_string_literal, operation_anchor_matches_in, python_module_name,
    resolve_python_const_maps_for_repo, scan_python_module, strip_comments,
};

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, SecurityHint,
    path_template::normalize_path_template, route_key,
};

const REASON_MISSING_URL: &str = "missing_url";
const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_MISSING_METHODS: &str = "missing_methods";
const REASON_INVALID_URL: &str = "invalid_url";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (wildcard/catch-all); reported instead of inventing a path.
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR: &str = "operation_anchor_unavailable";
const REASON_HANDLER_SPAN_CAP: &str = "handler_citation_exceeds_span_cap";

/// Wildcard exclusion path used when a view declares no static URL.
const UNKNOWN_PATH: &str = "/*";
/// Sentinel exclusion path used for a computed/f-string `url`.
///
/// The hyphen makes `<dynamic-url>` a non-simple-identifier segment, so
/// [`crate::adapters::canonical_route_path`] leaves it literal instead of
/// collapsing it to `{}` (it therefore cannot collide with a real placeholder
/// route like `/{id}`).
const DYNAMIC_PATH: &str = "/<dynamic-url>";

/// Base classes (last dotted component) that make a class a Home Assistant
/// view.
const HA_VIEW_BASES: &[&str] = &[
    "HomeAssistantView",
    "HomeAssistantWebSocketView",
    "HomeAssistantWebSocket",
];

/// Base classes (last dotted component) that mark a websocket view.
const HA_WEBSOCKET_BASES: &[&str] = &["HomeAssistantWebSocketView", "HomeAssistantWebSocket"];

/// Python's tab stop for indentation columns.
const TAB_WIDTH: usize = 8;

/// Bound on base-chain recursion (Python hierarchies are shallow; this keeps
/// a pathological repository from exhausting the stack).
const MAX_BASE_CHAIN_DEPTH: usize = 64;

/// HTTP methods in deterministic report order.
const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by both detection and discovery (hidden names are
/// skipped separately).
const SKIP_DIRS: &[&str] = &["target", "node_modules", "vendor", "__pycache__", ".venv"];

/// Home Assistant `aiohttp` view adapter.
#[derive(Debug, Default)]
pub struct PythonHaAdapter;

impl FrameworkAdapter for PythonHaAdapter {
    fn id(&self) -> &'static str {
        "python-ha"
    }

    fn detect(&self, repo: &Path) -> bool {
        repo.is_dir() && detect_walk(repo)
    }

    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        discover_views(repo, includes, options)
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        status_symbols_for(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

struct DetectBudget {
    files_read: usize,
}

impl DetectBudget {
    fn new() -> Self {
        Self { files_read: 0 }
    }

    fn exhausted(&self) -> bool {
        self.files_read >= MAX_DETECT_FILES
    }

    fn consume(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.files_read += 1;
        true
    }
}

fn detect_walk(dir: &Path) -> bool {
    detect_walk_bounded(dir, 0, &mut DetectBudget::new())
}

fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    // The homeassistant package itself is the strongest cheap marker.
    if dir.file_name().is_some_and(|name| name == "homeassistant")
        && dir.join("components").is_dir()
    {
        return true;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if budget.exhausted() {
            break;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let is_py = path.extension().and_then(|ext| ext.to_str()) == Some("py");
        let is_hint = matches!(name.as_ref(), "setup.cfg" | "pyproject.toml" | "setup.py")
            || (name.starts_with("requirements") && name.ends_with(".txt"));
        if !is_py && !is_hint {
            continue;
        }
        let within_size = fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if !within_size || !budget.consume() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_hint {
            if content.to_ascii_lowercase().contains("homeassistant") {
                return true;
            }
        } else if py_uses_homeassistant(&content) && py_uses_aiohttp(&content) {
            return true;
        }
    }
    false
}

fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

fn py_uses_homeassistant(content: &str) -> bool {
    py_imports_module(content, "homeassistant")
}

fn py_uses_aiohttp(content: &str) -> bool {
    py_imports_module(content, "aiohttp")
}

/// Whether `content` has an `import <module>` / `from <module>...` line.
fn py_imports_module(content: &str, module: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        let rest = if let Some(rest) = line.strip_prefix("import ") {
            rest
        } else if let Some(rest) = line.strip_prefix("from ") {
            rest
        } else {
            return false;
        };
        rest.split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|part| !part.is_empty())
            .any(|part| part == module || part.starts_with(&format!("{module}.")))
    })
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

type CollectedPyFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_py_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedPyFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_repo(
        repo,
        repo,
        includes,
        include_tests,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

/// Whether a repo-relative Python path is test code: under a `tests/`
/// directory, or a `test_*.py`, `*_test.py`, or `conftest.py` file.
fn is_python_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    if directories.contains(&"tests") {
        return true;
    }
    (*file_name).ends_with(".py")
        && ((*file_name).starts_with("test_")
            || (*file_name).ends_with("_test.py")
            || *file_name == "conftest.py")
}

fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "python-ha: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "python-ha: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "python-ha: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("py")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_python_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Citation helpers
// ---------------------------------------------------------------------------

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap.
fn build_citation(lines: &[String], rel: &str, start: usize, end: usize) -> Citation {
    if lines.is_empty() {
        return Citation {
            file: rel.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: String::new(),
        };
    }
    let last = lines.len() - 1;
    let start = start.min(last);
    let end = end
        .min(start + MAX_SPAN_LINE_DIFF as usize)
        .min(last)
        .max(start);
    Citation {
        file: rel.to_owned(),
        start_line: (start + 1) as u32,
        end_line: (end + 1) as u32,
        snippet: lines[start..=end].join("\n"),
    }
}

fn span_fits(start: usize, end: usize) -> bool {
    let (low, high) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    high - low <= MAX_SPAN_LINE_DIFF as usize
}

// ---------------------------------------------------------------------------
// Python masking (strings + comments)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum PyStringState {
    Code,
    Single(u8),
    Triple(u8),
}

/// One source line with string contents and comments blanked out.
///
/// `text` has exactly the same byte length as the original line, so byte
/// positions found in the masked text index the original line directly.
struct MaskedLine {
    text: String,
    indent: usize,
    /// Whether the line starts a logical statement at bracket depth 0 (not a
    /// continuation line or a blank/comment-only line).
    statement: bool,
}

/// Indentation width in columns, expanding tabs to Python's 8-column stops.
fn indent_width(text: &str) -> usize {
    let mut width = 0usize;
    for byte in text.bytes() {
        match byte {
            b' ' => width += 1,
            b'\t' => width = (width / TAB_WIDTH + 1) * TAB_WIDTH,
            b'\x0c' => width = 0,
            _ => break,
        }
    }
    width
}

fn utf8_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte < 0xe0 {
        2
    } else if byte < 0xf0 {
        3
    } else {
        4
    }
}

fn mask_source(source: &str) -> Vec<MaskedLine> {
    let mut state = PyStringState::Code;
    let mut depth = 0usize;
    let mut continued = false;
    let mut out = Vec::new();
    for line in source.lines() {
        let depth_start = depth;
        let mut bytes = line.as_bytes().to_vec();
        let mut i = 0usize;
        while i < bytes.len() {
            match state {
                PyStringState::Triple(quote) => {
                    if bytes[i] == quote
                        && bytes.get(i + 1) == Some(&quote)
                        && bytes.get(i + 2) == Some(&quote)
                    {
                        bytes[i..i + 3].fill(b' ');
                        state = PyStringState::Code;
                        i += 3;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Single(quote) => {
                    if bytes[i] == b'\\' {
                        bytes[i] = b' ';
                        let next = i + 1;
                        if next < bytes.len() {
                            let end = (next + utf8_width(bytes[next])).min(bytes.len());
                            bytes[next..end].fill(b' ');
                            i = end;
                        } else {
                            i += 1;
                        }
                    } else if bytes[i] == quote {
                        bytes[i] = b' ';
                        state = PyStringState::Code;
                        i += 1;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Code => match bytes[i] {
                    b'#' => {
                        bytes[i..].fill(b' ');
                        i = bytes.len();
                    }
                    quote @ (b'\'' | b'"') => {
                        let triple =
                            bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                        if triple {
                            bytes[i..i + 3].fill(b' ');
                            state = PyStringState::Triple(quote);
                            i += 3;
                        } else {
                            bytes[i] = b' ';
                            state = PyStringState::Single(quote);
                            i += 1;
                        }
                    }
                    b'(' | b'[' | b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b')' | b']' | b'}' => {
                        depth = depth.saturating_sub(1);
                        i += 1;
                    }
                    _ => i += 1,
                },
            }
        }
        let ends_with_backslash = line.trim_end().ends_with('\\');
        if matches!(state, PyStringState::Single(_)) && !ends_with_backslash {
            // Invalid Python (unterminated single-line string): fail safe by
            // treating the rest of the file as code again.
            state = PyStringState::Code;
        }
        let text = String::from_utf8(bytes).expect("masking preserves UTF-8");
        let indent = indent_width(&text);
        let statement = depth_start == 0 && !text.trim().is_empty() && !continued;
        out.push(MaskedLine {
            text,
            indent,
            statement,
        });
        continued = ends_with_backslash;
    }
    out
}

// ---------------------------------------------------------------------------
// Small lexical helpers
// ---------------------------------------------------------------------------

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn scan_ident_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    end
}

fn leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.first().copied().is_none_or(|b| !is_ident_start(b)) {
        return "";
    }
    &text[..scan_ident_end(text, 0)]
}

/// The rest of `text` after `keyword`, when it is followed by whitespace.
fn keyword_rest<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace()) {
        Some(rest)
    } else {
        None
    }
}

fn skip_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Position of the first `:` at bracket depth 0 at or after `(line, col)`.
fn find_statement_colon(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
) -> Option<usize> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for &byte in bytes.iter().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some(line_idx),
                _ => {}
            }
        }
    }
    None
}

/// Position of the bracket matching the one at `(start_line, start_col)`.
fn find_matching_bracket(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    open: u8,
    close: u8,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            if byte == open {
                depth += 1;
            } else if byte == close {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some((line_idx, col));
                }
            }
        }
    }
    None
}

/// Line of the first `:` at bracket depth 0 after `(line, col)`.
fn find_colon_after(masked: &[MaskedLine], position: (usize, usize)) -> Option<usize> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(position.0) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == position.0 {
            position.1 + 1
        } else {
            0
        };
        for &byte in bytes.iter().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some(line_idx),
                _ => {}
            }
        }
    }
    None
}

/// Position of the `=` assignment operator at depth 0 at or after `from`.
fn find_assignment_eq(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>')) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Python string-literal scanning
// ---------------------------------------------------------------------------

/// One string literal found in source text.
struct PyLiteral {
    /// Literal content, or `None` for an f-string (dynamic).
    value: Option<String>,
    start: usize,
    end: usize,
}

fn is_py_string_prefix(ident: &str) -> bool {
    !ident.is_empty()
        && ident.len() <= 2
        && ident
            .bytes()
            .all(|byte| matches!(byte, b'r' | b'R' | b'b' | b'B' | b'u' | b'U' | b'f' | b'F'))
}

/// Parse the literal whose opening quote is at `quote_idx`.
fn parse_py_literal(text: &str, quote_idx: usize, quote: u8) -> (PyLiteral, usize) {
    let bytes = text.as_bytes();
    let triple =
        bytes.get(quote_idx + 1) == Some(&quote) && bytes.get(quote_idx + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut prefix_start = quote_idx;
    while prefix_start > 0 && bytes[prefix_start - 1].is_ascii_alphabetic() {
        prefix_start -= 1;
    }
    let is_f = text[prefix_start..quote_idx]
        .bytes()
        .any(|byte| matches!(byte, b'f' | b'F'));
    let content_start = quote_idx + delim;
    let mut j = content_start;
    let mut close = None;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            if triple {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    close = Some(j);
                    break;
                }
                j += 1;
            } else {
                close = Some(j);
                break;
            }
        } else {
            j += 1;
        }
    }
    match close {
        Some(close) => {
            let value = if is_f {
                None
            } else {
                Some(text[content_start..close].to_owned())
            };
            (
                PyLiteral {
                    value,
                    start: prefix_start,
                    end: close + delim,
                },
                close + delim,
            )
        }
        None => (
            PyLiteral {
                value: None,
                start: prefix_start,
                end: bytes.len(),
            },
            bytes.len(),
        ),
    }
}

/// Scan `text` for Python string literals, skipping comments.
fn scan_py_literals(text: &str) -> Vec<PyLiteral> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            quote @ (b'\'' | b'"') => {
                let (literal, next) = parse_py_literal(text, i, quote);
                out.push(literal);
                i = next;
            }
            byte if byte.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && is_ident_byte(bytes[i]) {
                    i += 1;
                }
                let ident = &text[start..i];
                if i < bytes.len() && matches!(bytes[i], b'\'' | b'"') && is_py_string_prefix(ident)
                {
                    let (literal, next) = parse_py_literal(text, i, bytes[i]);
                    out.push(PyLiteral {
                        value: literal.value,
                        start,
                        end: next,
                    });
                    i = next;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// A single-line assignment value: a static string or a dynamic expression.
enum LiteralValue {
    Static(String),
    Dynamic,
}

fn parse_literal_after(line: &str, from: usize) -> LiteralValue {
    let rest = &line[from.min(line.len())..];
    let literals = scan_py_literals(rest);
    let Some(first) = literals.first() else {
        return LiteralValue::Dynamic;
    };
    if !rest[..first.start].trim().is_empty() {
        return LiteralValue::Dynamic;
    }
    let Some(value) = first.value.clone() else {
        return LiteralValue::Dynamic;
    };
    let trailing = rest[first.end..].trim_start();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return LiteralValue::Dynamic;
    }
    LiteralValue::Static(value)
}

// ---------------------------------------------------------------------------
// View model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum UrlValue {
    Missing,
    Dynamic,
    Static { path: String, line: usize },
}

impl UrlValue {
    fn static_path(&self) -> Option<&str> {
        match self {
            Self::Static { path, .. } => Some(path),
            Self::Missing | Self::Dynamic => None,
        }
    }

    fn line(&self) -> Option<usize> {
        match self {
            Self::Static { line, .. } => Some(*line),
            Self::Missing | Self::Dynamic => None,
        }
    }
}

/// The `extra_urls` declaration of one class: parsed entries plus the bracket
/// region when the value was a list/tuple literal (used for citation windows).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExtraUrlDecl {
    entries: Vec<UrlValue>,
    range: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MethodDecl {
    method: Method,
    def_line: usize,
    sig_end_line: usize,
    /// `websocket` handler (mapped to `GET`).
    is_websocket_handler: bool,
    /// Named schema types seeded from handler annotations (issue #90).
    schema_seeds: Vec<String>,
    /// True when the handler has no determinable annotations; reachable-only
    /// schema selection then fails open to all schemas.
    schema_seed_unknown: bool,
    /// First line after the handler body (exclusive), used to follow payload
    /// return annotations from calls inside the handler body.
    body_end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassDecl {
    name: String,
    bases: Vec<String>,
    header_line: usize,
    url: UrlValue,
    /// True when `url` was folded from a module constant or concatenation.
    url_folded: bool,
    extra_urls: Option<ExtraUrlDecl>,
    /// `None` when undeclared (inherit from a base, then default `True`).
    requires_auth: Option<bool>,
    name_attr: Option<String>,
    methods: Vec<MethodDecl>,
}

struct ParsedFile {
    rel: String,
    lines: Vec<String>,
    masked: Vec<MaskedLine>,
    classes: Vec<ClassDecl>,
    framework_imports: HashMap<String, String>,
}

enum ClassAttr {
    Url(UrlValue, bool),
    ExtraUrls(ExtraUrlDecl),
    RequiresAuth(Option<bool>),
    Name(Option<String>),
}

// ---------------------------------------------------------------------------
// File parsing
// ---------------------------------------------------------------------------

#[cfg(test)]
fn parse_file(rel: &str, source: &str) -> ParsedFile {
    let consts = single_file_consts(rel, source);
    parse_file_with_consts(rel, source, &consts)
}

fn parse_file_with_consts(rel: &str, source: &str, consts: &PyConstMap) -> ParsedFile {
    let lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let masked = mask_source(source);
    let framework_imports = python_framework_import_aliases(rel, source);
    let mut classes = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        let Some(rest) = keyword_rest(trimmed, "class") else {
            i += 1;
            continue;
        };
        let class_indent = masked[i].indent;
        let name = leading_ident(rest.trim_start());
        if name.is_empty() {
            i += 1;
            continue;
        }
        let keyword_col = masked[i].text.find("class").unwrap_or(0) + "class".len();
        let Some(header_end) = find_statement_colon(&masked, i, keyword_col) else {
            i += 1;
            continue;
        };
        let bases = parse_bases(&masked, i, keyword_col, header_end);

        let body_start = header_end + 1;
        let body_indent = masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent > class_indent)
            .map(|offset| masked[body_start + offset].indent);
        let Some(body_indent) = body_indent else {
            i = header_end + 1;
            continue;
        };
        let body_end = masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent <= class_indent)
            .map_or(masked.len(), |offset| body_start + offset);

        let mut class = ClassDecl {
            name: name.to_owned(),
            bases,
            header_line: i,
            url: UrlValue::Missing,
            url_folded: false,
            extra_urls: None,
            requires_auth: None,
            name_attr: None,
            methods: Vec::new(),
        };

        // Scans are bounded to the class body so a malformed declaration can
        // never latch onto a bracket in a later class.
        let bounded = &masked[..body_end];
        for (line_idx, masked_line) in masked.iter().enumerate().take(body_end).skip(body_start) {
            if !masked_line.statement || masked_line.indent != body_indent {
                continue;
            }
            if let Some(method) = parse_method(bounded, &lines, line_idx, &framework_imports) {
                // Signature continuation lines are not statements, so the
                // loop skips them on its own.
                class.methods.push(method);
                continue;
            }
            match parse_attribute(bounded, &lines, line_idx, consts) {
                Some(ClassAttr::Url(value, folded)) => {
                    class.url = value;
                    class.url_folded = folded;
                }
                Some(ClassAttr::ExtraUrls(value)) => class.extra_urls = Some(value),
                Some(ClassAttr::RequiresAuth(value)) => class.requires_auth = value,
                Some(ClassAttr::Name(value)) => class.name_attr = value,
                None => {}
            }
        }
        classes.push(class);
        i = header_end + 1;
    }
    ParsedFile {
        rel: rel.to_owned(),
        lines,
        masked,
        classes,
        framework_imports,
    }
}

/// Parse the base-class names of a class header into their last dotted
/// component (`views.HomeAssistantView` -> `HomeAssistantView`).
fn parse_bases(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    end_line: usize,
) -> Vec<String> {
    let mut open = None;
    'find: for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(end_line + 1)
        .skip(start_line)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            if byte == b'(' {
                open = Some((line_idx, col));
                break 'find;
            }
        }
    }
    let Some((open_line, open_col)) = open else {
        return Vec::new();
    };
    let mut bases = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().take(end_line + 1).skip(open_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == open_line { open_col } else { 0 };
        for &byte in bytes.iter().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    if depth > 1 {
                        current.push(byte as char);
                    }
                }
                b')' | b']' | b'}' => {
                    if depth == 1 && byte == b')' {
                        push_base(&mut bases, &mut current);
                        return bases;
                    }
                    depth = depth.saturating_sub(1);
                    if depth >= 1 {
                        current.push(byte as char);
                    }
                }
                b',' if depth == 1 => push_base(&mut bases, &mut current),
                _ if depth >= 1 => current.push(byte as char),
                _ => {}
            }
        }
        if depth >= 1 && line_idx < end_line {
            current.push(' ');
        }
    }
    bases
}

fn push_base(bases: &mut Vec<String>, current: &mut String) {
    let text = current.trim();
    if !text.is_empty() && !text.contains('=') {
        let last = text.rsplit('.').next().unwrap_or(text).trim();
        let last = last.split('[').next().unwrap_or(last).trim();
        if !last.is_empty() {
            bases.push(last.to_owned());
        }
    }
    current.clear();
}

fn parse_method(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    framework_imports: &HashMap<String, String>,
) -> Option<MethodDecl> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    // `def name(` or `async def name(` at this statement's indent.
    if let Some(rest) = keyword_rest(trimmed, "async") {
        keyword_rest(rest.trim_start(), "def")?;
    } else {
        keyword_rest(trimmed, "def")?;
    }
    let def_pos = text.find("def")?;
    if def_pos > 0 && is_ident_byte(text.as_bytes()[def_pos - 1]) {
        return None;
    }
    let name_start = skip_ws(text, def_pos + "def".len());
    let name_end = scan_ident_end(text, name_start);
    let name = &text[name_start..name_end];
    if name.is_empty() {
        return None;
    }
    let open_col = name_end + text[name_end..].find('(')?;
    let close = find_matching_bracket(masked, line_idx, open_col, b'(', b')')?;
    let sig_end_line = find_colon_after(masked, close)?;

    let (method, is_websocket_handler) = match method_for_name(name) {
        Some(method) => (method, false),
        None if name == "websocket" => (Method::Get, true),
        None => return None,
    };
    let (schema_seeds, schema_seed_unknown) = parse_handler_annotations(
        masked,
        lines,
        line_idx,
        open_col,
        close,
        sig_end_line,
        framework_imports,
    );
    let def_indent = masked[line_idx].indent;
    let body_end_line = masked[sig_end_line + 1..]
        .iter()
        .position(|line| line.statement && line.indent <= def_indent)
        .map_or(masked.len(), |offset| sig_end_line + 1 + offset);
    Some(MethodDecl {
        method,
        def_line: line_idx,
        sig_end_line,
        is_websocket_handler,
        schema_seeds,
        schema_seed_unknown,
        body_end_line,
    })
}

/// Framework/transport annotation types that are never payload schemas.
fn is_framework_type_name(name: &str) -> bool {
    matches!(
        name,
        "Request"
            | "Response"
            | "StreamResponse"
            | "FileResponse"
            | "WebSocketResponse"
            | "JSONResponse"
            | "HTTPException"
            | "HTTPBadRequest"
            | "NoReturn"
            | "Any"
            | "None"
            | "NoneType"
            | "Awaitable"
            | "Coroutine"
            | "Callable"
            | "Task"
            | "Future"
            | "Queue"
    )
}

fn is_python_framework_module(module: &str) -> bool {
    module == "aiohttp"
        || module.starts_with("aiohttp.")
        || module == "typing"
        || module == "typing_extensions"
        || module == "asyncio"
        || module == "collections.abc"
        || module == "http"
        || module == "homeassistant.components.http"
}

/// Aliases bound by `from <framework module> import <original> [as <alias>]`,
/// keyed by the bound name (the alias when present, otherwise the original
/// name) and mapped to the original imported name. A bound name is a payload
/// candidate only when its original name is not a framework type.
fn python_framework_import_aliases(rel: &str, source: &str) -> HashMap<String, String> {
    scan_python_module(rel, source)
        .imports()
        .filter(|binding| !binding.is_module && is_python_framework_module(&binding.module))
        .map(|binding| (binding.alias.clone(), binding.imported.clone()))
        .collect()
}

/// Whether `annotation` contains a bare (not attribute-qualified) occurrence
/// of identifier `name`: `Request` in `tuple[Request, web.Request]` is bare,
/// while both occurrences in `tuple[web.Request, a.Request]` are qualified.
fn annotation_has_unqualified_ref(annotation: &str, name: &str) -> bool {
    let bytes = annotation.as_bytes();
    let name_bytes = name.as_bytes();
    if name_bytes.is_empty() {
        return false;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(ch) = annotation[i..].chars().next() else {
            break;
        };
        if annotation.is_char_boundary(i)
            && i + name_bytes.len() <= bytes.len()
            && annotation[i..].starts_with(name)
        {
            let end = i + name_bytes.len();
            let left_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let right_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
            if left_ok && right_ok {
                let mut back = i;
                while back > 0 && bytes[back - 1].is_ascii_whitespace() {
                    back -= 1;
                }
                if back == 0 || bytes[back - 1] != b'.' {
                    return true;
                }
            }
        }
        i += ch.len_utf8();
    }
    false
}

/// Filter framework/transport annotation types: a name that a framework
/// module bound (directly or through an alias) is filtered by its original
/// imported name, and a framework name is otherwise filtered only when every
/// occurrence in the annotation is attribute-qualified (`web.Response`). A
/// bare identifier that may name a user schema is kept.
fn is_filtered_framework_ref(
    name: &str,
    annotation: &str,
    framework_imports: &HashMap<String, String>,
) -> bool {
    let imported_framework = framework_imports.contains_key(name);
    let original = framework_imports.get(name).map_or(name, String::as_str);
    is_framework_type_name(original)
        && (imported_framework || !annotation_has_unqualified_ref(annotation, name))
}

fn push_schema_seed(
    seeds: &mut Vec<String>,
    name: String,
    annotation: &str,
    framework_imports: &HashMap<String, String>,
) {
    if !is_filtered_framework_ref(&name, annotation, framework_imports) && !seeds.contains(&name) {
        seeds.push(name);
    }
}

/// Return annotation text after the closing `)` up to the signature colon.
fn signature_return_text(
    masked: &[MaskedLine],
    lines: &[String],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<String> {
    let (colon_line, colon_col) = find_signature_colon(masked, close, sig_end_line)?;
    let mut ret = if colon_line == close.0 {
        lines[close.0].get(close.1 + 1..colon_col)?.to_owned()
    } else {
        let mut text = lines[close.0].get(close.1 + 1..)?.to_owned();
        for line in lines.iter().take(colon_line).skip(close.0 + 1) {
            text.push('\n');
            text.push_str(line);
        }
        text.push('\n');
        text.push_str(&lines[colon_line][..colon_col]);
        text
    };
    if let Some(rest) = ret.trim_start().strip_prefix("->") {
        ret = rest.to_owned();
    }
    let ret = strip_outer_parens(ret.trim());
    (!ret.is_empty()).then(|| ret.to_owned())
}

/// Extract handler parameter/return annotations from a view method signature
/// into named schema seeds (issue #90). A handler with no annotations at all
/// is reported unknown so reachable-only discovery fails open.
fn parse_handler_annotations(
    masked: &[MaskedLine],
    lines: &[String],
    def_line: usize,
    open_col: usize,
    close: (usize, usize),
    sig_end_line: usize,
    framework_imports: &HashMap<String, String>,
) -> (Vec<String>, bool) {
    let mut seeds: Vec<String> = Vec::new();
    let mut has_annotation = false;
    // Annotation text comes from the original lines (masked lines blank
    // string literals, which would erase quoted forward references like
    // `-> "RunSummary"`); structural positions still come from masked lines.
    let params = source_range(lines, def_line, open_col + 1, close.0, close.1);
    for part in split_top_level_py(&params, b',') {
        let part = part.trim();
        if part.is_empty() || part == "self" || part == "cls" {
            continue;
        }
        if let Some(colon) = find_top_level_colon(part) {
            let annotation = strip_annotation_default(part[colon + 1..].trim()).trim();
            if annotation.is_empty() {
                continue;
            }
            has_annotation = true;
            let parsed = parse_annotation(annotation);
            for name in parsed.ty.type_refs {
                push_schema_seed(&mut seeds, name, annotation, framework_imports);
            }
        }
    }
    if let Some(ret) = signature_return_text(masked, lines, close, sig_end_line) {
        has_annotation = true;
        let parsed = parse_annotation(&ret);
        for name in parsed.ty.type_refs {
            push_schema_seed(&mut seeds, name, &ret, framework_imports);
        }
    }
    seeds.sort();
    seeds.dedup();
    (seeds, !has_annotation)
}

fn ignored_payload_call_name(name: &str) -> bool {
    matches!(
        name,
        "get"
            | "post"
            | "put"
            | "patch"
            | "delete"
            | "head"
            | "options"
            | "json"
            | "json_message"
            | "text"
            | "read"
            | "query"
            | "append"
            | "extend"
            | "items"
            | "keys"
            | "values"
            | "pop"
            | "split"
            | "strip"
            | "lower"
            | "upper"
            | "format"
            | "startswith"
            | "endswith"
            | "replace"
            | "join"
            | "parse_datetime"
            | "as_local"
            | "as_utc"
            | "start_of_local_day"
            | "add_executor_job"
            | "isinstance"
            | "sorted"
            | "cast"
            | "dict"
            | "list"
            | "set"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "len"
            | "range"
            | "enumerate"
            | "zip"
            | "asdict"
            | "context"
            | "permissions"
            | "permission"
            | "check_entity"
            | "get_entity"
    )
}

/// Call names appearing in masked Python code (dotted calls contribute their
/// last component).
fn scan_python_call_names(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i = scan_ident_end(text, i);
        let mut last = &text[start..i];
        loop {
            let dot = skip_ws(text, i);
            if bytes.get(dot) != Some(&b'.') {
                break;
            }
            let next = skip_ws(text, dot + 1);
            if !bytes.get(next).is_some_and(|byte| is_ident_start(*byte)) {
                break;
            }
            let end = scan_ident_end(text, next);
            last = &text[next..end];
            i = end;
        }
        let open = skip_ws(text, i);
        if bytes.get(open) == Some(&b'(') && !ignored_payload_call_name(last) {
            out.push(last.to_owned());
        }
        if i <= start {
            i = start + 1;
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Index return-annotation seeds of top-level and class-level functions by
/// name (nested functions are skipped to avoid unrelated closure returns).
fn collect_return_seed_index(files: &[ParsedFile]) -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for file in files {
        let functions = collect_function_ranges(&file.masked);
        for function in &functions {
            let nested = functions.iter().any(|other| {
                other.def_line != function.def_line
                    && other.body_start <= function.def_line
                    && function.def_line < other.body_end
            });
            if nested {
                continue;
            }
            let line_idx = function.def_line;
            let text = &file.masked[line_idx].text;
            let Some(def_pos) = text.find("def") else {
                continue;
            };
            let name_start = skip_ws(text, def_pos + "def".len());
            let name_end = scan_ident_end(text, name_start);
            if name_end <= name_start {
                continue;
            }
            let Some(rel_open) = text[name_end..].find('(') else {
                continue;
            };
            let open_col = name_end + rel_open;
            let Some(close) = find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')
            else {
                continue;
            };
            let Some(sig_end) = find_colon_after(&file.masked, close) else {
                continue;
            };
            let Some(ret) = signature_return_text(&file.masked, &file.lines, close, sig_end) else {
                continue;
            };
            let mut seeds = Vec::new();
            for name in parse_annotation(&ret).ty.type_refs {
                push_schema_seed(&mut seeds, name, &ret, &file.framework_imports);
            }
            if seeds.is_empty() {
                continue;
            }
            let entry = index.entry(function.name.clone()).or_default();
            for seed in seeds {
                if !entry.contains(&seed) {
                    entry.push(seed);
                }
            }
        }
    }
    for seeds in index.values_mut() {
        seeds.sort();
        seeds.dedup();
    }
    index
}

/// Follow payload return annotations from calls and local annotations in view
/// handler bodies, adding discovered schema names to the route seeds.
fn augment_handler_schema_seeds(files: &mut [ParsedFile], schema_names: &HashSet<String>) {
    if schema_names.is_empty() {
        return;
    }
    let return_index = collect_return_seed_index(files);
    let mut updates: Vec<(usize, usize, usize, Vec<String>)> = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (class_idx, class) in file.classes.iter().enumerate() {
            for (method_idx, method) in class.methods.iter().enumerate() {
                let start = method.sig_end_line + 1;
                let end = method.body_end_line.min(file.lines.len());
                if start >= end {
                    continue;
                }
                let body_masked: String = file.masked[start..end]
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut added = Vec::new();
                for call in scan_python_call_names(&body_masked) {
                    if let Some(refs) = return_index.get(&call) {
                        for name in refs {
                            if schema_names.contains(name) && !added.contains(name) {
                                added.push(name.clone());
                            }
                        }
                    }
                }
                for line in &file.lines[start..end] {
                    let trimmed = line.trim_start();
                    if trimmed.is_empty()
                        || trimmed.starts_with('#')
                        || trimmed.starts_with('@')
                        || keyword_rest(trimmed, "if").is_some()
                        || keyword_rest(trimmed, "elif").is_some()
                        || keyword_rest(trimmed, "else").is_some()
                        || keyword_rest(trimmed, "for").is_some()
                        || keyword_rest(trimmed, "while").is_some()
                        || keyword_rest(trimmed, "with").is_some()
                        || keyword_rest(trimmed, "return").is_some()
                        || keyword_rest(trimmed, "raise").is_some()
                        || keyword_rest(trimmed, "yield").is_some()
                        || keyword_rest(trimmed, "assert").is_some()
                        || keyword_rest(trimmed, "def").is_some()
                        || keyword_rest(trimmed, "async").is_some()
                        || keyword_rest(trimmed, "class").is_some()
                    {
                        continue;
                    }
                    let name = leading_ident(trimmed);
                    if name.is_empty() {
                        continue;
                    }
                    let after_name = trimmed[name.len()..].trim_start();
                    let Some(rest) = after_name.strip_prefix(':') else {
                        continue;
                    };
                    let annotation = strip_annotation_default(rest.trim()).trim();
                    if annotation.is_empty() {
                        continue;
                    }
                    for seed in parse_annotation(annotation).ty.type_refs {
                        if schema_names.contains(&seed)
                            && !is_filtered_framework_ref(
                                &seed,
                                annotation,
                                &file.framework_imports,
                            )
                            && !added.contains(&seed)
                        {
                            added.push(seed);
                        }
                    }
                }
                if !added.is_empty() {
                    updates.push((file_idx, class_idx, method_idx, added));
                }
            }
        }
    }
    for (file_idx, class_idx, method_idx, added) in updates {
        let method = &mut files[file_idx].classes[class_idx].methods[method_idx];
        method.schema_seeds.extend(added);
        method.schema_seeds.sort();
        method.schema_seeds.dedup();
    }
}

/// Strip a parameter default (`Foo = None`) at top-level `=`.
fn strip_annotation_default(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                i = advance_py_string(text, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                    return &text[..i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    text
}

fn source_range(
    lines: &[String],
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> String {
    if start_line == end_line {
        return lines[start_line][start_col..end_col].to_owned();
    }
    let mut text = lines[start_line][start_col..].to_owned();
    for line in lines.iter().take(end_line).skip(start_line + 1) {
        text.push('\n');
        text.push_str(line);
    }
    text.push('\n');
    text.push_str(&lines[end_line][..end_col]);
    text
}

fn find_signature_colon(
    masked: &[MaskedLine],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0isize;
    for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(sig_end_line + 1)
        .skip(close.0)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == close.0 { close.1 + 1 } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

fn find_top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => return Some(i),
            b'\'' | b'"' => {
                i = advance_py_string(text, i);
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn method_for_name(name: &str) -> Option<Method> {
    match name {
        "get" => Some(Method::Get),
        "post" => Some(Method::Post),
        "put" => Some(Method::Put),
        "patch" => Some(Method::Patch),
        "delete" => Some(Method::Delete),
        "head" => Some(Method::Head),
        "options" => Some(Method::Options),
        _ => None,
    }
}

fn parse_attribute(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    consts: &PyConstMap,
) -> Option<ClassAttr> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    let ident = leading_ident(trimmed);
    match ident {
        "url" | "extra_urls" | "requires_auth" | "name" => {}
        _ => return None,
    }
    let ident_start = text.len() - trimmed.len();
    let ident_end = ident_start + ident.len();
    let eq = find_assignment_eq(text, ident_end)?;
    match ident {
        "url" => {
            let (value, folded) = parse_url_value(masked, lines, line_idx, eq, consts);
            Some(ClassAttr::Url(value, folded))
        }
        "name" => match parse_literal_after(&lines[line_idx], eq + 1) {
            LiteralValue::Static(value) => Some(ClassAttr::Name(Some(value))),
            LiteralValue::Dynamic => Some(ClassAttr::Name(None)),
        },
        "requires_auth" => {
            let value = text[eq + 1..].trim();
            Some(ClassAttr::RequiresAuth(match value {
                "True" => Some(true),
                "False" => Some(false),
                _ => None,
            }))
        }
        "extra_urls" => Some(ClassAttr::ExtraUrls(parse_extra_urls(
            masked, lines, line_idx, eq,
        ))),
        _ => None,
    }
}

type PyConstMap = PythonConstMap;

#[cfg(test)]
fn single_file_consts(rel: &str, source: &str) -> PyConstMap {
    crate::io::citation_reader::build_python_const_maps(&[(rel.to_owned(), source.to_owned())])
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Parse a `url = ...` value: one static literal, possibly wrapped in
/// parentheses across lines, or a constant/concat expression folded from
/// module-level string constants. Anything else is [`UrlValue::Dynamic`].
fn parse_url_value(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    eq: usize,
    consts: &PyConstMap,
) -> (UrlValue, bool) {
    let text = &masked[line_idx].text;
    let pos = skip_ws(text, eq + 1);
    if text.as_bytes().get(pos) == Some(&b'(')
        && let Some((close_line, close_col)) =
            find_matching_bracket(masked, line_idx, pos, b'(', b')')
    {
        let joined = lines[line_idx..=close_line].join("\n");
        let close_offset: usize = lines[line_idx..close_line]
            .iter()
            .map(|line| line.len() + 1)
            .sum::<usize>()
            + close_col;
        if let Some((path, first)) = element_static_value(&joined[pos + 1..close_offset]) {
            return (
                UrlValue::Static {
                    path,
                    line: line_idx + joined[..pos + 1 + first].matches('\n').count(),
                },
                false,
            );
        }
    }
    if let LiteralValue::Static(path) = parse_literal_after(&lines[line_idx], eq + 1) {
        return (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            false,
        );
    }
    let end = logical_statement_end(masked, line_idx);
    let joined = lines[line_idx..=end.min(lines.len().saturating_sub(1))].join("\n");
    let Some(expr) = joined.get(eq + 1..) else {
        return (UrlValue::Dynamic, false);
    };
    // Plain string literals (including implicit adjacent-literal
    // concatenation) are a static, non-folded URL, matching the reader's
    // `url_folded` classification.
    if let Some(path) = eval_python_static_string_literal(expr) {
        return (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            false,
        );
    }
    match eval_python_const_expr(expr, consts) {
        Some(path) => (
            UrlValue::Static {
                path,
                line: line_idx,
            },
            true,
        ),
        None => (UrlValue::Dynamic, false),
    }
}

/// Parse an `extra_urls = [...]` / `extra_urls = (...)` value.
///
/// The bracket must directly follow `=` (whitespace allowed); the region is
/// split on top-level commas and each element is accepted only when it is
/// exactly static string literal(s) (implicit concatenation allowed).
fn parse_extra_urls(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    eq: usize,
) -> ExtraUrlDecl {
    let text = &masked[line_idx].text;
    let pos = skip_ws(text, eq + 1);
    let (open, close) = match text.as_bytes().get(pos) {
        Some(b'[') => (b'[', b']'),
        Some(b'(') => (b'(', b')'),
        _ => {
            return ExtraUrlDecl {
                entries: vec![UrlValue::Dynamic],
                range: None,
            };
        }
    };
    let Some((close_line, close_col)) = find_matching_bracket(masked, line_idx, pos, open, close)
    else {
        return ExtraUrlDecl {
            entries: vec![UrlValue::Dynamic],
            range: None,
        };
    };
    let joined = lines[line_idx..=close_line].join("\n");
    let joined_masked: String = masked[line_idx..=close_line]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let close_offset: usize = lines[line_idx..close_line]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>()
        + close_col;

    let mut entries = Vec::new();
    for (start, end) in split_top_level_elements(&joined_masked, pos + 1, close_offset) {
        let element = &joined[start..end];
        if is_ignorable_gap(element) {
            continue;
        }
        match element_static_value(element) {
            Some((path, first)) => {
                let line = line_idx + joined[..start + first].matches('\n').count();
                entries.push(UrlValue::Static { path, line });
            }
            None => entries.push(UrlValue::Dynamic),
        }
    }
    ExtraUrlDecl {
        entries,
        range: Some((line_idx, close_line)),
    }
}

/// Split `text[start..end]` on commas at bracket depth 0.
fn split_top_level_elements(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut element_start = start;
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((element_start, i));
                element_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((element_start, end));
    ranges
}

/// Static value of one element that consists solely of string literals
/// (implicit concatenation is joined). Returns the value and the offset of
/// the first literal within `element`.
fn element_static_value(element: &str) -> Option<(String, usize)> {
    let literals = scan_py_literals(element);
    if literals.is_empty() {
        return None;
    }
    let mut value = String::new();
    let mut cursor = 0usize;
    let mut first_start = None;
    for literal in &literals {
        if !is_ignorable_gap(&element[cursor..literal.start]) {
            return None;
        }
        let Some(text) = &literal.value else {
            return None;
        };
        if first_start.is_none() {
            first_start = Some(literal.start);
        }
        value.push_str(text);
        cursor = literal.end;
    }
    if !is_ignorable_gap(&element[cursor..]) {
        return None;
    }
    Some((value, first_start.unwrap_or(0)))
}

/// Whether `gap` contains only whitespace and `#` comments.
fn is_ignorable_gap(gap: &str) -> bool {
    gap.split('\n').all(|line| {
        let code = line.split('#').next().unwrap_or("");
        code.trim().is_empty()
    })
}

// ---------------------------------------------------------------------------
// View resolution and route building
// ---------------------------------------------------------------------------

fn is_ha_view_base(base: &str) -> bool {
    HA_VIEW_BASES.contains(&base)
}

/// Stable identity of one parsed class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ClassId {
    file: usize,
    class: usize,
}

/// One method declaration together with the class that declared it (base
/// methods are inherited by subclasses).
#[derive(Debug, Clone)]
struct OwnedMethod {
    decl: MethodDecl,
    owner: ClassId,
}

/// One class with base-chain inheritance resolved.
struct ResolvedView {
    is_view: bool,
    class_name: String,
    url: UrlValue,
    url_folded: bool,
    url_owner: ClassId,
    extra_urls: Option<ExtraUrlDecl>,
    extra_owner: ClassId,
    requires_auth: bool,
    name_attr: Option<String>,
    methods: Vec<OwnedMethod>,
    websocket_class: bool,
}

/// Class names indexed across every parsed file, in deterministic file order.
type ClassIndex = HashMap<String, Vec<ClassId>>;

fn class_index(files: &[ParsedFile]) -> ClassIndex {
    let mut index: ClassIndex = HashMap::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (class_idx, class) in file.classes.iter().enumerate() {
            index.entry(class.name.clone()).or_default().push(ClassId {
                file: file_idx,
                class: class_idx,
            });
        }
    }
    index
}

/// Resolve a base name: prefer a class in the same file, then the first class
/// in deterministic file order.
fn lookup_class(index: &ClassIndex, from_file: usize, name: &str) -> Option<ClassId> {
    let candidates = index.get(name)?;
    candidates
        .iter()
        .find(|id| id.file == from_file)
        .copied()
        .or_else(|| candidates.first().copied())
}

/// Depth-first base chain (`self` first, then bases in declaration order),
/// cycle-safe and duplicate-free.
fn class_chain(files: &[ParsedFile], index: &ClassIndex, id: ClassId) -> Vec<ClassId> {
    fn visit(
        files: &[ParsedFile],
        index: &ClassIndex,
        id: ClassId,
        depth: usize,
        seen: &mut HashSet<ClassId>,
        chain: &mut Vec<ClassId>,
    ) {
        if depth > MAX_BASE_CHAIN_DEPTH || !seen.insert(id) {
            return;
        }
        chain.push(id);
        for base in &files[id.file].classes[id.class].bases {
            if let Some(base_id) = lookup_class(index, id.file, base) {
                visit(files, index, base_id, depth + 1, seen, chain);
            }
        }
    }
    let mut chain = Vec::new();
    visit(files, index, id, 0, &mut HashSet::new(), &mut chain);
    chain
}

/// Resolve every class against the global class index: view membership
/// (including cross-file base chains) and inherited `url`, `extra_urls`,
/// `requires_auth`, methods and websocket-ness when not declared locally.
fn resolve_views(files: &[ParsedFile]) -> Vec<Vec<ResolvedView>> {
    let index = class_index(files);
    let mut resolved = Vec::with_capacity(files.len());
    for (file_idx, file) in files.iter().enumerate() {
        let mut per_file = Vec::with_capacity(file.classes.len());
        for class_idx in 0..file.classes.len() {
            let id = ClassId {
                file: file_idx,
                class: class_idx,
            };
            let chain = class_chain(files, &index, id);
            let is_view = chain.iter().any(|owner| {
                files[owner.file].classes[owner.class]
                    .bases
                    .iter()
                    .any(|base| is_ha_view_base(base))
            });

            let mut url = UrlValue::Missing;
            let mut url_folded = false;
            let mut url_owner = id;
            for owner in &chain {
                let class = &files[owner.file].classes[owner.class];
                if class.url != UrlValue::Missing {
                    url = class.url.clone();
                    url_folded = class.url_folded;
                    url_owner = *owner;
                    break;
                }
            }

            let mut extra_urls = None;
            let mut extra_owner = id;
            for owner in &chain {
                if let Some(candidate) = &files[owner.file].classes[owner.class].extra_urls {
                    extra_urls = Some(candidate.clone());
                    extra_owner = *owner;
                    break;
                }
            }

            let requires_auth = chain
                .iter()
                .find_map(|owner| files[owner.file].classes[owner.class].requires_auth)
                .unwrap_or(true);

            let name_attr = chain
                .iter()
                .find_map(|owner| files[owner.file].classes[owner.class].name_attr.clone());

            let mut methods = Vec::new();
            let mut seen_methods = HashSet::new();
            for owner in &chain {
                for decl in &files[owner.file].classes[owner.class].methods {
                    if seen_methods.insert((decl.method, decl.is_websocket_handler)) {
                        methods.push(OwnedMethod {
                            decl: decl.clone(),
                            owner: *owner,
                        });
                    }
                }
            }

            let websocket_class = chain.iter().any(|owner| {
                files[owner.file].classes[owner.class]
                    .bases
                    .iter()
                    .any(|base| HA_WEBSOCKET_BASES.contains(&base.as_str()))
            });

            per_file.push(ResolvedView {
                is_view,
                class_name: files[file_idx].classes[class_idx].name.clone(),
                url,
                url_folded,
                url_owner,
                extra_urls,
                extra_owner,
                requires_auth,
                name_attr,
                methods,
                websocket_class,
            });
        }
        resolved.push(per_file);
    }
    resolved
}

fn discover_views(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_py_files(repo, includes, options.include_tests)?;
    let mut sources = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("python-ha: failed to read {rel}: {err}")))?;
        sources.push((rel, source));
    }
    let const_maps = resolve_python_const_maps_for_repo(repo, &sources);
    let mut parsed = Vec::with_capacity(sources.len());
    for ((rel, source), consts) in sources.iter().zip(const_maps.iter()) {
        parsed.push(parse_file_with_consts(rel, source, consts));
    }
    let schema_names: HashSet<String> = collect_schema_drafts(&parsed)
        .into_iter()
        .map(|draft| draft.name)
        .collect();
    augment_handler_schema_seeds(&mut parsed, &schema_names);

    let resolved = resolve_views(&parsed);
    let dynamic_url_view_count = resolved
        .iter()
        .flatten()
        .filter(|view| {
            view.is_view
                && matches!(view.url, UrlValue::Dynamic)
                && !ordered_methods(&view.methods).is_empty()
        })
        .count();
    let mut routes = Vec::new();
    let mut seen_routes = HashSet::new();
    let mut seen_exclusions = HashSet::new();
    for (file_idx, views) in resolved.iter().enumerate() {
        for view in views.iter().filter(|view| view.is_view) {
            let dynamic_path = if dynamic_url_view_count > 1 {
                // Same-named views in different files must not collapse into
                // one exclusion row: qualify the class name with its module.
                format!(
                    "{DYNAMIC_PATH}/{}/{}",
                    python_module_name(&parsed[file_idx].rel),
                    view.class_name
                )
            } else {
                DYNAMIC_PATH.to_owned()
            };
            collect_view_routes(
                &parsed,
                view,
                &dynamic_path,
                &mut routes,
                &mut exclusions,
                &mut seen_routes,
                &mut seen_exclusions,
            );
        }
    }
    // A discovered route wins over a route exclusion for the same canonical
    // key; test-code source exclusions are path records, not route keys.
    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });

    let schemas = discover_schemas(&parsed);

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

/// Push an exclusion, validating its path first: an invalid path would abort
/// registry discovery, so it is reported as `/*` with reason `invalid_url`.
fn push_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (UNKNOWN_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

fn ordered_methods(methods: &[OwnedMethod]) -> Vec<&OwnedMethod> {
    let mut out = Vec::new();
    for method in METHOD_ORDER {
        let found = methods
            .iter()
            .find(|owned| owned.decl.method == method && !owned.decl.is_websocket_handler)
            .or_else(|| methods.iter().find(|owned| owned.decl.method == method));
        if let Some(decl) = found {
            out.push(decl);
        }
    }
    out
}

/// Camera proxy endpoints stream binary image payloads; they are ordinary
/// HTTP (never SSE/websocket), identified by their path.
fn is_camera_proxy(path: &str) -> bool {
    path.contains("camera_proxy")
}

fn classify_transport(view: &ResolvedView, method: &MethodDecl, path: &str) -> Transport {
    if is_camera_proxy(path) {
        // Binary image payloads (image/jpeg, image/png, ...) over HTTP.
        return Transport::Http;
    }
    // Base class, path and handler evidence only: never the class name.
    if view.websocket_class || path == "/api/websocket" || method.is_websocket_handler {
        Transport::Websocket
    } else {
        Transport::Http
    }
}

/// One static route path together with its line and the class that declared
/// it (citations must be built from that class's file).
struct PathEntry<'a> {
    path: &'a str,
    line: usize,
    owner: ClassId,
}

fn collect_view_routes(
    files: &[ParsedFile],
    view: &ResolvedView,
    dynamic_path: &str,
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let methods = ordered_methods(&view.methods);
    let mut paths: Vec<PathEntry> = Vec::new();
    if let Some(path) = view.url.static_path() {
        let owner_class = &files[view.url_owner.file].classes[view.url_owner.class];
        paths.push(PathEntry {
            path,
            line: view.url.line().unwrap_or(owner_class.header_line),
            owner: view.url_owner,
        });
    }
    let mut dynamic_extra = false;
    if let Some(extra) = &view.extra_urls {
        for entry in &extra.entries {
            match entry {
                UrlValue::Static { path, line } => paths.push(PathEntry {
                    path,
                    line: *line,
                    owner: view.extra_owner,
                }),
                UrlValue::Dynamic => dynamic_extra = true,
                UrlValue::Missing => {}
            }
        }
    }

    if view.url.static_path().is_none() {
        let reason = match view.url {
            UrlValue::Dynamic => REASON_DYNAMIC_URL,
            UrlValue::Missing | UrlValue::Static { .. } => REASON_MISSING_URL,
        };
        let exclusion_path = if reason == REASON_DYNAMIC_URL {
            dynamic_path
        } else {
            UNKNOWN_PATH
        };
        if methods.is_empty() {
            push_exclusion(
                exclusions,
                seen_exclusions,
                Method::Get,
                exclusion_path,
                reason,
            );
        } else {
            for method in &methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    exclusion_path,
                    reason,
                );
            }
        }
        return;
    }

    if methods.is_empty() {
        for entry in &paths {
            push_exclusion(
                exclusions,
                seen_exclusions,
                Method::Get,
                entry.path,
                REASON_MISSING_METHODS,
            );
        }
        return;
    }

    if dynamic_extra {
        for method in &methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method.decl.method,
                DYNAMIC_PATH,
                REASON_DYNAMIC_URL,
            );
        }
    }

    for method in &methods {
        let method_file = &files[method.owner.file];
        let handler_citation = build_citation(
            &method_file.lines,
            &method_file.rel,
            method.decl.def_line,
            method.decl.sig_end_line,
        );
        let handler_fits = span_fits(method.decl.def_line, method.decl.sig_end_line);
        for entry in &paths {
            if !is_valid_route_path(entry.path) {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_INVALID_URL,
                );
                continue;
            }
            // Wildcard/catch-all aiohttp templates cannot be expressed as an
            // OpenAPI path template; report them instead of inventing a path.
            let template = normalize_path_template(entry.path);
            if !template.is_expressible() {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_UNSUPPORTED_PATH_TEMPLATE,
                );
                continue;
            }
            if !handler_fits {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_HANDLER_SPAN_CAP,
                );
                continue;
            }
            if entry.owner != method.owner {
                // Path and handler are declared in different files: no single
                // citation span can anchor both.
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_OPERATION_ANCHOR,
                );
                continue;
            }
            let owner_file = &files[method.owner.file];
            let owner_class = &owner_file.classes[method.owner.class];
            let is_class_url = view.url.static_path() == Some(entry.path)
                && view.url.line() == Some(entry.line)
                && entry.owner == view.url_owner;
            let is_extra_url = view.extra_urls.as_ref().is_some_and(|extra| {
                extra.entries.iter().any(|candidate| {
                    candidate.static_path() == Some(entry.path)
                        && candidate.line() == Some(entry.line)
                })
            }) && entry.owner == view.extra_owner;
            // Multi-method views (and folded constant URLs) are verified
            // against their enclosing class block by the citation reader, so
            // the operation citation may fall back to the handler window;
            // extra_urls entries join that fallback for multi-method views.
            let allow_handler_fallback = (is_class_url && (methods.len() > 1 || view.url_folded))
                || (is_extra_url && methods.len() > 1);
            match select_operation_citation(
                &owner_file.lines,
                &owner_file.rel,
                owner_class,
                &method.decl,
                entry.path,
                entry.line,
                allow_handler_fallback,
            ) {
                Some(operation_citation) => {
                    let key = route_key(method.decl.method, entry.path);
                    if seen_routes.insert(key) {
                        let mut route = AdapterRoute::new(
                            method.decl.method,
                            entry.path,
                            classify_transport(view, &method.decl, entry.path),
                            operation_citation,
                            handler_citation.clone(),
                        )
                        .with_security_hint(SecurityHint {
                            requires_auth: view.requires_auth,
                        });
                        if let Some(name) = &view.name_attr {
                            route = route.with_view_name(name.clone());
                        }
                        route = route
                            .with_path_constraints(template.constraints.clone())
                            .with_schema_seeds(
                                method.decl.schema_seeds.iter().cloned(),
                                method.decl.schema_seed_unknown,
                            );
                        routes.push(route);
                    }
                }
                None => push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    operation_exclusion_reason(&method.decl, entry.line),
                ),
            }
        }
    }
}

/// Pick the smallest deterministic window around the class header, URL
/// declaration and handler signature that passes the operation anchor gate.
fn select_operation_citation(
    lines: &[String],
    rel: &str,
    class: &ClassDecl,
    method: &MethodDecl,
    path: &str,
    path_line: usize,
    allow_handler_fallback: bool,
) -> Option<Citation> {
    let mut windows: Vec<(usize, usize)> = Vec::new();
    let mut add = |a: usize, b: usize| {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if span_fits(start, end) {
            windows.push((start, end));
        }
    };
    add(class.header_line, method.sig_end_line);
    add(class.header_line, method.def_line);
    // A URL declared after the handler is only covered by a class-header
    // window ending at the URL line.
    add(class.header_line, path_line.max(method.sig_end_line));
    if let Some(url_line) = class.url.line() {
        add(url_line, method.sig_end_line);
        add(url_line, method.def_line);
    }
    if let Some(extra_range) = extra_url_range(class) {
        let (extra_start, extra_end) = extra_range;
        add(extra_start, method.sig_end_line);
        add(extra_start, method.def_line);
        add(method.def_line, extra_end);
        if path_line >= extra_start && path_line <= extra_end {
            add(extra_start, path_line.max(method.sig_end_line));
        }
    }
    add(method.def_line, method.sig_end_line);
    add(path_line, method.def_line);
    add(path_line, method.sig_end_line);
    windows.sort_by_key(|&(start, end)| (end - start, start, end));
    windows.dedup();

    for (start, end) in windows {
        let citation = build_citation(lines, rel, start, end);
        let stripped = strip_comments(&citation.snippet, false);
        if operation_anchor_matches_in(
            &stripped,
            method.method.as_str(),
            path,
            AnchorLanguage::Python,
        ) {
            return Some(citation);
        }
    }
    if allow_handler_fallback && span_fits(method.def_line, method.sig_end_line) {
        // Multi-method views and folded-constant URLs are verified against
        // their enclosing class block by the citation reader even when the
        // URL declaration and handler are farther apart than the span cap.
        let (start, end) = if span_fits(path_line, method.sig_end_line) {
            let (low, high) = if path_line <= method.sig_end_line {
                (path_line, method.sig_end_line)
            } else {
                (method.sig_end_line, path_line)
            };
            (low, high)
        } else {
            (method.def_line, method.sig_end_line)
        };
        return Some(build_citation(lines, rel, start, end));
    }
    None
}

fn extra_url_range(class: &ClassDecl) -> Option<(usize, usize)> {
    class.extra_urls.as_ref().and_then(|extra| extra.range)
}

/// The entry's own line decides the reason: only a path/handler pair that
/// cannot fit in one window is a span-cap failure.
fn operation_exclusion_reason(method: &MethodDecl, path_line: usize) -> &'static str {
    if path_line.abs_diff(method.def_line) > MAX_SPAN_LINE_DIFF as usize {
        REASON_OPERATION_SPAN_CAP
    } else {
        REASON_OPERATION_ANCHOR
    }
}

// ---------------------------------------------------------------------------
// Status and implicit-OK anchor tables
// ---------------------------------------------------------------------------

/// Implicit-200 return-expression markers for Home Assistant views (blueprint
/// §4).
const IMPLICIT_OK_MARKERS: &[&str] = &["self.json(", "self.json_message(", "web.Response("];

/// Python `HTTPStatus` symbol spellings accepted for `code`.
///
/// Only the blueprint's `HTTPStatus.X` spelling is emitted. `http.HTTPStatus.X`
/// and Django-style `status.HTTP_404_NOT_FOUND` spellings are intentionally not
/// included; numeric literals still anchor those status codes.
fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["HTTPStatus.OK"],
        201 => &["HTTPStatus.CREATED"],
        202 => &["HTTPStatus.ACCEPTED"],
        204 => &["HTTPStatus.NO_CONTENT"],
        400 => &["HTTPStatus.BAD_REQUEST"],
        401 => &["HTTPStatus.UNAUTHORIZED"],
        403 => &["HTTPStatus.FORBIDDEN"],
        404 => &["HTTPStatus.NOT_FOUND"],
        405 => &["HTTPStatus.METHOD_NOT_ALLOWED"],
        409 => &["HTTPStatus.CONFLICT"],
        422 => &["HTTPStatus.UNPROCESSABLE_ENTITY"],
        429 => &["HTTPStatus.TOO_MANY_REQUESTS"],
        500 => &["HTTPStatus.INTERNAL_SERVER_ERROR"],
        502 => &["HTTPStatus.BAD_GATEWAY"],
        503 => &["HTTPStatus.SERVICE_UNAVAILABLE"],
        504 => &["HTTPStatus.GATEWAY_TIMEOUT"],
        _ => &[],
    }
}

// ---------------------------------------------------------------------------
// Phase 1.5 shared schema discovery
// ---------------------------------------------------------------------------

/// Mapped shape of one Python annotation or voluptuous validator.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PyTypeInfo {
    schema_type: SchemaType,
    optional: bool,
    items: Vec<PyTypeInfo>,
    type_name: Option<String>,
    /// Every named type component referenced by the annotation, including
    /// inside nested generics.
    type_refs: Vec<String>,
}

impl PyTypeInfo {
    fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            items: Vec::new(),
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    fn with_item(mut self, item: PyTypeInfo) -> Self {
        for name in &item.type_refs {
            if !self.type_refs.contains(name) {
                self.type_refs.push(name.clone());
            }
        }
        self.items.push(item);
        self
    }

    fn named(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !self.type_refs.contains(&name) {
            self.type_refs.push(name.clone());
        }
        self.type_name = Some(name);
        self
    }

    fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    fn first_item(&self) -> Option<&PyTypeInfo> {
        self.items.first()
    }
}

/// Result of parsing one Python annotation, including a `Required` /
/// `NotRequired` override when present.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedAnnotation {
    ty: PyTypeInfo,
    required_override: Option<bool>,
}

impl ParsedAnnotation {
    fn new(ty: PyTypeInfo) -> Self {
        Self {
            ty,
            required_override: None,
        }
    }
}

/// One raw annotated class field before TypedDict total / dataclass default
/// requiredness is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawSchemaField {
    name: String,
    ty: PyTypeInfo,
    required_override: Option<bool>,
    has_default: bool,
    citation: Citation,
}

/// Which Python construct produced a schema draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaOrigin {
    TypedDict,
    Dataclass,
    Voluptuous,
}

/// One discovered schema property with typed metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PyPropertyInfo {
    name: String,
    schema_type: SchemaType,
    required: bool,
    /// Whether the annotation itself was `Optional`/`T | None` (surfaced as
    /// [`AdapterProperty::nullable`]; requiredness already accounts for the
    /// containing declaration).
    optional: bool,
    citation: Citation,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
}

impl PyPropertyInfo {
    fn from_field(field: &RawSchemaField, required: bool) -> Self {
        Self {
            name: field.name.clone(),
            schema_type: field.ty.schema_type,
            required,
            optional: field.ty.optional,
            citation: field.citation.clone(),
            item_type: field.ty.first_item().map(|item| item.schema_type),
            type_name: field.ty.type_name.clone(),
            type_refs: field.ty.type_refs.clone(),
        }
    }
}

/// One discovered Phase 1.5 schema before conversion to [`AdapterSchema`].
///
/// `origin` and `source_line` are ordering/test diagnostics; production
/// conversion surfaces `name`, `citation`, property spans, and metadata.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PySchemaDraft {
    name: String,
    origin: SchemaOrigin,
    source_line: usize,
    citation: Citation,
    properties: Vec<PyPropertyInfo>,
}

impl PySchemaDraft {
    fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        for property in self.properties {
            let metadata = AdapterProperty {
                rust_name: property.name.clone(),
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: Some(property.optional),
                item_type: property.item_type,
                type_name: property.type_name,
                type_refs: property.type_refs,
            };
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert(metadata);
            schema
                .property_spans
                .entry(property.name)
                .or_insert(property.citation);
        }
        schema
    }
}

/// Parsed class header for a potential TypedDict/dataclass schema.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaClassHeader {
    name: String,
    header_end: usize,
    bases: Vec<String>,
    direct_typed_dict: bool,
    total: bool,
}

/// One scanned class declaration that may become a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaClassDecl {
    name: String,
    header_line: usize,
    decorator_line: Option<usize>,
    citation: Citation,
    bases: Vec<String>,
    direct_typed_dict: bool,
    is_dataclass: bool,
    total: bool,
    fields: Vec<RawSchemaField>,
}

/// Stable identity of one scanned schema class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SchemaClassId {
    file: usize,
    class: usize,
}

type SchemaClassIndex = HashMap<String, Vec<SchemaClassId>>;

/// One enclosing function range used to name a `return vol.Schema(...)`
/// helper.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FunctionRange {
    name: String,
    def_line: usize,
    body_start: usize,
    body_end: usize,
}

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap while keeping the
/// anchor line inside the span.
fn clamped_citation(
    lines: &[String],
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    if lines.is_empty() {
        return build_citation(lines, rel, 0, 0);
    }
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let last = lines.len() - 1;
    let anchor = anchor.min(last);
    let mut start = start.min(anchor);
    let mut end = end.max(anchor).min(last);
    if anchor.saturating_sub(start) > cap {
        start = anchor;
    }
    if end.saturating_sub(start) > cap {
        end = start + cap;
    }
    build_citation(lines, rel, start, end)
}

/// Remove `#` comments while preserving every byte length (comments become
/// spaces), so offsets still index the original line text.
fn strip_py_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut state = PyStringState::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        match state {
            PyStringState::Triple(quote) => {
                if bytes[i] == quote
                    && bytes.get(i + 1) == Some(&quote)
                    && bytes.get(i + 2) == Some(&quote)
                {
                    state = PyStringState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
            PyStringState::Single(quote) => {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        i = (i + utf8_width(bytes[i])).min(bytes.len());
                    }
                } else if bytes[i] == quote || bytes[i] == b'\n' {
                    state = PyStringState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyStringState::Code => match bytes[i] {
                b'#' => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        out[i] = b' ';
                        i += 1;
                    }
                }
                quote @ (b'\'' | b'"') => {
                    let triple =
                        bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                    if triple {
                        state = PyStringState::Triple(quote);
                        i += 3;
                    } else {
                        state = PyStringState::Single(quote);
                        i += 1;
                    }
                }
                _ => i += 1,
            },
        }
    }
    String::from_utf8(out).expect("comment stripping preserves UTF-8")
}

/// Advance past a Python string literal starting at `start` (the opening quote).
fn advance_py_string(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return start;
    }
    let quote = bytes[start];
    let triple = bytes.get(start + 1) == Some(&quote) && bytes.get(start + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut i = start + delim;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = (i + utf8_width(bytes[i])).min(bytes.len());
            }
            continue;
        }
        if bytes[i] == quote {
            if triple {
                if bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
                    return i + 3;
                }
                i += 1;
            } else {
                return i + 1;
            }
        } else if !triple && bytes[i] == b'\n' {
            return i;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Find the matching delimiter for `open_idx` in a string expression, ignoring
/// delimiters inside string literals.
fn matching_py_delim(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the first `target` byte at bracket depth 0 outside string literals.
fn find_top_level_byte(text: &str, target: u8) -> Option<usize> {
    find_top_level_byte_from(text, 0, target)
}

fn find_top_level_byte_from(text: &str, from: usize, target: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == target && depth == 0 {
            return Some(i);
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split `text` on `separator` at bracket depth 0 outside string literals.
fn split_top_level_py(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == separator && depth == 0 {
            parts.push(&text[start..i]);
            start = i + 1;
        } else {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

/// Strip balanced outer parentheses around a type/validator expression.
fn strip_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') {
            return trimmed;
        }
        if matching_py_delim(trimmed, 0, b'(', b')') == Some(trimmed.len() - 1) {
            text = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn is_simple_py_identifier(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    is_ident_start(first) && bytes.iter().skip(1).all(|byte| is_ident_byte(*byte))
}

fn is_dotted_identifier(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .split('.')
        .all(|part| is_simple_py_identifier(part.trim()))
}

fn last_dotted_component(text: &str) -> &str {
    text.rsplit('.').next().unwrap_or(text).trim()
}

/// Parse a simple `callee(args)` expression, returning the dotted callee and
/// the raw argument text when the matching `)` closes the whole expression.
fn parse_python_call(expr: &str) -> Option<(&str, &str)> {
    let trimmed = expr.trim();
    let open = find_top_level_byte(trimmed, b'(')?;
    let close = matching_py_delim(trimmed, open, b'(', b')')?;
    if close != trimmed.len() - 1 {
        return None;
    }
    let callee = trimmed[..open].trim();
    if !is_dotted_identifier(callee) {
        return None;
    }
    Some((callee, &trimmed[open + 1..close]))
}

fn find_py_generic(text: &str) -> Option<(&str, &str)> {
    let open = find_top_level_byte(text, b'[')?;
    let close = matching_py_delim(text, open, b'[', b']')?;
    if close != text.len() - 1 {
        return None;
    }
    let base = text[..open].trim();
    if base.is_empty() {
        return None;
    }
    Some((base, text[open + 1..close].trim()))
}

fn is_none_type(text: &str) -> bool {
    matches!(last_dotted_component(text.trim()), "None" | "NoneType")
}

fn parse_union_parts(parts: &[&str]) -> ParsedAnnotation {
    let mut has_none = false;
    let mut chosen: Option<ParsedAnnotation> = None;
    let mut refs: Vec<String> = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if is_none_type(part) {
            has_none = true;
            continue;
        }
        let parsed = parse_annotation(part);
        for name in &parsed.ty.type_refs {
            if !refs.contains(name) {
                refs.push(name.clone());
            }
        }
        if chosen.is_none() {
            chosen = Some(parsed);
        }
    }
    let mut result =
        chosen.unwrap_or_else(|| ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Null)));
    if has_none {
        result.ty = result.ty.optional();
    }
    result.ty = result.ty.with_refs(refs);
    result
}

/// Parse a Python type annotation into internal schema metadata.
fn parse_annotation(text: &str) -> ParsedAnnotation {
    let trimmed = strip_outer_parens(text.trim());
    if trimmed.is_empty() {
        return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
    }
    // A string forward reference (`"ChildDict"`): parse the quoted expression.
    if let Some((literal, _)) = element_static_value(trimmed) {
        if literal.is_empty() {
            return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
        }
        return parse_annotation(&literal);
    }
    let pipe_parts = split_top_level_py(trimmed, b'|');
    if pipe_parts.len() > 1 {
        return parse_union_parts(&pipe_parts);
    }
    if let Some((base, args)) = find_py_generic(trimmed) {
        let last = last_dotted_component(base);
        let first_arg = || {
            split_top_level_py(args, b',')
                .into_iter()
                .next()
                .unwrap_or("")
                .trim()
        };
        match last {
            "Optional" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.ty = parsed.ty.optional();
                return parsed;
            }
            "Required" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.required_override = Some(true);
                return parsed;
            }
            "NotRequired" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.required_override = Some(false);
                return parsed;
            }
            "Union" => {
                let parts = split_top_level_py(args, b',');
                return parse_union_parts(&parts);
            }
            "Annotated" | "Final" => {
                return parse_annotation(first_arg());
            }
            "tuple" | "Tuple" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    let parsed = parse_annotation(arg).ty;
                    for name in &parsed.type_refs {
                        if !refs.contains(name) {
                            refs.push(name.clone());
                        }
                    }
                    if ty.items.is_empty() {
                        ty = ty.with_item(parsed);
                    }
                }
                ty = ty.with_refs(refs);
                return ParsedAnnotation::new(ty);
            }
            "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator" | "Collection"
            | "list" | "set" | "Set" | "FrozenSet" | "frozenset" | "deque" | "Deque"
            | "AbstractSet" | "Reversible" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let arg = first_arg();
                if !arg.is_empty() && arg != "..." {
                    ty = ty.with_item(parse_annotation(arg).ty);
                }
                return ParsedAnnotation::new(ty);
            }
            "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "OrderedDict"
            | "ChainMap" | "Counter" => {
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).ty.type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object).with_refs(refs));
            }
            "Any" => {
                return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
            }
            "ClassVar" | "InitVar" => {
                return parse_annotation(first_arg());
            }
            _ => {
                let mut refs: Vec<String> = vec![last.to_owned()];
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).ty.type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return ParsedAnnotation::new(
                    PyTypeInfo::new(SchemaType::Object)
                        .named(last.to_owned())
                        .with_refs(refs),
                );
            }
        }
    }
    let last = last_dotted_component(trimmed);
    let ty = match last {
        "bool" => PyTypeInfo::new(SchemaType::Boolean),
        "int" => PyTypeInfo::new(SchemaType::Integer),
        "float" => PyTypeInfo::new(SchemaType::Number),
        "str" => PyTypeInfo::new(SchemaType::String),
        "None" | "NoneType" => PyTypeInfo::new(SchemaType::Null),
        "Any" => PyTypeInfo::new(SchemaType::Object),
        "list" | "List" => PyTypeInfo::new(SchemaType::Array),
        "dict" | "Dict" | "object" => PyTypeInfo::new(SchemaType::Object),
        _ => PyTypeInfo::new(SchemaType::Object).named(last.to_owned()),
    };
    ParsedAnnotation::new(ty)
}

fn annotation_wrapper_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let head = trimmed.split('[').next()?.trim();
    Some(last_dotted_component(head))
}

fn find_top_level_assign(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == b'=' && depth == 0 {
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let next = bytes.get(i + 1).copied().unwrap_or(0);
            if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                return Some(i);
            }
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Position of the first `:` at bracket depth 0 at or after `(start_line,
/// start_col)`, returning both line and column.
fn find_statement_colon_pos(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

fn masked_joined_offset(
    masked: &[MaskedLine],
    base_line: usize,
    line_idx: usize,
    col: usize,
) -> usize {
    let mut offset = 0usize;
    for line in masked.iter().take(line_idx).skip(base_line) {
        offset += line.text.len() + 1;
    }
    offset + col
}

fn line_for_joined_offset(base_line: usize, joined: &str, offset: usize) -> usize {
    base_line + joined[..offset.min(joined.len())].matches('\n').count()
}

fn logical_statement_end(masked: &[MaskedLine], start: usize) -> usize {
    let mut depth = 0usize;
    for (idx, line) in masked.iter().enumerate().skip(start) {
        for &byte in line.text.as_bytes() {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let continued = line.text.trim_end().ends_with('\\');
        if depth == 0 && !continued {
            return idx;
        }
    }
    masked.len().saturating_sub(1)
}

fn base_last_component(part: &str) -> String {
    let head = part.split('[').next().unwrap_or(part).trim();
    last_dotted_component(head).to_owned()
}

fn parse_schema_class_header(masked: &[MaskedLine], line_idx: usize) -> Option<SchemaClassHeader> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    let rest = keyword_rest(trimmed, "class")?;
    let leading = text.len() - trimmed.len();
    let class_end = trimmed.len() - rest.len();
    let ws = rest.len() - rest.trim_start().len();
    let name_start = class_end + ws;
    let name = leading_ident(&trimmed[name_start..]);
    if name.is_empty() {
        return None;
    }
    let name_start_col = leading + name_start;
    let name_end_col = name_start_col + name.len();
    let (header_end, colon_col) = find_statement_colon_pos(masked, line_idx, name_end_col)?;
    let joined_masked = masked[line_idx..=header_end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start_off = masked_joined_offset(masked, line_idx, line_idx, name_end_col);
    let end_off = masked_joined_offset(masked, line_idx, header_end, colon_col);
    let region = &joined_masked[start_off.min(end_off)..end_off];
    let mut bases = Vec::new();
    let mut total = true;
    if let Some(open_rel) = find_top_level_byte(region, b'(')
        && let Some(close_rel) = matching_py_delim(region, open_rel, b'(', b')')
    {
        let args = &region[open_rel + 1..close_rel];
        for part in split_top_level_py(args, b',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some(eq) = find_top_level_byte(part, b'=') {
                let key = part[..eq].trim();
                let value = part[eq + 1..].trim();
                if key == "total" {
                    total = !value.eq_ignore_ascii_case("false");
                }
            } else {
                let base = base_last_component(part);
                if !base.is_empty() {
                    bases.push(base);
                }
            }
        }
    }
    let direct_typed_dict = bases.iter().any(|base| base == "TypedDict");
    Some(SchemaClassHeader {
        name: name.to_owned(),
        header_end,
        bases,
        direct_typed_dict,
        total,
    })
}

fn dataclass_default_counts(default_text: &str) -> bool {
    let trimmed = default_text.trim();
    if let Some((callee, args)) = parse_python_call(trimmed)
        && last_dotted_component(callee) == "field"
    {
        return split_top_level_py(args, b',').iter().any(|arg| {
            let arg = arg.trim();
            find_top_level_byte(arg, b'=').is_some_and(|eq| {
                let key = arg[..eq].trim();
                key == "default" || key == "default_factory"
            })
        });
    }
    true
}

fn parse_schema_fields(
    lines: &[String],
    masked: &[MaskedLine],
    rel: &str,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
) -> Vec<RawSchemaField> {
    let mut fields = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
        {
            line_idx += 1;
            continue;
        }
        let leading = text.len() - trimmed.len();
        let name = leading_ident(trimmed);
        if name.is_empty() {
            line_idx += 1;
            continue;
        }
        let end = logical_statement_end(masked, line_idx).min(body_end.saturating_sub(1));
        let joined_masked = masked[line_idx..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let name_end = leading + name.len();
        let Some(colon) = find_top_level_byte_from(&joined_masked, name_end, b':') else {
            line_idx = end + 1;
            continue;
        };
        if !joined_masked[name_end..colon].trim().is_empty() {
            line_idx = end + 1;
            continue;
        }
        let joined_orig = lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let eq = find_top_level_assign(&joined_masked, colon + 1);
        let ann_end = eq.unwrap_or(joined_masked.len());
        let annotation = clean_orig[colon + 1..ann_end].trim();
        if annotation.is_empty() {
            line_idx = end + 1;
            continue;
        }
        if matches!(
            annotation_wrapper_name(annotation),
            Some("ClassVar" | "InitVar")
        ) {
            line_idx = end + 1;
            continue;
        }
        let has_default = eq.is_some_and(|eq| {
            let default_text = clean_orig[eq + 1..].trim();
            dataclass_default_counts(default_text)
        });
        let parsed = parse_annotation(annotation);
        let citation = clamped_citation(lines, rel, line_idx, end, line_idx);
        fields.push(RawSchemaField {
            name: name.to_owned(),
            ty: parsed.ty,
            required_override: parsed.required_override,
            has_default,
            citation,
        });
        line_idx = end + 1;
    }
    fields
}

fn decorator_is_dataclass(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return false;
    };
    let rest = rest.trim_start();
    let end = rest
        .find(|ch: char| {
            !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch.is_whitespace())
        })
        .unwrap_or(rest.len());
    let path = rest[..end].trim();
    last_dotted_component(path) == "dataclass"
}

fn scan_schema_classes(lines: &[String], masked: &[MaskedLine], rel: &str) -> Vec<SchemaClassDecl> {
    let mut out = Vec::new();
    let mut pending_decorator_line: Option<usize> = None;
    let mut pending_is_dataclass = false;
    let mut line_idx = 0usize;
    while line_idx < masked.len() {
        if !masked[line_idx].statement {
            line_idx += 1;
            continue;
        }
        let trimmed = masked[line_idx].text.trim_start();
        if trimmed.starts_with('@') {
            let end = logical_statement_end(masked, line_idx);
            if pending_decorator_line.is_none() {
                pending_decorator_line = Some(line_idx);
            }
            if decorator_is_dataclass(&masked[line_idx].text) {
                pending_is_dataclass = true;
            }
            line_idx = end + 1;
            continue;
        }
        if keyword_rest(trimmed, "class").is_some() {
            let Some(header) = parse_schema_class_header(masked, line_idx) else {
                pending_decorator_line = None;
                pending_is_dataclass = false;
                line_idx += 1;
                continue;
            };
            let class_indent = masked[line_idx].indent;
            let body_start = header.header_end + 1;
            let body_end = masked[body_start..]
                .iter()
                .position(|line| line.statement && line.indent <= class_indent)
                .map_or(masked.len(), |offset| body_start + offset);
            let body_indent = masked[body_start..body_end]
                .iter()
                .find(|line| line.statement && line.indent > class_indent)
                .map(|line| line.indent);
            let fields = body_indent.map_or_else(Vec::new, |body_indent| {
                parse_schema_fields(lines, masked, rel, body_start, body_end, body_indent)
            });
            let citation = clamped_citation(
                lines,
                rel,
                pending_decorator_line.unwrap_or(line_idx),
                header.header_end,
                line_idx,
            );
            out.push(SchemaClassDecl {
                name: header.name,
                header_line: line_idx,
                decorator_line: pending_decorator_line,
                citation,
                bases: header.bases,
                direct_typed_dict: header.direct_typed_dict,
                is_dataclass: pending_is_dataclass,
                total: header.total,
                fields,
            });
            pending_decorator_line = None;
            pending_is_dataclass = false;
            line_idx = header.header_end + 1;
            continue;
        }
        pending_decorator_line = None;
        pending_is_dataclass = false;
        line_idx += 1;
    }
    out
}

fn collect_function_ranges(masked: &[MaskedLine]) -> Vec<FunctionRange> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        let leading = text.len() - trimmed.len();
        let (def_rel, rest_after_def) = if let Some(async_rest) = keyword_rest(trimmed, "async") {
            let async_ws = async_rest.len() - async_rest.trim_start().len();
            let async_end = trimmed.len() - async_rest.len();
            let candidate = &trimmed[async_end + async_ws..];
            let Some(def_rest) = keyword_rest(candidate, "def") else {
                continue;
            };
            (async_end + async_ws, def_rest)
        } else if let Some(def_rest) = keyword_rest(trimmed, "def") {
            (0, def_rest)
        } else {
            continue;
        };
        let ws = rest_after_def.len() - rest_after_def.trim_start().len();
        let name_start = def_rel + "def".len() + ws;
        let name = leading_ident(&trimmed[name_start..]);
        if name.is_empty() {
            continue;
        }
        let name_end_col = leading + name_start + name.len();
        let Some((sig_end, _)) = find_statement_colon_pos(masked, line_idx, name_end_col) else {
            continue;
        };
        let def_indent = line.indent;
        let body_start = sig_end;
        let body_end = masked[sig_end + 1..]
            .iter()
            .position(|line| line.statement && line.indent <= def_indent)
            .map_or(masked.len(), |offset| sig_end + 1 + offset);
        out.push(FunctionRange {
            name: name.to_owned(),
            def_line: line_idx,
            body_start,
            body_end,
        });
    }
    out
}

struct VolKey {
    name: String,
    required: bool,
    name_offset: usize,
}

fn parse_vol_key(key_text: &str) -> Option<VolKey> {
    let trimmed = key_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((value, first)) = element_static_value(trimmed)
        && !value.is_empty()
    {
        return Some(VolKey {
            name: value,
            required: true,
            name_offset: first,
        });
    }
    let (callee, args) = parse_python_call(trimmed)?;
    let required = match last_dotted_component(callee) {
        "Required" => true,
        "Optional" => false,
        _ => return None,
    };
    let first_arg = split_top_level_py(args, b',')
        .into_iter()
        .next()
        .unwrap_or("")
        .trim();
    let (value, _) = element_static_value(first_arg)?;
    if value.is_empty() {
        return None;
    }
    let name_offset = scan_py_literals(trimmed)
        .first()
        .map_or(0, |literal| literal.start);
    Some(VolKey {
        name: value,
        required,
        name_offset,
    })
}

fn vol_name_type(name: &str) -> Option<PyTypeInfo> {
    let schema_type = match name {
        "str" | "string" | "string_with_no_html" | "slug" | "url" | "email" | "entity_id" => {
            SchemaType::String
        }
        "entity_ids" => {
            return Some(
                PyTypeInfo::new(SchemaType::Array).with_item(PyTypeInfo::new(SchemaType::String)),
            );
        }
        "int" | "positive_int" | "negative_int" | "port" | "small_positive_int" | "byte"
        | "small_int" => SchemaType::Integer,
        "float" | "positive_float" | "negative_float" | "small_float" => SchemaType::Number,
        "bool" | "boolean" => SchemaType::Boolean,
        "list" | "List" | "ensure_list" => SchemaType::Array,
        "dict" | "Dict" | "ensure_dict" => SchemaType::Object,
        "Any" => SchemaType::Object,
        "None" | "NoneType" => SchemaType::Null,
        _ => return None,
    };
    Some(PyTypeInfo::new(schema_type))
}

fn parse_vol_type_expression(expr: &str) -> Option<PyTypeInfo> {
    let trimmed = strip_outer_parens(expr.trim());
    if trimmed.is_empty() {
        return None;
    }
    let last = last_dotted_component(trimmed);
    if let Some(ty) = vol_name_type(last) {
        return Some(ty);
    }
    if trimmed.contains('[') || trimmed.contains('|') || trimmed.contains('(') {
        let parsed = parse_annotation(trimmed);
        return Some(parsed.ty);
    }
    None
}

fn infer_vol_in_type(args: &str) -> PyTypeInfo {
    let trimmed = args.trim();
    let candidate = trimmed
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '[' | '{' | '('))
        .trim_start();
    if candidate.starts_with('"') || candidate.starts_with('\'') {
        PyTypeInfo::new(SchemaType::String)
    } else if candidate.starts_with("True") || candidate.starts_with("False") {
        PyTypeInfo::new(SchemaType::Boolean)
    } else if candidate
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit() || ch == '-' || ch == '+')
    {
        if candidate.contains('.') {
            PyTypeInfo::new(SchemaType::Number)
        } else {
            PyTypeInfo::new(SchemaType::Integer)
        }
    } else {
        PyTypeInfo::new(SchemaType::String)
    }
}

fn parse_vol_validator_opt(expr: &str) -> Option<PyTypeInfo> {
    let trimmed = strip_outer_parens(expr.trim());
    if trimmed.is_empty() {
        return None;
    }
    if let Some((callee, args)) = parse_python_call(trimmed) {
        let last = last_dotted_component(callee);
        return match last {
            "Required" | "Optional" => {
                let first = split_top_level_py(args, b',')
                    .into_iter()
                    .next()
                    .unwrap_or("")
                    .trim();
                parse_vol_validator_opt(first)
            }
            "All" | "Any" => {
                for part in split_top_level_py(args, b',') {
                    if let Some(ty) = parse_vol_validator_opt(part) {
                        return Some(ty);
                    }
                }
                None
            }
            "Coerce" => {
                let first = split_top_level_py(args, b',')
                    .into_iter()
                    .next()
                    .unwrap_or("")
                    .trim();
                parse_vol_validator_opt(first).or_else(|| parse_vol_type_expression(first))
            }
            "In" => Some(infer_vol_in_type(args)),
            "Schema" => Some(PyTypeInfo::new(SchemaType::Object)),
            "Url" | "Email" | "Fqdn" | "Hostname" | "IpAddress" | "IPv4Address" | "IPv6Address"
            | "Match" | "Lower" | "Upper" => Some(PyTypeInfo::new(SchemaType::String)),
            "Range" | "Clamp" => Some(PyTypeInfo::new(SchemaType::Number)),
            _ => vol_name_type(last),
        };
    }
    if trimmed.starts_with('[')
        && let Some(close) = matching_py_delim(trimmed, 0, b'[', b']')
        && close == trimmed.len() - 1
    {
        let inner = &trimmed[1..close];
        let first = split_top_level_py(inner, b',')
            .into_iter()
            .next()
            .unwrap_or("")
            .trim();
        let mut ty = PyTypeInfo::new(SchemaType::Array);
        if !first.is_empty()
            && let Some(item) =
                parse_vol_validator_opt(first).or_else(|| parse_vol_type_expression(first))
        {
            ty = ty.with_item(item);
        }
        return Some(ty);
    }
    parse_vol_type_expression(trimmed)
}

fn parse_vol_validator(expr: &str) -> PyTypeInfo {
    parse_vol_validator_opt(expr).unwrap_or_else(|| PyTypeInfo::new(SchemaType::Object))
}

fn find_vol_schema_call(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let end = scan_ident_end(text, i);
        let ident = &text[i..end];
        if ident == "vol" || ident == "voluptuous" || ident == "probatio" {
            let mut j = skip_ws(text, end);
            if bytes.get(j) == Some(&b'.') {
                j += 1;
                j = skip_ws(text, j);
                if j < bytes.len() && is_ident_start(bytes[j]) {
                    let schema_end = scan_ident_end(text, j);
                    if &text[j..schema_end] == "Schema" {
                        let open = skip_ws(text, schema_end);
                        if bytes.get(open) == Some(&b'(') {
                            return Some((i, open));
                        }
                    }
                    i = schema_end;
                    continue;
                }
            }
        }
        i = end;
    }
    None
}

fn next_non_ws_pos(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> Option<(usize, usize)> {
    let mut line_idx = start_line;
    let mut col = start_col;
    while line_idx <= end_line {
        let text = &masked[line_idx].text;
        let limit = if line_idx == end_line {
            end_col
        } else {
            text.len()
        };
        while col < limit && text.as_bytes()[col].is_ascii_whitespace() {
            col += 1;
        }
        if col < limit {
            return Some((line_idx, col));
        }
        line_idx += 1;
        col = 0;
    }
    None
}

fn enclosing_function(functions: &[FunctionRange], line_idx: usize) -> Option<&FunctionRange> {
    functions
        .iter()
        .filter(|range| line_idx >= range.body_start && line_idx < range.body_end)
        .max_by_key(|range| range.body_start)
}

fn push_unique_property(properties: &mut Vec<PyPropertyInfo>, property: PyPropertyInfo) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

fn replace_or_push_property(properties: &mut Vec<PyPropertyInfo>, property: PyPropertyInfo) {
    if let Some(existing) = properties
        .iter_mut()
        .find(|existing| existing.name == property.name)
    {
        *existing = property;
    } else {
        properties.push(property);
    }
}

fn find_schema_dict_brace(
    file: &ParsedFile,
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> Option<((usize, usize), (usize, usize))> {
    let mut bounds = (start_line, start_col, end_line, end_col);
    for _ in 0..8 {
        let (line, col) = next_non_ws_pos(&file.masked, bounds.0, bounds.1, bounds.2, bounds.3)?;
        let text = &file.masked[line].text;
        let byte = *text.as_bytes().get(col)?;
        if byte == b'{' {
            let close = find_matching_bracket(&file.masked, line, col, b'{', b'}')?;
            return Some(((line, col), close));
        }
        if !is_ident_start(byte) {
            return None;
        }
        let mut p = scan_ident_end(text, col);
        let mut last = &text[col..p];
        loop {
            let dot = skip_ws(text, p);
            if text.as_bytes().get(dot) != Some(&b'.') {
                break;
            }
            let next = skip_ws(text, dot + 1);
            if !text
                .as_bytes()
                .get(next)
                .is_some_and(|byte| is_ident_start(*byte))
            {
                break;
            }
            let end = scan_ident_end(text, next);
            last = &text[next..end];
            p = end;
        }
        if !matches!(last, "All" | "Any" | "Schema") {
            return None;
        }
        let open = skip_ws(text, p);
        if text.as_bytes().get(open) != Some(&b'(') {
            return None;
        }
        let close = find_matching_bracket(&file.masked, line, open, b'(', b')')?;
        bounds = (line, open + 1, close.0, close.1);
    }
    None
}

fn parse_vol_schema_call(
    file: &ParsedFile,
    call_line: usize,
    call_col: usize,
    open_col: usize,
    close_line: usize,
    close_col: usize,
    functions: &[FunctionRange],
) -> Option<PySchemaDraft> {
    let line_text = &file.masked[call_line].text;
    let prefix = &line_text[..call_col.min(line_text.len())];
    let assignment = find_assignment_eq(prefix, 0).and_then(|eq| {
        let left = prefix[..eq].trim();
        let left = match find_top_level_byte(left, b':') {
            Some(colon) => left[..colon].trim(),
            None => left,
        };
        let name = last_dotted_component(left);
        is_simple_py_identifier(name).then(|| name.to_owned())
    });
    let (name, name_line) = if let Some(name) = assignment {
        (name, call_line)
    } else {
        let function = enclosing_function(functions, call_line)?;
        (function.name.clone(), function.def_line)
    };

    let mut properties = Vec::new();
    if let Some(((brace_line, brace_col), (dict_close_line, dict_close_col))) =
        find_schema_dict_brace(file, call_line, open_col + 1, close_line, close_col)
    {
        let joined_orig = file.lines[call_line..=close_line].join("\n");
        let joined_masked = file.masked[call_line..=close_line]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let brace_open_off = masked_joined_offset(&file.masked, call_line, brace_line, brace_col);
        let brace_close_off =
            masked_joined_offset(&file.masked, call_line, dict_close_line, dict_close_col);

        for (start, end) in
            split_top_level_elements(&joined_masked, brace_open_off + 1, brace_close_off)
        {
            let entry_orig = &clean_orig[start..end];
            if entry_orig.trim().is_empty() {
                continue;
            }
            let entry_masked = &joined_masked[start..end];
            let Some(colon) = find_top_level_byte(entry_masked, b':') else {
                continue;
            };
            let key_slice = &entry_orig[..colon];
            let key_text = key_slice.trim();
            let value_text = entry_orig[colon + 1..].trim();
            let Some(key) = parse_vol_key(key_text) else {
                continue;
            };
            let ty = parse_vol_validator(value_text);
            let entry_trim_start = entry_orig.len() - entry_orig.trim_start().len();
            let entry_trim_end = entry_orig.trim_end().len();
            let key_trim_start = key_slice.len() - key_slice.trim_start().len();
            let start_line =
                line_for_joined_offset(call_line, &joined_orig, start + entry_trim_start);
            let end_line = line_for_joined_offset(
                call_line,
                &joined_orig,
                start + entry_trim_end.saturating_sub(1).max(entry_trim_start),
            );
            let anchor_line = line_for_joined_offset(
                call_line,
                &joined_orig,
                start + key_trim_start + key.name_offset,
            );
            let citation =
                clamped_citation(&file.lines, &file.rel, start_line, end_line, anchor_line);
            push_unique_property(
                &mut properties,
                PyPropertyInfo {
                    name: key.name,
                    schema_type: ty.schema_type,
                    required: key.required,
                    optional: ty.optional,
                    citation,
                    item_type: ty.first_item().map(|item| item.schema_type),
                    type_name: ty.type_name,
                    type_refs: ty.type_refs,
                },
            );
        }
    }

    let citation = clamped_citation(&file.lines, &file.rel, name_line, close_line, name_line);
    Some(PySchemaDraft {
        name,
        origin: SchemaOrigin::Voluptuous,
        source_line: call_line,
        citation,
        properties,
    })
}

fn scan_vol_schemas(file: &ParsedFile) -> Vec<PySchemaDraft> {
    let functions = collect_function_ranges(&file.masked);
    let mut out = Vec::new();
    let mut line_idx = 0usize;
    while line_idx < file.masked.len() {
        let mut search_col = 0usize;
        let mut jump_line = None;
        while let Some((call_col, open_col)) =
            find_vol_schema_call(&file.masked[line_idx].text, search_col)
        {
            let Some((close_line, close_col)) =
                find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')
            else {
                search_col = open_col + 1;
                continue;
            };
            if let Some(draft) = parse_vol_schema_call(
                file, line_idx, call_col, open_col, close_line, close_col, &functions,
            ) {
                out.push(draft);
            }
            if close_line > line_idx {
                jump_line = Some(close_line);
                break;
            }
            search_col = close_col + 1;
        }
        line_idx = jump_line.unwrap_or(line_idx + 1);
    }
    out
}

fn schema_class_index(files: &[Vec<SchemaClassDecl>]) -> SchemaClassIndex {
    let mut index: SchemaClassIndex = HashMap::new();
    for (file_idx, classes) in files.iter().enumerate() {
        for (class_idx, class) in classes.iter().enumerate() {
            index
                .entry(class.name.clone())
                .or_default()
                .push(SchemaClassId {
                    file: file_idx,
                    class: class_idx,
                });
        }
    }
    index
}

fn lookup_schema_class(
    index: &SchemaClassIndex,
    from_file: usize,
    name: &str,
) -> Option<SchemaClassId> {
    let candidates = index.get(name)?;
    candidates
        .iter()
        .find(|id| id.file == from_file)
        .copied()
        .or_else(|| candidates.first().copied())
}

fn resolve_schema_origin(
    id: SchemaClassId,
    files: &[Vec<SchemaClassDecl>],
    index: &SchemaClassIndex,
    memo: &mut [Vec<Option<Option<SchemaOrigin>>>],
    visiting: &mut HashSet<SchemaClassId>,
) -> Option<SchemaOrigin> {
    if let Some(cached) = memo[id.file][id.class] {
        return cached;
    }
    if !visiting.insert(id) {
        return None;
    }
    let decl = &files[id.file][id.class];
    let origin = if decl.is_dataclass {
        Some(SchemaOrigin::Dataclass)
    } else if decl.direct_typed_dict {
        Some(SchemaOrigin::TypedDict)
    } else {
        let mut found = None;
        for base in &decl.bases {
            if let Some(base_id) = lookup_schema_class(index, id.file, base)
                && resolve_schema_origin(base_id, files, index, memo, visiting)
                    == Some(SchemaOrigin::TypedDict)
            {
                found = Some(SchemaOrigin::TypedDict);
                break;
            }
        }
        found
    };
    visiting.remove(&id);
    memo[id.file][id.class] = Some(origin);
    origin
}

fn collect_schema_properties(
    id: SchemaClassId,
    files: &[Vec<SchemaClassDecl>],
    index: &SchemaClassIndex,
    origins: &[Vec<Option<SchemaOrigin>>],
    memo: &mut [Vec<Option<Vec<PyPropertyInfo>>>],
    visiting: &mut HashSet<SchemaClassId>,
) -> Vec<PyPropertyInfo> {
    if let Some(cached) = &memo[id.file][id.class] {
        return cached.clone();
    }
    if !visiting.insert(id) {
        return Vec::new();
    }
    let decl = &files[id.file][id.class];
    let origin = origins[id.file][id.class];
    let mut properties = Vec::new();
    for base in &decl.bases {
        let Some(base_id) = lookup_schema_class(index, id.file, base) else {
            continue;
        };
        if origins[base_id.file][base_id.class] != origin {
            continue;
        }
        for property in collect_schema_properties(base_id, files, index, origins, memo, visiting) {
            push_unique_property(&mut properties, property);
        }
    }
    for field in &decl.fields {
        let required = match origin {
            Some(SchemaOrigin::TypedDict) => field.required_override.unwrap_or(decl.total),
            Some(SchemaOrigin::Dataclass) => !field.has_default,
            Some(SchemaOrigin::Voluptuous) | None => field.required_override.unwrap_or(true),
        };
        replace_or_push_property(&mut properties, PyPropertyInfo::from_field(field, required));
    }
    visiting.remove(&id);
    memo[id.file][id.class] = Some(properties.clone());
    properties
}

fn collect_schema_drafts(files: &[ParsedFile]) -> Vec<PySchemaDraft> {
    let class_decls: Vec<Vec<SchemaClassDecl>> = files
        .iter()
        .map(|file| scan_schema_classes(&file.lines, &file.masked, &file.rel))
        .collect();
    let index = schema_class_index(&class_decls);
    let mut origin_memo: Vec<Vec<Option<Option<SchemaOrigin>>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    let mut origins: Vec<Vec<Option<SchemaOrigin>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    for (file_idx, _) in class_decls.iter().enumerate() {
        for (class_idx, origin_slot) in origins[file_idx].iter_mut().enumerate() {
            let id = SchemaClassId {
                file: file_idx,
                class: class_idx,
            };
            let origin = resolve_schema_origin(
                id,
                &class_decls,
                &index,
                &mut origin_memo,
                &mut HashSet::new(),
            );
            *origin_slot = origin;
        }
    }
    let mut property_memo: Vec<Vec<Option<Vec<PyPropertyInfo>>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    let mut seen_names = HashSet::new();
    let mut drafts_out = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        let mut drafts: Vec<PySchemaDraft> = Vec::new();
        for (class_idx, decl) in class_decls[file_idx].iter().enumerate() {
            let Some(origin) = origins[file_idx][class_idx] else {
                continue;
            };
            let id = SchemaClassId {
                file: file_idx,
                class: class_idx,
            };
            let properties = collect_schema_properties(
                id,
                &class_decls,
                &index,
                &origins,
                &mut property_memo,
                &mut HashSet::new(),
            );
            drafts.push(PySchemaDraft {
                name: decl.name.clone(),
                origin,
                source_line: decl.header_line,
                citation: decl.citation.clone(),
                properties,
            });
        }
        drafts.extend(scan_vol_schemas(file));
        drafts.sort_by_key(|draft| draft.source_line);
        for draft in drafts {
            if seen_names.insert(draft.name.clone()) {
                drafts_out.push(draft);
            }
        }
    }
    drafts_out
}

fn discover_schemas(files: &[ParsedFile]) -> Vec<AdapterSchema> {
    let mut schemas: Vec<AdapterSchema> = collect_schema_drafts(files)
        .into_iter()
        .map(PySchemaDraft::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));
    schemas
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::*;
    use crate::core::discovery::DiscoverySource;
    use crate::core::evidence::ElementKind;
    use crate::core::fragment::SourceKind;
    use crate::io::citation_reader::{AnchorRules, AnchorTarget, CitationReader, ElementRequest};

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

    fn discover(repo: &Path, includes: &[GlobPattern]) -> AdapterDiscovery {
        PythonHaAdapter
            .discover(repo, includes)
            .expect("discover fixture")
    }

    fn find_route<'a>(
        discovery: &'a AdapterDiscovery,
        method: Method,
        path: &str,
    ) -> &'a AdapterRoute {
        discovery
            .routes
            .iter()
            .find(|route| route.method == method && route.path == path)
            .unwrap_or_else(|| {
                let found: Vec<String> = discovery
                    .routes
                    .iter()
                    .map(|route| format!("{} {}", route.method.as_str(), route.path))
                    .collect();
                panic!("missing route {} {path}; found {found:?}", method.as_str())
            })
    }

    fn find_exclusion<'a>(
        discovery: &'a AdapterDiscovery,
        method: Method,
        path: &str,
    ) -> &'a AdapterExclusion {
        discovery
            .exclusions
            .iter()
            .find(|exclusion| exclusion.method == method && exclusion.path == path)
            .unwrap_or_else(|| {
                let found: Vec<String> = discovery
                    .exclusions
                    .iter()
                    .map(|exclusion| {
                        format!(
                            "{} {} ({})",
                            exclusion.method.as_str(),
                            exclusion.path,
                            exclusion.reason
                        )
                    })
                    .collect();
                panic!(
                    "missing exclusion {} {path}; found {found:?}",
                    method.as_str()
                )
            })
    }

    fn assert_citation_matches(repo: &Path, citation: &Citation) {
        let content = fs::read_to_string(repo.join(&citation.file)).expect("read cited file");
        let lines: Vec<&str> = content
            .lines()
            .map(|line| line.trim_end_matches('\r'))
            .collect();
        let start = citation.start_line as usize;
        let end = citation.end_line as usize;
        assert!(start >= 1, "start_line must be 1-based: {citation:?}");
        assert!(end >= start, "end_line < start_line: {citation:?}");
        assert!(
            end - start <= MAX_SPAN_LINE_DIFF as usize,
            "span exceeds cap: {citation:?}"
        );
        assert!(end <= lines.len(), "span beyond file: {citation:?}");
        let expected = lines[start - 1..end].join("\n");
        assert_eq!(
            citation.snippet, expected,
            "snippet must match source lines exactly: {citation:?}"
        );
    }

    fn assert_operation_citation_passes_gate(repo: &Path, route: &AdapterRoute) {
        let reader = CitationReader::new(repo).expect("citation reader");
        let rules = AnchorRules::empty();
        let citation = crate::io::citation_reader::Citation {
            file: route.operation_citation.file.clone(),
            start_line: route.operation_citation.start_line,
            end_line: route.operation_citation.end_line,
            snippet: route.operation_citation.snippet.clone(),
        };
        let request = ElementRequest::new(
            route.task_id(),
            ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            citation,
            AnchorTarget::operation(route.method.as_str(), &route.path),
        );
        let result = reader.verify_element_citation(&request, &rules);
        assert!(
            result.is_kept(),
            "operation citation must pass gate for {} {}: {result:?}",
            route.method.as_str(),
            route.path
        );
    }

    fn assert_all_citations(repo: &Path, discovery: &AdapterDiscovery) {
        for route in &discovery.routes {
            assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
            assert_citation_matches(repo, &route.operation_citation);
            assert_citation_matches(repo, &route.handler_citation);
            assert_operation_citation_passes_gate(repo, route);
        }
    }

    const API_VIEW: &str = r#"from aiohttp import web

from homeassistant.components.http import HomeAssistantView


class ApiStatusView(HomeAssistantView):
    url = "/api/"
    name = "api:status"

    async def get(self, request):
        return self.json({"message": "ok"})

    async def post(self, request):
        return self.json({"message": "posted"})
"#;

    #[test]
    fn detect_finds_home_assistant_markers() {
        let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
        assert!(!PythonHaAdapter.detect(&empty));

        let (_dir, components) = write_repo(&[(
            "homeassistant/components/api/__init__.py",
            "class FooView: pass\n",
        )]);
        assert!(PythonHaAdapter.detect(&components));

        let (_dir, imports) = write_repo(&[(
            "custom/view.py",
            "from homeassistant.core import HomeAssistant\nimport aiohttp\n",
        )]);
        assert!(PythonHaAdapter.detect(&imports));

        // Both imports are required for the Python heuristic.
        let (_dir, partial) = write_repo(&[(
            "custom/view.py",
            "from homeassistant.core import HomeAssistant\n",
        )]);
        assert!(!PythonHaAdapter.detect(&partial));

        let (_dir, pyproject) = write_repo(&[(
            "pyproject.toml",
            "[project]\ndependencies = [\"homeassistant==2024.1\"]\n",
        )]);
        assert!(PythonHaAdapter.detect(&pyproject));

        // Non-repository paths never detect.
        assert!(!PythonHaAdapter.detect(Path::new("/nonexistent/nasca-ha")));
    }

    #[test]
    fn discovers_basic_api_view_with_get_and_post() {
        let (_dir, repo) = write_repo(&[("homeassistant/components/api/__init__.py", API_VIEW)]);
        let discovery = discover(&repo, &[]);

        assert!(discovery.schemas.is_empty(), "schemas are T3.9");
        assert!(
            discovery.exclusions.is_empty(),
            "{:?}",
            discovery.exclusions
        );
        assert_eq!(discovery.routes.len(), 2);

        let get = find_route(&discovery, Method::Get, "/api/");
        assert_eq!(get.transport, Transport::Http);
        assert_eq!(get.discovery_source, DiscoverySource::AdapterStatic);
        assert!(get.handler_citation.snippet.contains("async def get("));

        let post = find_route(&discovery, Method::Post, "/api/");
        assert!(post.handler_citation.snippet.contains("async def post("));

        assert_all_citations(&repo, &discovery);
        // The operation citation carries both the URL and the handler.
        assert!(get.operation_citation.snippet.contains("url = \"/api/\""));
        assert!(get.operation_citation.snippet.contains("async def get("));
    }

    #[test]
    fn requires_auth_defaults_true_and_honors_explicit_false() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class DefaultAuthView(HomeAssistantView):
    url = "/api/default-auth"

    async def get(self, request):
        return self.json({})


class PublicAuthView(HomeAssistantView):
    url = "/api/public"
    name = "api:public"
    requires_auth = False

    async def get(self, request):
        return self.json({})
"#;
        let parsed = parse_file("views.py", source);
        assert_eq!(parsed.classes.len(), 2);
        assert_eq!(parsed.classes[0].requires_auth, None, "undeclared default");
        assert_eq!(
            parsed.classes[1].requires_auth,
            Some(false),
            "explicit False honored"
        );
        assert_eq!(parsed.classes[1].name_attr.as_deref(), Some("api:public"));
        let resolved = resolve_views(std::slice::from_ref(&parsed));
        assert!(resolved[0][0].requires_auth, "default resolves to True");
        assert!(!resolved[0][1].requires_auth, "explicit False resolves");
        assert_eq!(resolved[0][0].name_attr, None);
        assert_eq!(resolved[0][1].name_attr.as_deref(), Some("api:public"));
    }

    #[test]
    fn dynamic_sentinel_does_not_canonicalize_to_placeholder() {
        assert_eq!(DYNAMIC_PATH, "/<dynamic-url>");
        assert_eq!(
            crate::adapters::canonical_route_path(DYNAMIC_PATH),
            "/<dynamic-url>"
        );
        assert_ne!(
            crate::adapters::canonical_route_path(DYNAMIC_PATH),
            crate::adapters::canonical_route_path("/{id}")
        );
    }

    #[test]
    fn discovery_surfaces_security_hint_and_view_name() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class DefaultAuthView(HomeAssistantView):
    url = "/api/default-auth"

    async def get(self, request):
        return self.json({})


class PublicAuthView(HomeAssistantView):
    url = "/api/public"
    name = "api:public"
    requires_auth = False

    async def get(self, request):
        return self.json({})
"#;
        let (_dir, repo) = write_repo(&[("homeassistant/components/api/views.py", source)]);
        let discovery = discover(&repo, &[]);

        let default_auth = find_route(&discovery, Method::Get, "/api/default-auth");
        assert_eq!(
            default_auth.security,
            Some(SecurityHint {
                requires_auth: true
            })
        );
        assert_eq!(default_auth.view_name, None);

        let public = find_route(&discovery, Method::Get, "/api/public");
        assert_eq!(
            public.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(public.view_name.as_deref(), Some("api:public"));

        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn extra_urls_list_and_tuple_multiline_produce_routes() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class HistoryView(HomeAssistantView):
    url = "/api/history/period"
    extra_urls = [
        "/api/history/period/{timestamp}",
        "/api/history/period/{timestamp}/extra",
    ]

    async def get(self, request):
        return self.json([])


class ConfigView(HomeAssistantView):
    url = "/api/config"
    extra_urls = (
        "/api/config/core/check_config",
    )

    async def post(self, request):
        return self.json({})
"#;
        let (_dir, repo) = write_repo(&[("components/views.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/api/history/period"),
                (Method::Get, "/api/history/period/{timestamp}"),
                (Method::Get, "/api/history/period/{timestamp}/extra"),
                (Method::Post, "/api/config"),
                (Method::Post, "/api/config/core/check_config"),
            ]
        );
        assert_all_citations(&repo, &discovery);
        // Extra-URL routes anchor on the list entry and the handler.
        let extra = find_route(&discovery, Method::Get, "/api/history/period/{timestamp}");
        assert!(extra.operation_citation.snippet.contains("extra_urls"));
        assert!(extra.operation_citation.snippet.contains("async def get("));
    }

    #[test]
    fn websocket_views_and_handlers_classify_websocket() {
        let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.components.http.view import HomeAssistantWebSocketView


class WebsocketApiView(HomeAssistantView):
    url = "/api/websocket"

    async def get(self, request):
        return None


class SpecialSocketView(HomeAssistantWebSocketView):
    url = "/api/socket"

    async def get(self, request):
        return None


class HandlerSocketView(HomeAssistantView):
    url = "/api/socket-handler"

    async def websocket(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/websocket.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 2);
        for path in ["/api/websocket", "/api/socket"] {
            assert_eq!(
                find_route(&discovery, Method::Get, path).transport,
                Transport::Websocket,
                "{path}"
            );
        }
        assert_all_citations(&repo, &discovery);

        // A bare `websocket` handler maps to GET but the Python operation
        // anchor requires a `def get(` definition, so it fails closed.
        let exclusion = find_exclusion(&discovery, Method::Get, "/api/socket-handler");
        assert_eq!(exclusion.reason, REASON_OPERATION_ANCHOR);
    }

    #[test]
    fn camera_proxy_is_http_binary() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class CameraProxyView(HomeAssistantView):
    url = "/api/camera_proxy/{entity_id}"
    name = "api:camera:proxy"
    requires_auth = False

    async def get(self, request, entity_id):
        return web.Response(body=image, content_type="image/jpeg")
"#;
        let (_dir, repo) = write_repo(&[("components/camera/__init__.py", source)]);
        let discovery = discover(&repo, &[]);
        let route = find_route(&discovery, Method::Get, "/api/camera_proxy/{entity_id}");
        assert_eq!(route.transport, Transport::Http);
        assert!(is_camera_proxy(route.path.as_str()));
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn include_globs_scope_components() {
        let api = API_VIEW.replace("/api/", "/api/api/");
        let light = API_VIEW
            .replace("ApiStatusView", "LightView")
            .replace("/api/", "/api/light/");
        let (_dir, repo) = write_repo(&[
            ("homeassistant/components/api/__init__.py", &api),
            ("homeassistant/components/light/__init__.py", &light),
        ]);
        let includes = [GlobPattern::new(
            "homeassistant/components/{api,history}/**",
        )];
        let discovery = discover(&repo, &includes);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/api/", "/api/api/"]);

        let all = discover(&repo, &[]);
        assert_eq!(all.routes.len(), 4, "without includes both components scan");
    }

    #[test]
    fn skips_hidden_vendor_cache_and_target_directories() {
        let view = |url: &str| {
            format!(
                "from homeassistant.components.http import HomeAssistantView\n\n\nclass SomeView(HomeAssistantView):\n    url = \"{url}\"\n\n    async def get(self, request):\n        return None\n"
            )
        };
        let kept = view("/api/kept");
        let skipped = [
            ("homeassistant/components/api/__init__.py", kept),
            (".venv/lib/view.py", view("/api/venv")),
            (
                "homeassistant/components/api/.hidden/view.py",
                view("/api/hidden"),
            ),
            (
                "homeassistant/components/api/__pycache__/view.py",
                view("/api/cache"),
            ),
            (
                "homeassistant/components/api/node_modules/view.py",
                view("/api/node"),
            ),
            (
                "homeassistant/components/api/vendor/view.py",
                view("/api/vendor"),
            ),
            (
                "homeassistant/components/api/target/view.py",
                view("/api/target"),
            ),
        ];
        let files: Vec<(&str, &str)> = skipped
            .iter()
            .map(|(rel, content)| (*rel, content.as_str()))
            .collect();
        let (_dir, repo) = write_repo(&files);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/kept"]);
    }

    #[test]
    fn multiline_class_and_method_declarations() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class MultilineView(
    HomeAssistantView,
    AuthMixin,
):
    url = "/api/multiline"
    name = "api:multiline"

    async def get(
        self,
        request: web.Request,
    ) -> web.Response:
        return self.json({})
"#;
        let (_dir, repo) = write_repo(&[("components/multiline.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1);
        let route = find_route(&discovery, Method::Get, "/api/multiline");
        assert_eq!(route.transport, Transport::Http);
        assert_eq!(
            route.handler_citation.end_line - route.handler_citation.start_line,
            3,
            "handler cites the whole multiline signature"
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn span_cap_excludes_far_apart_path_and_method() {
        let mut source = String::from(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass FarView(HomeAssistantView):\n    url = \"/api/far\"\n",
        );
        for n in 0..20 {
            source.push_str(&format!("    # filler line {n}\n"));
        }
        source.push_str("\n    async def get(self, request):\n        return None\n");
        let (_dir, repo) = write_repo(&[("components/far.py", &source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/api/far");
        assert_eq!(exclusion.reason, REASON_OPERATION_SPAN_CAP);
    }

    #[test]
    fn handler_span_cap_excludes_long_signature() {
        let mut source = String::from(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass LongSigView(HomeAssistantView):\n    url = \"/api/long-sig\"\n\n    async def get(\n        self,\n",
        );
        for n in 0..20 {
            source.push_str(&format!("        param{n},\n"));
        }
        source.push_str("    ):\n        return None\n");
        let (_dir, repo) = write_repo(&[("components/long_sig.py", &source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/api/long-sig");
        assert_eq!(exclusion.reason, REASON_HANDLER_SPAN_CAP);
    }

    #[test]
    fn dynamic_missing_url_and_missing_methods_are_excluded() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class DynamicUrlView(HomeAssistantView):
    url = f"/api/dynamic/{entity_id}"

    async def get(self, request):
        return None


class NoUrlView(HomeAssistantView):
    async def get(self, request):
        return None


class NoMethodsView(HomeAssistantView):
    url = "/api/no-methods"
"#;
        let (_dir, repo) = write_repo(&[("components/edge.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);

        let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(dynamic.reason, REASON_DYNAMIC_URL);
        let missing_url = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
        assert_eq!(missing_url.reason, REASON_MISSING_URL);
        let missing_methods = find_exclusion(&discovery, Method::Get, "/api/no-methods");
        assert_eq!(missing_methods.reason, REASON_MISSING_METHODS);
    }

    #[test]
    fn dedupes_canonical_routes() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class FirstView(HomeAssistantView):
    url = "/api/runs/{id}"
    extra_urls = ["/api/runs/{run_id}"]

    async def get(self, request):
        return None


class SecondView(HomeAssistantView):
    url = "/api/runs/:id"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/dupes.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        assert_eq!(discovery.routes[0].path, "/api/runs/{id}");
    }

    #[test]
    fn route_order_is_deterministic() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class SecondView(HomeAssistantView):
    url = "/api/z"
    extra_urls = ["/api/y"]

    async def post(self, request):
        return None

    async def get(self, request):
        return None


class FirstView(HomeAssistantView):
    url = "/api/a"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/order.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/api/z"),
                (Method::Get, "/api/y"),
                (Method::Post, "/api/z"),
                (Method::Post, "/api/y"),
                (Method::Get, "/api/a"),
            ]
        );

        // Re-running yields the identical order.
        let again = discover(&repo, &[]);
        assert_eq!(again.routes, discovery.routes);
    }

    #[test]
    fn indirect_same_file_subclass_is_detected_as_view() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class BaseComponentView(HomeAssistantView):
    pass


class ConcreteView(BaseComponentView):
    url = "/api/concrete"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/chain.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1);
        assert_eq!(discovery.routes[0].path, "/api/concrete");
    }

    #[test]
    fn masking_skips_docstrings_and_comments() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class RealView(HomeAssistantView):
    """Fake docstring.

    class FakeView(HomeAssistantView):
        url = "/api/fake"
        async def get(self, request):
            return None
    """

    # class CommentedView(HomeAssistantView):
    #     url = "/api/commented"
    url = "/api/real"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/masked.py", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/real"]);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn tab_indented_class_body_is_scanned() {
        let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass TabView(HomeAssistantView):\n\turl = \"/api/tabs\"\n\n\tasync def get(self, request):\n\t\treturn None\n";
        let (_dir, repo) = write_repo(&[("components/tabs.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        assert_eq!(discovery.routes[0].path, "/api/tabs");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn crlf_sources_produce_matching_citations() {
        let source = "from homeassistant.components.http import HomeAssistantView\r\n\r\n\r\nclass CrlfView(HomeAssistantView):\r\n    url = \"/api/crlf\"\r\n\r\n    async def get(self, request):\r\n        return None\r\n";
        let (_dir, repo) = write_repo(&[("components/crlf.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn raw_string_urls_are_static() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class RawView(HomeAssistantView):
    url = r"/api/raw/{id}"
    extra_urls = [r"/api/raw-extra"]

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/raw.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/api/raw/{id}"),
                (Method::Get, "/api/raw-extra"),
            ]
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn all_http_methods_are_discovered() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class MethodsView(HomeAssistantView):
    url = "/api/methods"

    async def get(self, request): return None
    async def post(self, request): return None
    async def put(self, request): return None
    async def patch(self, request): return None
    async def delete(self, request): return None
    async def head(self, request): return None
    async def options(self, request): return None
"#;
        let (_dir, repo) = write_repo(&[("components/methods.py", source)]);
        let discovery = discover(&repo, &[]);
        let methods: Vec<Method> = discovery.routes.iter().map(|route| route.method).collect();
        assert_eq!(
            methods,
            [
                Method::Get,
                Method::Post,
                Method::Put,
                Method::Patch,
                Method::Delete,
                Method::Head,
                Method::Options,
            ]
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn dynamic_extra_url_entries_are_excluded() {
        let source = r#"from homeassistant.components.http import HomeAssistantView

PREFIX = "/api"


class MixedExtraView(HomeAssistantView):
    url = "/api/mixed"
    extra_urls = [
        PREFIX + "/api/joined",
        "/api" "/x",
        "/api/cond" if flag else "/api/other",
        "/api/static",
    ]

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/mixed_extra.py", source)]);
        let parsed = parse_file("components/mixed_extra.py", source);
        let entries = &parsed.classes[0]
            .extra_urls
            .as_ref()
            .expect("extra urls")
            .entries;
        // Implicit concatenation is one joined static value; computed
        // elements are dynamic.
        assert_eq!(
            entries,
            &[
                UrlValue::Dynamic,
                UrlValue::Static {
                    path: "/api/x".to_owned(),
                    line: 9,
                },
                UrlValue::Dynamic,
                UrlValue::Static {
                    path: "/api/static".to_owned(),
                    line: 11,
                },
            ]
        );

        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/mixed", "/api/x", "/api/static"]);

        // Adjacent-literal elements are static and anchor from the class block;
        // concatenation and ternary elements stay dynamic exclusions.
        let dynamic: Vec<&AdapterExclusion> = discovery
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.path == DYNAMIC_PATH)
            .collect();
        assert_eq!(dynamic.len(), 1, "{:?}", discovery.exclusions);
        assert_eq!(dynamic[0].reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn non_bracket_extra_urls_is_dynamic_without_latching() {
        let source = r#"from homeassistant.components.http import HomeAssistantView

URLS = ["/api/latched"]


class NonBracketView(HomeAssistantView):
    url = "/api/non-bracket"
    extra_urls = URLS

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/non_bracket.py", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/non-bracket"]);
        assert!(
            discovery
                .routes
                .iter()
                .all(|route| route.path != "/api/latched")
        );
        let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(dynamic.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn cross_file_inheritance_resolves_bases_globally() {
        // The base is a plain mixin (not a view): the route can only come from
        // the child, proving the base chain resolved across files.
        let base = r#"class BaseMixin:
    url = "/api/base"
    requires_auth = False

    async def get(self, request):
        return None
"#;
        let child = r#"from homeassistant.components.http import HomeAssistantView

from .base import BaseMixin


class ChildView(BaseMixin, HomeAssistantView):
    pass
"#;
        let split = r#"from homeassistant.components.http import HomeAssistantView

from .base import BaseMixin


class SplitView(BaseMixin, HomeAssistantView):
    url = "/api/split"
"#;
        let (_dir, repo) = write_repo(&[
            ("homeassistant/components/base.py", base),
            ("homeassistant/components/child.py", child),
            ("homeassistant/components/split.py", split),
        ]);
        let discovery = discover(&repo, &[]);

        let inherited = find_route(&discovery, Method::Get, "/api/base");
        assert_eq!(
            inherited.operation_citation.file, "homeassistant/components/base.py",
            "inherited declarations cite the declaring file"
        );
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);

        // requires_auth is inherited when the child does not declare it.
        let parsed = vec![
            parse_file("homeassistant/components/base.py", base),
            parse_file("homeassistant/components/child.py", child),
        ];
        let resolved = resolve_views(&parsed);
        assert!(
            !resolved[1][0].requires_auth,
            "requires_auth inherited across files"
        );

        // A path declared in the child and a handler inherited from another
        // file cannot share one citation span: fail closed.
        assert!(
            discovery
                .routes
                .iter()
                .all(|route| route.path != "/api/split")
        );
        let exclusion = find_exclusion(&discovery, Method::Get, "/api/split");
        assert_eq!(exclusion.reason, REASON_OPERATION_ANCHOR);
    }

    #[test]
    fn non_subclass_view_named_class_is_ignored() {
        let source = r#"class FakeView:
    url = "/api/fake"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/fake.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        assert!(
            discovery.exclusions.is_empty(),
            "{:?}",
            discovery.exclusions
        );
    }

    #[test]
    fn nested_classes_are_parsed_independently() {
        let source = r#"class Outer:
    class InnerView(HomeAssistantView):
        url = "/api/inner"

        async def get(self, request):
            return None


class OuterView(HomeAssistantView):
    url = "/api/outer"

    class Helper:
        url = "/api/helper"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/nested.py", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/inner", "/api/outer"]);
    }

    #[test]
    fn invalid_url_is_excluded_without_aborting_discovery() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class BadUrlView(HomeAssistantView):
    url = "api/no-slash"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/bad_url.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
        assert_eq!(exclusion.reason, REASON_INVALID_URL);
    }

    #[test]
    fn invalid_url_without_methods_is_excluded_without_aborting() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class BadUrlNoMethodsView(HomeAssistantView):
    url = "api/no-methods"
"#;
        let (_dir, repo) = write_repo(&[("components/bad_url_nm.py", source)]);
        let discovery = discover(&repo, &[]);
        let exclusion = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
        assert_eq!(exclusion.reason, REASON_INVALID_URL);
    }

    #[test]
    fn annotated_url_and_extra_urls_anchor() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class AnnotatedView(HomeAssistantView):
    url: str = "/api/annotated"
    extra_urls: list[str] = [
        "/api/annotated-extra",
    ]

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/annotated.py", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/annotated", "/api/annotated-extra"]);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn url_declared_after_handler_anchors() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class LateView(HomeAssistantView):
    async def get(self, request):
        return None

    url = "/api/late"
"#;
        let (_dir, repo) = write_repo(&[("components/late.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.exclusions);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn parenthesized_multiline_url_is_static_and_anchors() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class ParenView(HomeAssistantView):
    url = (
        "/api/paren"
    )

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/paren.py", source)]);
        let parsed = parse_file("components/paren.py", source);
        assert_eq!(parsed.classes[0].url.static_path(), Some("/api/paren"));

        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.exclusions);
        find_route(&discovery, Method::Get, "/api/paren");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn websocket_transport_prefers_base_path_and_handler_evidence() {
        let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.components.http.view import HomeAssistantWebSocketView


class WebsocketInfoView(HomeAssistantView):
    url = "/api/info"

    async def get(self, request):
        return None


class BaseSocketView(HomeAssistantWebSocketView):
    url = "/api/base-socket"

    async def get(self, request):
        return None


class PathSocketView(HomeAssistantView):
    url = "/api/websocket"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/ws_evidence.py", source)]);
        let discovery = discover(&repo, &[]);
        // A "Websocket" class name alone is not evidence.
        assert_eq!(
            find_route(&discovery, Method::Get, "/api/info").transport,
            Transport::Http
        );
        assert_eq!(
            find_route(&discovery, Method::Get, "/api/base-socket").transport,
            Transport::Websocket
        );
        assert_eq!(
            find_route(&discovery, Method::Get, "/api/websocket").transport,
            Transport::Websocket
        );
    }

    #[test]
    fn route_wins_over_exclusion_for_same_canonical_key() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class NoMethodsView(HomeAssistantView):
    url = "/api/dup"


class WithMethodsView(HomeAssistantView):
    url = "/api/dup"

    async def get(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/route_wins.py", source)]);
        let discovery = discover(&repo, &[]);
        find_route(&discovery, Method::Get, "/api/dup");
        assert!(
            discovery
                .exclusions
                .iter()
                .all(|exclusion| exclusion.path != "/api/dup"),
            "{:?}",
            discovery.exclusions
        );
    }

    #[test]
    fn extra_entry_exclusion_reason_uses_entry_line() {
        let mut source = String::from(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass EntriesView(HomeAssistantView):\n    url = \"/api/entries\"\n    extra_urls = [\n",
        );
        for n in 0..20 {
            source.push_str(&format!("        \"/api/e{n}\",\n"));
        }
        source.push_str(
            "        \"/api/last\",\n    ]\n\n    async def get(self, request):\n        return None\n",
        );
        let (_dir, repo) = write_repo(&[("components/entries.py", &source)]);
        let discovery = discover(&repo, &[]);

        // The last entry is close to the handler but the list starts far away:
        // an anchor failure, not a span-cap failure.
        let last = find_exclusion(&discovery, Method::Get, "/api/last");
        assert_eq!(last.reason, REASON_OPERATION_ANCHOR);
        // An early entry is itself far from the handler: span cap.
        let early = find_exclusion(&discovery, Method::Get, "/api/e0");
        assert_eq!(early.reason, REASON_OPERATION_SPAN_CAP);
    }

    // -----------------------------------------------------------------------
    // T3.9: schema discovery and status markers
    // -----------------------------------------------------------------------

    fn find_schema<'a>(discovery: &'a AdapterDiscovery, name: &str) -> &'a AdapterSchema {
        discovery
            .schemas
            .iter()
            .find(|schema| schema.name == name)
            .unwrap_or_else(|| {
                let found: Vec<&str> = discovery
                    .schemas
                    .iter()
                    .map(|schema| schema.name.as_str())
                    .collect();
                panic!("missing schema {name}; found {found:?}")
            })
    }

    fn schema_names(discovery: &AdapterDiscovery) -> Vec<&str> {
        discovery
            .schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect()
    }

    fn drafts_from_source(source: &str) -> Vec<PySchemaDraft> {
        let parsed = parse_file("fixture.py", source);
        collect_schema_drafts(&[parsed])
    }

    fn find_draft<'a>(drafts: &'a [PySchemaDraft], name: &str) -> &'a PySchemaDraft {
        drafts
            .iter()
            .find(|draft| draft.name == name)
            .unwrap_or_else(|| panic!("missing draft {name}"))
    }

    fn find_property<'a>(draft: &'a PySchemaDraft, name: &str) -> &'a PyPropertyInfo {
        draft
            .properties
            .iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| {
                let found: Vec<&str> = draft
                    .properties
                    .iter()
                    .map(|property| property.name.as_str())
                    .collect();
                panic!("missing property {name} on {}; found {found:?}", draft.name)
            })
    }

    fn assert_schema_citations(repo: &Path, discovery: &AdapterDiscovery) {
        for schema in &discovery.schemas {
            assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
            assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
            assert_citation_matches(repo, &schema.declaration_span);
            assert!(
                schema.declaration_span.snippet.contains(&schema.name),
                "declaration citation must contain schema name {}: {:?}",
                schema.name,
                schema.declaration_span
            );
            for (name, citation) in &schema.property_spans {
                assert_citation_matches(repo, citation);
                assert!(
                    citation.snippet.contains(name),
                    "property citation must contain property {name:?}: {citation:?}"
                );
            }
        }
    }

    #[test]
    fn typed_dict_total_inheritance_and_annotation_types() {
        let source = r#"from typing import Any, Dict, Generic, List, NotRequired, Optional, Required, TypeVar, TypedDict

T = TypeVar("T")


class BaseDict(TypedDict):
    id: str
    count: int


class ChildDict(BaseDict, total=False):
    name: str
    tags: List[str]
    aliases: list[str]
    sequence: Sequence[int]
    metadata: Dict[str, Any]
    mapping: dict[str, int]
    parent: Optional[BaseDict]
    pep604: str | None


class StrictChild(ChildDict):
    required_name: str


class ExplicitTotal(TypedDict, total=True):
    enabled: bool
    ratio: float
    payload: Any


class GenericDict(TypedDict, Generic[T], total=False):
    value: T


class PatchDict(TypedDict, total=False):
    id: Required[int]
    label: NotRequired[str]
"#;
        let drafts = drafts_from_source(source);
        let base = find_draft(&drafts, "BaseDict");
        assert_eq!(base.origin, SchemaOrigin::TypedDict);
        assert!(find_property(base, "id").required);
        assert_eq!(find_property(base, "id").schema_type, SchemaType::String);
        assert!(find_property(base, "count").required);
        assert_eq!(
            find_property(base, "count").schema_type,
            SchemaType::Integer
        );

        let child = find_draft(&drafts, "ChildDict");
        // Inherited fields retain the base class's requiredness.
        assert!(find_property(child, "id").required);
        assert!(find_property(child, "count").required);
        // Own total=False fields are optional keys.
        let name = find_property(child, "name");
        assert_eq!(name.schema_type, SchemaType::String);
        assert!(!name.required);
        let tags = find_property(child, "tags");
        assert_eq!(tags.schema_type, SchemaType::Array);
        assert_eq!(tags.item_type, Some(SchemaType::String));
        assert!(!tags.required);
        let aliases = find_property(child, "aliases");
        assert_eq!(aliases.schema_type, SchemaType::Array);
        assert_eq!(aliases.item_type, Some(SchemaType::String));
        let sequence = find_property(child, "sequence");
        assert_eq!(sequence.schema_type, SchemaType::Array);
        assert_eq!(sequence.item_type, Some(SchemaType::Integer));
        let metadata = find_property(child, "metadata");
        assert_eq!(metadata.schema_type, SchemaType::Object);
        assert_eq!(metadata.type_name, None);
        let mapping = find_property(child, "mapping");
        assert_eq!(mapping.schema_type, SchemaType::Object);
        let parent = find_property(child, "parent");
        assert_eq!(parent.schema_type, SchemaType::Object);
        assert_eq!(parent.type_name.as_deref(), Some("BaseDict"));
        assert!(parent.optional);
        assert!(!parent.required, "Optional does not override total=False");
        let pep604 = find_property(child, "pep604");
        assert_eq!(pep604.schema_type, SchemaType::String);
        assert!(pep604.optional);

        let strict = find_draft(&drafts, "StrictChild");
        assert!(find_property(strict, "required_name").required);
        assert!(
            !find_property(strict, "name").required,
            "inherited total=False field stays optional"
        );
        assert!(find_property(strict, "id").required);

        let explicit = find_draft(&drafts, "ExplicitTotal");
        assert_eq!(
            find_property(explicit, "enabled").schema_type,
            SchemaType::Boolean
        );
        assert_eq!(
            find_property(explicit, "ratio").schema_type,
            SchemaType::Number
        );
        let payload = find_property(explicit, "payload");
        assert_eq!(payload.schema_type, SchemaType::Object);
        assert_eq!(payload.type_name, None);
        assert!(payload.required);

        let generic = find_draft(&drafts, "GenericDict");
        let value = find_property(generic, "value");
        assert_eq!(value.schema_type, SchemaType::Object);
        assert_eq!(value.type_name.as_deref(), Some("T"));
        assert!(!value.required);

        let patch = find_draft(&drafts, "PatchDict");
        assert!(find_property(patch, "id").required);
        assert_eq!(find_property(patch, "id").schema_type, SchemaType::Integer);
        assert!(!find_property(patch, "label").required);
        assert_eq!(
            find_property(patch, "label").schema_type,
            SchemaType::String
        );

        let (_dir, repo) = write_repo(&[("components/schemas.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            schema_names(&discovery),
            [
                "BaseDict",
                "ChildDict",
                "ExplicitTotal",
                "GenericDict",
                "PatchDict",
                "StrictChild",
            ]
        );
        let child_schema = find_schema(&discovery, "ChildDict");
        assert!(
            child_schema.property_spans["tags"]
                .snippet
                .contains("List[str]")
        );
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn schema_property_metadata_is_populated_for_typed_dict_dataclass_and_vol_schema() {
        let source = r#"from dataclasses import dataclass
from typing import NotRequired, Optional, TypedDict
import voluptuous as vol


class Thing(TypedDict):
    id: str
    tags: list[str]
    note: NotRequired[str]


class Patch(TypedDict, total=False):
    nickname: Optional[str]


@dataclass
class Config:
    host: str
    port: int = 8123
    timeout: Optional[float] = None


ENTITY_SCHEMA = vol.Schema({
    vol.Required("entity_id"): str,
    vol.Optional("count"): int,
    vol.Optional("items"): [str],
})
"#;
        let (_dir, repo) = write_repo(&[("components/schemas.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            schema_names(&discovery),
            ["Config", "ENTITY_SCHEMA", "Patch", "Thing"]
        );

        let thing = find_schema(&discovery, "Thing");
        let id = &thing.property_metadata["id"];
        assert_eq!(
            id,
            &AdapterProperty::new("id", "id", SchemaType::String, true).with_nullable(false)
        );
        assert_eq!(id.rust_name, "id");
        assert_eq!(id.wire_name, "id");
        let tags = &thing.property_metadata["tags"];
        assert_eq!(tags.rust_name, "tags");
        assert_eq!(tags.wire_name, "tags");
        assert_eq!(tags.schema_type, SchemaType::Array);
        assert_eq!(tags.item_type, Some(SchemaType::String));
        assert!(tags.required);
        let note = &thing.property_metadata["note"];
        assert_eq!(note.rust_name, "note");
        assert_eq!(note.schema_type, SchemaType::String);
        assert!(!note.required);

        let patch = find_schema(&discovery, "Patch");
        let nickname = &patch.property_metadata["nickname"];
        assert_eq!(nickname.rust_name, "nickname");
        assert_eq!(nickname.wire_name, "nickname");
        assert_eq!(nickname.schema_type, SchemaType::String);
        assert!(!nickname.required);
        assert_eq!(nickname.nullable, Some(true), "Optional[...] allows None");

        let config = find_schema(&discovery, "Config");
        let host = &config.property_metadata["host"];
        assert_eq!(host.rust_name, "host");
        assert_eq!(host.schema_type, SchemaType::String);
        assert!(host.required);
        assert_eq!(host.nullable, Some(false), "a plain str is not Optional");
        let port = &config.property_metadata["port"];
        assert_eq!(port.rust_name, "port");
        assert_eq!(port.schema_type, SchemaType::Integer);
        assert!(!port.required);
        let timeout = &config.property_metadata["timeout"];
        assert_eq!(timeout.rust_name, "timeout");
        assert_eq!(timeout.schema_type, SchemaType::Number);
        assert!(!timeout.required);
        assert_eq!(timeout.nullable, Some(true), "Optional[float] allows None");

        let vol_schema = find_schema(&discovery, "ENTITY_SCHEMA");
        let entity_id = &vol_schema.property_metadata["entity_id"];
        assert_eq!(entity_id.rust_name, "entity_id");
        assert_eq!(entity_id.schema_type, SchemaType::String);
        assert!(entity_id.required);
        let count = &vol_schema.property_metadata["count"];
        assert_eq!(count.rust_name, "count");
        assert_eq!(count.schema_type, SchemaType::Integer);
        assert!(!count.required);
        let items = &vol_schema.property_metadata["items"];
        assert_eq!(items.rust_name, "items");
        assert_eq!(items.schema_type, SchemaType::Array);
        assert_eq!(items.item_type, Some(SchemaType::String));
        assert!(!items.required);
    }

    #[test]
    fn typed_dict_inheritance_across_files() {
        let base = r#"from typing import TypedDict


class BaseSchema(TypedDict):
    id: str
"#;
        let child = r#"from typing import TypedDict

from .base import BaseSchema


class ChildSchema(BaseSchema):
    extra: int
"#;
        let (_dir, repo) =
            write_repo(&[("components/base.py", base), ("components/child.py", child)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(schema_names(&discovery), ["BaseSchema", "ChildSchema"]);
        let schema = find_schema(&discovery, "ChildSchema");
        assert_eq!(schema.property_spans.len(), 2);
        assert_eq!(
            schema.property_spans["id"].file, "components/base.py",
            "inherited property cites the declaring file"
        );
        assert_eq!(schema.property_spans["extra"].file, "components/child.py");
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn dataclass_defaults_default_factory_and_decorator_spellings() {
        let source = r#"from dataclasses import dataclass, field
import dataclasses
from typing import ClassVar, Optional


@dataclass
class Config:
    """Docstring mentioning @dataclass and class Fake:"""

    host: str
    port: int = 8123
    timeout: Optional[float] = None
    tags: list[str] = field(default_factory=list)
    extra: dict[str, int] = field(default_factory=dict)
    required_field: int = field()
    explicit_default: str = field(default="x")
    class_var: ClassVar[str] = "not-a-field"


@dataclasses.dataclass(frozen=True)
class FrozenConfig:
    value: int
"#;
        let drafts = drafts_from_source(source);
        let config = find_draft(&drafts, "Config");
        assert_eq!(config.origin, SchemaOrigin::Dataclass);
        let host = find_property(config, "host");
        assert_eq!(host.schema_type, SchemaType::String);
        assert!(host.required);
        let port = find_property(config, "port");
        assert_eq!(port.schema_type, SchemaType::Integer);
        assert!(!port.required);
        let timeout = find_property(config, "timeout");
        assert_eq!(timeout.schema_type, SchemaType::Number);
        assert!(timeout.optional);
        assert!(!timeout.required);
        let tags = find_property(config, "tags");
        assert_eq!(tags.schema_type, SchemaType::Array);
        assert_eq!(tags.item_type, Some(SchemaType::String));
        assert!(!tags.required);
        let extra = find_property(config, "extra");
        assert_eq!(extra.schema_type, SchemaType::Object);
        assert!(!extra.required);
        assert!(find_property(config, "required_field").required);
        assert!(!find_property(config, "explicit_default").required);
        assert!(
            config
                .properties
                .iter()
                .all(|property| property.name != "class_var"),
            "ClassVar is not a dataclass field"
        );

        let frozen = find_draft(&drafts, "FrozenConfig");
        assert!(find_property(frozen, "value").required);
        assert_eq!(
            find_property(frozen, "value").schema_type,
            SchemaType::Integer
        );

        let (_dir, repo) = write_repo(&[("components/config.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(schema_names(&discovery), ["Config", "FrozenConfig"]);
        let schema = find_schema(&discovery, "Config");
        assert!(schema.declaration_span.snippet.contains("@dataclass"));
        assert!(
            schema.property_spans["port"]
                .snippet
                .contains("port: int = 8123")
        );
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn vol_schema_assignment_and_function_helpers_map_validators() {
        let source = r#"import voluptuous as vol
from homeassistant.helpers import config_validation as cv

BASE_SCHEMA = vol.Schema({
    vol.Required("entity_id"): cv.entity_id,
    vol.Optional("name", default="x"): str,
    "count": int,
    vol.Required("ratio"): vol.All(vol.Coerce(float), vol.Range(min=0)),
    vol.Optional("enabled"): bool,
    vol.Optional("items"): [str],
    vol.Optional("nested"): vol.Schema({"inner": int}),
    vol.Optional("mode"): vol.In(["a", "b"]),
})


def make_schema(value):
    return vol.Schema({
        vol.Required("value"): vol.Coerce(float),
        vol.Optional("label"): str,
    })
"#;
        let drafts = drafts_from_source(source);
        let base = find_draft(&drafts, "BASE_SCHEMA");
        assert_eq!(base.origin, SchemaOrigin::Voluptuous);
        let entity = find_property(base, "entity_id");
        assert_eq!(entity.schema_type, SchemaType::String);
        assert!(entity.required);
        let name = find_property(base, "name");
        assert_eq!(name.schema_type, SchemaType::String);
        assert!(!name.required);
        let count = find_property(base, "count");
        assert_eq!(count.schema_type, SchemaType::Integer);
        assert!(count.required);
        let ratio = find_property(base, "ratio");
        assert_eq!(ratio.schema_type, SchemaType::Number);
        assert!(ratio.required);
        let enabled = find_property(base, "enabled");
        assert_eq!(enabled.schema_type, SchemaType::Boolean);
        assert!(!enabled.required);
        let items = find_property(base, "items");
        assert_eq!(items.schema_type, SchemaType::Array);
        assert_eq!(items.item_type, Some(SchemaType::String));
        let nested = find_property(base, "nested");
        assert_eq!(nested.schema_type, SchemaType::Object);
        let mode = find_property(base, "mode");
        assert_eq!(mode.schema_type, SchemaType::String);

        let helper = find_draft(&drafts, "make_schema");
        assert_eq!(helper.origin, SchemaOrigin::Voluptuous);
        let value = find_property(helper, "value");
        assert_eq!(value.schema_type, SchemaType::Number);
        assert!(value.required);
        let label = find_property(helper, "label");
        assert_eq!(label.schema_type, SchemaType::String);
        assert!(!label.required);

        let (_dir, repo) = write_repo(&[("components/schema.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(schema_names(&discovery), ["BASE_SCHEMA", "make_schema"]);
        let schema = find_schema(&discovery, "BASE_SCHEMA");
        assert!(schema.declaration_span.snippet.contains("BASE_SCHEMA"));
        assert!(
            schema.property_spans["ratio"]
                .snippet
                .contains("vol.Coerce(float)")
        );
        let helper_schema = find_schema(&discovery, "make_schema");
        assert!(
            helper_schema
                .declaration_span
                .snippet
                .contains("make_schema")
        );
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn multiline_schema_classes_fields_and_ignored_docstrings() {
        let source = r#"from typing import (
    List,
    Optional,
    TypedDict,
)

"""
class FakeTypedDict(TypedDict):
    ghost: str

@dataclass
class FakeData:
    ghost: int

FAKE_SCHEMA = vol.Schema({"ghost": str})
"""

# class Commented(TypedDict):
#     nope: int


class MultiDict(
    TypedDict,
    total=False,
):
    """Docstring with fake field: int."""

    field_one: Optional[
        List[
            str
        ]
    ]
    field_two: dict[
        str,
        int,
    ]
"#;
        let drafts = drafts_from_source(source);
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        let multi = find_draft(&drafts, "MultiDict");
        assert_eq!(multi.properties.len(), 2);
        let field_one = find_property(multi, "field_one");
        assert_eq!(field_one.schema_type, SchemaType::Array);
        assert_eq!(field_one.item_type, Some(SchemaType::String));
        assert!(field_one.optional);
        assert!(!field_one.required);
        let field_two = find_property(multi, "field_two");
        assert_eq!(field_two.schema_type, SchemaType::Object);
        assert!(!field_two.required);

        let (_dir, repo) = write_repo(&[("components/multiline.py", source)]);
        let discovery = discover(&repo, &[]);
        let schema = find_schema(&discovery, "MultiDict");
        assert!(schema.declaration_span.snippet.contains("MultiDict"));
        assert!(
            schema.property_spans["field_one"]
                .snippet
                .contains("field_one")
        );
        assert!(
            schema.property_spans["field_one"]
                .snippet
                .contains("Optional[")
        );
        assert!(schema.property_spans["field_two"].snippet.contains("dict["));
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn schema_discovery_respects_includes_skips_dirs_dedupes_and_sorts() {
        let api_source = r#"from typing import TypedDict
import voluptuous as vol


class Shared(TypedDict):
    id: str


API_SCHEMA = vol.Schema({"query": str})
"#;
        let history_source = r#"from dataclasses import dataclass


@dataclass
class HistoryEntry:
    timestamp: str
"#;
        let light_source = r#"from typing import TypedDict
import voluptuous as vol


class Shared(TypedDict):
    light_id: int


class LightOnly(TypedDict):
    brightness: int


LIGHT_SCHEMA = vol.Schema({"color": str})
"#;
        let skipped = r#"from typing import TypedDict


class Skipped(TypedDict):
    value: str
"#;
        let (_dir, repo) = write_repo(&[
            ("homeassistant/components/api/schema.py", api_source),
            ("homeassistant/components/history/schema.py", history_source),
            ("homeassistant/components/light/schema.py", light_source),
            ("homeassistant/components/api/.hidden/schema.py", skipped),
            (
                "homeassistant/components/api/__pycache__/schema.py",
                skipped,
            ),
            (
                "homeassistant/components/api/node_modules/schema.py",
                skipped,
            ),
            ("homeassistant/components/api/vendor/schema.py", skipped),
            ("homeassistant/components/api/target/schema.py", skipped),
            (".venv/lib/schema.py", skipped),
        ]);

        let includes = [GlobPattern::new(
            "homeassistant/components/{api,history}/**",
        )];
        let scoped = discover(&repo, &includes);
        assert_eq!(
            schema_names(&scoped),
            ["API_SCHEMA", "HistoryEntry", "Shared"]
        );
        assert_eq!(
            find_schema(&scoped, "Shared").declaration_span.file,
            "homeassistant/components/api/schema.py"
        );
        assert_schema_citations(&repo, &scoped);

        let all = discover(&repo, &[]);
        assert_eq!(
            schema_names(&all),
            [
                "API_SCHEMA",
                "HistoryEntry",
                "LIGHT_SCHEMA",
                "LightOnly",
                "Shared"
            ]
        );
        assert!(
            all.schemas.iter().all(|schema| schema.name != "Skipped"),
            "hidden/vendor/cache/venv dirs are skipped"
        );
        // Duplicate names keep the first deterministic file's claim.
        assert_eq!(
            find_schema(&all, "Shared").declaration_span.file,
            "homeassistant/components/api/schema.py"
        );
        assert!(
            find_schema(&all, "Shared")
                .property_spans
                .contains_key("id")
        );
        assert!(
            !find_schema(&all, "Shared")
                .property_spans
                .contains_key("light_id")
        );
        assert_schema_citations(&repo, &all);
    }

    #[test]
    fn schema_citations_clamp_long_fields_entries_and_decorators() {
        let mut source = String::from("from dataclasses import dataclass, field\n\n");
        for n in 0..20 {
            source.push_str(&format!("# filler decorator line {n}\n"));
        }
        for n in 0..20 {
            source.push_str(&format!("@decorator_{n}\n"));
        }
        source.push_str("@dataclass\nclass LongSchema:\n    short: int\n    long_field: dict[\n");
        for n in 0..20 {
            source.push_str(&format!("        # annotation filler {n}\n"));
        }
        source.push_str(
            "        str,\n        int,\n    ] = field(\n        default_factory=dict,\n    )\n\n",
        );
        source.push_str("LONG_SCHEMA = vol.Schema({\n    vol.Required(\"long_key\"): vol.All(\n");
        for n in 0..20 {
            source.push_str(&format!("        # validator filler {n}\n"));
        }
        source.push_str("        vol.Coerce(float),\n        vol.Range(min=0),\n    ),\n})\n");
        let (_dir, repo) = write_repo(&[("components/long.py", &source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(schema_names(&discovery), ["LONG_SCHEMA", "LongSchema"]);

        let long_schema = find_schema(&discovery, "LongSchema");
        assert_citation_matches(&repo, &long_schema.declaration_span);
        assert!(long_schema.declaration_span.snippet.contains("LongSchema"));
        let long_field = &long_schema.property_spans["long_field"];
        assert_citation_matches(&repo, long_field);
        assert!(long_field.snippet.contains("long_field"));
        assert!(
            long_field.end_line - long_field.start_line <= MAX_SPAN_LINE_DIFF,
            "property span clamped to cap: {long_field:?}"
        );

        let long_vol = find_schema(&discovery, "LONG_SCHEMA");
        assert_citation_matches(&repo, &long_vol.declaration_span);
        assert!(long_vol.declaration_span.snippet.contains("LONG_SCHEMA"));
        let long_key = &long_vol.property_spans["long_key"];
        assert_citation_matches(&repo, long_key);
        assert!(long_key.snippet.contains("long_key"));
        assert!(
            long_key.end_line - long_key.start_line <= MAX_SPAN_LINE_DIFF,
            "vol property span clamped to cap: {long_key:?}"
        );
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn tab_and_crlf_schema_sources_produce_matching_citations() {
        let source = "from typing import TypedDict\r\nfrom dataclasses import dataclass\r\n\r\n\r\nclass TabDict(TypedDict):\r\n\tfield_one: str\r\n\tfield_two: int\r\n\r\n\r\n@dataclass\r\nclass CrlfData:\r\n\tvalue: float = 1.0\r\n";
        let (_dir, repo) = write_repo(&[("components/tabs.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(schema_names(&discovery), ["CrlfData", "TabDict"]);
        let tab = find_schema(&discovery, "TabDict");
        assert!(tab.property_spans.contains_key("field_one"));
        assert!(tab.property_spans.contains_key("field_two"));
        let crlf = find_schema(&discovery, "CrlfData");
        assert!(crlf.property_spans.contains_key("value"));
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn status_symbols_and_implicit_ok_markers_match_the_python_ha_blueprint() {
        let adapter = PythonHaAdapter;
        for (code, symbol) in [
            (200, "HTTPStatus.OK"),
            (201, "HTTPStatus.CREATED"),
            (202, "HTTPStatus.ACCEPTED"),
            (204, "HTTPStatus.NO_CONTENT"),
            (400, "HTTPStatus.BAD_REQUEST"),
            (401, "HTTPStatus.UNAUTHORIZED"),
            (403, "HTTPStatus.FORBIDDEN"),
            (404, "HTTPStatus.NOT_FOUND"),
            (405, "HTTPStatus.METHOD_NOT_ALLOWED"),
            (409, "HTTPStatus.CONFLICT"),
            (422, "HTTPStatus.UNPROCESSABLE_ENTITY"),
            (429, "HTTPStatus.TOO_MANY_REQUESTS"),
            (500, "HTTPStatus.INTERNAL_SERVER_ERROR"),
            (502, "HTTPStatus.BAD_GATEWAY"),
            (503, "HTTPStatus.SERVICE_UNAVAILABLE"),
            (504, "HTTPStatus.GATEWAY_TIMEOUT"),
        ] {
            assert_eq!(adapter.status_symbols(code), [symbol], "code {code}");
        }
        for code in [100u16, 203, 205, 301, 418, 599] {
            assert!(adapter.status_symbols(code).is_empty(), "code {code}");
        }
        assert_eq!(
            adapter.implicit_ok_markers(),
            ["self.json(", "self.json_message(", "web.Response("]
        );
    }

    #[test]
    fn python_anchor_rules_accept_httpstatus_and_implicit_ok_markers() {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("views.py"),
            "async def missing():\n    return web.json_response({}, status=HTTPStatus.NOT_FOUND)\n\ndef ok():\n    return self.json({'ok': True})\n\ndef created():\n    return web.Response(status=HTTPStatus.CREATED)\n",
        )
        .expect("write views");
        let reader = CitationReader::new(dir.path()).expect("reader");
        let adapter = PythonHaAdapter;
        let bound = crate::adapters::AdapterAnchorRules::new(&adapter);

        let status_request = |line: u32, snippet: &str, code: u16| {
            ElementRequest::new(
                format!("route:GET /status/{code}"),
                ElementKind::StatusCode,
                format!("/responses/{code}"),
                SourceKind::LlmDraft,
                crate::io::citation_reader::Citation {
                    file: "views.py".to_owned(),
                    start_line: line,
                    end_line: line,
                    snippet: snippet.to_owned(),
                },
                AnchorTarget::status_code(code),
            )
        };
        let ok = status_request(5, "    return self.json({'ok': True})", 200);
        assert!(
            reader
                .verify_element_citation(&ok, &bound.rules())
                .is_kept()
        );
        assert!(
            !reader
                .verify_element_citation(&ok, &AnchorRules::empty())
                .is_kept()
        );
        let created = status_request(8, "    return web.Response(status=HTTPStatus.CREATED)", 201);
        assert!(
            reader
                .verify_element_citation(&created, &bound.rules())
                .is_kept()
        );
        let not_found = status_request(
            2,
            "    return web.json_response({}, status=HTTPStatus.NOT_FOUND)",
            404,
        );
        assert!(
            reader
                .verify_element_citation(&not_found, &bound.rules())
                .is_kept()
        );
    }
    #[test]
    fn plain_classes_and_plain_dicts_are_not_schemas() {
        let source = r#"class NotATypedDict:
    x: str
    y: int

class SomethingTypedDictLike:
    value: str

DATA = {"a": 1}
CONFIG = {"name": "x"}
"#;
        let (_dir, repo) = write_repo(&[("homeassistant/components/demo/schema.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(
            discovery.schemas.is_empty(),
            "{:?}",
            schema_names(&discovery)
        );
    }
    #[test]
    fn excludes_python_test_paths_by_default() {
        let source = r#"from homeassistant.components.http import HomeAssistantView


class TestView(HomeAssistantView):
    url = "/api/ROUTE"

    async def get(self, request):
        return None
"#;
        let prod = source.replace("/api/ROUTE", "/api/prod");
        let tests_dir = source.replace("/api/ROUTE", "/api/tests-dir");
        let test_prefix = source.replace("/api/ROUTE", "/api/test-prefix");
        let test_suffix = source.replace("/api/ROUTE", "/api/test-suffix");
        let conftest = source.replace("/api/ROUTE", "/api/conftest");
        let (_dir, repo) = write_repo(&[
            ("homeassistant/components/api/view.py", &prod),
            ("tests/test_integration.py", &tests_dir),
            ("homeassistant/components/api/test_foo.py", &test_prefix),
            ("homeassistant/components/api/foo_test.py", &test_suffix),
            ("homeassistant/components/api/conftest.py", &conftest),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.reason == "test_code")
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_exclusions,
            [
                "homeassistant/components/api/conftest.py",
                "homeassistant/components/api/foo_test.py",
                "homeassistant/components/api/test_foo.py",
                "tests/test_integration.py"
            ]
        );

        let included = PythonHaAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(
            included_paths,
            [
                "/api/conftest",
                "/api/prod",
                "/api/test-prefix",
                "/api/test-suffix",
                "/api/tests-dir"
            ]
        );
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| exclusion.reason != "test_code")
        );
    }
    #[test]
    fn handler_seeds_follow_list_optional_wrappers_and_filter_framework_types() {
        let source = r#"from typing import Optional, TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class CalendarEvent(TypedDict):
    summary: str


class ListView(HomeAssistantView):
    url = "/api/list"

    async def get(self, request: web.Request) -> list[CalendarEvent]:
        return self.json([])


class OptionalView(HomeAssistantView):
    url = "/api/optional"

    async def get(self, request: web.Request) -> Optional[list[CalendarEvent]]:
        return self.json([])


class ListOptionalView(HomeAssistantView):
    url = "/api/list-optional"

    async def get(self, request: web.Request) -> list[Optional[CalendarEvent]]:
        return self.json([])
"#;
        let (_dir, repo) = write_repo(&[("components/calendar.py", source)]);
        let discovery = discover(&repo, &[]);
        for path in ["/api/list", "/api/optional", "/api/list-optional"] {
            let route = find_route(&discovery, Method::Get, path);
            assert_eq!(
                route.schema_seeds,
                ["CalendarEvent".to_owned()],
                "{path}: payload type only, not wrapper/framework types"
            );
            assert!(!route.schema_seed_unknown);
        }
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn handler_body_call_return_annotations_seed_payload_schema() {
        let source = r#"from typing import TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class CalendarEvent(TypedDict):
    summary: str


class CalendarEntity:
    async def async_get_events(self, hass, start, end) -> list[CalendarEvent]:
        return []


class CalendarEventView(HomeAssistantView):
    url = "/api/calendars/{entity_id}"

    async def get(self, request: web.Request, entity_id: str) -> web.Response:
        events = await entity.async_get_events(None, None, None)
        return self.json(events)
"#;
        let (_dir, repo) = write_repo(&[("components/calendar.py", source)]);
        let discovery = discover(&repo, &[]);
        let route = find_route(&discovery, Method::Get, "/api/calendars/{entity_id}");
        assert_eq!(route.schema_seeds, ["CalendarEvent".to_owned()]);
        assert!(!route.schema_seed_unknown);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn probatio_schema_helpers_are_discovered_like_vol_schema() {
        let source = r#"import probatio


BASE = probatio.Schema({
    probatio.Required("entity_id"): str,
    probatio.Optional("count"): probatio.Coerce(int),
    probatio.Optional("items"): [str],
})

WRAPPED = probatio.Schema(
    probatio.All(
        {
            probatio.Required("start"): str,
            probatio.Optional("end"): str,
        },
        lambda value: value,
    ),
    extra=probatio.ALLOW_EXTRA,
)

ALIAS = probatio.Schema(BASE)


def make_schema():
    return probatio.Schema({
        probatio.Required("value"): probatio.Coerce(float),
        probatio.Optional("label"): str,
    })
"#;
        let (_dir, repo) = write_repo(&[("components/schema.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            schema_names(&discovery),
            ["ALIAS", "BASE", "WRAPPED", "make_schema"]
        );
        let base = find_schema(&discovery, "BASE");
        let entity_id = &base.property_metadata["entity_id"];
        assert_eq!(entity_id.schema_type, SchemaType::String);
        assert!(entity_id.required);
        let count = &base.property_metadata["count"];
        assert_eq!(count.schema_type, SchemaType::Integer);
        assert!(!count.required);
        let items = &base.property_metadata["items"];
        assert_eq!(items.schema_type, SchemaType::Array);
        assert_eq!(items.item_type, Some(SchemaType::String));
        let wrapped = find_schema(&discovery, "WRAPPED");
        assert!(wrapped.property_metadata["start"].required);
        assert!(!wrapped.property_metadata["end"].required);
        let helper = find_schema(&discovery, "make_schema");
        assert_eq!(
            helper.property_metadata["value"].schema_type,
            SchemaType::Number
        );
        assert_schema_citations(&repo, &discovery);
    }

    #[test]
    fn multi_method_view_emits_every_method_beyond_span_cap() {
        let mut source = String::from(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass StatesView(HomeAssistantView):\n    url = \"/api/states/{entity_id}\"\n\n    def get(self, request, entity_id):\n        return None\n\n",
        );
        for n in 0..20 {
            source.push_str(&format!("    # filler {n}\n"));
        }
        source.push_str("    async def post(self, request, entity_id):\n        return None\n\n");
        for n in 0..20 {
            source.push_str(&format!("    # filler {n}\n"));
        }
        source.push_str("    def delete(self, request, entity_id):\n        return None\n");
        let (_dir, repo) = write_repo(&[("components/states.py", &source)]);
        let discovery = discover(&repo, &[]);
        let methods: Vec<Method> = discovery
            .routes
            .iter()
            .filter(|route| route.path == "/api/states/{entity_id}")
            .map(|route| route.method)
            .collect();
        assert_eq!(methods, [Method::Get, Method::Post, Method::Delete]);
        assert!(
            discovery
                .exclusions
                .iter()
                .all(|exclusion| exclusion.path != "/api/states/{entity_id}")
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn constant_url_views_fold_to_concrete_routes() {
        let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.const import URL_API_COMPONENTS

URL_API = "/api/"
URL_API_STATES = URL_API + "states"
URL_API_TEMPLATE = f"{URL_API}template"


class StatesView(HomeAssistantView):
    url = URL_API_STATES

    async def get(self, request):
        return None


class ComponentsView(HomeAssistantView):
    url = URL_API_COMPONENTS

    async def get(self, request):
        return None


class TemplateView(HomeAssistantView):
    url = URL_API_TEMPLATE

    async def post(self, request):
        return None
"#;
        let (_dir, repo) = write_repo(&[("components/api.py", source)]);
        let discovery = discover(&repo, &[]);
        find_route(&discovery, Method::Get, "/api/states");
        find_route(&discovery, Method::Get, "/api/components");
        find_route(&discovery, Method::Post, "/api/template");
        assert!(
            discovery
                .exclusions
                .iter()
                .all(|exclusion| exclusion.reason != REASON_DYNAMIC_URL),
            "constant URLs must not collapse into dynamic_url: {:?}",
            discovery.exclusions
        );
        assert_all_citations(&repo, &discovery);
    }
}
