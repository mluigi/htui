//! The new-requirement modal (MOD-118 M3, `R-TUI-17`): `N` (or `n`) on the requirements sub-tab
//! opens it over the tab. The box, its size and the rewrite turn are the shared compose kit's
//! ([`crate::ui::kit::compose`]); what is described, how it is rewritten, what the review shows
//! and what `Enter` sends are this module's.
//!
//! - **Describe** (D17): free text and a scope picker (`↑↓`: workspace-wide or one of the
//!   workspace's projects, preset from the cursor's entry). The field's `Enter` asks for the
//!   rewrite once the description passes describe's refusals (blank, not the maintainer, no area,
//!   offline); its `Esc` closes, asking first when something was typed.
//! - **Rewrite** (D8): one help-style turn on the light model, `StoreRequest::RequirementRewrite`.
//!   Its reply's fenced block becomes the review (D7); no light model, a refused scrub, a failure,
//!   an unreadable reply, a timeout or `Esc` review the text as typed (D9), with a line saying why.
//! - **Review** (D10, D11, D18): the head (`# Must`, `# How to check`, `# Open questions`), its
//!   parent among the allowed ones (`p`), its area (`a`), its priority (`m`/`l`), and for a
//!   workspace-wide one the proposed project requirements (`↑↓`, `Space` keeps or drops one). `e`
//!   edits the row's text, `r` rewrites again, `Esc` goes back to the description. `Enter` sends
//!   everything kept in one `StoreRequest::MintRequirements`; nothing is written before it.
//! - **A draft's review** (MOD-118 M4 D14): a `new` or `split` requirement draft opens on the
//!   review ([`NewRequirementModal::open_draft`]), with no describe and no rewrite: one row per
//!   draft part, each droppable (`Space`; a split has no head), its text editable (`e`) and its
//!   priority (`m`/`l`). The operation, parent and area are the draft's: the keys that change them
//!   are inert. `Enter` accepts the kept parts' texts (`AcceptRequirementDraft`), or rejects the
//!   draft when none is kept; the reject act (`ctrl-r`) rejects it; `Esc` closes and leaves it
//!   pending.

use core::cell::Cell;

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use htui_core::model::{
    DraftRef, Priority, ProjectId, ProjectRef, Requirement, RequirementArea, RequirementAreaId,
    RequirementDraftText, RequirementId, RequirementState, Scope, StoredRequirementDraft,
};
use htui_core::prompt::requirement_rewrite::{
    self, Choice, MemberChoice, Rewrite, RewritePrompt, RewriteScope,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::tree::{self, Owner};
use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, views};
use crate::requirements::{
    BLANK_BODY, DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, MINT_NAME, MintPart, ProjectRequirements,
    Refines, RequirementDraft, RequirementDraftReview, RequirementText, RequirementWrite,
    RequirementsSnapshot, is_draft_decision, mint_refused, not_the_maintainer,
};
use crate::store_worker::{NO_LIGHT_MODEL, REQUIREMENT_REWRITE, StoreReply, StoreRequest};
use crate::ui::cells::clip;
use crate::ui::kit::compose::{self, ComposeFrame, RewriteTurn, Stage, TurnEvent, Verb};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::text::wrapped;
use crate::ui::{FieldOutcome, TextArea, TextField, Theme};

/// How many rows `PageUp`/`PageDown` move the text being edited, and the review's page scroll.
const PAGE: u16 = 5;

/// D9's tail on every fallback line.
const AS_TYPED: &str = "your text as typed";

/// Describe with nothing typed.
pub(crate) const DESCRIBE_FIRST: &str = "describe what must be true first";

/// D17: describe offline.
pub(crate) const CREATING_NEEDS_THE_DATABASE: &str = "creating needs the database";

/// A workspace with neither a scope row nor a project.
const NOTHING_TO_HOLD_IT: &str = "this workspace holds no requirements";

/// D16: `Tab`, MOD-119's slot.
pub(crate) const TALK_LATER: &str = "talk it through comes with MOD-119";

/// D9: the rewrite took longer than the timeout.
pub(crate) const TIMED_OUT: &str = "the rewrite took over 60 s: your text as typed";

/// D9: the reply's block could not be read.
pub(crate) const UNREADABLE: &str = "the rewrite could not be read: your text as typed";

/// `Esc` while rewriting.
pub(crate) const STOPPED: &str = "the rewrite was stopped: your text as typed";

/// `Space` on the head row.
const HEAD_IS_KEPT: &str = "the new requirement is always created";

/// MOD-118 M4 D14: `r`, `p`, `a` and `Tab` on a draft's review: what they would change is the
/// draft's.
const DRAFT_IS_FIXED: &str =
    "a draft's operation, parent and area are fixed: accept it as it is, or reject it";

/// The discard question over a typed description (D17).
const DISCARD_QUESTION: &str = "discard this draft?";

/// The question before `r` drops the person's edits (D17).
const REWRITE_QUESTION: &str = "rewrite again and drop your edits?";

/// Describe's hint on the border.
const DESCRIBE_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "rewrite"),
    Hint::Glyphs(Act::ComposeScopePrev, Act::ComposeScopeNext, "scope"),
    Hint::One(Act::ComposeMaximise, "maximise"),
    Hint::One(Act::FieldCancel, "close"),
];

/// The hint while the rewrite runs.
const REWRITING_HINT: HintSpec = &[
    Hint::One(Act::ComposeCancel, "stop"),
    Hint::One(Act::ComposeMaximise, "maximise"),
];

/// The review's hint: the verbs not named on their own line.
const REVIEW_HINT: HintSpec = &[
    Hint::One(Act::ComposeCreate, "create"),
    Hint::One(Act::ComposeEdit, "edit"),
    Hint::One(Act::ComposeRewrite, "rewrite"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ComposeCancel, "back"),
];

/// MOD-118 M4 D14: the review of a requirement draft with a part kept.
const DRAFT_REVIEW_HINT: HintSpec = &[
    Hint::One(Act::ComposeCreate, "accept"),
    Hint::One(Act::ComposeEdit, "edit"),
    Hint::One(Act::ComposeKeep, "keep or drop"),
    Hint::One(Act::DraftReject, "reject"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ComposeCancel, "close"),
];

/// MOD-118 M4 D14: the same review with every part dropped: `Enter` rejects the draft.
const DRAFT_NONE_KEPT_HINT: HintSpec = &[
    Hint::Text("no part kept"),
    Hint::One(Act::ComposeCreate, "rejects the draft"),
    Hint::One(Act::ComposeKeep, "keep or drop"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ComposeCancel, "close"),
];

/// The hint while a row's text is edited.
const EDIT_HINT: HintSpec = &[
    Hint::One(Act::FormSave, "keep"),
    Hint::One(Act::FieldCancel, "drop"),
];

/// The hint under a question.
const ASK_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "yes"),
    Hint::All(Act::ConfirmNo, "no"),
];

/// Where the new requirement lives (D8): the workspace's scope row, or one of its projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeChoice {
    /// Workspace-wide: the scope row (`W-` keys).
    Workspace,
    /// One project (`R-` keys).
    Project(ProjectId),
}

/// The scope's entry in `snapshot`.
fn entry_of(snapshot: &RequirementsSnapshot, scope: ScopeChoice) -> Option<&ProjectRequirements> {
    match scope {
        ScopeChoice::Workspace => snapshot.workspace.as_ref(),
        ScopeChoice::Project(project) => snapshot.project(project),
    }
}

/// `entry`'s requirements in tree order: per area, each top-level row followed by the rows nested
/// under it, depth first.
fn tree_order(entry: &ProjectRequirements) -> Vec<&Requirement> {
    let holds = |id: RequirementId| entry.requirements.iter().any(|row| row.id == id);
    let mut out = Vec::new();
    for area in &entry.areas {
        for row in entry
            .in_area(area.id)
            .filter(|row| row.refines_id.is_none_or(|parent| !holds(parent)))
        {
            walk(entry, row, &mut out);
        }
    }
    out
}

/// `row`, then its nested children depth first.
fn walk<'a>(entry: &'a ProjectRequirements, row: &'a Requirement, out: &mut Vec<&'a Requirement>) {
    if out.iter().any(|held| held.id == row.id) {
        return;
    }
    out.push(row);
    for child in entry
        .requirements
        .iter()
        .filter(|child| child.refines_id == Some(row.id))
    {
        walk(entry, child, out);
    }
}

/// The active rows of `entry` in tree order.
fn active(entry: Option<&ProjectRequirements>) -> Vec<RequirementId> {
    entry
        .map(tree_order)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.state == RequirementState::Active)
        .map(|row| row.id)
        .collect()
}

/// D10 (MOD-149's reach): the parents a new requirement in `scope` may refine, in tree order. A
/// workspace-wide one nests under an active row of the scope row; a project's nests under one of
/// its own active rows or refines one of the scope row's across owners.
#[must_use]
pub(crate) fn allowed_parents(
    snapshot: &RequirementsSnapshot,
    scope: ScopeChoice,
) -> Vec<RequirementId> {
    let workspace = active(snapshot.workspace.as_ref());
    match scope {
        ScopeChoice::Workspace => workspace,
        ScopeChoice::Project(project) => {
            let mut own = active(snapshot.project(project));
            own.extend(workspace);
            own
        }
    }
}

/// What the cursor offers the presets (D10, D11): the view fills it from `cursor_subject()` (M2's
/// rule in the graph, `Row::anchor` in the tree) and the area of an `Area` row or of that
/// requirement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    /// The cursor's requirement.
    pub(crate) requirement: Option<RequirementId>,
    /// The cursor's area.
    pub(crate) area: Option<RequirementAreaId>,
}

