# Downloadable example outputs

Real terminal output from Nasca runs. Each example's `provenance.json` records
the Nasca version, repository commit, source commit, capture date, and exact
command list for that run (`quickstart-axum` and `walkthrough-express` were
captured with `nasca 0.1.1` at `308fc3db`; the `demo` example was re-captured
with `nasca 0.2.0` at `5f588ee37d7e54a1d71d192320e67ab08da7c54b`; `report-html`
was captured with the issue #116 build at `nasca 0.3.0`). Nasca output
is captured verbatim (never reformatted); input and derived files are called
out per example: `fragment-*.json` are the submitted drafts,
`probe-summary.txt` is a verbatim slice of `demo.txt`, and the
`README.md`/`provenance.json` files are documentation written around the runs.
`report-html` is the bundled demo workspace, not the Kindread benchmark: the
Kindread workspace with its submitted drafts was not retained, so its full
report cannot be reproduced here.

| Example | What ran | Source | Artifacts |
|---|---|---|---|
| [quickstart-axum](quickstart-axum/) | README/quickstart axum `RunSummary` fixture: init, discover, schema + route claims, assemble, report, explain, loopback probe, verify, stale-citation edit | reproduced in a scratch git repository at fixture commit `5b435d3` | `openapi.yaml`, `evidence.json`, `report.{txt,json}`, `explain-*.json`, `probe.{txt,json}`, `nasca.probe.toml`, `verify-stale.txt`, `verify.json`, the two submitted fragments |
| [demo](demo/) | `nasca demo --keep`, then report, explain, and verify in the kept workspace | bundled demo fixture at `5f588ee` | `openapi.yaml`, `evidence.json`, `report.{txt,json}`, `explain-*.json`, `probe-summary.txt`, `verify.json`, the full `demo.txt` narration |
| [walkthrough-express](walkthrough-express/) | `docs/walkthrough.mdx` on `janikdotzel/demo-shop-api`: schema + route claims, assemble, report, explain, live probe, Vimanam check, stale-citation verify | real repository at `657d83b` | `openapi.yaml`, `evidence.json`, `report.json`, `explain-route.json`, `probe.txt`, `nasca.probe.toml`, `check.txt`, `verify-stale.txt`, `verify.json`, the two submitted fragments |
| [report-html](report-html/) | `nasca report --html` in the kept `nasca demo` workspace: one self-contained offline explorer with summary, endpoint tree, filterable evidence table, explain-style detail panels, completeness, findings, and requeues | bundled demo fixture workspace | `report.html` |

Each directory has its own `README.md` with the exact commands and caveats, and
a `provenance.json` recording the command list, Nasca version and commit, source
commit, capture date, and a SHA-256 for every captured file.

## Where these are published

The docs site serves this tree under `/nasca/examples/` (there is no index
page; link files directly, for example
`https://vimanam.dev/nasca/examples/README.md`):
`site/scripts/sync-docs.mjs` copies `docs/examples/` into
`site/public/examples/` during `npm run build`, so the committed files here are
the single source of truth. The quickstart and walkthrough pages link to the
copies.

## Drift checks

- `cargo test --test examples` parses every committed JSON, YAML, and TOML file
  and verifies each example's `provenance.json` file list and SHA-256 digests.
  Regenerate the digests after an intended change with
  `python3 scripts/examples/record-provenance.py` (from a repository checkout;
  `scripts/` is not part of the published crate).
- The `demo` example can be re-run end to end with
  `cargo test --test examples -- --ignored`: it runs `nasca demo --keep` and
  compares a fresh `openapi.yaml` byte for byte and `evidence.json` element by
  element against the committed copies. It is ignored in normal test runs
  because it launches the demo's loopback fixture server.
- `tests/demo.rs` already snapshot-checks the full `nasca demo` narration on
  every `cargo test` run.
