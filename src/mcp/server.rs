//! Stdio MCP server over `rmcp`.
//!
//! See `docs/implementation.md`, section 7.
//!
//! # Transport and framing
//!
//! The server uses `rmcp`'s stdio transport (`rmcp::transport::stdio`), which
//! is newline-delimited JSON-RPC 2.0 (one JSON object per line, no LSP-style
//! `Content-Length` headers). Only protocol frames are written to stdout;
//! diagnostics and startup failures go to stderr through the CLI error path.
//! There is no daemon, listening socket, or auth surface.
//!
//! # Tools
//!
//! All nine tools listed in blueprint §7 / issue #58 are advertised:
//! `nasca_init`, `nasca_discover`, `nasca_next`, `nasca_register_route`,
//! `nasca_submit`, `nasca_assemble`, `nasca_check`, `nasca_probe`, and
//! `nasca_report`. `nasca_check` and `nasca_probe` are explicit placeholders
//! until T5.6/T5.4; they return a structured `not_implemented` tool error
//! rather than crashing or claiming success.
//!
//! Tool calls parse their JSON arguments into typed schemars-derived parameter
//! structs. Malformed arguments become structured `invalid_arguments` tool
//! errors (`isError: true`), while unknown tool names remain protocol-level
//! `invalidParams` errors. The `nasca_spec_repo` prompt is not wired in this
//! task (see later prompt tasks in §7).

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::IntoCallToolResult;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, ServerInitializeError};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::de::DeserializeOwned;

use crate::mcp::tools::{
    AssembleArgs, CheckArgs, DiscoverArgs, InitArgs, NextArgs, ProbeArgs, RegisterRouteArgs,
    ReportArgs, SubmitArgs, TOOL_ASSEMBLE, TOOL_CHECK, TOOL_DISCOVER, TOOL_INIT, TOOL_NEXT,
    TOOL_PROBE, TOOL_REGISTER_ROUTE, TOOL_REPORT, TOOL_SUBMIT, ToolError, run_assemble, run_check,
    run_discover, run_init, run_next, run_probe, run_register_route, run_report, run_submit,
    success_result,
};

/// Errors returned while serving the stdio MCP transport.
#[derive(Debug)]
pub enum ServerError {
    /// The MCP service failed to initialize over stdio.
    Initialize(Box<ServerInitializeError>),
    /// The MCP service task terminated unexpectedly.
    Join(tokio::task::JoinError),
    /// The async runtime backing the stdio server could not start.
    Runtime(std::io::Error),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Initialize(err) => write!(f, "MCP server initialization failed: {err}"),
            Self::Join(err) => write!(f, "MCP server task failed: {err}"),
            Self::Runtime(err) => write!(f, "failed to start MCP runtime: {err}"),
        }
    }
}

impl Error for ServerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Initialize(err) => Some(err.as_ref()),
            Self::Join(err) => Some(err),
            Self::Runtime(err) => Some(err),
        }
    }
}

/// Nasca stdio MCP server bound to one repository root.
#[derive(Debug, Clone)]
pub struct NascaServer {
    repo_root: PathBuf,
    tool_router: ToolRouter<Self>,
}

/// Backwards-compatible alias for the previous placeholder type name.
pub type McpServer = NascaServer;

impl NascaServer {
    /// Create a server configured to operate against `repo_root`.
    ///
    /// The workspace is not opened here; tools open it per call against the
    /// existing `.nasca/state.db`, and `nasca_init` initializes it explicitly.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: repo_root.into(),
            tool_router: Self::tool_router(),
        }
    }

    /// Repository root configured at server startup.
    #[must_use]
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Serve MCP over stdio until the client closes the stream.
    pub async fn serve_stdio(self) -> Result<(), ServerError> {
        let service = self
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|err| ServerError::Initialize(Box::new(err)))?;
        service.waiting().await.map_err(ServerError::Join)?;
        Ok(())
    }
}

