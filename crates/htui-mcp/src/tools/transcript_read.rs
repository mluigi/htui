//! `transcript_read` (MOD-112 M2, plan D1, D10, D11): the transcript tail of one step of the
//! session's own item.
//!
//! `step` is a step id `item_read`'s runs print; a step of any other item reads as no step of
//! this one (`out of scope`, ANA-36 Q11, `R-PRM-1`): other items' transcripts never come through
//! this tool. The tail holds the prompt, follow-up, reply and plan events only, newest last,
//! each with the `role` that wrote it (`R-ID-6`), and pages backwards with a `before:<seq>`
//! cursor. [`htui_core::reads::transcript::transcript_read`] assembles the page; events were
//! scrubbed at capture and the answer is scrubbed again leaf by leaf (plan D11). No reach is
//! read: the item is the scope's.

use htui_core::reads::transcript;
use htui_core::store::WorkerHost;
use serde_json::Value;

use super::{Ctx, ToolDef, ToolError, ToolResult, args, read_refusal, schema_of, scrubbed_read};

// The item is the scope's (I-1): an `item_id` or a `run_id` is refused. A plain comment, not a
// doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    #[schemars(description = "A step `id` of this item's runs, as `item_read` lists them.")]
    step: String,
    #[schemars(description = "The previous answer's `next_cursor`, for the older events.")]
    #[serde(default)]
    cursor: Option<String>,
}

/// Advertised to a session with an item (plan D1, D10): a fresh chat has no steps of its own.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "transcript_read",
    description: "Reads the newest prompt, follow-up, reply and plan events of one step of this \
                  session's item (a step `id` from `item_read`), older ones with `cursor`.",
    schema: schema_of::<ReadArgs>,
    advertised: |scope, _| scope.item_id.is_some(),
};

/// `{"step", "phase", "attempt", "fanout", "status", "agent"?, "events": [{"seq", "turn",
/// "kind", "role", "text", "truncated"?}…], "next_cursor"?}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ReadArgs { step, cursor } = args(arguments)?;
    let session = ctx.session;
    // Advertised only with an item; answered defensively all the same.
    let Some(item) = session.scope.item_id else {
        return Err(ToolError(
            "invalid arguments: this session has no item".to_owned(),
        ));
    };
    let page = transcript::transcript_read(&session.store, item, &step, cursor.as_deref())
        .await
        .map_err(read_refusal)?;
    scrubbed_read(session.scrubber.as_ref(), &page)
}
