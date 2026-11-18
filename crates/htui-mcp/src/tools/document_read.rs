//! `document_read` (MOD-112 M2, plan D1, D4-D6, D11): reads a document of the session's
//! workspace.
//!
//! `owner` is an item key (`FEAT-12`, `slug:KEY`, `@ws:KEY`) or a slug of the reach, which names
//! that project's own documents (R-ENT-12, MOD-147 D2); omitted, it is the session's item. These
//! are `item_read`'s `document_links` fields (`owner`, `doc_kind`, `version`), so a link is
//! followed by passing them back. Without `kind` the owner's kinds are listed; with one, a
//! version (the latest when omitted) reads as its outline of headings, the body inline when
//! short; `section` names one heading's section, read in pages behind a cursor that pins its
//! version; an outline cut at its cap names `outline_next`, which `outline_from` takes to go on.
//! [`htui_core::reads::document::document_read`] assembles the answer; a page is withheld when a
//! secret runs across its edge with a neighbouring page
//! ([`htui_core::reads::document::SectionPage::withhold_split_secrets`]), and the answer is
//! scrubbed leaf by leaf (plan D11).

use htui_core::reads::document::{self, DocumentQuery, DocumentRead};
use htui_core::store::{WorkerHost, WorkerStore};
use serde_json::Value;

use super::{Ctx, ToolDef, ToolResult, args, read_refusal, schema_of, scrubbed_read, store_error};

// The reach is the scope's (I-1): a `run_id`, an `item_id` or a `project` is refused. A plain
// comment, not a doc: schemars would hand a doc to the agent as the schema's description.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    #[schemars(
        description = "Whose document: an item key (`FEAT-12`, `api:FEAT-12`, `@shop:WS-1`) or a \
                       project's slug (`api`, `@shop`) for its own documents; this step's item \
                       when omitted."
    )]
    #[serde(default)]
    owner: Option<String>,
    #[schemars(
        description = "The document kind (`plan`, `prd`, ...); the owner's kinds are listed when \
                       omitted."
    )]
    #[serde(default)]
    kind: Option<String>,
    #[schemars(description = "The version to read; the latest when omitted.")]
    #[serde(default)]
    #[schemars(range(min = 1))]
    version: Option<i32>,
    #[schemars(
        description = "A section `id` from the outline, to read that section; the outline when \
                       omitted."
    )]
    #[serde(default)]
    section: Option<String>,
    #[schemars(
        description = "A previous page's `next_cursor`, for the rest of its section in the same \
                       version."
    )]
    #[serde(default)]
    cursor: Option<String>,
    #[schemars(
        description = "A cut outline's `outline_next`, with the same `version`: the outline goes \
                       on after that section."
    )]
    #[serde(default)]
    outline_from: Option<String>,
}

/// Advertised to every session (plan D1): a fresh chat names an owner.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "document_read",
    description: "Reads a document of this session's workspace (an item's, or a project's own by \
                  its slug): without `section` its outline of headings, then one section by id, \
                  paged with `cursor`.",
    schema: schema_of::<ReadArgs>,
    advertised: |_, _| true,
};

/// The owner's kinds (`{"owner", "documents", "kinds_truncated"?}`), a version's outline
/// (`owner`, `kind`, `version`, `latest`, `title`, `author`, `bytes`, `outline`,
/// `outline_truncated`?, `outline_next`?, `body`?) or a page of a section (`owner`, `kind`,
/// `version`, `section`, `title`, `text`, `next_cursor`?).
pub(crate) async fn call<H: WorkerHost>(ctx: Ctx<'_, H>, arguments: Value) -> ToolResult {
    let ReadArgs {
        owner,
        kind,
        version,
        section,
        cursor,
        outline_from,
    } = args(arguments)?;
    let session = ctx.session;
    let scope = &session.scope;
    let store = &session.store;
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let query = DocumentQuery {
        owner,
        kind,
        version,
        section,
        cursor,
        outline_from,
    };
    let mut read = document::document_read(store, &reach, scope.item_id, &query)
        .await
        .map_err(read_refusal)?;
    if let DocumentRead::Page(page) = &mut read {
        page.withhold_split_secrets(session.scrubber.as_ref());
    }
    scrubbed_read(session.scrubber.as_ref(), &read)
}
