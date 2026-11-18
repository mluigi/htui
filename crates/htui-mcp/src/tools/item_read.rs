//! `item_read` (MOD-112 M1, plan D8): reads one item of the session's workspace.
//!
//! `key` is `KEY` in the scope's project, `slug:KEY` in another project of the reach or
//! `@ws:KEY` for a workspace's own item (MOD-147 D2); omitted, it is the session's item, and a
//! session with none must name one. A key outside the reach reads as one no item has
//! (`out of scope`, plan D6), and a link whose other end is outside the reach is the prompt's
//! stub line (`R-PRM-2`). [`htui_core::reads::item_read`] assembles the answer: the item, its
//! links both ways, documents by kind, notes and runs with their authors (`R-ID-6`), each list
//! capped and paged with `cursor`. The whole answer is scrubbed leaf by leaf (plan D10). On the
//! session's own item it also lists the drafts its run proposed
//! ([`htui_core::reads::item_read_for`], MOD-112 M5 D10).

use htui_core::reads;
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error,
};

// The reach is the scope's (I-1): a `run_id`, an `item_id` or a `project` is refused. A plain
// comment, not a doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The item's key: `FEAT-12` in this project, `api:FEAT-12` in project `api`, \
                       or `@shop:WS-1` for workspace `shop`'s own item; this step's item when \
                       omitted."
    )]
    #[serde(default)]
    key: Option<String>,
    #[schemars(
        description = "A previous answer's `notes_next` or `runs_next`, for the notes or runs \
                       after it."
    )]
    #[serde(default)]
    cursor: Option<String>,
}

/// Advertised to every session (plan D11): a fresh chat names a key.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "item_read",
    description: "Reads one item of this session's workspace by key (this step's item when \
                  omitted): body, links both ways with their states, documents by kind, notes \
                  and runs with their authors; pages with `cursor`.",
    schema: schema_of::<ReadArgs>,
    advertised: |_, _| true,
};

/// The whole item (`key`, `project`, `title`, `status`, `state`, `resolution`, `body`, `links`,
/// `document_links`, `documents`, `notes`, `runs` and their `*_next` cursors; the session's run's
/// `drafts` on its own item, and `from_draft` on an item a draft minted), or with `cursor` only
/// `key` and the page of notes or runs after it.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ReadArgs { key, cursor } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let item = match (key, scope.item_id) {
        (Some(key), _) => {
            reads::resolve_key(store, &reach, &key)
                .await
                .map_err(read_refusal)?
                .id
        }
        (None, Some(item)) => item,
        (None, None) => {
            return Err(ToolError("invalid arguments: name a key".to_owned()));
        }
    };
    // MOD-112 M5 D10: the run's drafts only on the session's own item, never by argument.
    let own = (Some(item) == scope.item_id).then_some(scope.run_id);
    let read = reads::item_read_for(store, &reach, item, cursor.as_deref(), own)
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &read)
}
