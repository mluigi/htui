//! `requirement_read` (MOD-112 M2, plan D1, D7, D9, D11): reads one requirement of the session's
//! workspace.
//!
//! `key` is `R-…` in the scope's project, `W-…` in the workspace's scope row (refused when two
//! scope rows of the reach hold it) or `slug:KEY` in another project of the reach; a key outside
//! the reach reads as one no requirement has (`out of scope`). The answer is its text, the
//! requirement it refines, those refining it and every live citation with its kind as stored
//! (`R-ENT-15`); anything outside the reach shows its qualified key or the prompt's stub line,
//! never its text. [`htui_core::reads::requirement::requirement_read`] assembles it; it is
//! scrubbed leaf by leaf (plan D11).

use htui_core::reads::requirement;
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::{Ctx, ToolDef, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error};

// The reach is the scope's (I-1): a `run_id` or a `project` is refused. A plain comment, not a
// doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    #[schemars(
        description = "The requirement's key: `R-ENT-1` in this project, `W-ORCH-1` in this \
                       workspace, or `api:R-ENT-1` and `@shop:W-ORCH-1` by project."
    )]
    key: String,
}

/// Advertised to every session (plan D1): a fresh chat has a project and so a reach.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "requirement_read",
    description: "Reads one requirement by key: its text, parent and refinements, and every item \
                  citing it with the citation's kind.",
    schema: schema_of::<ReadArgs>,
    advertised: |_, _| true,
};

/// `{"key", "project", "state", "priority", "version", "body", "rationale", "refines"?,
/// "refinements", "citations", "citations_total"}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ReadArgs { key } = args(arguments)?;
    let session = ctx.session;
    let store = &session.store;
    let reach =
        WorkerStore::read_reach(store, session.scope.project_id, session.scope.workspace_id)
            .await
            .map_err(store_error)?;
    let view = requirement::requirement_read(store, &reach, &key)
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &view)
}
