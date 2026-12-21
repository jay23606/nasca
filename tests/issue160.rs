//! Regression tests for issue #160 (python-ha adapter), found by full-source
//! ingest of home-assistant/core @ 09fa2d5:
//!
//! 1. `CalendarEvent` was parked as unreachable because handler annotations
//!    were framework types (`web.Request`/`web.Response`) and payload types
//!    returned through list/Optional wrappers or typed helper calls were not
//!    followed.
//! 2. `probatio.Schema` helpers were not discovered (only `vol.Schema` was).
//! 3. `/api/states/{entity_id}` emitted GET only; POST/DELETE were excluded by
//!    the span cap even though the source registers all three methods.
//! 4. Constant-URL views (`url = URL_API*`) collapsed into a single
//!    `dynamic_url` exclusion instead of resolving to concrete paths.

use std::fs;
use std::path::{Path, PathBuf};

use nasca::adapters::{AdapterDiscovery, FrameworkAdapter, GlobPattern, PythonHaAdapter};
use nasca::app::App;
use nasca::core::discovery::Method;
use nasca::core::evidence::ElementKind;
use nasca::core::fragment::{Citation, SchemaType, SourceKind};
use nasca::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, CitationReader, ElementRequest,
    operation_anchor_matches_template,
};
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

fn discover(repo: &Path) -> AdapterDiscovery {
    PythonHaAdapter
        .discover(repo, &[])
        .expect("discover python-ha fixture")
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

fn assert_operation_citations_pass_gate(repo: &Path, discovery: &AdapterDiscovery) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    for route in &discovery.routes {
        let request = ElementRequest::new(
            route.task_id(),
            nasca::core::evidence::ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            route.operation_citation.clone(),
            AnchorTarget::operation(route.method.as_str(), &route.path),
        );
        let result = reader.verify_element_citation(&request, &rules);
        assert!(
            result.is_kept(),
            "operation citation must pass gate for {} {}: {result:?}",
            route.method.as_str(),
            route.path
        );
        let predicate = |text: &str, language: AnchorLanguage| {
            operation_anchor_matches_template(text, route.method.as_str(), &route.path, language)
        };
        let portable = reader.verify_operation_citation_without_snippet(
            &route.operation_citation,
            route.method.as_str(),
            &route.path,
            Some(&predicate),
        );
        assert!(
            portable.passed(),
            "portable operation verification must pass for {} {}: {portable:?}",
            route.method.as_str(),
            route.path
        );
    }
}

// ---------------------------------------------------------------------------
// 1. Payload schema reachability
// ---------------------------------------------------------------------------

const CALENDAR_SOURCE: &str = r#"from typing import TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class CalendarEvent(TypedDict):
    summary: str


class Unused(TypedDict):
    value: str


class CalendarEntity:
    async def async_get_events(self, hass, start, end) -> list[CalendarEvent]:
        return []


class CalendarEventView(HomeAssistantView):
    url = "/api/calendars/{entity_id}"

    async def get(self, request: web.Request, entity_id: str) -> web.Response:
        events = await entity.async_get_events(None, None, None)
        return self.json(events)
"#;

