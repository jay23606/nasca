# Nasca Architecture & Build Blueprint

> **Nasca draws the lines on the ground; Vimanam flies over them.**

Build-ready specification for **`github.com/noemaforge/nasca`** (crate/binary `nasca`). The project was built with an agentic Implementation/Review/Remediation loop driven from OpenCode sessions (Fireworks Nexus Auto for the Lean proofs and most of the code, with OpenCode Go models for some of the later work).

---

## 1. Overview & Design Principles

- **Goal:** Point Nasca at a codebase with no API spec and produce an **OpenAPI 3.1.0** document (`openapi.yaml`) where every operation, parameter, header, schema field, status code, and auth requirement cites the `file:line` it came from — and optional live probing upgrades fields from `cited` to `observed`.
- **Repo & crate:** `noemaforge/nasca` (crate/binary `nasca`; 0.4.0 published to crates.io).
- **Build method:** agentic Implementation/Review/Remediation loops from OpenCode (Nexus Auto for the Lean proofs and most of the code, OpenCode Go models for some of the later work).
- **Zero LLM calls in the binary:** `nasca` contains no model client and requires no API key. Reading handlers and drafting descriptions runs in the user's coding agent (`nexus claude`, `nexus codex`, `nexus opencode`) over **MCP** or **CLI**.
- **Output format:** Clean **OpenAPI 3.1.0** (`openapi.yaml`) + JSON Pointer–indexed **`evidence.json`** sidecar by default (`--inline-evidence` adds `x-evidence` extensions on request).
- **Vimanam integration:** External CLI dependency on a **configurable `vimanam` binary** (explicit `--vimanam` / MCP `vimanam` argument, else `NASCA_VIMANAM_BIN`, else `vimanam` on `PATH`; not bundled as a Rust crate dependency and no version is hardcoded — readiness is capability-probed via `vimanam surface`; current release line is 2.7.1 from `main`). Nasca remains useful standalone if `vimanam` is absent, and uses `vimanam surface` for structural hygiene (`#167`, `#238`, `#241`), skill trees (`#239`), and multi-commit breaking-change diffs (`#246`, `#209`).

---

## 2. Three-Layer Architecture & Repository Layout

```
┌───────────────────────────────────────────────────────────────────────┐
│  1. formal/  (Lean 4.37.0, pure, zero Mathlib)                        │
│     Proves trust-boundary invariants; emits formal/oracle/*.json      │
└──────────────────────────────────┬────────────────────────────────────┘
                                   │ differential oracle (cargo test)
                                   ▼
┌───────────────────────────────────────────────────────────────────────┐
│  2. nasca binary  (Rust, NO LLM calls)                                │
│     src/core/     — 100% pure, rule-for-rule mirror of Lean models    │
│     src/adapters/ — FrameworkAdapter trait (rust-axum, python-ha,     │
│                     express, fastapi, go)                            │
│     src/io/       — citation reader, SQLite WAL, YAML/JSON, probe,    │
│                     vimanam CLI runner                          │
│     src/app.rs    — shared service layer over .nasca/state.db         │
│       ├── src/cli/ — human + --json CLI (`clap`)                      │
│       └── src/mcp/ — stdio MCP server (`rmcp`, co-equal from day 1)   │
└──────────────────────────────────┬────────────────────────────────────┘
                                   │ .nasca/state.db (SQLite WAL)
                                   ▼
┌───────────────────────────────────────────────────────────────────────┐
│  3. Nexus Agent  (`nexus claude` / `codex` / `opencode`)              │
│     Connects via `nasca mcp` (or CLI `--json`)                        │
│     Built-in MCP prompt `nasca_spec_repo` + thin skills/nasca/SKILL.md│
└───────────────────────────────────────────────────────────────────────┘
```

The canonical JSON Pointer identity seam (`src/io/pointer.rs`) maps RFC 6901
pointer strings to `core::merge`'s opaque `Pointer = u64` through a
collision-checked bidirectional registry; the single canonical spelling is
defined in §5 ("Canonical JSON Pointer identity").

### Repository Tree (`noemaforge/nasca`)

```text
nasca/
├── Cargo.toml
├── README.md
├── LICENSE
├── formal/
│   ├── lean-toolchain               # leanprover/lean4:v4.37.0
│   ├── lakefile.toml
│   ├── models.toml                  # maps each Lean module to src/core/*.rs
│   ├── README.md                    # theorem table, model boundaries, audit commands
│   ├── NascaProofs.lean
│   ├── NascaProofs/
│   │   ├── Evidence.lean
│   │   ├── Citation.lean
│   │   ├── Discovery.lean
│   │   ├── Merge.lean
│   │   ├── Probe.lean
│   │   └── Audit.lean               # #print axioms for every theorem
│   ├── OracleExport/
│   │   ├── Gen.lean                 # shared input generators for the oracle
│   │   ├── EvidenceVectors.lean
│   │   ├── CitationVectors.lean
│   │   ├── DiscoveryVectors.lean
│   │   ├── MergeVectors.lean
│   │   ├── ProbeVectors.lean
│   │   └── Main.lean                # `lake exe oracle` -> formal/oracle/*.json
│   └── oracle/
│       ├── Evidence.json
│       ├── Citation.json
│       ├── Discovery.json
│       ├── Merge.json
│       └── Probe.json
├── scripts/formal/
│   ├── check-axiom-audit.sh
│   ├── check-oracle.sh
│   └── check-model-drift.py
├── src/
│   ├── main.rs
│   ├── lib.rs
│   ├── app.rs                       # shared service layer backing CLI & MCP
│   ├── core/                        # 100% pure: zero I/O, zero HTTP, zero fs
│   │   ├── mod.rs
│   │   ├── evidence.rs
│   │   ├── citation.rs
│   │   ├── discovery.rs
│   │   ├── fragment.rs              # typed DraftFragment contract + validation
│   │   ├── merge.rs
│   │   ├── probe.rs
│   │   └── formal_oracle.rs         # replays formal/oracle/*.json under cargo test
│   ├── adapters/
│   │   ├── mod.rs                   # FrameworkAdapter trait + registry
│   │   ├── rust_axum.rs             # Kindread / axum + serde
│   │   ├── python_ha.rs             # Home Assistant / aiohttp HomeAssistantView
│   │   ├── express.rs               # Express (JS/TS) routes, mounts, TS interfaces
│   │   ├── fastapi.rs               # FastAPI decorators, routers, Pydantic models
│   │   ├── go.rs                    # Go net/http ServeMux + chi routers, JSON structs
│   │   ├── fallback.rs              # citation-gated register-route fallback
│   │   └── glob.rs                  # std-only --include glob matching
│   ├── io/
│   │   ├── mod.rs
│   │   ├── store.rs                 # .nasca/state.db (SQLite WAL)
│   │   ├── citation_reader.rs       # repo-confined snippet & anchor checks
│   │   ├── pointer.rs               # canonical RFC 6901 pointer identity seam
│   │   ├── openapi_emit.rs          # sole OpenAPI 3.1.0 YAML + evidence.json writer
│   │   ├── vimanam.rs               # shells out to the configurable `vimanam` CLI
│   │   └── probe_runner.rs          # ordered HTTP runner + variable capture + verdict reconciliation
│   ├── cli/
│   │   ├── mod.rs
│   │   └── commands.rs
│   └── mcp/
│       ├── mod.rs
│       ├── server.rs                # rmcp stdio server + nasca_spec_repo prompt
│       └── tools.rs                 # typed tool wrappers over App
├── skills/nasca/SKILL.md            # thin skill wrapper for skill-driven agents
├── docs/                            # first-class MDX documentation
│   ├── quickstart.mdx
│   ├── evidence-and-citations.mdx
│   ├── adapters.mdx
│   ├── probing.mdx
│   ├── cli-and-mcp.mdx
│   ├── nasca-hearts-lean.mdx
│   └── benchmarks/
│       ├── kindread.mdx
│       ├── home-assistant.mdx
│       ├── express.mdx
│       ├── fastapi.mdx
│       └── go.mdx
└── site/                            # Astro Starlight site for vimanam.dev/nasca
```

---

## 3. Formal Specification First (`formal/NascaProofs/`)

Follow Vimanam's formal verification discipline:

- **Toolchain:** `formal/lean-toolchain` pinned to `leanprover/lean4:v4.37.0`.
- **No Mathlib, no Lake dependencies:** pure Lean 4 standard library only.
- **Proof hygiene:** `lake build --wfail` must pass with **zero `sorry`**, **no `native_decide`**, and every theorem verified by `#print axioms` in `Audit.lean` to depend only on standard axioms (`propext`, `Classical.choice`, `Quot.sound`).
- **Open-model-friendly proof style:** Keep Lean types finite or shallowly inductive (tables, `decide`, `omega`, shallow `List` induction). Never pull raw strings, `HashMap`, or recursive JSON ASTs into Lean proofs — Rust computes the boolean/enum facts and `src/core/` mirrors the Lean decision functions rule-for-rule.

### The Five Lean Modules

| Lean Module | Mirrors Rust | Core Model | Proved Guarantees |
|---|---|---|---|
| **`Evidence.lean`** | `src/core/evidence.rs` | `Evidence` (`inferred \| cited \| static \| observed (n : Nat)`), `ElementKind` (`operation \| param \| requestField \| responseField \| statusCode \| header \| security \| description`), `mergeEvidence`, `isAdmissible`, `applyProbe` | `merge_comm`, `merge_assoc`, `merge_idem` (join-semilattice: order-independent parallel assembly); `structural_never_inferred` (no structural element may be `inferred`); `observed_positive` (`n >= 1`); `probe_confirm_monotone`; `probe_mismatch_never_upgrades`. |
| **`Citation.lean`** | `src/core/citation.rs` | `CitationFacts` (`fileExists`, `rangeValid`, `spanWithinCap`, `snippetMatches`, `anchorMatches` : `Bool`), `SourceKind` (`llmDraft \| deterministicStatic`), `DropReason`, `verifyElement`, `filterBatch` | `kept_implies_valid` (gate soundness: nothing enters `kept` unless every citation check holds or source is `deterministicStatic`); `accounting_conservation` (`proposed.length = kept.length + dropped.length`); `citation_never_observed` (citation check alone never fabricates `observed`); `counts_perm_invariant`. |
| **`Discovery.lean`** | `src/core/discovery.rs` | Canonical `(Method, Path)` route identity, `DiscoverySource` (`adapterStatic \| agentRegistered`), `Transport` (`http \| sse \| websocket \| staticFallback`), `mergeDiscovered` | Deterministic `adapterStatic` takes precedence over `agentRegistered` without double-counting; merge is order-independent across adapters; **trust isolation**: no adapter can bypass the citation gate or emit `observed` evidence. |
| **`Merge.lean`** | `src/core/merge.rs` | Flat canonical pointer table (`pointer : Nat`, `kind : ElementKind`, `evidence : Evidence`, `refTarget : Option Nat`), `assembleSpec` | `assemble_subset_of_verified` (no fabrication: every emitted pointer traces to a verified input); `every_spec_element_has_evidence` (100% sidecar provenance coverage); `resolved_refs_closed` (every `$ref` target resolves inside `components/schemas`, no dangling pointers). |
| **`Probe.lean`** | `src/core/probe.rs` | Finite `PrimType` (`null \| bool \| int \| number \| string \| array \| object`), `ObservedPresence` (`missing \| present PrimType`), `ProbeVerdict` (`confirmed \| typeMismatch \| missingRequired \| undocumentedField \| unexpectedStatus`), `reconcile` | `mismatch_emits_task` (every non-confirmed verdict emits a requeue task); `mismatch_not_observed` (mismatches never upgrade evidence to `observed`); `confirmed_preserves_citation` (live confirmation strengthens evidence while keeping the original `file:line` citation); `confirmed_no_requeue` (clean runs terminate). |

### Differential Oracle & Drift Checks

- **`OracleExport/Main.lean`** (`lake exe oracle`): evaluates `Evidence`, `Citation`, `Discovery`, `Merge`, and `Probe` over exhaustive/representative generated inputs and writes `formal/oracle/*.json`.
- **`src/core/formal_oracle.rs`**: `cargo test --lib formal_oracle` replays every vector in `formal/oracle/*.json` through the Rust `src/core/` functions and asserts exact equality.
- **`formal/models.toml` + `scripts/formal/check-model-drift.py`**: pins hashes/fingerprints of `src/core/*.rs` against the Lean modules so any core edit flags model review.

---

## 4. Pluggable Framework Adapters (`src/adapters/`)

Nasca separates framework-specific scanning from the Lean-verified core via a clean trait modeled on Vimanam's format adapters:

```rust
pub trait FrameworkAdapter: Send + Sync {
    /// Stable adapter identifier (e.g. "rust-axum", "python-ha", "express",
    /// "fastapi", "go").
    fn id(&self) -> &'static str;

    /// Cheap auto-detection on a target repository.
    fn detect(&self, repo: &Path) -> bool;

    /// Deterministically discover Phase 1.5 shared schemas and Phase 2 routes.
    /// Defaults to `DiscoverOptions { include_tests: false, schemas: Reachable }`.
    fn discover(&self, repo: &Path, includes: &[GlobPattern]) -> Result<AdapterDiscovery> {
        self.discover_with_options(repo, includes, DiscoverOptions::default())
    }

    /// Deterministically discover schemas, routes, and exclusions with explicit
    /// options (`include_tests: bool` opts test code back into scanning;
    /// `schemas: Reachable | All` selects schema reachability for App, #90).
    /// Adapters that do not implement test-code filtering inherit the default
    /// delegation to [`Self::discover`].
    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery> {
        let _ = options;
        self.discover(repo, includes)
    }

    /// Framework symbol spellings accepted for an HTTP status code (including 200).
    fn status_symbols(&self, code: u16) -> &'static [&'static str];

    /// Return-expression markers that justify an implicit 200 OK citation.
    fn implicit_ok_markers(&self) -> &'static [&'static str];
}
```

### Path templates (issue #99)

Adapters report the **raw framework spelling** as the route path (`/users/:id`,
`/files/*rest`, `/api/raw/{id:\d+}`). That raw spelling stays the task identity
(`route:GET /users/:id`) so operation anchors keep matching the source text.
Every adapter runs the shared, pure normalizer
(`src/core/path_template.rs`, re-exported as `adapters::path_template`) over
each discovered path before enqueueing it:

| Framework spelling | Normalized template | Recorded |
|---|---|---|
| axum 0.7 / Express `:id` | `/users/{id}` | parameter `id` |
| axum 0.8 / aiohttp `{id}` | `/users/{id}` | parameter `id` |
| aiohttp `{id:\d+}` | `/users/{id}` | constraint `id -> \d+` |
| Express `:id(\d+)` | `/users/{id}` | constraint `id -> \d+` |
| Flask-style `<int:id>` | `/users/{id}` | converter `id -> int` |
| Go 1.22 / chi `{id}` | `/users/{id}` | parameter `id` |
| Go 1.22 `{path...}` | reported, not normalized | `unsupported_path_template` (wildcard) |
| axum `*rest` / `{*rest}`, Express `*` / `*name` | reported, not normalized | `unsupported_path_template` |
| Express `:id?` | reported, not normalized | `unsupported_path_template` |

Unsupported forms become [`AdapterExclusion`]s with the stable reason
`unsupported_path_template` (and the raw path), never an invented path.
Regex/converter constraints are stored on `AdapterRoute::path_constraints` and
carried into `RouteTaskPayload.path_constraints` so a drafter can express them
on the parameter schema; assembly also fills `schema.pattern` from the recorded
constraint when a matching path parameter omits it - only for regex
constraints (never converter names like `<int:id>`), only when the regex is
plausibly ECMA-262, anchored as `^(?:...)$`. Regex parameters
(`:id(\d+)`, `{id:\d+}`) are deliberately **normalized** rather than excluded:
OpenAPI can express both the template and the constraint, unlike optional
segments and wildcards. Assembly performs the actual OpenAPI path
normalization and the path-parameter enforcement described in §5; a stored
route that still carries an unsupported form is skipped and requeued there.

### Built-in v1 Adapters