#[tool_router(router = tool_router)]
impl NascaServer {
    /// Initialize the Nasca workspace at the configured repository root (or
    /// an optional repo path) and pin repo root + git SHA.
    #[tool(
        name = "nasca_init",
        description = "Initialize or refresh the Nasca workspace (.nasca/state.db) and pin repo root, git SHA, and detected adapters."
    )]
    async fn nasca_init(&self, params: Parameters<InitArgs>) -> Result<CallToolResult, ToolError> {
        let result = run_init(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Run framework adapters and enqueue schema, route, and exclusion tasks.
    #[tool(
        name = "nasca_discover",
        description = "Run built-in framework adapters over the initialized workspace and enqueue Phase 1.5 schema tasks, Phase 2 route tasks, and exclusions. Optional include globs restrict scanning."
    )]
    async fn nasca_discover(
        &self,
        params: Parameters<DiscoverArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let result = run_discover(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Lease the next batch of pending tasks with source spans and schema index.
    #[tool(
        name = "nasca_next",
        description = "Lease the next batch of pending tasks with source spans and the verified schema $ref index. Optional kind filters schema|route|requeue; batch defaults to 1."
    )]
    async fn nasca_next(&self, params: Parameters<NextArgs>) -> Result<CallToolResult, ToolError> {
        let result = run_next(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Register a citation-gated fallback route missed by deterministic adapters.
    #[tool(
        name = "nasca_register_route",
        description = "Register a citation-gated fallback route missed by deterministic adapters. Requires method, path, and operation citation fields file/start_line/end_line/snippet; optional handler citation fields and transport (http|sse|websocket|static_fallback)."
    )]
    async fn nasca_register_route(
        &self,
        params: Parameters<RegisterRouteArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let result = run_register_route(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Verify citations for a DraftFragment payload and store kept elements.
    #[tool(
        name = "nasca_submit",
        description = "Verify citations in a DraftFragment JSON payload (object or JSON string) for a claim_id from nasca_next, store kept elements, log drops, and return counts."
    )]
    async fn nasca_submit(
        &self,
        params: Parameters<SubmitArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let result = run_submit(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Emit OpenAPI 3.1 openapi.yaml and evidence.json from verified fragments.
    #[tool(
        name = "nasca_assemble",
        description = "Emit OpenAPI 3.1.0 openapi.yaml and evidence.json from verified fragments. Set inline_evidence true to attach x-evidence extensions directly."
    )]
    async fn nasca_assemble(
        &self,
        params: Parameters<AssembleArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let result = run_assemble(&self.repo_root, &params.0)?;
        success_result(&result)
    }

    /// Reserved hygiene check tool (vimanam integration lands in T5.6).
    #[tool(
        name = "nasca_check",
        description = "Reserved: run vimanam 2.7.0 hygiene checks and enqueue requeue tasks (wired in T5.6; currently returns a structured not_implemented tool error)."
    )]
    async fn nasca_check(
        &self,
        _params: Parameters<CheckArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let value = run_check()?;
        success_result(&value)
    }

    /// Reserved live probe tool (probing lands in T5.4).
    #[tool(
        name = "nasca_probe",
        description = "Reserved: execute a live probe plan, upgrade cited→observed, and enqueue mismatches (wired in T5.4; currently returns a structured not_implemented tool error)."
    )]
    async fn nasca_probe(
        &self,
        _params: Parameters<ProbeArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let value = run_probe()?;
        success_result(&value)
    }

    /// Read the deterministic workspace scorecard from state.db.
    #[tool(
        name = "nasca_report",
        description = "Return the deterministic workspace scorecard: route coverage, drop rate, evidence mix, hygiene stats, and probe stats."
    )]
    async fn nasca_report(
        &self,
        params: Parameters<ReportArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let result = run_report(&self.repo_root, &params.0)?;
        success_result(&result)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for NascaServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("nasca", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Nasca citation-backed OpenAPI 3.1.0 tools. Call nasca_init before other tools; \
             tool results carry the same JSON payloads as `nasca --json`.",
            )
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        let arguments = request.arguments.unwrap_or_default();
        macro_rules! dispatch {
            ($args_ty:ty, $method:ident) => {{
                match parse_args::<$args_ty>(name, arguments) {
                    Ok(parsed) => self
                        .$method(Parameters(parsed))
                        .await
                        .into_call_tool_result(),
                    Err(err) => err.into_call_tool_result(),
                }
            }};
        }
        match name {
            TOOL_INIT => dispatch!(InitArgs, nasca_init),
            TOOL_DISCOVER => dispatch!(DiscoverArgs, nasca_discover),
            TOOL_NEXT => dispatch!(NextArgs, nasca_next),
            TOOL_REGISTER_ROUTE => dispatch!(RegisterRouteArgs, nasca_register_route),
            TOOL_SUBMIT => dispatch!(SubmitArgs, nasca_submit),
            TOOL_ASSEMBLE => dispatch!(AssembleArgs, nasca_assemble),
            TOOL_CHECK => dispatch!(CheckArgs, nasca_check),
            TOOL_PROBE => dispatch!(ProbeArgs, nasca_probe),
            TOOL_REPORT => dispatch!(ReportArgs, nasca_report),
            _ => Err(ErrorData::invalid_params(
                format!("tool not found: {name}"),
                None,
            )),
        }
    }
}