#[test]
fn calendar_event_payload_is_reachable_through_returned_payload_types() {
    let (_dir, repo) =
        write_repo(&[("homeassistant/components/calendar/view.py", CALENDAR_SOURCE)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/api/calendars/{entity_id}");
    assert_eq!(route.schema_seeds, ["CalendarEvent".to_owned()]);
    assert!(!route.schema_seed_unknown);
    assert_operation_citations_pass_gate(&repo, &discovery);

    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    let store = app.store().expect("store");
    assert_eq!(
        store
            .get_task("schema:CalendarEvent")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );
}

// ---------------------------------------------------------------------------
// 2. probatio.Schema helpers
// ---------------------------------------------------------------------------

const PROBATIO_SOURCE: &str = r#"from dataclasses import dataclass
import probatio


@dataclass
class Entry:
    value: str


BASE_SCHEMA = probatio.Schema({
    probatio.Required("entity_id"): str,
    probatio.Optional("count"): probatio.Coerce(int),
    probatio.Optional("items"): [str],
})

WRAPPED_SCHEMA = probatio.Schema(
    probatio.All(
        {
            probatio.Required("start"): str,
            probatio.Optional("end"): str,
        },
        lambda value: value,
    ),
    extra=probatio.ALLOW_EXTRA,
)


def make_schema():
    return probatio.Schema({
        probatio.Required("value"): probatio.Coerce(float),
    })
"#;

#[test]
fn probatio_schema_helpers_are_discovered() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/demo/schema.py", PROBATIO_SOURCE)]);
    let discovery = discover(&repo);
    let mut names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["BASE_SCHEMA", "Entry", "WRAPPED_SCHEMA", "make_schema"]
    );

    let base = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "BASE_SCHEMA")
        .expect("BASE_SCHEMA");
    let entity_id = &base.property_metadata["entity_id"];
    assert_eq!(entity_id.schema_type, SchemaType::String);
    assert!(entity_id.required);
    let count = &base.property_metadata["count"];
    assert_eq!(count.schema_type, SchemaType::Integer);
    assert!(!count.required);
    let items = &base.property_metadata["items"];
    assert_eq!(items.schema_type, SchemaType::Array);
    assert_eq!(items.item_type, Some(SchemaType::String));

    let wrapped = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "WRAPPED_SCHEMA")
        .expect("WRAPPED_SCHEMA");
    assert!(wrapped.property_metadata["start"].required);
    assert!(!wrapped.property_metadata["end"].required);

    let helper = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "make_schema")
        .expect("make_schema");
    assert_eq!(
        helper.property_metadata["value"].schema_type,
        SchemaType::Number
    );

    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 4);
}

// ---------------------------------------------------------------------------
// 3. Every registered method on a long multi-method view
// ---------------------------------------------------------------------------

fn states_view_source() -> String {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass StatesView(HomeAssistantView):\n    url = \"/api/states/{entity_id}\"\n\n    def get(self, request, entity_id):\n        return None\n\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler line {n}\n"));
    }
    source.push_str("    async def post(self, request, entity_id):\n        return None\n\n");
    for n in 0..20 {
        source.push_str(&format!("    # filler line {n}\n"));
    }
    source.push_str("    def delete(self, request, entity_id):\n        return None\n");
    source
}

#[test]
fn states_view_emits_get_post_and_delete() {
    let source = states_view_source();
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/states.py", &source)]);
    let discovery = discover(&repo);
    let methods: Vec<Method> = discovery
        .routes
        .iter()
        .filter(|route| route.path == "/api/states/{entity_id}")
        .map(|route| route.method)
        .collect();
    assert_eq!(methods, [Method::Get, Method::Post, Method::Delete]);
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/api/states/{entity_id}"),
        "all registered methods must emit, got exclusions {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);

    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 3);
    assert_eq!(
        summary
            .exclusions_by_reason
            .get("operation_citation_exceeds_span_cap"),
        None
    );
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>()
    );
}

// ---------------------------------------------------------------------------
// 4. Constant URL views resolve to concrete paths
// ---------------------------------------------------------------------------

const CONSTANT_URL_SOURCE: &str = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.const import (
    URL_API,
    URL_API_COMPONENTS,
    URL_API_STATES,
    URL_API_TEMPLATE,
)


class StatusView(HomeAssistantView):
    url = URL_API

    def get(self, request):
        return None


class StatesView(HomeAssistantView):
    url = URL_API_STATES

    def get(self, request):
        return None


class ComponentsView(HomeAssistantView):
    url = URL_API_COMPONENTS

    def get(self, request):
        return None


class TemplateView(HomeAssistantView):
    url = URL_API_TEMPLATE

    async def post(self, request):
        return None
"#;

#[test]
fn constant_url_views_resolve_to_concrete_paths() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/view.py", CONSTANT_URL_SOURCE)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/");
    find_route(&discovery, Method::Get, "/api/states");
    find_route(&discovery, Method::Get, "/api/components");
    find_route(&discovery, Method::Post, "/api/template");
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.reason != "dynamic_url"),
        "constant URLs must not collapse into dynamic_url: {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);

    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 4);
    assert_eq!(summary.exclusions_by_reason.get("dynamic_url"), None);
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>()
    );
}

#[test]
fn dynamic_url_views_are_reported_per_view_not_collapsed() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class FirstView(HomeAssistantView):
    url = f"/api/{first}"

    async def get(self, request):
        return None


