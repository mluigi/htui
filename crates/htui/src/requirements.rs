//! The requirements behind the Workspaces tab's requirements sub-tab (the Requirements tab's,
//! MOD-118 M1) and the item detail's Reqs sub-tab (MOD-39 plan P1): one snapshot read per scope,
//! one detail read per requirement, one citation read per item, and the seven writes, the
//! [`crate::templates`] shape.
//!
//! One read per event and never one per keystroke, one reply out. Every write re-reads rather than
//! handing the view the row its outcome carries: a tab write that applied answers
//! [`StoreReply::RequirementWritten`], a fresh [`RequirementsSnapshot`] beside what the store wrote
//! (MOD-59), so the tab lands it on its own reply and never by searching the snapshot; a citation
//! write answers a fresh [`ItemCitations`]. A re-read that fails after a tab write applied still
//! answers `RequirementWritten`, carrying the failure, because the write has landed. An amend or
//! withdraw that missed its version answers [`StoreReply::RequirementsStale`] (plan P3); every
//! other refusal stays an error, so [`crate::store_worker::serve`] answers `Failed` with the
//! store's sentence.
//!
//! **The maintainer gate** (PRD D1, plan P5): area create, mint, amend and withdraw are the
//! project's requirements owner's (`requirement_spec.owner_id`). A project with no spec is
//! anyone's until the first gated write claims it. Every input check runs *before* the gate and
//! the gate is the last step before the write (MOD-39 blueprint F-9), so a write refused for its
//! input never claims a spec. The store refusals the worker can see coming are checked there too:
//! an area code the project already has, and an amend or withdraw of a requirement withdrawn at
//! the version it names. What only the store decides (an author or box row gone since the worker
//! read it, a racing write) still refuses after the gate, and the claimed spec stays.
//!
//! Cite, uncite and re-confirm are not gated (ANA-11 §6). A cite is PRD D4's: `addresses` or
//! `reserves`, of a requirement of the item's own project. `amends` and `withdraws` are the
//! decisions an amend or withdraw records, which plan P9 never uncites, so a hand-made one would
//! be a decision nobody could take back and that no maintainer made.
//!
//! **The deciding item** of an amend or withdraw is typed as a key (plan P6) and looked up in the
//! requirement's project only, matched exactly after `trim` and ASCII upper-casing: the store's
//! text filter is a substring of key or title, so `ANA-1` would also find `ANA-10` (blueprint
//! F-11). An unknown key is refused before any write.
//!
//! Known residue, the citation writes' alone (MOD-59 D6): a re-read that fails *after* an applied
//! cite, uncite or re-confirm answers `Failed`, so the Reqs sub-tab is told nothing happened when
//! the write has in fact landed.
//!
//! Known residue, the mint's (MOD-59 review M1): a mint whose COMMIT succeeded but whose answer
//! the connection lost is the store's error, so the worker answers `Failed` for a requirement that
//! exists. Every other tab write is a compare-and-set or a unique code, so its retry is refused;
//! a mint's retry mints a second requirement, and a requirement is withdrawn, never deleted. Only
//! the insert's error is ambiguous: a refusal [`serve`] gives before it ([`mint_refused`]) is a
//! plain refusal in the tab (re-review L2). The tab does not call any other mint `Failed` a
//! refusal: its notice says the requirement may
//! have been written, the form keeps its text, and the tab re-reads the tree, which is drawn beside
//! the form, for the user to look for it before `Ctrl+S` retries (re-review L1). The check is
//! still the user's: nothing matches the draft against the tree. A connection lost mid-COMMIT
//! takes the worker offline, so that re-read is the mirror's, which may not hold the mint yet; a
//! re-read refused outright puts its own refusal in the notice in place of the hedge.
//!
//! **Requirement drafts** (MOD-118 M4): the snapshot also holds the pending drafts touching its
//! projects, which an agent proposed through `requirement_propose` and no read but this one and
//! the proposing run's `item_read` shows. A person reviews one ([`StoreRequest::RequirementDraftReview`]),
//! accepts it with the texts the form or the modal holds ([`StoreRequest::AcceptRequirementDraft`])
//! or rejects it ([`StoreRequest::RejectRequirementDraft`]); both decisions answer
//! [`StoreReply::RequirementDraftDecided`]. Each passes the maintainer gate on the projects it
//! touches, every spec read before any is claimed, after every input check (D15).
//!
//! The worker fills the author and the box from [`Backend::this_user`] and [`Backend::box_info`];
//! the render side never holds a `UserId` (`R-NF-3`). Nothing here reads the clock: the store
//! stamps every instant.

use htui_core::model::{
    AcceptRequirementDraft, CitationKind, CoverageRow, CoverageState, DraftId, DraftRef,
    DraftStatus, ItemCitation, ItemFilter, ItemId, NewRequirement, NewRequirementArea, Priority,
    ProjectId, Requirement, RequirementArea, RequirementAreaId, RequirementDraftOp,
    RequirementFilter, RequirementId, RequirementPatch, RequirementRevision, RequirementSpec,
    RequirementState, RequirementUpdate, RunId, Scope, StoredRequirementDraft, UserId, WorkspaceId,
    WorkspaceSummary,
};
use htui_core::store::{
    CasOutcome, DraftStore as _, ReadStore as _, Result, StoreError, WriteStore as _,
    accept_requirement_draft_text_refusal, accept_requirement_draft_texts_refusal, already_exists,
    draft_decided, invalid_area_code, requirement_batch_empty, requirement_child_area,
    requirement_draft_stale, requirement_refines_outside_reach, requirement_withdrawn,
};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};
use std::collections::HashMap;

use crate::store_worker::{StoreReply, StoreRequest, WriteOutcome};

/// A body or rationale on its way to the store. `StoreRequest` derives `Debug`, and this is user
/// prose, so it prints its length only ([`crate::templates::TemplateBody`]'s rule).
#[derive(Clone, PartialEq, Eq)]
pub struct RequirementText(String);

impl RequirementText {
    /// Wraps `text`.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Debug for RequirementText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RequirementText")
            .field("len", &self.0.len())
            .finish()
    }
}

/// The whole tab in one read (plan P4, blueprint F-6), widened for the workspace's requirements
/// sub-tab (MOD-118 M1 D1): the scope row's entry beside the members', every live citation of
/// every requirement held, and their coverage derived over the held set (D3).
///
/// `PartialEq` only: [`Requirement`] derives no `Eq`.
#[derive(Debug, Clone, PartialEq)]
pub struct RequirementsSnapshot {
    /// The workspace of the scope read: [`is_for`](Self::is_for) compares it, so two workspaces
    /// with equal project lists (both empty, say) never take each other's reply.
    pub workspace_id: WorkspaceId,
    /// The workspace's scope row's entry (`W-` requirements); `None` without a scope row (or for
    /// the nil startup scope). Kept beside `projects`, never in it.
    pub workspace: Option<ProjectRequirements>,
    /// One entry per id of `scope.project_ids`, in that order.
    pub projects: Vec<ProjectRequirements>,
    /// Every live citation of every requirement held (the scope row's and the members'), per
    /// requirement in `requirement_coverage`'s order; a requirement with none has no key.
    pub coverage: HashMap<RequirementId, Vec<CoverageRow>>,
    /// The coverage of every requirement held and every `outside` one, derived over the held set
    /// and any refiner of a scope-row requirement no entry holds (R1 F7), so a held row's equals
    /// the store walk ([`CoverageState::of_set`], D3); never the walk itself.
    pub states: HashMap<RequirementId, CoverageState>,
    /// The parents named by a held row's `refines_id` that no entry holds (another workspace's
    /// `W-`), one read each, in the order first named.
    pub outside: Vec<Requirement>,
    /// D13 (maintainer, 2026-11-19): the workspace owning each `outside` parent, id and name, for
    /// the notice its `Enter` gives. A parent whose project has no owner workspace has no entry.
    pub outside_owners: HashMap<RequirementId, (WorkspaceId, String)>,
    /// Whether the backend has a writer: `false` offline, where every write key answers
    /// `DATABASE_UNREACHABLE` without a request.
    pub writable: bool,
    /// MOD-118 M4 D13: the pending requirement drafts whose project, or any part's project, is the
    /// scope row or one of the scope's projects, by number. None offline (the table is not
    /// mirrored).
    pub drafts: Vec<StoredRequirementDraft>,
    /// Who proposed each draft of `drafts`: `<project slug>:<item key>` of the proposing run's
    /// item. A draft whose run or item is gone has no entry.
    pub proposers: HashMap<DraftId, String>,
}

/// One scope project's side of the tab.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRequirements {
    /// Which project.
    pub project_id: ProjectId,
    /// The spec header; `None` until the first gated write claims it (PRD D1).
    pub spec: Option<RequirementSpec>,
    /// The project's areas, `(position, code)` order.
    pub areas: Vec<RequirementArea>,
    /// Every requirement of the project, every state, `(area_code, number)` order. Unfiltered:
    /// the view filters with [`matches_filter`] (plan P4).
    pub requirements: Vec<Requirement>,
    /// Whether this user may add areas and create, amend or withdraw requirements here: the
    /// spec's owner, or anyone while there is no spec (plan P5). A mirror that never saw this OS
    /// user is maintainer only of a project with no spec (blueprint F-10).
    pub maintainer: bool,
}

impl RequirementsSnapshot {
    /// Whether this snapshot answers `scope` (the same workspace and project ids, in order), so a
    /// reply for a scope already left is ignored.
    #[must_use]
    pub fn is_for(&self, scope: &Scope) -> bool {
        self.workspace_id == scope.workspace_id
            && self
                .projects
                .iter()
                .map(|entry| entry.project_id)
                .eq(scope.project_ids.iter().copied())
    }

    /// The entries held: the scope row's first, then the members', in scope order.
    fn entries(&self) -> impl Iterator<Item = &ProjectRequirements> {
        self.workspace.iter().chain(&self.projects)
    }

    /// The entry holding `id`: `Some(None)` for the scope row's, `Some(Some(project))` for a
    /// member's; `None` when no entry holds it (an `outside` parent included).
    #[must_use]
    pub fn owner_of(&self, id: RequirementId) -> Option<Option<ProjectId>> {
        let holds = |entry: &ProjectRequirements| entry.requirements.iter().any(|row| row.id == id);
        if self.workspace.as_ref().is_some_and(holds) {
            return Some(None);
        }
        self.projects
            .iter()
            .find(|entry| holds(entry))
            .map(|entry| Some(entry.project_id))
    }

    /// The rows refining `id` held here, in list order (the scope row's, then the members'):
    /// its nested children and its cross-owner splits alike, every state.
    pub fn refinements(&self, id: RequirementId) -> impl Iterator<Item = &Requirement> {
        self.entries()
            .flat_map(|entry| entry.requirements.iter())
            .filter(move |row| row.refines_id == Some(id))
    }

    /// One project's entry.
    #[must_use]
    pub fn project(&self, id: ProjectId) -> Option<&ProjectRequirements> {
        self.projects.iter().find(|entry| entry.project_id == id)
    }

    /// One requirement, from whichever entry holds it (the scope row's or a member's), else
    /// from `outside`.
    #[must_use]
    pub fn requirement(&self, id: RequirementId) -> Option<&Requirement> {
        self.entries()
            .flat_map(|entry| entry.requirements.iter())
            .chain(&self.outside)
            .find(|row| row.id == id)
    }

    /// One area, from whichever project holds it.
    #[must_use]
    pub fn area(&self, id: RequirementAreaId) -> Option<&RequirementArea> {
        self.projects
            .iter()
            .flat_map(|entry| entry.areas.iter())
            .find(|row| row.id == id)
    }
}

impl ProjectRequirements {
    /// The area's requirements, in snapshot order.
    pub fn in_area(&self, area: RequirementAreaId) -> impl Iterator<Item = &Requirement> + '_ {
        self.requirements
            .iter()
            .filter(move |row| row.area_id == area)
    }
}

/// Plan P4's client-side filter: `needle`, trimmed, is a case-insensitive substring of the
/// requirement's key or body. An empty needle matches everything.
#[must_use]
pub fn matches_filter(requirement: &Requirement, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    requirement.key.to_lowercase().contains(&needle)
        || requirement.body.to_lowercase().contains(&needle)
}

/// One requirement for the detail pane (plan P7).
#[derive(Debug, Clone, PartialEq)]
pub struct RequirementDetail {
    /// The requirement as it is now.
    pub requirement: Requirement,
    /// Its live citations, in the store's order.
    pub coverage: Vec<CoverageRow>,
    /// Its revisions in version order, each with its deciding key; `None` offline (the mirror
    /// holds no revisions), drawn as "revisions need the database".
    pub revisions: Option<Vec<RevisionRow>>,
}

/// One revision and the key of the item that decided it.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionRow {
    /// The revision.
    pub revision: RequirementRevision,
    /// The key of `amended_by_item_id`; `None` when the revision names no item or the item is
    /// gone.
    pub deciding_key: Option<String>,
}

/// One item's citations for the Reqs sub-tab (plan P8).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemCitations {
    /// Which item.
    pub item: ItemId,
    /// The item's project: where `candidates` come from.
    pub project_id: ProjectId,
    /// The item's live citations, `suspect` derived, in the store's order.
    pub citations: Vec<ItemCitation>,
    /// The project's active requirements: what `c` can cite.
    pub candidates: Vec<Requirement>,
    /// As [`RequirementsSnapshot::writable`].
    pub writable: bool,
}

/// One pending requirement draft with what its review shows (MOD-118 M4 D15): what
/// [`StoreRequest::RequirementDraftReview`] answers.
#[derive(Debug, Clone, PartialEq)]
pub struct RequirementDraftReview {
    /// The draft, pending.
    pub draft: StoredRequirementDraft,
    /// `<project slug>:<item key>` of the item whose run proposed it; `an agent` when that run or
    /// item is gone.
    pub proposer: String,
    /// The target as it is now (an amend's or a withdraw's head, a split's parent, what a `new`
    /// refines); `None` for a `new` that refines nothing.
    pub target: Option<Requirement>,
    /// The slug of the draft's `project_id`: the owner the gate checks first. A workspace's scope
    /// row is `@<workspace slug>`.
    pub owner_slug: String,
    /// One `(project slug, area code)` per part, in part order: where each is written.
    pub places: Vec<(String, String)>,
    /// Whether the target has moved on since the version the draft was proposed against.
    pub stale: bool,
}

/// The thirteen request names, in [`StoreRequest`] order.
///
/// The views' `Failed` matches read from here. [`StoreRequest::name`]'s arms spell the same
/// thirteen as literals, and the `request_names_match_the_name_arms` test pins them to this list,
/// so a name changed in one place and not the other fails there.
pub const REQUEST_NAMES: [&str; 13] = [
    // Reads: the tab's two, then the sub-tab's.
    "requirements",
    "requirement_detail",
    "item_requirements",
    // The tab's four writes, gated (PRD D1).
    "create_requirement_area",
    "mint_requirements",
    "amend_requirement",
    "withdraw_requirement",
    // The sub-tab's three writes.
    "cite_requirement",
    "uncite_requirement",
    "reconfirm_citation",
    // MOD-118 M4 D15: the requirement drafts' review and its two decisions.
    "requirement_draft_review",
    "accept_requirement_draft",
    "reject_requirement_draft",
];

/// The tab's snapshot read: a refused read leaves the tab with no tree.
pub const READ_NAME: &str = REQUEST_NAMES[0];

/// The tab's detail read.
pub const DETAIL_NAME: &str = REQUEST_NAMES[1];

/// The sub-tab's read.
pub const CITATIONS_NAME: &str = REQUEST_NAMES[2];

/// The tab's batch mint (MOD-118 M3 D12): the one tab write whose retry mints again rather than
/// being refused, so its `Failed` is not known to be a refusal (MOD-59 review M1) unless
/// [`mint_refused`] says so.
pub const MINT_NAME: &str = REQUEST_NAMES[4];

/// Whether `name` is one of the tab's four writes.
#[must_use]
pub fn is_tab_write(name: &str) -> bool {
    REQUEST_NAMES[3..7].contains(&name)
}

/// Whether `name` is one of the sub-tab's three writes.
#[must_use]
pub fn is_citation_write(name: &str) -> bool {
    REQUEST_NAMES[7..10].contains(&name)
}

/// The requirement drafts' review read (MOD-118 M4 D15).
pub const DRAFT_REVIEW_NAME: &str = REQUEST_NAMES[10];

/// The requirement drafts' accept (MOD-118 M4 D15).
pub const DRAFT_ACCEPT_NAME: &str = REQUEST_NAMES[11];

/// The requirement drafts' reject (MOD-118 M4 D15).
pub const DRAFT_REJECT_NAME: &str = REQUEST_NAMES[12];

/// Whether `name` is one of the requirement drafts' two decisions.
#[must_use]
pub fn is_draft_decision(name: &str) -> bool {
    REQUEST_NAMES[11..13].contains(&name)
}

/// Whether `name` is one of the three requirement draft requests.
#[must_use]
pub fn is_draft_request(name: &str) -> bool {
    REQUEST_NAMES[10..13].contains(&name)
}

/// A mint or amend whose body is blank after `trim`.
pub const BLANK_BODY: &str = "a requirement needs a body";

/// An area whose title is blank after `trim`.
pub const BLANK_AREA_TITLE: &str = "an area needs a title";

/// An amend or withdraw whose deciding key is blank after `trim`.
pub const DECIDING_KEY_NEEDED: &str = "an amend or a withdraw names its deciding item by key";

/// PRD D1's refusal; `project` is the slug. The view says the same sentence before sending.
#[must_use]
pub fn not_the_maintainer(project: &str) -> String {
    format!(
        "only the owner of {project}'s requirements can add areas or create, amend or withdraw \
         requirements"
    )
}

/// MOD-118 M3 D12: one element of a batch mint, as the view sends it; the worker mints ids and
/// fills `created_by` and `box_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementDraft {
    /// The area's project: the one the gate checks (MOD-39 blueprint F-7).
    pub project: ProjectId,
    /// The area the requirement is minted in; must be one of `project`'s.
    pub area: RequirementAreaId,
    /// The body.
    pub body: RequirementText,
    /// The rationale.
    pub rationale: RequirementText,
    /// The priority.
    pub priority: Priority,
    /// What it nests under (`NewRequirement::refines_id`).
    pub refines: Refines,
}

/// What a [`RequirementDraft`] refines (MOD-118 M3 D12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refines {
    /// Nothing: a top-level requirement of its area.
    None,
    /// A requirement the store already holds.
    Existing(RequirementId),
    /// An earlier element of the same batch, by its index; strictly less than the element's own.
    Earlier(usize),
}

