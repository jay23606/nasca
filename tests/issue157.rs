//! Regression tests for issue #157 (Express adapter), found by full-source
//! ingest of demo-shop-api:
//!
//! 1. a named string-literal union (`type OrderStatus = "placed" |
//!    "cancelled"`, used as `status: OrderStatus`) was reported as an opaque
//!    `object` property with a dangling `type_name`;
//! 2. inline Express handlers resolved no schema seeds, so every route was an
//!    unknown-seed route and reachable-only selection fell back to keeping
//!    every schema;
//! 3. `discover` reported `exclusions: 0` next to
//!    `exclusions_by_reason: {test_code: 4}`.
//!
//! These tests pin the fixed contract: unions map to their primitive without a
//! dangling reference, handlers seed schemas through `req.body` assertions and
//! imported class method return types, and the exclusion total agrees with its
//! per-reason breakdown (test-code skips count, while still creating no task
//! rows).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use nasca::adapters::{AdapterDiscovery, ExpressAdapter, FrameworkAdapter};
use nasca::app::App;
use nasca::core::discovery::Method;
use nasca::core::fragment::SchemaType;
use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn discover(repo: &Path) -> AdapterDiscovery {
    ExpressAdapter
        .discover(repo, &[])
        .expect("discover Express fixture")
}

fn find_route<'a>(
    discovery: &'a AdapterDiscovery,
    method: Method,
    path: &str,
) -> &'a nasca::adapters::AdapterRoute {
    discovery
        .routes
        .iter()
        .find(|route| route.method == method && route.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .routes
                .iter()
                .map(|route| format!("{} {}", route.method.as_str(), route.path))
                .collect();
            panic!("missing route {} {path}; found {found:?}", method.as_str())
        })
}

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn nasca_json(args: &[&str]) -> Value {
    let output: Output = Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .output()
        .expect("spawn nasca");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

// ---------------------------------------------------------------------------
// 1. String-literal union aliases
// ---------------------------------------------------------------------------

#[test]
fn string_literal_union_alias_maps_to_its_primitive() {
    let source = r#"import express from 'express';
export type OrderStatus = "placed" | "cancelled";
export type RetryCount = 1 | 2 | 3;
export type CycleA = CycleB;
export type CycleB = CycleA;
export interface Totals { totalCents: number; }
export interface Order {
  status: OrderStatus;
  statuses: OrderStatus[];
  retries: RetryCount;
  cycle: CycleA;
  totals: Totals;
}
const app = express();
app.get('/orders', (req, res) => res.json({}));
"#;
    let (_dir, repo) = write_repo(&[("src/orders/order.ts", source)]);
    let discovery = discover(&repo);
    let order = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Order")
        .expect("Order schema");

    let status = &order.property_metadata["status"];
    assert_eq!(
        status.schema_type,
        SchemaType::String,
        "a string-literal union is a string, not an object"
    );
    assert_eq!(
        status.type_name, None,
        "the union alias is not a discovered schema, so it must not be a type_name"
    );
    assert!(status.type_refs.is_empty());

    let statuses = &order.property_metadata["statuses"];
    assert_eq!(statuses.schema_type, SchemaType::Array);
    assert_eq!(statuses.item_type, Some(SchemaType::String));

    assert_eq!(
        order.property_metadata["retries"].schema_type,
        SchemaType::Number,
        "a numeric-literal union is a number"
    );

    let cycle = &order.property_metadata["cycle"];
    assert_eq!(
        cycle.type_name, None,
        "an alias cycle has no underlying schema, so it must not be a type_name"
    );
    assert!(cycle.type_refs.is_empty());

    let totals = &order.property_metadata["totals"];
    assert_eq!(totals.schema_type, SchemaType::Object);
    assert_eq!(totals.type_name.as_deref(), Some("Totals"));
    assert_eq!(totals.type_refs, ["Totals"]);
}

// ---------------------------------------------------------------------------
// 2. Handler schema seeds
// ---------------------------------------------------------------------------

const SEEDED_ROUTES: &str = r#"import express, { Router } from 'express';
import type { OrderService } from './order.service.js';
export function orderRouter(orders: OrderService): Router {
  const router = Router();
  router.get('/orders/:id', (req, res) => {
    res.json(orders.get(req.params.id));
  });
  router.post('/orders', (req, res) => {
    const input = req.body as CreateOrder;
    res.status(201).json(orders.place(input));
  });
  return router;
}
const app = express();
app.use(orderRouter({} as OrderService));
"#;

const ORDER_SERVICE: &str = r#"export interface Order { id: string; }
export interface CreateOrder { item: string; }
export interface Unused { note: string; }
export class OrderService {
  get(id: string): Order { return { id }; }
  place(input: CreateOrder): Order { return { id: 'x' }; }
}
"#;

#[test]
fn inline_handlers_seed_schemas_from_req_body_and_service_returns() {
    let (_dir, repo) = write_repo(&[
        ("src/orders/order.routes.ts", SEEDED_ROUTES),
        ("src/orders/order.service.ts", ORDER_SERVICE),
    ]);
    let discovery = discover(&repo);

    let get = find_route(&discovery, Method::Get, "/orders/:id");
    assert_eq!(get.schema_seeds, ["Order".to_owned()]);
    assert!(!get.schema_seed_unknown);

    let create = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        create.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()]
    );
    assert!(!create.schema_seed_unknown);
}

