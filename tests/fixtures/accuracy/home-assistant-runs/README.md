# home-assistant-runs

A scoped Home Assistant core view pair (`aiohttp` through
`HomeAssistantView`).

## What the source declares

`repo/homeassistant/components/runs/view.py`:

| View | URL | Methods | Typed response | Auth in source |
|---|---|---|---|---|
| `RunsView` | `/api/runs` | `GET`, `POST` | `list[RunSummary]` on GET, `RunSummary` on POST (status 201) | none written; `requires_auth` defaults to true |
| `RunView` | `/api/runs/{run_id}` | `GET`, `DELETE` | `RunDetail` on GET, none on DELETE (status 200) | `requires_auth = True` |

`RunSummary` and `RunDetail` are `TypedDict`s with `str`/`int` fields.

## Why the expectation is what it is

`HomeAssistantView.requires_auth` is true by default, so every operation in the
expected contract carries `bearerAuth` even though only `RunView` states it.
The `{run_id}` template is a path parameter. The GET list response is an array
of `RunSummary`; the POST is `201`; `RunDetail` is the detail body;
`self.json_message(..., status_code=200)` is a `200` with no typed body.

## Baseline misses (measured)

- `list[RunSummary]` is emitted as `$ref: RunSummary` (no array response
  wrapper).
- The framework-default auth on `RunsView` has no citable source line: the
  route span contains no `requires_auth`, and the citation gate cannot verify
  an uncited security requirement. The two `RunsView` operations therefore
  miss security (2 of 4 matched) even though `RunView`'s explicit
  `requires_auth = True` is drafted and verified.
