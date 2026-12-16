//! Rust `axum` + `serde` adapter (primary target: Kindread).
//!
//! See `docs/implementation.md`, section 4.
//!
//! T3.6 owns route and transport discovery: a balanced-token scanner for
//! `.route(...)`, `.fallback(...)`, `.fallback_service(...)`, `.route_service(...)`
//! and `.merge(...)` plus transport classification from handler definitions
//! (`Sse<...>` / `text/event-stream` -> `sse`, `WebSocketUpgrade` / `WebSocket`
//! / `extract::ws` -> `websocket`, fallback -> `static_fallback`). Shared schema
//! discovery, status symbols and implicit-OK markers belong to T3.7 and stay
//! empty here.
//!
//! Unsupported or unanchorable forms are reported as [`AdapterExclusion`]s
//! rather than silently dropped: `.route_service(...)` (`route_service`),
//! method-router expressions or `let`-bound variables that are not inline
//! method calls (`unresolved_method_router` / `method_router_variable`), and
//! route declarations whose complete `.route(...)` span exceeds the 16-line
//! citation cap (`operation_citation_exceeds_span_cap`). The last case is
//! fail-closed because a truncated declaration cannot pass the operation anchor
//! gate. Kindread's NDJSON replay stream (`application/x-ndjson`) therefore
//! remains `http`; its server surface yields 21 operations plus the fallback,
//! and MCP router files are scanned independently.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, Transport};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, operation_anchor_matches, strip_comments};

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterRoute, FrameworkAdapter, GlobPattern,
    route_key,
};

/// Canonical catch-all path used for `.fallback(...)` / `.fallback_service(...)`
/// routes. The registry validates adapter paths as starting with `/` and free
/// of whitespace.
const FALLBACK_PATH: &str = "/*";
const REASON_ROUTE_SERVICE: &str = "route_service";
const REASON_UNRESOLVED_METHOD_ROUTER: &str = "unresolved_method_router";
const REASON_METHOD_ROUTER_VARIABLE: &str = "method_router_variable";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR_UNAVAILABLE: &str = "operation_anchor_unavailable";

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Placeholder adapter for `axum` repositories.
#[derive(Debug, Default)]
pub struct RustAxumAdapter;

impl FrameworkAdapter for RustAxumAdapter {
    fn id(&self) -> &'static str {
        "rust-axum"
    }

    fn detect(&self, repo: &Path) -> bool {
        repo.is_dir() && detect_walk(repo)
    }

    fn discover(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        let files = collect_rs_files(repo, includes)?;
        let mut scanned = Vec::with_capacity(files.len());
        for (rel, path) in files {
            let source = fs::read_to_string(&path).map_err(|err| {
                AdapterError::new(format!("rust-axum: failed to read {rel}: {err}"))
            })?;
            let lines = LineMap::new(&source);
            let fns = scan_fns(&source, &lines, &rel);
            scanned.push(FileData {
                rel,
                source,
                lines,
                fns,
            });
        }

        let fn_index = build_fn_index(&scanned);
        let mut routes = Vec::new();
        let mut exclusions = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_exclusions = HashSet::new();
        for (file_idx, file) in scanned.iter().enumerate() {
            let scan = scan_route_calls(&file.source, &file.lines, &file.rel);
            for exclusion in scan.exclusions {
                if seen_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
                    exclusions.push(exclusion);
                }
            }
            for call in scan.routes {
                if !seen.insert(route_key(call.method, &call.path)) {
                    continue;
                }
                let (transport, handler_citation) =
                    resolve_handler(&scanned, &fn_index, file_idx, &call);
                routes.push(AdapterRoute::new(
                    call.method,
                    call.path,
                    transport,
                    call.operation_citation,
                    handler_citation,
                ));
            }
        }

        Ok(AdapterDiscovery {
            routes,
            schemas: Vec::new(),
            exclusions,
        })
    }

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        // T3.7 owns the status-symbol table.
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        // T3.7 owns the implicit-200 marker table.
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
    let cargo = dir.join("Cargo.toml");
    if cargo.is_file() {
        let within_size = fs::metadata(&cargo)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if within_size
            && budget.consume()
            && let Ok(content) = fs::read_to_string(&cargo)
            && cargo_toml_has_axum(&content)
        {
            return true;
        }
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
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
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
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            let within_size = fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
            if !within_size || !budget.consume() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path)
                && rs_uses_axum(&content)
            {
                return true;
            }
        }
    }
    false
}

fn cargo_toml_has_axum(content: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return false;
        }
        let table = line.trim_start_matches('[').trim_end_matches(']').trim();
        if matches!(
            table,
            "dependencies.axum"
                | "workspace.dependencies.axum"
                | "dev-dependencies.axum"
                | "build-dependencies.axum"
        ) {
            return true;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        key == "axum" || key.starts_with("axum.")
    })
}

fn rs_uses_axum(content: &str) -> bool {
    rust_imports_axum(content)
        || (contains_code_path(content, &["Router", "new"])
            && contains_code_substring(content, ".route("))
}

fn rust_imports_axum(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut last_ident: Option<&str> = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(content, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(content, i);
            let ident = &content[i..end];
            if ident == "axum" {
                let after = skip_trivia_until(content, end, bytes.len());
                if content[after..].starts_with("::") || last_ident == Some("use") {
                    return true;
                }
            }
            last_ident = Some(ident);
            i = end;
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            last_ident = None;
        }
        i = advance_char(content, i);
    }
    false
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

fn collect_rs_files(
    repo: &Path,
    includes: &[GlobPattern],
) -> Result<Vec<(String, PathBuf)>, AdapterError> {
    let mut out = Vec::new();
    walk_repo(repo, repo, includes, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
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
            "rust-axum: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, out)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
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
// Line mapping and citations
// ---------------------------------------------------------------------------

struct LineMap {
    line_starts: Vec<usize>,
    lines: Vec<String>,
}

impl LineMap {
    fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = Vec::new();
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(start);
                let mut end = idx;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(source[start..end].to_owned());
                start = idx + 1;
            }
        }
        if start < source.len() {
            line_starts.push(start);
            let mut end = source.len();
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
        }
        Self { line_starts, lines }
    }

    fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
        if self.lines.is_empty() {
            return Citation {
                file: file.to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.lines[start..=end].join("\n"),
        }
    }
}

// ---------------------------------------------------------------------------
// Function-definition index
// ---------------------------------------------------------------------------

struct FnDef {
    name: String,
    def_start: usize,
    def_end: usize,
    citation: Citation,
}