#[test]
fn reachable_selection_parks_schemas_no_seeded_handler_can_reach() {
    let (_dir, repo) = write_repo(&[
        ("src/orders/order.routes.ts", SEEDED_ROUTES),
        ("src/orders/order.service.ts", ORDER_SERVICE),
    ]);
    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");

    assert!(
        !summary.schema_fallback_all,
        "every handler has a resolved seed, so selection must not fail open"
    );
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_enqueued, 2);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 3. Exclusion counts
// ---------------------------------------------------------------------------

#[test]
fn exclusion_total_agrees_with_the_reason_breakdown() {
    let app_source = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/prod', h);
"#;
    let test_source = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/test-only', h);
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", app_source),
        ("tests/app.test.js", test_source),
    ]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 1);
    assert_eq!(summary.exclusions_by_reason.get("test_code"), Some(&1));
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>(),
        "the exclusion total must agree with its per-reason breakdown"
    );
    assert!(
        app.store()
            .expect("store")
            .get_task("route:GET /test-only")
            .expect("get task")
            .is_none(),
        "test-code skips are reported, not enqueued"
    );
    drop(app);

    // The CLI JSON surface carries the same consistent numbers.
    let json = nasca_json(&["discover", repo.to_str().expect("repo path"), "--json"]);
    assert_eq!(json["exclusions"], 1);
    assert_eq!(json["exclusions_by_reason"]["test_code"], 1);
    let reasons = json["exclusions_by_reason"]
        .as_object()
        .expect("reason map")
        .values()
        .map(|value| value.as_u64().expect("count"))
        .sum::<u64>();
    assert_eq!(json["exclusions"].as_u64(), Some(reasons));
}

// ---------------------------------------------------------------------------
// 4. Handler inference fails open when it cannot follow a value
// ---------------------------------------------------------------------------

/// Discover the repo through the app and assert reachable-only selection fell
/// back to keeping every schema (nothing was wrongly parked).
fn assert_selection_falls_back(repo: &Path, discovered: usize) {
    let mut app = App::init(repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, discovered);
    assert!(
        summary.schema_fallback_all,
        "an unknown handler seed must keep every schema"
    );
    assert_eq!(summary.schemas_parked, 0);
    assert_eq!(summary.schemas_reachable, discovered);
}

