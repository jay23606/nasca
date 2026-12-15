/-
# Probe verdict reconciliation

Models `src/core/probe.rs`: the finite primitive-type tags (`PrimType`),
what a live response showed for one field (`ObservedPresence`), the verdicts
a probe can return (`ProbeVerdict`), and the pure reconciliation decision
(`verdictOf`, `reconcile`) that turns an observation into evidence, citation
and requeue effects.

The definitions are executable and decidable so `OracleExport` can enumerate
them directly. `reconcile` is the single decision function the Rust mirror
follows rule for rule.

## Abstractions

* `PrimType` keeps the seven JSON primitive tags; `int` and `number` are
  distinct tags (no numeric coercion or subtype acceptance is modelled).
* `Observation.expected = none` means the field is undocumented in the
  drafted schema. `Observation.statusOk` is the result of checking the HTTP
  status against the step's expected statuses; the real status code and the
  sanitized response JSON carried by a requeue task are not modelled.
* `ProbeState.citation` is an opaque token for the original `file:line`
  citation (`none` when uncited); `reconcile` never rewrites it, and the
  confirmed-evidence theorem states that preservation. The oracle and the
  Rust mirror must use the same token abstraction (for example, a stable
  integer id per cited `file:line`); Lean proves identity preservation, not
  token allocation.
* Evidence is the shared `Evidence` type from `NascaProofs.Evidence`.
  Confirmation moves any grade to `observed` (incrementing an existing
  `observed` count) and mismatch leaves the grade unchanged. `confirm` uses
  the shared `applyProbe true` transition from `Evidence.lean`, and the Rust
  mirror (T2.6) must share the same transition.
* An absent undocumented field (`expected = none`, `observed = missing`) is
  `confirmed`: absence is consistent with the drafted schema. Like every
  confirmed verdict it records a successful live check by moving evidence to
  `observed` (incrementing an existing count); it does not claim a field value
  was observed.

## Boundary

Not modelled, so not guaranteed here: HTTP execution, variable capture, JSON
parsing, `$ref` traversal across shared schemas, response sanitization, the
contents of the emitted requeue task, and non-JSON routes verified on status
and `Content-Type` only. Those belong to `src/io/probe_runner.rs` and the
store; Lean proves only the finite verdict/evidence/requeue decision.
-/

import NascaProofs.Evidence

namespace Nasca.Probe

/-- The seven JSON primitive type tags tracked by the probe model. -/
inductive PrimType
  | null
  | bool
  | int
  | number
  | string
  | array
  | object
  deriving DecidableEq, Repr

/-- What a live response showed for one field: absent, or present with a
primitive type tag. -/
inductive ObservedPresence
  | missing
  | present (ty : PrimType)
  deriving DecidableEq, Repr

/-- The verdict of reconciling one observation against the drafted schema. -/
inductive ProbeVerdict
  | confirmed
  | typeMismatch
  | missingRequired
  | undocumentedField
  | unexpectedStatus
  deriving DecidableEq, Repr

/-- One field observation against the drafted schema. -/
structure Observation where
  /-- Whether the HTTP status matched the step's expected statuses. -/
  statusOk : Bool
  /-- The documented field type; `none` means the field is undocumented. -/
  expected : Option PrimType
  /-- Whether the drafted schema requires the field. -/
  required : Bool
  /-- What the live response showed for the field. -/
  observed : ObservedPresence
  deriving DecidableEq, Repr

/-- The evidence and citation state of the element being reconciled.
`citation` is an opaque token for the original `file:line` citation. -/
structure ProbeState where
  evidence : Evidence
  citation : Option Nat
  deriving DecidableEq, Repr

/-- The result of reconciling one observation. -/
structure ProbeOutcome where
  verdict : ProbeVerdict
  /-- Whether a requeue task must be enqueued for the agent. -/
  requeue : Bool
  evidence : Evidence
  citation : Option Nat
  deriving DecidableEq, Repr

