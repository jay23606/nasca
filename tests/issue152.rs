//! Regression tests for issue #152: Go handler spans must resolve to the
//! function actually passed to the router registration call, not to a
//! same-named function on another receiver.
//!
//! The fixture mirrors the three sagabreaker mis-attributions:
//!
//! - `POST /works/{work}/publish` passed `a.publish` (a method value on
//!   `*api`) and cited `DetailService.publish` from an earlier file.
//! - `POST /works/{work}/questions` passed a local `create` handler built by
//!   `protectPaid(..., http.HandlerFunc(h.create))` and cited `api.create`
//!   (same file as the registration).
//! - `POST .../atlas/detail` passed `create`, a parameter traced through
//!   `newAtlasAPI` return values, and cited `QuestionAPI.create`.

use std::fs;
use std::path::PathBuf;

use nasca::adapters::{AdapterDiscovery, AdapterRoute, FrameworkAdapter, GoAdapter};
use nasca::app::{App, SchemaSelection};
use nasca::core::discovery::Method;
use nasca::io::store::TaskStatus;
use tempfile::tempdir;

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

fn discover(files: &[(&str, &str)]) -> AdapterDiscovery {
    let (_dir, repo) = write_repo(files);
    GoAdapter.discover(&repo, &[]).expect("discover")
}

fn find_route(discovery: &AdapterDiscovery, method: Method, path: &str) -> AdapterRoute {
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
        .clone()
}

const DETAIL_SOURCE: &str = r#"package analysis

type DetailJob struct {
	ID string
}

type DetailService struct{}

func (s *DetailService) publish(j DetailJob) {
}
"#;

const PUBLISH_SOURCE: &str = r#"package httpapi

import "net/http"

func (a *api) publish(w http.ResponseWriter, r *http.Request) {
}
"#;

const WORKS_SOURCE: &str = r#"package httpapi

import "net/http"

type api struct{}

func (a *api) register(mux *http.ServeMux, questions *QuestionAPI, create http.Handler, atlasAPI *AtlasAPI, atlasCreate http.Handler) {
	handler := a.handler(questions, create, atlasAPI, atlasCreate)
	mux.Handle("/works", handler)
}

func (a *api) handler(questions *QuestionAPI, create http.Handler, atlasAPI *AtlasAPI, atlasCreate http.Handler) http.Handler {
	routes := http.NewServeMux()
	routes.HandleFunc("POST /works/{work}/publish", a.publish)
	routes.HandleFunc("POST /works", a.create)
	routes.Handle("POST /works/{work}/questions", create)
	if atlasAPI != nil {
		atlasAPI.registerRoutes(routes, atlasCreate)
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		routes.ServeHTTP(w, r)
	})
}

func (a *api) create(w http.ResponseWriter, r *http.Request) {
}
"#;

const QUESTIONS_SOURCE: &str = r#"package httpapi

import (
	"encoding/json"
	"net/http"
)

type QuestionInput struct {
	Text string `json:"text"`
}

type QuestionAPI struct{}

func (h *QuestionAPI) create(w http.ResponseWriter, r *http.Request) {
	var input QuestionInput
	_ = json.NewDecoder(r.Body).Decode(&input)
}

func Register(mux *http.ServeMux) (*QuestionAPI, error) {
	h := &QuestionAPI{}
	create, err := protectPaid(http.HandlerFunc(h.create))
	if err != nil {
		return nil, err
	}
	atlasAPI, atlasCreate, err := newAtlasAPI(nil)
	if err != nil {
		return nil, err
	}
	a := &api{}
	a.register(mux, h, create, atlasAPI, atlasCreate)
	return h, nil
}

func protectPaid(next http.Handler) (http.Handler, error) {
	return next, nil
}
"#;

const GATE_SOURCE: &str = r#"package gate

import "net/http"

type Gate struct{}

func (g *Gate) Check(w http.ResponseWriter, r *http.Request) {
}
"#;

const ATLAS_SOURCE: &str = r#"package httpapi

import (
	"net/http"

	"example.com/sagabreaker/internal/gate"
)

type AtlasAPI struct{}

type Gate struct{}

func (g *Gate) Check(w http.ResponseWriter, r *http.Request) {
}

func registerGateRoutes(routes *http.ServeMux, g *gate.Gate) {
	routes.HandleFunc("GET /works/{work}/sessions/{session}/gate", g.Check)
}

func newAtlasAPI(g *gate.Gate) (*AtlasAPI, http.Handler, error) {
	a := &AtlasAPI{}
	if g == nil {
		return a, http.HandlerFunc(a.createDetail), nil
	}
	create, err := protectReplayOrPaid(http.HandlerFunc(a.createDetail), http.HandlerFunc(a.replayCommittedDetail))
	if err != nil {
		return nil, nil, err
	}
	return a, create, nil
}

func protectReplayOrPaid(next http.Handler, replayServe http.Handler) (http.Handler, error) {
	return next, nil
}

func (a *AtlasAPI) registerRoutes(routes *http.ServeMux, create http.Handler) {
	if create != nil {
		routes.Handle("POST /works/{work}/sessions/{session}/atlas/detail", create)
	}
}

func (a *AtlasAPI) createDetail(w http.ResponseWriter, r *http.Request) {
}

func (a *AtlasAPI) replayCommittedDetail(w http.ResponseWriter, r *http.Request) {
}
"#;

fn fixture() -> AdapterDiscovery {
    discover(&[
        ("go.mod", "module example.com/sagabreaker\n"),
        ("internal/analysis/detail.go", DETAIL_SOURCE),
        ("internal/gate/gate.go", GATE_SOURCE),
        ("internal/httpapi/atlas.go", ATLAS_SOURCE),
        ("internal/httpapi/publish.go", PUBLISH_SOURCE),
        ("internal/httpapi/questions.go", QUESTIONS_SOURCE),
        ("internal/httpapi/works.go", WORKS_SOURCE),
    ])
}

