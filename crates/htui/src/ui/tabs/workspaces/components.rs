//! The Workspaces tab's components sub-tab (MOD-117 M2 D13): a workspace's components as a table,
//! with the compose file the rows generate under it; on a project row, the components the project
//! sees, how it uses each, and the selected one's variables.
//!
//! [`ComponentsView`] holds one [`ComponentsRead`] per workspace, read through
//! [`StoreRequest::WorkspaceComponents`] (one in flight at a time) when the tab activates, when the
//! cursor moves onto another workspace and after a switch to this sub-tab; a
//! [`StoreReply::ComponentsChanged`] replaces it. What a request did to the workspace's `.htui/`
//! files is told on the status line, a read's only when it wrote or removed one (D11).
//!
//! `J`/`K` (and, with the detail focused, the list motions) move the component cursor; `u` on a
//! project row cycles its use of a workspace component (workspace's → own → not used), `d` asks
//! before removing a component. Offline the sub-tab says it is unavailable: neither table is
//! mirrored (D5).
//!
//! MOD-117 M3 D13: beside each components read goes a [`StoreRequest::ComponentStatus`] (one in
//! flight at a time; the tab asks again every fifth refresh), so the workspace rows' `status`
//! and the project rows' show each instance's state, and a line under the table says why docker
//! could not be asked or which containers belong to no stored component. A refused read leaves
//! every cell `—`. `space` (D14) starts or stops the selected row's instance by the held state.
//! After every component write the bound projects' secrets are synced (D7), and a removal or a
//! use leaving `own` retires the containers it left (D12).

use core::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crossterm::event::KeyEvent;
use htui_core::compose::{self, COMPOSE_FILE, HTUI_DIR};
use htui_core::instance::{InstanceOf, InstanceState, instance_for};
use htui_core::model::{
    Component, ComponentId, ProjectId, ProjectUse, UseChoice, WorkspaceComponents, WorkspaceId,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::{Action, Ctx, Handled};
use crate::component_host::{self, ComponentSync, Retire, StatusRead};
use crate::components::{ComponentsRead, REQUEST_NAMES};
use crate::keys::{Act, Hint, HintSpec, Keys, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::Theme;
use crate::ui::cells;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::list::{self, selection_band};
use crate::ui::kit::modal::{Ask, modal_rest};
use crate::ui::kit::scroll::{Scroll, Step};

use super::forms::shown;

/// [`StoreRequest::ComponentStatus`]'s name (MOD-117 M3 D10).
const COMPONENT_STATUS: &str = component_host::REQUEST_NAMES[0];

/// [`StoreRequest::StartComponent`]'s name.
const START_COMPONENT: &str = component_host::REQUEST_NAMES[1];

/// [`StoreRequest::StopComponent`]'s name.
const STOP_COMPONENT: &str = component_host::REQUEST_NAMES[2];

/// [`StoreRequest::SyncComponentSecrets`]'s name.
const SYNC_COMPONENT_SECRETS: &str = component_host::REQUEST_NAMES[4];

/// What the status line says while a start is out: `starting db…` (MOD-117 M3 D11).
pub(super) const STARTING: &str = "starting";

/// What the status line says while a stop is out: `stopping db…`.
pub(super) const STOPPING: &str = "stopping";

/// The lead of the line naming the containers of no stored component (MOD-117 M3 D4).
pub(super) const ORPHANS: &str = "containers of no stored component";

/// [`StoreRequest::WorkspaceComponents`]'s name.
pub(super) const WORKSPACE_COMPONENTS: &str = REQUEST_NAMES[0];

/// [`StoreRequest::ProposeComponentPorts`]'s name.
pub(super) const PROPOSE_COMPONENT_PORTS: &str = REQUEST_NAMES[1];

/// [`StoreRequest::AddComponent`]'s name.
pub(super) const ADD_COMPONENT: &str = REQUEST_NAMES[2];

/// [`StoreRequest::RemoveComponent`]'s name.
pub(super) const REMOVE_COMPONENT: &str = REQUEST_NAMES[3];

/// [`StoreRequest::SetComponentUse`]'s name.
pub(super) const SET_COMPONENT_USE: &str = REQUEST_NAMES[4];

/// A told box's title.
pub(super) const TITLE: &str = "Components";

/// The remove question's title.
pub(super) const REMOVE_TITLE: &str = "Remove component";

/// Offline (D5): neither `component` nor `component_use` is mirrored.
pub(super) const UNAVAILABLE: &str = "components are unavailable offline";

/// Offline's next step.
pub(super) const UNAVAILABLE_NEXT: &str = "they are read once the database answers";

/// While the read is out.
pub(super) const READING: &str = "reading the components";

/// The reading state's next step.
pub(super) const READING_NEXT: &str = "they appear once the store answers";

/// A refused read, before the store's message.
pub(super) const REFUSED: &str = "the components need the database";

/// A refused read's next step.
pub(super) const REFUSED_NEXT: &str = "they are read again when you come back to this tab";

/// A workspace with no component.
pub(super) const NO_COMPONENTS: &str = "no components yet";

/// A project that sees no component.
pub(super) const NO_PROJECT_COMPONENTS: &str = "no components in this workspace yet";

/// `u` on a project-only component (D13).
pub(super) const ONLY_THIS_PROJECT: &str = "only this project uses it";

/// `d` on a workspace component at project level (D13).
pub(super) const REMOVE_ON_WORKSPACE: &str = "remove it on the workspace's components";

/// `u` at workspace level: a use is a project's.
pub(super) const USE_ON_A_PROJECT: &str = "select a project row to set how it uses a component";

/// The status column until M3 runs the components.
pub(super) const NO_STATUS: &str = "\u{2014}";

/// A workspace component no project uses.
pub(super) const UNUSED: &str = "none";

/// The use column of a project-only component (D13).
pub(super) const ONLY_HERE: &str = "only this project";

/// The env section of a component the project does not use.
pub(super) const NO_VARIABLES: &str = "not used: no variables";

/// The env section of a used component that gives no variable.
pub(super) const NONE_GIVEN: &str = "it gives no variables";

/// The compose path's line with no folder for the workspace.
pub(super) const NO_FOLDER: &str = "this workspace has no folder on this box";

/// The workspace table's header.
const WORKSPACE_HEADER: [&str; 6] = ["name", "kind", "image:tag", "port", "status", "used by"];

/// The project table's header.
const PROJECT_HEADER: [&str; 4] = ["name", "kind", "use", "status"];

/// The cells between two columns.
const GAP: &str = "  ";

/// The remove question's keys (D13).
const REMOVE_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "remove"),
    Hint::One(Act::ConfirmNo, "cancel"),
];

/// A told box's one answer.
const TOLD_HINT: HintSpec = &[Hint::One(Act::ConfirmNo, "close")];

/// The widest the question's content grows.
const QUESTION_WIDTH: u16 = 72;

/// The hint row of the components sub-tab on a workspace's rows.
pub(super) const HINT_WORKSPACE: HintSpec = &[
    Hint::One(Act::WorkspacesNew, "new"),
    Hint::Pair(
        Act::WorkspacesNextComponent,
        Act::WorkspacesPrevComponent,
        "component",
    ),
    Hint::One(Act::WorkspacesStartStop, "start/stop"),
    Hint::One(Act::Delete, "remove"),
    Hint::Pair(Act::PaneNextSubtab, Act::PanePrevSubtab, "sub-tab"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
];

/// The hint row of the components sub-tab on a project row: start/stop before the component
/// pair, so a 100-column pane still shows it (C-L5).
pub(super) const HINT_PROJECT: HintSpec = &[
    Hint::One(Act::WorkspacesNew, "new"),
    Hint::One(Act::WorkspacesUse, "use"),
    Hint::One(Act::WorkspacesStartStop, "start/stop"),
    Hint::Pair(
        Act::WorkspacesNextComponent,
        Act::WorkspacesPrevComponent,
        "component",
    ),
    Hint::One(Act::Delete, "remove"),
    Hint::Pair(Act::PaneNextSubtab, Act::PanePrevSubtab, "sub-tab"),
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
];

/// Which rows the sub-tab shows: a workspace's (its group or `overview` row) or a project's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    /// The workspace's components, then the project-only ones.
    Workspace(WorkspaceId),
    /// The workspace components and the project's own, with its use of each.
    Project(WorkspaceId, ProjectId),
}

impl Level {
    /// The workspace the rows are of.
    pub(super) const fn workspace(self) -> WorkspaceId {
        match self {
            Self::Workspace(id) | Self::Project(id, _) => id,
        }
    }
}

/// What the view holds for one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Held {
    /// The last read or write's rows.
    Read(Box<ComponentsRead>),
    /// The read was refused, with the store's message.
    Refused(String),
}

/// A workspace's held status read (MOD-117 M3 D13).
#[derive(Debug, Clone)]
enum Status {
    /// The last answer.
    Read(Box<StatusRead>),
    /// The read was refused (offline, `--demo`, no runtime): every cell stays `—`.
    Refused,
}

/// The component write in flight (D13), and what follows its reply (MOD-117 M3 D7, D12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writing {
    /// A use set on `project`, which was `from` before: leaving `own` retires that instance.
    Use {
        /// The component.
        component: ComponentId,
        /// The project.
        project: ProjectId,
        /// Its use before the write.
        from: UseChoice,
    },
    /// A removal: every instance of the component is retired.
    Remove(ComponentId),
}

/// The remove question, or a told box (D13).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Question {
    /// Remove the component `id`, named `name`, from the workspace `workspace` (its slug).
    Remove {
        /// The row.
        id: ComponentId,
        /// Its name.
        name: String,
        /// Its workspace's slug.
        workspace: String,
    },
    /// Nothing to ask: why, with one answer that closes it.
    Told(String),
}

