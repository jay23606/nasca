//! Std-only glob matching for `--include` patterns.
//!
//! See `docs/implementation.md`, sections 4 and 5.
//!
//! # Pattern semantics
//!
//! Patterns match repo-relative paths using `/` separators (a `\` in a *path*
//! is treated as `/`). Supported syntax:
//!
//! - `**` as a full path segment matches zero or more path segments, so
//!   `homeassistant/components/api/**` matches every file under that directory
//!   as well as the directory path itself, and `a/**/b` matches `a/b`.
//! - `*` matches any run of characters within one segment (never `/`).
//! - `?` matches exactly one character within a segment.
//! - `[abc]`, `[a-z]`, `[!a-z]` / `[^a-z]` match one character from a class.
//!   An unterminated `[` is a literal `[`.
//! - `{a,b,c}` expands alternatives, including nested groups such as
//!   `homeassistant/components/{api,history}/**` or `a/{b,c/{d,e}}/f.py`.
//!   A single-alternative group `{a}` expands to `a`; an unmatched `{` is
//!   literal.
//! - `\` escapes the next pattern character.
//!
//! Leading `./`, `/./`, and leading/trailing `/` are ignored on both patterns
//! and paths (stripped in a loop, so `/./src/**` matches `src/a.rs`).
//! Interior `.` segments are ignored as well. Matching is case-sensitive.
//! Brace expansion is capped at [`MAX_BRACE_EXPANSIONS`] alternatives; a
//! pattern that would expand further fails closed (matches nothing). An empty
//! pattern or empty path never matches.

/// Maximum number of brace-expanded alternatives before a pattern fails
/// closed.
pub const MAX_BRACE_EXPANSIONS: usize = 1024;

/// A glob pattern limiting which repository paths an adapter scans.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GlobPattern(pub String);

impl GlobPattern {
    /// Construct a glob pattern from any string-like value.
    #[must_use]
    pub fn new(pattern: impl Into<String>) -> Self {
        Self(pattern.into())
    }

    /// The raw pattern text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether a repo-relative path matches this pattern.
    #[must_use]
    pub fn matches_path(&self, rel_path: &str) -> bool {
        glob_pattern_matches(&self.0, rel_path)
    }
}

impl From<&str> for GlobPattern {
    fn from(pattern: &str) -> Self {
        Self::new(pattern)
    }
}

impl From<String> for GlobPattern {
    fn from(pattern: String) -> Self {
        Self(pattern)
    }
}

/// Whether `rel_path` (a repo-relative path) matches `pattern`.
///
/// See the module docs for the supported syntax and fail-closed rules.
#[must_use]
pub fn glob_pattern_matches(pattern: &str, rel_path: &str) -> bool {
    if pattern.is_empty() || rel_path.is_empty() {
        return false;
    }
    let path = normalize_path(rel_path);
    if path.is_empty() {
        return false;
    }
    let path_segments: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if path_segments.is_empty() {
        return false;
    }
    for alternative in expand_braces(pattern) {
        let normalized = normalize_pattern(&alternative);
        if normalized.is_empty() {
            continue;
        }
        let pattern_segments: Vec<&str> = normalized
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        if match_segments(&pattern_segments, &path_segments) {
            return true;
        }
    }
    false
}

/// Normalize a repo-relative path: `\` becomes `/`, leading `/`, `./`, and
/// `/./` prefixes are stripped in a loop, and trailing `/` is stripped.
fn normalize_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    trim_leading_dot_slashes(&replaced)
        .trim_end_matches('/')
        .to_owned()
}

/// Normalize a pattern: leading `/`, `./`, and `/./` prefixes are stripped in
/// a loop, and trailing `/` is stripped. Backslashes are kept because they
/// escape pattern characters.
fn normalize_pattern(pattern: &str) -> String {
    trim_leading_dot_slashes(pattern)
        .trim_end_matches('/')
        .to_owned()
}

/// Strip leading `/` and `./` sequences in any order until stable:
/// `/./src`, `././src`, and `///src` all become `src`.
fn trim_leading_dot_slashes(value: &str) -> &str {
    let mut current = value;
    loop {
        let next = current.trim_start_matches('/').trim_start_matches("./");
        if next.len() == current.len() {
            return next;
        }
        current = next;
    }
}

