//! Probe verdict reconciliation mirroring `formal/NascaProofs/Probe.lean`.
//!
//! See `docs/implementation.md`, sections 3 and 9.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Probe.json` and compare
//! exact values.
//!
//! ## Oracle JSON encoding
//!
//! `formal/oracle/Probe.json` encodes values with the shared conventions from
//! `formal/OracleExport/Gen.lean`: structs are JSON objects with the exact Lean
//! field names, nullary constructors are JSON strings, constructors with
//! fields are arrays `["constructor", field...]`, `Option Nat` is a number or
//! `null`, `Bool` is JSON `true`/`false`, and `Evidence` is `"inferred"`,
//! `"cited"`, `"static"`, or `["observed", n]`.
//!
//! The Rust mirror maps those values as follows:
//!
//! - `PrimType`: `"null" | "bool" | "int" | "number" | "string" | "array" |
//!   "object"` maps to [`PrimType`] (`Null`, `Bool`, `Int`, `Number`, `String`,
//!   `Array`, `Object`).
//! - `ObservedPresence`: `"missing"` maps to [`ObservedPresence::Missing`];
//!   `["present", <PrimType>]` maps to [`ObservedPresence::Present`].
//! - `ProbeVerdict`: `"confirmed" | "typeMismatch" | "missingRequired" |
//!   "undocumentedField" | "unexpectedStatus"` maps to [`ProbeVerdict`]
//!   (`Confirmed`, `TypeMismatch`, `MissingRequired`, `UndocumentedField`,
//!   `UnexpectedStatus`).
//! - `Observation`: `{"statusOk": Bool, "expected": PrimType or null,
//!   "required": Bool, "observed": ObservedPresence}` maps to [`Observation`]
//!   fields `status_ok`, `expected`, `required`, `observed`.
//! - `ProbeState`: `{"evidence": Evidence, "citation": Nat or null}` maps to
//!   [`ProbeState`] fields `evidence`, `citation`.
//! - `ProbeOutcome`: `{"verdict": ProbeVerdict, "requeue": Bool, "evidence":
//!   Evidence, "citation": Nat or null}` maps to [`ProbeOutcome`].
//! - `applyVerdict` input `{"verdict": ProbeVerdict, "state": ProbeState}`
//!   maps to [`apply_verdict`]; `reconcile` input `{"observation": Observation,
//!   "state": ProbeState}` maps to [`reconcile`]. Function names in the oracle
//!   are `verdictOf`/`verdict_of`, `emitsTask`/`emits_task`, `confirm`/`confirm`,
//!   `applyVerdict`/`apply_verdict`, and `reconcile`/`reconcile`.
//!
//! ## Citation token
//!
//! `citation` is an opaque token for the original `file:line` citation (`None`
//! when uncited), mirroring `Option Nat` in Lean with [`CitationToken`] =
//! `u64`. Reconciliation never rewrites or allocates the token; callers such as
//! `src/io/probe_runner.rs` assign stable integer ids per cited `file:line`.
//! Lean proves identity preservation, not token allocation.
//!
//! ## Boundary
//!
//! Not modelled here: HTTP execution, variable capture, JSON parsing, `$ref`
//! traversal across shared schemas, response sanitization, the contents of the
//! emitted requeue task, and non-JSON routes verified on status and
//! `Content-Type` only. Those belong to `src/io/probe_runner.rs` and the store;
//! this module models only the finite verdict, evidence and requeue decision.
//! In particular, [`Observation::status_ok`] is the already-computed result of
//! checking the HTTP status against the step's expected statuses.

use crate::core::evidence::{Evidence, apply_probe};

/// Opaque token for the original `file:line` citation (`None` when uncited).
///
/// Mirrors `Option Nat` in `formal/NascaProofs/Probe.lean`; this module only
/// preserves the token and never allocates or rewrites it.
pub type CitationToken = u64;