/// What the sub-tab draws in the detail pane.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Body {
    /// The table and what is under it.
    Lines(Vec<Line<'static>>),
    /// Nothing to show yet, and the next step.
    Empty(&'static str, &'static str),
    /// A refused read, and the next step.
    Failed(String, &'static str),
}

/// The components sub-tab (D13).
#[derive(Debug, Default)]
pub(super) struct ComponentsView {
    /// The last read or write per workspace.
    held: HashMap<WorkspaceId, Held>,
    /// The workspace whose read is out; one at a time.
    in_flight: Option<WorkspaceId>,
    /// The workspaces read since the last [`mark_stale`](Self::mark_stale) (asked, so the one in
    /// flight too): [`read_if_due`](Self::read_if_due) reads any other.
    fresh: HashSet<WorkspaceId>,
    /// The selected component's index in the level's rows.
    cursor: usize,
    /// The pane's scroll, adjusted on render when following the component cursor.
    scroll: Cell<Scroll>,
    /// Whether the user paged away from the cursor with `PgDn`/`PgUp`; cleared when the cursor moves.
    paged: bool,
    /// The lines as last drawn, so a scroll is clamped to them.
    rows: Cell<usize>,
    /// The question or told box over the tab; it holds the keys while up.
    question: Option<Question>,
    /// The remove or use write in flight; `u` and `d` wait for its reply so a second write
    /// cannot hit stale rows or supersede the first under `App::is_fresh`. MOD-117 M3: what it
    /// was decides the retire its reply sends.
    writing: Option<Writing>,
    /// MOD-117 M3 D13: the last status read per workspace.
    status: HashMap<WorkspaceId, Status>,
    /// The workspace whose status read is out; one at a time.
    status_in_flight: Option<WorkspaceId>,
    /// The workspace whose status read was asked for while one was out (a start or stop
    /// landed): it goes once that one answers, so the cells never stop at a state from before
    /// the toggle.
    status_again: Option<WorkspaceId>,
    /// MOD-117 M3 D11: the start or stop in flight, by component and the project row it was
    /// asked on; a second `space` waits for its reply.
    toggling: Option<(ComponentId, Option<ProjectId>)>,
}

impl ComponentsView {
    /// The next read goes out whatever is held: an activation, a switch to this sub-tab, a cursor
    /// moved onto another workspace (D13).
    pub(super) fn mark_stale(&mut self) {
        // The read in flight is as fresh as the mark: a second switch while it is out asks
        // nothing more (D13: one read in flight).
        let in_flight = self.in_flight;
        self.fresh.retain(|workspace| Some(*workspace) == in_flight);
    }

    /// Back to the first component and the top: another row was selected.
    pub(super) fn reset(&mut self) {
        self.cursor = 0;
        self.scroll.set(Scroll::at(0));
        self.paged = false;
    }

    /// Asks for `workspace`'s components when none is out, the store is online, and they were not
    /// asked for since the last [`mark_stale`](Self::mark_stale).
    pub(super) fn read_if_due(&mut self, workspace: WorkspaceId, ctx: &Ctx<'_>) {
        if self.in_flight.is_some() || ctx.top_bar.offline() || self.fresh.contains(&workspace) {
            return;
        }
        self.fresh.insert(workspace);
        self.in_flight = Some(workspace);
        ctx.request(StoreRequest::WorkspaceComponents(workspace));
        // MOD-117 M3 D13: the instances' states beside the rows.
        self.read_status(workspace, ctx);
    }

    /// MOD-117 M3 D13: asks for `workspace`'s instance states when the store is online and none
    /// is out; one asked while another is out goes once that one answers.
    pub(super) fn read_status(&mut self, workspace: WorkspaceId, ctx: &Ctx<'_>) {
        if ctx.top_bar.offline() {
            return;
        }
        if self.status_in_flight.is_some() {
            self.status_again = Some(workspace);
            return;
        }
        self.status_in_flight = Some(workspace);
        ctx.request(StoreRequest::ComponentStatus(workspace));
    }

    /// The status read held for `workspace`, if it was answered.
    fn status_of(&self, workspace: WorkspaceId) -> Option<&StatusRead> {
        match self.status.get(&workspace) {
            Some(Status::Read(read)) => Some(read),
            _ => None,
        }
    }

    /// The rows held for `workspace`, if read (MOD-117 M2 T6: the wizard opens over them).
    pub(super) fn set_of(&self, workspace: WorkspaceId) -> Option<&ComponentsRead> {
        match self.held.get(&workspace) {
            Some(Held::Read(read)) => Some(read),
            _ => None,
        }
    }

    /// The components `level` lists, in table order.
    fn components(&self, level: Level) -> Vec<&Component> {
        self.set_of(level.workspace())
            .map(|read| rows_of(&read.set, level))
            .unwrap_or_default()
    }

    /// MOD-117 M2 T6: the component cursor on `id` among `level`'s rows (a row the wizard just
    /// added), keeping it in view; nothing moves when `level` does not list it.
    pub(super) fn select(&mut self, level: Level, id: ComponentId) {
        if let Some(at) = self.components(level).iter().position(|row| row.id == id) {
            self.cursor = at;
            self.paged = false;
        }
    }

    /// The selected component, if any.
    fn selected(&self, level: Level) -> Option<&Component> {
        let rows = self.components(level);
        let at = self.cursor.min(rows.len().saturating_sub(1));
        rows.get(at).copied()
    }

    /// Whether a question or a told box is up.
    pub(super) const fn has_question(&self) -> bool {
        self.question.is_some()
    }

    /// Puts up a told box.
    fn tell(&mut self, text: impl Into<String>) {
        self.question = Some(Question::Told(text.into()));
    }

    /// One act of [`views::WORKSPACES_COMPONENTS`] on `level`; whether it was taken. A list
    /// motion is taken only with the detail focused (`Step::by_focus`); the tab moves its own
    /// cursor otherwise.
    pub(super) fn on_act(&mut self, act: Act, level: Level, ctx: &Ctx<'_>) -> bool {
        let len = self.components(level).len();
        if Step::by_focus(act, ctx.focus(), |step| {
            self.step(step.delta(), len);
            Handled::Consumed
        }) {
            return true;
        }
        match act {
            Act::WorkspacesNextComponent => self.step(1, len),
            Act::WorkspacesPrevComponent => self.step(-1, len),
            Act::PanePageDown | Act::PanePageUp => {
                let mut scroll = self.scroll.get();
                let _ = scroll.apply(act, self.rows.get());
                self.scroll.set(scroll);
                self.paged = true;
            }
            Act::WorkspacesUse => self.cycle_use(level, ctx),
            Act::WorkspacesStartStop => self.start_stop(level, ctx),
            Act::Delete => self.ask_remove(level),
            _ => return false,
        }
        true
    }

    /// Moves the component cursor by `delta`, clamped to the `len` rows, and follows it on render.
    fn step(&mut self, delta: isize, len: usize) {
        let last = len.saturating_sub(1);
        self.cursor = self.cursor.min(last).saturating_add_signed(delta).min(last);
        self.paged = false;
    }

    /// `u` (D13): on a project row, the selected workspace component's next use is sent; a
    /// project-only one, or a workspace row, is told. Ignored while a write is in flight.
    fn cycle_use(&mut self, level: Level, ctx: &Ctx<'_>) {
        if self.writing.is_some() {
            return;
        }
        let Level::Project(workspace, project) = level else {
            self.tell(USE_ON_A_PROJECT);
            return;
        };
        let Some(read) = self.set_of(workspace) else {
            return;
        };
        let Some(component) = self.selected(level) else {
            return;
        };
        if component.project_id.is_some() {
            self.tell(ONLY_THIS_PROJECT);
            return;
        }
        let id = component.id;
        let from = read.set.use_of(id, project).choice();
        let to = from.next();
        self.writing = Some(Writing::Use {
            component: id,
            project,
            from,
        });
        ctx.request(StoreRequest::SetComponentUse {
            component: id,
            project,
            to,
        });
    }

    /// `space` (MOD-117 M3 D11, D14): starts the instance the selected row names (a project row's:
    /// the one that project uses), or stops it when the held state says it runs. Offline it is
    /// told unavailable; a project row that does not use the component is told so; a second
    /// `space` while one is out is ignored. The status line says `starting db…` until the reply.
    fn start_stop(&mut self, level: Level, ctx: &Ctx<'_>) {
        if self.toggling.is_some() {
            return;
        }
        if ctx.top_bar.offline() {
            self.tell(UNAVAILABLE);
            return;
        }
        let workspace = level.workspace();
        let Some(read) = self.set_of(workspace) else {
            return;
        };
        let Some(component) = self.selected(level) else {
            return;
        };
        let project = match level {
            Level::Workspace(_) => None,
            Level::Project(_, project) => Some(project),
        };
        let id = component.id;
        let Some(instance) = instance_for(&read.set, id, project) else {
            let user = project
                .and_then(|project| read.set.projects.iter().find(|each| each.id == project))
                .map_or("this project", |each| each.slug.as_str());
            let told = htui_orch::components::not_used_by(user, &component.name);
            self.tell(told);
            return;
        };
        let label = instance.label(&read.set);
        let runs = state_in(self.status_of(workspace), id, instance.of).is_some_and(runs);
        let (verb, request) = if runs {
            (
                STOPPING,
                StoreRequest::StopComponent {
                    component: id,
                    project,
                },
            )
        } else {
            (
                STARTING,
                StoreRequest::StartComponent {
                    component: id,
                    project,
                },
            )
        };
        self.toggling = Some((id, project));
        ctx.emit(Action::Error(format!("{verb} {label}\u{2026}")));
        ctx.request(request);
    }

    /// `d` (D13): asks before removing the selected component; at project level a workspace
    /// component is told where it is removed. Ignored while a write is in flight.
    fn ask_remove(&mut self, level: Level) {
        if self.writing.is_some() {
            return;
        }
        let Some(read) = self.set_of(level.workspace()) else {
            return;
        };
        let Some(component) = self.selected(level) else {
            return;
        };
        if matches!(level, Level::Project(..)) && component.project_id.is_none() {
            self.tell(REMOVE_ON_WORKSPACE);
            return;
        }
        self.question = Some(Question::Remove {
            id: component.id,
            name: component.name.clone(),
            workspace: read.set.workspace_slug.clone(),
        });
    }

    /// A key while the question is up, through [`views::WORKSPACES_CONFIRM`]: `confirm.yes`
    /// sends the remove and closes it (a told box just closes), `confirm.no` closes it, every
    /// other chord is `modal_rest`'s.
    pub(super) fn question_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let Some(question) = self.question.take() else {
            return Handled::Pass;
        };
        let stack = views::WORKSPACES_CONFIRM;
        let chord = ctx.pressed(&key);
        match (ctx.keys().actions(stack, chord).first().copied(), question) {
            (Some(Act::ConfirmYes), Question::Remove { id, .. }) => {
                if self.writing.is_none() {
                    self.writing = Some(Writing::Remove(id));
                    ctx.request(StoreRequest::RemoveComponent { id });
                }
            }
            (Some(Act::ConfirmYes | Act::ConfirmNo), _) => {}
            (_, question) => {
                self.question = Some(question);
                return modal_rest(stack, chord);
            }
        }
        Handled::Consumed
    }

    /// The question or told box over `area`, its keys on its border.
    pub(super) fn render_question(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let Some(question) = &self.question else {
            return;
        };
        let (title, text, spec) = match question {
            Question::Remove {
                name, workspace, ..
            } => (REMOVE_TITLE, remove_text(name, workspace), REMOVE_HINT),
            Question::Told(text) => (TITLE, text.clone(), TOLD_HINT),
        };
        let hint = ctx.keys().hint(views::WORKSPACES_CONFIRM, spec);
        let _ = Ask::new(title)
            .width(QUESTION_WIDTH)
            .hint(&hint)
            .line(Line::styled(text, ctx.theme.base))
            .render(frame, area, ctx.theme);
    }

    /// A component reply (D12, D13); whether a write changed the rows (the tab's overview is
    /// read again then). A read's files outcome is told only when it wrote or removed a file, a
    /// write's always (D11); a refused write is told in the box.
    pub(super) fn on_reply(
        &mut self,
        reply: &StoreReply,
        home: Option<&Path>,
        ctx: &Ctx<'_>,
    ) -> bool {
        match reply {
            StoreReply::WorkspaceComponents(read) => {
                let workspace = read.set.workspace_id;
                if self.in_flight == Some(workspace) {
                    self.in_flight = None;
                }
                if read.files.changed() {
                    ctx.emit(Action::Error(read.files.told(home)));
                }
                self.held.insert(workspace, Held::Read(read.clone()));
                false
            }
            StoreReply::ComponentsChanged(change) => {
                let read = &change.read;
                let workspace = read.set.workspace_id;
                ctx.emit(Action::Error(read.files.told(home)));
                self.held
                    .insert(workspace, Held::Read(Box::new(read.clone())));
                // An add (`landed`) is the wizard's: the write in flight stays out. MOD-117 M3
                // D12: a removal, or a use leaving `own`, retires the containers it left, by
                // label; D7: every write syncs the bound projects' secrets.
                if change.landed.is_none() {
                    let retire = match self.writing.take() {
                        Some(Writing::Remove(component)) => Some(Retire::Component {
                            workspace,
                            component,
                        }),
                        Some(Writing::Use {
                            component,
                            project,
                            from: UseChoice::Own,
                        }) => Some(Retire::Instance {
                            workspace,
                            component,
                            project,
                        }),
                        Some(Writing::Use { .. }) | None => None,
                    };
                    if let Some(retire) = retire {
                        ctx.request(StoreRequest::RetireComponents(retire));
                    }
                }
                ctx.request(StoreRequest::SyncComponentSecrets(
                    ComponentSync::Workspace(workspace),
                ));
                true
            }
            // MOD-117 M3 D13: the states replace the held ones; one asked meanwhile goes now.
            StoreReply::ComponentStatus(read) => {
                if self.status_in_flight == Some(read.workspace) {
                    self.status_in_flight = None;
                }
                self.status
                    .insert(read.workspace, Status::Read(read.clone()));
                self.status_after(ctx);
                false
            }
            // D11: the host's sentence, verbatim; the states are read again.
            StoreReply::ComponentToggled(toggled) => {
                self.toggling = None;
                ctx.emit(Action::Error(toggled.told.clone()));
                self.read_status(toggled.workspace, ctx);
                false
            }
            // D12: what the retire removed, or the command that removes them by hand; C-L6:
            // nothing removed and nothing failed says nothing, so the files' line stays.
            StoreReply::ComponentsRetired(report) => {
                if let Some(line) = report.line() {
                    ctx.emit(Action::Error(line.to_owned()));
                }
                false
            }
            // D7: a sync that wrote is quiet here (the files' line stays); a failed one is said.
            StoreReply::ComponentSecretsSynced(report) => {
                if report.failed {
                    ctx.emit(Action::Error(report.lines.join(" \u{b7} ")));
                }
                false
            }
            StoreReply::Failed { request, message } => {
                match *request {
                    WORKSPACE_COMPONENTS => {
                        if let Some(workspace) = self.in_flight.take() {
                            self.held.insert(workspace, Held::Refused(message.clone()));
                        }
                    }
                    REMOVE_COMPONENT => {
                        self.writing = None;
                        self.mark_stale();
                        self.tell(format!("The component was not removed: {message}"));
                    }
                    SET_COMPONENT_USE => {
                        self.writing = None;
                        self.mark_stale();
                        self.tell(format!("The use was not set: {message}"));
                    }
                    ADD_COMPONENT => {
                        self.tell(format!("The component was not added: {message}"));
                    }
                    PROPOSE_COMPONENT_PORTS => {
                        self.tell(format!("No ports could be proposed: {message}"));
                    }
                    // MOD-117 M3 D13: a refused status read leaves every cell `—`, no line.
                    COMPONENT_STATUS => {
                        if let Some(workspace) = self.status_in_flight.take() {
                            self.status.insert(workspace, Status::Refused);
                            self.status_after(ctx);
                        }
                    }
                    // D11: a refusal (a port in use, no docker, offline…) is told as its message.
                    START_COMPONENT | STOP_COMPONENT => {
                        self.toggling = None;
                        self.tell(message.clone());
                    }
                    // C-L3: a sync refused for want of a host (no runtime, `--demo`) has nothing
                    // to undo: the write stands (OQ10), and the tab absorbs it; any other refusal
                    // is said, as the shell says a refusal it does not absorb.
                    SYNC_COMPONENT_SECRETS if !component_host::no_host(message) => {
                        ctx.emit(Action::Error(format!("{request}: {message}")));
                    }
                    // A refused retire, or a sync without a host: the same, quietly.
                    _ => {}
                }
                false
            }
            _ => false,
        }
    }

    /// After a status answer: the read asked for while it was out goes now.
    fn status_after(&mut self, ctx: &Ctx<'_>) {
        if let Some(workspace) = self.status_again.take() {
            self.read_status(workspace, ctx);
        }
    }

    /// The hint row's keys on `level`.
    pub(super) const fn hint(level: Level) -> HintSpec {
        match level {
            Level::Workspace(_) => HINT_WORKSPACE,
            Level::Project(..) => HINT_PROJECT,
        }
    }

    /// What the sub-tab shows on `level`, `width` cells wide; paths under `home` from `~`.
    pub(super) fn body(
        &self,
        level: Level,
        offline: bool,
        width: usize,
        keys: &Keys,
        theme: &Theme,
        home: Option<&Path>,
    ) -> Body {
        if offline {
            return Body::Empty(UNAVAILABLE, UNAVAILABLE_NEXT);
        }
        let read = match self.held.get(&level.workspace()) {
            None => return Body::Empty(READING, READING_NEXT),
            Some(Held::Refused(message)) => {
                return Body::Failed(format!("{REFUSED}: {message}"), REFUSED_NEXT);
            }
            Some(Held::Read(read)) => read,
        };
        let rows = rows_of(&read.set, level);
        let at = self.cursor.min(rows.len().saturating_sub(1));
        let status = self.status_of(level.workspace());
        let lines = match level {
            Level::Workspace(_) => {
                workspace_lines(read, status, &rows, at, width, keys, theme, home)
            }
            Level::Project(_, project) => {
                project_lines(&read.set, status, project, &rows, at, width, keys, theme)
            }
        };
        Body::Lines(lines)
    }

    /// Draws the body in `inner`; the lines drawn and the offset, for the pane's scrollbar.
    pub(super) fn render(
        &self,
        frame: &mut Frame<'_>,
        inner: Rect,
        level: Level,
        ctx: &Ctx<'_>,
        home: Option<&Path>,
    ) -> (usize, usize) {
        let theme = ctx.theme;
        let width = usize::from(inner.width);
        match self.body(level, ctx.top_bar.offline(), width, ctx.keys(), theme, home) {
            Body::Empty(what, next) => {
                self.rows.set(0);
                empty::render(frame, inner, what, NextStep(next), theme);
                (0, 0)
            }
            Body::Failed(what, next) => {
                self.rows.set(0);
                empty::render_failed(frame, inner, &what, NextStep(next), theme);
                (0, 0)
            }
            Body::Lines(lines) => {
                let total = lines.len();
                self.rows.set(total);
                let count = self.components(level).len();
                let offset = if count == 0 {
                    self.scroll.set(Scroll::default());
                    0
                } else if !self.paged {
                    let at = self.cursor.min(count - 1);
                    let height = usize::from(inner.height);
                    let target = if at == 0 && height > 1 { 0 } else { 1 + at };
                    let next =
                        list::scroll_into_view(target, self.scroll.get().skip(), height, total);
                    self.scroll
                        .set(Scroll::at(u16::try_from(next).unwrap_or(u16::MAX)));
                    next
                } else {
                    self.scroll.get().skip().min(total.saturating_sub(1))
                };
                frame.render_widget(
                    ratatui::widgets::Paragraph::new(lines)
                        .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
                    inner,
                );
                (total, offset)
            }
        }
    }
}