class SecondView(HomeAssistantView):
    url = f"/api/{second}"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/dynamic.py", source)]);
    let discovery = discover(&repo);
    let dynamic: Vec<&nasca::adapters::AdapterExclusion> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "dynamic_url")
        .collect();
    assert_eq!(
        dynamic.len(),
        2,
        "each dynamic-url view must keep its own row: {dynamic:?}"
    );
    let mut paths: Vec<&str> = dynamic
        .iter()
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    paths.sort_unstable();
    paths.dedup();
    assert_eq!(paths.len(), 2);

    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.exclusions_by_reason.get("dynamic_url"), Some(&2));
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>()
    );
}

// ---------------------------------------------------------------------------
// Remediation round: shared constant resolver, gate parity, class scoping
// ---------------------------------------------------------------------------

fn operation_gate_status(
    repo: &Path,
    file: &str,
    start_line: u32,
    end_line: u32,
    method: &str,
    path: &str,
) -> (bool, bool) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    let lines: Vec<String> = fs::read_to_string(repo.join(file))
        .expect("read cited file")
        .lines()
        .map(str::to_owned)
        .collect();
    let snippet = lines[(start_line - 1) as usize..end_line as usize].join("\n");
    let citation = Citation {
        file: file.to_owned(),
        start_line,
        end_line,
        snippet,
    };
    let request = ElementRequest::new(
        format!("{method} {path}"),
        ElementKind::Operation,
        "/paths",
        SourceKind::LlmDraft,
        citation.clone(),
        AnchorTarget::operation(method, path),
    );
    let workspace = reader.verify_element_citation(&request, &rules);
    let predicate = |text: &str, language: AnchorLanguage| {
        operation_anchor_matches_template(text, method, path, language)
    };
    let portable =
        reader.verify_operation_citation_without_snippet(&citation, method, path, Some(&predicate));
    (workspace.is_kept(), portable.passed())
}

#[test]
fn cross_file_import_constant_emits_route_and_passes_citation_gate() {
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        (
            "pkg/consts.py",
            "API_BASE = \"/api\"\nAPI_PATH = API_BASE + \"/things\"\n",
        ),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom .consts import API_PATH\n\n\nclass Things(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/things");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn user_const_py_overrides_builtin_table_and_passes_citation_gate() {
    let (_dir, repo) = write_repo(&[
        (
            "homeassistant/const.py",
            "URL_API_STATES = \"/api/custom-states\"\nURL_API_COMPONENTS = \"/api/custom-components\"\nURL_API_STATES_ENTITY = 42\n",
        ),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API_STATES, URL_API_COMPONENTS, URL_API_STATES_ENTITY\n\n\nclass StatesView(HomeAssistantView):\n    url = URL_API_STATES\n\n    async def get(self, request):\n        return None\n\n\nclass ComponentsView(HomeAssistantView):\n    url = URL_API_COMPONENTS\n\n    async def get(self, request):\n        return None\n\n\nclass EntityView(HomeAssistantView):\n    url = URL_API_STATES_ENTITY\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/custom-states");
    find_route(&discovery, Method::Get, "/api/custom-components");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/states" && route.path != "/api/states/{}"),
        "built-in paths must not be emitted when user const.py defines the names: {:?}",
        discovery.routes
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == "dynamic_url"),
        "non-string user constant must stay dynamic: {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn multiline_parenthesized_constant_emits_route_and_passes_citation_gate() {
    let source = r#"from homeassistant.components.http import HomeAssistantView

API_BASE = (
    "/api/"
    "multi"
)


class Multi(HomeAssistantView):
    url = API_BASE

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/multi.py", source)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/multi");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn redefined_module_constant_resolves_to_last_value_and_passes_citation_gate() {
    let source = r#"from homeassistant.components.http import HomeAssistantView

URL_PATH = "/api/old"
URL_PATH = "/api/new"


class Redefined(HomeAssistantView):
    url = URL_PATH

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/redef.py", source)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/new");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/old"),
        "last Python assignment must win: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn handler_only_citation_for_single_method_literal_url_is_rejected() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass Solo(HomeAssistantView):\n    url = \"/api/solo\"\n\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler line {n}\n"));
    }
    source.push_str("    async def get(self, request):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/solo.py", &source)]);
    let def_line = source
        .lines()
        .position(|line| line.contains("async def get"))
        .expect("handler line") as u32
        + 1;
    let (workspace, portable) = operation_gate_status(
        &repo,
        "components/solo.py",
        def_line,
        def_line,
        "GET",
        "/api/solo",
    );
    assert!(
        !workspace,
        "single-method literal URL must not use handler-only fallback"
    );
    assert!(
        !portable,
        "portable verification must reject handler-only citation"
    );
}

