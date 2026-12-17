# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

<!-- v0.1.0 is tagged only locally until pushed, so these avoid tag-based links that would 404. -->
[Unreleased]: https://github.com/noemaforge/nasca/commits/main
[0.1.0]: https://vimanam.dev/nasca/release-notes/v0-1-0/
