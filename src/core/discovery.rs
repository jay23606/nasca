//! Route discovery identity and merge rules mirroring
//! `formal/NascaProofs/Discovery.lean`.
//!
//! See `docs/implementation.md`, sections 3 and 4.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Discovery.json` and compare
//! exact values.
//!
//! A canonical route key is a method and a canonical path identity. Raw path
//! strings and their normalisation are Rust's job outside this module; Lean
//! treats the canonical path as an opaque `Nat` identity and Rust mirrors that
//! with [`Path`] = `u64`. Discovery carries no evidence supplied by an adapter
//! itself: [`merge_discovered`] derives evidence from the discovery source
//! alone (`AdapterStatic` -> `Static`, `AgentRegistered` -> `Cited`) and always
//! emits [`GateStatus::Pending`].

use crate::core::evidence::Evidence;

/// HTTP method of a canonical route.
///
/// Mirrors `Method` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `HEAD`.
    Head,
    /// `OPTIONS`.
    Options,
}

/// Canonical path identity. Raw path strings and their normalisation are
/// Rust's job; this module keeps only the canonical identity.
///
/// Mirrors `Path := Nat` in `formal/NascaProofs/Discovery.lean`.
pub type Path = u64;

/// Canonical `(Method, Path)` route identity.
///
/// Mirrors `RouteKey` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RouteKey {
    /// HTTP method of the route.
    pub method: Method,
    /// Canonical path identity.
    pub path: Path,
}

/// Where a discovered route came from.
///
/// Mirrors `DiscoverySource` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoverySource {
    /// Discovered deterministically by a framework adapter.
    AdapterStatic,
    /// Registered by the citation-gated `register-route` fallback.
    AgentRegistered,
}

/// How the route is served.
///
/// Mirrors `Transport` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Ordinary request/response HTTP.
    Http,
    /// Server-sent events.
    Sse,
    /// WebSocket upgrade.
    Websocket,
    /// SPA/asset static fallback.
    StaticFallback,
}

/// Citation-gate status of a discovered route. Discovery only ever emits
/// `Pending`; only the citation gate may mark a route `Verified`.
///
/// Mirrors `GateStatus` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateStatus {
    /// Not yet verified by the citation gate.
    Pending,
    /// Verified by the citation gate.
    Verified,
}

/// A route claim from an adapter or from `register-route`.
///
/// Mirrors `Candidate` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Candidate {
    /// Canonical route identity.
    pub key: RouteKey,
    /// Where the claim came from.
    pub source: DiscoverySource,
    /// How the route is served.
    pub transport: Transport,
}

/// A route after discovery merge.
///
/// Mirrors `DiscoveredRoute` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiscoveredRoute {
    /// Canonical route identity.
    pub key: RouteKey,
    /// Where the merged claim came from.
    pub source: DiscoverySource,
    /// How the route is served.
    pub transport: Transport,
    /// Evidence grade derived from the source alone.
    pub evidence: Evidence,
    /// Citation-gate status; discovery always leaves it `Pending`.
    pub gate: GateStatus,
}

impl Method {
    /// Declaration order used only as a deterministic tie-break.
    ///
    /// Mirrors `Method.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::Get => 0,
            Self::Post => 1,
            Self::Put => 2,
            Self::Patch => 3,
            Self::Delete => 4,
            Self::Head => 5,
            Self::Options => 6,
        }
    }
}

impl RouteKey {
    /// Canonical key order: method rank first, then path identity.
    ///
    /// Mirrors `RouteKey.lt` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn lt(self, other: Self) -> bool {
        let a = self.method.rank();
        let b = other.method.rank();
        a < b || (a == b && self.path < other.path)
    }

    /// Non-strict canonical key order.
    ///
    /// Mirrors `RouteKey.le` in `formal/NascaProofs/Discovery.lean`.
    /// Comparing method ranks is equivalent to comparing methods because
    /// `Method::rank` is injective.
    #[must_use]
    pub const fn le(self, other: Self) -> bool {
        self.lt(other) || (self.method.rank() == other.method.rank() && self.path == other.path)
    }
}

