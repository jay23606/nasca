# Nasca

**Nasca draws the lines on the ground; Vimanam flies over them.**

Point Nasca at a codebase with no API spec and get an **OpenAPI 3.1.0**
document plus an `evidence.json` sidecar where every operation, parameter,
schema, field, status code, header, and security requirement cites the
`file:line` it came from. Most codebases have real HTTP APIs but no
machine-readable contract; hand-written specs drift from the source, and
model-generated OpenAPI cannot be trusted without provenance. Nasca keeps
`nasca` free of model calls: your coding agent drafts typed `DraftFragment`
JSON over MCP or CLI, while a deterministic Rust core verifies every
citation, drops anything that fails, and emits the OpenAPI document itself.

- **Zero LLM calls in the binary.** No model client, no API key.
- **Deterministic citation gate.** Agents never write raw OpenAPI YAML;
  `nasca` checks repo-relative `file:line` spans and verbatim snippets, and
  accounts for every element (`proposed = kept + dropped`).
- **Evidence sidecar.** `openapi.yaml` stays clean; `evidence.json` maps
  canonical JSON Pointers to `static`, `cited`, `observed:N`, or `inferred`
  grades.
- **Vimanam integration, not a hard dependency.** Optional structural hygiene
  via a configurable `vimanam` binary; Nasca works standalone without it.
- **Formal trust boundary.** Lean 4 proofs in [`formal/`](formal/README.md)
  mirror the pure Rust core, checked by a differential oracle under `cargo test`.

## Quickstart

Build from a fresh clone (Rust 1.96+, binary `nasca` version `0.1.0`):

```bash
git clone https://github.com/noemaforge/nasca
cd nasca
cargo build --release
export PATH="$PWD/target/release:$PATH"
nasca --version                 # nasca 0.1.0
```

From the root of the repository you want to spec:

```bash
nasca init                      # creates .nasca/state.db and pins repo root + git SHA
nasca discover                  # scans with built-in adapters, enqueues schema/route tasks
nasca next --kind schema --batch 1   # prints a claim_id and self-contained source_spans
```

Read the claimed task's `source_spans` and have your agent draft a typed
`DraftFragment` (`schema` or `route`, never raw OpenAPI YAML). For the axum
fixture in `tests/cli.rs` (`src/server.rs`, `RunSummary`), a minimal schema
fragment looks like this — in a real repo take the exact file, lines, and
snippet from the claimed task:

```json
{
  "kind": "schema",
  "task_id": "schema:RunSummary",
  "name": "RunSummary",
  "source_kind": "deterministic_static",
  "citation": {"file": "src/server.rs", "start_line": 5, "end_line": 5, "snippet": "pub struct RunSummary {"},
  "description": "Summary metadata for a run.",
  "properties": {
    "id": {
      "schema_type": "string",
      "required": true,
      "citation": {"file": "src/server.rs", "start_line": 6, "end_line": 6, "snippet": "    pub id: String,"}
    },
    "seed": {
      "schema_type": "integer",
      "required": true,
      "citation": {"file": "src/server.rs", "start_line": 7, "end_line": 7, "snippet": "    pub seed: u64,"}
    }
  }
}
```

Submit it with the printed `claim_id`, then assemble and report:

```bash
nasca submit - --claim-id "$CLAIM_ID" < fragment.json
nasca assemble                  # writes openapi.yaml + evidence.json
nasca report                    # coverage, drop rate, evidence mix, hygiene, probes
```

If `submit` reports drops, the task stays claimed under the same `claim_id`:
fix the dropped citations against the real source and resubmit with the same
`--claim-id`; no new `next` is needed. A clean submission marks the task `done`.

Optional verification one-liners:

```bash
nasca check                     # runs vimanam surface dynamically; degrades cleanly if unavailable
nasca check --vimanam /path/to/vimanam
NASCA_VIMANAM_BIN=/path/to/vimanam nasca check
nasca probe --config nasca.probe.toml   # localhost-only unless --allow-remote --confirm-remote
```

`nasca check` never hardcodes a binary path or version. Binary selection is
explicit `--vimanam PATH` (or the MCP `vimanam` argument), then
`NASCA_VIMANAM_BIN`, then `vimanam` on `PATH`. Capability is probed at runtime
(`--version` is reported only; a functional `surface` subcommand is required).
A vimanam build providing `surface` — current release line 2.7.x from `main` —
is enough. If no compatible binary is found, `check` exits successfully with a
degraded warning and zero requeues.

## MCP for Nexus agents

