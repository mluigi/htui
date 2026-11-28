//! `resolution_propose` (MOD-136 M2 S4, S7): a coordinator's turn proposes how an item below it
//! should close, as a status request its close-out checklist shows as the proposed resolution.
//!
//! The call is `item_status`'s for another item: it writes one pending `status_request` row on the
//! `for` item through [`DraftStore::propose_resolution`], under the session's fence (I-3). Only a
//! resolution is expressible, so the requested status is always `closed`: `open` and `blocked`
//! are not arguments. `reason` is scrubbed first, fail closed (I-5), then trimmed and capped as the
//! table caps it; the store checks the rest. The request moves no status: a person decides it at
//! the item's close-out, which settles it as it settles any (`R-ENT-8`).

use htui_core::model::{
    NewStatusRequest, Resolution, STATUS_REQUEST_REASON_MAX, Status, StatusRequestId,
};
use htui_core::store::{DraftStore, WorkerHost};
use serde_json::{Value, json};

use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, below, non_blank, schema_of, scrubbed, store_error,
};

// The proposing run and step are the scope's (I-1): a `run_id` or a `status` is refused.
// `Resolution` decodes through its `str_enum!` serde names, so an unknown one is `invalid
// arguments: unknown variant …`. A plain comment, not a doc: schemars would hand a doc to the
// agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ResolutionArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The item to close, by key: `FEAT-1`, or `api:FEAT-1` by project; it must be \
                       below this coordinator."
    )]
    #[serde(rename = "for")]
    for_item: String,
    #[schemars(schema_with = "resolution_schema")]
    resolution: Resolution,
    #[schemars(
        description = "Why the item should close this way, at most 2048 bytes; the person deciding \
                       reads it first."
    )]
    reason: String,
}

/// `{"type": "string", "enum": [<every resolution>], "description": …}`.
fn resolution_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = Resolution::ALL
        .iter()
        .map(|resolution| resolution.as_str())
        .collect();
    schemars::json_schema!({
        "type": "string",
        "enum": names,
        "description": "How the item should close."
    })
}

/// Advertised to a coordinator turn alone.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "resolution_propose",
    description: "Proposes how an item below this coordinator should close, as a status request its close-out checklist shows as the proposed resolution.",
    schema: schema_of::<ResolutionArgs>,
    advertised: |scope, _| scope.coordinator.is_some(),
};

/// `{"request_id": "<uuid>", "for": "<key>", "resolution": "<res>", "status": "pending"}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ResolutionArgs {
        for_item,
        resolution,
        reason,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let target = below(store, scope, DEF.name, &for_item).await?;
    let reason = scrubbed(session.scrubber.as_ref(), reason)?;
    // A blank or NUL reason is refused here in `item_status`'s words; the cap is on what the store
    // stores.
    let reason = non_blank("reason", &reason)?;
    if reason.len() > STATUS_REQUEST_REASON_MAX {
        return Err(ToolError(format!(
            "refused: reason is {} bytes, the limit is {STATUS_REQUEST_REASON_MAX}",
            reason.len()
        )));
    }
    let request = DraftStore::propose_resolution(
        store,
        scope.fence,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: Status::Closed,
            resolution: Some(resolution),
            reason: reason.to_owned(),
            step: scope.step_id,
        },
        target.item.id,
    )
    .await
    .map_err(store_error)?;
    Ok(json!({
        "request_id": request.id,
        "for": target.key,
        "resolution": resolution,
        "status": request.status,
    }))
}