#[test]
fn method_value_handler_resolves_its_own_receiver() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works/{work}/publish");
    assert_eq!(route.handler_citation.file, "internal/httpapi/publish.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *api) publish"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn local_handler_traces_through_wrapper_and_parameter_bindings() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works/{work}/questions");
    assert_eq!(route.handler_citation.file, "internal/httpapi/questions.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (h *QuestionAPI) create"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
    // The handler body's decode target must follow the resolved handler.
    assert_eq!(route.schema_seeds, ["QuestionInput"]);
    assert!(!route.schema_seed_unknown);
}

#[test]
fn handler_parameter_traces_through_factory_return_values() {
    let discovery = fixture();
    let route = find_route(
        &discovery,
        Method::Post,
        "/works/{work}/sessions/{session}/atlas/detail",
    );
    assert_eq!(route.handler_citation.file, "internal/httpapi/atlas.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *AtlasAPI) createDetail"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn same_named_method_on_another_type_is_never_cited_for_a_method_value() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works");
    assert_eq!(route.handler_citation.file, "internal/httpapi/works.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *api) create"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn qualified_gate_parameter_does_not_match_local_gate_method() {
    let discovery = fixture();
    let route = find_route(
        &discovery,
        Method::Get,
        "/works/{work}/sessions/{session}/gate",
    );
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (g *Gate) Check"),
        "wrong local owner cited: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn initless_local_handler_does_not_fall_through_to_package_func() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func handler(w http.ResponseWriter, r *http.Request) {}

func debugHandler(w http.ResponseWriter, r *http.Request) {}

func routes(debug bool) {
	var handler http.Handler
	if debug {
		handler = http.HandlerFunc(debugHandler)
	}
	mux := http.NewServeMux()
	mux.Handle("GET /x", handler)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func handler("),
        "init-less local fell through to package func: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn initless_local_shadow_blocks_parameter_type_inference() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type api struct{}

func (a *api) publish(w http.ResponseWriter, r *http.Request) {}

type Other struct{}

func (o *Other) publish(w http.ResponseWriter, r *http.Request) {}

func routes(h *api, cond bool) {
	mux := http.NewServeMux()
	if cond {
		var h *Other
		mux.HandleFunc("GET /x", h.publish)
	}
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (a *api) publish"),
        "init-less shadow fell through to parameter type: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn interface_typed_method_value_does_not_match_local_handler_type() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type Handler struct{}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {}

func routes(h http.Handler) {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /x", h.ServeHTTP)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (h *Handler) ServeHTTP"),
        "interface-typed receiver matched a local type: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn imported_package_typed_receivers_do_not_match_local_same_named_type() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "other/server.go",
            r#"package other

import "net/http"

type Server struct{}

func (s *Server) Publish(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
        (
            "main.go",
            r#"package main

import (
	"net/http"

	"example.com/app/other"
)

type Server struct{}

func (s *Server) Publish(w http.ResponseWriter, r *http.Request) {}

func fromVar(s *other.Server) {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /var", s.Publish)
}

func fromComposite() {
	s := &other.Server{}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /composite", s.Publish)
}
"#,
        ),
    ]);
    for path in ["/var", "/composite"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.handler_citation, route.operation_citation, "{path}");
        assert!(
            !route
                .handler_citation
                .snippet
                .contains("func (s *Server) Publish"),
            "imported receiver matched a local type for {path}: {:?}",
            route.handler_citation
        );
        assert!(route.schema_seed_unknown, "{path}");
    }
}

#[test]
fn multi_handler_arg_wrapper_resolves_returned_argument() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func fallback(w http.ResponseWriter, r *http.Request) {}

func real(w http.ResponseWriter, r *http.Request) {}

func pick(first, second http.Handler) http.Handler {
	return second
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /x", pick(http.HandlerFunc(fallback), http.HandlerFunc(real)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func real("),
        "wrapper returned second arg but first was cited: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func fallback("),
        "wrapper cited the wrong argument: {:?}",
        route.handler_citation
    );
}

#[test]
fn multi_handler_arg_wrapper_with_ambiguous_return_fails_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func fallback(w http.ResponseWriter, r *http.Request) {}

func real(w http.ResponseWriter, r *http.Request) {}

func pickBoth(first, second http.Handler, flag bool) http.Handler {
	if flag {
		return first
	}
	return second
}

func pickNil(first, second http.Handler) http.Handler {
	return nil
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /ambiguous", pickBoth(http.HandlerFunc(fallback), http.HandlerFunc(real), true))
	mux.Handle("GET /nil", pickNil(http.HandlerFunc(fallback), http.HandlerFunc(real)))
}
"#,
    )]);
    for path in ["/ambiguous", "/nil"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.handler_citation, route.operation_citation, "{path}");
        assert!(route.schema_seed_unknown, "{path}");
    }
}

#[test]
fn middleware_with_local_handler_traces_through() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func withAuth(next http.Handler) http.Handler {
	return next
}

func buildCreate() http.Handler {
	return http.HandlerFunc(create)
}

func create(w http.ResponseWriter, r *http.Request) {}

func routes() {
	create := buildCreate()
	mux := http.NewServeMux()
	mux.Handle("POST /x", withAuth(create))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "middleware wrapping a local did not trace through: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func withAuth("),
        "middleware itself was cited as the handler: {:?}",
        route.handler_citation
    );
}

#[test]
fn middleware_with_parameter_handler_traces_through() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func withAuth(next http.Handler) http.Handler {
	return next
}

func register(mux *http.ServeMux, create http.Handler) {
	mux.Handle("POST /y", withAuth(create))
}

func wire() {
	mux := http.NewServeMux()
	register(mux, http.HandlerFunc(actual))
}

func actual(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/y");
    assert!(
        route.handler_citation.snippet.contains("func actual("),
        "middleware wrapping a parameter did not trace through: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func withAuth("),
        "middleware itself was cited as the handler: {:?}",
        route.handler_citation
    );
}

#[test]
fn conflicting_closures_across_call_sites_fail_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type InputB struct {
	B string `json:"b"`
}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("POST /x", h)
}

func wire(mux *http.ServeMux) {
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputA
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn conflicting_closures_across_return_paths_fail_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type InputB struct {
	B string `json:"b"`
}

func newHandler(flag bool) http.Handler {
	if flag {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			var in InputA
			_ = json.NewDecoder(r.Body).Decode(&in)
		})
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	})
}

