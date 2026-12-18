//! Completeness benchmark harness for real-world repositories (issue #102).
//!
//! This is the measured source for the contract-completeness numbers on the
//! Kindread and Express benchmark pages. It is ignored by default and gated by
//! `NASCA_BENCH_REPO`, a path to a **copy** of the source tree (the run writes
//! `.nasca/state.db`, `openapi.yaml`, and `evidence.json` into it):
//!
//! ```sh
//! NASCA_BENCH_REPO=.scratch/kindread-completeness \
//!   cargo test --locked --test bench_completeness -- --ignored --nocapture
//! ```
//!
//! `NASCA_BENCH_INCLUDE` optionally passes one discovery include glob. The
//! pipeline is the same in-process one the accuracy harness drives
//! (`App::init` -> `discover` -> `next` -> scripted draft -> `submit` ->
//! `assemble` -> `report`), reusing `tests/support/accuracy_draft.rs` as the
//! drafting agent. Submissions retry under the same claim id (up to three
//! attempts) after pruning the elements the citation gate dropped. Per-task
//! failures are recorded and the run continues; the final JSON summary on
//! stdout carries the completeness totals and per-capability table.

#[path = "support/accuracy_draft.rs"]
mod accuracy_draft;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use accuracy_draft::ScriptedDrafter;
use nasca::adapters::GlobPattern;
use nasca::app::{App, DropSummary};
use nasca::core::fragment::{DraftFragment, PropertyDraft, ResponseDraft};
use nasca::io::pointer::{append_token, route_fragment_pointer, schema_pointer};
use nasca::io::store::TaskKind;
use serde_json::json;

/// Bounded submission attempts per task.
const MAX_ATTEMPTS: usize = 3;

#[test]
#[ignore = "benchmark: needs NASCA_BENCH_REPO pointing at a source copy"]
fn bench_completeness() {
    let Some(repo) = std::env::var_os("NASCA_BENCH_REPO").map(PathBuf::from) else {
        println!("bench_completeness: NASCA_BENCH_REPO is not set; skipping");
        return;
    };
    if !repo.is_dir() {
        println!(
            "bench_completeness: {} is not a directory; skipping",
            repo.display()
        );
        return;
    }
    let include = std::env::var("NASCA_BENCH_INCLUDE")
        .ok()
        .filter(|value| !value.is_empty());

    let mut app = App::init(&repo).expect("init workspace");
    let includes: Vec<GlobPattern> = include
        .iter()
        .map(|pattern| GlobPattern::new(pattern.clone()))
        .collect();
    let discovery = app.discover_globs(&includes).expect("discover");
    let drafter = ScriptedDrafter::new(&repo);

    let mut claimed: BTreeMap<String, usize> = BTreeMap::new();
    let mut submitted: BTreeMap<String, usize> = BTreeMap::new();
    let mut dropped_tasks = 0usize;
    let mut dropped_elements = 0usize;
    let mut retry_submissions = 0usize;
    let mut failed_tasks: Vec<String> = Vec::new();
    let mut undraftable: Vec<String> = Vec::new();
    let mut remaining = json!({});

    for kind in [TaskKind::Schema, TaskKind::Route] {
        loop {
            let batch = app.next(Some(kind), 10).expect("claim tasks");
            if batch.tasks.is_empty() {
                remaining = json!(batch.remaining_counts);
                break;
            }
            for task in &batch.tasks {
                *claimed.entry(task.kind.as_str().to_owned()).or_default() += 1;
                let Some(fragment) = drafter.draft(task) else {
                    undraftable.push(task.task_id.clone());
                    continue;
                };
                let mut payload = serde_json::to_string(&fragment).expect("serialize fragment");
                for attempt in 1..=MAX_ATTEMPTS {
                    let result = match app.submit(&batch.claim_id, &payload) {
                        Ok(result) => result,
                        Err(error) => {
                            failed_tasks.push(format!("{}: {error}", task.task_id));
                            break;
                        }
                    };
                    if result.dropped == 0 {
                        *submitted.entry(task.kind.as_str().to_owned()).or_default() += 1;
                        break;
                    }
                    dropped_elements += result.dropped;
                    if attempt == MAX_ATTEMPTS {
                        // The task stays claimed under its lease; the drops
                        // are already recorded in the workspace.
                        dropped_tasks += 1;
                        break;
                    }
                    let pruned = prune_dropped(fragment.clone(), &result.drops);
                    payload = serde_json::to_string(&pruned).expect("serialize pruned");
                    retry_submissions += 1;
                }
            }
        }
    }

    let assemble = match app.assemble(false) {
        Ok(assembled) => json!({
            "paths": assembled.paths,
            "operations": assembled.routes,
            "schemas": assembled.schemas,
            "evidence_elements": assembled.counts.evidence_elements,
            "stale": assembled.stale.len(),
            "path_findings": assembled.path_findings.len(),
            "requeued_tasks": assembled.requeued_tasks.len(),
        }),
        Err(error) => json!({ "error": error.to_string() }),
    };
    let report = match app.report() {
        Ok(report) => report,
        Err(error) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "case": repo.file_name().map(|name| name.to_string_lossy().into_owned()),
                    "report": { "error": error.to_string() },
                }))
                .expect("summary json")
            );
            return;
        }
    };
    let completeness = &report.completeness;
    let summary = json!({
        "case": repo.file_name().map(|name| name.to_string_lossy().into_owned()),
        "include": include,
        "discovery": discovery,
        "claimed": claimed,
        "submitted": submitted,
        "dropped_tasks": dropped_tasks,
        "dropped_elements": dropped_elements,
        "retry_submissions": retry_submissions,
        "failed_tasks": failed_tasks,
        "undraftable_tasks": undraftable,
        "unclaimed_remaining": remaining,
        "assemble": assemble,
        "completeness": {
            "by_status": completeness.by_status,
            "by_capability": completeness.by_capability,
            "totals": completeness.totals,
            "row_count": completeness.rows.len(),
        },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).expect("summary json")
    );
}

