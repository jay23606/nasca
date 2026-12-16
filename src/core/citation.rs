//! Citation verification rules mirroring `formal/NascaProofs/Citation.lean`.
//!
//! See `docs/implementation.md`, sections 3 and 5.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! The filesystem, repo-confinement, line-range, snippet and anchor checks are
//! computed by `src/io/citation_reader.rs` and reduced to [`CitationFacts`].
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Citation.json` and compare
//! exact values.

use crate::core::evidence::Evidence;

/// Where a draft element came from.
///
/// Mirrors `SourceKind` in `formal/NascaProofs/Citation.lean`:
/// `llmDraft | deterministicStatic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    /// Drafted by an LLM agent and subject to the full citation gate.
    LlmDraft,
    /// Derived deterministically by an adapter from static source.
    DeterministicStatic,
}

/// The boolean citation checks for one element.
///
/// Mirrors `CitationFacts` in `formal/NascaProofs/Citation.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CitationFacts {
    /// The cited file exists and is a repo-confined regular file.
    pub file_exists: bool,
    /// The cited line range is valid within the file.
    pub range_valid: bool,
    /// The cited span is within the anti-gaming line cap.
    pub span_within_cap: bool,
    /// The cited snippet matches the file text.
    pub snippet_matches: bool,
    /// The cited span contains the expected element anchor.
    pub anchor_matches: bool,
}

impl CitationFacts {
    /// Every citation check holds.
    ///
    /// Mirrors `CitationFacts.all` in `formal/NascaProofs/Citation.lean`.
    #[must_use]
    pub const fn all(self) -> bool {
        self.file_exists
            && self.range_valid
            && self.span_within_cap
            && self.snippet_matches
            && self.anchor_matches
    }
}

/// Why a proposed element was dropped.
///
/// Mirrors `DropReason` in `formal/NascaProofs/Citation.lean`, in the same
/// order as the checks in [`verify_element`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// `file_exists` was false.
    FileMissing,
    /// `range_valid` was false.
    RangeInvalid,
    /// `span_within_cap` was false.
    SpanTooWide,
    /// `snippet_matches` was false.
    SnippetMismatch,
    /// `anchor_matches` was false.
    AnchorMismatch,
}

impl DropReason {
    /// Stable model spelling for the `drops.drop_reason` column, matching
    /// `formal/oracle/Citation.json` (`fileMissing`, `anchorMismatch`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileMissing => "fileMissing",
            Self::RangeInvalid => "rangeInvalid",
            Self::SpanTooWide => "spanTooWide",
            Self::SnippetMismatch => "snippetMismatch",
            Self::AnchorMismatch => "anchorMismatch",
        }
    }

    /// Parse a drop-reason spelling (inverse of [`Self::as_str`]).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fileMissing" => Some(Self::FileMissing),
            "rangeInvalid" => Some(Self::RangeInvalid),
            "spanTooWide" => Some(Self::SpanTooWide),
            "snippetMismatch" => Some(Self::SnippetMismatch),
            "anchorMismatch" => Some(Self::AnchorMismatch),
            _ => None,
        }
    }
}

/// The outcome of verifying one proposed element.
///
/// Mirrors `VerifyResult` in `formal/NascaProofs/Citation.lean`:
/// `kept (evidence : Evidence) | dropped (reason : DropReason)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerifyResult {
    /// The element passed the gate and receives the given evidence grade.
    Kept(Evidence),
    /// The element failed the gate and was dropped for the given reason.
    Dropped(DropReason),
}

/// One element proposed to the citation gate: where it came from and the
/// boolean citation checks computed for it.
///
/// Mirrors `ProposedElement` in `formal/NascaProofs/Citation.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProposedElement {
    /// Where the draft element came from.
    pub source_kind: SourceKind,
    /// The boolean citation checks computed for the element.
    pub facts: CitationFacts,
}

/// Verify one proposed element.
///
/// A `DeterministicStatic` draft is trusted and kept with `Static` evidence;
/// an `LlmDraft` is kept with `Cited` evidence only when every citation check
/// holds, and is otherwise dropped with the first failing check in Lean's
/// match order: `FileMissing`, `RangeInvalid`, `SpanTooWide`,
/// `SnippetMismatch`, `AnchorMismatch`.
///
/// Mirrors `verifyElement` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub const fn verify_element(source_kind: SourceKind, facts: CitationFacts) -> VerifyResult {
    match source_kind {
        SourceKind::DeterministicStatic => VerifyResult::Kept(Evidence::Static),
        SourceKind::LlmDraft => {
            if !facts.file_exists {
                VerifyResult::Dropped(DropReason::FileMissing)
            } else if !facts.range_valid {
                VerifyResult::Dropped(DropReason::RangeInvalid)
            } else if !facts.span_within_cap {
                VerifyResult::Dropped(DropReason::SpanTooWide)
            } else if !facts.snippet_matches {
                VerifyResult::Dropped(DropReason::SnippetMismatch)
            } else if !facts.anchor_matches {
                VerifyResult::Dropped(DropReason::AnchorMismatch)
            } else {
                VerifyResult::Kept(Evidence::Cited)
            }
        }
    }
}

