//! CLI subcommand definitions and handlers over [`crate::app::App`].
//!
//! See `docs/implementation.md`, section 7.
//!
//! # Command surface (T4.4)
//!
//! This task owns the five commands backed by the current [`crate::app::App`]
//! service layer:
//!
//! - `nasca init [REPO]`
//! - `nasca discover [REPO] [--include GLOB]...`
//! - `nasca next [--kind schema|route|requeue] [--batch N]`
//! - `nasca submit <FILE|-> --claim-id ID`
//! - `nasca assemble [--inline-evidence]`
//!
//! Later tasks add `register-route`, `check`, `probe`, `report`, and `mcp`.
//! They are intentionally not registered here as placeholders so `nasca
//! --help` never advertises an unimplemented command.
//!
//! # Repository selection
//!
//! Every subcommand accepts the global `--repo PATH` option (default `.`).
//! `init` and `discover` additionally accept an optional positional `REPO`,
//! matching the blueprint's `nasca init [REPO]` spelling. When both are
//! supplied, the positional `REPO` wins; otherwise an explicit `--repo` is
//! used, and finally `.`.
//!
//! # `--json` and exit codes
//!
//! `--json` is a global flag accepted before or after the subcommand. On
//! success it prints the same structured payload as the [`crate::app`]
//! service layer (or [`InitResult`] for `init`, which has no service-layer
//! return type) as pretty JSON on stdout.
//!
//! - `0`: success.
//! - `2`: clap usage/validation error (unknown flag, missing argument,
//!   invalid `--kind`, `--batch` below 1, ...).
//! - `1`: runtime or [`crate::app::AppError`]. Human mode prints
//!   `nasca: <message>` to stderr. With `--json`, stderr receives one
//!   structured JSON object
//!   `{"error":{"code":"<kind>","message":"<message>"}}` and stdout stays
//!   empty. Error messages never echo submitted fragment payloads or
//!   environment secrets.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::io::store::{StoreError, TaskKind};

/// Top-level `nasca` command line.
#[derive(Debug, Parser)]
#[command(
    name = "nasca",
    version,
    about = "Generate citation-backed OpenAPI 3.1.0 specifications from source code",
    long_about = None
)]
pub struct Cli {
    /// Repository root (default: current directory).
    #[arg(long = "repo", global = true, value_name = "PATH", id = "global_repo")]
    pub repo: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Supported `nasca` subcommands (T4.4 surface).
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Initialize `.nasca/state.db` and pin repo root + git SHA.
    Init(InitArgs),
    /// Run adapters and enqueue Phase 1.5 schemas + Phase 2 routes + exclusions.
    Discover(DiscoverArgs),
    /// Lease the next batch of tasks with source spans and verified `$ref` index.
    Next(NextArgs),
    /// Verify citations for a DraftFragment JSON payload and store kept elements.
    Submit(SubmitArgs),
    /// Emit OpenAPI 3.1 `openapi.yaml` + `evidence.json` from verified fragments.
    Assemble(AssembleArgs),
}

/// Arguments for `nasca init [REPO]`.
#[derive(Debug, Args)]
pub struct InitArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "init_repo")]
    pub repo: Option<PathBuf>,
}

/// Arguments for `nasca discover [REPO] [--include GLOB]...`.
#[derive(Debug, Args)]
pub struct DiscoverArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "discover_repo")]
    pub repo: Option<PathBuf>,

    /// Restrict discovery to files matching GLOB (repeatable).
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,
}

/// Task-kind filter accepted by `nasca next --kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    /// Phase 1.5 shared schema tasks.
    Schema,
    /// Phase 2 route tasks.
    Route,
    /// Requeue tasks from probe mismatches or hygiene findings.
    Requeue,
}

impl From<KindArg> for TaskKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Schema => Self::Schema,
            KindArg::Route => Self::Route,
            KindArg::Requeue => Self::Requeue,
        }
    }
}

/// Arguments for `nasca next [--kind ...] [--batch N]`.
#[derive(Debug, Args)]
pub struct NextArgs {
    /// Restrict the claim to one task kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<KindArg>,

    /// Maximum number of tasks to claim (must be at least 1).
    #[arg(long, default_value_t = 1, value_parser = parse_batch)]
    pub batch: usize,
}

/// Arguments for `nasca submit <FILE|-> --claim-id ID`.
#[derive(Debug, Args)]
pub struct SubmitArgs {
    /// DraftFragment JSON file, or `-` to read from stdin.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// Claim id returned by `nasca next`.
    #[arg(long = "claim-id", value_name = "ID")]
    pub claim_id: String,
}

/// Arguments for `nasca assemble [--inline-evidence]`.
#[derive(Debug, Args)]
pub struct AssembleArgs {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[arg(long = "inline-evidence")]
    pub inline_evidence: bool,
}