#[test]
fn nested_class_url_does_not_anchor_outer_class_operation() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class Outer(HomeAssistantView):

    class Inner:
        url = "/api/nested"

        def get(self, request):
            return None

    def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/nested.py", source)]);
    let lines: Vec<&str> = source.lines().collect();
    let inner_def = lines
        .iter()
        .position(|line| *line == "        def get(self, request):")
        .expect("inner handler") as u32
        + 1;
    let outer_def = lines
        .iter()
        .position(|line| *line == "    def get(self, request):")
        .expect("outer handler") as u32
        + 1;
    for (start, end) in [
        (inner_def, inner_def),
        (outer_def, outer_def),
        (4, lines.len() as u32),
    ] {
        let (workspace, portable) = operation_gate_status(
            &repo,
            "components/nested.py",
            start,
            end,
            "GET",
            "/api/nested",
        );
        assert!(
            !workspace,
            "nested-class url must not anchor GET /api/nested (lines {start}-{end})"
        );
        assert!(
            !portable,
            "portable verification must reject nested-class url (lines {start}-{end})"
        );
    }
}

#[test]
fn local_url_variable_does_not_fabricate_class_route_path() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class Tricky(HomeAssistantView):

    async def get(self, request):
        url = "/api/fake"
        return None

    url = "/api/real"
"#;
    let (_dir, repo) = write_repo(&[("components/tricky.py", source)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/real");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/fake")
            && discovery
                .exclusions
                .iter()
                .all(|exclusion| exclusion.path != "/api/fake"),
        "local url variable must not fabricate a route/exclusion path: {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    let (workspace, portable) =
        operation_gate_status(&repo, "components/tricky.py", 4, 8, "GET", "/api/fake");
    assert!(
        !workspace,
        "local url variable must not anchor GET /api/fake"
    );
    assert!(
        !portable,
        "portable verification must reject local url variable"
    );
}

