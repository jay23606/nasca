/-
# Oracle vectors for `Discovery.lean`

* `Method.rank`, `DiscoverySource.rank`, `Transport.rank`, and
  `Candidate.rank` on their finite inputs (all source x transport pairs for
  `Candidate.rank`).
* `RouteKey.lt` and `RouteKey.le` on every ordered pair of 21 representative
  keys (all 7 methods x paths 0, 1, 10).
* `pick` on every ordered pair of the 8 same-key source x transport
  candidates.
* `insertSorted` on representative empty, before/after/equal-key and
  transport/source tie-break cases.
* `sourceGrade` and `Candidate.toRoute` on all source x transport pairs.
* `mergeCandidates` and `mergeDiscovered` on the empty set, every singleton,
  all 64 ordered same-key pairs, all 24 permutations of a 4-claim set with
  key collisions, the full 8-claim same-key set in several orders, and a
  56-claim all-method/all-source/all-transport set.
* `lookupRoute` for present and absent keys, and on the empty route list.
-/
import NascaProofs.Discovery
import OracleExport.Gen

namespace Nasca.Oracle.DiscoveryVectors

open Lean Nasca.Discovery Nasca.Oracle

def methodName : Method → String
  | .get => "get"
  | .post => "post"
  | .put => "put"
  | .patch => "patch"
  | .delete => "delete"
  | .head => "head"
  | .options => "options"

def sourceName : DiscoverySource → String
  | .adapterStatic => "adapterStatic"
  | .agentRegistered => "agentRegistered"

def transportName : Transport → String
  | .http => "http"
  | .sse => "sse"
  | .websocket => "websocket"
  | .staticFallback => "staticFallback"

def gateName : GateStatus → String
  | .pending => "pending"
  | .verified => "verified"

def keyJson (k : RouteKey) : Json :=
  Json.mkObj [
    ("method", toJson (methodName k.method)),
    ("path", toJson k.path)
  ]

def candidateJson (c : Candidate) : Json :=
  Json.mkObj [
    ("key", keyJson c.key),
    ("source", toJson (sourceName c.source)),
    ("transport", toJson (transportName c.transport))
  ]

def routeJson (r : DiscoveredRoute) : Json :=
  Json.mkObj [
    ("key", keyJson r.key),
    ("source", toJson (sourceName r.source)),
    ("transport", toJson (transportName r.transport)),
    ("evidence", evidenceJson r.evidence),
    ("gate", toJson (gateName r.gate))
  ]

def allMethods : List Method := [.get, .post, .put, .patch, .delete, .head, .options]
def allSources : List DiscoverySource := [.adapterStatic, .agentRegistered]
def allTransports : List Transport := [.http, .sse, .websocket, .staticFallback]

def mkCand (method : Method) (path : Path) (source : DiscoverySource)
    (transport : Transport) : Candidate :=
  { key := { method := method, path := path }, source := source, transport := transport }

def allKeys : List RouteKey :=
  allMethods.flatMap fun method =>
    [0, 1, 10].map fun path => ({ method := method, path := path } : RouteKey)

def keyPairs : List (RouteKey × RouteKey) :=
  allKeys.flatMap fun a => allKeys.map fun b => (a, b)

def allSameKeyCandidates : List Candidate :=
  allSources.flatMap fun source =>
    allTransports.map fun transport => mkCand .get 1 source transport

def orderedPairsSameKey : List (List Candidate) :=
  allSameKeyCandidates.flatMap fun a =>
    allSameKeyCandidates.map fun b => [a, b]

def multiSet : List Candidate := [
  mkCand .get 1 .agentRegistered .http,
  mkCand .get 1 .adapterStatic .staticFallback,
  mkCand .post 2 .adapterStatic .sse,
  mkCand .delete 9 .agentRegistered .http
]

def permutations {α : Type} : List α → List (List α)
  | [] => [[]]
  | x :: xs =>
    (permutations xs).flatMap fun p =>
      (List.range (p.length + 1)).map fun i =>
        (p.take i ++ [x]) ++ p.drop i

def rotateLeft {α : Type} (n : Nat) (xs : List α) : List α :=
  xs.drop n ++ xs.take n

def allMethodCandidates : List Candidate :=
  allMethods.flatMap fun method =>
    allSources.flatMap fun source =>
      allTransports.map fun transport => mkCand method 0 source transport

def mergeSets : List (List Candidate) :=
  [[]]
    ++ allSameKeyCandidates.map (fun c => [c])
    ++ orderedPairsSameKey
    ++ permutations multiSet
    ++ [allSameKeyCandidates,
        allSameKeyCandidates.reverse,
        rotateLeft 3 allSameKeyCandidates,
        rotateLeft 5 allSameKeyCandidates,
        (allMethods.map fun m => mkCand m 1 .adapterStatic .http).reverse,
        allMethodCandidates]

def mergeJson (cs : List Candidate) : Json :=
  Json.mkObj [
    ("candidates", arr ((mergeCandidates cs).map candidateJson)),
    ("routes", arr ((mergeDiscovered cs).map routeJson))
  ]

