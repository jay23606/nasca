/-
# Oracle vectors for `Merge.lean`

* `kindRank` on all 8 element kinds and `refRank` on `none` and
  representative `some` targets.
* `claimLt` on every ordered pair of 24 entries (all 8 kinds x refTargets
  none, some 0, some 1).
* `mergeEntry` on all evidence pairs, all kind pairs, all refTarget pairs,
  and different-pointer cases.
* `insertEntry` and `canonicalize` on representative insertion and
  duplicate-pointer canonicalisation cases, including all 24 permutations of
  a 4-entry table with duplicate pointers.
* `admissibleEntry` on all 8 kinds x representative evidence values;
  `resolves` on resolved, dangling and absent `$ref` targets.
* `assembleSpec` on empty, inadmissible, dangling-ref, duplicate-pointer,
  unsorted, comprehensive and permutation cases.
-/
import NascaProofs.Merge
import OracleExport.Gen

namespace Nasca.Oracle.MergeVectors

open Lean Nasca.Merge Nasca.Oracle

def mkEntry (pointer : Nat) (kind : ElementKind) (evidence : Evidence)
    (refTarget : Option Nat) : PointerEntry :=
  { pointer := pointer, kind := kind, evidence := evidence, refTarget := refTarget }

def entryJson (e : PointerEntry) : Json :=
  Json.mkObj [
    ("pointer", toJson e.pointer),
    ("kind", toJson (elementKindName e.kind)),
    ("evidence", evidenceJson e.evidence),
    ("refTarget", optNatJson e.refTarget)
  ]

def specElementJson (e : SpecElement) : Json :=
  Json.mkObj [
    ("pointer", toJson e.pointer),
    ("kind", toJson (elementKindName e.kind)),
    ("refTarget", optNatJson e.refTarget)
  ]

def sidecarEntryJson (e : SidecarEntry) : Json :=
  Json.mkObj [
    ("pointer", toJson e.pointer),
    ("evidence", evidenceJson e.evidence)
  ]

def assembledJson (a : AssembledSpec) : Json :=
  Json.mkObj [
    ("elements", arr (a.elements.map specElementJson)),
    ("sidecar", arr (a.sidecar.map sidecarEntryJson)),
    ("schemas", arr (a.schemas.map toJson))
  ]

def permutations {α : Type} : List α → List (List α)
  | [] => [[]]
  | x :: xs =>
    (permutations xs).flatMap fun p =>
      (List.range (p.length + 1)).map fun i =>
        (p.take i ++ [x]) ++ p.drop i

def refSamples4 : List (Option Nat) := [none, some 0, some 1, some 2]

def claimEntries : List PointerEntry :=
  allElementKinds.flatMap fun kind =>
    [none, some 0, some 1].map fun refTarget => mkEntry 0 kind .static refTarget

def claimPairs : List (PointerEntry × PointerEntry) :=
  claimEntries.flatMap fun a => claimEntries.map fun b => (a, b)

def mergeEntryCases : List (PointerEntry × PointerEntry) :=
  (evidenceSamples.flatMap fun a => evidenceSamples.map fun b =>
    (mkEntry 7 .operation a none, mkEntry 7 .operation b none))
  ++ (allElementKinds.flatMap fun a => allElementKinds.map fun b =>
    (mkEntry 7 a .static none, mkEntry 7 b .cited none))
  ++ (refSamples4.flatMap fun a => refSamples4.map fun b =>
    (mkEntry 7 .operation .static a, mkEntry 7 .operation .cited b))
  ++ [
    (mkEntry 1 .operation .static none, mkEntry 2 .param .cited none),
    (mkEntry 2 .operation .static none, mkEntry 1 .param .cited none),
    (mkEntry 1 .param (.observed 2) (some 5), mkEntry 2 .operation .static none),
    (mkEntry 2 .param (.observed 2) (some 5), mkEntry 1 .operation .static none),
    (mkEntry 1 .description .inferred (some 1), mkEntry 2 .header .static none),
    (mkEntry 2 .description .inferred (some 1), mkEntry 1 .header .static none)
  ]

