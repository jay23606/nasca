# OpenAPI 3.1 JSON Schema fixture

`oas-3.1-schema-2025-09-15.json` is the official OpenAPI 3.1 document schema
published by the OpenAPI Initiative:

- Source: <https://spec.openapis.org/oas/3.1/schema/2025-09-15>
- Retrieved: 2026-12-18 (once, by hand; tests never fetch it)
- `$id`: `https://spec.openapis.org/oas/3.1/schema/2025-09-15`
- `$schema`: `https://json-schema.org/draft/2020-12/schema`
- License: the OpenAPI Specification is published by the OpenAPI Initiative
  under the Apache License 2.0 (<https://www.apache.org/licenses/LICENSE-2.0>);
  the schema is distributed with the specification at spec.openapis.org.

It is used only by `tests/openapi_validation.rs` to validate Nasca's emitted
`openapi.yaml` independently of Nasca's own emitter, using the `jsonschema`
dev-dependency. Do not edit the file; replace it wholesale if a newer official
revision is adopted.
