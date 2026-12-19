# evidence.json JSON Schemas

`evidence-v1.schema.json` is the JSON Schema (Draft 2020-12) for the
`evidence.json` sidecar that `nasca assemble` writes next to `openapi.yaml`.

- `$id` / stable URL: <https://vimanam.dev/nasca/schemas/evidence-v1.schema.json>
- Format version: `format_version` is `MAJOR.MINOR` (`1.0` today).
- Compatibility policy: additive changes bump the minor version and update
  this document in place; breaking changes bump the major version and publish
  a new `evidence-v{N}.schema.json` with a new `$id`.
- The schema is shipped in the crate (`schemas/` is not excluded by
  `Cargo.toml`) and served by the docs site under `/nasca/schemas/`.
- The inline `x-evidence` extension written by `--inline-evidence` is
  described by `$defs.inlineEvidence`, not by the root of the schema.

Nasca's typed emitter (`src/io/openapi_emit.rs`) is the source of truth for
the format. Runtime emission performs cheap structural sanity checks and fails
closed with `EmitError::InvalidSidecarEntry`; full JSON Schema validation is
test-only (the `jsonschema` crate is a dev-dependency), so the crate adds no
runtime dependency for it.
