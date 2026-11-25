//! `item_status` (MOD-154 D5; MOD-11 M2, blueprint §7.2): proposes a typed status request, never
//! a status move (I-4).
//!
//! The agent names the status (`open`, `blocked` or `closed`) it believes the item has reached,
//! why, and optionally a `resolution` with `closed`; the call writes one pending `status_request`
//! row through [`DraftStore::propose_status_request`], under the session's fence (I-3), without
//! writing any `item_note`. `reason` is scrubbed first, fail closed (I-5), then trimmed and
//! checked against empty, NUL, and [`STATUS_REQUEST_REASON_MAX`]. `item.status` is moved by a
//! person or close-out elsewhere, never here (R-ENT-8, ANA-2 risk 11).

use htui_core::model::{
    NewStatusRequest, Resolution, STATUS_REQUEST_REASON_MAX, Status, StatusRequestId,
};
use htui_core::store::{DraftStore, WorkerHost};
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, schema_of, scrubbed, store_error};

// The item is the scope's (I-1): a `run_id` or an `item_id` is refused. `Status` and
// `Resolution` decode through their `str_enum!` serde names, so an unknown one is
// `invalid arguments: unknown variant …`. A plain comment, not a doc: schemars would hand a doc
// to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusArgs {
    /// The status the item should move to.
    #[schemars(schema_with = "status_schema")]
    status: Status,
    /// Why: one line a human reads before deciding.
    reason: String,
    /// Why the item closed; only with status `closed`.
    #[serde(default)]
    #[schemars(schema_with = "resolution_schema")]
    resolution: Option<Resolution>,
}

/// `{"type": "string", "enum": [<every status>]}`: `open`, `blocked`, `closed` (MOD-144; progress is
/// the latest run's, never a status to ask for).
fn status_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = Status::ALL.iter().map(|status| status.as_str()).collect();
    schemars::json_schema!({"type": "string", "enum": names})
}

/// `{"type": ["string", "null"], "enum": [<every resolution>, null]}`: optional, `null` when
/// absent (the `default` schemars adds for `#[serde(default)]`).
fn resolution_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut names: Vec<Value> = Resolution::ALL
        .iter()
        .map(|resolution| Value::from(resolution.as_str()))
        .collect();
    names.push(Value::Null);
    schemars::json_schema!({"type": ["string", "null"], "enum": names})
}

/// Advertised when the scope has an item.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "item_status",
    description: "Proposes setting this step's item to open, blocked or closed as a typed status \
                  request a person accepts or rejects; never moves the status itself.",
    schema: schema_of::<StatusArgs>,
    advertised: |scope, _| scope.item_id.is_some(),
};

/// `{"request_id": "<uuid>", "requested_status": "<status>", "status": "pending"}`, plus
/// `"resolution": "<res>"` when `resolution` is `Some`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let StatusArgs {
        status,
        reason,
        resolution,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let reason = scrubbed(session.scrubber.as_ref(), reason)?;
    if resolution.is_some() && status != Status::Closed {
        return Err(ToolError(
            "refused: a resolution goes with closed only".to_owned(),
        ));
    }
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(ToolError("invalid arguments: reason is empty".to_owned()));
    }
    if reason.contains('\0') {
        return Err(ToolError(
            "invalid arguments: reason may not contain NUL".to_owned(),
        ));
    }
    if reason.len() > STATUS_REQUEST_REASON_MAX {
        return Err(ToolError(format!(
            "refused: reason is {} bytes, the limit is {STATUS_REQUEST_REASON_MAX}",
            reason.len()
        )));
    }
    let req = DraftStore::propose_status_request(
        &session.store,
        scope.fence,
        NewStatusRequest {
            id: StatusRequestId::new(),
            requested_status: status,
            resolution,
            reason: reason.to_owned(),
            step: scope.step_id,
        },
    )
    .await
    .map_err(store_error)?;
    let mut answer = json!({
        "request_id": req.id,
        "requested_status": req.requested_status,
        "status": req.status,
    });
    if let Some(resolution) = req.resolution {
        answer["resolution"] = json!(resolution);
    }
    Ok(answer)
}