/// Verify every proposed element in order, partitioning the batch into kept
/// evidence and dropped elements with their explicit [`DropReason`].
///
/// Mirrors `filterBatch` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub fn filter_batch(batch: &[ProposedElement]) -> (Vec<Evidence>, Vec<DropReason>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for element in batch {
        match verify_element(element.source_kind, element.facts) {
            VerifyResult::Kept(evidence) => kept.push(evidence),
            VerifyResult::Dropped(reason) => dropped.push(reason),
        }
    }
    (kept, dropped)
}

/// The kept and dropped counts of a batch.
///
/// Mirrors `batchCounts` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub fn batch_counts(batch: &[ProposedElement]) -> (usize, usize) {
    let (kept, dropped) = filter_batch(batch);
    (kept.len(), dropped.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::evidence::Evidence;

    const ALL_SOURCES: [SourceKind; 2] = [SourceKind::LlmDraft, SourceKind::DeterministicStatic];

    const ALL_REASONS: [DropReason; 5] = [
        DropReason::FileMissing,
        DropReason::RangeInvalid,
        DropReason::SpanTooWide,
        DropReason::SnippetMismatch,
        DropReason::AnchorMismatch,
    ];

    /// Build all 32 combinations of the five citation facts from a bitmask,
    /// with bit 0 = `file_exists`, ..., bit 4 = `anchor_matches`.
    fn facts_from_mask(mask: u8) -> CitationFacts {
        CitationFacts {
            file_exists: mask & 0b00001 != 0,
            range_valid: mask & 0b00010 != 0,
            span_within_cap: mask & 0b00100 != 0,
            snippet_matches: mask & 0b01000 != 0,
            anchor_matches: mask & 0b10000 != 0,
        }
    }

    fn element(source_kind: SourceKind, mask: u8) -> ProposedElement {
        ProposedElement {
            source_kind,
            facts: facts_from_mask(mask),
        }
    }

    /// Expected first failing check in Lean's order for a facts bitmask.
    fn expected_drop(mask: u8) -> Option<DropReason> {
        let facts = facts_from_mask(mask);
        if !facts.file_exists {
            Some(DropReason::FileMissing)
        } else if !facts.range_valid {
            Some(DropReason::RangeInvalid)
        } else if !facts.span_within_cap {
            Some(DropReason::SpanTooWide)
        } else if !facts.snippet_matches {
            Some(DropReason::SnippetMismatch)
        } else if !facts.anchor_matches {
            Some(DropReason::AnchorMismatch)
        } else {
            None
        }
    }

    fn permutations<T: Copy>(items: &[T]) -> Vec<Vec<T>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut result = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let mut rest = items.to_vec();
            rest.remove(i);
            for mut perm in permutations(&rest) {
                perm.insert(0, *item);
                result.push(perm);
            }
        }
        result
    }

    #[test]
    fn facts_all_truth_table() {
        for mask in 0..32u8 {
            let facts = facts_from_mask(mask);
            let expected = mask == 0b11111;
            assert_eq!(facts.all(), expected, "mask = {mask:#07b}");
        }
        assert!(!CitationFacts::default().all());
    }

    #[test]
    fn verify_element_llm_draft_matches_lean_exhaustively() {
        for mask in 0..32u8 {
            let result = verify_element(SourceKind::LlmDraft, facts_from_mask(mask));
            let expected = match expected_drop(mask) {
                Some(reason) => VerifyResult::Dropped(reason),
                None => VerifyResult::Kept(Evidence::Cited),
            };
            assert_eq!(result, expected, "mask = {mask:#07b}");
        }
    }

    #[test]
    fn verify_element_deterministic_static_ignores_facts() {
        for mask in 0..32u8 {
            let result = verify_element(SourceKind::DeterministicStatic, facts_from_mask(mask));
            assert_eq!(
                result,
                VerifyResult::Kept(Evidence::Static),
                "mask = {mask:#07b}"
            );
        }
    }

    #[test]
    fn drop_reason_order_is_first_failing_check() {
        let all_false = CitationFacts::default();
        assert_eq!(
            verify_element(SourceKind::LlmDraft, all_false),
            VerifyResult::Dropped(DropReason::FileMissing)
        );

        // Flipping checks on one at a time yields the next reason in order.
        let mut facts = all_false;
        facts.file_exists = true;
        assert_eq!(
            verify_element(SourceKind::LlmDraft, facts),
            VerifyResult::Dropped(DropReason::RangeInvalid)
        );
        facts.range_valid = true;
        assert_eq!(
            verify_element(SourceKind::LlmDraft, facts),
            VerifyResult::Dropped(DropReason::SpanTooWide)
        );
        facts.span_within_cap = true;
        assert_eq!(
            verify_element(SourceKind::LlmDraft, facts),
            VerifyResult::Dropped(DropReason::SnippetMismatch)
        );
        facts.snippet_matches = true;
        assert_eq!(
            verify_element(SourceKind::LlmDraft, facts),
            VerifyResult::Dropped(DropReason::AnchorMismatch)
        );
        facts.anchor_matches = true;
        assert_eq!(
            verify_element(SourceKind::LlmDraft, facts),
            VerifyResult::Kept(Evidence::Cited)
        );

        // Each reason can be reached while later checks pass.
        assert_eq!(
            verify_element(
                SourceKind::LlmDraft,
                CitationFacts {
                    file_exists: false,
                    range_valid: true,
                    span_within_cap: true,
                    snippet_matches: true,
                    anchor_matches: true,
                }
            ),
            VerifyResult::Dropped(DropReason::FileMissing)
        );
        assert_eq!(
            verify_element(
                SourceKind::LlmDraft,
                CitationFacts {
                    file_exists: true,
                    range_valid: false,
                    span_within_cap: true,
                    snippet_matches: true,
                    anchor_matches: true,
                }
            ),
            VerifyResult::Dropped(DropReason::RangeInvalid)
        );
        assert_eq!(
            verify_element(
                SourceKind::LlmDraft,
                CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: false,
                    snippet_matches: true,
                    anchor_matches: true,
                }
            ),
            VerifyResult::Dropped(DropReason::SpanTooWide)
        );
        assert_eq!(
            verify_element(
                SourceKind::LlmDraft,
                CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: true,
                    snippet_matches: false,
                    anchor_matches: true,
                }
            ),
            VerifyResult::Dropped(DropReason::SnippetMismatch)
        );
        assert_eq!(
            verify_element(
                SourceKind::LlmDraft,
                CitationFacts {
                    file_exists: true,
                    range_valid: true,
                    span_within_cap: true,
                    snippet_matches: true,
                    anchor_matches: false,
                }
            ),
            VerifyResult::Dropped(DropReason::AnchorMismatch)
        );
    }

    #[test]
    fn kept_implies_valid_gate_soundness() {
        for source_kind in ALL_SOURCES {
            for mask in 0..32u8 {
                let facts = facts_from_mask(mask);
                if let VerifyResult::Kept(_) = verify_element(source_kind, facts) {
                    assert!(
                        source_kind == SourceKind::DeterministicStatic || facts.all(),
                        "kept invalid draft: {source_kind:?}, mask = {mask:#07b}"
                    );
                }
            }
        }
    }

    #[test]
    fn citation_never_observed() {
        for source_kind in ALL_SOURCES {
            for mask in 0..32u8 {
                let result = verify_element(source_kind, facts_from_mask(mask));
                for n in 0..=3u32 {
                    assert_ne!(
                        result,
                        VerifyResult::Kept(Evidence::Observed(n)),
                        "{source_kind:?}, mask = {mask:#07b}"
                    );
                }
                match result {
                    VerifyResult::Kept(evidence) => {
                        assert!(
                            matches!(evidence, Evidence::Static | Evidence::Cited),
                            "unexpected kept evidence {evidence:?}"
                        );
                        assert_ne!(evidence, Evidence::Inferred);
                    }
                    VerifyResult::Dropped(_) => {}
                }
            }
        }
    }

    #[test]
    fn filter_batch_empty() {
        assert_eq!(filter_batch(&[]), (Vec::new(), Vec::new()));
        assert_eq!(batch_counts(&[]), (0, 0));
    }

    #[test]
    fn filter_batch_preserves_relative_order() {
        // Kept evidence order follows input order, not evidence grade.
        let kept_batch = [
            element(SourceKind::LlmDraft, 0b11111),
            element(SourceKind::DeterministicStatic, 0b00000),
            element(SourceKind::LlmDraft, 0b11111),
        ];
        assert_eq!(
            filter_batch(&kept_batch),
            (
                vec![Evidence::Cited, Evidence::Static, Evidence::Cited],
                Vec::new()
            )
        );

        // Dropped reasons preserve the relative order of failing elements.
        let dropped_batch = [
            element(SourceKind::LlmDraft, 0b00000), // fileMissing
            element(SourceKind::LlmDraft, 0b00001), // rangeInvalid
            element(SourceKind::LlmDraft, 0b00011), // spanTooWide
            element(SourceKind::LlmDraft, 0b00111), // snippetMismatch
            element(SourceKind::LlmDraft, 0b01111), // anchorMismatch
        ];
        assert_eq!(
            filter_batch(&dropped_batch),
            (
                Vec::new(),
                vec![
                    DropReason::FileMissing,
                    DropReason::RangeInvalid,
                    DropReason::SpanTooWide,
                    DropReason::SnippetMismatch,
                    DropReason::AnchorMismatch,
                ]
            )
        );
    }

    #[test]
    fn filter_batch_mixed_batch() {
        let batch = [
            // Kept static (all facts false, trusted).
            element(SourceKind::DeterministicStatic, 0b00000),
            // Dropped fileMissing (all false).
            element(SourceKind::LlmDraft, 0b00000),
            // Kept cited (all true).
            element(SourceKind::LlmDraft, 0b11111),
            // Dropped snippetMismatch (file/range/span true, snippet false).
            element(SourceKind::LlmDraft, 0b00111),
            // Dropped anchorMismatch (only anchor false).
            element(SourceKind::LlmDraft, 0b01111),
            // Kept static again.
            element(SourceKind::DeterministicStatic, 0b01010),
        ];

        let (kept, dropped) = filter_batch(&batch);
        assert_eq!(
            kept,
            vec![Evidence::Static, Evidence::Cited, Evidence::Static,]
        );
        assert_eq!(
            dropped,
            vec![
                DropReason::FileMissing,
                DropReason::SnippetMismatch,
                DropReason::AnchorMismatch,
            ]
        );
        assert_eq!(batch_counts(&batch), (3, 3));
    }

    #[test]
    fn accounting_conservation() {
        // Representative batch containing every source/facts combination.
        let mut batch = Vec::new();
        for source_kind in ALL_SOURCES {
            for mask in 0..32u8 {
                batch.push(element(source_kind, mask));
            }
        }

        let (kept, dropped) = filter_batch(&batch);
        assert_eq!(batch.len(), kept.len() + dropped.len());
        assert_eq!(batch_counts(&batch), (kept.len(), dropped.len()));

        // Every drop reason is reachable in the exhaustive batch.
        for reason in ALL_REASONS {
            assert!(
                dropped.contains(&reason),
                "drop reason {reason:?} never produced"
            );
        }
        // 32 deterministicStatic + 1 llmDraft (all true) kept.
        assert_eq!(kept.len(), 33);
        assert_eq!(dropped.len(), 31);
    }

    #[test]
    fn counts_permutation_invariant() {
        let batch = [
            element(SourceKind::DeterministicStatic, 0b00000),
            element(SourceKind::LlmDraft, 0b00000),
            element(SourceKind::LlmDraft, 0b11111),
            element(SourceKind::LlmDraft, 0b00111),
        ];
        let expected = batch_counts(&batch);
        assert_eq!(expected, (2, 2));

        for perm in permutations(&batch) {
            assert_eq!(batch_counts(&perm), expected, "perm = {perm:?}");
        }
    }

    #[test]
    fn drop_reason_as_str_parse_roundtrips_oracle_spellings() {
        for reason in ALL_REASONS {
            let spelling = reason.as_str();
            assert_eq!(DropReason::parse(spelling), Some(reason), "{spelling}");
        }
        assert_eq!(
            ALL_REASONS
                .iter()
                .map(|reason| reason.as_str())
                .collect::<Vec<_>>(),
            [
                "fileMissing",
                "rangeInvalid",
                "spanTooWide",
                "snippetMismatch",
                "anchorMismatch",
            ]
        );
        assert_eq!(DropReason::parse("file_missing"), None);
        assert_eq!(DropReason::parse(""), None);
    }

    #[test]
    fn verify_element_is_const_usable() {
        const RESULT: VerifyResult = verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: true,
            },
        );
        assert_eq!(RESULT, VerifyResult::Kept(Evidence::Cited));

        const ALL_TRUE: bool = CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches: true,
        }
        .all();
        const {
            assert!(ALL_TRUE);
        }
    }
}