fn parse_args<T: DeserializeOwned>(tool: &str, arguments: JsonObject) -> Result<T, ToolError> {
    serde_json::from_value(serde_json::Value::Object(arguments)).map_err(|err| {
        ToolError::new(
            "invalid_arguments",
            format!("invalid arguments for {tool}: {err}"),
        )
    })
}

/// Run the stdio MCP server on a fresh Tokio runtime.
///
/// Used by the synchronous CLI dispatch (`nasca mcp [--repo PATH]`). Stdout is
/// reserved for JSON-RPC protocol frames; errors are returned to the caller
/// (which writes them to stderr).
pub fn run_stdio(repo_root: impl AsRef<Path>) -> Result<(), ServerError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(ServerError::Runtime)?;
    runtime.block_on(NascaServer::new(repo_root.as_ref().to_path_buf()).serve_stdio())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::mcp::tools::TOOL_NAMES;

    #[test]
    fn server_info_and_tool_list_match_blueprint() {
        let server = NascaServer::new("/tmp/example");
        assert_eq!(server.repo_root(), Path::new("/tmp/example"));

        let info = server.get_info();
        assert_eq!(info.server_info.name, "nasca");
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.prompts.is_none());

        let mut advertised: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect();
        advertised.sort();
        let mut expected: Vec<String> = TOOL_NAMES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(advertised, expected);
    }

    #[test]
    fn parse_args_rejects_malformed_arguments_as_structured_tool_error() {
        let mut args = JsonObject::new();
        args.insert("batch".to_owned(), serde_json::Value::from("many"));
        let err = parse_args::<NextArgs>("nasca_next", args).expect_err("bad batch type");
        assert_eq!(err.code, "invalid_arguments");
        assert!(
            err.message.contains("invalid arguments for nasca_next"),
            "{}",
            err.message
        );
        let payload = err.to_json();
        assert_eq!(payload["error"]["code"], "invalid_arguments");
    }

    #[test]
    fn tool_error_converts_to_tool_level_error_result() {
        let err = ToolError::new("workspace_not_initialized", "call nasca_init first");
        let response = err
            .into_call_tool_result()
            .expect("tool errors are not protocol errors");
        let CallToolResponse::Complete(result) = response else {
            panic!("expected complete tool response");
        };
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.as_ref().expect("structured")["error"]["code"],
            "workspace_not_initialized"
        );
    }
}
