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
mod tests;
