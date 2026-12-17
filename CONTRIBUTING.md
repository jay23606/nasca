# Contributing to Nasca

Thanks for your interest in improving Nasca! This is a small project, so the
process is light. Bug reports, feature ideas, and pull requests are all welcome.

## Getting started

Nasca is a standard Rust (edition 2024) CLI, library, and stdio MCP server. You
need a Rust toolchain; the minimum supported version (MSRV) is **1.96**.

```bash
git clone https://github.com/noemaforge/nasca.git
cd nasca
cargo build
cargo run -- --help
```

## Development loop

Before opening a pull request, run the same checks CI enforces:

```bash
cargo fmt --check                          # formatting
cargo clippy --locked --all-targets -- -D warnings  # lint (warnings are errors)
cargo test --locked                        # unit, integration, and formal oracle
```

CI also builds against the MSRV (Rust 1.96) on every pull request, so avoid
language or dependency features newer than that unless you intend to raise the
MSRV deliberately (and call it out in the PR).

`cargo test` runs the integration suite in `tests/cli.rs`, which writes its
fixture repositories to inline temporary directories (there is no committed
`tests/fixtures/` tree). Run a single test by name substring, e.g.
`cargo test citation_gate`.

### Documentation site

The published docs at `vimanam.dev/nasca` are an Astro Starlight site in
`site/`. The source of truth for reference pages is repository-root `docs/`;
`site/scripts/sync-docs.mjs` copies them into the Starlight content tree before
every dev and build run, so edit `docs/*.mdx`, not the generated copies.
`site/src/content/docs/index.mdx` is site-owned.

```bash
npm ci --prefix site --no-audit --no-fund
npm run build --prefix site
```

The `Docs` workflow builds the site on pull requests touching `docs/` or
`site/`, and deploys from `main` when the repository has the
`CLOUDFLARE_ACCOUNT_ID` variable and `CLOUDFLARE_API_TOKEN` secret.

## Conventions worth knowing

- **Deterministic output is a tested invariant.** Generated OpenAPI and
  `evidence.json` must be byte-identical across runs; keep order-sensitive
  collections ordered.
- **The citation gate accounts for everything.** A submission satisfies
  `proposed = kept + dropped`; a dropped element keeps its task claimed under
  the same `claim_id`.
- **The binary makes no model calls.** Drafting is the agent's job; the Rust
  core verifies and emits. Do not add a model client or API key.
- **Adapters never verify evidence.** They discover schemas, routes, and
  exclusions; the citation gate and probes are the only paths to verified
  citations and `observed` evidence.
- **The Lean models mirror the pure core.** If you change a decision in
  `src/core/`, move the Lean definitions, proofs, and oracle vectors with it
  (`cargo test --lib formal_oracle` replays the committed vectors).

## Pull requests

- Keep changes focused; one logical change per PR is easiest to review.
- Add or update tests for behavior changes.
- Update the `## [Unreleased]` section of [`CHANGELOG.md`](CHANGELOG.md) (the
  project follows [Keep a Changelog](https://keepachangelog.com/) and
  [Semantic Versioning](https://semver.org/)).
- Reference the issue you're addressing (e.g. "Closes #12").

## Releases

See [`RELEASING.md`](RELEASING.md) for the tag, crates.io publish, and GitHub
release checklist.

## Reporting bugs / requesting features

Open an issue using the templates. For security issues, please follow
[`SECURITY.md`](SECURITY.md) instead of filing a public issue.

By contributing, you agree that your contributions are licensed under the
project's [Apache-2.0 license](LICENSE).