/// An `Earlier` index that is not before its element (MOD-118 M3 D12). `index` is the element's
/// own position (M3 R1 B-L4), so [`mint_refused`] recognises it whatever index it gave.
#[must_use]
pub fn refines_a_later_element(index: usize) -> String {
    format!("batch element {index} can refine only an element before it")
}

/// An `Earlier` link out of MOD-149 D4's reach (M3 R1 B-L1): the element at `index` cannot refine
/// the earlier one it names, whose freshly minted key no sentence could name before the insert.
#[must_use]
pub fn part_out_of_reach_of_earlier(index: usize) -> String {
    format!("batch element {index} is out of reach of the element it refines")
}

/// One element of a batch mint as [`mint_refused`] reads it: the project's slug, the area, and
/// the key and area code of the requirement it refines, if any.
pub type MintPart<'a> = (&'a str, RequirementAreaId, Option<(&'a str, &'a str)>);

/// MOD-59 re-review L2: whether `message`, a batch mint's `Failed` as the worker renders it, is
/// one of the refusals [`serve`] gives before the insert, so nothing was written: offline, an
/// empty batch, a blank body, an area that is not its project's, an `Earlier` index not before its
/// element or out of reach, or not the maintainer. Each is rendered from the error `serve`
/// builds, so the two cannot drift apart. Anything else may follow a COMMIT whose answer was lost,
/// and the view keeps hedging it. That includes a read failed on the way to the insert, whose
/// sentence is the insert's own.
///
/// `parts` holds one `(project, area, parent)` per element of the batch (MOD-118 M3 D12):
/// `project` is the slug the gate names and `parent` the key and area code of the requirement the
/// element refines. R1 F5: a nested element is also refused before the insert for a parent out of
/// reach, an area other than the parent's, or a withdrawn parent (MOD-149 D4).
#[must_use]
pub fn mint_refused(message: &str, parts: &[MintPart<'_>]) -> bool {
    let per_part = parts.iter().flat_map(|&(project, area, parent)| {
        let nested = parent.into_iter().flat_map(|(key, code)| {
            [
                requirement_refines_outside_reach(key),
                requirement_child_area(key, code),
                requirement_withdrawn(key),
            ]
            .map(StoreError::Constraint)
        });
        [
            area_not_found(area),
            StoreError::Constraint(not_the_maintainer(project)),
        ]
        .into_iter()
        .chain(nested)
    });
    let later = (0..parts.len()).flat_map(|index| {
        [
            refines_a_later_element(index),
            part_out_of_reach_of_earlier(index),
        ]
        .map(StoreError::Constraint)
    });
    [
        offline(),
        blank_body(),
        StoreError::Constraint(requirement_batch_empty()),
    ]
    .into_iter()
    .chain(per_part)
    .chain(later)
    .any(|refusal| refusal.to_string() == message)
}

/// Plan P6: no item of that key in the requirement's project.
#[must_use]
pub fn no_deciding_item(key: &str, project: &str) -> String {
    format!("no item {key} in {project}")
}

/// Plan P9: an `amends` or `withdraws` citation records a decision and stays.
#[must_use]
pub fn decision_citation_stays(kind: CitationKind) -> String {
    format!("a `{kind}` citation records a decision; it is not uncited")
}

/// PRD D4: a human cites `addresses` or `reserves`; `amends` and `withdraws` are recorded by the
/// gated amend and withdraw.
#[must_use]
pub fn decision_citation_not_cited(kind: CitationKind) -> String {
    format!("a `{kind}` citation records a decision; an amend or a withdraw makes it, not a cite")
}

/// PRD D4: an item cites a requirement of its own project; `project` is the item's slug.
#[must_use]
pub fn requirement_of_another_project(key: &str, project: &str) -> String {
    format!("{key} is not a requirement of {project}")
}

/// One read of the scope (MOD-118 M1 D1): this user, the workspace's scope row, then for the
/// scope row and each id of `scope.project_ids`, in that order, the spec, the areas, every
/// requirement and one batch of their citations (D2); then one read per `outside` parent and one
/// for its owner's project, and the workspace list once, normally none; then the refinements of each
/// scope-row requirement, to find a refiner no entry holds (R1 F7, normally none). N reads on
/// purpose, per event and never per keystroke, and never one per member requirement. Coverage
/// is derived here, over the rows held and any such refiner (D3).
///
/// # Errors
/// Whatever the backend reports.
pub async fn snapshot(backend: &Backend, scope: &Scope) -> Result<RequirementsSnapshot> {
    // A mirror that never synced this OS user answers `NotFound`, and that must not cost the
    // whole offline read (blueprint F-10): such a user owns no spec. Any other failure is the
    // read's, so a broken lookup never passes for "read-only" (MOD-39 review).
    let me = match backend.this_user().await {
        Ok(user) => Some(user),
        Err(StoreError::NotFound { .. }) => None,
        Err(other) => return Err(other),
    };
    // The nil startup scope has no workspace to look up (as `scope_row_ref`).
    let scope_row = if scope.workspace_id.as_uuid().is_nil() {
        None
    } else {
        backend.scope_project(scope.workspace_id).await?
    };
    let workspace = match scope_row {
        Some(row) => Some(entry(backend, row, me).await?),
        None => None,
    };
    let mut projects = Vec::with_capacity(scope.project_ids.len());
    for &project_id in &scope.project_ids {
        projects.push(entry(backend, project_id, me).await?);
    }
    let mut coverage: HashMap<RequirementId, Vec<CoverageRow>> = HashMap::new();
    let mut read: Vec<ProjectId> = Vec::with_capacity(projects.len() + 1);
    for project_id in scope_row
        .into_iter()
        .chain(scope.project_ids.iter().copied())
    {
        if read.contains(&project_id) {
            continue;
        }
        read.push(project_id);
        for (id, row) in backend.project_requirement_coverage(project_id).await? {
            coverage.entry(id).or_default().push(row);
        }
    }
    let held: Vec<&Requirement> = workspace
        .iter()
        .chain(&projects)
        .flat_map(|entry| entry.requirements.iter())
        .collect();
    let mut outside: Vec<Requirement> = Vec::new();
    let mut outside_owners = HashMap::new();
    let mut asked: Vec<RequirementId> = Vec::new();
    // R1 F12: the workspace list, read once for every outside parent's owner.
    let mut listed: Option<Vec<WorkspaceSummary>> = None;
    for parent in held.iter().filter_map(|row| row.refines_id) {
        if asked.contains(&parent) || held.iter().any(|row| row.id == parent) {
            continue;
        }
        asked.push(parent);
        let Some(row) = backend.requirement(parent).await? else {
            continue;
        };
        if let Some(owner) = owner_workspace(backend, row.project_id, &mut listed).await? {
            outside_owners.insert(row.id, owner);
        }
        outside.push(row);
    }
    let beyond = refiners_beyond(backend, workspace.as_ref(), &held).await?;
    let states = if beyond.is_empty() {
        CoverageState::of_set(held.iter().copied().chain(&outside), &coverage)
    } else {
        let mut citations = coverage.clone();
        for (row, rows) in &beyond {
            citations.insert(row.id, rows.clone());
        }
        CoverageState::of_set(
            held.iter()
                .copied()
                .chain(&outside)
                .chain(beyond.iter().map(|(row, _)| row)),
            &citations,
        )
    };
    let (drafts, proposers) = drafts_touching(backend, &read).await?;
    Ok(RequirementsSnapshot {
        workspace_id: scope.workspace_id,
        workspace,
        projects,
        coverage,
        states,
        outside,
        outside_owners,
        writable: backend.writer().is_some(),
        drafts,
        proposers,
    })
}

/// MOD-118 M4 D13: the pending requirement drafts touching `projects` (the scope row and the
/// scope's projects) and who proposed each, read through the writer: the table is online only, so
/// offline holds none. As the waiting list's draft read, a failure but [`StoreError::Unreachable`]
/// leaves the sub-tab its tree and no draft rows; an unreachable one propagates so the worker goes
/// offline. A proposer's label that cannot be read is left out the same way ([`proposers_of`]).
async fn drafts_touching(
    backend: &Backend,
    projects: &[ProjectId],
) -> Result<(Vec<StoredRequirementDraft>, HashMap<DraftId, String>)> {
    let Some(writer) = backend.writer() else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let drafts = match writer.requirement_drafts_touching(projects).await {
        Ok(drafts) => drafts,
        Err(err @ StoreError::Unreachable(_)) => return Err(err),
        Err(err) => {
            tracing::warn!(%err, "the requirements' draft read failed; listing none");
            return Ok((Vec::new(), HashMap::new()));
        }
    };
    let proposers = proposers_of(&drafts, |run| proposer_of(backend, run)).await?;
    Ok((drafts, proposers))
}

/// Who proposed each of `drafts`, by `lookup` once per run. The label is a cosmetic: a lookup
/// that fails but with [`StoreError::Unreachable`] leaves that run's drafts with none (a row then
/// says nothing of who proposed it) rather than blanking the whole snapshot; an unreachable one
/// propagates, as the draft read's does.
async fn proposers_of<F, Fut>(
    drafts: &[StoredRequirementDraft],
    mut lookup: F,
) -> Result<HashMap<DraftId, String>>
where
    F: FnMut(RunId) -> Fut,
    Fut: Future<Output = Result<Option<String>>>,
{
    let mut proposers = HashMap::new();
    let mut by_run: HashMap<RunId, Option<String>> = HashMap::new();
    for draft in drafts {
        let label = match by_run.get(&draft.run_id) {
            Some(label) => label.clone(),
            None => {
                let label = match lookup(draft.run_id).await {
                    Ok(label) => label,
                    Err(err @ StoreError::Unreachable(_)) => return Err(err),
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            run = %draft.run_id,
                            "a draft's proposer lookup failed; listing its drafts with none"
                        );
                        None
                    }
                };
                by_run.insert(draft.run_id, label.clone());
                label
            }
        };
        if let Some(label) = label {
            proposers.insert(draft.id, label);
        }
    }
    Ok(proposers)
}

/// `<project slug>:<item key>` of the item `run` belongs to, as the draft rows and the review's
/// title name who proposed; `None` when the run or its item is gone (or the run is a chat's).
async fn proposer_of(backend: &Backend, run: RunId) -> Result<Option<String>> {
    let Some(item) = backend.run(run).await?.and_then(|row| row.item_id) else {
        return Ok(None);
    };
    let Some(item) = backend.item(item).await? else {
        return Ok(None);
    };
    Ok(Some(format!(
        "{}:{}",
        project_label(backend, item.project_id).await?,
        item.key
    )))
}

/// R1 F7: the refiners of the scope row's requirements that no entry holds (a project that
/// refined a `W-` requirement and has since left the workspace), each with its own refinements
/// below it and every one's live citations, so [`CoverageState::of_set`] over the held rows and
/// these equals the store walk. One `requirement_refinements` read per scope-row requirement, and
/// two more per refiner found (normally none). They decide states only; nothing draws them.
async fn refiners_beyond(
    backend: &Backend,
    workspace: Option<&ProjectRequirements>,
    held: &[&Requirement],
) -> Result<Vec<(Requirement, Vec<CoverageRow>)>> {
    let mut beyond: Vec<(Requirement, Vec<CoverageRow>)> = Vec::new();
    let mut queue: Vec<RequirementId> = workspace
        .iter()
        .flat_map(|entry| entry.requirements.iter().map(|row| row.id))
        .collect();
    while let Some(id) = queue.pop() {
        for row in backend.requirement_refinements(id).await? {
            if held.iter().any(|seen| seen.id == row.id)
                || beyond.iter().any(|(seen, _)| seen.id == row.id)
            {
                continue;
            }
            let citations = backend.requirement_coverage(row.id).await?;
            queue.push(row.id);
            beyond.push((row, citations));
        }
    }
    Ok(beyond)
}

/// One entry of the snapshot: `project`'s spec, areas and every requirement.
async fn entry(
    backend: &Backend,
    project_id: ProjectId,
    me: Option<UserId>,
) -> Result<ProjectRequirements> {
    let spec = backend.requirement_spec(project_id).await?;
    let maintainer = spec.as_ref().is_none_or(|spec| Some(spec.owner_id) == me);
    Ok(ProjectRequirements {
        project_id,
        areas: backend.requirement_areas(project_id).await?,
        requirements: backend
            .requirements(project_id, &RequirementFilter::default())
            .await?,
        spec,
        maintainer,
    })
}

/// The workspace owning `project` when it is a scope row, id and name; `None` for a plain
/// project, or a project or workspace row the store no longer holds. `listed` is the workspace
/// list, read on the first call that needs it and kept for the rest of the snapshot (R1 F12).
async fn owner_workspace(
    backend: &Backend,
    project: ProjectId,
    listed: &mut Option<Vec<WorkspaceSummary>>,
) -> Result<Option<(WorkspaceId, String)>> {
    let Some(owner) = backend
        .project(project)
        .await?
        .and_then(|row| row.owner_workspace_id)
    else {
        return Ok(None);
    };
    // `Backend` reads no single workspace (`WriteStore::workspace` is the writer's, and an
    // offline box has none); the list is one read too, and it is the one the tab lists.
    let workspaces = match listed {
        Some(workspaces) => workspaces,
        None => listed.insert(backend.workspaces().await?),
    };
    Ok(workspaces
        .iter()
        .find(|row| row.workspace_id == owner)
        .map(|row| (owner, row.name.clone())))
}

/// One requirement with its coverage and revisions (plan P7).
///
/// # Errors
/// [`StoreError::NotFound`] `{ entity: "requirement" }` for an unknown id; whatever else the
/// backend reports.
pub async fn detail(backend: &Backend, id: RequirementId) -> Result<RequirementDetail> {
    let requirement = backend
        .requirement(id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement",
            id: id.to_string(),
        })?;
    let coverage = backend.requirement_coverage(id).await?;
    // `None` is the mirror's "not cached" and stays `None`: the pane says revisions need the
    // database rather than showing an empty history.
    let revisions = match backend.requirement_revisions(id).await? {
        Some(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for revision in rows {
                let deciding_key = match revision.amended_by_item_id {
                    Some(item) => backend.item(item).await?.map(|row| row.key),
                    None => None,
                };
                out.push(RevisionRow {
                    revision,
                    deciding_key,
                });
            }
            Some(out)
        }
        None => None,
    };
    Ok(RequirementDetail {
        requirement,
        coverage,
        revisions,
    })
}

/// One item's citations and what it could cite (plan P8).
///
/// # Errors
/// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item; whatever else the backend
/// reports.
pub async fn citations(backend: &Backend, item: ItemId) -> Result<ItemCitations> {
    let project_id = item_project(backend, item).await?;
    let active = RequirementFilter {
        states: Some(vec![RequirementState::Active]),
        ..RequirementFilter::default()
    };
    Ok(ItemCitations {
        item,
        project_id,
        citations: backend.item_requirements(item).await?,
        candidates: backend.requirements(project_id, &active).await?,
        writable: backend.writer().is_some(),
    })
}

/// What one tab write did (MOD-59 D2), carried by [`StoreReply::RequirementWritten`] beside the
/// scope re-read. Ids, codes, keys and versions only: a body stays in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequirementWrite {
    /// [`StoreRequest::CreateRequirementArea`]: the area landed.
    Area {
        /// The area's id.
        id: RequirementAreaId,
        /// Its code, as stored (trimmed).
        code: String,
    },
    /// [`StoreRequest::MintRequirements`]: the batch landed whole, every row at version 1
    /// (MOD-118 M3 D12).
    Minted {
        /// The id the worker minted for the batch's first row.
        id: RequirementId,
        /// Its key, `R-<code>-<number>` (or `W-` for a workspace requirement).
        key: String,
        /// The keys of the batch's other rows, in batch order; empty for a one-element batch.
        split: Vec<String>,
    },
    /// [`StoreRequest::AmendRequirement`] at the head: the new head.
    Amended {
        /// The requirement.
        id: RequirementId,
        /// Its key.
        key: String,
        /// The version written.
        version: i32,
    },
    /// [`StoreRequest::WithdrawRequirement`] at the head.
    Withdrawn {
        /// The requirement.
        id: RequirementId,
        /// Its key.
        key: String,
    },
}

impl RequirementWrite {
    /// The [`StoreRequest::name`] of the write this answers: what the tab's `busy` holds while it
    /// is in flight, so only that write lands on it (MOD-59 D4).
    #[must_use]
    pub const fn request_name(&self) -> &'static str {
        match self {
            Self::Area { .. } => REQUEST_NAMES[3],
            Self::Minted { .. } => REQUEST_NAMES[4],
            Self::Amended { .. } => REQUEST_NAMES[5],
            Self::Withdrawn { .. } => REQUEST_NAMES[6],
        }
    }
}

