/-
# Discovery model

Models `src/core/discovery.rs`: canonical `(Method, Path)` route identity,
`DiscoverySource`, `Transport`, and `mergeDiscovered`.

## Abstractions

* A canonical route key is a method and a canonical path identity. Raw path
  strings and their normalisation are Rust's job; Lean treats the canonical
  path as an opaque `Nat` identity, so the proofs only depend on equality of
  canonical keys.
* A `Candidate` is what an adapter or the citation-gated `register-route`
  fallback reports: a key, its discovery source, and its transport. Discovery
  carries no evidence supplied by the adapter itself.
* `mergeDiscovered` emits one `DiscoveredRoute` per canonical key, in a
  canonical key order. On a key collision, `adapterStatic` beats
  `agentRegistered`; within the same source, the lower transport rank wins so
  the result is deterministic even when two adapters disagree.
* The evidence grade attached by discovery is derived from the source alone
  (`adapterStatic` -> `static`, `agentRegistered` -> `cited`), and every
  emitted route still has its citation-gate status `pending`: discovery never
  marks a route gate-verified and never produces `observed` evidence.

## Boundary

Not modelled here: raw path/method string parsing and canonicalisation,
adapter-specific route scanning, citation-gate verification itself
(`Citation.lean`), and live probing (`Probe.lean`). The model guarantees only
the finite decision logic of route identity, precedence, order-independent
merge, and trust isolation.
-/

import NascaProofs.Evidence

namespace Nasca.Discovery

/-! ## The Rust's types -/

/-- HTTP method of a canonical route. -/
inductive Method
  | get
  | post
  | put
  | patch
  | delete
  | head
  | options
  deriving DecidableEq, Repr

/-- Canonical path identity. Rust normalises the path string; the model keeps
only the canonical identity. -/
abbrev Path := Nat

/-- Canonical `(Method, Path)` route identity. -/
structure RouteKey where
  method : Method
  path : Path
  deriving DecidableEq, Repr

/-- Where a discovered route came from. -/
inductive DiscoverySource
  | adapterStatic
  | agentRegistered
  deriving DecidableEq, Repr

/-- How the route is served. -/
inductive Transport
  | http
  | sse
  | websocket
  | staticFallback
  deriving DecidableEq, Repr

/-- Citation-gate status of a discovered route. Discovery only ever emits
`pending`; only the citation gate may mark a route `verified`. -/
inductive GateStatus
  | pending
  | verified
  deriving DecidableEq, Repr

/-- A route claim from an adapter or from `register-route`. -/
structure Candidate where
  key : RouteKey
  source : DiscoverySource
  transport : Transport
  deriving DecidableEq, Repr

/-- A route after discovery merge. -/
structure DiscoveredRoute where
  key : RouteKey
  source : DiscoverySource
  transport : Transport
  evidence : Evidence
  gate : GateStatus
  deriving DecidableEq, Repr

/-! ## Ordering and precedence -/

/-- Declaration order used only as a deterministic tie-break. -/
def Method.rank : Method → Nat
  | .get => 0
  | .post => 1
  | .put => 2
  | .patch => 3
  | .delete => 4
  | .head => 5
  | .options => 6

theorem method_rank_lt_or_eq (a b : Method) :
    a.rank < b.rank ∨ a.rank = b.rank ∨ b.rank < a.rank := by
  cases a <;> cases b <;> decide

theorem method_rank_injective {a b : Method} (h : a.rank = b.rank) : a = b := by
  cases a <;> cases b <;> simp [Method.rank] at h ⊢

/-- Canonical key order: method rank first, then path identity. -/
def RouteKey.lt (a b : RouteKey) : Bool :=
  decide (a.method.rank < b.method.rank) ||
    (decide (a.method.rank = b.method.rank) && decide (a.path < b.path))

def RouteKey.le (a b : RouteKey) : Bool :=
  a.lt b || decide (a = b)

theorem routeKey_le_refl (a : RouteKey) : a.le a = true := by
  simp [RouteKey.le]

theorem routeKey_lt_irrefl (a : RouteKey) : a.lt a = false := by
  unfold RouteKey.lt
  simp

theorem routeKey_lt_trichotomy (a b : RouteKey) :
    a.lt b = true ∨ a = b ∨ b.lt a = true := by
  unfold RouteKey.lt
  by_cases h1 : a.method.rank < b.method.rank
  · have : decide (a.method.rank < b.method.rank) = true := by simp [h1]
    simp [this]
  · by_cases h2 : b.method.rank < a.method.rank
    · have hb : (decide (b.method.rank < a.method.rank) ||
          (decide (b.method.rank = a.method.rank) && decide (b.path < a.path))) = true := by
        simp [h2]
      exact Or.inr (Or.inr hb)
    · have heq : a.method.rank = b.method.rank := by
        have htri := method_rank_lt_or_eq a.method b.method
        omega
      have heqbool : decide (a.method.rank = b.method.rank) = true := by simp [heq]
      by_cases hp : a.path < b.path
      · have hpbool : decide (a.path < b.path) = true := by simp [hp]
        simp [h1, heqbool, hpbool]
      · by_cases hpeq : a.path = b.path
        · have hmeq : a.method = b.method := method_rank_injective heq
          have hkey : a = b := by
            cases a
            cases b
            simp_all
          exact Or.inr (Or.inl hkey)
        · have hpb : b.path < a.path :=
            Nat.lt_of_le_of_ne (Nat.le_of_not_lt hp) (fun h => hpeq h.symm)
          have hb2 : decide (b.method.rank = a.method.rank) = true := by simp [heq]
          have hpb2 : decide (b.path < a.path) = true := by simp [hpb]
          have hb1 : decide (b.method.rank < a.method.rank) = false := by simp [h2]
          have hb : (decide (b.method.rank < a.method.rank) ||
              (decide (b.method.rank = a.method.rank) && decide (b.path < a.path))) = true := by
            simp [hb1, hb2, hpb2]
          exact Or.inr (Or.inr hb)