struct FileData {
    rel: String,
    source: String,
    lines: LineMap,
    fns: Vec<FnDef>,
}

#[derive(Clone, Copy)]
struct FnKey {
    file_idx: usize,
    fn_idx: usize,
}

fn build_fn_index(files: &[FileData]) -> HashMap<String, Vec<FnKey>> {
    let mut index: HashMap<String, Vec<FnKey>> = HashMap::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (fn_idx, def) in file.fns.iter().enumerate() {
            index
                .entry(def.name.clone())
                .or_default()
                .push(FnKey { file_idx, fn_idx });
        }
    }
    index
}

fn scan_fns(source: &str, lines: &LineMap, rel: &str) -> Vec<FnDef> {
    let bytes = source.as_bytes();
    let mut defs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "fn" {
                let name_start = skip_trivia_until(source, end, bytes.len());
                if name_start < bytes.len() && is_ident_start(bytes[name_start]) {
                    let name_end = scan_ident_end(source, name_start);
                    let name = source[name_start..name_end].to_owned();
                    let mut k = name_end;
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut open_brace = None;
                    while k < bytes.len() {
                        if let Some(next) = skip_noncode_at(source, k) {
                            k = next;
                            continue;
                        }
                        if k >= bytes.len() {
                            break;
                        }
                        match bytes[k] {
                            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                                open_brace = Some(k);
                                break;
                            }
                            b';' if paren_depth == 0 && bracket_depth == 0 => break,
                            b'(' => paren_depth += 1,
                            b')' => paren_depth = paren_depth.saturating_sub(1),
                            b'[' => bracket_depth += 1,
                            b']' => bracket_depth = bracket_depth.saturating_sub(1),
                            _ => {}
                        }
                        k = advance_char(source, k);
                    }
                    if let Some(open) = open_brace
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        let start_line = lines.line_index(i);
                        let end_line = lines.line_index(open);
                        let citation = lines.citation(rel, start_line, end_line);
                        defs.push(FnDef {
                            name,
                            def_start: i,
                            def_end: close + 1,
                            citation,
                        });
                        i = close + 1;
                        continue;
                    }
                    i = name_end;
                    continue;
                }
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    defs
}

// ---------------------------------------------------------------------------
// Route scanning
// ---------------------------------------------------------------------------

enum HandlerRef {
    Function(String),
    Inline(String),
    Unknown,
}

struct RouteCall {
    method: Method,
    path: String,
    is_fallback: bool,
    operation_citation: Citation,
    handler: HandlerRef,
}

struct RouteScan {
    routes: Vec<RouteCall>,
    exclusions: Vec<AdapterExclusion>,
}

impl RouteScan {
    fn new() -> Self {
        Self {
            routes: Vec::new(),
            exclusions: Vec::new(),
        }
    }
}

struct MethodCall {
    method: Method,
    handler: HandlerRef,
    start: usize,
    end: usize,
}

fn scan_route_calls(source: &str, lines: &LineMap, rel: &str) -> RouteScan {
    let method_router_vars = scan_method_router_vars(source);
    let bytes = source.as_bytes();
    let mut scan = RouteScan::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i);
            if &source[i..ident_end] == "macro_rules" {
                // A `macro_rules!` token tree is a template, not routes.
                let bang = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(bang) == Some(&b'!') {
                    let name_end =
                        scan_ident_end(source, skip_trivia_until(source, bang + 1, bytes.len()));
                    let open = skip_trivia_until(source, name_end, bytes.len());
                    if bytes.get(open) == Some(&b'{')
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        i = close + 1;
                        continue;
                    }
                }
            }
            i = ident_end;
            continue;
        }
        if bytes[i] == b'.' {
            let ident_start = i + 1;
            let ident_end = scan_ident_end(source, ident_start);
            let ident = &source[ident_start..ident_end];
            if matches!(
                ident,
                "route" | "route_service" | "fallback" | "fallback_service" | "merge"
            ) {
                let after = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    match ident {
                        "route" => {
                            let parsed = parse_route_call(
                                source,
                                lines,
                                rel,
                                i,
                                after,
                                close,
                                &method_router_vars,
                            );
                            scan.routes.extend(parsed.routes);
                            scan.exclusions.extend(parsed.exclusions);
                            i = close + 1;
                            continue;
                        }
                        "route_service" => {
                            if let Some(path) = parse_call_path(source, after, close) {
                                scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    path,
                                    REASON_ROUTE_SERVICE,
                                ));
                            }
                            i = close + 1;
                            continue;
                        }
                        "fallback" | "fallback_service" => {
                            if let Some(call) =
                                parse_fallback_call(source, lines, rel, i, after, close)
                            {
                                scan.routes.push(call);
                            } else {
                                scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    FALLBACK_PATH,
                                    REASON_OPERATION_SPAN_CAP,
                                ));
                            }
                            i = close + 1;
                            continue;
                        }
                        "merge" => {
                            // Keep scanning inside the merged router expression so
                            // inline `Router::new().route(...)` arguments are seen;
                            // routes in separately defined merged routers are found
                            // by their own file scans and deduped by route_key.
                            i = after + 1;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            i = if ident_end > ident_start {
                ident_end
            } else {
                i + 1
            };
            continue;
        }
        i = advance_char(source, i);
    }
    scan
}

fn parse_call_path(source: &str, open: usize, close: usize) -> Option<String> {
    let pos = skip_trivia_until(source, open + 1, close);
    let (path, _) = parse_string_literal_at(source, pos, close)?;
    is_valid_route_path(&path).then_some(path)
}

