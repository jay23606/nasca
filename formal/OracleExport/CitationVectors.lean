/-
# Oracle vectors for `Citation.lean`

* `CitationFacts.all` on the exhaustive 32-mask truth table (bit 0 =
  `fileExists`, bit 1 = `rangeValid`, bit 2 = `spanWithinCap`, bit 3 =
  `snippetMatches`, bit 4 = `anchorMatches`).
* `verifyElement` on both `SourceKind`s x all 32 masks (exhaustive).
* `filterBatch` on representative batches: empty, single kept/dropped,
  every drop reason, a mixed batch preserving relative order, a batch with
  every source x mask, and permutations of a small batch.
* `batchCounts` on representative batches and all permutations of a small
  batch (count invariance).
-/
import NascaProofs.Citation
import OracleExport.Gen

namespace Nasca.Oracle.CitationVectors

open Lean Nasca.Citation Nasca.Oracle

def sourceKindName : SourceKind → String
  | .llmDraft => "llmDraft"
  | .deterministicStatic => "deterministicStatic"

def dropReasonName : DropReason → String
  | .fileMissing => "fileMissing"
  | .rangeInvalid => "rangeInvalid"
  | .spanTooWide => "spanTooWide"
  | .snippetMismatch => "snippetMismatch"
  | .anchorMismatch => "anchorMismatch"

def factsFromMask (mask : Nat) : CitationFacts :=
  { fileExists := mask % 2 == 1
  , rangeValid := (mask / 2) % 2 == 1
  , spanWithinCap := (mask / 4) % 2 == 1
  , snippetMatches := (mask / 8) % 2 == 1
  , anchorMatches := (mask / 16) % 2 == 1 }

def factsJson (f : CitationFacts) : Json :=
  Json.mkObj [
    ("fileExists", toJson f.fileExists),
    ("rangeValid", toJson f.rangeValid),
    ("spanWithinCap", toJson f.spanWithinCap),
    ("snippetMatches", toJson f.snippetMatches),
    ("anchorMatches", toJson f.anchorMatches)
  ]

def proposedJson (p : ProposedElement) : Json :=
  Json.mkObj [
    ("sourceKind", toJson (sourceKindName p.sourceKind)),
    ("facts", factsJson p.facts)
  ]

def verifyResultJson : VerifyResult → Json
  | .kept evidence => arr [toJson "kept", evidenceJson evidence]
  | .dropped reason => arr [toJson "dropped", toJson (dropReasonName reason)]

def filterBatchJson (batch : List ProposedElement) : Json :=
  let (kept, dropped) := filterBatch batch
  Json.mkObj [
    ("kept", arr (kept.map evidenceJson)),
    ("dropped", arr (dropped.map fun r => toJson (dropReasonName r)))
  ]

def batchCountsJson (batch : List ProposedElement) : Json :=
  let (kept, dropped) := batchCounts batch
  Json.mkObj [("kept", toJson kept), ("dropped", toJson dropped)]

def permutations {α : Type} : List α → List (List α)
  | [] => [[]]
  | x :: xs =>
    (permutations xs).flatMap fun p =>
      (List.range (p.length + 1)).map fun i =>
        (p.take i ++ [x]) ++ p.drop i

def allMasks : List Nat := List.range 32

def allSources : List SourceKind := [.llmDraft, .deterministicStatic]

def element (sourceKind : SourceKind) (mask : Nat) : ProposedElement :=
  { sourceKind := sourceKind, facts := factsFromMask mask }

def allElements : List ProposedElement :=
  allSources.flatMap fun sourceKind => allMasks.map fun mask => element sourceKind mask

def mixedBatch : List ProposedElement := [
  element .deterministicStatic 0,
  element .llmDraft 0,
  element .llmDraft 31,
  element .llmDraft 7,
  element .llmDraft 15,
  element .deterministicStatic 10
]

def permBase : List ProposedElement := [
  element .deterministicStatic 0,
  element .llmDraft 0,
  element .llmDraft 31,
  element .llmDraft 7
]

def filterBatches : List (List ProposedElement) :=
  [
    [],
    [element .llmDraft 31],
    [element .llmDraft 0],
    [element .deterministicStatic 0],
    [element .llmDraft 1],
    [element .llmDraft 3],
    [element .llmDraft 7],
    [element .llmDraft 15],
    mixedBatch,
    allElements,
    permBase,
    permBase.reverse
  ]

def countBatches : List (List ProposedElement) :=
  [[], [element .deterministicStatic 0], mixedBatch, allElements] ++ permutations permBase

def vectors : Vectors := {
  model := "Citation"
  leanFile := "Citation"
  notes := [
    encodingNote,
    "CitationFacts is encoded as an object with fields fileExists, rangeValid, spanWithinCap, snippetMatches, anchorMatches; mask bit i is field i in that order (bit 0 = fileExists, bit 4 = anchorMatches).",
    "ProposedElement is encoded as {\"sourceKind\": SourceKind, \"facts\": CitationFacts}.",
    "VerifyResult is [\"kept\", Evidence] or [\"dropped\", DropReason].",
    "filterBatch output: {\"kept\": [Evidence], \"dropped\": [DropReason]} in input order; batchCounts output: {\"kept\": Nat, \"dropped\": Nat}.",
    "verifyElement covers both SourceKinds x all 32 masks; filterBatch covers representative batches and batchCounts also covers all 24 permutations of a 4-element batch."
  ]
  fns := [
    { lean := "CitationFacts.all", rust := "CitationFacts::all",
      cases := allMasks.map fun mask =>
        case (factsJson (factsFromMask mask)) (toJson (factsFromMask mask).all) },
    { lean := "verifyElement", rust := "verify_element",
      cases := allSources.flatMap fun sourceKind => allMasks.map fun mask =>
        let facts := factsFromMask mask
        case (Json.mkObj [
          ("sourceKind", toJson (sourceKindName sourceKind)),
          ("facts", factsJson facts)
        ]) (verifyResultJson (verifyElement sourceKind facts)) },
    { lean := "filterBatch", rust := "filter_batch",
      cases := filterBatches.map fun batch =>
        case (arr (batch.map proposedJson)) (filterBatchJson batch) },
    { lean := "batchCounts", rust := "batch_counts",
      cases := countBatches.map fun batch =>
        case (arr (batch.map proposedJson)) (batchCountsJson batch) }
  ]
}

end Nasca.Oracle.CitationVectors