/// The shown workspace's words for sentences and the prompt.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Names {
    /// `WorkspaceSummary.name`: the title and `RewriteScope::Workspace`.
    pub(crate) name: String,
    /// `WorkspaceSummary.slug`: the scope row's label, `@<slug>`.
    pub(crate) slug: String,
    /// The workspace's projects, for their slugs.
    pub(crate) projects: Vec<ProjectRef>,
}

impl Names {
    /// A project's slug, or its id.
    fn slug(&self, project: ProjectId) -> String {
        self.projects
            .iter()
            .find(|row| row.project_id == project)
            .map_or_else(|| project.to_string(), |row| row.slug.clone())
    }

    /// The scope's label: `@<workspace slug>` or the project's slug, as the gate names it.
    fn label(&self, scope: ScopeChoice) -> String {
        match scope {
            ScopeChoice::Workspace => format!("@{}", self.slug),
            ScopeChoice::Project(project) => self.slug(project),
        }
    }
}

/// One row of the review: the head (`project: None`) or a proposed project requirement.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ReviewRow {
    /// `None` for the head; the member project of a proposed split.
    project: Option<ProjectId>,
    /// The area it is created in.
    area: Option<RequirementAreaId>,
    /// Its text.
    body: String,
    /// Whether `Enter` creates it (the head always).
    kept: bool,
    /// Why it cannot be kept (not the maintainer, no area), or `Ok`.
    keepable: Result<(), String>,
    /// A draft part's own `position` (MOD-118 M4 D14); 0 in a typed review.
    position: i16,
    /// A draft part's rationale, sent as it is; empty in a typed review, whose head's is derived.
    rationale: String,
    /// A draft part's priority; in a typed review the batch's ([`NewRequirementModal::priority`])
    /// decides and this is unused.
    priority: Priority,
}

/// Lengths, never the text: the body is user prose.
impl core::fmt::Debug for ReviewRow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReviewRow")
            .field("project", &self.project)
            .field("area", &self.area)
            .field("body_len", &self.body.len())
            .field("kept", &self.kept)
            .field("keepable", &self.keepable)
            .field("position", &self.position)
            .field("rationale_len", &self.rationale.len())
            .field("priority", &self.priority)
            .finish()
    }
}

impl ReviewRow {
    /// A row of a typed review: no draft part behind it.
    const fn typed(
        project: Option<ProjectId>,
        area: Option<RequirementAreaId>,
        body: String,
        kept: bool,
        keepable: Result<(), String>,
    ) -> Self {
        Self {
            project,
            area,
            body,
            kept,
            keepable,
            position: 0,
            rationale: String::new(),
            priority: Priority::Must,
        }
    }
}

/// What a draft's review holds besides its rows (MOD-118 M4 D14).
#[derive(Debug, Clone)]
struct DraftMode {
    /// The draft as the store holds it: the texts a person edits are compared with it.
    draft: StoredRequirementDraft,
    /// `<project slug>:<item key>`, for the title.
    proposer: String,
    /// The key of what it refines, splits or amends; `None` for a `new` that refines nothing.
    target_key: Option<String>,
    /// The first line of that requirement's body, for the `Refines` line.
    target_line: String,
    /// One `(project slug, area code)` per part, in part order.
    places: Vec<(String, String)>,
}

impl DraftMode {
    /// `new in DRV`, `split W-PLT-1`: what the title and the lists word.
    fn words(&self) -> String {
        let place = self
            .target_key
            .clone()
            .or_else(|| self.places.first().map(|(_, code)| code.clone()))
            .unwrap_or_else(|| "?".to_owned());
        tree::op_words(self.draft.op, &place)
    }
}

/// A yes-or-no question over the modal (D17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// "discard this draft?"
    Discard,
    /// "rewrite again and drop your edits?"
    RewriteAgain,
}

/// The modal's own line at its foot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// Dim.
    Info(String),
    /// `theme.error`.
    Error(String),
}

/// What a key or a reply did to the modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModalOutcome {
    /// It stays open.
    Stay,
    /// A chord the modal lets through (`modal_rest`): the shell's.
    Pass,
    /// It closed with nothing written.
    Close,
    /// The batch was minted: its first row's id and key (D18).
    Created(RequirementId, String),
}

/// The new-requirement modal (D13's subject).
pub(crate) struct NewRequirementModal {
    /// The box, its size and drag.
    frame: ComposeFrame,
    /// Describe, rewriting, review or edit.
    stage: Stage,
    /// What the person typed.
    describe: TextField,
    /// The workspace's words.
    names: Names,
    /// The picked scope, among [`scopes_of`] the snapshot at use (a member list that changed
    /// under the modal keeps it, D-L2).
    scope: Option<ScopeChoice>,
    /// What the cursor offered at open.
    from: Cursor,
    /// The rewrite turn, kept after it ends so a late frame of a cancelled turn is still followed.
    turn: Option<RewriteTurn>,
    /// A rewrite held while `turn` waits for its acceptance to cancel it (R3 D-M1): a request
    /// sent before that acceptance would make it stale (`App::is_fresh`), so the old turn would
    /// never be cancelled. Sent once the acceptance (or its refusal) arrived.
    held: Option<StoreRequest>,
    /// The prompt the turn was sent, to read its reply against.
    prompt: Option<RewritePrompt>,
    /// D9's line on a fallback review.
    note: Option<String>,
    /// D7's lines on a rewritten review: what the reply named that was ignored.
    notes: Vec<String>,
    /// A refusal or a remark, at the foot.
    said: Option<Said>,
    /// The review: the head first, then the proposed project requirements.
    rows: Vec<ReviewRow>,
    /// The review's row cursor.
    cursor: usize,
    /// The head's parent.
    refines: Option<RequirementId>,
    /// The batch's priority.
    priority: Priority,
    /// The row text being edited.
    edit: Option<TextArea>,
    /// Whether the person edited a row's text since the last rewrite.
    edited: bool,
    /// The description the review came from.
    sent_description: String,
    /// Whether the review is the model's (the description becomes the head's rationale).
    rewritten: bool,
    /// The batch is in flight.
    busy: bool,
    /// What is in flight, by request name: the batch's mint or a draft's decision.
    deciding: Option<&'static str>,
    /// The batch in flight as it was sent, which its refusal is read against (R3 B-L1).
    sent: Option<SentBatch>,
    /// MOD-118 M4 D14: the requirement draft under review, `None` for a typed requirement. The
    /// modal is then headless: every row is a draft part, droppable, with no head to keep.
    draft: Option<DraftMode>,
    /// A question over the modal.
    ask: Option<Ask>,
    /// The review's first drawn row; the draw clamps it to the last page (R3 D-M2).
    scroll: Cell<u16>,
    /// The cursor moved: the next draw scrolls the review so its row is in view (R3 D-M2).
    follow: Cell<bool>,
    /// The tab body at the last draw, for the size keys.
    body: Cell<Rect>,
}

/// Lengths and states, never the text.
impl core::fmt::Debug for NewRequirementModal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NewRequirementModal")
            .field("stage", &self.stage)
            .field("describe_len", &self.describe.len())
            .field("scope", &self.scope)
            .field("rows", &self.rows)
            .field("cursor", &self.cursor)
            .field("refines", &self.refines)
            .field("priority", &self.priority)
            .field("edited", &self.edited)
            .field("rewritten", &self.rewritten)
            .field("busy", &self.busy)
            .field(
                "draft",
                &self.draft.as_ref().map(|mode| mode.draft.reference()),
            )
            .field("held", &self.held.is_some())
            .field("ask", &self.ask)
            .finish_non_exhaustive()
    }
}

/// The first line of `body` that says something, trimmed: a rewritten body's `# Must` heading
/// is skipped for the line under it.
fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or_default()
        .to_owned()
}

/// D11: `entry`'s first area by `(position, code)`.
fn first_area(entry: &ProjectRequirements) -> Option<RequirementAreaId> {
    entry
        .areas
        .iter()
        .min_by(|a, b| (a.position, &a.code).cmp(&(b.position, &b.code)))
        .map(|area| area.id)
}

/// `entry`'s area of `code`.
fn area_by_code(entry: &ProjectRequirements, code: &str) -> Option<RequirementAreaId> {
    entry
        .areas
        .iter()
        .find(|area| area.code == code)
        .map(|area| area.id)
}

/// `area` when it is one of `entry`'s.
fn own_area(
    entry: &ProjectRequirements,
    area: Option<RequirementAreaId>,
) -> Option<RequirementAreaId> {
    area.filter(|id| entry.areas.iter().any(|row| row.id == *id))
}

/// The area after `current` in `areas`, wrapping; the first when `current` is not one.
fn next_area(
    areas: &[RequirementArea],
    current: Option<RequirementAreaId>,
) -> Option<RequirementAreaId> {
    let at = areas.iter().position(|area| Some(area.id) == current);
    let next = at.map_or(0, |at| (at + 1) % areas.len().max(1));
    areas.get(next).map(|area| area.id)
}

/// D9's line for a failed turn: the no-model sentence and a refused scrub as they are, any other
/// failure named as the rewrite's.
fn failed_line(message: &str) -> String {
    if message == NO_LIGHT_MODEL || message.starts_with("not sent: ") {
        format!("{message}: {AS_TYPED}")
    } else {
        format!("the rewrite failed: {message}: {AS_TYPED}")
    }
}

/// D17: a scope with no area.
fn no_area_yet(label: &str, key: Option<&str>) -> String {
    match key {
        Some(key) => format!("{label} has no area yet: {key} on the sub-tab adds one"),
        None => format!("{label} has no area yet"),
    }
}