func routes() {
	mux := http.NewServeMux()
	h := newHandler(true)
	mux.Handle("POST /x", h)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn closure_and_decl_mix_across_return_paths_fails_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type InputB struct {
	B string `json:"b"`
}

func declared(w http.ResponseWriter, r *http.Request) {
	var in InputA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func mixed(flag bool) http.Handler {
	if flag {
		return http.HandlerFunc(declared)
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	})
}

func routes() {
	mux := http.NewServeMux()
	h := mixed(true)
	mux.Handle("POST /x", h)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func declared("),
        "decl silently won over closure: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn closure_and_decl_mix_across_call_sites_fails_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type InputB struct {
	B string `json:"b"`
}

func declared(w http.ResponseWriter, r *http.Request) {
	var in InputA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("POST /x", h)
}

func wire(mux *http.ServeMux) {
	register(mux, http.HandlerFunc(declared))
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func declared("),
        "decl silently won over closure: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn reassigned_local_handler_resolves_latest_write() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}

func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	handler := first
	handler = second
	mux := http.NewServeMux()
	mux.HandleFunc("GET /x", handler)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func second("),
        "reassigned local did not resolve its latest write: {:?}",
        route.handler_citation
    );
}

#[test]
fn inline_closure_keeps_body_seeds_without_unknown_seed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Payload struct {
	Name string `json:"name"`
}

func routes() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /x", func(w http.ResponseWriter, r *http.Request) {
		var payload Payload
		_ = json.NewDecoder(r.Body).Decode(&payload)
	})
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
}