/// The seven JSON primitive type tags tracked by the probe model.
///
/// Mirrors `PrimType` in `formal/NascaProofs/Probe.lean`:
/// `null | bool | int | number | string | array | object`. `int` and `number`
/// are distinct tags; no numeric coercion or subtype acceptance is modelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimType {
    /// JSON `null`.
    Null,
    /// JSON boolean.
    Bool,
    /// JSON integer.
    Int,
    /// JSON number.
    Number,
    /// JSON string.
    String,
    /// JSON array.
    Array,
    /// JSON object.
    Object,
}

/// What a live response showed for one field: absent, or present with a
/// primitive type tag.
///
/// Mirrors `ObservedPresence` in `formal/NascaProofs/Probe.lean`:
/// `missing | present (ty : PrimType)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObservedPresence {
    /// The field was absent from the response.
    Missing,
    /// The field was present with the given primitive type tag.
    Present(PrimType),
}

/// The verdict of reconciling one observation against the drafted schema.
///
/// Mirrors `ProbeVerdict` in `formal/NascaProofs/Probe.lean`:
/// `confirmed | typeMismatch | missingRequired | undocumentedField |
/// unexpectedStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeVerdict {
    /// The observation is consistent with the drafted schema.
    Confirmed,
    /// The field was present with a different primitive type.
    TypeMismatch,
    /// A required documented field was absent.
    MissingRequired,
    /// A field absent from the drafted schema was present in the response.
    UndocumentedField,
    /// The HTTP status did not match the step's expected statuses.
    UnexpectedStatus,
}

/// One field observation against the drafted schema.
///
/// Mirrors `Observation` in `formal/NascaProofs/Probe.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Observation {
    /// Whether the HTTP status matched the step's expected statuses.
    pub status_ok: bool,
    /// The documented field type; `None` means the field is undocumented.
    pub expected: Option<PrimType>,
    /// Whether the drafted schema requires the field.
    pub required: bool,
    /// What the live response showed for the field.
    pub observed: ObservedPresence,
}

/// The evidence and citation state of the element being reconciled.
///
/// Mirrors `ProbeState` in `formal/NascaProofs/Probe.lean`. `citation` is an
/// opaque token for the original `file:line` citation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbeState {
    /// The evidence grade attached to the element.
    pub evidence: Evidence,
    /// The opaque citation token, when the element is cited.
    pub citation: Option<CitationToken>,
}

/// The result of reconciling one observation.
///
/// Mirrors `ProbeOutcome` in `formal/NascaProofs/Probe.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbeOutcome {
    /// The classification of the observation.
    pub verdict: ProbeVerdict,
    /// Whether a requeue task must be enqueued for the agent.
    pub requeue: bool,
    /// The evidence grade after applying the verdict.
    pub evidence: Evidence,
    /// The original citation token, preserved unchanged.
    pub citation: Option<CitationToken>,
}

/// Primitive type tag equality, expressed as a match so [`verdict_of`] stays
/// usable in const contexts.
const fn prim_type_eq(a: PrimType, b: PrimType) -> bool {
    matches!(
        (a, b),
        (PrimType::Null, PrimType::Null)
            | (PrimType::Bool, PrimType::Bool)
            | (PrimType::Int, PrimType::Int)
            | (PrimType::Number, PrimType::Number)
            | (PrimType::String, PrimType::String)
            | (PrimType::Array, PrimType::Array)
            | (PrimType::Object, PrimType::Object)
    )
}

/// Verdict classification, in the blueprint's order: an unexpected status
/// dominates; then an undocumented field present in the response; then
/// required presence; then primitive type equality.
///
/// Mirrors `verdictOf` in `formal/NascaProofs/Probe.lean`.
#[must_use]
pub const fn verdict_of(observation: Observation) -> ProbeVerdict {
    if !observation.status_ok {
        return ProbeVerdict::UnexpectedStatus;
    }
    match (observation.expected, observation.observed) {
        (None, ObservedPresence::Missing) => ProbeVerdict::Confirmed,
        (None, ObservedPresence::Present(_)) => ProbeVerdict::UndocumentedField,
        (Some(_), ObservedPresence::Missing) => {
            if observation.required {
                ProbeVerdict::MissingRequired
            } else {
                ProbeVerdict::Confirmed
            }
        }
        (Some(expected), ObservedPresence::Present(observed)) => {
            if prim_type_eq(expected, observed) {
                ProbeVerdict::Confirmed
            } else {
                ProbeVerdict::TypeMismatch
            }
        }
    }
}

