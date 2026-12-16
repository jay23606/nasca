# Nasca

**Nasca draws the lines on the ground; Vimanam flies over them.**

Point Nasca at a codebase with no API spec. Get an **OpenAPI 3.1.0** document
where every operation, parameter, header, schema field, status code, and auth
requirement cites the `file:line` it came from — and optional live probing
upgrades fields from `cited` to `observed`.

- **Zero LLM calls in the binary.** `nasca` contains no model client and needs
  no API key. Drafting runs in your coding agent (`nexus claude`,
  `nexus codex`, `nexus opencode`) over **MCP** or **CLI**.
- **Deterministic citation gate.** Agents submit typed `DraftFragment` JSON —
  never raw OpenAPI YAML. Rust verifies every citation inside the repo root,
  drops what fails, and counts it (`proposed == kept + dropped`).
- **Evidence sidecar.** `openapi.yaml` stays clean; a JSON Pointer–indexed
  `evidence.json` records whether each element is `static`, `cited`,
  `observed(N)`, or `inferred` (descriptions only).
- **Formal trust boundary.** Pure Lean 4 proofs in `formal/` mirror the pure
  Rust core rule-for-rule, checked by a differential oracle under `cargo test`.
- **Vimanam integration.** Shells out to `vimanam 2.7.0` on `PATH` for
  structural hygiene, skill trees, and multi-commit breaking-change diffs.
  Nasca remains useful standalone when `vimanam` is absent.

## Status

Early development. See the [task board](https://github.com/users/nrynss/projects/4)
and [task index](docs/tasks.md) for the build plan.

## Documentation

- [docs/implementation.md](docs/implementation.md) — architecture and build blueprint
- [docs/tasks.md](docs/tasks.md) — phased task index
- MDX pages (quickstart, evidence and citations, adapters, probing, CLI and
  MCP, Nasca ❤️ Lean, and benchmarks) — **upcoming in P7** (not written yet;
  see `docs/tasks.md`).

## License

Apache-2.0
