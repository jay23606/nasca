/-
# Merge model

Models `src/core/merge.rs`: the flat canonical pointer table and
`assembleSpec`, which turns verified fragment entries into the emitted spec's
pointer set and its pointer-indexed evidence sidecar.

## Abstractions

* A `PointerEntry` is one row of the flat canonical pointer table. Its
  `pointer` is a canonical JSON Pointer identity represented as an opaque
  `Nat`; raw pointer strings stay in Rust. `kind` and `evidence` are the shared
  `ElementKind` and `Evidence` types from `Evidence.lean`.
* `refTarget = some t` means the element contains a `$ref` whose target is the
  schema pointer `t`. `schemas` is the set (list) of canonical pointers under
  `components/schemas`; `resolves schemas e` checks that a `$ref` target is
  present there.
* The input table is verified-fragment output, but assembly is still
  defensive: entries with inadmissible evidence (`isAdmissible`) or a dangling
  `$ref` are dropped before canonicalisation. Surviving entries are
  canonicalised into a unique pointer-sorted table: duplicate claims for the
  same pointer join their evidence with `mergeEvidence`, and their
  kind/refTarget claim is chosen deterministically by the lower
  `(kind rank, refTarget rank)` key.
* `assembleSpec` emits one `SpecElement` per surviving canonical row and one
  `SidecarEntry` per emitted element, so the sidecar covers the spec exactly.
  All definitions are executable and decidable, suitable for the oracle
  vectors and the Rust mirror.

## Boundary

Not modelled here: raw JSON Pointer parsing and formatting, OpenAPI YAML
emission, the contents of a `$ref` string beyond its canonical target id,
citation verification itself (`Citation.lean`), discovery precedence
(`Discovery.lean`), and probe updates (`Probe.lean`). Lean proves provenance,
sidecar coverage and `$ref` closure over the finite pointer table.
-/

import NascaProofs.Evidence

namespace Nasca.Merge

/-! ## The Rust's types -/