/// Only a confirmed verdict terminates without a requeue task.
///
/// Mirrors `emitsTask` in `formal/NascaProofs/Probe.lean`.
#[must_use]
pub const fn emits_task(verdict: ProbeVerdict) -> bool {
    match verdict {
        ProbeVerdict::Confirmed => false,
        ProbeVerdict::TypeMismatch
        | ProbeVerdict::MissingRequired
        | ProbeVerdict::UndocumentedField
        | ProbeVerdict::UnexpectedStatus => true,
    }
}

/// Live confirmation strengthens evidence to `Observed`: an existing
/// `Observed(n)` count increments, any other grade becomes `Observed(1)`.
/// Shares `Evidence.applyProbe true` with the Lean mirror.
///
/// Mirrors `confirm` in `formal/NascaProofs/Probe.lean`.
#[must_use]
pub const fn confirm(evidence: Evidence) -> Evidence {
    apply_probe(true, evidence)
}

/// Apply a verdict's evidence effect. Mismatches leave the evidence state
/// unchanged; every verdict leaves the citation untouched.
///
/// Mirrors `applyVerdict` in `formal/NascaProofs/Probe.lean`.
#[must_use]
pub const fn apply_verdict(verdict: ProbeVerdict, state: ProbeState) -> ProbeState {
    match verdict {
        ProbeVerdict::Confirmed => ProbeState {
            evidence: apply_probe(true, state.evidence),
            citation: state.citation,
        },
        ProbeVerdict::TypeMismatch
        | ProbeVerdict::MissingRequired
        | ProbeVerdict::UndocumentedField
        | ProbeVerdict::UnexpectedStatus => state,
    }
}