#[test]
fn user_typeddict_named_request_and_response_seed_their_schemas() {
    let source = r#"from typing import TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class Response(TypedDict):
    ok: bool


class Request(TypedDict):
    q: str


class WebSocket(TypedDict):
    msg: str


class RespView(HomeAssistantView):
    url = "/api/resp"

    async def get(self, request: web.Request) -> Response:
        return {"ok": True}


class ReqView(HomeAssistantView):
    url = "/api/req"

    async def get(self, request: Request) -> Request:
        return {"q": "x"}


class WsView(HomeAssistantView):
    url = "/api/ws"

    async def get(self, request: web.Request) -> WebSocket:
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/shadow.py", source)]);
    let discovery = discover(&repo);
    let resp = find_route(&discovery, Method::Get, "/api/resp");
    assert_eq!(resp.schema_seeds, ["Response".to_owned()]);
    assert!(!resp.schema_seed_unknown);
    let req = find_route(&discovery, Method::Get, "/api/req");
    assert_eq!(req.schema_seeds, ["Request".to_owned()]);
    assert!(!req.schema_seed_unknown);
    let ws = find_route(&discovery, Method::Get, "/api/ws");
    assert_eq!(ws.schema_seeds, ["WebSocket".to_owned()]);
    let mut names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Request", "Response", "WebSocket"]);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn non_string_user_const_does_not_fold_to_builtin_path() {
    let (_dir, repo) = write_repo(&[
        ("homeassistant/const.py", "URL_API = 42\n"),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API\n\n\nclass ApiView(HomeAssistantView):\n    url = URL_API\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    assert!(
        discovery.routes.is_empty(),
        "non-string user constant must not fold to built-in /api/: {:?}",
        discovery.routes
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == "dynamic_url"),
        "non-string user constant must fail closed as dynamic_url: {:?}",
        discovery.exclusions
    );
}

// ---------------------------------------------------------------------------
// Remediation round 2: strict class anchor, source-ordered resolution,
// repo-aware adapter resolver, framework alias filtering
// ---------------------------------------------------------------------------

fn discover_scoped_components(repo: &Path) -> AdapterDiscovery {
    PythonHaAdapter
        .discover(repo, &[GlobPattern::new("homeassistant/components/**")])
        .expect("discover scoped python-ha fixture")
}

fn assert_gate_rejects(repo: &Path, file: &str, start: u32, end: u32, path: &str, why: &str) {
    let (workspace, portable) = operation_gate_status(repo, file, start, end, "GET", path);
    assert!(!workspace, "workspace gate must reject GET {path} ({why})");
    assert!(!portable, "portable gate must reject GET {path} ({why})");
}

fn assert_gate_accepts(repo: &Path, file: &str, start: u32, end: u32, path: &str, why: &str) {
    let (workspace, portable) = operation_gate_status(repo, file, start, end, "GET", path);
    assert!(workspace, "workspace gate must accept GET {path} ({why})");
    assert!(portable, "portable gate must accept GET {path} ({why})");
}

#[test]
fn class_block_anchor_rejects_literal_fragments_of_dynamic_url_expressions() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "url = \"/api/real\" + \"/fake\"",
            "concat literal",
            &["/api/real"],
        ),
        (
            "url = \"/api/real\" + suffix",
            "concat dynamic",
            &["/api/real"],
        ),
        (
            "url = \"/api/real\" if cond else \"/api/other\"",
            "ternary",
            &["/api/real", "/api/other"],
        ),
        (
            "url = \"/api/main\"\n    extra_urls = [\"/api/\" + \"/b\"]",
            "extra_urls concat",
            &["/api/", "/api/b"],
        ),
        (
            "url = \"/api/main\"\n    extra_urls = [f\"/api/{x}\"]",
            "extra_urls fstring",
            &["/api/{x}"],
        ),
    ];
    for (decl, label, rejected) in cases {
        let source = format!(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    {decl}\n\n    async def get(self, request):\n        return None\n"
        );
        let (_dir, repo) = write_repo(&[("components/v.py", &source)]);
        let end = source.lines().count() as u32;
        for path in *rejected {
            assert_gate_rejects(&repo, "components/v.py", 4, end, path, label);
        }
    }

    // The fully folded literal concatenation itself still anchors.
    let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/real\" + \"/fake\"\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let end = source.lines().count() as u32;
    assert_gate_accepts(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/real/fake",
        "folded concat",
    );

    // The non-class fallback block applies the same static-only rule: a
    // literal fragment of a dynamic expression never anchors without a class
    // header either.
    let fallback_concat = "    url = \"/api/real\" + suffix\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", fallback_concat)]);
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        4,
        "/api/real",
        "fallback concat prefix",
    );
    let fallback_extra = "    url = \"/api/main\"\n    extra_urls = [\"/api/\" + \"/b\"]\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", fallback_extra)]);
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        5,
        "/api/b",
        "fallback extra_urls concat fragment",
    );
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        5,
        "/api/",
        "fallback extra_urls concat prefix",
    );
}

#[test]
fn adjacent_string_url_is_static_and_anchors_in_both_gates() {
    let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/\" \"multi\"\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/multi");
    assert!(
        discovery.routes.iter().all(|route| route.path != "/api/"),
        "adjacent string literals must fold to the full URL: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    let end = source.lines().count() as u32;
    assert_gate_accepts(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/multi",
        "adjacent literal",
    );
    assert_gate_rejects(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/",
        "adjacent literal prefix",
    );
}

#[test]
fn top_level_import_after_assignment_wins_and_gate_agrees() {
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/from-import\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nAPI_PATH = \"/api/local\"\nfrom .consts import API_PATH\n\n\nclass V(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/from-import");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/local"),
        "import after assignment must win: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    assert_gate_accepts(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/from-import",
        "import after assignment",
    );
    assert_gate_rejects(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/local",
        "stale assignment before import",
    );

    // Import before assignment still resolves to the later assignment.
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/from-import\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom .consts import API_PATH\nAPI_PATH = \"/api/local\"\n\n\nclass V(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/local");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/from-import"),
        "assignment after import must win: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    assert_gate_accepts(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/local",
        "assignment after import",
    );
    assert_gate_rejects(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/from-import",
        "overridden import",
    );
}