/-- One row of the flat canonical pointer table. -/
structure PointerEntry where
  /-- Canonical pointer identity (opaque; raw pointer text is Rust's job). -/
  pointer : Nat
  kind : ElementKind
  evidence : Evidence
  /-- Canonical target of a `$ref`, when the element contains one. -/
  refTarget : Option Nat
  deriving DecidableEq, Repr

/-- One emitted OpenAPI element in the assembled spec. -/
structure SpecElement where
  pointer : Nat
  kind : ElementKind
  refTarget : Option Nat
  deriving DecidableEq, Repr

/-- One entry of the pointer-indexed evidence sidecar. -/
structure SidecarEntry where
  pointer : Nat
  evidence : Evidence
  deriving DecidableEq, Repr

/-- The assembled spec view: emitted elements, their evidence sidecar, and the
canonical pointers under `components/schemas`. -/
structure AssembledSpec where
  elements : List SpecElement
  sidecar : List SidecarEntry
  schemas : List Nat
  deriving DecidableEq, Repr

/-! ## Canonicalisation -/

/-- Deterministic rank of element kinds, used only to resolve conflicting
claims for the same pointer. -/
def kindRank : ElementKind → Nat
  | .operation => 0
  | .param => 1
  | .requestField => 2
  | .responseField => 3
  | .statusCode => 4
  | .header => 5
  | .security => 6
  | .description => 7

/-- Deterministic rank of an optional `$ref` target. -/
def refRank : Option Nat → Nat
  | none => 0
  | some t => t + 1

/-- Lexicographic claim order: lower kind rank wins, then lower `$ref` target
rank. -/
def claimLt (a b : PointerEntry) : Bool :=
  decide (kindRank a.kind < kindRank b.kind) ||
    (decide (kindRank a.kind = kindRank b.kind) &&
      decide (refRank a.refTarget < refRank b.refTarget))

/-- Merge two rows for the same pointer: join their evidence and keep the
deterministically preferred structural claim. Different pointers leave the
left row untouched. -/
def mergeEntry (a b : PointerEntry) : PointerEntry :=
  if a.pointer = b.pointer then
    let base := if claimLt a b then a else b
    { pointer := base.pointer
    , kind := base.kind
    , evidence := mergeEvidence a.evidence b.evidence
    , refTarget := base.refTarget }
  else
    a

/-- Insert a row into a pointer-sorted canonical table, merging duplicate
pointer claims. -/
def insertEntry (e : PointerEntry) : List PointerEntry → List PointerEntry
  | [] => [e]
  | x :: xs =>
    if e.pointer = x.pointer then
      mergeEntry e x :: xs
    else if e.pointer < x.pointer then
      e :: x :: xs
    else
      x :: insertEntry e xs

/-- Canonicalise a flat table: unique pointers in ascending order, duplicate
claims merged. -/
def canonicalize (entries : List PointerEntry) : List PointerEntry :=
  entries.foldr (fun e t => insertEntry e t) []

/-! ## Admission and `$ref` resolution -/

/-- Evidence admissibility of a pointer row. -/
def admissibleEntry (e : PointerEntry) : Bool :=
  isAdmissible e.kind e.evidence

/-- Whether a row's `$ref`, if any, resolves inside `components/schemas`. -/
def resolves (schemas : List Nat) (e : PointerEntry) : Bool :=
  match e.refTarget with
  | none => true
  | some t => decide (t ∈ schemas)

/-- Assemble the spec from verified pointer rows against the canonical schema
pointers: drop inadmissible or dangling-ref rows, canonicalise the rest, and
split each row into its spec element and sidecar evidence. -/
def assembleSpec (verified : List PointerEntry) (schemas : List Nat) : AssembledSpec :=
  let usable := verified.filter (fun e => admissibleEntry e && resolves schemas e)
  let table := canonicalize usable
  { elements := table.map (fun e =>
      { pointer := e.pointer, kind := e.kind, refTarget := e.refTarget })
  , sidecar := table.map (fun e =>
      { pointer := e.pointer, evidence := e.evidence })
  , schemas := schemas }

/-! ## Provenance and closure invariants -/

/-- A row traces to an input table when some input row has the same canonical
pointer and structural claim (kind and `$ref` target). -/
def TracesTo (x : PointerEntry) (entries : List PointerEntry) : Prop :=
  ∃ y ∈ entries, y.pointer = x.pointer ∧ y.kind = x.kind ∧ y.refTarget = x.refTarget

/-- All rows in a list are admissible for their element kind. -/
def AllAdmissible (entries : List PointerEntry) : Prop :=
  ∀ e ∈ entries, admissibleEntry e = true

theorem mergeEvidence_admissible (k k' : ElementKind) (a b : Evidence)
    (ha : isAdmissible k a = true) (hb : isAdmissible k' b = true) :
    isAdmissible k (mergeEvidence a b) = true := by
  cases a <;> cases b <;> simp [isAdmissible, mergeEvidence] at ha hb ⊢
  all_goals try assumption
  all_goals omega

theorem mergeEntry_admissible {a b : PointerEntry}
    (ha : admissibleEntry a = true) (hb : admissibleEntry b = true) :
    admissibleEntry (mergeEntry a b) = true := by
  unfold admissibleEntry at ha hb ⊢
  unfold mergeEntry
  by_cases hp : a.pointer = b.pointer
  · simp only [hp, ↓reduceIte]
    by_cases hlt : claimLt a b = true
    · simp only [hlt, ↓reduceIte]
      exact mergeEvidence_admissible a.kind b.kind a.evidence b.evidence ha hb
    · simp only [hlt, Bool.false_eq_true, ↓reduceIte]
      rw [merge_comm]
      exact mergeEvidence_admissible b.kind a.kind b.evidence a.evidence hb ha
  · simp only [hp, ↓reduceIte]
    exact ha

theorem traces_mergeEntry (a b : PointerEntry) :
    TracesTo (mergeEntry a b) [a, b] := by
  unfold mergeEntry
  by_cases hp : a.pointer = b.pointer
  · simp only [hp, ↓reduceIte]
    by_cases hlt : claimLt a b = true
    · simp only [hlt, ↓reduceIte]
      exact ⟨a, by simp, rfl, rfl, rfl⟩
    · simp only [hlt, Bool.false_eq_true, ↓reduceIte]
      exact ⟨b, by simp, rfl, rfl, rfl⟩
  · simp only [hp, ↓reduceIte]
    exact ⟨a, by simp, rfl, rfl, rfl⟩

theorem traces_insertEntry {e x : PointerEntry} {t : List PointerEntry}
    (h : x ∈ insertEntry e t) : TracesTo x (e :: t) := by
  induction t with
  | nil =>
    simp [insertEntry] at h
    subst x
    exact ⟨e, by simp, rfl, rfl, rfl⟩
  | cons y ys ih =>
    unfold insertEntry at h
    by_cases hpe : e.pointer = y.pointer
    · simp only [hpe, ↓reduceIte] at h
      rcases List.mem_cons.mp h with hxy | hys
      · subst x
        rcases traces_mergeEntry e y with ⟨z, hz, hzp, hzk, hzr⟩
        have hzmem : z ∈ e :: y :: ys := by
          have hz' : z = e ∨ z = y := by simpa using hz
          rcases hz' with hze | hzy
          · rw [hze]; simp
          · rw [hzy]; simp
        exact ⟨z, hzmem, hzp, hzk, hzr⟩
      · exact ⟨x, by simp [hys], rfl, rfl, rfl⟩
    · by_cases hlt : e.pointer < y.pointer
      · simp only [hpe, hlt, ↓reduceIte] at h
        rcases List.mem_cons.mp h with hxe | hrest
        · subst x
          exact ⟨e, by simp, rfl, rfl, rfl⟩
        · rcases List.mem_cons.mp hrest with hxy | hys
          · subst x
            exact ⟨y, by simp, rfl, rfl, rfl⟩
          · exact ⟨x, by simp [hys], rfl, rfl, rfl⟩
      · simp only [hpe, hlt, ↓reduceIte] at h
        rcases List.mem_cons.mp h with hxy | hys
        · subst x
          exact ⟨y, by simp, rfl, rfl, rfl⟩
        · rcases ih hys with ⟨z, hz, hzp, hzk, hzr⟩
          have hzmem : z ∈ e :: y :: ys := by
            rcases List.mem_cons.mp hz with hze | hzys
            · rw [hze]; simp
            · exact List.mem_cons_of_mem e (List.mem_cons_of_mem y hzys)
          exact ⟨z, hzmem, hzp, hzk, hzr⟩

theorem traces_canonicalize {entries : List PointerEntry} {x : PointerEntry}
    (h : x ∈ canonicalize entries) : TracesTo x entries := by
  induction entries generalizing x with
  | nil => simp [canonicalize] at h
  | cons e es ih =>
    have hcan : canonicalize (e :: es) = insertEntry e (canonicalize es) := rfl
    rw [hcan] at h
    rcases traces_insertEntry (t := canonicalize es) h with
      ⟨y, hy, hyp, hyk, hyr⟩
    rcases List.mem_cons.mp hy with hye | hyes
    · have hyin : y ∈ e :: es := by rw [hye]; simp
      exact ⟨y, hyin, hyp, hyk, hyr⟩
    · rcases ih hyes with ⟨z, hz, hzp, hzk, hzr⟩
      exact ⟨z, List.mem_cons_of_mem e hz, hzp.trans hyp, hzk.trans hyk, hzr.trans hyr⟩

theorem admissible_insertEntry {e : PointerEntry} {t : List PointerEntry}
    (he : admissibleEntry e = true) (ht : AllAdmissible t) :
    AllAdmissible (insertEntry e t) := by
  induction t with
  | nil =>
    intro x hx
    simp [insertEntry] at hx
    subst x
    exact he
  | cons y ys ih =>
    intro x hx
    have hy : admissibleEntry y = true := ht y (by simp)
    have hys : AllAdmissible ys := fun z hz => ht z (by simp [hz])
    unfold insertEntry at hx
    by_cases hpe : e.pointer = y.pointer
    · simp only [hpe, ↓reduceIte] at hx
      rcases List.mem_cons.mp hx with hxy | hmem
      · subst x
        exact mergeEntry_admissible he hy
      · exact hys x hmem
    · by_cases hlt : e.pointer < y.pointer
      · simp only [hpe, hlt, ↓reduceIte] at hx
        rcases List.mem_cons.mp hx with hxe | hrest
        · subst x
          exact he
        · rcases List.mem_cons.mp hrest with hxy | hmem
          · subst x
            exact hy
          · exact hys x hmem
      · simp only [hpe, hlt, ↓reduceIte] at hx
        rcases List.mem_cons.mp hx with hxy | hmem
        · subst x
          exact hy
        · exact ih hys x hmem

theorem admissible_canonicalize {entries : List PointerEntry}
    (h : AllAdmissible entries) : AllAdmissible (canonicalize entries) := by
  induction entries with
  | nil => simp [canonicalize, AllAdmissible]
  | cons e es ih =>
    have hcan : canonicalize (e :: es) = insertEntry e (canonicalize es) := rfl
    rw [hcan]
    apply admissible_insertEntry
    · exact h e (by simp)
    · exact ih (fun x hx => h x (by simp [hx]))

/-- No fabrication: every emitted spec element traces to a verified input row
with the same canonical pointer, kind and `$ref` target. -/
theorem assemble_subset_of_verified (verified : List PointerEntry) (schemas : List Nat) :
    ∀ el ∈ (assembleSpec verified schemas).elements,
      ∃ input ∈ verified,
        input.pointer = el.pointer ∧ input.kind = el.kind ∧
          input.refTarget = el.refTarget := by
  intro el hel
  unfold assembleSpec at hel
  simp only [List.mem_map] at hel
  rcases hel with ⟨row, hrow, rfl⟩
  rcases traces_canonicalize hrow with ⟨input, hinput, hp, hk, hr⟩
  rcases List.mem_filter.mp hinput with ⟨hver, _⟩
  exact ⟨input, hver, hp, hk, hr⟩

/-- 100% sidecar provenance coverage: every emitted spec element has a
sidecar entry with the same pointer and admissible evidence. -/
theorem every_spec_element_has_evidence (verified : List PointerEntry)
    (schemas : List Nat) :
    ∀ el ∈ (assembleSpec verified schemas).elements,
      ∃ se ∈ (assembleSpec verified schemas).sidecar,
        se.pointer = el.pointer ∧
          isAdmissible el.kind se.evidence = true := by
  intro el hel
  unfold assembleSpec at hel ⊢
  simp only [List.mem_map] at hel
  rcases hel with ⟨row, hrow, rfl⟩
  have huse : AllAdmissible (verified.filter
      (fun e => admissibleEntry e && resolves schemas e)) := by
    intro e he
    rcases List.mem_filter.mp he with ⟨_, hg⟩
    simp only [Bool.and_eq_true] at hg
    exact hg.1
  have hcanon : AllAdmissible (canonicalize (verified.filter
      (fun e => admissibleEntry e && resolves schemas e))) :=
    admissible_canonicalize huse
  have hrowAdm : admissibleEntry row = true := hcanon row hrow
  refine ⟨{ pointer := row.pointer, evidence := row.evidence }, ?_, rfl, ?_⟩
  · exact List.mem_map.mpr ⟨row, hrow, rfl⟩
  · exact hrowAdm

/-- Every `$ref` target in the emitted spec resolves inside
`components/schemas`; there are no dangling pointers. -/
theorem resolved_refs_closed (verified : List PointerEntry) (schemas : List Nat) :
    ∀ el ∈ (assembleSpec verified schemas).elements,
      ∀ t, el.refTarget = some t → t ∈ (assembleSpec verified schemas).schemas := by
  intro el hel t ht
  unfold assembleSpec at hel ⊢
  simp only [List.mem_map] at hel
  rcases hel with ⟨row, hrow, rfl⟩
  rcases traces_canonicalize hrow with ⟨input, hinput, hp, hk, hr⟩
  rcases List.mem_filter.mp hinput with ⟨_, hgood⟩
  simp only [Bool.and_eq_true] at hgood
  have hres : resolves schemas input = true := hgood.2
  have hit : input.refTarget = some t := hr.trans ht
  unfold resolves at hres
  cases hrt : input.refTarget with
  | none => simp [hrt] at hit
  | some u =>
    simp only [hrt, Option.some.injEq] at hit
    subst t
    simpa [hrt] using hres

end Nasca.Merge
