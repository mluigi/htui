//! The Workspaces tab's requirements sub-tab (MOD-118 M1, `R-TUI-14`): the selected entry's
//! requirements as a tree with their coverage (D7, D8), the selected one's detail under it, and
//! the four gated writes the Requirements tab had: a new area (`a`), a new requirement (`N` or
//! `n`, MOD-118 M3's modal, [`new`]), an amend (`e`) and a withdraw (`W`).
//!
//! [`RequirementsView`] is the Requirements tab's state machine moved here, not a `Tab`: the
//! Workspaces tab holds one, hands it the entry its list has selected ([`RequirementsView::show`])
//! and routes keys, replies, the render of its detail pane and its key stack to it while the
//! requirements sub-tab is shown. The snapshot is the selected workspace's
//! ([`StoreRequest::Requirements`] with its `Scope::from_workspace`, D1), read when that
//! workspace changes and on every activation (no `reload` on this stack, D11).
//!
//! Everything the old tab promised still holds (MOD-39, MOD-59): one read per event, never one
//! per keystroke (the filter applies to the snapshot as it is typed); the gate is the worker's,
//! said here first from the snapshot's `maintainer` and `writable`; one write in flight, landed
//! only by its own `RequirementWritten`; a stale amend or withdraw keeps the form and its text.
//!
//! `Enter` ([`Act::RequirementsOpen`], D9) goes where a link row points: a `↳` row reveals its
//! item in the Backlog, a `⇢` or `↑` row the other requirement, which the shell records as a
//! history place; an `↑` parent of another workspace is landed on in that workspace's entry, the
//! list's cursor moved there and nothing opened (R1 F6). On an area or a requirement with children
//! it folds; elsewhere it declines and the stack's fold follows.
//!
//! `v` ([`Act::RequirementsToggleView`], MOD-118 M2) draws the same entry as a graph instead
//! ([`graph`], [`canvas`]): its requirements, the other owner's requirement a `↑` or `⇢` row names,
//! and every covering item once, refines edges solid and covered-by edges dotted. The cursor is
//! the tree's row in both views (D5), so `v` `v` lands back on the row it left; in the graph
//! `j`/`k`/`g`/`G` walk the nodes in the tree's order and `Enter` does what the node's row does in
//! the tree, but never folds (D7). A link card's detail and writes are its own requirement's,
//! not its row's anchor, and another owner's card refuses `n`, `e` and `W` (R1 F2). The view is
//! part of the place (`graph|<row>`, D9), so a jump from the graph comes back to it.
//!
//! MOD-118 M4 D13, D14: a pending requirement draft is a `✎` row ([`tree`]); `Enter` on it, like
//! the waiting list's, reveals it ([`RevealTarget::RequirementDraft`]), the tab calls
//! [`RequirementsView::review_draft`] and the worker's answer opens the review by operation: a
//! `new` or `split` on M3's modal ([`NewRequirementModal::open_draft`]), an `amend` on the amend
//! form and a `withdraw` on the withdraw form, each prefilled with the draft. `ctrl-s` (the
//! modal's `Enter`) accepts what the review holds, the item drafts' reject key rejects, `Esc`
//! closes it and leaves the draft pending.

mod canvas;
pub(crate) mod detail;
pub(crate) mod forms;
mod graph;
pub(crate) mod new;
mod render;
mod tree;

use core::cell::{Cell, RefCell};

use crossterm::event::{KeyEvent, MouseEvent};
use htui_core::model::{
    DraftId, DraftRef, DraftStatus, ProjectId, ProjectRef, RequirementArea, RequirementDraftOp,
    RequirementDraftText, RequirementId, RequirementState, Scope, StoredRequirementDraft,
    WorkspaceId, WorkspaceSummary,
};
use htui_core::store::{StoreError, draft_decided, invalid_area_code, requirement_withdrawn};
use htui_store::DATABASE_UNREACHABLE;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{Action, Ctx, Handled, RevealTarget};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, is_plain, views};
use crate::requirements::{
    BLANK_AREA_TITLE, BLANK_BODY, DECIDING_KEY_NEEDED, DETAIL_NAME, DRAFT_REVIEW_NAME, MINT_NAME,
    READ_NAME, REQUEST_NAMES, RequirementDetail, RequirementDraftReview, RequirementText,
    RequirementWrite, RequirementsSnapshot, is_draft_decision, is_draft_request, is_tab_write,
    not_the_maintainer,
};
use crate::store_worker::{REQUIREMENT_REWRITE, StoreReply, StoreRequest};
use crate::ui::kit::compose::RewriteTurn;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::filter::{self, Filter};
use crate::ui::kit::list;
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::scroll::{Scroll, Step, window};
use crate::ui::kit::text::{self as kit_text, Tone, wrapped};
use crate::ui::shell::PaneId;
use crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST;
use crate::ui::{FieldOutcome, TextField, Theme};

use canvas::{ANOTHER_WORKSPACE, GraphCanvas};
use forms::{
    AreaForm, DraftNote, FormFocus, FormOutcome, FormTarget, RequirementForm, WithdrawForm,
};
use graph::{GraphNode, Projection, Side};
use new::{Cursor, ModalOutcome, Names, NewRequirementModal, SentBatch};
pub(crate) use tree::Owner;
use tree::{Fold, Look, Row};

/// How many rows the notice may wrap to before it is cut.
const NOTICE_LINES: usize = 2;

/// D7: under this many inner rows the detail under the tree goes and the tree fills the pane.
const SPLIT_ROWS: u16 = 12;

/// The tree before the first reply.
const NOT_READ: &str = "no requirements read yet";

/// [`NOT_READ`]'s next step.
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// A refused read with no tree held.
const READ_AGAIN: &str = "it is read again when you come back to this tab";

/// An owner with no area.
const NO_AREAS: &str = "No requirement areas here yet.";

/// [`NO_AREAS`]'s next step with no key bound to add one.
const NO_AREAS_UNBOUND: &str = "an area added elsewhere shows up here";

/// A workspace with no scope row (none of its own requirements).
const NO_SCOPE_ROW: &str = "this workspace holds no requirements of its own";

/// [`NO_SCOPE_ROW`]'s next step.
const NO_SCOPE_ROW_NEXT: &str = "its projects' requirements are under their rows";

/// A tree with nothing under the filter.
const NOTHING_MATCHES: &str = "nothing matches the filter";

/// [`NOTHING_MATCHES`]'s next step with no key bound to clear the filter.
const CLEAR_THE_FILTER: &str = "clear the filter to see every row";

/// MOD-118 M2 D10: an owner with areas but no requirement or item to draw.
const NOTHING_TO_DRAW: &str = "No requirements to draw yet.";

/// [`NOTHING_TO_DRAW`]'s next step with no key bound to turn back to the tree.
const NOTHING_TO_DRAW_UNBOUND: &str = "the tree view shows its areas";

/// MOD-118 M2 D9: the row part's prefix in the graph (`graph|<row>`, or `graph` with no row).
const GRAPH: &str = "graph";

/// Between [`GRAPH`] and the row (the tab's own separator before the row part).
const VIEW_SEPARATOR: char = '|';

/// A write went out.
const SAVING: &str = "saving\u{2026}";

/// The request name a `ChatCancel` fails under: the modal's rewrite turn follows it.
const CHAT_CANCEL: &str = "chat_cancel";

/// R3 D-L6: `n` before the first read answered.
const STILL_LOADING: &str = "the requirements are still loading";

/// R3 D-L2: the modal closed because the shown workspace changed under it.
const DRAFT_CLOSED: &str = "the new requirement's draft was closed: the workspace changed";

/// `e` or `W` on an area header.
const SELECT_A_REQUIREMENT: &str = "select a requirement first";

/// The withdraw's typed-back key did not match.
const NOT_THE_REQUIREMENT_KEY: &str = "that is not the requirement's key";

/// The four write keys, dimmed when the owner refuses them; first, so a pane's cut takes the
/// rest (MOD-115 M3 D-14).
const HINT_WRITES: HintSpec = &[
    Hint::One(Act::RequirementsNewArea, "area"),
    Hint::One(Act::RequirementsNew, "new"),
    Hint::One(Act::RequirementsAmend, "amend"),
    Hint::One(Act::RequirementsWithdraw, "withdraw"),
];

/// MOD-118 M2 D8: first on the tree's hint row, before the writes (every frame cuts the row at or
/// before `go to`).
const HINT_TO_GRAPH: HintSpec = &[Hint::One(Act::RequirementsToggleView, "graph")];

/// MOD-118 M2 D8: first on the graph's hint row.
const HINT_TO_TREE: HintSpec = &[Hint::One(Act::RequirementsToggleView, "tree")];

/// The hint row's words after the write keys; R1 F12: the sub-tab cycle last, as the overview's.
const HINT_MOVE: HintSpec = &[
    Hint::One(Act::RequirementsOpen, "go to"),
    Hint::One(Act::RequirementsFilter, "filter"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::Pair(Act::PanePrevSubtab, Act::PaneNextSubtab, "sub-tab"),
];

/// The hint row while the filter is open.
const FILTER_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "apply"),
    Hint::One(Act::FieldCancel, "clear"),
];

/// The hint row on the area and requirement forms.
const FORM_HINT: HintSpec = &[
    Hint::One(Act::FormNextField, "field"),
    Hint::One(Act::FormSave, "save"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// Put before [`FORM_HINT`] on the priority field: the choice's own value keys.
pub(crate) const PRIORITY_HINT: HintSpec = &[Hint::Pair(
    Act::RequirementsPriorityMust,
    Act::RequirementsPriorityLater,
    "priority",
)];

/// MOD-118 M4 D14: the hint row on the amend form reviewing a draft: the save accepts.
const DRAFT_FORM_HINT: HintSpec = &[
    Hint::One(Act::FormNextField, "field"),
    Hint::One(Act::FormSave, "accept"),
    Hint::One(Act::DraftReject, "reject"),
    Hint::One(Act::FieldCancel, "close"),
];

/// MOD-118 M4 D14: the hint row on the withdraw form reviewing a draft.
const DRAFT_WITHDRAW_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "accept"),
    Hint::One(Act::DraftReject, "reject"),
    Hint::One(Act::FieldCancel, "close"),
];

