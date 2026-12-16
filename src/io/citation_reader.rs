//! Repo-confined snippet reading and deterministic citation gate (rules 1–4).
//!
//! See `docs/implementation.md`, section 5 ("Citation Gate Rules").
//!
//! # Layer boundary
//!
//! This module owns every filesystem decision of the citation gate — repo
//! confinement, line-range validity, the anti-gaming span cap, snippet
//! normalization and comment stripping — and reduces them to the pure
//! booleans of [`CitationFacts`] so the Lean-mirrored decision functions in
//! `src/core/citation.rs` stay 100% pure and replayable against the formal
//! oracle.
//!
//! Rule 5 (element-aware anchor checks) is owned by the anchor layer (T3.3).
//! [`CitationReader::verify_citation`] is its extension point: it accepts an
//! [`AnchorPredicate`] evaluated over the comment-stripped text of the cited
//! span, so identifiers mentioned only in `//` or `#` comments never pass as
//! code evidence.
//!
//! # Snippet normalization contract (rule 3)
//!
//! Both the cited file and the submitted snippet are reduced to the same
//! normalized line form before comparison:
//!
//! - Content is split on `\n`. A single final line ending (LF or CRLF) does
//!   not create an extra empty line, so a snippet with or without a trailing
//!   newline matches the same span.
//! - Each line is trimmed of trailing ASCII whitespace (spaces, tabs and the
//!   `\r` of CRLF).
//! - The span `[start_line..=end_line]` matches when its normalized lines are
//!   identical, line for line, to the snippet's normalized lines.
//! - Empty content has zero lines: an empty file has no citable lines and an
//!   empty snippet never matches any span.
//!
//! # Comment stripping contract (rule 4)
//!
//! See [`strip_comments`] for the minimal fail-closed algorithm: each line is
//! cut at the earliest `//` or `#`, with the single exception of a balanced
//! line-leading Rust `serde` attribute in `.rs` files (so
//! `#[serde(rename = "...")]` stays anchor evidence). Over-stripping code or
//! string literals is deliberate; comment text never survives as code
//! evidence.

use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::core::citation::{CitationFacts, DropReason, SourceKind, VerifyResult, verify_element};

/// Anti-gaming span cap (blueprint §5 rule 2): `end_line - start_line` must
/// not exceed this value. A citation may therefore cover at most
/// `MAX_SPAN_LINE_DIFF + 1` = 16 consecutive lines, so a model cannot cite an
/// entire 300-line handler to smuggle a substring match.
pub const MAX_SPAN_LINE_DIFF: u32 = 15;

/// One code citation as submitted by an agent (blueprint §5 `DraftFragment`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Citation {
    /// Repo-relative file path exactly as cited (e.g. `sim/src/domain.rs`).
    pub file: String,
    /// First cited line, 1-based.
    pub start_line: u32,
    /// Last cited line, 1-based, inclusive.
    pub end_line: u32,
    /// The exact text the agent claims appears at `[start_line..=end_line]`.
    pub snippet: String,
}

/// Rule-5 anchor predicate, owned by the element-aware anchor layer (T3.3).
///
/// Receives the comment-stripped text of the cited span (normalized lines
/// joined with `\n`) and reports whether the expected element anchor matches.
pub type AnchorPredicate<'a> = &'a dyn Fn(&str) -> bool;

/// Errors returned while constructing a [`CitationReader`].
#[derive(Debug)]
pub enum CitationError {
    /// `repo_root` could not be canonicalized (missing or unreadable).
    RepoRootInvalid {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The canonicalized `repo_root` is not a directory.
    RepoRootNotDirectory { path: PathBuf },
}

impl fmt::Display for CitationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoRootInvalid { path, .. } => {
                write!(f, "repo root is missing or unreadable: {}", path.display())
            }
            Self::RepoRootNotDirectory { path } => {
                write!(f, "repo root is not a directory: {}", path.display())
            }
        }
    }
}

impl std::error::Error for CitationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RepoRootInvalid { source, .. } => Some(source),
            Self::RepoRootNotDirectory { .. } => None,
        }
    }
}

/// Concrete failure detail for one citation-gate rule, so the caller can log
/// the exact [`DropReason`] context required by blueprint §5.
///
/// The variants are ordered like the checks in
/// `core::citation::verify_element`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CitationFailure {
    /// The cited path is absolute (rule 1).
    AbsolutePath { cited: String },
    /// The cited path contains a `..` component (rule 1).
    ParentTraversal { cited: String },
    /// The cited path resolves through a symlink outside the repo root
    /// (rule 1).
    EscapingSymlink { cited: String, resolved: PathBuf },
    /// The cited path exists but is not a regular file (rule 1).
    NotARegularFile { resolved: PathBuf },
    /// The cited file does not exist, or a path component is missing or a
    /// symlink dangles (rule 1).
    FileMissing { cited: String },
    /// The cited file is repo-confined but could not be read (permissions).
    /// Fails closed at the `file_exists` stage so `drop_reason()` and the
    /// core gate agree on [`DropReason::FileMissing`].
    UnreadableFile { resolved: PathBuf, kind: ErrorKind },
    /// `1 <= start_line <= end_line <= total_lines` does not hold (rule 2).
    RangeInvalid {
        start_line: u32,
        end_line: u32,
        total_lines: usize,
    },
    /// `end_line - start_line` exceeds [`MAX_SPAN_LINE_DIFF`] (rule 2).
    SpanTooWide {
        start_line: u32,
        end_line: u32,
        diff: u32,
    },
    /// The snippet does not match the normalized span text (rule 3).
    SnippetMismatch { start_line: u32, end_line: u32 },
    /// The comment-stripped span does not contain the expected anchor
    /// (rule 5). The concrete expected-anchor detail is owned by the
    /// element-aware anchor layer.
    AnchorMismatch,
}

impl CitationFailure {
    /// The core [`DropReason`] this failure maps to.
    #[must_use]
    pub const fn drop_reason(&self) -> DropReason {
        match self {
            Self::AbsolutePath { .. }
            | Self::ParentTraversal { .. }
            | Self::EscapingSymlink { .. }
            | Self::NotARegularFile { .. }
            | Self::FileMissing { .. }
            | Self::UnreadableFile { .. } => DropReason::FileMissing,
            Self::RangeInvalid { .. } => DropReason::RangeInvalid,
            Self::SpanTooWide { .. } => DropReason::SpanTooWide,
            Self::SnippetMismatch { .. } => DropReason::SnippetMismatch,
            Self::AnchorMismatch => DropReason::AnchorMismatch,
        }
    }
}

