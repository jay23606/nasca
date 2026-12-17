# Task index

[Board](https://github.com/users/nrynss/projects/4) · [Implementation plan](implementation.md) · [Overview](../README.md)

Dependencies are also recorded as GitHub issue relationships. Tasks without prerequisites can start independently.

## P1 Formal specification and oracle

Specify and prove the trust boundary in pure Lean 4.37.0 and generate the differential oracle.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T1.1 Bootstrap the Lean 4.37.0 project and model map](https://github.com/noemaforge/nasca/issues/26) | None | S | frontier |
| [T1.2 Model Evidence and prove the join-semilattice laws](https://github.com/noemaforge/nasca/issues/27) | T1.1 | M | frontier |
| [T1.3 Prove probe evidence rules in Evidence.lean](https://github.com/noemaforge/nasca/issues/28) | T1.2 | S | frontier |
| [T1.4 Model Citation and prove gate soundness](https://github.com/noemaforge/nasca/issues/29) | T1.1 | M | frontier |
| [T1.5 Prove citation accounting and count invariance](https://github.com/noemaforge/nasca/issues/30) | T1.4 | S | frontier |
| [T1.6 Model Discovery and prove precedence and trust isolation](https://github.com/noemaforge/nasca/issues/31) | T1.1 | M | frontier |
| [T1.7 Model Merge and prove provenance and $ref closure](https://github.com/noemaforge/nasca/issues/32) | T1.2, T1.6 | M | frontier |
| [T1.8 Model Probe and prove verdict handling](https://github.com/noemaforge/nasca/issues/33) | T1.1 | M | frontier |
| [T1.9 Add Audit.lean axiom audit](https://github.com/noemaforge/nasca/issues/34) | T1.3, T1.5, T1.6, T1.7, T1.8 | S | mid |
| [T1.10 Build OracleExport vector generator](https://github.com/noemaforge/nasca/issues/35) | T1.3, T1.5, T1.6, T1.7, T1.8 | M | frontier |
| [T1.11 Add formal drift and oracle check scripts](https://github.com/noemaforge/nasca/issues/36) | T1.9, T1.10 | S | mid |

## P2 Rust core foundation

Mirror the Lean models rule-for-rule in pure Rust and replay the oracle vectors.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T2.1 Bootstrap the nasca crate, modules and CI](https://github.com/noemaforge/nasca/issues/37) | None | S | frontier |
| [T2.2 Mirror Evidence in pure Rust](https://github.com/noemaforge/nasca/issues/38) | T1.2, T2.1 | S | frontier |
| [T2.3 Mirror Citation in pure Rust](https://github.com/noemaforge/nasca/issues/39) | T1.4, T2.1 | S | frontier |
| [T2.4 Mirror Discovery in pure Rust](https://github.com/noemaforge/nasca/issues/40) | T1.6, T2.1 | S | frontier |
| [T2.5 Mirror Merge in pure Rust](https://github.com/noemaforge/nasca/issues/41) | T1.7, T2.1 | S | frontier |
| [T2.6 Mirror Probe in pure Rust](https://github.com/noemaforge/nasca/issues/42) | T1.8, T2.1 | S | frontier |
| [T2.7 Replay formal oracle vectors under cargo test](https://github.com/noemaforge/nasca/issues/43) | T1.10, T2.2, T2.3, T2.4, T2.5, T2.6 | S | frontier |

## P3 State, citation gate and adapters

Persist tasks in SQLite WAL, verify citations deterministically and discover routes/schemas for axum and Home Assistant.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T3.1 Implement SQLite WAL state store schema and leases](https://github.com/noemaforge/nasca/issues/44) | T2.1 | M | frontier |
| [T3.2 Enforce citation repo confinement, range and snippet rules](https://github.com/noemaforge/nasca/issues/45) | T2.3 | M | frontier |
| [T3.3 Add element-aware citation anchor checks](https://github.com/noemaforge/nasca/issues/46) | T3.2 | M | frontier |
| [T3.4 Define DraftFragment contract and task payloads](https://github.com/noemaforge/nasca/issues/47) | T2.1, T3.1 | M | frontier |
| [T3.5 Add FrameworkAdapter trait, registry and fallback route](https://github.com/noemaforge/nasca/issues/48) | T2.4, T2.1 | S | frontier |
| [T3.6 Implement rust-axum route and transport discovery](https://github.com/noemaforge/nasca/issues/49) | T3.5 | M | frontier |
| [T3.7 Implement rust-axum serde schema discovery and status markers](https://github.com/noemaforge/nasca/issues/50) | T3.6 | M | frontier |
| [T3.8 Implement python-ha scoped view discovery](https://github.com/noemaforge/nasca/issues/51) | T3.5 | M | frontier |
| [T3.9 Implement python-ha schema discovery and status markers](https://github.com/noemaforge/nasca/issues/52) | T3.8 | S | mid |
| [T3.10 Surface serde property metadata and anchor rename_all wire names](https://github.com/noemaforge/nasca/issues/82) | T3.7, T4.3 | M | frontier |

> **T3.10 status note:** discovery-level route metadata is already surfaced —
> python-ha's `requires_auth` is carried as a `SecurityHint` and its `name = "..."`
> as `view_name` on `AdapterRoute`, `RouteTaskInput`, and `RouteTaskPayload`.
> Serde property metadata and anchoring `rename_all` wire names are resolved
> (see `docs/evidence-and-citations.mdx`); the citation-backed `SecurityDraft`
> remains a follow-up possibility.

## P4 Assembly, service layer, CLI and MCP

Emit OpenAPI 3.1 with evidence and expose the shared App layer through co-equal CLI and stdio MCP.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T4.1 Emit OpenAPI 3.1.0 YAML and evidence.json sidecar](https://github.com/noemaforge/nasca/issues/53) | T2.5, T3.4 | M | frontier |
| [T4.2 Build shared App service layer for init, discover and next](https://github.com/noemaforge/nasca/issues/54) | T3.1, T3.4, T3.6, T3.8 | M | frontier |
| [T4.3 Add submit and assemble to App](https://github.com/noemaforge/nasca/issues/55) | T4.1, T4.2, T3.3 | M | frontier |
| [T4.4 Build clap CLI for init, discover, next, submit and assemble](https://github.com/noemaforge/nasca/issues/56) | T4.2, T4.3 | M | frontier |
| [T4.5 Add register-route and report CLI operations](https://github.com/noemaforge/nasca/issues/57) | T4.4 | S | mid |
| [T4.6 Build rmcp stdio server with tool wrappers](https://github.com/noemaforge/nasca/issues/58) | T4.3 | M | frontier |
| [T4.7 Add nasca_spec_repo MCP prompt and thin skill wrapper](https://github.com/noemaforge/nasca/issues/59) | T4.6 | S | mid |

## P5 Probing and Vimanam integration

Confirm fields against a running server and shell out to vimanam 2.7.0 for hygiene.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T5.1 Implement probe plan parser and localhost safety lock](https://github.com/noemaforge/nasca/issues/60) | T2.6, T3.1 | S | frontier |
| [T5.2 Run ordered probe steps with variable chaining](https://github.com/noemaforge/nasca/issues/61) | T5.1 | M | frontier |
| [T5.3 Reconcile probe verdicts and requeue mismatches](https://github.com/noemaforge/nasca/issues/62) | T5.2, T3.3, T2.6 | M | frontier |
| [T5.4 Expose probe through App, CLI and MCP](https://github.com/noemaforge/nasca/issues/63) | T5.3, T4.4, T4.6 | S | mid |
| [T5.5 Integrate vimanam 2.7.0 check Contract v2 JSON](https://github.com/noemaforge/nasca/issues/64) | T3.1, T4.3 | M | frontier |
| [T5.6 Wire nasca check through App, CLI and MCP](https://github.com/noemaforge/nasca/issues/65) | T5.5, T4.6 | S | mid |

## P6 Target verification

Run Nasca end to end on Kindread and scoped Home Assistant and publish measured scorecards.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T6.1 Run Kindread discovery and MCP drafting benchmark](https://github.com/noemaforge/nasca/issues/66) | T4.6, T4.7, T3.6, T3.7 | M | frontier |
| [T6.2 Probe Kindread end to end with MockBrain](https://github.com/noemaforge/nasca/issues/67) | T6.1, T5.4 | M | frontier |
| [T6.3 Check Kindread spec with vimanam 2.7.0](https://github.com/noemaforge/nasca/issues/68) | T6.1, T5.6 | S | frontier |
| [T6.4 Produce Kindread two-commit drift demo with vimanam diff](https://github.com/noemaforge/nasca/issues/69) | T6.3 | M | mid |
| [T6.5 Run scoped Home Assistant discovery and drafting](https://github.com/noemaforge/nasca/issues/70) | T3.8, T3.9, T4.6 | M | frontier |
| [T6.6 Probe Home Assistant demo instance and spot-check REST docs](https://github.com/noemaforge/nasca/issues/71) | T6.5, T5.4 | L | frontier |
| [T6.7 Generate Home Assistant skill tree with vimanam](https://github.com/noemaforge/nasca/issues/72) | T6.6, T5.6 | S | mid |
| [T6.8 Write benchmark reports](https://github.com/noemaforge/nasca/issues/73) | T6.1, T6.2, T6.3, T6.4, T6.5, T6.6, T6.7 | S | mid |

## P7 Documentation and site

Write first-class docs alongside the build and publish the Starlight site.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T7.1 Write README quickstart and evidence grades](https://github.com/noemaforge/nasca/issues/74) | T4.4, T4.6 | S | mid |
| [T7.2 Write quickstart, CLI and MCP docs](https://github.com/noemaforge/nasca/issues/75) | T5.6, T4.7 | S | mid |
| [T7.3 Write evidence, adapters, probing and Lean docs](https://github.com/noemaforge/nasca/issues/76) | T5.6, T4.7 | M | mid |
| [T7.4 Build the Astro Starlight site in site/](https://github.com/noemaforge/nasca/issues/77) | T7.2, T7.3 | M | mid |
| [T7.5 Deploy the site at vimanam.dev/nasca](https://github.com/noemaforge/nasca/issues/78) | T7.4 | S | mid |

## P8 Submission

Record the demo, capture Nexus usage and submit the entry.

| Issue | Requires | Size | Tier |
|---|---|---|---|
| [T8.1 Record the demo video with a real run and Nexus feature line](https://github.com/noemaforge/nasca/issues/79) | T6.2, T6.4, T6.7 | M | mid |
| [T8.2 Capture redacted Nexus dashboard screenshot and activity note](https://github.com/noemaforge/nasca/issues/80) | T6.1 | S | mid |
| [T8.3 Finalize HackerSquad submission fields and disclosures](https://github.com/noemaforge/nasca/issues/81) | T7.5, T8.1, T8.2 | S | mid |
