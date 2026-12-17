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
npm run dev     # sync docs, then start the Astro dev server
npm run build   # sync docs, then build to dist/nasca/
npm run preview # preview the production build
```

## How the content is wired

The source of truth for the reference pages stays in repository-root `docs/`
(`quickstart.mdx`, `cli-and-mcp.mdx`, `evidence-and-citations.mdx`,
`adapters.mdx`, `probing.mdx`, `nasca-hearts-lean.mdx`, and
`docs/benchmarks/*.mdx`).

`scripts/sync-docs.mjs` copies those files byte-for-byte into
`src/content/docs/` before every `dev` and `build` run. The copies and
`benchmarks/` directory are ignored by git; `src/content/docs/index.mdx` is
site-owned and is not generated. `astro.config.mjs` runs a remark link plugin
at build time that maps relative `.mdx` links between synced pages to their
Starlight routes (keeping the `/nasca` base) and links to repository files
outside `docs/` (README, implementation plan, task index, formal README, skill
wrapper) to their GitHub source pages.

## Base path and output

`astro.config.mjs` sets `site: 'https://vimanam.dev'`, `base: '/nasca'`, and
`outDir: './dist/nasca'`. Built HTML, assets, Pagefind search files, and the
sitemap all use `/nasca/...` URLs that map directly under `dist/nasca/` when the
`dist/` directory is served as the web root.

Search is provided by Starlight's default Pagefind integration and is generated
during `npm run build` under `dist/nasca/pagefind/`.
