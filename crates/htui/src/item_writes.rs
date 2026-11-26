//! The Backlog's item writes (MOD-13 milestone 2): the read that opens the item form, a mint and an
//! edit of the seven `version`-covered spec columns (ANA-9 §4.2). The [`crate::requirements`]
//! shape: one module, one [`serve`], one or-arm in [`crate::store_worker`].
//!
//! **Offline is refused here, and that is the gate** (D2). All six requests take
//! [`Backend::writer`] before they read anything, and answer `Unreachable(DATABASE_UNREACHABLE)`
//! without one, the form's read included, so an offline box never opens a form. The Backlog has no
//! `writable` flag of its own; no view can get past a refusal the worker gives.
//!
//! **The form's read goes through the writer** (D3): `item_kinds`, `step_graphs` and `repos` are
//! `WriteStore` reads. [`ItemFormContext`] carries the project's kinds, its step graphs minus the
//! per-item override clones (A3), its repos, and for an edit the item read fresh, whose `version`
//! is the compare-and-set token the form saves at.
//!
//! **The validator is the authority here** (D4): both writes re-read the catalogue and run
//! [`item_spec::check_spec`] or [`item_spec::check_changes`], the functions the form called for its
//! early feedback, so the two give the same sentence. A refusal is a [`StoreError::Constraint`]
//! through [`SpecError`]'s `Display`. An edit with no change is refused before anything is written
//! (D5), because both stores bump `version` on an all-`None` patch.
//!
//! **A stale edit is never written over the head** (milestone 2 D6). [`UpdateOutcome::Diverged`]
//! answers [`StoreReply::ItemDiverged`] with both sides and the catalogue just read (milestone 3
//! D7). The token is the request's own and nothing here moves it. The request carries its revision
//! reason (milestone 3 D6): `divergence_resolution` once the form is rebased on a head.
//!
//! **A mint's `Failed` is hedged unless it is a refusal** (D11, as amended by the maintainer's
//! §10.1): a COMMIT whose answer was lost comes back as `Failed`, and a retry would mint a second
//! item. [`mint_refused`] tells the tab which `Failed`s were given before the insert.
//!
//! **A draft is accepted as a mint** (MOD-112 M5 D12): `DraftForm` opens the same form on a
//! pending draft's target catalogue, `AcceptDraft` is checked as `MintItem` and answers the same
//! [`StoreReply::ItemWritten`], and its `Failed` is hedged the same way through
//! [`accept_refused`], which also knows a decided or unknown draft. `RejectDraft` answers
//! [`StoreReply::DraftRejected`].
//!
//! Redaction (A9, blueprint E6): `body` and `touched_paths` travel in
//! [`ItemSpec`](htui_core::model::ItemSpec) and [`SpecChanges`](htui_core::model::SpecChanges),
//! whose hand-written `Debug` prints their lengths only. No request carries a `NewItem` or an
//! `ItemPatch`, both of which derive `Debug` over the body. The replies' [`ItemFormContext`] and
//! [`ItemDivergence`] carry whole items, so their `Debug` is hand-written too (review L2).
//!
//! The worker fills the id ([`ItemId::new`]), the author and the box from [`Backend::this_user`]
//! and [`Backend::box_info`]; the render side never holds a `UserId` (`R-NF-3`).

use htui_core::model::item_spec::{self, NOTHING_TO_SAVE, SpecContext};
use htui_core::model::{
    AcceptDraft, Draft, DraftId, DraftStatus, Item, ItemId, ItemKind, ItemRevision, ProjectId,
    Repo, SpecError, StatusRequest, StatusRequestId, StepGraph,
};
use htui_core::store::draft::status_request_decided;
use htui_core::store::{
    DraftStore as _, ReadStore as _, Result, StoreError, UpdateOutcome, WriteStore as _,
    draft_decided,
};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::catalogue::WorkspaceNames;
use crate::store_worker::{StoreReply, StoreRequest};

/// The nine requests, in [`StoreRequest::name`] order. One list, so a name changed in one place
/// and not the other fails `request_names_match_the_name_arms`.
pub const REQUEST_NAMES: [&str; 9] = [
    "item_form",
    "mint_item",
    "edit_item",
    "draft_form",
    "accept_draft",
    "reject_draft",
    "status_request_form",
    "accept_status_request",
    "reject_status_request",
];

/// The read that opens the form; its `Failed` opens nothing.
pub const FORM_NAME: &str = REQUEST_NAMES[0];

/// The mint: its `Failed` is hedged unless [`mint_refused`] says it is a refusal (D11, §10.1).
pub const MINT_NAME: &str = REQUEST_NAMES[1];

/// The edit.
pub const EDIT_NAME: &str = REQUEST_NAMES[2];

/// MOD-112 M5 D12: the read that opens the form on a draft; its `Failed` opens nothing.
pub const DRAFT_FORM_NAME: &str = REQUEST_NAMES[3];

/// MOD-112 M5 D12: the accept, a mint: its `Failed` is hedged unless [`accept_refused`] says it
/// is a refusal.
pub const ACCEPT_NAME: &str = REQUEST_NAMES[4];

/// MOD-112 M5 D12: the reject.
pub const REJECT_NAME: &str = REQUEST_NAMES[5];

/// MOD-154 D8: the read that opens the status request review modal; its `Failed` opens nothing.
pub const STATUS_REQUEST_FORM_NAME: &str = REQUEST_NAMES[6];

/// MOD-154 D8: accepts a pending `open` or `blocked` status request.
pub const ACCEPT_STATUS_REQUEST_NAME: &str = REQUEST_NAMES[7];

/// MOD-154 D8: rejects a pending status request of any `requested_status`.
pub const REJECT_STATUS_REQUEST_NAME: &str = REQUEST_NAMES[8];

/// Whether `name` is one of this module's nine requests: the item form's three, the draft
/// form's three (MOD-112 M5 D12), and the status request's three (MOD-154 D8), so all their
/// failures reach the Backlog.
#[must_use]
pub fn is_item_request(name: &str) -> bool {
    REQUEST_NAMES.contains(&name)
}

/// The answer to `StoreRequest::ItemForm` (D3): one project's catalogue, read through the writer.
///
/// `Debug` is hand-written (review L2): see the impl.
#[derive(Clone, PartialEq)]
pub struct ItemFormContext {
    /// The project the form writes in.
    pub project: ProjectId,
    /// `item_kinds(project)`, store order (position, then prefix).
    pub kinds: Vec<ItemKind>,
    /// `usable_graphs(project)` minus `is_override` (A3, MOD-138 D12): the project's graphs,
    /// then each workspace's that holds it, then the library's.
    pub graphs: Vec<StepGraph>,
    /// `repos(project)`, name and `is_primary` included.
    pub repos: Vec<Repo>,
    /// The item, fresh, for an edit (its `version` is the compare-and-set token); `None` for new.
    pub item: Option<Item>,
    /// The row of `item`'s own `step_graph_id` when `graphs` lacks it: its override (A3), or
    /// (MOD-138 D12) a workspace graph it kept after the project left that workspace, which the
    /// picker labels by scope rather than as an override. `None` otherwise, and for a new item.
    pub item_graph: Option<StepGraph>,
    /// MOD-141 M3 D2: the workspace of every workspace graph in `graphs` and `item_graph`, so
    /// [`label`](Self::label) names it. Filled for the replies that reach the UI (the form's
    /// read and a divergence); empty in the catalogue a mint or an edit validates against.
    pub workspaces: WorkspaceNames,
}

impl ItemFormContext {
    /// What the validator checks a spec against: this catalogue.
    #[must_use]
    pub fn spec_context(&self) -> SpecContext<'_> {
        SpecContext {
            kinds: &self.kinds,
            graphs: &self.graphs,
            repos: &self.repos,
        }
    }

    /// MOD-141 M3 D1: how the graph picker and the divergence view name `graph`, through
    /// [`workspaces`](Self::workspaces) ([`WorkspaceNames::label`]).
    #[must_use]
    pub fn label(&self, graph: &StepGraph) -> String {
        self.workspaces.label(&graph.name, graph.scope)
    }
}

/// Ids, the key, the version and lengths, never the body or the paths (review L2): the rule of
/// `StoreRequest`'s doc (E6), since this struct rides in a [`StoreReply`]. The catalogue prints
/// as counts.
impl core::fmt::Debug for ItemFormContext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ItemFormContext")
            .field("project", &self.project)
            .field("kinds", &self.kinds.len())
            .field("graphs", &self.graphs.len())
            .field("repos", &self.repos.len())
            .field("item", &self.item.as_ref().map(ItemDigest))
            .field(
                "item_graph",
                &self.item_graph.as_ref().map(|graph| graph.id),
            )
            .field("workspaces", &self.workspaces.len())
            .finish()
    }
}

/// A stale edit (milestone 2 D6): both sides and the project's catalogue, for milestone 3's view.
///
/// `Debug` is hand-written (review L2): see the impl.
#[derive(Clone, PartialEq)]
pub struct ItemDivergence {
    /// The row as it is now.
    pub head: Item,
    /// The revision at the version the edit was made from: the spec's cross-check (ANA-9 §4.2
    /// step 3). The view renders the form's own opened item instead (milestone 3 D1).
    pub ancestor: ItemRevision,
    /// The catalogue the worker read to check the edit, with `item = Some(head)` (milestone 3
    /// D7): the rebased form opens on it, so a re-kinded or re-graphed head still has labels.
    pub context: ItemFormContext,
}