/// D12's hedge: the batch's answer was lost, so its `count` requirements may have been written.
pub(crate) fn mint_hedged(why: &str, count: usize) -> String {
    if count == 1 {
        format!(
            "{why} \u{2014} the requirement may have been created; the tree is being re-read, look \
             for it there first"
        )
    } else {
        format!(
            "{why} \u{2014} the requirements may have been created; the tree is being re-read, \
             look for them there first"
        )
    }
}

/// R3 D-L2: [`mint_hedged`] for a batch whose modal closed when the workspace changed: the tree
/// read again is another workspace's.
pub(crate) fn mint_hedged_elsewhere(why: &str, count: usize) -> String {
    if count == 1 {
        format!("{why} \u{2014} the requirement may have been created in the workspace you left")
    } else {
        format!("{why} \u{2014} the requirements may have been created in the workspace you left")
    }
}

/// R3 D-M1: the wait line while a new rewrite waits for the last one's cancel.
pub(crate) const STOPPING: &str = "stopping the last rewrite\u{2026}";

/// The scopes the picker offers over `snapshot`: the scope row (when there is one), then each
/// project.
fn scopes_of(snapshot: &RequirementsSnapshot) -> Vec<ScopeChoice> {
    let mut scopes = Vec::new();
    if snapshot.workspace.is_some() {
        scopes.push(ScopeChoice::Workspace);
    }
    scopes.extend(
        snapshot
            .projects
            .iter()
            .map(|entry| ScopeChoice::Project(entry.project_id)),
    );
    scopes
}

/// A batch as `Enter` sent it (R3 B-L1): what [`mint_refused`] reads of each part, fixed when it
/// was sent, so a refusal is read against the batch and not a snapshot that moved since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SentBatch {
    /// One per part.
    parts: Vec<SentPart>,
}

/// One part of a [`SentBatch`]: its project's label, its area, and the key of the requirement it
/// refines with the part's area code ([`MintPart`], owned).
type SentPart = (String, RequirementAreaId, Option<(String, String)>);

impl SentBatch {
    /// `batch`'s parts as `snapshot` and `names` label them.
    fn of(batch: &[RequirementDraft], snapshot: &RequirementsSnapshot, names: &Names) -> Self {
        let parts = batch
            .iter()
            .map(|draft| {
                let label = if snapshot
                    .workspace
                    .as_ref()
                    .is_some_and(|entry| entry.project_id == draft.project)
                {
                    names.label(ScopeChoice::Workspace)
                } else {
                    names.slug(draft.project)
                };
                let code = tree::area(snapshot, draft.area)
                    .map(|area| area.code.clone())
                    .unwrap_or_default();
                let parent = match draft.refines {
                    Refines::Existing(id) => snapshot.requirement(id).map(|row| row.key.clone()),
                    Refines::None | Refines::Earlier(_) => None,
                };
                (label, draft.area, parent.map(|key| (key, code)))
            })
            .collect();
        Self { parts }
    }

    /// How many requirements the batch creates.
    pub(crate) const fn len(&self) -> usize {
        self.parts.len()
    }

    /// Whether `message` is one of the batch's refusals before the insert (`mint_refused`).
    pub(crate) fn refused(&self, message: &str) -> bool {
        let parts: Vec<MintPart<'_>> = self
            .parts
            .iter()
            .map(|(label, area, parent)| {
                (
                    label.as_str(),
                    *area,
                    parent
                        .as_ref()
                        .map(|(key, code)| (key.as_str(), code.as_str())),
                )
            })
            .collect();
        mint_refused(message, &parts)
    }
}

/// What a closed modal leaves its host (R3 D-M1, D-L2): a rewrite not over (running, or cancelled
/// before its acceptance, which the acceptance cancels) and a batch still in flight.
#[derive(Debug, Default)]
pub(crate) struct Leftover {
    /// The turn still running or that [`RewriteTurn::awaits_cancel`].
    pub(crate) turn: Option<RewriteTurn>,
    /// The batch in flight.
    pub(crate) batch: Option<SentBatch>,
}

impl NewRequirementModal {
    /// Opens on describe, the scope preset from `owner` (the cursor's entry) and the presets from
    /// `cursor`; the size is the saved one (`ComposeFrame::open`).
    pub(crate) fn open(
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        cursor: Cursor,
        names: Names,
        ctx: &Ctx<'_>,
    ) -> Self {
        let scopes = scopes_of(snapshot);
        let preset = match owner {
            Owner::Workspace => ScopeChoice::Workspace,
            Owner::Project(project) => ScopeChoice::Project(project),
        };
        let scope = if scopes.contains(&preset) {
            Some(preset)
        } else {
            scopes.first().copied()
        };
        Self {
            frame: ComposeFrame::open(ctx),
            stage: Stage::Describe,
            describe: TextField::new(),
            names,
            scope,
            from: cursor,
            turn: None,
            held: None,
            prompt: None,
            note: None,
            notes: Vec::new(),
            said: None,
            rows: Vec::new(),
            cursor: 0,
            refines: None,
            priority: Priority::Must,
            edit: None,
            edited: false,
            sent_description: String::new(),
            rewritten: false,
            busy: false,
            deciding: None,
            sent: None,
            draft: None,
            ask: None,
            scroll: Cell::new(0),
            follow: Cell::new(false),
            body: Cell::new(Rect::default()),
        }
    }

    /// MOD-118 M4 D14: opens on the review of a `new` or `split` requirement draft: no describe,
    /// no rewrite request. The scope is the draft's owner's, the parent its target, and each draft
    /// part a kept row at its own area, text, rationale and priority.
    pub(crate) fn open_draft(
        snapshot: &RequirementsSnapshot,
        review: &RequirementDraftReview,
        names: Names,
        ctx: &Ctx<'_>,
    ) -> Self {
        let draft = &review.draft;
        let owner = if snapshot
            .workspace
            .as_ref()
            .is_some_and(|entry| entry.project_id == draft.project_id)
        {
            Owner::Workspace
        } else {
            Owner::Project(draft.project_id)
        };
        let mut modal = Self::open(snapshot, owner, Cursor::default(), names, ctx);
        modal.begin_review(false);
        modal.refines = draft.target_id;
        modal.priority = draft
            .parts
            .first()
            .map_or(Priority::Must, |part| part.priority);
        modal.rows = draft
            .parts
            .iter()
            .map(|part| ReviewRow {
                project: Some(part.project_id),
                area: Some(part.area_id),
                body: part.body.clone(),
                kept: true,
                keepable: Ok(()),
                position: part.position,
                rationale: part.rationale.clone(),
                priority: part.priority,
            })
            .collect();
        modal.draft = Some(DraftMode {
            draft: draft.clone(),
            proposer: review.proposer.clone(),
            target_key: review.target.as_ref().map(|row| row.key.clone()),
            target_line: review
                .target
                .as_ref()
                .map(|row| first_line(&row.body))
                .unwrap_or_default(),
            places: review.places.clone(),
        });
        modal
    }

    /// The draft this modal reviews, `None` for a typed requirement.
    pub(crate) fn draft_ref(&self) -> Option<DraftRef> {
        self.draft.as_ref().map(|mode| mode.draft.reference())
    }

    /// Whether this is a draft's review: no row is the head, so every one is droppable
    /// (MOD-118 M4 D14, `OQ2`).
    const fn headless(&self) -> bool {
        self.draft.is_some()
    }

    /// R3 D-M1: a modal opened while its host still waits on a closed modal's cancelled rewrite
    /// takes that turn over, so its own rewrite is held until the turn's acceptance cancels it.
    pub(crate) fn adopt(&mut self, turn: RewriteTurn) {
        self.turn = Some(turn);
    }

    /// R3 D-M1, D-L2: the modal closes and a pending size is saved. What is left for the host:
    /// a turn still running (which it cancels) or waiting for its acceptance to send its
    /// `ChatCancel`, and the batch still in flight.
    pub(crate) fn close(mut self, ctx: &Ctx<'_>) -> Leftover {
        self.frame.flush(ctx);
        Leftover {
            turn: self
                .turn
                .filter(|turn| turn.is_running() || turn.awaits_cancel()),
            batch: self.sent.filter(|_| self.busy),
        }
    }

    /// R3 D-L2: the shown workspace's words moved (its member list changed): the draft stays,
    /// and what depends on the snapshot is read from it at use.
    pub(crate) fn rename(&mut self, names: Names) {
        self.names = names;
    }

    /// R3 D-L1: a refusal said on the modal's own line (a reveal while it is open).
    pub(crate) fn refuse(&mut self, why: &str) {
        self.said = Some(Said::Error(why.to_owned()));
    }

    /// The picked scope.
    const fn current(&self) -> Option<ScopeChoice> {
        self.scope
    }

    /// Whether the batch is in flight.
    pub(crate) const fn busy(&self) -> bool {
        self.busy
    }