fn parse_route_call(
    source: &str,
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    open: usize,
    close: usize,
    method_router_vars: &HashMap<String, Vec<Method>>,
) -> RouteScan {
    let mut result = RouteScan::new();
    let args_end = close;
    let mut pos = skip_trivia_until(source, open + 1, args_end);
    let path_pos = pos;
    let Some((path, after_literal)) = parse_string_literal_at(source, pos, args_end) else {
        return result;
    };
    if !is_valid_route_path(&path) {
        return result;
    }
    pos = skip_trivia_until(source, after_literal, args_end);
    if pos >= args_end || source.as_bytes()[pos] != b',' {
        return result;
    }
    let methods_start = pos + 1;
    let method_calls = parse_method_calls(source, methods_start, args_end);
    if method_calls.is_empty() {
        let expr_start = skip_trivia_until(source, methods_start, args_end);
        if expr_start >= args_end {
            return result;
        }
        if let Some(methods) = parse_simple_ident(source, expr_start, args_end)
            .and_then(|name| method_router_vars.get(&name).cloned())
        {
            for method in methods {
                result.exclusions.push(AdapterExclusion::new(
                    method,
                    path.clone(),
                    REASON_METHOD_ROUTER_VARIABLE,
                ));
            }
        } else {
            result.exclusions.push(AdapterExclusion::new(
                Method::Get,
                path,
                REASON_UNRESOLVED_METHOD_ROUTER,
            ));
        }
        return result;
    }
    // A hashed raw-string path (`r#"..."#`) is truncated by the fail-closed
    // comment stripper used by the anchor gate, so it can never anchor.
    let hashed_raw_path = hashed_raw_string_prefix(&source[path_pos..]);
    for call in method_calls {
        if hashed_raw_path {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_OPERATION_ANCHOR_UNAVAILABLE,
            ));
            continue;
        }
        let Some(operation_citation) =
            select_operation_citation(lines, rel, dot_start, close, path_pos, &call, &path)
        else {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_OPERATION_SPAN_CAP,
            ));
            continue;
        };
        result.routes.push(RouteCall {
            method: call.method,
            path: path.clone(),
            is_fallback: false,
            operation_citation,
            handler: call.handler,
        });
    }
    result
}

fn select_operation_citation(
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    close: usize,
    path_pos: usize,
    call: &MethodCall,
    path: &str,
) -> Option<Citation> {
    let dot_line = lines.line_index(dot_start);
    let close_line = lines.line_index(close);
    if close_line.saturating_sub(dot_line) <= MAX_SPAN_LINE_DIFF as usize {
        return Some(lines.citation(rel, dot_line, close_line));
    }
    let path_line = lines.line_index(path_pos);
    let method_start_line = lines.line_index(call.start);
    let method_end_line = lines.line_index(call.end.saturating_sub(1));
    let candidates = [
        (dot_line, method_end_line),
        (path_line, method_end_line),
        (path_line, close_line),
        (method_start_line, method_end_line),
        (method_start_line, close_line),
    ];
    for (start, end) in candidates {
        if end >= start && end - start <= MAX_SPAN_LINE_DIFF as usize {
            let citation = lines.citation(rel, start, end);
            if citation_anchors(&citation, call.method, path) {
                return Some(citation);
            }
        }
    }
    None
}

/// Whether `text` starts with a raw-string prefix carrying `#` delimiters
/// (`r#"`, `br##"`, ...). Such paths are cut by the fail-closed comment
/// stripper and can never pass the operation anchor gate.
fn hashed_raw_string_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if matches!(bytes.get(i), Some(b'b' | b'c')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return false;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    hashes > 0 && bytes.get(i) == Some(&b'"')
}

fn citation_anchors(citation: &Citation, method: Method, path: &str) -> bool {
    let stripped = strip_comments(&citation.snippet, true);
    operation_anchor_matches(&stripped, method.as_str(), path)
}

fn parse_fallback_call(
    source: &str,
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    open: usize,
    close: usize,
) -> Option<RouteCall> {
    let operation_citation =
        lines.citation(rel, lines.line_index(dot_start), lines.line_index(close));
    if !citation_anchors(&operation_citation, Method::Get, FALLBACK_PATH) {
        return None;
    }
    Some(RouteCall {
        method: Method::Get,
        path: FALLBACK_PATH.to_owned(),
        is_fallback: true,
        operation_citation,
        handler: parse_handler(source, open + 1, close),
    })
}

fn parse_simple_ident(source: &str, start: usize, end: usize) -> Option<String> {
    let start = skip_trivia_until(source, start, end);
    if start >= end || !is_ident_start(source.as_bytes()[start]) {
        return None;
    }
    let ident_end = scan_ident_end(source, start).min(end);
    let rest = skip_trivia_until(source, ident_end, end);
    (rest == end).then(|| source[start..ident_end].to_owned())
}

fn scan_method_router_vars(source: &str) -> HashMap<String, Vec<Method>> {
    let bytes = source.as_bytes();
    let mut vars = HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "let"
                && let Some((name, expr_start, expr_end)) = parse_let_binding(source, end)
            {
                let calls = parse_method_calls(source, expr_start, expr_end);
                if !calls.is_empty() {
                    let mut methods = Vec::new();
                    for call in calls {
                        if !methods.contains(&call.method) {
                            methods.push(call.method);
                        }
                    }
                    vars.insert(name, methods);
                }
                i = expr_end.saturating_add(1).max(end);
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    vars
}

fn parse_let_binding(source: &str, let_end: usize) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, let_end, bytes.len());
    if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
        return None;
    }
    let mut name_end = scan_ident_end(source, pos);
    if &source[pos..name_end] == "mut" {
        pos = skip_trivia_until(source, name_end, bytes.len());
        if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
            return None;
        }
        name_end = scan_ident_end(source, pos);
    }
    let name = source[pos..name_end].to_owned();

    let mut k = name_end;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut eq_pos = None;
    while k < bytes.len() {
        if let Some(next) = skip_noncode_at(source, k) {
            k = next;
            continue;
        }
        if k >= bytes.len() {
            break;
        }
        match bytes[k] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b';' if paren == 0 && bracket == 0 && brace == 0 => break,
            b'=' if paren == 0 && bracket == 0 && brace == 0 => {
                let prev = if k > 0 { bytes[k - 1] } else { 0 };
                let next = bytes.get(k + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq_pos = Some(k);
                    break;
                }
            }
            _ => {}
        }
        k = advance_char(source, k);
    }
    let eq_pos = eq_pos?;
    let expr_start = eq_pos + 1;
    let mut m = expr_start;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut expr_end = bytes.len();
    while m < bytes.len() {
        if let Some(next) = skip_noncode_at(source, m) {
            m = next;
            continue;
        }
        if m >= bytes.len() {
            break;
        }
        match bytes[m] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => {
                if brace == 0 {
                    expr_end = m;
                    break;
                }
                brace -= 1;
            }
            b';' if paren == 0 && bracket == 0 && brace == 0 => {
                expr_end = m;
                break;
            }
            _ => {}
        }
        m = advance_char(source, m);
    }
    Some((name, expr_start, expr_end))
}