/// Serves one requirement request, off the UI task.
///
/// The tab's read answers [`StoreReply::Requirements`]. A tab write answers
/// [`StoreReply::RequirementWritten`] when it applied, even when only the re-read after it failed
/// (MOD-59 D1, D5), and an amend or withdraw that missed its version answers
/// [`StoreReply::RequirementsStale`]; a refusal stays an error.
///
/// # Errors
/// Whatever the seam reports; offline, [`StoreError::Unreachable`] with `DATABASE_UNREACHABLE`
/// for the seven writes and the three draft requests; [`StoreError::Constraint`] for a refused
/// input or a user who is not the maintainer; [`StoreError::Backend`] for a request that is not
/// one of this module's thirteen.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    match request {
        StoreRequest::Requirements(scope) => Ok(StoreReply::Requirements(Box::new(
            snapshot(backend, scope).await?,
        ))),
        StoreRequest::RequirementDetail(id) => Ok(StoreReply::RequirementDetail(Box::new(
            detail(backend, *id).await?,
        ))),
        StoreRequest::ItemRequirements(item) => Ok(StoreReply::ItemCitations(Box::new(
            citations(backend, *item).await?,
        ))),
        StoreRequest::CreateRequirementArea {
            scope,
            project,
            code,
            title,
        } => {
            let writer = write_access(backend)?;
            let code = code.trim();
            if !RequirementArea::code_is_valid(code) {
                return Err(StoreError::Constraint(invalid_area_code(code)));
            }
            let title = title.trim();
            if title.is_empty() {
                return Err(StoreError::Constraint(BLANK_AREA_TITLE.to_owned()));
            }
            // Read before the gate: a code the project already has is the store's refusal, and
            // the store would give it only after the gate had claimed a spec (blueprint F-9).
            let areas = writer.requirement_areas(*project).await?;
            if areas.iter().any(|area| area.code == code) {
                return Err(StoreError::Constraint(already_exists(
                    "requirement_area.code",
                    code,
                )));
            }
            let position = areas
                .iter()
                .map(|area| area.position)
                .max()
                .map_or(0, |last| last + 1);
            let me = backend.this_user().await?;
            gate(backend, &writer, *project, me).await?;
            let area = writer
                .create_requirement_area(NewRequirementArea {
                    id: RequirementAreaId::new(),
                    project_id: *project,
                    code: code.to_owned(),
                    title: title.to_owned(),
                    description: String::new(),
                    position,
                })
                .await?;
            let landed = RequirementWrite::Area {
                id: area.id,
                code: area.code,
            };
            answer(backend, scope, WriteOutcome::Applied(landed)).await
        }
        StoreRequest::MintRequirements { scope, batch } => {
            let writer = write_access(backend)?;
            let mut rows = mint_batch(backend, &writer, batch)
                .await?
                .into_iter()
                .map(|row| (row.id, row.key));
            // The store answers one row per element, and the batch is not empty. No row after a
            // COMMIT is the store's fault, not a refusal: `mint_refused` does not know it, so the
            // view hedges (M3 R1 B-L3).
            let Some((id, key)) = rows.next() else {
                return Err(batch_answered_no_row());
            };
            let landed = RequirementWrite::Minted {
                id,
                key,
                split: rows.map(|(_, key)| key).collect(),
            };
            answer(backend, scope, WriteOutcome::Applied(landed)).await
        }
        StoreRequest::AmendRequirement {
            scope,
            id,
            expected_version,
            body,
            rationale,
            priority,
            deciding,
        } => {
            let writer = write_access(backend)?;
            refuse_blank_body(body)?;
            let project = revisable(backend, *id, *expected_version).await?;
            let deciding = deciding_item(backend, scope, project, deciding).await?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            gate(backend, &writer, project, me).await?;
            let patch = RequirementPatch {
                body: Some(body.as_str().to_owned()),
                rationale: Some(rationale.as_str().to_owned()),
                priority: Some(*priority),
                author_id: me,
                box_id,
                reason: "amended".to_owned(),
            };
            let landed = match writer
                .amend_requirement(*id, *expected_version, patch, deciding)
                .await?
            {
                RequirementUpdate::Updated(row) => {
                    WriteOutcome::Applied(RequirementWrite::Amended {
                        id: row.id,
                        key: row.key,
                        version: row.version,
                    })
                }
                RequirementUpdate::Diverged { .. } => WriteOutcome::Stale(()),
            };
            answer(backend, scope, landed).await
        }
        StoreRequest::WithdrawRequirement {
            scope,
            id,
            expected_version,
            deciding,
        } => {
            let writer = write_access(backend)?;
            let project = revisable(backend, *id, *expected_version).await?;
            let deciding = deciding_item(backend, scope, project, deciding).await?;
            let me = backend.this_user().await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            gate(backend, &writer, project, me).await?;
            let landed = match writer
                .withdraw_requirement(*id, *expected_version, deciding, me, box_id)
                .await?
            {
                RequirementUpdate::Updated(row) => {
                    WriteOutcome::Applied(RequirementWrite::Withdrawn {
                        id: row.id,
                        key: row.key,
                    })
                }
                RequirementUpdate::Diverged { .. } => WriteOutcome::Stale(()),
            };
            answer(backend, scope, landed).await
        }
        StoreRequest::CiteRequirement {
            item,
            requirement,
            kind,
        } => {
            let writer = write_access(backend)?;
            // PRD D4, checked before the store: it would take `amends` / `withdraws` too, and a
            // requirement of any project.
            if matches!(kind, CitationKind::Amends | CitationKind::Withdraws) {
                return Err(StoreError::Constraint(decision_citation_not_cited(*kind)));
            }
            let project = item_project(backend, *item).await?;
            let cited =
                backend
                    .requirement(*requirement)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "requirement",
                        id: requirement.to_string(),
                    })?;
            if cited.project_id != project {
                return Err(StoreError::Constraint(requirement_of_another_project(
                    &cited.key,
                    &project_label(backend, project).await?,
                )));
            }
            // `None`: a human citation, which is what `proposed_by_step_id` records (ANA-11 §4.3).
            writer.cite(*item, *requirement, *kind, None).await?;
            answer_citations(backend, *item).await
        }
        StoreRequest::UnciteRequirement {
            item,
            requirement,
            kind,
        } => {
            let writer = write_access(backend)?;
            if matches!(kind, CitationKind::Amends | CitationKind::Withdraws) {
                return Err(StoreError::Constraint(decision_citation_stays(*kind)));
            }
            writer.uncite(*item, *requirement, *kind).await?;
            answer_citations(backend, *item).await
        }
        StoreRequest::ReconfirmCitation {
            item,
            requirement,
            kind,
        } => {
            let writer = write_access(backend)?;
            writer.reconfirm(*item, *requirement, *kind).await?;
            answer_citations(backend, *item).await
        }
        StoreRequest::RequirementDraftReview { draft, .. } => {
            let writer = write_access(backend)?;
            let found = pending_requirement_draft(&writer, *draft).await?;
            Ok(StoreReply::RequirementDraftReview(Box::new(
                review_of(backend, found).await?,
            )))
        }
        StoreRequest::AcceptRequirementDraft {
            scope,
            draft,
            texts,
        } => {
            let writer = write_access(backend)?;
            let found = pending_requirement_draft(&writer, *draft).await?;
            // Every input check before the gate, in the store's order (D7), so a refused accept
            // claims no spec (blueprint F-9).
            if let Some(refusal) = accept_requirement_draft_texts_refusal(&found, texts)
                .or_else(|| accept_requirement_draft_text_refusal(found.op, texts))
            {
                return Err(StoreError::Constraint(refusal));
            }
            refuse_a_moved_head(backend, &found).await?;
            // The draft's project, and for a mint every kept part's: a split's parts are the
            // members' projects, and the person may keep only some of them.
            let kept = texts.iter().filter_map(|text| {
                found
                    .parts
                    .iter()
                    .find(|part| part.position == text.position)
                    .map(|part| part.project_id)
            });
            let projects: Vec<ProjectId> = [found.project_id].into_iter().chain(kept).collect();
            let me = backend.this_user().await?;
            gate_all(backend, &writer, &projects, me).await?;
            let box_id = backend.box_info().await?.map(|row| row.box_id);
            let accepted = writer
                .accept_requirement_draft(AcceptRequirementDraft {
                    draft: *draft,
                    decided_by: me,
                    box_id,
                    texts: texts.clone(),
                })
                .await?;
            let keys = accepted
                .minted
                .iter()
                .chain(&accepted.revised)
                .map(|row| row.key.clone())
                .collect();
            Ok(decided(backend, scope, accepted.draft.reference(), Some(keys)).await)
        }
        StoreRequest::RejectRequirementDraft { scope, draft } => {
            let writer = write_access(backend)?;
            let found = pending_requirement_draft(&writer, *draft).await?;
            // OQ3: a reject takes the accept's check, over every part's project.
            let projects: Vec<ProjectId> = [found.project_id]
                .into_iter()
                .chain(found.parts.iter().map(|part| part.project_id))
                .collect();
            let me = backend.this_user().await?;
            gate_all(backend, &writer, &projects, me).await?;
            let rejected = writer.reject_requirement_draft(*draft, me, None).await?;
            Ok(decided(backend, scope, rejected.reference(), None).await)
        }
        // `try_serve` routes exactly this module's thirteen variants here, so the last arm is
        // unreachable from the shell; a caller that reached it anyway is better told which request
        // it sent than killed.
        other => Err(StoreError::Backend(format!(
            "not a requirement request: {}",
            other.name()
        ))),
    }
}

/// MOD-118 M3 D12: the batch mint up to the store's call. Every input is checked first, in batch
/// order (a blank body, an area not of its project, an `Earlier` index not before its element);
/// then every distinct project's spec is read, and a project someone else owns refuses the batch
/// before any spec is claimed; only then are the unowned ones claimed (MOD-39 blueprint F-9), so a
/// batch refused up to here claims nothing. An `Earlier` link is also checked against MOD-149
/// D4's reach before any claim (M3 R1 B-L1); the store checks it again, for a race. The ids are
/// minted here and an `Earlier` index becomes that element's id.
///
/// M3 R1 B-L2: the claims are written before the store's call, outside its transaction, so a
/// refusal inside it (a parent of another area, withdrawn by a race) mints nothing but leaves the
/// unowned specs claimed, as the single mint always has.
async fn mint_batch(
    backend: &Backend,
    writer: &Writer,
    batch: &[RequirementDraft],
) -> Result<Vec<Requirement>> {
    if batch.is_empty() {
        return Err(StoreError::Constraint(requirement_batch_empty()));
    }
    // Each distinct project once, in the order the batch first names it, with its areas.
    let mut projects: Vec<(ProjectId, Vec<RequirementAreaId>)> = Vec::new();
    for (index, draft) in batch.iter().enumerate() {
        refuse_blank_body(&draft.body)?;
        // The area must be its project's: the gate checks `project`, so an area of another
        // project would slip a write past that project's owner (blueprint F-7).
        let at = match projects.iter().position(|(id, _)| *id == draft.project) {
            Some(at) => at,
            None => {
                let areas = backend.requirement_areas(draft.project).await?;
                projects.push((draft.project, areas.iter().map(|row| row.id).collect()));
                projects.len() - 1
            }
        };
        if !projects[at].1.contains(&draft.area) {
            return Err(area_not_found(draft.area));
        }
        if let Refines::Earlier(earlier) = draft.refines {
            if earlier >= index {
                return Err(StoreError::Constraint(refines_a_later_element(index)));
            }
            let parent = batch[earlier].project;
            if parent != draft.project
                && !refinement_reaches(backend, writer, parent, draft.project).await?
            {
                return Err(StoreError::Constraint(part_out_of_reach_of_earlier(index)));
            }
        }
    }
    let me = backend.this_user().await?;
    let box_id = backend.box_info().await?.map(|row| row.box_id);
    let named: Vec<ProjectId> = projects.iter().map(|(project, _)| *project).collect();
    gate_all(backend, writer, &named, me).await?;
    let ids: Vec<RequirementId> = batch.iter().map(|_| RequirementId::new()).collect();
    let elements = batch
        .iter()
        .zip(&ids)
        .map(|(draft, id)| {
            let new = NewRequirement {
                id: *id,
                body: draft.body.as_str().to_owned(),
                rationale: draft.rationale.as_str().to_owned(),
                priority: draft.priority,
                created_by: me,
                box_id,
                // The store refuses a parent out of reach, of another area or withdrawn
                // (MOD-149), and its sentence reaches the view.
                refines_id: match draft.refines {
                    Refines::None => None,
                    Refines::Existing(parent) => Some(parent),
                    Refines::Earlier(earlier) => Some(ids[earlier]),
                },
            };
            (draft.area, new)
        })
        .collect();
    writer.mint_requirements(elements).await
}

/// MOD-149 D4's cross-owner reach, read before any claim (M3 R1 B-L1): `child` is a plain project
/// and `parent` the scope row of a workspace `child` is a member of. The nested case (one
/// project) is the caller's; a row that is gone reaches nothing.
async fn refinement_reaches(
    backend: &Backend,
    writer: &Writer,
    parent: ProjectId,
    child: ProjectId,
) -> Result<bool> {
    let Some(child_row) = backend.project(child).await? else {
        return Ok(false);
    };
    if child_row.owner_workspace_id.is_some() {
        return Ok(false);
    }
    let Some(workspace) = backend
        .project(parent)
        .await?
        .and_then(|row| row.owner_workspace_id)
    else {
        return Ok(false);
    };
    Ok(writer
        .workspace_projects(workspace)
        .await?
        .iter()
        .any(|link| link.project_id == child))
}

/// A batch mint the store answered with no row (M3 R1 B-L3): not a refusal, since a COMMIT may
/// have happened.
fn batch_answered_no_row() -> StoreError {
    StoreError::Backend("the store answered no row for a batch mint".to_owned())
}

/// The writer, or the refusal every requirement write answers offline.
fn write_access(backend: &Backend) -> Result<Writer> {
    backend.writer().ok_or_else(offline)
}

/// The refusal of every requirement write offline, before anything is sent.
fn offline() -> StoreError {
    StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())
}

/// [`BLANK_BODY`] for a body that is blank after `trim`.
fn refuse_blank_body(body: &RequirementText) -> Result<()> {
    if body.as_str().trim().is_empty() {
        Err(blank_body())
    } else {
        Ok(())
    }
}

/// A mint or amend refused for a blank body.
fn blank_body() -> StoreError {
    StoreError::Constraint(BLANK_BODY.to_owned())
}

/// A mint into an area that is not the project's (blueprint F-7).
fn area_not_found(area: RequirementAreaId) -> StoreError {
    StoreError::NotFound {
        entity: "requirement_area",
        id: area.to_string(),
    }
}

/// The project of a requirement about to be amended or withdrawn at `expected_version`. A
/// requirement is never deleted, so `NotFound` is not a race here and stays an error rather than a
/// stale answer.
///
/// A requirement withdrawn at `expected_version` is refused here, in the store's words
/// ([`requirement_withdrawn`]): the store refuses it only after [`gate`] has claimed a spec
/// (blueprint F-9). At any other version it goes on, because the store checks divergence first
/// and answers stale.
async fn revisable(
    backend: &Backend,
    id: RequirementId,
    expected_version: i32,
) -> Result<ProjectId> {
    let row = backend
        .requirement(id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement",
            id: id.to_string(),
        })?;
    if row.version == expected_version && row.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&row.key)));
    }
    Ok(row.project_id)
}

/// The item's project.
async fn item_project(backend: &Backend, item: ItemId) -> Result<ProjectId> {
    backend
        .item(item)
        .await?
        .map(|row| row.project_id)
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: item.to_string(),
        })
}

/// The project's slug, or its id when the row is gone: for refusal sentences only.
async fn project_label(backend: &Backend, project: ProjectId) -> Result<String> {
    Ok(backend
        .project(project)
        .await?
        .map_or_else(|| project.to_string(), |row| row.slug))
}

/// Plan P6 and blueprint F-11: the item of `project` whose key is exactly `key`, trimmed and
/// ASCII upper-cased (item keys are ASCII upper). The store's text filter narrows the read, and
/// the exact match drops what it also finds (`ANA-10` for `ANA-1`, a title containing the key).
///
/// The read's scope is `project` alone, in the request's workspace: `items` never looks outside
/// its scope, so the request's own scope would refuse every key of a requirement whose project it
/// has left (a scope switch while the form was open).
async fn deciding_item(
    backend: &Backend,
    scope: &Scope,
    project: ProjectId,
    key: &str,
) -> Result<ItemId> {
    let wanted = key.trim().to_ascii_uppercase();
    if wanted.is_empty() {
        return Err(StoreError::Constraint(DECIDING_KEY_NEEDED.to_owned()));
    }
    let only = Scope {
        workspace_id: scope.workspace_id,
        project_ids: vec![project],
    };
    let filter = ItemFilter {
        project_ids: Some(vec![project]),
        text: Some(wanted.clone()),
        ..ItemFilter::default()
    };
    let found = backend
        .items(&only, &filter)
        .await?
        .into_iter()
        .find(|row| row.key == wanted);
    match found {
        Some(row) => Ok(row.id),
        None => Err(StoreError::Constraint(no_deciding_item(
            &wanted,
            &project_label(backend, project).await?,
        ))),
    }
}

/// Plan P5, PRD D1, blueprint F-9: the last step before a gated write. The spec's owner passes;
/// with no spec, this write claims it for `me` first. A `Stale` claim means another session
/// created the spec between the read and the write, and its owner decides, as it would have had
/// the read come a moment later.
async fn gate(backend: &Backend, writer: &Writer, project: ProjectId, me: UserId) -> Result<()> {
    let read = writer.requirement_spec(project).await?;
    gate_after_read(backend, writer, project, me, read).await
}

/// [`gate`] from its read on, apart so a test can hand it the `None` that a racing claim has made
/// stale.
async fn gate_after_read(
    backend: &Backend,
    writer: &Writer,
    project: ProjectId,
    me: UserId,
    read: Option<RequirementSpec>,
) -> Result<()> {
    let owner = match read {
        Some(spec) => spec.owner_id,
        None => match writer
            .set_requirement_spec(project, None, me, String::new())
            .await?
        {
            CasOutcome::Applied(spec) => spec.owner_id,
            // Another session's claim won; its owner decides, and that may not be `me`.
            CasOutcome::Stale(spec) => spec.owner_id,
        },
    };
    if owner == me {
        Ok(())
    } else {
        Err(StoreError::Constraint(not_the_maintainer(
            &project_label(backend, project).await?,
        )))
    }
}

/// Every spec of `projects` read before any is claimed (MOD-39 F-9): a foreign owner anywhere
/// refuses the write with nothing claimed, and only then are the unowned specs claimed for `me`.
/// A project named twice is checked once.
async fn gate_all(
    backend: &Backend,
    writer: &Writer,
    projects: &[ProjectId],
    me: UserId,
) -> Result<()> {
    let mut seen: Vec<ProjectId> = Vec::new();
    let mut unowned = Vec::new();
    for &project in projects {
        if seen.contains(&project) {
            continue;
        }
        seen.push(project);
        match writer.requirement_spec(project).await? {
            Some(spec) if spec.owner_id != me => {
                return Err(StoreError::Constraint(not_the_maintainer(
                    &project_label(backend, project).await?,
                )));
            }
            Some(_) => {}
            None => unowned.push(project),
        }
    }
    for project in unowned {
        gate_after_read(backend, writer, project, me, None).await?;
    }
    Ok(())
}

/// MOD-118 M4 D7, D15: the requirement draft `id`, pending: `NotFound` (`requirement_draft`) for
/// an unknown one, the store's [`draft_decided`] refusal for an accepted or rejected one.
async fn pending_requirement_draft(writer: &Writer, id: DraftId) -> Result<StoredRequirementDraft> {
    let draft = writer
        .requirement_draft(id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement_draft",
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

/// MOD-118 M4 D7: an `amend` or `withdraw` draft whose target has moved on since the version it
/// was proposed against is refused in the store's words ([`requirement_draft_stale`]); one whose
/// target is withdrawn at that version in [`requirement_withdrawn`]'s. The store refuses both
/// after the gate would have claimed a spec, so the worker reads them first (blueprint F-9).
async fn refuse_a_moved_head(backend: &Backend, draft: &StoredRequirementDraft) -> Result<()> {
    let (Some(target), Some(base)) = (draft.target_id, draft.base_version) else {
        return Ok(());
    };
    if !matches!(
        draft.op,
        RequirementDraftOp::Amend | RequirementDraftOp::Withdraw
    ) {
        return Ok(());
    }
    let head = backend
        .requirement(target)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement",
            id: target.to_string(),
        })?;
    if head.version != base {
        return Err(StoreError::Constraint(requirement_draft_stale(
            draft.reference(),
            &head.key,
            base,
            head.version,
        )));
    }
    if head.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
    }
    Ok(())
}