def insertCases : List (Candidate × List Candidate) := [
  (mkCand .get 1 .adapterStatic .http, []),
  (mkCand .get 1 .adapterStatic .http, [mkCand .post 1 .adapterStatic .http]),
  (mkCand .post 1 .adapterStatic .http, [mkCand .get 1 .adapterStatic .http]),
  (mkCand .get 1 .adapterStatic .http, [mkCand .get 1 .agentRegistered .http]),
  (mkCand .get 1 .agentRegistered .http, [mkCand .get 1 .adapterStatic .http]),
  (mkCand .get 1 .adapterStatic .sse, [mkCand .get 1 .adapterStatic .http]),
  (mkCand .get 1 .adapterStatic .http, [mkCand .get 1 .adapterStatic .sse]),
  (mkCand .get 2 .adapterStatic .http,
    [mkCand .get 1 .adapterStatic .http, mkCand .post 1 .adapterStatic .http]),
  (mkCand .post 0 .adapterStatic .http,
    [mkCand .get 1 .adapterStatic .http, mkCand .post 1 .adapterStatic .http]),
  (mkCand .get 1 .agentRegistered .http,
    [mkCand .get 1 .agentRegistered .sse, mkCand .post 1 .adapterStatic .http]),
  (mkCand .get 1 .adapterStatic .websocket,
    [mkCand .get 1 .agentRegistered .http, mkCand .get 1 .adapterStatic .sse]),
  (mkCand .delete 3 .agentRegistered .http,
    [mkCand .get 1 .adapterStatic .http, mkCand .post 2 .adapterStatic .sse,
     mkCand .patch 5 .agentRegistered .websocket])
]

def lookupRoutes : List DiscoveredRoute := mergeDiscovered multiSet

def lookupJson (k : RouteKey) (routes : List DiscoveredRoute) : Json :=
  match lookupRoute k routes with
  | none => Json.null
  | some r => routeJson r

def lookupCases : List (RouteKey × List DiscoveredRoute) := [
  ({ method := .get, path := 1 }, lookupRoutes),
  ({ method := .post, path := 2 }, lookupRoutes),
  ({ method := .delete, path := 9 }, lookupRoutes),
  ({ method := .get, path := 2 }, lookupRoutes),
  ({ method := .post, path := 1 }, lookupRoutes),
  ({ method := .get, path := 1 }, [])
]

def vectors : Vectors := {
  model := "Discovery"
  leanFile := "Discovery"
  notes := [
    encodingNote,
    "RouteKey is {\"method\": Method, \"path\": Nat}; Candidate is {\"key\": RouteKey, \"source\": DiscoverySource, \"transport\": Transport}; DiscoveredRoute is {\"key\", \"source\", \"transport\", \"evidence\", \"gate\"}.",
    "RouteKey.lt/le input: {\"a\": RouteKey, \"b\": RouteKey}; output: {\"lt\": Bool, \"le\": Bool}.",
    "pick input: {\"a\": Candidate, \"b\": Candidate}; output: Candidate.",
    "insertSorted input: {\"candidate\": Candidate, \"table\": [Candidate]}; output: [Candidate].",
    "mergeCandidates/mergeDiscovered input: [Candidate]; output: {\"candidates\": [Candidate], \"routes\": [DiscoveredRoute]}.",
    "lookupRoute input: {\"key\": RouteKey, \"routes\": [DiscoveredRoute]}; output: DiscoveredRoute or null.",
    "RouteKey cases use all 7 methods x paths 0, 1, 10; merge cases include all 24 permutations of a 4-claim set, all ordered same-key pairs, the full 8-claim same-key set in several orders, and a 56-claim all-method/all-source/all-transport set."
  ]
  fns := [
    { lean := "Method.rank", rust := "Method::rank",
      cases := allMethods.map fun m =>
        case (toJson (methodName m)) (toJson m.rank) },
    { lean := "DiscoverySource.rank", rust := "DiscoverySource::rank",
      cases := allSources.map fun s =>
        case (toJson (sourceName s)) (toJson s.rank) },
    { lean := "Transport.rank", rust := "Transport::rank",
      cases := allTransports.map fun t =>
        case (toJson (transportName t)) (toJson t.rank) },
    { lean := "Candidate.rank", rust := "Candidate::rank",
      cases := allSameKeyCandidates.map fun c =>
        case (candidateJson c) (toJson c.rank) },
    { lean := "RouteKey.lt, RouteKey.le", rust := "RouteKey::lt, RouteKey::le",
      cases := keyPairs.map fun (a, b) =>
        case (Json.mkObj [("a", keyJson a), ("b", keyJson b)])
          (Json.mkObj [("lt", toJson (RouteKey.lt a b)), ("le", toJson (RouteKey.le a b))]) },
    { lean := "pick", rust := "pick",
      cases := allSameKeyCandidates.flatMap fun a => allSameKeyCandidates.map fun b =>
        case (Json.mkObj [("a", candidateJson a), ("b", candidateJson b)])
          (candidateJson (pick a b)) },
    { lean := "insertSorted", rust := "insert_sorted",
      cases := insertCases.map fun (c, table) =>
        case (Json.mkObj [("candidate", candidateJson c), ("table", arr (table.map candidateJson))])
          (arr ((insertSorted c table).map candidateJson)) },
    { lean := "sourceGrade", rust := "source_grade",
      cases := allSources.map fun s =>
        case (toJson (sourceName s)) (evidenceJson (sourceGrade s)) },
    { lean := "Candidate.toRoute", rust := "Candidate::to_route",
      cases := allSameKeyCandidates.map fun c =>
        case (candidateJson c) (routeJson c.toRoute) },
    { lean := "mergeCandidates, mergeDiscovered", rust := "merge_candidates, merge_discovered",
      cases := mergeSets.map fun cs =>
        case (arr (cs.map candidateJson)) (mergeJson cs) },
    { lean := "lookupRoute", rust := "lookup_route",
      cases := lookupCases.map fun (k, routes) =>
        case (Json.mkObj [("key", keyJson k), ("routes", arr (routes.map routeJson))])
          (lookupJson k routes) }
  ]
}

end Nasca.Oracle.DiscoveryVectors