/// The hint row on the withdraw form.
const WITHDRAW_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "next"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// R1 F2 (D5): `e`, `W` or `n` on another owner's card in the graph: whose it is (`label`, as
/// the card's title says it) and the key in force that goes there (`requirements.open`), the
/// clause gone with none bound.
fn another_owners(label: &str, open: Option<&str>) -> String {
    match open {
        Some(open) => format!("that requirement is {label}'s: {open} goes there"),
        None => format!("that requirement is {label}'s"),
    }
}

/// A key while a write is in flight: one at a time.
fn in_flight(busy: &str) -> String {
    format!("`{busy}` is still in flight")
}

/// MOD-59 D5: a write that applied although its re-read failed. This stack binds no reload
/// (D11); the sub-tab reads again when it is switched back to (R1 F8), so `cycle` is
/// `pane.next_subtab`'s key, the clause gone with none bound.
fn landed_unread(landed: &str, why: &str, cycle: Option<&str>) -> String {
    match cycle {
        Some(cycle) => format!(
            "{landed} \u{2014} the re-read failed, switch sub-tab ({cycle}) and back to re-read: \
             {why}"
        ),
        None => format!("{landed} \u{2014} the re-read failed: {why}"),
    }
}

/// A `RequirementsStale` over an open form: the text is kept and the token moved to the head.
fn requirement_changed_elsewhere(head: i32, save: Option<&str>) -> String {
    let kept =
        format!("changed elsewhere since you opened it \u{2014} now v{head}; your text is kept");
    match save {
        Some(save) => format!("{kept} and {save} saves over it"),
        None => kept,
    }
}

/// MOD-118 M4 D14: a review whose target has moved on since the version the draft was proposed
/// against; the accept would be refused, and `ctrl-s` shows the store's sentence.
fn draft_is_stale(key: &str, head: i32, base: i32) -> String {
    format!(
        "{key} is at version {head} now; this draft is against {base}: reject it, or ask for a new \
         one"
    )
}

/// MOD-118 M4 D14, as the Backlog's `decided_elsewhere`: an accept or a reject refused because the
/// draft was decided, or deleted, elsewhere; the sentence that closes its review.
fn decided_elsewhere(message: &str, draft: DraftRef) -> Option<String> {
    let decided = [DraftStatus::Accepted, DraftStatus::Rejected]
        .into_iter()
        .map(|status| draft_decided(draft, status))
        .find(|said| StoreError::Constraint(said.clone()).to_string() == message);
    let gone = StoreError::NotFound {
        entity: "requirement_draft",
        id: draft.id.to_string(),
    }
    .to_string()
        == message;
    match (decided, gone) {
        (Some(said), _) => Some(format!("{said}; its review is closed")),
        (None, true) => Some(format!("{draft} is gone; its review is closed")),
        (None, false) => None,
    }
}

/// D13: the sub-tab's sentence for a reveal of a requirement the open workspace does not hold
/// (the Requirements tab's, MOD-64 D235).
#[must_use]
pub fn not_in_these_requirements(key: &str) -> String {
    format!("{key} is not in this workspace's requirements")
}

/// What the keys are doing.
#[derive(Debug, Default)]
enum Mode {
    /// Moving through the tree.
    #[default]
    Browse,
    /// `/`: the filter as typed; every key updates `filter` and sends nothing.
    Filter {
        /// The filter.
        field: TextField,
    },
    /// `a`.
    NewArea(AreaForm),
    /// `e`.
    Requirement(RequirementForm),
    /// `W`.
    Withdraw(WithdrawForm),
}

/// The report on the notice rows, at the foot of the pane.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// Dim.
    Info(String),
    /// `theme.error`.
    Error(String),
}

/// MOD-118 M2 D9: what the sub-tab draws; kept across entries and workspaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum View {
    /// The tree (M1).
    #[default]
    Tree,
    /// The graph of the same rows.
    Graph,
}

/// What a reveal did (D13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Revealed {
    /// The held snapshot holds it: the cursor is on it, in this owner's tree.
    Landed(Owner),
    /// Not held: it is decided when the next read lands.
    Asked,
    /// A form is open: it keeps its text, and the notice says why nothing moved.
    Refused,
}

/// The requirements sub-tab's state (the Requirements tab's, moved).
#[derive(Debug, Default)]
pub(crate) struct RequirementsView {
    /// The scope of the workspace shown: what every read and write is issued against.
    scope: Option<Scope>,
    /// The workspace's slug (`@<slug>` is its scope row's) and its projects, for sentences.
    labels: Option<(String, Vec<ProjectRef>)>,
    /// MOD-118 M3: the workspace's name, the new-requirement modal's title and prompt.
    name: String,
    /// Whose tree is drawn.
    owner: Option<Owner>,
    /// The last read of `scope`, or `None` before its first reply.
    snapshot: Option<RequirementsSnapshot>,
    /// A refused read, until the next good one.
    unavailable: Option<String>,
    /// What is folded.
    fold: Fold,
    /// The cursor.
    selected: Option<Row>,
    /// The filter; empty is none.
    filter: String,
    /// The detail of the selected row's requirement.
    detail: Option<RequirementDetail>,
    /// A refused detail read.
    detail_error: Option<String>,
    /// The detail's first drawn row.
    scroll: Scroll,
    /// The detail's rows at the last draw.
    pane_rows: Cell<usize>,
    /// Browsing, filtering, or a form.
    mode: Mode,
    /// The write in flight, by `StoreRequest::name`.
    busy: Option<&'static str>,
    /// The last outcome.
    notice: Option<Notice>,
    /// A reveal waiting for the next read.
    pending_reveal: Option<(RequirementId, String)>,
    /// A restored row waiting for the next read.
    pending_row: Option<(Row, String)>,
    /// The owner a reveal decided on a read landed in, for the tab to select its entry.
    landed: Option<Owner>,
    /// MOD-118 M2 D9: the tree or the graph.
    view: View,
    /// MOD-118 M2 D4: the graph's canvas; borrowed mutably only by the render, which syncs it.
    graph: RefCell<GraphCanvas>,
    /// MOD-118 M3: the new-requirement modal while it is open; it holds every key.
    compose: Option<Box<NewRequirementModal>>,
    /// R3 D-M1: a closed modal's rewrite not over: cancelled on the first `Ctx` that can (a
    /// reply, a refresh) or, cancelled before its acceptance, on that acceptance. Fed the chat
    /// replies whether or not a modal is open; the next modal takes it over (`adopt`), so at most
    /// one of the two holds a turn.
    orphan: Option<RewriteTurn>,
    /// R3 D-L2: a closed modal's batch still in flight: its answer is said as a notice.
    minting: Option<SentBatch>,
    /// MOD-118 M4 D14: the requirement draft whose review was asked for: only its answer opens.
    review_asked: Option<DraftId>,
    /// MOD-118 M4 D14: a review answered before the first read landed, opened by it.
    review_waiting: Option<Box<RequirementDraftReview>>,
}

impl RequirementsView {
    /// Shows `summary`'s requirements, `owner`'s tree. Another workspace (or the same one with
    /// other projects) drops everything held and reads its snapshot; another owner keeps the
    /// snapshot and moves the cursor onto a row of its tree. Whether a read went out.
    pub(crate) fn show(&mut self, summary: &WorkspaceSummary, owner: Owner, ctx: &Ctx<'_>) -> bool {
        let scope = Scope::from_workspace(summary);
        self.labels = Some((summary.slug.clone(), summary.projects.clone()));
        summary.name.clone_into(&mut self.name);
        if self.scope.as_ref() != Some(&scope) {
            let pending = (self.pending_reveal.take(), self.pending_row.take());
            // R3 D-L2: the same workspace with other members keeps the modal (and the tree it
            // was opened over, until the read lands); another one closes it, saying so.
            let same = self
                .scope
                .as_ref()
                .is_some_and(|held| held.workspace_id == scope.workspace_id);
            let (compose, snapshot, notice) = match self.compose.take() {
                Some(mut compose) if same => {
                    compose.rename(self.names());
                    (Some(compose), self.snapshot.take(), None)
                }
                Some(compose) => {
                    let left = compose.close(ctx);
                    if left.turn.is_some() {
                        self.orphan = left.turn;
                    }
                    if left.batch.is_some() {
                        self.minting = left.batch;
                    }
                    (None, None, Some(Notice::Info(DRAFT_CLOSED.to_owned())))
                }
                None => (None, None, None),
            };
            // MOD-118 M2 D9: the view is the sub-tab's, kept as the labels are.
            *self = Self {
                labels: self.labels.take(),
                name: core::mem::take(&mut self.name),
                view: self.view,
                graph: core::mem::take(&mut self.graph),
                orphan: self.orphan.take(),
                minting: self.minting.take(),
                compose,
                snapshot,
                notice,
                ..Self::default()
            };
            (self.pending_reveal, self.pending_row) = pending;
            self.scope = Some(scope);
            self.set_owner(owner);
            self.read(ctx);
            return true;
        }
        if self.owner != Some(owner) {
            self.set_owner(owner);
            self.reselect(ctx);
        }
        false
    }

    /// Shows `owner`'s entry; in the graph another owner opens centred (D4).
    fn set_owner(&mut self, owner: Owner) {
        if self.owner != Some(owner) {
            self.owner = Some(owner);
            self.reset_graph();
        }
    }

    /// D4: in the graph, the next draw re-centres on the cursor.
    fn reset_graph(&mut self) {
        if self.view == View::Graph {
            self.graph.get_mut().reset();
        }
    }

    /// The workspace shown, once one is.
    pub(crate) fn workspace(&self) -> Option<WorkspaceId> {
        self.scope.as_ref().map(|scope| scope.workspace_id)
    }