impl DiscoverySource {
    /// Source precedence rank: smaller wins (`AdapterStatic` beats
    /// `AgentRegistered`).
    ///
    /// Mirrors `DiscoverySource.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::AdapterStatic => 0,
            Self::AgentRegistered => 1,
        }
    }
}

impl Transport {
    /// Transport tie-break rank; only breaks ties between same-key,
    /// same-source claims so merge is deterministic across adapters.
    ///
    /// Mirrors `Transport.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::Http => 0,
            Self::Sse => 1,
            Self::Websocket => 2,
            Self::StaticFallback => 3,
        }
    }
}

impl Candidate {
    /// Candidate preference rank within one canonical key.
    ///
    /// Mirrors `Candidate.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        self.source.rank() * 4 + self.transport.rank()
    }

    /// Convert a merged candidate into a discovered route. Discovery never
    /// marks a route gate-verified and never produces `Observed` evidence.
    ///
    /// Mirrors `Candidate.toRoute` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn to_route(self) -> DiscoveredRoute {
        DiscoveredRoute {
            key: self.key,
            source: self.source,
            transport: self.transport,
            evidence: source_grade(self.source),
            gate: GateStatus::Pending,
        }
    }
}

/// Choose the preferred candidate (lower rank wins; equal rank means the
/// candidates are identical when their keys match).
///
/// Mirrors `pick` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub const fn pick(a: Candidate, b: Candidate) -> Candidate {
    if a.rank() <= b.rank() { a } else { b }
}

/// Insert a candidate into a table sorted by canonical key, replacing the
/// existing entry for the same key with the preferred candidate.
///
/// Mirrors `insertSorted` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn insert_sorted(c: Candidate, table: &[Candidate]) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(table.len() + 1);
    for (index, x) in table.iter().enumerate() {
        if c.key == x.key {
            out.push(pick(c, *x));
            out.extend_from_slice(&table[index + 1..]);
            return out;
        }
        if c.key.le(x.key) {
            out.push(c);
            out.extend_from_slice(&table[index..]);
            return out;
        }
        out.push(*x);
    }
    out.push(c);
    out
}

/// The evidence grade discovery attaches to a route source.
///
/// Mirrors `sourceGrade` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub const fn source_grade(source: DiscoverySource) -> Evidence {
    match source {
        DiscoverySource::AdapterStatic => Evidence::Static,
        DiscoverySource::AgentRegistered => Evidence::Cited,
    }
}

/// Canonical candidate merge: fold insertion over the claims.
///
/// Mirrors `mergeCandidates` in `formal/NascaProofs/Discovery.lean`, which
/// folds `insertSorted` from the right over the claim list.
#[must_use]
pub fn merge_candidates(claims: &[Candidate]) -> Vec<Candidate> {
    let mut table = Vec::new();
    for claim in claims.iter().rev() {
        table = insert_sorted(*claim, &table);
    }
    table
}

/// Merge discovered route claims into one canonical route per
/// `(Method, Path)`.
///
/// Mirrors `mergeDiscovered` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn merge_discovered(claims: &[Candidate]) -> Vec<DiscoveredRoute> {
    merge_candidates(claims)
        .into_iter()
        .map(Candidate::to_route)
        .collect()
}