/// MOD-118 M4 D15: what the review of `draft` shows, read from the backend.
async fn review_of(
    backend: &Backend,
    draft: StoredRequirementDraft,
) -> Result<RequirementDraftReview> {
    let proposer = proposer_of(backend, draft.run_id)
        .await?
        .unwrap_or_else(|| "an agent".to_owned());
    let target = match draft.target_id {
        Some(id) => backend.requirement(id).await?,
        None => None,
    };
    let owner_slug = project_label(backend, draft.project_id).await?;
    let mut places = Vec::with_capacity(draft.parts.len());
    for part in &draft.parts {
        places.push((
            project_label(backend, part.project_id).await?,
            part.area_code.clone(),
        ));
    }
    let stale = matches!(
        (draft.base_version, &target),
        (Some(base), Some(head)) if head.version != base
    );
    Ok(RequirementDraftReview {
        draft,
        proposer,
        target,
        owner_slug,
        places,
        stale,
    })
}

/// MOD-118 M4 D15: the reply to a decision that applied, with the scope re-read. A re-read that
/// fails leaves `snapshot` `None`: the decision landed either way, and the view reads again when
/// it is switched back to.
async fn decided(
    backend: &Backend,
    scope: &Scope,
    draft: DraftRef,
    accepted: Option<Vec<String>>,
) -> StoreReply {
    StoreReply::RequirementDraftDecided {
        draft,
        accepted,
        snapshot: snapshot(backend, scope).await.ok().map(Box::new),
    }
}

/// The scope re-read after a tab write (MOD-59 D1, D5): `RequirementWritten` naming what `landed`
/// wrote, or `RequirementsStale` when an amend or withdraw missed its version. The worker
/// re-reads rather than handing the view the row the outcome carries: the view renders a tree, and
/// a row patched in locally would be a second source of truth. A re-read that fails after an
/// applied write still answers `RequirementWritten`, because the write landed; after a missed one
/// it stays an error (D3).
async fn answer(
    backend: &Backend,
    scope: &Scope,
    landed: WriteOutcome<RequirementWrite>,
) -> Result<StoreReply> {
    let fresh = snapshot(backend, scope).await;
    landed.answer(fresh, written, |snapshot, ()| {
        StoreReply::RequirementsStale(Box::new(snapshot))
    })
}

/// MOD-59 D5: the reply to a tab write that applied, whatever its re-read came to. A failed
/// re-read travels as its `StoreError` rendered through `Display`, the sentence `Failed` would
/// carry. An unreachable re-read is then no `Err` to the worker loop: it reaches neither its
/// `go_offline` nor the status line, and the refresher's health pass takes the backend offline
/// instead.
fn written(reread: Result<RequirementsSnapshot>, outcome: RequirementWrite) -> StoreReply {
    StoreReply::RequirementWritten {
        snapshot: reread.map(Box::new).map_err(|err| err.to_string()),
        outcome,
    }
}

/// The item's citations re-read after a citation write.
async fn answer_citations(backend: &Backend, item: ItemId) -> Result<StoreReply> {
    Ok(StoreReply::ItemCitations(Box::new(
        citations(backend, item).await?,
    )))
}

#[cfg(test)]
mod tests {
    use super::{
        BLANK_AREA_TITLE, BLANK_BODY, CITATIONS_NAME, DECIDING_KEY_NEEDED, DETAIL_NAME,
        DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, DRAFT_REVIEW_NAME, ItemCitations, READ_NAME,
        REQUEST_NAMES, Refines, RequirementDetail, RequirementDraft, RequirementText,
        RequirementWrite, RequirementsSnapshot, batch_answered_no_row, decision_citation_not_cited,
        decision_citation_stays, gate_after_read, is_citation_write, is_draft_decision,
        is_draft_request, is_tab_write, matches_filter, mint_refused, no_deciding_item,
        not_the_maintainer, part_out_of_reach_of_earlier, refines_a_later_element,
        requirement_of_another_project, serve, written,
    };
    use crate::store_worker::{self, StoreReply, StoreRequest};
    use chrono::TimeDelta;
    use htui_core::fixtures::{self, ids};
    use htui_core::model::{
        AppUser, CitationKind, CoverageState, ItemId, NewRequirement, NewRequirementArea, Priority,
        ProjectId, RequirementAreaId, RequirementFilter, RequirementId, RequirementSpec,
        RequirementState, RequirementUpdate, Scope, UserId, WorkspaceProject,
    };
    use htui_core::store::{
        MemStore, ReadStore as _, StoreError, WriteStore as _, already_exists, invalid_area_code,
        requirement_batch_empty, requirement_child_area, requirement_coverage_state,
        requirement_refines_outside_reach, requirement_withdrawn,
    };
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

    fn demo() -> Backend {
        Backend::memory(MemStore::demo())
    }

    /// The demo with a second user created a day before the fixture's, so `MemStore::this_user`
    /// (the earliest row) is the stranger and `htui`'s spec owner, `ids::USER`, is not.
    fn stranger_first() -> Backend {
        Backend::memory(stranger_store())
    }

    /// [`stranger_first`]'s store, for a test that proposes drafts before it wraps it.
    fn stranger_store() -> MemStore {
        let mut data = fixtures::demo_data();
        let at = fixtures::demo_at(0, 0) - TimeDelta::days(1);
        data.users.push(AppUser {
            id: UserId::new(),
            name: "stranger".to_owned(),
            email: None,
            created_at: at,
            updated_at: at,
        });
        MemStore::from_demo(data)
    }

    /// The Platform workspace's scope: `htui` then `agy`, by `workspace_project.position`.
    async fn platform_scope(backend: &Backend) -> Scope {
        let StoreReply::Workspaces(workspaces) =
            store_worker::serve(backend, &StoreRequest::Workspaces).await
        else {
            panic!("workspaces answered with the wrong variant")
        };
        let platform = workspaces
            .iter()
            .find(|w| w.slug == "platform")
            .expect("the demo fixture holds the `platform` workspace");
        Scope::from_workspace(platform)
    }

    async fn read(backend: &Backend, scope: &Scope) -> RequirementsSnapshot {
        match serve(backend, &StoreRequest::Requirements(scope.clone())).await {
            Ok(StoreReply::Requirements(snapshot)) => *snapshot,
            other => panic!("the read answered {other:?}"),
        }
    }

    async fn detail_of(backend: &Backend, id: RequirementId) -> RequirementDetail {
        match serve(backend, &StoreRequest::RequirementDetail(id)).await {
            Ok(StoreReply::RequirementDetail(detail)) => *detail,
            other => panic!("the detail read answered {other:?}"),
        }
    }

    async fn citations_of(backend: &Backend, item: ItemId) -> ItemCitations {
        match serve(backend, &StoreRequest::ItemRequirements(item)).await {
            Ok(StoreReply::ItemCitations(citations)) => *citations,
            other => panic!("the citation read answered {other:?}"),
        }
    }

    /// The `(requirement, kind, suspect)` of every citation, for compact assertions.
    fn cited(citations: &ItemCitations) -> Vec<(RequirementId, CitationKind, bool)> {
        citations
            .citations
            .iter()
            .map(|row| (row.requirement.id, row.kind, row.suspect))
            .collect()
    }

    fn keys(snapshot: &RequirementsSnapshot, project: ProjectId) -> Vec<String> {
        snapshot
            .project(project)
            .expect("the project is in the snapshot")
            .requirements
            .iter()
            .map(|row| row.key.clone())
            .collect()
    }

    fn create_area(scope: &Scope, project: ProjectId, code: &str, title: &str) -> StoreRequest {
        StoreRequest::CreateRequirementArea {
            scope: scope.clone(),
            project,
            code: code.to_owned(),
            title: title.to_owned(),
        }
    }

    fn mint(
        scope: &Scope,
        project: ProjectId,
        area: RequirementAreaId,
        body: &str,
    ) -> StoreRequest {
        batch(scope, vec![draft(project, area, body, Refines::None)])
    }

    /// One [`RequirementDraft`] with the tests' rationale and priority.
    fn draft(
        project: ProjectId,
        area: RequirementAreaId,
        body: &str,
        refines: Refines,
    ) -> RequirementDraft {
        RequirementDraft {
            project,
            area,
            body: RequirementText::new(body),
            rationale: RequirementText::new("Because."),
            priority: Priority::Must,
            refines,
        }
    }

    /// The batch mint of `drafts` (MOD-118 M3 D12).
    fn batch(scope: &Scope, drafts: Vec<RequirementDraft>) -> StoreRequest {
        StoreRequest::MintRequirements {
            scope: scope.clone(),
            batch: drafts,
        }
    }

    /// [`mint`], nested under `parent` (MOD-118 M1 D12).
    fn mint_under(
        scope: &Scope,
        project: ProjectId,
        area: RequirementAreaId,
        parent: RequirementId,
    ) -> StoreRequest {
        batch(
            scope,
            vec![draft(
                project,
                area,
                "A nested body.",
                Refines::Existing(parent),
            )],
        )
    }

    fn amend(scope: &Scope, id: RequirementId, expected: i32, deciding: &str) -> StoreRequest {
        StoreRequest::AmendRequirement {
            scope: scope.clone(),
            id,
            expected_version: expected,
            body: RequirementText::new("Every item has a stable, unique key of the form PREFIX-N."),
            rationale: RequirementText::new("Keys are what people type and search."),
            priority: Priority::Must,
            deciding: deciding.to_owned(),
        }
    }

    fn withdraw(scope: &Scope, id: RequirementId, expected: i32, deciding: &str) -> StoreRequest {
        StoreRequest::WithdrawRequirement {
            scope: scope.clone(),
            id,
            expected_version: expected,
            deciding: deciding.to_owned(),
        }
    }

    #[tokio::test]
    async fn the_read_answers_every_scope_project_in_scope_order() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        assert_eq!(scope.project_ids, vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);

        let snapshot = read(&backend, &scope).await;

        assert!(snapshot.is_for(&scope));
        assert!(snapshot.writable, "a memory store has a writer");
        let order: Vec<ProjectId> = snapshot.projects.iter().map(|p| p.project_id).collect();
        assert_eq!(
            order, scope.project_ids,
            "one entry per scope project, in order"
        );

        let htui = snapshot.project(ids::PROJECT_HTUI).expect("htui");
        assert_eq!(
            htui.spec.as_ref().map(|spec| spec.owner_id),
            Some(ids::USER)
        );
        let codes: Vec<&str> = htui.areas.iter().map(|a| a.code.as_str()).collect();
        assert_eq!(codes, ["ENT", "STO"]);
        assert_eq!(
            keys(&snapshot, ids::PROJECT_HTUI),
            ["R-ENT-1", "R-ENT-2", "R-STO-1"]
        );
        assert!(htui.maintainer, "this user owns htui's spec");
        let ent: Vec<&str> = htui
            .in_area(ids::AREA_ENT)
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(ent, ["R-ENT-1", "R-ENT-2"]);
        assert_eq!(
            snapshot
                .requirement(ids::REQ_STO_1)
                .map(|row| row.key.as_str()),
            Some("R-STO-1")
        );
        assert_eq!(
            snapshot.area(ids::AREA_STO).map(|row| row.code.as_str()),
            Some("STO")
        );

        let agy = snapshot.project(ids::PROJECT_AGY).expect("agy");
        assert_eq!(agy.spec, None);
        let codes: Vec<&str> = agy.areas.iter().map(|a| a.code.as_str()).collect();
        assert_eq!(codes, ["DRV"], "agy's split of W-PLT-1 (MOD-118 M1 D15)");
        assert_eq!(
            keys(&snapshot, ids::PROJECT_AGY),
            ["R-DRV-1", "R-DRV-1.1", "R-DRV-1.2"]
        );
        assert!(agy.maintainer, "a project with no spec is anyone's");

