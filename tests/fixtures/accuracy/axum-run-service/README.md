# axum-run-service

A small axum service with path and query parameters, JSON request/response
bodies, several status codes, and bearer-token middleware.

## What the source declares

`repo/Cargo.toml.fixture` is the crate manifest (named `.fixture` so cargo
does not treat this directory as a second package and prune it from the
published crate; the harness materializes it as `Cargo.toml`).

`repo/src/main.rs`:

| Route | Parameters | Responses | Auth |
|---|---|---|---|
| `GET /api/runs` | query `limit` (optional integer), `cursor` (optional string) | `200` array of `RunSummary` | bearer |
| `POST /api/runs` | JSON body `CreateRun` | `201` `RunSummary` | bearer |
| `GET /api/runs/:id` | path `id` (required string) | `200` `RunSummary`, `404` `ErrorBody` | bearer |
| `DELETE /api/runs/:id` | path `id` | `204` no body | bearer |

- `list_runs` extracts `Query<ListParams>` and returns
  `Json<Vec<RunSummary>>`, so the success body is an **array** of runs.
- `create_run` extracts `Json<CreateRun>` and returns
  `(StatusCode, Json<RunSummary>)` with `StatusCode::CREATED`.
- `get_run` returns `Result<Json<RunSummary>, (StatusCode, Json<ErrorBody>)>`:
  the error branch is `404` with an `ErrorBody` body.
- `delete_run` returns `StatusCode::NO_CONTENT`.
- `.route_layer(middleware::from_fn(require_bearer))` applies to every route
  in the router, and `require_bearer` rejects a request without an
  `Authorization` header with `401`.

`repo/src/models.rs` declares `RunSummary` (`#[serde(rename_all =
"camelCase")]`, so the wire name is `createdAt`), `CreateRun`, `ListParams`,
and `ErrorBody`. All fields are non-`Option`, so every property is required;
`tags` is `Vec<String>`.

## Why the expectation is what it is

`expected.json` is written from the table above: four operations, both query
parameters with their types and optional requiredness, one path parameter per
templated route, the JSON body for `POST`, every declared status (including the
middleware-wide `401`), the array response for the list route, and the `404`
`ErrorBody`. The expected `ErrorBody` schema is included because the API really
returns it, even though the pipeline's reachable-only schema selection may park
it.

## Baseline misses (measured)

- `Json<Vec<RunSummary>>` is emitted as `$ref: RunSummary`: the fragment
  contract has no array response wrapper, so the response body shape misses.
- `ErrorBody` is parked as unreachable (the adapter seeds success return types
  only) even though the `404` branch returns it: schema recall is 3 of 4, the
  `404` response has no body, and two evidence pointers are missing.
- The `401` from router middleware is not a discovery-time security hint; the
  scripted drafter cites the middleware line, which the citation gate accepts.