/// As [`ItemFormContext`]'s: ids, the key, the versions and lengths only (review L2).
impl core::fmt::Debug for ItemDivergence {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ItemDivergence")
            .field("head", &ItemDigest(&self.head))
            .field("ancestor", &RevisionDigest(&self.ancestor))
            .field("context", &self.context)
            .finish()
    }
}

/// An [`Item`] as the reply payloads print it: ids, key, version and lengths (review L2).
struct ItemDigest<'a>(&'a Item);

impl core::fmt::Debug for ItemDigest<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let item = self.0;
        f.debug_struct("Item")
            .field("id", &item.id)
            .field("project_id", &item.project_id)
            .field("kind_id", &item.kind_id)
            .field("key", &item.key)
            .field("version", &item.version)
            .field("body_len", &item.body.len())
            .field("touched_paths", &item.touched_paths.len())
            .finish()
    }
}

/// An [`ItemRevision`] as [`ItemDivergence`] prints it: ids, version and the body's length.
struct RevisionDigest<'a>(&'a ItemRevision);

impl core::fmt::Debug for RevisionDigest<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let revision = self.0;
        f.debug_struct("ItemRevision")
            .field("item_id", &revision.item_id)
            .field("version", &revision.version)
            .field("body_len", &revision.body.len())
            .finish()
    }
}

/// What an applied item write did (self-naming, MOD-59).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemWrite {
    /// A new item landed under `key`.
    Minted {
        /// The minted key, e.g. `ANA-3`.
        key: String,
    },
    /// An edit landed; `version` is the new head's.
    Edited {
        /// The item's key.
        key: String,
        /// The version the edit landed as.
        version: i32,
    },
}

/// The refusal of an edit-form read whose item is in another project.
#[must_use]
pub fn item_not_in_project(key: &str) -> String {
    format!("{key} is not in the project the form was opened for")
}

/// MOD-59 re-review L2, adopted by the maintainer (§10.1): whether `message`, a mint's `Failed` as
/// the worker renders it, is a refusal [`serve`] gives before the insert, so nothing was written.
/// That is the offline refusal ([`DATABASE_UNREACHABLE`]) and every [`StoreError::Constraint`]:
/// a spec refusal, [`NOTHING_TO_SAVE`], a store rule. A store `Constraint` never follows a COMMIT.
/// Anything else, an `Unreachable` for another reason or a `Backend` error, may follow a COMMIT
/// whose answer was lost, and the tab keeps hedging it.
#[must_use]
pub fn mint_refused(message: &str) -> bool {
    // Rendered from the errors themselves, so the prefix cannot drift from `StoreError`'s
    // `#[error]` text.
    let constraint = StoreError::Constraint(String::new()).to_string();
    message == offline().to_string() || message.starts_with(&constraint)
}

/// MOD-112 M5 D12: whether `message`, an accept's `Failed` as the worker renders it, is a refusal
/// given before anything was written: every [`mint_refused`] refusal (a spec refusal, offline, a
/// store `Constraint` such as a decided draft), and an unknown draft, which the store's pending
/// check reports before it mints. Anything else may follow a COMMIT whose answer was lost, and
/// the item may have landed.
#[must_use]
pub fn accept_refused(message: &str) -> bool {
    mint_refused(message) || message.starts_with(&format!("{DRAFT_ENTITY} `"))
}

/// The entity an unknown draft's `NotFound` names, as both stores do.
const DRAFT_ENTITY: &str = "item_draft";

/// Serves one item request, off the UI task.
///
/// `ItemForm` answers [`StoreReply::ItemForm`]; an applied mint or edit answers
/// [`StoreReply::ItemWritten`]; an edit that missed its version answers
/// [`StoreReply::ItemDiverged`] and wrote nothing. MOD-112 M5 D12: `DraftForm` answers
/// [`StoreReply::DraftForm`], an applied accept [`StoreReply::ItemWritten`] as a mint, and a
/// reject [`StoreReply::DraftRejected`].
///
/// # Errors
/// Offline: `Unreachable(DATABASE_UNREACHABLE)` for all six, before anything is read (D2).
/// `Constraint` for a spec refusal (`SpecError` through `Display`), `NOTHING_TO_SAVE`, a
/// cross-project edit read, or a decided draft. `NotFound` for an unknown item or draft.
/// `Backend` for a non-item request.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    match request {
        StoreRequest::ItemForm { project, item } => {
            let writer = write_access(backend)?;
            let mut context = catalogue(&writer, *project).await?;
            if let Some(id) = item {
                let row = existing(&writer, *id).await?;
                if row.project_id != *project {
                    return Err(StoreError::Constraint(item_not_in_project(&row.key)));
                }
                context.item_graph = item_graph(&writer, &context.graphs, &row).await?;
                context.item = Some(row);
            }
            named(&writer, &mut context).await;
            Ok(StoreReply::ItemForm(Box::new(context)))
        }
        StoreRequest::MintItem { project, spec } => {
            let writer = write_access(backend)?;
            let context = catalogue(&writer, *project).await?;
            let spec = item_spec::check_spec(spec, &context.spec_context()).map_err(refused)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            let row = writer
                .mint_item(spec.into_new_item(ItemId::new(), *project, me, box_id))
                .await?;
            Ok(StoreReply::ItemWritten {
                item: row.id,
                outcome: ItemWrite::Minted { key: row.key },
            })
        }
        StoreRequest::EditItem {
            id,
            expected_version,
            changes,
            reason,
        } => {
            let writer = write_access(backend)?;
            if changes.is_empty() {
                return Err(StoreError::Constraint(NOTHING_TO_SAVE.to_owned()));
            }
            let project = existing(&writer, *id).await?.project_id;
            let mut context = catalogue(&writer, project).await?;
            let changes =
                item_spec::check_changes(changes, &context.spec_context()).map_err(refused)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            // D6: the request's own token, never moved here.
            match writer
                .update_item(
                    *id,
                    *expected_version,
                    changes.into_patch(me, box_id, *reason),
                )
                .await?
            {
                UpdateOutcome::Updated(head) => Ok(StoreReply::ItemWritten {
                    item: head.id,
                    outcome: ItemWrite::Edited {
                        key: head.key,
                        version: head.version,
                    },
                }),
                UpdateOutcome::Diverged { head, ancestor } => {
                    // Milestone 3 D7: the catalogue just read, with the head as its item.
                    context.item_graph = item_graph(&writer, &context.graphs, &head).await?;
                    context.item = Some(head.clone());
                    named(&writer, &mut context).await;
                    Ok(StoreReply::ItemDiverged(Box::new(ItemDivergence {
                        head,
                        ancestor,
                        context,
                    })))
                }
            }
        }
        StoreRequest::DraftForm { draft } => {
            let writer = write_access(backend)?;
            let draft = pending(&writer, *draft).await?;
            let mut context = catalogue(&writer, draft.project_id).await?;
            named(&writer, &mut context).await;
            // Review R1 L4b: the form names the target even outside the TUI's scope.
            let target = writer
                .project(draft.project_id)
                .await?
                .map_or_else(|| "?".to_owned(), |project| project.slug);
            Ok(StoreReply::DraftForm {
                draft: Box::new(draft),
                context: Box::new(context),
                target,
            })
        }
        StoreRequest::AcceptDraft {
            draft,
            project,
            spec,
        } => {
            let writer = write_access(backend)?;
            let context = catalogue(&writer, *project).await?;
            let spec = item_spec::check_spec(spec, &context.spec_context()).map_err(refused)?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            // The store checks the draft is pending under its row lock, in the same write.
            let accepted = writer
                .accept_draft(AcceptDraft {
                    draft: *draft,
                    item: spec.into_new_item(ItemId::new(), *project, me, box_id),
                })
                .await?;
            Ok(StoreReply::ItemWritten {
                item: accepted.item.id,
                outcome: ItemWrite::Minted {
                    key: accepted.item.key,
                },
            })
        }
        StoreRequest::RejectDraft { draft } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let rejected = writer.reject_draft(*draft, me, None).await?;
            Ok(StoreReply::DraftRejected {
                draft: rejected.reference(),
            })
        }
        StoreRequest::StatusRequestForm { id } => {
            let writer = write_access(backend)?;
            let request = pending_status_request(&writer, *id).await?;
            let item = existing(&writer, request.item_id).await?;
            let step_label = match request.step_id {
                Some(step_id) => {
                    let runs = writer.runs(request.item_id).await?;
                    htui_orch::closeout::step_label(&runs, step_id)
                }
                None => None,
            };
            Ok(StoreReply::StatusRequestForm {
                request: Box::new(request),
                item_key: item.key,
                item_status: item.status,
                step_label,
            })
        }
        StoreRequest::AcceptStatusRequest { id } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let before = match writer.status_request(*id).await? {
                Some(sr) => writer.item(sr.item_id).await?,
                None => None,
            };
            let accepted = writer.accept_status_request(*id, me).await?;
            let after = match before {
                Some(_) => None,
                None => Some(writer.item(accepted.item_id).await),
            };
            Ok(accepted_status_request_reply(
                &accepted,
                before.as_ref(),
                after,
            ))
        }
        StoreRequest::RejectStatusRequest { id } => {
            let writer = write_access(backend)?;
            let me = backend.this_user().await?;
            let rejected = writer.reject_status_request(*id, me, None).await?;
            Ok(rejected_status_request_reply(
                rejected.id,
                writer.item(rejected.item_id).await,
            ))
        }
        other => Err(StoreError::Backend(format!(
            "not an item request: {}",
            other.name()
        ))),
    }
}

/// The writer, or the refusal every item request answers offline (D2).
fn write_access(backend: &Backend) -> Result<Writer> {
    backend.writer().ok_or_else(offline)
}

/// The refusal of every item request offline, before anything is read.
fn offline() -> StoreError {
    StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())
}