/// The remove question's sentence.
fn remove_text(name: &str, workspace: &str) -> String {
    format!(
        "Remove `{name}` from {workspace}? Its services leave {HTUI_DIR}/{COMPOSE_FILE} and its \
         variables the env files; nothing else is touched."
    )
}

/// The components `level` lists: the workspace's then the project-only ones at workspace level;
/// the workspace's then the project's own at project level; each part by name.
fn rows_of(set: &WorkspaceComponents, level: Level) -> Vec<&Component> {
    let mut shared: Vec<&Component> = set
        .components
        .iter()
        .filter(|row| row.project_id.is_none())
        .collect();
    let mut only: Vec<&Component> = set
        .components
        .iter()
        .filter(|row| match (level, row.project_id) {
            (_, None) => false,
            (Level::Workspace(_), Some(_)) => true,
            (Level::Project(_, project), Some(owner)) => owner == project,
        })
        .collect();
    shared.sort_by(|a, b| a.name.cmp(&b.name));
    only.sort_by(|a, b| a.name.cmp(&b.name));
    shared.extend(only);
    shared
}

/// `first`, then ` +n` for the `rest` more.
fn plus(first: String, rest: usize) -> String {
    if rest == 0 {
        first
    } else {
        format!("{first} +{rest}")
    }
}

/// The first chosen container's `image:tag`, `+n` for more containers (D13).
pub(super) fn image_tag(component: &Component) -> String {
    let image = component
        .containers
        .first()
        .and_then(|key| {
            component
                .spec
                .containers
                .iter()
                .find(|container| &container.key == key)
        })
        .map_or("?", |container| container.image.as_str());
    plus(
        format!("{image}:{}", component.version),
        component.containers.len().saturating_sub(1),
    )
}

/// The first host port, `+n` for more (D13).
fn port_cell(component: &Component) -> String {
    component.ports.first().map_or_else(
        || NO_STATUS.to_owned(),
        |port| plus(port.host.to_string(), component.ports.len() - 1),
    )
}

/// The `used by` cell (D13): `only <project>` for a project-only component, else the projects on
/// the workspace's instance, then `own: <project>` for each own instance.
fn used_by(set: &WorkspaceComponents, component: &Component) -> String {
    if let Some(owner) = component.project_id {
        let slug = set
            .projects
            .iter()
            .find(|project| project.id == owner)
            .map_or("?", |project| project.slug.as_str());
        return format!("only {slug}");
    }
    let users = set.used_by(component.id);
    if users.is_empty() {
        return UNUSED.to_owned();
    }
    let mut words: Vec<String> = users
        .iter()
        .filter(|(_, choice)| *choice == UseChoice::Workspace)
        .map(|(project, _)| project.slug.clone())
        .collect();
    words.extend(
        users
            .iter()
            .filter(|(_, choice)| *choice == UseChoice::Own)
            .map(|(project, _)| format!("own: {}", project.slug)),
    );
    words.join(", ")
}

/// Whether `state` has a container running: what `space` stops (MOD-117 M3 D11).
const fn runs(state: InstanceState) -> bool {
    !matches!(state, InstanceState::Absent | InstanceState::Stopped)
}

