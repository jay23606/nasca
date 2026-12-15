# Formal models of the Nasca trust boundary

A small Lean 4 development. It models the pure trust-boundary decisions of
Nasca's `src/core/` modules and proves their guarantees: evidence assembly is
order-independent, structural elements are never guesses, the citation gate
cannot be bypassed or fabricate `observed` evidence, route discovery is
deterministic and isolated from the citation gate, assembly never invents
provenance or leaves dangling `$ref`s, and probe mismatches requeue instead of
upgrading evidence.

Lean only: no Mathlib, no Lake dependencies, toolchain pinned in
`lean-toolchain` to `leanprover/lean4:v4.37.0`. `lake build --wfail` must pass
with no `sorry`, no `native_decide`, and every theorem must rest on Lean's
standard axioms alone.

> **Status (T1.1):** this is the empty project skeleton. The module files
> under `NascaProofs/` are placeholder headers; definitions and theorems
> arrive in T1.2–T1.9, the oracle exporter in T1.10, and the check scripts in
> T1.11. The theorem table below is the planned contract from the blueprint.

```bash
cd formal
lake build --wfail                     # the proofs
lake exe oracle                        # regenerate oracle/*.json (T1.10)
../scripts/formal/check-axiom-audit.sh # every theorem audited, standard axioms only (T1.11)
../scripts/formal/check-oracle.sh      # committed vectors match the models (T1.11)
```

```bash
cargo test --lib formal_oracle         # replay the vectors through the Rust (T2.7)
python3 -I scripts/formal/check-model-drift.py
```

## Layout

| Path | What it is |
| --- | --- |
| `NascaProofs/Evidence.lean` | `Evidence`, `ElementKind`, `mergeEvidence`, `isAdmissible`, `applyProbe` — mirrors `src/core/evidence.rs`. |
| `NascaProofs/Citation.lean` | `CitationFacts`, `SourceKind`, `DropReason`, `verifyElement`, `filterBatch` — mirrors `src/core/citation.rs`. |
| `NascaProofs/Discovery.lean` | Canonical `(Method, Path)`, `DiscoverySource`, `Transport`, `mergeDiscovered` — mirrors `src/core/discovery.rs`. |
| `NascaProofs/Merge.lean` | Flat canonical pointer table and `assembleSpec` — mirrors `src/core/merge.rs`. |
| `NascaProofs/Probe.lean` | `PrimType`, `ObservedPresence`, `ProbeVerdict`, `reconcile` — mirrors `src/core/probe.rs`. |
| `NascaProofs/Audit.lean` | `#print axioms` for every theorem (T1.9). |
| `OracleExport/` | `lake exe oracle`: writes `oracle/*.json` from the model definitions (T1.10). |
| `oracle/` | The committed oracle vectors (T1.10). |
| `models.toml` | Which Rust each model reads, with a fingerprint once the Rust core exists (see "Keeping the models in step with the Rust"). |

## What is proved

The definitions are the Rust, rule for rule and in the Rust's match order.
Each model file opens with a header that says which Rust it covers, how
values are abstracted, and its boundary: what it does not cover, so that
silence is not read as a guarantee.

### `Evidence.lean` (`src/core/evidence.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `merge_comm` | `mergeEvidence` is commutative: parallel assembly is order-independent. |
| `merge_assoc` | `mergeEvidence` is associative: grouping parallel merges does not change the result. |
| `merge_idem` | `mergeEvidence` is idempotent: merging an evidence value with itself is a no-op. |
| `structural_never_inferred` | No structural element may be `inferred`; structural facts are `static`, `cited` or `observed`. |
| `observed_positive` | An `observed` count is always at least 1 (`observed n` has `n >= 1`). |
| `probe_confirm_monotone` | A confirming probe never weakens evidence: it upgrades `cited` to `observed` monotonically. |
| `probe_mismatch_never_upgrades` | A probe mismatch never upgrades evidence to `observed`. |

### `Citation.lean` (`src/core/citation.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `kept_implies_valid` | Gate soundness: nothing enters `kept` unless every citation check holds or the source is `deterministicStatic`. |
| `accounting_conservation` | `proposed.length = kept.length + dropped.length`: every proposed element is either kept or accounted for as dropped. |
| `citation_never_observed` | Citation checking alone never fabricates `observed` evidence. |
| `counts_perm_invariant` | Kept/dropped counts are invariant under permutation of the proposed batch. |

### `Discovery.lean` (`src/core/discovery.rs`)