impl fmt::Display for CitationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AbsolutePath { cited } => write!(f, "cited path is absolute: {cited}"),
            Self::ParentTraversal { cited } => {
                write!(f, "cited path escapes the repo root via '..': {cited}")
            }
            Self::EscapingSymlink { cited, resolved } => write!(
                f,
                "cited path '{cited}' resolves outside the repo root: {}",
                resolved.display()
            ),
            Self::NotARegularFile { resolved } => {
                write!(
                    f,
                    "cited path is not a regular file: {}",
                    resolved.display()
                )
            }
            Self::FileMissing { cited } => write!(f, "cited file does not exist: {cited}"),
            Self::UnreadableFile { resolved, kind } => write!(
                f,
                "cited file could not be read ({kind}): {}",
                resolved.display()
            ),
            Self::RangeInvalid {
                start_line,
                end_line,
                total_lines,
            } => write!(
                f,
                "invalid line range {start_line}..={end_line} for a file with {total_lines} lines"
            ),
            Self::SpanTooWide {
                start_line,
                end_line,
                diff,
            } => write!(
                f,
                "cited span {start_line}..={end_line} exceeds the anti-gaming cap \
                 (end_line - start_line = {diff} > {MAX_SPAN_LINE_DIFF})"
            ),
            Self::SnippetMismatch {
                start_line,
                end_line,
            } => write!(
                f,
                "snippet does not match lines {start_line}..={end_line} after normalization"
            ),
            Self::AnchorMismatch => write!(
                f,
                "cited span does not contain the expected element anchor after comment stripping"
            ),
        }
    }
}

/// The outcome of checking one citation: the pure [`CitationFacts`] for the
/// core gate plus the concrete [`CitationFailure`] detail for logging.
///
/// Invariant: `failure` is `None` if and only if every fact holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationCheck {
    /// Boolean facts consumed by `core::citation::verify_element`.
    pub facts: CitationFacts,
    /// Concrete detail for the first failing rule, if any.
    pub failure: Option<CitationFailure>,
}

impl CitationCheck {
    /// Whether every checked fact holds (including the anchor when
    /// [`CitationReader::verify_citation`] was used).
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    /// The core [`DropReason`] for this check, or `None` when it passed.
    ///
    /// Derived from the core gate (`core::citation::verify_element`) so the
    /// boolean facts remain the single source of truth. Debug builds also
    /// assert that the [`CitationFailure`] detail maps to the same reason, so
    /// the detail and the core gate cannot drift apart.
    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        let derived = match verify_element(SourceKind::LlmDraft, self.facts) {
            VerifyResult::Kept(_) => None,
            VerifyResult::Dropped(reason) => Some(reason),
        };
        debug_assert_eq!(
            derived,
            self.failure.as_ref().map(CitationFailure::drop_reason),
            "failure detail and core gate disagree for {self:?}"
        );
        derived
    }
}

/// Reads cited spans from a repository, enforcing citation-gate rules 1–4
/// (repo confinement, line range, span cap, snippet match) and hosting the
/// rule-5 anchor extension point.
#[derive(Debug, Clone)]
pub struct CitationReader {
    /// Canonicalized repo root; every cited path must resolve inside it.
    repo_root: PathBuf,
}

impl CitationReader {
    /// Create a reader confined to `repo_root`.
    ///
    /// The root is canonicalized once so symlink-escaping checks compare
    /// canonical paths, even when the root itself sits behind symlinks (as
    /// temp directories often do).
    pub fn new(repo_root: impl AsRef<Path>) -> Result<Self, CitationError> {
        let raw = repo_root.as_ref();
        let canonical = fs::canonicalize(raw).map_err(|source| CitationError::RepoRootInvalid {
            path: raw.to_path_buf(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(CitationError::RepoRootNotDirectory { path: canonical });
        }
        Ok(Self {
            repo_root: canonical,
        })
    }

    /// The canonicalized repo root every citation is confined to.
    #[must_use]
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Verify citation-gate rules 1–4 only (crate-internal test helper).
    ///
    /// `facts.anchor_matches` is reported as `true` when rules 1–4 pass
    /// because rule 5 is pending and owned by the element-aware anchor
    /// layer. To prevent callers from feeding these facts straight into
    /// `core::citation::verify_element` and silently keeping an `LlmDraft`
    /// without an anchor check, this method is test-only; real callers must
    /// go through [`Self::verify_citation`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn verify_facts(&self, citation: &Citation) -> CitationCheck {
        self.check(citation, None)
    }

    /// Verify the full citation gate: rules 1–4 plus the rule-5 anchor
    /// predicate over the comment-stripped span text.
    ///
    /// The predicate is only evaluated when rules 1–4 pass; a citation that
    /// already fails confinement, range, span cap or snippet comparison never
    /// reaches the anchor check.
    #[must_use]
    pub fn verify_citation(
        &self,
        citation: &Citation,
        anchor: AnchorPredicate<'_>,
    ) -> CitationCheck {
        self.check(citation, Some(anchor))
    }

    fn check(&self, citation: &Citation, anchor: Option<AnchorPredicate<'_>>) -> CitationCheck {
        // Rule 1: repo confinement (absolute paths, `..` traversal,
        // escaping symlinks, existence and regular-file check).
        let resolved = match self.confine(&citation.file) {
            Ok(resolved) => resolved,
            Err(failure) => {
                return CitationCheck {
                    facts: CitationFacts {
                        file_exists: false,
                        range_valid: false,
                        span_within_cap: false,
                        snippet_matches: false,
                        anchor_matches: false,
                    },
                    failure: Some(failure),
                };
            }
        };

        let content = match fs::read(&resolved) {
            Ok(content) => content,
            Err(error) => {
                return CitationCheck {
                    facts: CitationFacts {
                        file_exists: false,
                        range_valid: false,
                        span_within_cap: false,
                        snippet_matches: false,
                        anchor_matches: false,
                    },
                    failure: Some(CitationFailure::UnreadableFile {
                        resolved,
                        kind: error.kind(),
                    }),
                };
            }
        };

        // Rule 2: range validity and anti-gaming span cap.
        let file_lines = normalized_lines(&content);
        let total_lines = file_lines.len();
        let start = citation.start_line;
        let end = citation.end_line;
        let range_valid = start >= 1 && end >= start && end as usize <= total_lines;
        let span_within_cap = end >= start && end - start <= MAX_SPAN_LINE_DIFF;

        if !range_valid {
            return CitationCheck {
                facts: CitationFacts {
                    file_exists: true,
                    range_valid: false,
                    span_within_cap,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure: Some(CitationFailure::RangeInvalid {
                    start_line: start,
                    end_line: end,
                    total_lines,
                }),
            };
        }
        if !span_within_cap {
            return CitationCheck {
                facts: CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: false,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure: Some(CitationFailure::SpanTooWide {
                    start_line: start,
                    end_line: end,
                    diff: end - start,
                }),
            };
        }

        // Rule 3: snippet normalization and verbatim comparison.
        let span = &file_lines[(start - 1) as usize..end as usize];
        let snippet_lines = normalized_lines(citation.snippet.as_bytes());
        if span != snippet_lines.as_slice() {
            return CitationCheck {
                facts: CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: true,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure: Some(CitationFailure::SnippetMismatch {
                    start_line: start,
                    end_line: end,
                }),
            };
        }

        // Rule 5 extension point (owned by the anchor layer): evaluate the
        // anchor predicate over the comment-stripped span text. With no
        // predicate (rules 1–4 only) the fact is reported as `true`,
        // pending the caller-owned anchor check.
        let anchor_matches = match anchor {
            None => true,
            Some(predicate) => {
                let span_text = span
                    .iter()
                    .map(|line| String::from_utf8_lossy(line))
                    .collect::<Vec<_>>()
                    .join("\n");
                let is_rust = is_rust_path(&resolved);
                predicate(&strip_comments(&span_text, is_rust))
            }
        };
        CitationCheck {
            facts: CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches,
            },
            failure: if anchor_matches {
                None
            } else {
                Some(CitationFailure::AnchorMismatch)
            },
        }
    }

    /// Resolve a cited path to a canonical, repo-confined regular file
    /// (rule 1).
    ///
    /// Rejection order: absolute path, `..` component, missing path (or
    /// dangling symlink), symlink resolving outside the repo root
    /// (intermediate symlinked components included, because `canonicalize`
    /// resolves the whole chain), non-regular file.
    fn confine(&self, cited: &str) -> Result<PathBuf, CitationFailure> {
        let relative = Path::new(cited);
        if relative.is_absolute() {
            return Err(CitationFailure::AbsolutePath {
                cited: cited.to_owned(),
            });
        }
        if relative
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(CitationFailure::ParentTraversal {
                cited: cited.to_owned(),
            });
        }
        let joined = self.repo_root.join(relative);
        let resolved = fs::canonicalize(&joined).map_err(|_| CitationFailure::FileMissing {
            cited: cited.to_owned(),
        })?;
        if !resolved.starts_with(&self.repo_root) {
            return Err(CitationFailure::EscapingSymlink {
                cited: cited.to_owned(),
                resolved,
            });
        }
        // `resolved` is canonical, so this cannot be a symlink itself.
        if !resolved.is_file() {
            return Err(CitationFailure::NotARegularFile { resolved });
        }
        Ok(resolved)
    }
}

