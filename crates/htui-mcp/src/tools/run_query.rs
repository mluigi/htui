//! `run_query` (MOD-136 M2 S7, S8): lists the item runs below a coordinator turn.
//!
//! Advertised to a coordinator turn alone (`scope.coordinator`): an item step or a fresh chat has no
//! coordinator to ask for. The rows come from [`htui_core::reads::coordinator::runs_below`] over
//! the reach the scope's project and workspace resolve to ([`WorkerStore::read_reach`]), and only
//! the projects below the coordinator are read. An item with no graph run, a closed item and the
//! coordinator's own turn are not listed. The whole answer is scrubbed leaf by leaf (MOD-112 plan
//! D10).

use htui_core::reads::coordinator::{self, PageQuery};
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::item_query::{limit_of, limit_schema_of};
use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error,
};

// A plain comment, not a doc: schemars would hand a doc to the agent as the schema's description.
// The reach is the scope's: a project, a workspace or an owner is never an argument.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    #[schemars(description = "The previous answer's `next_cursor`, for the next page.")]
    #[serde(default)]
    cursor: Option<String>,
    // Any number decodes, so `-1` and `2.5` are refused as `0` and `51` are (`limit_of`).
    #[serde(default)]
    #[schemars(schema_with = "limit_schema")]
    limit: Option<serde_json::Number>,
}

/// `limit`'s schema: an integer 1 to the page maximum, `runs` counted.
fn limit_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    limit_schema_of("runs")
}

/// Advertised to a coordinator turn alone.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "run_query",
    description: "Lists the item runs below this coordinator, by attention, each with its item's state and its integration records.",
    schema: schema_of::<QueryArgs>,
    advertised: |scope, _| scope.coordinator.is_some(),
};

/// `{"runs": [{"key", "title", "state", "run": {"status", "mode", "queued_at", "finished_at"?, "failure"?}, "integrations": [{"repo", "mode", "state", "target_branch", "pr_ref"?, "pr_url"?, "refusal"?}…]}…], "total", "next_cursor"?}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let QueryArgs { cursor, limit } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    // `advertised` keeps every other session out; a scope with no owner reads as a missing tool.
    let owner = scope
        .coordinator_owner()
        .ok_or_else(|| ToolError("unknown tool: run_query".to_owned()))?;
    let store = &session.store;
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let query = PageQuery {
        cursor,
        limit: limit_of(limit.as_ref()),
    };
    let page = coordinator::runs_below(store, &reach, owner, &query)
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &page)
}
