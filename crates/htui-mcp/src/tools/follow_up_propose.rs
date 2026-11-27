//! `follow_up_propose` (MOD-136 M2 S4, S7): a coordinator's turn proposes a follow-up item for an
//! item below it, as a draft a person accepts on that item's close-out checklist or from the
//! waiting list.
//!
//! The call is `item_create`'s for another item: it writes one pending `item_draft` row through
//! [`DraftStore::propose_follow_up`], under the session's fence (I-3), proposed by the session's
//! step and so its run. The `for` item is named by key and must be below the coordinator
//! ([`htui_core::reads::coordinator::resolve_below`]); the target project is that item's, or the
//! `project` the call names when it is below too. The kind is one of the target project's, named by
//! prefix or name. Title and body are scrubbed first, fail closed (I-5), then capped as the table
//! caps them. The draft stays off every item read, prompt and index until a person accepts it
//! (`R-ID-6`). The tool needs no approval of its own: a person decides on the draft itself.

use htui_core::model::{DRAFT_BODY_MAX, DRAFT_TITLE_MAX, DraftId, NewDraft};
use htui_core::reads::coordinator::projects_below;
use htui_core::store::{DraftStore, WorkerHost, WorkerStore};
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, below, schema_of, scrubbed, store_error};

// The proposing run and step are the scope's (I-1): a `run_id`, an `item_id` or a `step` is
// refused. A plain comment, not a doc: schemars would hand a doc to the agent as the schema's
// description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct FollowUpArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The item this follow-up is for, by key: `FEAT-1`, or `api:FEAT-1` by project; \
                       it must be below this coordinator."
    )]
    #[serde(rename = "for")]
    for_item: String,
    #[schemars(description = "The proposed item's title, at most 256 bytes.")]
    title: String,
    #[schemars(description = "The proposed item's body, at most 16384 bytes; empty when omitted.")]
    #[serde(default)]
    body: String,
    #[schemars(
        description = "The item kind, by prefix (`FEAT`) or name (`feature`), in any case; one of \
                       the target project's kinds."
    )]
    kind: String,
    #[schemars(
        description = "The target project by slug, below this coordinator; the project of the \
                       `for` item when omitted."
    )]
    #[serde(default)]
    project: Option<String>,
}

/// Advertised to a coordinator turn alone.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "follow_up_propose",
    description: "Proposes a follow-up item for an item below this coordinator, as a draft a person accepts on that item's close-out checklist or the waiting list.",
    schema: schema_of::<FollowUpArgs>,
    advertised: |scope, _| scope.coordinator.is_some(),
};

/// `{"draft": "draft:7", "draft_id", "for", "project", "kind", "title", "status": "pending"}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let FollowUpArgs {
        for_item,
        title,
        body,
        kind,
        project,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let target = below(store, scope, DEF.name, &for_item).await?;
    let (reach, owner) = (&target.reach, target.owner);
    let chosen = match project.as_deref() {
        None => reach
            .projects
            .iter()
            .find(|known| known.id == target.item.project_id),
        Some(slug) => reach.projects.iter().find(|known| known.slug == slug),
    };
    let Some(chosen) = chosen else {
        return Err(ToolError(format!(
            "out of scope: project {} is not in this workspace",
            project.unwrap_or_default()
        )));
    };
    if !projects_below(owner).contains(&chosen.id) {
        return Err(ToolError(format!(
            "out of scope: project {} is not below the {} coordinator",
            chosen.slug,
            reach.slug(owner.project()).unwrap_or_default()
        )));
    }
    let kinds = WorkerStore::item_kinds(store, chosen.id)
        .await
        .map_err(store_error)?;
    let wanted = kind.to_lowercase();
    let Some(picked) = kinds
        .iter()
        .find(|known| known.prefix.to_lowercase() == wanted || known.name.to_lowercase() == wanted)
    else {
        let names: Vec<String> = kinds
            .iter()
            .map(|known| format!("{} ({})", known.prefix, known.name))
            .collect();
        return Err(ToolError(format!(
            "invalid arguments: {} has no kind {kind}; its kinds: {}",
            chosen.slug,
            names.join(", ")
        )));
    };
    let title = scrubbed(session.scrubber.as_ref(), title)?;
    let body = scrubbed(session.scrubber.as_ref(), body)?;
    // The store trims the title; its cap is on what it stores.
    let title = title.trim();
    if title.len() > DRAFT_TITLE_MAX {
        return Err(ToolError(format!(
            "refused: title is {} bytes, the limit is {DRAFT_TITLE_MAX}",
            title.len()
        )));
    }
    if body.len() > DRAFT_BODY_MAX {
        return Err(ToolError(format!(
            "refused: body is {} bytes, the limit is {DRAFT_BODY_MAX}",
            body.len()
        )));
    }
    let draft = DraftStore::propose_follow_up(
        store,
        scope.fence,
        NewDraft {
            id: DraftId::new(),
            project_id: chosen.id,
            kind_id: picked.id,
            title: title.to_owned(),
            body,
            step: scope.step_id,
        },
        target.item.id,
    )
    .await
    .map_err(store_error)?;
    Ok(json!({
        "draft": draft.reference().to_string(),
        "draft_id": draft.id,
        "for": target.key,
        "project": chosen.slug,
        "kind": picked.prefix,
        "title": draft.title,
        "status": draft.status,
    }))
}
