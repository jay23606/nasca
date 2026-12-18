# Bad-draft fixtures

Source tree for the adversarial draft scorecard (issue #104), exercised by
`tests/bad_drafts.rs`.

- `repo/` is a small axum service with a `serde(rename_all = "camelCase")`
  schema, two routes, path/query-shaped handlers, a comment and a string
  literal that mention identifiers they do not declare, and a numeric `200`
  constant. Cases cite it by unique needle, never by line number.
- `repo/Cargo.toml.fixture` ships under that name so cargo does not treat the
  fixture as a second package (and prune it from the published crate); the
  harness materializes it as `Cargo.toml` in a temporary copy.

Each case in `tests/bad_drafts.rs` runs a deliberately bad draft through the
real gate (or `App` submit/assemble/verify/probe stages) and records the
measured outcome. Cases marked as known misses are expected to be kept, so the
published scorecard in `docs/benchmarks/bad-drafts.mdx` stays honest about
what Nasca cannot catch.