/// Look up the merged route for a canonical key.
///
/// Mirrors `lookupRoute` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn lookup_route(key: RouteKey, routes: &[DiscoveredRoute]) -> Option<DiscoveredRoute> {
    routes.iter().copied().find(|route| route.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_METHODS: [Method; 7] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
    ];

    const ALL_SOURCES: [DiscoverySource; 2] = [
        DiscoverySource::AdapterStatic,
        DiscoverySource::AgentRegistered,
    ];

    const ALL_TRANSPORTS: [Transport; 4] = [
        Transport::Http,
        Transport::Sse,
        Transport::Websocket,
        Transport::StaticFallback,
    ];

    fn key(method: Method, path: Path) -> RouteKey {
        RouteKey { method, path }
    }

    fn candidate(
        method: Method,
        path: Path,
        source: DiscoverySource,
        transport: Transport,
    ) -> Candidate {
        Candidate {
            key: key(method, path),
            source,
            transport,
        }
    }

    fn permutations<T: Copy>(items: &[T]) -> Vec<Vec<T>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut result = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let mut rest = items.to_vec();
            rest.remove(i);
            for mut perm in permutations(&rest) {
                perm.insert(0, *item);
                result.push(perm);
            }
        }
        result
    }

    #[test]
    fn method_rank_matches_lean_table() {
        for (expected, method) in ALL_METHODS.iter().enumerate() {
            assert_eq!(method.rank(), expected as u32, "method = {method:?}");
        }
    }

    #[test]
    fn source_rank_matches_lean_table() {
        assert_eq!(DiscoverySource::AdapterStatic.rank(), 0);
        assert_eq!(DiscoverySource::AgentRegistered.rank(), 1);
    }

    #[test]
    fn transport_rank_matches_lean_table() {
        for (expected, transport) in ALL_TRANSPORTS.iter().enumerate() {
            assert_eq!(
                transport.rank(),
                expected as u32,
                "transport = {transport:?}"
            );
        }
    }

    #[test]
    fn candidate_rank_is_source_times_four_plus_transport() {
        for source in ALL_SOURCES {
            for transport in ALL_TRANSPORTS {
                let c = candidate(Method::Get, 0, source, transport);
                assert_eq!(
                    c.rank(),
                    source.rank() * 4 + transport.rank(),
                    "source = {source:?}, transport = {transport:?}"
                );
            }
        }
    }

    #[test]
    fn route_key_order_is_method_rank_then_numeric_path() {
        // Method rank dominates any path difference.
        for a in ALL_METHODS {
            for b in ALL_METHODS {
                let ka = key(a, 100);
                let kb = key(b, 0);
                assert_eq!(ka.lt(kb), a.rank() < b.rank(), "{a:?}, {b:?}");
                assert_eq!(ka.le(kb), a.rank() < b.rank(), "{a:?}, {b:?}");
            }
        }

        // Same method compares numeric path identity.
        let early = key(Method::Post, 2);
        let late = key(Method::Post, 10);
        assert!(early.lt(late));
        assert!(!late.lt(early));
        assert!(early.le(late));
        assert!(early.le(early));
        assert!(!late.le(early));

        // Distinct keys with the same path but different methods compare by rank.
        let get = key(Method::Get, 7);
        let post = key(Method::Post, 7);
        assert!(get.lt(post));
        assert!(!post.lt(get));
        assert!(get.le(post));
    }

    #[test]
    fn route_key_lt_is_irreflexive_asymmetric_and_transitive() {
        let mut keys = Vec::new();
        for method in ALL_METHODS {
            for path in [0, 1, 2, 10] {
                keys.push(key(method, path));
            }
        }
        for a in &keys {
            assert!(!a.lt(*a), "irreflexive failed for {a:?}");
            for b in &keys {
                if a.lt(*b) {
                    assert!(!b.lt(*a), "asymmetric failed for {a:?}, {b:?}");
                }
                for c in &keys {
                    if a.lt(*b) && b.lt(*c) {
                        assert!(a.lt(*c), "transitive failed for {a:?}, {b:?}, {c:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn source_grade_maps_only_to_static_or_cited() {
        assert_eq!(
            source_grade(DiscoverySource::AdapterStatic),
            Evidence::Static
        );
        assert_eq!(
            source_grade(DiscoverySource::AgentRegistered),
            Evidence::Cited
        );
        for source in ALL_SOURCES {
            let grade = source_grade(source);
            assert!(matches!(grade, Evidence::Static | Evidence::Cited));
        }
    }

    #[test]
    fn pick_prefers_lower_rank_and_is_commutative_associative_for_same_key() {
        let same_key = [
            candidate(
                Method::Get,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                1,
                DiscoverySource::AdapterStatic,
                Transport::StaticFallback,
            ),
            candidate(
                Method::Get,
                1,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                1,
                DiscoverySource::AgentRegistered,
                Transport::StaticFallback,
            ),
        ];

        for a in same_key {
            for b in same_key {
                assert_eq!(pick(a, b), pick(b, a), "{a:?}, {b:?}");
                assert_eq!(pick(a, b).rank(), a.rank().min(b.rank()));
            }
        }
        for a in same_key {
            for b in same_key {
                for c in same_key {
                    assert_eq!(
                        pick(pick(a, b), c),
                        pick(a, pick(b, c)),
                        "{a:?}, {b:?}, {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn insert_sorted_on_empty_and_single() {
        let c = candidate(
            Method::Get,
            3,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        );
        assert_eq!(insert_sorted(c, &[]), vec![c]);
        assert_eq!(merge_candidates(&[]), Vec::<Candidate>::new());
        assert_eq!(merge_discovered(&[]), Vec::<DiscoveredRoute>::new());
        assert_eq!(lookup_route(c.key, &[]), None);
    }

    #[test]
    fn insert_sorted_places_before_equal_and_after_greater() {
        let get = candidate(
            Method::Get,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        );
        let post = candidate(
            Method::Post,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        );
        assert_eq!(insert_sorted(get, &[post]), vec![get, post]);
        assert_eq!(insert_sorted(post, &[get]), vec![get, post]);
    }

    #[test]
    fn insert_sorted_replaces_same_key_with_preferred_candidate() {
        let existing = candidate(
            Method::Get,
            1,
            DiscoverySource::AgentRegistered,
            Transport::Http,
        );
        let better = candidate(
            Method::Get,
            1,
            DiscoverySource::AdapterStatic,
            Transport::StaticFallback,
        );
        let tail = candidate(
            Method::Post,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        );

        let table = vec![existing, tail];
        assert_eq!(insert_sorted(better, &table), vec![better, tail]);
        assert_eq!(insert_sorted(existing, &[better, tail]), vec![better, tail]);
    }

    #[test]
    fn adapter_static_precedence_beats_agent_registered_in_every_transport_pair() {
        for static_transport in ALL_TRANSPORTS {
            for agent_transport in ALL_TRANSPORTS {
                let static_claim = candidate(
                    Method::Get,
                    42,
                    DiscoverySource::AdapterStatic,
                    static_transport,
                );
                let agent_claim = candidate(
                    Method::Get,
                    42,
                    DiscoverySource::AgentRegistered,
                    agent_transport,
                );

                for claims in [
                    vec![agent_claim, static_claim],
                    vec![static_claim, agent_claim],
                ] {
                    let merged = merge_discovered(&claims);
                    assert_eq!(merged.len(), 1, "claims = {claims:?}");
                    let route = merged[0];
                    assert_eq!(route.key, static_claim.key);
                    assert_eq!(route.source, DiscoverySource::AdapterStatic);
                    assert_eq!(route.transport, static_transport);
                    assert_eq!(route.evidence, Evidence::Static);
                }
            }
        }
    }

    #[test]
    fn same_key_same_source_uses_transport_tie_break() {
        for source in ALL_SOURCES {
            for preferred in ALL_TRANSPORTS {
                for other in ALL_TRANSPORTS {
                    let a = candidate(Method::Post, 5, source, preferred);
                    let b = candidate(Method::Post, 5, source, other);
                    let expected = if preferred.rank() <= other.rank() {
                        preferred
                    } else {
                        other
                    };
                    for claims in [vec![a, b], vec![b, a]] {
                        let merged = merge_candidates(&claims);
                        assert_eq!(merged.len(), 1, "claims = {claims:?}");
                        assert_eq!(merged[0].transport, expected, "claims = {claims:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn merge_no_double_count_and_keys_complete() {
        let claims = vec![
            candidate(
                Method::Post,
                20,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                20,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                20,
                DiscoverySource::AdapterStatic,
                Transport::Sse,
            ),
            candidate(
                Method::Get,
                20,
                DiscoverySource::AgentRegistered,
                Transport::Websocket,
            ),
            candidate(
                Method::Delete,
                3,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
        ];

        let routes = merge_discovered(&claims);
        assert_eq!(routes.len(), 3);

        let mut output_keys: Vec<RouteKey> = routes.iter().map(|r| r.key).collect();
        let mut input_keys: Vec<RouteKey> = claims.iter().map(|c| c.key).collect();
        input_keys.sort_by(|a, b| {
            if a.lt(*b) {
                std::cmp::Ordering::Less
            } else if b.lt(*a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        input_keys.dedup();
        output_keys.sort_by(|a, b| {
            if a.lt(*b) {
                std::cmp::Ordering::Less
            } else if b.lt(*a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        assert_eq!(output_keys, input_keys);

        // Output is canonically sorted and has no duplicate keys.
        for pair in routes.windows(2) {
            assert!(pair[0].key.lt(pair[1].key), "not sorted: {pair:?}");
        }
        for (i, a) in routes.iter().enumerate() {
            for b in &routes[i + 1..] {
                assert_ne!(a.key, b.key, "duplicate key: {a:?}, {b:?}");
            }
        }
    }

    #[test]
    fn merge_output_is_sorted_by_method_then_path() {
        let claims = vec![
            candidate(
                Method::Delete,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                10,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                2,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                0,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Options,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Head,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Put,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Patch,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
        ];

        let routes = merge_discovered(&claims);
        let keys: Vec<RouteKey> = routes.iter().map(|r| r.key).collect();
        assert_eq!(
            keys,
            vec![
                key(Method::Get, 2),
                key(Method::Get, 10),
                key(Method::Post, 0),
                key(Method::Put, 1),
                key(Method::Patch, 1),
                key(Method::Delete, 1),
                key(Method::Head, 1),
                key(Method::Options, 1),
            ]
        );
    }

    #[test]
    fn merge_order_independent_under_all_permutations() {
        let claims = vec![
            candidate(
                Method::Get,
                1,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                1,
                DiscoverySource::AdapterStatic,
                Transport::StaticFallback,
            ),
            candidate(
                Method::Post,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Sse,
            ),
            candidate(
                Method::Post,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Websocket,
            ),
            candidate(
                Method::Delete,
                9,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
        ];
        let expected = merge_discovered(&claims);
        let expected_candidates = merge_candidates(&claims);

        for perm in permutations(&claims) {
            assert_eq!(
                merge_candidates(&perm),
                expected_candidates,
                "perm = {perm:?}"
            );
            assert_eq!(merge_discovered(&perm), expected, "perm = {perm:?}");
        }
    }

    #[test]
    fn merge_order_independent_append() {
        let xs = [
            candidate(
                Method::Get,
                1,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                4,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                4,
                DiscoverySource::AgentRegistered,
                Transport::Sse,
            ),
        ];
        let ys = [
            candidate(
                Method::Get,
                1,
                DiscoverySource::AdapterStatic,
                Transport::StaticFallback,
            ),
            candidate(
                Method::Delete,
                2,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                4,
                DiscoverySource::AdapterStatic,
                Transport::Websocket,
            ),
        ];

        let left: Vec<Candidate> = xs.iter().chain(ys.iter()).copied().collect();
        let right: Vec<Candidate> = ys.iter().chain(xs.iter()).copied().collect();
        assert_eq!(merge_discovered(&left), merge_discovered(&right));
    }

    #[test]
    fn merge_order_independent_for_all_source_transport_combinations() {
        // Every source/transport pair for one key, shuffled into a handful of
        // orders, must collapse to one deterministic route.
        let claims: Vec<Candidate> = ALL_SOURCES
            .into_iter()
            .flat_map(|source| {
                ALL_TRANSPORTS
                    .into_iter()
                    .map(move |transport| candidate(Method::Patch, 11, source, transport))
            })
            .collect();
        let expected = merge_discovered(&claims);
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0].source, DiscoverySource::AdapterStatic);
        assert_eq!(expected[0].transport, Transport::Http);
        assert_eq!(expected[0].evidence, Evidence::Static);

        let reversed: Vec<Candidate> = claims.iter().rev().copied().collect();
        assert_eq!(merge_discovered(&reversed), expected);

        let mut rotated = claims.clone();
        rotated.rotate_left(3);
        assert_eq!(merge_discovered(&rotated), expected);
    }

    #[test]
    fn trust_isolation_gate_always_pending_and_evidence_never_observed() {
        let claims: Vec<Candidate> = ALL_METHODS
            .into_iter()
            .enumerate()
            .flat_map(|(i, method)| {
                ALL_SOURCES.into_iter().flat_map(move |source| {
                    ALL_TRANSPORTS
                        .into_iter()
                        .map(move |transport| candidate(method, i as Path, source, transport))
                })
            })
            .collect();

        let routes = merge_discovered(&claims);
        assert!(!routes.is_empty());
        for route in &routes {
            assert_eq!(route.gate, GateStatus::Pending, "route = {route:?}");
            assert!(
                matches!(route.evidence, Evidence::Static | Evidence::Cited),
                "route = {route:?}"
            );
            assert_ne!(route.evidence, Evidence::Inferred);
            for n in 0..=5u32 {
                assert_ne!(route.evidence, Evidence::Observed(n), "route = {route:?}");
            }
            assert_eq!(route.evidence, source_grade(route.source));
        }
    }

    #[test]
    fn agent_registered_only_when_no_static_claim() {
        let claims = vec![
            candidate(
                Method::Get,
                1,
                DiscoverySource::AgentRegistered,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                2,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Get,
                2,
                DiscoverySource::AgentRegistered,
                Transport::Sse,
            ),
        ];
        let routes = merge_discovered(&claims);
        let agent = lookup_route(key(Method::Get, 1), &routes).expect("agent route");
        assert_eq!(agent.source, DiscoverySource::AgentRegistered);
        assert_eq!(agent.evidence, Evidence::Cited);
        let static_route = lookup_route(key(Method::Get, 2), &routes).expect("static route");
        assert_eq!(static_route.source, DiscoverySource::AdapterStatic);
        assert_eq!(static_route.evidence, Evidence::Static);
    }

    #[test]
    fn lookup_route_finds_present_and_misses_absent() {
        let claims = vec![
            candidate(
                Method::Get,
                1,
                DiscoverySource::AdapterStatic,
                Transport::Http,
            ),
            candidate(
                Method::Post,
                2,
                DiscoverySource::AgentRegistered,
                Transport::Sse,
            ),
        ];
        let routes = merge_discovered(&claims);

        let get = lookup_route(key(Method::Get, 1), &routes).expect("get route");
        assert_eq!(get.key, key(Method::Get, 1));
        assert_eq!(get.transport, Transport::Http);

        let post = lookup_route(key(Method::Post, 2), &routes).expect("post route");
        assert_eq!(post.key, key(Method::Post, 2));
        assert_eq!(post.transport, Transport::Sse);
        assert_eq!(post.gate, GateStatus::Pending);

        assert_eq!(lookup_route(key(Method::Get, 2), &routes), None);
        assert_eq!(lookup_route(key(Method::Post, 1), &routes), None);
    }
}