Planned theorem names are provisional until T1.6 settles the model.

| Theorem (planned) | Rust behaviour |
| --- | --- |
| `adapter_static_precedence` | Deterministic `adapterStatic` discovery takes precedence over `agentRegistered` for the same canonical `(Method, Path)` without double-counting. |
| `merge_order_independent` | `mergeDiscovered` is order-independent across adapters. |
| `trust_isolation` | No adapter can bypass the citation gate or emit `observed` evidence. |

### `Merge.lean` (`src/core/merge.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `assemble_subset_of_verified` | No fabrication: every emitted pointer traces to a verified input. |
| `every_spec_element_has_evidence` | 100% sidecar provenance coverage: every spec element carries evidence. |
| `resolved_refs_closed` | Every `$ref` target resolves inside `components/schemas`; no dangling pointers. |

### `Probe.lean` (`src/core/probe.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `mismatch_emits_task` | Every non-confirmed verdict (`typeMismatch`, `missingRequired`, `undocumentedField`, `unexpectedStatus`) emits a requeue task. |
| `mismatch_not_observed` | Mismatches never upgrade evidence to `observed`. |
| `confirmed_preserves_citation` | Live confirmation strengthens evidence to `observed` while keeping the original `file:line` citation. |
| `confirmed_no_requeue` | Clean runs terminate: confirmed verdicts enqueue no requeue task. |

## Model boundaries

**What Lean proves.** The finite and shallowly inductive decision logic of the
trust boundary:

- the `Evidence` lattice laws, admissibility of structural elements, and the
  evidence effect of probe confirmations and mismatches;
- the deterministic citation gate's soundness, drop accounting, permutation
  invariance and its inability to manufacture `observed` evidence;
- route-identity precedence and order-independent discovery merge, plus trust
  isolation of adapters from the citation gate and `observed` evidence;
- provenance coverage and `$ref` closure of the assembled spec's pointer
  table;
- probe verdict handling: requeue on mismatch, no `observed` upgrade on
  mismatch, citation preservation on confirmation, and termination on clean
  runs.

**What Rust and HTTP handle.** Everything outside those finite decision
functions, mirrored rule-for-rule in `src/core/`:

- raw strings, filesystem paths, repo confinement, symlink resolution, line
  ranges, snippet normalization/comment stripping and regex/anchor matching
  (`src/io/citation_reader.rs`);
- SQLite WAL state, task leases, drops and probe runs (`src/io/store.rs`);
- framework scanning for `rust-axum` and `python-ha` (`src/adapters/`);
- HTTP probing, variable capture, JSON parsing, localhost safety and
  `$ref` traversal (`src/io/probe_runner.rs`);
- OpenAPI 3.1.0 YAML and `evidence.json` emission (`src/io/openapi_emit.rs`);
- CLI and stdio MCP transports (`src/cli/`, `src/mcp/`) and the `vimanam
  2.7.0` CLI integration (`src/io/vimanam.rs`).

Lean never pulls raw strings, `HashMap`, or recursive JSON ASTs into proofs:
Rust computes the boolean/enum facts and `src/core/` mirrors the Lean
decision functions rule-for-rule.

## Differential oracle

`lake exe oracle` (T1.10) evaluates `Evidence`, `Citation`, `Discovery`,
`Merge` and `Probe` over exhaustive/representative generated inputs and writes
`formal/oracle/*.json`. `src/core/formal_oracle.rs` (T2.7) replays every
vector through the Rust `src/core/` functions under
`cargo test --lib formal_oracle` and asserts exact equality. The exporter is a
pure function of the Lean sources: regenerate with `(cd formal && lake exe
oracle)` after a deliberate model change.

## Keeping the models in step with the Rust

`models.toml` maps each modelled `.lean` file to the `src/core/*.rs` mirror it
describes. Once the Rust core exists, each entry carries a `read_digest`
fingerprint; `scripts/formal/check-model-drift.py` (T1.11) flags any core edit
until the model is re-read and bumped with:

```bash
python3 -I scripts/formal/check-model-drift.py --bump Evidence
```

## Hygiene

- Zero `sorry`.
- No `native_decide`.
- `lake build --wfail` must pass cleanly (warnings are errors).
- Every theorem is audited by `#print axioms` in `Audit.lean` (T1.9); only
  `propext`, `Classical.choice` and `Quot.sound` are permitted.
- Keep types finite or shallowly inductive (tables, `decide`, `omega`,
  shallow `List` induction).