theorem routeKey_le_of_lt {a b : RouteKey} (h : a.lt b = true) : a.le b = true := by
  simp [RouteKey.le, h]

theorem routeKey_lt_of_le_ne {a b : RouteKey} (h : a.le b = true) (hne : a ≠ b) :
    a.lt b = true := by
  unfold RouteKey.le at h
  have hbeq : decide (a = b) = false := by simp [hne]
  simp [hbeq] at h
  exact h

theorem routeKey_lt_asymm {a b : RouteKey} (h : a.lt b = true) : b.lt a = false := by
  unfold RouteKey.lt at h ⊢
  simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at h
  rcases h with h | ⟨h1, h2⟩
  · have hb : decide (b.method.rank < a.method.rank) = false := by
      have := method_rank_lt_or_eq a.method b.method
      have hnot : ¬ b.method.rank < a.method.rank := by omega
      simp [hnot]
    have hbeq : decide (b.method.rank = a.method.rank) = false := by
      have hnot : ¬ b.method.rank = a.method.rank := by omega
      simp [hnot]
    simp [hb, hbeq]
  · have hnot : ¬ b.method.rank < a.method.rank := by omega
    have hbeq : decide (b.method.rank = a.method.rank) = true := by simp [h1.symm]
    have hnotp : ¬ b.path < a.path := Nat.lt_asymm h2
    have hp : decide (b.path < a.path) = false := by simp [hnotp]
    simp [hnot, hbeq, hp]