const QUALIFIED_SEED_FILES: &[(&str, &str)] = &[
    ("go.mod", "module example.com/qual\n"),
    (
        "models/input.go",
        r#"package models

type Input struct {
	Name string `json:"name"`
}
"#,
    ),
    (
        "api/handlers.go",
        r#"package api

import (
	"encoding/json"
	"net/http"

	"example.com/qual/models"
)

func handleVar(w http.ResponseWriter, r *http.Request) {
	var in models.Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func handleParam(w http.ResponseWriter, r *http.Request, in models.Input) {
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func handleComposite(w http.ResponseWriter, r *http.Request) {
	in := &models.Input{}
	_ = json.NewDecoder(r.Body).Decode(in)
}

func handleNew(w http.ResponseWriter, r *http.Request) {
	in := new(models.Input)
	_ = json.NewDecoder(r.Body).Decode(in)
}

func handleDirect(w http.ResponseWriter, r *http.Request) {
	_ = json.NewDecoder(r.Body).Decode(&models.Input{})
}

func routes() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /var", handleVar)
	mux.HandleFunc("POST /param", handleParam)
	mux.HandleFunc("POST /composite", handleComposite)
	mux.HandleFunc("POST /new", handleNew)
	mux.HandleFunc("POST /direct", handleDirect)
}
"#,
    ),
];

#[test]
fn qualified_type_seeds_resolve_to_unqualified_schema_names() {
    let discovery = discover(QUALIFIED_SEED_FILES);
    assert!(
        discovery
            .schemas
            .iter()
            .any(|schema| schema.name == "Input"),
        "missing Input schema"
    );
    for (path, handler) in [
        ("/var", "handleVar"),
        ("/param", "handleParam"),
        ("/composite", "handleComposite"),
        ("/new", "handleNew"),
        ("/direct", "handleDirect"),
    ] {
        let route = find_route(&discovery, Method::Post, path);
        assert_eq!(route.schema_seeds, ["Input"], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn qualified_type_seeds_keep_schema_in_reachable_mode() {
    let (_dir, repo) = write_repo(QUALIFIED_SEED_FILES);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover reachable");
    assert_eq!(summary.schema_selection, SchemaSelection::Reachable);
    assert_eq!(summary.schemas_discovered, 1);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 0);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    let store = app.store().expect("store");
    let task = store
        .get_task("schema:Input")
        .expect("get schema")
        .expect("Input schema task");
    assert_eq!(task.status, TaskStatus::Pending);
}

#[test]
fn control_header_init_bindings_do_not_leak_scope() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func buildSecond() http.Handler { return http.HandlerFunc(second) }

func routesIf() {
	h := http.HandlerFunc(first)
	if h := buildSecond(); h != nil {
		_ = h
	}
	mux := http.NewServeMux()
	mux.Handle("GET /if", h)
}

func routesFor() {
	h := http.HandlerFunc(first)
	for h := buildSecond(); h != nil; {
		break
	}
	mux := http.NewServeMux()
	mux.Handle("GET /for", h)
}

func routesSwitch() {
	h := http.HandlerFunc(first)
	switch h := buildSecond(); h != nil {
	case true:
		_ = h
	}
	mux := http.NewServeMux()
	mux.Handle("GET /switch", h)
}

func routesIfAssign() {
	h := http.HandlerFunc(first)
	if cond := true; cond {
		h = http.HandlerFunc(second)
	}
	mux := http.NewServeMux()
	mux.Handle("GET /ifassign", h)
}
"#,
    )]);
    for path in ["/if", "/for", "/switch", "/ifassign"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: shadowed header binding leaked: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn selector_lhs_assignment_does_not_shadow_local_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

type S struct{ handler http.Handler }

func routes() {
	handler := http.HandlerFunc(first)
	s := &S{}
	s.handler = http.HandlerFunc(second)
	mux := http.NewServeMux()
	mux.Handle("GET /x", handler)
}

func routesRead() {
	handler := http.HandlerFunc(first)
	s := &S{}
	_ = s.handler
	mux := http.NewServeMux()
	mux.Handle("GET /y", handler)
}
"#,
    )]);
    for path in ["/x", "/y"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: selector assignment shadowed local handler: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn cross_package_method_call_sites_do_not_contaminate_parameters() {
    let discovery = discover(&[
        ("go.mod", "module example.com/xpkg\n"),
        (
            "a/a.go",
            r#"package a

import "net/http"

type Server struct{}

func (s *Server) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /a", h)
}

func aHandler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
        (
            "b/b.go",
            r#"package b

import "net/http"

type Server struct{}

func (s *Server) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /b", h)
}

func Routes() {
	mux := http.NewServeMux()
	s := &Server{}
	s.register(mux, http.HandlerFunc(bHandler))
}

func bHandler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let route_a = find_route(&discovery, Method::Get, "/a");
    assert_eq!(route_a.handler_citation, route_a.operation_citation);
    assert!(route_a.schema_seed_unknown);
    assert!(
        !route_a.handler_citation.snippet.contains("func bHandler("),
        "cross-package call site contaminated parameter: {:?}",
        route_a.handler_citation
    );
    let route_b = find_route(&discovery, Method::Get, "/b");
    assert!(
        route_b.handler_citation.snippet.contains("func bHandler("),
        "own-package call site not resolved: {:?}",
        route_b.handler_citation
    );
    assert!(!route_b.schema_seed_unknown);
}

#[test]
fn reused_middleware_resolves_each_call_site_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

type PayloadB struct {
	B string `json:"b"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func withAuth(next http.Handler) http.Handler { return next }

func routes() {
	mux := http.NewServeMux()
	ha := http.HandlerFunc(a)
	hb := http.HandlerFunc(b)
	mux.Handle("GET /a", withAuth(ha))
	mux.Handle("GET /b", withAuth(hb))
	mux.Handle("GET /a2", withAuth(http.HandlerFunc(a)))
	mux.Handle("GET /b2", withAuth(http.HandlerFunc(b)))
}
"#,
    )]);
    for (path, handler, seed) in [
        ("/a", "a", "PayloadA"),
        ("/b", "b", "PayloadB"),
        ("/a2", "a", "PayloadA"),
        ("/b2", "b", "PayloadB"),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
        assert_eq!(route.schema_seeds, [seed], "{path}");
    }
}

#[test]
fn handler_signature_factory_cites_returned_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Payload struct {
	Name string `json:"name"`
}

func create(w http.ResponseWriter, r *http.Request) {
	var p Payload
	_ = json.NewDecoder(r.Body).Decode(&p)
}

func factory(w http.ResponseWriter, r *http.Request) http.Handler {
	return http.HandlerFunc(create)
}

func outer(w http.ResponseWriter, r *http.Request) {
	mux := http.NewServeMux()
	mux.Handle("GET /x", factory(w, r))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "factory return not traced: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func factory("),
        "factory itself was cited as the handler: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
}

#[test]
fn unnamed_and_aliased_handler_signatures_resolve() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Input struct {
	Name string `json:"name"`
}

func unnamed(http.ResponseWriter, *http.Request) {}

func named(w http.ResponseWriter, r *http.Request) {
	var in Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

type RW = http.ResponseWriter
type Req = http.Request
type RW2 = RW
type Req2 = Req

func viaAlias(w RW, r *Req) {
	var in Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func viaChain(w RW2, r *Req2) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /unnamed", http.HandlerFunc(unnamed))
	mux.Handle("GET /named", http.HandlerFunc(named))
	mux.Handle("GET /alias", http.HandlerFunc(viaAlias))
	mux.Handle("GET /chain", http.HandlerFunc(viaChain))
}
"#,
    )]);
    for (path, handler) in [
        ("/unnamed", "unnamed"),
        ("/named", "named"),
        ("/alias", "viaAlias"),
        ("/chain", "viaChain"),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: handler signature not recognized: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let named = find_route(&discovery, Method::Get, "/named");
    assert_eq!(named.schema_seeds, ["Input"]);
    let alias = find_route(&discovery, Method::Get, "/alias");
    assert_eq!(alias.schema_seeds, ["Input"]);
}

#[test]
fn shadowed_local_and_method_declarations_are_not_call_sites() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type RealInput struct {
	R string `json:"r"`
}

type T struct{}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /shadow-target", h)
}

func (t *T) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /method-target", h)
}

func real(w http.ResponseWriter, r *http.Request) {
	var in RealInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func wire(mux *http.ServeMux) {
	register := func(mux *http.ServeMux, h http.Handler) {
		mux.Handle("GET /shadow-other", h)
	}
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputA
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}

func routes() {
	mux := http.NewServeMux()
	register(mux, http.HandlerFunc(real))
}
"#,
    )]);
    let target = find_route(&discovery, Method::Get, "/shadow-target");
    assert!(
        target.handler_citation.snippet.contains("func real("),
        "shadowed local call contaminated package function: {:?}",
        target.handler_citation
    );
    assert!(!target.schema_seed_unknown);
    assert_eq!(target.schema_seeds, ["RealInput"]);
    let method_target = find_route(&discovery, Method::Get, "/method-target");
    assert_eq!(
        method_target.handler_citation,
        method_target.operation_citation
    );
    assert!(method_target.schema_seed_unknown);
}

#[test]
fn closure_middleware_traces_captured_handler_argument() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Payload struct {
	Name string `json:"name"`
}

func create(w http.ResponseWriter, r *http.Request) {
	var p Payload
	_ = json.NewDecoder(r.Body).Decode(&p)
}

func other(w http.ResponseWriter, r *http.Request) {}

func withAuthClosure(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		next.ServeHTTP(w, r)
	})
}

func pickClosure(first, second http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		first.ServeHTTP(w, r)
		second.ServeHTTP(w, r)
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("POST /auth-closure", withAuthClosure(http.HandlerFunc(create)))
	mux.Handle("POST /closure-multi", pickClosure(http.HandlerFunc(create), http.HandlerFunc(other)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/auth-closure");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "closure middleware lost captured handler: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
    let multi = find_route(&discovery, Method::Post, "/closure-multi");
    assert_eq!(multi.handler_citation, multi.operation_citation);
    assert!(multi.schema_seed_unknown);
    assert!(multi.schema_seeds.is_empty(), "{:?}", multi.schema_seeds);
}

#[test]
fn unicode_identifiers_do_not_break_call_site_scanning() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /x", h)
}

func real(w http.ResponseWriter, r *http.Request) {}

func wire(mux *http.ServeMux) {
	café := "x"
	_ = café
	register(mux, http.HandlerFunc(real))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func real("),
        "unicode identifier broke call-site scan: {:?}",
        route.handler_citation
    );
}

#[test]
fn control_header_scope_skips_func_and_composite_literal_braces() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if h := func() http.Handler { return http.HandlerFunc(second) }(); h != nil {
		mux.Handle("GET /iife", h)
	}
	mux.Handle("GET /iife-after", h)

	h2 := http.HandlerFunc(first)
	for h2 := func() http.Handler { return http.HandlerFunc(second) }(); h2 != nil; {
		mux.Handle("GET /foriife", h2)
		break
	}
	mux.Handle("GET /foriife-after", h2)

	h3 := http.HandlerFunc(first)
	switch h3 := func() http.Handler { return http.HandlerFunc(second) }(); {
	case h3 != nil:
		mux.Handle("GET /switchiife", h3)
	}
	mux.Handle("GET /switchiife-after", h3)

	h4 := http.HandlerFunc(first)
	for _, h4 := range []http.Handler{http.HandlerFunc(second)} {
		mux.Handle("GET /rangecomp", h4)
	}
	mux.Handle("GET /rangecomp-after", h4)
}
"#,
    )]);
    for path in ["/iife", "/foriife", "/switchiife", "/rangecomp"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: header literal brace truncated scope and leaked outer handler: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/iife-after",
        "/foriife-after",
        "/switchiife-after",
        "/rangecomp-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: outer binding not restored after header scope: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn labeled_same_line_control_headers_do_not_leak_scope() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
Loop: for h := http.HandlerFunc(second); h != nil; {
		mux.Handle("GET /labfor-inner", h)
		break Loop
	}
	mux.Handle("GET /labfor-after", h)

	h2 := http.HandlerFunc(first)
	i := 0
Loop2: if h2 := http.HandlerFunc(second); h2 != nil && i < 1 {
		i++
		goto Loop2
	}
	mux.Handle("GET /labif-after", h2)
}
"#,
    )]);
    let inner = find_route(&discovery, Method::Get, "/labfor-inner");
    assert!(
        inner.handler_citation.snippet.contains("func second("),
        "labeled for body lost its header binding: {:?}",
        inner.handler_citation
    );
    for path in ["/labfor-after", "/labif-after"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: labeled header binding leaked past its statement: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn wrapper_closure_seeds_merge_with_delegated_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

type PayloadC struct {
	C string `json:"c"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func closureBoth(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in PayloadC
		_ = json.NewDecoder(r.Body).Decode(&in)
		next.ServeHTTP(w, r)
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /both", closureBoth(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/both");
    assert!(
        route.handler_citation.snippet.contains("func a("),
        "wrapper closure delegation lost handler citation: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["PayloadA", "PayloadC"]);
}

#[test]
fn nested_same_wrapper_chain_resolves_without_false_cycle() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func withAuth(next http.Handler) http.Handler { return next }

func wrapTwice(next http.Handler) http.Handler { return withAuth(withAuth(next)) }

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /twice", wrapTwice(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/twice");
    assert!(
        route.handler_citation.snippet.contains("func a("),
        "nested wrapper chain hit false cycle: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["PayloadA"]);
}

#[test]
fn select_case_binding_does_not_leak_into_default_clause() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}

func routes(ch <-chan http.Handler) {
	mux := http.NewServeMux()
	h := http.HandlerFunc(first)
	select {
	case h := <-ch:
		_ = h
	default:
		mux.Handle("GET /sel", h)
	}
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/sel");
    assert!(
        route.handler_citation.snippet.contains("func first("),
        "select case binding leaked into default clause: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
}

#[test]
fn mixed_lhs_selector_assignment_updates_other_bindings() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

type PayloadB struct {
	B string `json:"b"`
}

type S struct{ handler http.Handler }

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func getA() http.Handler { return http.HandlerFunc(a) }

func routes() {
	mux := http.NewServeMux()
	s := &S{}

	var h http.Handler = http.HandlerFunc(b)
	h, s.handler = getA(), http.HandlerFunc(b)
	mux.Handle("GET /mix-assign", h)

	var h2 http.Handler = http.HandlerFunc(b)
	s.handler, h2 = http.HandlerFunc(b), getA()
	mux.Handle("GET /mix-assign2", h2)
}
"#,
    )]);
    for path in ["/mix-assign", "/mix-assign2"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func a("),
            "{path}: mixed-LHS assignment left stale binding: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
        assert_eq!(route.schema_seeds, ["PayloadA"], "{path}");
    }
}