    /// The stack keys resolve through: the question's, else the stage's (the review's is
    /// [`views::COMPOSE_REQUIREMENT_REVIEW`]).
    pub(crate) const fn key_stack(&self) -> Stack<'static> {
        if self.ask.is_some() {
            return compose::DISCARD_STACK;
        }
        compose::stack(self.stage, views::COMPOSE_REQUIREMENT_REVIEW)
    }

    /// The body the size keys clamp to: the last drawn, or the box itself before a draw.
    fn size_body(&self) -> Rect {
        let body = self.body.get();
        if body.is_empty() {
            let (w, h) = self.frame.size();
            Rect::new(0, 0, w.saturating_add(2), h.saturating_add(2))
        } else {
            body
        }
    }

    /// A key (D16, D17): the question's answer; describe's field and edit's text area first;
    /// then the stage's acts through [`key_stack`](Self::key_stack); the rest is `modal_rest`'s.
    pub(crate) fn on_key(
        &mut self,
        key: KeyEvent,
        snapshot: &RequirementsSnapshot,
        ctx: &mut Ctx<'_>,
    ) -> ModalOutcome {
        self.frame.flush(ctx);
        let stack = self.key_stack();
        let chord = ctx.pressed(&key);
        if let Some(ask) = self.ask {
            for act in ctx.keys().actions(stack, chord) {
                match compose::verb(act) {
                    Some(Verb::Yes) => {
                        self.ask = None;
                        return match ask {
                            Ask::Discard => ModalOutcome::Close,
                            // R3 D-L3: describe's `Enter` over an edited review asked too.
                            Ask::RewriteAgain if self.stage == Stage::Describe => {
                                self.edited = false;
                                self.submit(snapshot, ctx);
                                ModalOutcome::Stay
                            }
                            Ask::RewriteAgain => {
                                self.rewrite(snapshot, ctx);
                                ModalOutcome::Stay
                            }
                        };
                    }
                    Some(Verb::No) => {
                        self.ask = None;
                        return ModalOutcome::Stay;
                    }
                    _ => {}
                }
            }
            return rest(stack, chord);
        }
        if !self.busy {
            match self.stage {
                Stage::Describe => match self.describe.on_key(key) {
                    FieldOutcome::Consumed => {
                        self.said = None;
                        return ModalOutcome::Stay;
                    }
                    FieldOutcome::Submit => {
                        self.submit(snapshot, ctx);
                        return ModalOutcome::Stay;
                    }
                    FieldOutcome::Cancel => {
                        if self.describe.text().unwrap_or_default().trim().is_empty() {
                            return ModalOutcome::Close;
                        }
                        self.ask = Some(Ask::Discard);
                        return ModalOutcome::Stay;
                    }
                    FieldOutcome::Pass => {}
                },
                Stage::Edit => {
                    if let Some(edit) = &mut self.edit {
                        match edit.on_key(key, PAGE) {
                            FieldOutcome::Consumed => return ModalOutcome::Stay,
                            FieldOutcome::Cancel => {
                                self.edit = None;
                                self.stage = Stage::Review;
                                return ModalOutcome::Stay;
                            }
                            FieldOutcome::Submit | FieldOutcome::Pass => {}
                        }
                    }
                }
                Stage::Rewriting | Stage::Review => {}
            }
        }
        for act in ctx.keys().actions(stack, chord) {
            let body = self.size_body();
            if self.frame.on_size_act(act, body, ctx) {
                return ModalOutcome::Stay;
            }
            if self.busy {
                // `DraftReject` is a draft's act: a typed review lets the key fall through.
                if matches!(act, Act::ComposeCreate)
                    || (matches!(act, Act::DraftReject) && self.headless())
                {
                    self.said = Some(Said::Error(super::in_flight(
                        self.deciding.unwrap_or(MINT_NAME),
                    )));
                    return ModalOutcome::Stay;
                }
                continue;
            }
            if let Some(outcome) = self.on_act(act, snapshot, ctx) {
                return outcome;
            }
        }
        rest(stack, chord)
    }

    /// One act of the stage's stack; `None` when the stage has no use for it.
    fn on_act(
        &mut self,
        act: Act,
        snapshot: &RequirementsSnapshot,
        ctx: &mut Ctx<'_>,
    ) -> Option<ModalOutcome> {
        let review = self.stage == Stage::Review;
        match act {
            Act::RequirementsPriorityMust if review => self.set_priority(Priority::Must),
            Act::RequirementsPriorityLater if review => self.set_priority(Priority::Later),
            // MOD-118 M4 D14: a typed review holds no draft and declines it.
            Act::DraftReject if review => {
                self.draft.as_ref()?;
                self.send_decision(snapshot, None, ctx);
            }
            Act::ListDown if review => {
                self.cursor = (self.cursor + 1).min(self.rows.len().saturating_sub(1));
                self.follow.set(true);
            }
            Act::ListUp if review => {
                self.cursor = self.cursor.saturating_sub(1);
                self.follow.set(true);
            }
            Act::PaneScrollDown if review => self.scroll_by(1),
            Act::PaneScrollUp if review => self.scroll_by(-1),
            Act::PanePageDown if review => self.scroll_by(i32::from(PAGE)),
            Act::PanePageUp if review => self.scroll_by(-i32::from(PAGE)),
            _ => return self.on_verb(compose::verb(act)?, snapshot, ctx),
        }
        Some(ModalOutcome::Stay)
    }

    /// `m` or `l`: the typed review's batch priority, a draft's cursor part's.
    fn set_priority(&mut self, priority: Priority) {
        if self.headless() {
            if let Some(row) = self.rows.get_mut(self.cursor) {
                row.priority = priority;
            }
        } else {
            self.priority = priority;
        }
    }

    /// MOD-118 M4 D14: `Enter` on a draft's review: the kept parts' texts accepted, or the draft
    /// rejected when no part is kept. A kept part with no text is refused before anything is sent.
    fn decide(&mut self, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) {
        let Some(mode) = &self.draft else {
            return;
        };
        let mut texts = Vec::new();
        for (index, row) in self.rows.iter().enumerate().filter(|(_, row)| row.kept) {
            if row.body.trim().is_empty() {
                self.said = Some(Said::Error(format!(
                    "part {} needs a body: edit it, or drop it",
                    index + 1
                )));
                return;
            }
            // An unedited text is the draft's exactly; an edited one loses the editor's trailing
            // newline, as the typed path's does.
            let original = mode
                .draft
                .parts
                .iter()
                .find(|part| part.position == row.position)
                .map(|part| part.body.as_str());
            let body = if original == Some(row.body.as_str()) {
                row.body.clone()
            } else {
                row.body.trim_end().to_owned()
            };
            texts.push(RequirementDraftText {
                position: row.position,
                body,
                rationale: row.rationale.clone(),
                priority: row.priority,
            });
        }
        if texts.is_empty() {
            self.send_decision(snapshot, None, ctx);
        } else {
            self.send_decision(snapshot, Some(texts), ctx);
        }
    }

    /// Sends the draft's accept (with `texts`) or its reject (`None`), and marks it in flight.
    fn send_decision(
        &mut self,
        snapshot: &RequirementsSnapshot,
        texts: Option<Vec<RequirementDraftText>>,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(mode) = &self.draft else {
            return;
        };
        let scope = Scope {
            workspace_id: snapshot.workspace_id,
            project_ids: snapshot
                .projects
                .iter()
                .map(|entry| entry.project_id)
                .collect(),
        };
        let draft = mode.draft.id;
        let (request, name, said) = match texts {
            Some(texts) => (
                StoreRequest::AcceptRequirementDraft {
                    scope,
                    draft,
                    texts,
                },
                DRAFT_ACCEPT_NAME,
                "accepting\u{2026}",
            ),
            None => (
                StoreRequest::RejectRequirementDraft { scope, draft },
                DRAFT_REJECT_NAME,
                "rejecting\u{2026}",
            ),
        };
        ctx.request(request);
        self.busy = true;
        self.deciding = Some(name);
        self.said = Some(Said::Info(said.to_owned()));
    }

    /// A compose verb in the current stage; `None` when the stage has no use for it.
    fn on_verb(
        &mut self,
        verb: Verb,
        snapshot: &RequirementsSnapshot,
        ctx: &mut Ctx<'_>,
    ) -> Option<ModalOutcome> {
        match (self.stage, verb) {
            // MOD-118 M4 D14: `Esc` closes and leaves the draft pending; `Enter` decides it; what
            // would change its operation, parent or area is inert.
            (Stage::Review, Verb::Cancel) if self.headless() => return Some(ModalOutcome::Close),
            (Stage::Review, Verb::Create) if self.headless() => self.decide(snapshot, ctx),
            (Stage::Review, Verb::Rewrite | Verb::Refines | Verb::Area | Verb::Talk)
                if self.headless() =>
            {
                self.said = Some(Said::Info(DRAFT_IS_FIXED.to_owned()));
            }
            (Stage::Describe, Verb::ScopePrev | Verb::ScopeNext) => {
                let scopes = scopes_of(snapshot);
                let count = scopes.len().max(1);
                let next = match self
                    .scope
                    .and_then(|at| scopes.iter().position(|s| *s == at))
                {
                    Some(at) if verb == Verb::ScopeNext => (at + 1) % count,
                    Some(at) => (at + count - 1) % count,
                    None => 0,
                };
                self.scope = scopes.get(next).copied();
                self.said = None;
            }
            (Stage::Describe | Stage::Review, Verb::Talk) => {
                self.said = Some(Said::Info(TALK_LATER.to_owned()));
            }
            (Stage::Rewriting, Verb::Cancel) => {
                // A held rewrite was never sent: it is dropped.
                self.held = None;
                if let Some(turn) = &mut self.turn {
                    turn.cancel(ctx);
                }
                self.review_typed(STOPPED.to_owned(), snapshot);
            }
            (Stage::Review, Verb::Cancel) => {
                self.stage = Stage::Describe;
                self.said = None;
            }
            (Stage::Review, Verb::Create) => match self.batch(snapshot) {
                Ok(batch) => {
                    self.sent = Some(SentBatch::of(&batch, snapshot, &self.names));
                    let scope = Scope {
                        workspace_id: snapshot.workspace_id,
                        project_ids: snapshot
                            .projects
                            .iter()
                            .map(|entry| entry.project_id)
                            .collect(),
                    };
                    ctx.request(StoreRequest::MintRequirements { scope, batch });
                    self.busy = true;
                    self.said = Some(Said::Info("creating\u{2026}".to_owned()));
                }
                Err(refusal) => self.said = Some(Said::Error(refusal)),
            },
            (Stage::Review, Verb::Edit) => {
                let body = self.rows.get(self.cursor)?.body.clone();
                self.edit = Some(TextArea::with_text(&body));
                self.stage = Stage::Edit;
                self.said = None;
            }
            (Stage::Review, Verb::Rewrite) => {
                if self.edited {
                    self.ask = Some(Ask::RewriteAgain);
                } else {
                    self.rewrite(snapshot, ctx);
                }
            }
            (Stage::Review, Verb::Refines) => self.cycle_refines(snapshot),
            (Stage::Review, Verb::Area) => self.cycle_area(snapshot, ctx.keys()),
            (Stage::Review, Verb::Keep) => self.toggle_keep(),
            (Stage::Edit, Verb::SaveEdit) => {
                if let (Some(edit), Some(row)) = (self.edit.take(), self.rows.get_mut(self.cursor))
                {
                    row.body = edit.into_text();
                    self.edited = true;
                }
                self.stage = Stage::Review;
            }
            _ => return None,
        }
        Some(ModalOutcome::Stay)
    }

    /// D17: describe's `Enter`, refused before any request on a blank text, a scope the person
    /// does not maintain, a scope with no area, or offline; else the rewrite is asked for.
    fn submit(&mut self, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) {
        let text = self.describe.text().unwrap_or_default().trim().to_owned();
        if text.is_empty() {
            self.said = Some(Said::Error(DESCRIBE_FIRST.to_owned()));
            return;
        }
        let Some(scope) = self.current() else {
            self.said = Some(Said::Error(NOTHING_TO_HOLD_IT.to_owned()));
            return;
        };
        let Some(entry) = entry_of(snapshot, scope) else {
            self.said = Some(Said::Error(NOTHING_TO_HOLD_IT.to_owned()));
            return;
        };
        if !snapshot.writable {
            self.said = Some(Said::Error(CREATING_NEEDS_THE_DATABASE.to_owned()));
            return;
        }
        let label = self.names.label(scope);
        if !entry.maintainer {
            self.said = Some(Said::Error(not_the_maintainer(&label)));
            return;
        }
        if entry.areas.is_empty() {
            let key = ctx
                .keys()
                .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsNewArea);
            self.said = Some(Said::Error(no_area_yet(&label, key.as_deref())));
            return;
        }
        // R3 D-L3: `Esc` on an edited review, then `Enter`, asks before the edits go.
        if self.edited && !self.rows.is_empty() {
            self.ask = Some(Ask::RewriteAgain);
            return;
        }
        self.sent_description = text;
        self.rewrite(snapshot, ctx);
    }

    /// D8: one rewrite turn on the description sent, for the picked scope.
    fn rewrite(&mut self, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) {
        let Some((project_id, prompt)) = self.prompt_for(snapshot) else {
            return;
        };
        if let Some(turn) = self.turn.as_mut().filter(|turn| turn.is_running()) {
            turn.cancel(ctx);
        }
        let request = StoreRequest::RequirementRewrite {
            project_id,
            prompt: prompt.clone(),
        };
        // R3 D-M1: a turn stopped before its acceptance is followed until then; a rewrite sent
        // now would make that acceptance stale, so it waits for it.
        if self.turn.as_ref().is_some_and(RewriteTurn::awaits_cancel) {
            self.held = Some(request);
        } else {
            self.held = None;
            self.turn = Some(RewriteTurn::start(request, REQUIREMENT_REWRITE, ctx));
        }
        self.prompt = Some(prompt);
        self.stage = Stage::Rewriting;
        self.said = None;
    }

    /// R3 D-M1: the held rewrite goes once the turn it waited on no longer awaits its cancel;
    /// its timeout counts from then.
    fn send_held(&mut self, ctx: &mut Ctx<'_>) {
        if self.turn.as_ref().is_some_and(RewriteTurn::awaits_cancel) {
            return;
        }
        if let Some(request) = self.held.take() {
            self.turn = Some(RewriteTurn::start(request, REQUIREMENT_REWRITE, ctx));
        }
    }

    /// The review's scroll moved by `rows`, never above its top (the draw clamps the bottom).
    fn scroll_by(&self, rows: i32) {
        let to = i32::from(self.scroll.get()).saturating_add(rows).max(0);
        self.scroll.set(u16::try_from(to).unwrap_or(u16::MAX));
    }

    /// D8: the run's project and the prompt: the description, the scope, the allowed parents
    /// (key and first body line), the scope's areas and, workspace-wide, the member projects with
    /// theirs.
    fn prompt_for(&self, snapshot: &RequirementsSnapshot) -> Option<(ProjectId, RewritePrompt)> {
        let scope = self.current()?;
        let entry = entry_of(snapshot, scope)?;
        let areas = |entry: &ProjectRequirements| -> Vec<Choice> {
            entry
                .areas
                .iter()
                .map(|area| Choice {
                    key: area.code.clone(),
                    line: area.title.clone(),
                })
                .collect()
        };
        let parents = allowed_parents(snapshot, scope)
            .into_iter()
            .filter_map(|id| snapshot.requirement(id))
            .map(|row| Choice {
                key: row.key.clone(),
                line: first_line(&row.body),
            })
            .collect();
        let (rewrite_scope, members) = match scope {
            ScopeChoice::Workspace => (
                RewriteScope::Workspace {
                    name: self.names.name.clone(),
                },
                snapshot
                    .projects
                    .iter()
                    .map(|member| MemberChoice {
                        slug: self.names.slug(member.project_id),
                        areas: areas(member),
                    })
                    .collect(),
            ),
            ScopeChoice::Project(project) => (
                RewriteScope::Project {
                    slug: self.names.slug(project),
                },
                Vec::new(),
            ),
        };
        Some((
            entry.project_id,
            RewritePrompt {
                description: self.sent_description.clone(),
                scope: rewrite_scope,
                parents,
                areas: areas(entry),
                members,
            },
        ))
    }

    /// A reply addressed to the tab while the modal is open: the batch's answer while it is in
    /// flight (`Created`, or a refusal or the hedge said on the review), else the turn's frames.
    pub(crate) fn on_reply(
        &mut self,
        reply: &StoreReply,
        snapshot: &RequirementsSnapshot,
        ctx: &mut Ctx<'_>,
    ) -> ModalOutcome {
        if self.busy && self.headless() {
            // MOD-118 M4 D14: a refused decision (a stale head, a gate, a draft decided
            // elsewhere) is said on the review, which keeps its texts.
            if let StoreReply::Failed { request, message } = reply
                && is_draft_decision(request)
            {
                self.busy = false;
                self.deciding = None;
                self.said = Some(Said::Error(message.clone()));
            }
            return ModalOutcome::Stay;
        }
        if self.busy {
            match reply {
                StoreReply::RequirementWritten {
                    outcome: RequirementWrite::Minted { id, key, .. },
                    ..
                } => {
                    self.busy = false;
                    self.sent = None;
                    return ModalOutcome::Created(*id, key.clone());
                }
                StoreReply::Failed { request, message } if *request == MINT_NAME => {
                    self.busy = false;
                    self.mint_failed(message, snapshot, ctx);
                    return ModalOutcome::Stay;
                }
                _ => {}
            }
        }
        if let Some(turn) = &mut self.turn {
            let event = turn.on_reply(reply, ctx);
            self.on_turn(event, snapshot);
        }
        self.send_held(ctx);
        ModalOutcome::Stay
    }

    /// D12: a refusal given before the insert is said plainly; anything else may follow a COMMIT
    /// whose answer was lost, so the review says the requirements may exist and the tree is read
    /// again.
    fn mint_failed(&mut self, message: &str, snapshot: &RequirementsSnapshot, ctx: &Ctx<'_>) {
        let sent = self.sent.take();
        if sent.as_ref().is_some_and(|sent| sent.refused(message)) {
            self.said = Some(Said::Error(message.to_owned()));
            return;
        }
        let count = sent.as_ref().map_or(self.rows.len(), SentBatch::len);
        self.said = Some(Said::Error(mint_hedged(message, count)));
        ctx.request(StoreRequest::Requirements(Scope {
            workspace_id: snapshot.workspace_id,
            project_ids: snapshot
                .projects
                .iter()
                .map(|entry| entry.project_id)
                .collect(),
        }));
    }

    /// A refresh tick (one a second): counted by the turn while it runs; its timeout reviews the
    /// text as typed (D9).
    pub(crate) fn on_refresh(&mut self, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) {
        self.frame.flush(ctx);
        if let Some(turn) = &mut self.turn {
            let event = turn.on_refresh(ctx);
            self.on_turn(event, snapshot);
        }
    }

    /// What the turn did, while rewriting: its reply read (D7) or, unreadable, failed or timed
    /// out, the text as typed (D9).
    fn on_turn(&mut self, event: TurnEvent, snapshot: &RequirementsSnapshot) {
        if self.stage != Stage::Rewriting {
            return;
        }
        match event {
            TurnEvent::Reply(text) => {
                match self
                    .prompt
                    .as_ref()
                    .map(|prompt| requirement_rewrite::parse(&text, prompt))
                {
                    Some(Ok(rewrite)) => self.review_rewrite(&rewrite, snapshot),
                    _ => self.review_typed(UNREADABLE.to_owned(), snapshot),
                }
            }
            TurnEvent::Failed(message) => self.review_typed(failed_line(&message), snapshot),
            TurnEvent::TimedOut => self.review_typed(TIMED_OUT.to_owned(), snapshot),
            TurnEvent::None | TurnEvent::Started => {}
        }
    }

    /// The review's common start.
    fn begin_review(&mut self, rewritten: bool) {
        self.stage = Stage::Review;
        self.rewritten = rewritten;
        self.edited = false;
        self.cursor = 0;
        self.scroll.set(0);
        self.follow.set(false);
        self.priority = Priority::Must;
        self.said = None;
        self.edit = None;
    }

    /// D10: the preset parent: `guess` (the model's key) when allowed, else the cursor's
    /// requirement when allowed, else none.
    fn preset_refines(
        &self,
        snapshot: &RequirementsSnapshot,
        scope: ScopeChoice,
        guess: Option<&str>,
    ) -> Option<RequirementId> {
        let allowed = allowed_parents(snapshot, scope);
        guess
            .and_then(|key| {
                allowed
                    .iter()
                    .copied()
                    .find(|id| snapshot.requirement(*id).is_some_and(|row| row.key == key))
            })
            .or_else(|| self.from.requirement.filter(|id| allowed.contains(id)))
    }

    /// The head's parent when it is of the scope's own owner (a nested mint), which forces the
    /// head's area (`requirement_child_area`).
    fn same_owner_parent<'a>(&self, snapshot: &'a RequirementsSnapshot) -> Option<&'a Requirement> {
        let entry = entry_of(snapshot, self.current()?)?;
        self.refines
            .and_then(|id| snapshot.requirement(id))
            .filter(|row| row.project_id == entry.project_id)
    }

    /// D11: the head's area: a same-owner parent's; else `guess` (the model's code) when offered,
    /// else the cursor's area when in this scope, else the scope's first.
    fn head_area(
        &self,
        snapshot: &RequirementsSnapshot,
        guess: Option<&str>,
    ) -> Option<RequirementAreaId> {
        if let Some(parent) = self.same_owner_parent(snapshot) {
            return Some(parent.area_id);
        }
        let entry = entry_of(snapshot, self.current()?)?;
        guess
            .and_then(|code| area_by_code(entry, code))
            .or_else(|| own_area(entry, self.from.area))
            .or_else(|| first_area(entry))
    }

    /// Why `entry` cannot take a proposed project requirement: not the maintainer, or no area.
    fn keepable(&self, entry: &ProjectRequirements) -> Result<(), String> {
        let slug = self.names.slug(entry.project_id);
        if !entry.maintainer {
            return Err(format!("you do not maintain {slug}"));
        }
        if entry.areas.is_empty() {
            return Err(format!("{slug} has no area yet"));
        }
        Ok(())
    }

    /// D9: the person's text as the head's body, `line` saying why; the cursor's requirement as
    /// the parent when allowed; workspace-wide, every member project the person maintains with an
    /// empty body, none kept.
    fn review_typed(&mut self, line: String, snapshot: &RequirementsSnapshot) {
        self.begin_review(false);
        self.note = Some(line);
        self.notes.clear();
        let Some(scope) = self.current() else {
            return;
        };
        self.refines = self.preset_refines(snapshot, scope, None);
        let mut rows = vec![ReviewRow::typed(
            None,
            self.head_area(snapshot, None),
            self.sent_description.clone(),
            true,
            Ok(()),
        )];
        if scope == ScopeChoice::Workspace {
            rows.extend(
                snapshot
                    .projects
                    .iter()
                    .filter(|entry| entry.maintainer)
                    .map(|entry| {
                        ReviewRow::typed(
                            Some(entry.project_id),
                            first_area(entry),
                            String::new(),
                            false,
                            self.keepable(entry),
                        )
                    }),
            );
        }
        self.rows = rows;
    }

    /// D7: the model's draft: its body, its guessed parent and area where allowed, and for a
    /// workspace-wide one each proposed project requirement, kept where it can be.
    fn review_rewrite(&mut self, rewrite: &Rewrite, snapshot: &RequirementsSnapshot) {
        self.begin_review(true);
        self.note = None;
        self.notes.clone_from(&rewrite.notes);
        let Some(scope) = self.current() else {
            return;
        };
        self.refines = self.preset_refines(snapshot, scope, rewrite.refines.as_deref());
        let mut rows = vec![ReviewRow::typed(
            None,
            self.head_area(snapshot, rewrite.area.as_deref()),
            rewrite.body(),
            true,
            Ok(()),
        )];
        if scope == ScopeChoice::Workspace {
            for split in &rewrite.splits {
                let Some(entry) = snapshot
                    .projects
                    .iter()
                    .find(|entry| self.names.slug(entry.project_id) == split.project)
                else {
                    continue;
                };
                let keepable = self.keepable(entry);
                rows.push(ReviewRow::typed(
                    Some(entry.project_id),
                    split
                        .area
                        .as_deref()
                        .and_then(|code| area_by_code(entry, code))
                        .or_else(|| first_area(entry)),
                    split.body(),
                    keepable.is_ok(),
                    keepable,
                ));
            }
        }
        self.rows = rows;
    }

    /// D10: `p` cycles `none → allowed[0] → … → none`; a same-owner parent forces the head's area.
    fn cycle_refines(&mut self, snapshot: &RequirementsSnapshot) {
        let Some(scope) = self.current() else {
            return;
        };
        let allowed = allowed_parents(snapshot, scope);
        self.refines = match self
            .refines
            .and_then(|id| allowed.iter().position(|row| *row == id))
        {
            None => allowed.first().copied(),
            Some(at) => allowed.get(at + 1).copied(),
        };
        if let Some(area) = self.same_owner_parent(snapshot).map(|row| row.area_id)
            && let Some(head) = self.rows.first_mut()
        {
            head.area = Some(area);
        }
        self.said = None;
    }

    /// D11: `a` cycles the cursor row's area among its owner's; inert on a head whose parent is
    /// of its own owner, saying why.
    fn cycle_area(&mut self, snapshot: &RequirementsSnapshot, keys: &Keys) {
        if self.cursor == 0 {
            if let Some(parent) = self.same_owner_parent(snapshot) {
                let refines = keys.label(views::COMPOSE_REQUIREMENT_REVIEW, Act::ComposeRefines);
                self.said = Some(Said::Info(match refines {
                    Some(key) => format!(
                        "the area follows the parent {}: {key} changes the parent",
                        parent.key
                    ),
                    None => format!("the area follows the parent {}", parent.key),
                }));
                return;
            }
            let Some(entry) = self.current().and_then(|scope| entry_of(snapshot, scope)) else {
                return;
            };
            if let Some(head) = self.rows.first_mut() {
                head.area = next_area(&entry.areas, head.area);
            }
            self.said = None;
            return;
        }
        let Some(row) = self.rows.get(self.cursor) else {
            return;
        };
        let Some(entry) = row.project.and_then(|project| snapshot.project(project)) else {
            return;
        };
        if entry.areas.is_empty() {
            self.said = Some(Said::Info(format!(
                "{} has no area yet",
                self.names.slug(entry.project_id)
            )));
            return;
        }
        let area = next_area(&entry.areas, row.area);
        if let Some(row) = self.rows.get_mut(self.cursor) {
            row.area = area;
        }
        self.said = None;
    }

    /// `Space`: keeps or drops the proposed project requirement under the cursor; a row that
    /// cannot be kept says why.
    fn toggle_keep(&mut self) {
        let headless = self.headless();
        let Some(row) = self.rows.get_mut(self.cursor) else {
            return;
        };
        if row.project.is_none() && !headless {
            self.said = Some(Said::Info(HEAD_IS_KEPT.to_owned()));
            return;
        }
        match &row.keepable {
            Ok(()) => {
                row.kept = !row.kept;
                self.said = None;
            }
            Err(why) => self.said = Some(Said::Info(why.clone())),
        }
    }

    /// D18: the batch `Enter` sends, or the sentence it is refused with before sending: the head
    /// (body as reviewed, rationale the description when the model rewrote it, `refines` the
    /// parent), then each kept project requirement in member order, refining the head.
    fn batch(&self, snapshot: &RequirementsSnapshot) -> Result<Vec<RequirementDraft>, String> {
        let scope = self
            .current()
            .ok_or_else(|| NOTHING_TO_HOLD_IT.to_owned())?;
        let entry = entry_of(snapshot, scope).ok_or_else(|| NOTHING_TO_HOLD_IT.to_owned())?;
        let label = self.names.label(scope);
        let head = self.rows.first().ok_or_else(|| BLANK_BODY.to_owned())?;
        if head.body.trim().is_empty() {
            return Err(BLANK_BODY.to_owned());
        }
        let area = head.area.ok_or_else(|| no_area_yet(&label, None))?;
        let rationale = if self.rewritten {
            self.sent_description.clone()
        } else {
            String::new()
        };
        let mut batch = vec![RequirementDraft {
            project: entry.project_id,
            area,
            body: RequirementText::new(head.body.trim_end()),
            rationale: RequirementText::new(rationale),
            priority: self.priority,
            refines: self.refines.map_or(Refines::None, Refines::Existing),
        }];
        for row in self.rows.iter().skip(1).filter(|row| row.kept) {
            let Some(project) = row.project else {
                continue;
            };
            let slug = self.names.slug(project);
            row.keepable.clone()?;
            if row.body.trim().is_empty() {
                return Err(format!(
                    "the requirement for {slug} needs a body: edit it, or drop it"
                ));
            }
            let area = row.area.ok_or_else(|| format!("{slug} has no area yet"))?;
            batch.push(RequirementDraft {
                project,
                area,
                body: RequirementText::new(row.body.trim_end()),
                rationale: RequirementText::new(""),
                priority: self.priority,
                refines: Refines::Earlier(0),
            });
        }
        Ok(batch)
    }

    /// A bracketed paste into describe's field or the text being edited.
    pub(crate) fn on_paste(&mut self, text: &str) {
        if self.ask.is_some() || self.busy {
            return;
        }
        match self.stage {
            Stage::Describe => {
                let _ = self.describe.on_paste(text);
            }
            Stage::Edit => {
                if let Some(edit) = &mut self.edit {
                    edit.on_paste(text);
                }
            }
            Stage::Rewriting | Stage::Review => {}
        }
    }

    /// The border drag (D15); R3: the wheel scrolls the review.
    pub(crate) fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        if self.frame.on_mouse(mouse, ctx) == Handled::Consumed {
            return Handled::Consumed;
        }
        let review = self.stage == Stage::Review && self.ask.is_none();
        match mouse.kind {
            MouseEventKind::ScrollDown if review => self.scroll_by(1),
            MouseEventKind::ScrollUp if review => self.scroll_by(-1),
            _ => return Handled::Pass,
        }
        Handled::Consumed
    }

    /// Mouse capture went off (`Tab::on_mouse_lost`, which carries no `Ctx`): a drag it cut is
    /// ended; its size is saved on the next key, refresh, mouse event or close (`flush`).
    pub(crate) const fn on_mouse_lost(&mut self) {
        self.frame.on_mouse_lost();
    }

    // --- render ------------------------------------------------------------------------------

    /// The hint on the border: the question's, else the stage's.
    fn hint(&self, keys: &Keys) -> String {
        let spec = if self.ask.is_some() {
            ASK_HINT
        } else {
            match self.stage {
                Stage::Describe => DESCRIBE_HINT,
                Stage::Rewriting => REWRITING_HINT,
                Stage::Review if self.headless() && self.rows.iter().any(|row| row.kept) => {
                    DRAFT_REVIEW_HINT
                }
                Stage::Review if self.headless() => DRAFT_NONE_KEPT_HINT,
                Stage::Review => REVIEW_HINT,
                Stage::Edit => EDIT_HINT,
            }
        };
        keys.hint(self.key_stack(), spec)
    }

    /// Draws the modal over `body` (the tab's body): the box, the crumbs, the stage's content,
    /// and at its foot the question or the modal's own line.
    pub(crate) fn render(
        &self,
        frame: &mut Frame<'_>,
        body: Rect,
        snapshot: &RequirementsSnapshot,
        ctx: &Ctx<'_>,
    ) {
        self.body.set(body);
        let theme = ctx.theme;
        let title = match &self.draft {
            Some(mode) => format!(
                "{} \u{b7} {} \u{b7} {}",
                mode.draft.reference(),
                mode.words(),
                mode.proposer
            ),
            None => format!("new requirement \u{b7} {}", self.names.name),
        };
        let content = self.frame.render(
            frame,
            body,
            &title,
            self.stage,
            &self.hint(ctx.keys()),
            theme,
        );
        // MOD-118 M4 D14: a draft's review is the one stage, so the kit's crumbs give way to it.
        if self.headless() {
            let crumbs = Rect {
                y: content.y.saturating_sub(1),
                height: 1,
                ..content
            };
            frame.render_widget(Clear, crumbs);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw(" "),
                    Span::styled("review", theme.title),
                ])),
                crumbs,
            );
        }
        let inner = Rect {
            x: content.x.saturating_add(1),
            width: content.width.saturating_sub(2),
            ..content
        };
        let width = usize::from(inner.width).max(1);
        let foot = self.foot(width, theme);
        let foot_rows = u16::try_from(foot.len())
            .unwrap_or(0)
            .min(inner.height.saturating_sub(1));
        let [main, foot_area] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(foot_rows)]).areas(inner);
        frame.render_widget(Paragraph::new(foot), foot_area);
        let [_, main] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(main);
        match self.stage {
            Stage::Describe => {
                frame.render_widget(
                    Paragraph::new(self.describe_lines(main, snapshot, theme)),
                    main,
                );
            }
            Stage::Rewriting => {
                frame.render_widget(Paragraph::new(self.rewriting_lines(width, theme)), main);
            }
            Stage::Review => {
                let (lines, rows) = self.review_lines(width, snapshot, ctx);
                let scroll = self.review_scroll(lines.len(), &rows, main.height);
                frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)), main);
            }
            Stage::Edit => self.render_edit(frame, main, theme),
        }
    }

    /// R3 D-M2: the review's scroll over `count` lines in `height` rows: after a cursor move the
    /// cursor's line (`rows[cursor]`) is brought into view; always clamped to the last page.
    fn review_scroll(&self, count: usize, rows: &[usize], height: u16) -> u16 {
        let height = usize::from(height).max(1);
        let mut scroll = usize::from(self.scroll.get());
        if self.follow.take()
            && let Some(&line) = rows.get(self.cursor)
        {
            if line < scroll {
                scroll = line;
            } else if line >= scroll + height {
                scroll = line + 1 - height;
            }
        }
        let scroll = u16::try_from(scroll.min(count.saturating_sub(height))).unwrap_or(u16::MAX);
        self.scroll.set(scroll);
        scroll
    }

    /// The question, or the modal's own line, wrapped to `width`.
    fn foot(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let (text, style) = match (self.ask, &self.said) {
            (Some(Ask::Discard), _) => (DISCARD_QUESTION, theme.title),
            (Some(Ask::RewriteAgain), _) => (REWRITE_QUESTION, theme.title),
            (None, Some(Said::Info(text))) => (text.as_str(), theme.dim),
            (None, Some(Said::Error(text))) => (text.as_str(), theme.error),
            (None, None) => return Vec::new(),
        };
        wrapped(text, width)
            .into_iter()
            .map(|line| Line::styled(line, style))
            .collect()
    }

    /// Describe: the question, the field and the scope picker.
    fn describe_lines(
        &self,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        let scope = self.current();
        let question = match scope {
            Some(ScopeChoice::Project(_)) => "What must this project do?",
            Some(ScopeChoice::Workspace) | None => "What must be true across the workspace?",
        };
        let mut field = vec![Span::styled("\u{203a} ", theme.dim)];
        field.extend(
            self.describe
                .line(area.width.saturating_sub(2), true, theme)
                .spans,
        );
        let mut lines = vec![
            Line::styled(question, theme.title),
            Line::from(field),
            Line::default(),
        ];
        let mut picker = vec![Span::styled("for ", theme.dim)];
        match scope {
            Some(scope) => {
                let name = match scope {
                    ScopeChoice::Workspace => "workspace-wide".to_owned(),
                    ScopeChoice::Project(project) => self.names.slug(project),
                };
                let maintained = entry_of(snapshot, scope).is_some_and(|entry| entry.maintainer);
                let style = if maintained { theme.base } else { theme.dim };
                picker.push(Span::styled(format!("\u{2039} {name} \u{203a}"), style));
                if !maintained {
                    picker.push(Span::styled(" \u{b7} you do not maintain it", theme.dim));
                }
            }
            None => picker.push(Span::styled(NOTHING_TO_HOLD_IT, theme.dim)),
        }
        lines.push(Line::from(picker));
        lines
    }

    /// Rewriting: the wait line with its seconds (R3 D-M1: or the last rewrite's stop it waits
    /// for), and the description dim.
    fn rewriting_lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let wait = if self.held.is_some() {
            STOPPING.to_owned()
        } else {
            let seconds = self.turn.as_ref().map_or(0, RewriteTurn::elapsed);
            format!("the light model is rewriting your description\u{2026} {seconds} s")
        };
        let mut lines = vec![Line::styled(wait, theme.base), Line::default()];
        lines.extend(
            self.sent_description
                .lines()
                .flat_map(|line| wrapped(line, width))
                .map(|line| Line::styled(line, theme.dim)),
        );
        lines
    }

    /// The head's key as it will be: `<W|R>-<AREA>-?`, or `<parent>.?` under a same-owner parent
    /// (the number the store chooses is not guessed).
    fn head_key(&self, snapshot: &RequirementsSnapshot) -> String {
        if let Some(parent) = self.same_owner_parent(snapshot) {
            return format!("{}.?", parent.key);
        }
        let prefix = match self.current() {
            Some(ScopeChoice::Workspace) => 'W',
            _ => 'R',
        };
        let code = self
            .rows
            .first()
            .and_then(|row| row.area)
            .and_then(|area| tree::area(snapshot, area))
            .map_or("?", |area| area.code.as_str());
        format!("{prefix}-{code}-?")
    }

    /// The marker before a review row: the cursor's `▌` in the accent, else a blank.
    fn marker(&self, index: usize, ctx: &Ctx<'_>) -> Span<'static> {
        if index == self.cursor {
            Span::styled("\u{258c}", ctx.accent())
        } else {
            Span::raw(" ")
        }
    }

    /// Review (the skeleton's `req_extra_lines`): the head, the note, the body, the parent, the
    /// area, the priority and, workspace-wide, the proposed project requirements; with the line
    /// each review row is drawn on (R3 D-M2).
    fn review_lines(
        &self,
        width: usize,
        snapshot: &RequirementsSnapshot,
        ctx: &Ctx<'_>,
    ) -> (Vec<Line<'static>>, Vec<usize>) {
        if self.headless() {
            return self.draft_lines(width, ctx);
        }
        let theme = ctx.theme;
        let keys = ctx.keys();
        let stack = views::COMPOSE_REQUIREMENT_REVIEW;
        let label = |act: Act| keys.label(stack, act);
        let Some(head) = self.rows.first() else {
            return (Vec::new(), Vec::new());
        };
        let mut rows = vec![0];
        let mut lines = vec![Line::from(vec![
            self.marker(0, ctx),
            Span::styled(
                clip(
                    &format!(
                        "\u{25c7} new {} {}",
                        self.head_key(snapshot),
                        first_line(&head.body)
                    ),
                    width.saturating_sub(1),
                ),
                theme.title,
            ),
        ])];
        for note in self.note.iter().chain(&self.notes) {
            lines.extend(
                wrapped(note, width)
                    .into_iter()
                    .map(|line| Line::styled(line, theme.dim)),
            );
        }
        lines.push(Line::default());
        lines.extend(
            head.body
                .lines()
                .flat_map(|line| {
                    let rows = wrapped(line, width);
                    if rows.is_empty() {
                        vec![String::new()]
                    } else {
                        rows
                    }
                })
                .map(|line| Line::styled(line, theme.base)),
        );
        lines.push(Line::default());
        let changes = |act: Act, what: &str| {
            label(act).map_or_else(String::new, |key| format!(" \u{b7} {key} {what}"))
        };
        let refines = match self.refines.and_then(|id| snapshot.requirement(id)) {
            Some(parent) => format!(
                "Refines \u{2191} {} {}{}",
                parent.key,
                first_line(&parent.body),
                changes(Act::ComposeRefines, "changes")
            ),
            None => format!(
                "Refines nothing: a top-level requirement{}",
                changes(Act::ComposeRefines, "picks a parent")
            ),
        };
        lines.push(Line::styled(clip(&refines, width), theme.base));
        let code = head
            .area
            .and_then(|area| tree::area(snapshot, area))
            .map_or("none", |area| area.code.as_str());
        // R3 D-L5: under a same-owner parent `a` is inert: the area follows the parent.
        let area = match self.same_owner_parent(snapshot) {
            Some(parent) => format!("area {code} \u{b7} follows {}", parent.key),
            None => format!("area {code}{}", changes(Act::ComposeArea, "changes")),
        };
        lines.push(Line::styled(clip(&area, width), theme.base));
        let priority = keys.hint(
            stack,
            &[Hint::Pair(
                Act::RequirementsPriorityMust,
                Act::RequirementsPriorityLater,
                "",
            )],
        );
        let priority = if priority.is_empty() {
            format!("priority {}", self.priority)
        } else {
            format!("priority {} \u{b7} {priority}", self.priority)
        };
        lines.push(Line::styled(priority, theme.base));
        if self.current() == Some(ScopeChoice::Workspace) {
            lines.push(Line::default());
            let splits = &self.rows[1..];
            let kept = splits.iter().filter(|row| row.kept).count();
            // R3 D-L4: the keep key is named; the heading fits 80 columns.
            lines.push(Line::styled(
                clip(
                    &format!(
                        "Splits \u{b7} {kept} of {} kept \u{b7} each refines the new one{}",
                        splits.len(),
                        changes(Act::ComposeKeep, "keeps")
                    ),
                    width,
                ),
                theme.title,
            ));
            for (index, row) in self.rows.iter().enumerate().skip(1) {
                let slug = row
                    .project
                    .map(|project| self.names.slug(project))
                    .unwrap_or_default();
                let code = row
                    .area
                    .and_then(|area| tree::area(snapshot, area))
                    .map_or("-", |area| area.code.as_str());
                let what = match &row.keepable {
                    Err(why) => why.clone(),
                    Ok(()) if row.body.trim().is_empty() => match label(Act::ComposeEdit) {
                        Some(key) => format!("no text yet: {key} gives it one"),
                        None => "no text yet".to_owned(),
                    },
                    Ok(()) => first_line(&row.body),
                };
                let check = if row.kept { "[x]" } else { "[ ]" };
                rows.push(lines.len());
                let style = if row.keepable.is_ok() {
                    theme.base
                } else {
                    theme.dim
                };
                lines.push(Line::from(vec![
                    self.marker(index, ctx),
                    Span::styled(
                        clip(
                            &format!("{check} {slug} {code} {what}"),
                            width.saturating_sub(1),
                        ),
                        style,
                    ),
                ]));
            }
        }
        (lines, rows)
    }

    /// MOD-118 M4 D14: a draft's review: why the agent proposes it, what it refines, the parts
    /// with the cursor's text under them; with the line each part is drawn on.
    fn draft_lines(&self, width: usize, ctx: &Ctx<'_>) -> (Vec<Line<'static>>, Vec<usize>) {
        let Some(mode) = &self.draft else {
            return (Vec::new(), Vec::new());
        };
        let theme = ctx.theme;
        let keys = ctx.keys();
        let stack = views::COMPOSE_REQUIREMENT_REVIEW;
        let mut lines = vec![Line::styled("Why the agent proposes it", theme.title)];
        lines.extend(
            mode.draft
                .why
                .lines()
                .flat_map(|line| {
                    let rows = wrapped(line, width);
                    if rows.is_empty() {
                        vec![String::new()]
                    } else {
                        rows
                    }
                })
                .map(|line| Line::styled(line, theme.base)),
        );
        lines.push(Line::default());
        let refines = match &mode.target_key {
            Some(key) => format!("Refines \u{2191} {key} {}", mode.target_line),
            None => "Refines nothing: a top-level requirement".to_owned(),
        };
        lines.push(Line::styled(clip(&refines, width), theme.base));
        lines.push(Line::default());
        let kept = self.rows.iter().filter(|row| row.kept).count();
        let changes = |act: Act, what: &str| {
            keys.label(stack, act)
                .map_or_else(String::new, |key| format!(" \u{b7} {key} {what}"))
        };
        lines.push(Line::styled(
            clip(
                &format!(
                    "Parts \u{b7} {kept} of {} kept{}{}",
                    self.rows.len(),
                    changes(Act::ComposeKeep, "keeps or drops"),
                    changes(Act::ComposeEdit, "edits")
                ),
                width,
            ),
            theme.title,
        ));
        let mut rows = Vec::with_capacity(self.rows.len());
        for (index, row) in self.rows.iter().enumerate() {
            let (slug, code) = mode.places.get(index).cloned().unwrap_or_default();
            let check = if row.kept { "[x]" } else { "[ ]" };
            let later = if row.priority == Priority::Later {
                " \u{b7} later"
            } else {
                ""
            };
            rows.push(lines.len());
            lines.push(Line::from(vec![
                self.marker(index, ctx),
                Span::styled(
                    clip(
                        &format!("{check} {slug} {code} {}{later}", first_line(&row.body)),
                        width.saturating_sub(1),
                    ),
                    if row.kept { theme.base } else { theme.dim },
                ),
            ]));
        }
        if let Some(row) = self.rows.get(self.cursor) {
            lines.push(Line::default());
            lines.push(Line::styled(
                format!("Part {} of {}", self.cursor + 1, self.rows.len()),
                theme.title,
            ));
            lines.extend(
                row.body
                    .lines()
                    .flat_map(|line| {
                        let rows = wrapped(line, width);
                        if rows.is_empty() {
                            vec![String::new()]
                        } else {
                            rows
                        }
                    })
                    .map(|line| Line::styled(line, theme.base)),
            );
            if !row.rationale.trim().is_empty() {
                lines.push(Line::default());
                lines.push(Line::styled("Rationale", theme.title));
                lines.extend(
                    wrapped(&row.rationale, width)
                        .into_iter()
                        .map(|line| Line::styled(line, theme.dim)),
                );
            }
            lines.push(Line::default());
            let priority = keys.hint(
                stack,
                &[Hint::Pair(
                    Act::RequirementsPriorityMust,
                    Act::RequirementsPriorityLater,
                    "",
                )],
            );
            lines.push(Line::styled(
                if priority.is_empty() {
                    format!("priority {}", row.priority)
                } else {
                    format!("priority {} \u{b7} {priority}", row.priority)
                },
                theme.base,
            ));
        }
        (lines, rows)
    }

    /// Edit: which row, then the text area over the rest.
    fn render_edit(&self, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
        let Some(edit) = &self.edit else {
            return;
        };
        let what = match (
            &self.draft,
            self.rows.get(self.cursor).and_then(|row| row.project),
        ) {
            (Some(mode), _) => format!(
                "editing part {} of {}",
                self.cursor + 1,
                mode.draft.reference()
            ),
            (None, Some(project)) => {
                format!("editing the requirement for {}", self.names.slug(project))
            }
            (None, None) => "editing the new requirement".to_owned(),
        };
        let [head, _, text] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(Line::styled(what, theme.title)), head);
        frame.render_widget(
            Paragraph::new(edit.lines(text.width, text.height, true, theme)),
            text,
        );
    }
}

/// `modal_rest`'s answer as the modal's.
fn rest(stack: Stack<'_>, chord: KeyChord) -> ModalOutcome {
    match modal_rest(stack, chord) {
        Handled::Consumed => ModalOutcome::Stay,
        Handled::Pass => ModalOutcome::Pass,
    }
}

/// What the view's tests read of an open modal.
#[cfg(test)]
impl NewRequirementModal {
    /// The modal's own line, or the question.
    pub(crate) fn said(&self) -> Option<&str> {
        match (&self.ask, &self.said) {
            (Some(Ask::Discard), _) => Some(DISCARD_QUESTION),
            (Some(Ask::RewriteAgain), _) => Some(REWRITE_QUESTION),
            (None, Some(Said::Info(text) | Said::Error(text))) => Some(text),
            (None, None) => None,
        }
    }

    /// The head's body on the review.
    pub(crate) fn head_body(&self) -> Option<&str> {
        self.rows.first().map(|row| row.body.as_str())
    }
}

#[cfg(test)]
mod tests;