fn parse_method_calls(source: &str, start: usize, end: usize) -> Vec<MethodCall> {
    let bytes = source.as_bytes();
    let mut calls = Vec::new();
    let mut i = start;
    let mut depth = 0usize;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            let ident = &source[i..ident_end];
            if depth == 0
                && let Some(method) = routing_method(ident)
            {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    && close < end
                {
                    calls.push(MethodCall {
                        method,
                        handler: parse_handler(source, after + 1, close),
                        start: i,
                        end: close + 1,
                    });
                    i = close + 1;
                    continue;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    calls
}

fn routing_method(name: &str) -> Option<Method> {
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

fn parse_handler(source: &str, start: usize, end: usize) -> HandlerRef {
    let bytes = source.as_bytes();
    let start = skip_trivia_until(source, start, end);
    if start >= end {
        return HandlerRef::Unknown;
    }
    if bytes[start] == b'|'
        || starts_with_keyword(source, start, end, "move")
        || starts_with_keyword(source, start, end, "async")
    {
        return HandlerRef::Inline(source[start..end].to_owned());
    }
    if !is_ident_start(bytes[start]) {
        return HandlerRef::Unknown;
    }
    let first_end = scan_ident_end(source, start).min(end);
    let mut last = source[start..first_end].to_owned();
    let mut pos = skip_trivia_until(source, first_end, end);
    loop {
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            let after = skip_trivia_until(source, pos + 2, end);
            if after < end && bytes[after] == b'<' {
                return HandlerRef::Function(last);
            }
            if after >= end || !is_ident_start(bytes[after]) {
                return HandlerRef::Unknown;
            }
            let ident_end = scan_ident_end(source, after).min(end);
            last = source[after..ident_end].to_owned();
            pos = skip_trivia_until(source, ident_end, end);
            continue;
        }
        break;
    }
    if skip_trivia_until(source, pos, end) == end && !last.is_empty() {
        return HandlerRef::Function(last);
    }
    HandlerRef::Unknown
}

fn resolve_handler(
    files: &[FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    call: &RouteCall,
) -> (Transport, Citation) {
    if call.is_fallback {
        let citation = match &call.handler {
            HandlerRef::Function(name) => lookup_fn(files, fn_index, current_file, name)
                .map_or_else(
                    || call.operation_citation.clone(),
                    |(_, def)| def.citation.clone(),
                ),
            HandlerRef::Inline(_) | HandlerRef::Unknown => call.operation_citation.clone(),
        };
        return (Transport::StaticFallback, citation);
    }
    match &call.handler {
        HandlerRef::Function(name) => {
            if let Some((file_idx, def)) = lookup_fn(files, fn_index, current_file, name) {
                let file = &files[file_idx];
                let code = &file.source[def.def_start..def.def_end];
                (classify_transport(code), def.citation.clone())
            } else {
                (Transport::Http, call.operation_citation.clone())
            }
        }
        HandlerRef::Inline(code) => (classify_transport(code), call.operation_citation.clone()),
        HandlerRef::Unknown => (Transport::Http, call.operation_citation.clone()),
    }
}

fn lookup_fn<'a>(
    files: &'a [FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    name: &str,
) -> Option<(usize, &'a FnDef)> {
    let keys = fn_index.get(name)?;
    let key = keys
        .iter()
        .find(|key| key.file_idx == current_file)
        .or_else(|| keys.first())?;
    Some((key.file_idx, &files[key.file_idx].fns[key.fn_idx]))
}

fn classify_transport(code: &str) -> Transport {
    if contains_code_identifier(code, "Sse") || contains_outside_comments(code, "text/event-stream")
    {
        Transport::Sse
    } else if contains_code_identifier(code, "WebSocketUpgrade")
        || contains_code_identifier(code, "WebSocket")
        || contains_code_path(code, &["extract", "ws"])
    {
        Transport::Websocket
    } else {
        Transport::Http
    }
}

fn is_valid_route_path(path: &str) -> bool {
    !path.is_empty()
        && path.starts_with('/')
        && !path.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

// ---------------------------------------------------------------------------
// Lexical helpers: comments, strings, raw strings, char literals
// ---------------------------------------------------------------------------

fn advance_char(source: &str, index: usize) -> usize {
    index + source[index..].chars().next().map_or(1, char::len_utf8)
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn scan_ident_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    end
}

fn skip_noncode_at(source: &str, index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if index >= bytes.len() {
        return None;
    }
    if bytes[index] == b'/' {
        if bytes.get(index + 1) == Some(&b'/') {
            return Some(skip_line_comment(source, index));
        }
        if bytes.get(index + 1) == Some(&b'*') {
            return Some(skip_block_comment(source, index));
        }
    }
    if let Some((_, _, after)) = raw_string_bounds(source, index, bytes.len()) {
        return Some(after);
    }
    if bytes[index] == b'"' {
        return Some(skip_normal_string(source, index));
    }
    if (bytes[index] == b'b' || bytes[index] == b'c') && bytes.get(index + 1) == Some(&b'"') {
        return Some(skip_normal_string(source, index + 1));
    }
    if bytes[index] == b'\'' {
        return rust_char_literal_end(source, index);
    }
    None
}

fn skip_line_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = index + 2;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_block_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = index;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn skip_normal_string(source: &str, quote_index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = advance_char(source, i);
            }
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn raw_string_bounds(source: &str, pos: usize, limit: usize) -> Option<(usize, usize, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    let r_pos = match bytes[pos] {
        b'r' => pos,
        b'b' | b'c' if bytes.get(pos + 1) == Some(&b'r') => pos + 1,
        _ => return None,
    };
    if r_pos >= limit {
        return None;
    }
    let mut q = r_pos + 1;
    let mut hashes = 0usize;
    while q < limit && bytes[q] == b'#' {
        hashes += 1;
        q += 1;
    }
    if q >= limit || bytes[q] != b'"' {
        return None;
    }
    let content_start = q + 1;
    let mut j = content_start;
    while j < limit {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut matched = 0usize;
            while matched < hashes && k < limit && bytes.get(k) == Some(&b'#') {
                matched += 1;
                k += 1;
            }
            if matched == hashes {
                return Some((content_start, j, k));
            }
        }
        j = advance_char(source, j);
    }
    None
}

fn rust_char_literal_end(source: &str, quote_index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    let first = *bytes.get(i)?;
    if first == b'\'' || first == b'\n' {
        return None;
    }
    if first == b'\\' {
        i += 1;
        let escape = *bytes.get(i)?;
        match escape {
            b'u' => {
                i += 1;
                if bytes.get(i) != Some(&b'{') {
                    return None;
                }
                i += 1;
                while i < bytes.len() && bytes[i] != b'}' {
                    if bytes[i] == b'\n' || bytes[i] == b'\'' {
                        return None;
                    }
                    i += 1;
                }
                if bytes.get(i) != Some(&b'}') {
                    return None;
                }
                i += 1;
            }
            b'x' => {
                i += 1;
                for _ in 0..2 {
                    let byte = *bytes.get(i)?;
                    if !byte.is_ascii_hexdigit() {
                        return None;
                    }
                    i += 1;
                }
            }
            _ => {
                i = advance_char(source, i);
            }
        }
    } else {
        i = advance_char(source, i);
    }
    if bytes.get(i) == Some(&b'\'') {
        Some(i + 1)
    } else {
        None
    }
}

fn skip_trivia_until(source: &str, mut index: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    while index < end {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < end {
            if bytes[index + 1] == b'/' {
                index = skip_line_comment(source, index).min(end);
                continue;
            }
            if bytes[index + 1] == b'*' {
                index = skip_block_comment(source, index).min(end);
                continue;
            }
        }
        break;
    }
    index
}

fn find_matching_delim(source: &str, open: usize, open_byte: u8, close_byte: u8) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == open_byte {
            depth += 1;
        } else if bytes[i] == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i = advance_char(source, i);
    }
    None
}