    /// Reads the shown workspace's snapshot again (an activation, D11).
    pub(crate) fn read(&self, ctx: &Ctx<'_>) {
        if let Some(scope) = &self.scope {
            ctx.request(StoreRequest::Requirements(scope.clone()));
        }
    }

    /// Whether a form, the filter or the new-requirement modal holds every key.
    pub(crate) const fn captures(&self) -> bool {
        self.compose.is_some() || !matches!(self.mode, Mode::Browse)
    }

    /// Whether a form is open (new area, requirement, withdraw) or the new-requirement modal:
    /// either keeps its text, so a restore or a reveal moves nothing under it.
    pub(crate) const fn form_open(&self) -> bool {
        self.compose.is_some()
            || matches!(
                self.mode,
                Mode::NewArea(_) | Mode::Requirement(_) | Mode::Withdraw(_)
            )
    }

    /// MOD-118 M3: whether the new-requirement modal is open (the tab draws it over its body and
    /// hands it the mouse).
    pub(crate) const fn composing(&self) -> bool {
        self.compose.is_some()
    }

    /// The current mode's stack; the modal's while it is open.
    pub(crate) fn key_stack(&self) -> Stack<'static> {
        if let Some(compose) = &self.compose {
            return compose.key_stack();
        }
        match &self.mode {
            Mode::Browse => views::WORKSPACES_REQUIREMENTS,
            Mode::Filter { .. } => views::CAPTURE,
            Mode::NewArea(_) => views::AREA_FORM,
            Mode::Requirement(_) => views::REQUIREMENTS_FORM,
            Mode::Withdraw(_) => views::REQUIREMENTS_WITHDRAW,
        }
    }

    /// Whether a refused `request` is this view's to say (D-absorb): its reads and its writes.
    pub(crate) fn absorbs(request: &str) -> bool {
        REQUEST_NAMES[..2].contains(&request) || is_tab_write(request) || is_draft_request(request)
    }

    /// MOD-118 M4 D14: whether the `?` box lists `act`: the draft reject, while a draft is under
    /// review (a requirement's own form and the typed review decline it).
    pub(crate) fn offers(&self, act: Act) -> bool {
        act == Act::DraftReject && self.holds_draft().is_some()
    }

    /// The requirement draft the open modal or form reviews.
    fn holds_draft(&self) -> Option<DraftRef> {
        if let Some(compose) = &self.compose {
            return compose.draft_ref();
        }
        match &self.mode {
            Mode::Requirement(form) => form.draft().map(|note| note.draft),
            Mode::Withdraw(form) => form.draft().map(|note| note.draft),
            Mode::Browse | Mode::Filter { .. } | Mode::NewArea(_) => None,
        }
    }

    /// The owner a reveal decided on a read landed in, taken.
    pub(crate) const fn take_landed(&mut self) -> Option<Owner> {
        self.landed.take()
    }

    /// The owner's entry label for sentences: `@<workspace slug>` for the scope row (its
    /// project slug), a project's slug, or the id.
    fn label(&self, project: ProjectId) -> String {
        let Some((slug, projects)) = &self.labels else {
            return project.to_string();
        };
        if self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.workspace.as_ref())
            .is_some_and(|entry| entry.project_id == project)
        {
            return format!("@{slug}");
        }
        projects
            .iter()
            .find(|row| row.project_id == project)
            .map_or_else(|| project.to_string(), |row| row.slug.clone())
    }

    /// The visible rows under the current owner, folds and filter.
    fn rows(&self) -> Vec<Row> {
        match (&self.snapshot, self.owner) {
            (Some(snapshot), Some(owner)) => tree::rows(snapshot, owner, &self.fold, &self.filter),
            _ => Vec::new(),
        }
    }

    /// D5, R1 F2: the requirement `row`'s detail and writes are about: in the graph a link
    /// card's own (a `↑ from` row's parent, a `⇢` row's child), else the row's anchor (M1's, which
    /// the tree keeps).
    fn subject(&self, row: Row) -> Option<RequirementId> {
        match (self.view, row) {
            (View::Graph, Row::From { parent: id, .. } | Row::Split { child: id, .. }) => Some(id),
            _ => row.anchor(),
        }
    }

    /// The cursor's [`subject`](Self::subject).
    fn cursor_subject(&self) -> Option<RequirementId> {
        self.selected.and_then(|row| self.subject(row))
    }

    /// The detail goes when the cursor's subject is no longer `before`, and the new one's is
    /// asked for.
    fn follow_subject(&mut self, before: Option<RequirementId>, ctx: &Ctx<'_>) {
        let after = self.cursor_subject();
        if before == after {
            return;
        }
        self.detail = None;
        self.detail_error = None;
        self.scroll.reset();
        if let Some(id) = after {
            ctx.request(StoreRequest::RequirementDetail(id));
        }
    }

    /// Moves the cursor to `next`; landing on another requirement's row (or card) asks for its
    /// detail.
    fn go(&mut self, next: Option<Row>, ctx: &Ctx<'_>) {
        if next == self.selected {
            return;
        }
        let before = self.cursor_subject();
        self.selected = next;
        self.follow_subject(before, ctx);
    }

    /// Turns to `view`; a cursor on a link row, whose subject the turn changes, has its new
    /// detail read (R1 F2).
    fn set_view(&mut self, view: View, ctx: &Ctx<'_>) {
        let before = self.cursor_subject();
        self.view = view;
        self.follow_subject(before, ctx);
    }

    /// Moves the cursor `delta` rows, clamped to the ends.
    fn step(&mut self, delta: isize, ctx: &Ctx<'_>) {
        let rows = self.rows();
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let current = rows
            .iter()
            .position(|row| Some(*row) == self.selected)
            .unwrap_or(0);
        let next = current.saturating_add_signed(delta).min(last);
        self.go(rows.get(next).copied(), ctx);
    }

    /// Keeps the cursor on a visible row, else puts it on the first requirement (or row). In the
    /// graph (D5) a row of the unfolded tree whose node is drawn is kept; any other moves onto
    /// its node's first row, an area onto its first requirement's, else the first node's.
    fn reselect(&mut self, ctx: &Ctx<'_>) {
        if self.view == View::Graph
            && let (Some(snapshot), Some(owner)) = (&self.snapshot, self.owner)
        {
            let projection = self.projection();
            if let Some(row) = self.selected
                && GraphNode::of(row).is_some_and(|node| projection.place(node).is_some())
                && tree::rows(snapshot, owner, &Fold::default(), &self.filter).contains(&row)
            {
                return;
            }
            let next = projection
                .node_for(self.selected, snapshot)
                .and_then(|node| projection.place(node))
                .map(|placed| placed.row);
            if next.is_some() {
                self.go(next, ctx);
                return;
            }
        }
        let rows = self.rows();
        if rows.iter().any(|row| Some(*row) == self.selected) {
            return;
        }
        let first = rows
            .iter()
            .find(|row| matches!(row, Row::Requirement(_)))
            .or_else(|| rows.first());
        self.go(first.copied(), ctx);
    }

    /// D1: the shown entry's graph under the filter; empty before a read.
    fn projection(&self) -> Projection {
        match (&self.snapshot, self.owner) {
            (Some(snapshot), Some(owner)) => graph::project(snapshot, owner, &self.filter),
            _ => Projection::default(),
        }
    }

    /// D5: `v`. Into the graph an area cursor (or none) lands on its first requirement's node
    /// and the canvas opens centred; out of it the cursor's row is made visible in the tree.
    fn toggle_view(&mut self, ctx: &Ctx<'_>) {
        match self.view {
            View::Tree => {
                self.set_view(View::Graph, ctx);
                self.graph.get_mut().reset();
                self.reselect(ctx);
            }
            View::Graph => {
                self.set_view(View::Tree, ctx);
                if let Some(row) = self.selected {
                    self.put_cursor(row);
                }
            }
        }
    }

    /// D6: one walk step over the graph's nodes in the tree's order, onto the node's first row;
    /// a step that stays on the cursor's node keeps its row.
    fn step_node(&mut self, step: Step, ctx: &Ctx<'_>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let projection = self.projection();
        let from = projection.node_for(self.selected, snapshot);
        let Some(placed) = projection.step(from, step) else {
            return;
        };
        if self.selected.and_then(GraphNode::of) != Some(placed.node) {
            self.go(Some(placed.row), ctx);
        }
    }

    /// Folds or unfolds the selected area or requirement with children; `Pass` on anything else.
    fn fold(&mut self) -> Handled {
        let Some(snapshot) = &self.snapshot else {
            return Handled::Pass;
        };
        match self.selected {
            Some(Row::Area(id)) => self.fold.toggle_area(id),
            Some(Row::Requirement(id))
                if snapshot.refinements(id).any(|row| {
                    snapshot
                        .requirement(id)
                        .is_some_and(|parent| parent.project_id == row.project_id)
                }) =>
            {
                self.fold.toggle_requirement(id);
            }
            _ => return Handled::Pass,
        }
        Handled::Consumed
    }

    /// D9: `Enter` on a link row goes where it points (a reveal, which the shell records as a
    /// history place); on an area or a requirement with children it folds; else it declines.
    fn open(&mut self, ctx: &Ctx<'_>) -> Handled {
        let Some(snapshot) = &self.snapshot else {
            return Handled::Pass;
        };
        let reveal = |id: RequirementId| {
            snapshot
                .requirement(id)
                .map(|row| RevealTarget::Requirement {
                    id,
                    key: row.key.clone(),
                })
        };
        let target = match self.selected {
            Some(Row::Covering {
                requirement, item, ..
            }) => snapshot
                .coverage
                .get(&requirement)
                .and_then(|rows| rows.iter().find(|row| row.item.id == item))
                .map(|row| RevealTarget::Item {
                    id: item,
                    key: row.item.key.clone(),
                }),
            Some(Row::Split { child, .. }) => reveal(child),
            // R1 F6: an outside parent too; the tab lands on it in its owner's workspace.
            Some(Row::From { parent, .. }) => reveal(parent),
            // MOD-118 M4 D13: the one path the waiting list's `Enter` takes too: the reveal opens
            // the draft's review on this sub-tab.
            Some(Row::Draft(id)) => {
                snapshot
                    .drafts
                    .iter()
                    .find(|draft| draft.id == id)
                    .map(|draft| RevealTarget::RequirementDraft {
                        draft: draft.reference(),
                        key: draft.reference().to_string(),
                    })
            }
            Some(Row::Area(_) | Row::Requirement(_)) | None => return self.fold(),
        };
        match target {
            Some(target) => {
                ctx.emit(Action::Reveal(target));
                Handled::Consumed
            }
            None => Handled::Pass,
        }
    }

    /// R1 F2 (D5): why a write on `row` is refused, when it is the graph's card of another
    /// owner's requirement (a `↑ from` or `⇢` row's) or of another workspace's; `None` on the
    /// owner's own cards, item cards, and every tree row.
    fn another_owners_card(&self, row: Row, ctx: &Ctx<'_>) -> Option<String> {
        let (Row::From { .. } | Row::Split { .. }) = row else {
            return None;
        };
        let (snapshot, owner) = (self.snapshot.as_ref()?, self.owner?);
        let id = self.subject(row).filter(|_| self.view == View::Graph)?;
        let label = match graph::side(snapshot, owner, GraphNode::Requirement(id)) {
            Side::Own => return None,
            Side::Other(held) => tree::entry(snapshot, held).map_or_else(
                || ANOTHER_WORKSPACE.to_owned(),
                |entry| self.label(entry.project_id),
            ),
            Side::Outside => ANOTHER_WORKSPACE.to_owned(),
        };
        let open = ctx
            .keys()
            .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsOpen);
        Some(another_owners(&label, open.as_deref()))
    }

    /// Whether the owner takes a write: the snapshot is writable and this user maintains it.
    fn writes_allowed(&self) -> bool {
        match (&self.snapshot, self.owner) {
            (Some(snapshot), Some(owner)) => {
                snapshot.writable
                    && tree::entry(snapshot, owner).is_some_and(|entry| entry.maintainer)
            }
            _ => false,
        }
    }

    /// `a`, `e` or `W`, checked in order: a write in flight; offline; not the maintainer; in the
    /// graph, another owner's (or workspace's) card for `e` and `W` (M2 R1 F2); a withdrawn
    /// requirement for an amend or a withdraw. None of these sends anything. `a` needs no row;
    /// `e` and `W` act on the row's [`subject`](Self::subject).
    fn write_key(&mut self, act: Act, ctx: &Ctx<'_>) {
        let (Some(snapshot), Some(owner)) = (&self.snapshot, self.owner) else {
            return;
        };
        let Some(entry) = tree::entry(snapshot, owner) else {
            self.notice = Some(Notice::Info(NO_SCOPE_ROW.to_owned()));
            return;
        };
        let project = entry.project_id;
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        if !snapshot.writable {
            ctx.emit(Action::Error(DATABASE_UNREACHABLE.to_owned()));
            return;
        }
        if !entry.maintainer {
            ctx.emit(Action::Error(not_the_maintainer(&self.label(project))));
            return;
        }
        let row = self.selected;
        if act != Act::RequirementsNewArea
            && let Some(refusal) = row.and_then(|row| self.another_owners_card(row, ctx))
        {
            self.notice = Some(Notice::Info(refusal));
            return;
        }
        let mode = match (act, row) {
            (Act::RequirementsNewArea, _) => Mode::NewArea(AreaForm::new(project)),
            (Act::RequirementsAmend | Act::RequirementsWithdraw, Some(row)) => {
                let Some(requirement) = self.subject(row).and_then(|id| snapshot.requirement(id))
                else {
                    self.notice = Some(Notice::Info(SELECT_A_REQUIREMENT.to_owned()));
                    return;
                };
                if requirement.state == RequirementState::Withdrawn {
                    ctx.emit(Action::Error(requirement_withdrawn(&requirement.key)));
                    return;
                }
                if act == Act::RequirementsAmend {
                    Mode::Requirement(RequirementForm::amend(
                        requirement.id,
                        requirement.key.clone(),
                        requirement.version,
                        &requirement.body,
                        &requirement.rationale,
                        requirement.priority,
                    ))
                } else {
                    Mode::Withdraw(WithdrawForm::new(
                        requirement.id,
                        requirement.key.clone(),
                        requirement.version,
                    ))
                }
            }
            (Act::RequirementsAmend | Act::RequirementsWithdraw, None) => {
                self.notice = Some(Notice::Info(SELECT_A_REQUIREMENT.to_owned()));
                return;
            }
            _ => return,
        };
        self.notice = None;
        self.mode = mode;
    }

    /// MOD-118 M3 D10: `N` (or `n`) opens the new-requirement modal, in the tree and the graph
    /// alike, refused first while a write is in flight and, in the graph, on another owner's (or
    /// workspace's) card. Offline and not-the-maintainer are describe's refusals, not the key's:
    /// the scope picker may move to a project the person maintains. The presets are the cursor's:
    /// its entry, its [`subject`](Self::subject) and its area.
    fn open_compose(&mut self, ctx: &Ctx<'_>) {
        let (Some(snapshot), Some(owner)) = (&self.snapshot, self.owner) else {
            // R3 D-L6: not silent before the first read.
            self.notice = Some(match &self.unavailable {
                Some(why) => Notice::Error(why.clone()),
                None => Notice::Info(STILL_LOADING.to_owned()),
            });
            return;
        };
        if let Some(busy) = self.busy.or(self.minting.as_ref().map(|_| MINT_NAME)) {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        if let Some(refusal) = self
            .selected
            .and_then(|row| self.another_owners_card(row, ctx))
        {
            self.notice = Some(Notice::Info(refusal));
            return;
        }
        let requirement = self.cursor_subject();
        let area = match self.selected {
            Some(Row::Area(id)) => Some(id),
            _ => requirement
                .and_then(|id| snapshot.requirement(id))
                .map(|row| row.area_id),
        };
        let mut compose = Box::new(NewRequirementModal::open(
            snapshot,
            owner,
            Cursor { requirement, area },
            self.names(),
            ctx,
        ));
        // R3 D-M1: a closed modal's rewrite still waiting on its cancel is this one's to wait on.
        if let Some(turn) = self.orphan.take() {
            compose.adopt(turn);
        }
        self.compose = Some(compose);
        self.notice = None;
    }

    /// The shown workspace's words, for the modal.
    fn names(&self) -> Names {
        let (slug, projects) = self.labels.clone().unwrap_or_default();
        Names {
            name: self.name.clone(),
            slug,
            projects,
        }
    }

    /// R3 D-M1: the modal closes; a rewrite it leaves not over becomes the orphan, cancelled now
    /// when it runs.
    fn close_compose(&mut self, ctx: &mut Ctx<'_>) {
        let Some(compose) = self.compose.take() else {
            return;
        };
        let left = compose.close(ctx);
        if left.turn.is_some() {
            self.orphan = left.turn;
        }
        if left.batch.is_some() {
            self.minting = left.batch;
        }
        self.tend_orphan(ctx);
    }

    /// R3 D-M1: a running orphan is cancelled; one over (or whose `ChatCancel` went) is dropped.
    fn tend_orphan(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(turn) = self.orphan.as_mut().filter(|turn| turn.is_running()) {
            turn.cancel(ctx);
        }
        self.orphan = self
            .orphan
            .take()
            .filter(|turn| turn.is_running() || turn.awaits_cancel());
    }

    /// R3 D-M1: whether the chat replies are this view's: a modal is open, or a closed one's
    /// rewrite still waits on its cancel.
    pub(crate) const fn follows_turn(&self) -> bool {
        self.compose.is_some() || self.orphan.is_some()
    }

    /// MOD-118 M3 D18: the batch landed. The modal closes; the notice names the head and its
    /// split; the view lands on the head through [`reveal`](Self::reveal), whose owner the tab's
    /// list selects (`landed`). A re-read that failed lands on nothing and says so.
    fn created(
        &mut self,
        id: RequirementId,
        key: &str,
        split: &[String],
        reread: Result<&RequirementsSnapshot, &str>,
        ctx: &mut Ctx<'_>,
    ) {
        self.close_compose(ctx);
        let landed = if split.is_empty() {
            format!("created {key}")
        } else {
            format!("created {key} \u{b7} split into {}", split.join(", "))
        };
        match reread {
            Ok(snapshot) => {
                if self.is_ours(snapshot) {
                    self.snapshot = Some(snapshot.clone());
                    self.recovered();
                }
                self.notice = Some(Notice::Info(landed));
                if let Revealed::Landed(owner) = self.reveal(id, key, ctx) {
                    self.landed = Some(owner);
                }
            }
            Err(why) => {
                if self.snapshot.is_none() {
                    self.unavailable = Some(why.to_owned());
                }
                let cycle = ctx
                    .keys()
                    .label(views::WORKSPACES_REQUIREMENTS, Act::PaneNextSubtab);
                self.notice = Some(Notice::Error(landed_unread(&landed, why, cycle.as_deref())));
            }
        }
    }

    /// MOD-118 M3: a refresh tick, the modal's rewrite timeout.
    pub(crate) fn on_refresh(&mut self, ctx: &mut Ctx<'_>) {
        if let (Some(compose), Some(snapshot)) = (&mut self.compose, &self.snapshot) {
            compose.on_refresh(snapshot, ctx);
        }
        self.tend_orphan(ctx);
    }

    /// MOD-118 M3 D15: a mouse event while the modal is open: its border drag.
    pub(crate) fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        match &mut self.compose {
            Some(compose) => compose.on_mouse(mouse, ctx),
            None => Handled::Pass,
        }
    }

    /// MOD-118 M3 D15: mouse capture went off while the modal may hold a drag.
    pub(crate) fn on_mouse_lost(&mut self) {
        if let Some(compose) = &mut self.compose {
            compose.on_mouse_lost();
        }
    }

    /// MOD-118 M3: the open modal over the tab's whole body `area`.
    pub(crate) fn render_compose(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        if let (Some(compose), Some(snapshot)) = (&self.compose, &self.snapshot) {
            compose.render(frame, area, snapshot, ctx);
        }
    }

    /// A key: the new-requirement modal's while it is open; else each mode resolves through its
    /// stack. A form or the filter captures every key but the chords its stack passes.
    pub(crate) fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if let (Some(compose), Some(snapshot)) = (&mut self.compose, &self.snapshot) {
            return match compose.on_key(key, snapshot, ctx) {
                ModalOutcome::Stay | ModalOutcome::Created(..) => Handled::Consumed,
                ModalOutcome::Pass => Handled::Pass,
                ModalOutcome::Close => {
                    self.close_compose(ctx);
                    Handled::Consumed
                }
            };
        }
        match self.mode {
            Mode::Browse => self.on_browse_key(key, ctx),
            Mode::Filter { .. } => self.on_filter_pressed(key, ctx.pressed(&key), ctx),
            Mode::NewArea(_) | Mode::Requirement(_) | Mode::Withdraw(_) => {
                self.on_form_key(key, ctx)
            }
        }
    }

    /// Browse: the first act of [`views::WORKSPACES_REQUIREMENTS`] this view takes. The tree's
    /// motion, `Enter` and fold are the tree's while the detail pane is focused (D11: with the
    /// list focused they are the list's); the detail's scroll, the filter, `Esc` over a filter,
    /// `v` and the writes act whatever pane is focused. Everything else is the tab's. In the
    /// graph the motion walks the nodes (M2 D6), and `Enter` goes where a link node's row goes and
    /// is taken with nothing done on the owner's own requirement, as the fold is (D7).
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        let focus = ctx.focus();
        let graph = self.view == View::Graph;
        for act in ctx.keys().actions(views::WORKSPACES_REQUIREMENTS, chord) {
            if focus == PaneId::Detail
                && let Some(step) = Step::of(act)
            {
                if graph {
                    self.step_node(step, ctx);
                } else {
                    self.step(step.delta(), ctx);
                }
                return Handled::Consumed;
            }
            match act {
                Act::RequirementsToggleView => self.toggle_view(ctx),
                Act::RequirementsOpen if graph => {
                    if focus != PaneId::Detail {
                        continue;
                    }
                    if matches!(
                        self.selected,
                        Some(Row::From { .. } | Row::Split { .. } | Row::Covering { .. })
                    ) {
                        let _ = self.open(ctx);
                    }
                }
                Act::RequirementsOpen => {
                    if focus != PaneId::Detail || self.open(ctx) == Handled::Pass {
                        continue;
                    }
                }
                // The tree's fold: on a row with nothing to fold it is taken all the same, so
                // the workspace group does not fold from the tree. The graph folds nothing.
                Act::ListFold => {
                    if focus != PaneId::Detail {
                        continue;
                    }
                    if !graph {
                        let _ = self.fold();
                    }
                }
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                Act::RequirementsFilter => {
                    self.notice = None;
                    self.mode = Mode::Filter {
                        field: TextField::with_text(&self.filter),
                    };
                }
                Act::Back if !self.filter.is_empty() => {
                    self.filter.clear();
                    self.reselect(ctx);
                }
                Act::RequirementsNew => self.open_compose(ctx),
                Act::RequirementsNewArea | Act::RequirementsAmend | Act::RequirementsWithdraw => {
                    self.write_key(act, ctx);
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// The filter: every key updates `filter` and sends nothing; `Enter` applies and
    /// re-selects, `Esc` clears and re-selects. `pressed` is the chord the user pressed.
    fn on_filter_pressed(&mut self, key: KeyEvent, pressed: KeyChord, ctx: &Ctx<'_>) -> Handled {
        let stack = self.key_stack();
        let Mode::Filter { field } = &mut self.mode else {
            return Handled::Pass;
        };
        match field.on_key(key) {
            FieldOutcome::Consumed => {
                field
                    .text()
                    .unwrap_or_default()
                    .clone_into(&mut self.filter);
            }
            FieldOutcome::Submit => {
                self.mode = Mode::Browse;
                self.reselect(ctx);
            }
            FieldOutcome::Cancel => {
                self.filter.clear();
                self.mode = Mode::Browse;
                self.reselect(ctx);
            }
            FieldOutcome::Pass => return modal_rest(stack, pressed),
        }
        Handled::Consumed
    }

    /// A key on an open form (the Requirements tab's, MOD-67 M4 D6).
    fn on_form_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let stack = self.key_stack();
        let chord = ctx.pressed(&key);
        if self.busy.is_some() {
            return match ctx.keys().actions(stack, chord).first() {
                Some(Act::FormSave) => {
                    self.save(ctx);
                    Handled::Consumed
                }
                // The reject says it is in flight, as the modal does; a requirement's own form
                // has no reject and passes the key on.
                Some(Act::DraftReject) if self.holds_draft().is_some() => {
                    self.reject_draft(ctx);
                    Handled::Consumed
                }
                _ => modal_rest(stack, chord),
            };
        }
        let outcome = match &mut self.mode {
            Mode::Requirement(form) => form.on_pressed(key, chord, ctx.keys()),
            Mode::NewArea(form) if is_plain(&key) => form.on_key(key),
            Mode::Withdraw(form) if is_plain(&key) => form.on_key(key),
            Mode::NewArea(_) | Mode::Withdraw(_) => FormOutcome::Pass,
            Mode::Browse | Mode::Filter { .. } => return Handled::Pass,
        };
        match outcome {
            FormOutcome::Stay => {}
            FormOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
            }
            FormOutcome::Submit => self.save(ctx),
            FormOutcome::Pass => match ctx.keys().actions(stack, chord).first() {
                Some(Act::FormSave) => self.save(ctx),
                Some(Act::FormNextField) => self.focus_step(true),
                Some(Act::FormPrevField) => self.focus_step(false),
                // MOD-118 M4 D14: the item drafts' reject; a requirement's own form declines it.
                Some(Act::DraftReject) if self.holds_draft().is_some() => self.reject_draft(ctx),
                _ => return modal_rest(stack, chord),
            },
        }
        Handled::Consumed
    }

    /// `form.next_field` or `form.prev_field`.
    fn focus_step(&mut self, forward: bool) {
        match &mut self.mode {
            Mode::NewArea(form) => form.toggle(),
            Mode::Requirement(form) => form.cycle(forward),
            Mode::Browse | Mode::Filter { .. } | Mode::Withdraw(_) => {}
        }
    }

    /// `Ctrl+S`, or `Enter` where it submits: validate, then send; a withdraw's first stage moves
    /// on to the typed key instead.
    fn save(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Some(scope) = self.scope.clone() else {
            return;
        };
        match &mut self.mode {
            Mode::NewArea(form) => {
                let (code, title) = (form.code(), form.title());
                if !RequirementArea::code_is_valid(&code) {
                    self.notice = Some(Notice::Error(invalid_area_code(&code)));
                    return;
                }
                if title.is_empty() {
                    self.notice = Some(Notice::Error(BLANK_AREA_TITLE.to_owned()));
                    return;
                }
                let project = form.project;
                self.send(
                    StoreRequest::CreateRequirementArea {
                        scope,
                        project,
                        code,
                        title,
                    },
                    ctx,
                );
            }
            Mode::Requirement(form) => {
                let body = form.body.text().to_owned();
                if body.trim().is_empty() {
                    self.notice = Some(Notice::Error(BLANK_BODY.to_owned()));
                    return;
                }
                let rationale = RequirementText::new(form.rationale.text());
                let priority = form.priority;
                let request = match &form.target {
                    // MOD-118 M4 D14: the draft's accept, with what the form holds; the proposing
                    // item decides, so no deciding key is asked.
                    FormTarget::AmendDraft { note, .. } => StoreRequest::AcceptRequirementDraft {
                        scope,
                        draft: note.draft.id,
                        texts: vec![RequirementDraftText {
                            position: 0,
                            body,
                            rationale: rationale.as_str().to_owned(),
                            priority,
                        }],
                    },
                    FormTarget::Amend {
                        id,
                        expected_version,
                        ..
                    } => {
                        if let Some(row) = self
                            .snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.requirement(*id))
                            .filter(|row| row.state == RequirementState::Withdrawn)
                        {
                            self.notice = Some(Notice::Error(requirement_withdrawn(&row.key)));
                            return;
                        }
                        let deciding = form.deciding();
                        if deciding.is_empty() {
                            form.focus = FormFocus::Deciding;
                            self.notice = Some(Notice::Error(DECIDING_KEY_NEEDED.to_owned()));
                            return;
                        }
                        StoreRequest::AmendRequirement {
                            scope,
                            id: *id,
                            expected_version: *expected_version,
                            body: RequirementText::new(body),
                            rationale,
                            priority,
                            deciding,
                        }
                    }
                };
                self.send(request, ctx);
            }
            Mode::Withdraw(WithdrawForm::Deciding {
                id,
                key,
                expected_version,
                field,
            }) => {
                let deciding = field.text().unwrap_or_default().trim().to_owned();
                if deciding.is_empty() {
                    self.notice = Some(Notice::Error(DECIDING_KEY_NEEDED.to_owned()));
                    return;
                }
                self.notice = None;
                self.mode = Mode::Withdraw(WithdrawForm::Typed {
                    id: *id,
                    key: core::mem::take(key),
                    expected_version: *expected_version,
                    deciding,
                    field: TextField::new(),
                    draft: None,
                });
            }
            Mode::Withdraw(WithdrawForm::Typed {
                id,
                key,
                expected_version,
                deciding,
                field,
                draft,
            }) => {
                if field.text() != Some(key.as_str()) {
                    field.clear();
                    self.notice = Some(Notice::Error(NOT_THE_REQUIREMENT_KEY.to_owned()));
                    return;
                }
                let request = match draft {
                    // MOD-118 M4 D14: a withdraw takes no text.
                    Some(note) => StoreRequest::AcceptRequirementDraft {
                        scope,
                        draft: note.draft.id,
                        texts: Vec::new(),
                    },
                    None => StoreRequest::WithdrawRequirement {
                        scope,
                        id: *id,
                        expected_version: *expected_version,
                        deciding: deciding.clone(),
                    },
                };
                self.send(request, ctx);
            }
            Mode::Browse | Mode::Filter { .. } => {}
        }
    }

    /// Sends one write and marks it in flight.
    fn send(&mut self, request: StoreRequest, ctx: &Ctx<'_>) {
        self.busy = Some(request.name());
        self.notice = Some(Notice::Info(SAVING.to_owned()));
        ctx.request(request);
    }

    /// MOD-118 M4 D14: the reject act on a form reviewing a draft.
    fn reject_draft(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let (Some(scope), Some(draft)) = (self.scope.clone(), self.holds_draft()) else {
            return;
        };
        self.send(
            StoreRequest::RejectRequirementDraft {
                scope,
                draft: draft.id,
            },
            ctx,
        );
    }

    /// MOD-118 M4 D14: asks for the review of `draft`, which the Workspaces tab's reveal calls
    /// once it has shown this sub-tab; only that draft's answer opens a review.
    pub(crate) fn review_draft(&mut self, draft: DraftRef, ctx: &Ctx<'_>) {
        let scope = self.scope.clone().unwrap_or_else(|| ctx.scope.clone());
        self.review_asked = Some(draft.id);
        self.review_waiting = None;
        self.notice = None;
        ctx.request(StoreRequest::RequirementDraftReview {
            scope,
            draft: draft.id,
        });
    }

    /// The entry the held read puts `draft` under: the scope row's when it is the draft's project,
    /// else the project's when the read holds it.
    fn owner_of_draft(&self, draft: &StoredRequirementDraft) -> Option<Owner> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot
            .workspace
            .as_ref()
            .is_some_and(|entry| entry.project_id == draft.project_id)
        {
            return Some(Owner::Workspace);
        }
        snapshot
            .project(draft.project_id)
            .map(|entry| Owner::Project(entry.project_id))
    }

    /// MOD-118 M4 D14: opens the waiting review by its operation, once the read is held: a `new`
    /// or `split` on the modal, an `amend` or `withdraw` on its form, prefilled; the draft's row is
    /// selected behind it. A review that finds a form or the modal open says so and opens nothing.
    fn open_review(&mut self, ctx: &Ctx<'_>) {
        if self.snapshot.is_none() {
            return;
        }
        let Some(review) = self.review_waiting.take() else {
            return;
        };
        if self.form_open() {
            self.notice = Some(Notice::Error(CLOSE_THE_FIELD_FIRST.to_owned()));
            return;
        }
        let draft = &review.draft;
        let owner = self.owner_of_draft(draft);
        if let Some(owner) = owner {
            self.set_owner(owner);
            self.landed = Some(owner);
            if self.rows().contains(&Row::Draft(draft.id)) {
                self.put_cursor(Row::Draft(draft.id));
            }
        }
        let names = self.names();
        match draft.op {
            RequirementDraftOp::New | RequirementDraftOp::Split => {
                let Some(snapshot) = self.snapshot.as_ref() else {
                    return;
                };
                let mut compose = Box::new(NewRequirementModal::open_draft(
                    snapshot, &review, names, ctx,
                ));
                if let Some(turn) = self.orphan.take() {
                    compose.adopt(turn);
                }
                self.compose = Some(compose);
                self.notice = None;
            }
            RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => {
                let Some(head) = &review.target else {
                    self.notice = Some(Notice::Error(format!(
                        "{} has no requirement to review",
                        draft.reference()
                    )));
                    return;
                };
                let note = DraftNote {
                    draft: draft.reference(),
                    proposer: review.proposer.clone(),
                };
                let base = draft.base_version.unwrap_or(head.version);
                self.mode = if draft.op == RequirementDraftOp::Amend {
                    Mode::Requirement(RequirementForm::amend_draft(
                        note,
                        head.id,
                        head.key.clone(),
                        base,
                        draft.body.as_deref().unwrap_or(&head.body),
                        draft.rationale.as_deref().unwrap_or(&head.rationale),
                        draft.priority.unwrap_or(head.priority),
                    ))
                } else {
                    Mode::Withdraw(WithdrawForm::review_draft(
                        note,
                        head.id,
                        head.key.clone(),
                        base,
                    ))
                };
                self.notice = review
                    .stale
                    .then(|| Notice::Error(draft_is_stale(&head.key, head.version, base)));
            }
        }
    }

    /// MOD-118 M4 D15: a decision landed. The review of that draft, if open, closes; the snapshot
    /// is the re-read's; the status line says what was minted or revised (or that it was
    /// rejected), and the waiting list is read again so its row goes. The cursor lands on the first
    /// requirement the accept wrote.
    fn decided(
        &mut self,
        draft: DraftRef,
        accepted: Option<&[String]>,
        reread: Option<&RequirementsSnapshot>,
        ctx: &mut Ctx<'_>,
    ) {
        let reviewing = self.holds_draft().is_some_and(|held| held.id == draft.id);
        if reviewing {
            if self.compose.is_some() {
                self.close_compose(ctx);
            } else {
                self.mode = Mode::Browse;
            }
            self.busy = None;
        }
        let said = match accepted {
            Some(keys) => format!("{draft} accepted: {}", keys.join(", ")),
            None => format!("{draft} rejected"),
        };
        ctx.emit(Action::Error(said.clone()));
        match reread {
            Some(snapshot) => {
                if self.is_ours(snapshot) {
                    self.snapshot = Some(snapshot.clone());
                    self.recovered();
                }
                self.notice = Some(Notice::Info(said));
                let first = accepted.and_then(<[String]>::first).and_then(|key| {
                    self.snapshot.as_ref().and_then(|snapshot| {
                        snapshot
                            .workspace
                            .iter()
                            .chain(&snapshot.projects)
                            .flat_map(|entry| entry.requirements.iter())
                            .find(|row| row.key == *key)
                            .map(|row| row.id)
                    })
                });
                match first {
                    // Not over another form or modal the person has opened since: its text stays.
                    Some(id) if !self.form_open() => {
                        if let Revealed::Landed(owner) = self.reveal(id, "", ctx) {
                            self.landed = Some(owner);
                        }
                    }
                    _ => self.reselect(ctx),
                }
            }
            None => {
                let cycle = ctx
                    .keys()
                    .label(views::WORKSPACES_REQUIREMENTS, Act::PaneNextSubtab);
                self.notice = Some(Notice::Error(landed_unread(
                    &said,
                    "the store did not answer the re-read",
                    cycle.as_deref(),
                )));
            }
        }
        Self::reread_waiting(ctx);
    }

    /// MOD-118 M4 D15: after a draft is decided, one `Waiting` read for the scope, whose reply the
    /// top bar and the waiting list take whatever its address, so the row goes at once.
    fn reread_waiting(ctx: &Ctx<'_>) {
        if !ctx.scope.is_empty() {
            ctx.request(StoreRequest::Waiting {
                scope: ctx.scope.clone(),
            });
        }
    }

    /// MOD-118 M4 D14: a decision of the form's draft was refused: said on the form, which keeps
    /// its text; a draft decided or gone elsewhere closes the form instead.
    fn decision_refused(&mut self, request: &'static str, message: &str, ctx: &Ctx<'_>) {
        if self.busy != Some(request) {
            return;
        }
        self.busy = None;
        match self
            .holds_draft()
            .and_then(|draft| decided_elsewhere(message, draft))
        {
            Some(said) => {
                self.mode = Mode::Browse;
                self.notice = Some(Notice::Info(said));
                Self::reread_waiting(ctx);
            }
            None => self.notice = Some(Notice::Error(message.to_owned())),
        }
    }

    /// MOD-59 D4: the write in flight landed (the old tab's `land`).
    fn land(&mut self, outcome: &RequirementWrite, unread: Option<&str>, ctx: &Ctx<'_>) -> bool {
        if self.busy != Some(outcome.request_name()) {
            return false;
        }
        let (landed, row) = match outcome {
            RequirementWrite::Area { id, code } => (format!("added area {code}"), Row::Area(*id)),
            RequirementWrite::Minted { id, key, .. } => {
                (format!("minted {key}"), Row::Requirement(*id))
            }
            RequirementWrite::Amended { id, key, version } => (
                format!("amended {key} to v{version}"),
                Row::Requirement(*id),
            ),
            RequirementWrite::Withdrawn { id, key } => {
                (format!("withdrew {key}"), Row::Requirement(*id))
            }
        };
        self.busy = None;
        self.mode = Mode::Browse;
        self.notice = Some(match unread {
            None => Notice::Info(landed),
            Some(why) => Notice::Error(landed_unread(
                &landed,
                why,
                ctx.keys()
                    .label(views::WORKSPACES_REQUIREMENTS, Act::PaneNextSubtab)
                    .as_deref(),
            )),
        });
        let held = self.snapshot.as_ref().is_some_and(|snapshot| match row {
            Row::Area(id) => tree::area(snapshot, id).is_some(),
            Row::Requirement(id) => snapshot.requirement(id).is_some(),
            _ => false,
        });
        if !held {
            return true;
        }
        match unread {
            None => self.select_row(row, ctx),
            Some(why) => {
                self.put_cursor(row);
                if matches!(row, Row::Requirement(_)) {
                    self.detail = None;
                    self.detail_error = Some(why.to_owned());
                }
            }
        }
        true
    }

    /// A read's tail: a pending reveal or restored row is decided, and the cursor re-selected.
    fn after_read(&mut self, ctx: &Ctx<'_>) {
        if let Some((id, key)) = self.pending_reveal.take() {
            let owner = self
                .snapshot
                .as_ref()
                .and_then(|snapshot| tree::owner_of(snapshot, id));
            match owner {
                Some(owner) => {
                    self.set_owner(owner);
                    self.landed = Some(owner);
                    self.select_row(Row::Requirement(id), ctx);
                }
                None => self.notice = Some(Notice::Error(not_in_these_requirements(&key))),
            }
        } else if let Some((row, key)) = self.pending_row.take() {
            let _ = self.restore_row_now(row, key, ctx);
        }
        self.reselect(ctx);
        // MOD-118 M4 D14: a review that arrived before this read opens now.
        self.open_review(ctx);
    }

    /// Makes `row` visible, puts the cursor on it and re-reads its requirement's detail.
    fn select_row(&mut self, row: Row, ctx: &Ctx<'_>) {
        self.put_cursor(row);
        if let Some(id) = self.subject(row) {
            ctx.request(StoreRequest::RequirementDetail(id));
        }
    }

    /// Makes `row` visible and puts the cursor on it, reading nothing.
    fn put_cursor(&mut self, row: Row) {
        self.unhide(row);
        if self.cursor_subject() != self.subject(row) {
            self.detail = None;
            self.scroll.reset();
        }
        self.selected = Some(row);
        self.detail_error = None;
    }

    /// Makes `row` visible: unfolds its area and its requirement's ancestors, and drops a filter
    /// that would hide it.
    fn unhide(&mut self, row: Row) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let (area, mut at) = match row {
            Row::Area(id) => (Some(id), None),
            other => {
                let anchor = other.anchor().and_then(|id| snapshot.requirement(id));
                (anchor.map(|row| row.area_id), anchor)
            }
        };
        if let Some(area) = area {
            self.fold.open_area(area);
        }
        // The anchor's own fold hides its link rows; its ancestors' hide it.
        if !matches!(row, Row::Requirement(_) | Row::Area(_))
            && let Some(anchor) = at
        {
            self.fold.open_requirement(anchor.id);
        }
        while let Some(parent) = at
            .and_then(|row| row.refines_id)
            .and_then(|id| snapshot.requirement(id))
            .filter(|parent| at.is_some_and(|row| row.project_id == parent.project_id))
        {
            self.fold.open_requirement(parent.id);
            at = Some(parent);
        }
        if !self.rows().contains(&row) {
            self.filter.clear();
        }
    }

    /// A good read after a refused one: the refusal goes, and its notice if nothing replaced it.
    fn recovered(&mut self) {
        if let Some(error) = self.unavailable.take()
            && self.notice == Some(Notice::Error(error))
        {
            self.notice = None;
        }
    }

    /// A `RequirementsStale` over the write in flight (the old tab's `stale`).
    fn stale(&mut self, keys: &Keys) {
        if self.busy.take().is_none() {
            return;
        }
        let id = match &self.mode {
            Mode::Requirement(RequirementForm {
                target: FormTarget::Amend { id, .. },
                ..
            }) => *id,
            Mode::Withdraw(form) => form.id(),
            _ => return,
        };
        let Some((head, state, key)) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.requirement(id))
            .map(|row| (row.version, row.state, row.key.clone()))
        else {
            return;
        };
        if state == RequirementState::Withdrawn {
            if matches!(self.mode, Mode::Withdraw(_)) {
                self.mode = Mode::Browse;
            }
            self.notice = Some(Notice::Error(requirement_withdrawn(&key)));
            return;
        }
        let stack = match &mut self.mode {
            Mode::Requirement(RequirementForm {
                target:
                    FormTarget::Amend {
                        expected_version, ..
                    },
                ..
            }) => {
                *expected_version = head;
                views::REQUIREMENTS_FORM
            }
            Mode::Withdraw(form) => {
                form.set_expected_version(head);
                views::REQUIREMENTS_WITHDRAW
            }
            _ => views::REQUIREMENTS_FORM,
        };
        let save = keys.label(stack, Act::FormSave);
        self.notice = Some(Notice::Error(requirement_changed_elsewhere(
            head,
            save.as_deref(),
        )));
    }

    /// Whether `snapshot` answers the workspace shown.
    fn is_ours(&self, snapshot: &RequirementsSnapshot) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| snapshot.is_for(scope))
    }

    /// A reply (the old tab's `on_reply`): a read for another workspace is ignored. While the
    /// new-requirement modal is open its rewrite turn's frames and its batch's answer are its
    /// (MOD-118 M3 D18).
    pub(crate) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        if self.compose_reply(reply, ctx) {
            return;
        }
        match reply {
            StoreReply::Requirements(snapshot) => {
                if !self.is_ours(snapshot) {
                    return;
                }
                self.snapshot = Some((**snapshot).clone());
                self.recovered();
                self.after_read(ctx);
            }
            StoreReply::RequirementWritten { snapshot, outcome } => match snapshot {
                Ok(snapshot) => {
                    if !self.is_ours(snapshot) {
                        return;
                    }
                    self.snapshot = Some((**snapshot).clone());
                    self.recovered();
                    if !self.land(outcome, None, ctx) {
                        self.after_read(ctx);
                    }
                }
                Err(why) if self.busy == Some(outcome.request_name()) => {
                    if self.snapshot.is_none() {
                        self.unavailable = Some(why.clone());
                    }
                    self.land(outcome, Some(why), ctx);
                }
                Err(_) => {}
            },
            StoreReply::RequirementsStale(snapshot) => {
                if !self.is_ours(snapshot) {
                    return;
                }
                self.snapshot = Some((**snapshot).clone());
                self.recovered();
                self.stale(ctx.keys());
                let before = self.selected;
                self.reselect(ctx);
                if self.selected == before
                    && let Some(id) = self.cursor_subject()
                {
                    ctx.request(StoreRequest::RequirementDetail(id));
                }
            }
            StoreReply::RequirementDetail(detail) => {
                if self.cursor_subject() == Some(detail.requirement.id) {
                    self.detail = Some((**detail).clone());
                    self.detail_error = None;
                }
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.pending_reveal = None;
                self.pending_row = None;
                if self.snapshot.is_some() {
                    self.notice = Some(Notice::Error(message.clone()));
                }
                self.unavailable = Some(message.clone());
            }
            StoreReply::Failed { request, message } if *request == DETAIL_NAME => {
                self.detail_error = Some(message.clone());
            }
            // MOD-118 M4 D14, D15: the draft reviews' answers.
            StoreReply::RequirementDraftReview(review) => {
                if self.review_asked != Some(review.draft.id) {
                    return;
                }
                self.review_asked = None;
                self.review_waiting = Some(review.clone());
                self.open_review(ctx);
            }
            StoreReply::RequirementDraftDecided {
                draft,
                accepted,
                snapshot,
            } => self.decided(*draft, accepted.as_deref(), snapshot.as_deref(), ctx),
            StoreReply::Failed { request, message } if *request == DRAFT_REVIEW_NAME => {
                self.review_asked = None;
                self.notice = Some(Notice::Error(message.clone()));
            }
            StoreReply::Failed { request, message } if is_draft_decision(request) => {
                self.decision_refused(request, message, ctx);
            }
            StoreReply::Failed { request, message }
                if is_tab_write(request) && self.busy == Some(*request) =>
            {
                self.busy = None;
                self.notice = Some(Notice::Error(message.clone()));
            }
            _ => {}
        }
    }

    /// The open modal's replies: the rewrite turn's frames (and its or its cancel's refusal), and
    /// while its batch is in flight the batch's answer: `Created` closes it and lands (D18), a
    /// refusal or the hedge is said on its review. `true` when the reply was the modal's alone.
    fn compose_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) -> bool {
        let (Some(compose), Some(snapshot)) = (&mut self.compose, &self.snapshot) else {
            return self.leftover_reply(reply, ctx);
        };
        match reply {
            StoreReply::ChatAccepted { .. } | StoreReply::Chat(_) => {
                compose.on_reply(reply, snapshot, ctx);
                true
            }
            StoreReply::Failed { request, .. }
                if *request == REQUIREMENT_REWRITE || *request == CHAT_CANCEL =>
            {
                compose.on_reply(reply, snapshot, ctx);
                true
            }
            StoreReply::Failed { request, .. } if *request == MINT_NAME && compose.busy() => {
                compose.on_reply(reply, snapshot, ctx);
                true
            }
            // MOD-118 M4 D14: a draft's decision refused is said on its review, which keeps its
            // texts; a draft decided or gone elsewhere closes it.
            StoreReply::Failed { request, message }
                if is_draft_decision(request) && compose.busy() =>
            {
                let elsewhere = compose
                    .draft_ref()
                    .and_then(|draft| decided_elsewhere(message, draft));
                match elsewhere {
                    Some(said) => {
                        self.close_compose(ctx);
                        self.notice = Some(Notice::Info(said));
                        Self::reread_waiting(ctx);
                    }
                    None => {
                        compose.on_reply(reply, snapshot, ctx);
                    }
                }
                true
            }
            StoreReply::RequirementWritten {
                snapshot: reread,
                outcome: RequirementWrite::Minted { split, .. },
            } if compose.busy() => {
                let ModalOutcome::Created(id, key) = compose.on_reply(reply, snapshot, ctx) else {
                    return true;
                };
                let reread = match reread {
                    Ok(snapshot) => Ok(&**snapshot),
                    Err(why) => Err(why.as_str()),
                };
                let split = split.clone();
                self.created(id, &key, &split, reread, ctx);
                true
            }
            _ => false,
        }
    }

    /// R3 D-M1, D-L2: with no modal open, what a closed one left: its rewrite's frames (and its or
    /// its cancel's refusal) go to the orphan, which sends its `ChatCancel` on the acceptance; its
    /// batch's answer is said as a notice. `true` when the reply was the orphan's alone.
    fn leftover_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) -> bool {
        let chat = match reply {
            StoreReply::ChatAccepted { .. } | StoreReply::Chat(_) => true,
            StoreReply::Failed { request, .. } => {
                *request == REQUIREMENT_REWRITE || *request == CHAT_CANCEL
            }
            _ => false,
        };
        if chat && let Some(turn) = &mut self.orphan {
            let _ = turn.on_reply(reply, ctx);
            self.tend_orphan(ctx);
            return true;
        }
        let Some(batch) = &self.minting else {
            return false;
        };
        match reply {
            StoreReply::RequirementWritten {
                outcome: RequirementWrite::Minted { key, split, .. },
                ..
            } => {
                self.notice = Some(Notice::Info(if split.is_empty() {
                    format!("created {key}")
                } else {
                    format!("created {key} \u{b7} split into {}", split.join(", "))
                }));
                self.minting = None;
                // The read it carries is the generic path's (another workspace's is ignored).
                false
            }
            StoreReply::Failed { request, message } if *request == MINT_NAME => {
                self.notice = Some(Notice::Error(if batch.refused(message) {
                    message.clone()
                } else {
                    new::mint_hedged_elsewhere(message, batch.len())
                }));
                self.minting = None;
                true
            }
            _ => false,
        }
    }

    /// A bracketed paste into the modal, the filter or the open form's focused field.
    pub(crate) fn on_paste(&mut self, text: &str) -> Handled {
        if let Some(compose) = &mut self.compose {
            compose.on_paste(text);
            return Handled::Consumed;
        }
        match &mut self.mode {
            Mode::Browse => return Handled::Pass,
            Mode::Filter { field } => {
                field.on_paste(text);
                field
                    .text()
                    .unwrap_or_default()
                    .clone_into(&mut self.filter);
            }
            _ if self.busy.is_some() => {}
            Mode::NewArea(form) => form.on_paste(text),
            Mode::Requirement(form) => form.on_paste(text),
            Mode::Withdraw(form) => form.on_paste(text),
        }
        Handled::Consumed
    }

    /// D10: the cursor's row part, `None` with no row selected; MOD-118 M2 D9: in the graph
    /// `graph|<row>`, or `graph` alone with no row.
    pub(crate) fn row_cursor(&self) -> Option<String> {
        let row = self.selected.map(|row| row.cursor(self.snapshot.as_ref()));
        match (self.view, row) {
            (View::Tree, row) => row,
            (View::Graph, Some(row)) => Some(format!("{GRAPH}{VIEW_SEPARATOR}{row}")),
            (View::Graph, None) => Some(GRAPH.to_owned()),
        }
    }

    /// D10: back to a [`row_cursor`](Self::row_cursor)'s view and row. An open form keeps its
    /// text, so nothing moves under it (`false`); nor under a row the held read no longer holds
    /// (`false`, the view kept too: M2 R1 L6). Before the read lands the row waits for it, the
    /// view already set. A bare `graph` turns to the graph, ends the filter's typing and keeps the
    /// cursor.
    pub(crate) fn restore_row(&mut self, cursor: &str, ctx: &Ctx<'_>) -> bool {
        if self.form_open() {
            return false;
        }
        let (view, cursor) = match cursor.strip_prefix(GRAPH) {
            Some("") => (View::Graph, None),
            Some(rest) => match rest.strip_prefix(VIEW_SEPARATOR) {
                Some(row) => (View::Graph, Some(row)),
                None => return false,
            },
            None => (View::Tree, Some(cursor)),
        };
        let parsed = match cursor {
            Some(cursor) => match Row::parse(cursor) {
                Some(parsed) => Some(parsed),
                None => return false,
            },
            None => None,
        };
        let Some((row, key)) = parsed else {
            // R1 L6: the filter's typing ends here as it does on a row's restore.
            self.end_filter_typing();
            self.set_view(view, ctx);
            self.reset_graph();
            if self.snapshot.is_some() {
                self.reselect(ctx);
            }
            return true;
        };
        if self.snapshot.is_none() {
            self.view = view;
            self.reset_graph();
            self.pending_row = Some((row, key));
            return true;
        }
        // R1 L6: a row the read no longer holds moves neither the view nor the cursor.
        if !self.restorable(row) {
            return false;
        }
        if self.selected == Some(row) && self.rows().contains(&row) {
            // The cursor stays: only the view turns, and with it a link row's detail.
            self.set_view(view, ctx);
        } else {
            // The row's detail is read once it is selected.
            self.view = view;
        }
        self.reset_graph();
        self.restore_row_now(row, key, ctx)
    }

    /// `Filter` typing ends; the filter typed stays applied.
    fn end_filter_typing(&mut self) {
        if matches!(self.mode, Mode::Filter { .. }) {
            self.mode = Mode::Browse;
        }
    }

    /// Whether [`restore_row_now`](Self::restore_row_now) lands `row` on the held read: a
    /// requirement always (through the reveal path, which reads for a miss), any other row when
    /// the owner's unfolded, unfiltered tree holds it.
    fn restorable(&self, row: Row) -> bool {
        if matches!(row, Row::Requirement(_)) {
            return true;
        }
        match (&self.snapshot, self.owner) {
            (Some(snapshot), Some(owner)) => {
                tree::rows(snapshot, owner, &Fold::default(), "").contains(&row)
            }
            _ => false,
        }
    }

    /// [`restore_row`](Self::restore_row) over a held read: a requirement through the reveal
    /// path, any other row the owner's tree holds made visible.
    fn restore_row_now(&mut self, row: Row, key: String, ctx: &Ctx<'_>) -> bool {
        self.end_filter_typing();
        if self.selected == Some(row) && self.rows().contains(&row) {
            return true;
        }
        if let Row::Requirement(id) = row {
            return self.reveal(id, &key, ctx) != Revealed::Refused;
        }
        let held = self.restorable(row);
        if held {
            self.select_row(row, ctx);
        }
        held
    }

    /// D13: a reveal of requirement `id`. Held: its owner's tree, its ancestors unfolded, the
    /// cursor on it, its detail read. Not held: remembered and read for (the tab has shown the
    /// open workspace first), decided on arrival.
    pub(crate) fn reveal(&mut self, id: RequirementId, key: &str, ctx: &Ctx<'_>) -> Revealed {
        // R3 D-L1: said on the modal's own line, not on the pane it covers.
        if let Some(compose) = &mut self.compose {
            compose.refuse(CLOSE_THE_FIELD_FIRST);
            return Revealed::Refused;
        }
        match self.mode {
            Mode::Browse => {}
            Mode::Filter { .. } => self.mode = Mode::Browse,
            Mode::NewArea(_) | Mode::Requirement(_) | Mode::Withdraw(_) => {
                self.notice = Some(Notice::Error(CLOSE_THE_FIELD_FIRST.to_owned()));
                return Revealed::Refused;
            }
        }
        let owner = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| tree::owner_of(snapshot, id));
        if let Some(owner) = owner {
            self.pending_reveal = None;
            self.set_owner(owner);
            self.select_row(Row::Requirement(id), ctx);
            return Revealed::Landed(owner);
        }
        self.pending_reveal = Some((id, key.to_owned()));
        // R1 F9: with no snapshot and no refusal, `show`'s read of this workspace is still out.
        if self.snapshot.is_some() || self.unavailable.is_some() {
            self.read(ctx);
        }
        Revealed::Asked
    }

    /// R1 F1: the entry of the held read that holds `id` (never an `outside` parent).
    pub(crate) fn held_owner(&self, id: RequirementId) -> Option<Owner> {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| tree::owner_of(snapshot, id))
    }

    /// R1 F6: the workspace owning `id` when the held read has it as an `outside` parent.
    pub(crate) fn outside_workspace(&self, id: RequirementId) -> Option<WorkspaceId> {
        self.snapshot
            .as_ref()
            .filter(|snapshot| snapshot.owner_of(id).is_none())
            .and_then(|snapshot| snapshot.outside_owners.get(&id))
            .map(|(workspace, _)| *workspace)
    }

    /// Whether a form is open, with the notice saying why a reveal did not move.
    pub(crate) fn refuse_over_form(&mut self) -> bool {
        // R3 D-L1: the modal says it on its own line, which closes with it.
        if let Some(compose) = &mut self.compose {
            compose.refuse(CLOSE_THE_FIELD_FIRST);
            return true;
        }
        if self.form_open() {
            self.notice = Some(Notice::Error(CLOSE_THE_FIELD_FIRST.to_owned()));
            return true;
        }
        false
    }
}