#[test]
fn handler_signature_resolution_rejects_generics_defined_types_and_wrong_http_types() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "main.go",
            r#"package main

import (
	"encoding/json"
	"net/http"

	nothttp "example.com/app/fake/http"
)

type Payload struct {
	Name string `json:"name"`
}

func real(w http.ResponseWriter, r *http.Request) {
	var in Payload
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func genericHandler[T any](w http.ResponseWriter, r *http.Request) {}

type RW http.ResponseWriter

func definedWriter(w RW, r *http.Request) {}

func valueRequest(w http.ResponseWriter, r http.Request) {}

func wrongImport(w nothttp.ResponseWriter, r *nothttp.Request) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /real", http.HandlerFunc(real))
	mux.HandleFunc("GET /g-bare", genericHandler)
	mux.Handle("GET /g-wrapped", http.HandlerFunc(genericHandler))
	mux.Handle("GET /defined", http.HandlerFunc(definedWriter))
	mux.Handle("GET /value-req", http.HandlerFunc(valueRequest))
	mux.Handle("GET /wrong-import", http.HandlerFunc(wrongImport))
	mux.Handle("GET /fake-http", http.HandlerFunc(fakeHTTP))
}
"#,
        ),
        (
            "fake.go",
            r#"package main

import http "example.com/app/fake/http"

func fakeHTTP(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let real = find_route(&discovery, Method::Get, "/real");
    assert!(
        real.handler_citation.snippet.contains("func real("),
        "valid handler no longer resolves: {:?}",
        real.handler_citation
    );
    assert!(!real.schema_seed_unknown);
    assert_eq!(real.schema_seeds, ["Payload"]);
    for path in [
        "/g-bare",
        "/g-wrapped",
        "/defined",
        "/value-req",
        "/wrong-import",
        "/fake-http",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.handler_citation, route.operation_citation,
            "{path}: invalid handler signature must fail closed: {:?}",
            route.handler_citation
        );
        assert!(route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// Remediation round 4: plain-assign control headers, case-clause bodies,
// range-loop bodies, and wrapper-closure edge cases.
// ---------------------------------------------------------------------------

#[test]
fn plain_assignments_in_control_headers_extend_outer_binding_scope() {
    // NEW-1: a plain `=` in an if/for/switch header writes the OUTER variable
    // and persists after the statement; routes inside and after must see it.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if h = http.HandlerFunc(second); h != nil {
		mux.Handle("GET /if-inner", h)
	}
	mux.Handle("GET /if-after", h)

	h2 := http.HandlerFunc(first)
	for h2 = http.HandlerFunc(second); false; {
		mux.Handle("GET /for-inner", h2)
	}
	mux.Handle("GET /for-after", h2)

	h3 := http.HandlerFunc(first)
	switch h3 = http.HandlerFunc(second); {
	case h3 != nil:
		mux.Handle("GET /switch-inner", h3)
	}
	mux.Handle("GET /switch-after", h3)
}
"#,
    )]);
    for path in [
        "/if-inner",
        "/if-after",
        "/for-inner",
        "/for-after",
        "/switch-inner",
        "/switch-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: plain header assignment did not update outer binding: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: stale pre-assignment handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn case_clause_body_bindings_do_not_leak_across_clauses() {
    // NEW-2: a declaration directly in a switch/select case body is scoped to
    // that clause; later clauses and code after the statement see the outer
    // binding.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes(x int, ch <-chan struct{}) {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	switch x {
	case 1:
		h := http.HandlerFunc(second)
		mux.Handle("GET /sw-case1", h)
		_ = h
	case 2:
		mux.Handle("GET /sw-case2", h)
	}
	mux.Handle("GET /sw-after", h)

	h2 := http.HandlerFunc(first)
	select {
	case <-ch:
		h2 := http.HandlerFunc(second)
		mux.Handle("GET /sel-case1", h2)
		_ = h2
	default:
		mux.Handle("GET /sel-default", h2)
	}
	mux.Handle("GET /sel-after", h2)

	h3 := http.HandlerFunc(first)
	switch x {
	case 1:
		var h3 = http.HandlerFunc(second)
		_ = h3
	case 2:
		mux.Handle("GET /sw-var-case2", h3)
	}
	mux.Handle("GET /sw-var-after", h3)

	h4 := http.HandlerFunc(first)
	switch x {
	case 1: h4 := http.HandlerFunc(second); mux.Handle("GET /sw-sameline", h4); _ = h4
	case 2:
		mux.Handle("GET /sw-sameline-case2", h4)
	}
	mux.Handle("GET /sw-sameline-after", h4)
}
"#,
    )]);
    for path in ["/sw-case1", "/sel-case1", "/sw-sameline"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: clause-local binding not resolved: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/sw-case2",
        "/sw-after",
        "/sel-default",
        "/sel-after",
        "/sw-var-case2",
        "/sw-var-after",
        "/sw-sameline-case2",
        "/sw-sameline-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: clause-body binding leaked out of its clause: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn range_loop_bodies_are_scanned_for_slice_map_and_struct_ranges() {
    // NEW-3: a `for ... range` header without a `;` must not consume the loop
    // body when computing the initializer, so body bindings are recorded.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()
	h := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		h := http.HandlerFunc(second)
		mux.Handle("GET /inner", h)
	}
	mux.Handle("GET /after", h)

	h2 := http.HandlerFunc(first)
	for _, v := range []int{1} {
		_ = v
		h2 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-slice", h2)
	}
	mux.Handle("GET /after-range-slice", h2)

	h3 := http.HandlerFunc(first)
	for k, v := range map[string]int{"a": 1} {
		_, _ = k, v
		h3 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-map", h3)
	}
	mux.Handle("GET /after-range-map", h3)

	h4 := http.HandlerFunc(first)
	for _, v := range []struct{ A int }{{A: 1}} {
		_ = v
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-struct", h4)
	}
	mux.Handle("GET /after-range-struct", h4)

	h5 := http.HandlerFunc(first)
	for _, h5 := range []http.Handler{http.HandlerFunc(second)} {
		mux.Handle("GET /range-header-var", h5)
	}
	mux.Handle("GET /range-header-var-after", h5)
}
"#,
    )]);
    for path in [
        "/inner",
        "/inner-range-slice",
        "/inner-range-map",
        "/inner-range-struct",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: binding inside range/for body was not scanned: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/after",
        "/after-range-slice",
        "/after-range-map",
        "/after-range-struct",
        "/range-header-var-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: outer binding not restored after loop: {:?}",
            route.handler_citation
        );
    }
    let range_var = find_route(&discovery, Method::Get, "/range-header-var");
    assert_eq!(
        range_var.handler_citation, range_var.operation_citation,
        "range variable over a composite is not a static handler: {:?}",
        range_var.handler_citation
    );
    assert!(range_var.schema_seed_unknown);
}

