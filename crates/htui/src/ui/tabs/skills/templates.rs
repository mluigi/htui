//! The Templates view of the Skills tab (MOD-9 milestone 1; plan D6, D11–D14; blueprint D19, D20,
//! D27): the scope's prompt templates as a tree, any version's body, a line diff between two
//! versions or a version and the compiled default, and an editor that saves through `parse`.
//!
//! Every read and write goes through `StoreRequest` (`R-NF-3`): the view holds no store handle
//! and no `UserId`, renders from the last `TemplatesSnapshot` and never patches a row into it.
//! `parse` is the only validator, run on `Ctrl+S` and on an `$EDITOR` return; the store runs it
//! again behind the compare-and-set (plan D4), so a body the view let through cannot land broken.
//!
//! A save **lands on its own reply** (MOD-59): only a `TemplateSaved` while the save is in flight
//! closes the editor; a plain `Templates` read never does, so a read served ahead of the save
//! leaves the editor, the token and `busy` alone. A `TemplatesStale` keeps the draft and moves the
//! token to the head as it is now.
//!
//! The token a save carries is the head version when the editor opened, not the version shown:
//! editing v1 while v3 is head saves v4 (plan D1, OQ-5).

use core::cell::Cell;

use htui_core::model::{ProjectId, PromptTemplate};
use htui_core::prompt::edit_help::{self, HelpTarget};
use htui_core::prompt::{TemplateError, TemplateRole, body_of, parse};
use htui_core::store::invalid_template_name;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::agent_help::{AgentHelp, HelpOutcome, Report, accepted};
use super::{
    Detail, DetailPane, framed, holder, joined, render_detail, view_chips, view_chips_if_room,
};
use crate::app::{Action, Ctx, Handled};
use crate::editor::{ExternalEdit, ExternalEditOutcome, NO_CHANGES, WAIT_FLAG, edited};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::templates::{READ_NAME, REQUEST_NAMES, TemplateBody, TemplatesSnapshot};
use crate::ui::cells;
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{Field, Form, Value};
use crate::ui::kit::list::{self, Row as ListRow, RowKind};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::{Focus, Pane as KitPane, capture_area};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::shell::{HiddenBy, PaneId};
use crate::ui::{FieldOutcome, TextArea, TextField, diff};
use crossterm::event::KeyEvent;

/// The save's `StoreRequest::name`, what `busy` holds while it is in flight.
const SAVE_NAME: &str = REQUEST_NAMES[1];

/// How many rows the notice may wrap to before it is cut; one when it fits.
const NOTICE_LINES: usize = 2;

/// A template row's name field, in cells: a name is fitted to it with `cells::fit`, so the head
/// and the role stay on the row and in their columns.
const NAME_WIDTH: usize = 13;

/// The help column's width, borders included: `{{failure_reason}} section required`, the widest
/// placeholder line (a handoff's), is 35 chars.
const HELP_WIDTH: u16 = 38;

/// The pane before the first reply.
const NOT_READ: &str = "templates not read yet";

/// [`NOT_READ`]'s next step (MOD-115 M4 E5).
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// The pane after a refused read, before the message.
const UNAVAILABLE: &str = "templates unavailable";

/// A version key on a project header row.
const SELECT_A_TEMPLATE: &str = "select a template";

/// [`SELECT_A_TEMPLATE`]'s next step, through `TEMPLATES_BROWSE`.
const SELECT_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "chooses one"),
    Hint::One(Act::New, "creates one"),
];

/// [`SELECT_A_TEMPLATE`]'s next step while the body pane holds the focus beside the tree (MOD-115
/// M4 RV3-M1): the list's motion scrolls the pane there, so the step is the key that focuses the
/// tree.
const SELECT_FOCUS_HINT: HintSpec = &[
    Hint::One(Act::PrevPane, "focuses the list"),
    Hint::One(Act::New, "creates one"),
];

/// [`SELECT_FOCUS_HINT`] while the shell's activity pane holds the focus: the next pane after it
/// is the tree.
const SELECT_FROM_ACTIVITY_HINT: HintSpec = &[
    Hint::One(Act::NextPane, "focuses the list"),
    Hint::One(Act::New, "creates one"),
];

/// [`SELECT_A_TEMPLATE`]'s next step while `layout.toggle_list` hides the tree.
const SELECT_SHOW_HINT: HintSpec = &[
    Hint::One(Act::LayoutToggleList, "shows the list"),
    Hint::One(Act::New, "creates one"),
];

/// [`SELECT_A_TEMPLATE`]'s next step while another pane is zoomed.
const SELECT_UNZOOM_HINT: HintSpec = &[
    Hint::One(Act::LayoutZoom, "shows the list"),
    Hint::One(Act::New, "creates one"),
];

/// [`SELECT_A_TEMPLATE`]'s next step while the preset has no tree.
const SELECT_PRESET_HINT: HintSpec = &[
    Hint::One(Act::LayoutNextPreset, "changes the layout"),
    Hint::One(Act::New, "creates one"),
];

/// Whether the tree is on screen beside the body pane, and why not (MOD-115 M4 RV3-M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListShown {
    /// It is: the tree leads the view.
    On,
    /// It is not, for the shell's reason: the body pane leads the view.
    Off(Option<HiddenBy>),
}

/// [`SELECT_A_TEMPLATE`]'s next step for where the tree is and which pane holds the focus: the
/// list's motion only while the tree has it (`Step::by_focus` scrolls the body otherwise).
fn select_hint(list: ListShown, focus: PaneId) -> HintSpec {
    match list {
        ListShown::On if focus == PaneId::List => SELECT_HINT,
        ListShown::On if focus == PaneId::Activity => SELECT_FROM_ACTIVITY_HINT,
        ListShown::On => SELECT_FOCUS_HINT,
        ListShown::Off(Some(HiddenBy::Zoom)) => SELECT_UNZOOM_HINT,
        ListShown::Off(Some(HiddenBy::Preset)) => SELECT_PRESET_HINT,
        ListShown::Off(Some(HiddenBy::Toggle) | None) => SELECT_SHOW_HINT,
    }
}

/// [`SELECT_HINT`] (or the step that replaces it) with every key unbound.
const SELECT_NEXT: &str = "a template row shows its body here";

/// `Ctrl+S` on a phase body that never places `{{item}}` (ANA-5 §4.1: warn, never refuse). `save`
/// is `FormSave`'s label through `TEMPLATES_EDITOR` (MOD-67 M6 D4); with none bound the sentence
/// says a save.
fn omits_item(save: Option<&str>) -> String {
    let warning = "this phase template never places {{item}}";
    match save {
        Some(save) => format!("{warning} \u{2014} {save} again saves anyway"),
        None => format!("{warning} \u{2014} saving again saves anyway"),
    }
}

/// `Esc` over a modified draft, the first time (OQ-6).
const UNSAVED: &str = "unsaved changes \u{2014} Esc again discards";

/// A save went out.
const SAVING: &str = "saving\u{2026}";

/// Every Browse key (plan D13; MOD-67 M4 D9), through [`views::TEMPLATES_BROWSE`]: the shell's
/// activity pane's hint (M4 C8); the tree and the body show their own ([`LIST_HINT`],
/// [`DETAIL_HINT`]). `move`
/// after `j/k` is dropped: the row would be 104 cells with ` · ` separators (blueprint §1 item 1).
/// The view switch shows its first two chords, `h/l view` (MOD-67 M4 R1 L2): 99 cells.
const BROWSE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::Pair(Act::SkillsPrevVersion, Act::SkillsNextVersion, "version"),
    Hint::One(Act::SkillsBase, "base"),
    Hint::One(Act::SkillsDiff, "diff"),
    Hint::One(Act::TemplatesDiffDefault, "default"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::SkillsEditExternally, "$EDITOR"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::Reload, "reload"),
    Hint::Pair(Act::SkillsPrevView, Act::SkillsSwitchView, "view"),
];