/// The state `status` holds for `component`'s instance `of`; `None` when docker could not be
/// asked or there is no read.
fn state_in(
    status: Option<&StatusRead>,
    component: ComponentId,
    of: InstanceOf,
) -> Option<InstanceState> {
    status
        .filter(|read| read.docker.is_none())?
        .states
        .iter()
        .find(|(id, each, _)| *id == component && *each == of)
        .map(|(_, _, state)| *state)
}

/// A state cell: its word, `—` when unknown.
fn state_cell(status: Option<&StatusRead>, component: ComponentId, of: InstanceOf) -> String {
    state_in(status, component, of).map_or_else(|| NO_STATUS.to_owned(), InstanceState::word)
}

/// The `status` cell of a workspace-level row (MOD-117 M3 D13): the workspace instance's state,
/// `+own: n up` when projects' own instances of it run; a project-only component's own state.
fn workspace_status(status: Option<&StatusRead>, component: &Component) -> String {
    if let Some(owner) = component.project_id {
        return state_cell(status, component.id, InstanceOf::ProjectOnly(owner));
    }
    let mut cell = state_cell(status, component.id, InstanceOf::Workspace);
    let own = status
        .filter(|read| read.docker.is_none())
        .map_or(0, |read| {
            read.states
                .iter()
                .filter(|(id, of, state)| {
                    *id == component.id && matches!(of, InstanceOf::Own(_)) && runs(*state)
                })
                .count()
        });
    if own > 0 {
        cell.push_str(&format!(" +own: {own} up"));
    }
    cell
}

/// The `status` cell of a project's row (MOD-117 M3 D13): the state of the instance `project`
/// uses, `—` when it uses none.
fn project_status(
    set: &WorkspaceComponents,
    status: Option<&StatusRead>,
    component: &Component,
    project: ProjectId,
) -> String {
    instance_for(set, component.id, Some(project)).map_or_else(
        || NO_STATUS.to_owned(),
        |instance| state_cell(status, component.id, instance.of),
    )
}

/// The lines under a table (MOD-117 M3 D13): why docker could not be asked, then, `orphans`
/// asked, the services of containers whose component is not stored.
fn status_lines(status: Option<&StatusRead>, orphans: bool, theme: &Theme) -> Vec<Line<'static>> {
    let Some(read) = status else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if let Some(why) = &read.docker {
        lines.push(Line::styled(why.clone(), theme.dim));
    }
    if orphans && !read.orphans.is_empty() {
        lines.push(Line::styled(
            format!("{ORPHANS}: {}", read.orphans.join(", ")),
            theme.error,
        ));
    }
    lines
}

/// The `use` cell of a project's row (D13): `workspace's :5432`, `own :5433`, `not used`, or
/// `only this project`.
pub(super) fn use_cell(
    set: &WorkspaceComponents,
    component: &Component,
    project: ProjectId,
) -> String {
    if component.project_id.is_some() {
        return ONLY_HERE.to_owned();
    }
    let first = |ports: &[htui_core::model::ComponentPort]| {
        ports
            .first()
            .map_or_else(String::new, |port| format!(" :{}", port.host))
    };
    match set.use_of(component.id, project) {
        ProjectUse::Workspace => format!(
            "{}{}",
            UseChoice::Workspace.label(),
            first(&component.ports)
        ),
        ProjectUse::Own(ports) => format!("{}{}", UseChoice::Own.label(), first(&ports)),
        ProjectUse::Unused => UseChoice::Unused.label().to_owned(),
    }
}

/// A table: the dim header, then one line per row, the `selected` one in the selection band.
fn table(
    header: &[&str],
    rows: &[Vec<String>],
    selected: usize,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut widths: Vec<usize> = header.iter().map(|cell| cells::cell_width(cell)).collect();
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            widths[column] = widths[column].max(cells::cell_width(cell));
        }
    }
    let joined = |row: &[String]| {
        let last = row.len().saturating_sub(1);
        row.iter()
            .enumerate()
            .map(|(column, cell)| {
                if column == last {
                    cell.clone()
                } else {
                    format!("{}{GAP}", cells::fit(cell, widths[column]))
                }
            })
            .collect::<String>()
    };
    let header: Vec<String> = header.iter().map(|cell| (*cell).to_owned()).collect();
    let mut lines = vec![Line::styled(joined(&header), theme.dim)];
    for (at, row) in rows.iter().enumerate() {
        let line = Line::styled(joined(row), theme.base);
        lines.push(if at == selected {
            selection_band(line, u16::try_from(width).unwrap_or(u16::MAX), theme)
        } else {
            line
        });
    }
    lines
}

/// A rule across `width` with `title` in it: `── title ──────`.
fn rule(title: &str, width: usize, theme: &Theme) -> Line<'static> {
    let lead = format!("\u{2500}\u{2500} {title} ");
    let rest = width.saturating_sub(cells::cell_width(&lead));
    Line::styled(format!("{lead}{}", "\u{2500}".repeat(rest)), theme.dim)
}

/// The empty state of the components sub-tab, naming [`Act::WorkspacesNew`] when bound.
fn empty_line(what: &str, keys: &Keys, theme: &Theme) -> Vec<Line<'static>> {
    let mut spans = vec![Span::styled(what.to_owned(), theme.dim)];
    if let Some(new) = keys.label(views::WORKSPACES_COMPONENTS, Act::WorkspacesNew) {
        spans.push(Span::styled(" \u{b7} ", theme.dim));
        spans.push(Span::styled(new, theme.key));
        spans.push(Span::styled(" adds one", theme.dim));
    }
    vec![Line::from(spans)]
}

/// The workspace level (D13): the table, then under a rule the compose file's path and the text
/// the held rows generate (an `Err` in the error colour).
#[expect(
    clippy::too_many_arguments,
    reason = "the held read, its status and the drawing context; a struct would only rename them"
)]
fn workspace_lines(
    read: &ComponentsRead,
    status: Option<&StatusRead>,
    rows: &[&Component],
    selected: usize,
    width: usize,
    keys: &Keys,
    theme: &Theme,
    home: Option<&Path>,
) -> Vec<Line<'static>> {
    let set = &read.set;
    if rows.is_empty() {
        return empty_line(NO_COMPONENTS, keys, theme);
    }
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|component| {
            vec![
                component.name.clone(),
                component.kind_slug.clone(),
                image_tag(component),
                port_cell(component),
                workspace_status(status, component),
                used_by(set, component),
            ]
        })
        .collect();
    let mut lines = table(&WORKSPACE_HEADER, &cells, selected, width, theme);
    lines.extend(status_lines(status, true, theme));
    lines.push(Line::default());
    lines.push(rule(&format!("{HTUI_DIR}/{COMPOSE_FILE}"), width, theme));
    let path = read.folder.as_ref().map_or_else(
        || NO_FOLDER.to_owned(),
        |folder| shown(&folder.join(HTUI_DIR).join(COMPOSE_FILE), home),
    );
    lines.push(Line::styled(path, theme.dim));
    match compose::compose_file(set) {
        Ok(Some(text)) => {
            lines.extend(
                text.lines()
                    .map(|line| Line::styled(line.to_owned(), theme.base)),
            );
        }
        Ok(None) => {}
        Err(sentence) => lines.push(Line::styled(sentence, theme.error)),
    }
    lines
}

