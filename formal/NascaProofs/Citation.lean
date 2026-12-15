/-
# The citation gate

Models `src/core/citation.rs`: `CitationFacts`, `SourceKind`, `DropReason`,
`verifyElement` and the evidence grade a kept element receives. Batch
filtering and its accounting laws live alongside these definitions in T1.5.

## Abstractions

* The filesystem, repo-confinement, line-range, snippet and anchor checks are
  computed in Rust (`src/io/citation_reader.rs`) and reduced to the five
  booleans of `CitationFacts`. `fileExists` is true only for an existing,
  repo-confined regular file.
* A draft element carries only its `SourceKind` and those booleans. Names,
  paths, line numbers and snippet text are not modelled.
* Evidence uses `Evidence` from `Evidence.lean`; the gate assigns only `static`
  (a deterministic static draft) or `cited` (a verified LLM draft), and never
  `observed` or `inferred`.

## Boundary

Not modelled, so not guaranteed here: how the booleans are computed (path
confinement, symlink resolution, line ranges, trailing-whitespace
normalisation, comment stripping, regex/anchor matching), which element kind
a citation belongs to, description `inferred` evidence, and database logging
of drops. Those are Rust's responsibility; this file proves what follows once
the booleans are supplied.
-/
import NascaProofs.Evidence

namespace Nasca.Citation

/-- Where a draft element came from. -/
inductive SourceKind
  | llmDraft
  | deterministicStatic
  deriving DecidableEq, Repr

/-- The boolean citation checks for one element. -/
structure CitationFacts where
  fileExists : Bool
  rangeValid : Bool
  spanWithinCap : Bool
  snippetMatches : Bool
  anchorMatches : Bool
  deriving DecidableEq, Repr

/-- Every citation check holds. -/
def CitationFacts.all (f : CitationFacts) : Bool :=
  f.fileExists && f.rangeValid && f.spanWithinCap &&
    f.snippetMatches && f.anchorMatches

/-- Why a proposed element was dropped. -/
inductive DropReason
  | fileMissing
  | rangeInvalid
  | spanTooWide
  | snippetMismatch
  | anchorMismatch
  deriving DecidableEq, Repr

/-- The outcome of verifying one proposed element. -/
inductive VerifyResult
  | kept (evidence : Evidence)
  | dropped (reason : DropReason)
  deriving DecidableEq, Repr

/-- `verifyElement`: a `deterministicStatic` draft is trusted and kept with
`static` evidence; an `llmDraft` is kept with `cited` evidence only when every
citation check holds, and is otherwise dropped with the first failing check in
the Rust's match order. -/
def verifyElement (sourceKind : SourceKind) (facts : CitationFacts) : VerifyResult :=
  match sourceKind with
  | .deterministicStatic => .kept .static
  | .llmDraft =>
    if !facts.fileExists then .dropped .fileMissing
    else if !facts.rangeValid then .dropped .rangeInvalid
    else if !facts.spanWithinCap then .dropped .spanTooWide
    else if !facts.snippetMatches then .dropped .snippetMismatch
    else if !facts.anchorMatches then .dropped .anchorMismatch
    else .kept .cited

/-- One element proposed to the citation gate: where it came from and the
boolean citation checks computed for it. -/
structure ProposedElement where
  sourceKind : SourceKind
  facts : CitationFacts
  deriving DecidableEq, Repr

/-- `filterBatch`: verify every proposed element in order, partitioning the
batch into kept evidence and dropped elements with their explicit
`DropReason`. -/
def filterBatch : List ProposedElement → List Evidence × List DropReason
  | [] => ([], [])
  | e :: rest =>
    match verifyElement e.sourceKind e.facts with
    | .kept evidence =>
      let (kept, dropped) := filterBatch rest
      (evidence :: kept, dropped)
    | .dropped reason =>
      let (kept, dropped) := filterBatch rest
      (kept, reason :: dropped)

/-- The kept and dropped counts of a batch. -/
def batchCounts (batch : List ProposedElement) : Nat × Nat :=
  let (kept, dropped) := filterBatch batch
  (kept.length, dropped.length)

/-- Recursive count of a batch, used to prove permutation invariance. -/
private def countResults : List ProposedElement → Nat × Nat
  | [] => (0, 0)
  | e :: rest =>
    let (kept, dropped) := countResults rest
    match verifyElement e.sourceKind e.facts with
    | .kept _ => (kept + 1, dropped)
    | .dropped _ => (kept, dropped + 1)

