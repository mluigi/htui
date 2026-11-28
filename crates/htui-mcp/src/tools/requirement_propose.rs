//! `requirement_propose` (MOD-118 M4, plan D6; ANA-36 §5 #15; `R-AGT-8`): proposes a change to
//! the requirements as a draft a person accepts or rejects. Four kinds: **new** (under a scope,
//! optionally refining a requirement), **amend** (body, rationale or priority of a requirement,
//! against the version the agent read), **withdraw**, and **split** (new project requirements
//! refining a workspace one).
//!
//! An agent never edits a requirement (`R-AGT-8`): the call writes one pending requirement draft
//! through [`DraftStore::propose_requirement_draft`], under the session's fence (I-3), proposed
//! by the session's step and so its run. Every text is scrubbed first, fail closed (I-5), then
//! [`proposal`] checks the call in its fixed order, one sentence per refusal, and the store's own
//! checks (the run's cap, the fence) come last. The answer is the draft's `draft:<n>` reference,
//! the item drafts' number space; the draft stays off every read, prompt, index and status move
//! but the proposing run's own `item_read` until a person decides it (`R-ID-6`). The tool needs
//! no approval of its own: a person decides on the draft itself.
//!
//! MOD-136 M4 S4: a workspace coordinator's turn proposes too, a `new` or a `split` over the
//! workspace's reach (its parts each in a project of the workspace, never its scope row); the
//! store refuses its `amend` and `withdraw` (`coordinator_amend_needs_an_item`), which it makes
//! through `citation_propose` of an item.

use htui_core::model::{CoordinatorOwner, DraftId, RequirementDraftOp};
use htui_core::reads::requirement_propose::{Proposal, ProposalPart, ProposeRefusal, proposal};
use htui_core::store::{DraftStore, WorkerHost, WorkerStore};
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, schema_of, scrubbed, store_error};

// The proposing run and step are the scope's (I-1): a `run_id`, an `item_id` or a `step` is
// refused. A plain comment, not a doc: schemars would hand a doc to the agent as the schema's
// description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProposeArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "What the proposal does: `new` writes a requirement, `amend` changes the \
                       body, rationale or priority of one, `withdraw` retires one, `split` \
                       refines a workspace requirement with new project requirements."
    )]
    kind: String,
    #[schemars(
        description = "Why the change is proposed, at most 2048 bytes; the person deciding reads \
                       it first."
    )]
    why: String,
    #[schemars(
        description = "The requirement an `amend` or `withdraw` changes, or a `split` splits: \
                       `R-ENT-1` in this project, `W-ORCH-1` in this workspace, or \
                       `api:R-ENT-1` and `@shop:W-ORCH-1` by project."
    )]
    #[serde(default)]
    key: Option<String>,
    #[schemars(
        description = "The version of `key` as requirement_read answered it, for an `amend` or a \
                       `withdraw`; a newer one is refused."
    )]
    #[serde(default)]
    version: Option<i32>,
    #[schemars(
        description = "A `new`'s scope, by slug: `api`, or `@shop` for workspace `shop`'s own \
                       requirements; this run's project when omitted."
    )]
    #[serde(default)]
    scope: Option<String>,
    #[schemars(
        description = "A `new`'s area code in its scope, such as `ENT`; omitted, it takes the \
                       area of the requirement it refines in the same scope."
    )]
    #[serde(default)]
    area: Option<String>,
    #[schemars(
        description = "The requirement a `new` refines, by key as `key` is written: nested under \
                       it in the same scope, or a project requirement refining a workspace one."
    )]
    #[serde(default)]
    refines: Option<String>,
    #[schemars(description = "A `new`'s body, or an `amend`'s new body, at most 16384 bytes.")]
    #[serde(default)]
    body: Option<String>,
    #[schemars(
        description = "A `new`'s rationale, or an `amend`'s new rationale (empty clears it), at \
                       most 16384 bytes."
    )]
    #[serde(default)]
    rationale: Option<String>,
    #[schemars(
        description = "A `new`'s priority, or an `amend`'s new priority: `must` or `later`; \
                       `must` for a `new` when omitted."
    )]
    #[serde(default)]
    priority: Option<String>,
    #[schemars(
        description = "A `split`'s new project requirements, one to eight, each in a project of \
                       the workspace (never its scope row)."
    )]
    #[serde(default)]
    parts: Option<Vec<PartArgs>>,
}