/// Structured result of `nasca init --json`.
///
/// `App::init` returns the live [`App`] handle rather than a serializable
/// summary, so the CLI projects the pinned workspace metadata into this
/// stable JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitResult {
    /// Canonical repository root.
    pub repo_root: PathBuf,
    /// Path of the workspace SQLite database (`.nasca/state.db`).
    pub workspace_path: PathBuf,
    /// Git commit SHA pinned at initialization (empty outside a git repo).
    pub git_commit: String,
    /// Adapter ids detected for the repository.
    pub adapters: Vec<String>,
    /// Creation timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub created_at: String,
}

/// Runtime (non-usage) CLI failure with a stable machine-readable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// Stable snake_case error kind for `--json` stderr payloads.
    pub code: &'static str,
    /// Human-readable message (never includes submitted payloads/secrets).
    pub message: String,
}

impl CliError {
    /// Construct a CLI error with the given code and message.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

impl From<AppError> for CliError {
    fn from(err: AppError) -> Self {
        let code = match &err {
            AppError::Store(_) => "store_error",
            AppError::Io(_) => "io_error",
            AppError::Json(_) => "json_error",
            AppError::Payload(_) => "payload_error",
            AppError::Adapter(_) => "adapter_error",
            AppError::InvalidGlobPattern { .. } => "invalid_glob_pattern",
            AppError::WorkspaceNotOpen { .. } => "workspace_not_open",
            AppError::Emit(_) => "emit_error",
            AppError::Citation(_) => "citation_error",
            AppError::TaskNotFound { .. } => "task_not_found",
            AppError::TaskNotClaimed { .. } => "task_not_claimed",
            AppError::SourceKindMismatch { .. } => "source_kind_mismatch",
            AppError::InvalidStoredFragment { .. } => "invalid_stored_fragment",
        };
        Self::new(code, err.to_string())
    }
}

impl From<StoreError> for CliError {
    fn from(err: StoreError) -> Self {
        Self::from(AppError::from(err))
    }
}

impl From<std::io::Error> for CliError {
    fn from(err: std::io::Error) -> Self {
        Self::new("io_error", err.to_string())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::new("json_error", err.to_string())
    }
}

/// Parse a `--batch` value, rejecting zero and non-integers as clap usage
/// errors (exit code 2).
fn parse_batch(value: &str) -> Result<usize, String> {
    let batch: usize = value
        .parse()
        .map_err(|_| format!("invalid batch size {value:?}: expected an integer >= 1"))?;
    if batch == 0 {
        return Err("batch size must be at least 1".to_owned());
    }
    Ok(batch)
}

/// Resolve the repository root: positional first, then `--repo`, then `.`.
fn resolve_repo(global: Option<&Path>, positional: Option<&Path>) -> PathBuf {
    positional
        .or(global)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Dispatch an already-parsed [`Cli`].
pub fn dispatch(cli: Cli) -> Result<(), CliError> {
    let json = cli.json;
    let global_repo = cli.repo;
    match cli.command {
        Command::Init(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let result = run_init(&repo)?;
            if json {
                print_json(&result)?;
            } else {
                print_init_human(&result)?;
            }
        }
        Command::Discover(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let summary = run_discover(&repo, &args.include)?;
            if json {
                print_json(&summary)?;
            } else {
                print_discover_human(&summary)?;
            }
        }
        Command::Next(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let batch = run_next(&repo, args.kind.map(TaskKind::from), args.batch)?;
            if json {
                print_json(&batch)?;
            } else {
                print_next_human(&batch)?;
            }
        }
        Command::Submit(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_submit(&repo, &args.file, &args.claim_id)?;
            if json {
                print_json(&result)?;
            } else {
                print_submit_human(&result)?;
            }
        }
        Command::Assemble(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_assemble(&repo, args.inline_evidence)?;
            if json {
                print_json(&result)?;
            } else {
                print_assemble_human(&result)?;
            }
        }
    }
    Ok(())
}

fn run_init(repo: &Path) -> Result<InitResult, CliError> {
    let app = App::init(repo)?;
    let repo_root = app
        .repo_root()
        .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
        .to_path_buf();
    let store = app.store().ok_or_else(|| AppError::WorkspaceNotOpen {
        repo_root: Some(repo_root.clone()),
    })?;
    let workspace_path = store.path().to_path_buf();
    let meta = store
        .get_meta()?
        .ok_or_else(|| CliError::new("missing_meta", "workspace metadata row was not written"))?;
    let adapters: Vec<String> = serde_json::from_str(&meta.adapters_json)?;
    Ok(InitResult {
        repo_root,
        workspace_path,
        git_commit: meta.git_commit,
        adapters,
        created_at: meta.created_at,
    })
}

fn run_discover(repo: &Path, includes: &[String]) -> Result<crate::app::DiscoverSummary, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.discover(includes)?)
}

