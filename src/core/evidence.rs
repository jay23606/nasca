//! Evidence grades and merge rules mirroring `formal/NascaProofs/Evidence.lean`.
//!
//! See `docs/implementation.md`, section 3.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Evidence.json` and compare
//! exact values.

/// Evidence grade attached to an OpenAPI element.
///
/// Mirrors `Evidence` in `formal/NascaProofs/Evidence.lean`:
/// `inferred | cited | static | observed (n : Nat)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Evidence {
    /// Drafted description with no direct code citation.
    #[default]
    Inferred,
    /// Backed by a verified `file:line` citation.
    Cited,
    /// Derived deterministically by an adapter from static source.
    Static,
    /// Confirmed by live probing (`n >= 1` when admissible).
    ///
    /// The count saturates at `u32::MAX` instead of overflowing; Lean models
    /// the same monotone increment over unbounded `Nat`.
    Observed(u32),
}

/// The kinds of OpenAPI elements that carry evidence.
///
/// Mirrors `ElementKind` in `formal/NascaProofs/Evidence.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementKind {
    /// An OpenAPI operation (method + path).
    Operation,
    /// A parameter.
    Param,
    /// A request body field.
    RequestField,
    /// A response body field.
    ResponseField,
    /// An HTTP status code.
    StatusCode,
    /// A response header.
    Header,
    /// A security requirement.
    Security,
    /// A description annotation.
    Description,
}

impl ElementKind {
    /// Whether an element kind is structural. Descriptions are annotations;
    /// every other kind is part of the API's structural contract and may never
    /// be guessed (`Inferred`).
    #[must_use]
    pub const fn is_structural(self) -> bool {
        match self {
            Self::Description => false,
            Self::Operation
            | Self::Param
            | Self::RequestField
            | Self::ResponseField
            | Self::StatusCode
            | Self::Header
            | Self::Security => true,
        }
    }

    /// Stable model spelling for the `drops.element_kind` column and the
    /// oracle encoding (`operation`, `requestField`, ...), matching
    /// `formal/oracle/Evidence.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operation => "operation",
            Self::Param => "param",
            Self::RequestField => "requestField",
            Self::ResponseField => "responseField",
            Self::StatusCode => "statusCode",
            Self::Header => "header",
            Self::Security => "security",
            Self::Description => "description",
        }
    }

    /// Parse an element-kind spelling (inverse of [`Self::as_str`]).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "operation" => Some(Self::Operation),
            "param" => Some(Self::Param),
            "requestField" => Some(Self::RequestField),
            "responseField" => Some(Self::ResponseField),
            "statusCode" => Some(Self::StatusCode),
            "header" => Some(Self::Header),
            "security" => Some(Self::Security),
            "description" => Some(Self::Description),
            _ => None,
        }
    }
}

/// Join of two evidence grades: the stronger grade wins
/// (`Inferred < Cited < Static < Observed`), and two live-probe counts combine
/// by taking the larger count (never by adding). This is the semilattice join
/// used by parallel assembly.
///
/// Mirrors `mergeEvidence` in `formal/NascaProofs/Evidence.lean`.
#[must_use]
pub const fn merge_evidence(a: Evidence, b: Evidence) -> Evidence {
    match (a, b) {
        (Evidence::Inferred, e) | (e, Evidence::Inferred) => e,
        (Evidence::Cited, Evidence::Cited) => Evidence::Cited,
        (Evidence::Cited, Evidence::Static) | (Evidence::Static, Evidence::Cited) => {
            Evidence::Static
        }
        (Evidence::Static, Evidence::Static) => Evidence::Static,
        (Evidence::Observed(n), Evidence::Observed(m)) => {
            Evidence::Observed(if n >= m { n } else { m })
        }
        (Evidence::Observed(n), _) => Evidence::Observed(n),
        (_, Evidence::Observed(n)) => Evidence::Observed(n),
    }
}

