# `nasca demo`

The bundled offline demo (`nasca demo --keep`) on the axum users API embedded
in the binary, plus inspection commands run in the kept workspace.

## Files

- `demo.txt` - the full human narration of the `--keep` run
- `probe-summary.txt` - the `[5/10] probe` stage, sliced verbatim from `demo.txt`
- `openapi.yaml`, `evidence.json` - assembled contract and sidecar
- `report.txt`, `report.json` - `nasca report` in the kept workspace
- `explain-route.json` - `nasca explain 'GET /users/{id}' --json`
- `explain-schema.json` - `nasca explain User --json`
- `verify.json` - clean `nasca verify --json` after the demo restored its source edit

## Commands

```bash
TMPDIR=.scratch/examples/work/demo/tmp nasca demo --keep
cd <kept workspace>/repo
nasca report
nasca report --json
nasca explain 'GET /users/{id}' --json
nasca explain User --json
nasca verify --json
```

## Caveats

- `demo.txt` ends with the absolute scratch workspace path printed by
  `--keep`; that path is machine-specific by design.
- The sidecar's `provenance.commit` is this repository's commit because
  `TMPDIR` pointed inside the nasca worktree during the run. `generated_at` is
  the real assembly timestamp.
- A fresh run is already snapshot-checked by `tests/demo.rs`. To compare these
  kept-workspace artifacts against a new run, use
  `cargo test --test examples -- --ignored`.