/// A validator refusal as the worker answers it: its sentence, a `Constraint`.
fn refused(err: SpecError) -> StoreError {
    StoreError::Constraint(err.to_string())
}

/// The item, or `NotFound { entity: "item" }`.
async fn existing(writer: &Writer, id: ItemId) -> Result<Item> {
    writer.item(id).await?.ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: id.to_string(),
    })
}

/// Builds [`StoreReply::StatusRequestAccepted`] after `accept_status_request` committed: uses
/// `before` when present (avoiding a post-commit read), and never fails if a fallback lookup
/// errors or returns `None`.
fn accepted_status_request_reply(
    accepted: &StatusRequest,
    before: Option<&Item>,
    after: Option<Result<Option<Item>>>,
) -> StoreReply {
    let item_key = before
        .map(|prior| prior.key.clone())
        .or_else(|| {
            after
                .and_then(|res| res.ok().flatten())
                .map(|item| item.key)
        })
        .unwrap_or_else(|| "item".to_owned());
    let moved = before.is_some_and(|prior| prior.status != accepted.requested_status);
    StoreReply::StatusRequestAccepted {
        id: accepted.id,
        item: accepted.item_id,
        item_key,
        status: accepted.requested_status,
        moved,
    }
}

/// Builds [`StoreReply::StatusRequestRejected`] after `reject_status_request` committed: a
/// post-commit item read that errors or misses falls back to `"item"` instead of turning a landed
/// write into `Failed`.
fn rejected_status_request_reply(id: StatusRequestId, item: Result<Option<Item>>) -> StoreReply {
    let item_key = item
        .ok()
        .flatten()
        .map_or_else(|| "item".to_owned(), |item| item.key);
    StoreReply::StatusRequestRejected { id, item_key }
}

/// MOD-112 M5 D12: the draft, pending; `NotFound { entity: "item_draft" }` for an unknown one,
/// the store's [`draft_decided`] refusal for an accepted or rejected one.
async fn pending(writer: &Writer, id: DraftId) -> Result<Draft> {
    let draft = writer
        .draft(id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: DRAFT_ENTITY,
            id: id.to_string(),
        })?;
    if draft.status != DraftStatus::Pending {
        return Err(StoreError::Constraint(draft_decided(
            draft.reference(),
            draft.status,
        )));
    }
    Ok(draft)
}

/// The entity an unknown status request's `NotFound` names, as both stores do.
const STATUS_REQUEST_ENTITY: &str = "status_request";

/// MOD-154 D8: the status request, pending; `NotFound { entity: "status_request" }` for an unknown
/// one, the store's [`status_request_decided`] refusal for an accepted or rejected one.
async fn pending_status_request(writer: &Writer, id: StatusRequestId) -> Result<StatusRequest> {
    let req = writer
        .status_request(id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: STATUS_REQUEST_ENTITY,
            id: id.to_string(),
        })?;
    if req.status != DraftStatus::Pending {
        return Err(StoreError::Constraint(status_request_decided(req.status)));
    }
    Ok(req)
}

/// One project's catalogue, with no item: kinds, the non-override graphs it may use (A3, MOD-138
/// D12), repos.
async fn catalogue(writer: &Writer, project: ProjectId) -> Result<ItemFormContext> {
    let kinds = writer.item_kinds(project).await?;
    let graphs = writer
        .usable_graphs(project)
        .await?
        .into_iter()
        .filter(|graph| !graph.is_override)
        .collect();
    let repos = writer.repos(project).await?;
    Ok(ItemFormContext {
        project,
        kinds,
        graphs,
        repos,
        item: None,
        item_graph: None,
        workspaces: WorkspaceNames::default(),
    })
}

/// MOD-141 M3 D2: fills [`ItemFormContext::workspaces`] over its `graphs` and `item_graph`, one
/// `workspace` read per distinct workspace ([`WorkspaceNames::read`]). Called once `item_graph`
/// is set, and only for a context that reaches the UI. Infallible (R1 L3): a failed name read is
/// logged and leaves that workspace unnamed, so it never fails the form's read nor turns a
/// divergence into a `Failed`.
async fn named(writer: &Writer, context: &mut ItemFormContext) {
    context.workspaces =
        WorkspaceNames::read(writer, context.graphs.iter().chain(&context.item_graph)).await;
}