/// Whether evidence `e` is admissible for element kind `k`: structural
/// elements may not be `Inferred`, and an `Observed` count must be positive.
///
/// Mirrors `isAdmissible` in `formal/NascaProofs/Evidence.lean`.
#[must_use]
pub const fn is_admissible(k: ElementKind, e: Evidence) -> bool {
    match e {
        Evidence::Inferred => !k.is_structural(),
        Evidence::Cited => true,
        Evidence::Static => true,
        Evidence::Observed(n) => n >= 1,
    }
}

impl Evidence {
    /// Production spelling consistent with the oracle encoding.
    ///
    /// The oracle encodes nullary constructors as `inferred`, `cited`, and
    /// `static`, and `Observed(n)` as the JSON pair `["observed", n]`. The
    /// string form returns `"inferred"`, `"cited"`, `"static"`, or
    /// `"observed:<n>"` (for example `observed:3`) for logs, diagnostics, and
    /// text columns.
    #[must_use]
    pub fn as_str(self) -> String {
        match self {
            Self::Inferred => "inferred".to_owned(),
            Self::Cited => "cited".to_owned(),
            Self::Static => "static".to_owned(),
            Self::Observed(count) => format!("observed:{count}"),
        }
    }

    /// Evidence strength order induced by the merge join: `a.le(b)` holds when
    /// merging `a` with `b` yields `b`, i.e. `b` is at least as strong as `a`.
    ///
    /// Mirrors `Evidence.le` in `formal/NascaProofs/Evidence.lean`.
    #[must_use]
    pub fn le(self, other: Evidence) -> bool {
        merge_evidence(self, other) == other
    }
}