/// Reconcile one observation against the element's evidence state.
///
/// Mirrors `reconcile` in `formal/NascaProofs/Probe.lean`.
#[must_use]
pub const fn reconcile(observation: Observation, state: ProbeState) -> ProbeOutcome {
    let verdict = verdict_of(observation);
    let next = apply_verdict(verdict, state);
    ProbeOutcome {
        verdict,
        requeue: emits_task(verdict),
        evidence: next.evidence,
        citation: next.citation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PRIM_TYPES: [PrimType; 7] = [
        PrimType::Null,
        PrimType::Bool,
        PrimType::Int,
        PrimType::Number,
        PrimType::String,
        PrimType::Array,
        PrimType::Object,
    ];

    const ALL_PRESENCES: [ObservedPresence; 8] = [
        ObservedPresence::Missing,
        ObservedPresence::Present(PrimType::Null),
        ObservedPresence::Present(PrimType::Bool),
        ObservedPresence::Present(PrimType::Int),
        ObservedPresence::Present(PrimType::Number),
        ObservedPresence::Present(PrimType::String),
        ObservedPresence::Present(PrimType::Array),
        ObservedPresence::Present(PrimType::Object),
    ];

    const ALL_VERDICTS: [ProbeVerdict; 5] = [
        ProbeVerdict::Confirmed,
        ProbeVerdict::TypeMismatch,
        ProbeVerdict::MissingRequired,
        ProbeVerdict::UndocumentedField,
        ProbeVerdict::UnexpectedStatus,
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

    const SAMPLE_CITATIONS: [Option<CitationToken>; 3] = [None, Some(0), Some(42)];

    /// All 2 x 8 x 2 x 8 = 256 observations enumerated by the oracle.
    fn all_observations() -> Vec<Observation> {
        let mut observations = Vec::with_capacity(256);
        for status_ok in [false, true] {
            let expected_options =
                std::iter::once(None).chain(ALL_PRIM_TYPES.into_iter().map(Some));
            for expected in expected_options {
                for required in [false, true] {
                    for observed in ALL_PRESENCES {
                        observations.push(Observation {
                            status_ok,
                            expected,
                            required,
                            observed,
                        });
                    }
                }
            }
        }
        observations
    }

    fn all_states() -> Vec<ProbeState> {
        let mut states = Vec::with_capacity(SAMPLE_EVIDENCE.len() * SAMPLE_CITATIONS.len());
        for evidence in SAMPLE_EVIDENCE {
            for citation in SAMPLE_CITATIONS {
                states.push(ProbeState { evidence, citation });
            }
        }
        states
    }

    fn observation_for_verdict(verdict: ProbeVerdict) -> Observation {
        match verdict {
            ProbeVerdict::Confirmed => Observation {
                status_ok: true,
                expected: None,
                required: false,
                observed: ObservedPresence::Missing,
            },
            ProbeVerdict::TypeMismatch => Observation {
                status_ok: true,
                expected: Some(PrimType::Int),
                required: true,
                observed: ObservedPresence::Present(PrimType::String),
            },
            ProbeVerdict::MissingRequired => Observation {
                status_ok: true,
                expected: Some(PrimType::String),
                required: true,
                observed: ObservedPresence::Missing,
            },
            ProbeVerdict::UndocumentedField => Observation {
                status_ok: true,
                expected: None,
                required: false,
                observed: ObservedPresence::Present(PrimType::String),
            },
            ProbeVerdict::UnexpectedStatus => Observation {
                status_ok: false,
                expected: Some(PrimType::String),
                required: true,
                observed: ObservedPresence::Present(PrimType::String),
            },
        }
    }

    #[test]
    fn verdict_of_covers_all_256_combinations_and_matches_lean() {
        let observations = all_observations();
        assert_eq!(observations.len(), 256);

        let mut confirmed = 0;
        let mut type_mismatch = 0;
        let mut missing_required = 0;
        let mut undocumented_field = 0;
        let mut unexpected_status = 0;

        for observation in observations {
            // Independent restatement of `verdictOf` using `==` on PrimType.
            let expected = if !observation.status_ok {
                ProbeVerdict::UnexpectedStatus
            } else {
                match (observation.expected, observation.observed) {
                    (None, ObservedPresence::Missing) => ProbeVerdict::Confirmed,
                    (None, ObservedPresence::Present(_)) => ProbeVerdict::UndocumentedField,
                    (Some(_), ObservedPresence::Missing) => {
                        if observation.required {
                            ProbeVerdict::MissingRequired
                        } else {
                            ProbeVerdict::Confirmed
                        }
                    }
                    (Some(expected), ObservedPresence::Present(observed)) => {
                        if expected == observed {
                            ProbeVerdict::Confirmed
                        } else {
                            ProbeVerdict::TypeMismatch
                        }
                    }
                }
            };
            let actual = verdict_of(observation);
            assert_eq!(actual, expected, "observation = {observation:?}");

            match actual {
                ProbeVerdict::Confirmed => confirmed += 1,
                ProbeVerdict::TypeMismatch => type_mismatch += 1,
                ProbeVerdict::MissingRequired => missing_required += 1,
                ProbeVerdict::UndocumentedField => undocumented_field += 1,
                ProbeVerdict::UnexpectedStatus => unexpected_status += 1,
            }
        }

        assert_eq!(confirmed, 23);
        assert_eq!(type_mismatch, 84);
        assert_eq!(missing_required, 7);
        assert_eq!(undocumented_field, 14);
        assert_eq!(unexpected_status, 128);
    }

    #[test]
    fn verdict_precedence_unexpected_status_dominates() {
        for observation in all_observations() {
            if observation.status_ok {
                continue;
            }
            assert_eq!(
                verdict_of(observation),
                ProbeVerdict::UnexpectedStatus,
                "observation = {observation:?}"
            );
        }
    }

    #[test]
    fn verdict_of_undocumented_and_required_rules() {
        // Absent undocumented field is confirmed, even when marked required.
        for required in [false, true] {
            let observation = Observation {
                status_ok: true,
                expected: None,
                required,
                observed: ObservedPresence::Missing,
            };
            assert_eq!(verdict_of(observation), ProbeVerdict::Confirmed);
        }

        // Present undocumented field is always undocumentedField.
        for required in [false, true] {
            for present in ALL_PRESENCES.into_iter().skip(1) {
                let observation = Observation {
                    status_ok: true,
                    expected: None,
                    required,
                    observed: present,
                };
                assert_eq!(verdict_of(observation), ProbeVerdict::UndocumentedField);
            }
        }

        // Documented missing field depends only on `required`.
        for prim_type in ALL_PRIM_TYPES {
            for required in [false, true] {
                let observation = Observation {
                    status_ok: true,
                    expected: Some(prim_type),
                    required,
                    observed: ObservedPresence::Missing,
                };
                let expected = if required {
                    ProbeVerdict::MissingRequired
                } else {
                    ProbeVerdict::Confirmed
                };
                assert_eq!(verdict_of(observation), expected);
            }
        }
    }

    #[test]
    fn verdict_of_type_equality_has_no_numeric_coercion() {
        // int and number are distinct tags.
        let int_expected_number_observed = Observation {
            status_ok: true,
            expected: Some(PrimType::Int),
            required: true,
            observed: ObservedPresence::Present(PrimType::Number),
        };
        assert_eq!(
            verdict_of(int_expected_number_observed),
            ProbeVerdict::TypeMismatch
        );

        let number_expected_int_observed = Observation {
            status_ok: true,
            expected: Some(PrimType::Number),
            required: false,
            observed: ObservedPresence::Present(PrimType::Int),
        };
        assert_eq!(
            verdict_of(number_expected_int_observed),
            ProbeVerdict::TypeMismatch
        );

        for expected in ALL_PRIM_TYPES {
            for observed in ALL_PRIM_TYPES {
                let observation = Observation {
                    status_ok: true,
                    expected: Some(expected),
                    required: true,
                    observed: ObservedPresence::Present(observed),
                };
                let verdict = verdict_of(observation);
                if expected == observed {
                    assert_eq!(verdict, ProbeVerdict::Confirmed, "{expected:?}");
                } else {
                    assert_eq!(
                        verdict,
                        ProbeVerdict::TypeMismatch,
                        "{expected:?}/{observed:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn emits_task_is_true_for_every_non_confirmed_verdict() {
        for verdict in ALL_VERDICTS {
            assert_eq!(
                emits_task(verdict),
                verdict != ProbeVerdict::Confirmed,
                "verdict = {verdict:?}"
            );
        }
        assert!(!emits_task(ProbeVerdict::Confirmed));
        assert!(emits_task(ProbeVerdict::TypeMismatch));
        assert!(emits_task(ProbeVerdict::MissingRequired));
        assert!(emits_task(ProbeVerdict::UndocumentedField));
        assert!(emits_task(ProbeVerdict::UnexpectedStatus));
    }

    #[test]
    fn confirm_shares_apply_probe_true() {
        for evidence in SAMPLE_EVIDENCE {
            assert_eq!(confirm(evidence), apply_probe(true, evidence));
        }
        assert_eq!(confirm(Evidence::Inferred), Evidence::Observed(1));
        assert_eq!(confirm(Evidence::Cited), Evidence::Observed(1));
        assert_eq!(confirm(Evidence::Static), Evidence::Observed(1));
        for n in 0..=5 {
            assert_eq!(confirm(Evidence::Observed(n)), Evidence::Observed(n + 1));
        }
    }

    #[test]
    fn apply_verdict_on_every_verdict_and_state() {
        for verdict in ALL_VERDICTS {
            for evidence in SAMPLE_EVIDENCE {
                for citation in SAMPLE_CITATIONS {
                    let state = ProbeState { evidence, citation };
                    let actual = apply_verdict(verdict, state);
                    let expected = if verdict == ProbeVerdict::Confirmed {
                        ProbeState {
                            evidence: apply_probe(true, evidence),
                            citation,
                        }
                    } else {
                        state
                    };
                    assert_eq!(actual, expected, "{verdict:?}, {state:?}");
                }
            }
        }
    }

    #[test]
    fn reconcile_matches_lean_on_all_256_observations_against_fixed_state() {
        let fixed_state = ProbeState {
            evidence: Evidence::Cited,
            citation: Some(7),
        };
        for observation in all_observations() {
            let verdict = verdict_of(observation);
            let outcome = reconcile(observation, fixed_state);
            let expected_evidence = if verdict == ProbeVerdict::Confirmed {
                Evidence::Observed(1)
            } else {
                Evidence::Cited
            };
            assert_eq!(
                outcome,
                ProbeOutcome {
                    verdict,
                    requeue: emits_task(verdict),
                    evidence: expected_evidence,
                    citation: Some(7),
                },
                "observation = {observation:?}"
            );
        }
    }

    #[test]
    fn reconcile_one_observation_per_verdict_against_every_state() {
        for verdict in ALL_VERDICTS {
            let observation = observation_for_verdict(verdict);
            assert_eq!(verdict_of(observation), verdict);
            for state in all_states() {
                let outcome = reconcile(observation, state);
                assert_eq!(outcome.verdict, verdict);
                assert_eq!(outcome.requeue, emits_task(verdict));
                assert_eq!(outcome.citation, state.citation);
                if verdict == ProbeVerdict::Confirmed {
                    assert_eq!(outcome.evidence, apply_probe(true, state.evidence));
                } else {
                    assert_eq!(outcome.evidence, state.evidence);
                }
            }
        }
    }

    #[test]
    fn mismatch_emits_task_and_never_upgrades_evidence() {
        for observation in all_observations() {
            for state in all_states() {
                let outcome = reconcile(observation, state);
                if outcome.verdict != ProbeVerdict::Confirmed {
                    assert!(outcome.requeue, "{observation:?}, {state:?}");
                    assert_eq!(outcome.evidence, state.evidence);
                    assert_eq!(outcome.citation, state.citation);
                }
            }
        }
    }

    #[test]
    fn confirmed_preserves_citation_and_yields_positive_observed() {
        for observation in all_observations() {
            for state in all_states() {
                let outcome = reconcile(observation, state);
                if outcome.verdict != ProbeVerdict::Confirmed {
                    continue;
                }
                match outcome.evidence {
                    Evidence::Observed(n) => assert!(n >= 1, "{observation:?}, {state:?}"),
                    other => panic!("confirmed did not yield observed: {other:?}"),
                }
                assert_eq!(outcome.citation, state.citation);
                if let Evidence::Observed(m) = state.evidence {
                    assert_eq!(outcome.evidence, Evidence::Observed(m + 1));
                }
            }
        }
    }

    #[test]
    fn confirmed_no_requeue() {
        for observation in all_observations() {
            for state in all_states() {
                let outcome = reconcile(observation, state);
                if outcome.verdict == ProbeVerdict::Confirmed {
                    assert!(!outcome.requeue, "{observation:?}, {state:?}");
                }
            }
        }
    }

    #[test]
    fn status_failure_requeues_without_touching_evidence() {
        // Non-JSON routes are verified on status and Content-Type outside this
        // model; here `status_ok = false` is the only status signal and it
        // dominates every field combination, including an otherwise confirmed
        // absent undocumented field.
        let state = ProbeState {
            evidence: Evidence::Cited,
            citation: Some(42),
        };
        for observation in all_observations() {
            if observation.status_ok {
                continue;
            }
            let outcome = reconcile(observation, state);
            assert_eq!(outcome.verdict, ProbeVerdict::UnexpectedStatus);
            assert!(outcome.requeue);
            assert_eq!(outcome.evidence, Evidence::Cited);
            assert_eq!(outcome.citation, Some(42));
        }
    }
}