fn run_next(
    repo: &Path,
    kind: Option<TaskKind>,
    batch: usize,
) -> Result<crate::app::NextBatch, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.next(kind, batch)?)
}

fn run_submit(
    repo: &Path,
    file: &Path,
    claim_id: &str,
) -> Result<crate::app::SubmitResult, CliError> {
    let payload = read_fragment_input(file)?;
    let mut app = App::open(repo)?;
    Ok(app.submit(claim_id, &payload)?)
}

fn run_assemble(
    repo: &Path,
    inline_evidence: bool,
) -> Result<crate::app::AssembleResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.assemble(inline_evidence)?)
}

/// Read the submitted fragment JSON from `file`, or stdin when `file` is `-`.
fn read_fragment_input(file: &Path) -> Result<String, CliError> {
    let mut payload = String::new();
    if file == Path::new("-") {
        std::io::stdin().read_to_string(&mut payload)?;
    } else {
        payload = std::fs::read_to_string(file).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to read {}: {err}", file.display()),
            )
        })?;
    }
    Ok(payload)
}

/// Write pretty JSON plus a newline to stdout.
fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    let rendered = serde_json::to_string_pretty(value)?;
    write_stdout(&format!("{rendered}\n"))
}

fn write_stdout(text: &str) -> Result<(), CliError> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()?;
    Ok(())
}

fn print_init_human(result: &InitResult) -> Result<(), CliError> {
    let adapters = if result.adapters.is_empty() {
        "(none)".to_owned()
    } else {
        result.adapters.join(", ")
    };
    let commit = if result.git_commit.is_empty() {
        "(none)"
    } else {
        result.git_commit.as_str()
    };
    write_stdout(&format!(
        "initialized workspace at {}\n  database: {}\n  git commit: {commit}\n  adapters: {adapters}\n  created at: {}\n",
        result.repo_root.display(),
        result.workspace_path.display(),
        result.created_at,
    ))
}

fn print_discover_human(summary: &crate::app::DiscoverSummary) -> Result<(), CliError> {
    let adapters = if summary.adapters_used.is_empty() {
        "(none)".to_owned()
    } else {
        summary.adapters_used.join(", ")
    };
    write_stdout(&format!(
        "adapters: {adapters}\nschemas enqueued: {}\nroutes enqueued: {}\nexclusions: {}\ntasks total: {}\n",
        summary.schemas_enqueued, summary.routes_enqueued, summary.exclusions, summary.tasks_total,
    ))
}

fn print_next_human(batch: &crate::app::NextBatch) -> Result<(), CliError> {
    let mut out = format!(
        "claim id: {}\nclaimed tasks: {}\n",
        batch.claim_id,
        batch.tasks.len()
    );
    for task in &batch.tasks {
        out.push_str(&format!(
            "  - {} {} ({})\n",
            task.kind.as_str(),
            task.target_key,
            task.task_id
        ));
    }
    out.push_str(&format!(
        "remaining: schema={} route={} requeue={} total={}\n",
        batch.remaining_counts.schema,
        batch.remaining_counts.route,
        batch.remaining_counts.requeue,
        batch.remaining_counts.total,
    ));
    write_stdout(&out)
}

fn print_submit_human(result: &crate::app::SubmitResult) -> Result<(), CliError> {
    let mut out = format!(
        "task: {}\nclaim id: {}\nkind: {}\ntarget: {}\nproposed: {}\nkept: {}\ndropped: {}\n",
        result.task_id,
        result.claim_id,
        result.kind.as_str(),
        result.target_key,
        result.proposed,
        result.kept,
        result.dropped,
    );
    for drop in &result.drops {
        out.push_str(&format!(
            "  dropped {} {}: {}\n",
            drop.element_kind, drop.pointer, drop.drop_reason
        ));
    }
    write_stdout(&out)
}

fn print_assemble_human(result: &crate::app::AssembleResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "openapi: {}\nevidence: {}\npaths: {}\nroutes: {}\nschemas: {}\nevidence elements: {}\n",
        result.openapi_path.display(),
        result.evidence_path.display(),
        result.counts.paths,
        result.counts.operations,
        result.counts.schemas,
        result.counts.evidence_elements,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_batch_accepts_positive_integers_only() {
        assert_eq!(parse_batch("1"), Ok(1));
        assert_eq!(parse_batch("25"), Ok(25));
        assert!(parse_batch("0").is_err());
        assert!(parse_batch("-1").is_err());
        assert!(parse_batch("many").is_err());
    }

    #[test]
    fn resolve_repo_prefers_positional_then_global_then_dot() {
        assert_eq!(
            resolve_repo(Some(Path::new("/global")), Some(Path::new("/positional"))),
            PathBuf::from("/positional")
        );
        assert_eq!(
            resolve_repo(Some(Path::new("/global")), None),
            PathBuf::from("/global")
        );
        assert_eq!(resolve_repo(None, None), PathBuf::from("."));
    }
}
