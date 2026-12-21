# Nasca

[![CI](https://github.com/noemaforge/nasca/actions/workflows/ci.yml/badge.svg)](https://github.com/noemaforge/nasca/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-vimanam.dev%2Fnasca-047857)](https://vimanam.dev/nasca/)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/MSRV-1.96-blue.svg)](Cargo.toml)
[![crates.io](https://img.shields.io/crates/v/nasca.svg)](https://crates.io/crates/nasca)
[![Release](https://img.shields.io/github/v/release/noemaforge/nasca)](https://github.com/noemaforge/nasca/releases)

**OpenAPI you can trace back to the code.**

_Nasca draws the lines on the ground; Vimanam flies over them._

Give your coding agent a repository. Nasca turns its understanding into an
OpenAPI 3.1 contract, verifies source citations, and records what has been
confirmed at runtime. No model calls inside Nasca. No API key required by the
binary.

You inherited a service with real HTTP routes and no API spec — or one nobody
trusts any more. Routes hide in framework registration calls, request and
response shapes are spread across handlers and shared types, and the only
contract is the code. Hand-writing OpenAPI means re-reading all of it and
letting it drift; asking a model to write it produces a plausible document
with no provenance. Nasca lets your coding agent do the reading and drafting,
then checks every claim against the repository with a deterministic Rust core
before anything is emitted.

Read the **[Nasca documentation](https://vimanam.dev/nasca/)** for the
quickstart, the CLI and MCP reference, and the measured benchmarks.

## Why Nasca

1. **Bring your own agent.** `nasca` has no model client. Your agent claims a
   task, reads its `source_spans`, and submits typed `DraftFragment` JSON over
   stdio MCP (`nasca mcp --repo .`) or the CLI: `nasca next --kind schema
   --batch 1`, then `nasca submit - --claim-id "$CLAIM_ID" < fragment.json`.
2. **Trace every structural claim.** Every operation, parameter, schema,
   field, status code, header, and security requirement is recorded in
   `evidence.json` under a canonical JSON Pointer with the `file:line` it came
   from. Example: `/components/schemas/RunSummary/properties/seed` cites
   `src/server.rs:7`.
3. **Reject unsupported drafts.** The citation gate checks repository
   confinement, line range and the 16-line span cap, verbatim snippets,
   comment stripping, and element anchors, and accounts for every element as
   `proposed = kept + dropped`. Example: Kindread proposed 1,976 elements,
   kept 1,970, and dropped 6 (0.30%, 30 basis points), all `anchorMismatch`;
   each was fixed and resubmitted under the same claim.
4. **Verify against reality.** `nasca probe` runs an explicit TOML plan under
   a localhost lock (a remote host needs both `--allow-remote` and
   `--confirm-remote`), upgrades confirmed elements to `observed:N` while
   keeping their citations, and requeues mismatches instead of silently
   upgrading them. Example: Kindread probed 7 of 25 operations across 2 runs
   and moved 257 of 1,970 elements to `observed:1`.
5. **Keep contracts current.** `nasca assemble` re-verifies before writing,
   `nasca verify` re-checks stored elements against the working tree and
   reports stale or relocated citations, observed resets, and tasks to
   requeue, and Vimanam `diff` catches breaking changes downstream. Example:
   changing `pub seed: u64` to `pub seed: u32` makes the seed citation stale
   with `snippetMismatch` and requeues `RunSummary` (shown below).

## What traceable output looks like

Captured from a real run of the quickstart fixture with `nasca 0.1.0`:
`init`, `discover`, one schema fragment and one route fragment through
`next`/`submit`, then `assemble`. The source and YAML blocks are the raw files;
the evidence table lists every element in the sidecar.

### Source

`src/server.rs` (the citations below point at these line numbers):

```rust
use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
```

### Generated OpenAPI

`openapi.yaml`:

```yaml
openapi: "3.1.0"
info:
  title: "fixture"
  version: "0.1.0"
paths:
  "/api/runs":
    get:
      summary: "List simulation runs."
      responses:
        "200":
          description: "OK"
          content:
            "application/json":
              schema:
                $ref: "#/components/schemas/RunSummary"
components:
  schemas:
    RunSummary:
      type: "object"
      description: "Summary metadata for a run."
      required:
        - "id"
        - "seed"
      properties:
        id:
          type: "string"
        seed:
          type: "integer"
```

### Evidence

`evidence.json`, one row per element:

| JSON Pointer | Grade | Citation |
|---|---|---|
| `/components/schemas/RunSummary` | `static` | `src/server.rs:5` |
| `/components/schemas/RunSummary/description` | `inferred` | no citation; kept because its parent verified |
| `/components/schemas/RunSummary/properties/id` | `static` | `src/server.rs:6` |
| `/components/schemas/RunSummary/properties/seed` | `static` | `src/server.rs:7` |
| `/paths/GET ~1api~1runs` | `cited` | `src/server.rs:12` |
| `/paths/GET ~1api~1runs/responses/200` | `cited` | `src/server.rs:18` |
| `/paths/GET ~1api~1runs/summary` | `inferred` | no citation; kept because its parent verified |

`nasca report` for the same run: `drop rate: dropped=0 kept=7 proposed=7
(0 bp)`.

### When the source changes

Change one line of source after assembly:

```diff
 pub struct RunSummary {
     pub id: String,
-    pub seed: u64,
+    pub seed: u32,
 }
```

`nasca verify` re-checks every stored element against the working tree:

```text
$ nasca verify
checked elements: 7
valid elements: 6
stale citations: 1
  schema:RunSummary requestField /components/schemas/RunSummary/properties/seed: snippetMismatch
observed resets: 0
requeued tasks: schema:RunSummary
requeue tasks: requeue:RunSummary
```

The stale element is not silently shipped: `assemble` re-verifies too, drops
it from the emitted spec, records it in `drops`, and leaves
`requeue:RunSummary` for the agent. `--strict` turns the same condition into a
`stale_citations` failure instead, and a relocated citation updates to its new
lines while resetting `observed:N` to `cited`.

Someone who receives only the checkout plus the assembled pair can run the same
check without a workspace: `nasca verify --spec openapi.yaml --evidence
evidence.json --repo .` re-validates the sidecar, checks that spec and evidence
cover the same elements, and re-verifies every citation's file, range and
anchor against the tree (add `--strict` for a failing exit code).

## Trust boundary: Lean 4 proofs

The deterministic core is mirrored by Lean 4.37.0 proofs (no Mathlib) under
[`formal/`](formal/README.md) for evidence, citations, discovery, merge, and
probing: theorem table, model boundaries, axiom audit, and check commands. The
committed differential oracle vectors replay under
`cargo test --lib formal_oracle`, so the Rust core that ships stays tied to the
models that were proved. See [Nasca ❤️
Lean](https://vimanam.dev/nasca/nasca-hearts-lean/) for the rendered theorem
table and model boundaries.

## Install

Nasca is a single Rust binary (Rust 1.96+), published on crates.io:

```bash
cargo install nasca --locked
```

To build the latest `main` instead, use
`cargo install --git https://github.com/noemaforge/nasca --locked`, or
`cargo install --path . --locked` from a local clone.

Prebuilt binaries depend on the release. v0.2.0 is the first cargo-dist
release: archives for macOS (Apple Silicon and Intel), Linux (aarch64 and
x86_64), and Windows (x86_64), SHA-256 checksums, and shell/PowerShell
installers are attached to the
[GitHub release](https://github.com/noemaforge/nasca/releases). v0.1.0 shipped
one raw Linux x86_64 binary, and v0.1.1 exists on crates.io only (no GitHub
release; its release run failed on the missing `dist` profile, now fixed), so
`cargo binstall nasca` may fall back to a third-party QuickInstall binary or
offer to build from source for those versions; prefer
`cargo install nasca --locked`.
Shell completions for bash, zsh, fish, PowerShell, and Elvish are generated by
`nasca completions <shell>`. The
[Installation guide](https://vimanam.dev/nasca/installation/) covers every
option, how to verify the binary, and where to put completion scripts.

## Quickstart

Install the binary (Rust 1.96+, binary `nasca` version `0.4.0`):

```bash
cargo install nasca --locked
nasca --version                 # nasca 0.4.0
```

See the whole pipeline work before you have a repository or an agent:

```bash
nasca demo                      # bundled axum fixture, offline, no model calls
```

`nasca demo` runs `init`, `discover`, claim, `submit`, a loopback probe,
`assemble`, `report`, re-verification and `explain` over a temporary copy of a
small bundled axum users API with prerecorded typed drafts. Two deliberately
invalid drafts are rejected by the citation gate with their exact
`DropReason`s before a corrected draft is accepted under the same claim. It
needs no network access and no API key, finishes in well under five seconds,
and removes its workspace unless you pass `--keep` (which prints the path so
you can run `nasca explain GET /users/{id}` yourself).

The documentation site has an [interactive source-to-contract walkthrough](https://vimanam.dev/nasca/#source-to-contract)
of the same recorded run: the fixture source, the assembled OpenAPI and evidence
side by side, both rejected drafts with their drop reasons, and the source edit
that makes two citations stale.

From the root of the repository you want to spec:

```bash
nasca init                      # creates .nasca/state.db and pins repo root + git SHA
nasca discover                  # enqueues reachable schema, route, and route-exclusion tasks (--schemas all for every schema; --include-tests opts in)
nasca next --kind schema --batch 1   # prints a claim_id and self-contained source_spans
# draft a typed DraftFragment (schema or route, never raw OpenAPI YAML)
nasca submit - --claim-id "$CLAIM_ID" < fragment.json
nasca assemble                  # writes openapi.yaml + evidence.json
nasca report                    # coverage, drop rate, evidence mix, hygiene, completeness, probes
nasca report --html report.html # self-contained offline HTML evidence explorer
nasca report --sarif report.sarif    # SARIF 2.1.0 findings for GitHub code scanning
nasca policy check --policy nasca.toml   # gate CI on thresholds + a recorded baseline
nasca changes --from origin/main --to HEAD   # evidence-aware contract diff between two revisions
```

If `submit` reports drops, the task stays claimed under the same `claim_id`:
fix the dropped citations against the real source and resubmit with the same
`--claim-id`; no new `next` is needed.

The [Quickstart](https://vimanam.dev/nasca/quickstart/) walks a small axum
fixture through the full fragment walkthrough, including a verified
`RunSummary` schema fragment. The
[five-minute walkthrough](https://vimanam.dev/nasca/walkthrough/) does the same
on a real public Express repository, from clone through probing and Vimanam
hygiene.

Optional verification one-liners:

```bash
nasca doctor                    # readiness checklist: git, workspace schema/meta/pin, adapters, vimanam, probe plan, MCP config
nasca check                     # runs vimanam surface dynamically; degrades cleanly if unavailable
nasca check --vimanam /path/to/vimanam
NASCA_VIMANAM_BIN=/path/to/vimanam nasca check
nasca probe --plan-from-spec            # generate a probe-plan skeleton from the assembled spec
nasca probe --config nasca.probe.toml   # localhost-only unless --allow-remote --confirm-remote
```

`nasca check` never hardcodes a binary path or version. Binary selection is
explicit `--vimanam PATH`, then (for `nasca mcp`) the server's
`--vimanam-bin PATH`, then `NASCA_VIMANAM_BIN`, then `vimanam` on `PATH`. The
MCP `vimanam` argument may only be exactly `vimanam` or exactly the
server-configured binary. Capability is probed at runtime
(`--version` is reported only; a functional `surface` subcommand is required).
If no compatible binary is found, `check` exits successfully with a degraded
warning and zero requeues.

## GitHub Action

[`action.yml`](action.yml) is a composite action: it installs a pinned Nasca
release (prebuilt cargo-dist archive with checksum verification, or
`cargo install` when there is no archive for the runner), runs one Nasca
command, writes a job summary table, emits annotations, and fails the step
when the command fails. It never calls a model.

The action lives in this repository, so it is available from any release tag
that includes `action.yml` (v0.3.0+). Pin `uses:` to a release tag or commit
SHA, and set `version` to the matching release when the ref is a SHA (a `v*`
tag ref is used as the default version automatically).

```yaml
name: Nasca
on: [pull_request]
permissions:
  contents: read
jobs:
  verify:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - uses: noemaforge/nasca@v0.4.0
        with:
          command: verify
          policy: nasca.toml
```

`verify` is the default command. In a workspace (`.nasca/state.db` present)
it runs `nasca verify [--policy ...]` and picks up `nasca.toml` automatically
when you do not pass `policy`; with `spec` set it runs the portable
`nasca verify --spec openapi.yaml --evidence evidence.json` instead, no
workspace needed. Other commands: `assemble`, `check`, `policy`, `probe`,
`changes`, `explain`, `report`, `refresh`, `doctor`.

All relative path inputs (`repo`, `spec`, `evidence`, `policy`, `baseline`,
`config`, `output-dir`) resolve against the workflow's working directory
before `working-directory` is applied, so running from a subdirectory cannot
silently change which workspace or policy file is used. Captured report paths
in the outputs are absolute. The installer prefers the checksum-verified
cargo-dist archive for the runner platform; with `install-method: auto` a
failed download falls back to `cargo install nasca --locked` (a Rust
toolchain is then required).

For a contract diff on a pull request (posts the markdown report as a PR
comment and fails on breaking changes):

```yaml
permissions:
  contents: read
  pull-requests: write
steps:
  - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
    with:
      fetch-depth: 0
  - uses: noemaforge/nasca@v0.4.0
    with:
      command: changes
      from: origin/${{ github.base_ref }}
      fail-on-breaking: true
      comment: true
```

`fail-on-breaking` is enforced even when `comment: true` or `json: false`
(the action reads the markdown summary in that case), and even when the
summary step cannot run.

To surface findings in GitHub code scanning, write SARIF and upload it:

```yaml
permissions:
  contents: read
  security-events: write
steps:
  - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
  - uses: noemaforge/nasca@v0.4.0
    id: nasca
    with:
      command: report
      sarif: true
  - uses: github/codeql-action/upload-sarif@107d1bed955603d0450c957e04541fd3660ec063 # v3
    with:
      sarif_file: ${{ steps.nasca.outputs.sarif-file }}
      category: nasca
```

`sarif: true` works with `verify`, `report`, `check`, and `policy`; the
findings are covered by the SARIF export section of the CLI docs.

Complete workflows live in [`examples/action/`](examples/action/) and the
action's own CI job runs it against a demo fixture.

### Inputs

| Input | Default | Description |
| --- | --- | --- |
| `command` | `verify` | `verify`, `assemble`, `check`, `policy`, `probe`, `changes`, `explain`, `report`, `refresh`, `doctor` |
| `repo` | `.` | Repository root passed as `--repo` |
| `working-directory` | repo | Directory to run in; relative inputs are resolved before changing into it |
| `spec` | — | Spec path: portable `verify`, `check`, or committed spec for `changes` |
| `evidence` | next to spec | Evidence sidecar for portable `verify` |
| `config` | `nasca.probe.toml` | Probe plan for `probe` |
| `policy` | `nasca.toml` when present | Policy file for `verify`/`policy` |
| `baseline` | policy's baseline | Baseline JSON override |
| `target` | — | Target for `explain` |
| `from` / `to` | `to` = HEAD | Revisions for `changes`; `from` is also `refresh --since` |
| `vimanam` | `PATH` lookup | Vimanam binary for `check`/`changes`/`doctor` |
| `allow-remote`, `confirm-remote` | `false` | Must be set together to probe a non-localhost host |
| `json` | `true` | Pass `--json` and expose parsed outputs |
| `sarif` | `false` | Write SARIF 2.1.0 for `verify`/`report`/`check`/`policy` and expose `sarif-file` |
| `strict` | `false` | `--strict` for portable `verify` or `assemble` |
| `fail-on-breaking` | `false` | Fail when `changes` reports breaking changes |
| `comment` | `false` | Post the `changes` markdown as a PR comment |
| `pr-number` | event PR | PR number for `comment` |
| `dry-run` | `false` | `refresh --dry-run` |
| `args` | — | Extra raw CLI args, split on whitespace |
| `version` | action `v*` ref, else latest | Nasca release tag to install, or `latest` |
| `install-method` | `auto` | `auto`, `prebuilt`, or `cargo` |
| `nasca` | — | Existing binary path; skips installation |
| `output-dir` | `$RUNNER_TEMP/nasca-action` | Where reports are captured |
| `token` | `github.token` | Release downloads and PR comments |

### Outputs

| Output | Description |
| --- | --- |
| `exit-code` | Command exit code (1 when `fail-on-breaking` trips) |
| `command` | Resolved command |
| `report` | Captured JSON report path |
| `markdown` | `changes` markdown posted as a comment |
| `policy-passed` | `true`/`false` when a policy report ran |
| `violations` | Policy violation count |
| `findings` | Per-command finding count (stale citations, hygiene findings, contract changes, ...) |
| `sarif-file` | SARIF 2.1.0 file written when `sarif` is true (absolute path) |
| `spec`, `evidence` | Assembled or verified spec/evidence paths |
| `nasca-version` | `nasca --version` output |

Failures keep the CLI's exit code, so policy violations, strict stale
citations, and breaking changes fail the step. Each run also writes a
`$GITHUB_STEP_SUMMARY` table and `::error::`/`::warning::` annotations. Set
`sarif: true` to additionally write SARIF 2.1.0 for code scanning (see the
upload example above).

## Downloadable example outputs

Real output from three runs (the quickstart and walkthrough captured with
`nasca 0.1.1`, the demo re-captured with `nasca 0.2.0`) is committed under
[`docs/examples/`](docs/examples/README.md) and served at
`https://vimanam.dev/nasca/examples/`:

- [quickstart axum fixture](docs/examples/quickstart-axum/) -
  `openapi.yaml`, `evidence.json`, `report.json`, `explain.json`, probe
  results, and the executed probe plan;
- [`nasca demo`](docs/examples/demo/) - the bundled users API run, with the
  kept workspace's assembled contract, evidence, report, explain, and probe
  summary;
- [Express walkthrough](docs/examples/walkthrough-express/) - the
  `demo-shop-api` run from the five-minute walkthrough.

Every file is real terminal output, and each directory records the exact
commands, Nasca version and commit, capture date, and source commit in its
`provenance.json`.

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
`nexus opencode`. Tools: `nasca_init`, `nasca_discover`, `nasca_refresh`,
`nasca_next`, `nasca_register_route`, `nasca_submit`, `nasca_renew`,
`nasca_assemble`, `nasca_check`, `nasca_probe`, `nasca_report`,
`nasca_explain`, `nasca_find_operation`, `nasca_impact`, `nasca_unknowns`,
`nasca_changes`, `nasca_evidence`. Built-in prompt: `nasca_spec_repo`
(optional arguments `include` globs and `max_tasks`). The thin skill wrapper
lives at
[`skills/nasca/SKILL.md`](skills/nasca/SKILL.md).

Per-agent setup guides with exact config files, snippets, verification
commands, and troubleshooting: [Agent setup guides](docs/setup-guides.mdx)
(published at
[vimanam.dev/nasca/setup-guides](https://vimanam.dev/nasca/setup-guides/)).

## Documentation

The documentation pages below are published at **[vimanam.dev/nasca](https://vimanam.dev/nasca/)**:

- **[Installation](https://vimanam.dev/nasca/installation/)** — `cargo install nasca --locked` from crates.io, source builds from the public repository or a local clone, which prebuilt binaries each release ships, and how to generate shell completions.
- **[Agent setup guides](https://vimanam.dev/nasca/setup-guides/)** — connect the stdio MCP server to Claude Code, Codex, Cursor, or OpenCode: exact config files, JSON/TOML snippets, verification, first prompt, and troubleshooting.
- **[Quickstart](https://vimanam.dev/nasca/quickstart/)** — install `nasca` and take a small axum fixture from `init` to `assemble` and `report`.
- **[Five-minute walkthrough](https://vimanam.dev/nasca/walkthrough/)** — a timed, copy-pasteable run on a real public Express repository: discover, draft and submit one claim, assemble, report, explain, probe one endpoint, run Vimanam hygiene, and watch a citation go stale.
- **[Nasca + Vimanam workflow](https://vimanam.dev/nasca/nasca-and-vimanam/)** — one repository end to end: Nasca creates the contract, then Vimanam checks its surface, renders a skill tree, and classifies breaking drift across dated history.
- **[Comparing API contract generation approaches](https://vimanam.dev/nasca/contract-generation-approaches/)** — a neutral comparison of framework-native generation, annotation-first codegen, static source extraction, traffic capture, unverified agent drafting, and Nasca's citation-gated hybrid: what each needs, what it can guarantee, where it fails, and when to choose it.
- **[CLI and MCP reference](https://vimanam.dev/nasca/cli-and-mcp/)** — every subcommand, global flag, JSON payload shape, exit code, MCP tool and prompt, and workspace lifecycle rule.
- **[Evidence and citations](https://vimanam.dev/nasca/evidence-and-citations/)** — evidence grades, the `DraftFragment` contract, citation gate rules 1-5, drop accounting, and the `evidence.json` sidecar.
- **[Trust model and guarantees](https://vimanam.dev/nasca/trust-model/)** — what each layer (citations, semantic checks, probing, re-verification, Lean models) guarantees and does not, with every guarantee linked to a test or proof, plus the known limitations.
- **[Framework adapters](https://vimanam.dev/nasca/adapters/)** — the adapter contract, `rust-axum`, `python-ha`, `express`, `fastapi`, and `go`, includes and exclusions, and the `register-route` fallback.
- **[Framework support matrix](https://vimanam.dev/nasca/framework-support/)** — what each adapter discovers, normalizes and excludes, with every cell linked to a test or a documented limit.
- **[Live probing](https://vimanam.dev/nasca/probing/)** — probe plan TOML, the localhost lock, reconciliation, sanitization, and persistence.
- **[Benchmarks](https://vimanam.dev/nasca/benchmarks/)** — the generated benchmark dashboard (repo and Nasca commits, run dates, completeness, known limitations, and reproduce commands) plus the **[Kindread](https://vimanam.dev/nasca/benchmarks/kindread/)**, **[Home Assistant](https://vimanam.dev/nasca/benchmarks/home-assistant/)**, **[Express](https://vimanam.dev/nasca/benchmarks/express/)**, **[FastAPI](https://vimanam.dev/nasca/benchmarks/fastapi/)**, **[Go](https://vimanam.dev/nasca/benchmarks/go/)**, **[Keystone](https://vimanam.dev/nasca/benchmarks/keystone/)**, **[Poocha](https://vimanam.dev/nasca/benchmarks/poocha/)**, **[Accuracy](https://vimanam.dev/nasca/benchmarks/accuracy/)**, **[Adversarial draft scorecard](https://vimanam.dev/nasca/benchmarks/bad-drafts/)**, and **[Agent cost](https://vimanam.dev/nasca/benchmarks/agent-cost/)** reports.
- **[Nasca ❤️ Lean](https://vimanam.dev/nasca/nasca-hearts-lean/)** — Lean 4 models, the differential oracle, drift and axiom checks, and the theorem table.
- **[Release notes](https://vimanam.dev/nasca/release-notes/v0-5-0/)** — what shipped in each release; see also [`CHANGELOG.md`](CHANGELOG.md).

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
  "format_version": "1.1",
  "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
  "elements": {
    "/components/schemas/RunSummary": {"evidence": "static", "citation": {"file": "src/server.rs", "start_line": 5, "end_line": 5}},
    "/paths/GET ~1api~1runs": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 12, "end_line": 12}},
    "/components/schemas/RunSummary/properties/id": {"evidence": "observed:2", "citation": {"file": "src/server.rs", "start_line": 6, "end_line": 6}},
    "/components/schemas/RunSummary/description": {"evidence": "inferred"}
  }
}
```

`format_version` is `MAJOR.MINOR` and `$schema` points at the published
[`evidence-v1.schema.json`](schemas/evidence-v1.schema.json): additive changes
bump the minor version, breaking changes publish a new major schema. Both
fields are additive, so consumers that only read `elements` keep working.

## Live scorecards

Measured end-to-end runs on real repositories; every number comes from the
linked reports.

Note on `exclusions`: these summaries were measured before Nasca 0.5.0, when
`exclusions` counted route-task exclusions only. From 0.5.0, `discover` reports
`exclusions` as the sum of `exclusions_by_reason`, so those historical runs
would also include their `test_code` exclusions (which create no task rows).
The recorded numbers are left unchanged.

### Kindread (`ai-ville`)

Baseline numbers below were measured before the issue #86 test-code exclusion
and `x-static-fallback` policy change; current default discovery re-verifies
24 production route tasks (23 ordinary operations + the `GET /*` fallback
task; no test-fixture `POST /chat/completions`) with `exclusions_by_reason`
`route_service: 2, test_code: 52`. Post-#90 reachable-schema selection also
parks unreachable schemas: 156 discovered, 107 reachable and enqueued, 49
parked; `--schemas all` restores 156 enqueued. See the benchmark annotation for
details and `--include-tests` opt-in.

| Metric | Result (baseline, pre-#86, except as noted) |
|---|---|
| Routes | 25 covered / 28 route tasks (25 done, 0 pending, 0 claimed, 3 excluded); 25 operations across 24 paths |
| Schemas | 156 discovered / 156 drafted and done; 14 component schemas referenced by route `$ref`s |
| Citation-gate drops | proposed 1,976; kept 1,970; dropped 6 (0.30%, 30 basis points); all `anchorMismatch` |
| Evidence mix | Baseline: 1,693 `static`, 251 `cited`, 26 `inferred`, 0 `observed`; after live probing: 1,467 `static`, 220 `cited`, 26 `inferred`, 257 `observed` |
| Probing | 7 of 25 operations probed live across 2 probe runs; 257 of 1,970 report elements at `observed:1` |
| Hygiene | 145 findings (`unused-component-schema` 142, `missing-response-schema` 3); `requeues_enqueued: 145` |

Full report: [Kindread benchmark](https://vimanam.dev/nasca/benchmarks/kindread/)

### Home Assistant (scoped core REST)

| Metric | Result |
|---|---|
| Routes | 12/12 discovered routes covered (12 done, 0 pending, 0 claimed; 10 excluded, 22 route tasks total); all `http` |
| Schemas | 18 discovered / 18 drafted and done; 1 referenced by a route (`CalendarEvent`); 92 static schema elements |
| Citation-gate drops | proposed 185; kept 178; dropped 7 (3.78%, 378 basis points); all `param`/`anchorMismatch` |
| Evidence mix | Baseline: 92 `static`, 73 `cited`, 13 `inferred`, 0 `observed`; after live probing: 92 `static`, 69 `cited`, 13 `inferred`, 4 `observed` |
| Probing | 8 of 12 drafted routes probed live across 10 plan steps (9 reconciled, 1 bootstrap step skipped); 4 of 178 elements at `observed:1`; 8 probe requeues |
| Hygiene | 24 findings (`missing-response-schema` 7, `unused-component-schema` 17), `requeues_enqueued: 24`; 27 pending requeues after probe + check |

Full report: [Home Assistant benchmark](https://vimanam.dev/nasca/benchmarks/home-assistant/)

### Express (`demo-shop-api`)

| Metric | Result |
|---|---|
| Routes | `routes_enqueued: 9`, `exclusions: 0`, `exclusions_by_reason.test_code: 4`; report route coverage 9 done / 9 total, 0 excluded, 0 pending, 0 claimed |
| Schemas | 9 TypeScript interfaces discovered and enqueued (`schemas_discovered: 9`, `schemas_enqueued: 9`, `schemas_parked: 0`); `schema_fallback_all: true` with 9 unknown-seed routes |
| Citation-gate drops | proposed 63; kept 63; dropped 0 (0 basis points); 18 submission attempts, 0 retries required |
| Evidence mix | 45 `static`, 18 `cited`, 0 `inferred`, 0 `observed` (63 report elements) |
| Assembly | `paths: 6`, `operations: 9`, `schemas: 9`, `evidence_elements: 63`; `openapi.yaml` 3,770 bytes (191 lines), `evidence.json` 13,092 bytes (514 lines) |
| Verification | `nasca verify --json`: 63 checked, 63 valid, 0 stale, 0 observed resets, 0 requeued |
| Caveat | Mount resolution is static and bounded; dynamic prefixes, computed factories, and package imports stay fail-closed. Paths in this run use Express `/:id` syntax; route drafts are minimal (operation, handler fallback, status-only response; no request bodies, parameters, or `$ref`s) |

Full report: [Express benchmark](https://vimanam.dev/nasca/benchmarks/express/)

### Accuracy (hand-written contracts)

| Metric | Result |
|---|---|
| Operations | 16/16 matched by method + normalized path (4 axum, 7 Express, 4 Home Assistant, 1 edge case); precision 1.000 |
| Parameters | 8/8 matched by name + `in`; requiredness and type agreement 8/8 |
| Request bodies | 3/3 matched; content type and schema shape agreement 3/3 |
| Responses | 21/21 response status keys matched; response bodies 9/14 |
| Schemas | 10/11 component schemas emitted; property presence all expected properties of emitted schemas, TS nullable property 1 type + 1 requiredness miss |
| Security | 6/8 security requirements matched (framework-default auth has no citable line) |
| Evidence | 77/79 expected pointers present in `evidence.json`; 96 proposed / 96 kept / 0 dropped |

Full report: [Accuracy benchmark](https://vimanam.dev/nasca/benchmarks/accuracy/)

### Adversarial drafts (caught vs missed)

| Verdict | Count |
|---|---|
| Caught by the citation gate | 14 |
| Caught by a later stage (hygiene finding, path check, re-verify, probe) | 8 |
| Prevented before it could be trusted (agent-supplied `observed`) | 1 |
| **Known misses** (kept, no finding) | **3** |
| Valid drafts kept | 5/5 |
| Total bad drafts | 26 |

The misses are deliberate and documented: the gate checks the anchor, not the
declared type; an identifier anchor cannot tell request from response
position; and any numeric `200` in a span anchors a `200` status. These counts
summarize the run; the generated per-case table, with the exact `DropReason`
or finding for every draft, is in the full report.

Full report: [Adversarial draft scorecard](https://vimanam.dev/nasca/benchmarks/bad-drafts/)

## How it works

1. **Init** — `nasca init` creates `.nasca/state.db` (SQLite WAL) and pins
   repo root, git SHA, and detected adapters.
2. **Discover** — adapters (`rust-axum`, `python-ha`, `express`, `fastapi`, `go`) enqueue shared schema
   tasks, route tasks, and exclusions; `--include` globs scope large repos and
   test code is excluded by default (`--include-tests` opts in).
3. **Next** — claims a batch with a configurable lease (`--lease-secs`,
   default 300s), `source_spans`, and the verified `$ref` schema index;
   schemas are claimed before routes.
4. **Draft + submit** — agents draft typed `DraftFragment` JSON; the citation
   gate verifies repo confinement, range and 16-line span cap
   (`end_line - start_line <= 15`), verbatim snippet, comment stripping, and
   element anchors, logging drops and keeping failed tasks claimed for retry
   (each submit refreshes the lease; `renew` heartbeats long drafts).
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

## Framework support

Built-in discovery covers **Rust `axum`**, **Home Assistant (`aiohttp`
views)**, **Express**, **FastAPI** and **Go (`net/http`, `chi`)**; other
frameworks use the citation-gated `register-route` fallback. The
[framework support matrix](https://vimanam.dev/nasca/framework-support/) links
every cell to the test or documented limit behind it.

Summary only: the [full matrix](https://vimanam.dev/nasca/framework-support/) links every cell to its test or documented limit.

| Framework | Routes | Schemas | Nested / cross-file | Test code (#86) | Benchmark |
|---|---|---|---|---|---|
| Rust `axum` | ✅ | ✅ `serde` | ⚠️ `.merge` only | ✅ | ✅ [Kindread](https://vimanam.dev/nasca/benchmarks/kindread/) |
| Home Assistant (`aiohttp`) | ✅ | ✅ `TypedDict` / dataclass / `vol.Schema` | ⚠️ cross-file inheritance | ✅ | ✅ [Home Assistant](https://vimanam.dev/nasca/benchmarks/home-assistant/) |
| Express | ✅ | ✅ TypeScript interfaces | ✅ cross-file mounts | ✅ | ✅ [Express](https://vimanam.dev/nasca/benchmarks/express/) |
| FastAPI | ✅ | ✅ Pydantic / `SQLModel` / `Enum` | ✅ cross-file `include_router` | ✅ | ✅ [FastAPI](https://vimanam.dev/nasca/benchmarks/fastapi/) |
| Go (`net/http`, `chi`) | ✅ | ✅ JSON-tagged structs | ✅ cross-file `Route`/`Mount` | ✅ | ✅ [Go](https://vimanam.dev/nasca/benchmarks/go/) |
| Other frameworks | ⚠️ `register-route` | ❌ | ❌ | ❌ | ❌ |

Path template normalization (#99) is covered for all five built-in adapters;
source type checks (#89) are tested for Rust, Python, Express TypeScript
metadata, FastAPI Pydantic metadata and Go struct metadata. Live probing is
framework-independent. Details and links: [framework support
matrix](https://vimanam.dev/nasca/framework-support/).

## Honest limits

- **Early development.** Built-in discovery covers Rust `axum`, Python Home
  Assistant views, Express, FastAPI, and Go `net/http`/`chi`; other frameworks
  need the citation-gated `register-route` fallback and agent drafting.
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
- **A verified citation is not a verified claim.** The span, snippet, and
  anchor are checked; the drafted meaning is not. The
  [trust model](https://vimanam.dev/nasca/trust-model/) lists exactly what each
  layer guarantees and what it does not.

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

The last two are the Git-ref forms of `diff` and `history`;
`--fail-on-breaking` exits 3 on breaking changes, and `--refs commits` walks
commits touching the spec. `nasca changes --from OLD --to NEW` produces the
same comparison with Nasca's evidence attached to each change (using
`vimanam diff` when the configured binary provides it, and its own diff
otherwise). The
[Nasca + Vimanam workflow](https://vimanam.dev/nasca/nasca-and-vimanam/) page
walks the combined loop end to end, including the accept file and the CI gate.

## Installation, status, and license

- **Install:** `cargo install nasca --locked` from crates.io (Rust 1.96+,
  edition 2024, binary `nasca` 0.4.0); from source,
  `cargo install --git https://github.com/noemaforge/nasca --locked` or
  `cargo install --path . --locked` from a clone. See the
  [Installation guide](https://vimanam.dev/nasca/installation/).
- **crates.io:** [`nasca`](https://crates.io/crates/nasca) 0.4.0 is published.
- **Prebuilt binaries:** v0.2.0 is the first cargo-dist release, with archives
  for macOS (aarch64, x86_64), Linux (aarch64, x86_64), and Windows (x86_64),
  SHA-256 checksums, and shell/PowerShell installers on the
  [GitHub release](https://github.com/noemaforge/nasca/releases). v0.1.0 had a
  single Linux x86_64 binary; v0.1.1 exists on crates.io only (no GitHub
  release: its release run failed on the missing `dist` profile, now fixed).
- **Status:** early development; the docs site tracks the shipped surface.
- **License:** Apache-2.0; see [`LICENSE`](LICENSE).
