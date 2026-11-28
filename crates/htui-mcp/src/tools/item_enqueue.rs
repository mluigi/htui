//! `item_enqueue` (MOD-136 M2 S7, S9): a coordinator's turn asks to start a run of an item below it.
//!
//! The one tool of the table that starts work, so a person allows it: it is in
//! [`ASKING_TOOLS`](htui_orch::tools::ASKING_TOOLS), never pre-approved, and the permission card
//! shows its arguments, `reason` the one line that says why (ANA-34 §7.1). The tool never reaches
//! `WorkerStore::create_run` itself, which skips the engine's checks: it resolves the key below
//! the coordinator ([`below`]) and hands the item to the host's
//! [`RunStarter`](htui_orch::tools::RunStarter), whose refusal sentence it answers as written.
//! The below set is the coordinator's reach: a workspace coordinator's covers its scope row and
//! every member project (MOD-136 M4), so it may ask for a run of a member project's item, with the
//! workspace; a person still allows each request.
//!
//! Advertised to a coordinator turn on a host built with a starter alone
//! ([`McpHost::with_starter`](crate::McpHost::with_starter)); no production host sets one before
//! M3, so the tool is offered nowhere outside tests. `reason` is scrubbed first, fail closed
//! (I-5), then trimmed and capped as a status request's reason is; it is the card's text and is
//! not stored.
//!
//! The permission card shows the arguments as the agent wrote them, before this tool scrubs
//! `reason`, so a host that draws the card (M3's) must scrub what the card displays itself: the
//! scrub here protects what the tool answers and starts, not what the person is shown.

use htui_core::model::STATUS_REQUEST_REASON_MAX;
use htui_core::store::WorkerHost;
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, below, non_blank, schema_of, scrubbed};

// The coordinator and the run's workspace are the scope's (I-1): an argument naming either is
// refused. A plain comment, not a doc: schemars would hand a doc to the agent as the schema's
// description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EnqueueArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The item to start a run of, by key: `FEAT-1`, or `api:FEAT-1` by project; \
                       it must be below this coordinator."
    )]
    key: String,
    #[schemars(
        description = "One line saying why the run should start now; the person allowing the \
                       request reads it first. At most 2048 bytes."
    )]
    reason: String,
}

/// Advertised to a coordinator turn on a host with a run starter.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "item_enqueue",
    description: "Asks to start a run of an item below this coordinator; a person allows or \
                  denies the request before the run is queued.",
    schema: schema_of::<EnqueueArgs>,
    advertised: |scope, caps| scope.coordinator.is_some() && caps.enqueue,
};

/// `{"run_id": "<uuid>", "item": "<key>", "status": "queued"}`; a starter's refusal is
/// `refused: <sentence>`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let EnqueueArgs { key, reason } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let reason = scrubbed(session.scrubber.as_ref(), reason)?;
    let reason = non_blank("reason", &reason)?;
    if reason.len() > STATUS_REQUEST_REASON_MAX {
        return Err(ToolError(format!(
            "refused: reason is {} bytes, the limit is {STATUS_REQUEST_REASON_MAX}",
            reason.len()
        )));
    }
    let target = below(&session.store, scope, DEF.name, &key).await?;
    // `advertised` keeps a session with no starter out; a call that got here anyway is one to a
    // tool the session does not have.
    let starter = session
        .starter
        .as_ref()
        .ok_or_else(|| ToolError(format!("unknown tool: {}", DEF.name)))?;
    let run = starter
        .start_run(target.item.id, scope.workspace_id)
        .await
        .map_err(|sentence| ToolError(format!("refused: {sentence}")))?;
    Ok(json!({"run_id": run, "item": target.key, "status": "queued"}))
}