/// The tree pane's keys while browsing (MOD-115 M4 E5, Q2: a pane shows its own keys): the
/// tree's motion, as every list's hint leads with it, then a new template and a reload, 22 of
/// its 28 cells. The view switch is the chips' (L-skills repair 1).
const LIST_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::One(Act::New, "new"),
    Hint::One(Act::Reload, "reload"),
];

/// The body pane's keys while browsing (MOD-115 M4 E5): the shown template's; [`BROWSE_HINT`] is
/// all of them, on the shell's activity pane.
const DETAIL_HINT: HintSpec = &[
    Hint::Pair(Act::SkillsPrevVersion, Act::SkillsNextVersion, "version"),
    Hint::One(Act::SkillsBase, "base"),
    Hint::One(Act::SkillsDiff, "diff"),
    Hint::One(Act::TemplatesDiffDefault, "default"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::SkillsEditExternally, "$EDITOR"),
];

/// The pane's keys while its lines overflow it, through [`views::TEMPLATES_BROWSE`]: they close
/// the detail pane's hints while it is focused, after [`DETAIL_HINT`], so a narrow pane drops
/// them first (MOD-115 M4 E5, T3; MOD-82 carried: no key literal in the title).
const SCROLL_HINT: HintSpec = &[
    Hint::Pair(Act::PaneScrollDown, Act::PaneScrollUp, "scroll"),
    Hint::Pair(Act::PanePageUp, Act::PanePageDown, "page"),
];

/// The hint row while naming a new template, through [`views::TEMPLATES_PROMPT`]: the field's
/// `field.submit` in force (MOD-115 M4 MD-A) and its `Esc`, never rebound (M2 MD7).
const NAMING_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "create"),
    Hint::Text("Esc cancel"),
];

/// The hint row in the editor, through [`views::TEMPLATES_EDITOR`], after the cursor's
/// `L{line}:C{col}` (D20). `skills.ask_agent` is MOD-55's `Ctrl+G` (MOD-67 M4 D9). Save and the
/// way out lead: the draft pane beside the placeholders holds only some of the keys at 100
/// columns, and the kit pane drops them whole from the end (`kit::pane::fit_hints`; MOD-115 M4
/// L-skills repair 1, T3).
const EDIT_HINT: HintSpec = &[
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
    Hint::One(Act::SkillsAskAgent, "ask agent"),
    Hint::One(Act::FormExternalEditor, "$EDITOR"),
];

/// The hint row while a `Ctrl+E` handoff holds the draft: `$EDITOR` has the keys.
const HANDED_OFF_HINT: HintSpec = &[Hint::Text("the draft is in $EDITOR")];

/// The review phase's wire contract, the one a reviewer's output is parsed by (ANA-5 `:1323-1331`).
const REVIEW_WIRE: &str = "wire: first 3 lines `---` / `verdict: approve|request-changes` / `---`";

/// The judge's wire contract (ANA-5 `:1333-1344`).
const JUDGE_WIRE: &str = "wire: end with one ```json block {winner, reasons}";

/// `TemplatesStale` over an open editor (plan D11). The view's own sentence, not the Settings
/// tab's `changed_elsewhere(retry)`, which names its editor's retry key, not this one's. `save` is
/// `FormSave`'s label through `TEMPLATES_EDITOR` (MOD-67 M6 D4); with none bound the sentence
/// says what saving writes.
fn template_changed_elsewhere(head: i32, save: Option<&str>) -> String {
    let next = head + 1;
    match save {
        Some(save) => format!(
            "saved elsewhere since you opened it \u{2014} v{head} is now the latest; your draft is \
             kept and {save} saves it as v{next}"
        ),
        None => format!(
            "saved elsewhere since you opened it \u{2014} v{head} is now the latest; your draft is \
             kept and saving writes it as v{next}"
        ),
    }
}

/// MOD-59 D5: a save that applied although its re-read failed. It landed; the view still draws
/// what it held, and `reload` (`Reload`'s label through `TEMPLATES_BROWSE`, MOD-67 M6 D4) reads
/// again; with none bound the clause goes.
fn landed_unread(landed: &str, why: &str, reload: Option<&str>) -> String {
    match reload {
        Some(reload) => format!("{landed} \u{2014} the re-read failed, {reload} reloads: {why}"),
        None => format!("{landed} \u{2014} the re-read failed: {why}"),
    }
}

/// The Templates view. Holds no store handle and no `UserId` (`R-NF-3`).
#[derive(Debug, Default)]
pub(super) struct TemplatesView {
    /// The last read, or `None` before the first reply.
    snapshot: Option<TemplatesSnapshot>,
    /// `Some(message)` after a refused `READ_NAME`: the pane says so instead of a stale tree.
    unavailable: Option<String>,
    /// The highlighted row, an index into [`rows`](TemplatesView::rows).
    cursor: usize,
    /// The version shown for the selected name; `None` is the head.
    shown: Option<i32>,
    /// What `d` diffs against, once `b` or `D` chose it; `None` is the shown version's
    /// predecessor.
    base: Option<DiffBase>,
    /// Which pane the Browse layout shows.
    pane: Pane,
    /// The pane's first drawn row (`J`/`K`, `PageDown`/`PageUp`). Back to the top whenever the
    /// pane shows something else: another row, another version, the other pane.
    scroll: Scroll,
    /// The pane's rows at the last draw, what [`scroll`](TemplatesView::scroll) clamps against. A
    /// `Cell` for [`page`](TemplatesView::page)'s reason.
    pane_rows: Cell<usize>,
    /// Browsing, naming a new template, or editing one.
    mode: Mode,
    /// The write in flight, by `StoreRequest::name`. One at a time (`settings/prompt.rs`'s rule):
    /// the staleness index keeps only the newest request of a kind.
    busy: Option<&'static str>,
    /// The last outcome, on the view's last rows.
    notice: Option<Notice>,
    /// What `E`/`Ctrl+E` asked `$EDITOR` for, until `on_external_edit`.
    external: Option<Pending>,
    /// The editor's last drawn height: what `PageUp`/`PageDown` move by. A `Cell` because the
    /// height is known only in `render(&self)`.
    page: Cell<u16>,
}

/// One row of the tree, derived from the snapshot on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    /// A project header: its slug.
    Project(ProjectId),
    /// One template name, all its versions.
    Template {
        /// Whose.
        project: ProjectId,
        /// Which.
        name: String,
    },
}

impl Row {
    /// The project the row belongs to.
    fn project(&self) -> ProjectId {
        match self {
            Self::Project(project) | Self::Template { project, .. } => *project,
        }
    }
}

/// What `d` diffs the shown version against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffBase {
    /// One stored version (`b`).
    Version(i32),
    /// The compiled default, `prompt::body_of` (`D`, OQ-7).
    Default,
}

/// The right-hand pane in Browse.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Pane {
    /// The shown version's body.
    #[default]
    Body,
    /// The diff from the base to the shown version.
    Diff,
}