/// MOD-118 M4 D13: the lower pane on a draft row: what the agent proposes and why, as the review
/// will hold it.
fn draft_lines(
    snapshot: &RequirementsSnapshot,
    draft: &StoredRequirementDraft,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let text = |text: &str| -> Vec<Line<'static>> {
        text.lines()
            .flat_map(|line| {
                let rows = wrapped(line, width);
                if rows.is_empty() {
                    vec![String::new()]
                } else {
                    rows
                }
            })
            .map(|line| Line::styled(line, theme.base))
            .collect()
    };
    let mut lines = vec![Line::styled(
        format!(
            "{} \u{b7} {}",
            draft.reference(),
            tree::draft_words(draft, snapshot)
        ),
        theme.title,
    )];
    if let Some(who) = snapshot.proposers.get(&draft.id) {
        lines.push(Line::styled(format!("proposed by {who}"), theme.dim));
    }
    lines.push(Line::default());
    lines.extend(text(&draft.why));
    let mut field = |name: &str, value: Option<&str>| {
        if let Some(value) = value {
            lines.push(Line::default());
            lines.push(Line::styled(name.to_owned(), theme.title));
            lines.extend(text(value));
        }
    };
    field("Body", draft.body.as_deref());
    field("Rationale", draft.rationale.as_deref());
    field(
        "Priority",
        draft.priority.map(htui_core::model::Priority::as_str),
    );
    for part in &draft.parts {
        lines.push(Line::default());
        lines.push(Line::styled(
            format!("Part {} \u{b7} {}", part.position + 1, part.area_code),
            theme.title,
        ));
        lines.extend(text(&part.body));
    }
    lines
}

#[cfg(test)]
pub(crate) mod tests;