/// Match a pattern's path segments against a path's segments, with `**`
/// matching zero or more segments.
fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    if *first == "**" {
        let mut rest = rest;
        while rest.first() == Some(&"**") {
            rest = &rest[1..];
        }
        return (0..=path.len()).any(|skip| match_segments(rest, &path[skip..]));
    }
    let Some((path_first, path_rest)) = path.split_first() else {
        return false;
    };
    match_glob_segment(first, path_first) && match_segments(rest, path_rest)
}

/// Match one segment (no `/`) against a segment glob.
fn match_glob_segment(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    match_glob_chars(&pattern, &text)
}

fn match_glob_chars(pattern: &[char], text: &[char]) -> bool {
    let Some(&first) = pattern.first() else {
        return text.is_empty();
    };
    match first {
        '*' => {
            let mut rest = &pattern[1..];
            while rest.first() == Some(&'*') {
                rest = &rest[1..];
            }
            (0..=text.len()).any(|skip| match_glob_chars(rest, &text[skip..]))
        }
        '?' => !text.is_empty() && match_glob_chars(&pattern[1..], &text[1..]),
        '[' => match parse_char_class(pattern) {
            Some((class, after)) => {
                let Some(&ch) = text.first() else {
                    return false;
                };
                class.matches(ch) && match_glob_chars(&pattern[after..], &text[1..])
            }
            None => {
                // Unterminated class: `[` is literal.
                matches!(text.first(), Some(&'[')) && match_glob_chars(&pattern[1..], &text[1..])
            }
        },
        '\\' if pattern.len() > 1 => {
            matches!(text.first(), Some(&ch) if ch == pattern[1])
                && match_glob_chars(&pattern[2..], &text[1..])
        }
        literal => {
            matches!(text.first(), Some(&ch) if ch == literal)
                && match_glob_chars(&pattern[1..], &text[1..])
        }
    }
}

/// One parsed `[...]` character class.
struct CharClass {
    negated: bool,
    ranges: Vec<(char, char)>,
}

impl CharClass {
    fn matches(&self, ch: char) -> bool {
        let hit = self
            .ranges
            .iter()
            .any(|&(low, high)| low <= ch && ch <= high);
        hit != self.negated
    }
}

/// Parse a character class starting at `pattern[0] == '['`.
///
/// Returns the class and the index just past the closing `]`, or `None` when
/// the class is unterminated.
fn parse_char_class(pattern: &[char]) -> Option<(CharClass, usize)> {
    let mut index = 1;
    let negated = matches!(pattern.get(index), Some('!') | Some('^'));
    if negated {
        index += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let &current = pattern.get(index)?;
        if current == ']' && !first {
            return Some((CharClass { negated, ranges }, index + 1));
        }
        first = false;
        let low = if current == '\\' {
            index += 1;
            *pattern.get(index)?
        } else {
            current
        };
        let is_range = pattern.get(index + 1) == Some(&'-')
            && pattern.get(index + 2).is_some_and(|&next| next != ']');
        if is_range {
            let mut high_index = index + 2;
            let high_raw = pattern[high_index];
            let high = if high_raw == '\\' {
                high_index += 1;
                *pattern.get(high_index)?
            } else {
                high_raw
            };
            ranges.push((low, high));
            index = high_index + 1;
        } else {
            ranges.push((low, low));
            index += 1;
        }
    }
}

/// Expand `{a,b}` alternatives (nesting allowed) into concrete patterns.
///
/// Returns an empty vector when expansion would exceed
/// [`MAX_BRACE_EXPANSIONS`] (fail closed).
fn expand_braces(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Vec::new();
    let mut budget = MAX_BRACE_EXPANSIONS + 1;
    expand_into(&chars, &mut budget, &mut out);
    if out.len() > MAX_BRACE_EXPANSIONS {
        return Vec::new();
    }
    out
}

