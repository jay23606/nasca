/-
# Oracle vectors for `Evidence.lean`

* `ElementKind.isStructural` on every element kind.
* `isAdmissible` on every element kind x the representative evidence values
  (including `observed 0` and `description` + `inferred`).
* `mergeEvidence` and `Evidence.le` on every ordered pair of representative
  evidence values.
* `applyProbe` on both `confirmed` values x every representative evidence
  value (covering the `observed n -> observed (n + 1)` increment and the
  mismatch identity).
-/
import NascaProofs.Evidence
import OracleExport.Gen

namespace Nasca.Oracle.EvidenceVectors

open Lean Nasca.Oracle

def evidencePairInput (a b : Evidence) : Json :=
  Json.mkObj [("a", evidenceJson a), ("b", evidenceJson b)]

def vectors : Vectors := {
  model := "Evidence"
  leanFile := "Evidence"
  notes := [
    encodingNote,
    "Representative Evidence values: inferred, cited, static, observed 0, observed 1, observed 2, observed 7. observed 0 is included to exercise inadmissibility.",
    "isAdmissible input: {\"kind\": ElementKind, \"evidence\": Evidence}.",
    "mergeEvidence and Evidence.le input: {\"a\": Evidence, \"b\": Evidence}; Evidence.le output is a Bool, decide (mergeEvidence a b = b), which is the definition of Evidence.le.",
    "applyProbe input: {\"confirmed\": Bool, \"evidence\": Evidence}."
  ]
  fns := [
    { lean := "ElementKind.isStructural", rust := "ElementKind::is_structural",
      cases := allElementKinds.map fun k =>
        case (toJson (elementKindName k)) (toJson k.isStructural) },
    { lean := "isAdmissible", rust := "is_admissible",
      cases := allElementKinds.flatMap fun k => evidenceSamples.map fun e =>
        case (Json.mkObj [("kind", toJson (elementKindName k)), ("evidence", evidenceJson e)])
          (toJson (isAdmissible k e)) },
    { lean := "mergeEvidence", rust := "merge_evidence",
      cases := evidenceSamples.flatMap fun a => evidenceSamples.map fun b =>
        case (evidencePairInput a b) (evidenceJson (mergeEvidence a b)) },
    { lean := "Evidence.le", rust := "Evidence::le",
      cases := evidenceSamples.flatMap fun a => evidenceSamples.map fun b =>
        case (evidencePairInput a b) (toJson (decide (mergeEvidence a b = b))) },
    { lean := "applyProbe", rust := "apply_probe",
      cases := [false, true].flatMap fun confirmed => evidenceSamples.map fun e =>
        case (Json.mkObj [("confirmed", toJson confirmed), ("evidence", evidenceJson e)])
          (evidenceJson (applyProbe confirmed e)) }
  ]
}

end Nasca.Oracle.EvidenceVectors