/-- Verdict classification, in the blueprint's order: an unexpected status
dominates; then an undocumented field present in the response; then required
presence; then primitive type equality. -/
def verdictOf (o : Observation) : ProbeVerdict :=
  if !o.statusOk then
    .unexpectedStatus
  else
    match o.expected, o.observed with
    | none, .missing => .confirmed
    | none, .present _ => .undocumentedField
    | some _, .missing => if o.required then .missingRequired else .confirmed
    | some e, .present t => if e = t then .confirmed else .typeMismatch

/-- Only a confirmed verdict terminates without a requeue task. -/
def emitsTask : ProbeVerdict → Bool
  | .confirmed => false
  | .typeMismatch => true
  | .missingRequired => true
  | .undocumentedField => true
  | .unexpectedStatus => true

/-- Live confirmation strengthens evidence to `observed`: an existing
`observed n` count increments, any other grade becomes `observed 1`. Shares
`Evidence.applyProbe true` with the Rust mirror (T2.6). -/
def confirm : Evidence → Evidence := applyProbe true

/-- Apply a verdict's evidence effect. Mismatches leave the evidence state
unchanged; every verdict leaves the citation untouched. -/
def applyVerdict (v : ProbeVerdict) (s : ProbeState) : ProbeState :=
  match v with
  | .confirmed => { s with evidence := applyProbe true s.evidence }
  | _ => s

/-- Reconcile one observation against the element's evidence state. -/
def reconcile (o : Observation) (s : ProbeState) : ProbeOutcome :=
  let v := verdictOf o
  let s' := applyVerdict v s
  { verdict := v
    requeue := emitsTask v
    evidence := s'.evidence
    citation := s'.citation }

/-- Every non-confirmed verdict emits a requeue task. -/
theorem mismatch_emits_task (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict ≠ .confirmed) :
    (reconcile o s).requeue = true := by
  simp only [reconcile] at h ⊢
  cases hv : verdictOf o with
  | confirmed => exact absurd hv h
  | typeMismatch => rfl
  | missingRequired => rfl
  | undocumentedField => rfl
  | unexpectedStatus => rfl

/-- Mismatches never upgrade evidence: the evidence grade is returned
unchanged, so an element that was not `observed` stays that way. -/
theorem mismatch_not_observed (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict ≠ .confirmed) :
    (reconcile o s).evidence = s.evidence := by
  simp only [reconcile] at h ⊢
  cases hv : verdictOf o with
  | confirmed => exact absurd hv h
  | typeMismatch => rfl
  | missingRequired => rfl
  | undocumentedField => rfl
  | unexpectedStatus => rfl

/-- Live confirmation strengthens evidence to an `observed` count of at least
one while keeping the original citation unchanged. -/
theorem confirmed_preserves_citation (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict = .confirmed) :
    (∃ n, 1 ≤ n ∧ (reconcile o s).evidence = .observed n) ∧
      (reconcile o s).citation = s.citation := by
  have hv : verdictOf o = .confirmed := by
    simpa only [reconcile] using h
  refine ⟨?_, ?_⟩
  · simp [reconcile, applyVerdict, hv, applyProbe]
    cases s.evidence with
    | inferred => exact ⟨1, by omega, rfl⟩
    | cited => exact ⟨1, by omega, rfl⟩
    | static => exact ⟨1, by omega, rfl⟩
    | observed n => exact ⟨n + 1, by omega, rfl⟩
  · simp [reconcile, applyVerdict, hv, applyProbe]

/-- Clean runs terminate: confirmed verdicts enqueue no requeue task. -/
theorem confirmed_no_requeue (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict = .confirmed) :
    (reconcile o s).requeue = false := by
  have hv : verdictOf o = .confirmed := by
    simpa only [reconcile] using h
  simp only [reconcile, emitsTask, hv]

end Nasca.Probe