/// What the keys are doing.
#[derive(Debug, Default)]
enum Mode {
    /// Moving through the tree.
    #[default]
    Browse,
    /// Typing a new template's name (`n`).
    Naming {
        /// The project the new name goes into.
        project: ProjectId,
        /// The name.
        field: TextField,
    },
    /// The in-app editor (`e`, `Enter` on a new name, an `$EDITOR` return).
    Editing(Editor),
}

/// An open editor. Never `Debug`s a body.
struct Editor {
    /// The template's project.
    project: ProjectId,
    /// The template's name; its role is `TemplateRole::of_name(name)`.
    name: String,
    /// The head version when the editor opened: the compare-and-set token (`None`: a new name).
    token: Option<i32>,
    /// The version the draft started from, for the title (`None`: a new name).
    from: Option<i32>,
    /// The draft.
    area: TextArea,
    /// The text the draft started from: `Esc` asks only when the draft differs.
    original: String,
    /// The phase body's missing `{{item}}` was warned about; the next `Ctrl+S` saves anyway.
    confirm_item: bool,
    /// `Esc` warned about unsaved changes; the next one discards.
    esc_armed: bool,
    /// The body the save in flight carries: what tells a draft typed on since from the one that
    /// was saved.
    sent: Option<String>,
    /// MOD-55: the agent help, while open; the draft is locked under it. Boxed: it would
    /// otherwise set the size of every [`Mode`].
    help: Option<Box<AgentHelp>>,
}

impl Editor {
    /// An editor over `text` (line ends normalised by `TextArea::with_text`), cursor at byte 0.
    fn new(
        project: ProjectId,
        name: String,
        token: Option<i32>,
        from: Option<i32>,
        text: &str,
    ) -> Self {
        let area = TextArea::with_text(text);
        Self {
            project,
            name,
            token,
            from,
            original: area.text().to_owned(),
            area,
            confirm_item: false,
            esc_armed: false,
            sent: None,
            help: None,
        }
    }
}

/// Lengths, never the text: `original` and `sent` are the body, as the draft is (`TextArea`'s
/// rule).
impl core::fmt::Debug for Editor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Editor")
            .field("project", &self.project)
            .field("name", &self.name)
            .field("token", &self.token)
            .field("from", &self.from)
            .field("area", &self.area)
            .field("original_len", &self.original.len())
            .field("confirm_item", &self.confirm_item)
            .field("esc_armed", &self.esc_armed)
            .field("sent_len", &self.sent.as_ref().map(String::len))
            .field("help", &self.help)
            .finish()
    }
}

/// An `$EDITOR` handoff in flight.
///
/// The editor travels with it: `Edited` opens it on the returned text, and a `Ctrl+E` handoff
/// that came back with nothing puts it back as it was.
#[derive(Debug)]
struct Pending {
    /// The editor the outcome opens, or returns to.
    editor: Editor,
    /// Whether the handoff came from the in-app editor (`Ctrl+E`) rather than from Browse (`E`).
    resume: bool,
}

/// One line of report.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// Dim.
    Info(String),
    /// `theme.error`: something the user has to act on.
    Error(String),
}

impl From<Report> for Notice {
    fn from(report: Report) -> Self {
        match report {
            Report::Info(text) => Self::Info(text),
            Report::Error(text) => Self::Error(text),
        }
    }
}

/// Where a `parse` error points: the opening `{{` for the three that have one, and `None` for
/// `MissingRequired`, whose mistake is the body as a whole (the cursor then goes to the end).
fn error_at(err: &TemplateError) -> Option<usize> {
    match err {
        TemplateError::UnknownPlaceholder { at, .. }
        | TemplateError::WrongRole { at, .. }
        | TemplateError::Unterminated { at } => Some(*at),
        TemplateError::MissingRequired { .. } => None,
    }
}

impl TemplatesView {
    /// A bracketed paste into the name prompt or the editor (MOD-22 review M-1); `false` when
    /// nothing here is taking text.
    pub(super) fn on_paste(&mut self, text: &str) -> bool {
        match &mut self.mode {
            Mode::Browse => return false,
            Mode::Naming { field, .. } => {
                field.on_paste(text);
            }
            Mode::Editing(editor) => {
                // MOD-55: an open help takes the paste (its request field, or nothing); the draft
                // under it is locked.
                if let Some(help) = editor.help.as_mut() {
                    help.on_paste(text);
                    return true;
                }
                editor.area.on_paste(text);
                editor.confirm_item = false;
                editor.esc_armed = false;
                self.notice = None;
            }
        }
        true
    }