1. **`rust-axum` (`src/adapters/rust_axum.rs`)** — primary target: **Kindread (`ai-ville`)**
   - **Test-code exclusion (default; issue #86):** whole-repo scanning skips Rust source under any `tests/`, `benches/`, or `examples/` directory segment, and masks token-aware `#[cfg(test)]` / `#![cfg(test)]` / `#[cfg(all(test, ...))]` items (including `mod tests { ... }` blocks, annotated functions/structs/enums with their whole outer-attribute groups, and inner attributes scoped to their enclosing module) before route, function, and serde schema scanning, and resolves out-of-line `#[cfg(test)] mod tests;` / `#[path = "..."]` module declarations (including declarations inside inline modules, with inherited `cfg(test)` and path overrides) to skip their sibling/directory module files. Skipped files and files with skipped `cfg(test)` items are recorded in `AdapterDiscovery.exclusions` as `AdapterExclusion { kind: TestCode, path, reason: "test_code" }`; they are not enqueued as excluded route tasks. `--include-tests` (MCP `include_tests: true`) scans them as before.
   - **Route discovery:** Balanced-token scanner for `.route(...)` (handles multiline calls such as `.route(\n "/api/operator/presets/{name}",\n delete(delete_operator_preset),\n)` and chained handlers like `get(get_runs).post(post_run)`), plus detection of `.fallback(...)` (`static_fallback`), `.fallback_service(...)`, `.route_service(...)`, and merged routers (`.merge(...)`). Route paths constant-fold string literals, `const`/`static` bindings, parentheses, and `concat!(...)` of literals: unqualified consts resolve lexically in the route's own file (innermost block wins) then another file; qualified `crate::`/`super::`/`self::` paths map to that module's file first (inline `mod` declarations considered, enclosing inline modules walked for `super`); otherwise equal-valued tree-wide bindings resolve, and ambiguity or any failed candidate fails closed. Unfoldable paths are reported as `dynamic_url` at `/<dynamic-url>` (including `.route_service`), invalid folded paths as `invalid_url` at `/<invalid-url>`, and hashed raw strings or raw identifiers anywhere in the path expression as `operation_anchor_unavailable`; `.route_service` keeps its `route_service` exclusion for folded paths, and `any(...)`/all-method registrations stay one `GET <path>` `unresolved_method_router` exclusion. The operation anchor resolves const path operands (a const declared in the span is compared exactly, an out-of-span one is opaque but must stay consistent with the literal chunks) so folded registrations anchor at submission.
   - **Transport classification:** Marks SSE endpoints (`Sse<...>`) as `sse`, WebSocket upgrades (`WebSocketUpgrade`) as `websocket`, and SPA/asset fallbacks as `static_fallback`.
   - **Shared schema discovery (Phase 1.5):** Scans `#[derive(..., Serialize, ...)]` / `#[derive(..., Deserialize, ...)]` structs and enums (recording `#[serde(rename = "...")]` / `#[serde(default)]` attributes), producing `schema` tasks eligible for `static` evidence. Each schema surfaces per-property `AdapterProperty` metadata keyed by effective wire name (`rust_name`, `wire_name`, `schema_type`, `required`, `nullable` for `Option<T>` that is not skipped, optional `item_type`/`type_name`, and `type_refs` collecting every named type component inside nested generics such as `Vec<Foo>`, `Option<Vec<Bar>>`, `HashMap<String, Foo>`, and tuples) alongside declaration/property spans; task/claim payloads carry it in `source_spans.property_metadata`, and schema submission anchors `rename_all` wire properties on `rust_name` while emitting the wire name.
   - **Tagged serde enum projection (issue #156):** externally tagged enums keep one property per variant key (unit `string`, newtype inner mapping, tuple `array`, struct `object`); `#[serde(tag = "...")]` exposes the tag as a required `string` and inlines struct-variant fields and resolvable newtype payloads as optional properties (never required); `#[serde(tag, content)]` exposes a required tag and optional `content` object whose referenced types are unioned; `#[serde(untagged)]` keeps the Rust variant name inventory. The flat property model over-approximates every tagged union (all variant fields allowed, none required) because the schema contract has no `oneOf`/`discriminator` element.
   - **Handler schema seeds (issue #90):** Each discovered route analyzes its handler source slice (token-aware, via the function index) and records `schema_seeds` plus `schema_seed_unknown` on `AdapterRoute`. Seeds come from `Json<T>`, `Query<T>`, `Path<T>`, tuple/`Result`/`Option`/collection wrappers in parameter and return types, and one level of direct helper resolution (callee return types plus same-file root-level `let` type annotations, e.g. `let req: JsonRpcRequest`), while skipping `State<T>` and transport wrappers. `impl IntoResponse` and concrete `Response`/`axum::response::Response` bodies are inspected: leading type paths in `Json(Foo{..})`, turbofish `Json::<Foo>(..)`, root-level `let x: Foo` annotations, and same-file helper calls are seeded; only inline `json!`/string/number/bool/array literals (and resolvable locals) are known no-schema, while unresolved payload expressions, unresolved helper bodies, or missing/inline handlers mark `schema_seed_unknown` and fail open.
   - **Status & OK markers:** `StatusCode::OK`, `StatusCode::CREATED`, `StatusCode::NO_CONTENT`, `StatusCode::BAD_REQUEST`, `StatusCode::UNAUTHORIZED`, `StatusCode::FORBIDDEN`, `StatusCode::NOT_FOUND`, `StatusCode::CONFLICT`, `StatusCode::UNPROCESSABLE_ENTITY`, `StatusCode::INTERNAL_SERVER_ERROR`, etc.; implicit `200` markers `Json(`, `IntoResponse`, `(StatusCode::OK`.

2. **`python-ha` (`src/adapters/python_ha.rs`)** — primary target: **Home Assistant (`home-assistant/core`)**
   - **Test-code exclusion (default; issue #86):** skips `.py` files under any `tests/` directory segment and files named `test_*.py`, `*_test.py`, or `conftest.py`, recording each as `AdapterExclusion { kind: TestCode, path, reason: "test_code" }`. `--include-tests` / `include_tests: true` scans them as before.
   - **Scoped scanning:** Respects `--include` globs (e.g. `homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**`) so huge monorepos don't scan 2,000 unrelated integrations.
   - **Route discovery:** Scans `class *View(HomeAssistantView):` subclasses, extracting `url`, `extra_urls`, `requires_auth` (default `True`), and `async def get|post|put|patch|delete` methods, classifying `HomeAssistantWebSocket` / `/api/websocket` as `websocket` and `camera_proxy` binary responses as `http` (non-JSON media type). `url` also folds module-level string constants, concatenations, and simple f-strings, following repo-local imports even when the imported module is out of include scope (a repo-local `homeassistant/const.py` takes precedence; the built-in `homeassistant.const` `URL_API*` table is used only for names no repo-local module defines). Every declared method is emitted; multi-method views and folded-constant URLs use a capped handler/URL citation verified against the enclosing class block instead of failing as `operation_citation_exceeds_span_cap`. Multiple genuinely dynamic-URL views get distinct per-view exclusion paths (`/<dynamic-url>/<ViewClass>`).
   - **Shared schema discovery (Phase 1.5):** Scans `TypedDict`, `@dataclass`, and `vol.Schema`/`probatio.Schema` helper definitions inside the included components (with `probatio.All`/`Any`/nested `Schema` wrappers around dict literals unwrapped), surfacing per-property `AdapterProperty` metadata keyed by wire name (`rust_name == wire_name` for Python) alongside declaration/property spans. Annotation metadata carries `type_refs` through nested generics (`list[Foo]`, `Optional[list[Bar]]`, `dict[str, Foo]`, unions, and all top-level `tuple[...]`/`Tuple[...]` elements). Each view handler records `schema_seeds` from parameter/return annotations (including defaulted parameters and quoted forward references; framework/transport types such as `web.Request`/`web.Response` filtered out and `list[...]`/`Optional[...]` unwrapped to the payload type), return annotations of top-level/class functions called from handler bodies, and annotated local variables; a handler with no annotations at all is marked `schema_seed_unknown` so reachable discovery fails open.
   - **Status & OK markers:** `HTTPStatus.OK`, `HTTPStatus.CREATED`, `HTTPStatus.BAD_REQUEST`, `HTTPStatus.UNAUTHORIZED`, `HTTPStatus.FORBIDDEN`, `HTTPStatus.NOT_FOUND`, `HTTPStatus.UNPROCESSABLE_ENTITY`, `HTTPStatus.INTERNAL_SERVER_ERROR`, etc.; implicit `200` markers `self.json(`, `self.json_message(`, `web.Response(`.

   - **Type metadata is the source of truth for schema type checking (issue #89):** the `AdapterProperty` metadata comes from the adapter's Rust/Python type mapping (`String`/`&str`/`Uuid`/chrono → `string`, integers → `integer`, `f32`/`f64` → `number`, `bool` → `boolean`, `Vec<T>`/`HashSet<T>` → `array`, `HashMap<_,_>` → `object`, `Option<T>`/`#[serde(default)]` → not required, Python annotations `str`/`int`/`float`/`bool`/`list[...]`/`dict[...]`/`Optional[...]` where present). Named/generic references (`type_name`) and unmatched flattened/unknown properties are skipped as unknown.

3. **`express` (`src/adapters/express.rs`)** — JavaScript/TypeScript Express apps
   - **Detection:** bounded walk (256 files, depth 8, 1 MB) for `package.json` containing `"express"`/`"@types/express"` or JS/TS files importing/requiring `express` or containing an `express`/`Router` token plus a route-call-shaped method.
   - **Test-code exclusion (default; issue #86):** skips JS/TS files under `tests/`, `test/`, or `__tests__/` directory segments and files whose names contain `.test.` or `.spec.`, recording each as `AdapterExclusion { kind: TestCode, path, reason: "test_code" }`; `--include-tests` scans them. Hidden names plus `target`, `node_modules`, `vendor`, `__pycache__`, `.venv`, `dist`, `build`, `coverage`, and `__mocks__` are skipped by detection and discovery.
   - **Lexical scanner:** std-only token-aware scanning over `.js`/`.jsx`/`.mjs`/`.cjs`/`.ts`/`.tsx`/`.mts`/`.cts` that skips `//` and `/* ... */` comments, single/double-quoted strings, template literals (with `${...}` expressions treated as opaque nesting), and recognizable regex literals while preserving byte offsets and balanced delimiters. No JS parser dependency.
   - **Route discovery:** method calls `.get`/`.post`/`.put`/`.patch`/`.delete`/`.head`/`.options` on in-file router variables (`express()`, `express.Router()`, `Router()`, `require('express')()`, `require('express').Router()`); chained `app.route('/x').get(h).post(h)` is supported and `.all(...)` expands to the seven standard methods in deterministic order. `app.use('/prefix', router)` / `router.use('/prefix', sub)` / `app.use(router)` mounts (including nested mounts and multiple mount prefixes per router) join prefixes onto route paths. Cross-file mounts resolve through static import/export bindings: named/default/CommonJS exports, `require('./routes')` with Node extension order, and router factories that statically return a router (including nested mounts across files). Unresolvable mounts (missing module, dynamic prefix, computed factory, ambiguous export) emit a `mounted_router_unresolved` exclusion for the known prefix, and an exported router with no resolved mount prefix is never emitted at the root; the adapter never guesses a prefix.
   - **Paths and transport:** static single/double/template-literal paths; dynamic templates and computed expressions emit `dynamic_url` on `/<dynamic-url>`; regex-literal paths emit `unsupported_path` on `/<unsupported-path>`; invalid/missing paths emit `invalid_url`/`missing_path`. Every discovered route has transport `http` (no SSE/websocket classification).
   - **Handler citations:** same-file `function h`, `async function h`, `function* h`, and `const/let/var h = async (...) => ...`/function-expression declarations are resolved and cited; inline/imported/unresolved handlers fall back to the operation citation (inline handler bodies are still analyzed for schema seeds).
   - **Shared schema discovery (Phase 1.5):** TypeScript `interface X { ... }` and `type X = { ... }` declarations with `AdapterProperty` metadata keyed by name (`rust_name == wire_name`, mapped `string`/`number`/`boolean`/`array`/`object`/`null`, optional `?` and `| undefined`/`| null` via `required`, array `item_type`, named `type_name`/`type_refs`), declaration and per-property spans within the 16-line cap, `extends` inheritance merging, dedupe by name in sorted file order, and sorted output. String/numeric literal-union aliases map to `string`/`number`, alias chains resolve to a fixed point, and cycles clear dangling `type_name`/`type_refs` (literal values are not enumerated; the contract has no enum field). Handler seeds are inferred for inline handlers from `Request<Params, ResBody, ReqBody, Query>`/`Response<Body>` generics (with `req.body`/`query`/`params` members modeled), receiver-aware response writes (`res.json`/`send`/`end`/`sendStatus`/`redirect`/`sendFile`/`write`, including chained/optional/bracket forms), `as` assertions, class-typed values (fields, constructors, destructuring, imported/cross-file declaring types), typed locals, and called-function returns; anything unresolved sets `schema_seed_unknown` so reachable selection fails open, while a fully analyzed literal-response handler is known with no seeds. JSDoc `@typedef` and runtime validators (zod/joi/express-validator) are not interpreted.
   - **Status & OK markers:** `status_symbols(code)` returns an empty slice (Express statuses are numeric `res.status(404)` and numeric literals already anchor); implicit `200` markers are `res.json(`, `res.send(`, `res.status(200)`, `res.end(`, and `res.sendStatus(200)`.

4. **`fastapi` (`src/adapters/fastapi.rs`)** — FastAPI Python applications
   - **Detection:** bounded walk (256 files, depth 8, 1 MB) for `pyproject.toml`/`setup.py`/`setup.cfg`/`Pipfile`/`poetry.lock`/`requirements*.txt` mentioning `fastapi`, or `.py` files importing `fastapi`, declaring `APIRouter(`/`include_router(`, or using `@app.get(`-style decorators.
   - **Test-code exclusion (default; issue #86):** skips `.py` files under any `tests/` directory segment and files named `test_*.py`, `*_test.py`, or `conftest.py`, recording each as `AdapterExclusion { kind: TestCode, path, reason: "test_code" }`; `--include-tests` scans them.
   - **Route discovery:** token-aware masking of comments/strings/docstrings, then `@<owner>.<method>(...)` decorators for the seven HTTP methods, `api_route(path, methods=[...])` with static method lists, and `APIRouter(prefix=...)` / `include_router(child, prefix=...)` prefix composition (nested, cross-file through static imports, in FastAPI's order). Prefixes resolve from literals, dotted constants bound to exactly one string literal (e.g. `settings.API_V1_STR`), or static f-strings; a `name = factory(...)` binding follows the factory's unambiguous static `return`; dynamic or ambiguous prefixes and unmounted routers fail closed as `router_prefix_unresolved` exclusions, computed decorator paths as `dynamic_url`, websocket decorators as `websocket_route`. Decorator path expressions resolve literals, dotted constants, and static f-strings through the tree-wide constant index, but any name bound locally anywhere in the file shadows a module constant and keeps the path dynamic.
   - **App metadata seed (issue #135):** `FastAPI(title=..., version=...)` (`fastapi.FastAPI`, annotated and variable bindings too) resolves literal, uniquely bound dotted constant (`__version__`, `settings.TITLE`) and static f-string values through the tree-wide constant index; dynamic, blank (`title=""`, `title=None`) or ambiguous values are dropped and disagreeing declarations cancel. `AdapterDiscovery.title`/`.version` carry the seeds; `App::discover` persists them into `meta.spec_title`/`meta.spec_version` only when empty (a blank persisted value counts as empty and is repaired), so assemble precedence is explicit flag > persisted meta > fresh seed > default (`assemble --title`/`--api-version` always win, and rediscovery never clobbers a persisted value). `DiscoverSummary.title`/`.version` report the seeds.
   - **Hidden operations (issue #135):** `include_in_schema=False` on a decorator, `add_api_route`/`add_route`, `APIRouter(...)`/`FastAPI(...)`, or `include_router(...)` (ANDed along the mount path, as FastAPI does) turns the route into a `hidden_from_schema` exclusion instead of a task. For decorator routes the default `True` still emits; visible `add_api_route`/`add_route` registrations produce neither a task nor an exclusion.
   - **Handler facts:** signature parsing extracts parameter annotations/defaults, `Depends`/`Security` dependencies, `Query`/`Path`/`Header`/`Cookie`/`Body` wrappers, `response_model`, `responses` models and return annotations. They surface as `schema_seeds` (with `schema_seed_unknown` for unannotated handlers), `nearby_schema_spans` for referenced Pydantic models, `SecurityHint { requires_auth }` from auth-guard heuristics, and `path_constraints` from `Path(..., pattern=...)`. `Annotated[...]` aliases expand per file and across files when identical.
   - **Shared schema discovery (Phase 1.5):** Pydantic `BaseModel`/`SQLModel` classes (origin resolved transitively through base classes, inherited fields merged, own fields win) with per-property `AdapterProperty` metadata keyed by wire name (`rust_name`, `wire_name` from `Field(alias=...)`, `schema_type`, `required` false for `Optional`/defaults, `nullable`, `item_type`, `type_name`, `type_refs`); `Enum` classes project members as string properties. `alias_generator`, validators, computed fields and generic model specialization are not interpreted.
   - **Status & OK markers:** `status.HTTP_200_OK`, `status.HTTP_201_CREATED`, `status.HTTP_404_NOT_FOUND`, etc.; implicit `200` markers `JSONResponse(`, `ORJSONResponse(`, `PlainTextResponse(`, `Response(`, `return {`, `return [`, and `return`.

5. **`go` (`src/adapters/go.rs`)** — Go `net/http` and `chi` applications
   - **Detection:** bounded walk (256 files, depth 8, 1 MB) for a `go.mod` requiring `github.com/go-chi/chi`, or `.go` files importing `net/http` or `github.com/go-chi/chi` (comments masked first).
   - **Test-code exclusion (default; issue #86):** skips `*_test.go` files and `.go` files under any `testdata/` directory segment, recording each as `AdapterExclusion { kind: TestCode, path, reason: "test_code" }`; `--include-tests` scans them.
   - **Route discovery:** token-aware masking of comments, interpreted/raw strings and runes, then `mux.HandleFunc`/`mux.Handle` and `http.HandleFunc`/`http.Handle` on `http.NewServeMux()` (Go 1.22 method patterns `"GET /x/{id}"`, method-less patterns as one `GET` operation, host patterns as `unsupported_path`), plus chi `r.Get`/`Post`/`Put`/`Patch`/`Delete`/`Head`/`Options` (the seven standard methods Nasca models; `CONNECT`/`TRACE` are skipped), `r.Handle`/`HandleFunc`, and `r.Method("GET", path, h)`. `r.Route("/x", func(r chi.Router) { ... })` (or a named callback) composes a prefix, `r.Group` inherits it, and `r.Mount("/api", sub)` mounts another router. Prefixes resolve through same-file closure parameters, package-level router variables, statically returning router factories and static imports across files; dynamic/invalid prefixes and unresolved mounts fail closed as `mounted_router_unresolved`/`dynamic_url` exclusions (never rooted), and prefix-cap truncation is reported as `mount_prefix_limit_exceeded`/`mount_prefix_budget_exhausted`. A `.Get`/`.Handle`/`.Method` call is a registration only when its receiver resolves to a router. Dynamic/computed path arguments emit `dynamic_url`, invalid ones `invalid_url`/`missing_path`, and wildcard/`{$}` forms `unsupported_path_template`.
   - **Handler facts (issue #152):** handler expressions resolve to the declaration actually passed to the registration: a method value `s.publish` resolves through the receiver's declared type (enclosing method receiver, parameter, or local composite literal) to the matching method — never to a same-named method on another type; a bare identifier resolves as a local variable/parameter first, tracing its initializer through wrapper calls (`http.HandlerFunc(h)`, middleware) and, for parameters, the arguments at its call sites (restricted to the declaration's package directory and name; named functions only, so a parameter of an inline func literal is not traced and fails closed), including multi-value assignments (`create, err := f(...)`) through the callee's matching return expression; imported package selectors (`api.Get`) only search that package. A wrapper's return expression is evaluated with the current call's arguments substituted for its parameters (reused middleware resolves each call site independently), and a wrapper returning a closure that delegates to a captured handler argument traces that argument and merges the closure body's own decode/encode seeds; handler signatures recognize unnamed parameters and true local type aliases (single or grouped `type` declarations such as `type RW = ...`, not defined types `type RW ...`, with an alias's package qualifier resolved against the defining file's imports), require a `*http.Request` parameter and `net/http` imports, and handler-signature functions that return a handler are traced as factories. Inline closures fall back to the operation citation while their bodies are still analyzed for schema seeds; an unresolved handler expression falls back with `schema_seed_unknown`, and a resolved handler can still set `schema_seed_unknown` when a decode/encode target type is unknown. Resolution fails closed for promoted methods through embedded structs, method chains, cross-package receiver method values, package-level `var handler = http.HandlerFunc(f)`, named-result factories with naked returns, generic functions/methods (bare or instantiated), middleware closures that do not directly reference a captured handler parameter (including a wrapper-body intermediate variable outside the closure, while a closure-local `h := next` alias still resolves), and non-ASCII identifiers in handler names or parameters; control-header short declarations (including labels, function-literal/composite-literal headers, and select/switch case clauses) are scoped to their statement or clause, plain assignments in control headers update the outer variable, case-clause body declarations stay within their clause, plain writes in loop bodies, case bodies, plain blocks or else-if headers are treated as executed for later uses even when the region may run zero times (only `if`/`else` branch bodies are conditional; a write after `break`/`return` also propagates), a write inside a func literal propagates only when every enclosing literal is an immediately invoked `func() { ... }()` that is not the operand of `defer`/`go` (deferred, goroutine, stored, returned and callback literals keep the write local, even when a callback is called synchronously), a parenthesized IIFE `(func() { ... })()` is treated as non-synchronous, and `for ... range` loop bodies are scanned for bindings; selector assignments (`s.handler = ...`) are not local bindings, and writes through pointer/index aliases of a handler local are not tracked. JSON body decode/encode calls (`json.NewDecoder(r.Body).Decode(&req)`, `json.Unmarshal`, `render.Bind`, `json.NewEncoder(w).Encode(resp)`, `render.Render`/`JSON`) seed `schema_seeds` from local variable types (qualified types reduce to their unqualified schema name), with `schema_seed_unknown` when a target type cannot be determined. Query (`r.URL.Query().Get`), header (`r.Header.Get`) and path parameter reads stay visible in the cited handler source; the task payload has no parameter field.
   - **Shared schema discovery (Phase 1.5, issue #151):** `type X struct { ... }` declarations with per-property `AdapterProperty` metadata keyed by the effective `json` tag name (or Go field name): `rust_name` is the Go field, `wire_name` the tag name, `schema_type` maps Go scalars/`time.Time`/`uuid.UUID`/slices/maps/pointers, `required` is false for `omitempty` or pointer fields, `nullable` for pointers, `item_type` for arrays, and `type_name`/`type_refs` for named struct references. A multi-name field line (`Slots, PerMinute int`) emits one property per declared name sharing the type and tag (a shared explicit tag collapses to the last declared name); unexported fields are skipped unless a `json` tag names them explicitly; a field whose type is a (pointer/slice of a) nested anonymous struct keeps only its own brace-depth-zero `json` tag (inner field tags never leak onto the outer field, and an untagged outer field keeps its Go field name). Struct tags are recognized only as raw backtick strings (interpreted-string tags are ignored). Embedded structs are inlined when discovered in the same run (own fields win, cycles cut); `json:"-"` fields are skipped; schemas dedupe by name in sorted file order and sort by name.
   - **Status & OK markers:** `http.StatusOK`, `http.StatusCreated`, `http.StatusBadRequest`, `http.StatusNotFound`, `http.StatusInternalServerError`, etc.; implicit `200` markers `w.Write(`, `json.NewEncoder(`, `json.Marshal(`, `io.WriteString(w,`, `fmt.Fprint(w,`, `render.Render(`, `render.JSON(`, `render.Respond(`, `render.RenderList(`, `pprof.Handler(`, `pprof.Index`, `pprof.Profile`, `pprof.Symbol`, `pprof.Cmdline`, `pprof.Trace`, and `expvar.Handler(`.

6. **Schema reachability (issue #90):** `discover --schemas reachable|all` (CLI) and `nasca_discover.schemas` (MCP, `"reachable"` default; any other value is `invalid_arguments`). In `reachable` mode App seeds the transitive, cycle-safe closure of discovered schemas from all route `schema_seeds` over `AdapterSchema::referenced_schemas()` (derived from `AdapterProperty::type_refs` and `type_name`). If any route has `schema_seed_unknown`, reachable mode fails open to keeping every discovered schema and reports `schema_fallback_all: true`, `unknown_seed_routes`, and a warning in human output (never silently missing route `$ref`s). Unreachable schema tasks are still stored as visible `TaskKind::Schema` rows with `status = excluded` and `SchemaTaskPayload.excluded_reason = "unreachable_schema"`; `discover --schemas all` re-enables previously parked rows to `pending` (completed/claimed rows are preserved). `DiscoverSummary` reports `schemas_discovered`, `schemas_reachable`, `schemas_parked`, `schemas_enqueued` (reachable count), `schema_selection`, `schema_fallback_all`, and `unknown_seed_routes`; reachable/parked counts are computed from stored schema task statuses after the discovery transaction so preserved done/claimed rows are not miscounted or tagged with a stale `excluded_reason`. `report` adds `schema_coverage` (`total`, `done`, `pending`, `claimed`, `excluded`, `reachable`, `parked`, `excluded_reasons`).

7. **Fallback (`nasca_register_route` / `nasca register-route`)**
   - Always available for frameworks without a built-in adapter (Next.js, Django, Flask, Spring, Rails) or dynamically computed routes. Requires a valid code citation and never overrides an identical `(Method, Path)` already discovered by a deterministic adapter (`Discovery.lean`); existing routes are checked against fresh adapter discovery merged with stored route tasks, and duplicate agent registrations are rejected (see §7).

---

## 5. `DraftFragment` Contract & Deterministic Citation Gate

**Models never write raw OpenAPI 3.1 YAML.** Agents submit a typed `DraftFragment` JSON payload; `nasca` verifies every citation deterministically and Rust (`src/io/openapi_emit.rs`) is the sole emitter of OpenAPI 3.1.0 YAML.

### `DraftFragment` JSON Contract (two variants)

#### Variant A: `schema` (Phase 1.5 — shared `components/schemas`)

```json
{
  "kind": "schema",
  "task_id": "schema:RunSummary",
  "name": "RunSummary",
  "source_kind": "deterministic_static",
  "citation": {
    "file": "sim/src/domain.rs",
    "start_line": 120,
    "end_line": 132,
    "snippet": "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}"
  },
  "description": "Summary metadata for a simulation run.",
  "properties": {
    "id": {
      "schema_type": "string",
      "required": true,
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 121,
        "end_line": 121,
        "snippet": "    pub id: String,"
      }
    },
    "seed": {
      "schema_type": "integer",
      "required": true,
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 122,
        "end_line": 122,
        "snippet": "    pub seed: u64,"
      }
    }
  }
}
```

#### Variant B: `route` (Phase 2 — per-operation fragment referencing schemas via `$ref`)

```json
{
  "kind": "route",
  "task_id": "route:POST /api/runs",
  "method": "POST",
  "path": "/api/runs",
  "transport": "http",
  "operation_citation": {
    "file": "sim/src/server.rs",
    "start_line": 334,
    "end_line": 334,
    "snippet": ".route(\"/api/runs\", get(get_runs).post(post_run))"
  },
  "handler_citation": {
    "file": "sim/src/server.rs",
    "start_line": 480,
    "end_line": 484,
    "snippet": "async fn post_run(\n    State(state): State<AppState>,\n    Json(req): Json<CreateRunRequest>,\n) -> Result<(StatusCode, Json<RunSummary>), Response>"
  },
  "summary": "Create a new simulation run.",
  "security": {
    "scheme": "bearer",
    "name": "operatorPasscode",
    "citation": {
      "file": "sim/src/server.rs",
      "start_line": 485,
      "end_line": 487,
      "snippet": "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
    }
  },
  "parameters": [],
  "request_body": {
    "content_type": "application/json",
    "schema_ref": "CreateRunRequest",
    "citation": {
      "file": "sim/src/server.rs",
      "start_line": 482,
      "end_line": 482,
      "snippet": "    Json(req): Json<CreateRunRequest>,"
    }
  },
  "responses": {
    "201": {
      "content_type": "application/json",
      "schema_ref": "RunSummary",
      "headers": {},
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 505,
        "end_line": 505,
        "snippet": "Ok((StatusCode::CREATED, Json(summary)))"
      }
    }
  }
}
```

*(Inline object fields are also permitted on `request_body` / `responses` when no shared struct exists — e.g., `serde_json::json!{}` or Python dict literals — with each property carrying its own `citation`, verified as `cited` rather than `static`. A `request_body` must pick exactly one shape: `schema_ref` **or** non-empty inline properties, never both and never neither; a response may pick either shape (never both) or have neither for a status-only entry.)*

*A route `security` requirement may also carry an optional `"header_name"` string (for `api_key` schemes) naming the header that carries the key, e.g. `"header_name": "X-API-Key"`; when absent, the emitter falls back to the scheme `name` as the OpenAPI `apiKey` header name.*

### Path templates and path parameters (issue #99)

OpenAPI 3.1 requires every `{name}` in a path template to have exactly one
matching `in: path`, `required: true` parameter, and forbids an `in: path`
parameter the template does not declare. Nasca enforces this on the path it
actually emits:

- **Raw identity, normalized emission.** A route task keeps the adapter's raw
  spelling (`route:GET /users/:id`, `:id(\d+)`, ...) so the operation citation
  still anchors on the source declaration. Assembly normalizes the path with
  the shared `core::path_template` normalizer (`/users/:id` -> `/users/{id}`,
  `{id:\d+}` -> `{id}` recording the regex, `:id(\d+)` -> `{id}`) and remaps
  the stored kept-element pointers from the raw operation base to the
  normalized base, so `evidence.json` pointers match the emitted
  `openapi.yaml`. `RouteFragment.task_id` is rewritten to the normalized
  `route:METHOD /path` for emission only; the canonical task row, requeue
  finding `task_id`, and `target_key` keep the raw spelling.
- **One behaviour: skip + requeue, never emit an invalid pair.** A route whose
  template variables and `in: path` parameters disagree is omitted from
  `paths` and its canonical task is requeued through the same hygiene-requeue
  mechanism as other findings (one `requeue:<target_key>` row, terminal rows
  reopened, payload seeded with the canonical route span so the agent can cite
  it). `openapi.yaml` therefore only ever contains valid path/parameter pairs.
  `--strict` continues to govern stale citations only; path findings always
  skip and requeue.
- **Finding codes:** `missing-path-parameter` (template variable with no
  parameter; detail includes any recorded source regex), `undeclared-path-parameter`
  (`in: path` parameter absent from the template), `duplicate-path-parameter`
  (same name declared more than once), `unsupported-path-template`
  (wildcard/optional form), and `duplicate-path-template` (two stored routes
  normalize to the same `METHOD /path`; all colliding tasks are requeued and
  none is emitted). The requeue payload's `pointer` is the stored fragment's
  raw operation base, `element_kind` is `param` (or `operation` for the
  template findings), and `hygiene_finding` carries the code.
- **Auto-supply and coercion.** A matching parameter the fragment already
  declares is consumed by name (no synthetic parameter is invented). An
  `in: path` parameter drafted `required: false` is coerced to `true`
  (OpenAPI requires it) rather than flagged, and a recorded regex constraint
  fills the parameter's `schema.pattern` when the draft omits it.
- **Second line of defence in the emitter.** `openapi_emit::emit` rejects an
  unnormalized path (`UnnormalizedPath`), an unexpressible form
  (`UnsupportedPathTemplate`), and any remaining parameter mismatch
  (`PathParameterMismatch`), so no caller can write an invalid combination.
- **Exemption:** the canonical axum static fallback (`transport =
  static_fallback`, path `/*`) emits under `x-static-fallback`, not `paths`,
  and is not subject to path-parameter rules.

### Citation Gate Rules (`src/io/citation_reader.rs`)

1. **Repo confinement:** Reject absolute paths, `..` traversal, and symlinks resolving outside `repo_root`.
2. **Range & anti-gaming span cap:** Require `1 <= start_line <= end_line <= total_lines` and `end_line - start_line <= 15` (so a model cannot cite an entire 300-line handler to smuggle a substring match).
3. **Snippet normalization:** Trim trailing whitespace per line and compare `[start_line..=end_line]` verbatim against `citation.snippet`.
4. **Comment stripping:** Strip `//` and `#` line comments before running anchor checks so field names mentioned in comments never pass as code evidence.
5. **Element-aware anchor checks:**
   - **`Operation`:** Matches the discovered router declaration or canonical route path/method.
   - **`Field` / `Parameter` / `Header`:** Identifier-boundary regex (`\b<ident>\b`), also accepting explicit serialization renames (`#[serde(rename = "<name>")]` or Python dict key strings `"<name>"` in key position). A request-body `$ref` target is identifier-anchored at its extraction site; a response `$ref` rides on its status element, whose citation anchors as a status code.
   - **`StatusCode`:**
     - **`200`:** May cite either an explicit `200`/status symbol **or** an adapter `implicit_ok_marker` (`Json(`, `self.json(`, etc.).
     - **Non-`200` (`201`, `204`, `400`, `401`, `404`, `422`, ...):** MUST match the numeric literal OR an adapter-declared symbol (`StatusCode::NOT_FOUND`, `HTTPStatus.NOT_FOUND`, etc.).
   - **`Security`:** Matches cited auth guard, middleware call, or `requires_auth` declaration; `nasca assemble` lifts verified schemes into `components.securitySchemes`.
   - **`Description`:** Permitted with `Evidence::Inferred` **only** when attached to a parent element that passed verification.

Every failed element is dropped, logged to `.nasca/state.db` (`drops` table) with its exact `DropReason`, and returned immediately in the tool/CLI response so the agent sees what failed and why.

**Deterministic-static structural exemption is limited to adapter-declared elements (issue #131).** A schema fragment whose claimed task payload says `deterministic_static` keeps `static` evidence for a structural element only when the adapter declared it: the schema declaration itself, or a property whose effective wire name appears in the payload's `property_spans` / `property_metadata` (direct top-level properties and their `/items` chain). A drafted property the adapter did not declare -- an invented field, a nested inline field, or an external `#[serde(flatten)]` shape the adapter could not resolve -- is presented to the gate as an ordinary LLM draft: all five rules apply, anchor included, and a failure drops it with the normal `DropReason`. Property metadata is flat per top-level property, so a **nested inline field** is never adapter-declared: under a container `rename_all` rule its pointer uses the wire name while the Rust declaration line carries the field identifier, so the nested field must cite a span that contains its wire name (or an explicit `#[serde(rename = "<wire>")]` attribute) or it is dropped with `anchorMismatch`. A declared element keeps the exemption only while rules 1-4 hold (file, range, span cap, snippet); a structurally invalid citation is gated the same way as a draft. The core Lean rule (`verifyElement` in `formal/NascaProofs/Citation.lean`) is unchanged: `submit` decides the source kind per element, it does not change the model.

### Report-only schema type checking (issue #89, Phase 1)

For `deterministic_static` schema fragments, `App::submit_fragment` compares the drafted `SchemaFragment.properties` (by effective wire name) against the claimed canonical schema task payload's `source_spans.property_metadata`. A property is flagged when its drafted `schema_type` differs from the adapter's mapped source type or when drafted `required` differs from the adapter's source requiredness (`Option<T>` and `#[serde(default)]`/`skip*` are not required). For a named/generic `type_name` (custom/unknown/generic types), only the type diff is skipped as unknown: requiredness is still compared, so `Option<NamedType>` drafted `required: true` or a required named field drafted `required: false` reports a required-only mismatch. Properties with no metadata entry (for example an external `#[serde(flatten)]` shape) are skipped entirely. No property is dropped or rewritten.

Each mismatch is a report-only `TypeMismatch { schema, property, pointer, source_type, drafted_type, source_required, drafted_required }` returned in `SubmitResult.type_mismatches` (omitted from JSON when empty) and classified as `type`, `required`, or `type_and_required`. `source_type`/`drafted_type` are omitted for unknown named-type compared only on requiredness (omitted as JSON options). When any mismatch exists, submit atomically enqueues (or reopens) one pending `requeue:<schema>` task in the same transaction as the fragment upsert, drop appends, and task status/lease update, via the hygiene-requeue helper with `reason` and `hygiene_finding` both `"type-mismatch"`, pointer `/components/schemas/<name>/properties/<wire>`, `element_kind = requestField`, `expected` = source type (or `required=<bool>` when the type is unknown), `observed` = drafted type (or `required=<bool>`), and the requiredness difference in `detail`; the canonical schema submission still completes normally, and a commit failure rolls back fragment, drops, task status, and requeue together. `App::type_mismatch_findings` re-derives the same findings read-only from stored verified schema fragments plus canonical task metadata; `App::check` appends them to ready vimanam findings, and `App::report` exposes `type_mismatches { total, by_schema, by_kind, examples }`. No Lean model or oracle vector changes are needed in Phase 1.

### Report-only semantic checks (issue #101)

Four further deterministic, report-only checks run on the same submission path (`src/semantic_checks/`), never dropping or rewriting an element and never changing a gate decision:

- **Nullability** (`nullability-mismatch`): compares `PropertyDraft.nullable` (or `schema_type: null`) with `AdapterProperty.nullable`. Adapters record nullability from Rust `Option<T>` (unless `skip`/`skip_serializing_if` would omit the value instead of serializing `null`), Python `Optional[...]`/`T | None`/`Union[..., None]`, and TypeScript `T | null` (`T | undefined` is optionality only). It only compares top-level properties with metadata, and only when `required` already agrees, because #89 reports the requiredness difference at the same pointer.
- **Serialization renames** (`rename-mismatch`): the adapter metadata map is keyed by effective wire name and records `rust_name`. A draft that uses a declaration name whose wire name differs is mechanical (`error`); a draft that uses a third spelling, or a wire name with no metadata entry and no citable token in the comment-stripped cited snippet, is a `review` finding (a container `rename_all` rule may explain it, but cannot be verified without metadata).
- **Status codes** (`status-code-mismatch`): reads the handler body from the cited source file (bounded to 400 lines; balanced braces for Rust/JavaScript, dedent for Python), collects adapter status symbols, explicit numeric statuses after a `status` marker, and implicit-200 markers, then compares them with the drafted response keys. A return-position handler status the draft omits is `error` (a non-return mention is `review`); a documented 2xx the handler never returns, an `NXX`/`default` key hiding an exact code, and an empty response entry (when the handler shows a body) are `review`. Error statuses are never reported as unsupported (extractors, guards, and middleware produce them outside the handler body), and a handler with no explicit evidence is skipped.
- **Request/response swaps** (`request-response-swap`): reports a request body `$ref` shared with a response of the same operation, identical inline field sets, or a `Serialize`-only request `$ref` / `Deserialize`-only response `$ref`. All are `review`: an echoed request schema is legal.

Findings carry `kind`, `confidence` (`error`/`review`), `task_id`, `target_key`, `pointer`, `element_kind`, `detail`, and optional `expected`/`observed`. `SubmitResult.semantic_findings` returns them (omitted from JSON when empty), and submit enqueues/reopens the same `requeue:<target_key>` rows as #89 in the same transaction. Stored derived findings feed `App::semantic_hygiene_findings` (used by `App::check`) and `App::report.semantic_findings { total, by_kind, by_task, examples }`. `PropertyDraft.nullable` is an optional contract field (default `false`, omitted from JSON); assembly collects nullable pointers and the emitter writes JSON Schema 2020-12 `type: ["<type>", "null"]`, never `nullable: true`. No Lean model or oracle vector changes are needed while the checks stay report-only.

### Re-verification against the working tree (issue #84)

A fragment's verification provenance is recorded when it is stored: each
`verified_fragments` row carries `verified_commit` (git `HEAD` at submission),
`nasca_version`, and `verified_at` (schema v3). The emitted `evidence.json`
sidecar carries `format_version` and `$schema` ([`schemas/evidence-v1.schema.json`](../schemas/evidence-v1.schema.json)) plus top-level `provenance: { commit, nasca_version, generated_at }`
for the tree that produced it; stored rows keep their original verification
provenance.

Before emission (`App::assemble` / `assemble_into_with_options`) and in the
read-only `App::verify` / `nasca verify` command, every stored kept element is
re-checked against the current source using the same citation gate rules
(repo confinement, range, span cap, verbatim snippet, and the element-aware
anchor over the detected adapters; descriptions remain gated on their parent).
Stored `evidence_json` citations are the authoritative citation strings, so
earlier relocations persist across runs.

- **Stale elements are dropped and requeued.** An element whose citation no
  longer verifies is removed from `evidence_json` / `kept_element_count`,
  appended to `drops` with its exact `DropReason`, and its canonical task is
  requeued through a pending `requeue:<target_key>` task whose payload carries
  `reason` (the drop reason), `pointer`, `element_kind`, `expected` (bounded,
  sanitized old snippet), `observed` (bounded, sanitized current source at the
  cited range), `canonical_task_id`, and copied canonical source spans/schema
  index. The canonical task row itself stays intact for the existing requeue
  submission mapping.
- **Relocated elements reset `observed:N`.** If the exact normalized cited
  snippet still occurs elsewhere in the same confined file (for example lines
  were inserted above it) at **exactly one** other position passing the full
  anchor gate, the kept citation updates to the new line range and an
  `observed:N` grade resets to `cited`. Non-observed grades are preserved.
  Zero passing candidates is stale; multiple passing candidates (for example
  identical snippets in sibling declarations) are ambiguous and fail closed
  as stale rather than relocating to an arbitrary duplicate.
- **Warn by default, fail with `--strict`.** Default assembly emits a warning,
  drops stale elements, requeues tasks, and continues assembling the remaining
  valid elements (`AssembleResult.stale`, `observed_resets`,
  `requeued_tasks`, `requeue_task_ids`). `nasca assemble --strict` (and
  `AssembleOptions.strict` / MCP `strict: true`) returns
  `AppError::StaleCitations` (CLI/MCP code `stale_citations`) before writing
  outputs or mutating the store when any citation is stale.
- **Touched-file optimization.** When a row carries a non-empty
  `verified_commit` that is an ancestor of `HEAD` and the repository root is
  the work-tree top level, `git diff --no-renames --name-only -z
  <verified_commit>` plus untracked files limits re-verification to rows
  citing changed files. Cited files include every kept element's citation
  **and** its declared dependency files (issue #103). `--no-renames` ensures
  a rename lists both the old and new path. The optimization only skips a row
  when **every** kept element is recorded as `gate_verified` (issue #131):
  an ordinary draft passed all five facts at submit, or a static element was
  adapter-declared with rules 1-4 valid. `KeptElementRecord.gate_verified`
  is serde-defaulted to `false`, so records written before it existed are
  re-verified in full rather than trusted. The optimization also requires
  **every** cited/dependency file to be tracked in the verified commit tree
  (`git ls-tree -r --name-only -z <verified_commit>`) and absent from the
  changed set; any untracked/absent file, git failure, different root, or
  non-ancestor commit falls back to full verification. Rows with an empty
  `verified_commit` (for example migrated schema-v2 rows) always verify in
  full and never consult `meta.git_commit`.
- **Snapshot verification, short transactional apply, and output rollback.**
  Assembly snapshots stored rows and `meta` and computes git changed-file
  sets, detected anchor rules, `CitationReader` source reads, re-verification
  decisions, relocation, and output temp staging outside the SQLite write
  lock. A short database-only `IMMEDIATE` transaction re-reads the current
  fragment rows and `meta`, checks each row's snapshot fingerprint
  (`updated_at`, `evidence_json`, and the other row fields), and applies row
  updates, drops, and requeues only if unchanged. A concurrent modification
  rolls back without overwriting anything, retries from a fresh snapshot
  (bounded), and finally returns `AppError::ConcurrentModification`
  (`concurrent_modification`) if retries are exhausted, so concurrent
  submits/probes/assemblies cannot lose updates or append duplicate drops.
  Output files are staged as temp siblings outside the lock and committed as
  a pair before the short apply transaction: an output failure leaves the
  store untouched and restores the previous pair, and a failed commit
  restores the previous output snapshot (pre-existing bytes or removal of
  newly created files), surfacing any restore failure in the returned error.
  The sidecar's `provenance.generated_at` is the wall-clock assembly
  timestamp, so repeated assemblies are byte-identical for `openapi.yaml`
  and the sidecar `elements` map while `generated_at` may advance.
- **Init drift.** `nasca init` on an existing workspace whose stored
  `meta.git_commit` differs from `HEAD` reports `drifted: true` with
  `previous_commit` / `current_commit` and keeps the old pin instead of
  silently re-pinning. `nasca init --repin` accepts the new SHA.

### Dependency evidence beyond the cited span (issue #103)

A citation proves a snippet at `file:line`, but a claim can also depend on
source outside that span: a field's type alias or newtype defined elsewhere, a
shared DTO reused by many responses, a handler helper, a serialized field's
`impl`, a module/mount declaration. Each kept element therefore records an
optional dependency set alongside its citation.

- **Model.** `KeptElementRecord.depends_on: Vec<Dependency>` where
  `Dependency { file, start_line?, end_line?, kind, name?, snippet? }` and
  `kind` is one of `type_definition | helper | impl | schema_ref | module`.
  `dependency_status` is `known` when derivation had complete metadata and
  `unknown` when it did not; records written before #103 (and rows whose task
  payload is unavailable) read as `unknown`, so an empty set is never mistaken
  for a proven none (the issue #102 distinction). Both fields are
  serde-defaulted and omitted when empty/absent, so older `evidence_json`
  documents stay readable. Dependency ranges have no citation span cap:
  adapter-recorded declarations (a whole struct, a module block) may be longer
  than the anti-gaming cap for model citations.
- **Derivation at submit time, from metadata only.** Nothing is re-read from
  arbitrary source: `submit` maps the claimed canonical task payload onto the
  flattened elements. Schema properties resolve `type_refs`/`type_name`
  against the verified schema index (each referenced declaration's citation).
  Route elements attach the handler helper from the handler span (`helper`),
  nearby DTO declarations (`type_definition`), handler schema seeds resolved
  through the schema index (`schema_ref`), and `$ref` request/response targets
  (`schema_ref`). A schema index entry carries the referenced schema's
  declaration citation **and its kept property spans** (collected from verified
  fragments), so a field-only change in a shared DTO is tracked even when the
  declaration citation is header-only. The verified `$ref` index is recomputed
  at submit time like `next`, so a schema verified since discovery still
  resolves. Missing metadata, an unrecorded or explicitly incomplete seed
  analysis, or an unresolvable named type yields `unknown` with no fabricated
  dependency; present-but-empty metadata yields `known` with none.
- **Unknown sets are re-derived.** A kept record whose dependency set is empty
  and `unknown` is re-derived during `verify`/`assemble`/`refresh` from the
  stored task payload and the current verified schema index; when derivation
  now succeeds the record is updated in place (and its dependencies checked in
  the same pass). Non-empty unknown sets are kept as recorded, because they
  already carry evidence.
- **What metadata cannot express.** Container `#[serde(rename_all)]`
  attributes and Express mount / axum `nest()` declarations are not carried in
  adapter metadata, so no dependency is fabricated for them (the element's set
  is `unknown` instead). `impl` and `module` are reserved vocabulary for when
  adapters record those spans.
- **Re-verification.** `verify`/`assemble` re-check every recorded dependency
  with the same file-confinement and content discipline as citations:
  unchanged spans pass, a uniquely relocated declaration updates its range in
  place, and a changed, removed, ambiguous, or missing dependency marks the
  owning element stale with reason `dependencyStale` even though the element's
  own citation still verifies. The stale entry carries the dependency and its
  `dependency_reason` (`fileMissing`, `rangeInvalid`, or `contentMismatch`);
  the element leaves `evidence_json`, its task is requeued exactly like a
  stale citation (payload `reason: "dependencyStale"`, pointer, element kind,
  expected/observed excerpts, and the same `dependency_reason`), and
  `--strict` fails on it too. The touched-file optimization includes
  dependency files, so a changed type definition can never be skipped behind
  an untouched citation.
- **Refresh.** A row's affected-file set includes its declared dependency
  files, so a change to only a shared DTO's file re-verifies every row that
  depends on it and requeues the ones whose dependency no longer verifies.
- **Surfaces.** `evidence.json` reports `depends_on` per element (format 1.1;
  snippets omitted like citation snippets; `$defs.dependency` in
  `schemas/evidence-v1.schema.json`), `nasca explain` shows each dependency
  plus `known`/`unknown`, `nasca verify --spec` checks that recorded
  dependencies still exist at their spans, and the `dependencies` section of `nasca report`
  counts examined elements, elements with/without/unknown dependencies, and
  dependencies by kind.

### Incremental refresh (issue #105)

`nasca refresh` (and MCP `nasca_refresh`) reconciles the workspace with source
changes since a git ref, reusing the #84 re-verification machinery:

- **Base.** `--since REF` (any commit/branch/tag/remote ref) or, when omitted,
  the workspace pin `meta.git_commit`. No base at all is
  `AppError::RefreshBaseMissing` (`refresh_base_missing`); a ref that does not
  resolve (or an empty/option-looking/whitespace-containing one) is
  `AppError::InvalidGitRef` (`invalid_git_ref`). The repository root must be
  the git work-tree top level so repo-relative paths match stored citations.
- **Change set.** `git diff --no-renames --name-only -z <since>` against the
  working tree (a rename lists both paths) plus untracked files, through the
  same hardened `git_command` used by assemble.
- **Re-discovery** runs exactly like `nasca discover` (same include globs,
  test switch, and reachable/all schema selection). New routes/schemas are
  enqueued pending; unreachable schemas stay parked as `excluded` /
  `unreachable_schema`.
- **Retirement.** Routes/schemas present in the workspace but no longer
  discovered (agent-registered routes excluded) are retired in the same short
  transaction: each kept element is appended to the append-only `drops` trail
  with reason `removed_since`, the `verified_fragments` row is deleted so the
  retired operation cannot reach `openapi.yaml`, the canonical task becomes
  `excluded` with `excluded_reason: "removed_since"` in its payload, and the
  matching `requeue:<target>` row is marked excluded (also on later runs, when
  the canonical task is already retired). A later re-discovery resurrects the
  task to `pending`. Submitting against a retired canonical task is refused
  with `AppError::TaskRetired` (`task_retired`), so an in-flight requeue
  submission cannot resurrect it.
- **Affected fragments.** A stored fragment is affected when its kept
  citations, declared dependency files (issue #103), earlier drop citations,
  or canonical task source spans intersect the change set. Only those rows are
  re-verified (snapshot outside the write lock): relocated citations are
  persisted without requeue, stale elements (including `dependencyStale`) are
  dropped and their tasks requeued exactly like assemble.
- **Dependency fan-out.** Removed or shape-changed schemas (renamed field,
  changed type, added/removed property) and schemas whose citations went stale
  requeue every non-pending route referencing them via `schema_index`, nearby
  schema spans, or handler schema seeds (reason `dependency_changed`). The
  stale seed matters when `discover` ran between the source edit and the
  refresh, because re-discovery has already refreshed the schema task shape.
  Shape changes of any affected task requeue with `source_changed`.
  `payload_shape` ignores line numbers, so a moved declaration is not a shape
  change. Pending routes are skipped because re-discovery already refreshed
  their payload.
- **Leases.** Canonical tasks under an unexpired claim are never modified
  (status, lease, or payload) and are reported in `tasks_skipped_claimed`;
  their separate requeue row is still enqueued unless it is itself leased.
  Expired claims are reclaimable.
- **Atomic apply and pin.** All mutations run in one `IMMEDIATE` transaction
  that revalidates fragment-row, touched-task, and `meta` snapshots (bounded
  retries, then `concurrent_modification`). `--repin` moves `meta.git_commit`
  to `HEAD` in that transaction; without it the pin is unchanged (init-drift
  behavior). Re-pinning is deferred while `tasks_skipped_claimed` is non-empty
  so a skipped change is never made permanent. `--dry-run` returns the full
  `RefreshSummary` without writing.

**Drop-heavy submissions stay claimed (retry loop).** When `dropped > 0`, `submit` still stores the partial verified fragment and its drops atomically, but it does **not** mark the task `done`: the task stays `claimed` under the same `claim_id`/lease and `SubmitResult.task_status` is `"claimed"`. `claimed_at` is refreshed to the submission time on every submission under a valid claim, including drop-heavy submissions, using the task's persisted `lease_secs`; the refreshed `lease_expires_at` is returned in `SubmitResult` (and in `next`'s `NextBatch`/`ClaimPayload`). The agent can therefore fix the dropped citations and resubmit the corrected fragment for the same claimed task with the **same** `claim_id` without re-claiming, and a fix-and-resubmit loop extends the lease; submitting with a different claim id, or one already reclaimed after expiry, fails with `task_not_claimed` (an expired-but-unreclaimed lease still submits and refreshes). If the agent dies mid-retry, the ordinary stale-lease reclaim resets the task to `pending` for the next claimer; long drafting can heartbeat with `renew --claim-id` / `nasca_renew`. Only a clean submission (`dropped == 0`) marks the task `done` (`task_status: "done"`). Assembling a workspace that still holds such partial fragments is safe: stored drafts are pruned to the kept pointer set (see §5 "Canonical JSON Pointer identity" and `App::assemble_into`), so dropped elements — including a schema whose declaration was dropped (also excluded from the verified `$ref` schema index) — never reach `openapi.yaml`/`evidence.json`.

### Assembly outputs, metadata, and overwrite protection (issue #85)

- **Output location:** `nasca assemble` writes `openapi.yaml` + `evidence.json` to the repository root by default (backward compatible). `--out <dir>` (and MCP `out`) selects another directory, creating it if missing; relative paths resolve against the repository root, while the CLI also accepts absolute paths. Over MCP, `out` is confined to the configured repository root with `confine_relative_path` (absolute paths, `..` traversal, and escaping symlinks return `invalid_arguments`). Output paths are reported in `AssembleResult.openapi_path` / `evidence_path`.
- **Overwrite protection:** `meta.emitted_outputs_json` records, per normalized output directory, the SHA-256 hashes of the last `openapi.yaml` and `evidence.json` Nasca emitted. Before emission, existing regular files in the target directory are hashed: a file whose hash matches the recorded hash for that directory is recognized as Nasca-written and may be overwritten freely; any other existing `openapi.yaml` or `evidence.json` is foreign and assembly fails with `AppError::ForeignOutput` (CLI/MCP code `foreign_output`, exit `1`) naming the file and the `--force` / `force: true` override, leaving both the files and the store untouched. `--force` / MCP `force` overwrites foreign outputs and records their new hashes. Non-regular blockers (for example a directory at `evidence.json`) are still left to the existing pair-commit failure/restore path. The hash record is updated inside the same short `IMMEDIATE` apply transaction as row re-verification mutations, so a failed commit restores the prior output snapshot and leaves neither rows nor output hashes changed. When assembly runs on a CLI workspace with no `meta` row yet, the transaction creates one with the resolved repository root, git `HEAD`, empty adapters list, and creation timestamp.
- **Metadata flags:** `--title <TITLE>`, `--api-version <VERSION>`, and repeatable `--server <URL>` (MCP `title`, `api_version`, `server` — `server` accepts either one URL string or an array of strings) set OpenAPI `info.title`, `info.version`, and the top-level `servers` list (`servers:\n  - url: "..."`, omitted when empty). Every server URL must be an absolute `http` or `https` URL with a host; invalid values fail with `invalid_server_url` before outputs are written or metadata is persisted. The resolved values are persisted in `meta.spec_title`, `meta.spec_version`, and `meta.servers_json` and reported in `AssembleResult.title`, `api_version`, and `servers`. Resolution order is: explicit CLI/MCP flag, then persisted `meta`, then defaults — title defaults to `[package].name` from the repository's `Cargo.toml` or the repository directory name, version defaults to `0.1.0`, servers default to empty. A non-empty `--server`/`server` list replaces the persisted list; later assemblies (including `check` assembling `openapi.yaml` on demand) reuse the persisted title/version/servers when flags are omitted. `openapi_emit::EmitInput::with_servers` emits and validates the `servers` block.

### Canonical JSON Pointer identity (`src/io/pointer.rs`)

`core::merge` treats `Pointer = u64` as opaque; `io::pointer` defines the ONE
canonical RFC 6901 pointer spelling that T4.1 (assembly) and T4.3 (submit)
share, with every reference token escaped (`~` → `~0`, `/` → `~1`):

- **Schemas:** `/components/schemas/{name}` for the declaration,
  `/components/schemas/{name}/description` for its description,
  `/components/schemas/{name}/properties/{property}` for a property, with
  nested object fields appending `/properties/{property}` and array item
  schemas appending `/items`.
- **Security schemes:** `/components/securitySchemes/{name}` for lifted
  scheme components.
- **Routes:** `/paths/{METHOD} {path}` where the operation target key (for
  example `POST /api/runs`) is a single escaped reference token, so
  `POST /api/runs` becomes `/paths/POST ~1api~1runs`; sub-pointers append
  `/parameters/{index}`, `/requestBody`, `/responses/{status}`,
  `/responses/{status}/headers/{header}`, `/security`, `/summary`, and
  `/description`. Inline request/response object fields extend the pointer
  with `/properties/{property}` (and nested `/properties/...` / `/items`)
  beneath `/requestBody` or `/responses/{status}`, and nested header fields
  extend `/responses/{status}/headers/{header}` the same way.
- **Static fallback:** the axum `.fallback(...)` / `.fallback_service(...)`
  catch-all is still discovered and claimed as a route task with path `/*`
  and transport `static_fallback` (its task id / operation anchor remain
  `route:GET /*` and `GET /*`). Its route-fragment pointer is the dedicated
  top-level extension pointer `/x-static-fallback` (not `/paths/GET ~1*`),
  with operation children such as `/x-static-fallback/summary`,
  `/x-static-fallback/responses/{status}`, `/x-static-fallback/security`, and
  inline `/properties/...` / `/items`. Assembly emits the canonical
  `static_fallback` + `/*` route fragment as a top-level object:

  ```yaml
  x-static-fallback:
    method: "GET"
    path: "/*"
    transport: "static_fallback"
    # summary/description/parameters/requestBody/responses/security as verified
    responses:
      "200":
        description: "OK"
  ```

  It is never emitted under `paths["/*"]` (and carries no `x-transport`
  child). `paths`, `AssembleResult.paths`, and `counts.paths` count only
  `paths` keys (so a fallback-only assembly reports `paths: 0`, `routes: 1`);
  `evidence.json` has `/x-static-fallback` (cited by the fallback
  operation citation) plus its child pointers. Non-`/*` `static_fallback`
  routes are not treated as the canonical extension.

`pointer_id(pointer)` is FNV-1a over the canonical spelling (same discipline as
the route-path identity). Because a 64-bit hash is not collision-free, any
caller mapping pointer strings to `Pointer` and back keeps a bidirectional
`PointerRegistry` for the run and rejects a collision between two different
spellings instead of silently merging elements. `flatten_fragment` /
`flatten_schema_fragment` / `flatten_route_fragment` turn a verified
`DraftFragment` into ordered pointer entries, including route element kinds
and `$ref` targets. During T4.3 assembly, stored drafts are pruned to the kept
pointer set before emission; dropped parameters are compacted and surviving
route parameter evidence pointers (including nested `/description`) are
remapped to their new indices. Assembly also validates stored row metadata
(`task_id`, `kind`, `target_key`) against the parsed fragment and evidence,
and schema submission resolves `source_kind` from the claimed task's stored
payload rather than trusting the submitted fragment.

---

## 6. SQLite State Schema (`.nasca/state.db`, WAL Mode)

Single SQLite database in WAL mode lets `nasca mcp` (including parallel subagents) and human CLI invocations run concurrently against the same repo without race conditions:

1. **`meta`**: `repo_path TEXT`, `git_commit TEXT`, `adapters_json TEXT`, `created_at TEXT`, plus schema v4 assembly columns `spec_title TEXT`, `spec_version TEXT`, `servers_json TEXT`, and `emitted_outputs_json TEXT` (all nullable; NULL means no persisted override / no recorded emitted outputs). The v3 → v4 migration adds these columns with `ALTER TABLE meta ADD COLUMN ... TEXT` without touching existing rows; re-running `init` preserves their values while refreshing repo/commit/adapters metadata.
2. **`tasks`**: `id TEXT PRIMARY KEY`, `kind TEXT` (`schema` | `route` | `requeue`), `target_key TEXT`, `transport TEXT`, `discovery_source TEXT`, `status TEXT` (`pending` | `claimed` | `done` | `excluded`), `claim_id TEXT`, `claimed_at TEXT`, `lease_secs INTEGER NOT NULL DEFAULT 300`, `payload_json TEXT`.
   - **Schema v5 migration:** the v4 → v5 migration adds `tasks.lease_secs` with `ALTER TABLE tasks ADD COLUMN lease_secs INTEGER NOT NULL DEFAULT 300`; existing rows keep their status, `claim_id`, and `claimed_at`, and default to the five-minute lease.
   - **Lease semantics:** leases are configurable via `next --lease-secs N` / MCP `lease_secs` and `renew --lease-secs N` / MCP `lease_secs`, bounded to `1..=86400` seconds (default `300`). Claiming writes the chosen TTL to each claimed row's `lease_secs` and `claimed_at` to the claim time. Stale checks for both claims and explicit reclaim compare each row against its own persisted `lease_secs` (`claimed_at <= now - lease_secs`), so a task claimed with a custom shorter or longer TTL is honoured by callers using any other lease. A claim that crashes without renewal is reclaimed by the next `next` or `reclaim_stale_claims` after that TTL. Every `submit` under a valid claim (including drop-heavy submissions that leave the task claimed) refreshes `claimed_at` to the submission time using the task's persisted `lease_secs` and returns the new `lease_expires_at`; `renew --claim-id ID` refreshes `claimed_at` for every task still claimed under that id (optionally replacing `lease_secs`), returning the refreshed `task_ids`, `claimed_at`, `lease_ttl_secs`, and `lease_expires_at`, and fails with `claim_not_active` when no task is still claimed under the id, or when the lease has already reached its expiry boundary. `next` returns `lease_ttl_secs` and `lease_expires_at` on each `ClaimPayload` and a batch-level `lease_expires_at`.
   - **Retirement reason:** `nasca refresh` marks a task whose route/schema disappeared from source as `excluded` and records `excluded_reason: "removed_since"` inside its schema/route payload; re-discovery resurrects it to `pending`. Active leases are never changed by refresh.
3. **`verified_fragments`**: `task_id TEXT PRIMARY KEY`, `kind TEXT`, `target_key TEXT`, `fragment_json TEXT`, `evidence_json TEXT`, `updated_at TEXT`, `kept_element_count INTEGER NOT NULL DEFAULT 1`, plus schema v3 provenance columns `verified_commit TEXT NOT NULL DEFAULT ''`, `nasca_version TEXT NOT NULL DEFAULT ''`, and `verified_at TEXT NOT NULL DEFAULT ''` (kept-element conservation is counted separately from fragment rows). `evidence_json` is a `FragmentEvidence` document whose kept elements carry `pointer`, `element_kind`, `evidence`, an optional `citation`, since issue #131 a serde-defaulted `gate_verified` flag marking elements that passed the gate at submit (`false` for legacy rows, which forces full re-verification), and since issue #103 an optional `depends_on` dependency set plus `dependency_status`; the fields are serde-defaulted so rows written earlier still parse, and no SQLite migration is needed. The v2 → v3 migration adds the provenance columns with defaults, preserves existing rows, and backfills `verified_at` from `updated_at` when empty; unverifiable legacy commit/version values stay empty.
4. **`drops`**: `id INTEGER PRIMARY KEY`, `task_id TEXT`, `element_kind TEXT`, `pointer TEXT`, `drop_reason TEXT`, `citation_json TEXT`, `created_at TEXT` (append-only audit trail ensuring `proposed == kept + dropped` at submission time). `nasca refresh` also appends audit rows with reason `removed_since` for the kept elements of a retired route/schema before deleting its fragment row; those rows are excluded from `nasca report`'s drop rate (they are retirements, not citation-gate drops) and the reason is reported through route/schema coverage instead.
5. **`probe_runs`**: `id INTEGER PRIMARY KEY`, `base_url TEXT`, `started_at TEXT`, `finished_at TEXT`, `summary_json TEXT`.

---

## 7. Co-Equal CLI & Stdio MCP Surface

Both interfaces delegate to `src/app.rs` (`App`) and return the same structured payloads.

All CLI subcommands accept the global flags `--json` and `--repo PATH` (default `.`); `init` and `discover` also accept an optional positional `REPO`, which takes precedence over `--repo` when both are supplied.

| Operation | CLI Subcommand (`--json` supported on all) | MCP Tool (`nasca mcp`) | Purpose |
|---|---|---|---|
| Init workspace | `nasca init [REPO] [--repin]` | `nasca_init` | Initialize `.nasca/state.db`, pin repo root + git SHA; report drift and keep the old pin unless `--repin`/`repin: true` |
| Discover | `nasca discover [REPO] [--include GLOB...] [--include-tests] [--schemas reachable\|all]` | `nasca_discover` (`include`, `include_tests`, `schemas`) | Run adapters, enqueue Phase 1.5 schemas + Phase 2 routes + route exclusions; schemas reachable by default (unreachable parked as excluded `unreachable_schema`; `all` restores every schema); test code excluded by default with `exclusions_by_reason.test_code` |
| Refresh | `nasca refresh [--since REF] [--include GLOB...] [--include-tests] [--schemas reachable\|all] [--dry-run] [--repin]` | `nasca_refresh` (`since`, `include`, `include_tests`, `schemas`, `dry_run`, `repin`) | Reconcile after source changes (issue #105): diff `since` (default: pin) against the working tree, re-discover, retire removed routes/schemas as excluded `removed_since`, enqueue new work, re-verify affected fragments (including rows affected only through a declared dependency file, issue #103; relocate or requeue), fan changed schemas out to dependent routes, respect active leases, optionally re-pin; `dry_run` mutates nothing |
| Change report | `nasca changes --from REF [--to REF] [--spec PATH] [--vimanam PATH]` | `nasca_changes` (`from`, `to`, `spec`, `limit`, `offset`) | Evidence-aware contract diff between two committed revisions (issue #107): classify operations/parameters/schemas/responses as breaking, review, or non-breaking and join each change to the `evidence.json` element and `file:line` citation on both sides; `--spec` reads a committed contract (with sibling evidence), otherwise each revision is assembled in a throwaway worktree from the workspace; uses `vimanam diff` when configured and falls back to the built-in diff; Markdown by default, `ChangeReport` JSON with `--json`; over MCP `from` defaults to the workspace pin and the `changes` list is paged by `offset` and bounded by `limit` |
| Claim batch | `nasca next [--kind schema\|route\|requeue] [--batch N] [--lease-secs N]` | `nasca_next` (`kind`, `batch`, `lease_secs`) | Lease next batch with source spans, `$ref` schema index, and `lease_ttl_secs`/`lease_expires_at`; `--lease-secs`/`lease_secs` bounded to `1..=86400` (default 300) |
| Register fallback | `nasca register-route --method M --path P --file F --start-line N --end-line N --snippet S [--handler-file F --handler-start-line N --handler-end-line N --handler-snippet S] [--transport http\|sse\|websocket\|static-fallback]` | `nasca_register_route` | Add missed/dynamic route (citation-gated) |
| Submit fragment | `nasca submit <FILE\|-> --claim-id ID` | `nasca_submit` | Verify citations, store kept elements, log drops, refresh `claimed_at` with the task's lease, return counts + `task_status` + `lease_expires_at` (drops keep the task claimed for same-claim resubmit; clean submit marks it done) |
| Renew claim | `nasca renew --claim-id ID [--lease-secs N]` | `nasca_renew` (`claim_id`, `lease_secs`) | Refresh `claimed_at` for tasks still claimed under `ID`; optional `--lease-secs`/`lease_secs` (`1..=86400`) replaces the TTL; returns `task_ids`, `claimed_at`, `lease_ttl_secs`, `lease_expires_at`; fails with `claim_not_active` when none are claimed |
| Verify citations | `nasca verify [--policy PATH [--baseline PATH]] [--sarif [PATH]]`; portable: `nasca verify --spec PATH [--evidence PATH] [--strict] [--sarif [PATH]]` | — | Workspace mode re-verifies stored kept elements (and their declared dependencies, issue #103) against the working tree without writing; reports stale citations (including `dependencyStale`), observed resets, and tasks that would be requeued (with `--policy`, evaluates the policy and exits `1` on violations). Portable mode (issue #110) checks an assembled `openapi.yaml` + `evidence.json` pair against the checkout with no `.nasca/state.db`: sidecar structure, spec↔evidence coverage, citations/spans/anchors, declared dependency files/spans, and provenance commit vs `HEAD`; `--strict` exits `1` on stale, missing/orphan evidence, or a commit mismatch. `--sarif` (issue #111) also writes the findings as SARIF 2.1.0 |
| Assemble spec | `nasca assemble [--inline-evidence] [--strict] [--out DIR] [--title TITLE] [--api-version VERSION] [--server URL]... [--force]` | `nasca_assemble` (`inline_evidence`, `strict`, `out`, `title`, `api_version`, `server` string-or-array, `force`) | Re-verify citations, drop/requeue stale elements by default (fail with `--strict`), skip/requeue routes with path-template or path-parameter findings (`path_findings`), refuse foreign `openapi.yaml`/`evidence.json` unless `--force`/`force`, emit OpenAPI 3.1.0 `openapi.yaml` + `evidence.json` with provenance and configured title/version/servers |
| Hygiene check | `nasca check [--spec PATH] [--vimanam PATH] [--sarif [PATH]]` | `nasca_check` | Run `vimanam surface`, ingest Contract v2 JSON, append local `type-mismatch` and path-template findings, enqueue `requeue` tasks; `--sarif` also writes the findings as SARIF 2.1.0 |
| Live probe | `nasca probe --config nasca.probe.toml [--allow-remote] [--confirm-remote] [--check-unauthenticated] [--timeout-secs N]`; `nasca probe --plan-from-spec [--out PATH] [--force]` | `nasca_probe` (`config`, `allow_remote`, `confirm_remote`, `check_unauthenticated`, `timeout_secs`; or `plan_from_spec`, `out`, `force`) | Execute probe plan, persist `probe_runs`, upgrade kept `cited`/`static` → `observed(n)`, enqueue mismatches; `--plan-from-spec`/`plan_from_spec: true` instead generates a `nasca.probe.toml` skeleton from the assembled spec (mutually exclusive with plan execution; existing output fails with `output_exists` unless forced) |
| Scorecard | `nasca report [--write-baseline [--policy PATH] [--baseline PATH]] [--sarif [PATH]] [--html [PATH]]` | `nasca_report` | Output route coverage, drop rate, evidence mix, dependency counts, hygiene, completeness & probe stats; `--write-baseline` records the policy baseline (issue #106); `--sarif` also writes every finding as SARIF 2.1.0 (issue #111); `--html` also writes one self-contained offline HTML evidence explorer (issue #116) |
| Policy gate | `nasca policy check [--policy PATH] [--baseline PATH] [--sarif [PATH]]`, `nasca policy show [--policy PATH]`, `nasca policy baseline [--policy PATH] [--baseline PATH]` | — | Evaluate `[policy]` thresholds from `nasca.toml` (and the baseline) against the workspace; print stable violation reasons; exit `1` on violations (issue #106); `check --sarif` also writes the violations as SARIF 2.1.0 |
| Explain provenance | `nasca explain <TARGET> [--kind KIND]` | `nasca_explain` (`target`, `kind`, `json`) | Explain one operation, schema, property, task, or drop from stored state: evidence grade + stored citation, declared dependencies with known/unknown status, source stage, probe runs, drops, findings, completeness, requeue chain |
| Query workspace | — | `nasca_find_operation` (`query`, `method`, `path`, `pattern`, `handler`, `summary`, `tag`, `service`, `limit`, `offset`), `nasca_impact` (`target`, `line`, `limit`, `offset`), `nasca_unknowns` (`capability`, `subject`, `limit`, `offset`), `nasca_changes` (`from`, `to`, `spec`, `limit`, `offset`), `nasca_evidence` (`target`, `kind`, `limit`, `offset`) | Read-only agent queries over stored state (issue #130), paged by `offset` and bounded by `limit`: search operations, find dependents of a pointer/task/schema/route/file, list what is still unknown/parked/unresolved, diff two committed revisions, and read evidence/drops/findings for one target |
| Run bundled demo | `nasca demo [--keep]` | — | Offline end-to-end tutorial over an embedded axum fixture in a temporary workspace: real init/discover/next/submit/assemble/report/verify/explain with prerecorded typed drafts, two deliberately invalid drafts rejected with exact `DropReason`s, one loopback probe reaching `observed:N`, and a stale-citation report of the tasks assemble would requeue after a source edit; deterministic staged narration (`--json` for the structured report), workspace removed unless `--keep` |
| Diagnose readiness | `nasca doctor [--vimanam PATH]` | — | Read-only checklist of git state, workspace schema/meta/pin/tasks, detected and unsupported adapters, Vimanam availability, probe plan + auth env names, assembled-output hashes, and the MCP config snippet; exits `1` only on hard failures |
| MCP server | `nasca mcp [--repo PATH] [--allow-remote-probes] [--vimanam-bin PATH]` | *(server entrypoint)* | Serve tools and the `nasca_spec_repo` MCP prompt over `rmcp` stdio |
| Shell completions | `nasca completions <SHELL>` | — | Print a clap-generated completion script for `bash`, `zsh`, `fish`, `powershell`, or `elvish` to stdout |

Running `nasca` with no subcommand prints a short getting-started block (the
core `init -> discover -> next -> submit -> assemble -> report` loop plus
`demo`, `doctor`, `mcp`, and `completions`) and still exits `2`. It points at
`nasca demo` for a first offline run and at the quickstart for the full
workflow. Human-mode `init` and
`discover` output ends with the next step (`next: nasca discover`, then
`next: nasca next ...` and a `connect your agent: nasca mcp --repo .` line);
`--json` payloads are unchanged. `nasca completions <SHELL>` uses
`clap_complete::Shell` and writes the script to stdout, so it can be redirected
into a shell's completion directory; release archives do not bundle the
scripts.

### Portable verification (`nasca verify --spec --evidence`, issue #110)

`nasca verify --spec openapi.yaml --evidence evidence.json --repo .` re-checks a
contract pair without opening `.nasca/state.db`: `--evidence` defaults to
`evidence.json` beside `--spec`, and `--repo` is the checkout citations are
confined to. It is implemented by `src/standalone.rs` over the same
`CitationReader` gate as workspace verification.

- **Sidecar structure:** mirrors `schemas/evidence-v1.schema.json` at runtime
  (the full schema stays test-only): required root fields, `openapi: 3.1.0`,
  `format_version` major `1`, the `$schema` URL, pointer grammar, grade
  grammar (`observed:N`, `N >= 1`), closed object shapes, citation
  `file`/`start_line`/`end_line`, `end_line >= start_line`, and the 16-line span
  cap.
- **Spec↔evidence coverage:** walks the emitted OpenAPI document
  (`paths` operations and their parameters/request bodies/responses/headers/
  inline fields/security, `components.schemas` declarations and their
  property/item trees, `components.securitySchemes`, and `x-static-fallback`)
  and reports `missing_evidence[]` for emitted elements with no entry and
  `orphan_evidence[]` for entries that name no element.
- **Citation re-verification:** every cited entry is checked for repo
  confinement, range validity, span cap, and the element-aware anchor derived
  from its pointer (operation, identifier, status code, security, or
  description parent) using the anchor tables of the adapters detected in the
  checkout. Failures land in `stale[]` with the exact reason
  (`fileMissing`, `rangeInvalid`, `spanTooWide`, `anchorMismatch`, or
  `missingCitation`/`inadmissibleEvidence`).
- **Provenance:** the sidecar's recorded commit is compared with `HEAD`
  (`matches_head`), and both file hashes are reported.
- **Observed grades:** `observed:N` cannot be reproduced without a new probe;
  each is listed in `observed_resets[]` with its recorded count, demoted to
  `cited` when its citation still verifies, and flagged `staleCitation` or
  `missingCitation` otherwise.
- **Exit codes:** an unreadable input or an invalid evidence document exits
  `1`. Otherwise findings are reported with exit `0` (matching workspace
  `verify`); `--strict` exits `1` on any stale claim, missing/orphan pointer,
  or provenance mismatch.

Because the sidecar omits snippets, portable verification proves the cited
range exists and the anchor matches - not that the cited text is unchanged.
Identifiers come from the emitted document (wire names); the common serde
`rename_all` spellings are retried, but an arbitrary rename can still make an
anchor mismatch. Operation anchors also retry route literals whose normalized
template equals the emitted path (or a non-root suffix for mounted routers).

### MCP tool behavior (T4.6)

- **Transport:** `nasca mcp [--repo PATH] [--allow-remote-probes]
  [--vimanam-bin PATH]` serves `rmcp` over stdio using
  newline-delimited JSON-RPC 2.0 (one JSON object per line, no
  `Content-Length` headers). The repository root configured at startup
  (`--repo`, default `.`) is used by every tool. Stdout carries only protocol
  frames; logs and startup errors go to stderr.
- **Workspace lifecycle:** `nasca_init` is the explicit initialization
  entrypoint and calls `App::init_with_options` on the configured root or on
  an optional `repo` path argument (optional `repin` accepts a new `HEAD` on
  drift). `repo` must be a relative path confined to the
  configured repository root (absolute paths, `..` traversal, and escaping
  symlinks are rejected with `invalid_arguments`). Nested relative paths are
  allowed and initialize a workspace below the configured root, but every
  other tool always opens the configured root, so a nested `repo` initializes
  a separate workspace that the other tools do not target. Every other tool
  calls `App::open` against the existing `.nasca/state.db` and does not
  auto-init; when the workspace is missing it returns a structured
  `workspace_not_initialized` tool error telling the caller to run
  `nasca_init`. Connections are opened per call (SQLite WAL + busy timeout),
  so concurrent tool calls are safe.
  - **CLI difference:** unlike the MCP server, CLI subcommands other than
    `nasca init` call `App::open` (via `Store::open_workspace`), which creates
    `.nasca/state.db` and its schema on demand without a `meta` row, so CLI
    commands can operate on a repo before `nasca init`; only `nasca init` pins
    the workspace metadata. The MCP path instead requires an existing
    `.nasca/state.db` and returns `workspace_not_initialized` until
    `nasca_init` runs.
- **Tool results:** Success results place the exact CLI `--json` payload in
  `structuredContent` and its JSON text in `content[0].text`. Malformed tool
  arguments, `App` failures, and missing workspaces return tool-level MCP
  errors (`isError: true`) with the shared
  `{"error":{"code":"<kind>","message":"<message>"}}` JSON envelope; they never
  crash or tear down the server. Unknown tool names return a protocol
  `invalidParams` error.
- **Discovery summary:** `DiscoverSummary` includes `exclusions_by_reason`
  (a sorted map counting every adapter-reported exclusion entry by reason,
  including `test_code` file exclusions and route exclusions such as
  `route_service`); `exclusions` equals the sum of `exclusions_by_reason` and
  counts every adapter-reported exclusion including `test_code`; `test_code`
  exclusions create no rows in `tasks`, and `tasks_total` still reports task
  rows. CLI human
  output prints `exclusions by reason: ...` when non-empty. `title` /
  `version` (serde defaults, `null` when absent) report OpenAPI
  `info.title` / `info.version` seeds declared by the framework app (for
  example `FastAPI(title=..., version=...)`); App persists them into
  `meta.spec_title` / `meta.spec_version` only when those are empty (blank
  values are ignored and repaired), so assemble precedence stays explicit
  flag > persisted meta > seed > default. `nasca_discover`
  accepts optional `include` string array, `include_tests` boolean
  (default `false`), and `schemas` string (`"reachable"` default or `"all"`;
  invalid values are `invalid_arguments`). Issue #90 fields (all serde
  defaults for older payloads): `schemas_discovered`, `schemas_reachable`,
  `schemas_parked`, `schema_selection`, `schema_fallback_all`, and
  `unknown_seed_routes`; `schemas_enqueued` counts the reachable (non-parked)
  schemas, so `reachable` reports the reduced count while `all` reports the
  full discovered count. CLI human output prints a `schemas: discovered=...
  reachable=... parked=... (mode ...)` line plus any unknown-seed warning.
- **Wired tools:** All nine tools from issue #58 are advertised, plus
  `nasca_renew` (issue #87), `nasca_explain` (issue #109),
  `nasca_refresh` (issue #105), and the five query tools of issue #130
  (`nasca_find_operation`, `nasca_impact`, `nasca_unknowns`, `nasca_changes`,
  `nasca_evidence`), for seventeen advertised tools including `nasca_next`
  (`kind`, `batch`, `lease_secs`), `nasca_submit` (refreshes `claimed_at` and
  returns `lease_expires_at`), and `nasca_renew` (`claim_id`, optional
  `lease_secs`; returns `RenewResult` or `claim_not_active`). `nasca_probe` is
  wired to `App::probe` and returns the same structured
  `ProbeAppResult` as `nasca probe --json` (default config
  `nasca.probe.toml` resolved against the configured repository root). With
  `plan_from_spec: true` it instead calls `App::probe_plan_from_spec` and
  returns the same structured `ProbePlanResult` as
  `nasca probe --plan-from-spec --json` (`path`, `toml`, `base_url`, `steps`,
  `ready_steps`, `commented_steps`, `auth_configured`, `overwritten`); `out`
  is confined to the configured repository root like `nasca_assemble.out`
  (absolute paths and `..` fail with `invalid_arguments`), and an existing
  plan fails with `output_exists` unless `force` is true. `plan_from_spec`
  cannot be combined with `config` (other than its default), `allow_remote`,
  `confirm_remote`, `check_unauthenticated`, or `timeout_secs`
  (`invalid_arguments`); `out` and `force` are likewise only valid with
  `plan_from_spec`.
  Unless the server was started with `nasca mcp --allow-remote-probes`, a
  `nasca_probe` call that sets `allow_remote` or `confirm_remote` fails with
  `remote_not_permitted` before the plan is read or any request is sent;
  with the flag, both arguments are still required for a remote base URL.
  `nasca_check` is wired to `App::check` and returns the same `CheckResult` as
  `nasca check --json`; its optional arguments are `spec` (a relative path
  confined to the configured root, absolute paths and `..` rejected; defaults
  to `openapi.yaml` assembled on demand), `vimanam` (only exactly `vimanam` or
  exactly the server-configured `nasca mcp --vimanam-bin` / `NASCA_VIMANAM_BIN`
  value; defaults to `--vimanam-bin`, then `NASCA_VIMANAM_BIN`, then `vimanam`
  resolved through absolute `PATH` entries), and
  `timeout_secs` (must be >= 1). `nasca_assemble` is wired to
  `App::assemble_with_options` and returns the same `AssembleResult` as
  `nasca assemble --json`; its optional arguments are `inline_evidence`,
  `strict`, `out` (confined to the configured root like `spec`), `title`,
  `api_version`, `server` (a single URL string or an array), and `force`.
  Foreign files in the target output directory fail with `foreign_output`;
  invalid server URLs fail with `invalid_server_url`. The `AssembleResult`
  optionally carries `path_findings` (skipped/requeued routes with
  `missing-path-parameter`, `undeclared-path-parameter`,
  `duplicate-path-parameter`, or `unsupported-path-template`) and
  `path_requeue_task_ids`; route claim payloads carry `path_constraints` when
  an adapter recorded a regex/converter constraint (for example aiohttp
  `{id:\d+}`). A missing or incompatible `vimanam` returns a
  successful structured result with `status.state = "degraded"` and no
  requeues; a missing explicit spec returns `io_error`, and surface/parse
  failures return `check_error`. `nasca_explain` is wired to `App::explain`
  and returns the same `Explanation` as `nasca explain --json`; its required
  `target` accepts a pointer, route key, schema name/property, or task id,
  optional `kind` filters element kinds (`invalid_arguments` when unknown),
  and `json: false` returns the human-readable lines as text content. Both
  CLI and MCP return `probe_error` for plan load/validation failures (including a remote
  host refused without both `--allow-remote` and `--confirm-remote`) and
  `probe_run_error` for preflight failures such as a missing `[auth]`
  environment variable. `probe --plan-from-spec` / `nasca_probe` with
  `plan_from_spec: true` refuses an existing output unless forced with
  `output_exists` (`probe_error` for empty/unusable specs,
  `invalid_stored_fragment` for malformed stored fragments).

### MCP prompt `nasca_spec_repo` (T4.7)

- **Capability:** `initialize` advertises the `prompts` capability alongside
  `tools` (rmcp 3.15.0 `server` feature; no extra Cargo feature). `prompts/list`
  returns the `nasca_spec_repo` descriptor.
- **Arguments:** two optional string arguments, both `required: false`:
  - `include` — comma- or whitespace-separated `nasca_discover` include globs
    (for example `src/api/**,src/routes/**`); when supplied, the prompt renders
    the exact `{"include":[...]}` call for the agent.
  - `max_tasks` — positive integer cap on task fragments drafted and submitted
    in one run; omit to process pending tasks until none remain.
  Malformed arguments (non-string values, empty `include`, non-positive
  `max_tasks`, unknown keys) return a protocol `invalidParams` error.
- **Messages:** `prompts/get` returns one `user` `PromptMessage` walking the
  agent from `nasca_init` (when `workspace_not_initialized`) and
  `nasca_discover` through the `nasca_next` -> read `source_spans`/`schema_index`
  -> draft typed `DraftFragment` JSON (schema then route) -> `nasca_submit` with
  `claim_id` -> fix `drops[]` loop (a drop-heavy submission stays claimed under
  the same `claim_id` and refreshes the lease; the corrected fragment is
  resubmitted with that claim, without a new `nasca_next`, or `nasca_renew`
  heartbeats a long draft), with `nasca_register_route` for missed or
  dynamic routes, `nasca_assemble` (optionally `inline_evidence: true`), and
  `nasca_report`, plus optional `nasca_check` (hygiene loop) and
  `nasca_probe` (live probing). It also documents the downstream external
  `vimanam` CLI commands (not Nasca MCP tools): `vimanam openapi.yaml
  --output-mode skill -o ./<skill-out>` for a redistributable skill tree, and
  `vimanam diff` / `vimanam history` for breaking-change drift and dated
  timelines. It restates the §5 citation rules (repo-relative `file:line`,
  span cap (`end_line - start_line <= 15`, up to 16 lines), verbatim snippet, comment stripping, identifier anchors,
  implicit-OK markers only for 200 vs explicit symbols for non-200, inferred
  description parent rule, schema `source_kind` matching the task payload) and
  forbids writing raw OpenAPI YAML. Unknown prompt names return a protocol
  `invalidParams` error.
- **Thin skill wrapper:** `skills/nasca/SKILL.md` carries YAML frontmatter
  (`name: nasca`, trigger description), a generic `nasca mcp --repo .` stdio
  MCP config snippet, the same workflow outline, citation rules, evidence
  grades (`static` / `cited` / `observed` / `inferred`), a short downstream
  `vimanam --output-mode skill` / `vimanam diff` / `vimanam history` section
  (external CLI commands, not Nasca tools), and pointers to
  `docs/implementation.md` and `docs/*.mdx`.

### `register-route` and `report` semantics

- **Fallback registration:** `App::register_route` / `nasca register-route` validates the
  method and path, checks the operation citation with the full rule-5 gate anchored on
  `METHOD /path` (the optional handler citation is checked for rules 1–4 only), and
  checks for route conflicts against the merge of (a) a fresh built-in adapter
  discovery pass over the repository (ignoring includes) and (b) stored `route` tasks.
  `adapter_static` wins over `agent_registered`, so an identical deterministic route is
  refused (`OverridesDeterministicRoute`); an identical prior agent route is refused as
  `DuplicateAgentRegisteredRoute` rather than treated as an idempotent upsert. On any
  failure the structured error contains the exact `DropReason`/failure and nothing is
  enqueued. On success the route is enqueued as a pending `route` task with
  `discovery_source = agent_registered`, the verified citations as source spans, and
  the current verified schema index. `--transport` defaults to `http` and accepts
  `http`, `sse`, `websocket`, and `static-fallback` (alias `static_fallback`).
  `--handler-file`, `--handler-start-line`, `--handler-end-line`, and
  `--handler-snippet` must be supplied together.
- **Scorecard:** `App::report` / `nasca report` reads `state.db` only and is serialized
  as a deterministic `Report` struct (`--json` or human lines). Sections:
  - `schema_coverage`: `total`/`done`/`pending`/`claimed`/`excluded` counts for
    `schema` tasks, `reachable = total - parked`, `parked` (excluded schema rows
    whose `SchemaTaskPayload.excluded_reason == "unreachable_schema"`), and a
    sorted `excluded_reasons` map. Older reports omit the field and deserialize
    it as all zeros.
  - `route_coverage`: `done`/`pending`/`claimed`/excluded counts for `route` tasks plus
    adapter exclusions (stored as `kind = requeue`, `status = excluded`, id
    `exclude:METHOD /path`), with `total = done + pending + claimed + excluded` and a
    sorted `excluded_reasons` map parsed from requeue payloads (`unknown` when absent).
  - `drop_rate`: `dropped` (all `drops` rows), `kept` (sum of
    `verified_fragments.kept_element_count`), `proposed = kept + dropped`, an exact
    `Rate` (`numerator`, `denominator`, `basis_points` rounded half-up as an integer, or
    `0` basis points when the denominator is zero — no floating point/NaN), and sorted
    `by_element_kind` / `by_drop_reason` breakdowns.
  - `evidence_mix`: counts of `static`/`cited`/`inferred`/`observed` grades parsed from
    kept elements in every `verified_fragments.evidence_json`, plus `total`.
  - `dependencies`: dependency evidence beyond cited spans (issue #103) parsed from
    the same kept elements. Three disjoint buckets partition `elements`:
    `with_dependencies` (non-empty set), `without_dependencies` (known and empty),
    and `unknown` (empty set whose status is unknown: metadata missing or
    incomplete, or a pre-#103 record). `partial` refines the non-empty bucket:
    elements that have recorded dependencies but an unknown (possibly incomplete)
    status, so it is a subset of `with_dependencies` and never overlaps `unknown`.
    Also `total` declared dependencies and `by_kind` (`type_definition`, `helper`,
    `impl`, `schema_ref`, `module`). Older reports omit the field and deserialize
    it as all zeros.
  - `hygiene`: counts of `requeue` task rows by status (excluding adapter route-exclusion rows, which are counted only under route coverage), sorted
    `by_reason` and `by_hygiene_finding` maps, and `hygiene_findings` (payloads
    carrying a vimanam finding code). Adapter route exclusions (`exclude:*`,
    `status = excluded`) are counted only under `route_coverage.excluded`, never
    as hygiene requeue work.
  - `type_mismatches`: read-only count of schema property type/requiredness mismatches derived from stored verified schema fragments against their canonical schema task property metadata: `total`, sorted `by_schema`, sorted `by_kind` (`type`, `required`, `type_and_required`), and up to 50 deterministic `examples`.
  - `semantic_findings`: read-only count of issue #101 semantic findings derived from stored verified schema/route fragments (`nullability-mismatch`, `rename-mismatch`, `status-code-mismatch`, `request-response-swap`): `total`, sorted `by_kind`, sorted `by_task`, and up to 50 deterministic `examples` carrying `confidence`, pointer, detail, and expected/observed evidence. Older reports omit the field and deserialize it as all zeros.
  - `completeness`: read-only contract completeness (issue #102), separate from task completion, derived only from stored state (`tasks` statuses/payloads, `verified_fragments` drafts plus kept-element evidence, `probe_runs` summaries, and `meta.adapters_json`). `rows[]` classifies a bounded capability set per route (`operation`, `security`, `request_body`, `path_parameters`, `response_schema`, `handler_schema`, `live_verification`), per schema (`schema`, `fields`, `referenced_by_routes`), and per workspace (`adapter`), each as `known` (evidence exists), `absent` (positively established not to exist: a parked unreachable schema, or an unreferenced schema once every route is terminal and no route exclusion is unresolved), `unknown` (cannot determine: pending/claimed task, unresolved route exclusion such as `dynamic_url`/`mounted_router_unresolved`/span caps, dropped element or inline child, unrecorded handler seeds, no probe run or a failed probe step, missing field metadata, malformed stored payload) or `not_applicable` (e.g. `GET`/`HEAD` request body, `204`/`304`/`1xx` response content, non-HTTP probe transport, no matching adapter, `route_service` file/asset exclusions). An explicit adapter `requires_auth=false` hint is `known` no-auth metadata (the fragment has no no-auth element to cite); it is never `absent`. Adapter exclusions are classified by reason and deduplicated against route tasks by `(METHOD, path)`; `route_service` and test code are non-blocking for schema reachability while every unresolved reason blocks it. Every route task contributes a row to every route capability (a task with no verified fragment reports `unknown` rather than being silently omitted), and inline request/response children must be kept for the parent capability to be `known`. `by_status` counts every row (all four statuses are always present), `by_capability` and `totals` carry per-status counts, `denominator = known + unknown` (absent and not-applicable are excluded, so a correct `204` is never missing), a rounded basis-point documented rate, a `by_grade` evidence mix (`static`/`cited`/`inferred`/`observed`/`unspecified`, with a multi-element capability tallied under its weakest grade in merge order) and a `by_reason` breakdown. Older reports omit the field and deserialize it as empty.
  - `probes`: `probe_runs` count split into `finished`/`unfinished` plus per-run entries
    with optional parsed `summary_json`. Empty workspaces report all zeros.

### `explain` semantics (issue #109)

`App::explain` / `nasca explain` / `nasca_explain` answer "why does this element
have this evidence grade", "why was it dropped", and "why is this task in this
state" from stored state only (`tasks` rows and payloads, `verified_fragments`
drafts and kept-element evidence, the append-only `drops` log, `probe_runs`
summaries, and the derived completeness report). Source files are
never re-read: a citation's snippet is quoted from the stored citation.

- **Targets:** a canonical RFC 6901 pointer (`/paths/GET ~1api~1runs/responses/200`,
  `/components/schemas/User/properties/email`; a prefix matches the element and
  everything beneath it), a route key (`GET /api/runs`), a schema name or
  property (`User`, `User.email`, `schema User`), a task id (`route:...`,
  `schema:...`, `requeue:...`), optionally narrowed by `--kind`/`kind` to one
  element kind (`operation`, `param`, `requestField`, `responseField`,
  `statusCode`, `header`, `security`, `description`). Every interpretation is
  tried against stored rows and matches are unioned; an unresolved target is
  not an error (`resolved: false`) and lists up to three nearest stored names.
- **Payload:** a deterministic `Explanation`:
  `{ target, resolved, task?, evidence[], drops[], findings[], completeness?,
  requeue?, notes[] }`. `task` carries the owning task's kind/target/status,
  claim id, `claimed_at`, lease TTL and derived `lease_expires_at`, discovery
  source/transport, typed payload details (schema `source_kind`, exclusion
  reason), stored fragment verification provenance (`verified_at`,
  `verified_commit`, `nasca_version`, `fresh`/`stale`/`unknown` against the
  workspace git pin), and kept-element count. Each `evidence[]` entry carries
  the pointer, element kind, grade, stored citation, declared dependencies
  beyond that citation (`depends_on`, issue #103) with their `known`/`unknown`
  derivation status, source stage (`adapter`
  for `static`, `draft` for `cited`, `probe` for `observed:n`, `inferred` for
  descriptions), and the probe runs that observed it: probe runs are attributed
  by matching a run step's method and normalized path template to the owning
  route (for a schema, to every stored route fragment that `$ref`s it), listing
  run id, base URL, timestamps, and matching step names. `drops[]` carries the
  exact `DropReason`, rejected citation, task, and timestamp; `findings[]`
  projects the hygiene/semantic/type findings persisted in requeue payloads
  (never re-derived from source); `completeness` is the first
  matching completeness row; `requeue` carries the requeue reason, hygiene
  finding, optional dependency reason, canonical task,
  pointer/expected/observed/status, and the requeue
  chain (requeue -> canonical -> sibling requeues).
- **Interfaces:** the CLI prints concise labelled lines by default and the
  `Explanation` as pretty JSON with the global `--json`; the MCP tool returns
  the same structured payload (or the human text with `json: false`). Explain is
  read-only: it never claims, submits, verifies, or writes.

### MCP query tools (issue #130)

`src/query.rs` adds five read-only agent queries over the same stored state.
They open the existing workspace like every other tool and never
claim/submit/verify or mutate it; the four workspace queries never read source
files (`nasca_changes` reads committed git revisions instead). They are exposed
over MCP, and `nasca_changes` mirrors the CLI `nasca changes` (the other four
have no CLI subcommand). Every list section is bounded by `limit` (defaults
20/20/50/50/20, hard cap 200; `0` is `invalid_arguments`, larger values are
clamped), pages with `offset` where the tool exposes it, and reports total
counts plus a `truncated` flag.

- **`nasca_find_operation`** (`query`, `method`, `path`, `pattern`, `handler`,
  `summary`, `tag`, `service`, `limit`, `offset`): searches stored route tasks
  and verified route fragments. Filters are ANDed; `pattern` is a glob on the
  path, the rest are case-insensitive substrings. `service` is the first path
  segment and `tag` is the stored framework view name when known, else the
  nearest static resource segment. Each `OperationMatch` carries task id,
  method, path, status, transport, discovery source, derived service/tag,
  summary/description, handler, canonical spec pointer, referenced schema
  names, and an evidence summary (kept/dropped, grades by family, attributed
  probe runs, verification against the pin).
- **`nasca_impact`** (`target`, `line`, `limit`, `offset`): resolves a pointer,
  task id, schema name, route key, or repo-relative file (`file:LINE`
  accepted) by trying every interpretation against stored rows and unioning
  matches. Pointer targets match stored fragment-element, kept-element, and
  drop pointers, not only citations, and mark the owning task. The
  `ImpactResult` reports matched tasks; dependent routes with their match
  reasons (`target`, `schema X`, `handler seed X`, `dependency K`, `cites
  target`), kept counts, and attributed probe runs; declared dependency edges
  (#103, including every dependency owned by a pointer-matched element);
  stored fragment/handler/kept/drop citations matching the file/line/pointer;
  requeues affecting the target; and still-unknown completeness rows.
  `counts`/`truncated` bound each section and `offset` pages every section.
- **`nasca_unknowns`** (`capability`, `subject`, `limit`, `offset`): pages the
  completeness rows classified `unknown` (grouped by capability with per-reason
  counts), and lists parked/excluded schema tasks, unresolved route exclusions
  (`mounted_router_unresolved` and other unresolved reasons), and route tasks
  whose handler schema seeds could not be analyzed (`schema_seed_unknown`).
  The overall `CompletenessTally` is included; `absent` is never mixed into
  `unknown`.
- **`nasca_changes`** (`from`, `to`, `spec`, `limit`, `offset`): wraps
  `crate::changes::run` (#107) and returns `ChangesQueryResult` - the full
  `ChangeReport` with `changes` paged to `[offset, offset + limit)`, plus
  `total_changes`, `offset`, `returned_changes`, and `truncated` (the summary
  always counts the full report). `from` defaults to the workspace pin and `to`
  to `HEAD`; `spec` is confined to the configured root. Without `spec`, each
  revision is assembled in a throwaway worktree under `.scratch/` from a
  read-only workspace backup; the workspace itself is only read, never
  mutated. With `spec`, nothing is written to the repository.
- **`nasca_evidence`** (`target`, `kind`, `limit`, `offset`): reuses the
  `explain` derivation and returns `EvidenceResult` - the owning task summary,
  kept evidence entries (grade, stored citation, stage, declared dependencies,
  observed runs), drops, findings, the matching completeness row, and notes,
  with `total_*`/`truncated` and per-section `offset` paging. An unmatched
  target is `resolved: false`, not an error.

### Policy gates and baselines (issue #106)

`nasca policy check [--policy PATH] [--baseline PATH]`, `nasca policy show
[--policy PATH]`, `nasca policy baseline [--policy PATH] [--baseline PATH]`,
`nasca verify --policy PATH`, and
`nasca report --write-baseline` turn the workspace scorecard into explicit
pass/fail gates. The policy is the `[policy]` table of `nasca.toml` at the
repository root (or `--policy PATH`, resolved against the repository root).
Every key is optional; unknown keys and out-of-range values are rejected when
the file is loaded.

```toml
# nasca.toml
[policy]
fail_on_stale = true
fail_on_type_mismatch = true
fail_on_unresolved_mounts = true
max_drop_rate_bps = 100
min_route_coverage = 95
min_response_schema_coverage = 85
max_unknown_completeness = 10
max_semantic_findings = 0
max_hygiene_requeues = 0
require_probe_observed = false
baseline = ".nasca/baseline.json"
allow_regressions_vs_baseline = false
```

- **Metrics.** `route_coverage` is `done / (done + pending + claimed)` over route
  tasks (adapter exclusions are out of scope); `drop_rate` is the report's
  `dropped / (kept + dropped)` [`Rate`]; `response_schema_coverage` is the
  completeness `response_schema` capability `known / (known + unknown)`;
  `type_mismatches`, `semantic_findings`, `unknown_completeness`
  (`completeness.by_status.unknown`), `hygiene_requeues` (open, i.e.
  `pending + claimed` requeue tasks), and `observed_evidence`
  (`evidence_mix.observed`) come from `App::report`; `stale_citations` comes
  from the read-only `App::verify` plan; `unresolved_mounts` sums route
  exclusions with a mount reason (`mounted_router_unresolved`,
  `mount_prefix_too_long`, `mount_prefix_budget_exhausted`,
  `mount_prefix_limit_exceeded`, `mounted_router_cycle`). Every rate uses
  [`Rate::from_counts`] (exact counts plus rounded basis points), never
  floating point.
- **Rules and JSON reasons.** `PolicyReport { passed, violations[], baseline?,
  current }` is the value returned by `PolicyConfig::evaluate` and printed by
  `--json`. Each violation is `{ rule, limit, actual, source, message }` with a
  stable `rule` name (`route_coverage`, `drop_rate`,
  `response_schema_coverage`, `type_mismatches`, `semantic_findings`,
  `unknown_completeness`, `hygiene_requeues`, `probe_observed`,
  `stale_citations`, `unresolved_mounts`, or `baseline`), numeric `limit` and
  `actual` in the rule's unit (basis points for the three rates, counts
  otherwise), `source` = `policy` or `baseline` (or `config` for a missing
  baseline), and a human message. `min_route_coverage` /
  `min_response_schema_coverage` are percentages converted to basis points;
  `fail_on_type_mismatch` is `max_type_mismatches = 0` and wins when both are
  set.
- **Exit codes.** `0` when every rule passes; `1` when any rule fails (the
  report is still printed in full, like `doctor`); `2` for clap usage errors;
  `1` plus the usual `{"error":{"code":"<kind>","message":"..."}}` envelope
  for a runtime failure (missing policy file `policy_io`, invalid policy
  `invalid_policy`, invalid baseline `invalid_baseline`).
- **Baseline.** `nasca policy baseline` (or `nasca report --write-baseline`)
  writes `{ format_version, commit, generated_at, nasca_version, metrics }` to
  the baseline path: `--baseline`, then `[policy].baseline`, then
  `.nasca/baseline.json`. When a baseline is loaded, its value becomes the
  limit for that metric (the absolute policy limit is not additionally
  enforced): a metric already out of policy is grandfathered, and a value
  better than the baseline may not regress past it ("fail only on
  regressions"). A baseline rate with a zero denominator is not a measurement
  and yields no baseline limit, so the policy limit still applies. An
  explicitly configured baseline that is missing is a `baseline` violation
  (fail closed) unless `allow_regressions_vs_baseline = true`, which ignores
  it without failing (a loaded baseline is always echoed in the report, just
  not compared). A default-path baseline is optional and used only when it
  exists. Baseline commits are the working tree's git `HEAD`.
- **CI.** A policy example runs against a benchmark-shaped workspace in this
  repository's own suite (`tests/issue106.rs`), and a typical CI step is:

  ```yaml
  - name: Nasca policy
    run: |
      cargo run --locked --quiet -- policy check --policy nasca.toml --json
  ```

  Record the baseline once (`nasca policy baseline`) and commit it if CI must
  compare against it; note `.nasca/` is usually gitignored, so point
  `baseline` at a tracked path for shared baselines.

### Evidence-aware change report (issue #107)

`nasca changes --from REF [--to REF] [--spec PATH] [--vimanam PATH]`
(CLI; also MCP `nasca_changes`, which defaults `from` to the workspace pin and
bounds the returned `changes` list) reports the contract difference between two
committed revisions, joined to the evidence recorded for each element:

- **Revisions.** `--from` is required, `--to` defaults to `HEAD`; both accept
  any commit/branch/tag/remote ref and resolve to a commit through the same
  hardened `git` path as `refresh` (empty, option-looking, whitespace, or
  unresolvable refs are `invalid_git_ref`). Only committed revisions are
  compared: a dirty working tree produces a warning in the report and its
  uncommitted files are never read.
- **Contract sources.** With `--spec PATH`, each side is
  `git show <rev>:PATH` (parsed as YAML/JSON) plus the sibling
  `evidence.json`; a spec missing at one revision is an empty contract with a
  warning, and missing at both is `invalid_spec_path`. `--spec` mode writes
  nothing into the repository (Vimanam staging goes to the system temp
  directory), so it works in a read-only checkout. Without `--spec`, each
  revision is materialized as a detached `git worktree` under `.scratch/`, the
  workspace database is copied in with a read-only SQLite `VACUUM INTO` backup
  (the source is never opened read-write or migrated), and `assemble`
  re-verifies stored fragments against that revision's tree. Assembly drops
  stale elements (and requeues their tasks) only in the throwaway copy; the
  real workspace is untouched. `--spec` paths are confined: absolute paths
  and `..` are `invalid_spec_path`.
- **Structural diff.** When the configured `vimanam` binary (explicit
  `--vimanam`, else `NASCA_VIMANAM_BIN`, else `PATH`) answers `diff --help`,
  `vimanam diff <old> <new> --format json` is the engine; its change records
  are mapped to Nasca pointers and deduplicated by `same_edit_as`. A missing
  or incompatible binary degrades with a warning to Nasca's built-in diff of
  the two parsed documents (operations, parameters, request bodies, responses,
  component schemas, media types, enums, items, requiredness, `$ref` targets),
  so the command works standalone.
- **Evidence join.** Each [`Change`] carries a canonical pointer. The lookup
  tries the exact pointer, then the pointer with trailing schema keywords
  stripped (`type`, `required`, `format`, ...), and records the matched
  element's pointer, grade, and `file:line` citation from `evidence.json` on
  the older (`evidence_before`) and newer (`evidence_after`) side. A missing
  element stays `None`; affected operations for schema changes come from the
  `$ref` graph of both documents.
- **Classification.** Breaking: removed operations/responses/media types,
  required request parameters added, requiredness or types narrowed, response
  property removal, enum values removed, incompatible `$ref` retargets, path
  moves. Review: same-shape schema/property renames, equivalent `$ref`
  retargets, enum additions, security changes. Non-breaking: added operations,
  optional parameters, added responses, optional properties, widened types.
- **Report.** `ChangeReport { from, to, spec_path?, engine, vimanam_version?,
  summary { breaking, non_breaking, review, operations_added/removed/changed },
  sides { from, to }, changes[], warnings? }`, sorted deterministically by
  `(severity, pointer, kind, ...)` and de-duplicated; `--json` prints it, the
  default output is a Markdown PR comment. Exit `0` even with breaking
  changes (a report, not a gate), `1` for runtime errors, `2` for usage.

### Why Stdio Is Default (and How HTTP Remains Additive)

- **Zero daemon lifecycle:** Nexus spawns `nasca mcp --repo .` on session start and closes it on exit — no background processes or port collisions across repos.
- **Zero auth / Origin-guard surface:** Local stdio pipes cannot be hit by cross-origin browser requests.
- **Universal Nexus support:** Works out-of-the-box with `nexus claude`, `nexus codex`, and `nexus opencode`.
- **Future HTTP:** Because handlers live in `App` and `rmcp` separates service handlers from transports, adding `nasca mcp --http 127.0.0.1:<port>` later is a pure transport swap.

### SARIF export (issue #111)

`--sarif [PATH]` (`PATH` defaults to `-`, stdout) on `report`, `verify`,
`check`, and `policy check` serializes findings as SARIF 2.1.0 for GitHub code
scanning and SARIF-aware editors. `src/sarif.rs` owns the document shape
(`$schema`, `version`, one `runs[]` entry with `tool.driver { name: "nasca",
informationUri, version, rules[] }` and `results[]`), a stable rule catalogue
(one rule per finding kind, `nasca/<family>/<kind>`), deterministic ordering
(rules by id, results by `(ruleId, file, line, pointer, taskId, message)`), and
partial fingerprints (SHA-256 of
`ruleId|taskId|targetKey|pointer|file|startLine|endLine|identity`). `App::sarif_findings`
gathers report-level findings read-only from `state.db`: unresolved drops with
their stored citation (drops on done tasks, drops whose pointer is kept again,
and `removed_since` retirement audit rows are skipped), stored type mismatches
and semantic findings (located through the fragment's kept-evidence pointer
index, falling back to the owning task's recorded span), path-template
findings, route exclusions (including unresolved mounts), open hygiene
requeues (only `pending`/`claimed`), and `unknown`/`absent` completeness rows;
the CLI adds verification stale claims/resets, policy violations, and (for
portable verification) a provenance-mismatch result. Locations are emitted
only for real citations as repo-relative `artifactLocation.uri` with
`uriBaseId: "%SRCROOT%"` and 1-based regions; findings without a citation
carry no location and name the pointer or target in the message, and a
citation path that is absolute or contains `.`/`..` is rejected during
portable sidecar validation and never becomes an artifact location.
`--sarif -` owns stdout (rejected with `--json` before the command runs); a
SARIF file leaves the ordinary report on stdout. With
`--write-baseline`, policy results use the pre-run baseline because the
baseline is written after the export. There is no MCP tool for export; the
GitHub Action (`sarif: true`, `sarif-file` output) writes the file for
`github/codeql-action/upload-sarif`.

---

## 8. Vimanam Integration (`nasca check` + Downstream)

Nasca integrates with the external **Vimanam** CLI through runtime capability probing; it does not hardcode a binary path or expected version:

1. **OpenAPI 3.1.0 native support (`#167`):** `nasca assemble` emits `openapi: "3.1.0"` with JSON Schema 2020-12 (`type: ["string", "null"]` rather than `nullable: true`).
2. **Hygiene loop (`nasca check` via `#238` + `#241`):**
   - **CLI/MCP:** `nasca check [--spec PATH] [--vimanam PATH]` (with global `--json`/`--repo`) and MCP `nasca_check` (`spec`, `vimanam`, `timeout_secs` optional) both delegate to `App::check(&VimanamOptions)`. Exit `0` on success or clean degradation, `1` on runtime/IO failures, `2` on usage errors. Under `--json`, a missing explicit spec is `io_error` (`AppError::Io`), whereas `vimanam` invocation, Contract v2 JSON, or surface/parse failures are `check_error` (`AppError::Check`).
   - **Binary selection:** Precedence is explicit option (`--vimanam PATH`, MCP `vimanam`, `VimanamOptions.binary`) > `NASCA_VIMANAM_BIN` environment variable > `vimanam` resolved through `PATH`. `VimanamOptions::default()` (used by CLI and MCP when no explicit binary is given and by `App::check_default`) applies the env/`PATH` fallback.
   - **Contract v2 invocation (`#238`):** Runs `<binary> --version`, probes `<binary> surface --help`, then invokes `<binary> surface <spec>` (the verified upstream CLI shape) for single-spec Contract v2 JSON (`schema_version == 2`, `contract.format == "openapi"`). No user-controlled extra arguments are passed. Every invocation has a 30 second default timeout; on Unix each child runs in its own process group, a timeout kills the entire group (SIGKILL), and reader-thread joins are bounded by the same overall deadline (detached rather than hanging if descendants keep pipes open). `surface` stdout is capped at 16 MiB and stderr excerpts are bounded/sanitized.
   - **Version/capability policy:** The version is parsed dynamically from the configured binary's `--version` output and only reported; it never gates readiness. Capability gating is behavioral: `surface --help` must exit 0 and its combined output must be empty or mention `surface` (functional help), so stale legacy top-level help without a `surface` subcommand is rejected. Outcomes are `Ready { version }`, `Missing`, `TooOld { version }`, or `SurfaceUnavailable { version, reason }`. `Missing`/`TooOld`/`SurfaceUnavailable` degrade cleanly: `CheckResult.status` is `Degraded { reason }`, findings/requeues are empty/zero, the CLI/MCP reports a clear warning and exits successfully, and standalone `assemble`/`probe`/`report` remain unblocked. Only a failed `surface` execution or invalid/unsupported JSON is an error.
   - **Spec assembly on demand:** With no explicit spec, the target is `<repo>/openapi.yaml`; if missing, `App::check` runs `App::assemble(false)` first (emitting `openapi.yaml` + `evidence.json` with persisted `meta` title/version/servers when present). An explicit `--spec` resolves relative to the repository root and must already exist (missing spec is an `io_error`, not a `check_error`).
   - **Findings (`#241` dedup):** Pure `derive_hygiene_findings(ContractSurface)` produces `HygieneFinding { kind, task_id, target_key, pointer, element_kind, detail, dedup_key, expected, observed }` for:
     - `missing-operation-description`: operation with neither non-blank `summary` nor non-blank `description` (summary-only or description-only counts as described); `task_id = route:<METHOD> <path>`, pointer = canonical route pointer, `element_kind = operation`.
     - `unresolved-ref`: result/argument with `attributes.$ref` or `attributes.schema.$ref` naming `#/components/schemas/<X>` that has no `type` entity named `<X>`, or `references[]` containing an id absent from the surface entity ids; owning route task, pointer `/paths/<METHOD path>/responses/<status>` (result, `element_kind = statusCode`) or `/requestBody` (argument, `element_kind = requestField`).
     - `missing-response-schema`: result with 2xx status other than `204` whose attributes are null/empty or lack all of `$ref`, `type`, `schema`, `properties`; pointer `/responses/<status>`, `element_kind = statusCode`.
     - `unused-component-schema`: `type` entity whose id never appears in another entity's `references[]` (self-references do not count); `task_id = schema:<name>`, pointer `/components/schemas/<name>`, `element_kind = requestField` (matching the app's schema-declaration kept-element convention).
     Findings are sorted deterministically by `(kind, task_id, pointer, element_kind, detail)` and deduplicated by `(kind, task_id, pointer)` (`dedup_key = "<kind>|<task_id>|<pointer>"`).
   - **Requeue mapping:** One `requeue:<target_key>` task per distinct affected canonical `route:...`/`schema:...` task. Findings for a task are sorted by `(kind, pointer, element_kind, detail)`; the first is representative and its `kind` becomes both `RequeuePayload.reason` and `hygiene_finding`. `canonical_task_id`, `canonical_kind` (`route`/`schema`), `pointer`, `element_kind`, `expected`, and `observed` come from that finding; `http_status`/`response_json` are `None`; canonical task source spans/schema index (and schema `source_kind`) are copied when the task row exists. Existing terminal (`done`/`excluded`) requeue rows reopen to `pending` with lease cleared; pending/claimed rows keep status and lease. `CheckResult` is serialized identically by CLI `--json` and MCP.
   - **Local `type-mismatch` findings (issue #89):** when the surface check is ready, `App::check` also appends `type-mismatch` findings re-derived read-only from stored verified schema fragments versus canonical schema task `property_metadata` (one per mismatching property; same requeue grouping/reopen semantics). Clean degradation stays zero-findings/zero-requeues.
   - **Local semantic findings (issue #101):** when the surface check is ready, `App::check` also appends `nullability-mismatch`, `rename-mismatch`, `status-code-mismatch`, and `request-response-swap` findings re-derived read-only from stored verified schema/route fragments (same requeue grouping/reopen semantics; status evidence comes from the canonical route task's handler span, swap derives from nearby schema spans and schema-index citations). `SubmitResult.semantic_findings` and `Report.semantic_findings` expose the same findings; `PropertyDraft.nullable` is emitted as a JSON Schema 2020-12 type array.
   - **Local path-template findings (issue #99):** when the surface check is ready, `App::check` also appends `missing-path-parameter`, `undeclared-path-parameter`, `duplicate-path-parameter`, `duplicate-path-template`, and `unsupported-path-template` findings re-derived read-only from stored verified route fragments (same requeue grouping/reopen semantics, canonical raw route task id/target key, pointer at the stored raw operation base). Surface-derived findings for the normalized spec path (`/users/{id}`) are mapped back to the stored raw route identity (`route:GET /users/:id`, `/paths/GET ~1users~1:id`) before requeueing, so `canonical_task_id` names a real task row and its source spans are copied. Assembly derives the same findings, skips the affected operations, and enqueues the requeues in its apply transaction; the emitter independently rejects any invalid path/parameter pair.
   - **Real-binary integration test:** `tests/vimanam_real_binary.rs` runs `App::check` against a real `vimanam` binary selected by the `NASCA_TEST_VIMANAM_BIN` environment variable (never a hardcoded path or expected version). When the variable is unset or blank the test returns early as a skipped pass; when set it asserts ready status, a non-empty dynamically parsed version, a `missing-operation-description` finding for a bare operation, and at least one hygiene requeue. CI runs the test suite without `NASCA_TEST_VIMANAM_BIN` set (so this test is a skipped pass); real-binary verification is run locally with `NASCA_TEST_VIMANAM_BIN=<path-to-vimanam> cargo test --locked`.
3. **Policy gate for CI (`nasca policy`, issue #106):** `nasca policy check` evaluates the `[policy]` thresholds from `nasca.toml` against the workspace report, the read-only `verify` plan (stale citations), and mount exclusions, with an optional baseline for gradual adoption. `nasca verify --policy PATH` folds the same evaluation into verification, and `nasca report --write-baseline` records the baseline. Exit `0` passes, exit `1` reports violations as stable JSON reasons (`rule`, `limit`, `actual`, `source`, `message`) so a CI job can gate on the same numbers the docs publish. There is no MCP tool for the policy gate; MCP callers use `nasca_report` for the metrics.

4. **Downstream deliverables (external `vimanam` CLI commands, not Nasca tools):**
   - **Agent skill tree (`#239`):** `vimanam openapi.yaml --output-mode skill -o ./<skill-out>` writes an agent-navigable `SKILL.md` tree into that output directory from Nasca's verified spec (for example `-o ./ha-skill` for the Home Assistant skill). It uses the same configured `vimanam` binary as `nasca check` (explicit `--vimanam` / MCP `vimanam` argument > `NASCA_VIMANAM_BIN` > `PATH`); Nasca does not hardcode its path or version.
   - **Breaking-change diff (`#246` + `#209`):** `vimanam diff <old> <new>` compares two spec files and classifies changes as breaking, non-breaking, or needing review; `--fail-on-breaking` exits 3 when non-accepted breaking changes exist, and `--accept <FILE>` (or `.vimanam/accept.toml`) accepts known changes. In vimanam 2.7.x the Git-ref form is `vimanam diff --from-ref <old-ref> --to-ref <new-ref> --spec <path>`. For a dated timeline across refs with per-step changes and first-seen refs, use `vimanam history --from-ref <ref> --to-ref <ref> --spec <path>` (JSON contract 2 in 2.7.x; `--refs commits` walks commits touching the spec, `--refs tags` is the default), not `vimanam diff`. Run Nasca on two historical commits (for example via `git worktree`) and feed the two `openapi.yaml` files or refs to these commands.

5. **Evidence-aware change report (`nasca changes`, issue #107):** The Nasca command in §7 compares two committed revisions and joins every structural change to the `evidence.json` element and citation on both sides. It uses the same configurable `vimanam` binary for the structural diff when the binary provides `diff` (`vimanam diff <old> <new> --format json`; capability probed behaviorally, version reported only), and always has the built-in Nasca diff as a clean fallback. Without `--spec` it materializes each revision in a scratch worktree and assembles the stored workspace fragments there, so the evidence is Nasca's own verified provenance at each revision rather than a claim from the working tree.

---

## 9. Live Probing Specification (`nasca.probe.toml`)

```toml
base_url = "http://127.0.0.1:8080"
# Refuses non-localhost unless BOTH `--allow-remote` and `--confirm-remote` are passed.

[auth]
# Optional header expansion from environment variables only (never hardcoded secrets)
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
```

### Generating a Plan from the Assembled Spec (`#88`)

`nasca probe --plan-from-spec [--out PATH] [--force]` (MCP:
`nasca_probe { "plan_from_spec": true, "out"?: "...", "force"?: true }`)
writes a reviewable `nasca.probe.toml` skeleton instead of executing a plan.
It is mutually exclusive with normal probe execution: `--config` (other than
its default), `--allow-remote`, `--confirm-remote`, `--check-unauthenticated`,
and `--timeout-secs` conflict with `--plan-from-spec` (CLI exit `2`; MCP
`invalid_arguments`), and `--out`/`--force` require `--plan-from-spec`.

- **Source of truth (no new dependency):** the plan is generated from the
  same effective data `nasca assemble` emits to `openapi.yaml`: stored
  verified fragments are re-verified read-only against the working tree and
  pruned to their kept pointers (no store mutation and no `openapi.yaml`
  write). `yaml-rust2` 0.13.2 was checked as the latest maintained pure-Rust
  YAML parser on crates.io (2026-11-21) but was not added; deriving from the
  emitter's own internal data avoids a second parser dependency and keeps
  generation equivalent to the assembled spec. An empty workspace (no
  verified fragments) or a spec with no route operations fails with
  `probe_error`; malformed stored fragments fail with
  `invalid_stored_fragment`.
- **Output and safety:** `base_url = "http://127.0.0.1:8080"` is still
  validated against the localhost-only policy (remote hosts are never
  generated). The default output is `<repo>/nasca.probe.toml`; relative
  `--out` paths resolve against the repository root and absolute paths are
  accepted by the CLI (MCP confines `out` to the repository root). An existing
  file is refused with `output_exists` unless `--force`/`force: true` is
  given. Writes are atomic: the document is staged to a sibling temp file and
  committed by no-clobber hard link (or atomic rename with `force`).
- **Auth:** when any verified route security scheme exists, the
  lexicographically first scheme emits `[auth]` with `${ENV_VAR}` templates
  only: `bearer`/`oauth2`/`openIdConnect` → `Authorization: Bearer
  ${NASCA_PROBE_TOKEN}`, `api_key` → `header_name` (else scheme name): `${NASCA_PROBE_TOKEN}`,
  `basic` → `Basic ${NASCA_PROBE_TOKEN}`, `digest` → `Digest
  ${NASCA_PROBE_TOKEN}`. Conflicting verified schemes for one name fail with
  `probe_error`.
- **Ready GET steps:** a `GET` on the ordinary `http` transport is emitted
  active when it has no required non-path parameters, has no unsupported
  placeholder form, and every path placeholder (`{id}`, `:id`, `<id>`) is
  either absent or chained from an earlier ready `GET`. Any non-empty segment
  shaped `{...}`, `<...>`, or `:...` is recognized as a placeholder (including
  hyphens/dots such as `{user-id}`/`{file.name}`); the raw inner name is used
  to match declared path parameters and `sanitize_identifier` produces the
  variable name. Constrained forms (`{id:[0-9]+}`, `<int:id>`) extract the
  parameter name; catch-all/wildcard forms (`{*rest}`) are recognized and
  force the step commented with an `unsupported path placeholder` TODO instead
  of being emitted as a literal static path. Path-parameter variable names
  derive from the nearest static path segment before the placeholder
  (`/api/runs/{id}` → `run_id`; non-`id` names keep their sanitized name);
  colliding placeholder identities get deterministic `_2`, `_3`, ... variable
  suffixes, and rendered paths use `{{var}}`. Provider id-field matching tries
  the raw and sanitized parameter name against raw and sanitized field names
  before falling back to the first ranked id field. A provider matches when its canonical path
  equals the canonical path prefix before the placeholder (so `/api/runs`
  supplies `/api/runs/{id}` and `/api/runs/{id}/config`), and its primary
  documented 2xx response schema has an id-like field (`id`, `uuid`, `key`,
  `*_id`, or camelCase `*Id`). Save hints only use an exact 2xx or `2XX`
  response — `4xx`/`5xx`/`default` never contribute saves — preferring a
  top-level id-like field (`$.id`) and otherwise looking for
  `items`/`data`/`results` array fields (or any array field whose item object
  has an id-like field), emitting `$.items[0].id`. Because a scalar `$ref`
  schema does not reveal an array-wrapped response body, a list endpoint
  whose schema is a scalar `$ref` can only be saved when that schema itself
  has an id-like field; array-wrapped `$.items[0].id` hints require an array
  field in the drafted schema.
- **Commented steps:** `POST`/`PUT`/`PATCH`/`DELETE` steps are emitted
  commented out by default (`# [[steps]]` plus TODO comments), with a JSON
  body generated from the cited request schema (`""`, `0`, `false`, `[]`,
  recursive nested objects / `{}`); non-HTTP transports, `GET`s with required
  non-path parameters, unsupported placeholders, and unchained path-parameter
  `GET`s are also commented out with TODO comments instead of guessed values.
  `expect_status` uses the documented exact 2xx codes (sorted, deduped); a
  `2XX` range expands to `[200]`; when no exact 2xx entry exists the fallback
  is directly `[200]`; `4xx`/`5xx` exact codes and `default` are ignored and
  never enter `expect_status`. The generated document is parsed and validated
  even when `ready_steps == 0` (so invalid `[auth]` header names fail
  generation before writing).
- **Ordering and determinism:** steps are sorted by path then method rank
  (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`), then stable
  topological ordering keeps chain providers before dependents. Names are
  stable method+path slugs (`get-api-runs`, `get-api-runs-id-config`) with
  `-N` suffixes on collision; duplicate operations dedupe; output contains no
  timestamps and is byte-identical across repeated runs.
- **Result (`ProbePlanResult`):** `path`, `toml`, `base_url`, `steps`,
  `ready_steps`, `commented_steps`, `auth_configured`, `overwritten`.

### Probe Rules

- **Localhost safety lock:** Only `127.0.0.1`, `localhost`, and `[::1]` are allowed by default; remote hosts require both `--allow-remote` and `--confirm-remote`.
- **Origin-only `base_url`:** `base_url` must be an origin with no path component other than empty or `/` (for example `http://127.0.0.1:8080` or `http://127.0.0.1:8080/`); any other path such as `/base` is rejected with `InvalidBaseUrl` so step paths are always joined at the origin root instead of silently discarding a base path. Plans can only be built through constructors that validate `base_url` against the stored policy, and the runner revalidates that policy before sending any request.
- **Sanitized output:** Run and step summaries, `Serialize` output, and `Debug` formatting never include expanded `[auth]` values, response bodies, or saved variable values.
- **Unauthenticated auth check:** For routes citing `security` (e.g. `bearer`), optionally run an unauthenticated probe first to confirm `401`/`403` and upgrade the security element to `observed`.
- **`$ref` traversal:** When a response references `#/components/schemas/RunSummary`, field confirmations upgrade `observed(n)` on the shared schema itself while preserving its original `file:line` citation.
- **App/CLI/MCP persistence semantics (`App::probe`):**
  - A validated plan runs through `ProbeRunner` against kept, pruned verified
    fragments only; dropped elements are never reconciled or upgraded. Stored
    fragments are validated and pruned **before** any HTTP request, so a
    malformed stored row fails fast with `invalid_stored_fragment`, sends no
    live traffic, and writes no `probe_runs` row.
  - Steps are matched to stored routes by method + canonicalized path
    template only (`ProbeTarget::matches_route`) when selecting a route; the
    step-name shortcut is never used for route selection.
  - Plan load/validation failure (including remote refusal) returns a
    structured `probe_error` and writes **no** `probe_runs` row. A preflight
    failure after plan acceptance (missing auth env var, invalid expanded
    header) writes a finished `probe_runs` row whose sanitized `summary_json`
    carries the structured error, then returns `probe_run_error`.
  - Every successful run persists one `probe_runs` row with sanitized step
    summaries, upgrades existing kept evidence records in place (grade only;
    citation, element kind, and ordering preserved; missing fragment rows or
    pointers are skipped and counted, never appended), and enqueues one
    requeue task per unique `requeue:<target_key>`. The fixture is rebuilt and
    reconciliation runs inside the `IMMEDIATE` persistence transaction (after
    HTTP execution), so concurrent probe runs accumulate observed counts from
    the latest committed evidence instead of overwriting them. Existing
    evidence and updates use the same route-parameter compaction remap as the
    pruned draft, with the inverse remap applied to stored rows on write-back.
    When multiple mismatches share a target, the first witness's payload is
    kept and later mismatches fold into that single task. Terminal
    (`done`/`excluded`) requeue rows are reopened to `pending` with
    `claim_id`/`claimed_at` cleared; existing pending or claimed rows preserve
    their status and lease. Requeue payloads copy canonical task source
    spans/schema index and (for schema tasks) `source_kind`.
  - `nasca probe` exits `0` even when steps mismatch or requeues are enqueued;
    mismatches are structured result data, not runtime failures. Runtime and
    preflight errors exit `1` (with the shared JSON error envelope under
    `--json`).
- **Verdicts (`src/core/probe.rs`):**
  - `confirmed` → increments `observed` count; never requeues.
  - `typeMismatch` / `missingRequired` / `undocumentedField` / `unexpectedStatus` → never sets `observed`; creates a `requeue` task containing the real HTTP status and sanitized response JSON so the Nexus agent can fix the draft with real code + live evidence.
  - Body-level mismatches that requeue the `/responses/{status}` pointer — invalid/empty JSON when a body is expected, non-object JSON bodies, and dangling `$ref` responses — emit **no** status `EvidenceUpdate` for that pointer (a mismatch never also confirms it).
- **Non-JSON routes:** `sse` (`text/event-stream`) and binary responses (e.g. `image/jpeg`) are verified on status code + `Content-Type` header only, without attempting JSON parsing.
- **Consumed by change reports:** `nasca changes` (§7) reads the evidence sidecar, so a probe-confirmed element appears in a contract change report with its upgraded `observed:N` grade and the original `file:line` citation preserved by reconciliation.

### Portable verification of observation claims (`#110`)

`observed:N` is a runtime fact: it says a live probe confirmed the element `N`
times. A sidecar plus checkout cannot reproduce it, so portable verification
(`nasca verify --spec --evidence`) never claims to. It reports every observed
entry in `observed_resets[]` with its recorded count and demotes it to `cited`
for the standalone gate when the recorded citation still verifies (a stale or
absent citation is flagged instead). The grade and count remain in
`evidence.json`; only the report's trust classification changes. Reproducing
the observation requires the original workspace or a new probe run against a
live server (`nasca probe`, above).

---

## 10. Target Verification Plans

### Target A: Kindread (`nrynss/ai-ville`, local repo `/home/nryn/work/ai-ville`)

- **Surface:** Rust `axum` + SQLite in `sim/src/server.rs` (20 `.route(` registrations yielding 21 operations across `/api/runs/*`, `/api/operator/*`, `/healthz`, `/api/health`, plus SSE `/api/runs/{id}/replay/stream` and WebSocket `/ws/runs/{id}`, 1 static fallback, and 2 MCP routes). Under default discovery (issue #86, re-verified) this is 24 route tasks (23 `paths` operations plus the `GET /*` fallback drafted as `x-static-fallback`) and 2 route exclusions; `--include-tests` restores the test-fixture `POST /chat/completions` (25 route tasks / 3 exclusions). The `docs/benchmarks/kindread.mdx` scorecard numbers predate the policy change and are annotated there.
- **Evidence mix:** Typed `serde` structs (`domain.rs`, `protocol.rs`, `operator.rs`) give `static` schemas alongside inline `serde_json::json!{}` payloads (`cited`).
- **Live probing:** Boots in <1s against a throwaway SQLite DB using `MockBrain` and `allow_ungated_writes` (plus a gated run to probe `401` auth rejection on `/api/operator/*`).
- **Drift demo:** Run Nasca against an earlier commit and `HEAD` (160 commits total) and diff with a current `vimanam`.

### Target B: Home Assistant (`home-assistant/core`)

- **Surface:** Scoped core REST API (`--include "homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**"`, ~25–40 `HomeAssistantView` endpoints over Python `aiohttp`).
- **Live probing:** Local Home Assistant core instance on SQLite with the built-in `demo:` integration (`light.bed_light`, sensors, climate, history) + long-lived access token in `${HA_TOKEN}`.
- **Spot-check & skill output:** Compare generated operations/fields against <https://developers.home-assistant.io/docs/api/rest/> and package the verified spec into an agent skill tree using `vimanam --output-mode skill`.

### Target C: Express (`janikdotzel/demo-shop-api`)

- **Surface:** Public TypeScript Express demo shop API (`janikdotzel/demo-shop-api` at commit `657d83ba73e735e0abe7e417da1580fc66fd2e8f`): 9 TypeScript interfaces and 9 local route declarations across `src/app.ts`, `src/products/product.routes.ts`, and `src/orders/order.routes.ts`; isolated shallow clone under `.scratch/express-bench`.
- **Discovery/benchmark:** Default discovery yields 9 canonical route tasks (the cross-file router factories resolve through static bindings, so the 9 declarations no longer collapse and there are 0 `mounted_router_unresolved` exclusions), 9 schemas, and 4 `test_code` files; 63/63 drafted elements kept with 0 drops (45 static, 18 cited), assembled to 6 paths / 9 operations / 9 schemas and verified by `nasca verify`. See `docs/benchmarks/express.mdx`.
- **Limits:** No live probing, Vimanam `check`, or drift diff was run for this benchmark; route drafts are minimal status-only responses and cross-file router mounts that cannot be statically resolved remain explicit exclusions.

### Target D: FastAPI (`fastapi/full-stack-fastapi-template`)

- **Surface:** Public FastAPI full-stack template (`fastapi/full-stack-fastapi-template` at commit `19245037d83a87900fa78a23940a315cc98c8cc4`): 23 HTTP operations across five router modules under `backend/app/api/routes/`, mounted through two include levels (`app.include_router(api_router, prefix=settings.API_V1_STR)` → `api_router.include_router(...)` → `APIRouter(prefix=...)`), plus 20 Pydantic/SQLModel schemas; isolated shallow clone under `.scratch/fastapi-bench`.
- **Discovery/benchmark:** Default discovery yields 23 canonical route tasks under `/api/v1` with 0 route exclusions and 15 `test_code` files, 17 reachable schemas (3 parked), and 0 unknown-seed routes; a scripted drafter produced 159/159 kept elements with 0 drops (79 static, 80 cited), assembled to 15 paths / 23 operations / 17 schemas and verified by `nasca verify`. Contract completeness documents 140 of 191 known-or-unknown rows (73.30%; the report has 222 rows in total). See `docs/benchmarks/fastapi.mdx`.
- **Second app (discovery only):** `nsidnev/fastapi-realworld-example-app` at `029eb7781c60d5f563ee8990a0cbfb79b244538c` yields 19 routes across three levels of cross-file routers with a settings-derived `/api` prefix, 28 schemas (20 reachable), and 0 route exclusions.
- **Limits:** No live probing, Vimanam `check`, or drift diff was run; scripted route drafts are minimal (path parameters, one response, no inline response properties), so the 12 reported `status-code-mismatch` findings reflect draft minimality; dynamic prefixes and Pydantic `alias_generator` configuration are not interpreted.

### Target E: Go (`go-chi/chi`)

- **Surface:** Public chi router repository (`go-chi/chi` at tag `v5.5.0`, commit `3a33ba578e0dd93444e0ff386cc26e665d92e31e`): 43 `net/http`/chi operations across the library, middleware, and `_examples` apps, plus 32 Go structs; isolated shallow clone under `.scratch/go-bench`.
- **Discovery/benchmark:** Default discovery yields 43 canonical route tasks with 6 route exclusions and 33 `test_code` files, and 32 schemas (all kept by fail-open reachable selection because 11 routes have unknown handler seeds). A scripted drafter produced 258/258 kept elements with 0 drops (165 static, 93 cited), assembled to 32 paths / 38 operations / 32 schemas and verified by `nasca verify`. Contract completeness documents 145 of 336 known-or-unknown rows (43.15%; the report has 404 rows in total). See `docs/benchmarks/go.mdx`.
- **Limits:** No live probing, Vimanam `check`, or drift diff was run; one panic-only route stays undrafted, and four `{id}` operations are requeued because the parameter name appears only in the template string (no citable code line).

### Agent cost and extraction efficiency (#120)

- **Measured:** 2026-12-20 with `scripts/bench/agent-cost.mjs` over the FastAPI, Go, and Express benchmark workspaces (fresh copies under `.scratch/agent-cost/`, each with a pristine `.nasca/`). The agent is the deterministic scripted drafter in the script (no model); token counts are the documented approximation `ceil(bytes / 4)`.
- **Result:** 133 claims, 138 submissions, 5 resubmissions, 6 dropped elements (1.23% of 486 proposed), 677,457 approximated input tokens and 32,365 output tokens, 67.4 output tokens per kept element, and 50,289 retry-overhead tokens on the Go run (49,129 input re-sent, 9.9% of its input, plus 1,160 output in superseded attempts). Payloads total 2,388,508 bytes over 8,120 cited source lines (294 bytes/line, 10.1x the cited source bytes). See `docs/benchmarks/agent-cost.mdx`; the JSON transcripts are in `scripts/bench/data/`.
- **Limits:** Token counts are byte approximations, not provider usage; the scripted drafter is minimal, so its drafting accuracy is not scored here; one Go route (`GET /panic`) stays claimed; requeues are the post-assembly semantic findings, not adapter errors.

---

## 11. Documentation as First-Class Citizen & `vimanam.dev/nasca`

Documentation lives inside `noemaforge/nasca` and is written alongside each build stage — never left to the end:

- **`README.md`:** Problem statement, 30-second quickstart (CLI + `nasca mcp` config for `nexus claude` / `codex` / `opencode`), evidence grades (`static` / `cited` / `observed` / `inferred`), and live Kindread + Home Assistant scorecards.
- **`formal/README.md`:** Vimanam-style specification: theorem table, model boundaries (what Lean proves vs. what Rust/HTTP handles), and reproducible check commands.
- **`skills/nasca/SKILL.md`:** thin skill wrapper delegating to the `nasca_spec_repo` MCP prompt and tools (setup snippet, workflow outline, citation rules, evidence grades, docs pointers).
- **`docs/*.mdx`:**
  - `quickstart.mdx`
  - `evidence-and-citations.mdx`
  - `adapters.mdx`
  - `probing.mdx`
  - `cli-and-mcp.mdx`
  - `nasca-hearts-lean.mdx`
  - `benchmarks/kindread.mdx`, `benchmarks/home-assistant.mdx`, `benchmarks/express.mdx`, `benchmarks/fastapi.mdx`, `benchmarks/go.mdx` & `benchmarks/agent-cost.mdx`
- **Starlight site & `vimanam.dev/nasca`:** `site/` inside `noemaforge/nasca` builds an Astro Starlight site matching Vimanam's doc quality, deployed to Cloudflare as Worker `nasca-docs` and exposed at **`vimanam.dev/nasca/`** via Worker routes `vimanam.dev/nasca` and `vimanam.dev/nasca/*` (`site/wrangler.toml`, `base: '/nasca'`, assets from `dist/nasca`, `workers_dev = false`). The rest of `vimanam.dev` keeps being served by the existing `vimanam-docs` Pages project. `npm run build` in `site/` syncs docs, builds `dist/nasca/`, and packages `dist/_worker.js` via `site/cloudflare/package.mjs`; `npm run deploy` (or CI `.github/workflows/docs.yml` with `CLOUDFLARE_ACCOUNT_ID` / `CLOUDFLARE_API_TOKEN`) publishes it. The cross-link from the Vimanam homepage lives in the separate `vimanam` repo (`site/cloudflare/home/index.html` nav/footer) and is deployed with that repo's Pages docs workflow.

---

## 12. Build Order (Nexus Auto opening phase, then OpenCode Go)

1. **Lean 4.37.0 Specs & Oracle (`formal/`):**
   Initialize `noemaforge/nasca`, write `Evidence`, `Citation`, `Discovery`, `Merge`, `Probe`, `Audit`, `OracleExport`, and `formal/README.md`. Pass `lake build --wfail`, axiom audit, and generate `formal/oracle/*.json`.
2. **Rust Core, State, Adapters, CLI, MCP & Core Docs:**
   Implement `src/core/` passing `cargo test --lib formal_oracle`, `.nasca/state.db` (SQLite WAL), `rust-axum` and `python-ha` adapters, citation gate, OpenAPI 3.1 + `evidence.json` emitter, `src/app.rs`, `clap` CLI, `rmcp` stdio MCP server (`nasca mcp`), and initial `README.md` + `docs/*.mdx`.
3. **End-to-End Kindread (`ai-ville`) Verification:**
   Connect `nexus claude` to `nasca mcp`, spec all Kindread routes, run `nasca probe` with `MockBrain`, run `nasca check` against a current `vimanam`, and produce a 2-commit `vimanam diff` drift report.
4. **End-to-End Home Assistant Verification:**
   Run `nasca` on scoped Home Assistant core REST views, probe locally against `demo:` integration, spot-check against official REST docs, and generate the Vimanam agent skill tree.
5. **Benchmarks, Site & Submission:**
   Publish benchmark MDX pages + Starlight `site/` at `vimanam.dev/nasca`, record demo video (including *"My favorite feature about Fireworks Nexus is…"* with a real example from the build), capture redacted Nexus dashboard screenshot, and submit on HackerSquad.
