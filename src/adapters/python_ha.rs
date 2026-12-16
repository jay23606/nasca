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
//!   parenthesized multiline literal). Each static URL produces one route per
//!   declared HTTP method.
//! - `extra_urls = [...]` / `extra_urls = (...)` (multiline lists/tuples): the
//!   bracket region is split on top-level commas and an element is accepted
//!   only when it is exactly static string literal(s) (implicit
//!   concatenation is joined). `PREFIX + "/x"`, f-strings and conditional
//!   expressions are dynamic. The bracket must directly follow `=`.
//! - `requires_auth = False/True` (default `True` when absent) and the
//!   optional `name = "..."` attribute. Both are surfaced on the discovered
//!   [`AdapterRoute`] metadata: `requires_auth` as a
//!   [`SecurityHint`] and `name` as the view name (T3.10 note: the verified
//!   `SecurityDraft` citation and serde wire-name anchoring remain later
//!   work).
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
//! - a computed/f-string `url`: `<declared method> /<dynamic-url>` with reason
//!   `dynamic_url` (the concrete path is unknowable statically);
//! - a dynamic `extra_urls` entry: `<declared method> /<dynamic-url>` with
//!   reason `dynamic_url`;
//! - a view with a URL but no HTTP methods: `GET <url>` with reason
//!   `missing_methods`;
//! - a URL that is not a valid route path: `/*` with reason `invalid_url`;
//! - span-cap and anchor failures as described above.
//!
//! Exclusion paths are validated before being reported (an invalid path would
//! abort registry discovery), and an exclusion whose canonical key is also
//! discovered as a route is dropped: a route always wins.
//!
//! Phase 1.5 shared schemas (`TypedDict`, `@dataclass`, `vol.Schema`) and the
//! status/OK anchor tables are owned by T3.9 and are intentionally empty here.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments,
};

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterRoute, FrameworkAdapter, GlobPattern,
    SecurityHint, route_key,
};

const REASON_MISSING_URL: &str = "missing_url";
const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_MISSING_METHODS: &str = "missing_methods";
const REASON_INVALID_URL: &str = "invalid_url";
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

    fn discover(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        discover_views(repo, includes)
    }

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        // T3.9 owns the Python status-symbol table.
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        // T3.9 owns the Python implicit-200 markers.
        &[]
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

