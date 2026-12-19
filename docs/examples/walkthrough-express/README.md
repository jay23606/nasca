# Five-minute walkthrough on `demo-shop-api`

The Express 5 + TypeScript walkthrough from `docs/walkthrough.mdx`, re-run on
`janikdotzel/demo-shop-api` at commit
`657d83ba73e735e0abe7e417da1580fc66fd2e8f`.

## Files

- `openapi.yaml`, `evidence.json` - final assembly after the probe
- `report.json` - final `nasca report --json`
- `explain-route.json` - `nasca explain 'GET /products/:id' --json`
- `probe.txt` - the two-step live probe (seed a product, fetch it)
- `nasca.probe.toml` - the executed probe plan
- `check.txt` - `nasca check --vimanam <vimanam 2.7.1>`
- `verify-stale.txt` - `nasca verify` after the temporary `src/app.ts` edit
- `verify.json` - clean `nasca verify --json` after `git checkout -- src/app.ts`
- `fragment-schema.json`, `fragment-route.json` - the two submitted drafts

## Commands

The ordered list is in `provenance.json`; it follows `docs/walkthrough.mdx`
exactly (init, discover, one schema claim, one route claim, assemble, report,
explain, probe, assemble, report, explain, check, stale edit, verify, restore).

## Caveats

- The repository was cloned from a local checkout at the pinned commit and
  `node_modules` was symlinked from it; the server ran on port 18082.
- The probe matched both steps but reconciled only the `200` response:
  `confirmed: 1 mismatched: 7 skipped: 1`, one requeue. The mismatches are the
  live product body fields the minimal status-only route draft does not
  document.
- `check.txt` was produced with `vimanam 2.7.1`; the spec hash is
  `69df98b32d806926c260b487f6d03608198925187d66b0a1a70cfe266b747ee8`.
  Its spec path is the scratch checkout used for the run.
- `evidence.json`'s `provenance` names the upstream commit and the real
  assembly timestamp.
