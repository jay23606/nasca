/-
# Evidence model

Models `src/core/evidence.rs`: the evidence grades attached to every OpenAPI
element, the element kinds that may carry them, the merge used when parallel
work is assembled, admissibility of an evidence value for an element kind, and
the effect of a probe confirmation or mismatch on a grade.

## Abstractions

* `Evidence` is `inferred`, `cited`, `static`, or `observed n`. The grades are
  ordered `inferred < cited < static < observed`, and `mergeEvidence` is their
  join: two `observed` counts join by taking the larger count (never by
  adding), so merging is commutative, associative and idempotent. A live probe
  confirmation increments the count in `applyProbe`.
* `applyProbe confirmed e` is the probe transition over `Evidence`: when
  `confirmed = true` it strengthens any grade to `observed` (incrementing an
  existing `observed n` to `observed (n + 1)`, otherwise `observed 1`); when
  `confirmed = false` it returns `e` unchanged. `Probe.confirm` is
  `applyProbe true` and mismatch handling is `applyProbe false`, so the Lean
  probe model and the Rust mirror share one transition.
* `ElementKind` is the finite set of OpenAPI element kinds. Every kind except
  `description` is structural; a description may be `inferred` only after its
  parent element has been verified (the citation gate enforces the parent,
  not this module).
* `isAdmissible k e` says whether `e` is admissible for kind `k`: structural
  elements may not be `inferred`, and an `observed` count must be at least 1.

## Boundary

Not modelled here: citation verification and parent attachment for inferred
descriptions (`Citation.lean`), probe verdict classification and requeue
decisions (`Probe.lean`), citation-token preservation (the probe state carries
an opaque citation token untouched by reconciliation), and provenance assembly
over pointer tables (`Merge.lean`). Raw strings, files, and JSON pointers stay
in Rust.
-/

/-- Evidence grade attached to an OpenAPI element (`core::evidence::Evidence`). -/
inductive Evidence
  | inferred
  | cited
  | static
  | observed (n : Nat)
  deriving DecidableEq, Repr

/-- The kinds of OpenAPI elements that carry evidence. -/
inductive ElementKind
  | operation
  | param
  | requestField
  | responseField
  | statusCode
  | header
  | security
  | description
  deriving DecidableEq, Repr

/-- Whether an element kind is structural. Descriptions are annotations;
every other kind is part of the API's structural contract and may never be
guessed (`inferred`). -/
def ElementKind.isStructural : ElementKind → Bool
  | .description => false
  | .operation | .param | .requestField | .responseField
  | .statusCode | .header | .security => true

/-- Join of two evidence grades: the stronger grade wins
(`inferred < cited < static < observed`), and two live-probe counts combine by
taking the larger count. This is the semilattice join used by parallel
assembly. -/
def mergeEvidence : Evidence → Evidence → Evidence
  | .inferred, e => e
  | e, .inferred => e
  | .cited, .cited => .cited
  | .cited, .static => .static
  | .static, .cited => .static
  | .static, .static => .static
  | .observed n, .observed m => .observed (max n m)
  | .observed n, _ => .observed n
  | _, .observed n => .observed n

/-- Whether evidence `e` is admissible for element kind `k`: structural
elements may not be `inferred`, and an `observed` count must be positive. -/
def isAdmissible (k : ElementKind) (e : Evidence) : Bool :=
  match e with
  | .inferred => !k.isStructural
  | .cited => true
  | .static => true
  | .observed n => decide (1 ≤ n)

/-- `mergeEvidence` is commutative: parallel assembly is order-independent. -/
theorem merge_comm (a b : Evidence) : mergeEvidence a b = mergeEvidence b a := by
  cases a with
  | inferred => cases b <;> rfl
  | cited => cases b <;> rfl
  | static => cases b <;> rfl
  | observed n =>
    cases b with
    | inferred => rfl
    | cited => rfl
    | static => rfl
    | observed m =>
      simp only [mergeEvidence]
      rw [Nat.max_comm]

/-- `mergeEvidence` is associative: grouping parallel merges does not change
the result. -/
theorem merge_assoc (a b c : Evidence) :
    mergeEvidence (mergeEvidence a b) c = mergeEvidence a (mergeEvidence b c) := by
  cases a <;> cases b <;> cases c <;> simp [mergeEvidence, Nat.max_assoc]

/-- `mergeEvidence` is idempotent: merging an evidence value with itself is a
no-op. -/
theorem merge_idem (e : Evidence) : mergeEvidence e e = e := by
  cases e with
  | inferred => rfl
  | cited => rfl
  | static => rfl
  | observed n => simp [mergeEvidence]

/-- No structural element may be `inferred`: structural facts are `static`,
`cited` or `observed`. -/
theorem structural_never_inferred (k : ElementKind) (e : Evidence)
    (hk : k.isStructural = true) (ha : isAdmissible k e = true) :
    e ≠ .inferred := by
  intro he
  subst he
  simp [isAdmissible, hk] at ha

/-- An admissible `observed` count is always at least 1. -/
theorem observed_positive (k : ElementKind) (n : Nat)
    (ha : isAdmissible k (.observed n) = true) : n ≥ 1 := by
  simpa [isAdmissible] using ha

/-- Evidence strength order induced by the merge join: `a.le b` holds when
merging `a` with `b` yields `b`, i.e. `b` is at least as strong as `a`. -/
def Evidence.le (a b : Evidence) : Prop := mergeEvidence a b = b

/-- Apply a probe outcome to evidence. A confirmed probe (`true`) strengthens
the grade to `observed`: an existing `observed n` increments to
`observed (n + 1)` and every other grade becomes `observed 1`. A mismatch
(`false`) leaves the grade unchanged. `applyProbe true` is the probe-side
`confirm` transition and `applyProbe false` is the identity. -/
def applyProbe (confirmed : Bool) : Evidence → Evidence
  | .observed n => if confirmed then .observed (n + 1) else .observed n
  | .inferred => if confirmed then .observed 1 else .inferred
  | .cited => if confirmed then .observed 1 else .cited
  | .static => if confirmed then .observed 1 else .static

/-- A confirming probe never weakens evidence: the result is at least the
original grade in the merge order, is an `observed n` with `n ≥ 1`, and
increments an existing `observed m` to `observed (m + 1)`. -/
theorem probe_confirm_monotone (e : Evidence) :
    e.le (applyProbe true e) ∧
      (∃ n, 1 ≤ n ∧ applyProbe true e = .observed n) ∧
      (∀ m, e = .observed m → applyProbe true e = .observed (m + 1)) := by
  cases e with
  | inferred =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | cited =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | static =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | observed m =>
    refine ⟨?_, ⟨m + 1, by omega, rfl⟩, ?_⟩
    · simp only [Evidence.le, applyProbe, ↓reduceIte, mergeEvidence]
      rw [Nat.max_eq_right (Nat.le_succ m)]
    · intro k hk
      cases hk
      rfl

/-- A probe mismatch never upgrades evidence: it returns the evidence
unchanged, so an `observed n` result means the evidence was already
`observed n`. -/
theorem probe_mismatch_never_upgrades (e : Evidence) :
    applyProbe false e = e ∧
      (∀ n, applyProbe false e = .observed n → e = .observed n) := by
  have hfix : applyProbe false e = e := by
    cases e <;> rfl
  refine ⟨hfix, ?_⟩
  intro n h
  exact hfix ▸ h