fn collect_py_files(
    repo: &Path,
    includes: &[GlobPattern],
) -> Result<Vec<(String, PathBuf)>, AdapterError> {
    let mut out = Vec::new();
    walk_repo(repo, repo, includes, &mut out)?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    out: &mut Vec<(String, PathBuf)>,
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
            walk_repo(repo, &path, includes, out)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("py")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                out.push((rel, path));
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassDecl {
    name: String,
    bases: Vec<String>,
    header_line: usize,
    url: UrlValue,
    extra_urls: Option<ExtraUrlDecl>,
    /// `None` when undeclared (inherit from a base, then default `True`).
    requires_auth: Option<bool>,
    name_attr: Option<String>,
    methods: Vec<MethodDecl>,
}

struct ParsedFile {
    rel: String,
    lines: Vec<String>,
    classes: Vec<ClassDecl>,
}

enum ClassAttr {
    Url(UrlValue),
    ExtraUrls(ExtraUrlDecl),
    RequiresAuth(Option<bool>),
    Name(Option<String>),
}

// ---------------------------------------------------------------------------
// File parsing
// ---------------------------------------------------------------------------

fn parse_file(rel: &str, source: &str) -> ParsedFile {
    let lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let masked = mask_source(source);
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
            if let Some(method) = parse_method(bounded, line_idx) {
                // Signature continuation lines are not statements, so the
                // loop skips them on its own.
                class.methods.push(method);
                continue;
            }
            match parse_attribute(bounded, &lines, line_idx) {
                Some(ClassAttr::Url(value)) => class.url = value,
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
        classes,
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

fn parse_method(masked: &[MaskedLine], line_idx: usize) -> Option<MethodDecl> {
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
    Some(MethodDecl {
        method,
        def_line: line_idx,
        sig_end_line,
        is_websocket_handler,
    })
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

fn parse_attribute(masked: &[MaskedLine], lines: &[String], line_idx: usize) -> Option<ClassAttr> {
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
        "url" => Some(ClassAttr::Url(parse_url_value(masked, lines, line_idx, eq))),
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

/// Parse a `url = ...` value: one static literal, possibly wrapped in
/// parentheses across lines; anything computed is [`UrlValue::Dynamic`].
fn parse_url_value(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    eq: usize,
) -> UrlValue {
    let text = &masked[line_idx].text;
    let pos = skip_ws(text, eq + 1);
    if text.as_bytes().get(pos) == Some(&b'(') {
        let Some((close_line, close_col)) =
            find_matching_bracket(masked, line_idx, pos, b'(', b')')
        else {
            return UrlValue::Dynamic;
        };
        let joined = lines[line_idx..=close_line].join("\n");
        let close_offset: usize = lines[line_idx..close_line]
            .iter()
            .map(|line| line.len() + 1)
            .sum::<usize>()
            + close_col;
        return match element_static_value(&joined[pos + 1..close_offset]) {
            Some((path, first)) => UrlValue::Static {
                path,
                line: line_idx + joined[..pos + 1 + first].matches('\n').count(),
            },
            None => UrlValue::Dynamic,
        };
    }
    match parse_literal_after(&lines[line_idx], eq + 1) {
        LiteralValue::Static(path) => UrlValue::Static {
            path,
            line: line_idx,
        },
        LiteralValue::Dynamic => UrlValue::Dynamic,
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
    url: UrlValue,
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
            let mut url_owner = id;
            for owner in &chain {
                let candidate = &files[owner.file].classes[owner.class].url;
                if *candidate != UrlValue::Missing {
                    url = candidate.clone();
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
                url,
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

fn discover_views(repo: &Path, includes: &[GlobPattern]) -> Result<AdapterDiscovery, AdapterError> {
    let files = collect_py_files(repo, includes)?;
    let mut parsed = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("python-ha: failed to read {rel}: {err}")))?;
        parsed.push(parse_file(&rel, &source));
    }

    let resolved = resolve_views(&parsed);
    let mut routes = Vec::new();
    let mut exclusions = Vec::new();
    let mut seen_routes = HashSet::new();
    let mut seen_exclusions = HashSet::new();
    for views in &resolved {
        for view in views.iter().filter(|view| view.is_view) {
            collect_view_routes(
                &parsed,
                view,
                &mut routes,
                &mut exclusions,
                &mut seen_routes,
                &mut seen_exclusions,
            );
        }
    }
    // A discovered route wins over an exclusion for the same canonical key.
    exclusions
        .retain(|exclusion| !seen_routes.contains(&route_key(exclusion.method, &exclusion.path)));

    Ok(AdapterDiscovery {
        routes,
        schemas: Vec::new(),
        exclusions,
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
            DYNAMIC_PATH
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
            match select_operation_citation(
                &owner_file.lines,
                &owner_file.rel,
                owner_class,
                &method.decl,
                entry.path,
                entry.line,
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
        assert_eq!(paths, ["/api/mixed", "/api/static"]);

        // The operation anchor's Python helper reads individual literals, so a
        // concatenated path cannot anchor yet: it is excluded as an anchor
        // failure (never as a bogus route).
        let concatenated = find_exclusion(&discovery, Method::Get, "/api/x");
        assert_eq!(concatenated.reason, REASON_OPERATION_ANCHOR);

        // The two dynamic elements collapse to one exclusion per method.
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
    fn parenthesized_multiline_url_is_static_but_unanchorable() {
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
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        // A static path that the anchor cannot see is an anchor failure, not
        // a dynamic-url exclusion.
        let exclusion = find_exclusion(&discovery, Method::Get, "/api/paren");
        assert_eq!(exclusion.reason, REASON_OPERATION_ANCHOR);
        assert!(
            discovery
                .exclusions
                .iter()
                .all(|e| e.reason != REASON_DYNAMIC_URL)
        );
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
}
