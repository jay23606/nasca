<!--
Thanks for contributing! Keep PRs focused on one logical change.
See CONTRIBUTING.md for the development loop and conventions.
-->

## Summary

What does this change do, and why?

Closes #

## Checklist

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --locked --all-targets -- -D warnings` passes
- [ ] `cargo test --locked` passes
- [ ] Tests added/updated for behavior changes
- [ ] `CHANGELOG.md` `[Unreleased]` updated (for user-facing changes)
- [ ] MSRV (Rust 1.96) still builds, or the PR intentionally raises it
- [ ] If `docs/` or `site/` changed, `npm run build --prefix site` passes and pages have one `<h1>`

## Notes for reviewers

Anything worth calling out — trade-offs, follow-ups, areas to scrutinize.
