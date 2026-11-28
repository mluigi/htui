//! `citation_propose` (MOD-136 M2 S4, S7): a coordinator's turn proposes, for a person to decide at
//! the close-out of an item below it, to re-confirm one of that item's **suspect** requirement
//! citations or to amend the requirement.
//!
//! The call writes one pending `citation_proposal` row through
//! [`DraftStore::propose_citation`], under the session's fence (I-3); an `amend` writes the
//! requirement draft it points at in the same write. The person's re-confirm stays the only write
//! to a citation: the proposal is shown on the checklist, never applied (`R-ID-6`). The requirement is
//! named by key ([`resolve_requirement`]) and `version` is the head the agent read; the store checks
//! that the citation is live and suspect, that the version is still the head and that the amend
//! fits the action. Every text is scrubbed first, fail closed (I-5), then capped as the tables cap
//! it. The tool needs no approval of its own: a person decides on the checklist.

use htui_core::model::{
    CITATION_PROPOSAL_RATIONALE_MAX, CitationAction, CitationAmend, CitationKind,
    CitationProposalId, DraftId, NewCitationProposal, Priority, REQUIREMENT_DRAFT_TEXT_MAX,
};
use htui_core::reads::requirement::resolve_requirement;
use htui_core::store::{DraftStore, WorkerHost};
use serde_json::{Value, json};

use super::{
    Ctx, ToolDef, ToolError, ToolResult, args, below, non_blank, read_refusal, schema_of, scrubbed,
    store_error,
};

// The proposing run and step are the scope's (I-1): a `run_id` or a `step` is refused.
// `CitationKind`, `CitationAction` and `Priority` decode through their `str_enum!` serde names,
// so an unknown one is `invalid arguments: unknown variant …`. A plain comment, not a doc:
// schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CitationArgs {
    // An attribute, not a doc: a doc wrapped at 100 columns reaches the agent with a line break.
    #[schemars(
        description = "The item whose citation this is, by key: `FEAT-1`, or `api:FEAT-1` by \
                       project; it must be below this coordinator."
    )]
    #[serde(rename = "for")]
    for_item: String,
    #[schemars(
        description = "The cited requirement, by key: `R-ENT-1` in this project, `W-ORCH-1` in this \
                       workspace, or `api:R-ENT-1` and `@shop:W-ORCH-1` by project."
    )]
    requirement: String,
    #[schemars(schema_with = "kind_schema")]
    kind: CitationKind,
    #[schemars(
        description = "The version of the requirement as requirement_read answered it; a newer \
                       one is refused."
    )]
    version: i32,
    #[schemars(schema_with = "action_schema")]
    action: CitationAction,
    #[schemars(
        description = "Why the coordinator proposes this, at most 2048 bytes; the person deciding \
                       reads it first."
    )]
    rationale: String,
    #[schemars(
        description = "With action `amend`, and with it alone: the requirement's new body, rationale \
                       (empty clears it) or priority."
    )]
    #[serde(default)]
    amend: Option<AmendArgs>,
}

// The fields an `amend` changes, inlined so the schema carries no `$ref` (as `item_link`'s
// `DocumentArg` is); a plain comment for the reason above.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct AmendArgs {
    #[schemars(description = "The requirement's new body, at most 16384 bytes.")]
    #[serde(default)]
    body: Option<String>,
    #[schemars(
        description = "The requirement's new rationale, at most 16384 bytes; empty clears it."
    )]
    #[serde(default)]
    rationale: Option<String>,
    #[schemars(schema_with = "priority_schema")]
    #[serde(default)]
    priority: Option<Priority>,
}

/// `{"type": "string", "enum": [<every kind>]}`.
fn kind_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = CitationKind::ALL.iter().map(|kind| kind.as_str()).collect();
    schemars::json_schema!({
        "type": "string",
        "enum": names,
        "description": "How the item cites the requirement."
    })
}

