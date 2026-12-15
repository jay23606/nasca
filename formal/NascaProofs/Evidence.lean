/-
# Evidence model

Models `src/core/evidence.rs`: the evidence grades attached to every OpenAPI
element, the element kinds that may carry them, the merge used when parallel
work is assembled, and admissibility of an evidence value for an element kind.

## Abstractions

* `Evidence` is `inferred`, `cited`, `static`, or `observed n`. The grades are
  ordered `inferred < cited < static < observed`, and `mergeEvidence` is their
  join: two `observed` counts join by taking the larger count (never by
  adding), so merging is commutative, associative and idempotent. A live probe
  confirmation increments the count in `applyProbe` (T1.3), not here.
* `ElementKind` is the finite set of OpenAPI element kinds. Every kind except
  `description` is structural; a description may be `inferred` only after its
  parent element has been verified (the citation gate enforces the parent,
  not this module).
* `isAdmissible k e` says whether `e` is admissible for kind `k`: structural
  elements may not be `inferred`, and an `observed` count must be at least 1.

## Boundary

Not modelled here: citation verification and parent attachment for inferred
descriptions (`Citation.lean`), probe verdict handling and the effect of a
confirmation or mismatch on an existing grade (`applyProbe`, T1.3), and
provenance assembly over pointer tables (`Merge.lean`). Raw strings, files,
and JSON pointers stay in Rust.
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
