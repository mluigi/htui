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

    // --- render ------------------------------------------------------------------------------

    /// The keys of the current mode through its stack: Browse's other view first (MOD-118 M2 D8),
    /// then the writes, dimmed where a write would be refused, then `go to`, `filter` and the
    /// motion; a form's or the filter's
    /// own. `None` when no key of it is bound.
    pub(crate) fn keys_line(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        let stack = self.key_stack();
        let line = match &self.mode {
            // MOD-118 M3: under the modal the panes are drawn as browsing, the modal's keys on
            // its own border.
            Mode::Browse => {
                let stack = views::WORKSPACES_REQUIREMENTS;
                let writes = if self.writes_allowed() {
                    theme.base
                } else {
                    theme.dim
                };
                let toggle = match self.view {
                    View::Tree => HINT_TO_GRAPH,
                    View::Graph => HINT_TO_TREE,
                };
                let mut spans = Vec::new();
                for (spec, style) in [
                    (toggle, theme.base),
                    (HINT_WRITES, writes),
                    (HINT_MOVE, theme.base),
                ] {
                    let text = keys.hint(stack, spec);
                    if text.is_empty() {
                        continue;
                    }
                    if !spans.is_empty() {
                        spans.push(Span::styled(" \u{b7} ", theme.base));
                    }
                    spans.push(Span::styled(text, style));
                }
                Line::from(spans)
            }
            Mode::Filter { .. } => Line::styled(keys.hint(stack, FILTER_HINT), theme.dim),
            Mode::NewArea(_) => Line::styled(keys.hint(stack, FORM_HINT), theme.dim),
            Mode::Requirement(form) => {
                let mut text = keys.hint(
                    stack,
                    if form.draft().is_some() {
                        DRAFT_FORM_HINT
                    } else {
                        FORM_HINT
                    },
                );
                if form.focus == FormFocus::Priority {
                    let priority = keys.hint(stack, PRIORITY_HINT);
                    if !priority.is_empty() {
                        text = if text.is_empty() {
                            priority
                        } else {
                            format!("{priority} \u{b7} {text}")
                        };
                    }
                }
                Line::styled(text, theme.dim)
            }
            Mode::Withdraw(form) => Line::styled(
                keys.hint(
                    stack,
                    if form.draft().is_some() {
                        DRAFT_WITHDRAW_HINT
                    } else {
                        WITHDRAW_HINT
                    },
                ),
                theme.dim,
            ),
        };
        (line.width() > 0).then_some(line)
    }

    /// The slug a `⇢` row names for `project`.
    fn slug_of(&self, project: ProjectId) -> String {
        self.label(project)
    }

    /// The pane's content in `area` (the pane's inner rect; the tab draws the pane): the legend,
    /// the tree (or MOD-118 M2's graph, D10), and under it the selected requirement's detail or
    /// the open form (D7); the notice at the foot.
    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let width = usize::from(area.width).max(1);
        let (notice_text, tone) = match &self.notice {
            Some(Notice::Info(text)) => (text.as_str(), Tone::Info),
            Some(Notice::Error(text)) => (text.as_str(), Tone::Error),
            None => ("", Tone::Info),
        };
        let mut notice = if notice_text.is_empty() {
            Vec::new()
        } else {
            wrapped(notice_text, width.saturating_sub(1).max(1))
        };
        notice.truncate(NOTICE_LINES);
        let notice_rows = u16::try_from(notice.len()).unwrap_or(0).min(area.height);
        let [content, notice_area] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(notice_rows)]).areas(area);
        frame.render_widget(
            Paragraph::new(
                notice
                    .into_iter()
                    .map(|line| kit_text::notice(&format!(" {line}"), tone, theme))
                    .collect::<Vec<_>>(),
            ),
            notice_area,
        );
        let (Some(snapshot), Some(owner)) = (&self.snapshot, self.owner) else {
            match &self.unavailable {
                Some(error) => {
                    empty::render_failed(frame, content, error, NextStep(READ_AGAIN), theme)
                }
                None => empty::render(frame, content, NOT_READ, NextStep(NOT_READ_NEXT), theme),
            }
            return;
        };
        // The legend, and D4's sentence offline.
        let mut legend = vec![Line::styled(tree::LEGEND, theme.dim)];
        if !snapshot.writable {
            legend.extend(
                wrapped(tree::OFFLINE_COVERAGE, width)
                    .into_iter()
                    .map(|line| Line::styled(line, theme.dim)),
            );
        }
        let legend_rows = u16::try_from(legend.len()).unwrap_or(1).min(content.height);
        let [legend_area, body] =
            Layout::vertical([Constraint::Length(legend_rows), Constraint::Min(0)]).areas(content);
        frame.render_widget(Paragraph::new(legend), legend_area);
        let form = self.form_open();
        if form && area.height < SPLIT_ROWS {
            self.render_lower(frame, body, ctx);
            return;
        }
        let (tree_area, lower) = if area.height < SPLIT_ROWS {
            (body, Rect::default())
        } else {
            let [top, bottom] =
                Layout::vertical([Constraint::Fill(3), Constraint::Fill(2)]).areas(body);
            (top, bottom)
        };
        match self.view {
            View::Tree => self.render_tree(frame, tree_area, snapshot, owner, ctx),
            View::Graph => self.render_graph(frame, tree_area, snapshot, owner, ctx),
        }
        if !lower.is_empty() {
            self.render_lower(frame, lower, ctx);
        } else {
            self.pane_rows.set(0);
        }
    }

    /// The filter band at the top of `area` while one is typed or applied; the rest of `area`.
    /// `None` (with the empty state drawn) when the owner has no entry.
    fn render_band(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) -> Option<Rect> {
        let theme = ctx.theme;
        if tree::entry(snapshot, owner).is_none() {
            empty::render(
                frame,
                area,
                NO_SCOPE_ROW,
                NextStep(NO_SCOPE_ROW_NEXT),
                theme,
            );
            return None;
        }
        let shown = tree::count(snapshot, owner, &self.filter);
        let total = tree::count(snapshot, owner, "");
        let band = match &self.mode {
            Mode::Filter { field } => Some(Filter::Typing {
                field,
                shown,
                total,
            }),
            _ if !self.filter.is_empty() => Some(Filter::Applied {
                query: &self.filter,
                shown,
                total,
            }),
            _ => None,
        };
        let band_rows = u16::from(band.is_some()).min(area.height);
        if let Some(band) = &band {
            filter::render(frame, area, band, ctx.accent(), theme);
        }
        Some(Rect {
            y: area.y + band_rows,
            height: area.height - band_rows,
            ..area
        })
    }

    /// No row at all: no area (the key that adds one), or none under the filter (its clearing
    /// key).
    fn render_no_rows(&self, frame: &mut Frame<'_>, body: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        if self.filter.is_empty() {
            let next = ctx
                .keys()
                .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsNewArea)
                .map_or_else(
                    || NO_AREAS_UNBOUND.to_owned(),
                    |key| format!("`{key}` adds one"),
                );
            empty::render(frame, body, NO_AREAS, NextStep(&next), theme);
        } else {
            let key = match self.mode {
                Mode::Filter { .. } => ctx.keys().label(views::CAPTURE, Act::FieldCancel),
                _ => ctx.keys().label(views::WORKSPACES_REQUIREMENTS, Act::Back),
            };
            let next = key.map_or_else(
                || CLEAR_THE_FILTER.to_owned(),
                |key| format!("{key} clears the filter"),
            );
            empty::render(frame, body, NOTHING_MATCHES, NextStep(&next), theme);
        }
    }

    /// The tree in `area`: the filter band first while one is typed or applied, then the rows.
    fn render_tree(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let Some(body) = self.render_band(frame, area, snapshot, owner, ctx) else {
            return;
        };
        let slugs = |project: ProjectId| self.slug_of(project);
        let look = Look {
            owner,
            fold: &self.fold,
            filter: &self.filter,
            cursor: self.selected,
            slugs: &slugs,
            width: usize::from(body.width.saturating_sub(1)),
        };
        let (rows, cursor) = tree::lines(snapshot, &look, theme);
        if rows.is_empty() {
            self.render_no_rows(frame, body, ctx);
            return;
        }
        let offset = window(cursor.unwrap_or(0), rows.len(), usize::from(body.height));
        list::render(frame, body, &rows, cursor, offset, ctx.accent(), theme);
    }

    /// MOD-118 M2 D10: the graph in `area`, under the filter band as the tree is; a canvas of a
    /// new size keeps the cursor's card on screen (D4). An entry with rows but no node says the
    /// tree shows them.
    fn render_graph(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let Some(body) = self.render_band(frame, area, snapshot, owner, ctx) else {
            return;
        };
        let projection = self.projection();
        let label = |project: ProjectId| self.label(project);
        let cursor = projection.node_for(self.selected, snapshot);
        let mut canvas = self.graph.borrow_mut();
        canvas.sync(&projection, cursor, snapshot, &label, theme);
        if projection.nodes.is_empty() {
            if tree::rows(snapshot, owner, &Fold::default(), &self.filter).is_empty() {
                self.render_no_rows(frame, body, ctx);
            } else {
                let next = ctx
                    .keys()
                    .label(views::WORKSPACES_REQUIREMENTS, Act::RequirementsToggleView)
                    .map_or_else(
                        || NOTHING_TO_DRAW_UNBOUND.to_owned(),
                        |key| format!("`{key}` shows the tree"),
                    );
                empty::render(frame, body, NOTHING_TO_DRAW, NextStep(&next), theme);
            }
            return;
        }
        canvas.render(frame, body);
    }

    /// The lower part: a title rule, then the open form or the selected row's detail.
    fn render_lower(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let snapshot = self.snapshot.as_ref();
        let anchor = self.cursor_subject();
        let title = match &self.mode {
            Mode::NewArea(form) => format!("New area in {}", self.label(form.project)),
            Mode::Requirement(form) => match &form.target {
                FormTarget::Amend {
                    key,
                    expected_version,
                    ..
                } => format!("Amend {key} (v{expected_version})"),
                // MOD-118 M4 D14: `draft:9 · amend W-PLT-1 · agy:FIX-1`.
                FormTarget::AmendDraft { note, key, .. } => {
                    format!("{} \u{b7} amend {key} \u{b7} {}", note.draft, note.proposer)
                }
            },
            Mode::Withdraw(form) => match form.draft() {
                Some(note) => format!(
                    "{} \u{b7} withdraw {} \u{b7} {}",
                    note.draft,
                    form.key(),
                    note.proposer
                ),
                None => format!("Withdraw {}", form.key()),
            },
            Mode::Browse | Mode::Filter { .. } => match (self.selected, snapshot) {
                (Some(Row::Area(id)), Some(snapshot)) => tree::area(snapshot, id)
                    .map_or_else(String::new, |row| format!("{} {}", row.code, row.title)),
                (Some(Row::Draft(id)), Some(snapshot)) => snapshot
                    .drafts
                    .iter()
                    .find(|draft| draft.id == id)
                    .map_or_else(String::new, |draft| draft.reference().to_string()),
                (_, Some(snapshot)) => anchor
                    .and_then(|id| snapshot.requirement(id))
                    .map_or_else(String::new, |row| row.key.clone()),
                _ => String::new(),
            },
        };
        let rule_width = usize::from(area.width);
        let head = if title.is_empty() {
            "\u{2500}".repeat(rule_width)
        } else {
            let lead = format!("\u{2500} {title} ");
            let rest = rule_width.saturating_sub(crate::ui::cells::cell_width(&lead));
            format!("{lead}{}", "\u{2500}".repeat(rest))
        };
        let [rule, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        frame.render_widget(
            Paragraph::new(Line::styled(
                crate::ui::cells::clip(&head, rule_width),
                theme.title,
            )),
            rule,
        );
        let accent = ctx.accent();
        match &self.mode {
            Mode::NewArea(form) => form.render(frame, rest, accent, theme),
            Mode::Requirement(form) => form.render(frame, rest, accent, theme),
            Mode::Withdraw(form) => {
                let body = snapshot
                    .and_then(|snapshot| snapshot.requirement(form.id()))
                    .map_or("", |row| row.body.as_str());
                form.render(frame, rest, body, accent, theme);
            }
            Mode::Browse | Mode::Filter { .. } => {
                let lines = self.detail_lines(rest.width, theme);
                self.pane_rows.set(lines.len());
                frame.render_widget(
                    Paragraph::new(lines).scroll((self.scroll.offset(), 0)),
                    rest,
                );
            }
        }
    }

    /// The selected row's detail, `width` cells wide: an area's header lines, or its
    /// [`subject`](Self::subject)'s body, rationale, facts and revisions (its coverage is the
    /// tree's, D7).
    fn detail_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let (Some(snapshot), Some(selected)) = (&self.snapshot, self.selected) else {
            return Vec::new();
        };
        if let Row::Area(id) = selected {
            let Some(area) = tree::area(snapshot, id) else {
                return Vec::new();
            };
            return self
                .owner
                .and_then(|owner| tree::entry(snapshot, owner))
                .map(|entry| detail::area_lines(area, entry, width, theme))
                .unwrap_or_default();
        }
        if let Row::Draft(id) = selected {
            return snapshot
                .drafts
                .iter()
                .find(|draft| draft.id == id)
                .map(|draft| draft_lines(snapshot, draft, usize::from(width), theme))
                .unwrap_or_default();
        }
        let Some(id) = self.subject(selected) else {
            return Vec::new();
        };
        match (&self.detail, &self.detail_error) {
            (Some(detail), _) if detail.requirement.id == id => detail::lines(detail, width, theme),
            (_, Some(error)) => vec![Line::styled(error.clone(), theme.error)],
            _ => {
                let key = snapshot.requirement(id).map_or("", |row| row.key.as_str());
                vec![Line::styled(format!("reading {key}\u{2026}"), theme.dim)]
            }
        }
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
pub(crate) mod tests {
    use super::{HINT_WRITES, Mode, Notice, Owner, RequirementsView, Revealed, Row, SAVING, View};
    use crate::app::{Action, Ctx, Emit, Handled, RevealTarget, TopBarState};
    use crate::keys::{Keys, views};
    use crate::requirements::MINT_NAME;
    use crate::requirements::{
        self, READ_NAME, Refines, RequirementDraft, RequirementWrite, RequirementsSnapshot,
        not_the_maintainer,
    };
    use crate::store_worker::{
        NO_LIGHT_MODEL, Origin, REQUIREMENT_REWRITE, StoreReply, StoreRequest,
    };
    use crate::ui::TextField;
    use crate::ui::Theme;
    use crate::ui::shell::PaneId;
    use crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST;
    use crate::ui::tabs::workspaces::WorkspacesTab;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use htui_core::fixtures::ids;
    use htui_core::model::{ProjectRef, RequirementId, RequirementState, Scope, WorkspaceSummary};
    use htui_core::store::{MemStore, StoreError, requirement_withdrawn};
    use htui_store::{Backend, DATABASE_UNREACHABLE};
    use ratatui::style::Style;

    /// The demo's Platform snapshot (its scope row, `htui` and `agy`), its projects and its
    /// scope.
    pub(crate) async fn platform() -> (RequirementsSnapshot, Vec<ProjectRef>, Scope) {
        let (snapshot, summary) = platform_summary().await;
        let scope = Scope::from_workspace(&summary);
        (snapshot, summary.projects, scope)
    }

    /// The demo's Platform snapshot and its workspace summary.
    async fn platform_summary() -> (RequirementsSnapshot, WorkspaceSummary) {
        let store = MemStore::demo();
        let workspace = store
            .workspaces()
            .await
            .expect("the memory store never fails")
            .into_iter()
            .find(|workspace| workspace.slug == "platform")
            .expect("the demo holds `platform`");
        let scope = Scope::from_workspace(&workspace);
        let snapshot = requirements::snapshot(&Backend::memory(store), &scope)
            .await
            .expect("the demo's requirements");
        (snapshot, workspace)
    }

    /// The ids of the draft rows' fixtures.
    pub(crate) fn draft_id(at: u128) -> htui_core::model::DraftId {
        htui_core::model::DraftId::from_uuid(uuid::Uuid::from_u128(0x7000 + at))
    }

    /// A pending draft, the way the store lists one.
    pub(crate) fn pending(
        at: u128,
        op: htui_core::model::RequirementDraftOp,
        project: htui_core::model::ProjectId,
        target: Option<RequirementId>,
        parts: &[(
            htui_core::model::ProjectId,
            htui_core::model::RequirementAreaId,
            &str,
        )],
    ) -> htui_core::model::StoredRequirementDraft {
        htui_core::model::StoredRequirementDraft {
            id: draft_id(at),
            number: i64::try_from(at).expect("a small number"),
            op,
            project_id: project,
            target_id: target,
            base_version: matches!(
                op,
                htui_core::model::RequirementDraftOp::Amend
                    | htui_core::model::RequirementDraftOp::Withdraw
            )
            .then_some(2),
            body: None,
            rationale: None,
            priority: None,
            why: "Why one.\nA second line.".to_owned(),
            parts: parts
                .iter()
                .enumerate()
                .map(|(position, &(project_id, area_id, code))| {
                    htui_core::model::RequirementDraftPart {
                        position: i16::try_from(position).expect("a few parts"),
                        area_id,
                        project_id,
                        area_code: code.to_owned(),
                        body: format!("Part {position} of draft {at}."),
                        rationale: String::new(),
                        priority: htui_core::model::Priority::Must,
                        minted_id: None,
                    }
                })
                .collect(),
            run_id: htui_core::model::RunId::new(),
            step_id: None,
            status: htui_core::model::DraftStatus::Pending,
            applied_version: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
        }
    }

    /// `snapshot` with three drafts: draft 7 splits `W-PLT-1` into `agy`'s `DRV` and `htui`'s
    /// `ENT`; draft 8 amends `R-ENT-1`; draft 9 is a new requirement of `agy`'s own `DRV`.
    pub(crate) fn with_drafts(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
        snapshot.drafts = vec![
            pending(
                7,
                htui_core::model::RequirementDraftOp::Split,
                ids::PROJECT_SCOPE_PLATFORM,
                Some(ids::REQ_PLT_1),
                &[
                    (ids::PROJECT_AGY, ids::AREA_DRV, "DRV"),
                    (ids::PROJECT_HTUI, ids::AREA_ENT, "ENT"),
                ],
            ),
            pending(
                8,
                htui_core::model::RequirementDraftOp::Amend,
                ids::PROJECT_HTUI,
                Some(ids::REQ_ENT_1),
                &[],
            ),
            pending(
                9,
                htui_core::model::RequirementDraftOp::New,
                ids::PROJECT_AGY,
                None,
                &[(ids::PROJECT_AGY, ids::AREA_DRV, "DRV")],
            ),
        ];
        // The amend changes the body and the priority and leaves the rationale as it is.
        snapshot.drafts[1].body = Some("A tighter body.".to_owned());
        snapshot.drafts[1].priority = Some(htui_core::model::Priority::Later);
        snapshot.proposers = snapshot
            .drafts
            .iter()
            .map(|draft| (draft.id, "agy:FIX-1".to_owned()))
            .collect();
        snapshot
    }

    /// `snapshot` and draft 10, a withdraw of `R-STO-1`.
    pub(crate) fn with_withdraw_draft(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
        let draft = pending(
            10,
            htui_core::model::RequirementDraftOp::Withdraw,
            ids::PROJECT_HTUI,
            Some(ids::REQ_STO_1),
            &[],
        );
        snapshot.proposers.insert(draft.id, "agy:FIX-1".to_owned());
        snapshot.drafts.push(draft);
        snapshot
    }

    /// The worker's review of draft `at` of `snapshot`: its target as the snapshot holds it and a
    /// split's places.
    pub(crate) fn review_of(
        snapshot: &RequirementsSnapshot,
        at: u128,
    ) -> requirements::RequirementDraftReview {
        let draft = snapshot
            .drafts
            .iter()
            .find(|draft| draft.id == draft_id(at))
            .cloned()
            .expect("the fixture holds the draft");
        let slug = |project| {
            if project == ids::PROJECT_AGY {
                "agy"
            } else {
                "htui"
            }
        };
        requirements::RequirementDraftReview {
            proposer: "agy:FIX-1".to_owned(),
            target: draft
                .target_id
                .and_then(|id| snapshot.requirement(id).cloned()),
            owner_slug: "htui".to_owned(),
            places: draft
                .parts
                .iter()
                .map(|part| (slug(part.project_id).to_owned(), part.area_code.clone()))
                .collect(),
            stale: false,
            draft,
        }
    }

    /// A view on `snapshot`, `htui`'s tree, R-ENT-1 selected.
    fn view_on(snapshot: RequirementsSnapshot, summary: &WorkspaceSummary) -> RequirementsView {
        RequirementsView {
            scope: Some(Scope::from_workspace(summary)),
            labels: Some((summary.slug.clone(), summary.projects.clone())),
            owner: Some(Owner::Project(ids::PROJECT_HTUI)),
            snapshot: Some(snapshot),
            selected: Some(Row::Requirement(ids::REQ_ENT_1)),
            ..RequirementsView::default()
        }
    }

    /// Everything a `Ctx` borrows; the detail pane (the tree) is focused.
    struct Bench {
        scope: Scope,
        summary: WorkspaceSummary,
        projects: Vec<ProjectRef>,
        top_bar: TopBarState,
        keys: Keys,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        fn new(summary: WorkspaceSummary) -> Self {
            Self {
                scope: Scope::from_workspace(&summary),
                projects: summary.projects.clone(),
                summary,
                top_bar: TopBarState::default(),
                keys: Keys::compiled().clone(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &self.projects,
                &self.top_bar,
                &self.keys,
                &self.theme,
                Origin::Tab(WorkspacesTab::ID),
                &self.emit,
            )
            .with_focus(PaneId::Detail)
        }

        fn view(&self, snapshot: RequirementsSnapshot) -> RequirementsView {
            view_on(snapshot, &self.summary)
        }

        fn key(&self, view: &mut RequirementsView, code: KeyCode) -> Handled {
            view.on_key(KeyEvent::from(code), &mut self.ctx())
        }

        fn key_at(&self, view: &mut RequirementsView, focus: PaneId, code: KeyCode) -> Handled {
            view.on_key(KeyEvent::from(code), &mut self.ctx().with_focus(focus))
        }

        fn reply(&self, view: &mut RequirementsView, reply: &StoreReply) {
            view.on_reply(reply, &mut self.ctx());
        }

        fn typed(&self, view: &mut RequirementsView, text: &str) {
            for c in text.chars() {
                self.key(view, KeyCode::Char(c));
            }
        }
    }

    /// The demo's Platform snapshot, a bench over it.
    async fn bench() -> (RequirementsSnapshot, Bench) {
        let (snapshot, summary) = platform_summary().await;
        (snapshot, Bench::new(summary))
    }

    fn requests(actions: &[Action]) -> Vec<&StoreRequest> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn errors(actions: &[Action]) -> Vec<&str> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Error(message) => Some(message.as_str()),
                _ => None,
            })
            .collect()
    }

    /// `Ctrl+S`: a form's save.
    fn save(bench: &Bench, view: &mut RequirementsView) {
        view.on_key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            &mut bench.ctx(),
        );
    }

    /// R-ENT-1 at `version` in `state`, everything else as the demo has it.
    fn with_ent_1(
        mut snapshot: RequirementsSnapshot,
        version: i32,
        state: RequirementState,
    ) -> RequirementsSnapshot {
        for entry in &mut snapshot.projects {
            for row in &mut entry.requirements {
                if row.id == ids::REQ_ENT_1 {
                    row.version = version;
                    row.state = state;
                }
            }
        }
        snapshot
    }

    /// MOD-118 M3: `n` opens the new-requirement modal on the cursor, `body` is typed and sent
    /// for a rewrite the light model is not set for (D9), and `Enter` sends the review as typed:
    /// the batch it sent, in flight.
    fn create(bench: &Bench, view: &mut RequirementsView, body: &str) -> Vec<RequirementDraft> {
        bench.key(view, KeyCode::Char('n'));
        assert!(view.composing(), "the modal opened");
        bench.typed(view, body);
        bench.key(view, KeyCode::Enter);
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::RequirementRewrite { .. }]
            ),
            "the rewrite went out: {sent:?}"
        );
        bench.reply(
            view,
            &StoreReply::Failed {
                request: REQUIREMENT_REWRITE,
                message: NO_LIGHT_MODEL.to_owned(),
            },
        );
        bench.key(view, KeyCode::Enter);
        let sent = bench.emit.take();
        let [StoreRequest::MintRequirements { batch, .. }] = requests(&sent)[..] else {
            panic!("the batch went out: {sent:?}")
        };
        batch.clone()
    }

    /// [`create`]: the batch's request name.
    fn mint(bench: &Bench, view: &mut RequirementsView, body: &str) -> &'static str {
        create(bench, view, body);
        MINT_NAME
    }

    /// The open modal's head body on its review.
    fn draft(view: &RequirementsView) -> Option<&str> {
        view.compose
            .as_ref()
            .and_then(|compose| compose.head_body())
    }

    /// The open modal's own line.
    fn modal_said(view: &RequirementsView) -> Option<&str> {
        view.compose.as_ref().and_then(|compose| compose.said())
    }

    /// Opens the amend form on R-ENT-1, appends to its body, names ANA-2 and saves.
    fn amend(bench: &Bench, view: &mut RequirementsView) -> &'static str {
        bench.key(view, KeyCode::Char('e'));
        bench.key(view, KeyCode::End);
        bench.typed(view, " Mine.");
        for _ in 0..3 {
            bench.key(view, KeyCode::Tab);
        }
        bench.typed(view, "ANA-2");
        bench.key(view, KeyCode::Enter);
        let sent = bench.emit.take();
        let [request @ StoreRequest::AmendRequirement { .. }] = requests(&sent)[..] else {
            panic!("the amend went out: {sent:?}")
        };
        request.name()
    }

    /// Typing the filter reads nothing and leaves the cursor; `Enter` re-selects onto a visible
    /// row with one read.
    #[tokio::test]
    async fn a_keystroke_in_the_filter_sends_no_request() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('/'));
        bench.typed(&mut view, "sto");
        assert_eq!(view.filter, "sto");
        assert!(bench.emit.take().is_empty(), "no keystroke sent anything");
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));

        bench.key(&mut view, KeyCode::Enter);
        let actions = bench.emit.take();
        assert!(
            matches!(
                requests(&actions).as_slice(),
                [StoreRequest::RequirementDetail(id)] if *id == ids::REQ_STO_1
            ),
            "{actions:?}"
        );
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
        assert!(matches!(view.mode, Mode::Browse));
    }

    #[tokio::test]
    async fn write_keys_are_refused_offline_without_a_request() {
        let (mut snapshot, bench) = bench().await;
        snapshot.writable = false;
        let mut view = bench.view(snapshot);
        for code in ['a', 'e', 'W'] {
            assert_eq!(bench.key(&mut view, KeyCode::Char(code)), Handled::Consumed);
            let actions = bench.emit.take();
            assert!(requests(&actions).is_empty(), "`{code}` sent {actions:?}");
            assert_eq!(errors(&actions), vec![DATABASE_UNREACHABLE], "`{code}`");
            assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
        }
    }

    #[tokio::test]
    async fn a_non_maintainer_write_key_says_so_and_sends_nothing() {
        let (mut snapshot, bench) = bench().await;
        for entry in &mut snapshot.projects {
            entry.maintainer = entry.project_id != ids::PROJECT_HTUI;
        }
        let mut view = bench.view(snapshot);
        for code in ['a', 'e', 'W'] {
            bench.key(&mut view, KeyCode::Char(code));
            let actions = bench.emit.take();
            assert!(requests(&actions).is_empty(), "`{code}` sent {actions:?}");
            let expected = not_the_maintainer("htui");
            assert_eq!(errors(&actions), vec![expected.as_str()], "`{code}`");
            assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
        }
        assert!(!view.writes_allowed(), "the hint dims the write words");
    }

    /// D12: the scope row's gate names its slug, `@platform`, as the worker does.
    #[tokio::test]
    async fn the_scope_row_s_gate_names_its_slug() {
        let (mut snapshot, bench) = bench().await;
        if let Some(entry) = snapshot.workspace.as_mut() {
            entry.maintainer = false;
        }
        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Workspace);
        view.selected = Some(Row::Requirement(ids::REQ_PLT_1));
        bench.key(&mut view, KeyCode::Char('e'));
        let actions = bench.emit.take();
        let expected = not_the_maintainer("@platform");
        assert_eq!(errors(&actions), vec![expected.as_str()]);
    }

    /// Each mode resolves through its own stack. A form captures `q`, digits and `Tab`, and `Esc`
    /// brings the sub-tab's stack back with nothing sent.
    #[tokio::test]
    async fn key_stack_follows_the_mode() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);
        assert_eq!(bench.key(&mut view, KeyCode::Char('q')), Handled::Pass);
        assert_eq!(bench.key(&mut view, KeyCode::Char('3')), Handled::Pass);
        assert_eq!(
            bench.key(&mut view, KeyCode::Char('o')),
            Handled::Pass,
            "the workspace verbs are the tab's"
        );

        bench.key(&mut view, KeyCode::Char('/'));
        assert_eq!(view.key_stack(), views::CAPTURE, "the filter is open");
        bench.key(&mut view, KeyCode::Esc);
        assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

        bench.key(&mut view, KeyCode::Char('e'));
        assert_eq!(view.key_stack(), views::REQUIREMENTS_FORM);
        for code in [KeyCode::Char('q'), KeyCode::Char('3'), KeyCode::Tab] {
            assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
        }
        bench.key(&mut view, KeyCode::Esc);
        assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

        // MOD-118 M3: the new-requirement modal holds every key but the chords it passes.
        bench.key(&mut view, KeyCode::Char('n'));
        assert_eq!(view.key_stack(), views::COMPOSE_DESCRIBE);
        for code in [KeyCode::Char('q'), KeyCode::Char('3'), KeyCode::Tab] {
            assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
        }
        assert_eq!(
            bench.key(&mut view, KeyCode::F(1)),
            Handled::Pass,
            "`F1` passes"
        );
        bench.key(&mut view, KeyCode::Esc);
        assert_eq!(view.key_stack(), views::COMPOSE_DISCARD, "`q3` was typed");
        bench.key(&mut view, KeyCode::Char('y'));
        assert!(!view.composing());
        assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);

        bench.key(&mut view, KeyCode::Char('W'));
        assert_eq!(view.key_stack(), views::REQUIREMENTS_WITHDRAW);
        bench.key(&mut view, KeyCode::Esc);
        assert_eq!(view.key_stack(), views::WORKSPACES_REQUIREMENTS);
        assert!(bench.emit.take().is_empty(), "and nothing was sent");
    }

    /// The style the Browse hint draws the four write words in.
    fn write_words_style(view: &RequirementsView, theme: &Theme) -> Style {
        let writes = Keys::compiled().hint(views::WORKSPACES_REQUIREMENTS, HINT_WRITES);
        view.keys_line(Keys::compiled(), theme)
            .expect("the defaults bind the keys")
            .spans
            .iter()
            .find(|span| span.content == writes)
            .expect("the hint names the write keys")
            .style
    }

    /// The write words are dim offline and on an owner this user does not maintain.
    #[tokio::test]
    async fn the_hint_dims_the_write_words_where_a_write_is_refused() {
        let (snapshot, bench) = bench().await;
        let theme = Theme::default();
        assert_eq!(
            write_words_style(&bench.view(snapshot.clone()), &theme),
            theme.base
        );

        let mut offline = snapshot.clone();
        offline.writable = false;
        assert_eq!(write_words_style(&bench.view(offline), &theme), theme.dim);

        let mut stranger = snapshot;
        for entry in &mut stranger.projects {
            entry.maintainer = false;
        }
        assert_eq!(write_words_style(&bench.view(stranger), &theme), theme.dim);
    }

    /// A refused re-read over a snapshot keeps the tree and says why; a good read clears it.
    #[tokio::test]
    async fn a_refused_reread_keeps_the_tree() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        let refused = StoreReply::Failed {
            request: READ_NAME,
            message: DATABASE_UNREACHABLE.to_owned(),
        };
        bench.reply(&mut view, &refused);
        assert!(view.snapshot.is_some(), "the tree stays");
        assert_eq!(
            view.notice,
            Some(Notice::Error(DATABASE_UNREACHABLE.to_owned()))
        );
        bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
        assert_eq!(view.notice, None, "a good read clears it");
        assert_eq!(view.unavailable, None);
    }

    /// D1: a read of another workspace (equal project lists included) is not this one's.
    #[tokio::test]
    async fn a_read_of_another_workspace_is_ignored() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        let mut other = snapshot;
        other.workspace_id = ids::WORKSPACE_GRAPHICS;
        other.projects.clear();
        bench.reply(&mut view, &StoreReply::Requirements(Box::new(other)));
        assert_eq!(
            view.snapshot.as_ref().map(|held| held.workspace_id),
            Some(ids::WORKSPACE_PLATFORM)
        );
    }

    /// MOD-59 D4: a read showing another session's amend is not this amend landing; the stale
    /// answer that follows moves its token.
    #[tokio::test]
    async fn another_sessions_amend_does_not_land_this_one() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        amend(&bench, &mut view);
        assert!(view.busy.is_some(), "the amend went out");
        let mut theirs = with_ent_1(snapshot, 3, RequirementState::Active);
        for entry in &mut theirs.projects {
            for row in &mut entry.requirements {
                if row.id == ids::REQ_ENT_1 {
                    "Theirs.".clone_into(&mut row.body);
                }
            }
        }
        bench.reply(
            &mut view,
            &StoreReply::Requirements(Box::new(theirs.clone())),
        );
        assert!(view.busy.is_some(), "still in flight");
        assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
        bench.reply(&mut view, &StoreReply::RequirementsStale(Box::new(theirs)));
        assert!(view.busy.is_none());
        assert!(matches!(view.mode, Mode::Requirement(_)), "with its text");
        assert!(
            matches!(&view.notice, Some(Notice::Error(text)) if text.contains("now v3")),
            "{:?}",
            view.notice
        );
    }

    /// A stale answer whose head was withdrawn elsewhere offers no retry; a withdraw form closes,
    /// and the detail on screen is read again.
    #[tokio::test]
    async fn a_stale_answer_over_a_withdrawn_head_says_so() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        bench.key(&mut view, KeyCode::Char('W'));
        bench.typed(&mut view, "ANA-2");
        bench.key(&mut view, KeyCode::Enter);
        bench.typed(&mut view, "R-ENT-1");
        bench.key(&mut view, KeyCode::Enter);
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::WithdrawRequirement { .. }]
            ),
            "{sent:?}"
        );
        let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
        bench.reply(
            &mut view,
            &StoreReply::RequirementsStale(Box::new(withdrawn)),
        );
        assert!(view.busy.is_none());
        assert!(matches!(view.mode, Mode::Browse), "nothing left to retry");
        assert_eq!(
            view.notice,
            Some(Notice::Error(requirement_withdrawn("R-ENT-1")))
        );
        let sent = bench.emit.take();
        assert!(
            requests(&sent).iter().any(
                |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
            ),
            "{sent:?}"
        );
    }

    /// Only the write in flight is freed by its refusal; the form keeps its text.
    #[tokio::test]
    async fn only_the_write_in_flight_is_freed_by_its_refusal() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('a'));
        bench.typed(&mut view, "API");
        bench.key(&mut view, KeyCode::Tab);
        bench.typed(&mut view, "Interface");
        save(&bench, &mut view);
        let sent = bench.emit.take();
        let sent = requests(&sent);
        let [request @ StoreRequest::CreateRequirementArea { project, .. }] = sent.as_slice()
        else {
            panic!("the area create went out: {sent:?}")
        };
        assert_eq!(*project, ids::PROJECT_HTUI);
        let area = request.name();
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: requirements::REQUEST_NAMES
                    .iter()
                    .copied()
                    .find(|name| *name != area && requirements::is_tab_write(name))
                    .expect("another tab write"),
                message: "an older refusal".to_owned(),
            },
        );
        assert_eq!(view.busy, Some(area), "still in flight");
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: area,
                message: "refused".to_owned(),
            },
        );
        assert_eq!(view.busy, None);
        assert_eq!(view.notice, Some(Notice::Error("refused".to_owned())));
        assert!(
            matches!(view.mode, Mode::NewArea(_)),
            "the form keeps its text"
        );
    }

    /// MOD-59 D4: an amend lands on its own reply, at the version the store wrote, although
    /// another session amended again; its detail is read again.
    #[tokio::test]
    async fn an_amend_lands_on_its_own_reply_although_another_session_amended_again() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        let name = amend(&bench, &mut view);
        assert_eq!(view.busy, Some(name));
        let theirs = with_ent_1(snapshot, 4, RequirementState::Active);
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Ok(Box::new(theirs)),
                outcome: RequirementWrite::Amended {
                    id: ids::REQ_ENT_1,
                    key: "R-ENT-1".to_owned(),
                    version: 3,
                },
            },
        );
        assert_eq!(view.busy, None);
        assert!(matches!(view.mode, Mode::Browse), "the form closed");
        assert_eq!(
            view.notice,
            Some(Notice::Info("amended R-ENT-1 to v3".to_owned()))
        );
        let sent = bench.emit.take();
        assert!(
            requests(&sent).iter().any(
                |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
            ),
            "{sent:?}"
        );
    }

    /// MOD-59 D4: a read that already shows the mint does not land it; its own reply does.
    #[tokio::test]
    async fn a_read_that_shows_the_mint_does_not_land_it() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        view.selected = Some(Row::Area(ids::AREA_ENT));
        let name = mint(&bench, &mut view, "Twice is too many.");
        let mut landed = snapshot;
        let entry = landed
            .projects
            .iter_mut()
            .find(|entry| entry.project_id == ids::PROJECT_HTUI)
            .expect("htui");
        let mut row = entry
            .requirements
            .iter()
            .find(|row| row.id == ids::REQ_ENT_1)
            .expect("R-ENT-1")
            .clone();
        row.id = RequirementId::new();
        row.number = Some(3);
        "R-ENT-3".clone_into(&mut row.key);
        "Twice is too many.".clone_into(&mut row.body);
        row.version = 1;
        let id = row.id;
        entry.requirements.push(row);
        bench.reply(
            &mut view,
            &StoreReply::Requirements(Box::new(landed.clone())),
        );
        assert_eq!(name, MINT_NAME);
        assert!(
            view.compose.as_ref().is_some_and(|compose| compose.busy()),
            "a read never lands the batch"
        );
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Ok(Box::new(landed)),
                outcome: RequirementWrite::Minted {
                    id,
                    key: "R-ENT-3".to_owned(),
                    split: Vec::new(),
                },
            },
        );
        assert!(!view.composing(), "the modal closed");
        assert_eq!(
            view.notice,
            Some(Notice::Info("created R-ENT-3".to_owned()))
        );
        assert_eq!(view.selected, Some(Row::Requirement(id)));
        assert_eq!(
            view.take_landed(),
            Some(Owner::Project(ids::PROJECT_HTUI)),
            "the tab selects the head's entry"
        );
    }

    /// MOD-59 H-10: a `RequirementWritten` for another write is a read (deciding a pending
    /// reveal) or, with no snapshot, nothing.
    #[tokio::test]
    async fn a_requirement_written_for_another_write_is_a_read_or_nothing() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        let name = amend(&bench, &mut view);
        view.pending_reveal = Some((ids::REQ_STO_1, "R-STO-1".to_owned()));
        let minted = RequirementWrite::Minted {
            id: RequirementId::new(),
            key: "R-ENT-3".to_owned(),
            split: Vec::new(),
        };
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Ok(Box::new(snapshot)),
                outcome: minted.clone(),
            },
        );
        assert_eq!(view.busy, Some(name), "not the amend's answer");
        assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
        assert_eq!(view.notice, Some(Notice::Info(SAVING.to_owned())));
        assert_eq!(view.pending_reveal, None, "the read decided the reveal");
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
        let _ = bench.emit.take();

        view.pending_reveal = Some((ids::REQ_STO_1, "R-STO-1".to_owned()));
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Err("store unreachable: gone".to_owned()),
                outcome: minted,
            },
        );
        assert_eq!(view.busy, Some(name), "still in flight");
        assert_eq!(view.unavailable, None);
        assert!(
            view.pending_reveal.is_some(),
            "nothing was read to decide it"
        );
        assert!(requests(&bench.emit.take()).is_empty(), "nothing was sent");
    }

    /// MOD-59 review L4: an amend whose re-read failed lands, and reads no detail.
    #[tokio::test]
    async fn an_amend_whose_reread_failed_reads_no_detail() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        amend(&bench, &mut view);
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Err("store unreachable: gone".to_owned()),
                outcome: RequirementWrite::Amended {
                    id: ids::REQ_ENT_1,
                    key: "R-ENT-1".to_owned(),
                    version: 3,
                },
            },
        );
        assert_eq!(view.busy, None);
        assert!(matches!(view.mode, Mode::Browse), "the form closed");
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
        assert!(requests(&bench.emit.take()).is_empty(), "no detail read");
        assert_eq!(view.detail, None);
        assert_eq!(
            view.detail_error.as_deref(),
            Some("store unreachable: gone")
        );
        assert!(
            matches!(&view.notice, Some(Notice::Error(text))
                if text == "amended R-ENT-1 to v3 \u{2014} the re-read failed, switch sub-tab (l) and back to re-read: store unreachable: gone"),
            "no reload key on this stack: {:?}",
            view.notice
        );
    }

    /// MOD-59 review M1, MOD-118 M3 D12: a batch's `Failed` hedges, re-reads the shown
    /// workspace's tree and keeps the review; a refusal given before the insert is plain.
    #[tokio::test]
    async fn a_failed_batch_rereads_the_tree_and_keeps_the_review() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        let name = mint(&bench, &mut view, "Never written.");
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: name,
                message: "store unreachable: reset".to_owned(),
            },
        );
        assert!(
            modal_said(&view).is_some_and(|text| text
                .starts_with("store unreachable: reset \u{2014} the requirement may have been")),
            "{:?}",
            modal_said(&view)
        );
        assert_eq!(draft(&view), Some("Never written."));
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::Requirements(read)] if *read == bench.scope
            ),
            "exactly one tree read: {sent:?}"
        );

        for refusal in [
            StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()),
            StoreError::Constraint(not_the_maintainer("htui")),
        ] {
            let message = refusal.to_string();
            let mut view = bench.view(snapshot.clone());
            let name = mint(&bench, &mut view, "Never written.");
            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: name,
                    message: message.clone(),
                },
            );
            assert_eq!(modal_said(&view), Some(message.as_str()));
            assert!(requests(&bench.emit.take()).is_empty(), "{message}");
        }
    }

    /// MOD-59 D5 (ported from the removed tab, MOD-118 M1 T5): a batch whose re-read failed has
    /// landed all the same. The modal closes, the notice says it landed and that the tree is the
    /// one held, and nothing more is read: no re-check of the batch, and no detail of a row the
    /// tree does not hold yet.
    #[tokio::test]
    async fn a_mint_whose_reread_failed_lands_and_reads_nothing_more() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        mint(&bench, &mut view, "Twice is too many.");
        let before = view.snapshot.clone();
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Err("store unreachable: gone".to_owned()),
                outcome: RequirementWrite::Minted {
                    id: RequirementId::new(),
                    key: "R-ENT-1.1".to_owned(),
                    split: vec!["R-DRV-2".to_owned()],
                },
            },
        );
        assert!(!view.composing(), "the modal closed");
        assert!(
            matches!(&view.notice, Some(Notice::Error(text))
                if text.starts_with(
                    "created R-ENT-1.1 \u{b7} split into R-DRV-2 \u{2014} the re-read failed"
                )
                    && text.ends_with("store unreachable: gone")),
            "{:?}",
            view.notice
        );
        let sent = bench.emit.take();
        assert!(requests(&sent).is_empty(), "nothing is read: {sent:?}");
        assert_eq!(view.snapshot, before, "the held tree stays drawn");
        assert_eq!(view.unavailable, None, "a tree was held");
    }

    /// MOD-115 M2 D7 (ported from the removed tab, MOD-118 M1 T5): the area form has no priority
    /// and no choice field, so its stack has neither layer: its `?` box lists only keys that act
    /// there, and `m`, `l` and `Space` are text in its code field.
    #[tokio::test]
    async fn the_area_form_box_lists_only_keys_that_act() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('a'));
        let stack = view.key_stack();
        assert_eq!(stack, views::AREA_FORM);
        let lines: Vec<String> = bench
            .keys
            .help_lines(stack, |_| false)
            .iter()
            .map(|line| line.text())
            .collect();
        assert_eq!(
            lines,
            [
                "Requirements: Tab/Down next field \u{b7} Shift+Tab/Up previous field",
                "Text field: Enter submit \u{b7} Esc cancel \u{b7} Left cursor left \u{b7} Right \
                 cursor right \u{b7} Home line start \u{b7} End line end \u{b7} Backspace \
                 delete back \u{b7} Del delete forward \u{b7} Up line up \u{b7} Down line down \
                 \u{b7} PgUp page up \u{b7} PgDn page down",
                "Form: Ctrl+s save",
                "Global: Ctrl+c quit",
            ]
        );
        for code in [KeyCode::Char('m'), KeyCode::Char('l'), KeyCode::Char(' ')] {
            assert_eq!(bench.key(&mut view, code), Handled::Consumed, "{code:?}");
        }
        let Mode::NewArea(form) = &view.mode else {
            panic!("the area form is still open");
        };
        assert_eq!(form.code.text().unwrap_or_default(), "ml ");
    }

    /// An amend form kept open over a head withdrawn elsewhere refuses its save here.
    #[tokio::test]
    async fn an_amend_over_a_withdrawn_head_is_refused_here() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        amend(&bench, &mut view);
        let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
        bench.reply(
            &mut view,
            &StoreReply::RequirementsStale(Box::new(withdrawn)),
        );
        assert!(
            matches!(view.mode, Mode::Requirement(_)),
            "the amend keeps its text"
        );
        let _ = bench.emit.take();
        save(&bench, &mut view);
        assert!(requests(&bench.emit.take()).is_empty(), "nothing was sent");
        assert_eq!(
            view.notice,
            Some(Notice::Error(requirement_withdrawn("R-ENT-1")))
        );
    }

    /// The hedges name the save key in force; this stack binds no reload (D11), so a re-read that
    /// failed names the sub-tab cycle, which reads again on the way back (R1 F8).
    #[test]
    fn a_rebound_save_key_is_named_by_a_requirements_hedge() {
        use super::{landed_unread, requirement_changed_elsewhere};
        use crate::keys::{Act, load_str};
        let keys = load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("loads");
        let save = keys.label(views::REQUIREMENTS_FORM, Act::FormSave);
        assert_eq!(save.as_deref(), Some("F2"));
        assert!(requirement_changed_elsewhere(4, save.as_deref()).ends_with("F2 saves over it"));
        assert_eq!(
            landed_unread("saved", "gone", None),
            "saved \u{2014} the re-read failed: gone"
        );
        assert_eq!(
            landed_unread("saved", "gone", Some("]")),
            "saved \u{2014} the re-read failed, switch sub-tab (]) and back to re-read: gone"
        );
        assert_eq!(
            Keys::compiled().label(views::WORKSPACES_REQUIREMENTS, Act::Reload),
            None
        );
        assert_eq!(
            Keys::compiled()
                .label(views::WORKSPACES_REQUIREMENTS, Act::PaneNextSubtab)
                .as_deref(),
            Some("l")
        );
    }

    /// D11: the tree's motion is the tree's with the detail focused; with the list focused it
    /// is the tab's; the detail's scroll acts anywhere.
    #[tokio::test]
    async fn motion_follows_the_focused_pane() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('j')),
            Handled::Pass
        );
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Enter),
            Handled::Pass,
            "the list's fold"
        );
        assert_eq!(
            bench.key_at(&mut view, PaneId::Detail, KeyCode::Char('j')),
            Handled::Consumed
        );
        assert_ne!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
        view.pane_rows.set(10);
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('J')),
            Handled::Consumed
        );
        assert_eq!(view.scroll.offset(), 1);
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('/')),
            Handled::Consumed
        );
        assert!(
            matches!(view.mode, Mode::Filter { .. }),
            "the filter opened"
        );
    }

    /// MOD-118 M3 D10: `n` opens the modal in the tree and in the graph alike, its scope the
    /// cursor's entry and its parent the cursor's requirement, [`subject`](RequirementsView::subject)
    /// of the row: in the tree a link row's anchor (`↑ from` and `⇢`), in the graph an own card's
    /// requirement (a requirement card, an item card's covered one).
    #[tokio::test]
    async fn n_opens_the_modal_in_the_tree_and_in_the_graph() {
        let (snapshot, bench) = bench().await;
        let from = Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        };
        let split = Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1,
        };
        let scope_row = snapshot
            .workspace
            .as_ref()
            .expect("Platform's scope row")
            .project_id;
        let cases = [
            // The tree: a requirement, then the link rows' anchors.
            (
                View::Tree,
                Owner::Project(ids::PROJECT_AGY),
                Row::Requirement(ids::REQ_DRV_1),
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                ids::REQ_DRV_1,
            ),
            (
                View::Tree,
                Owner::Project(ids::PROJECT_AGY),
                from,
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                ids::REQ_DRV_1,
            ),
            (
                View::Tree,
                Owner::Workspace,
                split,
                scope_row,
                ids::AREA_PLT,
                ids::REQ_PLT_1,
            ),
            // The graph: an own requirement card, and an item card's covered requirement.
            (
                View::Graph,
                Owner::Project(ids::PROJECT_AGY),
                Row::Requirement(ids::REQ_DRV_1),
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                ids::REQ_DRV_1,
            ),
            (
                View::Graph,
                Owner::Project(ids::PROJECT_AGY),
                FIX_1_ROW,
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                ids::REQ_DRV_1_1,
            ),
        ];
        for (shown, owner, row, project, area, parent) in cases {
            let mut view = bench.view(snapshot.clone());
            view.owner = Some(owner);
            view.selected = Some(row);
            view.view = shown;
            let batch = create(&bench, &mut view, "A third way.");
            assert!(
                matches!(
                    batch.as_slice(),
                    [RequirementDraft { project: p, area: a, refines: Refines::Existing(r), .. }]
                        if *p == project && *a == area && *r == parent
                ),
                "{shown:?} {row:?}: {batch:?}"
            );
        }

        // On an area row: top-level in it.
        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Project(ids::PROJECT_AGY));
        view.selected = Some(Row::Area(ids::AREA_DRV));
        let batch = create(&bench, &mut view, "Top.");
        assert!(
            matches!(
                batch.as_slice(),
                [RequirementDraft { area, refines: Refines::None, .. }] if *area == ids::AREA_DRV
            ),
            "{batch:?}"
        );
    }

    /// D9: `Enter` on each link row emits its reveal: the item for `↳`, the other requirement
    /// for `⇢` and `↑`.
    #[tokio::test]
    async fn enter_on_each_link_row_emits_its_reveal() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        let cases = [
            (
                Owner::Project(ids::PROJECT_AGY),
                Row::Covering {
                    requirement: ids::REQ_DRV_1_1,
                    item: ids::AGY_FIX_1,
                    kind: htui_core::model::CitationKind::Addresses,
                },
                RevealTarget::Item {
                    id: ids::AGY_FIX_1,
                    key: "FIX-1".to_owned(),
                },
            ),
            (
                Owner::Workspace,
                Row::Split {
                    parent: ids::REQ_PLT_1,
                    child: ids::REQ_DRV_1,
                },
                RevealTarget::Requirement {
                    id: ids::REQ_DRV_1,
                    key: "R-DRV-1".to_owned(),
                },
            ),
            (
                Owner::Project(ids::PROJECT_AGY),
                Row::From {
                    child: ids::REQ_DRV_1,
                    parent: ids::REQ_PLT_1,
                },
                RevealTarget::Requirement {
                    id: ids::REQ_PLT_1,
                    key: "W-PLT-1".to_owned(),
                },
            ),
        ];
        for (owner, row, target) in cases {
            view.owner = Some(owner);
            view.selected = Some(row);
            assert_eq!(
                bench.key(&mut view, KeyCode::Enter),
                Handled::Consumed,
                "{row:?}"
            );
            let actions = bench.emit.take();
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, Action::Reveal(got) if *got == target)),
                "{row:?}: {actions:?}"
            );
        }
        // A leaf requirement declines: the stack's fold follows, taken by the tree.
        view.owner = Some(Owner::Project(ids::PROJECT_AGY));
        view.selected = Some(Row::Requirement(ids::REQ_DRV_1_2));
        assert_eq!(view.open(&bench.ctx()), Handled::Pass);
    }

    /// D9: `Enter` on a requirement with children folds it, and again unfolds it.
    #[tokio::test]
    async fn enter_on_a_requirement_with_children_folds_it() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Project(ids::PROJECT_AGY));
        view.selected = Some(Row::Requirement(ids::REQ_DRV_1));
        bench.key(&mut view, KeyCode::Enter);
        assert_eq!(
            view.rows(),
            [Row::Area(ids::AREA_DRV), Row::Requirement(ids::REQ_DRV_1)]
        );
        bench.key(&mut view, KeyCode::Enter);
        assert!(view.fold.is_empty());
        assert!(bench.emit.take().is_empty(), "a fold sends nothing");
    }

    /// R1 F6 (maintainer, 2026-11-19): `Enter` on an `↑` parent of another workspace emits its
    /// reveal, as on any `↑` row, with no notice: the tab lands on it in its owner's workspace
    /// (`workspaces_requirements::enter_on_an_outside_parent_lands_on_it_in_its_workspace`).
    #[tokio::test]
    async fn enter_on_an_outside_parent_emits_its_reveal() {
        let (mut snapshot, bench) = bench().await;
        // W-PLT-1 as another workspace's: no entry holds it, `outside` does.
        let scope_row = snapshot.workspace.take().expect("Platform's scope row");
        let parent = scope_row
            .requirements
            .iter()
            .find(|row| row.id == ids::REQ_PLT_1)
            .expect("W-PLT-1")
            .clone();
        snapshot.outside.push(parent);
        snapshot.outside_owners.insert(
            ids::REQ_PLT_1,
            (ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()),
        );
        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Project(ids::PROJECT_AGY));
        view.selected = Some(Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        });
        assert_eq!(view.held_owner(ids::REQ_PLT_1), None);
        assert_eq!(
            view.outside_workspace(ids::REQ_PLT_1),
            Some(ids::WORKSPACE_GRAPHICS)
        );
        assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
        let actions = bench.emit.take();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Reveal(RevealTarget::Requirement { id, key })]
                    if *id == ids::REQ_PLT_1 && key == "W-PLT-1"
            ),
            "{actions:?}"
        );
        assert_eq!(view.notice, None);
    }

    /// D10: the row cursor restores onto a view moved since, its requirement's detail read; a
    /// link row too; an open form keeps its text.
    #[tokio::test]
    async fn the_row_cursor_restores_and_a_form_keeps_its_text() {
        let (snapshot, bench) = bench().await;
        let here = bench.view(snapshot.clone()).row_cursor().expect("a row");
        let mut moved = bench.view(snapshot.clone());
        bench.key(&mut moved, KeyCode::Char('j'));
        let _ = bench.emit.take();
        assert!(moved.restore_row(&here, &bench.ctx()));
        assert_eq!(moved.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
        assert!(
            requests(&bench.emit.take()).iter().any(
                |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
            ),
            "its detail is read"
        );

        let mut split = bench.view(snapshot.clone());
        split.owner = Some(Owner::Workspace);
        let row = Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1,
        };
        split.fold.toggle_requirement(ids::REQ_PLT_1);
        assert!(split.restore_row(&row.cursor(None), &bench.ctx()));
        assert_eq!(split.selected, Some(row), "unfolded to show it");

        let mut form = bench.view(snapshot);
        bench.key(&mut form, KeyCode::Char('a'));
        assert!(!form.restore_row(&here, &bench.ctx()));
        assert!(matches!(form.mode, Mode::NewArea(_)));
    }

    /// D13: a reveal of a held requirement lands in its owner's tree; of one not held, asks;
    /// over an open form, refuses and keeps the form.
    #[tokio::test]
    async fn a_reveal_lands_asks_or_refuses() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        assert_eq!(
            view.reveal(ids::REQ_DRV_1_2, "R-DRV-1.2", &bench.ctx()),
            Revealed::Landed(Owner::Project(ids::PROJECT_AGY))
        );
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
        let _ = bench.emit.take();

        let unknown = RequirementId::new();
        assert_eq!(
            view.reveal(unknown, "R-NOPE-1", &bench.ctx()),
            Revealed::Asked
        );
        assert!(
            matches!(
                requests(&bench.emit.take()).as_slice(),
                [StoreRequest::Requirements(read)] if *read == bench.scope
            ),
            "a read decides it"
        );
        bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
        assert_eq!(
            view.notice,
            Some(Notice::Error(super::not_in_these_requirements("R-NOPE-1")))
        );

        bench.key(&mut view, KeyCode::Char('e'));
        assert_eq!(
            view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
            Revealed::Refused
        );
        assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
    }

    /// R1 F9: a reveal into a workspace whose read is still out (no snapshot, no refusal) waits
    /// for that read and sends no second one; after a refused read it reads again.
    #[tokio::test]
    async fn a_reveal_into_an_unread_workspace_reads_once() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        view.snapshot = None;
        assert_eq!(
            view.reveal(ids::REQ_DRV_1, "R-DRV-1", &bench.ctx()),
            Revealed::Asked
        );
        assert!(bench.emit.take().is_empty(), "the read out decides it");
        view.unavailable = Some("gone".to_owned());
        assert_eq!(
            view.reveal(ids::REQ_DRV_1, "R-DRV-1", &bench.ctx()),
            Revealed::Asked
        );
        assert!(
            matches!(
                requests(&bench.emit.take()).as_slice(),
                [StoreRequest::Requirements(_)]
            ),
            "a refused read is read again"
        );
    }

    /// MOD-59 re-review L2 (the Requirements tab's, ported): a batch refused before its insert is
    /// a plain refusal on the modal's review: the message as the store gave it, the review kept,
    /// no re-read. R1 F5: so are a nested head's three refusals (MOD-149 D4), named by the parent
    /// it nests under.
    #[tokio::test]
    async fn a_mint_refused_before_its_insert_is_a_plain_refusal() {
        use htui_core::store::{requirement_child_area, requirement_refines_outside_reach};
        let (snapshot, bench) = bench().await;
        let top = [
            StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()),
            StoreError::Constraint(not_the_maintainer("htui")),
            StoreError::Constraint(requirements::BLANK_BODY.to_owned()),
            StoreError::NotFound {
                entity: "requirement_area",
                id: ids::AREA_ENT.to_string(),
            },
        ]
        .map(|refusal| (None, refusal));
        let nested = [
            requirement_refines_outside_reach("R-DRV-1"),
            requirement_child_area("R-DRV-1", "DRV"),
            requirement_withdrawn("R-DRV-1"),
        ]
        .map(|refusal| (Some(ids::REQ_DRV_1), StoreError::Constraint(refusal)));
        for (parent, refusal) in top.into_iter().chain(nested) {
            let message = refusal.to_string();
            let mut view = bench.view(snapshot.clone());
            if let Some(parent) = parent {
                view.owner = Some(Owner::Project(ids::PROJECT_AGY));
                view.selected = Some(Row::Requirement(parent));
            } else {
                view.selected = Some(Row::Area(ids::AREA_ENT));
            }
            let name = mint(&bench, &mut view, "Never written.");
            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: name,
                    message: message.clone(),
                },
            );
            assert!(
                view.compose.as_ref().is_some_and(|compose| !compose.busy()),
                "{message}"
            );
            assert_eq!(modal_said(&view), Some(message.as_str()));
            assert_eq!(draft(&view), Some("Never written."), "{message}");
            let sent = bench.emit.take();
            assert!(requests(&sent).is_empty(), "{message}: {sent:?}");
        }
    }

    /// R1 F5, MOD-118 M3 D10: nothing nests under a withdrawn requirement: `n` on one opens the
    /// modal with no parent preset (a withdrawn row is never an allowed parent).
    #[tokio::test]
    async fn n_on_a_withdrawn_requirement_nests_nothing_under_it() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(with_ent_1(snapshot, 2, RequirementState::Withdrawn));
        let batch = create(&bench, &mut view, "Beside it.");
        assert!(
            matches!(
                batch.as_slice(),
                [RequirementDraft { refines: Refines::None, area, .. }] if *area == ids::AREA_ENT
            ),
            "{batch:?}"
        );
    }

    /// `accepted` for `step`.
    fn accepted(step_id: htui_core::model::StepId) -> StoreReply {
        use htui_agent::driver::DriverCaps;
        StoreReply::ChatAccepted {
            step_id,
            session_ref: None,
            caps: DriverCaps {
                permission_requests: false,
                edit_proposals: false,
                plans: false,
                thoughts: false,
                follow_up_in_session: false,
                resume: false,
                usage: false,
                usage_mid_turn: false,
                authenticate: false,
                mcp_stdio: false,
                mcp_http: false,
            },
            prompts: false,
        }
    }

    /// `n`, `body`, `Enter` (the rewrite out, not accepted yet), then `Esc`: stopped before its
    /// acceptance, the review as typed.
    fn stop_before_acceptance(bench: &Bench, view: &mut RequirementsView, body: &str) {
        bench.key(view, KeyCode::Char('n'));
        bench.typed(view, body);
        bench.key(view, KeyCode::Enter);
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::RequirementRewrite { .. }]
            ),
            "{sent:?}"
        );
        bench.key(view, KeyCode::Esc);
        assert!(view.composing());
    }

    /// R3 D-M1 (a): a rewrite stopped before its acceptance and its modal closed (discarded, or
    /// `Enter` creating the review) is cancelled on the acceptance all the same: exactly one
    /// `ChatCancel`, and nothing left waiting.
    #[tokio::test]
    async fn a_closed_modal_s_stopped_rewrite_is_cancelled_on_acceptance() {
        use htui_core::model::StepId;
        for close in ["discard", "create"] {
            let (snapshot, bench) = bench().await;
            let mut view = bench.view(snapshot);
            stop_before_acceptance(&bench, &mut view, "Never rewritten.");
            if close == "discard" {
                bench.key(&mut view, KeyCode::Esc);
                bench.key(&mut view, KeyCode::Esc);
                bench.key(&mut view, KeyCode::Char('y'));
            } else {
                bench.key(&mut view, KeyCode::Enter);
                let sent = bench.emit.take();
                let [StoreRequest::MintRequirements { .. }] = requests(&sent)[..] else {
                    panic!("{close}: the batch went out: {sent:?}")
                };
                bench.reply(
                    &mut view,
                    &StoreReply::RequirementWritten {
                        snapshot: Err("store unreachable: gone".to_owned()),
                        outcome: RequirementWrite::Minted {
                            id: RequirementId::new(),
                            key: "R-ENT-3".to_owned(),
                            split: Vec::new(),
                        },
                    },
                );
            }
            assert!(!view.composing(), "{close}: the modal closed");
            assert!(view.follows_turn(), "{close}: the turn is still followed");
            assert!(
                bench.emit.take().is_empty(),
                "{close}: nothing to cancel yet"
            );
            let step = StepId::new();
            bench.reply(&mut view, &accepted(step));
            let sent = bench.emit.take();
            assert!(
                matches!(
                    requests(&sent).as_slice(),
                    [StoreRequest::ChatCancel { step_id }] if *step_id == step
                ),
                "{close}: {sent:?}"
            );
            assert!(!view.follows_turn(), "{close}: nothing left waiting");
            bench.reply(&mut view, &accepted(StepId::new()));
            assert!(bench.emit.take().is_empty(), "{close}: one cancel");
        }
    }

    /// R3 D-M1 (b): a modal opened while a closed one's rewrite waits on its cancel takes it
    /// over: its own rewrite is held until that acceptance, then goes after the cancel.
    #[tokio::test]
    async fn a_new_modal_waits_on_the_closed_one_s_cancel() {
        use htui_core::model::StepId;
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        stop_before_acceptance(&bench, &mut view, "First.");
        bench.key(&mut view, KeyCode::Esc);
        bench.key(&mut view, KeyCode::Esc);
        bench.key(&mut view, KeyCode::Char('y'));
        assert!(!view.composing());
        bench.key(&mut view, KeyCode::Char('n'));
        assert!(view.orphan.is_none(), "the new modal took it over");
        bench.typed(&mut view, "Second.");
        bench.key(&mut view, KeyCode::Enter);
        assert!(bench.emit.take().is_empty(), "held");
        let step = StepId::new();
        bench.reply(&mut view, &accepted(step));
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::ChatCancel { step_id }, StoreRequest::RequirementRewrite { .. }]
                    if *step_id == step
            ),
            "{sent:?}"
        );
    }

    /// R3 D-L2: the same workspace with another member list keeps the modal and its draft;
    /// another workspace closes it, says so, cancels its running rewrite at the first reply, and
    /// a batch it had in flight still lands with its notice.
    #[tokio::test]
    async fn a_view_reset_keeps_or_closes_the_modal() {
        use htui_core::model::StepId;
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        bench.key(&mut view, KeyCode::Char('n'));
        bench.typed(&mut view, "Kept.");
        let mut fewer = bench.summary.clone();
        fewer
            .projects
            .retain(|project| project.project_id != ids::PROJECT_AGY);
        assert!(
            view.show(&fewer, Owner::Workspace, &bench.ctx()),
            "read again"
        );
        let _ = bench.emit.take();
        assert!(view.composing(), "same workspace: the modal stays");
        bench.typed(&mut view, " Still.");
        assert_eq!(
            view.compose
                .as_ref()
                .map(|compose| format!("{compose:?}").contains("describe_len: 12")),
            Some(true),
            "the draft is kept: {:?}",
            view.compose
        );

        // Another workspace, a rewrite running: closed, said, cancelled on the first reply.
        bench.key(&mut view, KeyCode::Enter);
        let _ = bench.emit.take();
        let mut other = bench.summary.clone();
        other.workspace_id = htui_core::model::WorkspaceId::new();
        view.show(&other, Owner::Workspace, &bench.ctx());
        let _ = bench.emit.take();
        assert!(!view.composing());
        assert_eq!(
            view.notice,
            Some(Notice::Info(super::DRAFT_CLOSED.to_owned()))
        );
        let step = StepId::new();
        bench.reply(&mut view, &accepted(step));
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::ChatCancel { step_id }] if *step_id == step
            ),
            "{sent:?}"
        );
        assert!(!view.follows_turn());

        // A batch in flight lands with its notice after its modal closed.
        let mut view = bench.view(snapshot.clone());
        mint(&bench, &mut view, "In flight.");
        view.show(&other, Owner::Workspace, &bench.ctx());
        let _ = bench.emit.take();
        view.snapshot = Some(snapshot);
        bench.key(&mut view, KeyCode::Char('n'));
        assert_eq!(
            view.notice,
            Some(Notice::Error(super::in_flight(MINT_NAME))),
            "one batch at a time"
        );
        bench.reply(
            &mut view,
            &StoreReply::RequirementWritten {
                snapshot: Err("store unreachable: gone".to_owned()),
                outcome: RequirementWrite::Minted {
                    id: RequirementId::new(),
                    key: "R-ENT-3".to_owned(),
                    split: Vec::new(),
                },
            },
        );
        assert_eq!(
            view.notice,
            Some(Notice::Info("created R-ENT-3".to_owned()))
        );
    }

    /// R3 D-L1: a reveal refused over the modal is said on the modal's own line, not under it,
    /// and closes with it. D-L6: `n` before the first read says the requirements still load.
    #[tokio::test]
    async fn a_refused_reveal_is_said_on_the_modal_and_n_before_a_read_says_so() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('n'));
        assert_eq!(
            view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
            Revealed::Refused
        );
        assert_eq!(modal_said(&view), Some(CLOSE_THE_FIELD_FIRST));
        assert_eq!(view.notice, None, "not on the pane it covers");
        assert!(view.refuse_over_form());
        assert_eq!(view.notice, None);
        bench.key(&mut view, KeyCode::Esc);
        assert!(!view.composing());
        assert_eq!(view.notice, None, "nothing left behind");

        let mut view = bench.view(view.snapshot.clone().expect("held"));
        view.snapshot = None;
        bench.key(&mut view, KeyCode::Char('n'));
        assert!(!view.composing());
        assert_eq!(
            view.notice,
            Some(Notice::Info(super::STILL_LOADING.to_owned()))
        );
    }

    /// MOD-118 M3 D10: a write in flight refuses `n` before the modal opens; with the modal
    /// open a reveal or a restore moves nothing under it.
    #[tokio::test]
    async fn n_is_refused_in_flight_and_the_modal_holds_its_place() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        let name = amend(&bench, &mut view);
        bench.key(&mut view, KeyCode::Esc);
        view.mode = Mode::Browse;
        bench.key(&mut view, KeyCode::Char('n'));
        assert!(!view.composing());
        assert_eq!(view.notice, Some(Notice::Error(super::in_flight(name))));
        view.busy = None;
        bench.key(&mut view, KeyCode::Char('n'));
        assert!(view.composing());
        assert!(view.captures() && view.form_open());
        assert_eq!(
            view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
            Revealed::Refused
        );
        assert!(!view.restore_row("area:x", &bench.ctx()));
        assert!(view.composing(), "the modal stays");
    }

    /// MOD-39 review #1 (the Requirements tab's, ported): a stale answer moves the head, so the
    /// detail still on screen for the same row is re-read rather than left showing the old one.
    #[tokio::test]
    async fn a_stale_answer_rereads_the_detail_on_screen() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        bench.key(&mut view, KeyCode::Char('W'));
        bench.typed(&mut view, "ANA-2");
        bench.key(&mut view, KeyCode::Enter);
        bench.typed(&mut view, "R-ENT-1");
        bench.key(&mut view, KeyCode::Enter);
        let _ = bench.emit.take();

        let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
        bench.reply(
            &mut view,
            &StoreReply::RequirementsStale(Box::new(withdrawn)),
        );
        let sent = bench.emit.take();
        assert!(
            requests(&sent).iter().any(
                |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
            ),
            "{sent:?}"
        );
    }

    /// MOD-115 M3 RV3 repair (the Requirements tab's, ported): what the filter's field passes is
    /// resolved from the chord pressed, not the event delivered. With `field.line_down` on
    /// `ctrl-n` the shell delivers the canonical `Down`: a pressed `ctrl-n` passes on, a pressed
    /// `Down` is swallowed.
    #[tokio::test]
    async fn the_filter_resolves_what_its_field_passes_from_the_chord_pressed() {
        use crate::keys::KeyChord;
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        view.mode = Mode::Filter {
            field: TextField::new(),
        };
        let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
        let down = KeyEvent::from(KeyCode::Down);
        assert_eq!(
            view.on_key(down, &mut bench.ctx().with_pressed(down, chord("ctrl-n"))),
            Handled::Pass,
            "a pressed `ctrl-n` delivered as `Down` passes"
        );
        assert!(matches!(view.mode, Mode::Filter { .. }), "the filter stays");
        assert_eq!(
            view.on_key(down, &mut bench.ctx().with_pressed(down, chord("down"))),
            Handled::Consumed,
            "a pressed `Down` is swallowed"
        );
        assert!(matches!(view.mode, Mode::Filter { .. }), "the filter stays");
    }

    /// MOD-115 M2 §7 (the Requirements tab's, ported to D11): the fold is the tree's, so `Enter`
    /// on an area folds it with the detail (the tree) focused and passes with the list focused,
    /// whose fold is the workspace group's. A view verb acts whatever is focused.
    #[tokio::test]
    async fn the_fold_is_the_tree_s_and_a_view_verb_acts_anywhere() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        view.selected = Some(Row::Area(ids::AREA_ENT));
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Enter),
            Handled::Pass
        );
        assert!(view.fold.is_empty(), "no fold from the list");
        assert_eq!(
            bench.key_at(&mut view, PaneId::Detail, KeyCode::Enter),
            Handled::Consumed
        );
        assert!(!view.fold.is_empty(), "the tree's fold");
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('/')),
            Handled::Consumed
        );
        assert!(
            matches!(view.mode, Mode::Filter { .. }),
            "the filter opened"
        );
    }

    /// MOD-115 M3 MD-A, C6 (the Requirements tab's, ported): the cancel key of the filter, the
    /// forms and the withdraw is named through the keys, `Esc` under the compiled ones and the
    /// rebound chord otherwise.
    #[test]
    fn the_cancel_hints_name_a_rebound_field_key() {
        use crate::keys::load_str;
        let compiled = Keys::compiled();
        assert_eq!(
            compiled.hint(views::CAPTURE, super::FILTER_HINT),
            "Enter apply \u{b7} Esc clear"
        );
        assert_eq!(
            compiled.hint(views::REQUIREMENTS_FORM, super::FORM_HINT),
            "Tab field \u{b7} Ctrl+s save \u{b7} Esc cancel"
        );
        assert_eq!(
            compiled.hint(views::AREA_FORM, super::FORM_HINT),
            "Tab field \u{b7} Ctrl+s save \u{b7} Esc cancel"
        );
        let keys = load_str("version = 2\n[field]\ncancel = \"f7\"\nsubmit = \"ctrl-t\"\n")
            .expect("loads");
        assert_eq!(
            keys.hint(views::CAPTURE, super::FILTER_HINT),
            "Ctrl+t apply \u{b7} F7 clear"
        );
        assert_eq!(
            keys.hint(views::REQUIREMENTS_FORM, super::FORM_HINT),
            "Tab field \u{b7} Ctrl+s save \u{b7} F7 cancel"
        );
        assert_eq!(
            keys.hint(views::AREA_FORM, super::FORM_HINT),
            "Tab field \u{b7} Ctrl+s save \u{b7} F7 cancel"
        );
        assert_eq!(
            keys.hint(views::REQUIREMENTS_WITHDRAW, super::WITHDRAW_HINT),
            "Ctrl+t next \u{b7} F7 cancel"
        );
    }

    /// MOD-115 M2 §8 (the Requirements tab's, ported to D10): an open form keeps its text, so no
    /// row is restored over it and the cursor stays; a cursor that names no row restores nothing.
    #[tokio::test]
    async fn restore_moves_nothing_over_a_form_or_without_a_row() {
        let (snapshot, bench) = bench().await;
        let here = bench.view(snapshot.clone()).row_cursor().expect("a row");
        let mut view = bench.view(snapshot.clone());
        bench.key(&mut view, KeyCode::Char('j'));
        let at = view.selected;
        bench.key(&mut view, KeyCode::Char('a'));
        assert!(
            matches!(view.mode, Mode::NewArea(_)),
            "the area form is open"
        );
        assert!(!view.restore_row(&here, &bench.ctx()));
        assert_eq!(view.selected, at);

        let mut view = bench.view(snapshot);
        for nothing in ["", "nothing", "req:not-an-id:R-1"] {
            assert!(!view.restore_row(nothing, &bench.ctx()), "{nothing:?}");
        }
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    }

    /// The view drawn in a `width` x `height` area through `bench`'s ctx, as its rows.
    fn drawn(view: &RequirementsView, bench: &Bench, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("terminal");
        terminal
            .draw(|frame| view.render(frame, frame.area(), &bench.ctx()))
            .expect("the frame draws");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// MOD-115 M3, MOD-83 (the Requirements tab's, ported): every empty state of the sub-tab
    /// says what to do next.
    #[tokio::test]
    async fn every_empty_state_has_a_next_step() {
        let (snapshot, bench) = bench().await;
        // Nothing read yet: the tree says it waits.
        let text = drawn(&RequirementsView::default(), &bench, 60, 20);
        assert!(text.contains(super::NOT_READ), "{text}");
        assert!(text.contains(super::NOT_READ_NEXT), "{text}");

        // A refused first read: the refusal, and when it is read again.
        let refused = RequirementsView {
            unavailable: Some(DATABASE_UNREACHABLE.to_owned()),
            ..RequirementsView::default()
        };
        let text = drawn(&refused, &bench, 60, 20);
        assert!(text.contains(super::READ_AGAIN), "{text}");

        // A filter that hides every row: its clearing key.
        let mut view = bench.view(snapshot.clone());
        view.filter = "nothing like it".to_owned();
        let text = drawn(&view, &bench, 60, 20);
        assert!(text.contains(super::NOTHING_MATCHES), "{text}");
        assert!(text.contains("Esc clears the filter"), "{text}");

        // An owner with no area: the key that adds one.
        let mut bare = snapshot.clone();
        for entry in &mut bare.projects {
            entry.areas.clear();
            entry.requirements.clear();
        }
        let text = drawn(&bench.view(bare), &bench, 60, 20);
        assert!(text.contains(super::NO_AREAS), "{text}");
        assert!(text.contains("`a` adds one"), "{text}");

        // A workspace with no scope row: where its requirements are.
        let mut unscoped = snapshot;
        unscoped.workspace = None;
        let mut view = bench.view(unscoped);
        view.owner = Some(Owner::Workspace);
        let text = drawn(&view, &bench, 60, 20);
        assert!(text.contains(super::NO_SCOPE_ROW), "{text}");
        assert!(text.contains(super::NO_SCOPE_ROW_NEXT), "{text}");
    }

    /// The filter's hint names a rebound submit key.
    #[tokio::test]
    async fn the_filter_hint_names_a_rebound_submit_key() {
        use crate::keys::load_str;
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        view.mode = Mode::Filter {
            field: TextField::new(),
        };
        let theme = Theme::default();
        let text = |keys: &Keys| {
            view.keys_line(keys, &theme)
                .map(|line| line.to_string())
                .unwrap_or_default()
        };
        assert_eq!(text(Keys::compiled()), "Enter apply \u{b7} Esc clear");
        let keys = load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n").expect("loads");
        assert_eq!(text(&keys), "Ctrl+t apply \u{b7} Esc clear");
    }

    /// The Browse hint leads with the other view (MOD-118 M2 D8), then the writes, then `go to`,
    /// `filter` and the motion.
    #[tokio::test]
    async fn the_browse_hint_leads_with_the_view_then_the_writes() {
        let (snapshot, bench) = bench().await;
        let view = bench.view(snapshot);
        let line = view
            .keys_line(Keys::compiled(), &Theme::default())
            .expect("bound")
            .to_string();
        assert_eq!(
            line,
            "v graph \u{b7} a area \u{b7} N new \u{b7} e amend \u{b7} W withdraw \u{b7} Enter go to \u{b7} / filter \u{b7} j/k move \u{b7} h/l sub-tab"
        );
    }

    /// The priority field's hint and the withdraw form's name the keys in force.
    #[test]
    fn the_priority_and_withdraw_hints_name_the_keys_in_force() {
        let compiled = Keys::compiled();
        assert_eq!(
            compiled.hint(views::REQUIREMENTS_FORM, super::PRIORITY_HINT),
            "m/l priority"
        );
        assert_eq!(
            compiled.hint(views::REQUIREMENTS_WITHDRAW, super::WITHDRAW_HINT),
            "Enter next \u{b7} Esc cancel"
        );
    }

    // ---- MOD-118 M2: the graph view ----------------------------------------------------------

    /// `agy`'s `↳ FIX-1` row under `R-DRV-1.1`.
    const FIX_1_ROW: Row = Row::Covering {
        requirement: ids::REQ_DRV_1_1,
        item: ids::AGY_FIX_1,
        kind: htui_core::model::CitationKind::Addresses,
    };

    /// A view on `agy`'s entry with `row` selected.
    fn agy_view(bench: &Bench, snapshot: RequirementsSnapshot, row: Row) -> RequirementsView {
        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Project(ids::PROJECT_AGY));
        view.selected = Some(row);
        view
    }

    /// The requirements whose detail `actions` asked for.
    fn details(actions: &[Action]) -> Vec<RequirementId> {
        requests(actions)
            .into_iter()
            .filter_map(|request| match request {
                StoreRequest::RequirementDetail(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// D5: `v` turns to the graph and back without moving the cursor, a `↳` row included (not
    /// moved onto its item's first citation), with either pane focused.
    #[tokio::test]
    async fn v_toggles_and_keeps_the_cursor_both_ways() {
        let (snapshot, bench) = bench().await;
        let mut view = agy_view(&bench, snapshot, FIX_1_ROW);
        assert_eq!(bench.key(&mut view, KeyCode::Char('v')), Handled::Consumed);
        assert_eq!(view.view, View::Graph);
        assert_eq!(view.selected, Some(FIX_1_ROW));
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('v')),
            Handled::Consumed,
            "taken with the list focused too"
        );
        assert_eq!(view.view, View::Tree);
        assert_eq!(view.selected, Some(FIX_1_ROW));
        assert!(
            bench.emit.take().is_empty(),
            "the same anchor: nothing read"
        );
    }

    /// D5: an area cursor is put on its first requirement's node on the way into the graph, so
    /// the write keys act on what is highlighted; its detail is read.
    #[tokio::test]
    async fn an_area_cursor_lands_on_its_first_requirement_in_the_graph() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot.clone());
        view.selected = Some(Row::Area(ids::AREA_STO));
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
        assert_eq!(details(&bench.emit.take()), [ids::REQ_STO_1]);

        let mut view = agy_view(&bench, snapshot, Row::Area(ids::AREA_DRV));
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1)));
    }

    /// D6: `j`/`k`/`g`/`G` walk the nodes in the tree's order, clamped; each lands on the node's
    /// first row, and only a new card requirement asks for its detail. With the list focused
    /// they pass.
    #[tokio::test]
    async fn j_and_k_walk_the_nodes_in_tree_order() {
        use super::graph::GraphNode;
        let (snapshot, bench) = bench().await;
        let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
        bench.key(&mut view, KeyCode::Char('v'));
        let _ = bench.emit.take();
        let node = |view: &RequirementsView| view.selected.and_then(GraphNode::of);
        let walk = [
            // R1 F2: the `W-PLT-1` card's detail is its own.
            (GraphNode::Requirement(ids::REQ_PLT_1), Some(ids::REQ_PLT_1)),
            (
                GraphNode::Requirement(ids::REQ_DRV_1_1),
                Some(ids::REQ_DRV_1_1),
            ),
            (GraphNode::Item(ids::AGY_FIX_1), None),
            (
                GraphNode::Requirement(ids::REQ_DRV_1_2),
                Some(ids::REQ_DRV_1_2),
            ),
            (GraphNode::Requirement(ids::REQ_DRV_1_2), None),
        ];
        for (expected, read) in walk {
            assert_eq!(bench.key(&mut view, KeyCode::Char('j')), Handled::Consumed);
            assert_eq!(node(&view), Some(expected));
            assert_eq!(
                details(&bench.emit.take()),
                read.into_iter().collect::<Vec<_>>()
            );
        }
        assert_eq!(
            view.selected,
            Some(Row::Requirement(ids::REQ_DRV_1_2)),
            "the node's first row"
        );
        bench.key(&mut view, KeyCode::Char('k'));
        assert_eq!(node(&view), Some(GraphNode::Item(ids::AGY_FIX_1)));
        assert_eq!(view.selected, Some(FIX_1_ROW));
        bench.key(&mut view, KeyCode::Char('g'));
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1)));
        bench.key(&mut view, KeyCode::Char('G'));
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
        assert_eq!(
            bench.key_at(&mut view, PaneId::List, KeyCode::Char('k')),
            Handled::Pass,
            "the list's"
        );
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));
    }

    /// D7: `Enter` on a node does what its row does in the tree: an item reveals it, another
    /// owner's requirement and an outside parent reveal the requirement; on the owner's own
    /// requirement it is taken and nothing folds.
    #[tokio::test]
    async fn enter_on_a_graph_node_goes_where_its_row_does() {
        let (snapshot, bench) = bench().await;
        let from = Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        };
        let cases = [
            (
                FIX_1_ROW,
                RevealTarget::Item {
                    id: ids::AGY_FIX_1,
                    key: "FIX-1".to_owned(),
                },
            ),
            (
                from,
                RevealTarget::Requirement {
                    id: ids::REQ_PLT_1,
                    key: "W-PLT-1".to_owned(),
                },
            ),
        ];
        for (row, target) in cases {
            let mut view = agy_view(&bench, snapshot.clone(), row);
            bench.key(&mut view, KeyCode::Char('v'));
            assert_eq!(view.selected, Some(row));
            // R1 F2: the `W-PLT-1` card's detail is read on the way in.
            let _ = bench.emit.take();
            assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
            let actions = bench.emit.take();
            assert!(
                matches!(actions.as_slice(), [Action::Reveal(got)] if *got == target),
                "{row:?}: {actions:?}"
            );
        }

        // R1 F6: W-PLT-1 as another workspace's parent, revealed all the same.
        let mut view = agy_view(&bench, with_outside_plt_1(snapshot.clone()), from);
        bench.key(&mut view, KeyCode::Char('v'));
        let _ = bench.emit.take();
        assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
        let actions = bench.emit.take();
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Reveal(RevealTarget::Requirement { id, .. })] if *id == ids::REQ_PLT_1
            ),
            "{actions:?}"
        );

        // OQ2: the owner's own requirement (with children, so the tree would fold it).
        let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
        bench.key(&mut view, KeyCode::Char('v'));
        let _ = bench.emit.take();
        assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);
        assert!(view.fold.is_empty(), "nothing folds from the graph");
        assert!(bench.emit.take().is_empty());
    }

    /// D5: a node the tree's folds hide is walked onto in the graph; back in the tree its row is
    /// unfolded into view.
    #[tokio::test]
    async fn a_node_hidden_by_a_fold_is_unfolded_back_in_the_tree() {
        let (snapshot, bench) = bench().await;
        let mut view = agy_view(&bench, snapshot, Row::Requirement(ids::REQ_DRV_1));
        view.fold.toggle_requirement(ids::REQ_DRV_1);
        assert!(!view.rows().contains(&FIX_1_ROW), "folded away");
        bench.key(&mut view, KeyCode::Char('v'));
        for _ in 0..3 {
            bench.key(&mut view, KeyCode::Char('j'));
        }
        assert_eq!(view.selected, Some(FIX_1_ROW));
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.view, View::Tree);
        assert_eq!(view.selected, Some(FIX_1_ROW));
        assert!(
            view.rows().contains(&FIX_1_ROW),
            "unfolded: {:?}",
            view.rows()
        );
    }

    /// D9: the view is kept across another owner and another workspace.
    #[tokio::test]
    async fn the_view_survives_another_workspace() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.view, View::Graph);
        assert!(!view.show(
            &bench.summary,
            Owner::Project(ids::PROJECT_AGY),
            &bench.ctx()
        ));
        assert_eq!(view.view, View::Graph, "another owner");
        let mut graphics = bench.summary.clone();
        graphics.workspace_id = ids::WORKSPACE_GRAPHICS;
        graphics.slug = "graphics".to_owned();
        assert!(view.show(&graphics, Owner::Workspace, &bench.ctx()));
        assert!(view.snapshot.is_none(), "another workspace is read afresh");
        assert_eq!(view.view, View::Graph, "another workspace");
    }

    /// D9: the row part names the graph (`graph|<row>`, `graph` with no row) and a restore takes
    /// the view back with the row; a tree cursor puts the tree back.
    #[tokio::test]
    async fn the_row_cursor_names_the_view_and_restores_it() {
        let (snapshot, bench) = bench().await;
        let mut graph = agy_view(&bench, snapshot.clone(), FIX_1_ROW);
        bench.key(&mut graph, KeyCode::Char('v'));
        let here = graph.row_cursor().expect("a row");
        assert_eq!(here, format!("graph|{}", FIX_1_ROW.cursor(None)));

        let mut fresh = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
        assert!(fresh.restore_row(&here, &bench.ctx()));
        assert_eq!(fresh.view, View::Graph);
        assert_eq!(fresh.selected, Some(FIX_1_ROW));

        let tree = Row::Requirement(ids::REQ_DRV_1_2).cursor(Some(&snapshot));
        assert!(fresh.restore_row(&tree, &bench.ctx()));
        assert_eq!(fresh.view, View::Tree, "a tree cursor puts the tree back");
        assert_eq!(fresh.selected, Some(Row::Requirement(ids::REQ_DRV_1_2)));

        let mut bare = bench.view(snapshot.clone());
        assert!(bare.restore_row("graph", &bench.ctx()));
        assert_eq!(bare.view, View::Graph);
        assert_eq!(
            bare.selected,
            Some(Row::Requirement(ids::REQ_ENT_1)),
            "the cursor stays"
        );
        bare.selected = None;
        assert_eq!(bare.row_cursor().as_deref(), Some("graph"));

        // Before the read the view is set and the row waits for it.
        let mut unread = bench.view(snapshot.clone());
        unread.snapshot = None;
        assert!(unread.restore_row(&here, &bench.ctx()));
        assert_eq!(unread.view, View::Graph);
        unread.owner = Some(Owner::Project(ids::PROJECT_AGY));
        bench.reply(
            &mut unread,
            &StoreReply::Requirements(Box::new(snapshot.clone())),
        );
        assert_eq!(unread.view, View::Graph);
        assert_eq!(unread.selected, Some(FIX_1_ROW));

        let mut view = bench.view(snapshot);
        for nothing in ["graph|nothing", "graphs", "graph|"] {
            assert!(!view.restore_row(nothing, &bench.ctx()), "{nothing:?}");
            assert_eq!(view.view, View::Tree, "{nothing:?} moves nothing");
        }
    }

    /// D8: the hint row leads with the other view's word, before the writes.
    #[tokio::test]
    async fn the_hint_names_the_other_view() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        let line = |view: &RequirementsView| {
            view.keys_line(Keys::compiled(), &Theme::default())
                .expect("bound")
                .to_string()
        };
        assert!(
            line(&view).starts_with("v graph \u{b7} a area"),
            "{}",
            line(&view)
        );
        bench.key(&mut view, KeyCode::Char('v'));
        assert!(
            line(&view).starts_with("v tree \u{b7} a area"),
            "{}",
            line(&view)
        );
    }

    /// `v` in the filter is a letter of the filter, not the toggle.
    #[tokio::test]
    async fn v_in_the_filter_is_typed() {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('/'));
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.filter, "v");
        assert_eq!(view.view, View::Tree);
    }

    /// D10: an owner with areas but no requirement draws no graph and says how to see the tree.
    #[tokio::test]
    async fn a_graph_with_nothing_to_draw_names_the_tree_key() {
        let (snapshot, bench) = bench().await;
        let mut bare = snapshot;
        for entry in &mut bare.projects {
            entry.requirements.clear();
        }
        let mut view = bench.view(bare);
        view.selected = None;
        bench.key(&mut view, KeyCode::Char('v'));
        let text = drawn(&view, &bench, 60, 20);
        assert!(text.contains(super::NOTHING_TO_DRAW), "{text}");
        assert!(text.contains("`v` shows the tree"), "{text}");
    }

    /// The demo's detail of `id`, as the worker answers it.
    async fn detail_reply(id: RequirementId) -> StoreReply {
        StoreReply::RequirementDetail(Box::new(
            requirements::detail(&Backend::memory(MemStore::demo()), id)
                .await
                .expect("a demo requirement"),
        ))
    }

    /// `W-PLT-1` as a parent of another workspace's (Graphics'), the rest as the demo has it.
    fn with_outside_plt_1(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
        let scope_row = snapshot.workspace.take().expect("Platform's scope row");
        let parent = scope_row
            .requirements
            .iter()
            .find(|row| row.id == ids::REQ_PLT_1)
            .expect("W-PLT-1")
            .clone();
        snapshot.outside.push(parent);
        snapshot.outside_owners.insert(
            ids::REQ_PLT_1,
            (ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()),
        );
        snapshot
    }

    /// R1 F2 (D5): in the graph a link card's detail is the card's own requirement, either
    /// direction: agy's `W-PLT-1` card (its `↑ from` row) reads `W-PLT-1`, the workspace's
    /// `R-DRV-1` card (its `⇢` row) reads `R-DRV-1`; `v` turns the detail with the card.
    #[tokio::test]
    async fn a_link_card_s_detail_is_the_card_s_requirement() {
        let (snapshot, bench) = bench().await;
        let from = Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        };
        let mut view = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
        bench.key(&mut view, KeyCode::Char('v'));
        let _ = bench.emit.take();
        bench.key(&mut view, KeyCode::Char('j'));
        assert_eq!(view.selected, Some(from));
        assert_eq!(details(&bench.emit.take()), [ids::REQ_PLT_1]);
        bench.reply(&mut view, &detail_reply(ids::REQ_PLT_1).await);
        assert_eq!(
            view.detail.as_ref().map(|detail| detail.requirement.id),
            Some(ids::REQ_PLT_1),
            "the card's detail is kept"
        );
        let text = drawn(&view, &bench, 60, 40);
        assert!(text.contains("\u{2500} W-PLT-1 \u{2500}"), "{text}");
        bench.key(&mut view, KeyCode::Char('k'));
        assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);

        let mut view = bench.view(snapshot.clone());
        view.owner = Some(Owner::Workspace);
        view.selected = Some(Row::Requirement(ids::REQ_PLT_1));
        bench.key(&mut view, KeyCode::Char('v'));
        let _ = bench.emit.take();
        bench.key(&mut view, KeyCode::Char('j'));
        assert_eq!(
            view.selected,
            Some(Row::Split {
                parent: ids::REQ_PLT_1,
                child: ids::REQ_DRV_1
            })
        );
        assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);
        bench.reply(&mut view, &detail_reply(ids::REQ_DRV_1).await);
        assert_eq!(
            view.detail.as_ref().map(|detail| detail.requirement.id),
            Some(ids::REQ_DRV_1)
        );

        // `v` on the `↑ from` row: the graph reads the card's, the tree the row's anchor again.
        let mut view = agy_view(&bench, snapshot, from);
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(from));
        assert_eq!(details(&bench.emit.take()), [ids::REQ_PLT_1]);
        bench.key(&mut view, KeyCode::Char('v'));
        assert_eq!(view.selected, Some(from));
        assert_eq!(details(&bench.emit.take()), [ids::REQ_DRV_1]);
    }

    /// R1 F2: the tree keeps M1's anchor on its link rows: the `↑ from` and `⇢` rows read
    /// nothing new, their detail is the anchor's, and the writes act on the anchor.
    #[tokio::test]
    async fn the_tree_s_link_rows_keep_their_anchor() {
        let (snapshot, bench) = bench().await;
        let mut view = agy_view(&bench, snapshot.clone(), Row::Requirement(ids::REQ_DRV_1));
        bench.key(&mut view, KeyCode::Char('j'));
        assert!(matches!(view.selected, Some(Row::From { .. })));
        assert!(details(&bench.emit.take()).is_empty(), "the same anchor");
        bench.reply(&mut view, &detail_reply(ids::REQ_PLT_1).await);
        assert!(view.detail.is_none(), "not the row's anchor");
        bench.key(&mut view, KeyCode::Char('e'));
        assert!(
            matches!(&view.mode, Mode::Requirement(form) if matches!(form.target, super::FormTarget::Amend { id, .. } if id == ids::REQ_DRV_1)),
            "the anchor's amend: {:?}",
            view.mode
        );

        let mut view = bench.view(snapshot);
        view.owner = Some(Owner::Workspace);
        view.selected = Some(Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1,
        });
        bench.key(&mut view, KeyCode::Char('W'));
        assert!(
            matches!(&view.mode, Mode::Withdraw(form) if form.id() == ids::REQ_PLT_1),
            "the anchor's withdraw: {:?}",
            view.mode
        );
    }

    /// R1 F2 (D5): `e`, `W` and `n` on another owner's card (or another workspace's) are refused
    /// with a notice naming whose it is, and nothing is sent; on the owner's own card and an
    /// item card they act as before, and `a` is unchanged.
    #[tokio::test]
    async fn writes_on_another_owner_s_card_are_refused() {
        let (snapshot, bench) = bench().await;
        let from = Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        };
        let split = Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1,
        };
        let cases = [
            (
                snapshot.clone(),
                Owner::Project(ids::PROJECT_AGY),
                from,
                "@platform",
            ),
            (snapshot.clone(), Owner::Workspace, split, "agy"),
            (
                with_outside_plt_1(snapshot.clone()),
                Owner::Project(ids::PROJECT_AGY),
                from,
                "another workspace",
            ),
        ];
        for (snapshot, owner, row, whose) in cases {
            let mut view = bench.view(snapshot);
            view.owner = Some(owner);
            view.selected = Some(row);
            bench.key(&mut view, KeyCode::Char('v'));
            assert_eq!(view.selected, Some(row));
            let _ = bench.emit.take();
            for code in ['e', 'W', 'n'] {
                assert_eq!(bench.key(&mut view, KeyCode::Char(code)), Handled::Consumed);
                let actions = bench.emit.take();
                assert!(actions.is_empty(), "`{code}` on {whose}'s: {actions:?}");
                assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
                assert_eq!(
                    view.notice,
                    Some(Notice::Info(format!(
                        "that requirement is {whose}'s: Enter goes there"
                    ))),
                    "`{code}` on {whose}'s"
                );
            }
            bench.key(&mut view, KeyCode::Char('a'));
            assert!(matches!(view.mode, Mode::NewArea(_)), "`a` is unchanged");
        }

        // The owner's own card, and an item card (its covered requirement's, as before).
        for (row, id) in [
            (Row::Requirement(ids::REQ_DRV_1), ids::REQ_DRV_1),
            (FIX_1_ROW, ids::REQ_DRV_1_1),
        ] {
            let mut view = agy_view(&bench, snapshot.clone(), row);
            bench.key(&mut view, KeyCode::Char('v'));
            bench.key(&mut view, KeyCode::Char('e'));
            assert!(
                matches!(&view.mode, Mode::Requirement(form) if matches!(form.target, super::FormTarget::Amend { id: got, .. } if got == id)),
                "{row:?}: {:?}",
                view.mode
            );
        }
    }

    /// R1 F2: a rebound `Enter` is named by the refusal; with none bound it says whose alone.
    #[tokio::test]
    async fn the_refusal_names_the_key_that_goes_there() {
        let (snapshot, mut bench) = bench().await;
        let from = Row::From {
            child: ids::REQ_DRV_1,
            parent: ids::REQ_PLT_1,
        };
        bench.keys =
            crate::keys::load_str("version = 1\n[requirements]\nopen = \"f3\"\n").expect("loads");
        let open = bench.keys.label(
            views::WORKSPACES_REQUIREMENTS,
            crate::keys::Act::RequirementsOpen,
        );
        assert_eq!(open.as_deref(), Some("F3"));
        let mut view = agy_view(&bench, snapshot.clone(), from);
        bench.key(&mut view, KeyCode::Char('v'));
        bench.key(&mut view, KeyCode::Char('e'));
        assert_eq!(
            view.notice,
            Some(Notice::Info(
                "that requirement is @platform's: F3 goes there".to_owned()
            ))
        );

        bench.keys =
            crate::keys::load_str("version = 1\n[requirements]\nopen = []\n").expect("loads");
        let mut view = agy_view(&bench, snapshot, from);
        bench.key(&mut view, KeyCode::Char('v'));
        bench.key(&mut view, KeyCode::Char('e'));
        assert_eq!(
            view.notice,
            Some(Notice::Info("that requirement is @platform's".to_owned()))
        );
    }

    /// R1 L6: a restore whose row the read no longer holds moves neither the view nor the
    /// cursor; a bare `graph` ends the filter's typing as a row restore does.
    #[tokio::test]
    async fn a_failed_restore_keeps_the_view_and_a_bare_graph_ends_the_filter_typing() {
        let (snapshot, bench) = bench().await;
        let gone = Row::Split {
            parent: ids::REQ_ENT_1,
            child: ids::REQ_DRV_1_2,
        };
        let cursor = format!("graph|{}", gone.cursor(None));
        let mut view = bench.view(snapshot.clone());
        let at = view.selected;
        assert!(!view.restore_row(&cursor, &bench.ctx()));
        assert_eq!(view.view, View::Tree, "the view stays");
        assert_eq!(view.selected, at, "the cursor stays");

        let mut view = bench.view(snapshot);
        bench.key(&mut view, KeyCode::Char('/'));
        bench.typed(&mut view, "STO");
        assert!(matches!(view.mode, Mode::Filter { .. }));
        assert!(view.restore_row("graph", &bench.ctx()));
        assert_eq!(view.view, View::Graph);
        assert!(matches!(view.mode, Mode::Browse), "the typing ended");
        assert_eq!(view.filter, "STO", "the filter stays applied");
    }

    /// MOD-118 M4 D13, D14, D15: the requirement drafts on the sub-tab: the reveal, the reviews
    /// by operation, the accept and the reject, and what a decision leaves behind.
    mod drafts {
        use super::{
            Bench, bench, draft_id, errors, requests, review_of, with_drafts, with_withdraw_draft,
        };
        use crate::app::{Action, Handled, RevealTarget};
        use crate::requirements::{DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, RequirementsSnapshot};
        use crate::store_worker::{StoreReply, StoreRequest};
        use crate::ui::tabs::workspaces::requirements::forms::{
            FormFocus, FormTarget, WithdrawForm,
        };
        use crate::ui::tabs::workspaces::requirements::tree::Row;
        use crate::ui::tabs::workspaces::requirements::{
            Mode, Notice, RequirementsView, draft_is_stale,
        };
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use htui_core::fixtures::ids;
        use htui_core::model::{
            DraftStatus, Priority, RequirementDraftText, RequirementState, Scope,
        };
        use htui_core::store::{StoreError, draft_decided, requirement_draft_stale};

        /// `ctrl-<c>`.
        fn ctrl(bench: &Bench, view: &mut RequirementsView, c: char) {
            view.on_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
                &mut bench.ctx(),
            );
        }

        /// A bench and a view on the snapshot holding drafts 7 (a split), 8 (an amend of R-ENT-1),
        /// 9 (a new in agy's DRV) and 10 (a withdraw of R-STO-1).
        async fn drafted() -> (RequirementsSnapshot, Bench, RequirementsView) {
            let (snapshot, bench) = bench().await;
            let snapshot = with_withdraw_draft(with_drafts(snapshot));
            let view = bench.view(snapshot.clone());
            (snapshot, bench, view)
        }

        /// The review of draft `at` asked for and answered, as the tab's reveal does.
        fn reviewed(
            snapshot: &RequirementsSnapshot,
            bench: &Bench,
            view: &mut RequirementsView,
            at: u128,
        ) {
            let draft = snapshot
                .drafts
                .iter()
                .find(|d| d.id == draft_id(at))
                .expect("held");
            view.review_draft(draft.reference(), &bench.ctx());
            let sent = bench.emit.take();
            assert!(
                matches!(
                    requests(&sent)[..],
                    [StoreRequest::RequirementDraftReview { draft: asked, .. }] if *asked == draft.id
                ),
                "{sent:?}"
            );
            bench.reply(
                view,
                &StoreReply::RequirementDraftReview(Box::new(review_of(snapshot, at))),
            );
        }

        /// The one request the last key sent.
        fn sent_one(bench: &Bench) -> StoreRequest {
            let sent = bench.emit.take();
            match requests(&sent)[..] {
                [request] => request.clone(),
                ref other => panic!("one request went out: {other:?} of {sent:?}"),
            }
        }

        #[tokio::test]
        async fn enter_on_a_draft_row_reveals_it_as_the_waiting_list_does() {
            let (_, bench, mut view) = drafted().await;
            view.selected = Some(Row::Draft(draft_id(8)));

            assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);

            let actions = bench.emit.take();
            let [Action::Reveal(RevealTarget::RequirementDraft { draft, key })] = &actions[..]
            else {
                panic!("the reveal went out: {actions:?}")
            };
            assert_eq!((draft.number, key.as_str()), (8, "draft:8"));
            assert_eq!(draft.id, draft_id(8));
            assert!(
                matches!(view.mode, Mode::Browse),
                "opened by the answer, not by the key"
            );
        }

        #[tokio::test]
        async fn only_the_asked_for_review_opens() {
            let (snapshot, bench, mut view) = drafted().await;
            let asked = snapshot.drafts[1].reference();
            view.review_draft(asked, &bench.ctx());
            let _ = bench.emit.take();

            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 7))),
            );
            assert!(
                !view.composing() && matches!(view.mode, Mode::Browse),
                "another draft's"
            );

            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
            );
            assert!(matches!(view.mode, Mode::Requirement(_)));
            // And an answer nobody asked for, after it, opens nothing.
            bench.key(&mut view, KeyCode::Esc);
            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
            );
            assert!(matches!(view.mode, Mode::Browse));
        }

        /// A new or a split opens M3's modal on its review, with nothing sent and nothing to
        /// describe.
        #[tokio::test]
        async fn a_new_or_split_draft_opens_the_modal() {
            let (snapshot, bench, mut view) = drafted().await;
            for at in [7, 9] {
                reviewed(&snapshot, &bench, &mut view, at);
                assert!(view.composing(), "draft {at}");
                assert_eq!(
                    view.compose.as_ref().and_then(|modal| modal.draft_ref()),
                    Some(
                        snapshot
                            .drafts
                            .iter()
                            .find(|d| d.id == draft_id(at))
                            .expect("held")
                            .reference()
                    )
                );
                assert!(bench.emit.take().is_empty(), "opening sends nothing");
                bench.key(&mut view, KeyCode::Esc);
                assert!(!view.composing(), "`Esc` closes it");
                assert!(
                    bench.emit.take().is_empty(),
                    "and sends nothing: the draft stays pending"
                );
            }
        }

        #[tokio::test]
        async fn an_amend_draft_form_is_prefilled_from_the_head_overlaid_with_the_draft() {
            let (snapshot, bench, mut view) = drafted().await;

            reviewed(&snapshot, &bench, &mut view, 8);

            let Mode::Requirement(form) = &view.mode else {
                panic!("the amend form opened: {:?}", view.mode)
            };
            let FormTarget::AmendDraft {
                note,
                id,
                key,
                expected_version,
            } = &form.target
            else {
                panic!("a draft's form: {:?}", form.target)
            };
            assert_eq!(
                (note.draft.number, note.proposer.as_str()),
                (8, "agy:FIX-1")
            );
            assert_eq!(
                (*id, key.as_str(), *expected_version),
                (ids::REQ_ENT_1, "R-ENT-1", 2)
            );
            // The draft changes the body and the priority; the rationale is the head's.
            assert_eq!(form.body.text(), "A tighter body.");
            assert_eq!(form.rationale.text(), "Keys are what people type.");
            assert_eq!(form.priority, Priority::Later);
            assert_eq!(form.focus, FormFocus::Body);
            assert_eq!(view.notice, None, "the head has not moved");
            // The row's owner is selected behind the form, and the tab told to select its entry.
            assert_eq!(view.selected, Some(Row::Draft(draft_id(8))));
            assert_eq!(
                view.take_landed(),
                Some(super::Owner::Project(ids::PROJECT_HTUI))
            );
        }

        #[tokio::test]
        async fn an_amend_draft_save_sends_accept_without_a_deciding_key() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            // No deciding field to cycle to: Tab goes Body, Rationale, Priority, Body.
            for _ in 0..3 {
                bench.key(&mut view, KeyCode::Tab);
            }
            let Mode::Requirement(form) = &view.mode else {
                panic!("{:?}", view.mode)
            };
            assert_eq!(form.focus, FormFocus::Body, "three fields only");
            bench.key(&mut view, KeyCode::End);
            bench.typed(&mut view, " More.");

            super::save(&bench, &mut view);

            let StoreRequest::AcceptRequirementDraft {
                scope,
                draft,
                texts,
            } = sent_one(&bench)
            else {
                panic!("the accept went out")
            };
            assert_eq!(scope, bench.scope);
            assert_eq!(draft, draft_id(8));
            assert_eq!(
                texts,
                [RequirementDraftText {
                    position: 0,
                    body: "A tighter body. More.".to_owned(),
                    rationale: "Keys are what people type.".to_owned(),
                    priority: Priority::Later,
                }]
            );
            assert_eq!(view.busy, Some(DRAFT_ACCEPT_NAME));
        }

        #[tokio::test]
        async fn a_blank_body_is_refused_before_the_accept_is_sent() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            let Mode::Requirement(form) = &mut view.mode else {
                panic!("{:?}", view.mode)
            };
            form.body = crate::ui::TextArea::with_text("  ");

            super::save(&bench, &mut view);

            assert!(requests(&bench.emit.take()).is_empty());
            assert_eq!(
                view.notice,
                Some(Notice::Error(crate::requirements::BLANK_BODY.to_owned()))
            );
        }

        #[tokio::test]
        async fn a_withdraw_draft_skips_the_deciding_key() {
            let (snapshot, bench, mut view) = drafted().await;

            reviewed(&snapshot, &bench, &mut view, 10);

            let Mode::Withdraw(form) = &view.mode else {
                panic!("the withdraw form opened: {:?}", view.mode)
            };
            assert!(
                matches!(form, WithdrawForm::Typed { .. }),
                "straight to the typed key"
            );
            assert_eq!(form.key(), "R-STO-1");
            assert_eq!(form.draft().map(|note| note.draft.number), Some(10));
            // The wrong key is refused as ever.
            bench.typed(&mut view, "R-STO-2");
            bench.key(&mut view, KeyCode::Enter);
            assert!(requests(&bench.emit.take()).is_empty());
            assert_eq!(
                view.notice,
                Some(Notice::Error(
                    super::super::NOT_THE_REQUIREMENT_KEY.to_owned()
                ))
            );
            // The right one accepts, with no text and no deciding key.
            bench.typed(&mut view, "R-STO-1");
            bench.key(&mut view, KeyCode::Enter);
            let StoreRequest::AcceptRequirementDraft { draft, texts, .. } = sent_one(&bench) else {
                panic!("the accept went out")
            };
            assert_eq!((draft, texts), (draft_id(10), Vec::new()));
            assert_eq!(view.busy, Some(DRAFT_ACCEPT_NAME));
        }

        /// The head moved on since the draft was proposed: the review says so, and `ctrl-s` still
        /// sends: the store's refusal lands in the notice, the form keeping its text.
        #[tokio::test]
        async fn a_stale_accept_lands_in_the_notice() {
            let (snapshot, bench, mut view) = drafted().await;
            let mut review = review_of(&snapshot, 8);
            review.stale = true;
            review.target.as_mut().expect("a target").version = 3;
            let draft = snapshot.drafts[1].reference();
            view.review_draft(draft, &bench.ctx());
            let _ = bench.emit.take();
            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftReview(Box::new(review)),
            );
            assert_eq!(
                view.notice,
                Some(Notice::Error(draft_is_stale("R-ENT-1", 3, 2))),
                "{}",
                draft_is_stale("R-ENT-1", 3, 2)
            );
            assert_eq!(
                draft_is_stale("R-ENT-1", 3, 2),
                "R-ENT-1 is at version 3 now; this draft is against 2: reject it, or ask for a \
                 new one"
            );

            super::save(&bench, &mut view);
            let _ = sent_one(&bench);
            let said =
                StoreError::Constraint(requirement_draft_stale(draft, "R-ENT-1", 2, 3)).to_string();
            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: DRAFT_ACCEPT_NAME,
                    message: said.clone(),
                },
            );

            assert_eq!(view.notice, Some(Notice::Error(said)));
            assert_eq!(view.busy, None);
            let Mode::Requirement(form) = &view.mode else {
                panic!("the form stays: {:?}", view.mode)
            };
            assert_eq!(form.body.text(), "A tighter body.", "its text is kept");
        }

        #[tokio::test]
        async fn ctrl_r_rejects_a_draft_in_either_form_and_a_requirement_s_own_declines_it() {
            let (snapshot, bench, mut view) = drafted().await;
            for at in [8, 10] {
                reviewed(&snapshot, &bench, &mut view, at);
                ctrl(&bench, &mut view, 'r');
                let StoreRequest::RejectRequirementDraft { scope, draft } = sent_one(&bench) else {
                    panic!("the reject went out for draft {at}")
                };
                assert_eq!((scope, draft), (bench.scope.clone(), draft_id(at)));
                assert_eq!(view.busy, Some(DRAFT_REJECT_NAME));
                // Busy: another reject says so, as the modal does, and sends nothing.
                ctrl(&bench, &mut view, 'r');
                assert!(requests(&bench.emit.take()).is_empty());
                assert_eq!(
                    view.notice,
                    Some(Notice::Error(super::super::in_flight(DRAFT_REJECT_NAME))),
                    "draft {at}"
                );
                assert_eq!(view.busy, Some(DRAFT_REJECT_NAME), "still the first");
                view.busy = None;
                bench.key(&mut view, KeyCode::Esc);
                assert!(matches!(view.mode, Mode::Browse), "draft {at}");
                let _ = bench.emit.take();
            }

            // `e` on a requirement: no draft behind the form, so the key does nothing.
            view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
            bench.key(&mut view, KeyCode::Char('e'));
            assert!(matches!(view.mode, Mode::Requirement(_)));
            ctrl(&bench, &mut view, 'r');
            assert!(
                bench.emit.take().is_empty(),
                "an amend of a requirement itself"
            );
            assert!(view.busy.is_none());
            assert!(!view.offers(crate::keys::Act::DraftReject));
        }

        #[tokio::test]
        async fn the_reject_key_is_offered_while_a_draft_is_under_review() {
            let (snapshot, bench, mut view) = drafted().await;
            assert!(!view.offers(crate::keys::Act::DraftReject));
            reviewed(&snapshot, &bench, &mut view, 8);
            assert!(view.offers(crate::keys::Act::DraftReject));
            assert!(
                !view.offers(crate::keys::Act::FormSave),
                "only the reject is situational"
            );
            bench.key(&mut view, KeyCode::Esc);
            reviewed(&snapshot, &bench, &mut view, 7);
            assert!(
                view.offers(crate::keys::Act::DraftReject),
                "the modal's too"
            );
            // Closed, and the key is no one's again.
            bench.key(&mut view, KeyCode::Esc);
            assert!(!view.offers(crate::keys::Act::DraftReject));
        }

        /// The form's hint row names the accept and the reject keys.
        #[tokio::test]
        async fn the_draft_form_hints_accept_and_reject() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            let line = view
                .keys_line(&bench.keys, &bench.theme)
                .expect("a hint")
                .to_string();
            assert!(
                line.contains("Ctrl+s accept") && line.contains("Ctrl+r reject"),
                "{line}"
            );
            bench.key(&mut view, KeyCode::Esc);
            reviewed(&snapshot, &bench, &mut view, 10);
            let line = view
                .keys_line(&bench.keys, &bench.theme)
                .expect("a hint")
                .to_string();
            assert!(
                line.contains("Enter accept") && line.contains("Ctrl+r reject"),
                "{line}"
            );
        }

        /// A decision closes the review, takes the re-read, says so on the status line and the
        /// pane, and asks for the waiting list again; an accept lands on what it wrote.
        #[tokio::test]
        async fn a_decision_closes_the_form_and_reads_the_waiting_list_again() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            super::save(&bench, &mut view);
            let _ = bench.emit.take();
            let mut fresh = snapshot.clone();
            fresh.drafts.retain(|draft| draft.id != draft_id(8));
            let draft = snapshot.drafts[1].reference();

            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftDecided {
                    draft,
                    accepted: Some(vec!["R-ENT-1".to_owned()]),
                    snapshot: Some(Box::new(fresh)),
                },
            );

            assert!(matches!(view.mode, Mode::Browse));
            assert_eq!(view.busy, None);
            let actions = bench.emit.take();
            assert_eq!(errors(&actions), ["draft:8 accepted: R-ENT-1"]);
            assert!(
                requests(&actions).iter().any(|request| matches!(
                    request,
                    StoreRequest::Waiting { scope } if *scope == bench.scope
                )),
                "the waiting list is read again: {actions:?}"
            );
            assert_eq!(
                view.notice,
                Some(Notice::Info("draft:8 accepted: R-ENT-1".to_owned()))
            );
            assert_eq!(view.snapshot.as_ref().map(|s| s.drafts.len()), Some(3));
            assert_eq!(
                view.selected,
                Some(Row::Requirement(ids::REQ_ENT_1)),
                "on what it wrote"
            );
        }

        #[tokio::test]
        async fn a_rejection_says_so_and_closes_the_modal() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 7);
            ctrl(&bench, &mut view, 'r');
            let StoreRequest::RejectRequirementDraft { draft, .. } = sent_one(&bench) else {
                panic!("the reject went out")
            };
            assert_eq!(draft, draft_id(7));

            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftDecided {
                    draft: snapshot.drafts[0].reference(),
                    accepted: None,
                    snapshot: None,
                },
            );

            assert!(!view.composing());
            let actions = bench.emit.take();
            assert_eq!(errors(&actions), ["draft:7 rejected"]);
            assert!(
                requests(&actions)
                    .iter()
                    .any(|request| matches!(request, StoreRequest::Waiting { .. }))
            );
            // The re-read failed: said, with the way back, and the held read stays.
            let Some(Notice::Error(said)) = &view.notice else {
                panic!("{:?}", view.notice)
            };
            assert!(said.starts_with("draft:7 rejected"), "{said}");
            assert!(said.contains("re-read"), "{said}");
        }

        /// A refusal on the modal is said on its review, which keeps its texts; a draft decided
        /// elsewhere closes it.
        #[tokio::test]
        async fn a_refused_decision_stays_on_the_modal_and_a_decided_draft_closes_it() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 7);
            bench.key(&mut view, KeyCode::Enter);
            let _ = sent_one(&bench);
            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: DRAFT_ACCEPT_NAME,
                    message: StoreError::Constraint(crate::requirements::not_the_maintainer(
                        "htui",
                    ))
                    .to_string(),
                },
            );
            assert!(view.composing(), "the review stays");
            assert!(
                super::modal_said(&view)
                    .is_some_and(|said| said.contains("only the owner of htui")),
                "{:?}",
                super::modal_said(&view)
            );

            bench.key(&mut view, KeyCode::Enter);
            let _ = sent_one(&bench);
            let decided = StoreError::Constraint(draft_decided(
                snapshot.drafts[0].reference(),
                DraftStatus::Rejected,
            ))
            .to_string();
            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: DRAFT_ACCEPT_NAME,
                    message: decided,
                },
            );
            assert!(!view.composing(), "closed: decided elsewhere");
            assert_eq!(
                view.notice,
                Some(Notice::Info(
                    "draft:7 is already rejected; its review is closed".to_owned()
                ))
            );
            assert!(
                requests(&bench.emit.take())
                    .iter()
                    .any(|request| matches!(request, StoreRequest::Waiting { .. }))
            );
        }

        #[tokio::test]
        async fn a_form_refused_with_a_decided_draft_closes() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            super::save(&bench, &mut view);
            let _ = sent_one(&bench);
            let gone = StoreError::NotFound {
                entity: "requirement_draft",
                id: draft_id(8).to_string(),
            }
            .to_string();

            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: DRAFT_ACCEPT_NAME,
                    message: gone,
                },
            );

            assert!(matches!(view.mode, Mode::Browse));
            assert_eq!(
                view.notice,
                Some(Notice::Info(
                    "draft:8 is gone; its review is closed".to_owned()
                ))
            );
        }

        /// A review answered before the first read landed waits for it.
        #[tokio::test]
        async fn a_review_that_beats_the_read_opens_with_it() {
            let (snapshot, bench) = bench().await;
            let snapshot = with_drafts(snapshot);
            let mut view = bench.view(snapshot.clone());
            view.snapshot = None;
            let draft = snapshot.drafts[1].reference();
            view.review_draft(draft, &bench.ctx());
            let _ = bench.emit.take();

            bench.reply(
                &mut view,
                &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
            );
            assert!(matches!(view.mode, Mode::Browse), "no read to open it over");

            bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
            assert!(matches!(view.mode, Mode::Requirement(_)));
        }

        /// A review refused (offline, a draft gone) is a notice.
        #[tokio::test]
        async fn a_refused_review_is_a_notice() {
            let (snapshot, bench, mut view) = drafted().await;
            let draft = snapshot.drafts[1].reference();
            view.review_draft(draft, &bench.ctx());
            let _ = bench.emit.take();

            bench.reply(
                &mut view,
                &StoreReply::Failed {
                    request: crate::requirements::DRAFT_REVIEW_NAME,
                    message: htui_store::DATABASE_UNREACHABLE.to_owned(),
                },
            );

            assert_eq!(
                view.notice,
                Some(Notice::Error(htui_store::DATABASE_UNREACHABLE.to_owned()))
            );
            assert!(view.review_asked.is_none());
            assert!(RequirementsView::absorbs(DRAFT_ACCEPT_NAME));
            assert!(RequirementsView::absorbs(DRAFT_REJECT_NAME));
            assert!(RequirementsView::absorbs(
                crate::requirements::DRAFT_REVIEW_NAME
            ));
        }

        /// A form with a draft's text open: the reveal keeps its text and says why nothing moved
        /// (the sub-tab's `refuse_over_form`), the modal's own line too.
        #[tokio::test]
        async fn an_open_review_keeps_its_text_against_a_reveal() {
            let (snapshot, bench, mut view) = drafted().await;
            reviewed(&snapshot, &bench, &mut view, 8);
            assert!(view.refuse_over_form());
            assert_eq!(
                view.notice,
                Some(Notice::Error(
                    crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST.to_owned()
                ))
            );
            bench.key(&mut view, KeyCode::Esc);
            reviewed(&snapshot, &bench, &mut view, 7);
            assert!(view.refuse_over_form());
            assert_eq!(
                super::modal_said(&view),
                Some(crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST)
            );
        }

        /// D10: a draft row is a place: its cursor restores it, and a draft the read no longer
        /// holds moves nothing.
        #[tokio::test]
        async fn a_draft_row_restores_by_its_cursor() {
            let (snapshot, bench, mut view) = drafted().await;
            view.selected = Some(Row::Draft(draft_id(8)));
            let cursor = view.row_cursor().expect("a cursor");
            assert_eq!(cursor, format!("draft:{}:8", draft_id(8)));

            view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
            assert!(view.restore_row(&cursor, &bench.ctx()));
            assert_eq!(view.selected, Some(Row::Draft(draft_id(8))));

            let mut gone = snapshot;
            gone.drafts.retain(|draft| draft.id != draft_id(8));
            view.snapshot = Some(gone);
            view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
            assert!(!view.restore_row(&cursor, &bench.ctx()));
            assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
        }

        /// D13: the lower pane on a draft row says what is proposed, why and by whom; a write key
        /// on it has no requirement to act on.
        #[tokio::test]
        async fn the_lower_pane_on_a_draft_row_says_what_is_proposed() {
            let (_, bench, mut view) = drafted().await;
            view.selected = Some(Row::Draft(draft_id(8)));

            let lines: Vec<String> = view
                .detail_lines(60, &bench.theme)
                .iter()
                .map(ToString::to_string)
                .collect();

            assert_eq!(lines[0], "draft:8 \u{b7} amend R-ENT-1");
            assert_eq!(lines[1], "proposed by agy:FIX-1");
            assert!(lines.contains(&"Why one.".to_owned()), "{lines:#?}");
            assert!(lines.contains(&"A tighter body.".to_owned()), "{lines:#?}");
            assert!(
                lines.contains(&"later".to_owned()),
                "the priority: {lines:#?}"
            );
            view.selected = Some(Row::Draft(draft_id(7)));
            let split: Vec<String> = view
                .detail_lines(60, &bench.theme)
                .iter()
                .map(ToString::to_string)
                .collect();
            assert!(
                split.contains(&"Part 1 \u{b7} DRV".to_owned()),
                "{split:#?}"
            );
            assert!(
                split.contains(&"Part 2 \u{b7} ENT".to_owned()),
                "{split:#?}"
            );

            for code in ['e', 'W'] {
                bench.key(&mut view, KeyCode::Char(code));
                assert!(requests(&bench.emit.take()).is_empty(), "`{code}`");
                assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
                assert_eq!(
                    view.notice,
                    Some(Notice::Info(super::super::SELECT_A_REQUIREMENT.to_owned()))
                );
            }
        }

        /// Unused outside these cases.
        #[allow(dead_code)]
        fn _types(_: (RequirementState, Scope)) {}
    }
}