        let other = Scope {
            workspace_id: scope.workspace_id,
            project_ids: vec![ids::PROJECT_AGY, ids::PROJECT_HTUI],
        };
        assert!(!snapshot.is_for(&other), "the order is part of the scope");
    }

    /// MOD-118 M1 D1: the scope row's requirements ride beside the members', never among them.
    #[tokio::test]
    async fn the_snapshot_holds_the_workspace_requirements_beside_its_projects() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let snapshot = read(&backend, &scope).await;

        assert_eq!(snapshot.workspace_id, ids::WORKSPACE_PLATFORM);
        let workspace = snapshot
            .workspace
            .as_ref()
            .expect("Platform has a scope row");
        assert_eq!(workspace.project_id, ids::PROJECT_SCOPE_PLATFORM);
        let held: Vec<&str> = workspace
            .requirements
            .iter()
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(held, ["W-PLT-1", "W-PLT-1.1"]);
        let codes: Vec<&str> = workspace.areas.iter().map(|a| a.code.as_str()).collect();
        assert_eq!(codes, ["PLT"]);
        let order: Vec<ProjectId> = snapshot.projects.iter().map(|p| p.project_id).collect();
        assert_eq!(order, [ids::PROJECT_HTUI, ids::PROJECT_AGY], "members only");
        assert!(snapshot.outside.is_empty() && snapshot.outside_owners.is_empty());

        assert_eq!(
            snapshot.owner_of(ids::REQ_PLT_1),
            Some(None),
            "the scope row's"
        );
        assert_eq!(
            snapshot.owner_of(ids::REQ_DRV_1),
            Some(Some(ids::PROJECT_AGY))
        );
        assert_eq!(snapshot.owner_of(RequirementId::new()), None);
        assert_eq!(
            snapshot
                .requirement(ids::REQ_PLT_1_1)
                .map(|row| row.key.as_str()),
            Some("W-PLT-1.1")
        );
        let refining: Vec<&str> = snapshot
            .refinements(ids::REQ_PLT_1)
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(
            refining,
            ["W-PLT-1.1", "R-DRV-1"],
            "the child, then the split"
        );
        let refining: Vec<&str> = snapshot
            .refinements(ids::REQ_DRV_1)
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(refining, ["R-DRV-1.1", "R-DRV-1.2"]);

        // D15's expected coverage.
        let state = |id| snapshot.states.get(&id).copied();
        assert_eq!(state(ids::REQ_DRV_1_1), Some(CoverageState::InProgress));
        assert_eq!(state(ids::REQ_DRV_1_2), Some(CoverageState::Open));
        assert_eq!(state(ids::REQ_DRV_1), Some(CoverageState::InProgress));
        assert_eq!(state(ids::REQ_PLT_1_1), Some(CoverageState::Open));
        assert_eq!(state(ids::REQ_PLT_1), Some(CoverageState::InProgress));
        let cited: Vec<&str> = snapshot.coverage[&ids::REQ_DRV_1_1]
            .iter()
            .map(|row| row.item.key.as_str())
            .collect();
        assert_eq!(cited, ["FIX-1"]);
    }

    /// MOD-118 M1 D2, D3: the batch citations and the derived states are what the per-row reads
    /// and the store walk answer, for every row held.
    #[tokio::test]
    async fn the_snapshot_s_states_are_the_store_walk_s() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let snapshot = read(&backend, &scope).await;

        let held: Vec<RequirementId> = snapshot
            .workspace
            .iter()
            .chain(&snapshot.projects)
            .flat_map(|entry| entry.requirements.iter().map(|row| row.id))
            .collect();
        assert_eq!(held.len(), 3 + 2 + 3, "htui's, Platform's and agy's");
        for id in held {
            let walk = requirement_coverage_state(&backend, id)
                .await
                .expect("the walk");
            assert_eq!(snapshot.states.get(&id), Some(&walk), "{id}");
            let rows = backend.requirement_coverage(id).await.expect("coverage");
            assert_eq!(
                snapshot.coverage.get(&id).cloned().unwrap_or_default(),
                rows,
                "{id}"
            );
        }
    }

    /// R1 F7: a scope-row requirement refined by a project no longer in the workspace (agy leaves
    /// Platform after `R-DRV-1` split `W-PLT-1`) still reads as the store walk does: the refiner
    /// is read for the states though no entry holds it, and is drawn nowhere.
    #[tokio::test]
    async fn a_refiner_outside_the_workspace_still_decides_the_state() {
        let mut data = fixtures::demo_data();
        data.workspace_projects.retain(|row| {
            !(row.workspace_id == ids::WORKSPACE_PLATFORM && row.project_id == ids::PROJECT_AGY)
        });
        let backend = Backend::memory(MemStore::from_demo(data));
        let scope = platform_scope(&backend).await;
        assert_eq!(scope.project_ids, [ids::PROJECT_HTUI], "agy left Platform");

        let snapshot = read(&backend, &scope).await;

        assert_eq!(snapshot.owner_of(ids::REQ_DRV_1), None, "agy is not held");
        assert!(snapshot.outside.is_empty(), "{:?}", snapshot.outside);
        let held: Vec<RequirementId> = snapshot
            .workspace
            .iter()
            .chain(&snapshot.projects)
            .flat_map(|entry| entry.requirements.iter().map(|row| row.id))
            .collect();
        assert!(held.contains(&ids::REQ_PLT_1), "{held:?}");
        for id in held {
            let walk = requirement_coverage_state(&backend, id)
                .await
                .expect("the walk");
            assert_eq!(snapshot.states.get(&id), Some(&walk), "{id}");
        }
        assert_eq!(
            snapshot.states.get(&ids::REQ_PLT_1),
            Some(&CoverageState::InProgress)
        );
    }

    /// MOD-118 M1 D1, D13: a held row refining another workspace's `W-` holds that parent in
    /// `outside`, its owning workspace named.
    #[tokio::test]
    async fn a_parent_of_another_workspace_is_held_outside() {
        let backend = demo();
        let writer = backend.writer().expect("a memory store has a writer");
        let area = RequirementAreaId::new();
        writer
            .create_requirement_area(NewRequirementArea {
                id: area,
                project_id: ids::PROJECT_SCOPE_GRAPHICS,
                code: "GFX".to_owned(),
                title: "Graphics".to_owned(),
                description: String::new(),
                position: 0,
            })
            .await
            .expect("an area of the Graphics scope row");
        let new = |refines_id| NewRequirement {
            id: RequirementId::new(),
            body: "Frames are paced.".to_owned(),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: None,
            refines_id,
        };
        let parent = writer
            .mint_requirement(area, new(None))
            .await
            .expect("a Graphics W- requirement");
        writer
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_AGY,
                position: 1,
            })
            .await
            .expect("agy joins Graphics");
        let split = writer
            .mint_requirement(ids::AREA_DRV, new(Some(parent.id)))
            .await
            .expect("agy refines a workspace of its own");
        let scope = platform_scope(&backend).await;

        let snapshot = read(&backend, &scope).await;

        let outside: Vec<&str> = snapshot
            .outside
            .iter()
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(outside, [parent.key.as_str()]);
        assert_eq!(
            snapshot.outside_owners.get(&parent.id),
            Some(&(ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()))
        );
        assert_eq!(snapshot.owner_of(parent.id), None, "in no entry");
        assert_eq!(
            snapshot.requirement(parent.id).map(|row| row.id),
            Some(parent.id)
        );
        assert_eq!(snapshot.owner_of(split.id), Some(Some(ids::PROJECT_AGY)));
        assert_eq!(snapshot.states.get(&split.id), Some(&CoverageState::Open));
        assert_eq!(
            snapshot.states.get(&parent.id),
            Some(&CoverageState::Open),
            "decided by the split held"
        );
    }

    /// MOD-118 M1 D1: two workspaces with equal (empty) project lists never take each other's
    /// reply.
    #[tokio::test]
    async fn is_for_tells_two_empty_workspaces_apart() {
        let backend = demo();
        let empty = |workspace_id| Scope {
            workspace_id,
            project_ids: Vec::new(),
        };

        let snapshot = read(&backend, &empty(ids::WORKSPACE_PLATFORM)).await;

        assert!(snapshot.is_for(&empty(ids::WORKSPACE_PLATFORM)));
        assert!(!snapshot.is_for(&empty(ids::WORKSPACE_GRAPHICS)));
    }

    /// MOD-118 M1 D12: a mint naming `refines` nests under it, numbered after its children.
    #[tokio::test]
    async fn a_mint_with_refines_nests_under_it() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(
            &backend,
            &mint_under(&scope, ids::PROJECT_AGY, ids::AREA_DRV, ids::REQ_DRV_1),
        )
        .await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome: RequirementWrite::Minted { id, key, split },
        }) = reply
        else {
            panic!("an applied nested mint answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(key, "R-DRV-1.3", "after the fixture's two children");
        assert!(split.is_empty(), "a one-element batch splits nothing");
        let row = after.requirement(id).expect("the minted row is held");
        assert_eq!(row.refines_id, Some(ids::REQ_DRV_1));
        let children: Vec<&str> = after
            .refinements(ids::REQ_DRV_1)
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(children, ["R-DRV-1.1", "R-DRV-1.2", "R-DRV-1.3"]);
    }

    /// MOD-118 M1 D12: the store's MOD-149 refusals reach the form as any refusal does.
    #[tokio::test]
    async fn a_mint_out_of_reach_is_the_store_s_refusal() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;

        let request = mint_under(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, ids::REQ_DRV_1);
        match store_worker::serve(&backend, &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "mint_requirements");
                assert!(
                    message.contains(&requirement_refines_outside_reach("R-DRV-1")),
                    "{message}"
                );
            }
            other => panic!("an htui mint refining R-DRV-1 is refused, not {other:?}"),
        }
        assert_eq!(
            keys(&read(&backend, &scope).await, ids::PROJECT_HTUI),
            keys(&before, ids::PROJECT_HTUI),
            "nothing is minted"
        );
    }

    #[tokio::test]
    async fn a_non_owner_reads_maintainer_false_and_every_gated_write_is_refused() {
        let backend = stranger_first();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;
        assert!(
            !before.project(ids::PROJECT_HTUI).expect("htui").maintainer,
            "the stranger does not own htui's spec"
        );

        let writes = [
            create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
            mint(
                &scope,
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "Every item has a title.",
            ),
            amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
            withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2"),
        ];
        let refusal = not_the_maintainer("htui");
        for write in &writes {
            match store_worker::serve(&backend, write).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, write.name());
                    assert!(message.contains(&refusal), "{request}: {message}");
                }
                other => panic!("{} is refused, not {other:?}", write.name()),
            }
        }

        assert_eq!(read(&backend, &scope).await, before, "nothing is written");
    }

    /// MOD-59 D1, D2 too: an applied area create answers `RequirementWritten`, naming the area as
    /// stored.
    #[tokio::test]
    async fn the_first_gated_write_claims_a_project_without_a_spec() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(
            &backend,
            &create_area(&scope, ids::PROJECT_AGY, " API ", " Interface "),
        )
        .await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome: RequirementWrite::Area { id, code },
        }) = reply
        else {
            panic!("an applied area create answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(code, "API", "the code as stored, trimmed");
        let agy = after.project(ids::PROJECT_AGY).expect("agy");
        let spec = agy.spec.as_ref().expect("the write claimed a spec");
        assert_eq!(spec.owner_id, ids::USER, "owned by this user");
        assert_eq!(spec.preamble, "");
        assert!(agy.maintainer);
        let [drv, area] = agy.areas.as_slice() else {
            panic!("DRV and the new area, got {:?}", agy.areas)
        };
        assert_eq!(drv.id, ids::AREA_DRV, "the fixture's area stays first");
        assert_eq!(
            (area.code.as_str(), area.title.as_str()),
            ("API", "Interface")
        );
        assert_eq!(area.position, 1, "after agy's DRV (MOD-118 M1 D15)");
        assert_eq!(area.id, id, "the outcome names the area written");

        let second = serve(
            &backend,
            &create_area(&scope, ids::PROJECT_HTUI, "UI", "Screens"),
        )
        .await;
        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome: RequirementWrite::Area { code, .. },
        }) = second
        else {
            panic!("a second area applies, got {second:?}")
        };
        assert_eq!(code, "UI");
        let htui = after.project(ids::PROJECT_HTUI).expect("htui");
        let placed: Vec<(&str, i32)> = htui
            .areas
            .iter()
            .map(|a| (a.code.as_str(), a.position))
            .collect();
        assert_eq!(placed, [("ENT", 0), ("STO", 1), ("UI", 2)], "last + 1");
    }

    #[tokio::test]
    async fn a_refused_input_claims_no_spec() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let bad_code = serve(
            &backend,
            &create_area(&scope, ids::PROJECT_AGY, "bad", "Title"),
        )
        .await;
        assert_eq!(
            bad_code.err(),
            Some(StoreError::Constraint(invalid_area_code("bad")))
        );
        let blank_title = serve(
            &backend,
            &create_area(&scope, ids::PROJECT_AGY, "API", "  "),
        )
        .await;
        assert_eq!(
            blank_title.err(),
            Some(StoreError::Constraint(BLANK_AREA_TITLE.to_owned()))
        );
        let blank_body = serve(
            &backend,
            &mint(&scope, ids::PROJECT_AGY, ids::AREA_ENT, " \n"),
        )
        .await;
        assert_eq!(
            blank_body.err(),
            Some(StoreError::Constraint(BLANK_BODY.to_owned()))
        );

        let after = read(&backend, &scope).await;
        assert_eq!(
            after.project(ids::PROJECT_AGY).expect("agy").spec,
            None,
            "a refused write claims nothing"
        );
    }

    /// MOD-59 D1, D2: an applied mint answers `RequirementWritten`, naming the id the worker minted
    /// and the key the store gave it.
    #[tokio::test]
    async fn mint_answers_requirement_written_with_the_next_key() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(
            &backend,
            &mint(
                &scope,
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "Every item has a title.",
            ),
        )
        .await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome,
        }) = reply
        else {
            panic!("an applied mint answers `RequirementWritten`, got {reply:?}")
        };
        let minted = after
            .project(ids::PROJECT_HTUI)
            .expect("htui")
            .requirements
            .iter()
            .find(|row| row.key == "R-ENT-3")
            .expect("the next number of ENT");
        assert_eq!(minted.version, 1);
        assert_eq!(minted.body, "Every item has a title.");
        assert_eq!(minted.rationale, "Because.");
        assert_eq!(minted.priority, Priority::Must);
        assert_eq!(minted.state, RequirementState::Active);
        assert_eq!(minted.created_by, ids::USER, "the worker fills the author");
        assert_eq!(
            outcome,
            RequirementWrite::Minted {
                id: minted.id,
                key: "R-ENT-3".to_owned(),
                split: Vec::new(),
            }
        );
    }

    #[tokio::test]
    async fn mint_into_an_area_of_another_project_is_refused() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(
            &backend,
            &mint(&scope, ids::PROJECT_AGY, ids::AREA_ENT, "Body."),
        )
        .await;

        assert_eq!(
            reply.err(),
            Some(StoreError::NotFound {
                entity: "requirement_area",
                id: ids::AREA_ENT.to_string(),
            })
        );
        let after = read(&backend, &scope).await;
        assert_eq!(after.project(ids::PROJECT_AGY).expect("agy").spec, None);
        assert_eq!(
            keys(&after, ids::PROJECT_HTUI),
            ["R-ENT-1", "R-ENT-2", "R-STO-1"]
        );
    }

    /// A Platform batch: the head in the scope row's `PLT`, then one part in `htui`'s `ENT` and
    /// one in `agy`'s `DRV`, each refining the head (MOD-118 M3 D12).
    fn platform_split(scope: &Scope) -> StoreRequest {
        batch(
            scope,
            vec![
                draft(
                    ids::PROJECT_SCOPE_PLATFORM,
                    ids::AREA_PLT,
                    "Every tool halts cleanly.",
                    Refines::None,
                ),
                draft(
                    ids::PROJECT_HTUI,
                    ids::AREA_ENT,
                    "htui halts cleanly.",
                    Refines::Earlier(0),
                ),
                draft(
                    ids::PROJECT_AGY,
                    ids::AREA_DRV,
                    "agy halts cleanly.",
                    Refines::Earlier(0),
                ),
            ],
        )
    }

    /// The demo with `agy`'s spec owned by a stranger created after the fixture's user, so this
    /// user is still `ids::USER` and maintains `htui` and the scope row only.
    async fn agy_maintained_by_a_stranger() -> Backend {
        maintained_by_a_stranger(ids::PROJECT_AGY).await
    }

    /// The demo with `project`'s spec owned by a stranger created after the fixture's user, so
    /// this user is still `ids::USER`.
    async fn maintained_by_a_stranger(project: ProjectId) -> Backend {
        let mut data = fixtures::demo_data();
        let at = data
            .users
            .iter()
            .map(|user| user.created_at)
            .max()
            .expect("the demo has a user")
            + TimeDelta::days(1);
        let stranger = UserId::new();
        data.users.push(AppUser {
            id: stranger,
            name: "stranger".to_owned(),
            email: None,
            created_at: at,
            updated_at: at,
        });
        data.requirement_specs.push(RequirementSpec {
            project_id: project,
            owner_id: stranger,
            preamble: String::new(),
            version: 1,
            updated_at: at,
        });
        let backend = Backend::memory(MemStore::from_demo(data));
        assert_eq!(backend.this_user().await.ok(), Some(ids::USER));
        backend
    }

    /// MOD-118 M3 D12: a batch lands whole; `Minted` names the head and the parts' keys in batch
    /// order, and the re-read holds the parts under the head.
    #[tokio::test]
    async fn a_batch_answers_minted_with_the_head_and_its_split() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(&backend, &platform_split(&scope)).await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome: RequirementWrite::Minted { id, key, split },
        }) = reply
        else {
            panic!("an applied batch answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(key, "W-PLT-2", "the head continues PLT's counter");
        assert_eq!(split, ["R-ENT-3", "R-DRV-2"], "the parts, in batch order");
        let head = after.requirement(id).expect("the head is held");
        assert_eq!(head.key, "W-PLT-2");
        assert_eq!(after.owner_of(id), Some(None), "the scope row's");
        let refining: Vec<&str> = after.refinements(id).map(|row| row.key.as_str()).collect();
        assert_eq!(refining, ["R-ENT-3", "R-DRV-2"], "the head's `⇢` rows");
        let workspace = after.workspace.as_ref().expect("Platform has a scope row");
        assert_eq!(
            workspace.spec.as_ref().map(|spec| spec.owner_id),
            Some(ids::USER),
            "the batch claimed the scope row's spec"
        );
        let agy = after.project(ids::PROJECT_AGY).expect("agy");
        assert_eq!(
            agy.spec.as_ref().map(|spec| spec.owner_id),
            Some(ids::USER),
            "and agy's"
        );
    }

    /// MOD-118 M3 D12: one element is `mint_requirement`'s mint, its `split` empty.
    #[tokio::test]
    async fn a_one_element_batch_is_a_plain_mint() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(
            &backend,
            &batch(
                &scope,
                vec![draft(
                    ids::PROJECT_AGY,
                    ids::AREA_DRV,
                    "A third way.",
                    Refines::Existing(ids::REQ_DRV_1),
                )],
            ),
        )
        .await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome: RequirementWrite::Minted { id, key, split },
        }) = reply
        else {
            panic!("an applied mint answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(
            key, "R-DRV-1.3",
            "the fixture's child counter for R-DRV-1 is 2"
        );
        assert!(split.is_empty());
        let row = after.requirement(id).expect("the minted row is held");
        assert_eq!(row.refines_id, Some(ids::REQ_DRV_1));
        assert_eq!(row.version, 1);
    }

    /// MOD-118 M3 D12, MOD-39 F-9: every spec is read before any is claimed, so a project someone
    /// else maintains refuses the whole batch with the unowned scope row still unclaimed.
    #[tokio::test]
    async fn a_batch_with_a_foreign_maintained_project_claims_nothing() {
        let backend = agy_maintained_by_a_stranger().await;
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;
        assert_eq!(
            before.workspace.as_ref().expect("a scope row").spec,
            None,
            "the scope row starts unclaimed"
        );

        let reply = serve(&backend, &platform_split(&scope)).await;

        assert_eq!(
            reply.err(),
            Some(StoreError::Constraint(not_the_maintainer("agy")))
        );
        let after = read(&backend, &scope).await;
        assert_eq!(
            after.workspace.as_ref().expect("a scope row").spec,
            None,
            "the scope row's spec is still unclaimed"
        );
        assert_eq!(after, before, "nothing is minted or claimed");
    }

    /// MOD-118 M3 D12: an `Earlier` index refines only an element before its own.
    #[tokio::test]
    async fn an_earlier_index_not_before_its_element_is_refused() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;
        let head = || {
            draft(
                ids::PROJECT_SCOPE_PLATFORM,
                ids::AREA_PLT,
                "Head.",
                Refines::None,
            )
        };
        let part = |earlier| {
            draft(
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "Part.",
                Refines::Earlier(earlier),
            )
        };
        // M3 R1 B-L4: the sentence names the element's own position, which `mint_refused`
        // recognises from the parts whatever index the element gave.
        let cases = [
            (vec![part(0)], 0, "itself, alone"),
            (vec![head(), part(1)], 1, "itself"),
            (vec![head(), part(2), head()], 1, "a later element"),
            (vec![head(), part(7)], 1, "past the batch"),
        ];
        for (drafts, index, why) in cases {
            let reply = serve(&backend, &batch(&scope, drafts)).await;
            assert_eq!(
                reply.err(),
                Some(StoreError::Constraint(refines_a_later_element(index))),
                "{why}"
            );
        }
        assert_eq!(read(&backend, &scope).await, before, "nothing is written");
    }

    /// MOD-118 M3 D1, D12: a batch names at least one requirement.
    #[tokio::test]
    async fn an_empty_batch_is_refused() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;

        let reply = serve(&backend, &batch(&scope, Vec::new())).await;

        assert_eq!(
            reply.err(),
            Some(StoreError::Constraint(requirement_batch_empty()))
        );
        assert_eq!(read(&backend, &scope).await, before);
    }

    /// `vulkan-tutorials` gets an area, `GFX`: a project outside Platform.
    async fn vulkan_area(backend: &Backend, scope: &Scope) -> RequirementAreaId {
        let Ok(StoreReply::RequirementWritten {
            outcome: RequirementWrite::Area { id, .. },
            ..
        }) = serve(
            backend,
            &create_area(scope, ids::PROJECT_VULKAN, "GFX", "Graphics"),
        )
        .await
        else {
            panic!("vulkan-tutorials gets an area")
        };
        id
    }

    /// M3 R1 B-L1: a part out of reach of the earlier element it refines (`vulkan-tutorials` is
    /// not in Platform) is refused before any spec is claimed, naming the part's position, and
    /// `mint_refused` knows nothing was written.
    #[tokio::test]
    async fn a_part_out_of_reach_of_an_earlier_element_is_refused_before_any_claim() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let gfx = vulkan_area(&backend, &scope).await;
        let before = read(&backend, &scope).await;
        assert_eq!(
            before.workspace.as_ref().expect("a scope row").spec,
            None,
            "the scope row starts unclaimed"
        );
        let request = batch(
            &scope,
            vec![
                draft(
                    ids::PROJECT_SCOPE_PLATFORM,
                    ids::AREA_PLT,
                    "Head.",
                    Refines::None,
                ),
                draft(
                    ids::PROJECT_HTUI,
                    ids::AREA_ENT,
                    "In reach.",
                    Refines::Earlier(0),
                ),
                draft(
                    ids::PROJECT_VULKAN,
                    gfx,
                    "Out of reach.",
                    Refines::Earlier(0),
                ),
            ],
        );

        let reply = serve(&backend, &request).await;

        let refusal = StoreError::Constraint(part_out_of_reach_of_earlier(2));
        assert_eq!(reply.err(), Some(refusal.clone()));
        assert_eq!(
            read(&backend, &scope).await,
            before,
            "nothing is minted or claimed"
        );
        assert_eq!(
            backend
                .requirements(ids::PROJECT_VULKAN, &RequirementFilter::default())
                .await
                .expect("a memory read"),
            Vec::new()
        );
        let parts = [
            ("@platform", ids::AREA_PLT, None),
            ("htui", ids::AREA_ENT, None),
            ("vulkan-tutorials", gfx, None),
        ];
        assert!(mint_refused(&refusal.to_string(), &parts));
        assert!(
            !mint_refused(&refusal.to_string(), &parts[..2]),
            "it names the third element"
        );
    }

    /// M3 R1 B-L1: a member's part refining the scope row's head is in reach, and a scope-row
    /// part refining a member's element is not (MOD-149 D4: only a scope row reaches across).
    #[tokio::test]
    async fn an_earlier_link_reaches_only_from_the_scope_row_to_a_member() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;

        let reply = serve(
            &backend,
            &batch(
                &scope,
                vec![
                    draft(ids::PROJECT_HTUI, ids::AREA_ENT, "Member.", Refines::None),
                    draft(
                        ids::PROJECT_SCOPE_PLATFORM,
                        ids::AREA_PLT,
                        "Scope row under a member.",
                        Refines::Earlier(0),
                    ),
                ],
            ),
        )
        .await;

        assert_eq!(
            reply.err(),
            Some(StoreError::Constraint(part_out_of_reach_of_earlier(1)))
        );
        assert_eq!(
            read(&backend, &scope).await,
            before,
            "nothing is minted or claimed"
        );
    }

    /// MOD-118 M3 D1: a store refusal of a later element rolls the mint back: a second `htui`
    /// part, in `STO`, cannot nest under the first, in `ENT` (MOD-149 D4), and neither the head
    /// nor a part is left behind, nor a number used. M3 R1 B-L2: the specs claimed before the
    /// store's call stay claimed, as the single mint's do: here the scope row's.
    #[tokio::test]
    async fn a_store_refusal_mid_batch_mints_nothing() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;
        assert_eq!(
            before.workspace.as_ref().expect("a scope row").spec,
            None,
            "the scope row starts unclaimed"
        );

        let reply = serve(
            &backend,
            &batch(
                &scope,
                vec![
                    draft(
                        ids::PROJECT_SCOPE_PLATFORM,
                        ids::AREA_PLT,
                        "Head.",
                        Refines::None,
                    ),
                    draft(
                        ids::PROJECT_HTUI,
                        ids::AREA_ENT,
                        "Part.",
                        Refines::Earlier(0),
                    ),
                    draft(
                        ids::PROJECT_HTUI,
                        ids::AREA_STO,
                        "Nested in another area.",
                        Refines::Earlier(1),
                    ),
                ],
            ),
        )
        .await;

        assert_eq!(
            reply.err(),
            Some(StoreError::Constraint(requirement_child_area(
                "R-ENT-3", "ENT"
            )))
        );
        let after = read(&backend, &scope).await;
        let workspace = after.workspace.as_ref().expect("a scope row");
        let held: Vec<&str> = workspace
            .requirements
            .iter()
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(held, ["W-PLT-1", "W-PLT-1.1"], "no head is left behind");
        assert_eq!(
            keys(&after, ids::PROJECT_HTUI),
            keys(&before, ids::PROJECT_HTUI),
            "no part either"
        );
        assert_eq!(
            workspace.spec.as_ref().map(|spec| spec.owner_id),
            Some(ids::USER),
            "the claim made before the store's call stays"
        );
        let next = serve(
            &backend,
            &mint(&scope, ids::PROJECT_SCOPE_PLATFORM, ids::AREA_PLT, "Next."),
        )
        .await;
        let Ok(StoreReply::RequirementWritten {
            outcome: RequirementWrite::Minted { key, .. },
            ..
        }) = next
        else {
            panic!("a later mint applies, got {next:?}")
        };
        assert_eq!(key, "W-PLT-2", "the refused batch moved no counter");
        assert_eq!(
            before
                .workspace
                .as_ref()
                .map(|entry| entry.requirements.len()),
            Some(2)
        );
    }

    #[tokio::test]
    async fn amend_at_the_head_records_the_deciding_item() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 2, " ana-2 ")).await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome,
        }) = reply
        else {
            panic!("an applied amend answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(
            outcome,
            RequirementWrite::Amended {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
                version: 3,
            },
            "the new head (MOD-59 D2)"
        );
        let head = after.requirement(ids::REQ_ENT_1).expect("R-ENT-1");
        assert_eq!(head.version, 3);
        assert_eq!(
            head.body,
            "Every item has a stable, unique key of the form PREFIX-N."
        );
        let detail = detail_of(&backend, ids::REQ_ENT_1).await;
        let revisions = detail.revisions.expect("a memory store keeps revisions");
        let v3 = revisions.last().expect("the new revision");
        assert_eq!(v3.revision.version, 3);
        assert_eq!(v3.revision.reason, "amended");
        assert_eq!(v3.revision.author_id, ids::USER);
        assert_eq!(
            v3.revision.box_id,
            Some(ids::BOX),
            "the worker fills the box"
        );
        assert_eq!(v3.deciding_key.as_deref(), Some("ANA-2"));
        assert_eq!(
            cited(&citations_of(&backend, ids::HTUI_ANA_1).await),
            [(ids::REQ_ENT_1, CitationKind::Addresses, true)],
            "ANA-1's v1 citation is still suspect"
        );
    }

    #[tokio::test]
    async fn amend_at_a_stale_version_answers_requirements_stale_and_writes_nothing() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;

        let reply = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 1, "ANA-2")).await;

        let Ok(StoreReply::RequirementsStale(fresh)) = reply else {
            panic!("a spent version answers `RequirementsStale`, got {reply:?}")
        };
        assert_eq!(
            *fresh, before,
            "the stale reply is the store as it is, unchanged"
        );
        assert_eq!(
            fresh.requirement(ids::REQ_ENT_1).expect("R-ENT-1").version,
            2
        );
    }

    #[tokio::test]
    async fn an_unknown_or_partial_deciding_key_is_refused_before_any_write() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let before = read(&backend, &scope).await;

        for (typed, refusal) in [
            ("FEAT-99", no_deciding_item("FEAT-99", "htui")),
            ("ana", no_deciding_item("ANA", "htui")),
            ("  ", DECIDING_KEY_NEEDED.to_owned()),
        ] {
            let amended = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 2, typed)).await;
            assert_eq!(
                amended.err(),
                Some(StoreError::Constraint(refusal.clone())),
                "amend by {typed:?}"
            );
            let withdrawn = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, typed)).await;
            assert_eq!(
                withdrawn.err(),
                Some(StoreError::Constraint(refusal)),
                "withdraw by {typed:?}"
            );
        }

        assert_eq!(read(&backend, &scope).await, before, "nothing is written");
    }

    #[tokio::test]
    async fn withdraw_marks_the_requirement_withdrawn_and_cites_the_deciding_item() {
        let backend = demo();
        let scope = platform_scope(&backend).await;

        let reply = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2")).await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            outcome,
        }) = reply
        else {
            panic!("an applied withdraw answers `RequirementWritten`, got {reply:?}")
        };
        assert_eq!(
            outcome,
            RequirementWrite::Withdrawn {
                id: ids::REQ_STO_1,
                key: "R-STO-1".to_owned(),
            },
            "MOD-59 D2"
        );
        let row = after.requirement(ids::REQ_STO_1).expect("still listed");
        assert_eq!(row.state, RequirementState::Withdrawn);
        assert_eq!(row.version, 2);
        assert!(
            cited(&citations_of(&backend, ids::HTUI_ANA_2).await).contains(&(
                ids::REQ_STO_1,
                CitationKind::Withdraws,
                false
            )),
            "the deciding item cites the withdraw"
        );

        let again = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2")).await;
        assert!(
            matches!(again, Ok(StoreReply::RequirementsStale(_))),
            "a second withdraw at the old version is stale: {again:?}"
        );
    }

    /// MOD-59 D5: a re-read that fails after a tab write applied still answers
    /// `RequirementWritten`, the failure rendered as `Failed` would render it. `MemStore` cannot
    /// fail a read inside one `serve`, so the mapping is pinned here.
    #[test]
    fn a_reread_that_fails_after_a_tab_write_still_answers_requirement_written() {
        let outcome = RequirementWrite::Minted {
            id: ids::REQ_ENT_2,
            key: "R-ENT-2".to_owned(),
            split: Vec::new(),
        };

        let reply = written(
            Err(StoreError::Unreachable("gone".to_owned())),
            outcome.clone(),
        );

        match reply {
            StoreReply::RequirementWritten {
                snapshot: Err(message),
                outcome: landed,
            } => {
                assert_eq!(message, "store unreachable: gone");
                assert_eq!(landed, outcome);
            }
            other => panic!("a landed write answers `RequirementWritten`, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_detail_of_r_ent_1_lists_its_coverage_and_revisions() {
        let backend = demo();

        let detail = detail_of(&backend, ids::REQ_ENT_1).await;

        assert_eq!(detail.requirement.key, "R-ENT-1");
        let coverage: Vec<(&str, CitationKind, bool)> = detail
            .coverage
            .iter()
            .map(|row| (row.item.key.as_str(), row.kind, row.suspect))
            .collect();
        assert_eq!(
            coverage,
            [
                ("ANA-1", CitationKind::Addresses, true),
                ("ANA-2", CitationKind::Amends, false),
            ]
        );
        let revisions: Vec<(i32, Option<&str>)> = detail
            .revisions
            .as_deref()
            .expect("a memory store keeps revisions")
            .iter()
            .map(|row| (row.revision.version, row.deciding_key.as_deref()))
            .collect();
        assert_eq!(revisions, [(1, None), (2, Some("ANA-2"))]);

        let unknown = RequirementId::new();
        assert_eq!(
            serve(&backend, &StoreRequest::RequirementDetail(unknown))
                .await
                .err(),
            Some(StoreError::NotFound {
                entity: "requirement",
                id: unknown.to_string(),
            })
        );
    }

    #[tokio::test]
    async fn item_requirements_of_ana_1_is_suspect_until_reconfirmed() {
        let backend = demo();

        let before = citations_of(&backend, ids::HTUI_ANA_1).await;

        assert_eq!(before.item, ids::HTUI_ANA_1);
        assert_eq!(before.project_id, ids::PROJECT_HTUI);
        assert!(before.writable);
        assert_eq!(
            cited(&before),
            [(ids::REQ_ENT_1, CitationKind::Addresses, true)]
        );
        let candidates: Vec<&str> = before.candidates.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(candidates, ["R-ENT-1", "R-ENT-2", "R-STO-1"]);

        let reply = serve(
            &backend,
            &StoreRequest::ReconfirmCitation {
                item: ids::HTUI_ANA_1,
                requirement: ids::REQ_ENT_1,
                kind: CitationKind::Addresses,
            },
        )
        .await;

        let Ok(StoreReply::ItemCitations(after)) = reply else {
            panic!("a re-confirm answers `ItemCitations`, got {reply:?}")
        };
        assert_eq!(
            cited(&after),
            [(ids::REQ_ENT_1, CitationKind::Addresses, false)]
        );
        assert_eq!(
            after.citations[0].requirement_version, 2,
            "re-stamped at the head"
        );

        let unknown = ItemId::new();
        assert_eq!(
            serve(&backend, &StoreRequest::ItemRequirements(unknown))
                .await
                .err(),
            Some(StoreError::NotFound {
                entity: "item",
                id: unknown.to_string(),
            })
        );
    }

    #[tokio::test]
    async fn cite_then_uncite_on_feat_1() {
        let backend = demo();
        let addresses_ent_2 = (ids::REQ_ENT_2, CitationKind::Addresses, false);

        let cite = serve(
            &backend,
            &StoreRequest::CiteRequirement {
                item: ids::HTUI_FEAT_1,
                requirement: ids::REQ_ENT_2,
                kind: CitationKind::Addresses,
            },
        )
        .await;
        let Ok(StoreReply::ItemCitations(cited_now)) = cite else {
            panic!("a cite answers `ItemCitations`, got {cite:?}")
        };
        assert_eq!(cited_now.item, ids::HTUI_FEAT_1);
        assert!(
            cited(&cited_now).contains(&addresses_ent_2),
            "{cited_now:?}"
        );

        let uncite = serve(
            &backend,
            &StoreRequest::UnciteRequirement {
                item: ids::HTUI_FEAT_1,
                requirement: ids::REQ_ENT_2,
                kind: CitationKind::Addresses,
            },
        )
        .await;
        let Ok(StoreReply::ItemCitations(after)) = uncite else {
            panic!("an uncite answers `ItemCitations`, got {uncite:?}")
        };
        assert!(!cited(&after).contains(&addresses_ent_2), "{after:?}");
        assert_eq!(
            cited(&after),
            [(ids::REQ_STO_1, CitationKind::Addresses, false)],
            "FEAT-1's fixture citation stays"
        );
    }

    #[tokio::test]
    async fn uncite_of_a_decision_citation_is_refused() {
        let backend = demo();
        let request = StoreRequest::UnciteRequirement {
            item: ids::HTUI_ANA_2,
            requirement: ids::REQ_ENT_1,
            kind: CitationKind::Amends,
        };

        match store_worker::serve(&backend, &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "uncite_requirement");
                assert!(
                    message.contains(&decision_citation_stays(CitationKind::Amends)),
                    "{message}"
                );
            }
            other => panic!("an `amends` uncite is refused, not {other:?}"),
        }
        assert_eq!(
            cited(&citations_of(&backend, ids::HTUI_ANA_2).await),
            [(ids::REQ_ENT_1, CitationKind::Amends, false)],
            "the decision stays"
        );
    }

    /// An agy area `API` and its `R-API-1`, written straight to the store so agy keeps no spec (the
    /// schema allows areas without one); `withdrawn` also withdraws it, leaving it at version 2.
    async fn agy_requirement(backend: &Backend, withdrawn: bool) -> RequirementId {
        let writer = backend.writer().expect("a memory store has a writer");
        let area = RequirementAreaId::new();
        writer
            .create_requirement_area(NewRequirementArea {
                id: area,
                project_id: ids::PROJECT_AGY,
                code: "API".to_owned(),
                title: "Interface".to_owned(),
                description: String::new(),
                position: 0,
            })
            .await
            .expect("an area needs no spec");
        let id = RequirementId::new();
        writer
            .mint_requirement(
                area,
                NewRequirement {
                    id,
                    body: "Body.".to_owned(),
                    rationale: String::new(),
                    priority: Priority::Must,
                    created_by: ids::USER,
                    box_id: None,
                    refines_id: None,
                },
            )
            .await
            .expect("a mint needs no spec");
        if withdrawn {
            let update = writer
                .withdraw_requirement(id, 1, ids::AGY_FEAT_1, ids::USER, None)
                .await
                .expect("a withdraw needs no spec");
            assert!(
                matches!(update, RequirementUpdate::Updated(_)),
                "{update:?}"
            );
        }
        id
    }

    /// PRD D4: a hand-made `amends` or `withdraws` citation would be a decision no maintainer
    /// made and plan P9 would never let go of; and an item cites its own project's requirements.
    #[tokio::test]
    async fn a_cite_is_addresses_or_reserves_of_the_items_own_project() {
        let backend = demo();
        let before = citations_of(&backend, ids::HTUI_FEAT_1).await;

        for kind in [CitationKind::Amends, CitationKind::Withdraws] {
            let request = StoreRequest::CiteRequirement {
                item: ids::HTUI_FEAT_1,
                requirement: ids::REQ_ENT_2,
                kind,
            };
            match store_worker::serve(&backend, &request).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, "cite_requirement");
                    assert!(
                        message.contains(&decision_citation_not_cited(kind)),
                        "{message}"
                    );
                }
                other => panic!("a `{kind}` cite is refused, not {other:?}"),
            }
        }
        assert_eq!(
            citations_of(&backend, ids::HTUI_FEAT_1).await,
            before,
            "nothing is cited"
        );

        let elsewhere = serve(
            &backend,
            &StoreRequest::CiteRequirement {
                item: ids::AGY_FEAT_1,
                requirement: ids::REQ_ENT_2,
                kind: CitationKind::Addresses,
            },
        )
        .await;
        assert_eq!(
            elsewhere.err(),
            Some(StoreError::Constraint(requirement_of_another_project(
                "R-ENT-2", "agy"
            )))
        );
        assert!(
            citations_of(&backend, ids::AGY_FEAT_1)
                .await
                .citations
                .is_empty(),
            "agy's FEAT-1 cites nothing"
        );
    }

    /// Blueprint F-9 on a project with areas but no spec: a duplicate area code, an amend or
    /// withdraw of a requirement withdrawn at the version it names, a blank body and an unknown
    /// deciding key are all refused before the gate could claim the spec.
    #[tokio::test]
    async fn a_refusal_the_worker_can_see_coming_claims_no_spec() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let id = agy_requirement(&backend, true).await;

        let duplicate = serve(
            &backend,
            &create_area(&scope, ids::PROJECT_AGY, " API ", "Again"),
        )
        .await;
        assert_eq!(
            duplicate.err(),
            Some(StoreError::Constraint(already_exists(
                "requirement_area.code",
                "API"
            )))
        );

        let withdrawn = Some(StoreError::Constraint(requirement_withdrawn("R-API-1")));
        let amended = serve(&backend, &amend(&scope, id, 2, "FEAT-1")).await;
        assert_eq!(amended.err(), withdrawn, "amend at the head");
        let withdrawn_again = serve(&backend, &withdraw(&scope, id, 2, "FEAT-1")).await;
        assert_eq!(withdrawn_again.err(), withdrawn, "withdraw at the head");

        let mut blank = amend(&scope, id, 1, "FEAT-1");
        if let StoreRequest::AmendRequirement { body, .. } = &mut blank {
            *body = RequirementText::new("  ");
        }
        assert_eq!(
            serve(&backend, &blank).await.err(),
            Some(StoreError::Constraint(BLANK_BODY.to_owned()))
        );
        let unknown = Some(StoreError::Constraint(no_deciding_item("FEAT-99", "agy")));
        let amended = serve(&backend, &amend(&scope, id, 1, "FEAT-99")).await;
        assert_eq!(amended.err(), unknown, "amend by an unknown key");
        let withdrawn_by = serve(&backend, &withdraw(&scope, id, 1, "FEAT-99")).await;
        assert_eq!(withdrawn_by.err(), unknown, "withdraw by an unknown key");

        assert_eq!(
            read(&backend, &scope)
                .await
                .project(ids::PROJECT_AGY)
                .expect("agy")
                .spec,
            None,
            "a refused write claims nothing"
        );
    }

    /// Plan P5's race: the gate read no spec, and another session's claim landed before this one.
    /// The `Stale` claim hands the decision to the winner's owner.
    #[tokio::test]
    async fn a_claim_that_lost_the_race_leaves_the_decision_to_the_winner() {
        let backend = stranger_first();
        let stranger = backend
            .this_user()
            .await
            .expect("the stranger is this user");
        let writer = backend.writer().expect("a memory store has a writer");
        let spec = backend
            .requirement_spec(ids::PROJECT_HTUI)
            .await
            .expect("a memory read");
        assert_eq!(spec.as_ref().map(|spec| spec.owner_id), Some(ids::USER));

        // `None`: the read that htui's existing spec has since made stale.
        let lost = gate_after_read(&backend, &writer, ids::PROJECT_HTUI, stranger, None).await;
        assert_eq!(
            lost.err(),
            Some(StoreError::Constraint(not_the_maintainer("htui"))),
            "the winner is not the stranger"
        );
        gate_after_read(&backend, &writer, ids::PROJECT_HTUI, ids::USER, None)
            .await
            .expect("the winner's owner passes");

        assert_eq!(
            backend
                .requirement_spec(ids::PROJECT_HTUI)
                .await
                .expect("a memory read"),
            spec,
            "a stale claim writes nothing"
        );
    }

    /// Blueprint F-10: a store with no row for this user reads rather than failing, and such a user
    /// maintains a project with no spec and no other.
    #[tokio::test]
    async fn a_user_the_store_does_not_know_maintains_only_a_project_with_no_spec() {
        let mut data = fixtures::demo_data();
        data.users.clear();
        let backend = Backend::memory(MemStore::from_demo(data));
        assert!(backend.this_user().await.is_err(), "no user row");
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };

        let snapshot = read(&backend, &scope).await;

        let htui = snapshot.project(ids::PROJECT_HTUI).expect("htui");
        assert!(htui.spec.is_some(), "htui has a spec");
        assert!(!htui.maintainer, "and nobody unknown owns it");
        assert!(
            snapshot.project(ids::PROJECT_AGY).expect("agy").maintainer,
            "a project with no spec is anyone's"
        );
    }

    /// Plan P6 searches the requirement's project, whatever scope the request carries: a form sent
    /// after a scope switch still finds its deciding item.
    #[tokio::test]
    async fn the_deciding_item_is_found_outside_the_request_scope() {
        let backend = demo();
        let agy_only = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_AGY],
        };

        let reply = serve(&backend, &amend(&agy_only, ids::REQ_ENT_1, 2, "ANA-2")).await;

        let Ok(StoreReply::RequirementWritten {
            snapshot: Ok(after),
            ..
        }) = reply
        else {
            panic!("the amend applies, got {reply:?}")
        };
        assert!(after.is_for(&agy_only), "the answer is the request's scope");
        let revisions = detail_of(&backend, ids::REQ_ENT_1)
            .await
            .revisions
            .expect("a memory store keeps revisions");
        assert_eq!(
            revisions.last().map(|row| row.deciding_key.as_deref()),
            Some(Some("ANA-2"))
        );
    }

    /// `StoreRequest` derives `Debug`; a body and a rationale are user prose, so a request prints
    /// their lengths only.
    #[test]
    fn requirement_text_debug_prints_lengths_not_text() {
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        let request = StoreRequest::MintRequirements {
            scope,
            batch: vec![RequirementDraft {
                project: ids::PROJECT_HTUI,
                area: ids::AREA_ENT,
                body: RequirementText::new("secret body"),
                rationale: RequirementText::new("private why"),
                priority: Priority::Later,
                refines: Refines::None,
            }],
        };

        let shown = format!("{request:?}");

        assert!(!shown.contains("secret"), "{shown}");
        assert!(!shown.contains("private"), "{shown}");
        assert!(shown.contains("len: 11"), "{shown}");
        assert!(
            shown.contains("Later"),
            "the priority is not prose: {shown}"
        );
    }

    #[test]
    fn request_names_match_the_name_arms() {
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        let citation = |make: fn(ItemId, RequirementId, CitationKind) -> StoreRequest| {
            make(ids::HTUI_FEAT_1, ids::REQ_ENT_2, CitationKind::Addresses)
        };
        let samples = [
            StoreRequest::Requirements(scope.clone()),
            StoreRequest::RequirementDetail(ids::REQ_ENT_1),
            StoreRequest::ItemRequirements(ids::HTUI_ANA_1),
            create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
            mint(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, "Body."),
            amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
            withdraw(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
            citation(|item, requirement, kind| StoreRequest::CiteRequirement {
                item,
                requirement,
                kind,
            }),
            citation(|item, requirement, kind| StoreRequest::UnciteRequirement {
                item,
                requirement,
                kind,
            }),
            citation(|item, requirement, kind| StoreRequest::ReconfirmCitation {
                item,
                requirement,
                kind,
            }),
            StoreRequest::RequirementDraftReview {
                scope: scope.clone(),
                draft: htui_core::model::DraftId::new(),
            },
            StoreRequest::AcceptRequirementDraft {
                scope: scope.clone(),
                draft: htui_core::model::DraftId::new(),
                texts: Vec::new(),
            },
            StoreRequest::RejectRequirementDraft {
                scope: scope.clone(),
                draft: htui_core::model::DraftId::new(),
            },
        ];
        let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
        assert_eq!(names, REQUEST_NAMES);

        assert_eq!([READ_NAME, DETAIL_NAME, CITATIONS_NAME], REQUEST_NAMES[..3]);
        for (index, name) in REQUEST_NAMES.iter().enumerate() {
            assert_eq!(is_tab_write(name), (3..7).contains(&index), "{name}");
            assert_eq!(is_citation_write(name), (7..10).contains(&index), "{name}");
            // MOD-118 M4 D15: the drafts' three join neither, and the view absorbs them all.
            assert_eq!(is_draft_request(name), (10..13).contains(&index), "{name}");
            assert_eq!(is_draft_decision(name), (11..13).contains(&index), "{name}");
        }
        assert_eq!(
            [DRAFT_REVIEW_NAME, DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME],
            REQUEST_NAMES[10..]
        );
        assert!(!is_tab_write("templates") && !is_citation_write("templates"));

        // MOD-59 D4: each outcome names the write it answers, the name the tab's `busy` holds.
        let outcomes = [
            RequirementWrite::Area {
                id: ids::AREA_ENT,
                code: "ENT".to_owned(),
            },
            RequirementWrite::Minted {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
                split: Vec::new(),
            },
            RequirementWrite::Amended {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
                version: 3,
            },
            RequirementWrite::Withdrawn {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
            },
        ];
        for (outcome, request) in outcomes.iter().zip(&samples[3..7]) {
            assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
        }
    }

    /// Offline there is no writer: the read answers from the mirror, which a fresh one holds no
    /// requirement rows in, with `writable: false`; every write is refused before anything is sent.
    /// (The mirror seeds no requirement tables in tests, so the `revisions: None` branch is the
    /// detail renderer's unit test, MOD-39 blueprint F-14.)
    #[tokio::test]
    async fn offline_the_snapshot_is_read_only_and_writes_are_refused() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "requirements-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline { cache, since: None };
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };

        let snapshot = read(&backend, &scope).await;

        assert!(!snapshot.writable);
        assert!(snapshot.is_for(&scope));
        for project in &snapshot.projects {
            assert_eq!(project.spec, None);
            assert!(project.areas.is_empty() && project.requirements.is_empty());
        }

        let citation = (ids::HTUI_FEAT_1, ids::REQ_ENT_2, CitationKind::Addresses);
        let writes = [
            create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
            mint(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, "Body."),
            amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
            withdraw(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
            StoreRequest::CiteRequirement {
                item: citation.0,
                requirement: citation.1,
                kind: citation.2,
            },
            StoreRequest::UnciteRequirement {
                item: citation.0,
                requirement: citation.1,
                kind: citation.2,
            },
            StoreRequest::ReconfirmCitation {
                item: citation.0,
                requirement: citation.1,
                kind: citation.2,
            },
        ];
        for write in &writes {
            assert_eq!(
                serve(&backend, write).await.err(),
                Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
                "{}",
                write.name()
            );
            match store_worker::serve(&backend, write).await {
                StoreReply::Failed { request, message } => {
                    assert_eq!(request, write.name());
                    assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
                }
                other => panic!("an offline {} is refused, not {other:?}", write.name()),
            }
        }
    }

    /// MOD-59 re-review L2: the four refusals `serve` gives a mint before its insert, rendered by
    /// the worker into `Failed` as the tab receives them, are what `mint_refused` recognises. The
    /// insert's own error, and another project's gate, are not.
    #[tokio::test]
    async fn mint_refused_knows_the_refusals_before_the_insert() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let stranger = stranger_first();
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "requirements-mint-refused", 1)
            .await
            .expect("open a throwaway mirror");
        let offline = Backend::Offline { cache, since: None };
        let refusals = [
            ("offline", &offline, ids::PROJECT_HTUI, "Body."),
            ("a blank body", &backend, ids::PROJECT_HTUI, "  "),
            (
                "another project's area",
                &backend,
                ids::PROJECT_AGY,
                "Body.",
            ),
            ("not the maintainer", &stranger, ids::PROJECT_HTUI, "Body."),
        ];
        for (why, backend, project, body) in refusals {
            let request = mint(&scope, project, ids::AREA_ENT, body);
            let StoreReply::Failed { message, .. } = store_worker::serve(backend, &request).await
            else {
                panic!("{why}: the mint is refused")
            };
            let slug = if project == ids::PROJECT_HTUI {
                "htui"
            } else {
                "agy"
            };
            assert!(
                mint_refused(&message, &[(slug, ids::AREA_ENT, None)]),
                "{why}: {message}"
            );
        }

        assert!(!mint_refused(
            "store unreachable: connection reset",
            &[("htui", ids::AREA_ENT, None)]
        ));
        let theirs = StoreError::Constraint(not_the_maintainer("agy")).to_string();
        assert!(
            !mint_refused(&theirs, &[("htui", ids::AREA_ENT, None)]),
            "another project's gate"
        );
    }

    /// R1 F5 (MOD-149 D4): the three refusals a nested mint gets before its insert, a parent out
    /// of reach, a child in another area than its parent's and a withdrawn parent, are refusals
    /// too, named by the parent the form nests under; another parent's are not.
    #[tokio::test]
    async fn mint_refused_knows_a_nested_mint_s_refusals() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let mut data = fixtures::demo_data();
        for row in &mut data.requirements {
            if row.id == ids::REQ_ENT_2 {
                row.state = RequirementState::Withdrawn;
            }
        }
        let withdrawn = Backend::memory(MemStore::from_demo(data));
        let cases = [
            (
                "a parent out of reach",
                &backend,
                ids::AREA_ENT,
                ids::REQ_DRV_1,
                ("R-DRV-1", "DRV"),
            ),
            (
                "another area than the parent's",
                &backend,
                ids::AREA_STO,
                ids::REQ_ENT_1,
                ("R-ENT-1", "ENT"),
            ),
            (
                "a withdrawn parent",
                &withdrawn,
                ids::AREA_ENT,
                ids::REQ_ENT_2,
                ("R-ENT-2", "ENT"),
            ),
        ];
        for (why, backend, area, parent, named) in cases {
            let request = mint_under(&scope, ids::PROJECT_HTUI, area, parent);
            let StoreReply::Failed { message, .. } = store_worker::serve(backend, &request).await
            else {
                panic!("{why}: the mint is refused")
            };
            assert!(
                mint_refused(&message, &[("htui", area, Some(named))]),
                "{why}: {message}"
            );
            assert!(
                !mint_refused(&message, &[("htui", area, Some(("R-STO-1", "STO")))]),
                "{why}: another parent's"
            );
            assert!(
                !mint_refused(&message, &[("htui", area, None)]),
                "{why}: top-level"
            );
        }
    }

    /// MOD-118 M3 D12: every refusal `serve` gives a batch before its insert is recognised from
    /// the batch's parts, whichever element it names; one naming an element the parts do not hold
    /// is not.
    #[tokio::test]
    async fn mint_refused_knows_every_pre_insert_refusal() {
        let backend = demo();
        let scope = platform_scope(&backend).await;
        let foreign = agy_maintained_by_a_stranger().await;
        // M3 R1 B-L4: the worker names the scope row by its slug, `@platform`.
        let foreign_scope_row = maintained_by_a_stranger(ids::PROJECT_SCOPE_PLATFORM).await;
        let vulkan = demo();
        let gfx = vulkan_area(&vulkan, &scope).await;
        let head = || {
            draft(
                ids::PROJECT_SCOPE_PLATFORM,
                ids::AREA_PLT,
                "Head.",
                Refines::None,
            )
        };
        let part =
            |project, area, earlier| draft(project, area, "Part.", Refines::Earlier(earlier));
        // `(why, backend, drafts, parts, whether the head alone recognises the refusal)`.
        let cases = [
            ("an empty batch", &backend, Vec::new(), Vec::new(), false),
            (
                "a blank body in a part",
                &backend,
                vec![
                    head(),
                    draft(ids::PROJECT_HTUI, ids::AREA_ENT, " ", Refines::Earlier(0)),
                ],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("htui", ids::AREA_ENT, None),
                ],
                true,
            ),
            (
                "a part's area of another project",
                &backend,
                vec![head(), part(ids::PROJECT_AGY, ids::AREA_ENT, 0)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("agy", ids::AREA_ENT, None),
                ],
                false,
            ),
            (
                "an index not before its element",
                &backend,
                vec![head(), part(ids::PROJECT_HTUI, ids::AREA_ENT, 1)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("htui", ids::AREA_ENT, None),
                ],
                false,
            ),
            (
                "an index past the batch",
                &backend,
                vec![head(), part(ids::PROJECT_HTUI, ids::AREA_ENT, 7)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("htui", ids::AREA_ENT, None),
                ],
                false,
            ),
            (
                "a part out of reach of the element it refines",
                &vulkan,
                vec![head(), part(ids::PROJECT_VULKAN, gfx, 0)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("vulkan-tutorials", gfx, None),
                ],
                false,
            ),
            (
                "a part's project maintained by someone else",
                &foreign,
                vec![head(), part(ids::PROJECT_AGY, ids::AREA_DRV, 0)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("agy", ids::AREA_DRV, None),
                ],
                false,
            ),
            (
                "the scope row maintained by someone else",
                &foreign_scope_row,
                vec![head(), part(ids::PROJECT_AGY, ids::AREA_DRV, 0)],
                vec![
                    ("@platform", ids::AREA_PLT, None),
                    ("agy", ids::AREA_DRV, None),
                ],
                true,
            ),
        ];
        for (why, backend, drafts, parts, names_head) in cases {
            let request = batch(&scope, drafts);
            let StoreReply::Failed {
                request: name,
                message,
            } = store_worker::serve(backend, &request).await
            else {
                panic!("{why}: the batch is refused")
            };
            assert_eq!(name, "mint_requirements");
            assert!(mint_refused(&message, &parts), "{why}: {message}");
            // A part's refusal names the part, so the head alone does not recognise it.
            if let [head, _] = parts.as_slice() {
                assert_eq!(
                    mint_refused(&message, &[*head]),
                    names_head,
                    "{why}: {message}"
                );
            }
        }

        // M3 R1 B-L3: a batch the store answered with no row may have committed.
        assert!(!mint_refused(
            &batch_answered_no_row().to_string(),
            &[("@platform", ids::AREA_PLT, None)]
        ));
        assert!(!mint_refused(
            "store unreachable: connection reset",
            &[("htui", ids::AREA_ENT, None)]
        ));
    }

    #[tokio::test]
    async fn matches_filter_is_case_insensitive_over_key_and_body() {
        let backend = demo();
        let row = detail_of(&backend, ids::REQ_ENT_1).await.requirement;

        for needle in ["", "  ", "r-ent-1", "ENT", "STABLE KEY", " prefix-n "] {
            assert!(matches_filter(&row, needle), "{needle:?}");
        }
        for needle in ["R-STO", "storage", "people type"] {
            assert!(
                !matches_filter(&row, needle),
                "{needle:?} (the rationale is not searched)"
            );
        }
    }

    #[tokio::test]
    async fn a_request_of_another_family_is_refused_by_name() {
        let backend = demo();

        assert_eq!(
            serve(&backend, &StoreRequest::Workspaces).await.err(),
            Some(StoreError::Backend(
                "not a requirement request: workspaces".to_owned()
            ))
        );
    }

    /// MOD-118 M4 T5: the requirement drafts on the worker's side: the snapshot's draft rows, the
    /// review's read, and the accept and the reject through the maintainer gate (D15).
    mod drafts {
        use super::{amend as amend_request, keys, platform_scope, read, serve, stranger_store};
        use crate::requirements::{
            DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, DRAFT_REVIEW_NAME, not_the_maintainer,
            proposers_of,
        };
        use crate::store_worker::{self, StoreReply, StoreRequest};
        use htui_core::fixtures::ids;
        use htui_core::model::{
            DraftId, DraftStatus, NewRequirementDraft, NewRequirementDraftPart, NewRunStep,
            Priority, ProjectId, RequirementAreaId, RequirementDraftOp, RequirementDraftText,
            RunId, Scope, StepId, StepRole, StoredRequirementDraft,
        };
        use htui_core::store::mem::MemFault;
        use htui_core::store::{
            DraftStore as _, MemStore, ReadStore as _, StepFence, StoreError, WriteStore as _,
            draft_decided, requirement_draft_stale, requirement_draft_texts,
        };
        use htui_store::{Backend, CacheStore};
        use std::cell::RefCell;

        /// A step of `RUN_4`, the open run of `htui`'s `FEAT-1`: what every draft here is proposed
        /// by.
        async fn step_of(store: &MemStore) -> StepId {
            store
                .create_step(NewRunStep {
                    id: StepId::new(),
                    run_id: ids::RUN_4,
                    position: 0,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "prd".to_owned(),
                    agent_id: Some(ids::AGENT_CLAUDE),
                    model: Some("opus".to_owned()),
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                })
                .await
                .expect("the step lands")
                .id
        }

        fn new_draft(
            step: StepId,
            op: RequirementDraftOp,
            project: ProjectId,
        ) -> NewRequirementDraft {
            NewRequirementDraft {
                id: DraftId::new(),
                op,
                project_id: project,
                target_id: None,
                base_version: None,
                body: None,
                rationale: None,
                priority: None,
                why: "The agent explains.\nA second line.".to_owned(),
                parts: Vec::new(),
                step,
            }
        }

        fn part(area: RequirementAreaId, body: &str) -> NewRequirementDraftPart {
            NewRequirementDraftPart {
                area_id: area,
                body: body.to_owned(),
                rationale: "Because.".to_owned(),
                priority: Priority::Later,
            }
        }

        async fn propose(store: &MemStore, new: NewRequirementDraft) -> StoredRequirementDraft {
            store
                .propose_requirement_draft(StepFence::Unleased, new)
                .await
                .expect("the draft lands")
        }

        /// A split of `W-PLT-1` into `agy`'s `DRV` and `htui`'s `ENT`.
        async fn split_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
            let mut new = new_draft(step, RequirementDraftOp::Split, ids::PROJECT_SCOPE_PLATFORM);
            new.target_id = Some(ids::REQ_PLT_1);
            new.parts = vec![
                part(ids::AREA_DRV, "The driver pauses a session."),
                part(ids::AREA_ENT, "An entity can be paused."),
            ];
            propose(store, new).await
        }

        /// A split with `agy`'s part alone.
        async fn agy_split_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
            let mut new = new_draft(step, RequirementDraftOp::Split, ids::PROJECT_SCOPE_PLATFORM);
            new.target_id = Some(ids::REQ_PLT_1);
            new.parts = vec![part(ids::AREA_DRV, "The driver resumes a session.")];
            propose(store, new).await
        }

        /// An amend of `R-ENT-1` at the version it has now.
        async fn amend_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
            let head = Backend::memory(store.clone())
                .requirement(ids::REQ_ENT_1)
                .await
                .expect("the read")
                .expect("the demo's R-ENT-1");
            let mut new = new_draft(step, RequirementDraftOp::Amend, ids::PROJECT_HTUI);
            new.target_id = Some(head.id);
            new.base_version = Some(head.version);
            new.body = Some("Every item has one key.".to_owned());
            propose(store, new).await
        }

        /// A withdraw of `R-STO-1` at the version it has now.
        async fn withdraw_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
            let head = Backend::memory(store.clone())
                .requirement(ids::REQ_STO_1)
                .await
                .expect("the read")
                .expect("the demo's R-STO-1");
            let mut new = new_draft(step, RequirementDraftOp::Withdraw, ids::PROJECT_HTUI);
            new.target_id = Some(head.id);
            new.base_version = Some(head.version);
            propose(store, new).await
        }

        fn text(position: i16, body: &str) -> RequirementDraftText {
            RequirementDraftText {
                position,
                body: body.to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
            }
        }

        fn accept(
            scope: &Scope,
            draft: &StoredRequirementDraft,
            texts: Vec<RequirementDraftText>,
        ) -> StoreRequest {
            StoreRequest::AcceptRequirementDraft {
                scope: scope.clone(),
                draft: draft.id,
                texts,
            }
        }

        fn reject(scope: &Scope, draft: &StoredRequirementDraft) -> StoreRequest {
            StoreRequest::RejectRequirementDraft {
                scope: scope.clone(),
                draft: draft.id,
            }
        }

        fn review(scope: &Scope, draft: &StoredRequirementDraft) -> StoreRequest {
            StoreRequest::RequirementDraftReview {
                scope: scope.clone(),
                draft: draft.id,
            }
        }

        async fn reviewed(
            backend: &Backend,
            scope: &Scope,
            draft: &StoredRequirementDraft,
        ) -> crate::requirements::RequirementDraftReview {
            match serve(backend, &review(scope, draft)).await {
                Ok(StoreReply::RequirementDraftReview(review)) => *review,
                other => panic!("the review answered {other:?}"),
            }
        }

        #[tokio::test]
        async fn the_snapshot_holds_the_drafts_touching_its_projects() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let split = split_of(&store, step).await;
            let amend = amend_of(&store, step).await;
            let mut agy_new = new_draft(step, RequirementDraftOp::New, ids::PROJECT_AGY);
            agy_new.parts = vec![part(ids::AREA_DRV, "A new driver rule.")];
            let agy_new = propose(&store, agy_new).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;

            let snapshot = read(&backend, &scope).await;

            let numbers: Vec<i64> = snapshot.drafts.iter().map(|draft| draft.number).collect();
            assert_eq!(numbers, [split.number, amend.number, agy_new.number]);
            for draft in &snapshot.drafts {
                assert_eq!(
                    snapshot.proposers.get(&draft.id).map(String::as_str),
                    Some("htui:FEAT-1"),
                    "{draft:?}"
                );
            }

            // `htui` alone: the split touches it through the scope row and its own part, the amend
            // through its project; `agy`'s own `new` touches neither.
            let htui = Scope {
                workspace_id: scope.workspace_id,
                project_ids: vec![ids::PROJECT_HTUI],
            };
            let narrow = read(&backend, &htui).await;
            let numbers: Vec<i64> = narrow.drafts.iter().map(|draft| draft.number).collect();
            assert_eq!(numbers, [split.number, amend.number]);
        }

        #[tokio::test]
        async fn a_decided_draft_is_no_longer_in_the_snapshot() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let kept = amend_of(&store, step).await;
            let decided = withdraw_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;
            serve(&backend, &reject(&scope, &decided))
                .await
                .expect("the reject lands");

            let snapshot = read(&backend, &scope).await;

            let numbers: Vec<i64> = snapshot.drafts.iter().map(|draft| draft.number).collect();
            assert_eq!(numbers, [kept.number]);
        }

        #[tokio::test]
        async fn offline_the_snapshot_holds_no_drafts() {
            let root = tempfile::tempdir().expect("temp root");
            let cache = CacheStore::open(root.path(), "requirements-no-drafts", 1)
                .await
                .expect("open a throwaway mirror");
            let backend = Backend::Offline { cache, since: None };
            let scope = Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
            };

            let snapshot = read(&backend, &scope).await;

            assert!(!snapshot.writable);
            assert!(snapshot.drafts.is_empty() && snapshot.proposers.is_empty());
        }

        /// The proposer label is a cosmetic: a lookup that fails for any reason but an unreachable
        /// store leaves that run's drafts without one, and one lookup serves a run's every draft.
        #[tokio::test]
        async fn a_failed_proposer_lookup_leaves_that_run_s_drafts_unlabelled() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let labelled = amend_of(&store, step).await;
            let mut unlabelled = withdraw_of(&store, step).await;
            let elsewhere = RunId::new();
            unlabelled.run_id = elsewhere;
            let mut sibling = unlabelled.clone();
            sibling.id = DraftId::new();
            let drafts = [labelled.clone(), unlabelled.clone(), sibling.clone()];
            let asked = RefCell::new(Vec::new());

            let proposers = proposers_of(&drafts, |run| {
                asked.borrow_mut().push(run);
                std::future::ready(if run == elsewhere {
                    Err(StoreError::Backend("the run read failed".to_owned()))
                } else {
                    Ok(Some("htui:FEAT-1".to_owned()))
                })
            })
            .await
            .expect("a label that cannot be read does not fail the snapshot");

            assert_eq!(
                proposers.get(&labelled.id).map(String::as_str),
                Some("htui:FEAT-1")
            );
            assert_eq!(proposers.get(&unlabelled.id), None);
            assert_eq!(proposers.get(&sibling.id), None);
            assert_eq!(*asked.borrow(), [ids::RUN_4, elsewhere], "once per run");
        }

        /// A store that cannot be reached still takes the worker offline: the label read does not
        /// swallow it, whether it is the lookup's or the store's own.
        #[tokio::test]
        async fn an_unreachable_proposer_lookup_still_propagates() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let draft = amend_of(&store, step).await;
            let gone = StoreError::Unreachable("the socket is gone".to_owned());
            let reply = gone.clone();

            let asked = proposers_of(&[draft], |_| std::future::ready(Err(reply.clone()))).await;

            assert_eq!(asked.err(), Some(gone));

            let backend = Backend::memory(store.clone());
            let scope = platform_scope(&backend).await;
            store.set_fault(MemFault::Run, true);
            assert!(
                matches!(
                    serve(&backend, &StoreRequest::Requirements(scope)).await,
                    Err(StoreError::Unreachable(_))
                ),
                "the snapshot's own read of the run goes offline"
            );
        }

        #[tokio::test]
        async fn the_review_names_the_target_s_head_and_marks_it_stale() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let amend = amend_of(&store, step).await;
            let split = split_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;

            let review = reviewed(&backend, &scope, &amend).await;

            assert_eq!(review.draft, amend);
            assert_eq!(review.proposer, "htui:FEAT-1");
            assert_eq!(review.owner_slug, "htui");
            assert!(review.places.is_empty());
            assert_eq!(
                review
                    .target
                    .as_ref()
                    .map(|row| (row.key.as_str(), row.version)),
                Some(("R-ENT-1", 2))
            );
            assert!(!review.stale);

            // A split names where each part is written, and its parent.
            let review_of_split = reviewed(&backend, &scope, &split).await;
            assert_eq!(review_of_split.owner_slug, "@platform");
            assert_eq!(
                review_of_split.places,
                [
                    ("agy".to_owned(), "DRV".to_owned()),
                    ("htui".to_owned(), "ENT".to_owned())
                ]
            );
            assert_eq!(
                review_of_split.target.as_ref().map(|row| row.key.as_str()),
                Some("W-PLT-1")
            );

            // The head moves on: the review says so and shows the head as it is now.
            serve(&backend, &amend_request(&scope, ids::REQ_ENT_1, 2, "ANA-2"))
                .await
                .expect("the amend lands");
            let moved = reviewed(&backend, &scope, &amend).await;
            assert!(moved.stale, "{moved:?}");
            assert_eq!(moved.target.as_ref().map(|row| row.version), Some(3));
            assert_eq!(moved.draft.base_version, Some(2), "the draft keeps its own");
        }

        #[tokio::test]
        async fn accept_is_gated_on_every_kept_project() {
            let store = stranger_store();
            let step = step_of(&store).await;
            let split = split_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;
            let before = keys(&read(&backend, &scope).await, ids::PROJECT_AGY);

            // The texts are checked before the gate: a split keeps at least one part.
            assert_eq!(
                serve(&backend, &accept(&scope, &split, Vec::new()))
                    .await
                    .err(),
                Some(StoreError::Constraint(requirement_draft_texts(
                    split.reference(),
                    "a split draft takes a text for each part it keeps, at least one"
                )))
            );

            // `htui`'s spec is `ids::USER`'s: keeping its part is refused, and `agy`'s and the
            // scope row's unowned specs stay unclaimed: every spec is read before any is claimed.
            let both = vec![text(0, "Driver text."), text(1, "Entity text.")];
            assert_eq!(
                serve(&backend, &accept(&scope, &split, both)).await.err(),
                Some(StoreError::Constraint(not_the_maintainer("htui")))
            );
            for project in [ids::PROJECT_AGY, ids::PROJECT_SCOPE_PLATFORM] {
                assert_eq!(
                    backend.requirement_spec(project).await.expect("the read"),
                    None,
                    "nothing claimed"
                );
            }
            let snapshot = read(&backend, &scope).await;
            assert_eq!(keys(&snapshot, ids::PROJECT_AGY), before, "nothing minted");
            assert_eq!(snapshot.drafts.len(), 1, "the draft is still pending");

            // Dropping `htui`'s part leaves only `agy`'s, which the stranger may claim.
            let reply = serve(
                &backend,
                &accept(&scope, &split, vec![text(0, "Driver text.")]),
            )
            .await
            .expect("agy's part alone passes");
            let StoreReply::RequirementDraftDecided { accepted, .. } = reply else {
                panic!("the accept answered {reply:?}")
            };
            assert_eq!(accepted.as_deref(), Some(&["R-DRV-2".to_owned()][..]));
            let me = backend.this_user().await.expect("this user");
            let spec = backend
                .requirement_spec(ids::PROJECT_AGY)
                .await
                .expect("the read")
                .expect("the accept claimed agy's spec");
            assert_eq!(spec.owner_id, me);
        }

        #[tokio::test]
        async fn reject_is_gated_on_every_part_project() {
            let store = stranger_store();
            let step = step_of(&store).await;
            let split = split_of(&store, step).await;
            let agy_only = agy_split_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;

            // OQ3: a reject takes the accept's check over every part, kept or not.
            assert_eq!(
                serve(&backend, &reject(&scope, &split)).await.err(),
                Some(StoreError::Constraint(not_the_maintainer("htui")))
            );
            assert_eq!(
                backend
                    .requirement_spec(ids::PROJECT_AGY)
                    .await
                    .expect("the read"),
                None,
                "nothing claimed"
            );
            assert_eq!(read(&backend, &scope).await.drafts.len(), 2);

            let reply = serve(&backend, &reject(&scope, &agy_only))
                .await
                .expect("agy's draft is the stranger's to reject");
            let StoreReply::RequirementDraftDecided {
                draft, accepted, ..
            } = reply
            else {
                panic!("the reject answered {reply:?}")
            };
            assert_eq!((draft, accepted), (agy_only.reference(), None));
        }

        #[tokio::test]
        async fn accept_answers_the_keys_and_re_reads() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let split = split_of(&store, step).await;
            let amend = amend_of(&store, step).await;
            let withdraw = withdraw_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;

            // A split mints the kept parts in position order, in one write.
            let reply = serve(
                &backend,
                &accept(
                    &scope,
                    &split,
                    vec![text(0, "Driver text."), text(1, "Entity text.")],
                ),
            )
            .await
            .expect("the split lands");
            let StoreReply::RequirementDraftDecided {
                draft,
                accepted,
                snapshot,
            } = reply
            else {
                panic!("the accept answered {reply:?}")
            };
            assert_eq!(draft, split.reference());
            assert_eq!(
                accepted,
                Some(vec!["R-DRV-2".to_owned(), "R-ENT-3".to_owned()])
            );
            let snapshot = snapshot.expect("the re-read");
            assert!(snapshot.is_for(&scope));
            assert!(keys(&snapshot, ids::PROJECT_AGY).contains(&"R-DRV-2".to_owned()));
            assert!(keys(&snapshot, ids::PROJECT_HTUI).contains(&"R-ENT-3".to_owned()));
            let numbers: Vec<i64> = snapshot.drafts.iter().map(|row| row.number).collect();
            assert_eq!(
                numbers,
                [amend.number, withdraw.number],
                "the split is decided"
            );

            // An amend answers the key it revised, and the re-read holds the person's text.
            let reply = serve(
                &backend,
                &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
            )
            .await
            .expect("the amend lands");
            let StoreReply::RequirementDraftDecided {
                accepted, snapshot, ..
            } = reply
            else {
                panic!("the accept answered {reply:?}")
            };
            assert_eq!(accepted, Some(vec!["R-ENT-1".to_owned()]));
            let head = snapshot
                .expect("the re-read")
                .requirement(ids::REQ_ENT_1)
                .cloned()
                .expect("R-ENT-1");
            assert_eq!(
                (head.version, head.body.as_str()),
                (3, "Every item has one key.")
            );

            // A withdraw takes no text.
            let reply = serve(&backend, &accept(&scope, &withdraw, Vec::new()))
                .await
                .expect("the withdraw lands");
            let StoreReply::RequirementDraftDecided {
                accepted, snapshot, ..
            } = reply
            else {
                panic!("the accept answered {reply:?}")
            };
            assert_eq!(accepted, Some(vec!["R-STO-1".to_owned()]));
            let withdrawn = snapshot
                .expect("the re-read")
                .requirement(ids::REQ_STO_1)
                .map(|row| row.state);
            assert_eq!(
                withdrawn,
                Some(htui_core::model::RequirementState::Withdrawn)
            );
        }

        #[tokio::test]
        async fn a_stale_accept_is_refused_in_the_store_s_words_and_writes_nothing() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let amend = amend_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;
            serve(&backend, &amend_request(&scope, ids::REQ_ENT_1, 2, "ANA-2"))
                .await
                .expect("the head moves to version 3");

            let refused = serve(
                &backend,
                &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
            )
            .await
            .err();

            assert_eq!(
                refused,
                Some(StoreError::Constraint(requirement_draft_stale(
                    amend.reference(),
                    "R-ENT-1",
                    2,
                    3
                )))
            );
            let StoreReply::Failed { request, message } = store_worker::serve(
                &backend,
                &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
            )
            .await
            else {
                panic!("the worker answers Failed")
            };
            assert_eq!(request, DRAFT_ACCEPT_NAME);
            assert!(message.contains("is at version 3"), "{message}");
            let snapshot = read(&backend, &scope).await;
            assert_eq!(snapshot.drafts.len(), 1, "the draft stays pending");
            assert_eq!(
                snapshot.requirement(ids::REQ_ENT_1).map(|row| row.version),
                Some(3),
                "no revision written"
            );
        }

        #[tokio::test]
        async fn reject_answers_decided() {
            let store = MemStore::demo();
            let step = step_of(&store).await;
            let amend = amend_of(&store, step).await;
            let backend = Backend::memory(store);
            let scope = platform_scope(&backend).await;

            let reply = serve(&backend, &reject(&scope, &amend))
                .await
                .expect("the reject lands");
            let StoreReply::RequirementDraftDecided {
                draft,
                accepted,
                snapshot,
            } = reply
            else {
                panic!("the reject answered {reply:?}")
            };
            assert_eq!((draft, accepted), (amend.reference(), None));
            assert!(snapshot.expect("the re-read").drafts.is_empty());

            // Decided is decided, for either decision and for the review.
            let decided =
                StoreError::Constraint(draft_decided(amend.reference(), DraftStatus::Rejected));
            for request in [
                reject(&scope, &amend),
                accept(&scope, &amend, vec![text(0, "Text.")]),
                review(&scope, &amend),
            ] {
                assert_eq!(
                    serve(&backend, &request).await.err(),
                    Some(decided.clone()),
                    "{}",
                    request.name()
                );
            }
            let unknown = DraftId::new();
            for request in [
                StoreRequest::RejectRequirementDraft {
                    scope: scope.clone(),
                    draft: unknown,
                },
                StoreRequest::RequirementDraftReview {
                    scope: scope.clone(),
                    draft: unknown,
                },
            ] {
                assert_eq!(
                    serve(&backend, &request).await.err(),
                    Some(StoreError::NotFound {
                        entity: "requirement_draft",
                        id: unknown.to_string(),
                    }),
                    "{}",
                    request.name()
                );
            }
            assert_eq!(
                [DRAFT_REVIEW_NAME, DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME],
                [
                    "requirement_draft_review",
                    "accept_requirement_draft",
                    "reject_requirement_draft"
                ]
            );
        }

        /// The three requests are refused offline before anything is read, like every write.
        #[tokio::test]
        async fn offline_every_draft_request_is_refused() {
            let root = tempfile::tempdir().expect("temp root");
            let cache = CacheStore::open(root.path(), "requirements-draft-offline", 1)
                .await
                .expect("open a throwaway mirror");
            let backend = Backend::Offline { cache, since: None };
            let scope = Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI],
            };
            let draft = DraftId::new();
            for request in [
                StoreRequest::RequirementDraftReview {
                    scope: scope.clone(),
                    draft,
                },
                StoreRequest::AcceptRequirementDraft {
                    scope: scope.clone(),
                    draft,
                    texts: Vec::new(),
                },
                StoreRequest::RejectRequirementDraft { scope, draft },
            ] {
                assert_eq!(
                    serve(&backend, &request).await.err(),
                    Some(StoreError::Unreachable(
                        htui_store::DATABASE_UNREACHABLE.to_owned()
                    )),
                    "{}",
                    request.name()
                );
            }
        }
    }
}