/// True when `path` is a Rust source file (`.rs`), selecting the Rust
/// comment-stripping rules (line-leading attribute preservation).
#[must_use]
pub fn is_rust_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("rs")
}

/// Strip `//` and `#` line comments from source text (rule 4), so identifiers
/// mentioned only in comments never pass anchor checks.
///
/// # Minimal fail-closed design
///
/// Comment text must never survive to anchor checks; over-stripping code or
/// string literals is acceptable and deliberate. There is no string, char,
/// lifetime or raw-string state machine. Each line is cut at the **earliest**
/// occurrence of `//` or `#`, with exactly one narrowly justified exception:
///
/// - **Rust (`.rs`, `is_rust = true`) line-leading `serde` attributes:** a
///   `#[serde(...)]` or `#![serde(...)]` that starts at line start (after
///   optional whitespace) and is bracket-balanced on the line is preserved,
///   respecting double-quoted strings inside the attribute so
///   `#[serde(rename = "foo")]` and `#[serde(rename = "a]b")]` survive as
///   anchor evidence (blueprint §5 accepts `#[serde(rename = "<name>")]` as
///   attribute anchor evidence). Outside those strings, any comment marker
///   (`//`, `/*`, `#`) disqualifies the line, so `#[serde( // comment )]`
///   cannot smuggle comment text inside a preserved attribute; the line is
///   then cut at its leading `#`. After the closing `]`, scanning continues
///   and the line is cut at any later `//` or `#`. Unbalanced attributes
///   (e.g. a multi-line `#[serde(`) are not preserved and are stripped at
///   their `#`. Non-`serde` attributes (`#[doc = "..."]`, `#[allow(...)]`,
///   `#[derive(...)]`) are stripped like comments, so doc text never passes
///   as an anchor.
/// - **Everything else** — `.rs` outside a line-leading `serde` attribute,
///   and every non-`.rs` file (Python `.py` included) — is cut at the
///   earliest `//` or `#` unconditionally.
///
/// Consequences, all in the fail-closed (over-stripping) direction:
///
/// - Comment markers inside string/char/raw-string literals truncate the
///   line: `"https://x"`, `r#"…"#`, `"a # b"`, `'#'` keep only the text
///   before the marker. A line ending in an unterminated quote can never hide
///   a later comment.
/// - Python `//` floor division truncates like a Rust comment.
/// - Rust `#` anywhere but a balanced line-leading `serde` attribute
///   (including other attributes, `#[...]` mid-line, raw strings, and Python
///   comments that start with `#[` or `#!`) is stripped.
/// - The kept prefix of a cut line has its trailing whitespace trimmed.
/// - Output preserves line positions: one line per input line, joined with
///   `\n`; fully commented lines become empty lines.
///
/// Callers should pass `is_rust_path(path)` for the cited file.
#[must_use]
pub fn strip_comments(source: &str, is_rust: bool) -> String {
    source
        .lines()
        .map(|line| strip_line(line, is_rust))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strip the first comment marker from a single line; see [`strip_comments`].
fn strip_line(line: &str, is_rust: bool) -> &str {
    if is_rust {
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        if let Some(attr_len) = rust_attribute_len(trimmed) {
            let after = &line[leading + attr_len..];
            let rest_len = earliest_marker(after).unwrap_or(after.len());
            return line[..leading + attr_len + rest_len].trim_ascii_end();
        }
    }
    match earliest_marker(line) {
        Some(cut) => line[..cut].trim_ascii_end(),
        None => line,
    }
}

/// Byte index of the earliest `//` or `#` in `text`, if any.
fn earliest_marker(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => return Some(i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Byte length of a bracket-balanced Rust `serde` attribute (`#[serde(...)]`
/// or `#![serde(...)]`) at the very start of `text`, or `None` otherwise.
///
/// Returns `None` when `text` does not start with a `serde` attribute, when
/// the attribute is not closed on this line, when a double-quoted string
/// inside it is unterminated, or when any comment marker (`//`, `/*`, `#`)
/// appears outside a double-quoted string — all of which make the caller
/// strip at the leading `#` (fail closed).
///
/// Double-quoted strings inside the attribute are skipped (honoring `\`
/// escapes) so `]` or markers inside `#[serde(rename = "a]b")]` do not close
/// the attribute early. Only `serde` attributes are preserved: non-`serde`
/// attributes (`#[doc = "..."]`, `#[allow(...)]`, `#[derive(...)]`) are
/// treated like comments so their text cannot pass as an anchor.
fn rust_attribute_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = if bytes.starts_with(b"#[serde(") {
        b"#[serde(".len()
    } else if bytes.starts_with(b"#![serde(") {
        b"#![serde(".len()
    } else {
        return None;
    };
    let mut depth = 1usize;
    let mut in_string = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            if byte == b'\\' {
                i += 2;
                continue;
            }
            if byte == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            // Any comment marker outside a string disqualifies the attribute.
            b'#' => return None,
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => return None,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split content into normalized lines for snippet comparison (rule 3);
/// see the module-level normalization contract.
///
/// Empty content has zero lines.
fn normalized_lines(content: &[u8]) -> Vec<&[u8]> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&[u8]> = content.split(|byte| *byte == b'\n').collect();
    // A final line ending does not create an extra empty line.
    if content.ends_with(b"\n") {
        lines.pop();
    }
    lines.iter().map(|line| line.trim_ascii_end()).collect()
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use tempfile::tempdir;

    use super::*;
    use crate::core::citation::{SourceKind, VerifyResult, verify_element};

    /// Four-line sample used by most range and snippet tests.
    const SAMPLE: &str = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";

    fn repo_with_file(relative: &str, contents: &str) -> (tempfile::TempDir, CitationReader) {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join(relative);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&file, contents).expect("write file");
        let reader = CitationReader::new(dir.path()).expect("new reader");
        (dir, reader)
    }

    fn cite(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: start,
            end_line: end,
            snippet: snippet.to_owned(),
        }
    }

    fn all_true() -> CitationFacts {
        CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches: true,
        }
    }

    fn strip_rs(source: &str) -> String {
        strip_comments(source, true)
    }

    fn strip_py(source: &str) -> String {
        strip_comments(source, false)
    }

    // ------------------------------------------------------------------
    // Rule 1: repo confinement.
    // ------------------------------------------------------------------

    #[test]
    fn new_canonicalizes_repo_root() {
        let (dir, reader) = repo_with_file("main.rs", SAMPLE);
        let expected = fs::canonicalize(dir.path()).expect("canonicalize repo root");
        assert_eq!(reader.repo_root(), expected.as_path());
    }

    #[test]
    fn new_rejects_missing_repo_root() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("nope");
        assert!(matches!(
            CitationReader::new(&missing),
            Err(CitationError::RepoRootInvalid { .. })
        ));
    }

    #[test]
    fn new_rejects_non_directory_repo_root() {
        let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
        assert!(matches!(
            CitationReader::new(dir.path().join("main.rs")),
            Err(CitationError::RepoRootNotDirectory { .. })
        ));
    }

    #[test]
    fn absolute_path_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("/etc/passwd", 1, 1, "root:x:0:0"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::AbsolutePath {
                cited: "/etc/passwd".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn parent_traversal_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        for cited in ["../secret.rs", "src/../main.rs", "a/b/../../c.rs"] {
            let check = reader.verify_facts(&cite(cited, 1, 1, "fn handler() {"));
            assert!(!check.facts.file_exists, "cited = {cited}");
            assert_eq!(
                check.failure,
                Some(CitationFailure::ParentTraversal {
                    cited: cited.to_owned()
                }),
                "cited = {cited}"
            );
        }
    }

    #[test]
    fn missing_file_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("gone.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "gone.rs".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn directory_is_not_a_regular_file() {
        let (_dir, reader) = repo_with_file("sub/nested.rs", SAMPLE);
        let check = reader.verify_facts(&cite("sub", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::NotARegularFile { .. })
        ));
    }

    #[test]
    fn empty_file_string_is_not_a_regular_file() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        // The empty path joins to the repo root directory itself.
        let check = reader.verify_facts(&cite("", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::NotARegularFile { .. })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    fn dot_prefixed_relative_path_accepted() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("./main.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn escaping_symlink_rejected() {
        let parent = tempdir().expect("tempdir");
        let repo = parent.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
        std::os::unix::fs::symlink("../secret.rs", repo.join("alias.rs")).expect("symlink");
        let reader = CitationReader::new(&repo).expect("new reader");

        let check = reader.verify_facts(&cite("alias.rs", 1, 1, "secret"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::EscapingSymlink {
                cited: "alias.rs".to_owned(),
                resolved: fs::canonicalize(parent.path().join("secret.rs")).expect("canonical")
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn in_repo_symlink_accepted() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        std::os::unix::fs::symlink("main.rs", _dir.path().join("alias.rs")).expect("symlink");

        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_facts(&cite("alias.rs", 1, 4, snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn in_repo_symlinked_directory_accepted() {
        let (_dir, reader) = repo_with_file("real/nested.rs", SAMPLE);
        std::os::unix::fs::symlink("real", _dir.path().join("link")).expect("symlink");

        let check = reader.verify_facts(&cite("link/nested.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn dangling_symlink_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        std::os::unix::fs::symlink("gone.rs", _dir.path().join("dangling.rs")).expect("symlink");

        let check = reader.verify_facts(&cite("dangling.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "dangling.rs".to_owned()
            })
        );
    }

    #[test]
    #[cfg(unix)]
    fn multi_hop_in_repo_symlink_chain_accepted() {
        let (_dir, reader) = repo_with_file("real.rs", SAMPLE);
        let root = _dir.path();
        std::os::unix::fs::symlink("real.rs", root.join("hop2.rs")).expect("symlink hop2");
        std::os::unix::fs::symlink("hop2.rs", root.join("hop1.rs")).expect("symlink hop1");

        let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "fn handler() {"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
    }

    #[test]
    #[cfg(unix)]
    fn multi_hop_escaping_symlink_chain_rejected() {
        let parent = tempdir().expect("tempdir");
        let repo = parent.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
        std::os::unix::fs::symlink("../secret.rs", repo.join("hop2.rs")).expect("symlink hop2");
        std::os::unix::fs::symlink("hop2.rs", repo.join("hop1.rs")).expect("symlink hop1");
        let reader = CitationReader::new(&repo).expect("new reader");

        let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "secret"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::EscapingSymlink { .. })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn symlink_loop_is_file_missing() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let root = _dir.path();
        std::os::unix::fs::symlink("loop_b.rs", root.join("loop_a.rs")).expect("symlink a");
        std::os::unix::fs::symlink("loop_a.rs", root.join("loop_b.rs")).expect("symlink b");

        let check = reader.verify_facts(&cite("loop_a.rs", 1, 1, "anything"));
        assert!(!check.facts.file_exists);
        assert_eq!(
            check.failure,
            Some(CitationFailure::FileMissing {
                cited: "loop_a.rs".to_owned()
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_file_fails_closed_and_agrees_with_core() {
        use std::os::unix::fs::PermissionsExt;

        let (_dir, reader) = repo_with_file("locked.rs", SAMPLE);
        let path = _dir.path().join("locked.rs");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        // Root ignores permission bits; skip the assertion in that case.
        if fs::read(&path).is_ok() {
            return;
        }

        let check = reader.verify_facts(&cite("locked.rs", 1, 1, "fn handler() {"));
        assert!(!check.facts.file_exists);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::UnreadableFile {
                kind: ErrorKind::PermissionDenied,
                ..
            })
        ));
        let reason = check.drop_reason();
        assert_eq!(reason, Some(DropReason::FileMissing));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Dropped(DropReason::FileMissing)
        );
        // Failure detail and core gate agree (debug_assert in drop_reason).
        assert_eq!(
            check.failure.as_ref().map(CitationFailure::drop_reason),
            reason
        );
    }

    // ------------------------------------------------------------------
    // Rule 2: line range and anti-gaming span cap.
    // ------------------------------------------------------------------

    #[test]
    fn valid_citation_passes_rules_1_to_4() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
        assert!(check.passed());
        assert_eq!(check.drop_reason(), None);
    }

    #[test]
    fn start_line_zero_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 0, 1, "fn handler() {"));
        assert!(check.facts.file_exists);
        assert!(!check.facts.range_valid);
        assert_eq!(
            check.failure,
            Some(CitationFailure::RangeInvalid {
                start_line: 0,
                end_line: 1,
                total_lines: 4,
            })
        );
    }

    #[test]
    fn start_after_end_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 3, 2, "anything"));
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid { total_lines: 4, .. })
        ));
    }

    #[test]
    fn end_beyond_total_lines_rejected() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 1, 5, "anything"));
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid {
                end_line: 5,
                total_lines: 4,
                ..
            })
        ));
        assert_eq!(check.drop_reason(), Some(DropReason::RangeInvalid));
    }

    #[test]
    fn empty_file_has_no_citable_lines() {
        let (_dir, reader) = repo_with_file("empty.rs", "");
        let check = reader.verify_facts(&cite("empty.rs", 1, 1, ""));
        assert!(check.facts.file_exists);
        assert!(!check.facts.range_valid);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::RangeInvalid { total_lines: 0, .. })
        ));
    }

    #[test]
    fn extreme_line_numbers_rejected_without_overflow() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        for (start, end) in [
            (u32::MAX, u32::MAX),
            (1, 0),
            (0, 0),
            (0, u32::MAX),
            (u32::MAX, 0),
        ] {
            let check = reader.verify_facts(&cite("main.rs", start, end, "anything"));
            assert!(!check.facts.range_valid, "range {start}..={end}");
            assert!(
                matches!(check.failure, Some(CitationFailure::RangeInvalid { .. })),
                "range {start}..={end}"
            );
            assert_eq!(
                check.drop_reason(),
                Some(DropReason::RangeInvalid),
                "range {start}..={end}"
            );
        }
    }

    #[test]
    fn span_diff_of_15_is_allowed() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

        // Lines 5..=20: end - start = 15, exactly at the cap.
        let snippet: String = (5..=20u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 5, 20, &snippet));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // Lines 1..=16: also a diff of 15.
        let snippet: String = (1..=16u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 1, 16, &snippet));
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn span_diff_of_16_is_rejected() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

        let snippet: String = (1..=17u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(!check.facts.span_within_cap);
        assert_eq!(
            check.failure,
            Some(CitationFailure::SpanTooWide {
                start_line: 1,
                end_line: 17,
                diff: 16,
            })
        );
        assert_eq!(check.drop_reason(), Some(DropReason::SpanTooWide));
    }

    #[test]
    fn span_cap_constant_matches_blueprint() {
        assert_eq!(MAX_SPAN_LINE_DIFF, 15);
    }

    // ------------------------------------------------------------------
    // Rule 3: snippet normalization.
    // ------------------------------------------------------------------

    #[test]
    fn trailing_whitespace_normalized() {
        let content = "fn a() {\n    let x = 1;   \n}\n";
        let (_dir, reader) = repo_with_file("main.rs", content);
        // Snippet omits the trailing spaces on line 2.
        let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
        assert!(check.facts.snippet_matches);
        assert_eq!(check.failure, None);

        // Extra trailing whitespace in the snippet is also normalized away.
        let check =
            reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\t\n    let x = 1;  \n}\t"));
        assert!(check.facts.snippet_matches);
    }

    #[test]
    fn crlf_file_matches_lf_snippet() {
        let content = "fn a() {\r\n    let x = 1;\r\n}\r\n";
        let (_dir, reader) = repo_with_file("main.rs", content);
        let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn snippet_final_newline_is_optional() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let with = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";
        let without = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        for snippet in [with, without] {
            let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
            assert!(check.facts.snippet_matches, "snippet = {snippet:?}");
        }
    }

    #[test]
    fn trailing_blank_line_in_snippet_is_strict() {
        let (_dir, reader) = repo_with_file("main.rs", "one\n\ntwo\n");
        // "one\n\n" cites lines 1..=2 (line 2 is blank) and must match.
        let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n\n"));
        assert!(check.facts.snippet_matches);

        // "one\n" cites only line 1 and must NOT match a two-line span.
        let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n"));
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch {
                start_line: 1,
                end_line: 2,
            })
        ));
    }

    #[test]
    fn snippet_mismatch_reported() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check =
            reader.verify_facts(&cite("main.rs", 1, 4, "fn handler() {\n    Json(mode)\n}"));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(check.facts.span_within_cap);
        assert!(!check.facts.snippet_matches);
        assert_eq!(check.drop_reason(), Some(DropReason::SnippetMismatch));
    }

    #[test]
    fn empty_snippet_never_matches() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_facts(&cite("main.rs", 1, 1, ""));
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        ));
    }

    #[test]
    fn non_utf8_file_valid_span_still_matches() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("blob.rs"), b"let a = 1;\n\xFF\xFE\xFD\n").expect("write bytes");
        let reader = CitationReader::new(dir.path()).expect("new reader");

        // Reading is byte-oriented, so a UTF-8 span in a non-UTF-8 file works.
        let check = reader.verify_facts(&cite("blob.rs", 1, 1, "let a = 1;"));
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // A span containing invalid UTF-8 can never match a UTF-8 snippet,
        // and must fail cleanly rather than panic.
        let check = reader.verify_facts(&cite("blob.rs", 2, 2, "\u{FFFD}\u{FFFD}\u{FFFD}"));
        assert!(check.facts.file_exists);
        assert!(check.facts.range_valid);
        assert!(!check.facts.snippet_matches);
        assert!(matches!(
            check.failure,
            Some(CitationFailure::SnippetMismatch {
                start_line: 2,
                end_line: 2,
            })
        ));
    }

    // ------------------------------------------------------------------
    // Rule 4: comment stripping.
    // ------------------------------------------------------------------

    #[test]
    fn is_rust_path_checks_extension() {
        assert!(is_rust_path(Path::new("src/main.rs")));
        assert!(!is_rust_path(Path::new("view.py")));
        assert!(!is_rust_path(Path::new("Makefile")));
        assert!(!is_rust_path(Path::new("src/main.RS")));
    }

    #[test]
    fn slash_comments_stripped() {
        assert_eq!(strip_rs("let x = 1; // trailing"), "let x = 1;");
        assert_eq!(strip_rs("// whole line"), "");
        assert_eq!(strip_rs("/// doc comment"), "");
        assert_eq!(strip_rs("//! inner doc"), "");
        // A single slash (division) is not a comment marker.
        assert_eq!(strip_rs("let y = a / b;"), "let y = a / b;");
    }

    #[test]
    fn hash_comments_stripped() {
        assert_eq!(strip_py("count = 1  # python comment"), "count = 1");
        assert_eq!(strip_py("# whole line"), "");
        assert_eq!(strip_py("#!/usr/bin/env python3"), "");
    }

    #[test]
    fn serde_attributes_preserved() {
        assert_eq!(
            strip_rs("#[serde(rename = \"runSummary\")]"),
            "#[serde(rename = \"runSummary\")]"
        );
        assert_eq!(strip_rs("#[serde(default)]"), "#[serde(default)]");
        // Indented line-leading attribute, with a later comment cut.
        assert_eq!(
            strip_rs("    #[serde(rename = \"runSummary\")] // comment"),
            "    #[serde(rename = \"runSummary\")]"
        );
        // Inner serde attribute form.
        assert_eq!(
            strip_rs("#![serde(rename = \"runSummary\")]"),
            "#![serde(rename = \"runSummary\")]"
        );
        // A `]` inside an attribute string does not close the attribute.
        assert_eq!(
            strip_rs("#[serde(rename = \"a]b\")]"),
            "#[serde(rename = \"a]b\")]"
        );
        // Markers inside an attribute string are string content.
        assert_eq!(
            strip_rs("#[serde(rename = \"a//b\")]"),
            "#[serde(rename = \"a//b\")]"
        );
        // Code after the attribute is kept, later comments are cut.
        assert_eq!(
            strip_rs("#[serde(rename = \"x\")] struct X; // c"),
            "#[serde(rename = \"x\")] struct X;"
        );
    }

    #[test]
    fn non_serde_and_marker_attributes_fail_closed() {
        // Non-serde attributes are stripped like comments (including doc
        // attributes, so doc text cannot pass as an anchor).
        assert_eq!(strip_rs("#[derive(Serialize)]"), "");
        assert_eq!(strip_rs("#![allow(dead_code)] // note"), "");
        assert_eq!(strip_rs("#[doc = \"secret_field\"]"), "");
        assert_eq!(strip_rs("#[derive(Debug)] struct X; // c"), "");

        // Reviewer leak list: markers inside attributes must strip the line.
        assert_eq!(strip_rs("#[allow( // secret_field )]"), "");
        assert_eq!(strip_rs("#[allow(/* // secret_field */)]"), "");
        assert_eq!(strip_rs("#[allow(/* # secret_field */)]"), "");
        assert_eq!(strip_rs("#[foo( # secret_field )]"), "");
        assert_eq!(strip_rs("    #[allow( // secret_field )]"), "");

        // Same disqualification for a `serde` attribute: any marker outside
        // a string drops the line at its leading `#`.
        assert_eq!(strip_rs("#[serde( // secret_field )]"), "");
        assert_eq!(strip_rs("    #[serde( // secret_field )]"), "");
        assert_eq!(
            strip_rs("#[serde(rename = \"x\" /* // secret_field */)]"),
            ""
        );
        assert_eq!(
            strip_rs("#[serde(rename = \"x\" /* # secret_field */)]"),
            ""
        );
        assert_eq!(strip_rs("#[serde(rename = \"x\" # secret_field)]"), "");

        // Unbalanced (multi-line) attributes are stripped at the leading `#`.
        assert_eq!(strip_rs("#[serde("), "");
        assert_eq!(strip_rs("#[derive("), "");
        // Non-line-leading attributes are stripped at their `#`.
        assert_eq!(strip_rs("let x = 1; #[allow(dead_code)]"), "let x = 1;");
        // Mid-line `#[...]` cannot hide comment text.
        assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
    }

    #[test]
    fn python_never_preserves_rust_attributes() {
        assert_eq!(strip_py("#[secret_field]"), "");
        assert_eq!(strip_py("#![secret_field]"), "");
        assert_eq!(strip_py("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_py("x = 1  #![secret_field]"), "x = 1");
        // Even a line-leading `#[serde(...)]`-looking comment is a comment.
        assert_eq!(strip_py("#[serde(rename = \"secret_field\")]"), "");
    }

    #[test]
    fn string_literals_truncated_fail_closed() {
        // Markers inside string literals truncate the line (over-strip).
        assert_eq!(
            strip_rs("let url = \"https://example.com\"; // note"),
            "let url = \"https:"
        );
        assert_eq!(strip_rs("s = \"a # b\""), "s = \"a");
        // A single slash is not a marker, so the real comment is cut.
        assert_eq!(strip_rs("x = 'a / b' // trimmed to quote"), "x = 'a / b'");
        assert_eq!(
            strip_rs("let s = \"a \\\" b\"; // real comment"),
            "let s = \"a \\\" b\";"
        );
    }

    #[test]
    fn raw_strings_truncated_fail_closed() {
        assert_eq!(strip_rs("let raw = r#\"{\"k\": 1}\"#;"), "let raw = r");
        assert_eq!(strip_rs("br#\"k\"#;"), "br");
        assert_eq!(strip_rs("let r = r##\"a\"##; // c"), "let r = r");
        assert_eq!(strip_rs("let s = r#\"start"), "let s = r");
    }

    #[test]
    fn line_count_preserved() {
        let stripped = strip_rs("code\n// comment\nmore code\n");
        assert_eq!(stripped, "code\n\nmore code");
        assert_eq!(stripped.lines().count(), 3);
        assert_eq!(strip_rs(""), "");
    }

    #[test]
    fn char_literal_quote_does_not_hide_comment() {
        assert_eq!(strip_rs("let q = '\"'; // secret_field"), "let q = '\"';");
    }

    #[test]
    fn python_single_quoted_quote_does_not_hide_hash_comment() {
        assert_eq!(strip_py("quote = '\"'  # secret_field"), "quote = '\"'");
    }

    #[test]
    fn char_literal_containing_hash_over_strips() {
        // `#` inside `'#'` is still a marker, so the line is truncated before
        // it (fail closed, documented over-strip).
        assert_eq!(strip_rs("x = '#' # field"), "x = '");
    }

    #[test]
    fn single_quoted_literals_truncated_fail_closed() {
        // No marker inside these literals: the real comment is cut.
        assert_eq!(strip_rs("let nl = '\\n'; // c"), "let nl = '\\n';");
        assert_eq!(strip_rs("let q = '\\''; // c"), "let q = '\\'';");
        // URL `//` and `#` inside Python strings truncate (over-strip).
        assert_eq!(strip_py("url = 'https://x'  # note"), "url = 'https:");
        assert_eq!(
            strip_py("row = {'field_name': 1}  # note"),
            "row = {'field_name': 1}"
        );
    }

    #[test]
    fn rust_lifetimes_not_mistaken_for_strings() {
        assert_eq!(
            strip_rs("let r: &'static str = f(); // secret_field"),
            "let r: &'static str = f();"
        );
        assert_eq!(
            strip_rs("fn scope<'a, 'b>(x: &'a str) { // secret_field"),
            "fn scope<'a, 'b>(x: &'a str) {"
        );
        assert_eq!(
            strip_rs("fn two<'a>(x: &'a str, y: &'a str) -> &'a str { // secret"),
            "fn two<'a>(x: &'a str, y: &'a str) -> &'a str {"
        );
    }

    #[test]
    fn unterminated_quotes_fail_closed() {
        assert_eq!(strip_rs("let s = \"oops // secret_field"), "let s = \"oops");
        assert_eq!(strip_py("s = 'start of // secret_field"), "s = 'start of");
    }

    #[test]
    fn python_comment_with_hash_quote_stripped() {
        assert_eq!(strip_py("x = 1  #\"secret_field\""), "x = 1");
        assert_eq!(strip_py("x = 1  #'secret_field'"), "x = 1");
        assert_eq!(strip_py("x = 1  #'x' secret_field"), "x = 1");
        assert_eq!(strip_py("x = 1  # it's a comment"), "x = 1");
    }

    #[test]
    fn python_floor_division_over_strips_documented() {
        assert_eq!(strip_py("total = n // 2  # note"), "total = n");
        assert_eq!(strip_py("s = 'a // b'  # note"), "s = 'a");
    }

    #[test]
    fn single_quote_pseudo_pairs_across_comments_fail_closed() {
        assert_eq!(
            strip_rs("let r: &'a str = f(); // don't expose secret_field"),
            "let r: &'a str = f();"
        );
        assert_eq!(
            strip_rs("let c = 'x'; // don't expose secret_field"),
            "let c = 'x';"
        );
        assert_eq!(
            strip_py("row = {'field_name': 1}  # don't expose secret_field"),
            "row = {'field_name': 1}"
        );
        assert_eq!(
            strip_rs("let r: &'a str = f(); # don't expose secret_field"),
            "let r: &'a str = f();"
        );
    }

    #[test]
    fn latest_leak_regressions_fail_closed() {
        // Raw string ending in a backslash.
        assert_eq!(
            strip_rs("let path = r#\"C:\\\"#; // windows \"secret_field"),
            "let path = r"
        );
        // Ordinary string ending in a backslash.
        assert_eq!(
            strip_rs("let p = r\"C:\\\"; // windows \"secret_field"),
            "let p = r\"C:\\\";"
        );
        // Raw-string quote straddle.
        assert_eq!(
            strip_rs("let s = r#\"a\\\"#; // \"secret_field\""),
            "let s = r"
        );
        // Even-quote straddles across `//` and `#`.
        assert_eq!(strip_rs("x = \"oops // \"secret_field"), "x = \"oops");
        assert_eq!(strip_rs("x = \"a # \"secret_field"), "x = \"a");
        // `://` allowance with labels/apostrophe.
        assert_eq!(
            strip_rs("fn f() { 'a:// don't secret_field"),
            "fn f() { 'a:"
        );
        // `#[` / `#![` mid-line in Rust and line-leading in Python.
        assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
        assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
        assert_eq!(strip_py("#[secret_field]"), "");
    }

    // ------------------------------------------------------------------
    // Rule 5 extension point: verify_citation with an anchor predicate.
    // ------------------------------------------------------------------

    #[test]
    fn matching_anchor_keeps_citation() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
        let check = reader.verify_citation(&cite("main.rs", 1, 4, snippet), &|text| {
            text.contains("handler") && text.contains("Json")
        });
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Kept(crate::core::evidence::Evidence::Cited)
        );
    }

    #[test]
    fn failing_anchor_drops_with_reason() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        let check = reader.verify_citation(&cite("main.rs", 1, 1, "fn handler() {"), &|text| {
            text.contains("StatusCode::CREATED")
        });
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
        assert_eq!(check.drop_reason(), Some(DropReason::AnchorMismatch));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, check.facts),
            VerifyResult::Dropped(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn comment_only_anchor_does_not_count() {
        // The snippet matches verbatim, but the identifier lives only in a
        // comment, which rule 4 strips before the anchor check.
        let (_dir, reader) = repo_with_file("main.rs", "let y = 2; // field_x is required\n");
        let check = reader.verify_citation(
            &cite("main.rs", 1, 1, "let y = 2; // field_x is required"),
            &|text| text.contains("field_x"),
        );
        assert!(check.facts.snippet_matches);
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));

        // Control: the same predicate over real code passes.
        let (_dir, reader) = repo_with_file("main.rs", "let field_x = 2;\n");
        let check = reader.verify_citation(&cite("main.rs", 1, 1, "let field_x = 2;"), &|text| {
            text.contains("field_x")
        });
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn hash_comment_only_anchor_does_not_count() {
        let (_dir, reader) = repo_with_file("view.py", "count = 1  # field_x default\n");
        let check = reader.verify_citation(
            &cite("view.py", 1, 1, "count = 1  # field_x default"),
            &|text| text.contains("field_x"),
        );
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn python_dict_key_anchors_survive_while_comment_anchor_does_not() {
        let line = "data = {\"field_a\": 1, 'field_b': 2}  # field_c";
        let (_dir, reader) = repo_with_file("view.py", &format!("{line}\n"));
        let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
            text.contains("field_a") && text.contains("field_b") && !text.contains("field_c")
        });
        assert_eq!(check.facts, all_true());
        assert_eq!(check.failure, None);

        // The same predicate fails if only the comment carries the field name.
        let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
            text.contains("field_c")
        });
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn python_line_leading_rust_attribute_comment_is_stripped() {
        let (_dir, reader) = repo_with_file("view.py", "#[secret_field]\n");
        let check = reader.verify_citation(&cite("view.py", 1, 1, "#[secret_field]"), &|text| {
            text.contains("secret_field")
        });
        assert!(check.facts.snippet_matches);
        assert!(!check.facts.anchor_matches);
        assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    }

    #[test]
    fn serde_rename_survives_comment_stripping() {
        let content = "#[serde(rename = \"runSummary\")]\npub struct RunSummary {\n";
        let (_dir, reader) = repo_with_file("domain.rs", content);
        let check = reader.verify_citation(&cite("domain.rs", 1, 2, content.trim_end()), &|text| {
            text.contains("runSummary")
        });
        assert_eq!(check.facts, all_true());
    }

    #[test]
    fn anchor_not_evaluated_when_earlier_rule_fails() {
        let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
        // Bad range: the panicking predicate must never run.
        let check = reader.verify_citation(&cite("main.rs", 9, 9, "anything"), &|_| {
            panic!("anchor must not run when an earlier rule fails")
        });
        assert!(!check.facts.range_valid);
        assert!(!check.facts.anchor_matches);
    }

    // ------------------------------------------------------------------
    // Alignment with the pure core gate.
    // ------------------------------------------------------------------

    #[test]
    fn failure_detail_agrees_with_core_gate() {
        // For every failure variant, the detail's DropReason must equal what
        // the core gate derives from the matching facts, so the two cannot
        // drift apart. Facts are built so each rule is the first failure.
        fn facts(
            file: bool,
            range: bool,
            span: bool,
            snippet: bool,
            anchor: bool,
        ) -> CitationFacts {
            CitationFacts {
                file_exists: file,
                range_valid: range,
                span_within_cap: span,
                snippet_matches: snippet,
                anchor_matches: anchor,
            }
        }
        let file_missing = facts(false, true, true, true, true);
        let cases = [
            (
                CitationFailure::AbsolutePath {
                    cited: "/etc/passwd".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::ParentTraversal {
                    cited: "../x.rs".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::EscapingSymlink {
                    cited: "alias.rs".to_owned(),
                    resolved: PathBuf::from("/elsewhere/x.rs"),
                },
                file_missing,
            ),
            (
                CitationFailure::NotARegularFile {
                    resolved: PathBuf::from("/repo/sub"),
                },
                file_missing,
            ),
            (
                CitationFailure::FileMissing {
                    cited: "gone.rs".to_owned(),
                },
                file_missing,
            ),
            (
                CitationFailure::UnreadableFile {
                    resolved: PathBuf::from("/repo/x.rs"),
                    kind: ErrorKind::PermissionDenied,
                },
                file_missing,
            ),
            (
                CitationFailure::RangeInvalid {
                    start_line: 0,
                    end_line: 1,
                    total_lines: 4,
                },
                facts(true, false, true, true, true),
            ),
            (
                CitationFailure::SpanTooWide {
                    start_line: 1,
                    end_line: 17,
                    diff: 16,
                },
                facts(true, true, false, true, true),
            ),
            (
                CitationFailure::SnippetMismatch {
                    start_line: 1,
                    end_line: 4,
                },
                facts(true, true, true, false, true),
            ),
            (
                CitationFailure::AnchorMismatch,
                facts(true, true, true, true, false),
            ),
        ];
        for (failure, facts) in cases {
            let derived = match verify_element(SourceKind::LlmDraft, facts) {
                VerifyResult::Kept(_) => None,
                VerifyResult::Dropped(reason) => Some(reason),
            };
            assert_eq!(
                derived,
                Some(failure.drop_reason()),
                "failure = {failure:?}"
            );
            assert!(!failure.to_string().is_empty(), "failure = {failure:?}");
        }

        // A passing check has no drop reason at all.
        let check = CitationCheck {
            facts: all_true(),
            failure: None,
        };
        assert_eq!(check.drop_reason(), None);
    }

    #[test]
    fn facts_compose_with_core_verify_element() {
        let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
        let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);
        let snippet: String = (1..=17u32)
            .map(|i| format!("L{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");

        let span_check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, span_check.facts),
            VerifyResult::Dropped(DropReason::SpanTooWide)
        );

        let missing_check = reader.verify_facts(&cite("gone.rs", 1, 1, "L01"));
        assert_eq!(
            verify_element(SourceKind::LlmDraft, missing_check.facts),
            VerifyResult::Dropped(DropReason::FileMissing)
        );
    }

    #[test]
    fn error_display_and_source() {
        let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
        let err = CitationReader::new(dir.path().join("main.rs"))
            .expect_err("repo root is a file, not a directory");
        assert!(err.to_string().contains("not a directory"));
        assert!(err.source().is_none());

        let err = CitationReader::new(dir.path().join("nope")).expect_err("repo root is missing");
        assert!(err.to_string().contains("missing or unreadable"));
        assert!(err.source().is_some());
    }
}