Serve the same operations over newline-delimited JSON-RPC 2.0 on stdio
(stdout carries protocol frames only):

```json
{
  "mcpServers": {
    "nasca": {
      "command": "nasca",
      "args": ["mcp", "--repo", "."]
    }
  }
}
```

This generic shape maps into `nexus claude`, `nexus codex`, and
`nexus opencode`. Tools: `nasca_init`, `nasca_discover`, `nasca_next`,
`nasca_register_route`, `nasca_submit`, `nasca_assemble`, `nasca_check`,
`nasca_probe`, `nasca_report`. Built-in prompt: `nasca_spec_repo` (optional
arguments `include` globs and `max_tasks`). The thin skill wrapper lives at
[`skills/nasca/SKILL.md`](skills/nasca/SKILL.md).

## Evidence grades

| Grade | Meaning | Concrete example |
|---|---|---|
| `static` | Adapter-derived schema from `source_kind: deterministic_static` | `#[derive(Serialize)] pub struct RunSummary` in `src/server.rs:5` |
| `cited` | Verified citation-bearing element drafted by an agent | `GET /api/runs` operation citing the `.route(...)` line; its `200` response citing the handler's `Json(summary)` line |
| `observed:N` | Upgraded by `N` confirming live probes; never fabricated by drafting | `RunSummary.properties.id` probed twice through `$ref` becomes `observed:2` and keeps its `src/server.rs:6` citation |
| `inferred` | Free-text summary/description kept only under a verified parent; never structural | Operation summary `List simulation runs.`; schema description |

A small `evidence.json` excerpt (pretty-printed multiline in the real output,
compressed here; `observed:2` is what the property becomes after two
confirming probes):

```json
{
  "openapi": "3.1.0",
  "elements": {
    "/components/schemas/RunSummary": {"evidence": "static", "citation": {"file": "src/server.rs", "start_line": 5, "end_line": 5}},
    "/paths/GET ~1api~1runs": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 12, "end_line": 12}},
    "/components/schemas/RunSummary/properties/id": {"evidence": "observed:2", "citation": {"file": "src/server.rs", "start_line": 6, "end_line": 6}},
    "/components/schemas/RunSummary/description": {"evidence": "inferred"}
  }
}
```

## Live scorecards

Measured end-to-end runs on real repositories; every number comes from the
linked reports.

### Kindread (`ai-ville`)

| Metric | Result |
|---|---|
| Routes | 25 covered / 28 route tasks (25 done, 0 pending, 0 claimed, 3 excluded); 25 operations across 24 paths |
| Schemas | 156 discovered / 156 drafted and done; 14 component schemas referenced by route `$ref`s |
| Citation-gate drops | proposed 1,976; kept 1,970; dropped 6 (0.30%, 30 basis points); all `anchorMismatch` |
| Evidence mix | T6.1 baseline: 1,693 `static`, 251 `cited`, 26 `inferred`, 0 `observed`; after T6.2 probing: 1,467 `static`, 220 `cited`, 26 `inferred`, 257 `observed` |
| Probing | 7 of 25 operations probed live across 2 probe runs; 257 of 1,970 report elements at `observed:1` |
| Hygiene | 145 findings (`unused-component-schema` 142, `missing-response-schema` 3); `requeues_enqueued: 145` |

Full report: [`docs/benchmarks/kindread.mdx`](docs/benchmarks/kindread.mdx)

### Home Assistant (scoped core REST)

| Metric | Result |
|---|---|
| Routes | 12/12 discovered routes covered (12 done, 0 pending, 0 claimed; 10 excluded, 22 route tasks total); all `http` |
| Schemas | 18 discovered / 18 drafted and done; 1 referenced by a route (`CalendarEvent`); 92 static schema elements |
| Citation-gate drops | proposed 185; kept 178; dropped 7 (3.78%, 378 basis points); all `param`/`anchorMismatch` |
| Evidence mix | T6.5 baseline: 92 `static`, 73 `cited`, 13 `inferred`, 0 `observed`; after T6.6 probing: 92 `static`, 69 `cited`, 13 `inferred`, 4 `observed` |
| Probing | 8 of 12 drafted routes probed live across 10 plan steps (9 reconciled, 1 bootstrap step skipped); 4 of 178 elements at `observed:1`; 8 probe requeues |
| Hygiene | 24 findings (`missing-response-schema` 7, `unused-component-schema` 17), `requeues_enqueued: 24`; 27 pending requeues after probe + check |

Full report: [`docs/benchmarks/home-assistant.mdx`](docs/benchmarks/home-assistant.mdx)