def insertCases : List (PointerEntry × List PointerEntry) := [
  (mkEntry 1 .operation .static none, []),
  (mkEntry 1 .operation .static none, [mkEntry 2 .param .cited none]),
  (mkEntry 2 .operation .static none, [mkEntry 1 .param .cited none]),
  (mkEntry 1 .operation .static none, [mkEntry 1 .param .cited none]),
  (mkEntry 1 .param .static none, [mkEntry 1 .operation .cited none]),
  (mkEntry 1 .param .cited (some 0), [mkEntry 1 .operation .static none]),
  (mkEntry 3 .header .static none,
    [mkEntry 1 .operation .static none, mkEntry 5 .param .cited none]),
  (mkEntry 7 .security .static none,
    [mkEntry 1 .operation .static none, mkEntry 5 .param .cited none]),
  (mkEntry 5 .header (.observed 2) (some 100),
    [mkEntry 1 .operation .static none, mkEntry 5 .param .cited (some 200),
     mkEntry 9 .description .inferred none]),
  (mkEntry 0 .operation .static none,
    [mkEntry 1 .operation .static none, mkEntry 2 .param .cited none])
]

def dupSet : List PointerEntry := [
  mkEntry 2 .param .cited none,
  mkEntry 1 .operation .static none,
  mkEntry 2 .operation (.observed 3) (some 0),
  mkEntry 3 .description .inferred none
]

def canonicalizeCases : List (List PointerEntry) :=
  [[], [mkEntry 1 .operation .static none],
   [mkEntry 1 .operation .static none, mkEntry 2 .param .cited none],
   [mkEntry 2 .param .cited none, mkEntry 1 .operation .static none],
   dupSet,
   [mkEntry 5 .description .inferred none, mkEntry 3 .param (.observed 0) none,
    mkEntry 5 .operation .static none, mkEntry 1 .header .cited none],
   [mkEntry 4 .security (.observed 1) none, mkEntry 4 .operation (.observed 2) none,
    mkEntry 4 .param .static none]]
  ++ permutations dupSet

def resolvesCases : List (List Nat × PointerEntry) := [
  ([], mkEntry 1 .operation .static none),
  ([1, 2], mkEntry 1 .operation .static none),
  ([], mkEntry 1 .operation .static (some 1)),
  ([1], mkEntry 1 .operation .static (some 1)),
  ([2, 3], mkEntry 1 .operation .static (some 1)),
  ([1, 2, 3], mkEntry 1 .operation .static (some 2)),
  ([0], mkEntry 1 .operation .static (some 0)),
  ([], mkEntry 1 .operation .static (some 0)),
  ([3, 1, 1], mkEntry 1 .operation .static (some 1)),
  ([3, 1, 1], mkEntry 1 .operation .static (some 2))
]

def comprehensiveEntries : List PointerEntry := [
  mkEntry 10 .operation .static none,
  mkEntry 11 .param .cited (some 100),
  mkEntry 12 .requestField (.observed 2) (some 200),
  mkEntry 12 .responseField .static (some 100),
  mkEntry 13 .statusCode (.observed 0) none,
  mkEntry 14 .header .cited (some 999),
  mkEntry 15 .security .static none,
  mkEntry 16 .description .inferred none,
  mkEntry 17 .operation .inferred none,
  mkEntry 18 .param .inferred none,
  mkEntry 18 .description .cited none
]

def duplicateEntries : List PointerEntry := [
  mkEntry 5 .param .static none,
  mkEntry 5 .operation .cited none
]

def assembleCases : List (List PointerEntry × List Nat) := [
  ([], []),
  ([mkEntry 1 .operation .static none], []),
  ([mkEntry 1 .operation .inferred none], []),
  ([mkEntry 1 .description .inferred none], []),
  ([mkEntry 1 .operation (.observed 0) none], []),
  ([mkEntry 1 .operation (.observed 1) none], []),
  ([mkEntry 1 .operation .static (some 99)], [100]),
  ([mkEntry 1 .operation .static (some 100)], [100]),
  (duplicateEntries, []),
  (duplicateEntries.reverse, []),
  ([mkEntry 5 .operation .static (some 0), mkEntry 5 .operation .cited none], []),
  ([mkEntry 5 .operation .cited none, mkEntry 5 .operation .static (some 0)], []),
  ([mkEntry 10 .operation .static none, mkEntry 2 .param .cited none,
    mkEntry 7 .header .static none], []),
  (comprehensiveEntries, [100, 200]),
  (comprehensiveEntries.reverse, [100, 200])
]