// One new requirement of a `split`, inlined so the schema carries no `$ref` (as `item_link`'s
// `DocumentArg` is); a plain comment for the reason above.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct PartArgs {
    #[schemars(description = "The project the requirement lives in, by slug.")]
    project: String,
    #[schemars(description = "The area code in that project.")]
    area: String,
    #[schemars(description = "The requirement's body, at most 16384 bytes.")]
    body: String,
    #[schemars(description = "The requirement's rationale; empty when omitted.")]
    #[serde(default)]
    rationale: Option<String>,
    #[schemars(description = "`must` or `later`; `must` when omitted.")]
    #[serde(default)]
    priority: Option<String>,
}

/// Advertised when the scope has an item, as `item_create` is (plan D6): a draft needs a
/// proposing item, and a fresh chat has a person at hand to edit the requirements. MOD-136 M4 S4:
/// also to a workspace coordinator's turn, whose reach is the workspace's: it proposes a `new`
/// or a `split` (the store refuses its `amend` and `withdraw`); a project coordinator is not
/// offered it.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "requirement_propose",
    description: "Proposes a requirement change \u{2014} new, amend, withdraw or split \u{2014} as \
                  a draft a person accepts or rejects; answers the draft's `draft:<n>` \
                  reference. Read the requirement with requirement_read first: amend and \
                  withdraw name its version.",
    schema: schema_of::<ProposeArgs>,
    advertised: |scope, _| {
        scope.item_id.is_some()
            || matches!(scope.coordinator, Some(CoordinatorOwner::Workspace { .. }))
    },
};

/// A proposal's refusal as the agent reads it: its own prefix, or the store's wording.
fn propose_refusal(refusal: ProposeRefusal) -> ToolError {
    match refusal {
        ProposeRefusal::Store(err) => store_error(err),
        other @ (ProposeRefusal::Invalid(_)
        | ProposeRefusal::OutOfScope(_)
        | ProposeRefusal::Refused(_)) => ToolError(other.to_string()),
    }
}

/// `{"draft": "draft:9", "draft_id", "kind", "status": "pending", "scope", "key"?, "version"?,
/// "parts"?: [{"project", "area"}]}`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ProposeArgs {
        kind,
        why,
        key,
        version,
        scope: scope_slug,
        area,
        refines,
        body,
        rationale,
        priority,
        parts,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let mut ask = Proposal {
        kind,
        why,
        key,
        version,
        scope: scope_slug,
        area,
        refines,
        body,
        rationale,
        priority,
        parts: parts.map(|parts| {
            parts
                .into_iter()
                .map(|part| ProposalPart {
                    project: part.project,
                    area: part.area,
                    body: part.body,
                    rationale: part.rationale,
                    priority: part.priority,
                })
                .collect()
        }),
    };
    // The arguments first, so a malformed call is told so before any text is scrubbed.
    ask.check_arguments().map_err(propose_refusal)?;
    for text in ask.texts_mut() {
        *text = scrubbed(session.scrubber.as_ref(), std::mem::take(text))?;
    }
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let mut new = proposal(store, &reach, ask)
        .await
        .map_err(propose_refusal)?;
    new.id = DraftId::new();
    new.step = scope.step_id;
    let draft = DraftStore::propose_requirement_draft(store, scope.fence, new)
        .await
        .map_err(store_error)?;

    let slug = |project| reach.slug(project).unwrap_or_default();
    let mut answer = json!({
        "draft": draft.reference().to_string(),
        "draft_id": draft.id,
        "kind": draft.op,
        "status": draft.status,
        "scope": slug(draft.project_id),
    });
    // What an `amend`, a `withdraw` or a `split` is about, as `requirement_read` takes it. The
    // draft is written: a failed read here leaves the key out rather than refuses the call, which
    // an agent would retry into a second draft.
    if draft.op != RequirementDraftOp::New
        && let Some(target) = draft.target_id
        && let Ok(Some(row)) = WorkerStore::requirement(store, target).await
    {
        answer["key"] = json!(reach.canonical_key(row.project_id, slug(row.project_id), &row.key));
    }
    if let Some(version) = draft.base_version {
        answer["version"] = json!(version);
    }
    if !draft.parts.is_empty() {
        answer["parts"] = draft
            .parts
            .iter()
            .map(|part| json!({"project": slug(part.project_id), "area": part.area_code}))
            .collect();
    }
    Ok(answer)
}