fn expand_into(pattern: &[char], budget: &mut usize, out: &mut Vec<String>) {
    if *budget == 0 {
        return;
    }
    let Some((open, close)) = find_brace_group(pattern) else {
        *budget -= 1;
        out.push(pattern.iter().collect());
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
        expand_into(&combined, budget, out);
    }
}

/// Find the first unescaped `{` that has a matching `}`, returning the byte
/// positions in the char slice.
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
        // Unmatched `{`: try the next candidate.
        start += 1;
    }
    None
}

/// Split brace content on top-level commas (ignoring nested braces and
/// escapes).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brace_expansion_matches_home_assistant_include_example() {
        let pattern = GlobPattern::new(
            "homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**",
        );
        assert!(pattern.matches_path("homeassistant/components/api/__init__.py"));
        assert!(pattern.matches_path("homeassistant/components/history/util.py"));
        assert!(pattern.matches_path("homeassistant/components/camera/views.py"));
        assert!(pattern.matches_path("homeassistant/components/search/__init__.py"));
        assert!(!pattern.matches_path("homeassistant/components/light/__init__.py"));
        assert!(!pattern.matches_path("homeassistant/components/apis/__init__.py"));
        assert!(!pattern.matches_path("homeassistant/helpers/__init__.py"));
    }

    #[test]
    fn nested_braces_expand() {
        let pattern = GlobPattern::new("a/{b,c/{d,e}}/f.py");
        assert!(pattern.matches_path("a/b/f.py"));
        assert!(pattern.matches_path("a/c/d/f.py"));
        assert!(pattern.matches_path("a/c/e/f.py"));
        assert!(!pattern.matches_path("a/c/f.py"));
        assert!(!pattern.matches_path("a/d/f.py"));
    }

    #[test]
    fn single_alternative_braces_expand_like_plain_segment() {
        let pattern = GlobPattern::new("homeassistant/{api}/**");
        assert!(pattern.matches_path("homeassistant/api/view.py"));
        assert!(!pattern.matches_path("homeassistant/history/view.py"));
    }

    #[test]
    fn double_star_matches_zero_or_more_segments() {
        let pattern = GlobPattern::new("src/**");
        assert!(pattern.matches_path("src/main.rs"));
        assert!(pattern.matches_path("src/a/b/c.rs"));
        // `**` also matches zero segments, so the directory itself matches.
        assert!(pattern.matches_path("src"));
        assert!(!pattern.matches_path("tests/main.rs"));

        let middle = GlobPattern::new("a/**/b");
        assert!(middle.matches_path("a/b"));
        assert!(middle.matches_path("a/x/b"));
        assert!(middle.matches_path("a/x/y/b"));
        assert!(!middle.matches_path("a/x/c"));

        let leading = GlobPattern::new("**/*.rs");
        assert!(leading.matches_path("main.rs"));
        assert!(leading.matches_path("src/adapters/mod.rs"));
        assert!(!leading.matches_path("src/adapters/mod.py"));
    }

    #[test]
    fn single_star_stays_within_one_segment() {
        let pattern = GlobPattern::new("*.rs");
        assert!(pattern.matches_path("main.rs"));
        assert!(!pattern.matches_path("src/main.rs"));

        let nested = GlobPattern::new("src/*/mod.rs");
        assert!(nested.matches_path("src/adapters/mod.rs"));
        assert!(!nested.matches_path("src/a/b/mod.rs"));

        let suffix = GlobPattern::new("src/*.rs");
        assert!(suffix.matches_path("src/lib.rs"));
        assert!(!suffix.matches_path("src/adapters/mod.rs"));
    }

    #[test]
    fn question_mark_matches_exactly_one_character() {
        let pattern = GlobPattern::new("src/?.rs");
        assert!(pattern.matches_path("src/a.rs"));
        assert!(!pattern.matches_path("src/ab.rs"));
        assert!(!pattern.matches_path("src/.rs"));

        let two = GlobPattern::new("src/??.rs");
        assert!(two.matches_path("src/ab.rs"));
        assert!(!two.matches_path("src/a.rs"));
    }

    #[test]
    fn character_classes_match_and_negate() {
        let set = GlobPattern::new("src/[ma]ain.rs");
        assert!(set.matches_path("src/main.rs"));
        assert!(set.matches_path("src/aain.rs"));
        assert!(!set.matches_path("src/rain.rs"));

        let range = GlobPattern::new("src/[a-z]ain.rs");
        assert!(range.matches_path("src/main.rs"));
        assert!(!range.matches_path("src/9ain.rs"));

        let negated = GlobPattern::new("src/[!x]ain.rs");
        assert!(negated.matches_path("src/main.rs"));
        assert!(!negated.matches_path("src/xain.rs"));

        let caret_negated = GlobPattern::new("src/[^x]ain.rs");
        assert!(caret_negated.matches_path("src/main.rs"));
        assert!(!caret_negated.matches_path("src/xain.rs"));

        // Unterminated class is a literal `[`.
        let literal = GlobPattern::new("src/[ain.rs");
        assert!(literal.matches_path("src/[ain.rs"));
        assert!(!literal.matches_path("src/main.rs"));
    }

    #[test]
    fn path_and_pattern_normalization() {
        let pattern = GlobPattern::new("./src/**");
        assert!(pattern.matches_path("src/main.rs"));
        assert!(pattern.matches_path("./src/main.rs"));
        assert!(pattern.matches_path("src\\adapters\\mod.rs"));

        let slashed = GlobPattern::new("/src/**/");
        assert!(slashed.matches_path("/src/lib.rs"));

        let trailing = GlobPattern::new("src/");
        assert!(trailing.matches_path("src"));
        assert!(!trailing.matches_path("src/lib.rs"));
    }

    #[test]
    fn leading_dot_slash_with_root_is_normalized() {
        let pattern = GlobPattern::new("/./src/**");
        assert!(pattern.matches_path("src/a.rs"));
        assert!(pattern.matches_path("/./src/a.rs"));
        assert!(pattern.matches_path("./src/a.rs"));
        assert!(!pattern.matches_path("tests/a.rs"));

        let exact = GlobPattern::new("/./src/a.rs");
        assert!(exact.matches_path("src/a.rs"));
        assert!(exact.matches_path("/./src/a.rs"));
        assert!(exact.matches_path("./src/a.rs"));
        assert!(!exact.matches_path("src/b.rs"));

        let repeated = GlobPattern::new("././src/**");
        assert!(repeated.matches_path("src/a.rs"));

        let interior = GlobPattern::new("src/./**");
        assert!(interior.matches_path("src/a.rs"));
        assert!(GlobPattern::new("src/**").matches_path("src/./a.rs"));
    }

    #[test]
    fn empty_pattern_or_path_fails_closed() {
        assert!(!GlobPattern::new("").matches_path("src/lib.rs"));
        assert!(!GlobPattern::new("**").matches_path(""));
        assert!(!GlobPattern::new("").matches_path(""));
        assert!(!GlobPattern::new("/").matches_path("/"));
    }

    #[test]
    fn escaped_brace_is_literal() {
        let pattern = GlobPattern::new("a/\\{b,c\\}/d");
        assert!(pattern.matches_path("a/{b,c}/d"));
        assert!(!pattern.matches_path("a/b/d"));
    }

    #[test]
    fn pathological_brace_expansion_fails_closed() {
        // 2^15 = 32768 alternatives exceeds the cap.
        let pattern = format!("{}/x.py", "{a,b}".repeat(15));
        assert!(!glob_pattern_matches(&pattern, "aaaaaaaaaaaaaaa/x.py"));
        // Below the cap still works.
        let small = format!("{}/x.py", "{a,b}".repeat(4));
        assert!(glob_pattern_matches(&small, "abab/x.py"));
    }

    #[test]
    fn glob_pattern_conversions_and_accessors() {
        let from_str: GlobPattern = "src/**".into();
        let from_string: GlobPattern = String::from("src/**").into();
        assert_eq!(from_str, from_string);
        assert_eq!(from_str.as_str(), "src/**");
        assert_eq!(from_str.0, "src/**");
        assert!(from_str.matches_path("src/lib.rs"));
    }
}