def vectors : Vectors := {
  model := "Merge"
  leanFile := "Merge"
  notes := [
    encodingNote,
    "PointerEntry is {\"pointer\": Nat, \"kind\": ElementKind, \"evidence\": Evidence, \"refTarget\": Nat or null}; SpecElement is {\"pointer\", \"kind\", \"refTarget\"}; SidecarEntry is {\"pointer\", \"evidence\"}; AssembledSpec is {\"elements\": [SpecElement], \"sidecar\": [SidecarEntry], \"schemas\": [Nat]}.",
    "claimLt input: {\"a\": PointerEntry, \"b\": PointerEntry}; output: Bool.",
    "mergeEntry input: {\"a\": PointerEntry, \"b\": PointerEntry}; output: PointerEntry.",
    "insertEntry input: {\"entry\": PointerEntry, \"table\": [PointerEntry]}; output: [PointerEntry].",
    "resolves input: {\"schemas\": [Nat], \"entry\": PointerEntry}; output: Bool.",
    "assembleSpec input: {\"verified\": [PointerEntry], \"schemas\": [Nat]}; output: AssembledSpec.",
    "Representative evidence values: inferred, cited, static, observed 0, observed 1, observed 2, observed 7. claimLt uses all 8 kinds x refTargets none, some 0, some 1; canonicalize includes all 24 permutations of a 4-entry table with duplicate pointers."
  ]
  fns := [
    { lean := "kindRank", rust := "kind_rank",
      cases := allElementKinds.map fun k =>
        case (toJson (elementKindName k)) (toJson (kindRank k)) },
    { lean := "refRank", rust := "ref_rank",
      cases := [none, some 0, some 1, some 2, some 7].map fun r =>
        case (optNatJson r) (toJson (refRank r)) },
    { lean := "claimLt", rust := "claim_lt",
      cases := claimPairs.map fun (a, b) =>
        case (Json.mkObj [("a", entryJson a), ("b", entryJson b)])
          (toJson (claimLt a b)) },
    { lean := "mergeEntry", rust := "merge_entry",
      cases := mergeEntryCases.map fun (a, b) =>
        case (Json.mkObj [("a", entryJson a), ("b", entryJson b)])
          (entryJson (mergeEntry a b)) },
    { lean := "insertEntry", rust := "insert_entry",
      cases := insertCases.map fun (e, table) =>
        case (Json.mkObj [("entry", entryJson e), ("table", arr (table.map entryJson))])
          (arr ((insertEntry e table).map entryJson)) },
    { lean := "canonicalize", rust := "canonicalize",
      cases := canonicalizeCases.map fun entries =>
        case (arr (entries.map entryJson))
          (arr ((canonicalize entries).map entryJson)) },
    { lean := "admissibleEntry", rust := "admissible_entry",
      cases := allElementKinds.flatMap fun k => evidenceSamples.map fun e =>
        case (entryJson (mkEntry 0 k e none)) (toJson (admissibleEntry (mkEntry 0 k e none))) },
    { lean := "resolves", rust := "resolves",
      cases := resolvesCases.map fun (schemas, e) =>
        case (Json.mkObj [
          ("schemas", arr (schemas.map toJson)),
          ("entry", entryJson e)
        ]) (toJson (resolves schemas e)) },
    { lean := "assembleSpec", rust := "assemble_spec",
      cases := assembleCases.map fun (verified, schemas) =>
        case (Json.mkObj [
          ("verified", arr (verified.map entryJson)),
          ("schemas", arr (schemas.map toJson))
        ]) (assembledJson (assembleSpec verified schemas)) }
  ]
}

end Nasca.Oracle.MergeVectors