/// Remove the elements the citation gate dropped so a retry can make
/// progress. Nested property, item, and header subtrees are pruned
/// recursively; route parameters are pruned by their declared index.
fn prune_dropped(fragment: DraftFragment, drops: &[DropSummary]) -> DraftFragment {
    let dropped: BTreeSet<String> = drops.iter().map(|drop| drop.pointer.clone()).collect();
    match fragment {
        DraftFragment::Schema(mut schema) => {
            let base = schema_pointer(&schema.name);
            if dropped.contains(&append_token(&base, "description")) {
                schema.description = None;
            }
            prune_property_map(
                &append_token(&base, "properties"),
                &mut schema.properties,
                &dropped,
            );
            DraftFragment::Schema(schema)
        }
        DraftFragment::Route(route) => {
            let mut route = *route;
            let base = route_fragment_pointer(&route);
            if dropped.contains(&append_token(&base, "summary")) {
                route.summary = None;
            }
            if dropped.contains(&append_token(&base, "description")) {
                route.description = None;
            }
            if dropped.contains(&append_token(&base, "security")) {
                route.security = None;
            }
            let parameters = append_token(&base, "parameters");
            let mut index = 0usize;
            route.parameters.retain_mut(|parameter| {
                let pointer = append_token(&parameters, &index.to_string());
                index += 1;
                if dropped.contains(&pointer) {
                    return false;
                }
                if dropped.contains(&append_token(&pointer, "description")) {
                    parameter.description = None;
                }
                true
            });
            let body = append_token(&base, "requestBody");
            if dropped.contains(&body) {
                route.request_body = None;
            } else if let Some(request) = route.request_body.as_mut() {
                if dropped.contains(&append_token(&body, "description")) {
                    request.description = None;
                }
                prune_property_map(
                    &append_token(&body, "properties"),
                    &mut request.properties,
                    &dropped,
                );
            }
            let responses = append_token(&base, "responses");
            let dropped_statuses: Vec<String> = route
                .responses
                .keys()
                .filter(|status| dropped.contains(&append_token(&responses, status)))
                .cloned()
                .collect();
            for status in dropped_statuses {
                route.responses.remove(&status);
            }
            for (status, response) in &mut route.responses {
                prune_response(&append_token(&responses, status), response, &dropped);
            }
            DraftFragment::Route(Box::new(route))
        }
    }
}

fn prune_response(pointer: &str, response: &mut ResponseDraft, dropped: &BTreeSet<String>) {
    if dropped.contains(&append_token(pointer, "description")) {
        response.description = None;
    }
    prune_property_map(
        &append_token(pointer, "properties"),
        &mut response.properties,
        dropped,
    );
    prune_property_map(
        &append_token(pointer, "headers"),
        &mut response.headers,
        dropped,
    );
}

fn prune_property_map(
    base: &str,
    properties: &mut BTreeMap<String, PropertyDraft>,
    dropped: &BTreeSet<String>,
) {
    properties.retain(|name, property| {
        let pointer = append_token(base, name);
        if dropped.contains(&pointer) {
            return false;
        }
        prune_property(&pointer, property, dropped);
        true
    });
}

fn prune_property(pointer: &str, property: &mut PropertyDraft, dropped: &BTreeSet<String>) {
    if dropped.contains(&append_token(pointer, "description")) {
        property.description = None;
    }
    prune_property_map(
        &append_token(pointer, "properties"),
        &mut property.properties,
        dropped,
    );
    if let Some(items) = property.items.as_mut() {
        let items_pointer = append_token(pointer, "items");
        if dropped.contains(&items_pointer) {
            property.items = None;
        } else {
            prune_property(&items_pointer, items, dropped);
        }
    }
}
