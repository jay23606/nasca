/-
# Oracle vectors for `Probe.lean`

* `verdictOf` on all 2 x 8 x 2 x 8 = 256 Observation combinations
  (`statusOk` x `expected` including `none` x `required` x `observed`
  including `missing`).
* `emitsTask` on every verdict.
* `confirm` on the representative Evidence values.
* `applyVerdict` on every verdict x 7 Evidence values x 3 citation tokens.
* `reconcile` on all 256 observations against a fixed state, plus one
  observation per verdict x every (7 evidence x 3 citation) state.
-/
import NascaProofs.Probe
import OracleExport.Gen

namespace Nasca.Oracle.ProbeVectors

open Lean Nasca.Probe Nasca.Oracle

def primTypeName : PrimType → String
  | .null => "null"
  | .bool => "bool"
  | .int => "int"
  | .number => "number"
  | .string => "string"
  | .array => "array"
  | .object => "object"

def allPrimTypes : List PrimType := [
  .null, .bool, .int, .number, .string, .array, .object
]

def presenceJson : ObservedPresence → Json
  | .missing => toJson "missing"
  | .present ty => arr [toJson "present", toJson (primTypeName ty)]

def expectedJson : Option PrimType → Json
  | none => Json.null
  | some ty => toJson (primTypeName ty)

def observationJson (o : Observation) : Json :=
  Json.mkObj [
    ("statusOk", toJson o.statusOk),
    ("expected", expectedJson o.expected),
    ("required", toJson o.required),
    ("observed", presenceJson o.observed)
  ]

def stateJson (s : ProbeState) : Json :=
  Json.mkObj [
    ("evidence", evidenceJson s.evidence),
    ("citation", optNatJson s.citation)
  ]

def verdictName : ProbeVerdict → String
  | .confirmed => "confirmed"
  | .typeMismatch => "typeMismatch"
  | .missingRequired => "missingRequired"
  | .undocumentedField => "undocumentedField"
  | .unexpectedStatus => "unexpectedStatus"

def allVerdicts : List ProbeVerdict := [
  .confirmed, .typeMismatch, .missingRequired, .undocumentedField, .unexpectedStatus
]

def outcomeJson (o : ProbeOutcome) : Json :=
  Json.mkObj [
    ("verdict", toJson (verdictName o.verdict)),
    ("requeue", toJson o.requeue),
    ("evidence", evidenceJson o.evidence),
    ("citation", optNatJson o.citation)
  ]

def expectedOptions : List (Option PrimType) :=
  none :: allPrimTypes.map some

def allPresences : List ObservedPresence :=
  .missing :: allPrimTypes.map .present

def allObservations : List Observation :=
  [false, true].flatMap fun statusOk =>
    expectedOptions.flatMap fun expected =>
      [false, true].flatMap fun required =>
        allPresences.map fun observed =>
          { statusOk := statusOk, expected := expected, required := required, observed := observed }

def citationSamples : List (Option Nat) := [none, some 0, some 42]

def allStates : List ProbeState :=
  evidenceSamples.flatMap fun evidence =>
    citationSamples.map fun citation => { evidence := evidence, citation := citation }

def fixedState : ProbeState := { evidence := .cited, citation := some 7 }

def observationForVerdict : ProbeVerdict → Observation
  | .confirmed =>
    { statusOk := true, expected := none, required := false, observed := .missing }
  | .typeMismatch =>
    { statusOk := true, expected := some .int, required := true, observed := .present .string }
  | .missingRequired =>
    { statusOk := true, expected := some .string, required := true, observed := .missing }
  | .undocumentedField =>
    { statusOk := true, expected := none, required := false, observed := .present .string }
  | .unexpectedStatus =>
    { statusOk := false, expected := some .string, required := true, observed := .present .string }

def reconcileCases : List (Observation × ProbeState) :=
  (allObservations.map fun o => (o, fixedState))
  ++ (allVerdicts.flatMap fun v =>
    allStates.map fun s => (observationForVerdict v, s))

def vectors : Vectors := {
  model := "Probe"
  leanFile := "Probe"
  notes := [
    encodingNote,
    "Observation is {\"statusOk\": Bool, \"expected\": PrimType or null, \"required\": Bool, \"observed\": \"missing\" or [\"present\", PrimType]}.",
    "ProbeState is {\"evidence\": Evidence, \"citation\": Nat or null}; ProbeOutcome is {\"verdict\": ProbeVerdict, \"requeue\": Bool, \"evidence\": Evidence, \"citation\": Nat or null}.",
    "applyVerdict input: {\"verdict\": ProbeVerdict, \"state\": ProbeState}; output: ProbeState.",
    "reconcile input: {\"observation\": Observation, \"state\": ProbeState}; output: ProbeOutcome.",
    "verdictOf covers all 256 Observation combinations; reconcile covers all 256 observations against a fixed state plus one observation per verdict x all 7 Evidence values x citation tokens none, 0, 42.",
    "Representative Evidence values: inferred, cited, static, observed 0, observed 1, observed 2, observed 7."
  ]
  fns := [
    { lean := "verdictOf", rust := "verdict_of",
      cases := allObservations.map fun o =>
        case (observationJson o) (toJson (verdictName (verdictOf o))) },
    { lean := "emitsTask", rust := "emits_task",
      cases := allVerdicts.map fun v =>
        case (toJson (verdictName v)) (toJson (emitsTask v)) },
    { lean := "confirm", rust := "confirm",
      cases := evidenceSamples.map fun e =>
        case (evidenceJson e) (evidenceJson (confirm e)) },
    { lean := "applyVerdict", rust := "apply_verdict",
      cases := allVerdicts.flatMap fun v => allStates.map fun s =>
        case (Json.mkObj [
          ("verdict", toJson (verdictName v)),
          ("state", stateJson s)
        ]) (stateJson (applyVerdict v s)) },
    { lean := "reconcile", rust := "reconcile",
      cases := reconcileCases.map fun (o, s) =>
        case (Json.mkObj [
          ("observation", observationJson o),
          ("state", stateJson s)
        ]) (outcomeJson (reconcile o s)) }
  ]
}

end Nasca.Oracle.ProbeVectors
