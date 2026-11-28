//! `coordinator_relay` (MOD-136 M4 S5): a workspace coordinator's turn relays a message to a member
//! project's coordinator, which opens a turn there that reads it as information and no consent.
//!
//! The tool opens a turn in another project, so a person allows it: it is in
//! [`ASKING_TOOLS`](htui_orch::tools::ASKING_TOOLS), never pre-approved. It never reaches a store
//! or a driver: it checks the project against the workspace's reach and the below set
//! ([`projects_below`]), never the owner's own scope row, and hands the host's
//! [`TurnRelayer`](htui_orch::tools::TurnRelayer) the relaying turn's run, owner and user, all
//! from the scope (I-1), with the project and the text; the relayer's refusal sentence is
//! answered as written.
//!
//! The message is scrubbed first, fail closed (I-5), then trimmed, non-blank and capped at
//! [`RELAY_TEXT_MAX`]. Advertised to a workspace coordinator's turn on a host built with a relayer
//! alone ([`McpHost::with_relayer`](crate::McpHost::with_relayer)). A relayed turn's owner is a
//! project, so it is offered no relay tool: a relayed turn is not relayed again.

use htui_core::model::CoordinatorOwner;
use htui_core::prompt::coordinator::RELAY_TEXT_MAX;
use htui_core::reads::coordinator::projects_below;
use htui_core::store::{WorkerHost, WorkerStore};
use htui_orch::tools::RelayFrom;
use serde_json::{Value, json};

use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, non_blank, schema_of, scrubbed, store_error,
};

// The relaying run, its owner and its user are the scope's (I-1): an argument naming one is
// refused. A plain comment, not a doc: schemars would hand a doc to the agent as the schema's
// description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RelayArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The member project to relay to, by slug; its coordinator reads the \
                       message. Not this workspace's own scope row."
    )]
    project: String,
    #[schemars(
        description = "The message, at most 4096 bytes. It reaches the project's coordinator as \
                       an agent's information and no consent."
    )]
    message: String,
}

/// Advertised to a workspace coordinator's turn on a host with a relayer.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "coordinator_relay",
    description: "Relays a message to a project's coordinator, opening a turn there that reads \
                  it as information and no consent; its reply reaches you at your next turn. A \
                  person allows the request first.",
    schema: schema_of::<RelayArgs>,
    advertised: |scope, caps| {
        caps.relay && matches!(scope.coordinator, Some(CoordinatorOwner::Workspace { .. }))
    },
};

/// `{"project": "<slug>", "run_id": "<uuid>", "status": "opened"}`; the relayer's refusal is
/// `refused: <sentence>`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let RelayArgs { project, message } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let owner = scope
        .coordinator_owner()
        .ok_or_else(|| ToolError(format!("unknown tool: {}", DEF.name)))?;
    let message = scrubbed(session.scrubber.as_ref(), message)?;
    let message = non_blank("message", &message)?;
    if message.len() > RELAY_TEXT_MAX {
        return Err(ToolError(format!(
            "refused: message is {} bytes, the limit is {RELAY_TEXT_MAX}",
            message.len()
        )));
    }
    let reach = WorkerStore::read_reach(&session.store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let target = reach
        .projects
        .iter()
        .find(|known| known.slug == project)
        .filter(|known| {
            known.id != owner.project() && projects_below(&reach, owner).contains(&known.id)
        })
        .ok_or_else(|| {
            ToolError(format!(
                "out of scope: project {project} is not a project of this workspace"
            ))
        })?;
    // `advertised` keeps a session with no relayer out; a call that got here anyway is one to a
    // tool the session does not have.
    let relayer = session
        .relayer
        .as_ref()
        .ok_or_else(|| ToolError(format!("unknown tool: {}", DEF.name)))?;
    let opened = relayer
        .relay(
            RelayFrom {
                run: scope.run_id,
                owner,
                user: scope.user,
            },
            target.id,
            message.to_owned(),
        )
        .await
        .map_err(|sentence| ToolError(format!("refused: {sentence}")))?;
    Ok(json!({"project": target.slug, "run_id": opened.run, "status": "opened"}))
}