#[test]
fn unresolved_method_call_fails_open_instead_of_parking_schemas() {
    let routes = r#"import express from 'express';
import { repo } from './db';
interface Order { id: string; }
const app = express();
app.get('/orders/:id', (req, res) => {
  res.json(repo.findOrder(req.params.id));
});
"#;
    let db = r#"export const repo = {
  findOrder(id: string) { return { id }; },
};
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", routes), ("src/db.ts", db)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders/:id");
    assert!(route.schema_seeds.is_empty());
    assert!(
        route.schema_seed_unknown,
        "a method on an unresolved receiver must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

#[test]
fn unannotated_function_return_fails_open() {
    let source = r#"import express from 'express';
interface Order { id: string; }
const orders: Order[] = [];
function getOrders() { return orders; }
const app = express();
app.get('/orders', (req, res) => { res.json(getOrders()); });
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert!(
        route.schema_seed_unknown,
        "a function with no declared return type must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

#[test]
fn generic_receiver_with_unresolved_type_parameter_fails_open() {
    let routes = r#"import express from 'express';
import type { Repository } from './repository.js';
import type { Order } from './order.js';
const app = express();
app.get('/orders/:id', (req: any, res: any, repo: Repository<Order>) => {
  res.json(repo.findOrder(req.params.id));
});
"#;
    let repository = r#"export class Repository<T> {
  findOrder(id: string): T { return { id } as T; }
}
"#;
    let order = "export interface Order { id: string; }\n";
    let (_dir, repo) = write_repo(&[
        ("src/app.ts", routes),
        ("src/repository.ts", repository),
        ("src/order.ts", order),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders/:id");
    assert!(
        route.schema_seed_unknown,
        "a generic receiver whose method returns a type parameter must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

// ---------------------------------------------------------------------------
// 5. Annotated local declarations
// ---------------------------------------------------------------------------

#[test]
fn annotated_local_declaration_feeds_the_response() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
const app = express();
app.post('/orders', (req, res) => {
  const body: CreateOrder = req.body;
  res.json(body);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(route.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_parked, 0);
    assert_eq!(summary.schemas_reachable, 1);
}

#[test]
fn function_type_annotation_is_not_truncated_at_its_arrow() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
const app = express();
app.post('/orders', (req, res) => {
  const h: (body: CreateOrder) => Order = (body) => ({ id: body.item });
  res.json(h(req.body));
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        route.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()],
        "the function type's parameter and return must be part of the annotation"
    );
}

#[test]
fn initializer_equals_inside_an_annotation_literal_does_not_truncate_it() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
const app = express();
app.post('/orders', (req, res) => {
  const body: "a=b" | CreateOrder = req.body;
  res.json(body);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        route.schema_seeds,
        ["CreateOrder".to_owned()],
        "an `=` inside a string literal is not the initializer"
    );
    assert!(!route.schema_seed_unknown);
}

#[test]
fn cyclic_class_bases_do_not_overflow_method_lookup() {
    let source = r#"import express from 'express';
class A extends B { }
class B extends A { }
const app = express();
app.get('/cycle', (req, res, a: A) => res.json(a.find(req.params.id)));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/cycle");
    assert!(
        route.schema_seed_unknown,
        "an unresolvable cyclic base must fail open, not overflow"
    );
}

// ---------------------------------------------------------------------------
// 6. Only response writes count as response arguments
// ---------------------------------------------------------------------------

#[test]
fn non_response_send_calls_do_not_seed_schemas() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.post('/notify', (req: any, res: any, mailer: Mailer) => {
  mailer.send(makeTemplate());
  res.json({ ok: true });
});
app.get('/template', (req, res) => res.send(makeTemplate()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let notify = find_route(&discovery, Method::Post, "/notify");
    assert!(
        notify.schema_seeds.is_empty(),
        "a `.send` on a mailer is not a response write, got {:?}",
        notify.schema_seeds
    );
    assert!(!notify.schema_seed_unknown);

    let template = find_route(&discovery, Method::Get, "/template");
    assert_eq!(
        template.schema_seeds,
        ["EmailTemplate".to_owned()],
        "a `.send` on the response still seeds"
    );
    assert!(!template.schema_seed_unknown);
}

#[test]
fn shadowed_response_name_does_not_turn_a_mailer_send_into_a_response_write() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.post('/notify', (req: any, res: any) => {
  {
    const res = new Mailer();
    res.send(makeTemplate());
  }
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let notify = find_route(&discovery, Method::Post, "/notify");
    assert!(
        notify.schema_seeds.is_empty(),
        "a shadowed `res` bound to a mailer is not the response, got {:?}",
        notify.schema_seeds
    );
}

// ---------------------------------------------------------------------------
// 7. Round-2 review: a call's result is the method's return type, not the
//    receiver's
// ---------------------------------------------------------------------------

#[test]
fn unresolved_method_on_a_known_receiver_fails_open() {
    let routes = r#"import express from 'express';
import { OrderService } from './service.js';
export interface Order { id: string; }
export interface Item { sku: string; }
const app = express();
app.get('/map', (req, res, byId: Map<string, Order>) => {
  res.json(byId.get(req.params.id));
});
app.get('/array', (req, res, items: Item[]) => {
  res.json(items.map((item: Item) => item));
});
app.get('/service', (req, res, orders: OrderService) => {
  res.json(orders.get(req.params.id));
});
"#;
    let service = r#"export interface Order { id: string; }
export class OrderService {
  get = (id: string): Order => ({ id });
}
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", routes), ("src/service.ts", service)]);
    let discovery = discover(&repo);
    for path in ["/map", "/array", "/service"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seed_unknown,
            "{path}: an unresolved method on a known receiver must fail open, got seeds {:?}",
            route.schema_seeds
        );
    }
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 8. Round-2 review: handler expressions that are not function bodies
// ---------------------------------------------------------------------------

#[test]
fn handler_expressions_without_a_body_fail_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
const controller = { list: (req: any, res: any) => res.json({ ok: true }) };
function asyncHandler(fn: any) { return fn; }
const app = express();
app.get('/orders/:id', controller.list);
app.get('/wrapped', asyncHandler(controller.list));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/orders/:id", "/wrapped"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seed_unknown,
            "{path}: a handler expression without a visible body must fail open"
        );
    }
    assert_selection_falls_back(&repo, 1);
}

// ---------------------------------------------------------------------------
// 9. Round-2 review: a known legacy analysis must not mask an unresolved body
// ---------------------------------------------------------------------------

#[test]
fn typed_request_generic_does_not_mask_an_unresolved_body_value() {
    let source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
const app = express();
app.post('/orders', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.json(mysteryValue);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert!(
        route.schema_seed_unknown,
        "a typed Request generic must not make an unresolved body value known, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 10. Round-2 review: generic classes resolve without substitution
// ---------------------------------------------------------------------------

#[test]
fn generic_class_method_return_does_not_seed_its_declared_type_parameter() {
    let routes = r#"import express from 'express';
import type { Repository } from './repository.js';
import type { Item } from './item.js';
const app = express();
app.get('/items/:id', (req: any, res: any, repo: Repository<Item>) => {
  res.json(repo.find(req.params.id));
});
"#;
    let repository = r#"export class Repository<Order> {
  find(id: string): Order { return { id } as Order; }
}
"#;
    let order = "export interface Order { id: string; }\n";
    let item = "export interface Item { sku: string; }\n";
    let (_dir, repo) = write_repo(&[
        ("src/app.ts", routes),
        ("src/repository.ts", repository),
        ("src/order.ts", order),
        ("src/item.ts", item),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/items/:id");
    assert!(
        !route.schema_seeds.contains(&"Order".to_owned()),
        "the declared type parameter name must not be seeded, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "an unsubstituted generic method return must fail open"
    );
}

// ---------------------------------------------------------------------------
// 11. Round-2 review: explicit response type arguments and chain operators
// ---------------------------------------------------------------------------

#[test]
fn generic_response_calls_seed_their_type_argument() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.get('/orders', (req, res) => res.json<Order>({ id: 'x' }));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(route.schema_seeds, ["Order".to_owned()]);
    assert!(!route.schema_seed_unknown);
}

#[test]
fn chained_response_operators_still_count_as_response_writes() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
const app = express();
app.get('/bang', (req, res) => res!.json({} as Order));
app.get('/chain', (req, res) => res?.status(200)?.send({} as Order));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/bang", "/chain"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 12. Round-3 review: inferred bindings must sink their schema refs
// ---------------------------------------------------------------------------

#[test]
fn inferred_bindings_seed_response_arguments_and_locals() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
export class OrderStore { cache: Order; }
const app = express();
app.post('/typed-param', (req, res, body: CreateOrder) => res.json(body));
app.get('/class-field', (req, res, store: OrderStore) => res.json(store.cache));
app.get('/local-field', (req, res, store: OrderStore) => {
  const cached = store.cache;
  res.json(cached);
});
app.get('/local-param', (req, res, body: CreateOrder) => {
  const copy = body;
  res.json(copy);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let typed = find_route(&discovery, Method::Post, "/typed-param");
    assert_eq!(typed.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!typed.schema_seed_unknown);

    let class_field = find_route(&discovery, Method::Get, "/class-field");
    assert_eq!(class_field.schema_seeds, ["Order".to_owned()]);
    assert!(!class_field.schema_seed_unknown);

    let local_field = find_route(&discovery, Method::Get, "/local-field");
    assert_eq!(local_field.schema_seeds, ["Order".to_owned()]);
    assert!(!local_field.schema_seed_unknown);

    let local_param = find_route(&discovery, Method::Get, "/local-param");
    assert_eq!(local_param.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!local_param.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 13. Round-3 review: `new X().method()` is a method call, not a bare
//     constructor expression
// ---------------------------------------------------------------------------

#[test]
fn chained_constructor_call_seeds_its_method_return() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
class OrderService { get(id: string): Order { return { id }; } }
const app = express();
app.get('/orders', (req, res) => res.json(new OrderService().get('1')));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(route.schema_seeds, ["Order".to_owned()]);
    assert!(!route.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 14. Round-3 review: the handler must itself be function-shaped, not merely
//     contain a function token inside call arguments
// ---------------------------------------------------------------------------

#[test]
fn handlers_wrapped_in_calls_are_not_function_shaped() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function controller(req: any, res: any) { res.json({ id: '1' } as Order); }
function decorate(fn: any, extra: any) { return fn; }
function pick(fn: any, marker: string) { return fn; }
const app = express();
app.get('/arrow-arg', decorate(controller, () => 1));
app.get('/function-arg', decorate(controller, function () { return 1; }));
app.get('/string-arg', pick(controller, "=>"));
app.get('/real', (req, res) => res.json({ id: '1' } as Order));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/arrow-arg", "/function-arg", "/string-arg"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a wrapped handler expression must not claim seeds, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: a handler that is not itself function-shaped must fail open"
        );
    }
    let real = find_route(&discovery, Method::Get, "/real");
    assert_eq!(real.schema_seeds, ["Order".to_owned()]);
    assert!(!real.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 15. Round-3 review: an inline body with no recognized response write fails
//     open
// ---------------------------------------------------------------------------

#[test]
fn inline_handler_without_recognized_response_write_fails_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function list(req: any, res: any) { res.json({ id: '1' } as Order); }
const service = { handle(req: any, res: any) { res.json({ id: '1' } as Order); } };
const app = express();
app.get('/delegate', (req, res) => list(req, res));
app.get('/service', (req, res) => service.handle(req, res));
app.get('/write', (req, res) => res.write('ok'));
app.get('/render', (req, res) => res.render('view'));
app.get('/known', (req, res) => res.json({ id: '1' } as Order));
app.delete('/no-content', (req, res) => res.status(204).end());
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/delegate", "/service", "/write", "/render"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a body with no recognized response write must not seed, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: a body with no recognized response write must fail open"
        );
    }

    let known = find_route(&discovery, Method::Get, "/known");
    assert_eq!(known.schema_seeds, ["Order".to_owned()]);
    assert!(!known.schema_seed_unknown);

    let no_content = find_route(&discovery, Method::Delete, "/no-content");
    assert!(no_content.schema_seeds.is_empty());
    assert!(
        !no_content.schema_seed_unknown,
        "`res.status(204).end()` is a recognized response write with no value"
    );
}

// ---------------------------------------------------------------------------
// 16. Round-3 review: builtin `any`/`unknown` annotations are not nominal
//     response types and keep the conventional-name fallback
// ---------------------------------------------------------------------------

#[test]
fn any_typed_response_keeps_conventional_name_fallback() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function getOrder(): Order { return { id: '1' }; }
const app = express();
app.get('/response-any', (req: any, response: any) => response.json(getOrder()));
app.get('/res-unknown', (req: any, res: unknown) => res.json(getOrder()));
app.get('/reply-any', (req: any, reply: any) => reply.json(getOrder()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/response-any", "/res-unknown", "/reply-any"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 17. Round-3 review: a block-shadowed response local does not leak outside
//     its block
// ---------------------------------------------------------------------------

#[test]
fn block_shadowed_response_does_not_poison_the_outer_response() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.get('/orders', (req: any, res: any) => {
  {
    const res = new Mailer();
    res.send(makeTemplate());
  }
  res.json({ id: 'x' } as Order);
});
app.get('/shadowed', (req: any, res: any) => {
  const res = new Mailer();
  res.json({ id: 'x' } as Order);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let orders = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(orders.schema_seeds, ["Order".to_owned()]);
    assert!(
        !orders.schema_seed_unknown,
        "the outer response write must still be analyzed"
    );

    let shadowed = find_route(&discovery, Method::Get, "/shadowed");
    assert!(
        shadowed.schema_seeds.is_empty(),
        "a handler-scope mailer named res must not seed the route, got {:?}",
        shadowed.schema_seeds
    );
    assert!(
        shadowed.schema_seed_unknown,
        "a handler-scope shadow of res leaves no recognized response write, so it must fail open"
    );
}

// ---------------------------------------------------------------------------
// 18. Round-4 review: class-typed and constructor response values must follow
//     their fields/constructor parameters instead of claiming known-empty
// ---------------------------------------------------------------------------

#[test]
fn class_typed_and_constructor_values_seed_their_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
class Nested { inner: Line; constructor(line: Line) { this.inner = line; } }
export class Store { cache: Order; line: Line; }
function getStore(): Store { return new Store(); }
const app = express();
app.get('/bare-ctor', (req, res, line: Line) => res.json(new Nested(line)));
app.get('/ctor-literal', (req, res) => res.json(new Nested({ sku: 's' })));
app.get('/class-instance', (req, res, store: Store) => res.json(store));
app.get('/destruct-field', (req, res, store: Store) => {
  const { cache } = store;
  res.json(cache);
});
app.get('/destruct-annot', (req, res, store: Store) => {
  const { cache }: { cache: Order } = store;
  res.json(cache);
});
app.get('/destruct-init', (req, res) => {
  const { cache } = getStore();
  res.json(cache);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for (path, expected) in [
        ("/bare-ctor", vec!["Line".to_owned()]),
        ("/ctor-literal", vec!["Line".to_owned()]),
        (
            "/class-instance",
            vec!["Line".to_owned(), "Order".to_owned()],
        ),
        ("/destruct-field", vec!["Order".to_owned()]),
        ("/destruct-annot", vec!["Order".to_owned()]),
        ("/destruct-init", vec!["Order".to_owned()]),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, expected, "{path}");
        assert!(
            !route.schema_seed_unknown,
            "{path}: a class-typed value is known once its fields are followed"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 19. Round-4 review: typed Request generics model req.body/req.query and
//     keep redirect/sendFile/write handlers known
// ---------------------------------------------------------------------------

#[test]
fn typed_request_generics_keep_handlers_known_and_model_request_members() {
    let source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface CreateOrder { item: string; }
export interface ListQuery { page: number; }
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.post('/typed-body', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.json(req.body);
});
app.post('/typed-body-local', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  const input = req.body;
  res.json(input);
});
app.get('/typed-query', (req: Request<{}, {}, {}, ListQuery>, res: Response) => {
  res.json(req.query);
});
app.post('/typed-redirect', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.redirect('/done');
});
app.post('/typed-sendfile', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.sendFile('/tmp/file');
});
app.post('/typed-write', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.write('ok');
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for (method, path, expected) in [
        (Method::Post, "/typed-body", vec!["CreateOrder".to_owned()]),
        (
            Method::Post,
            "/typed-body-local",
            vec!["CreateOrder".to_owned()],
        ),
        (Method::Get, "/typed-query", vec!["ListQuery".to_owned()]),
        (
            Method::Post,
            "/typed-redirect",
            vec!["CreateOrder".to_owned()],
        ),
        (
            Method::Post,
            "/typed-sendfile",
            vec!["CreateOrder".to_owned()],
        ),
        (Method::Post, "/typed-write", vec!["CreateOrder".to_owned()]),
    ] {
        let route = find_route(&discovery, method, path);
        assert_eq!(route.schema_seeds, expected, "{path}");
        assert!(
            !route.schema_seed_unknown,
            "{path}: a typed Request generic must stay known"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(
        !summary.schema_fallback_all,
        "typed handlers must not force fail-open selection repo-wide"
    );
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 4);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 20. Round-4 review: compound receivers, optional/bracket/space writes, and
//     local declaration/assertion edge cases
// ---------------------------------------------------------------------------

#[test]
fn compound_receivers_are_not_response_writes_and_optional_or_bracket_writes_work() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.get('/client-res', (req: any, res: any) => {
  const client = { res: { end() {} } };
  client.res.end();
});
app.get('/response-body', (req: any, res: any) => {
  const response = { body: { json(x: any) {} } };
  response.body.json({});
});
app.get('/space-generic', (req: any, res: any) => res.json <Order>({ id: '1' }));
app.get('/optional-call', (req: any, res: any) => res.json?.({ id: '1' } as Order));
app.get('/bracket-call', (req: any, res: any) => res['json']({ id: '1' } as Order));
app.get('/multi-decl', (req: any, res: any) => {
  const a = 1, b: Order = { id: 'x' };
  res.json(b);
});
app.get('/as-paren', (req: any, res: any) => {
  const b = (req.body)as Order;
  res.json(b);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/client-res", "/response-body"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a compound receiver is not the response, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: no recognized response write must fail open"
        );
    }
    for path in [
        "/space-generic",
        "/optional-call",
        "/bracket-call",
        "/multi-decl",
        "/as-paren",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 21. Round-5 review: `as` assertions to a class must follow its field
//     schemas, and an unresolved asserted type must fail open
// ---------------------------------------------------------------------------

#[test]
fn as_assertion_to_a_class_seeds_its_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
class Store { cache: Order; line: Line; }
class CreateOrder { item: Line; }
function mystery(): any { return {} as any; }
const app = express();
app.get('/direct', (req, res) => res.json(mystery() as Store));
app.get('/local', (req, res) => {
  const s = mystery() as Store;
  res.json(s);
});
app.get('/paren', (req, res) => res.json((mystery())as Store));
app.get('/double', (req, res) => res.json(mystery() as unknown as Store));
app.post('/body', (req, res) => res.json(req.body as CreateOrder));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/direct", "/local", "/paren", "/double"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned(), "Order".to_owned()],
            "{path}: an `as` assertion to a class must seed the schemas its fields carry"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let body = find_route(&discovery, Method::Post, "/body");
    assert_eq!(
        body.schema_seeds,
        ["Line".to_owned()],
        "req.body asserted to a class must seed its field schemas"
    );
    assert!(!body.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(
        !summary.schema_fallback_all,
        "class assertions must not fail open selection repo-wide"
    );
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 1);
}

#[test]
fn as_assertion_to_an_unresolved_type_fails_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function anyVal(): any { return {} as any; }
const app = express();
app.get('/mystery', (req, res) => res.json(anyVal() as MysteryType));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/mystery");
    assert!(
        route.schema_seeds.is_empty(),
        "an unresolved asserted type must not seed, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "an unresolved asserted type must fail open even when the inner value is known"
    );
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 22. Round-5 review: an interface/schema member typed as a class must follow
//     the class's field schemas (directly and through destructuring)
// ---------------------------------------------------------------------------

#[test]
fn interface_member_typed_as_a_class_seeds_its_field_schemas() {
    let source = r#"import express from 'express';
export interface Holder { nested: Inner; }
export interface Line { sku: string; }
export interface Unused { note: string; }
class Inner { line: Line; }
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
app.get('/destruct', (req, res, h: Holder) => {
  const { nested } = h;
  res.json(nested);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/member", "/destruct"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a member typed as a class must seed the schemas its fields carry"
        );
        assert!(
            !route.schema_seed_unknown,
            "{path}: a class-typed member is known once its fields are followed"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 23. Round-5 review: class type arguments in generic annotations and
//     constructors must follow the class's field schemas
// ---------------------------------------------------------------------------

#[test]
fn generic_class_type_arguments_seed_their_class_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Wrapper<T> { item: T; }
class Store { line: Line; }
const app = express();
app.get('/annotated', (req, res, w: Wrapper<Store>) => res.json(w));
app.get('/constructed', (req, res) => res.json(new Wrapper<Store>()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/annotated", "/constructed"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a class type argument must seed the schemas its fields carry"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 24. Round-6 review: generic base applications keep their type arguments so
//     class refs in `extends Base<Store>` are followed (H-1)
// ---------------------------------------------------------------------------

#[test]
fn generic_base_type_arguments_seed_their_class_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Store { line: Line; }
class Base<T> { item: T; }
class Admin extends Base<Store> { }
class Mid extends Base<Store> { }
class Outer { mid: Mid; }
function mystery(): any { return null; }
const app = express();
app.get('/admin', (req, res) => res.json(mystery() as Admin));
app.get('/admin-param', (req, res, a: Admin) => res.json(a));
app.get('/outer', (req, res, o: Outer) => res.json(o));
app.get('/outer-assert', (req, res) => res.json(mystery() as Outer));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/admin", "/admin-param", "/outer", "/outer-assert"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a generic base type argument must seed the schemas its class carries"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 25. Round-6 review: cross-file class refs resolve through the declaring
//     file's imports, not the handler file's (H-2)
// ---------------------------------------------------------------------------

#[test]
fn cross_file_class_members_resolve_through_their_declaring_files() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let holder =
        "import type { Inner } from './inner.js';\nexport interface Holder { nested: Inner; }\n";
    let store = "import type { Inner } from './inner.js';\nexport class Store { inner: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
import type { Store } from './store.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
app.get('/field', (req, res, store: Store) => res.json(store.inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/inner.ts", inner),
        ("src/holder.ts", holder),
        ("src/store.ts", store),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/member", "/field"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a cross-file class member must resolve through its declaring file"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 26. Round-6 review: an interface member typed by an undeclared or external
//     name must fail open instead of claiming a known empty result (M-1)
// ---------------------------------------------------------------------------

#[test]
fn unresolved_schema_member_types_fail_open() {
    let source = r#"import express from 'express';
import type { External } from 'some-external-pkg';
export interface Order { id: string; }
export interface Unused { note: string; }
export interface Holder { nested: Mystery; external: External; }
const app = express();
app.get('/mystery-member', (req, res, h: Holder) => res.json(h.nested));
app.get('/external-member', (req, res, h: Holder) => res.json(h.external));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/mystery-member", "/external-member"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: an unresolved member type must not seed, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: an unresolved member type must fail open, not claim known-empty"
        );
    }
    assert_selection_falls_back(&repo, 3);
}

// ---------------------------------------------------------------------------
// 27. Round-6 review: generic and array schema members follow every class
//     name in type_name/type_refs (M-2)
// ---------------------------------------------------------------------------

#[test]
fn generic_and_array_schema_members_follow_their_class_refs() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Store { line: Line; }
class Wrapper<T> { item: T; }
class Inner { line: Line; }
export interface Holder { generic: Wrapper<Store>; array: Inner[]; }
const app = express();
app.get('/generic-member', (req, res, h: Holder) => res.json(h.generic));
app.get('/array-member', (req, res, h: Holder) => res.json(h.array));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/generic-member", "/array-member"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: every class name in a member's type must be followed"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 28. Round-6 review: dense class DAG traversal is memoized and bounded (M-3)
// ---------------------------------------------------------------------------

#[test]
fn dense_class_dag_discovery_is_bounded() {
    let mut classes = String::new();
    for level in 0..8 {
        for field in 0..8 {
            let mut body = String::new();
            if level + 1 < 8 {
                for next in 0..8 {
                    body.push_str(&format!(" n{next}: L{}F{next};", level + 1));
                }
            } else {
                body.push_str(" leaf: Leaf;");
            }
            classes.push_str(&format!("class L{level}F{field} {{{body} }}\n"));
        }
    }
    let source = format!(
        r#"import express from 'express';
export interface Leaf {{ id: string; }}
export interface Unused {{ note: string; }}
{classes}
function mystery(): any {{ return null; }}
const app = express();
app.get('/dag', (req, res) => res.json(mystery() as L0F0));
"#
    );
    let (_dir, repo) = write_repo(&[("src/app.ts", &source)]);
    let started = Instant::now();
    let discovery = discover(&repo);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "an 8x8 class DAG must traverse in bounded time, took {elapsed:?}"
    );

    let route = find_route(&discovery, Method::Get, "/dag");
    assert_eq!(route.schema_seeds, ["Leaf".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 29. Round-7 review: a class in scope shadows a same-named schema or alias
//     (M-1)
// ---------------------------------------------------------------------------

#[test]
fn class_names_shadow_same_named_schemas_and_aliases() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\nexport type Inner = string;\n";
    let app_source = r#"import express from 'express';
import type { Line } from './line.js';
class Store { line: Line; }
class Inner { line: Line; }
function mystery(): any { return null; }
const app = express();
app.get('/assert-store', (req, res) => res.json(mystery() as Store));
app.get('/param-store', (req, res, s: Store) => res.json(s));
app.get('/assert-inner', (req, res) => res.json(mystery() as Inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/assert-store", "/param-store", "/assert-inner"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a class in scope must shadow the same-named schema/alias"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn imported_class_names_shadow_same_named_schemas_and_aliases() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let classes = "import type { Line } from './line.js';\nexport class Store { line: Line; }\nexport class Inner { line: Line; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\nexport type Inner = string;\n";
    let app_source = r#"import express from 'express';
import type { Store, Inner } from './classes.js';
function mystery(): any { return null; }
const app = express();
app.get('/assert-store', (req, res) => res.json(mystery() as Store));
app.get('/param-store', (req, res, s: Store) => res.json(s));
app.get('/assert-inner', (req, res) => res.json(mystery() as Inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/classes.ts", classes),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/assert-store", "/param-store", "/assert-inner"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: an imported class must shadow the same-named schema/alias"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn member_access_on_shadowing_class_does_not_fall_through_to_schema() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let other =
        "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\n";
    let app_source = r#"import express from 'express';
import type { Line } from './line.js';
class Store { line: Line; }
const app = express();
app.get('/member', (req, res, s: Store) => res.json(s.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/member");
    assert!(
        route.schema_seeds.is_empty(),
        "a missing class field must not resolve through the shadowed schema, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "a missing class field must fail open instead of claiming known"
    );
    assert_selection_falls_back(&repo, 3);
}

// ---------------------------------------------------------------------------
// 30. Round-7 review: inherited properties keep their declaring file (M-2)
// ---------------------------------------------------------------------------

#[test]
fn cross_file_interface_inheritance_keeps_property_declaring_file() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './inner.js';\nexport interface Base { nested: Inner; }\n";
    let holder =
        "import type { Base } from './base.js';\nexport interface Holder extends Base { }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/inner.ts", inner),
        ("src/base.ts", base),
        ("src/holder.ts", holder),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "an inherited property must resolve class names through its declaring file"
    );
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 4);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 3);
}

#[test]
fn inherited_property_ignores_same_named_class_in_derived_file() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let order = "export interface Order { id: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './inner.js';\nexport interface Base { nested: Inner; }\n";
    let holder = "import type { Base } from './base.js';\nimport type { Order } from './order.js';\nexport interface Holder extends Base { }\nclass Inner { order: Order; }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/order.ts", order),
        ("src/inner.ts", inner),
        ("src/base.ts", base),
        ("src/holder.ts", holder),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "the base property's own file must resolve Inner, not the derived file's class"
    );
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 5);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 4);
}

// ---------------------------------------------------------------------------
// 31. Round-7 review: dense class DAG with self-fields stays memoized (L-1)
// ---------------------------------------------------------------------------

#[test]
fn dense_class_dag_with_self_fields_is_bounded() {
    let mut classes = String::new();
    for level in 0..8 {
        for field in 0..8 {
            let mut body = format!(" self: L{level}F{field};");
            if level + 1 < 8 {
                for next in 0..8 {
                    body.push_str(&format!(" n{next}: L{}F{next};", level + 1));
                }
            } else {
                body.push_str(" leaf: Leaf;");
            }
            classes.push_str(&format!("class L{level}F{field} {{{body} }}\n"));
        }
    }
    let source = format!(
        r#"import express from 'express';
export interface Leaf {{ id: string; }}
export interface Unused {{ note: string; }}
{classes}
function mystery(): any {{ return null; }}
const app = express();
app.get('/dag', (req, res) => res.json(mystery() as L0F0));
"#
    );
    let (_dir, repo) = write_repo(&[("src/app.ts", &source)]);
    let started = Instant::now();
    let discovery = discover(&repo);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "an 8x8 class DAG with self-fields must traverse in bounded time, took {elapsed:?}"
    );

    let route = find_route(&discovery, Method::Get, "/dag");
    assert_eq!(route.schema_seeds, ["Leaf".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 32. Round-8 review: a schema property's class name is not shadowed by a
//     same-named schema or alias (M-1 residual)
// ---------------------------------------------------------------------------

#[test]
fn schema_property_class_shadowed_by_same_named_schema_seeds_only_class_fields() {
    let line = "export interface Line { sku: string; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Inner { other: Line; }\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a class imported into the schema's declaring file must shadow a same-named schema property type"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn schema_property_class_shadowed_by_same_named_alias_does_not_seed_alias_target() {
    let line = "export interface Line { sku: string; }\nexport interface Other { o: string; }\n";
    let alias = "import type { Other } from './line.js';\nexport type Inner = Other;\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/alias.ts", alias),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a class imported into the schema's declaring file must shadow a same-named alias"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(
        nested.schema_type,
        SchemaType::Object,
        "the schema property must keep the class name, not the alias's target schema"
    );
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn schema_property_class_shadowed_by_primitive_alias_keeps_class_fields() {
    let line = "export interface Line { sku: string; }\n";
    let alias = "export type Inner = string;\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/alias.ts", alias),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a primitive alias must not shadow a class imported into the schema's declaring file"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(
        nested.schema_type,
        SchemaType::Object,
        "the schema property must not collapse to the primitive alias's string type"
    );
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}