fn parse_string_literal_at(source: &str, pos: usize, limit: usize) -> Option<(String, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    if let Some((content_start, content_end, after)) = raw_string_bounds(source, pos, limit) {
        return Some((source[content_start..content_end].to_owned(), after));
    }
    let quote_index = if bytes[pos] == b'"' {
        pos
    } else if (bytes[pos] == b'b' || bytes[pos] == b'c') && bytes.get(pos + 1) == Some(&b'"') {
        pos + 1
    } else {
        return None;
    };
    let mut out = String::new();
    let mut i = quote_index + 1;
    while i < limit {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i >= limit {
                    return None;
                }
                match bytes[i] {
                    b'"' => {
                        out.push('"');
                        i += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        i += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        i += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        i += 1;
                    }
                    b't' => {
                        out.push('\t');
                        i += 1;
                    }
                    b'0' => {
                        out.push('\0');
                        i += 1;
                    }
                    b'\n' => {
                        i += 1;
                        while i < limit && (bytes[i] == b' ' || bytes[i] == b'\t') {
                            i += 1;
                        }
                    }
                    b'u' => {
                        if bytes.get(i + 1) != Some(&b'{') {
                            return None;
                        }
                        i += 2;
                        let mut value = 0u32;
                        let mut digits = 0usize;
                        while i < limit && bytes[i] != b'}' {
                            let digit = hex_digit(bytes[i])?;
                            value = value.checked_mul(16)?.checked_add(u32::from(digit))?;
                            digits += 1;
                            i += 1;
                        }
                        if i >= limit || digits == 0 {
                            return None;
                        }
                        out.push(char::from_u32(value)?);
                        i += 1;
                    }
                    b'x' => {
                        let high = *bytes.get(i + 1)?;
                        let low = *bytes.get(i + 2)?;
                        if i + 2 >= limit {
                            return None;
                        }
                        let value = hex_digit(high)? * 16 + hex_digit(low)?;
                        out.push(char::from_u32(u32::from(value))?);
                        i += 3;
                    }
                    _ => {
                        let next = advance_char(source, i);
                        out.push_str(&source[i..next]);
                        i = next;
                    }
                }
            }
            b'"' => return Some((out, i + 1)),
            _ => {
                let next = advance_char(source, i);
                out.push_str(&source[i..next]);
                i = next;
            }
        }
    }
    None
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn starts_with_keyword(source: &str, start: usize, end: usize, keyword: &str) -> bool {
    let keyword_end = start + keyword.len();
    if keyword_end > end {
        return false;
    }
    source.get(start..keyword_end) == Some(keyword)
        && (keyword_end == end
            || !source
                .as_bytes()
                .get(keyword_end)
                .is_some_and(|byte| is_ident_continue(*byte)))
}

fn contains_code_identifier(source: &str, target: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == target {
                return true;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    false
}

fn contains_code_substring(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

fn contains_code_path(source: &str, segments: &[&str]) -> bool {
    let Some(first_segment) = segments.first() else {
        return false;
    };
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut matched = 0usize;
    let mut need_sep = false;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if need_sep {
            if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                i += 2;
                need_sep = false;
                continue;
            }
            matched = 0;
            need_sep = false;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            let ident = &source[i..end];
            if ident == segments[matched] {
                matched += 1;
            } else if ident == *first_segment {
                matched = 1;
            } else {
                matched = 0;
            }
            if matched == segments.len() {
                return true;
            }
            if matched > 0 {
                need_sep = true;
            }
            i = end;
            continue;
        }
        matched = 0;
        need_sep = false;
        i = advance_char(source, i);
    }
    false
}

