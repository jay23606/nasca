# Nasca documentation site

Astro Starlight site for the Nasca docs, published under the `/nasca` base path
at `https://vimanam.dev/nasca/`.

## Requirements

- Node.js 22.23.4+ (built and tested with Node 26.15.0 / npm 12.2.3)
- Dependencies pinned exactly in `package.json` / `package-lock.json`:
  `astro@7.5.0`, `@astrojs/starlight@0.43.1`, `@astrojs/markdown-remark@7.4.0`.

## Commands

```bash
npm ci          # or npm install
npm run dev     # sync docs and demo data, then start the Astro dev server
npm run build   # sync docs, check demo data, build dist/nasca/, and package the Cloudflare artifact
npm run package # copy cloudflare/worker.mjs to dist/_worker.js (run after astro build)
npm run deploy  # npm run build, then wrangler deploy
npm run preview # preview the production build
```

## How the content is wired

The source of truth for the reference pages stays in repository-root `docs/`
(`quickstart.mdx`, `cli-and-mcp.mdx`, `evidence-and-citations.mdx`,
`adapters.mdx`, `probing.mdx`, `nasca-hearts-lean.mdx`, and
`docs/benchmarks/*.mdx`).

`scripts/sync-docs.mjs` copies those files byte-for-byte into
`src/content/docs/` before every `dev` and `build` run, and copies the
repository-root `schemas/*.json` documents into `public/schemas/` so the
`evidence.json` schema is served at its stable URL
(`https://vimanam.dev/nasca/schemas/evidence-v1.schema.json`). The copies,
the `benchmarks/` directory, and `public/schemas/` are ignored by git;
`src/content/docs/index.mdx` is site-owned and is not generated. `astro.config.mjs` runs a remark link plugin
at build time that maps relative `.mdx` links between synced pages to their
Starlight routes (keeping the `/nasca` base) and links to repository files
outside `docs/` (README, implementation plan, task index, formal README, skill
wrapper) to their GitHub source pages.

## Interactive demo data

The landing page's source-to-contract widget
(`src/components/SourceToContractDemo.astro`) renders `src/data/demo.json`,
which `scripts/sync-demo-data.mjs` generates from the recorded `nasca demo`
snapshot at `../tests/fixtures/demo/expected.txt` and the fixture sources under
`../src/demo/fixture/repo/`. `tests/demo.rs` asserts that the snapshot equals a
real demo run, so the widget can only show states, grades, drop reasons and
stale citations a real run produced; its page script only cross-highlights
them.

`npm run build` and `npm run check` run the generator with `--check` and fail
if the committed JSON is stale. After an intended demo change:

```bash
cargo run -- demo > tests/fixtures/demo/expected.txt  # only if the narration changed
npm run sync-demo-data                               # regenerate src/data/demo.json
```

## Base path and output

`astro.config.mjs` sets `site: 'https://vimanam.dev'`, `base: '/nasca'`, and
`outDir: './dist/nasca'`. Built HTML, assets, Pagefind search files, and the
sitemap all use `/nasca/...` URLs that map directly under `dist/nasca/` when the
`dist/` directory is served as the web root.

Search is provided by Starlight's default Pagefind integration and is generated
during `npm run build` under `dist/nasca/pagefind/`.

## Deployment

The site is live at `https://vimanam.dev/nasca/` as the Cloudflare Worker
`nasca-docs`.

- `wrangler.toml` configures a Worker with static assets from `dist/`
  (`dist/nasca/...`) and routes `vimanam.dev/nasca` plus `vimanam.dev/nasca/*`
  to it. The rest of `vimanam.dev` remains on the existing `vimanam-docs`
  Cloudflare Pages project, and `workers_dev` is disabled.
- `cloudflare/package.mjs` validates the expected build output and copies
  `cloudflare/worker.mjs` to `dist/_worker.js` (with `dist/.assetsignore` so the
  Worker script is not uploaded as a public asset). `cloudflare/worker.mjs`
  redirects `/nasca` to `/nasca/`, serves files from the `ASSETS` binding, and
  returns Starlight's branded 404 for missing paths.
- `.github/workflows/docs.yml` builds on pushes and pull requests touching
  `docs/` or `site/`, and deploys from `main` when repository variable
  `CLOUDFLARE_ACCOUNT_ID` and secret `CLOUDFLARE_API_TOKEN` are configured.

Deploy manually after `npm ci`:

```bash
export CLOUDFLARE_ACCOUNT_ID=...   # or use `wrangler login`
export CLOUDFLARE_API_TOKEN=...    # Token needs Workers Scripts + Routes edit
npm run deploy
```

`wrangler deploy` can also be run directly from this directory after
`npm run build`; CI pins `wrangler@4.120.0`.
