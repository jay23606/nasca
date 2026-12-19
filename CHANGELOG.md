# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `nasca policy check|show|baseline`, `nasca verify --policy PATH`, and
  `nasca report --write-baseline` (issue #106): CI policy thresholds with
  machine-readable failure reasons and a baseline. The `[policy]` table of
  `nasca.toml` expresses drop-rate, route-coverage, response-schema coverage,
  type-mismatch, semantic-finding, unknown-completeness, hygiene-requeue,
  observed-probe, stale-citation, and unresolved-mount rules. `policy check`
  prints a `PolicyReport { passed, violations[], baseline?, current }` where
  each violation carries its stable rule name, limit, actual value, source
  (`policy`/`baseline`), and message, and exits `1` on violations. A recorded
  baseline (commit, timestamp, metric snapshot) grandfathers existing
  imperfections while blocking regressions.
- `nasca refresh [--since REF] [--dry-run] [--repin]` (issue #105, MCP
  `nasca_refresh`): incremental contract maintenance after source changes.
  One run combines the git diff since a ref (default: the workspace pin),
  re-discovery, citation re-verification, and dependency fan-out: removed
  routes/schemas are retired as excluded with reason `removed_since` (kept
  elements audited in `drops`, fragment rows deleted), new work is enqueued,
  affected fragments are re-verified (moved declarations relocate, stale
  elements requeue), and a changed or removed schema requeues every dependent
  route. Active leases are never touched (a leased route still gets its
  separate requeue row), retired targets refuse further submissions with
  `task_retired`, `--dry-run` reports without mutating, and `--repin` moves the
  pin to `HEAD` only when nothing was skipped under an active lease.
- Versioned `evidence.json` format (issue #128): every sidecar now carries
  `format_version` (`MAJOR.MINOR`, `1.0` today) and `$schema`, the stable URL
  of the published JSON Schema (`schemas/evidence-v1.schema.json`, served at
  <https://vimanam.dev/nasca/schemas/evidence-v1.schema.json>). Additive
  changes bump the minor version; breaking changes publish a new major schema.
  Both fields are additive for existing consumers. The schema covers the
  sidecar root plus the inline `x-evidence` shape (`$defs.inlineEvidence`);
  the typed emitter keeps cheap runtime sanity checks that fail closed with
  `EmitError::InvalidSidecarEntry`, and full schema validation runs in the
  test suite.
- `nasca demo [--keep]` (issue #112): an offline, deterministic end-to-end
  tutorial over a small axum fixture embedded in the binary. It drives the
  real `init`, `discover`, `next`, `submit`, loopback `probe`, `assemble`,
  `report`, `verify` and `explain` machinery with prerecorded typed drafts,
  shows two deliberately invalid drafts rejected by the citation gate with
  their exact `DropReason`s, reaches `observed:N` through a local fixture
  server, and reports the stale citation that `assemble` would requeue after
  a source edit. `--json` emits
  the staged report; the temporary workspace is removed unless `--keep`.
- Contract completeness in `nasca report` (issue #102): a `completeness`
  section (CLI human/JSON and MCP) classifying route, schema, and adapter
  capabilities as `known`, `absent`, `unknown`, or `not_applicable` from
  stored state only, with per-capability/total tallies whose denominator
  excludes `absent` and `not_applicable`, an evidence-grade mix, and reason
  breakdowns. Route payloads now record handler `schema_seeds` and
  `schema_seed_unknown` so unrecorded seed analysis is reported as unknown.

### Fixed

- Release builds: define the `dist` cargo profile (`inherits = "release"`,
  `lto = "thin"`) that cargo-dist uses, so tagged releases produce
  macOS/Linux/Windows artifacts instead of failing with
  `profile dist is not defined`.

## [0.1.1] - 2026-12-18

### Added

- `nasca doctor [--vimanam PATH]` workspace and environment diagnosis
  (issue #113): read-only checks for git/worktree state, workspace schema,
  metadata and pin, framework adapters, Vimanam availability, probe plan, and
  MCP configuration, with `ok`/`warn`/`fail` statuses in text and JSON.
- Probe-plan generation from the assembled spec (issue #88):
  `nasca probe --plan-from-spec [--out PATH] [--force]` (MCP `nasca_probe`
  with `plan_from_spec: true`) writes a `nasca.probe.toml` skeleton built from
  re-verified, pruned stored fragments instead of running a plan.
- Schema type-mismatch reporting (issue #89): stored verified schema
  properties are compared against adapter source-type metadata, surfaced in
  `nasca report` (`type_mismatches`) and on `nasca submit`, and enqueued as
  `type-mismatch` requeues.
- Express adapter (`express`) for JavaScript/TypeScript Express apps
  (issue #94): dependency-free lexical scanning, route and mount discovery,
  TypeScript `interface`/`type` schema discovery, Express status markers, and
  default test-code exclusion.
- `nasca completions <SHELL>` prints clap-generated completion scripts for
  bash, zsh, fish, PowerShell, and Elvish (`clap_complete`).
- `nasca mcp --allow-remote-probes`: server-start opt-in that lets
  `nasca_probe` honour `allow_remote` + `confirm_remote`.
- Configurable task leases and lease renewal (issue #87): `next --lease-secs N`
  (MCP `lease_secs`, 1..=86400 seconds, default 300) persists the chosen TTL
  on each claimed task (schema v5 `tasks.lease_secs`); stale checks use each
  task's own lease. Every `submit` under a valid claim (including drop-heavy
  submissions that leave the task claimed) refreshes `claimed_at` and returns
  `lease_expires_at`; `next` returns `lease_ttl_secs` and `lease_expires_at`.
  New `nasca renew --claim-id ID [--lease-secs N]` CLI command and
  `nasca_renew` MCP tool refresh active claim leases (or fail with
  `claim_not_active`).
- `nasca mcp --vimanam-bin PATH`: server-configured `vimanam` binary for
  `nasca_check`.
- `nasca init` adds `.nasca/` to the enclosing git repository's
  `info/exclude` file (worktree-aware, idempotent) and reports it as
  `git_exclude` in the init payload, with the file's absolute path, or
  `git_not_found` when no executable `git` is on an absolute `PATH` entry.
  A symlinked `info/` or `info/exclude` is refused (`failed`), never written
  through.
- cargo-dist release workflow: tagged releases after 0.1.0 attach archives for
  macOS (aarch64, x86_64), Linux (aarch64, x86_64), and Windows (x86_64), with
  SHA-256 checksums and shell/PowerShell installers. The workflow is set up
  to publish the Homebrew formula to `noemaforge/homebrew-tap`; the
  `HOMEBREW_TAP_TOKEN` is an organization secret shared with public repos. The release plan
  refuses to run unless
  the tagged commit has a green `CI` run on `main`.

### Changed

- Discovery now excludes test code by default (issue #86): `tests/`,
  `benches/`, `examples/`, and framework-specific test files are recorded as
  `test_code` exclusions, and `--include-tests` scans them as before. The
  canonical `GET /*` static fallback now assembles as a top-level
  `x-static-fallback` object instead of a normal operation.
- Schema discovery is reachable-first (issue #90): `discover --schemas
  reachable|all` (MCP `nasca_discover.schemas`) defaults to `reachable`,
  keeping only schemas in the closure seeded from route `schema_seeds` and
  parking unreachable ones as `excluded` tasks with reason
  `unreachable_schema`; `all` restores the pre-#90 behavior, and unknown
  handler seeds fail open to keeping every discovered schema.
- A bare `nasca` prints a getting-started block instead of the terse clap
  error (still exit `2`); human `init`/`discover`/empty-`next` output ends with
  next-step hints.
- MCP `nasca_probe` refuses `allow_remote`/`confirm_remote` with
  `remote_not_permitted` unless the server was started with
  `--allow-remote-probes`.
- MCP `nasca_check.vimanam` accepts only exactly `vimanam` or exactly the
  server-configured binary (`--vimanam-bin` / `NASCA_VIMANAM_BIN`); any other
  name or path returns `invalid_arguments`. Over MCP, bare names resolve only
  through absolute `PATH` entries. The CLI `--vimanam` is unchanged.
- `nasca init` / MCP `nasca_init` run `git` only from absolute `PATH`
  directories (never through an empty or `.` entry), with repository
  `core.fsmonitor` and hooks disabled and inherited `GIT_DIR`-style variables
  cleared (`GIT_CEILING_DIRECTORIES` is respected). Bare program names
  (`git`, the MCP default `vimanam`) skip PATH candidates this user cannot
  execute and, on Windows, resolve through `PATHEXT` (`git` -> `git.exe`),
  limited to the `.COM`, `.EXE`, `.BAT` and `.CMD` extensions that can be
  spawned, instead of matching extensionless files.
- Probe updates and requeues for shared `$ref` schema properties report
  `element_kind: "responseField"` instead of `requestField`.
- `--help` and MCP tool descriptions say "shared schema tasks" and "route
  tasks" instead of blueprint phase numbers.

### Fixed

- `nasca assemble` re-verifies every kept citation against the working tree
  before emitting (issue #84): relocated citations update to their new lines,
  stale citations are dropped from the spec, appended to `drops`, and requeue
  their canonical task by default, or fail with `stale_citations` under
  `--strict`. `evidence.json` records top-level provenance (`commit`,
  `nasca_version`, `generated_at`).
- `nasca assemble` output safety and metadata (issue #85): `--title`,
  `--api-version`, and repeatable `--server` persist assembly metadata and
  emit `servers`; emitted-output SHA-256 hashes are tracked so foreign
  `openapi.yaml`/`evidence.json` files fail with `foreign_output` instead of
  being overwritten, unless `--force` is given.
- Express router mounts resolve across files through static import/export
  bindings, and identical local paths under different mounts no longer merge
  into one operation (issue #98).
- Path templates are normalized to the OpenAPI `{name}` form and `in: path`
  parameters are enforced at assembly (issue #99): unexpressible templates or
  parameter mismatches skip the operation, report a path finding, and requeue
  the canonical route task.

## [0.1.0]

### Added

- Citation-backed OpenAPI 3.1.0 emission: a clean `openapi.yaml` plus an
  `evidence.json` sidecar mapping canonical JSON Pointers to `static`, `cited`,
  `observed:N`, or `inferred` grades, with optional inline `x-evidence`.
- Deterministic citation gate: repository confinement, line range and 16-line
  span cap, verbatim snippet, comment stripping, element-aware anchors, and
  `proposed = kept + dropped` accounting. Dropped tasks stay claimed under the
  same `claim_id` for corrected resubmission.
- `nasca` CLI (`init`, `discover`, `next`, `register-route`, `submit`,
  `assemble`, `check`, `probe`, `report`, `mcp`) and a stdio MCP server exposing
  the same service layer as `nasca_*` tools plus the `nasca_spec_repo` prompt.
- Framework adapters for Rust `axum` and Python Home Assistant views, with
  include globs, route exclusions, and a citation-gated `register-route`
  fallback.
- Live probing from explicit TOML probe plans: localhost-only by default, a
  two-flag remote lock, environment-only auth expansion, verdict
  reconciliation to `observed:N`, and sanitized requeue tasks for mismatches.
- Optional Vimanam `surface` hygiene checks through an external, configurable
  binary (`--vimanam`, `NASCA_VIMANAM_BIN`, or `PATH`), with a clean degraded
  path when no compatible binary is available.
- Deterministic `nasca report` scorecards (route coverage, drop rate, evidence
  mix, hygiene, probes) in text and JSON.
- Lean 4 models of the pure decision core with a committed differential oracle
  replayed by `cargo test --lib formal_oracle`.
- Documentation site at <https://vimanam.dev/nasca/> covering the quickstart,
  CLI and MCP reference, evidence and citations, adapters, probing, benchmarks,
  and the Lean proofs.

[Unreleased]: https://github.com/noemaforge/nasca/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/noemaforge/nasca/releases/tag/v0.1.1
[0.1.0]: https://github.com/noemaforge/nasca/releases/tag/v0.1.0