/// [`ItemFormContext::item_graph`]: `item`'s own graph row when `graphs` lacks it. A graph the
/// read no longer finds is `None`, and the picker falls back to the override label.
async fn item_graph(
    writer: &Writer,
    graphs: &[StepGraph],
    item: &Item,
) -> Result<Option<StepGraph>> {
    match item.step_graph_id {
        Some(id) if !graphs.iter().any(|graph| graph.id == id) => {
            Ok(writer.graph_body(id).await?.map(|body| body.graph))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACCEPT_NAME, ACCEPT_STATUS_REQUEST_NAME, DRAFT_FORM_NAME, EDIT_NAME, FORM_NAME,
        ItemDivergence, ItemFormContext, ItemWrite, MINT_NAME, REJECT_NAME,
        REJECT_STATUS_REQUEST_NAME, REQUEST_NAMES, STATUS_REQUEST_FORM_NAME, accept_refused,
        accepted_status_request_reply, is_item_request, item_not_in_project, mint_refused,
        rejected_status_request_reply, serve,
    };
    use crate::catalogue::{WorkspaceName, WorkspaceNames};
    use crate::store_worker::{self, StoreReply, StoreRequest};
    use chrono::Utc;
    use htui_core::fixtures::ids;
    use htui_core::model::item_spec::NOTHING_TO_SAVE;
    use htui_core::model::{
        AcceptedReconfirm, CloseOutAccept, DocumentId, Draft, DraftId, DraftStatus, EditReason,
        GraphScope, Item, ItemId, ItemPatch, ItemRevision, ItemSpec, LinkEdge, LinkKind,
        NewDocument, NewDraft, NewRepo, NewStatusRequest, NewStepGraph, ProjectId, RepoId,
        Resolution, SpecChanges, Status, StatusRequest, StatusRequestId, StepGraph, StepGraphId,
        WorkspaceProject,
    };
    use htui_core::store::draft::{
        status_request_accept_closed, status_request_decided, status_request_item_closed,
    };
    use htui_core::store::{
        DraftStore as _, MemStore, ReadStore as _, StepFence, StoreError, UpdateOutcome,
        WriteStore as _, draft_decided,
    };
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

    /// The demo store and a backend over it; clones share state.
    fn demo() -> (MemStore, Backend) {
        let store = MemStore::demo();
        (store.clone(), Backend::memory(store))
    }

    /// A15: the demo has no repos. `htui` (primary) and `web` in `htui`.
    async fn with_repos(store: &MemStore) {
        for (name, is_primary) in [("htui", true), ("web", false)] {
            store
                .create_repo(NewRepo {
                    id: RepoId::new(),
                    project_id: ids::PROJECT_HTUI,
                    name: name.to_owned(),
                    remote_url: None,
                    default_branch: Some("main".to_owned()),
                    is_primary,
                    vcs: htui_core::model::Vcs::Git,
                })
                .await
                .expect("create a repo");
        }
    }

    /// An htui `ANA` spec every rule accepts.
    fn spec(title: &str) -> ItemSpec {
        ItemSpec {
            kind_id: ids::KIND_HTUI_ANA,
            title: title.to_owned(),
            body: "Body.".to_owned(),
            priority: 0,
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            step_graph_id: None,
            target_id: None,
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|&item| item.to_owned()).collect()
    }

    async fn form(backend: &Backend, project: ProjectId, item: Option<ItemId>) -> ItemFormContext {
        match serve(backend, &StoreRequest::ItemForm { project, item }).await {
            Ok(StoreReply::ItemForm(context)) => *context,
            other => panic!("the form read answered {other:?}"),
        }
    }

    async fn row(store: &MemStore, id: ItemId) -> Item {
        store
            .item(id)
            .await
            .expect("read")
            .expect("the item exists")
    }

    fn mint(spec: ItemSpec) -> StoreRequest {
        StoreRequest::MintItem {
            project: ids::PROJECT_HTUI,
            spec,
        }
    }

    fn edit(expected_version: i32, changes: SpecChanges) -> StoreRequest {
        StoreRequest::EditItem {
            id: ids::HTUI_ANA_2,
            expected_version,
            changes,
            reason: EditReason::Edited,
        }
    }

    /// [`edit`] once the form is rebased on a divergence's head (milestone 3 D6).
    fn resolve(expected_version: i32, changes: SpecChanges) -> StoreRequest {
        StoreRequest::EditItem {
            id: ids::HTUI_ANA_2,
            expected_version,
            changes,
            reason: EditReason::DivergenceResolution,
        }
    }

    /// Someone else's title change, written straight to the store at `version`.
    fn theirs(title: &str) -> ItemPatch {
        ItemPatch {
            title: Some(title.to_owned()),
            body: None,
            kind_id: None,
            required_tags: None,
            priority: None,
            touched_paths: None,
            step_graph_id: None,
            target_id: None,
            author_id: ids::USER,
            box_id: None,
            reason: "elsewhere".to_owned(),
        }
    }

    /// MOD-112 M5 D12: the accept of `draft` as `spec` in `project`.
    fn accept(draft: DraftId, project: ProjectId, spec: ItemSpec) -> StoreRequest {
        StoreRequest::AcceptDraft {
            draft,
            project,
            spec,
        }
    }

    /// A pending draft of `htui` `FEAT` titled `title`, proposed by the fixture's `plan` step
    /// of `RUN_1` (`htui` `FEAT-1`).
    async fn proposed(store: &MemStore, title: &str) -> Draft {
        store
            .propose_draft(
                StepFence::Unleased,
                NewDraft {
                    id: DraftId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: title.to_owned(),
                    body: format!("why {title}"),
                    step: ids::STEP_PLAN,
                },
            )
            .await
            .expect("the draft is proposed")
    }

    /// The draft as the store holds it now.
    async fn draft_row(store: &MemStore, id: DraftId) -> Draft {
        store
            .draft(id)
            .await
            .expect("read")
            .expect("the draft exists")
    }

    fn retitle(title: &str) -> SpecChanges {
        SpecChanges {
            title: Some(title.to_owned()),
            ..SpecChanges::default()
        }
    }

    #[test]
    fn request_names_match_the_name_arms() {
        let samples = [
            StoreRequest::ItemForm {
                project: ids::PROJECT_HTUI,
                item: None,
            },
            mint(spec("New")),
            edit(1, retitle("New")),
            StoreRequest::DraftForm {
                draft: DraftId::new(),
            },
            accept(DraftId::new(), ids::PROJECT_HTUI, spec("New")),
            StoreRequest::RejectDraft {
                draft: DraftId::new(),
            },
            StoreRequest::StatusRequestForm {
                id: StatusRequestId::new(),
            },
            StoreRequest::AcceptStatusRequest {
                id: StatusRequestId::new(),
            },
            StoreRequest::RejectStatusRequest {
                id: StatusRequestId::new(),
            },
        ];
        let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
        assert_eq!(names, REQUEST_NAMES);
        assert_eq!(
            [
                FORM_NAME,
                MINT_NAME,
                EDIT_NAME,
                DRAFT_FORM_NAME,
                ACCEPT_NAME,
                REJECT_NAME,
                STATUS_REQUEST_FORM_NAME,
                ACCEPT_STATUS_REQUEST_NAME,
                REJECT_STATUS_REQUEST_NAME,
            ],
            REQUEST_NAMES
        );
        for name in REQUEST_NAMES {
            assert!(is_item_request(name), "{name}");
        }
        assert!(!is_item_request("items") && !is_item_request("mint_requirement"));
    }

    /// D3: the project's kinds, graphs and repos, through the writer; no item for a new form.
    #[tokio::test]
    async fn the_new_form_read_carries_kinds_graphs_and_repos() {
        let (store, backend) = demo();
        with_repos(&store).await;

        let context = form(&backend, ids::PROJECT_HTUI, None).await;

        assert_eq!(context.project, ids::PROJECT_HTUI);
        assert_eq!(context.item, None);
        let kinds = store.item_kinds(ids::PROJECT_HTUI).await.expect("kinds");
        let graphs = store.step_graphs(ids::PROJECT_HTUI).await.expect("graphs");
        let repos = store.repos(ids::PROJECT_HTUI).await.expect("repos");
        assert!(!kinds.is_empty() && !graphs.is_empty() && repos.len() == 2);
        assert_eq!(
            context.kinds.iter().map(|k| k.id).collect::<Vec<_>>(),
            kinds.iter().map(|k| k.id).collect::<Vec<_>>()
        );
        assert_eq!(
            context.graphs.iter().map(|g| g.id).collect::<Vec<_>>(),
            graphs.iter().map(|g| g.id).collect::<Vec<_>>()
        );
        assert_eq!(
            context.repos.iter().map(|r| r.id).collect::<Vec<_>>(),
            repos.iter().map(|r| r.id).collect::<Vec<_>>()
        );
        assert_eq!(context.spec_context().kinds, &kinds[..]);
    }

    /// A3: an override graph is a per-item clone, never a choice of the form.
    #[tokio::test]
    async fn the_form_read_drops_override_graphs() {
        let (store, backend) = demo();
        let clone = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: GraphScope::Project(ids::PROJECT_HTUI),
                name: "ANA-2 override".to_owned(),
                description: String::new(),
                is_override: true,
            })
            .await
            .expect("create an override graph");

        let context = form(&backend, ids::PROJECT_HTUI, None).await;

        assert!(context.graphs.iter().all(|graph| graph.id != clone.id));
        assert!(context.graphs.iter().all(|graph| !graph.is_override));
        assert!(
            context
                .graphs
                .iter()
                .any(|graph| graph.id == ids::GRAPH_HTUI_FEAT),
            "the project's own graphs stay"
        );
    }

    /// MOD-138 D12: the form offers every graph the project may use, its own first, then a
    /// workspace's that holds it, then the library's; a mint naming the library graph lands.
    #[tokio::test]
    async fn the_form_offers_library_and_workspace_graphs() {
        let (store, backend) = demo();
        let shared = |scope, name: &str| NewStepGraph {
            id: StepGraphId::new(),
            scope,
            name: name.to_owned(),
            description: String::new(),
            is_override: false,
        };
        let library = store
            .create_step_graph(shared(GraphScope::Library, "libflow"))
            .await
            .expect("create a library graph");
        let workspace = store
            .create_step_graph(shared(
                GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
                "wsflow",
            ))
            .await
            .expect("create a workspace graph");
        let elsewhere = store
            .create_step_graph(shared(
                GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
                "otherws",
            ))
            .await
            .expect("create another workspace's graph");

        let context = form(&backend, ids::PROJECT_HTUI, None).await;

        let mut expected: Vec<StepGraphId> = store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect("graphs")
            .iter()
            .filter(|graph| !graph.is_override)
            .map(|graph| graph.id)
            .collect();
        expected.extend([workspace.id, library.id]);
        assert_eq!(
            context.graphs.iter().map(|g| g.id).collect::<Vec<_>>(),
            expected,
            "the project's graphs, then the workspace's, then the library's"
        );
        assert!(context.graphs.iter().all(|g| g.id != elsewhere.id));

        let answer = serve(
            &backend,
            &mint(ItemSpec {
                step_graph_id: Some(library.id),
                ..spec("On the library graph")
            }),
        )
        .await
        .expect("the mint applies");
        let StoreReply::ItemWritten { item, .. } = answer else {
            panic!("a mint answers ItemWritten, not {answer:?}")
        };
        assert_eq!(row(&store, item).await.step_graph_id, Some(library.id));
    }

    /// `htui` joins Graphics too, and each workspace gets a graph named `flow`: the two `flow`s,
    /// Platform's then Graphics'.
    async fn two_flows(store: &MemStore) -> (StepGraph, StepGraph) {
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_HTUI,
                position: 9,
            })
            .await
            .expect("htui joins graphics");
        let mut flows = Vec::new();
        for workspace in [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS] {
            flows.push(
                store
                    .create_step_graph(NewStepGraph {
                        id: StepGraphId::new(),
                        scope: GraphScope::Workspace(workspace),
                        name: "flow".to_owned(),
                        description: String::new(),
                        is_override: false,
                    })
                    .await
                    .expect("a workspace graph"),
            );
        }
        let graphics = flows.pop().expect("two flows");
        let platform = flows.pop().expect("two flows");
        (platform, graphics)
    }

    /// MOD-141 M3 D2: the form's read names the workspace of each graph it lists, so two
    /// workspaces' `flow`s read apart.
    #[tokio::test]
    async fn the_form_names_each_workspace_of_its_graphs() {
        let (store, backend) = demo();
        let (platform, graphics) = two_flows(&store).await;

        let context = form(&backend, ids::PROJECT_HTUI, None).await;

        assert_eq!(context.workspaces.len(), 2);
        assert_eq!(context.label(&platform), "flow \u{b7} workspace Platform");
        assert_eq!(context.label(&graphics), "flow \u{b7} workspace Graphics");
        let own = &context.graphs[0];
        assert_eq!(context.label(own), own.name);
    }

    /// D2: a workspace graph the item kept after its project left that workspace is named too,
    /// though `graphs` no longer lists it.
    #[tokio::test]
    async fn a_kept_item_graph_is_named_too() {
        let (store, backend) = demo();
        let kept = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
                name: "wsflow".to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("a workspace graph");
        store
            .update_item(
                ids::HTUI_ANA_2,
                1,
                ItemPatch {
                    step_graph_id: Some(Some(kept.id)),
                    ..theirs("Theirs")
                },
            )
            .await
            .expect("the item takes it");
        store
            .remove_workspace_project(ids::WORKSPACE_PLATFORM, ids::PROJECT_HTUI)
            .await
            .expect("htui leaves platform");

        let context = form(&backend, ids::PROJECT_HTUI, Some(ids::HTUI_ANA_2)).await;

        let item_graph = context.item_graph.as_ref().expect("the kept graph");
        assert_eq!(item_graph.id, kept.id);
        assert_eq!(context.workspaces.len(), 1);
        assert_eq!(
            context.label(item_graph),
            "wsflow \u{b7} workspace Platform"
        );
    }

    /// D2: a divergence's catalogue names its workspaces as the form's read does.
    #[tokio::test]
    async fn a_divergence_context_names_its_workspaces() {
        let (store, backend) = demo();
        let (platform, graphics) = two_flows(&store).await;
        store
            .update_item(ids::HTUI_ANA_2, 1, theirs("Theirs"))
            .await
            .expect("their edit");

        let answer = serve(&backend, &edit(1, retitle("Mine")))
            .await
            .expect("a stale edit is an answer");

        let StoreReply::ItemDiverged(divergence) = answer else {
            panic!("a stale edit diverges, not {answer:?}")
        };
        let context = &divergence.context;
        assert_eq!(context.workspaces.len(), 2);
        assert_eq!(context.label(&platform), "flow \u{b7} workspace Platform");
        assert_eq!(context.label(&graphics), "flow \u{b7} workspace Graphics");
    }

    /// D3: an edit form carries the item fresh; its version is the token.
    #[tokio::test]
    async fn the_edit_form_read_carries_the_item_at_its_version() {
        let (store, backend) = demo();

        let context = form(&backend, ids::PROJECT_HTUI, Some(ids::HTUI_ANA_2)).await;

        let item = context.item.expect("the edit form carries the item");
        assert_eq!(item.id, ids::HTUI_ANA_2);
        assert_eq!(item.version, 1);
        assert_eq!(item, row(&store, ids::HTUI_ANA_2).await);
    }

    #[tokio::test]
    async fn an_edit_form_read_outside_its_project_is_refused() {
        let (_, backend) = demo();

        let answer = serve(
            &backend,
            &StoreRequest::ItemForm {
                project: ids::PROJECT_AGY,
                item: Some(ids::HTUI_ANA_2),
            },
        )
        .await;

        assert_eq!(
            answer.err(),
            Some(StoreError::Constraint(item_not_in_project("ANA-2")))
        );
        let unknown = ItemId::new();
        assert_eq!(
            serve(
                &backend,
                &StoreRequest::ItemForm {
                    project: ids::PROJECT_HTUI,
                    item: Some(unknown),
                },
            )
            .await
            .err(),
            Some(StoreError::NotFound {
                entity: "item",
                id: unknown.to_string(),
            })
        );
    }

    /// E9: the revision itself is pinned by conformance `mint_writes_revision_v1`.
    #[tokio::test]
    async fn a_mint_lands_the_next_key_at_version_one_by_this_user() {
        let (store, backend) = demo();
        let before = store.item_count();

        let answer = serve(&backend, &mint(spec("  A new one  ")))
            .await
            .expect("the mint applies");

        let StoreReply::ItemWritten { item, outcome } = answer else {
            panic!("a mint answers ItemWritten, not {answer:?}")
        };
        assert_eq!(
            outcome,
            ItemWrite::Minted {
                key: "ANA-3".to_owned()
            }
        );
        let minted = row(&store, item).await;
        assert_eq!(minted.key, "ANA-3");
        assert_eq!(minted.version, 1);
        assert_eq!(minted.created_by, ids::USER);
        assert_eq!(minted.title, "A new one");
        assert_eq!(minted.project_id, ids::PROJECT_HTUI);
        assert_eq!(store.item_count(), before + 1);
    }

    /// E9: `reason = edited` is pinned through the ancestor of a later, deliberately stale edit.
    #[tokio::test]
    async fn an_edit_lands_the_next_version_with_reason_edited() {
        let (store, backend) = demo();

        let answer = serve(&backend, &edit(1, retitle("Mine")))
            .await
            .expect("the edit applies");

        assert!(
            matches!(
                &answer,
                StoreReply::ItemWritten {
                    item,
                    outcome: ItemWrite::Edited { key, version: 2 },
                } if *item == ids::HTUI_ANA_2 && key == "ANA-2"
            ),
            "{answer:?}"
        );
        assert_eq!(row(&store, ids::HTUI_ANA_2).await.title, "Mine");

        let theirs = ItemPatch {
            title: Some("Theirs".to_owned()),
            body: None,
            kind_id: None,
            required_tags: None,
            priority: None,
            touched_paths: None,
            step_graph_id: None,
            target_id: None,
            author_id: ids::USER,
            box_id: None,
            reason: "elsewhere".to_owned(),
        };
        let moved = store
            .update_item(ids::HTUI_ANA_2, 2, theirs)
            .await
            .expect("their edit");
        assert!(matches!(moved, UpdateOutcome::Updated(ref head) if head.version == 3));

        let stale = serve(&backend, &edit(2, retitle("Mine again")))
            .await
            .expect("a stale edit is an answer");
        let StoreReply::ItemDiverged(divergence) = stale else {
            panic!("a stale edit diverges, not {stale:?}")
        };
        assert_eq!(divergence.ancestor.version, 2);
        assert_eq!(divergence.ancestor.reason, "edited");
        assert_eq!(divergence.ancestor.author_id, ids::USER);
        assert_eq!(divergence.ancestor.title, "Mine");
    }

    /// D6: both sides come back, and the head is not touched.
    #[tokio::test]
    async fn a_stale_edit_diverges_and_writes_nothing() {
        let (store, backend) = demo();
        serve(&backend, &edit(1, retitle("First")))
            .await
            .expect("the first edit applies");
        let head = row(&store, ids::HTUI_ANA_2).await;

        let answer = serve(&backend, &edit(1, retitle("Second")))
            .await
            .expect("a stale edit is an answer");

        let StoreReply::ItemDiverged(divergence) = answer else {
            panic!("a stale edit diverges, not {answer:?}")
        };
        let ItemDivergence {
            head: answered,
            ancestor,
            ..
        } = *divergence;
        assert_eq!(answered, head);
        assert_eq!(ancestor.version, 1);
        let after = row(&store, ids::HTUI_ANA_2).await;
        assert_eq!(after.title, "First");
        assert_eq!(after.version, 2);
        assert_eq!(after, head);
    }

    /// Milestone 3 D6: a resolution lands with its own reason, pinned through the ancestor of a
    /// later, deliberately stale edit.
    #[tokio::test]
    async fn a_resolution_lands_with_reason_divergence_resolution() {
        let (store, backend) = demo();
        let moved = store
            .update_item(ids::HTUI_ANA_2, 1, theirs("Theirs"))
            .await
            .expect("their edit");
        assert!(matches!(moved, UpdateOutcome::Updated(ref head) if head.version == 2));
        let stale = serve(&backend, &edit(1, retitle("Mine")))
            .await
            .expect("a stale edit is an answer");
        assert!(matches!(stale, StoreReply::ItemDiverged(_)), "{stale:?}");

        let answer = serve(&backend, &resolve(2, retitle("Resolved")))
            .await
            .expect("the resolution applies");
        assert!(
            matches!(
                &answer,
                StoreReply::ItemWritten {
                    outcome: ItemWrite::Edited { version: 3, .. },
                    ..
                }
            ),
            "{answer:?}"
        );

        let moved = store
            .update_item(ids::HTUI_ANA_2, 3, theirs("Theirs again"))
            .await
            .expect("their second edit");
        assert!(matches!(moved, UpdateOutcome::Updated(ref head) if head.version == 4));
        let stale = serve(&backend, &edit(3, retitle("Stale")))
            .await
            .expect("a stale edit is an answer");
        let StoreReply::ItemDiverged(divergence) = stale else {
            panic!("a stale edit diverges, not {stale:?}")
        };
        assert_eq!(divergence.ancestor.version, 3);
        assert_eq!(divergence.ancestor.reason, "divergence_resolution");
        assert_eq!(divergence.ancestor.title, "Resolved");
        assert_eq!(divergence.ancestor.author_id, ids::USER);
    }

    /// Milestone 3 D7: the divergence carries the catalogue the worker read for this edit, fresh,
    /// with the head as its item.
    #[tokio::test]
    async fn a_stale_edit_carries_the_fresh_catalogue_and_the_head() {
        let (store, backend) = demo();
        serve(&backend, &edit(1, retitle("First")))
            .await
            .expect("the first edit applies");
        let graph = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: GraphScope::Project(ids::PROJECT_HTUI),
                name: "after the form".to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("create a graph");

        let answer = serve(&backend, &edit(1, retitle("Second")))
            .await
            .expect("a stale edit is an answer");

        let StoreReply::ItemDiverged(d) = answer else {
            panic!("a stale edit diverges, not {answer:?}")
        };
        assert_eq!(d.context.project, ids::PROJECT_HTUI);
        assert_eq!(d.context.item.as_ref(), Some(&d.head));
        assert!(d.context.graphs.iter().any(|g| g.id == graph.id));
        assert!(d.context.graphs.iter().all(|g| !g.is_override));
        let kinds = store.item_kinds(ids::PROJECT_HTUI).await.expect("kinds");
        assert_eq!(
            d.context.kinds.iter().map(|k| k.id).collect::<Vec<_>>(),
            kinds.iter().map(|k| k.id).collect::<Vec<_>>()
        );
    }

    /// D5: both stores would bump `version` on an all-`None` patch.
    #[tokio::test]
    async fn an_empty_edit_is_refused_and_writes_nothing() {
        let (store, backend) = demo();

        let answer = store_worker::serve(&backend, &edit(1, SpecChanges::default())).await;

        match answer {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, EDIT_NAME);
                assert!(message.ends_with(NOTHING_TO_SAVE), "{message}");
            }
            other => panic!("an empty edit is refused, not {other:?}"),
        }
        assert_eq!(row(&store, ids::HTUI_ANA_2).await.version, 1);
    }

    #[tokio::test]
    async fn a_mint_canonicalises_its_paths() {
        let (store, backend) = demo();
        with_repos(&store).await;

        let answer = serve(
            &backend,
            &mint(ItemSpec {
                touched_paths: strings(&[" web:src/** ", "src/**", "web:src/**"]),
                ..spec("Paths")
            }),
        )
        .await
        .expect("the mint applies");

        let StoreReply::ItemWritten { item, .. } = answer else {
            panic!("a mint answers ItemWritten, not {answer:?}")
        };
        assert_eq!(
            row(&store, item).await.touched_paths,
            strings(&["web:src/**", "src/**"])
        );
    }

    /// D4 through `store_worker::serve`, so the or-arm is covered: each refusal is a `Failed`
    /// naming its request and the entry, and nothing is written.
    #[tokio::test]
    async fn every_spec_refusal_fails_naming_the_entry_and_writes_nothing() {
        let (store, backend) = demo();
        with_repos(&store).await;
        let count = store.item_count();
        let cases = [
            (mint(spec("   ")), "title"),
            (
                mint(ItemSpec {
                    required_tags: strings(&["Rust"]),
                    ..spec("Tags")
                }),
                "`Rust`",
            ),
            (
                mint(ItemSpec {
                    kind_id: ids::KIND_AGY_FEAT,
                    ..spec("Kind")
                }),
                "kind",
            ),
            (
                mint(ItemSpec {
                    step_graph_id: Some(ids::GRAPH_AGY_FEAT),
                    ..spec("Graph")
                }),
                "step graph",
            ),
            (
                mint(ItemSpec {
                    touched_paths: strings(&["nope:src"]),
                    ..spec("Repo")
                }),
                "`nope`",
            ),
            (
                mint(ItemSpec {
                    touched_paths: strings(&["web: src"]),
                    ..spec("Space")
                }),
                "`web: src`",
            ),
            (
                edit(
                    1,
                    SpecChanges {
                        touched_paths: Some(strings(&["nope:src"])),
                        ..SpecChanges::default()
                    },
                ),
                "`nope`",
            ),
        ];
        for (request, named) in &cases {
            match store_worker::serve(&backend, request).await {
                StoreReply::Failed {
                    request: name,
                    message,
                } => {
                    assert_eq!(name, request.name());
                    assert!(message.contains(named), "{named}: {message}");
                    assert!(message.starts_with("constraint violated: "), "{message}");
                }
                other => panic!("{named}: refused, not {other:?}"),
            }
            assert_eq!(store.item_count(), count, "{named}");
            assert_eq!(row(&store, ids::HTUI_ANA_2).await.version, 1, "{named}");
        }
    }

    /// D2: the writer is taken before anything is read, so an offline box never opens a form.
    #[tokio::test]
    async fn offline_every_item_request_is_refused_before_anything_is_read() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "item-writes-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline { cache, since: None };
        let requests = [
            StoreRequest::ItemForm {
                project: ids::PROJECT_HTUI,
                item: Some(ids::HTUI_ANA_2),
            },
            mint(spec("New")),
            edit(1, retitle("New")),
            StoreRequest::DraftForm {
                draft: DraftId::new(),
            },
            accept(DraftId::new(), ids::PROJECT_HTUI, spec("New")),
            StoreRequest::RejectDraft {
                draft: DraftId::new(),
            },
            StoreRequest::StatusRequestForm {
                id: StatusRequestId::new(),
            },
            StoreRequest::AcceptStatusRequest {
                id: StatusRequestId::new(),
            },
            StoreRequest::RejectStatusRequest {
                id: StatusRequestId::new(),
            },
        ];
        for request in &requests {
            assert_eq!(
                serve(&backend, request).await.err(),
                Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
                "{}",
                request.name()
            );
            match store_worker::serve(&backend, request).await {
                StoreReply::Failed {
                    request: name,
                    message,
                } => {
                    assert_eq!(name, request.name());
                    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
                }
                other => panic!("an offline {} is refused, not {other:?}", request.name()),
            }
        }
    }

    /// A9, E6: `StoreRequest` derives `Debug`; the body and the paths print as lengths.
    #[test]
    fn mint_and_edit_debug_print_no_body_and_no_paths() {
        let secret = ItemSpec {
            body: "SECRET-BODY".to_owned(),
            touched_paths: strings(&["secret/dir/**"]),
            ..spec("Visible title")
        };
        for request in [mint(secret.clone()), edit(1, SpecChanges::from(secret))] {
            for printed in [format!("{request:?}"), format!("{request:#?}")] {
                assert!(!printed.contains("SECRET-BODY"), "{printed}");
                assert!(!printed.contains("secret/dir"), "{printed}");
                assert!(printed.contains("Visible title"), "{printed}");
            }
        }
    }

    /// Review L2: the form's read and a divergence carry whole items; their replies print ids,
    /// keys, versions and lengths, never a body or a path.
    #[tokio::test]
    async fn form_and_divergence_debug_print_no_body_and_no_paths() {
        let (store, _) = demo();
        let mut item = store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("read")
            .expect("the item");
        item.body = "SECRET-BODY".to_owned();
        item.touched_paths = strings(&["secret/dir/**"]);
        let ancestor = ItemRevision {
            item_id: item.id,
            version: 1,
            title: item.title.clone(),
            body: "SECRET-ANCESTOR".to_owned(),
            required_tags: Vec::new(),
            author_id: ids::USER,
            box_id: None,
            reason: "created".to_owned(),
            created_at: item.created_at,
        };
        let context = ItemFormContext {
            project: item.project_id,
            kinds: Vec::new(),
            graphs: Vec::new(),
            repos: Vec::new(),
            item: Some(item.clone()),
            item_graph: None,
            workspaces: WorkspaceNames::new([WorkspaceName {
                id: ids::WORKSPACE_PLATFORM,
                name: "SECRET-WORKSPACE".to_owned(),
                slug: "secret-slug".to_owned(),
            }]),
        };
        let divergence = ItemDivergence {
            head: item.clone(),
            ancestor,
            context: context.clone(),
        };
        for reply in [
            StoreReply::ItemForm(Box::new(context)),
            StoreReply::ItemDiverged(Box::new(divergence)),
        ] {
            let diverged = matches!(reply, StoreReply::ItemDiverged(_));
            for printed in [format!("{reply:?}"), format!("{reply:#?}")] {
                for secret in [
                    "SECRET-BODY",
                    "SECRET-ANCESTOR",
                    "secret/dir",
                    "SECRET-WORKSPACE",
                    "secret-slug",
                ] {
                    assert!(!printed.contains(secret), "{secret}: {printed}");
                }
                assert!(printed.contains(&item.key), "{printed}");
                // MOD-141 M3 D2: the workspace names print as a count.
                assert!(printed.contains("workspaces: 1"), "{printed}");
                if diverged {
                    // Milestone 3 D7: the catalogue prints, as counts.
                    assert!(printed.contains("kinds"), "{printed}");
                }
            }
        }
    }

    #[tokio::test]
    async fn a_request_that_is_not_an_item_one_is_named() {
        let (_, backend) = demo();

        assert_eq!(
            serve(&backend, &StoreRequest::BoxInfo).await.err(),
            Some(StoreError::Backend(
                "not an item request: box_info".to_owned()
            ))
        );
    }

    /// §10.1 (MOD-59 re-review L2): a refusal given before the insert, as the worker renders it
    /// into `Failed`, is told from a store failure that may follow a lost COMMIT.
    #[tokio::test]
    async fn mint_refused_tells_a_refusal_from_a_store_failure() {
        let (_, backend) = demo();
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "item-writes-mint-refused", 1)
            .await
            .expect("open a throwaway mirror");
        let offline = Backend::Offline { cache, since: None };
        let refusals = [
            ("a spec refusal", &backend, mint(spec("  "))),
            ("nothing to save", &backend, edit(1, SpecChanges::default())),
            ("offline", &offline, mint(spec("New"))),
        ];
        for (why, backend, request) in refusals {
            let StoreReply::Failed { message, .. } = store_worker::serve(backend, &request).await
            else {
                panic!("{why}: the request is refused")
            };
            assert!(mint_refused(&message), "{why}: {message}");
        }

        for failure in [
            StoreError::Backend("connection reset by peer".to_owned()),
            StoreError::Unreachable("connection reset".to_owned()),
            StoreError::NotFound {
                entity: "item",
                id: "x".to_owned(),
            },
        ] {
            assert!(!mint_refused(&failure.to_string()), "{failure}");
        }
    }

    /// MOD-112 M5 D12: the three draft requests are item requests, served by [`serve`] through
    /// the worker's or-arm, and their failures reach the Backlog's form.
    #[tokio::test]
    async fn the_draft_requests_are_item_requests() {
        for name in [DRAFT_FORM_NAME, ACCEPT_NAME, REJECT_NAME] {
            assert!(is_item_request(name), "{name}");
        }
        assert_eq!(
            [DRAFT_FORM_NAME, ACCEPT_NAME, REJECT_NAME],
            ["draft_form", "accept_draft", "reject_draft"]
        );
        assert!(!is_item_request("drafts") && !is_item_request("item_create"));

        let (store, backend) = demo();
        let draft = proposed(&store, "Through the worker").await;
        let reply =
            store_worker::serve(&backend, &StoreRequest::DraftForm { draft: draft.id }).await;
        assert!(
            matches!(reply, StoreReply::DraftForm { .. }),
            "the worker routes the draft form to item_writes: {reply:?}"
        );
        let reply =
            store_worker::serve(&backend, &StoreRequest::RejectDraft { draft: draft.id }).await;
        assert!(
            matches!(reply, StoreReply::DraftRejected { draft: r } if r == draft.reference()),
            "the worker routes the reject to item_writes: {reply:?}"
        );
    }

    /// D12: the draft as proposed and its target project's catalogue, named as the item form's.
    #[tokio::test]
    async fn draft_form_answers_the_draft_and_its_target_catalogue() {
        let (store, backend) = demo();
        with_repos(&store).await;
        let draft = proposed(&store, "Open me").await;

        let answer = serve(&backend, &StoreRequest::DraftForm { draft: draft.id })
            .await
            .expect("the draft form reads");

        let StoreReply::DraftForm {
            draft: answered,
            context,
            target,
        } = answer
        else {
            panic!("a draft form answers DraftForm, not {answer:?}")
        };
        assert_eq!(*answered, draft);
        assert_eq!(target, "htui", "review R1 L4b: the target's slug");
        assert_eq!(answered.status, DraftStatus::Pending);
        assert_eq!(*context, form(&backend, draft.project_id, None).await);
        assert_eq!(context.project, ids::PROJECT_HTUI);
        assert_eq!(context.item, None);
        assert_eq!(context.repos.len(), 2);
        assert!(
            context
                .kinds
                .iter()
                .any(|kind| kind.id == ids::KIND_HTUI_FEAT)
        );
    }

    /// D12: an accepted or rejected draft opens no form, an unknown one is not found, and
    /// offline refuses before anything is read.
    #[tokio::test]
    async fn draft_form_refuses_a_decided_draft_and_offline() {
        let (store, backend) = demo();
        let draft = proposed(&store, "Decided").await;
        store
            .reject_draft(draft.id, ids::USER, None)
            .await
            .expect("the draft is rejected");

        assert_eq!(
            serve(&backend, &StoreRequest::DraftForm { draft: draft.id })
                .await
                .err(),
            Some(StoreError::Constraint(draft_decided(
                draft.reference(),
                DraftStatus::Rejected
            )))
        );
        let unknown = DraftId::new();
        assert_eq!(
            serve(&backend, &StoreRequest::DraftForm { draft: unknown })
                .await
                .err(),
            Some(StoreError::NotFound {
                entity: "item_draft",
                id: unknown.to_string(),
            })
        );

        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "item-writes-draft-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let offline = Backend::Offline { cache, since: None };
        assert_eq!(
            serve(&offline, &StoreRequest::DraftForm { draft: draft.id })
                .await
                .err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
        );
    }

    /// D12: the accept mints the person's spec in the project the form chose (not the draft's
    /// target), answers as a mint does, marks the draft accepted with the item, and links the
    /// new item to the proposing one.
    #[tokio::test]
    async fn accept_draft_mints_in_the_chosen_project_and_marks_it() {
        let (store, backend) = demo();
        let draft = proposed(&store, "Proposed").await;
        let before = store.item_count();
        let edited = ItemSpec {
            kind_id: ids::KIND_AGY_FIX,
            ..spec("  As edited  ")
        };

        let answer = serve(&backend, &accept(draft.id, ids::PROJECT_AGY, edited))
            .await
            .expect("the accept applies");

        let StoreReply::ItemWritten { item, outcome } = answer else {
            panic!("an accept answers ItemWritten, not {answer:?}")
        };
        let minted = row(&store, item).await;
        assert_eq!(
            outcome,
            ItemWrite::Minted {
                key: minted.key.clone()
            }
        );
        assert!(minted.key.starts_with("FIX-"), "{}", minted.key);
        assert_eq!(minted.project_id, ids::PROJECT_AGY);
        assert_eq!(minted.kind_id, ids::KIND_AGY_FIX);
        assert_eq!(minted.title, "As edited");
        assert_eq!(minted.created_by, ids::USER);
        assert_eq!(minted.version, 1);
        assert_eq!(store.item_count(), before + 1);

        let marked = draft_row(&store, draft.id).await;
        assert_eq!(marked.status, DraftStatus::Accepted);
        assert_eq!(marked.item_id, Some(item));
        assert_eq!(marked.decided_by, Some(ids::USER));

        let graph = store.links(item, 1).await.expect("links");
        assert!(
            graph.edges.contains(&LinkEdge {
                from_item_id: item,
                to_item_id: ids::HTUI_FEAT_1,
                kind: LinkKind::Origin,
            }),
            "new --origin--> the proposing item: {:?}",
            graph.edges
        );
    }

    /// D12: the spec is checked against the chosen project's catalogue before the accept, with
    /// the mint's sentence; the draft stays pending and nothing is minted. A decided draft's
    /// refusal is the store's.
    #[tokio::test]
    async fn accept_draft_checks_the_spec_first() {
        let (store, backend) = demo();
        let draft = proposed(&store, "Proposed").await;
        let before = store.item_count();

        let mint_says = serve(&backend, &mint(spec("  ")))
            .await
            .expect_err("a blank mint is refused");
        let refusal = serve(&backend, &accept(draft.id, ids::PROJECT_HTUI, spec("  ")))
            .await
            .expect_err("a blank accept is refused");
        assert!(matches!(refusal, StoreError::Constraint(_)), "{refusal:?}");
        assert_eq!(refusal, mint_says);
        assert_eq!(store.item_count(), before);
        assert_eq!(
            draft_row(&store, draft.id).await.status,
            DraftStatus::Pending
        );

        // A kind of another project is the validator's refusal too.
        let elsewhere = serve(
            &backend,
            &accept(
                draft.id,
                ids::PROJECT_HTUI,
                ItemSpec {
                    kind_id: ids::KIND_AGY_FIX,
                    ..spec("Wrong kind")
                },
            ),
        )
        .await
        .expect_err("a kind of another project is refused");
        assert!(
            matches!(elsewhere, StoreError::Constraint(_)),
            "{elsewhere:?}"
        );
        assert_eq!(store.item_count(), before);

        store
            .reject_draft(draft.id, ids::USER, None)
            .await
            .expect("the draft is rejected");
        assert_eq!(
            serve(&backend, &accept(draft.id, ids::PROJECT_HTUI, spec("Late")))
                .await
                .err(),
            Some(StoreError::Constraint(draft_decided(
                draft.reference(),
                DraftStatus::Rejected
            )))
        );
        assert_eq!(store.item_count(), before);
    }

    /// D12: a reject is this user's, with no reason, and answers the draft's reference.
    #[tokio::test]
    async fn reject_draft_answers_the_reference() {
        let (store, backend) = demo();
        let draft = proposed(&store, "Not wanted").await;

        let answer = serve(&backend, &StoreRequest::RejectDraft { draft: draft.id })
            .await
            .expect("the reject applies");

        assert!(
            matches!(answer, StoreReply::DraftRejected { draft: r } if r == draft.reference()),
            "{answer:?}"
        );
        let marked = draft_row(&store, draft.id).await;
        assert_eq!(marked.status, DraftStatus::Rejected);
        assert_eq!(marked.decided_by, Some(ids::USER));
        assert_eq!(marked.reason, None);
        assert_eq!(
            serve(&backend, &StoreRequest::RejectDraft { draft: draft.id })
                .await
                .err(),
            Some(StoreError::Constraint(draft_decided(
                draft.reference(),
                DraftStatus::Rejected
            )))
        );
    }

    /// D12, as §10.1 for a mint: an accept refused before its write (a spec refusal, a decided
    /// or unknown draft, offline) is told from a failure that may follow a lost COMMIT.
    #[tokio::test]
    async fn accept_refused_tells_a_refusal_from_a_store_failure() {
        let (store, backend) = demo();
        let decided = proposed(&store, "Decided").await;
        store
            .reject_draft(decided.id, ids::USER, None)
            .await
            .expect("the draft is rejected");
        let pending = proposed(&store, "Pending").await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "item-writes-accept-refused", 1)
            .await
            .expect("open a throwaway mirror");
        let offline = Backend::Offline { cache, since: None };
        let refusals = [
            (
                "a spec refusal",
                &backend,
                accept(pending.id, ids::PROJECT_HTUI, spec("  ")),
            ),
            (
                "a decided draft",
                &backend,
                accept(decided.id, ids::PROJECT_HTUI, spec("New")),
            ),
            (
                "an unknown draft",
                &backend,
                accept(DraftId::new(), ids::PROJECT_HTUI, spec("New")),
            ),
            (
                "offline",
                &offline,
                accept(pending.id, ids::PROJECT_HTUI, spec("New")),
            ),
        ];
        for (why, backend, request) in refusals {
            let StoreReply::Failed {
                request: name,
                message,
            } = store_worker::serve(backend, &request).await
            else {
                panic!("{why}: the accept is refused")
            };
            assert_eq!(name, ACCEPT_NAME, "{why}");
            assert!(accept_refused(&message), "{why}: {message}");
        }
        assert_eq!(
            draft_row(&store, pending.id).await.status,
            DraftStatus::Pending
        );

        for failure in [
            StoreError::Backend("connection reset by peer".to_owned()),
            StoreError::Unreachable("connection reset".to_owned()),
            StoreError::NotFound {
                entity: "item",
                id: "x".to_owned(),
            },
        ] {
            assert!(!accept_refused(&failure.to_string()), "{failure}");
        }
    }

    async fn proposed_status_request(
        store: &MemStore,
        requested_status: Status,
        resolution: Option<Resolution>,
        reason: &str,
    ) -> StatusRequest {
        store
            .propose_status_request(
                StepFence::Unleased,
                NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status,
                    resolution,
                    reason: reason.to_owned(),
                    step: ids::STEP_PLAN,
                },
            )
            .await
            .expect("the status request is proposed")
    }

    /// MOD-154 D8: the three status-request verbs are item requests routed by the worker.
    #[tokio::test]
    async fn the_status_request_requests_are_item_requests() {
        for name in [
            STATUS_REQUEST_FORM_NAME,
            ACCEPT_STATUS_REQUEST_NAME,
            REJECT_STATUS_REQUEST_NAME,
        ] {
            assert!(is_item_request(name), "{name}");
        }
        assert_eq!(
            [
                STATUS_REQUEST_FORM_NAME,
                ACCEPT_STATUS_REQUEST_NAME,
                REJECT_STATUS_REQUEST_NAME,
            ],
            [
                "status_request_form",
                "accept_status_request",
                "reject_status_request",
            ]
        );

        let (store, backend) = demo();
        let sr = proposed_status_request(&store, Status::Blocked, None, "waiting on review").await;
        let reply =
            store_worker::serve(&backend, &StoreRequest::StatusRequestForm { id: sr.id }).await;
        assert!(
            matches!(reply, StoreReply::StatusRequestForm { .. }),
            "worker routes StatusRequestForm to item_writes: {reply:?}"
        );
        let reply =
            store_worker::serve(&backend, &StoreRequest::AcceptStatusRequest { id: sr.id }).await;
        assert!(
            matches!(reply, StoreReply::StatusRequestAccepted { .. }),
            "worker routes AcceptStatusRequest to item_writes: {reply:?}"
        );
        let sr2 = proposed_status_request(&store, Status::Open, None, "reopen").await;
        let reply =
            store_worker::serve(&backend, &StoreRequest::RejectStatusRequest { id: sr2.id }).await;
        assert!(
            matches!(reply, StoreReply::StatusRequestRejected { .. }),
            "worker routes RejectStatusRequest to item_writes: {reply:?}"
        );
    }

    /// MOD-154 D8: `StatusRequestForm` answers the pending request, its item's key & current
    /// status, and the proposing step's label.
    #[tokio::test]
    async fn status_request_form_answers_request_item_status_and_step_label() {
        let (store, backend) = demo();
        let sr = proposed_status_request(&store, Status::Blocked, None, "need design input").await;
        let item = row(&store, ids::HTUI_FEAT_1).await;

        let answer = serve(&backend, &StoreRequest::StatusRequestForm { id: sr.id })
            .await
            .expect("form reads");
        let StoreReply::StatusRequestForm {
            request,
            item_key,
            item_status,
            step_label,
        } = answer
        else {
            panic!("expected StatusRequestForm, got {answer:?}");
        };
        assert_eq!(*request, sr);
        assert_eq!(item_key, item.key);
        assert_eq!(item_status, item.status);
        assert!(step_label.is_some(), "expected step_label for STEP_PLAN");
        assert!(
            step_label
                .as_deref()
                .is_some_and(|l| l.starts_with("plan ")),
            "{step_label:?}"
        );
    }

    /// MOD-154 D8: `StatusRequestForm` refuses a decided request, an unknown id, and offline
    /// before anything is read.
    #[tokio::test]
    async fn status_request_form_refuses_decided_unknown_and_offline() {
        let (store, backend) = demo();
        let sr = proposed_status_request(&store, Status::Blocked, None, "decided").await;
        store
            .reject_status_request(sr.id, ids::USER, None)
            .await
            .expect("reject");

        assert_eq!(
            serve(&backend, &StoreRequest::StatusRequestForm { id: sr.id })
                .await
                .err(),
            Some(StoreError::Constraint(status_request_decided(
                DraftStatus::Rejected
            )))
        );
        let unknown = StatusRequestId::new();
        assert_eq!(
            serve(&backend, &StoreRequest::StatusRequestForm { id: unknown })
                .await
                .err(),
            Some(StoreError::NotFound {
                entity: "status_request",
                id: unknown.to_string(),
            })
        );

        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "item-writes-sr-offline", 1)
            .await
            .expect("open mirror");
        let offline = Backend::Offline { cache, since: None };
        assert_eq!(
            serve(&offline, &StoreRequest::StatusRequestForm { id: sr.id })
                .await
                .err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
        );
    }

    /// MOD-154 D8: `AcceptStatusRequest` moves the item and reports `moved: true` when status
    /// changes, `moved: false` when already at the requested status, and refuses `closed` requests
    /// and closed items.
    #[tokio::test]
    async fn accept_status_request_moves_item_and_reports_moved() {
        let (store, backend) = demo();
        let sr_block = proposed_status_request(&store, Status::Blocked, None, "block it").await;
        let reply = serve(
            &backend,
            &StoreRequest::AcceptStatusRequest { id: sr_block.id },
        )
        .await
        .expect("accept block");
        assert_eq!(
            match reply {
                StoreReply::StatusRequestAccepted {
                    id,
                    item,
                    item_key,
                    status,
                    moved,
                } => (id, item, item_key, status, moved),
                other => panic!("expected StatusRequestAccepted, got {other:?}"),
            },
            (
                sr_block.id,
                ids::HTUI_FEAT_1,
                "FEAT-1".to_owned(),
                Status::Blocked,
                true
            )
        );
        assert_eq!(row(&store, ids::HTUI_FEAT_1).await.status, Status::Blocked);

        // Already blocked -> moved: false.
        let sr_same = proposed_status_request(&store, Status::Blocked, None, "still blocked").await;
        let reply = serve(
            &backend,
            &StoreRequest::AcceptStatusRequest { id: sr_same.id },
        )
        .await
        .expect("accept already blocked");
        assert!(
            matches!(
                reply,
                StoreReply::StatusRequestAccepted {
                    status: Status::Blocked,
                    moved: false,
                    ..
                }
            ),
            "{reply:?}"
        );

        // Closed request is refused.
        let sr_close =
            proposed_status_request(&store, Status::Closed, Some(Resolution::Done), "close it")
                .await;
        assert_eq!(
            serve(
                &backend,
                &StoreRequest::AcceptStatusRequest { id: sr_close.id }
            )
            .await
            .err(),
            Some(StoreError::Constraint(status_request_accept_closed()))
        );

        // Closed item refuses accept on open/blocked request.
        let checklist = htui_core::store::WorkerStore::close_out_checklist(&store, ids::HTUI_ANA_1)
            .await
            .expect("checklist");
        let reconfirm = checklist
            .suspect
            .iter()
            .map(|row| AcceptedReconfirm {
                requirement: row.requirement.id,
                kind: row.kind,
                version: row.requirement.version,
            })
            .collect();
        htui_core::store::WriteStore::close_out_accepted(
            &store,
            ids::HTUI_ANA_1,
            &CloseOutAccept {
                resolution: checklist.proposed,
                names: None,
                reconfirm,
            },
            NewDocument {
                id: DocumentId::new(),
                item_id: ids::HTUI_ANA_1,
                kind: "summary".to_owned(),
                title: "summary of ANA-1".to_owned(),
                body: String::new(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("close ANA-1");
        let sr_open = store
            .propose_status_request(
                StepFence::Unleased,
                NewStatusRequest {
                    id: StatusRequestId::new(),
                    requested_status: Status::Open,
                    resolution: None,
                    reason: "reopen".to_owned(),
                    step: ids::STEP_R3_RESEARCH_A,
                },
            )
            .await
            .expect("propose on closed item");
        assert_eq!(
            serve(
                &backend,
                &StoreRequest::AcceptStatusRequest { id: sr_open.id }
            )
            .await
            .err(),
            Some(StoreError::Constraint(status_request_item_closed("ANA-1")))
        );
    }

    /// MOD-154 D8: `RejectStatusRequest` marks the request rejected (even for `closed` requests)
    /// and returns `StatusRequestRejected { id, item_key }`.
    #[tokio::test]
    async fn reject_status_request_marks_rejected_and_reports_item_key() {
        let (store, backend) = demo();
        let sr = proposed_status_request(
            &store,
            Status::Closed,
            Some(Resolution::Withdrawn),
            "withdraw it",
        )
        .await;
        let reply = serve(&backend, &StoreRequest::RejectStatusRequest { id: sr.id })
            .await
            .expect("reject");
        assert!(
            matches!(
                reply,
                StoreReply::StatusRequestRejected { id, ref item_key }
                    if id == sr.id && item_key == "FEAT-1"
            ),
            "{reply:?}"
        );
        let stored = store
            .status_request(sr.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(stored.status, DraftStatus::Rejected);
        assert_eq!(stored.decided_by, Some(ids::USER));
        assert_eq!(stored.decision_reason, None);
    }

    /// MOD-154 R1 M1: a post-commit read failure (or missing row) after `accept_status_request` /
    /// `reject_status_request` landed never turns the reply into `Err` / `StoreReply::Failed`.
    #[tokio::test]
    async fn post_commit_read_failure_never_fails_status_request_reply() {
        let (store, _backend) = demo();
        let sr = proposed_status_request(&store, Status::Blocked, None, "block it").await;
        let prior = row(&store, ids::HTUI_FEAT_1).await;

        let accepted_from_prior = accepted_status_request_reply(&sr, Some(&prior), None);
        assert!(
            matches!(
                accepted_from_prior,
                StoreReply::StatusRequestAccepted {
                    id,
                    item,
                    ref item_key,
                    status: Status::Blocked,
                    moved: true,
                } if id == sr.id && item == ids::HTUI_FEAT_1 && item_key == "FEAT-1"
            ),
            "{accepted_from_prior:?}"
        );

        let accepted_on_err = accepted_status_request_reply(
            &sr,
            None,
            Some(Err(StoreError::Unreachable("gone".to_owned()))),
        );
        assert!(
            matches!(
                accepted_on_err,
                StoreReply::StatusRequestAccepted {
                    id,
                    item,
                    ref item_key,
                    status: Status::Blocked,
                    moved: false,
                } if id == sr.id && item == ids::HTUI_FEAT_1 && item_key == "item"
            ),
            "{accepted_on_err:?}"
        );

        let rejected_on_err =
            rejected_status_request_reply(sr.id, Err(StoreError::Unreachable("gone".to_owned())));
        assert!(
            matches!(
                rejected_on_err,
                StoreReply::StatusRequestRejected { id, ref item_key }
                    if id == sr.id && item_key == "item"
            ),
            "{rejected_on_err:?}"
        );

        let rejected_on_none = rejected_status_request_reply(sr.id, Ok(None));
        assert!(
            matches!(
                rejected_on_none,
                StoreReply::StatusRequestRejected { id, ref item_key }
                    if id == sr.id && item_key == "item"
            ),
            "{rejected_on_none:?}"
        );
    }
}