#[test]
fn labeled_switch_and_labeled_if_body_routes_resolve_their_header_bindings() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	i := 0
Loop: if h := http.HandlerFunc(second); h != nil && i < 1 {
		i++
		mux.Handle("GET /labif-inner", h)
	}
	mux.Handle("GET /labif-after", h)

	h2 := http.HandlerFunc(first)
SwitchLabel: switch h2 := http.HandlerFunc(second); {
	case h2 != nil:
		mux.Handle("GET /labswitch-inner", h2)
	}
	mux.Handle("GET /labswitch-after", h2)
}
"#,
    )]);
    let inner_if = find_route(&discovery, Method::Get, "/labif-inner");
    assert!(
        inner_if.handler_citation.snippet.contains("func second("),
        "labeled if body lost its header binding: {:?}",
        inner_if.handler_citation
    );
    let inner_switch = find_route(&discovery, Method::Get, "/labswitch-inner");
    assert!(
        inner_switch
            .handler_citation
            .snippet
            .contains("func second("),
        "labeled switch body lost its header binding: {:?}",
        inner_switch.handler_citation
    );
    for path in ["/labif-after", "/labswitch-after"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: labeled header binding leaked past its statement: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn multiline_lhs_assignment_records_every_name() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type S struct{ handler http.Handler }

func a(w http.ResponseWriter, r *http.Request) {}
func b(w http.ResponseWriter, r *http.Request) {}

func getA() http.Handler { return http.HandlerFunc(a) }
func getB() http.Handler { return http.HandlerFunc(b) }
func pair() (http.Handler, http.Handler) {
	return http.HandlerFunc(a), http.HandlerFunc(b)
}

func routes() {
	mux := http.NewServeMux()
	s := &S{}
	h := http.HandlerFunc(b)
	h,
		s.handler = getA(), getB()
	mux.Handle("GET /multiline-assign", h)

	h2 := http.HandlerFunc(b)
	h2,
		s.handler = getA(), getB()
	mux.Handle("GET /multiline-decl-assign", h2)

	var h3 http.Handler = http.HandlerFunc(b)
	h3,
		h4 := pair()
	mux.Handle("GET /multiline-multi-decl-1", h3)
	mux.Handle("GET /multiline-multi-decl-2", h4)

	h6,
		h7 := pair()
	mux.Handle("GET /multiline-decl-1", h6)
	mux.Handle("GET /multiline-decl-2", h7)
}
"#,
    )]);
    for path in ["/multiline-assign", "/multiline-decl-assign"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func a("),
            "{path}: multiline LHS assignment lost its first name: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func b("),
            "{path}: stale pre-assignment handler cited: {:?}",
            route.handler_citation
        );
    }
    for (path, expected) in [
        ("/multiline-multi-decl-1", "func a("),
        ("/multiline-multi-decl-2", "func b("),
        ("/multiline-decl-1", "func a("),
        ("/multiline-decl-2", "func b("),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains(expected),
            "{path}: multiline LHS `:=` lost its name binding: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn wrapper_closure_composite_literal_field_key_is_not_delegation() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type Key struct{ next int }

func a(w http.ResponseWriter, r *http.Request) {}

func wrapFieldKey(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = Key{next: 1}
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /fieldkey", wrapFieldKey(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/fieldkey");
    assert_eq!(
        route.handler_citation, route.operation_citation,
        "composite-literal field key must not count as delegation: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func a("),
        "field-key false delegation cited handler a: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn shared_wrapper_closure_resolves_each_route_independently() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

type PayloadB struct {
	B string `json:"b"`
}

type PayloadC struct {
	C string `json:"c"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func closureBoth(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in PayloadC
		_ = json.NewDecoder(r.Body).Decode(&in)
		next.ServeHTTP(w, r)
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /a", closureBoth(http.HandlerFunc(a)))
	mux.Handle("GET /b", closureBoth(http.HandlerFunc(b)))
}
"#,
    )]);
    let route_a = find_route(&discovery, Method::Get, "/a");
    assert!(
        route_a.handler_citation.snippet.contains("func a("),
        "shared wrapper closure lost handler a: {:?}",
        route_a.handler_citation
    );
    assert_eq!(route_a.schema_seeds, ["PayloadA", "PayloadC"]);
    assert!(!route_a.schema_seed_unknown);
    let route_b = find_route(&discovery, Method::Get, "/b");
    assert!(
        route_b.handler_citation.snippet.contains("func b("),
        "shared wrapper closure lost handler b: {:?}",
        route_b.handler_citation
    );
    assert_eq!(route_b.schema_seeds, ["PayloadB", "PayloadC"]);
    assert!(!route_b.schema_seed_unknown);
}

#[test]
fn grouped_type_declarations_and_cross_file_aliased_imports_resolve() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "main.go",
            r#"package main

import (
	"net/http"

	nh "example.com/app/fake/http"
)

type (
	GroupedRW  = http.ResponseWriter
	GroupedReq = *http.Request
	GroupedDef http.ResponseWriter
	ParenRW    = (http.ResponseWriter)
	ParenReq   = (*http.Request)
)

func groupedAlias(w GroupedRW, r GroupedReq) {}

func groupedDef(w GroupedDef, r *http.Request) {}

func crossFile(w CrossRW, r CrossReq) {}

func aliasedImport(w http.ResponseWriter, r *http.Request) {}

func parenAlias(w ParenRW, r ParenReq) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /grouped-alias", http.HandlerFunc(groupedAlias))
	mux.Handle("GET /grouped-def", http.HandlerFunc(groupedDef))
	mux.Handle("GET /cross-file", http.HandlerFunc(crossFile))
	mux.Handle("GET /aliased-import", http.HandlerFunc(aliasedImport))
	mux.Handle("GET /paren-alias", http.HandlerFunc(parenAlias))
}
"#,
        ),
        (
            "types.go",
            r#"package main

import nh "net/http"

type CrossRW = nh.ResponseWriter
type CrossReq = *nh.Request
"#,
        ),
    ]);
    for path in [
        "/grouped-alias",
        "/cross-file",
        "/aliased-import",
        "/paren-alias",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func "),
            "{path}: valid aliased handler signature failed closed: {:?}",
            route.handler_citation
        );
        assert_ne!(
            route.handler_citation, route.operation_citation,
            "{path}: valid aliased handler signature fell back to operation: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let defined = find_route(&discovery, Method::Get, "/grouped-def");
    assert_eq!(
        defined.handler_citation, defined.operation_citation,
        "defined type in grouped declaration must not be treated as alias: {:?}",
        defined.handler_citation
    );
    assert!(defined.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// Remediation round 5: Unicode byte safety, nested plain-write scope, and
// multiline-LHS control headers.
// ---------------------------------------------------------------------------

#[test]
fn unicode_identifiers_before_declarations_do_not_panic() {
    // NEW-1: scanning a case-clause body for declarations must not slice the
    // masked source at a non-char boundary when earlier identifiers are
    // non-ASCII (in the function body, a case expression, or a clause body).
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}
func ünicode(w http.ResponseWriter, r *http.Request) {}

func routes(x int) {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	π := 1
	_ = π
	h2 := http.HandlerFunc(second)
	mux.Handle("GET /unicode-plain", h2)

	switch x {
	case π:
		café := 1
		_ = café
		h3 := http.HandlerFunc(second)
		mux.Handle("GET /unicode-case", h3)
	case 2:
		mux.Handle("GET /unicode-case2", h)
	}

	select {
	case <-make(chan struct{}):
		δ := 1
		_ = δ
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /unicode-select", h4)
	default:
		mux.Handle("GET /unicode-default", h)
	}

	mux.Handle("GET /unicode-handler", http.HandlerFunc(ünicode))
}
"#,
    )]);
    for path in ["/unicode-plain", "/unicode-case", "/unicode-select"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: unicode identifier broke declaration scope scanning: {:?}",
            route.handler_citation
        );
    }
    for path in ["/unicode-case2", "/unicode-default"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: clause-local declaration leaked: {:?}",
            route.handler_citation
        );
    }
    let unicode_handler = find_route(&discovery, Method::Get, "/unicode-handler");
    assert_eq!(
        unicode_handler.handler_citation, unicode_handler.operation_citation,
        "non-ASCII handler name must fail closed: {:?}",
        unicode_handler.handler_citation
    );
    assert!(unicode_handler.schema_seed_unknown);
}

#[test]
fn plain_writes_in_nested_blocks_update_outer_binding() {
    // NEW-2: an unconditional plain write updates the outer binding even when
    // nested in a loop body, plain block, or case clause; the written value is
    // visible to later uses after the enclosing block closes.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	// Control-header write nested inside a loop body.
	h := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		if h = http.HandlerFunc(second); h != nil {
			mux.Handle("GET /nested-if-inner", h)
		}
	}
	mux.Handle("GET /nested-if-after", h)

	// Control-header write nested inside a plain block.
	h2 := http.HandlerFunc(first)
	{
		if h2 = http.HandlerFunc(second); true {
			_ = h2
		}
	}
	mux.Handle("GET /nested-header-block-after", h2)

	// Plain block write.
	h3 := http.HandlerFunc(first)
	{
		h3 = http.HandlerFunc(second)
	}
	mux.Handle("GET /block-after", h3)

	// Plain write directly in a loop body.
	h4 := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		h4 = http.HandlerFunc(second)
	}
	mux.Handle("GET /for-body-after", h4)

	// Plain write in a switch case body.
	h5 := http.HandlerFunc(first)
	switch 1 {
	case 1:
		h5 = http.HandlerFunc(second)
	}
	mux.Handle("GET /case-assign-after", h5)

	// A write inside an if/else branch is conditional and stays branch-local:
	// uses after the branch keep the earlier binding.
	h6 := http.HandlerFunc(first)
	if cond := true; cond {
		h6 = http.HandlerFunc(second)
	}
	mux.Handle("GET /if-body-conditional", h6)
}
"#,
    )]);
    for path in [
        "/nested-if-inner",
        "/nested-if-after",
        "/nested-header-block-after",
        "/block-after",
        "/for-body-after",
        "/case-assign-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: nested plain write did not update outer binding: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: stale pre-write handler cited: {:?}",
            route.handler_citation
        );
    }
    let conditional = find_route(&discovery, Method::Get, "/if-body-conditional");
    assert!(
        conditional.handler_citation.snippet.contains("func first("),
        "conditional branch write must stay branch-local: {:?}",
        conditional.handler_citation
    );
    assert!(
        !conditional
            .handler_citation
            .snippet
            .contains("func second("),
        "conditional branch write escaped its branch: {:?}",
        conditional.handler_citation
    );
}

#[test]
fn func_literal_writes_only_propagate_for_synchronous_iife() {
    // Round-6 M1: a write inside a func literal must not leak to the outer
    // binding unless the literal is invoked synchronously at its site. Defer,
    // goroutine and callback literals may run later, never, or concurrently;
    // only a plain IIFE runs before the next statement.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type FirstInput struct {
	Name string `json:"name"`
}

type SecondInput struct {
	ID int `json:"id"`
}

func first(w http.ResponseWriter, r *http.Request) {
	var in FirstInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func second(w http.ResponseWriter, r *http.Request) {
	var in SecondInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func register(f func()) {}

func routes() {
	mux := http.NewServeMux()

	d := http.HandlerFunc(first)
	defer func() { d = http.HandlerFunc(second) }()
	mux.Handle("GET /deferred", d)

	e := http.HandlerFunc(first)
	go func() { e = http.HandlerFunc(second) }()
	mux.Handle("GET /goroutine", e)

	h := http.HandlerFunc(first)
	register(func() { h = http.HandlerFunc(second) })
	mux.Handle("GET /callback", h)

	i := http.HandlerFunc(first)
	func() { i = http.HandlerFunc(second) }()
	mux.Handle("GET /iife", i)

	j := http.HandlerFunc(first)
	(func() { j = http.HandlerFunc(second) })()
	mux.Handle("GET /paren-iife", j)
}
"#,
    )]);
    for path in ["/deferred", "/goroutine", "/callback"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: func-literal write leaked out of a non-synchronous literal: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: cited a handler the literal may never assign: {:?}",
            route.handler_citation
        );
        assert_eq!(route.schema_seeds, ["FirstInput"], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let iife = find_route(&discovery, Method::Get, "/iife");
    assert!(
        iife.handler_citation.snippet.contains("func second("),
        "synchronous IIFE write must still update the outer binding: {:?}",
        iife.handler_citation
    );
    assert_eq!(iife.schema_seeds, ["SecondInput"]);
    assert!(!iife.schema_seed_unknown);

    // A parenthesized IIFE is conservatively treated as non-synchronous
    // (documented leftover); this pins the behavior so it cannot flip
    // silently.
    let paren = find_route(&discovery, Method::Get, "/paren-iife");
    assert!(
        paren.handler_citation.snippet.contains("func first("),
        "parenthesized IIFE is documented as non-synchronous: {:?}",
        paren.handler_citation
    );
    assert_eq!(paren.schema_seeds, ["FirstInput"]);
    assert!(!paren.schema_seed_unknown);
}

#[test]
fn multiline_lhs_control_headers_scope_and_scan_range_bodies() {
    // NEW-3: a gofmt-preserved multiline LHS list in an if/for/switch header
    // must still find its control keyword, scope the declaration to the
    // statement, and cap a range initializer at the loop body.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if x,
		h := 1, http.HandlerFunc(second); x > 0 {
		mux.Handle("GET /ml-if-in", h)
	}
	mux.Handle("GET /ml-if-after", h)

	h2 := http.HandlerFunc(first)
	for x,
		h2 := 1, http.HandlerFunc(second); x < 1; x++ {
		mux.Handle("GET /ml-for-in", h2)
	}
	mux.Handle("GET /ml-for-after", h2)

	h3 := http.HandlerFunc(first)
	switch x,
		h3 := 1, http.HandlerFunc(second); x {
	case 1:
		mux.Handle("GET /ml-switch-in", h3)
	}
	mux.Handle("GET /ml-switch-after", h3)

	h4 := http.HandlerFunc(first)
	for x,
		y := range []int{1} {
		_ = x
		_ = y
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /ml-range-inner", h4)
	}
	mux.Handle("GET /ml-range-after", h4)
}
"#,
    )]);
    for path in [
        "/ml-if-in",
        "/ml-for-in",
        "/ml-switch-in",
        "/ml-range-inner",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: multiline-LHS header binding not resolved: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/ml-if-after",
        "/ml-for-after",
        "/ml-switch-after",
        "/ml-range-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: multiline-LHS header binding leaked past its scope: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}
