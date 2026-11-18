//! `item_query` (MOD-112 M1, plan D7): lists the items of the session's workspace.
//!
//! The reach is the scope's (I-1, plan D1): resolved per call through
//! [`WorkerStore::read_reach`], it is the scope's project, then the run's recorded workspace (or,
//! with none, every workspace of the project): each workspace's scope row and members in
//! position order. The rows come from [`htui_core::reads::item_query`]: store order, a literal
//! text filter over key, title and body that needs no concept index (`R-NF-2`), paged by count
//! with an opaque `q:<offset>` cursor. The whole answer is scrubbed leaf by leaf (plan D10).

use htui_core::model::Status;
use htui_core::reads::{self, ITEM_QUERY_LIMIT_DEFAULT, ITEM_QUERY_LIMIT_MAX, ItemQuery};
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::{Ctx, ToolDef, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error};

// The reach is the scope's (I-1): a `run_id`, a `project_id` or a `workspace` is refused. A plain
// comment, not a doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    #[schemars(
        description = "Literal text, matched case-insensitively in an item's key, title or body."
    )]
    #[serde(default)]
    text: Option<String>,
    #[schemars(description = "Item statuses to keep; every status when omitted.")]
    #[serde(default)]
    #[schemars(schema_with = "statuses_schema")]
    statuses: Option<Vec<Status>>,
    #[schemars(
        description = "One project of this workspace by slug: `api`, or `@shop` for workspace \
                       `shop`'s own items."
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

/// `{"type": ["array", "null"], "items": {"type": "string", "enum": [<every status>]}}`.
fn statuses_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = Status::ALL.iter().map(|status| status.as_str()).collect();
    schemars::json_schema!({
        "type": ["array", "null"],
        "items": {"type": "string", "enum": names}
    })
}

/// `limit`'s schema: an integer 1 to [`ITEM_QUERY_LIMIT_MAX`], `noun`s counted.
pub(super) fn limit_schema_of(noun: &str) -> schemars::Schema {
    let description = format!(
        "At most this many {noun}, 1 to {ITEM_QUERY_LIMIT_MAX}; {ITEM_QUERY_LIMIT_DEFAULT} when \
         omitted."
    );
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint64",
        "minimum": 1,
        "description": description,
        "maximum": ITEM_QUERY_LIMIT_MAX,
    })
}

/// [`limit_schema_of`] for items.
fn limit_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    limit_schema_of("items")
}

/// A query's page size: [`ITEM_QUERY_LIMIT_DEFAULT`] when omitted; anything not an integer 1 to
/// `u8::MAX` is `0`, which the read refuses in the words it refuses any limit outside 1 to
/// [`ITEM_QUERY_LIMIT_MAX`] in.
pub(super) fn limit_of(limit: Option<&serde_json::Number>) -> u8 {
    limit.map_or(ITEM_QUERY_LIMIT_DEFAULT, |limit| {
        limit
            .as_u64()
            .and_then(|limit| u8::try_from(limit).ok())
            .unwrap_or(0)
    })
}

/// Advertised to every session (plan D11): a fresh chat has a project and so a reach.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "item_query",
    description: "Lists items of this session's workspace (its projects and the workspace's own \
                  items) by status, project or literal text in a key, title or body; works \
                  without knowledge search.",
    schema: schema_of::<QueryArgs>,
    advertised: |_, _| true,
};

/// `{"items": [{"key", "title", "state", "project"}…], "total", "next_cursor"?}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let QueryArgs {
        text,
        statuses,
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
    let query = ItemQuery {
        text,
        statuses,
        project,
        limit,
        cursor,
    };
    let page = reads::item_query(store, &reach, &query)
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &page)
}