    /// The browse mode's stack, whatever mode the view is in (MOD-115 review).
    pub(super) const fn browse_stack() -> Stack<'static> {
        views::TEMPLATES_BROWSE
    }

    /// The one place a mode maps to its stack (MOD-67 M4 D4, blueprint §6.5), always one: an
    /// open agent help's, else the mode's (a handed-off draft stays on the browse stack).
    /// `SkillsTab::key_stack`, `on_key` and the hint read it.
    pub(super) fn key_stack(&self) -> Stack<'static> {
        match &self.mode {
            Mode::Browse => views::TEMPLATES_BROWSE,
            Mode::Naming { .. } => views::TEMPLATES_PROMPT,
            Mode::Editing(editor) => editor
                .help
                .as_ref()
                .map_or(views::TEMPLATES_EDITOR, |help| help.key_stack()),
        }
    }

    /// Whether an editor or the name prompt is taking every key.
    pub(super) fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
    }

    /// The scope changed: the tree, the editor, the pending handoff and the write in flight all
    /// belong to the workspace that was left. The notice survives, as in `settings/prompt.rs`,
    /// because the scope change is often the consequence of what it reports.
    pub(super) fn on_scope_change(&mut self) {
        let notice = self.notice.take();
        *self = Self {
            notice,
            ..Self::default()
        };
    }

    /// A key the tab did not take for the view switch.
    pub(super) fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let stack = self.key_stack();
        match self.mode {
            Mode::Browse => self.on_browse_key(key, stack, ctx),
            Mode::Naming { .. } => self.on_naming_key(key, stack, ctx),
            Mode::Editing(_) => self.on_editor_key(key, stack, ctx),
        }
    }

    /// A reply addressed to the Skills tab.
    pub(super) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        // MOD-55: the open help sees every reply first (A-1: its per-state table is what makes a
        // stray frame harmless). Its frames match none of the arms below.
        if let Mode::Editing(editor) = &mut self.mode
            && let Some(help) = editor.help.as_mut()
        {
            let outcome = help.on_reply(reply, ctx);
            if outcome != HelpOutcome::Consumed {
                self.apply_help(outcome, ctx.keys());
            }
        }
        match reply {
            StoreReply::Templates(snapshot) => {
                if !in_scope(snapshot, ctx) {
                    return;
                }
                // A read never lands a save (MOD-59 D4): only the save's own reply does.
                self.snapshot = Some((**snapshot).clone());
                self.unavailable = None;
                self.clamp_cursor();
            }
            StoreReply::TemplateSaved {
                snapshot,
                project,
                name,
                version,
            } => match snapshot {
                Ok(snapshot) => {
                    if !in_scope(snapshot, ctx) {
                        return;
                    }
                    self.snapshot = Some((**snapshot).clone());
                    self.unavailable = None;
                    self.land_save(*project, name, *version, None, ctx.keys());
                    self.clamp_cursor();
                }
                // No snapshot to check the scope by: only the save in flight owns this reply, and
                // a scope change has already forgotten that (`on_scope_change`).
                Err(why) if self.busy == Some(SAVE_NAME) => {
                    if self.snapshot.is_none() {
                        self.unavailable = Some(why.clone());
                    }
                    self.land_save(*project, name, *version, Some(why), ctx.keys());
                }
                Err(_) => {}
            },
            StoreReply::TemplatesStale(snapshot) => {
                if !in_scope(snapshot, ctx) {
                    return;
                }
                self.snapshot = Some((**snapshot).clone());
                self.unavailable = None;
                if self.busy == Some(SAVE_NAME) {
                    self.busy = None;
                    if let Mode::Editing(editor) = &mut self.mode {
                        editor.sent = None;
                        if let Some(head) = snapshot.head(editor.project, &editor.name) {
                            // The draft stays; the token moves to the head the user has now been
                            // told about, so the next `Ctrl+S` is a deliberate overwrite-by-append.
                            editor.token = Some(head.version);
                            let save = ctx.keys().label(views::TEMPLATES_EDITOR, Act::FormSave);
                            self.notice = Some(Notice::Error(template_changed_elsewhere(
                                head.version,
                                save.as_deref(),
                            )));
                        }
                    }
                }
                self.clamp_cursor();
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            StoreReply::Failed { request, message } if REQUEST_NAMES.contains(request) => {
                // A refused save leaves the editor over its text: nothing was written.
                self.busy = None;
                if let Mode::Editing(editor) = &mut self.mode {
                    editor.sent = None;
                }
                self.notice = Some(Notice::Error(message.clone()));
            }
            _ => {}
        }
    }

    /// The `$EDITOR` handoff came back (plan D11, OQ-3). No handoff pending (the scope changed
    /// meanwhile): ignored.
    pub(super) fn on_external_edit(&mut self, outcome: ExternalEditOutcome, ctx: &mut Ctx<'_>) {
        let Some(Pending { mut editor, resume }) = self.external.take() else {
            return;
        };
        match outcome {
            ExternalEditOutcome::Edited(text) => {
                // The `Ctrl+S` gate minus the send: the cursor goes to the error, else to 0. The
                // gate parses the draft as the area holds it (line ends normalised), so the
                // error's byte is a byte of that text.
                editor.area = TextArea::with_text(&text);
                let text = editor.area.text().to_owned();
                editor.confirm_item = false;
                editor.esc_armed = false;
                self.notice = Some(match parse(TemplateRole::of_name(&editor.name), &text) {
                    Err(err) => {
                        editor.area.set_cursor(error_at(&err).unwrap_or(text.len()));
                        Notice::Error(err.to_string())
                    }
                    Ok(_) => Notice::Info(edited(
                        ctx.keys()
                            .label(views::TEMPLATES_EDITOR, Act::FormSave)
                            .as_deref(),
                    )),
                });
                self.mode = Mode::Editing(editor);
            }
            ExternalEditOutcome::Unchanged { quick } => {
                if resume {
                    self.mode = Mode::Editing(editor);
                }
                let wait = if quick { WAIT_FLAG } else { "" };
                self.notice = Some(Notice::Info(format!("{NO_CHANGES}{wait}")));
            }
            ExternalEditOutcome::Failed(message) => {
                if resume {
                    self.mode = Mode::Editing(editor);
                }
                self.notice = Some(Notice::Error(message));
            }
        }
    }

    /// Draws the view over the tab's body: the content and the notice row. Its keys are
    /// [`key_hint`](Self::key_hint), drawn on the pane that holds the keyboard (MOD-115 M4 C4).
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        // The notice wraps rather than clips (at most `NOTICE_LINES`): the stale sentence ends on
        // the version the next `Ctrl+S` writes, which is the one part the user must not lose.
        let (notice_text, tone) = match &self.notice {
            Some(Notice::Info(text)) => (text.as_str(), Tone::Info),
            Some(Notice::Error(text)) => (text.as_str(), Tone::Error),
            None => ("", Tone::Info),
        };
        let mut rows = wrapped(
            notice_text,
            usize::from(area.width.saturating_sub(1)).max(1),
        );
        rows.truncate(NOTICE_LINES);
        let notice_height = u16::try_from(rows.len().max(1)).unwrap_or(1);
        let [content, notice_row] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(notice_height)]).areas(area);
        match (&self.mode, self.handed_off()) {
            (Mode::Editing(editor), _) | (Mode::Browse, Some(editor)) => {
                self.render_editor(frame, content, editor, ctx);
            }
            (Mode::Naming { .. } | Mode::Browse, _) => self.render_browse(frame, content, ctx),
        }
        frame.render_widget(
            Paragraph::new(
                rows.into_iter()
                    .map(|line| notice(&format!(" {line}"), tone, ctx.theme))
                    .collect::<Vec<_>>(),
            ),
            notice_row,
        );
    }

    /// The keys of the shown mode (MOD-67 M6 T2), drawn on the pane that holds the keyboard and,
    /// for Browse, on the shell's activity pane (MOD-115 M4 C4, C8), through
    /// [`key_stack`](Self::key_stack): an open agent help's, the editor's with the cursor's
    /// `L:C` first, else the mode's.
    pub(super) fn key_hint(&self, keys: &Keys) -> String {
        match (&self.mode, self.handed_off()) {
            (Mode::Editing(editor), _) => match &editor.help {
                Some(help) => help.hint(keys),
                None => {
                    // MOD-115 M4 E5: the cursor's `L:C` leads, so a pane narrower than the row
                    // was (the Templates draft beside its placeholders) still shows it.
                    let (line, col) = editor.area.cursor_line_col();
                    joined(&[
                        format!("L{}:C{}", line + 1, col + 1),
                        keys.hint(self.key_stack(), EDIT_HINT),
                    ])
                }
            },
            (Mode::Browse, Some(_)) => keys.hint(self.key_stack(), HANDED_OFF_HINT),
            (Mode::Naming { .. }, _) => keys.hint(self.key_stack(), NAMING_HINT),
            (Mode::Browse, None) => keys.hint(self.key_stack(), BROWSE_HINT),
        }
    }

    // --- keys ----------------------------------------------------------------------------------

    /// Browse (plan D13; MOD-67 M4, blueprint §6.1): the first candidate through
    /// [`views::TEMPLATES_BROWSE`] this view acts on; a global act is the shell's. The tab took
    /// `skills.switch_view` first.
    ///
    /// MOD-115 M2 §7: only motion follows the focus ([`Step::by_focus`]): the tree's cursor
    /// with the tree focused, the pane's scroll with the pane focused, nothing with the activity
    /// pane focused. Every other act acts whatever pane is focused.
    fn on_browse_key(
        &mut self,
        key: KeyEvent,
        stack: Stack<'static>,
        ctx: &mut Ctx<'_>,
    ) -> Handled {
        let chord = ctx.pressed(&key);
        let (focus, rows) = (ctx.focus(), self.pane_rows.get());
        for act in ctx.keys().actions(stack, chord) {
            if Step::by_focus(act, focus, |step| self.scroll.follow(step, rows)) {
                return Handled::Consumed;
            }
            match act {
                Act::ListDown => self.move_cursor(true),
                Act::ListUp => self.move_cursor(false),
                Act::Reload => {
                    self.notice = None;
                    ctx.request(StoreRequest::Templates(ctx.scope.clone()));
                }
                Act::New => self.open_naming(),
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                Act::SkillsPrevVersion
                | Act::SkillsNextVersion
                | Act::SkillsBase
                | Act::SkillsDiff
                | Act::TemplatesDiffDefault
                | Act::Edit
                | Act::SkillsEditExternally => {
                    self.notice = None;
                    match self.selected_template() {
                        Some((project, name)) => self.on_template_key(act, project, name, ctx),
                        None if !self.rows().is_empty() => {
                            self.notice = Some(Notice::Info(SELECT_A_TEMPLATE.to_owned()));
                        }
                        None => {}
                    }
                }
                _ => continue, // a global act
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// A version, diff or edit act with a template under the cursor.
    fn on_template_key(&mut self, act: Act, project: ProjectId, name: String, ctx: &Ctx<'_>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let versions: Vec<&PromptTemplate> = snapshot
            .projects
            .iter()
            .filter(|entry| entry.project_id == project)
            .flat_map(|entry| entry.templates.iter())
            .filter(|row| row.name == name)
            .collect();
        let (Some(head), Some(shown)) = (
            snapshot.head(project, &name),
            self.shown_row(snapshot, project, &name),
        ) else {
            return;
        };
        let (head, shown_version, shown_body) = (head.version, shown.version, shown.body.clone());
        let index = versions
            .iter()
            .position(|row| row.version == shown_version)
            .unwrap_or(0);
        let has_earlier = versions.iter().any(|row| row.version == shown_version - 1);
        match act {
            Act::SkillsPrevVersion | Act::SkillsNextVersion => {
                let index = if act == Act::SkillsPrevVersion {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(versions.len().saturating_sub(1))
                };
                let version = versions.get(index).map_or(head, |row| row.version);
                self.shown = (version != head).then_some(version);
                self.scroll.reset();
            }
            Act::SkillsBase => {
                self.base = Some(DiffBase::Version(shown_version));
                self.notice = Some(Notice::Info(format!("base v{shown_version}")));
            }
            Act::SkillsDiff => {
                if self.pane == Pane::Diff {
                    self.pane = Pane::Body;
                    self.scroll.reset();
                } else if self.base.is_none() && !has_earlier {
                    self.notice = Some(Notice::Info(format!(
                        "v{shown_version} has no earlier version"
                    )));
                } else {
                    self.pane = Pane::Diff;
                    self.scroll.reset();
                }
            }
            Act::TemplatesDiffDefault => {
                if body_of(&name).is_some() {
                    self.base = Some(DiffBase::Default);
                    self.pane = Pane::Diff;
                    self.scroll.reset();
                } else {
                    self.notice = Some(Notice::Info(format!("`{name}` has no compiled default")));
                }
            }
            Act::Edit => {
                let editor =
                    Editor::new(project, name, Some(head), Some(shown_version), &shown_body);
                self.mode = Mode::Editing(editor);
            }
            Act::SkillsEditExternally => {
                ctx.emit(Action::EditExternally(ExternalEdit {
                    text: shown_body.clone(),
                    stem: name.clone(),
                }));
                let editor =
                    Editor::new(project, name, Some(head), Some(shown_version), &shown_body);
                self.external = Some(Pending {
                    editor,
                    resume: false,
                });
            }
            _ => {}
        }
    }

    /// `n`: the name prompt, for the project of the row under the cursor.
    fn open_naming(&mut self) {
        let Some(project) = self.rows().get(self.cursor).map(Row::project) else {
            return;
        };
        self.notice = None;
        self.scroll.reset();
        self.mode = Mode::Naming {
            project,
            field: TextField::new(),
        };
    }

    /// The name prompt. A refused name keeps the prompt open, so a typo is one `Backspace` away.
    /// The field answers first; what it passes resolves through [`views::TEMPLATES_PROMPT`]:
    /// `global.next_tab`/`prev_tab` go to the shell with the prompt kept (MOD-67 M4 PA-2), the
    /// rest is `modal_rest`'s.
    fn on_naming_key(&mut self, key: KeyEvent, stack: Stack<'static>, ctx: &Ctx<'_>) -> Handled {
        let Mode::Naming { project, field } = &mut self.mode else {
            return Handled::Pass;
        };
        match field.on_key(key) {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Pass => {
                let chord = ctx.pressed(&key);
                match ctx.keys().actions(stack, chord).first() {
                    Some(Act::NextTab | Act::PrevTab) => Handled::Pass,
                    _ => modal_rest(stack, chord),
                }
            }
            FieldOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
            FieldOutcome::Submit => {
                let (project, name) = (*project, field.text().unwrap_or_default().to_owned());
                self.create(project, name, ctx.keys());
                Handled::Consumed
            }
        }
    }

    /// `Enter` on a new name (plan D13): an invalid or taken name is refused; otherwise the editor
    /// opens on the compiled default of that name, or empty, with no token. A taken name sends the
    /// user to the browse edit key `keys` binds (MOD-67 M6 D4).
    fn create(&mut self, project: ProjectId, name: String, keys: &Keys) {
        if !PromptTemplate::name_is_valid(&name) {
            self.notice = Some(Notice::Error(invalid_template_name(&name)));
            return;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.head(project, &name).is_some())
        {
            self.notice = Some(Notice::Error(
                match keys.label(views::TEMPLATES_BROWSE, Act::Edit) {
                    Some(edit) => format!("`{name}` exists \u{2014} select it and press {edit}"),
                    None => format!("`{name}` exists"),
                },
            ));
            return;
        }
        let body = body_of(&name).unwrap_or("");
        self.notice = None;
        self.mode = Mode::Editing(Editor::new(project, name, None, None, body));
    }

    /// The editor (plan D11, D13; MOD-67 M4 D6, blueprint §6.2): the area answers first, so
    /// every letter is text and `Esc` is its `Cancel`; every chord it passes, `ctrl-s` included
    /// (D6), resolves through
    /// [`views::TEMPLATES_EDITOR`]: `form.save`, `skills.ask_agent` and `form.external_editor`
    /// are the view's (PA-3: after the widget), `global.next_tab`/`prev_tab` pass so the shell
    /// switches tabs with the draft kept (PA-2), the rest is `modal_rest`'s. An open agent help
    /// (MOD-55) takes every key first: the draft is locked under it, and those three verbs are
    /// refused until it closes.
    fn on_editor_key(
        &mut self,
        key: KeyEvent,
        stack: Stack<'static>,
        ctx: &mut Ctx<'_>,
    ) -> Handled {
        if let Mode::Editing(editor) = &mut self.mode
            && let Some(help) = editor.help.as_mut()
        {
            let outcome = help.on_key(key, ctx);
            return self.apply_help(outcome, ctx.keys());
        }
        let busy = self.busy;
        let page = self.page.get();
        let Mode::Editing(editor) = &mut self.mode else {
            return Handled::Pass;
        };
        let before = editor.area.text().len();
        match editor.area.on_key(key, page) {
            FieldOutcome::Consumed => {
                if editor.area.text().len() != before {
                    editor.confirm_item = false;
                    editor.esc_armed = false;
                    self.notice = None;
                }
                return Handled::Consumed;
            }
            FieldOutcome::Cancel => {
                if let Some(busy) = busy {
                    // The save's reply closes the editor or keeps it; leaving now would leave the
                    // reply with no editor to land on and `busy` with nothing to clear it.
                    self.notice = Some(Notice::Error(format!("`{busy}` is still in flight")));
                } else if editor.esc_armed || editor.area.text() == editor.original {
                    self.mode = Mode::Browse;
                    self.notice = None;
                } else {
                    editor.esc_armed = true;
                    self.notice = Some(Notice::Info(UNSAVED.to_owned()));
                }
                return Handled::Consumed;
            }
            // A `TextArea` never submits since MOD-67 M4 D6: `ctrl-s` passes, and only
            // `form.save` below saves.
            FieldOutcome::Submit | FieldOutcome::Pass => {}
        }
        let chord = ctx.pressed(&key);
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::FormSave) => self.save(ctx),
            Some(Act::SkillsAskAgent) => self.open_help(ctx),
            Some(Act::FormExternalEditor) => self.hand_off(ctx),
            Some(Act::NextTab | Act::PrevTab) => return Handled::Pass,
            _ => return modal_rest(stack, chord),
        }
        Handled::Consumed
    }

    /// `Ctrl+S` (plan D11), first match wins: a write in flight; a `parse` refusal, with the
    /// cursor on its byte (or at the end for a missing required placeholder) and nothing sent; a
    /// phase body without `{{item}}`, once; otherwise the save.
    fn save(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(format!("`{busy}` is still in flight")));
            return;
        }
        let Mode::Editing(editor) = &mut self.mode else {
            return;
        };
        let role = TemplateRole::of_name(&editor.name);
        match parse(role, editor.area.text()) {
            Err(err) => {
                let at = error_at(&err).unwrap_or(editor.area.text().len());
                editor.area.set_cursor(at);
                self.notice = Some(Notice::Error(err.to_string()));
            }
            // `omits_item` is true of every judge and handoff body, hence the role guard.
            Ok(parsed)
                if role == TemplateRole::Phase && parsed.omits_item() && !editor.confirm_item =>
            {
                editor.confirm_item = true;
                self.notice = Some(Notice::Info(omits_item(
                    ctx.keys()
                        .label(views::TEMPLATES_EDITOR, Act::FormSave)
                        .as_deref(),
                )));
            }
            Ok(_) => {
                let body = editor.area.text().to_owned();
                editor.sent = Some(body.clone());
                self.busy = Some(SAVE_NAME);
                self.notice = Some(Notice::Info(SAVING.to_owned()));
                ctx.request(StoreRequest::SaveTemplate {
                    scope: ctx.scope.clone(),
                    project: editor.project,
                    name: editor.name.clone(),
                    body: TemplateBody::new(body),
                    expected: editor.token,
                });
            }
        }
    }

    /// `Ctrl+E`: the draft goes to `$EDITOR`, and the editor waits in the pending handoff. Not
    /// while a save is in flight, for `Esc`'s reason.
    fn hand_off(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(format!("`{busy}` is still in flight")));
            return;
        }
        let Mode::Editing(editor) = core::mem::take(&mut self.mode) else {
            return;
        };
        ctx.emit(Action::EditExternally(ExternalEdit {
            text: editor.area.text().to_owned(),
            stem: editor.name.clone(),
        }));
        self.external = Some(Pending {
            editor,
            resume: true,
        });
    }

    /// The draft a `Ctrl+E` handed to `$EDITOR`, while the handoff is pending: still drawn, so its
    /// text rect is still claimed for an in-pane editor (MOD-57 P2). Browse's `E` has no draft.
    fn handed_off(&self) -> Option<&Editor> {
        match &self.external {
            Some(Pending {
                editor,
                resume: true,
            }) => Some(editor),
            _ => None,
        }
    }

    /// `Ctrl+G` (MOD-55 P7, P8): the agent help opens on the draft as it is, for the template's
    /// own project. Not while a save is in flight, for `Esc`'s reason.
    fn open_help(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(format!("`{busy}` is still in flight")));
            return;
        }
        let Mode::Editing(editor) = &mut self.mode else {
            return;
        };
        editor.help = Some(Box::new(AgentHelp::open(
            HelpTarget::Template {
                name: editor.name.clone(),
            },
            editor.project,
            editor.area.text(),
            ctx,
        )));
        editor.esc_armed = false;
        self.notice = None;
    }

    /// What the open help's key or reply did. An accepted proposal replaces the draft through the
    /// `$EDITOR` return's gate (`on_external_edit`'s `Edited` arm): `parse` runs, the cursor goes
    /// to its error, and nothing is sent. `original` is left alone, so `Esc` still asks first.
    fn apply_help(&mut self, outcome: HelpOutcome, keys: &Keys) -> Handled {
        let Mode::Editing(editor) = &mut self.mode else {
            return Handled::Pass;
        };
        match outcome {
            HelpOutcome::Consumed => {}
            HelpOutcome::Pass => return Handled::Pass,
            HelpOutcome::Note(report) => self.notice = Some(report.into()),
            HelpOutcome::Close(report) => {
                editor.help = None;
                editor.esc_armed = false;
                self.notice = report.map(Notice::from);
            }
            HelpOutcome::Accept(text) => {
                editor.help = None;
                editor.area = TextArea::with_text(&text);
                let text = editor.area.text().to_owned();
                editor.confirm_item = false;
                editor.esc_armed = false;
                self.notice = Some(match parse(TemplateRole::of_name(&editor.name), &text) {
                    Err(err) => {
                        editor.area.set_cursor(error_at(&err).unwrap_or(text.len()));
                        Notice::Error(err.to_string())
                    }
                    Ok(_) => Notice::Info(accepted(
                        keys.label(views::TEMPLATES_EDITOR, Act::FormSave)
                            .as_deref(),
                    )),
                });
            }
        }
        Handled::Consumed
    }

    // --- state ---------------------------------------------------------------------------------

    /// The flat list the cursor indexes: per project in snapshot order, a header, then one row per
    /// distinct name in byte order (the read's order). Derived, so it cannot disagree with the
    /// snapshot.
    fn rows(&self) -> Vec<Row> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for entry in &snapshot.projects {
            rows.push(Row::Project(entry.project_id));
            let mut last: Option<&str> = None;
            for row in &entry.templates {
                if last != Some(row.name.as_str()) {
                    rows.push(Row::Template {
                        project: entry.project_id,
                        name: row.name.clone(),
                    });
                    last = Some(row.name.as_str());
                }
            }
        }
        rows
    }

    /// The template under the cursor, if the cursor is on one.
    fn selected_template(&self) -> Option<(ProjectId, String)> {
        match self.rows().into_iter().nth(self.cursor)? {
            Row::Template { project, name } => Some((project, name)),
            Row::Project(_) => None,
        }
    }

    /// The version shown for `(project, name)`: the pinned one, else the head. A pin the snapshot
    /// no longer holds falls back to the head.
    fn shown_row<'a>(
        &self,
        snapshot: &'a TemplatesSnapshot,
        project: ProjectId,
        name: &str,
    ) -> Option<&'a PromptTemplate> {
        self.shown
            .and_then(|version| snapshot.version(project, name, version))
            .or_else(|| snapshot.head(project, name))
    }

    /// `j`/`k`: one row, no wrap; the version, the base and the pane go back to the head's body,
    /// from its top.
    fn move_cursor(&mut self, down: bool) {
        let last = self.rows().len().saturating_sub(1);
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
        self.shown = None;
        self.base = None;
        self.pane = Pane::Body;
        self.scroll.reset();
        self.notice = None;
    }

    /// The row under the cursor, for the tab's history location (MOD-115 M2 §8): its index and
    /// what it holds (RV3), `{index}:{project}:{name}` on a template, `{index}:{project}` on a
    /// project header, so Back finds the row again after a create moved it.
    pub(super) fn location_cursor(&self) -> String {
        match self.rows().into_iter().nth(self.cursor) {
            Some(Row::Template { project, name }) => format!("{}:{project}:{name}", self.cursor),
            Some(Row::Project(project)) => format!("{}:{project}", self.cursor),
            None => self.cursor.to_string(),
        }
    }

    /// MOD-115 M2 §8: the cursor back on a [`location_cursor`](Self::location_cursor): onto its
    /// template or header wherever the tree now holds it, else on its row (clamped to the
    /// tree), the head's body shown from its top, as a move shows it. Only while browsing with
    /// no draft handed off: the name prompt and an editor keep their row. Whether it moved; a
    /// cursor with no row moves nothing.
    pub(super) fn restore_cursor(&mut self, cursor: &str) -> bool {
        let mut parts = cursor.splitn(3, ':');
        let Some(Ok(index)) = parts.next().map(str::parse::<usize>) else {
            return false;
        };
        let held = match (parts.next().map(str::parse), parts.next()) {
            (Some(Ok(project)), Some(name)) => Some(Row::Template {
                project,
                name: name.to_owned(),
            }),
            (Some(Ok(project)), None) => Some(Row::Project(project)),
            _ => None,
        };
        if !matches!(self.mode, Mode::Browse) || self.handed_off().is_some() {
            return false;
        }
        let rows = self.rows();
        self.cursor = held
            .and_then(|held| rows.iter().position(|row| *row == held))
            .unwrap_or_else(|| index.min(rows.len().saturating_sub(1)));
        self.shown = None;
        self.base = None;
        self.pane = Pane::Body;
        self.scroll.reset();
        true
    }

    /// Keeps the cursor on a row after the tree changed.
    fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.rows().len().saturating_sub(1));
    }

    /// MOD-59 D4: the save in flight landed. `project`, `name` and `version` are the store's own
    /// answer, so nothing here searches the snapshot for the body sent; every plain `Templates`
    /// read leaves the editor, the token and `busy` alone. `unread` is the re-read's failure (D5):
    /// the version was appended, and the notice says the tree drawn is the one held, which may not
    /// show a new name yet (the cursor then stays where it was). A `TemplateSaved` answers
    /// `SaveTemplate` alone, so the request name `busy` must hold for it to land is `SAVE_NAME`
    /// (review L3: every view's landing checks `busy` itself).
    ///
    /// Keys typed while the save was in flight still edit the draft. When they did, the editor
    /// stays open on them with the token at the saved version, so the next `Ctrl+S` appends them.
    fn land_save(
        &mut self,
        project: ProjectId,
        name: &str,
        version: i32,
        unread: Option<&str>,
        keys: &Keys,
    ) {
        if self.busy != Some(SAVE_NAME) {
            return;
        }
        self.busy = None;
        self.shown = None;
        self.base = None;
        self.pane = Pane::Body;
        self.scroll.reset();
        let saved = Row::Template {
            project,
            name: name.to_owned(),
        };
        if let Some(index) = self.rows().iter().position(|row| *row == saved) {
            self.cursor = index;
        }
        let landed = match &mut self.mode {
            Mode::Editing(editor) => {
                let sent = editor.sent.take().unwrap_or_default();
                if editor.area.text() == sent {
                    self.mode = Mode::Browse;
                    format!("saved v{version}")
                } else {
                    editor.token = Some(version);
                    editor.from = Some(version);
                    editor.original = sent;
                    editor.confirm_item = false;
                    editor.esc_armed = false;
                    match keys.label(views::TEMPLATES_EDITOR, Act::FormSave) {
                        Some(save) => format!(
                            "saved v{version} \u{2014} later edits kept, {save} saves them as v{}",
                            version + 1
                        ),
                        None => format!("saved v{version} \u{2014} later edits kept"),
                    }
                }
            }
            Mode::Browse | Mode::Naming { .. } => format!("saved v{version}"),
        };
        self.notice = Some(match unread {
            None => Notice::Info(landed),
            Some(why) => Notice::Error(landed_unread(
                &landed,
                why,
                keys.label(views::TEMPLATES_BROWSE, Act::Reload).as_deref(),
            )),
        });
    }

    // --- frames --------------------------------------------------------------------------------

    /// Browse and Naming: the tree on the left, the pane on the right, each a kit pane (MOD-115 M4
    /// E5). The tree leads the view, so it carries the view chips. The name prompt holds the
    /// keyboard, so the pane it is drawn in is the focused one (C4); otherwise the shell's focus
    /// decides. Each pane draws its hints only while focused (Q2).
    fn render_browse(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        // MOD-115 M2 B5: the panes the shell's layout gives the tab, claimed for the focus, the
        // hidden-pane note and the mouse; today's 32-cell list by default. A hidden pane is an
        // empty rect, which draws nothing.
        let areas = ctx.split(area, super::library::LAYOUT);
        let prompt = !matches!(self.mode, Mode::Browse);
        // T7 repair: the name prompt takes every key, so with another pane zoomed the pane is
        // drawn over the zoomed one rather than into its own empty rect.
        let (list_area, pane_area) = capture_area(&areas, area, prompt);
        // The shell's activity pane is on screen unless it is the zoomed pane drawn over.
        let activity = areas.activity.is_some_and(|rect| !rect.is_empty())
            && !(areas.list.is_none() && areas.detail.is_empty());
        let (list_focus, pane_focus) = if prompt {
            (Focus::Unfocused, holder(ctx, activity))
        } else {
            (ctx.pane_focus(PaneId::List), ctx.pane_focus(PaneId::Detail))
        };
        let list_area = list_area.filter(|rect| !rect.is_empty());
        if let Some(list_area) = list_area {
            self.render_tree(frame, list_area, list_focus, ctx);
        }
        if !pane_area.is_empty() {
            // RV3-M1: with the tree off screen the pane leads the view, so it names it, and the
            // select step names how to bring the tree back.
            let list = match (list_area, areas.list_hidden) {
                (Some(_), _) => ListShown::On,
                (None, hidden) => ListShown::Off(hidden),
            };
            self.render_pane(frame, pane_area, pane_focus, prompt, list, ctx);
        }
    }

    /// The tree as a kit list (MOD-115 M4 E5): the project rows in the title role, the template
    /// rows after the gutter, the cursor the gutter and band (MOD-85), kept in view; the view
    /// chips on the top border.
    fn render_tree(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let rows: Vec<ListRow<'static>> = self
            .rows()
            .iter()
            .map(|row| {
                let line = match row {
                    Row::Project(project) => Line::styled(slug(ctx, *project), theme.title),
                    Row::Template { project, name } => {
                        let head = self
                            .snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.head(*project, name))
                            .map_or(0, |row| row.version);
                        let role = TemplateRole::of_name(name).as_str();
                        Line::styled(template_row(name, head, role), theme.base)
                    }
                };
                ListRow {
                    line,
                    kind: RowKind::Item,
                }
            })
            .collect();
        let selected = (!rows.is_empty()).then_some(self.cursor);
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(frame, inner, &rows, selected, offset, ctx.accent(), theme);
        let hints = key_line(
            ctx.keys().hint(views::TEMPLATES_BROWSE, LIST_HINT),
            ctx.theme,
        );
        framed(view_chips(KitPane::new(""), 1), focus, hints, ctx)
            .scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// The right-hand pane through the views' shared [`render_detail`] (MOD-115 M4 RV3-L4): the
    /// Templates view's browse stack and hints, or the name prompt's keys. While the tree is off
    /// screen the pane leads the view, so it carries the view chips (RV3-M1).
    fn render_pane(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        focus: Focus,
        prompt: bool,
        list: ListShown,
        ctx: &Ctx<'_>,
    ) {
        let (title, detail) = self.detail(list, ctx);
        let pane = DetailPane {
            title: &title,
            focus,
            leads: matches!(list, ListShown::Off(_)).then_some(1),
            scroll: &self.scroll,
            rows: &self.pane_rows,
            stack: views::TEMPLATES_BROWSE,
            detail_hint: DETAIL_HINT,
            scroll_hint: SCROLL_HINT,
            prompt_hint: prompt.then(|| self.key_hint(ctx.keys())),
        };
        render_detail(frame, area, pane, detail, ctx);
    }

    /// The right-hand pane's title and what it shows: the name prompt, a refusal, the empty
    /// states, the shown body, or the diff.
    fn detail(&self, list: ListShown, ctx: &Ctx<'_>) -> (String, Detail<'_>) {
        let theme = ctx.theme;
        if let Mode::Naming { project, field } = &self.mode {
            let form = Form::new()
                .field(Field::new(
                    "project",
                    Value::ReadOnly(slug(ctx, *project).into()),
                ))
                .field(Field::new("name", Value::Text(field)))
                .focus(1)
                .editing(true);
            return ("new template".to_owned(), Detail::Form(form));
        }
        if let Some(why) = &self.unavailable {
            return (
                String::new(),
                Detail::Unavailable(format!("{UNAVAILABLE}: {why}")),
            );
        }
        let Some(snapshot) = &self.snapshot else {
            return (
                String::new(),
                Detail::Empty(NOT_READ, NOT_READ_NEXT.to_owned()),
            );
        };
        let select = || {
            let next = ctx
                .keys()
                .hint(views::TEMPLATES_BROWSE, select_hint(list, ctx.focus()));
            let next = if next.is_empty() {
                SELECT_NEXT.to_owned()
            } else {
                next
            };
            (String::new(), Detail::Empty(SELECT_A_TEMPLATE, next))
        };
        let Some((project, name)) = self.selected_template() else {
            return select();
        };
        let (Some(head), Some(shown)) = (
            snapshot.head(project, &name),
            self.shown_row(snapshot, project, &name),
        ) else {
            return select();
        };
        if self.pane == Pane::Body {
            return (
                format!("{name} v{} (head v{})", shown.version, head.version),
                Detail::Lines(
                    shown
                        .body
                        .lines()
                        .map(|line| Line::styled(line.to_owned(), theme.base))
                        .collect(),
                ),
            );
        }
        let base = match self.base {
            Some(DiffBase::Default) => body_of(&name).map(|body| ("default".to_owned(), body)),
            Some(DiffBase::Version(version)) => snapshot
                .version(project, &name, version)
                .map(|row| (format!("v{version}"), row.body.as_str())),
            None => snapshot
                .version(project, &name, shown.version - 1)
                .map(|row| (format!("v{}", row.version), row.body.as_str())),
        };
        let Some((label, text)) = base else {
            return (
                format!("{name} v{}", shown.version),
                Detail::Lines(vec![Line::styled(
                    format!("v{} has no base to diff against", shown.version),
                    theme.dim,
                )]),
            );
        };
        let unified = diff::unified(
            text,
            &shown.body,
            &format!("{name} {label}"),
            &format!("{name} v{}", shown.version),
        );
        (
            format!("diff {label} \u{2192} v{}", shown.version),
            Detail::Lines(diff::lines(&unified, theme)),
        )
    }

    /// The editor: the draft on the left, the role's placeholders on the right (plan D14). An
    /// open agent help draws in the draft's place (MOD-55 B-2): a panel under a locked draft, or
    /// the proposal over all of it; the placeholder column stays, to check a proposal against.
    fn render_editor(&self, frame: &mut Frame<'_>, area: Rect, editor: &Editor, ctx: &Ctx<'_>) {
        let [left, right] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(HELP_WIDTH)]).areas(area);
        let draft = match &editor.help {
            Some(help) => help.render(frame, left, ctx, 1),
            None => Some(left),
        };
        if let Some(draft) = draft {
            self.render_draft(frame, draft, editor, ctx);
        }
        self.render_placeholders(frame, right, editor, ctx);
    }

    /// The draft's pane: the name and the versions as its title, the view chips while the whole
    /// title fits beside them (`view_chips_if_room`), and the text with its cursor (dim under an
    /// open help, which has the keys and the focus). The text's rect is claimed for an in-pane
    /// editor (MOD-57 P2), inside the pane, so the name and versions stay visible beside it.
    fn render_draft(&self, frame: &mut Frame<'_>, left: Rect, editor: &Editor, ctx: &Ctx<'_>) {
        let title = match (editor.token, editor.from) {
            (Some(token), from) => format!(
                "{} \u{b7} editing from v{}, saves v{}",
                editor.name,
                from.unwrap_or(token),
                token + 1
            ),
            (None, _) => format!("{} \u{b7} new, saves v1", editor.name),
        };
        let inner = KitPane::inner(left);
        self.page.set(inner.height);
        let open = editor.help.is_none();
        frame.render_widget(
            Paragraph::new(
                editor
                    .area
                    .lines(inner.width, inner.height, open, ctx.theme),
            ),
            inner,
        );
        ctx.claim_editor_area(inner);
        let focus = if open {
            holder(ctx, false)
        } else {
            Focus::Unfocused
        };
        let hints = key_line(self.key_hint(ctx.keys()), ctx.theme);
        framed(
            view_chips_if_room(KitPane::new(&title), &title, 1, left.width),
            focus,
            hints,
            ctx,
        )
        .render(frame, left, ctx.theme);
    }

    /// The role's placeholders and, for the judge and `review`, the wire contract: a kit pane
    /// beside the draft, never focused (the draft or the help has the keys).
    fn render_placeholders(
        &self,
        frame: &mut Frame<'_>,
        right: Rect,
        editor: &Editor,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        // One table for the column and the help prompt (MOD-55 §1.3).
        let role = TemplateRole::of_name(&editor.name);
        let mut lines: Vec<Line<'static>> = edit_help::placeholder_table(role)
            .into_iter()
            .map(|line| Line::styled(line, theme.base))
            .collect();
        let wire = match (role, editor.name.as_str()) {
            (TemplateRole::Judge, _) => Some(JUDGE_WIRE),
            (_, "review") => Some(REVIEW_WIRE),
            _ => None,
        };
        if let Some(wire) = wire {
            lines.push(Line::default());
            lines.push(Line::styled(wire, theme.dim));
        }
        let inner = KitPane::inner(right);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        KitPane::new(&format!("{} placeholders", role.as_str()))
            .accent(ctx.accent())
            .render(frame, right, theme);
    }
}

/// Whether a snapshot answers the scope the view is in now: a save's reply that crossed a scope
/// change is fresh to the staleness index (its kind was not re-issued), and its tree belongs to
/// the workspace that was left.
fn in_scope(snapshot: &TemplatesSnapshot, ctx: &Ctx<'_>) -> bool {
    snapshot
        .projects
        .iter()
        .map(|entry| entry.project_id)
        .eq(ctx.scope.project_ids.iter().copied())
}

/// A project header: its slug from the scope's projects, else the id's first eight chars.
fn slug(ctx: &Ctx<'_>, project: ProjectId) -> String {
    ctx.projects
        .iter()
        .find(|entry| entry.project_id == project)
        .map_or_else(
            || project.to_string().chars().take(8).collect(),
            |entry| entry.slug.clone(),
        )
}

/// One template row: two spaces, the name fitted to [`NAME_WIDTH`] cells, ` v` and the head, a
/// space and the role.
fn template_row(name: &str, head: i32, role: &str) -> String {
    format!("  {} v{head:<3} {role}", cells::fit(name, NAME_WIDTH))
}

#[cfg(test)]
mod tests;