theorem routeKey_lt_trans {a b c : RouteKey} (hab : a.lt b = true) (hbc : b.lt c = true) :
    a.lt c = true := by
  unfold RouteKey.lt at hab hbc ⊢
  simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at hab hbc
  rcases hab with h1 | ⟨h1, h2⟩
  · rcases hbc with h3 | ⟨h3, _⟩
    · have : decide (a.method.rank < c.method.rank) = true := by
        have : a.method.rank < c.method.rank := by omega
        simp [this]
      simp [this]
    · have : decide (a.method.rank < c.method.rank) = true := by
        have : a.method.rank < c.method.rank := by omega
        simp [this]
      simp [this]
  · rcases hbc with h3 | ⟨h3, h4⟩
    · have : decide (a.method.rank < c.method.rank) = true := by
        have : a.method.rank < c.method.rank := by omega
        simp [this]
      simp [this]
    · have hlt : a.method.rank = c.method.rank := by omega
      have hpath : a.path < c.path := Nat.lt_trans h2 h4
      have h1' : decide (a.method.rank < c.method.rank) = false := by
        have : ¬ a.method.rank < c.method.rank := by omega
        simp [this]
      have h2' : decide (a.method.rank = c.method.rank) = true := by simp [hlt]
      have h3' : decide (a.path < c.path) = true := by simp [hpath]
      simp [h1', h2', h3']

theorem routeKey_le_trans {a b c : RouteKey} (hab : a.le b = true) (hbc : b.le c = true) :
    a.le c = true := by
  by_cases hb : a = b
  · subst hb; exact hbc
  · by_cases hc : b = c
    · subst hc; exact hab
    · exact routeKey_le_of_lt (routeKey_lt_trans
        (routeKey_lt_of_le_ne hab hb) (routeKey_lt_of_le_ne hbc hc))

theorem routeKey_le_antisymm {a b : RouteKey} (hab : a.le b = true) (hba : b.le a = true) :
    a = b := by
  by_cases hne : a = b
  · exact hne
  · have h1 := routeKey_lt_of_le_ne hab hne
    have h2 := routeKey_lt_of_le_ne hba (Ne.symm hne)
    have h3 := routeKey_lt_asymm h1
    rw [h2] at h3
    exact Bool.noConfusion h3

theorem routeKey_le_total (a b : RouteKey) : a.le b = true ∨ b.le a = true := by
  rcases routeKey_lt_trichotomy a b with h | h | h
  · exact Or.inl (routeKey_le_of_lt h)
  · subst h; exact Or.inl (routeKey_le_refl _)
  · exact Or.inr (routeKey_le_of_lt h)

/-- Source precedence rank: smaller wins (`adapterStatic` beats `agentRegistered`). -/
def DiscoverySource.rank : DiscoverySource → Nat
  | .adapterStatic => 0
  | .agentRegistered => 1

/-- Transport tie-break rank; only breaks ties between same-key, same-source
claims so merge is deterministic across adapters. -/
def Transport.rank : Transport → Nat
  | .http => 0
  | .sse => 1
  | .websocket => 2
  | .staticFallback => 3

/-- Candidate preference rank within one canonical key. -/
def Candidate.rank (c : Candidate) : Nat :=
  c.source.rank * 4 + c.transport.rank

theorem discoverySource_rank_eq {a b : DiscoverySource} (h : a.rank = b.rank) : a = b := by
  cases a <;> cases b <;> simp [DiscoverySource.rank] at h ⊢

theorem transport_rank_eq {a b : Transport} (h : a.rank = b.rank) : a = b := by
  cases a <;> cases b <;> simp [Transport.rank] at h ⊢

theorem candidate_rank_eq_of_eq {a b : Candidate} (hkey : a.key = b.key)
    (hrank : a.rank = b.rank) : a = b := by
  have hs1 : a.source.rank ≤ 1 := by cases a.source <;> simp [DiscoverySource.rank]
  have hs2 : b.source.rank ≤ 1 := by cases b.source <;> simp [DiscoverySource.rank]
  have ht1 : a.transport.rank ≤ 3 := by cases a.transport <;> simp [Transport.rank]
  have ht2 : b.transport.rank ≤ 3 := by cases b.transport <;> simp [Transport.rank]
  have hrank' : a.source.rank * 4 + a.transport.rank =
      b.source.rank * 4 + b.transport.rank := by
    simpa [Candidate.rank] using hrank
  have hsrc : a.source.rank = b.source.rank := by omega
  have htr : a.transport.rank = b.transport.rank := by omega
  have hs := discoverySource_rank_eq hsrc
  have ht := transport_rank_eq htr
  cases a with
  | mk ak asrc atr =>
  cases b with
  | mk bk bsrc btr =>
  simp only at hkey hs ht ⊢
  subst hkey
  subst hs
  subst ht
  rfl

/-- Choose the preferred candidate (lower rank wins; equal rank means the
candidates are identical when their keys match). -/
def pick (a b : Candidate) : Candidate :=
  if a.rank ≤ b.rank then a else b

theorem pick_key {a b : Candidate} (h : a.key = b.key) : (pick a b).key = a.key := by
  unfold pick
  split
  · rfl
  · exact h.symm

theorem pick_rank (a b : Candidate) : (pick a b).rank = Nat.min a.rank b.rank := by
  unfold pick
  by_cases h : a.rank ≤ b.rank
  · have hm : Nat.min a.rank b.rank = a.rank := Nat.min_eq_left h
    simp [h, hm]
  · have h' : b.rank ≤ a.rank := by omega
    have hm : Nat.min a.rank b.rank = b.rank := Nat.min_eq_right h'
    simp [h, hm]

theorem pick_comm {a b : Candidate} (hkey : a.key = b.key) : pick a b = pick b a := by
  by_cases h : a.rank ≤ b.rank
  · by_cases h2 : b.rank ≤ a.rank
    · have heq : a.rank = b.rank := Nat.le_antisymm h h2
      have hab := candidate_rank_eq_of_eq hkey heq
      subst hab
      simp [pick]
    · simp [pick, h, h2]
  · have h2 : b.rank ≤ a.rank := by omega
    simp [pick, h, h2]

theorem pick_assoc {a b c : Candidate}
    (hab : a.key = b.key) (hbc : b.key = c.key) :
    pick (pick a b) c = pick a (pick b c) := by
  have hkey1 : (pick a b).key = c.key := by
    rw [pick_key hab, hab, hbc]
  have hkey2 : a.key = (pick b c).key := by
    rw [pick_key hbc, hab.symm]
  have hkey : (pick (pick a b) c).key = (pick a (pick b c)).key := by
    rw [pick_key hkey1, pick_key hkey2, pick_key hab]
  have hrank : (pick (pick a b) c).rank = (pick a (pick b c)).rank := by
    rw [pick_rank, pick_rank, pick_rank, pick_rank]
    exact Nat.min_assoc _ _ _
  exact candidate_rank_eq_of_eq hkey hrank

theorem pick_nested_comm {a b c : Candidate}
    (hab : a.key = b.key) (hac : a.key = c.key) (hbc : b.key = c.key) :
    pick a (pick b c) = pick b (pick a c) := by
  rw [← pick_assoc hab hbc, pick_comm hab, pick_assoc hab.symm hac]

theorem source_adapterStatic_of_rank_le_three {c : Candidate} (h : c.rank ≤ 3) :
    c.source = .adapterStatic := by
  cases c with
  | mk key source transport =>
  cases source with
  | adapterStatic => rfl
  | agentRegistered =>
    exfalso
    simp [Candidate.rank, DiscoverySource.rank] at h
    omega

theorem adapterStatic_rank_le_three {c : Candidate} (h : c.source = .adapterStatic) :
    c.rank ≤ 3 := by
  cases c with
  | mk key source transport =>
  simp only at h
  subst h
  cases transport <;> simp [Candidate.rank, DiscoverySource.rank, Transport.rank]

theorem pick_source_of_static_left {a b : Candidate}
    (h : a.source = .adapterStatic) : (pick a b).source = .adapterStatic := by
  by_cases hle : a.rank ≤ b.rank
  · simp [pick, hle]
    exact h
  · have hlt : b.rank < a.rank := Nat.lt_of_not_ge hle
    have ha : a.rank ≤ 3 := adapterStatic_rank_le_three h
    have hb : b.rank ≤ 3 := by omega
    simp [pick, hle]
    exact source_adapterStatic_of_rank_le_three hb

theorem pick_source_of_static_right {a b : Candidate}
    (h : b.source = .adapterStatic) : (pick a b).source = .adapterStatic := by
  by_cases hle : a.rank ≤ b.rank
  · have hb : b.rank ≤ 3 := adapterStatic_rank_le_three h
    have ha : a.rank ≤ 3 := Nat.le_trans hle hb
    simp [pick, hle]
    exact source_adapterStatic_of_rank_le_three ha
  · simp [pick, hle]
    exact h

theorem routeKey_ne_of_lt {a b : RouteKey} (h : a.lt b = true) : a ≠ b := by
  intro heq
  subst heq
  rw [routeKey_lt_irrefl] at h
  exact Bool.noConfusion h

theorem routeKey_not_le_of_lt {a b : RouteKey} (h : a.lt b = true) : b.le a = false := by
  unfold RouteKey.le
  have hba := routeKey_lt_asymm h
  have hne : b ≠ a := Ne.symm (routeKey_ne_of_lt h)
  have hdec : decide (b = a) = false := by simp [hne]
  simp [hba, hdec]

theorem routeKey_lt_of_not_le {a b : RouteKey} (h : a.le b = false) : b.lt a = true := by
  rcases routeKey_lt_trichotomy a b with hlt | heq | hgt
  · have hle := routeKey_le_of_lt hlt
    rw [hle] at h
    exact Bool.noConfusion h
  · subst heq
    rw [routeKey_le_refl] at h
    exact Bool.noConfusion h
  · exact hgt

/-! ## Merge -/

/-- A table is sorted by canonical key. -/
def SortedKeys (t : List Candidate) : Prop :=
  t.Pairwise (fun a b => a.key.lt b.key = true)

/-- Insert a candidate into a table sorted by canonical key, replacing the
existing entry for the same key with the preferred candidate. -/
def insertSorted (c : Candidate) : List Candidate → List Candidate
  | [] => [c]
  | x :: xs =>
    if c.key = x.key then
      pick c x :: xs
    else if c.key.le x.key then
      c :: x :: xs
    else
      x :: insertSorted c xs

theorem insertSorted_of_key_eq (c x : Candidate) (xs : List Candidate)
    (h : c.key = x.key) :
    insertSorted c (x :: xs) = pick c x :: xs := by
  simp [insertSorted, h]

theorem insertSorted_of_lt (c x : Candidate) (xs : List Candidate)
    (h : c.key.lt x.key = true) :
    insertSorted c (x :: xs) = c :: x :: xs := by
  have hne : c.key ≠ x.key := routeKey_ne_of_lt h
  have hle : c.key.le x.key = true := routeKey_le_of_lt h
  simp [insertSorted, hne, hle]

theorem insertSorted_of_gt (c x : Candidate) (xs : List Candidate)
    (h : x.key.lt c.key = true) :
    insertSorted c (x :: xs) = x :: insertSorted c xs := by
  have hne : c.key ≠ x.key := fun e => routeKey_ne_of_lt h e.symm
  have hle : c.key.le x.key = false := routeKey_not_le_of_lt h
  simp [insertSorted, hne, hle]

theorem mem_insertSorted_imp {c x : Candidate} {t : List Candidate}
    (h : x ∈ insertSorted c t) : x = c ∨ x ∈ t := by
  induction t with
  | nil =>
    simp [insertSorted] at h
    exact Or.inl h
  | cons y ys ih =>
    rcases routeKey_lt_trichotomy c.key y.key with hlt | heq | hgt
    · rw [insertSorted_of_lt c y ys hlt] at h
      rcases List.mem_cons.mp h with hxy | hrest
      · exact Or.inl hxy
      · rcases List.mem_cons.mp hrest with hy | hys
        · exact Or.inr (by simp [hy])
        · exact Or.inr (List.mem_cons_of_mem y hys)
    · rw [insertSorted_of_key_eq c y ys heq] at h
      rcases List.mem_cons.mp h with hp | hys
      · unfold pick at hp
        split at hp
        · exact Or.inl hp
        · exact Or.inr (by simp [hp])
      · exact Or.inr (List.mem_cons_of_mem y hys)
    · rw [insertSorted_of_gt c y ys hgt] at h
      rcases List.mem_cons.mp h with hy | hrest
      · exact Or.inr (by simp [hy])
      · rcases ih hrest with hc | hys
        · exact Or.inl hc
        · exact Or.inr (List.mem_cons_of_mem y hys)

theorem insertSorted_sorted (c : Candidate) :
    ∀ {t : List Candidate}, SortedKeys t → SortedKeys (insertSorted c t)
  | [], _ => by simp [SortedKeys, insertSorted]
  | x :: xs, hs => by
    have hs' : (∀ a ∈ xs, x.key.lt a.key = true) ∧ SortedKeys xs := by
      have h := hs
      unfold SortedKeys at h
      exact List.pairwise_cons.mp h
    have hx := hs'.1
    have hxs := hs'.2
    rcases routeKey_lt_trichotomy c.key x.key with hlt | heq | hgt
    · rw [insertSorted_of_lt c x xs hlt]
      unfold SortedKeys
      rw [List.pairwise_cons]
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with rfl | hy'
        · exact hlt
        · exact routeKey_lt_trans hlt (hx y hy')
      · exact hs
    · rw [insertSorted_of_key_eq c x xs heq]
      unfold SortedKeys
      rw [List.pairwise_cons]
      constructor
      · intro y hy
        rw [pick_key heq, heq]
        exact hx y hy
      · exact hxs
    · rw [insertSorted_of_gt c x xs hgt]
      unfold SortedKeys
      rw [List.pairwise_cons]
      constructor
      · intro y hy
        rcases mem_insertSorted_imp hy with rfl | hy'
        · exact hgt
        · exact hx y hy'
      · exact insertSorted_sorted c hxs

theorem insertSorted_single_comm (c d : Candidate) :
    insertSorted c [d] = insertSorted d [c] := by
  rcases routeKey_lt_trichotomy c.key d.key with hlt | heq | hgt
  · rw [insertSorted_of_lt c d [] hlt]
    have hne : d.key ≠ c.key := Ne.symm (routeKey_ne_of_lt hlt)
    have hle : d.key.le c.key = false := routeKey_not_le_of_lt hlt
    simp [insertSorted, hne, hle]
  · rw [insertSorted_of_key_eq c d [] heq, insertSorted_of_key_eq d c [] heq.symm]
    simp [pick_comm heq]
  · rw [insertSorted_of_gt c d [] hgt, insertSorted_of_lt d c [] hgt]
    rfl

theorem insertSorted_comm (c d : Candidate) :
    ∀ {t : List Candidate}, SortedKeys t →
      insertSorted c (insertSorted d t) = insertSorted d (insertSorted c t)
  | [], _ => by simpa [insertSorted] using insertSorted_single_comm c d
  | x :: xs, hs => by
    have hs' : (∀ a ∈ xs, x.key.lt a.key = true) ∧ SortedKeys xs := by
      have h := hs
      unfold SortedKeys at h
      exact List.pairwise_cons.mp h
    have hxs := hs'.2
    rcases routeKey_lt_trichotomy d.key x.key with hdx | hdxeq | hxd
    · rw [insertSorted_of_lt d x xs hdx]
      rcases routeKey_lt_trichotomy c.key x.key with hcx | hcxeq | hxc
      · rcases routeKey_lt_trichotomy c.key d.key with hcd | hcdeq | hdc
        · rw [insertSorted_of_lt c d (x :: xs) hcd]
          rw [insertSorted_of_lt c x xs hcx]
          rw [insertSorted_of_gt d c (x :: xs) hcd]
          rw [insertSorted_of_lt d x xs hdx]
        · rw [insertSorted_of_key_eq c d (x :: xs) hcdeq]
          rw [insertSorted_of_lt c x xs hcx]
          rw [insertSorted_of_key_eq d c (x :: xs) hcdeq.symm]
          simp [pick_comm hcdeq]
        · rw [insertSorted_of_gt c d (x :: xs) hdc]
          rw [insertSorted_of_lt c x xs hcx]
          rw [insertSorted_of_lt d c (x :: xs) hdc]
      · rw [insertSorted_of_key_eq c x xs hcxeq]
        have hd_pick : d.key.lt (pick c x).key = true := by
          rw [pick_key hcxeq, hcxeq]
          exact hdx
        rw [insertSorted_of_lt d (pick c x) xs hd_pick]
        have hdc : d.key.lt c.key = true := by
          rw [hcxeq]
          exact hdx
        rw [insertSorted_of_gt c d (x :: xs) hdc]
        rw [insertSorted_of_key_eq c x xs hcxeq]
      · rw [insertSorted_of_gt c x xs hxc]
        have hdc : d.key.lt c.key = true := routeKey_lt_trans hdx hxc
        rw [insertSorted_of_gt c d (x :: xs) hdc]
        rw [insertSorted_of_gt c x xs hxc]
        rw [insertSorted_of_lt d x (insertSorted c xs) hdx]
    · rw [insertSorted_of_key_eq d x xs hdxeq]
      rcases routeKey_lt_trichotomy c.key x.key with hcx | hcxeq | hxc
      · have hc_pick : c.key.lt (pick d x).key = true := by
          rw [pick_key hdxeq, hdxeq]
          exact hcx
        rw [insertSorted_of_lt c (pick d x) xs hc_pick]
        rw [insertSorted_of_lt c x xs hcx]
        have hcd : c.key.lt d.key = true := by
          rw [hdxeq]
          exact hcx
        rw [insertSorted_of_gt d c (x :: xs) hcd]
        rw [insertSorted_of_key_eq d x xs hdxeq]
      · have hc_pick_eq : c.key = (pick d x).key := by
          rw [pick_key hdxeq]
          exact hcxeq.trans hdxeq.symm
        rw [insertSorted_of_key_eq c (pick d x) xs hc_pick_eq]
        rw [insertSorted_of_key_eq c x xs hcxeq]
        have hd_pick_eq : d.key = (pick c x).key := by
          rw [pick_key hcxeq]
          exact hdxeq.trans hcxeq.symm
        rw [insertSorted_of_key_eq d (pick c x) xs hd_pick_eq]
        congr 1
        have hcd : c.key = d.key := hcxeq.trans hdxeq.symm
        exact pick_nested_comm hcd hcxeq hdxeq
      · have hxpick : (pick d x).key.lt c.key = true := by
          rw [pick_key hdxeq, hdxeq]
          exact hxc
        rw [insertSorted_of_gt c (pick d x) xs hxpick]
        rw [insertSorted_of_gt c x xs hxc]
        rw [insertSorted_of_key_eq d x (insertSorted c xs) hdxeq]
    · rw [insertSorted_of_gt d x xs hxd]
      rcases routeKey_lt_trichotomy c.key x.key with hcx | hcxeq | hxc
      · rw [insertSorted_of_lt c x (insertSorted d xs) hcx]
        rw [insertSorted_of_lt c x xs hcx]
        have hcd : c.key.lt d.key = true := routeKey_lt_trans hcx hxd
        rw [insertSorted_of_gt d c (x :: xs) hcd]
        rw [insertSorted_of_gt d x xs hxd]
      · rw [insertSorted_of_key_eq c x (insertSorted d xs) hcxeq]
        rw [insertSorted_of_key_eq c x xs hcxeq]
        have hxpick : (pick c x).key.lt d.key = true := by
          rw [pick_key hcxeq, hcxeq]
          exact hxd
        rw [insertSorted_of_gt d (pick c x) xs hxpick]
      · rw [insertSorted_of_gt c x (insertSorted d xs) hxc]
        rw [insertSorted_of_gt c x xs hxc]
        rw [insertSorted_of_gt d x (insertSorted c xs) hxd]
        rw [insertSorted_comm c d hxs]

theorem insertSorted_mem_key (c : Candidate) (t : List Candidate) (k : RouteKey) :
    k ∈ (insertSorted c t).map Candidate.key ↔
      k = c.key ∨ k ∈ t.map Candidate.key := by
  induction t with
  | nil => simp [insertSorted]
  | cons x xs ih =>
    rcases routeKey_lt_trichotomy c.key x.key with hlt | heq | hgt
    · rw [insertSorted_of_lt c x xs hlt]
      simp [List.map_cons, List.mem_cons]
    · rw [insertSorted_of_key_eq c x xs heq]
      simp only [List.map_cons, List.mem_cons]
      rw [pick_key heq]
      constructor
      · rintro (rfl | hmem)
        · exact Or.inl rfl
        · exact Or.inr (Or.inr hmem)
      · rintro (rfl | rfl | hmem)
        · exact Or.inl rfl
        · exact Or.inl heq.symm
        · exact Or.inr hmem
    · rw [insertSorted_of_gt c x xs hgt]
      simp only [List.map_cons, List.mem_cons]
      rw [ih]
      constructor
      · rintro (rfl | rfl | hmem)
        · exact Or.inr (Or.inl rfl)
        · exact Or.inl rfl
        · exact Or.inr (Or.inr hmem)
      · rintro (rfl | rfl | hmem)
        · exact Or.inr (Or.inl rfl)
        · exact Or.inl rfl
        · exact Or.inr (Or.inr hmem)

theorem insertSorted_preserves_static (c : Candidate) :
    ∀ {t : List Candidate} {k : RouteKey},
      (∃ x ∈ t, x.key = k ∧ x.source = .adapterStatic) →
      ∃ y ∈ insertSorted c t, y.key = k ∧ y.source = .adapterStatic
  | [], _, h => by
    rcases h with ⟨x, hx, _⟩
    simp at hx
  | x :: xs, k, h => by
    rcases h with ⟨y, hy, hykey, hysrc⟩
    rcases routeKey_lt_trichotomy c.key x.key with hlt | heq | hgt
    · rw [insertSorted_of_lt c x xs hlt]
      rcases List.mem_cons.mp hy with hyx | hyxs
      · refine ⟨x, List.mem_cons_of_mem c (by simp), ?_, ?_⟩
        · rw [← hyx]
          exact hykey
        · rw [← hyx]
          exact hysrc
      · exact ⟨y, List.mem_cons_of_mem c (List.mem_cons_of_mem x hyxs), hykey, hysrc⟩
    · rw [insertSorted_of_key_eq c x xs heq]
      rcases List.mem_cons.mp hy with hyx | hyxs
      · refine ⟨pick c x, by simp, ?_, ?_⟩
        · rw [pick_key heq, heq, ← hyx]
          exact hykey
        · apply pick_source_of_static_right
          rw [← hyx]
          exact hysrc
      · exact ⟨y, List.mem_cons_of_mem (pick c x) hyxs, hykey, hysrc⟩
    · rw [insertSorted_of_gt c x xs hgt]
      rcases List.mem_cons.mp hy with hyx | hyxs
      · refine ⟨x, by simp, ?_, ?_⟩
        · rw [← hyx]
          exact hykey
        · rw [← hyx]
          exact hysrc
      · rcases insertSorted_preserves_static c (t := xs) ⟨y, hyxs, hykey, hysrc⟩ with
          ⟨z, hz, hzkey, hzsrc⟩
        exact ⟨z, List.mem_cons_of_mem x hz, hzkey, hzsrc⟩

theorem insertSorted_static_added (c : Candidate) (hc : c.source = .adapterStatic) :
    ∀ t : List Candidate,
      ∃ y ∈ insertSorted c t, y.key = c.key ∧ y.source = .adapterStatic
  | [] => ⟨c, by simp [insertSorted], rfl, hc⟩
  | x :: xs => by
    rcases routeKey_lt_trichotomy c.key x.key with hlt | heq | hgt
    · rw [insertSorted_of_lt c x xs hlt]
      exact ⟨c, by simp, rfl, hc⟩
    · rw [insertSorted_of_key_eq c x xs heq]
      exact ⟨pick c x, by simp, pick_key heq, pick_source_of_static_left hc⟩
    · rw [insertSorted_of_gt c x xs hgt]
      rcases insertSorted_static_added c hc xs with ⟨y, hy, hykey, hysrc⟩
      exact ⟨y, List.mem_cons_of_mem x hy, hykey, hysrc⟩

/-- The evidence grade discovery attaches to a route source. -/
def sourceGrade : DiscoverySource → Evidence
  | .adapterStatic => .static
  | .agentRegistered => .cited

/-- Convert a merged candidate into a discovered route. Discovery never marks
a route gate-verified and never produces `observed` evidence. -/
def Candidate.toRoute (c : Candidate) : DiscoveredRoute :=
  { key := c.key
  , source := c.source
  , transport := c.transport
  , evidence := sourceGrade c.source
  , gate := .pending }

/-- Canonical candidate merge: fold insertion over the claims. -/
def mergeCandidates (cs : List Candidate) : List Candidate :=
  cs.foldr (fun c t => insertSorted c t) []

/-- Merge discovered route claims into one canonical route per `(Method, Path)`. -/
def mergeDiscovered (cs : List Candidate) : List DiscoveredRoute :=
  (mergeCandidates cs).map Candidate.toRoute

/-- Look up the merged route for a canonical key. -/
def lookupRoute (k : RouteKey) : List DiscoveredRoute → Option DiscoveredRoute
  | [] => none
  | r :: rs => if r.key = k then some r else lookupRoute k rs

/-! ## Merge invariants -/

theorem mergeCandidates_sorted (cs : List Candidate) : SortedKeys (mergeCandidates cs) := by
  induction cs with
  | nil => simp [mergeCandidates, SortedKeys]
  | cons c cs ih =>
    simp only [mergeCandidates, List.foldr_cons]
    exact insertSorted_sorted c ih

theorem sorted_keys_nodup {t : List Candidate} (h : SortedKeys t) :
    (t.map Candidate.key).Nodup := by
  induction t with
  | nil => simp
  | cons x xs ih =>
    have hs' : (∀ a ∈ xs, x.key.lt a.key = true) ∧ SortedKeys xs := by
      have hh := h
      unfold SortedKeys at hh
      exact List.pairwise_cons.mp hh
    simp only [List.map_cons, List.nodup_cons]
    constructor
    · intro hmem
      rcases List.mem_map.mp hmem with ⟨y, hy, hkey⟩
      have hlt := hs'.1 y hy
      rw [hkey] at hlt
      rw [routeKey_lt_irrefl] at hlt
      exact Bool.noConfusion hlt
    · exact ih hs'.2

theorem mergeCandidates_mem_imp {cs : List Candidate} {x : Candidate}
    (h : x ∈ mergeCandidates cs) : x ∈ cs := by
  induction cs with
  | nil => simp [mergeCandidates] at h
  | cons c cs ih =>
    simp only [mergeCandidates, List.foldr_cons] at h
    rcases mem_insertSorted_imp h with rfl | hmem
    · simp
    · exact List.mem_cons_of_mem c (ih hmem)

theorem mergeCandidates_mem_key {cs : List Candidate} {k : RouteKey}
    (h : k ∈ cs.map Candidate.key) :
    k ∈ (mergeCandidates cs).map Candidate.key := by
  induction cs with
  | nil => simp at h
  | cons c cs ih =>
    simp only [List.map_cons, List.mem_cons] at h
    simp only [mergeCandidates, List.foldr_cons]
    rw [insertSorted_mem_key]
    rcases h with rfl | hcs
    · exact Or.inl rfl
    · exact Or.inr (ih hcs)

theorem mergeCandidates_mem_key_imp {cs : List Candidate} {k : RouteKey}
    (h : k ∈ (mergeCandidates cs).map Candidate.key) :
    k ∈ cs.map Candidate.key := by
  rcases List.mem_map.mp h with ⟨x, hx, hkx⟩
  exact List.mem_map.mpr ⟨x, mergeCandidates_mem_imp hx, hkx⟩

theorem mergeCandidates_static_mem {cs : List Candidate} {k : RouteKey}
    (h : ∃ c ∈ cs, c.key = k ∧ c.source = .adapterStatic) :
    ∃ r ∈ mergeCandidates cs, r.key = k ∧ r.source = .adapterStatic := by
  induction cs with
  | nil =>
    rcases h with ⟨c, hc, _⟩
    simp at hc
  | cons c cs ih =>
    simp only [mergeCandidates, List.foldr_cons]
    rcases h with ⟨x, hx, hxkey, hxsrc⟩
    rcases List.mem_cons.mp hx with hxc | hxcs
    · subst x
      rcases insertSorted_static_added c hxsrc (mergeCandidates cs) with
        ⟨y, hy, hykey, hysrc⟩
      exact ⟨y, hy, hykey.trans hxkey, hysrc⟩
    · rcases ih ⟨x, hxcs, hxkey, hxsrc⟩ with ⟨y, hy, hykey, hysrc⟩
      rcases insertSorted_preserves_static c (t := mergeCandidates cs)
          ⟨y, hy, hykey, hysrc⟩ with ⟨z, hz, hzkey, hzsrc⟩
      exact ⟨z, hz, hzkey, hzsrc⟩

theorem mergeCandidates_static_only_from_input {cs : List Candidate} {r : Candidate}
    (hr : r ∈ mergeCandidates cs) (hsrc : r.source = .adapterStatic) :
    ∃ c ∈ cs, c.key = r.key ∧ c.source = .adapterStatic := by
  exact ⟨r, mergeCandidates_mem_imp hr, rfl, hsrc⟩

theorem mergeDiscovered_key_map (cs : List Candidate) :
    (mergeDiscovered cs).map DiscoveredRoute.key =
      (mergeCandidates cs).map Candidate.key := by
  unfold mergeDiscovered
  rw [List.map_map]
  rfl

theorem mergeDiscovered_keys_nodup (cs : List Candidate) :
    ((mergeDiscovered cs).map DiscoveredRoute.key).Nodup := by
  rw [mergeDiscovered_key_map]
  exact sorted_keys_nodup (mergeCandidates_sorted cs)

theorem mergeDiscovered_keys_complete (cs : List Candidate) (k : RouteKey) :
    k ∈ (mergeDiscovered cs).map DiscoveredRoute.key ↔
      k ∈ cs.map Candidate.key := by
  rw [mergeDiscovered_key_map]
  exact ⟨mergeCandidates_mem_key_imp, mergeCandidates_mem_key⟩

theorem merge_no_double_count (cs : List Candidate) :
    ((mergeDiscovered cs).map DiscoveredRoute.key).Nodup ∧
    (∀ k, k ∈ (mergeDiscovered cs).map DiscoveredRoute.key ↔
      k ∈ cs.map Candidate.key) :=
  ⟨mergeDiscovered_keys_nodup cs, mergeDiscovered_keys_complete cs⟩

theorem mergeDiscovered_exists_candidate {cs : List Candidate} {r : DiscoveredRoute}
    (hr : r ∈ mergeDiscovered cs) :
    ∃ c ∈ cs, c.key = r.key ∧ c.source = r.source ∧ c.transport = r.transport ∧
      r.evidence = sourceGrade c.source ∧ r.gate = .pending := by
  unfold mergeDiscovered at hr
  rcases List.mem_map.mp hr with ⟨c, hc, hcr⟩
  subst hcr
  exact ⟨c, mergeCandidates_mem_imp hc, rfl, rfl, rfl, rfl, rfl⟩

/-! ## Precedence -/

theorem adapter_static_precedence (cs : List Candidate) (k : RouteKey)
    (h : ∃ c ∈ cs, c.key = k ∧ c.source = .adapterStatic) :
    ∃ r ∈ mergeDiscovered cs, r.key = k ∧ r.source = .adapterStatic := by
  rcases mergeCandidates_static_mem h with ⟨c, hc, hckey, hcsrc⟩
  refine ⟨Candidate.toRoute c, ?_, hckey, hcsrc⟩
  unfold mergeDiscovered
  exact List.mem_map.mpr ⟨c, hc, rfl⟩

theorem agent_registered_when_no_static (cs : List Candidate) (k : RouteKey)
    (h : ∃ c ∈ cs, c.key = k)
    (hno : ¬ ∃ c ∈ cs, c.key = k ∧ c.source = .adapterStatic) :
    ∃ r ∈ mergeDiscovered cs, r.key = k ∧ r.source = .agentRegistered := by
  rcases h with ⟨c, hc, hckey⟩
  have hk : k ∈ cs.map Candidate.key := List.mem_map.mpr ⟨c, hc, hckey⟩
  have hout : k ∈ (mergeDiscovered cs).map DiscoveredRoute.key :=
    (mergeDiscovered_keys_complete cs k).mpr hk
  rcases List.mem_map.mp hout with ⟨r, hr, hrkey⟩
  refine ⟨r, hr, hrkey, ?_⟩
  cases hsrc : r.source with
  | agentRegistered => rfl
  | adapterStatic =>
    exfalso
    apply hno
    rcases mergeDiscovered_exists_candidate hr with
      ⟨d, hd, hdkey, hdsrc, _, _, _⟩
    exact ⟨d, hd, hdkey.trans hrkey, hdsrc.trans hsrc⟩

/-! ## Order independence -/

theorem mergeCandidates_perm {xs ys : List Candidate} (h : xs.Perm ys) :
    mergeCandidates xs = mergeCandidates ys := by
  induction h with
  | nil => rfl
  | cons x _ ih =>
    simp only [mergeCandidates, List.foldr_cons]
    exact congrArg (insertSorted x) ih
  | swap x y l =>
    simp only [mergeCandidates, List.foldr_cons]
    exact insertSorted_comm y x (mergeCandidates_sorted l)
  | trans _ _ ih1 ih2 => exact ih1.trans ih2

theorem merge_order_independent (xs ys : List Candidate) (h : xs.Perm ys) :
    mergeDiscovered xs = mergeDiscovered ys := by
  unfold mergeDiscovered
  rw [mergeCandidates_perm h]

theorem merge_order_independent_append (xs ys : List Candidate) :
    mergeDiscovered (xs ++ ys) = mergeDiscovered (ys ++ xs) :=
  merge_order_independent (xs ++ ys) (ys ++ xs) List.perm_append_comm

/-! ## Trust isolation -/

theorem trust_isolation (cs : List Candidate) :
    (∀ r ∈ mergeDiscovered cs, r.gate = .pending) ∧
    (∀ r ∈ mergeDiscovered cs, r.evidence = .static ∨ r.evidence = .cited) ∧
    (∀ r ∈ mergeDiscovered cs, ∀ n, r.evidence ≠ .observed n) := by
  constructor
  · intro r hr
    rcases mergeDiscovered_exists_candidate hr with
      ⟨c, _, _, _, _, _, hgate⟩
    exact hgate
  · constructor
    · intro r hr
      rcases mergeDiscovered_exists_candidate hr with
        ⟨c, _, _, _, _, hev, _⟩
      rw [hev]
      cases c with
      | mk key source transport =>
      cases source <;> simp [sourceGrade]
    · intro r hr n
      rcases mergeDiscovered_exists_candidate hr with
        ⟨c, _, _, _, _, hev, _⟩
      rw [hev]
      cases c with
      | mk key source transport =>
      cases source <;> simp [sourceGrade]

end Nasca.Discovery