fn contains_outside_comments(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'/') {
                i = skip_line_comment(source, i);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'*') {
                i = skip_block_comment(source, i);
                continue;
            }
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::*;
    use crate::core::discovery::DiscoverySource;
    use crate::core::evidence::ElementKind;
    use crate::core::fragment::{Citation, SourceKind};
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
        RustAxumAdapter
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
                    .map(|r| format!("{} {}", r.method.as_str(), r.path))
                    .collect();
                panic!("missing route {} {path}; found {found:?}", method.as_str())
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

    fn route_pairs(discovery: &AdapterDiscovery) -> Vec<(Method, String)> {
        let mut pairs: Vec<(Method, String)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.clone()))
            .collect();
        pairs.sort_by_key(|(method, path)| (method.rank(), path.clone()));
        pairs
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
                    .map(|e| format!("{} {} ({})", e.method.as_str(), e.path, e.reason))
                    .collect();
                panic!(
                    "missing exclusion {} {path}; found {found:?}",
                    method.as_str()
                )
            })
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

    #[test]
    fn detect_finds_axum_dependency_or_router_usage() {
        let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
        assert!(!RustAxumAdapter.detect(&empty));

        let (_dir, cargo_repo) = write_repo(&[(
            "Cargo.toml",
            "[package]\nname = \"x\"\n\n[dependencies]\naxum = { version = \"0.8\" }\n",
        )]);
        assert!(RustAxumAdapter.detect(&cargo_repo));

        let (_dir, nested_cargo) =
            write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(RustAxumAdapter.detect(&nested_cargo));

        let (_dir, workspace_dep) =
            write_repo(&[("Cargo.toml", "[workspace.dependencies]\naxum = \"0.8\"\n")]);
        assert!(RustAxumAdapter.detect(&workspace_dep));

        let (_dir, dotted_dep) =
            write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum.workspace = true\n")]);
        assert!(RustAxumAdapter.detect(&dotted_dep));

        let (_dir, rs_repo) = write_repo(&[(
            "src/main.rs",
            "use axum::{Router, routing::get};\nfn router() -> Router { Router::new().route(\"/x\", get(h)) }\n",
        )]);
        assert!(RustAxumAdapter.detect(&rs_repo));

        let (_dir, axum_path_repo) = write_repo(&[(
            "src/main.rs",
            "fn route() -> axum::Router { axum::Router::new() }\n",
        )]);
        assert!(RustAxumAdapter.detect(&axum_path_repo));

        let (_dir, non_axum) = write_repo(&[
            ("Cargo.toml", "[dependencies]\nserde = \"1\"\n"),
            ("src/lib.rs", "pub fn helper() -> u32 { 1 }\n"),
        ]);
        assert!(!RustAxumAdapter.detect(&non_axum));

        // Dependency-key false positives: exact key `axum` only.
        let (_dir, my_axum) = write_repo(&[(
            "Cargo.toml",
            "[dependencies]\nmy_axum = \"0.8\"\naxum_extra = \"0.1\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&my_axum));
        let (_dir, my_axum_table) =
            write_repo(&[("Cargo.toml", "[dependencies.my_axum]\nversion = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&my_axum_table));

        // Identifier-boundary false positives in Rust source.
        let (_dir, axum_extra) = write_repo(&[(
            "src/main.rs",
            "use axum_extra::Router;\nfn f() { my_axum::routing::get(h); }\n",
        )]);
        assert!(!RustAxumAdapter.detect(&axum_extra));
        let (_dir, commented_use) =
            write_repo(&[("src/main.rs", "// use axum::Router;\nfn f() {}\n")]);
        assert!(!RustAxumAdapter.detect(&commented_use));

        // Bounded/skipped directories: vendor, node_modules, hidden, target,
        // and trees beyond the depth cap are not probed.
        let (_dir, vendor) = write_repo(&[(
            "vendor/crate/Cargo.toml",
            "[dependencies]\naxum = \"0.8\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&vendor));
        let (_dir, node_modules) = write_repo(&[(
            "node_modules/pkg/Cargo.toml",
            "[dependencies]\naxum = \"0.8\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&node_modules));
        let (_dir, git_dir) =
            write_repo(&[(".git/crate/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&git_dir));
        let mut deep = "deep".to_owned();
        for _ in 0..=MAX_DETECT_DEPTH {
            deep.push_str("/d");
        }
        deep.push_str("/Cargo.toml");
        let (_dir, too_deep) = write_repo(&[(&deep, "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&too_deep));
    }

    #[test]
    fn detect_bounds_number_of_source_files_read() {
        let dir = tempdir().expect("tempdir");
        for index in 0..MAX_DETECT_FILES {
            let name = format!("a{index:04}.rs");
            fs::write(dir.path().join(name), "pub fn helper() {}\n").expect("write file");
        }
        fs::write(dir.path().join("zzzz_axum.rs"), "use axum::Router;\n").expect("write axum file");
        assert!(!RustAxumAdapter.detect(dir.path()));
    }

    #[test]
    fn scanner_handles_multiline_chained_nested_raw_strings_and_comments() {
        let source = r##"use axum::{Router, routing::{delete, get, post}};

fn build() -> Router {
    let _ = Router::new()
        .route("/api/runs", get(get_runs).post(post_run))
        .route(
            "/api/operator/presets/{name}",
            delete(delete_operator_preset),
        )
        .route(
            "/api/chain",
            get(chain_get)
                .post(chain_post)
                .patch(chain_patch),
        )
        .route(
            "/api/complex",
            get(complex_handler).post(
                // comment with ) and .route("/fake", get(fake))
                handler_with(/* ) */ "string ) .route(\"/fake\"", raw(r#" ) .route("/fake2") "#)),
            ),
        )
        .route(r#"/api/raw"#, get(raw_handler))
        .route("/api/comment", get(comment_handler) /* .route("/fake3", get(x)) */)
        .route("/api/not-route", axum::routing::get(routing_handler));
}
// .route("/in-comment", get(fake))
const _: &str = ".route(\"/in-string\", get(fake))";
macro_rules! template {
    () => {
        Router::new().route("/api/macro-template", get(macro_handler))
    };
}

async fn get_runs() {}
async fn post_run(
    State(st): State<AppState>,
    Json(req): Json<CreateRunRequest>,
) -> Result<Json<RunSummary>, ApiError> {
    let _ = (st, req);
    todo!()
}
async fn delete_operator_preset(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Json<serde_json::Value> {
    let _ = (st, name);
    todo!()
}
async fn chain_get() {}
async fn chain_post() {}
async fn chain_patch() {}
async fn complex_handler() {}
fn handler_with(_: &str, _: &str) {}
fn raw(_: &str) {}
async fn raw_handler() {}
async fn comment_handler() {}
async fn routing_handler() {}
"##;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        // `r#"/api/raw"#` is discovered but cannot anchor through the
        // fail-closed comment stripper, so it is reported as an exclusion.
        let raw_exclusion = find_exclusion(&discovery, Method::Get, "/api/raw");
        assert_eq!(raw_exclusion.reason, REASON_OPERATION_ANCHOR_UNAVAILABLE);

        let pairs = route_pairs(&discovery);
        let expected = vec![
            (Method::Get, "/api/chain".to_owned()),
            (Method::Get, "/api/comment".to_owned()),
            (Method::Get, "/api/complex".to_owned()),
            (Method::Get, "/api/not-route".to_owned()),
            (Method::Get, "/api/runs".to_owned()),
            (Method::Post, "/api/chain".to_owned()),
            (Method::Post, "/api/complex".to_owned()),
            (Method::Post, "/api/runs".to_owned()),
            (Method::Patch, "/api/chain".to_owned()),
            (Method::Delete, "/api/operator/presets/{name}".to_owned()),
        ];
        assert_eq!(pairs, expected);

        // No fake routes from strings, comments or macro templates.
        for route in &discovery.routes {
            assert!(!route.path.starts_with("/fake"), "{route:?}");
            assert_ne!(route.path, "/in-comment");
            assert_ne!(route.path, "/api/macro-template");
            assert_ne!(route.path, "/in-string");
        }

        // Every citation points at exact source lines within the span cap.
        for route in &discovery.routes {
            assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
            assert_citation_matches(&repo, &route.operation_citation);
            assert_citation_matches(&repo, &route.handler_citation);
        }

        // Chained methods share the route declaration citation.
        let get_runs = find_route(&discovery, Method::Get, "/api/runs");
        let post_run = find_route(&discovery, Method::Post, "/api/runs");
        assert_eq!(get_runs.operation_citation, post_run.operation_citation);
        assert!(
            get_runs
                .operation_citation
                .snippet
                .contains(".route(\"/api/runs\", get(get_runs).post(post_run))")
        );
        assert!(
            post_run
                .handler_citation
                .snippet
                .contains("async fn post_run(")
        );
        assert!(
            post_run
                .handler_citation
                .snippet
                .contains("Json(req): Json<CreateRunRequest>")
        );

        // Multiline route cites its full declaration span.
        let delete = find_route(&discovery, Method::Delete, "/api/operator/presets/{name}");
        assert!(
            delete
                .operation_citation
                .snippet
                .contains("\"/api/operator/presets/{name}\"")
        );
        assert!(
            delete
                .operation_citation
                .snippet
                .contains("delete(delete_operator_preset)")
        );
        assert_eq_line_diff(&delete.operation_citation, 3);
        assert!(
            delete
                .handler_citation
                .snippet
                .contains("async fn delete_operator_preset(")
        );

        // Non-hashed raw-string paths still resolve handler citations.
        let not_route = find_route(&discovery, Method::Get, "/api/not-route");
        assert!(
            not_route
                .handler_citation
                .snippet
                .contains("async fn routing_handler()")
        );

        // Unknown/complex handler expression falls back to the route citation.
        let complex_post = find_route(&discovery, Method::Post, "/api/complex");
        assert_eq!(
            complex_post.handler_citation,
            complex_post.operation_citation
        );
    }

    fn assert_eq_line_diff(citation: &Citation, expected_diff: u32) {
        assert_eq!(citation.end_line - citation.start_line, expected_diff);
    }

    #[test]
    fn citation_gate_accepts_normal_routes_and_long_routes_fail_closed() {
        let normal_source = "\
use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route(\"/api/normal\", get(normal_handler))
}
async fn normal_handler() {}
";
        let (_dir, repo) = write_repo(&[("src/server.rs", normal_source)]);
        let discovery = discover(&repo, &[]);
        let normal = find_route(&discovery, Method::Get, "/api/normal");
        assert_citation_matches(&repo, &normal.operation_citation);
        assert_operation_citation_passes_gate(&repo, normal);

        // Methods are far from the path line, so no <=16-line window can
        // include both path and method: fail closed with an exclusion.
        let mut route = String::from(
            "use axum::{Router, routing::get};\nfn build() -> Router {\n    Router::new()\n        .route(\n            \"/api/long\",\n",
        );
        for n in 0..20 {
            route.push_str(&format!("            // filler line {n}\n"));
        }
        route.push_str(
            "            get(long_handler).post(long_handler),\n        )\n}\nasync fn long_handler() {}\n",
        );
        // Methods near the path, but filler lines before the closing paren
        // still push the complete declaration past the span cap.
        route.push_str(
            "\nfn build_other() -> Router {\n    Router::new().route(\n        \"/api/long2\",\n        get(long_handler),\n",
        );
        for n in 0..20 {
            route.push_str(&format!("        // trailing filler {n}\n"));
        }
        route.push_str("    )\n}\n");
        let (_dir, repo) = write_repo(&[("src/server.rs", &route)]);
        let discovery = discover(&repo, &[]);

        assert!(
            discovery
                .routes
                .iter()
                .all(|route| route.path != "/api/long" && route.path != "/api/long2")
        );
        for path in ["/api/long", "/api/long2"] {
            let exclusion = find_exclusion(&discovery, Method::Get, path);
            assert_eq!(exclusion.reason, REASON_OPERATION_SPAN_CAP);
        }
        let post_exclusion = find_exclusion(&discovery, Method::Post, "/api/long");
        assert_eq!(post_exclusion.reason, REASON_OPERATION_SPAN_CAP);
        // The unanchorable path+method window is indeed rejected by the gate.
        assert!(!operation_anchor_matches(
            "            \"/api/long2\",\n        get(long_handler),",
            "GET",
            "/api/long2"
        ));
    }

    #[test]
    fn transport_classification_covers_http_sse_websocket_and_fallbacks() {
        let source = r#"use axum::response::sse::Sse;
use axum::extract::ws::WebSocketUpgrade;

fn build() -> Router {
    Router::new()
        .route("/api/events", get(sse_handler))
        .route("/api/events2", get(ndjson_handler))
        .route("/ws/live", get(ws_handler))
        .route("/ws/contextual", get(contextual_ws_handler))
        .route("/api/plain", get(plain_handler))
        .route("/api/ws-var", get(status_handler))
        .route("/api/inline-sse", get(|| async { Sse::new(stream()) }))
        .route(
            "/api/inline-ws",
            get(move |ws: WebSocketUpgrade| async move { ws.on_upgrade(|_| async {}) }),
        )
        .fallback(static_fallback)
}

async fn sse_handler() -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    Sse::new(todo!())
}

async fn ndjson_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], "")
}

async fn ws_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|_| async {})
}

async fn contextual_ws_handler(_: axum::extract::ws::Message) {}

async fn plain_handler() -> Json<Value> {
    // Sse<...> and WebSocketUpgrade in comments do not classify.
    Json(json!({}))
}

async fn status_handler(ws: String) -> Json<Value> {
    let _ = ws;
    Json(json!({}))
}

async fn static_fallback() -> Response {
    todo!()
}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        let sse = find_route(&discovery, Method::Get, "/api/events");
        assert_eq!(sse.transport, Transport::Sse);
        assert!(
            sse.handler_citation
                .snippet
                .contains("async fn sse_handler(")
        );
        assert_citation_matches(&repo, &sse.handler_citation);

        let ndjson = find_route(&discovery, Method::Get, "/api/events2");
        assert_eq!(ndjson.transport, Transport::Sse);
        assert!(
            ndjson
                .handler_citation
                .snippet
                .contains("async fn ndjson_handler(")
        );

        let ws = find_route(&discovery, Method::Get, "/ws/live");
        assert_eq!(ws.transport, Transport::Websocket);
        assert!(ws.handler_citation.snippet.contains("async fn ws_handler("));

        let contextual_ws = find_route(&discovery, Method::Get, "/ws/contextual");
        assert_eq!(contextual_ws.transport, Transport::Websocket);

        let plain = find_route(&discovery, Method::Get, "/api/plain");
        assert_eq!(plain.transport, Transport::Http);
        assert!(
            plain
                .handler_citation
                .snippet
                .contains("async fn plain_handler(")
        );

        // A bare `ws` parameter/local is not a WebSocket signal.
        let ws_var = find_route(&discovery, Method::Get, "/api/ws-var");
        assert_eq!(ws_var.transport, Transport::Http);
        assert!(
            ws_var
                .handler_citation
                .snippet
                .contains("async fn status_handler(")
        );

        let inline_sse = find_route(&discovery, Method::Get, "/api/inline-sse");
        assert_eq!(inline_sse.transport, Transport::Sse);
        assert_eq!(inline_sse.handler_citation, inline_sse.operation_citation);

        let inline_ws = find_route(&discovery, Method::Get, "/api/inline-ws");
        assert_eq!(inline_ws.transport, Transport::Websocket);

        let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
        assert_eq!(fallback.transport, Transport::StaticFallback);
        assert!(
            fallback
                .operation_citation
                .snippet
                .contains(".fallback(static_fallback)")
        );
        assert!(
            fallback
                .handler_citation
                .snippet
                .contains("async fn static_fallback(")
        );
        assert_citation_matches(&repo, &fallback.operation_citation);
        assert_citation_matches(&repo, &fallback.handler_citation);
        assert_operation_citation_passes_gate(&repo, fallback);
    }

    #[test]
    fn unsupported_route_forms_emit_exclusions_and_fallback_service_routes() {
        let source = r#"use axum::{Router, routing::{get, post}};
fn build() -> Router {
    let method_router = get(get_item).post(post_item);
    Router::new()
        .route("/api/ok", get(ok))
        .route("/api/service", serve_service())
        .route("/api/var", method_router)
        .route("/api/unknown", unknown_router)
        .route_service("/operator", ServeFile::new("operator.html"))
        .fallback_service(serve_dir())
}
async fn ok() {}
async fn get_item() {}
async fn post_item() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        assert_eq!(
            route_pairs(&discovery),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/api/ok".to_owned()),
            ]
        );

        let route_service = find_exclusion(&discovery, Method::Get, "/operator");
        assert_eq!(route_service.reason, REASON_ROUTE_SERVICE);

        let service_router = find_exclusion(&discovery, Method::Get, "/api/service");
        assert_eq!(service_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

        let unknown_router = find_exclusion(&discovery, Method::Get, "/api/unknown");
        assert_eq!(unknown_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

        let get_var = find_exclusion(&discovery, Method::Get, "/api/var");
        assert_eq!(get_var.reason, REASON_METHOD_ROUTER_VARIABLE);
        let post_var = find_exclusion(&discovery, Method::Post, "/api/var");
        assert_eq!(post_var.reason, REASON_METHOD_ROUTER_VARIABLE);

        let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
        assert_eq!(fallback.transport, Transport::StaticFallback);
        assert!(
            fallback
                .operation_citation
                .snippet
                .contains(".fallback_service(serve_dir())")
        );
        assert_eq!(fallback.handler_citation, fallback.operation_citation);
        assert_citation_matches(&repo, &fallback.operation_citation);
        assert_operation_citation_passes_gate(&repo, fallback);
    }

    #[test]
    fn merge_is_detected_and_merged_router_routes_are_not_double_counted() {
        let main_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new()
        .route("/a", get(a))
        .fallback(fallback)
        .merge(other::router())
}
async fn a() {}
async fn fallback() {}
"#;
        let other_source = r#"use axum::{Router, routing::{get, post}};
pub fn router() -> Router {
    Router::new()
        .route("/a", get(a2))
        .route("/b", post(b))
        .merge(Router::new().route("/inline-merged", get(c)))
}
async fn a2() {}
async fn b() {}
async fn c() {}
"#;
        let (_dir, repo) =
            write_repo(&[("src/main.rs", main_source), ("src/other.rs", other_source)]);
        let discovery = discover(&repo, &[]);

        let pairs = route_pairs(&discovery);
        assert_eq!(
            pairs,
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/a".to_owned()),
                (Method::Get, "/inline-merged".to_owned()),
                (Method::Post, "/b".to_owned()),
            ]
        );
        assert_eq!(
            discovery
                .routes
                .iter()
                .filter(|route| route.path == FALLBACK_PATH)
                .count(),
            1
        );

        // The duplicate /a route keeps the first deterministic file's claim.
        let a = find_route(&discovery, Method::Get, "/a");
        assert_eq!(a.operation_citation.file, "src/main.rs");
        let b = find_route(&discovery, Method::Post, "/b");
        assert_eq!(b.operation_citation.file, "src/other.rs");
        let inline = find_route(&discovery, Method::Get, "/inline-merged");
        assert_eq!(inline.operation_citation.file, "src/other.rs");
    }

    #[test]
    fn includes_filter_globs_and_skip_target_and_hidden_dirs() {
        let source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/x", get(x)).fallback(fallback)
}
async fn x() {}
async fn fallback() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/api/routes.rs", source),
            ("src/web/routes.rs", source),
            ("target/generated/routes.rs", source),
            ("vendor/dep/src/routes.rs", source),
            ("node_modules/pkg/routes.rs", source),
            (".hidden/routes.rs", source),
            ("src/.hidden/routes.rs", source),
        ]);

        let all = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&all),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/x".to_owned()),
            ]
        );
        // Only the two non-hidden source files outside target/vendor/
        // node_modules were scanned: their duplicate routes collapse by
        // canonical route key.
        assert_eq!(all.routes.len(), 2);

        let only_api = discover(&repo, &[GlobPattern::new("src/api/**")]);
        assert_eq!(
            route_pairs(&only_api),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/x".to_owned()),
            ]
        );
        assert_eq!(
            only_api.routes[0].operation_citation.file,
            "src/api/routes.rs"
        );
        assert_eq!(
            only_api.routes[1].operation_citation.file,
            "src/api/routes.rs"
        );

        let only_web = discover(&repo, &[GlobPattern::new("src/web/*.rs")]);
        assert_eq!(only_web.routes.len(), 2);
        assert!(
            only_web
                .routes
                .iter()
                .all(|route| route.operation_citation.file == "src/web/routes.rs")
        );

        let none = discover(&repo, &[GlobPattern::new("crates/**/*.rs")]);
        assert!(none.routes.is_empty());
    }

    #[test]
    fn discover_reads_errors_cleanly() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        let err = RustAxumAdapter
            .discover(&missing, &[])
            .expect_err("missing repo must fail cleanly");
        assert!(err.to_string().contains("rust-axum"));
        assert!(err.to_string().contains("failed to read directory"));
    }
}