/// The project level (D13): the table, then under a rule the selected component's variables
/// for the project, a name another component gives first in the error colour.
#[expect(
    clippy::too_many_arguments,
    reason = "the held read, its status and the drawing context; a struct would only rename them"
)]
fn project_lines(
    set: &WorkspaceComponents,
    status: Option<&StatusRead>,
    project: ProjectId,
    rows: &[&Component],
    selected: usize,
    width: usize,
    keys: &Keys,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return empty_line(NO_PROJECT_COMPONENTS, keys, theme);
    }
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|component| {
            vec![
                component.name.clone(),
                component.kind_slug.clone(),
                use_cell(set, component, project),
                project_status(set, status, component, project),
            ]
        })
        .collect();
    let mut lines = table(&PROJECT_HEADER, &cells, selected, width, theme);
    lines.extend(status_lines(status, false, theme));
    let Some(component) = rows.get(selected) else {
        return lines;
    };
    let slug = set
        .projects
        .iter()
        .find(|each| each.id == project)
        .map_or("this project", |each| each.slug.as_str());
    lines.push(Line::default());
    lines.push(rule(
        &format!("env of `{}` for {slug}", component.name),
        width,
        theme,
    ));
    if set.use_of(component.id, project) == ProjectUse::Unused {
        lines.push(Line::styled(NO_VARIABLES, theme.dim));
        return lines;
    }
    let vars = compose::component_env(set, component.id, project);
    if vars.is_empty() {
        lines.push(Line::styled(NONE_GIVEN, theme.dim));
    }
    let clashes = compose::project_env(set, project).clashes;
    for (name, value) in vars {
        let clash = clashes
            .iter()
            .find(|clash| clash.name == name && clash.dropped == component.name);
        lines.push(match clash {
            Some(clash) => Line::from(vec![
                Span::styled(format!("{name}={value}"), theme.error),
                Span::styled(
                    format!("  dropped: `{}` gives {name} first", clash.kept),
                    theme.error,
                ),
            ]),
            None => Line::styled(format!("{name}={value}"), theme.base),
        });
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::{DateTime, Utc};
    use htui_core::compose::default_ports;
    use htui_core::model::component_kind::bundled;
    use htui_core::model::{
        COMPONENT_SPEC_FORMAT, ComponentKindId, ComponentPort, ComponentProject, ComponentUseRow,
        Scope,
    };
    use uuid::Uuid;

    use super::*;
    use crate::app::{Emit, TopBarState};
    use crate::component_host::Toggled;
    use crate::components::{ComponentsChange, FilesOutcome};
    use crate::keys::{KeyChord, Keys};
    use crate::store_worker::Origin;
    use crate::ui::shell::PaneId;
    use crate::ui::tabs::WorkspacesTab;

    const WORKSPACE: u128 = 0x0190_0000_0000_7000_8000_0000_3f9a_2c41;
    const HTUI: u128 = 0x0190_0000_0000_7000_8000_0000_0000_0101;
    const AGY: u128 = 0x0190_0000_0000_7000_8000_0000_0000_0102;

    fn workspace() -> WorkspaceId {
        WorkspaceId::from_uuid(Uuid::from_u128(WORKSPACE))
    }

    fn htui() -> ProjectId {
        ProjectId::from_uuid(Uuid::from_u128(HTUI))
    }

    fn agy() -> ProjectId {
        ProjectId::from_uuid(Uuid::from_u128(AGY))
    }

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
    }

    /// `name` made from the bundled `slug` running `containers`, on the kind's host ports moved by
    /// `by`, project-only when `project` is set; its id ends in `n`.
    fn component(
        n: u128,
        slug: &str,
        name: &str,
        containers: &[&str],
        by: u16,
        project: Option<ProjectId>,
    ) -> Component {
        let spec = bundled()
            .kinds
            .iter()
            .find(|(each, _)| each == slug)
            .map(|(_, spec)| spec.clone())
            .unwrap_or_else(|| panic!("`{slug}` is bundled"));
        let containers: Vec<String> = containers.iter().map(|key| (*key).to_owned()).collect();
        let ports = default_ports(&spec, &containers)
            .into_iter()
            .map(|port| ComponentPort {
                host: port.host + by,
                ..port
            })
            .collect();
        Component {
            id: ComponentId::from_uuid(Uuid::from_u128(
                0x0190_0000_0000_7000_8000_0000_0000_0200 + n,
            )),
            workspace_id: workspace(),
            project_id: project,
            name: name.to_owned(),
            kind_id: ComponentKindId::from_uuid(Uuid::from_u128(
                0x0190_0000_0000_7000_8000_0000_0000_0300 + n,
            )),
            kind_slug: slug.to_owned(),
            ports,
            services: spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            version: spec.default_version.clone(),
            spec,
            spec_format: COMPONENT_SPEC_FORMAT,
            containers,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    /// Platform with `htui` and `agy`: `db` (postgres) on the workspace's instance for both,
    /// `cache` (redis) with agy on its own instance, `cloud` (floci, AWS and the console) used by
    /// nobody but htui, and `search` (meilisearch) agy's alone.
    fn set() -> WorkspaceComponents {
        let cache = component(2, "redis", "cache", &["main"], 0, None);
        let cloud = component(3, "floci", "cloud", &["aws", "ui"], 0, None);
        let own = cache
            .ports
            .iter()
            .map(|port| ComponentPort {
                host: port.host + 1,
                ..port.clone()
            })
            .collect();
        let uses = vec![
            ComponentUseRow {
                component_id: cache.id,
                project_id: agy(),
                use_: ProjectUse::Own(own),
                instance: Some("agy".to_owned()),
                updated_at: t0(),
            },
            ComponentUseRow {
                component_id: cloud.id,
                project_id: agy(),
                use_: ProjectUse::Unused,
                instance: None,
                updated_at: t0(),
            },
        ];
        WorkspaceComponents {
            workspace_id: workspace(),
            workspace_slug: "platform".to_owned(),
            projects: vec![
                ComponentProject {
                    id: htui(),
                    slug: "htui".to_owned(),
                    name: "htui".to_owned(),
                    bound: false,
                },
                ComponentProject {
                    id: agy(),
                    slug: "agy".to_owned(),
                    name: "agy".to_owned(),
                    bound: false,
                },
            ],
            components: vec![
                cache,
                cloud,
                component(1, "postgres", "db", &["main"], 0, None),
                component(4, "meilisearch", "search", &["main"], 0, Some(agy())),
            ],
            uses,
        }
    }

    fn read(set: WorkspaceComponents, files: FilesOutcome) -> ComponentsRead {
        ComponentsRead {
            set,
            folder: Some(PathBuf::from("/home/u/workspaces/platform")),
            files,
        }
    }

    fn untouched() -> FilesOutcome {
        FilesOutcome::Written {
            written: Vec::new(),
            removed: Vec::new(),
            kept_foreign: Vec::new(),
        }
    }

    /// `requests` as [`Bench::sent`] writes them.
    fn want(requests: &[StoreRequest]) -> String {
        format!("{requests:?}")
    }

    /// What a [`Ctx`] borrows, owned.
    struct Bench {
        scope: Scope,
        top_bar: TopBarState,
        keys: Keys,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                scope: Scope {
                    workspace_id: workspace(),
                    project_ids: vec![htui(), agy()],
                },
                top_bar: TopBarState::default(),
                keys: Keys::compiled().clone(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self, focus: PaneId) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &[],
                &self.top_bar,
                &self.keys,
                &self.theme,
                Origin::Tab(WorkspacesTab::ID),
                &self.emit,
            )
            .with_focus(focus)
        }

        /// `chord` through [`views::WORKSPACES_COMPONENTS`] (or the question's stack while one is
        /// up), as the tab hands it on, with `focus`.
        fn press(&self, view: &mut ComponentsView, level: Level, chord: &str, focus: PaneId) {
            let parsed = KeyChord::parse(chord).expect("a chord");
            let ctx = self.ctx(focus);
            if view.has_question() {
                let _ = view.question_key(parsed.to_event(), &ctx);
                return;
            }
            for act in ctx.keys().actions(views::WORKSPACES_COMPONENTS, parsed) {
                if view.on_act(act, level, &ctx) {
                    return;
                }
            }
        }

        /// The requests sent since the last drain, as their `Debug` (`StoreRequest` has no
        /// `PartialEq`).
        fn sent(&self) -> String {
            format!("{:?}", self.requests())
        }

        fn requests(&self) -> Vec<StoreRequest> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| match action {
                    Action::Store(request) => Some(request),
                    _ => None,
                })
                .collect()
        }

        /// The requests and the status-line texts sent since the last drain, in their order.
        fn drained(&self) -> (String, Vec<String>) {
            let mut requests = Vec::new();
            let mut errors = Vec::new();
            for action in self.emit.take() {
                match action {
                    Action::Store(request) => requests.push(request),
                    Action::Error(text) => errors.push(text),
                    _ => {}
                }
            }
            (want(&requests), errors)
        }

        fn errors(&self) -> Vec<String> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| match action {
                    Action::Error(text) => Some(text),
                    _ => None,
                })
                .collect()
        }
    }

    /// A view holding `set` for the workspace.
    fn holding(set: WorkspaceComponents) -> (Bench, ComponentsView) {
        let bench = Bench::new();
        let mut view = ComponentsView::default();
        let _ = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set, untouched()))),
            None,
            &bench.ctx(PaneId::List),
        );
        let _ = bench.emit.take();
        (bench, view)
    }

    /// MOD-117 M3: `set()`'s components by name.
    fn id_of(name: &str) -> ComponentId {
        set()
            .components
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("no `{name}`"))
            .id
    }

    /// A status read of the workspace: `db` healthy, `cache` stopped with agy's own running,
    /// `cloud` absent, agy's `search` starting.
    fn status() -> StatusRead {
        StatusRead {
            workspace: workspace(),
            states: vec![
                (
                    id_of("cache"),
                    InstanceOf::Workspace,
                    InstanceState::Stopped,
                ),
                (
                    id_of("cache"),
                    InstanceOf::Own(agy()),
                    InstanceState::Running,
                ),
                (id_of("cloud"), InstanceOf::Workspace, InstanceState::Absent),
                (id_of("db"), InstanceOf::Workspace, InstanceState::Healthy),
                (
                    id_of("search"),
                    InstanceOf::ProjectOnly(agy()),
                    InstanceState::Starting,
                ),
            ],
            orphans: Vec::new(),
            docker: None,
        }
    }

    /// A view holding `set()` and `status`, its status read answered.
    fn with_status(status: StatusRead) -> (Bench, ComponentsView) {
        let (bench, mut view) = holding(set());
        let _ = view.on_reply(
            &StoreReply::ComponentStatus(Box::new(status)),
            None,
            &bench.ctx(PaneId::List),
        );
        let _ = bench.emit.take();
        (bench, view)
    }

    /// The `status` cell of `name`'s row: the column under the header's `status`.
    fn status_cell(lines: &[String], name: &str) -> String {
        let at = lines[0].find("status").expect("a status column");
        let row = row(lines, name);
        row.get(at..)
            .unwrap_or_default()
            .split("  ")
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    /// The body's lines as text, trailing blanks cut.
    fn text(view: &ComponentsView, level: Level) -> Vec<String> {
        match view.body(
            level,
            false,
            100,
            Keys::compiled(),
            &Theme::default(),
            Some(Path::new("/home/u")),
        ) {
            Body::Lines(lines) => lines
                .iter()
                .map(|line| line.to_string().trim_end().to_owned())
                .collect(),
            other => panic!("no lines: {other:?}"),
        }
    }

    /// The first word of every table row (the header's `name` first).
    fn names(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .take_while(|line| !line.is_empty())
            .map(|line| {
                line.split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    fn row<'l>(lines: &'l [String], name: &str) -> &'l str {
        lines
            .iter()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no row `{name}`: {lines:#?}"))
    }

    #[test]
    fn the_table_lists_workspace_then_project_only_components() {
        let (_bench, view) = holding(set());
        let lines = text(&view, Level::Workspace(workspace()));
        assert_eq!(
            names(&lines),
            ["name", "cache", "cloud", "db", "search"],
            "{lines:#?}"
        );
        assert!(
            !lines[0].contains("type")
                && lines[0].contains("kind")
                && lines[0].contains("status")
                && lines[0].contains("used by"),
            "{lines:#?}"
        );
        assert!(row(&lines, "search").ends_with("only agy"), "{lines:#?}");
        assert!(row(&lines, "db").contains("postgres"), "{lines:#?}");
        assert!(row(&lines, "db").contains(NO_STATUS), "{lines:#?}");
    }

    #[test]
    fn ports_and_images_show_plus_n_for_more() {
        let (_bench, view) = holding(set());
        let lines = text(&view, Level::Workspace(workspace()));
        let cloud = row(&lines, "cloud");
        assert!(cloud.contains("floci/floci:latest +1"), "{cloud}");
        let cloud_ports = &set().components[1].ports;
        assert!(
            cloud_ports.len() > 1,
            "floci's two containers publish ports"
        );
        assert!(
            cloud.contains(&format!(
                "{} +{}",
                cloud_ports[0].host,
                cloud_ports.len() - 1
            )),
            "{cloud}"
        );
        let db = row(&lines, "db");
        assert!(db.contains("postgres:18 "), "{db}");
        assert!(db.contains(" 5432 "), "{db}");
        assert!(!db.contains("5432 +"), "{db}");
    }

    #[test]
    fn used_by_names_workspace_and_own_users() {
        let (_bench, view) = holding(set());
        let lines = text(&view, Level::Workspace(workspace()));
        assert!(row(&lines, "db").ends_with("htui, agy"), "{lines:#?}");
        assert!(
            row(&lines, "cache").ends_with("htui, own: agy"),
            "{lines:#?}"
        );
        assert!(row(&lines, "cloud").ends_with(" htui"), "{lines:#?}");
    }

    #[test]
    fn the_compose_under_the_table_is_the_generated_text() {
        let (_bench, view) = holding(set());
        let lines = text(&view, Level::Workspace(workspace()));
        let rule = lines
            .iter()
            .position(|line| line.starts_with("\u{2500}\u{2500} .htui/docker-compose.yml"))
            .expect("a rule names the file");
        assert_eq!(
            lines[rule + 1],
            "~/workspaces/platform/.htui/docker-compose.yml"
        );
        let generated = compose::compose_file(&set())
            .expect("no clash")
            .expect("a component");
        let under: Vec<&str> = lines[rule + 2..].iter().map(String::as_str).collect();
        let want: Vec<&str> = generated.lines().map(str::trim_end).collect();
        assert_eq!(under, want);
    }

    #[test]
    fn project_rows_show_use_and_the_selected_env() {
        let (bench, mut view) = holding(set());
        let level = Level::Project(workspace(), agy());
        let lines = text(&view, level);
        assert_eq!(names(&lines), ["name", "cache", "cloud", "db", "search"]);
        // MOD-117 M3 D13: each row then ends in its `status` cell, a dash before any read.
        for (name, use_) in [
            ("cache", "own :6380"),
            ("cloud", "not used"),
            ("db", "workspace's :5432"),
            ("search", ONLY_HERE),
        ] {
            let row = row(&lines, name);
            assert!(
                row.trim_end_matches(NO_STATUS).trim_end().ends_with(use_),
                "{name}: {lines:#?}"
            );
            assert!(row.ends_with(NO_STATUS), "{name}: {lines:#?}");
        }
        // The cursor is on `cache`: its env for agy, on agy's own port.
        assert!(
            lines
                .iter()
                .any(|line| line.contains("env of `cache` for agy")),
            "{lines:#?}"
        );
        let env = compose::component_env(&set(), set().components[0].id, agy());
        assert!(!env.is_empty());
        for (name, value) in &env {
            assert!(
                lines.contains(&format!("{name}={value}")),
                "{name}: {lines:#?}"
            );
        }
        assert!(
            env.iter().any(|(_, value)| value.contains("6380")),
            "{env:?}"
        );
        // Down to `cloud`, which agy does not use.
        bench.press(&mut view, level, "J", PaneId::List);
        let lines = text(&view, level);
        assert!(lines.contains(&NO_VARIABLES.to_owned()), "{lines:#?}");
        // htui on the workspace's `db`.
        let lines = text(&view, Level::Project(workspace(), htui()));
        assert_eq!(
            names(&lines),
            ["name", "cache", "cloud", "db"],
            "{lines:#?}"
        );
    }

    #[test]
    fn u_sends_the_next_use() {
        let (bench, mut view) = holding(set());
        let level = Level::Project(workspace(), agy());
        let settle = |view: &mut ComponentsView| {
            let _ = view.on_reply(
                &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                    read: read(set(), untouched()),
                    landed: None,
                })),
                None,
                &bench.ctx(PaneId::List),
            );
            let _ = bench.emit.take();
        };
        // `cache` is agy's own: next is not used.
        bench.press(&mut view, level, "u", PaneId::List);
        let cache = set().components[0].id;
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::SetComponentUse {
                component: cache,
                project: agy(),
                to: UseChoice::Unused,
            }])
        );
        settle(&mut view);
        // `db` (third) is on the workspace's: next is own.
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "u", PaneId::List);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::SetComponentUse {
                component: set().components[2].id,
                project: agy(),
                to: UseChoice::Own,
            }])
        );
        settle(&mut view);
        // `cloud` is unused by agy: next is the workspace's.
        bench.press(&mut view, level, "K", PaneId::List);
        bench.press(&mut view, level, "u", PaneId::List);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::SetComponentUse {
                component: set().components[1].id,
                project: agy(),
                to: UseChoice::Workspace,
            }])
        );
        assert!(!view.has_question());
    }

    #[test]
    fn u_on_a_project_only_row_tells_and_sends_nothing() {
        let (bench, mut view) = holding(set());
        let level = Level::Project(workspace(), agy());
        for _ in 0..3 {
            bench.press(&mut view, level, "J", PaneId::List);
        }
        bench.press(&mut view, level, "u", PaneId::List);
        assert!(bench.requests().is_empty());
        assert_eq!(
            view.question,
            Some(Question::Told(ONLY_THIS_PROJECT.to_owned()))
        );
        // The told box closes on `n`.
        bench.press(&mut view, level, "n", PaneId::List);
        assert!(!view.has_question());
        // At workspace level `u` says where a use is set.
        bench.press(&mut view, Level::Workspace(workspace()), "u", PaneId::List);
        assert!(bench.requests().is_empty());
        assert_eq!(
            view.question,
            Some(Question::Told(USE_ON_A_PROJECT.to_owned()))
        );
    }

    #[test]
    fn d_asks_then_sends_remove() {
        let (bench, mut view) = holding(set());
        let level = Level::Workspace(workspace());
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "d", PaneId::List);
        assert!(
            bench.requests().is_empty(),
            "nothing goes before the answer"
        );
        assert!(matches!(
            &view.question,
            Some(Question::Remove { name, workspace, .. }) if name == "cloud" && workspace == "platform"
        ));
        // `n` closes it, nothing sent.
        bench.press(&mut view, level, "n", PaneId::List);
        assert!(bench.requests().is_empty());
        assert!(!view.has_question());
        // `d` then `y` sends it.
        bench.press(&mut view, level, "d", PaneId::List);
        bench.press(&mut view, level, "y", PaneId::List);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::RemoveComponent {
                id: set().components[1].id
            }])
        );
        assert!(!view.has_question());
        let _ = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(set(), untouched()),
                landed: None,
            })),
            None,
            &bench.ctx(PaneId::List),
        );
        let _ = bench.emit.take();
        // A project's own component is removed at project level too.
        let level = Level::Project(workspace(), agy());
        for _ in 0..3 {
            bench.press(&mut view, level, "J", PaneId::List);
        }
        bench.press(&mut view, level, "d", PaneId::List);
        bench.press(&mut view, level, "enter", PaneId::List);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::RemoveComponent {
                id: set().components[3].id
            }])
        );
    }

    #[test]
    fn d_on_a_workspace_component_at_project_level_tells() {
        let (bench, mut view) = holding(set());
        let level = Level::Project(workspace(), agy());
        bench.press(&mut view, level, "d", PaneId::List);
        assert_eq!(
            view.question,
            Some(Question::Told(REMOVE_ON_WORKSPACE.to_owned()))
        );
        bench.press(&mut view, level, "y", PaneId::List);
        assert!(bench.requests().is_empty());
        assert!(!view.has_question());
    }

    #[test]
    fn j_k_move_the_component_cursor_when_the_detail_is_focused() {
        let (bench, mut view) = holding(set());
        let level = Level::Workspace(workspace());
        // The list focused: `j` is the tab's, the component cursor stays.
        let ctx = bench.ctx(PaneId::List);
        assert!(!view.on_act(Act::ListDown, level, &ctx));
        assert_eq!(view.cursor, 0);
        // The detail focused: `j`/`k`/`G`/`g` move it, clamped.
        bench.press(&mut view, level, "j", PaneId::Detail);
        assert_eq!(view.cursor, 1);
        bench.press(&mut view, level, "G", PaneId::Detail);
        assert_eq!(view.cursor, 3);
        bench.press(&mut view, level, "j", PaneId::Detail);
        assert_eq!(view.cursor, 3);
        bench.press(&mut view, level, "k", PaneId::Detail);
        assert_eq!(view.cursor, 2);
        bench.press(&mut view, level, "g", PaneId::Detail);
        assert_eq!(view.cursor, 0);
        // `J`/`K` whatever the focus.
        bench.press(&mut view, level, "J", PaneId::List);
        assert_eq!(view.cursor, 1);
        bench.press(&mut view, level, "K", PaneId::List);
        assert_eq!(view.cursor, 0);
        bench.press(&mut view, level, "K", PaneId::List);
        assert_eq!(view.cursor, 0);
    }

    #[test]
    fn a_changed_reply_replaces_the_held_rows_and_tells_the_files() {
        let (bench, mut view) = holding(set());
        let mut fewer = set();
        fewer.components.retain(|row| row.name != "cloud");
        fewer.uses.retain(|row| row.use_ != ProjectUse::Unused);
        let files = FilesOutcome::Written {
            written: vec![
                PathBuf::from("/home/u/workspaces/platform/.htui/docker-compose.yml"),
                PathBuf::from("/home/u/workspaces/platform/.htui/agy.env"),
            ],
            removed: Vec::new(),
            kept_foreign: Vec::new(),
        };
        let changed = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(fewer, files),
                landed: None,
            })),
            Some(Path::new("/home/u")),
            &bench.ctx(PaneId::List),
        );
        assert!(changed, "a write moves the overview too");
        assert_eq!(bench.errors(), ["wrote .htui/docker-compose.yml, agy.env"]);
        let lines = text(&view, Level::Workspace(workspace()));
        assert_eq!(names(&lines), ["name", "cache", "db", "search"]);
        // A write that changed no file is told too.
        let _ = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(set(), untouched()),
                landed: None,
            })),
            None,
            &bench.ctx(PaneId::List),
        );
        assert_eq!(bench.errors(), [".htui/ is up to date"]);
    }

    #[test]
    fn a_read_tells_the_files_only_when_it_changed_them() {
        let bench = Bench::new();
        let mut view = ComponentsView::default();
        let ctx = bench.ctx(PaneId::List);
        view.mark_stale();
        view.read_if_due(workspace(), &ctx);
        // MOD-117 M3 D13: the states go beside the rows.
        assert_eq!(
            bench.sent(),
            want(&[
                StoreRequest::WorkspaceComponents(workspace()),
                StoreRequest::ComponentStatus(workspace()),
            ])
        );
        // One read at a time.
        view.mark_stale();
        view.read_if_due(workspace(), &ctx);
        assert!(bench.requests().is_empty());
        let changed = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set(), untouched()))),
            None,
            &ctx,
        );
        assert!(!changed);
        assert!(bench.errors().is_empty(), "nothing written, nothing told");
        let removed = FilesOutcome::Written {
            written: Vec::new(),
            removed: vec![PathBuf::from("/srv/.htui/web.env")],
            kept_foreign: Vec::new(),
        };
        let _ = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set(), removed))),
            None,
            &ctx,
        );
        assert_eq!(bench.errors(), ["removed .htui/web.env"]);
        // Held and not stale: no read.
        view.read_if_due(workspace(), &ctx);
        assert!(bench.requests().is_empty());
    }

    #[test]
    fn offline_says_unavailable() {
        let mut bench = Bench::new();
        bench.top_bar.store = "offline \u{b7} 3m".to_owned();
        let mut view = ComponentsView::default();
        view.mark_stale();
        view.read_if_due(workspace(), &bench.ctx(PaneId::List));
        assert!(bench.requests().is_empty(), "offline nothing is read");
        let body = view.body(
            Level::Workspace(workspace()),
            true,
            80,
            Keys::compiled(),
            &Theme::default(),
            None,
        );
        assert_eq!(body, Body::Empty(UNAVAILABLE, UNAVAILABLE_NEXT));
        // Even with rows held from before.
        let (_bench, view) = holding(set());
        let body = view.body(
            Level::Project(workspace(), agy()),
            true,
            80,
            Keys::compiled(),
            &Theme::default(),
            None,
        );
        assert_eq!(body, Body::Empty(UNAVAILABLE, UNAVAILABLE_NEXT));
    }

    #[test]
    fn u_and_d_wait_for_the_write_in_flight_and_reread_on_failure() {
        let bench = Bench::new();
        let mut view = ComponentsView::default();
        let ctx = bench.ctx(PaneId::List);
        view.mark_stale();
        view.read_if_due(workspace(), &ctx);
        // MOD-117 M3 D13: the rows and their states; the states' read stays out below, so the
        // re-reads after a failure ask for the rows alone.
        assert_eq!(bench.requests().len(), 2);
        let _ = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set(), untouched()))),
            None,
            &ctx,
        );
        let _ = bench.emit.take();

        // First `u` sends `SetComponentUse`; a second `u` and `d` are ignored while in flight.
        let project = Level::Project(workspace(), agy());
        bench.press(&mut view, project, "u", PaneId::List);
        assert_eq!(bench.requests().len(), 1);
        bench.press(&mut view, project, "u", PaneId::List);
        assert!(bench.requests().is_empty(), "second `u` waits");
        bench.press(&mut view, Level::Workspace(workspace()), "d", PaneId::List);
        assert!(!view.has_question(), "`d` is ignored while `u` writes");

        // An unrelated `AddComponent` reply (`landed: Some`) does not clear `writing`.
        let _ = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(set(), untouched()),
                landed: Some(ComponentId::new()),
            })),
            None,
            &ctx,
        );
        let _ = bench.emit.take();
        bench.press(&mut view, project, "u", PaneId::List);
        assert!(bench.requests().is_empty());

        // `Failed` clears `writing`, tells the error, and marks stale so `read_if_due` re-reads.
        let _ = view.on_reply(
            &StoreReply::Failed {
                request: SET_COMPONENT_USE,
                message: "port taken".to_owned(),
            },
            None,
            &ctx,
        );
        assert_eq!(
            view.question,
            Some(Question::Told("The use was not set: port taken".to_owned()))
        );
        bench.press(&mut view, project, "n", PaneId::List);
        view.read_if_due(workspace(), &ctx);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::WorkspaceComponents(workspace())]),
            "failure marks the workspace stale for an immediate re-read"
        );
        let _ = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set(), untouched()))),
            None,
            &ctx,
        );
        let _ = bench.emit.take();

        // Now `d` -> `y` sends `RemoveComponent`; a second `d` or `u` waits until `ComponentsChanged`.
        let ws = Level::Workspace(workspace());
        bench.press(&mut view, ws, "d", PaneId::List);
        bench.press(&mut view, ws, "y", PaneId::List);
        assert_eq!(bench.requests().len(), 1);
        bench.press(&mut view, ws, "d", PaneId::List);
        assert!(!view.has_question(), "second `d` is ignored while removing");
        bench.press(&mut view, project, "u", PaneId::List);
        assert!(bench.requests().is_empty(), "`u` waits while removing");

        let _ = view.on_reply(
            &StoreReply::Failed {
                request: REMOVE_COMPONENT,
                message: "not found".to_owned(),
            },
            None,
            &ctx,
        );
        assert_eq!(
            view.question,
            Some(Question::Told(
                "The component was not removed: not found".to_owned()
            ))
        );
        bench.press(&mut view, ws, "n", PaneId::List);
        view.read_if_due(workspace(), &ctx);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::WorkspaceComponents(workspace())])
        );
    }

    /// MOD-117 M3 D13: the workspace rows' `status` is the workspace instance's state, with
    /// `+own: n up` for the own instances running; a project-only row shows its own.
    #[test]
    fn the_status_column_shows_each_instance_state() {
        let (_bench, view) = with_status(status());
        let lines = text(&view, Level::Workspace(workspace()));
        assert_eq!(status_cell(&lines, "db"), "healthy", "{lines:#?}");
        assert_eq!(status_cell(&lines, "cache"), "stopped +own: 1 up");
        assert_eq!(status_cell(&lines, "cloud"), "absent");
        assert_eq!(status_cell(&lines, "search"), "starting");
        // Before any read, every cell is a dash.
        let (_bench, view) = holding(set());
        let lines = text(&view, Level::Workspace(workspace()));
        for name in ["db", "cache", "cloud", "search"] {
            assert_eq!(status_cell(&lines, name), NO_STATUS, "{name}");
        }
    }

    /// MOD-117 M3 D13: a project row's `status` is the instance that project uses: the
    /// workspace's, its own, its project-only one, or a dash when it uses none.
    #[test]
    fn project_rows_show_the_used_instances_state() {
        let (_bench, view) = with_status(status());
        let lines = text(&view, Level::Project(workspace(), agy()));
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["name", "kind", "use", "status"]
        );
        assert_eq!(status_cell(&lines, "cache"), "running", "{lines:#?}");
        assert_eq!(status_cell(&lines, "cloud"), NO_STATUS);
        assert_eq!(status_cell(&lines, "db"), "healthy");
        assert_eq!(status_cell(&lines, "search"), "starting");
        let lines = text(&view, Level::Project(workspace(), htui()));
        assert_eq!(status_cell(&lines, "cache"), "stopped", "{lines:#?}");
    }

    /// MOD-117 M3 D11, D14: `space` starts a row's instance that is not running and stops one
    /// that is, telling which while the request is out.
    #[test]
    fn space_starts_a_stopped_instance_and_stops_a_running_one() {
        let (bench, mut view) = with_status(status());
        let toggled = |view: &mut ComponentsView| {
            let _ = view.on_reply(
                &StoreReply::ComponentToggled(Box::new(Toggled {
                    workspace: workspace(),
                    component: id_of("cache"),
                    of: InstanceOf::Workspace,
                    state: InstanceState::Healthy,
                    told: "done".to_owned(),
                })),
                None,
                &bench.ctx(PaneId::List),
            );
            let _ = bench.emit.take();
        };
        // `cache` (first) is stopped on the workspace's instance: started.
        let level = Level::Workspace(workspace());
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(
            bench.drained(),
            (
                want(&[StoreRequest::StartComponent {
                    component: id_of("cache"),
                    project: None,
                }]),
                vec!["starting cache\u{2026}".to_owned()]
            )
        );
        toggled(&mut view);
        // `db` (third) is healthy: stopped.
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(
            bench.drained(),
            (
                want(&[StoreRequest::StopComponent {
                    component: id_of("db"),
                    project: None,
                }]),
                vec!["stopping db\u{2026}".to_owned()]
            )
        );
        toggled(&mut view);
        // On agy's row `cache` is its own instance, running: stopped, for agy.
        let level = Level::Project(workspace(), agy());
        bench.press(&mut view, level, "K", PaneId::List);
        bench.press(&mut view, level, "K", PaneId::List);
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(
            bench.drained(),
            (
                want(&[StoreRequest::StopComponent {
                    component: id_of("cache"),
                    project: Some(agy()),
                }]),
                vec!["stopping cache (own instance of agy)\u{2026}".to_owned()]
            )
        );
        assert!(!view.has_question());
    }

    /// MOD-117 M3 D11: `space` on a project row that does not use the component is told, and
    /// sends nothing.
    #[test]
    fn space_on_an_unused_project_row_tells() {
        let (bench, mut view) = with_status(status());
        let level = Level::Project(workspace(), agy());
        // `cloud`, second, is unused by agy.
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(bench.drained(), (want(&[]), Vec::new()));
        assert_eq!(
            view.question,
            Some(Question::Told("agy does not use cloud".to_owned()))
        );
    }

    /// MOD-117 M3 D11: offline `space` says the components are unavailable and sends nothing.
    #[test]
    fn space_offline_tells_unavailable_and_sends_nothing() {
        let (mut bench, mut view) = with_status(status());
        bench.top_bar.store = "offline \u{b7} 3m".to_owned();
        bench.press(
            &mut view,
            Level::Workspace(workspace()),
            "space",
            PaneId::List,
        );
        assert_eq!(bench.drained(), (want(&[]), Vec::new()));
        assert_eq!(view.question, Some(Question::Told(UNAVAILABLE.to_owned())));
    }

    /// MOD-117 M3 D11: a second `space` while a start is out is ignored; a refusal is told as
    /// its message and frees the key.
    #[test]
    fn a_second_space_while_in_flight_is_ignored() {
        let (bench, mut view) = with_status(status());
        let level = Level::Workspace(workspace());
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(bench.requests().len(), 1);
        bench.press(&mut view, level, "space", PaneId::List);
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "space", PaneId::List);
        assert!(bench.requests().is_empty(), "one start or stop at a time");
        let _ = view.on_reply(
            &StoreReply::Failed {
                request: START_COMPONENT,
                message: "port 6379 of cache is in use on this box".to_owned(),
            },
            None,
            &bench.ctx(PaneId::List),
        );
        assert_eq!(
            view.question,
            Some(Question::Told(
                "port 6379 of cache is in use on this box".to_owned()
            ))
        );
        bench.press(&mut view, level, "n", PaneId::List);
        bench.press(&mut view, level, "space", PaneId::List);
        assert_eq!(bench.requests().len(), 1, "the refusal freed the key");
    }

    /// MOD-117 M3 D11, D13: a start's reply is told verbatim and the states are read again;
    /// with a status read already out, the new one waits for its answer.
    #[test]
    fn a_toggled_reply_tells_and_reads_status_again() {
        let (bench, mut view) = with_status(status());
        let ctx = bench.ctx(PaneId::List);
        let reply = StoreReply::ComponentToggled(Box::new(Toggled {
            workspace: workspace(),
            component: id_of("cache"),
            of: InstanceOf::Workspace,
            state: InstanceState::Healthy,
            told: "cache started \u{b7} healthy \u{b7} 127.0.0.1:6379".to_owned(),
        }));
        bench.press(
            &mut view,
            Level::Workspace(workspace()),
            "space",
            PaneId::List,
        );
        let _ = bench.emit.take();
        assert!(!view.on_reply(&reply, None, &ctx));
        assert_eq!(
            bench.drained(),
            (
                want(&[StoreRequest::ComponentStatus(workspace())]),
                vec!["cache started \u{b7} healthy \u{b7} 127.0.0.1:6379".to_owned()]
            )
        );
        // That read is out: the next toggle's re-read goes once it answers.
        let _ = view.on_reply(&reply, None, &ctx);
        assert!(bench.requests().is_empty(), "one status read in flight");
        let _ = view.on_reply(&StoreReply::ComponentStatus(Box::new(status())), None, &ctx);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::ComponentStatus(workspace())])
        );
        let _ = view.on_reply(&StoreReply::ComponentStatus(Box::new(status())), None, &ctx);
        assert!(bench.requests().is_empty());
    }

    /// MOD-117 M3 D13: without docker every cell is a dash and one line under the table is the
    /// host's sentence.
    #[test]
    fn without_docker_the_column_is_a_dash_and_one_line_says_why() {
        const WHY: &str = "no docker CLI on this box: install docker";
        let (_bench, view) = with_status(StatusRead {
            workspace: workspace(),
            states: Vec::new(),
            orphans: Vec::new(),
            docker: Some(WHY.to_owned()),
        });
        let lines = text(&view, Level::Workspace(workspace()));
        for name in ["db", "cache", "cloud", "search"] {
            assert_eq!(status_cell(&lines, name), NO_STATUS, "{name}");
        }
        assert_eq!(lines[5], WHY, "{lines:#?}");
        assert_eq!(lines[6], "");
        assert_eq!(lines.iter().filter(|line| *line == WHY).count(), 1);
        let lines = text(&view, Level::Project(workspace(), agy()));
        assert_eq!(status_cell(&lines, "db"), NO_STATUS);
        assert_eq!(lines[5], WHY, "{lines:#?}");
    }

    /// MOD-117 M3 D13: a refused status read (offline, `--demo`, no runtime) leaves the dashes
    /// and draws no line.
    #[test]
    fn a_refused_status_read_leaves_dashes_and_no_line() {
        let bench = Bench::new();
        let mut view = ComponentsView::default();
        let ctx = bench.ctx(PaneId::List);
        view.mark_stale();
        view.read_if_due(workspace(), &ctx);
        let _ = view.on_reply(
            &StoreReply::WorkspaceComponents(Box::new(read(set(), untouched()))),
            None,
            &ctx,
        );
        let _ = view.on_reply(
            &StoreReply::Failed {
                request: COMPONENT_STATUS,
                message: "no agent runtime in this build".to_owned(),
            },
            None,
            &ctx,
        );
        let _ = bench.emit.take();
        assert!(!view.has_question());
        let lines = text(&view, Level::Workspace(workspace()));
        assert_eq!(status_cell(&lines, "db"), NO_STATUS);
        assert_eq!(lines[5], "", "{lines:#?}");
        // The next read goes: the refused one is no longer out.
        view.read_status(workspace(), &ctx);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::ComponentStatus(workspace())])
        );
    }

    /// MOD-117 M3 D7, D12: a removal's reply retires the component's containers, then syncs the
    /// workspace's component secrets.
    #[test]
    fn a_remove_sends_retire_then_sync() {
        let (bench, mut view) = holding(set());
        let level = Level::Workspace(workspace());
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "d", PaneId::List);
        bench.press(&mut view, level, "y", PaneId::List);
        let _ = bench.emit.take();
        let _ = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(set(), untouched()),
                landed: None,
            })),
            None,
            &bench.ctx(PaneId::List),
        );
        assert_eq!(
            bench.sent(),
            want(&[
                StoreRequest::RetireComponents(Retire::Component {
                    workspace: workspace(),
                    component: id_of("cloud"),
                }),
                StoreRequest::SyncComponentSecrets(ComponentSync::Workspace(workspace())),
            ])
        );
        // The retire's reply is told verbatim.
        let _ = view.on_reply(
            &StoreReply::ComponentsRetired(Box::new(component_host::RetireReport {
                removed: vec!["htui-3f9a2c41-cloud-aws-1".to_owned()],
                told: "removed htui-3f9a2c41-cloud-aws-1".to_owned(),
                failed: false,
            })),
            None,
            &bench.ctx(PaneId::List),
        );
        assert_eq!(bench.errors(), ["removed htui-3f9a2c41-cloud-aws-1"]);
    }

    /// C-L6: a retire that removed nothing and failed at nothing says nothing, so the files'
    /// line stays; a failure is said.
    #[test]
    fn a_retire_with_nothing_removed_says_nothing() {
        let (bench, mut view) = holding(set());
        let ctx = bench.ctx(PaneId::List);
        let _ = bench.emit.take();
        for told in [
            "no container to remove",
            "no docker CLI on this box: nothing to remove here",
        ] {
            let _ = view.on_reply(
                &StoreReply::ComponentsRetired(Box::new(component_host::RetireReport {
                    removed: Vec::new(),
                    told: told.to_owned(),
                    failed: false,
                })),
                None,
                &ctx,
            );
        }
        assert!(bench.errors().is_empty(), "{:?}", bench.errors());
        const FAILED: &str = "the containers were not removed: boom; remove them with `docker rm`";
        let _ = view.on_reply(
            &StoreReply::ComponentsRetired(Box::new(component_host::RetireReport {
                removed: Vec::new(),
                told: FAILED.to_owned(),
                failed: true,
            })),
            None,
            &ctx,
        );
        assert_eq!(bench.errors(), [FAILED]);
    }

    /// C-L3: a sync refused for want of a host is absorbed; any other refusal is said on the
    /// status line.
    #[test]
    fn only_a_hostless_sync_refusal_is_absorbed() {
        let (bench, mut view) = holding(set());
        let ctx = bench.ctx(PaneId::List);
        let _ = bench.emit.take();
        for message in [
            crate::agent_worker::COMPONENTS_OFF,
            crate::store_worker::NO_AGENT_RUNTIME,
        ] {
            let _ = view.on_reply(
                &StoreReply::Failed {
                    request: SYNC_COMPONENT_SECRETS,
                    message: message.to_owned(),
                },
                None,
                &ctx,
            );
        }
        assert!(bench.errors().is_empty(), "{:?}", bench.errors());
        let _ = view.on_reply(
            &StoreReply::Failed {
                request: SYNC_COMPONENT_SECRETS,
                message: "the components need the database".to_owned(),
            },
            None,
            &ctx,
        );
        assert_eq!(
            bench.errors(),
            ["sync_component_secrets: the components need the database"]
        );
    }

    /// MOD-117 M3 D12: a use leaving `own` retires that project's instance; any other use only
    /// syncs.
    #[test]
    fn leaving_own_retires_that_instance() {
        let (bench, mut view) = holding(set());
        let level = Level::Project(workspace(), agy());
        let changed = |view: &mut ComponentsView| {
            let _ = view.on_reply(
                &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                    read: read(set(), untouched()),
                    landed: None,
                })),
                None,
                &bench.ctx(PaneId::List),
            );
        };
        // `cache` is agy's own: next is not used.
        bench.press(&mut view, level, "u", PaneId::List);
        let _ = bench.emit.take();
        changed(&mut view);
        assert_eq!(
            bench.sent(),
            want(&[
                StoreRequest::RetireComponents(Retire::Instance {
                    workspace: workspace(),
                    component: id_of("cache"),
                    project: agy(),
                }),
                StoreRequest::SyncComponentSecrets(ComponentSync::Workspace(workspace())),
            ])
        );
        // `db` is on the workspace's: next is own, nothing to retire.
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "J", PaneId::List);
        bench.press(&mut view, level, "u", PaneId::List);
        let _ = bench.emit.take();
        changed(&mut view);
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::SyncComponentSecrets(
                ComponentSync::Workspace(workspace())
            )])
        );
    }

    /// MOD-117 M3 D7: an add's reply (the wizard's) syncs the workspace's component secrets and
    /// retires nothing.
    #[test]
    fn an_add_sends_sync() {
        let (bench, mut view) = holding(set());
        let _ = view.on_reply(
            &StoreReply::ComponentsChanged(Box::new(ComponentsChange {
                read: read(set(), untouched()),
                landed: Some(id_of("db")),
            })),
            None,
            &bench.ctx(PaneId::List),
        );
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::SyncComponentSecrets(
                ComponentSync::Workspace(workspace())
            )])
        );
    }

    /// MOD-117 M3 D4, D13: containers of no stored component are named under the workspace's
    /// table, never on a project's.
    #[test]
    fn orphans_are_shown_under_the_table() {
        let (_bench, view) = with_status(StatusRead {
            orphans: vec!["old".to_owned(), "older".to_owned()],
            ..status()
        });
        let lines = text(&view, Level::Workspace(workspace()));
        assert_eq!(lines[5], format!("{ORPHANS}: old, older"), "{lines:#?}");
        assert_eq!(status_cell(&lines, "db"), "healthy");
        let lines = text(&view, Level::Project(workspace(), agy()));
        assert!(
            !lines.iter().any(|line| line.starts_with(ORPHANS)),
            "{lines:#?}"
        );
    }

    #[test]
    fn j_k_scroll_keeps_the_selected_component_in_view() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut many = set();
        many.components.clear();
        many.uses.clear();
        for n in 0..10_u128 {
            let name = format!("db-{n:02}");
            many.components
                .push(component(n, "postgres", &name, &["main"], n as u16, None));
        }
        let (bench, mut view) = holding(many);
        let level = Level::Workspace(workspace());
        let draw = |view: &ComponentsView| -> String {
            let mut terminal = Terminal::new(TestBackend::new(80, 5)).expect("test terminal");
            let ctx = bench.ctx(PaneId::List);
            terminal
                .draw(|frame| {
                    let _ = view.render(frame, frame.area(), level, &ctx, None);
                })
                .expect("draw");
            let buf = terminal.backend().buffer();
            (0..5)
                .map(|y| {
                    (0..80)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 5-row viewport: header + rows 0..3. Stepping down to row 8 must scroll `db-08` in.
        for _ in 0..8 {
            bench.press(&mut view, level, "J", PaneId::List);
        }
        let screen = draw(&view);
        assert!(screen.contains("db-08"), "{screen}");

        // Stepping back up to row 0 brings the header and `db-00` back into view.
        for _ in 0..8 {
            bench.press(&mut view, level, "K", PaneId::List);
        }
        let screen = draw(&view);
        assert!(screen.contains("db-00"), "{screen}");
        assert!(screen.contains("name "), "{screen}");
    }

    #[test]
    fn empty_components_names_the_new_key_and_hint_leads_with_it() {
        let mut empty = set();
        empty.components.clear();
        empty.uses.clear();
        let (_bench, view) = holding(empty);

        let body_text = |level: Level, keys: &Keys| -> String {
            match view.body(level, false, 100, keys, &Theme::default(), None) {
                Body::Lines(lines) => lines[0].to_string(),
                other => panic!("expected lines: {other:?}"),
            }
        };

        let ws = Level::Workspace(workspace());
        let project = Level::Project(workspace(), agy());
        assert_eq!(
            body_text(ws, Keys::compiled()),
            format!("{NO_COMPONENTS} \u{b7} N adds one")
        );
        assert_eq!(
            body_text(project, Keys::compiled()),
            format!("{NO_PROJECT_COMPONENTS} \u{b7} N adds one")
        );

        let rebound = crate::keys::load_str("version = 2\n[workspaces]\nnew = [\"a\"]\n")
            .expect("rebind loads");
        assert_eq!(
            body_text(ws, &rebound),
            format!("{NO_COMPONENTS} \u{b7} a adds one")
        );
        let unbound =
            crate::keys::load_str("version = 2\n[workspaces]\nnew = []\n").expect("unbind loads");
        assert_eq!(body_text(ws, &unbound), NO_COMPONENTS);

        assert!(
            Keys::compiled()
                .hint(views::WORKSPACES_COMPONENTS, HINT_WORKSPACE)
                .starts_with("N new"),
        );
        assert!(
            Keys::compiled()
                .hint(views::WORKSPACES_COMPONENTS, HINT_PROJECT)
                .starts_with("N new"),
        );
    }
}
