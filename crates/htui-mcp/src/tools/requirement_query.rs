//! `requirement_query` (MOD-112 M2, plan D1, D8, D11): lists the requirements of the session's
//! workspace.
//!
//! One shipped requirement list per reach project, in reach order, each in the store's list
//! order, paged by count with an opaque `q:<offset>` cursor. `text` is the shipped filter: a
//! literal, case-insensitive substring of a key or body, which needs no concept index (`R-MCP-2`,
//! `R-NF-2`). Withdrawn requirements are listed and marked by `state` unless `states` drops them.
//! [`htui_core::reads::requirement::requirement_query`] assembles the page; it is scrubbed leaf by
//! leaf (plan D11).

use htui_core::model::RequirementState;
use htui_core::reads::requirement::{self, RequirementQuery};
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::item_query::{limit_of, limit_schema_of};
use super::{Ctx, ToolDef, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error};

// The reach is the scope's (I-1): a `run_id`, a `project_id` or a `workspace` is refused. A plain
// comment, not a doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    #[schemars(
        description = "Literal text, matched case-insensitively in a requirement's key or body."
    )]
    #[serde(default)]
    text: Option<String>,
    #[schemars(description = "Requirement states to keep; both when omitted.")]
    #[serde(default)]
    #[schemars(schema_with = "states_schema")]
    states: Option<Vec<RequirementState>>,
    #[schemars(
        description = "One project of this workspace by slug: `api`, or `@shop` for workspace \
                       `shop`'s own requirements."
    )]
    #[serde(default)]
    project: Option<String>,
    // Any number decodes, so `-1` and `2.5` are refused as `0` and `51` are (`limit_of`).
    #[serde(default)]
    #[schemars(schema_with = "limit_schema")]
    limit: Option<serde_json::Number>,
    #[schemars(description = "The previous answer's `next_cursor`, for the next page.")]
    #[serde(default)]
    cursor: Option<String>,
}

/// `{"type": ["array", "null"], "items": {"type": "string", "enum": [<every state>]}}`.
fn states_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = RequirementState::ALL
        .iter()
        .map(|state| state.as_str())
        .collect();
    schemars::json_schema!({
        "type": ["array", "null"],
        "items": {"type": "string", "enum": names}
    })
}

/// `item_query`'s limit schema, for requirements.
fn limit_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    limit_schema_of("requirements")
}

/// Advertised to every session (plan D1): a fresh chat has a project and so a reach.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "requirement_query",
    description: "Lists requirements of this session's workspace by state, project or literal \
                  text in a key or body; works without knowledge search.",
    schema: schema_of::<QueryArgs>,
    advertised: |_, _| true,
};

/// `{"requirements": [{"key", "project", "state", "priority", "summary"}…], "total",
/// "next_cursor"?}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let QueryArgs {
        text,
        states,
        project,
        limit,
        cursor,
    } = args(arguments)?;
    let session = ctx.session;
    let store = &session.store;
    let reach =
        WorkerStore::read_reach(store, session.scope.project_id, session.scope.workspace_id)
            .await
            .map_err(store_error)?;
    let limit = limit_of(limit.as_ref());
    let query = RequirementQuery {
        text,
        states,
        project,
        limit,
        cursor,
    };
    let page = requirement::requirement_query(store, &reach, &query)
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &page)
}
