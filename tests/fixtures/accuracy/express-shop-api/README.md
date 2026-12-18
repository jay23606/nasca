# express-shop-api

An Express TypeScript API with cross-file router factories mounted under
prefixes and shared interfaces.

## What the source declares

`repo/src/app.ts` mounts two routers and declares two plain routes:

- `app.get('/health', ...)` with `Response<Health>`
- `app.get('/version', ...)` sending a `text/plain` string
- `app.use('/products', productRouter())`
- `app.use('/orders', orderRouter())`

`repo/src/routes/products.ts` (mounted at `/products`):

| Route | Parameters | Response |
|---|---|---|
| `GET /` | none | `200` `Product[]` |
| `GET /:id` | path `id` | `200` `Product` |
| `POST /` | JSON body `CreateProduct` | `201` `Product` |

`repo/src/routes/orders.ts` (mounted at `/orders`):

| Route | Parameters | Response |
|---|---|---|
| `GET /:id` | path `id` | `200` `Order` |
| `POST /` | JSON body `CreateOrder` | `201` `Order` |

`repo/src/types.ts` declares `Product` (with `discount: number | null` and
`tags: string[]`), `CreateProduct`, `Order`, `CreateOrder`, and `Health`. All
fields are required unless suffixed with `?`.

## Why the expectation is what it is

The expected paths are the composed ones (`/products/`, `/products/{id}`,
`/orders/`, ...): with Express's default non-strict routing the router root
`'/'` mounted at `/products` matches `/products/`. Path parameter names come
from the `:id` segments, response bodies from the `Response<T>` generics, and
request bodies from the third `Request<Params, Response, Body>` generic.

## Baseline misses (measured)

- `Response<Product[]>` is emitted as `$ref: Product` (no array response
  wrapper in the fragment contract).
- `discount: number | null` is emitted as `number` and marked not required:
  the adapter maps the union to its non-null member and treats a nullable
  union as optional. The hand-written contract says `type: ["number",
  "null"]`, required.
- `GET /version` sends a plain string with `text/plain`; the fragment contract
  has no scalar response schema, so it is emitted as a status-only `200`.
