# Quickstart / README axum fixture

The tiny axum `RunSummary` fixture used by `README.md` and
`docs/quickstart.mdx`, driven through the real pipeline in a scratch git
repository. The two submitted drafts are committed here as
`fragment-schema.json` and `fragment-route.json`.

## Files

- `openapi.yaml`, `evidence.json` - final assembly after the probe
- `report.txt`, `report.json` - final `nasca report`
- `explain-route.json` - `nasca explain 'GET /api/runs' --json`
- `explain-schema.json` - `nasca explain RunSummary --json`
- `probe.txt`, `probe.json` - loopback probe results
- `nasca.probe.toml` - the executed probe plan
- `verify-stale.txt` - `nasca verify` after changing `pub seed: u64` to `u32`
- `verify.json` - clean `nasca verify --json` after restoring the source

## Commands

See `provenance.json` for the ordered command list. In short:

```bash
nasca init
nasca discover
nasca next --kind schema --batch 1 --json
nasca submit fragment-schema.json --claim-id "$CLAIM_ID"
nasca next --kind route --batch 1 --json
nasca submit fragment-route.json --claim-id "$CLAIM_ID"
nasca assemble --title fixture --api-version 0.1.0
nasca report
nasca probe --plan-from-spec
# start a local fixture server on 127.0.0.1:18080 returning {"id":"run","seed":7}
nasca probe --config nasca.probe.toml
nasca probe --config nasca.probe.toml --json
nasca assemble --title fixture --api-version 0.1.0
nasca report --json
nasca explain 'GET /api/runs' --json
nasca explain RunSummary --json
```

## Caveats

- The probe was captured twice (text, then JSON), so the sidecar shows
  `observed:2` for the probed elements. `README.md` uses the same twice-probed
  example in its evidence-grade table.
- `nasca.probe.toml` is the executed plan: it was written from the
  `--plan-from-spec` skeleton with `base_url` changed to port 18080 because 8080
  was already in use. A local Python server answered `GET /api/runs`.
- `evidence.json`'s `provenance` names the scratch fixture commit
  (`5b435d3`) and the assembly timestamp; both are part of the real output.