## How it works (6-step pipeline)

1. **Init** — `nasca init` creates `.nasca/state.db` (SQLite WAL) and pins
   repo root, git SHA, and detected adapters.
2. **Discover** — adapters (`rust-axum`, `python-ha`) enqueue shared schema
   tasks, route tasks, and exclusions; `--include` globs scope large repos.
3. **Next** — claims a batch with a lease, `source_spans`, and the verified
   `$ref` schema index; schemas are claimed before routes.
4. **Draft + submit** — agents draft typed `DraftFragment` JSON; the citation
   gate verifies repo confinement, range and 16-line span cap (`end_line - start_line <= 15`), verbatim snippet,
   comment stripping, and element anchors, logging drops and keeping failed
   tasks claimed for retry.
5. **Assemble** — the sole emitter writes OpenAPI 3.1.0 `openapi.yaml` and
   `evidence.json` (optional `--inline-evidence` adds `x-evidence`).
6. **Verify** — `nasca report` summarizes coverage and evidence;
   `nasca probe` upgrades confirmed fields to `observed:N` and requeues
   mismatches; `nasca check` runs `vimanam surface` hygiene and requeues
   findings.

| Deterministic (Rust core, zero LLM calls) | Agent/model (via MCP or CLI) |
|---|---|
| Adapter scanning, route/schema discovery, task queue and leases | Reads `source_spans` and drafts `DraftFragment` schema/route JSON, summaries, and descriptions |
| Citation verification and `proposed = kept + dropped` accounting | Chooses `$ref`s, inline properties, parameters, status codes, and security from source |
| OpenAPI 3.1.0 + `evidence.json` emission, pointer identity, `$ref` closure | Registers missed or dynamic routes via citation-gated `register-route` |
| Probe execution, localhost lock, verdict reconciliation, evidence upgrades | Fixes dropped citations under the same claim and responds to probe/hygiene requeues |
| Vimanam capability probe and `surface` hygiene findings/requeues | Authors probe plans and reviews the final report |

## Honest limits

- **Early development.** Built-in discovery covers Rust `axum` and Python Home
  Assistant views; other frameworks need the citation-gated `register-route`
  fallback and agent drafting.
- **The binary never drafts text itself.** You need an MCP-capable agent (or
  hand-written fragments) to fill tasks; Nasca verifies and emits.
- **Discovery is heuristic.** Some registrations are excluded (for example
  `.route_service`), scoped globs can miss helper-based or constant-URL views,
  and whole-repo scans can pick up test-fixture routes.
- **Probing is explicit.** Only steps in `nasca.probe.toml` run, localhost is
  locked unless both `--allow-remote` and `--confirm-remote` are passed, and
  only successfully confirmed elements upgrade to `observed`.
- **Hygiene needs a compatible Vimanam.** Without a binary providing
  `surface`, `nasca check` reports a degraded warning rather than findings.

## Relation to Vimanam

Vimanam is an external, configurable binary, not a Rust crate dependency.
Nasca remains useful standalone; when present, Vimanam provides structural
hygiene through `nasca check` and downstream deliverables run directly with
the same configured binary:

```bash
vimanam openapi.yaml --output-mode skill -o ./skill-out   # agent skill tree
vimanam diff old.yaml new.yaml                            # breaking-change diff
vimanam diff --from-ref OLD --to-ref NEW --spec openapi.yaml
vimanam history --from-ref OLD --to-ref NEW --spec openapi.yaml
```

The last two are the Vimanam 2.7.x Git-ref forms; `--fail-on-breaking` exits
3 on breaking changes, and `--refs commits` walks commits touching the spec.

## Formal verification

[`formal/README.md`](formal/README.md) documents the Lean 4.37.0 proofs (no
Mathlib) mirroring `src/core/` for evidence, citations, discovery, merge, and
probing: theorem table, model boundaries, axiom audit, and check commands.
Committed oracle vectors replay under `cargo test --lib formal_oracle`.

## Installation, status, and license

- **Build from source:** `cargo build --release` or `cargo install --path .`
  (Rust 1.96+, edition 2024, binary `nasca` 0.1.0).
- **crates.io:** the crate is named `nasca` in `Cargo.toml`, but is not
  published there yet (`cargo search nasca` finds no exact match); build from source.
- **Status:** early development; see [`docs/tasks.md`](docs/tasks.md) and the
  [implementation blueprint](docs/implementation.md).
- **License:** Apache-2.0; see [`LICENSE`](LICENSE).
