//! `item_create` (MOD-112 M5, plan D9; ANA-36 §7.4 rules 2-5, 11): proposes a new item as a
//! draft a person accepts or rejects.
//!
//! An agent never mints an item (rule 2): the call writes one pending `item_draft` row through
//! [`DraftStore::propose_draft`], under the session's fence (I-3), proposed by the session's step
//! and so its run. The target is a project of the session's reach (rule 4; the run's own project
//! when omitted) and one of that project's kinds, named by prefix or name. Title and body are
//! scrubbed first, fail closed (I-5), then capped as the table caps them. The answer is the
//! draft's `draft:<n>` reference (rule 5), which documents and notes may cite; the draft stays off
//! every item read, prompt and index until a person accepts it (rule 3). The tool needs no
//! approval of its own (rule 11): a person decides on the draft itself.

use htui_core::model::{DRAFT_BODY_MAX, DRAFT_TITLE_MAX, DraftId, NewDraft};
use htui_core::store::{DraftStore, WorkerHost, WorkerStore};
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, schema_of, scrubbed, store_error};

// The proposing run and step are the scope's (I-1): a `run_id`, an `item_id` or a `step` is
// refused. A plain comment, not a doc: schemars would hand a doc to the agent as the schema's
// description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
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
        description = "The target project of this workspace by slug: `api`, or `@shop` for \
                       workspace `shop`'s own items; this run's project when omitted."
    )]
    #[serde(default)]
    project: Option<String>,
}

/// Advertised when the scope has an item, as `note_add` is (plan D9): a draft needs a proposing
/// item, and a fresh chat has a person at hand to create items.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "item_create",
    description: "Proposes a new item as a draft a person accepts or rejects; answers the draft's \
                  `draft:<n>` reference, which documents and notes may cite.",
    schema: schema_of::<CreateArgs>,
    advertised: |scope, _| scope.item_id.is_some(),
};

/// `{"draft": "draft:7", "draft_id", "project", "kind", "title", "status": "pending"}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let CreateArgs {
        title,
        body,
        kind,
        project,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let target = match project.as_deref() {
        None => reach.projects.first(),
        Some(slug) => reach.projects.iter().find(|known| known.slug == slug),
    };
    let Some(target) = target else {
        return Err(ToolError(format!(
            "out of scope: project {} is not in this workspace",
            project.unwrap_or_default()
        )));
    };
    let kinds = WorkerStore::item_kinds(store, target.id)
        .await
        .map_err(store_error)?;
    let wanted = kind.to_lowercase();
    let Some(chosen) = kinds
        .iter()
        .find(|known| known.prefix.to_lowercase() == wanted || known.name.to_lowercase() == wanted)
    else {
        let names: Vec<String> = kinds
            .iter()
            .map(|known| format!("{} ({})", known.prefix, known.name))
            .collect();
        return Err(ToolError(format!(
            "invalid arguments: {} has no kind {kind}; its kinds: {}",
            target.slug,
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
    let draft = DraftStore::propose_draft(
        store,
        scope.fence,
        NewDraft {
            id: DraftId::new(),
            project_id: target.id,
            kind_id: chosen.id,
            title: title.to_owned(),
            body,
            step: scope.step_id,
        },
    )
    .await
    .map_err(store_error)?;
    Ok(json!({
        "draft": draft.reference().to_string(),
        "draft_id": draft.id,
        "project": target.slug,
        "kind": chosen.prefix,
        "title": draft.title,
        "status": draft.status,
    }))
}
