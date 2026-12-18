# express-dynamic-and-tests

The edge case: a dynamic route path and test-only routes.

## What the source declares

`repo/src/app.ts`:

- `app.get('/items', ...)` -- a static route.
- ``app.get(`/items/${itemId}`, ...)`` -- the path is a template literal with a
  runtime value, so the concrete URL is unknowable statically.
- `repo/test/app.test.ts` -- `app.get('/test-only', ...)` in test code.

## Why the expectation is what it is

Only `GET /items` is knowable statically. The dynamic route is deliberately
absent from the expected contract (no correct static answer for it exists),
and test code is not part of the production API. The harness additionally
asserts that discovery records exactly one `dynamic_url` and one `test_code`
exclusion, so a silent disappearance is still caught: the exclusion counts,
not only the assembled output, are the assertion.

## Baseline

The assembled document has exactly one operation and matches the expected
contract, with both exclusions recorded.