private theorem countResults_eq (batch : List ProposedElement) :
    countResults batch = batchCounts batch := by
  induction batch with
  | nil => rfl
  | cons e rest ih =>
    unfold countResults
    cases hres : countResults rest with
    | mk k d =>
      have hbd : (k, d) =
          ((filterBatch rest).1.length, (filterBatch rest).2.length) := by
        rw [← hres, ih]
        unfold batchCounts
        cases filterBatch rest <;> rfl
      have hk : k = (filterBatch rest).1.length := congrArg Prod.fst hbd
      have hd : d = (filterBatch rest).2.length := congrArg Prod.snd hbd
      unfold batchCounts
      unfold filterBatch
      cases verifyElement e.sourceKind e.facts <;>
        simp [hk, hd, List.length_cons]

/-- Gate soundness: nothing enters `kept` unless every citation check holds or
the source is `deterministicStatic`. -/
theorem kept_implies_valid (sourceKind : SourceKind) (facts : CitationFacts)
    (evidence : Evidence)
    (h : verifyElement sourceKind facts = .kept evidence) :
    sourceKind = .deterministicStatic ∨ facts.all = true := by
  cases sourceKind with
  | deterministicStatic => exact Or.inl rfl
  | llmDraft =>
    unfold verifyElement at h
    cases hf : facts.fileExists <;> simp [hf] at h
    cases hr : facts.rangeValid <;> simp [hr] at h
    cases hs : facts.spanWithinCap <;> simp [hs] at h
    cases hn : facts.snippetMatches <;> simp [hn] at h
    cases ha : facts.anchorMatches <;> simp [ha] at h
    exact Or.inr (by simp [CitationFacts.all, hf, hr, hs, hn, ha])

/-- Citation checking alone never fabricates `observed` evidence. -/
theorem citation_never_observed (sourceKind : SourceKind) (facts : CitationFacts)
    (n : Nat) : verifyElement sourceKind facts ≠ .kept (.observed n) := by
  cases sourceKind with
  | deterministicStatic => simp [verifyElement]
  | llmDraft =>
    unfold verifyElement
    cases facts.fileExists <;> simp
    cases facts.rangeValid <;> simp
    cases facts.spanWithinCap <;> simp
    cases facts.snippetMatches <;> simp
    cases facts.anchorMatches <;> simp

/-- Accounting conservation: every proposed element is either kept or dropped
with a reason, so `proposed.length = kept.length + dropped.length`. -/
theorem accounting_conservation (batch : List ProposedElement) :
    batch.length = (filterBatch batch).1.length + (filterBatch batch).2.length := by
  induction batch with
  | nil => rfl
  | cons e rest ih =>
    unfold filterBatch
    cases verifyElement e.sourceKind e.facts with
    | kept evidence =>
      simp only [List.length_cons]
      omega
    | dropped reason =>
      simp only [List.length_cons]
      omega

private theorem countResults_cons (e : ProposedElement)
    (rest : List ProposedElement) :
    countResults (e :: rest) =
      match verifyElement e.sourceKind e.facts with
      | .kept _ => ((countResults rest).1 + 1, (countResults rest).2)
      | .dropped _ => ((countResults rest).1, (countResults rest).2 + 1) := by
  simp only [countResults]

private theorem countResults_perm {xs ys : List ProposedElement}
    (h : List.Perm xs ys) : countResults xs = countResults ys := by
  induction h with
  | nil => rfl
  | cons e _ ih =>
    rw [countResults_cons, countResults_cons, ih]
  | swap x y rest =>
    rw [countResults_cons, countResults_cons]
    rw [countResults_cons, countResults_cons]
    cases verifyElement x.sourceKind x.facts <;>
      cases verifyElement y.sourceKind y.facts <;>
      simp only <;>
      omega
  | trans _ _ ih₁ ih₂ => exact ih₁.trans ih₂

/-- Kept/dropped counts are invariant under permutation of the proposed batch. -/
theorem counts_perm_invariant {xs ys : List ProposedElement}
    (h : List.Perm xs ys) : batchCounts xs = batchCounts ys := by
  rw [← countResults_eq xs, ← countResults_eq ys]
  exact countResults_perm h

end Nasca.Citation