/// Apply a probe outcome to evidence. A confirmed probe (`true`) strengthens
/// the grade to `Observed`: an existing `Observed(n)` increments to
/// `Observed(n + 1)` and every other grade becomes `Observed(1)`. A mismatch
/// (`false`) leaves the grade unchanged.
///
/// Mirrors `applyProbe` in `formal/NascaProofs/Evidence.lean`.
#[must_use]
pub const fn apply_probe(confirmed: bool, e: Evidence) -> Evidence {
    match e {
        Evidence::Observed(n) => {
            if confirmed {
                Evidence::Observed(n.saturating_add(1))
            } else {
                Evidence::Observed(n)
            }
        }
        Evidence::Inferred => {
            if confirmed {
                Evidence::Observed(1)
            } else {
                Evidence::Inferred
            }
        }
        Evidence::Cited => {
            if confirmed {
                Evidence::Observed(1)
            } else {
                Evidence::Cited
            }
        }
        Evidence::Static => {
            if confirmed {
                Evidence::Observed(1)
            } else {
                Evidence::Static
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_KINDS: [ElementKind; 8] = [
        ElementKind::Operation,
        ElementKind::Param,
        ElementKind::RequestField,
        ElementKind::ResponseField,
        ElementKind::StatusCode,
        ElementKind::Header,
        ElementKind::Security,
        ElementKind::Description,
    ];

    const SAMPLE_EVIDENCE: [Evidence; 7] = [
        Evidence::Inferred,
        Evidence::Cited,
        Evidence::Static,
        Evidence::Observed(0),
        Evidence::Observed(1),
        Evidence::Observed(2),
        Evidence::Observed(7),
    ];

    #[test]
    fn is_structural_matches_lean_table() {
        for kind in ALL_KINDS {
            let expected = kind != ElementKind::Description;
            assert_eq!(kind.is_structural(), expected, "kind = {kind:?}");
        }
        assert!(!ElementKind::Description.is_structural());
    }

    #[test]
    fn merge_evidence_truth_table() {
        use Evidence::{Cited, Inferred, Observed, Static};

        // Inferred is the identity element.
        for e in SAMPLE_EVIDENCE {
            assert_eq!(merge_evidence(Inferred, e), e);
            assert_eq!(merge_evidence(e, Inferred), e);
        }

        // Non-observed grades join by maximum grade.
        assert_eq!(merge_evidence(Cited, Cited), Cited);
        assert_eq!(merge_evidence(Cited, Static), Static);
        assert_eq!(merge_evidence(Static, Cited), Static);
        assert_eq!(merge_evidence(Static, Static), Static);

        // Observed dominates non-observed grades and combines by max count.
        for n in 0..=5 {
            for e in [Inferred, Cited, Static] {
                assert_eq!(merge_evidence(Observed(n), e), Observed(n));
                assert_eq!(merge_evidence(e, Observed(n)), Observed(n));
            }
            for m in 0..=5 {
                assert_eq!(merge_evidence(Observed(n), Observed(m)), Observed(n.max(m)));
            }
        }
    }

    #[test]
    fn merge_commutative() {
        for a in SAMPLE_EVIDENCE {
            for b in SAMPLE_EVIDENCE {
                assert_eq!(merge_evidence(a, b), merge_evidence(b, a), "{a:?}, {b:?}");
            }
        }
    }

    #[test]
    fn merge_associative() {
        for a in SAMPLE_EVIDENCE {
            for b in SAMPLE_EVIDENCE {
                for c in SAMPLE_EVIDENCE {
                    assert_eq!(
                        merge_evidence(merge_evidence(a, b), c),
                        merge_evidence(a, merge_evidence(b, c)),
                        "{a:?}, {b:?}, {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn merge_idempotent() {
        for e in SAMPLE_EVIDENCE {
            assert_eq!(merge_evidence(e, e), e, "{e:?}");
        }
    }

    #[test]
    fn merge_is_order_independent_for_parallel_assembly() {
        let mut order = SAMPLE_EVIDENCE;
        // Reference left fold.
        let expected = order
            .iter()
            .copied()
            .fold(Evidence::Inferred, merge_evidence);
        assert_eq!(expected, Evidence::Observed(7));

        order.reverse();
        let actual = order
            .iter()
            .copied()
            .fold(Evidence::Inferred, merge_evidence);
        assert_eq!(actual, expected);
    }

    #[test]
    fn is_admissible_matches_lean_rules() {
        for kind in ALL_KINDS {
            assert_eq!(
                is_admissible(kind, Evidence::Inferred),
                !kind.is_structural(),
                "inferred for {kind:?}"
            );
            assert!(is_admissible(kind, Evidence::Cited), "cited for {kind:?}");
            assert!(is_admissible(kind, Evidence::Static), "static for {kind:?}");
            assert!(
                !is_admissible(kind, Evidence::Observed(0)),
                "observed(0) for {kind:?}"
            );
            for n in 1..=5 {
                assert!(
                    is_admissible(kind, Evidence::Observed(n)),
                    "observed({n}) for {kind:?}"
                );
            }
        }
    }

    #[test]
    fn structural_never_inferred() {
        for kind in ALL_KINDS {
            if !kind.is_structural() {
                continue;
            }
            for e in SAMPLE_EVIDENCE {
                if is_admissible(kind, e) {
                    assert_ne!(e, Evidence::Inferred, "{kind:?} admitted inferred");
                }
            }
        }
    }

    #[test]
    fn observed_positive_when_admissible() {
        for kind in ALL_KINDS {
            for n in 0..=5 {
                if is_admissible(kind, Evidence::Observed(n)) {
                    assert!(n >= 1, "{kind:?} admitted observed({n})");
                }
            }
        }
    }

    #[test]
    fn evidence_le_is_merge_order() {
        for a in SAMPLE_EVIDENCE {
            for b in SAMPLE_EVIDENCE {
                assert_eq!(a.le(b), merge_evidence(a, b) == b, "le({a:?}, {b:?})");
            }
        }
    }

    #[test]
    fn evidence_le_strength_order() {
        // inferred < cited < static < observed(n) for positive n.
        assert!(Evidence::Inferred.le(Evidence::Cited));
        assert!(Evidence::Inferred.le(Evidence::Static));
        assert!(Evidence::Inferred.le(Evidence::Observed(1)));
        assert!(Evidence::Cited.le(Evidence::Static));
        assert!(Evidence::Cited.le(Evidence::Observed(1)));
        assert!(Evidence::Static.le(Evidence::Observed(1)));

        assert!(!Evidence::Cited.le(Evidence::Inferred));
        assert!(!Evidence::Static.le(Evidence::Cited));
        assert!(!Evidence::Observed(1).le(Evidence::Static));
        assert!(!Evidence::Observed(2).le(Evidence::Observed(1)));
        assert!(Evidence::Observed(1).le(Evidence::Observed(2)));

        // Reflexive and antisymmetric on the sample set.
        for a in SAMPLE_EVIDENCE {
            assert!(a.le(a));
            for b in SAMPLE_EVIDENCE {
                if a.le(b) && b.le(a) {
                    assert_eq!(a, b);
                }
            }
        }
    }

    #[test]
    fn apply_probe_confirmed_matches_lean() {
        assert_eq!(apply_probe(true, Evidence::Inferred), Evidence::Observed(1));
        assert_eq!(apply_probe(true, Evidence::Cited), Evidence::Observed(1));
        assert_eq!(apply_probe(true, Evidence::Static), Evidence::Observed(1));
        for n in 0..=5 {
            assert_eq!(
                apply_probe(true, Evidence::Observed(n)),
                Evidence::Observed(n.saturating_add(1))
            );
        }
    }

    #[test]
    fn apply_probe_mismatch_is_identity() {
        for e in SAMPLE_EVIDENCE {
            assert_eq!(apply_probe(false, e), e, "{e:?}");
        }
    }

    #[test]
    fn probe_confirm_monotone() {
        for e in SAMPLE_EVIDENCE {
            let confirmed = apply_probe(true, e);
            assert!(e.le(confirmed), "{e:?} not <= {confirmed:?}");

            match confirmed {
                Evidence::Observed(n) => assert!(n >= 1),
                other => panic!("confirmed probe did not yield observed: {other:?}"),
            }

            if let Evidence::Observed(m) = e {
                assert_eq!(confirmed, Evidence::Observed(m + 1));
            }
        }
    }

    #[test]
    fn probe_confirm_saturates_at_u32_max() {
        assert_eq!(
            apply_probe(true, Evidence::Observed(u32::MAX)),
            Evidence::Observed(u32::MAX)
        );
    }

    #[test]
    fn probe_mismatch_never_upgrades() {
        for e in SAMPLE_EVIDENCE {
            let mismatch = apply_probe(false, e);
            assert_eq!(mismatch, e);
            if let Evidence::Observed(n) = mismatch {
                assert_eq!(e, Evidence::Observed(n));
            }
        }
    }

    #[test]
    fn element_kind_as_str_parse_roundtrips_oracle_spellings() {
        for kind in ALL_KINDS {
            let spelling = kind.as_str();
            assert_eq!(ElementKind::parse(spelling), Some(kind), "{spelling}");
        }
        assert_eq!(
            ALL_KINDS
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>(),
            [
                "operation",
                "param",
                "requestField",
                "responseField",
                "statusCode",
                "header",
                "security",
                "description",
            ]
        );
        assert_eq!(ElementKind::parse("Operation"), None);
        assert_eq!(ElementKind::parse(""), None);
    }

    #[test]
    fn evidence_as_str_matches_oracle_encoding() {
        assert_eq!(Evidence::Inferred.as_str(), "inferred");
        assert_eq!(Evidence::Cited.as_str(), "cited");
        assert_eq!(Evidence::Static.as_str(), "static");
        assert_eq!(Evidence::Observed(0).as_str(), "observed:0");
        assert_eq!(Evidence::Observed(3).as_str(), "observed:3");
    }
}