/// `{"type": "string", "enum": ["reconfirm", "amend"]}`.
fn action_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let names: Vec<&str> = CitationAction::ALL
        .iter()
        .map(|action| action.as_str())
        .collect();
    schemars::json_schema!({
        "type": "string",
        "enum": names,
        "description": "`reconfirm` keeps the requirement as it is; `amend` changes it, with `amend` naming the change."
    })
}

/// `{"type": ["string", "null"], "enum": [<every priority>, null]}`: optional, `null` when absent.
fn priority_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut names: Vec<Value> = Priority::ALL
        .iter()
        .map(|priority| Value::from(priority.as_str()))
        .collect();
    names.push(Value::Null);
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": names,
        "description": "The requirement's new priority.",
        "default": null
    })
}

/// Advertised to a coordinator turn alone.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "citation_propose",
    description: "Proposes re-confirming a suspect requirement citation of an item below this coordinator, or amending the requirement, for a person to decide at close-out.",
    schema: schema_of::<CitationArgs>,
    advertised: |scope, _| scope.coordinator.is_some(),
};

/// `text` scrubbed, then refused past `max` bytes (the store's cap), as `field` names it.
fn text(
    session_scrubber: &dyn htui_core::scrub::Scrubber,
    field: &str,
    text: String,
    max: usize,
) -> Result<String, ToolError> {
    let text = scrubbed(session_scrubber, text)?;
    if text.len() > max {
        return Err(ToolError(format!(
            "refused: {field} is {} bytes, the limit is {max}",
            text.len()
        )));
    }
    Ok(text)
}

/// `{"proposal_id", "for", "requirement", "kind", "action", "draft"?, "status": "pending"}`; `draft`
/// is an amend's requirement draft, `draft:<n>`.
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let CitationArgs {
        for_item,
        requirement,
        kind,
        version,
        action,
        rationale,
        amend,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let scrubber = session.scrubber.as_ref();
    // A blank or NUL rationale is refused here in `item_status`'s words; the cap is on what the
    // store stores.
    let rationale = scrubbed(scrubber, rationale)?;
    let rationale = non_blank("rationale", &rationale)?;
    if rationale.len() > CITATION_PROPOSAL_RATIONALE_MAX {
        return Err(ToolError(format!(
            "refused: rationale is {} bytes, the limit is {CITATION_PROPOSAL_RATIONALE_MAX}",
            rationale.len()
        )));
    }
    // An amend's fields are the new requirement text: kept as written, the store judging them.
    let amend = amend
        .map(|fields| -> Result<(DraftId, CitationAmend), ToolError> {
            let AmendArgs {
                body,
                rationale,
                priority,
            } = fields;
            Ok((
                DraftId::new(),
                CitationAmend {
                    body: body
                        .map(|body| text(scrubber, "body", body, REQUIREMENT_DRAFT_TEXT_MAX))
                        .transpose()?,
                    rationale: rationale
                        .map(|why| text(scrubber, "rationale", why, REQUIREMENT_DRAFT_TEXT_MAX))
                        .transpose()?,
                    priority,
                },
            ))
        })
        .transpose()?;
    let target = below(store, scope, DEF.name, &for_item).await?;
    let cited = resolve_requirement(store, &target.reach, &requirement)
        .await
        .map_err(read_refusal)?;
    let proposal = DraftStore::propose_citation(
        store,
        scope.fence,
        NewCitationProposal {
            id: CitationProposalId::new(),
            item: target.item.id,
            requirement: cited.id,
            kind,
            version_seen: version,
            action,
            amend,
            rationale: rationale.to_owned(),
            step: scope.step_id,
        },
    )
    .await
    .map_err(store_error)?;
    let mut answer = json!({
        "proposal_id": proposal.id,
        "for": target.key,
        "requirement": cited.key,
        "kind": proposal.kind,
        "action": proposal.action,
        "status": proposal.status,
    });
    if let Some(draft) = proposal.requirement_draft {
        answer["draft"] = json!(draft.to_string());
    }
    Ok(answer)
}