#[test]
fn scoped_include_resolves_repo_local_const_py_for_adapter_and_gate() {
    let (_dir, repo) = write_repo(&[
        (
            "homeassistant/const.py",
            "URL_API_STATES = \"/api/custom-states\"\n",
        ),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API_STATES\n\n\nclass StatesView(HomeAssistantView):\n    url = URL_API_STATES\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    find_route(&discovery, Method::Get, "/api/custom-states");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/states"),
        "repo-local const.py must override the built-in table out of include scope: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);

    // Non-foldable repo-local constant: adapter excludes dynamic_url and the
    // gate does not fall back to the built-in value.
    let (_dir, repo) = write_repo(&[
        ("homeassistant/const.py", "URL_API = 42\n"),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API\n\n\nclass ApiView(HomeAssistantView):\n    url = URL_API\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    assert!(
        discovery.routes.is_empty(),
        "non-string repo-local constant must not fold: {:?}",
        discovery.routes
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == "dynamic_url"),
        "non-string repo-local constant must fail closed: {:?}",
        discovery.exclusions
    );
    assert_gate_rejects(
        &repo,
        "homeassistant/components/api/views.py",
        5,
        9,
        "/api/",
        "non-string repo-local constant",
    );
}

#[test]
fn scoped_include_resolves_module_import_alias_of_repo_const_py() {
    let (_dir, repo) = write_repo(&[
        (
            "homeassistant/const.py",
            "URL_API_STATES = \"/api/custom-states\"\n",
        ),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nimport homeassistant.const as hc\n\n\nclass StatesView(HomeAssistantView):\n    url = hc.URL_API_STATES\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    find_route(&discovery, Method::Get, "/api/custom-states");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn unaliased_dotted_module_import_resolves_constant() {
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/things\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nimport pkg.consts\n\n\nclass V(HomeAssistantView):\n    url = pkg.consts.API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/things");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn framework_import_aliases_and_mixed_annotations_filter_per_reference() {
    let source = r#"from typing import TypedDict
import aiohttp.web as web
from aiohttp.web import Request as Req
from aiohttp.web import Response as WebResp
from homeassistant.components.http import HomeAssistantView


class Payload(TypedDict):
    x: str


class Request(TypedDict):
    q: str


class Aliased(HomeAssistantView):
    url = "/api/aliased"

    async def get(self, request: Req) -> WebResp:
        return None


class PayloadView(HomeAssistantView):
    url = "/api/payload"

    async def get(self, request: Req) -> list[Payload]:
        return None


class Mixed(HomeAssistantView):
    url = "/api/mixed"

    async def get(self, request: web.Request) -> tuple[Request, web.Request]:
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let discovery = discover(&repo);
    let aliased = find_route(&discovery, Method::Get, "/api/aliased");
    assert!(
        aliased.schema_seeds.is_empty(),
        "aliased framework Request/Response must not seed schemas: {:?}",
        aliased.schema_seeds
    );
    assert!(!aliased.schema_seed_unknown);
    let payload = find_route(&discovery, Method::Get, "/api/payload");
    assert_eq!(payload.schema_seeds, ["Payload".to_owned()]);
    let mixed = find_route(&discovery, Method::Get, "/api/mixed");
    assert_eq!(
        mixed.schema_seeds,
        ["Request".to_owned()],
        "bare user Request must survive a qualified web.Request in the same annotation"
    );
    let mut names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Payload", "Request"]);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn multi_method_extra_urls_far_handler_emits_and_anchors() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/a\"\n    extra_urls = [\"/api/b\"]\n\n    def get(self, request):\n        return None\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler {n}\n"));
    }
    source.push_str("    def post(self, request):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/v.py", &source)]);
    let discovery = discover(&repo);
    for (method, path) in [
        (Method::Get, "/api/a"),
        (Method::Get, "/api/b"),
        (Method::Post, "/api/a"),
        (Method::Post, "/api/b"),
    ] {
        find_route(&discovery, method, path);
    }
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/api/b"),
        "far extra_urls handler must not be excluded: {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn same_named_dynamic_views_in_different_files_keep_distinct_exclusions() {
    let source_a = "from homeassistant.components.http import HomeAssistantView\n\n\nclass Dyn(HomeAssistantView):\n    url = f\"/api/a/{x}\"\n\n    async def get(self, request, x):\n        return None\n";
    let source_b = "from homeassistant.components.http import HomeAssistantView\n\n\nclass Dyn(HomeAssistantView):\n    url = f\"/api/b/{y}\"\n\n    async def get(self, request, y):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/a.py", source_a), ("components/b.py", source_b)]);
    let discovery = discover(&repo);
    let dynamic: Vec<&str> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "dynamic_url")
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        dynamic.len(),
        2,
        "same-named dynamic views in different files must not collapse: {dynamic:?}"
    );
    assert_ne!(dynamic[0], dynamic[1]);
}
