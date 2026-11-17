//! The Commands view of the Skills tab (MOD-127 M3 D12, T10): the toolbox's commands beside the
//! skill library and the MCP servers, the same shape as the MCP servers view.
//!
//! A list of commands on the left, the shown command's description and body on the right, an
//! editor to create or edit one (`n`, `e`: a name, a description and a multi-line body on
//! [`TextArea`]), a question before a delete (`d`) that names its attachments, and the
//! attachments pane (`a`) over a [`BindingRef::Command`](htui_core::model::BindingRef::Command).
//! The view holds no store handle: it renders from the last [`SkillsSnapshot`] and sends
//! [`StoreRequest::CreateCommand`], [`StoreRequest::EditCommand`],
//! [`StoreRequest::DeleteCommand`] and, through the pane, [`StoreRequest::SetSkillBinding`].
//!
//! A command has no versions (D3): an edit is a compare-and-set on `updated_at`, and a stale
//! token keeps the editor's text. The editor refuses what the store would, in the store's own
//! sentence, while typing and again when `form.save` is pressed.

use core::cell::Cell;

use chrono::{DateTime, Utc};
use htui_core::model::{
    BindingChange, BindingKind, BindingRef, Command, CommandId, CommandPatch, NewCommand, UserId,
    new_command_refusal,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::attach::{AttachOutcome, AttachPane};
use super::library::{
    NOTICE_LINES, Notice, SAVING, SCROLL_HINT, Sent, in_flight, in_scope, landed_unread,
};
use super::pairs::delete_question;
use super::{Detail, DetailPane, holder, render_detail, view_chips, view_chips_if_room};
use crate::app::{Ctx, Handled};
use crate::editor::NO_CHANGES;
use crate::keys::translate::FieldEvent;
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::skills::{
    COMMAND_REQUEST_NAMES, CommandDraft, CommandWrite, READ_NAME, REQUEST_NAMES, SkillWrite,
    SkillsSnapshot, StaleWhat,
};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::cells;
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{Field, Form as FormWidget, Value};
use crate::ui::kit::label;
use crate::ui::kit::list::{self, Row, RowKind};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::{Focus, Pane as KitPane, capture_area};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::shell::PaneId;
use crate::ui::{FieldOutcome, TextArea, TextField};
use crossterm::event::KeyEvent;

/// A list row's name field, in cells: the list's 29 usable cells hold two spaces and the name.
const NAME_WIDTH: usize = 27;

/// This view's chip among [`VIEWS`](super::VIEWS).
const VIEW: usize = 3;

/// How many lines `PageUp`/`PageDown` move the body's cursor.
const PAGE: u16 = 10;

/// The rows the editor keeps for the body at the least, however short the pane.
const BODY_MIN_ROWS: u16 = 3;

/// The pane before the first reply.
const NOT_READ: &str = "commands not read yet";

/// [`NOT_READ`]'s next step.
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// The pane after a refused read, before the message.
const UNAVAILABLE: &str = "commands unavailable";

/// The pane with no command.
const NO_COMMANDS: &str = "no commands";

/// [`NO_COMMANDS`]'s next step, through `COMMANDS_BROWSE`.
const EMPTY_HINT: HintSpec = &[Hint::One(Act::New, "creates one")];

/// [`EMPTY_HINT`] with the key unbound.
const EMPTY_NEXT: &str = "a new command shows here";

/// The command under the cursor went while the editor was open on it.
const COMMAND_GONE: &str = "the command is gone";

/// `delete` on a command another session deleted first.
const ALREADY_GONE: &str = "the command was already deleted elsewhere";

/// The answer to a delete question that was not a yes.
const KEPT: &str = "kept";

/// Every Browse key, the shell's activity pane's hint.
const BROWSE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::Delete, "delete"),
    Hint::One(Act::LibraryAttach, "attach"),
];

/// The list pane's keys while browsing.
const LIST_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::One(Act::New, "new"),
];

/// The record pane's keys while browsing.
const DETAIL_HINT: HintSpec = &[
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::Delete, "delete"),
    Hint::One(Act::LibraryAttach, "attach"),
];

/// The editor's hint row (`Esc` is the field's).
const FORM_HINT: HintSpec = &[
    Hint::One(Act::FormNextField, "field"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The delete question's keys.
const CONFIRM_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "delete"),
    Hint::Text("any other key keeps it"),
];

/// Help under the fields, shown while one is focused.
const NAME_HELP: &str = "a-z, 0-9 and inner hyphens: an item calls it as /name";
const BODY_HELP: &str = "the instruction an agent follows when an item names /name";

/// The Commands view. Holds no store handle (`R-NF-3`); renders from the last snapshot.
#[derive(Debug, Default)]
pub(super) struct CommandsView {
    /// The last read, or `None` before the first reply.
    snapshot: Option<SkillsSnapshot>,
    /// `Some(message)` after a refused read.
    unavailable: Option<String>,
    /// The highlighted command, an index into `snapshot.commands`.
    cursor: usize,
    /// The record pane's scroll.
    scroll: Scroll,
    /// The record pane's rows at the last draw.
    pane_rows: Cell<usize>,
    /// Browsing, the editor, or the delete question.
    mode: Mode,
    /// The attachments pane, while open.
    attach: Option<AttachPane>,
    /// The write in flight, by [`StoreRequest::name`]: one at a time.
    busy: Option<&'static str>,
    /// What an attachment write in flight carries, for the landing.
    sent: Option<Sent>,
    /// The name a delete in flight removes, for the landing.
    deleting: Option<String>,
    /// The last outcome.
    notice: Option<Notice>,
}

/// What the keys are doing.
#[derive(Debug, Default)]
enum Mode {
    /// Moving through the commands.
    #[default]
    Browse,
    /// `n` or `e`.
    Form(Box<CommandForm>),
    /// `d`: the question, until a key answers it.
    Confirm {
        /// Which command.
        id: CommandId,
        /// Its name, for the notices.
        name: String,
    },
}

/// One input of the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CField {
    /// `command.name`.
    Name,
    /// `command.description`.
    Description,
    /// `command.body`: multi-line.
    Body,
}

impl CField {
    /// The inputs, in tab order.
    const ALL: [Self; 3] = [Self::Name, Self::Description, Self::Body];

    /// The row's label.
    const fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Body => "body",
        }
    }
}

/// The open editor. Its `updated_at` is the compare-and-set token of an edit.
#[derive(Debug)]
struct CommandForm {
    /// `Some((id, token))` for an edit, `None` for a new command.
    edit: Option<(CommandId, DateTime<Utc>)>,
    /// The name.
    name: TextField,
    /// The description.
    description: TextField,
    /// The body, line breaks kept.
    body: TextArea,
    /// Where the keys go.
    focus: CField,
}

impl CommandForm {
    /// An empty editor for a new command.
    fn new() -> Self {
        Self {
            edit: None,
            name: TextField::new(),
            description: TextField::new(),
            body: TextArea::new(),
            focus: CField::Name,
        }
    }

    /// An editor over `command`, its fields as the record says.
    fn of(command: &Command) -> Self {
        Self {
            edit: Some((command.id, command.updated_at)),
            name: TextField::with_text(&command.name),
            description: TextField::with_text(&command.description),
            body: TextArea::with_text(&command.body),
            focus: CField::Name,
        }
    }

    /// The name or the description, trimmed.
    fn line(field: &TextField) -> &str {
        field.text().unwrap_or_default().trim()
    }

    /// Whether anything is typed: an untouched editor shows its help, not a refusal of its blanks.
    fn is_blank(&self) -> bool {
        Self::line(&self.name).is_empty()
            && Self::line(&self.description).is_empty()
            && self.body.text().trim().is_empty()
    }

    /// The next (or previous) input, wrapping.
    fn step(&mut self, forward: bool) {
        let at = CField::ALL
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        let len = CField::ALL.len();
        self.focus = CField::ALL[if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        }];
    }

    /// What a save writes. The body is kept as typed: its leading and trailing lines are the
    /// person's.
    fn draft(&self) -> CommandDraft {
        CommandDraft {
            name: Self::line(&self.name).to_owned(),
            description: Self::line(&self.description).to_owned(),
            body: self.body.text().to_owned(),
        }
    }

    /// The first sentence refusing the editor, and the input it is about; `None` when it would
    /// save. The store's own chain ([`new_command_refusal`]) over the draft, and a taken name.
    fn refusal(&self, snapshot: Option<&SkillsSnapshot>) -> Option<(CField, String)> {
        let draft = self.draft();
        if let Some(sentence) = draft_refusal(&draft) {
            return Some((blamed(&sentence), sentence));
        }
        let taken = snapshot
            .and_then(|snapshot| snapshot.command_by_name(&draft.name))
            .is_some_and(|other| self.edit.is_none_or(|(id, _)| id != other.id));
        taken.then(|| (CField::Name, format!("`{}` exists", draft.name)))
    }
}

/// The store's refusal of `draft`, the sentence both stores give.
fn draft_refusal(draft: &CommandDraft) -> Option<String> {
    new_command_refusal(&NewCommand {
        id: CommandId::new(),
        name: draft.name.clone(),
        description: draft.description.clone(),
        body: draft.body.clone(),
        created_by: UserId::new(),
    })
}

/// The input a store refusal is about, by the words before its first backtick (the core quotes
/// a typed name between backticks, and a typed word must not decide the field): the name's and
/// the description's columns by name, anything else the body.
fn blamed(sentence: &str) -> CField {
    let lead = sentence.split('`').next().unwrap_or(sentence);
    if lead.contains("command.name") {
        CField::Name
    } else if lead.contains("command.description") {
        CField::Description
    } else {
        CField::Body
    }
}

/// The patch from `current` to `draft`: only the columns that differ.
fn patch_of(current: &Command, draft: &CommandDraft) -> CommandPatch {
    CommandPatch {
        name: (draft.name != current.name).then(|| draft.name.clone()),
        description: (draft.description != current.description).then(|| draft.description.clone()),
        body: (draft.body != current.body).then(|| draft.body.clone()),
    }
}

/// The attachments `command` has in `snapshot`: global, the scope workspace's and the scope
/// projects' rows.
fn bindings_of(snapshot: &SkillsSnapshot, command: CommandId) -> usize {
    let of = |rows: &[htui_core::model::Binding]| {
        rows.iter()
            .filter(|row| snapshot.command_of(row).is_some_and(|c| c.id == command))
            .count()
    };
    of(&snapshot.global)
        + snapshot
            .workspaces
            .iter()
            .map(|entry| of(&entry.bindings))
            .sum::<usize>()
        + snapshot
            .projects
            .iter()
            .map(|entry| of(&entry.bindings))
            .sum::<usize>()
}

impl CommandsView {
    /// The browse mode's stack, whatever mode the view is in.
    pub(super) const fn browse_stack() -> Stack<'static> {
        views::COMMANDS_BROWSE
    }

    /// The current mode's stack, always one: the attachments pane's while it is open.
    pub(super) fn key_stack(&self) -> Stack<'static> {
        if let Some(pane) = &self.attach {
            return pane.key_stack();
        }
        match &self.mode {
            Mode::Browse => views::COMMANDS_BROWSE,
            Mode::Form(_) => views::COMMANDS_FORM,
            Mode::Confirm { .. } => views::COMMANDS_CONFIRM,
        }
    }

    /// Whether the editor, the question or the attachments pane's form, picker or question is
    /// taking every key.
    pub(super) fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
            || self.attach.as_ref().is_some_and(AttachPane::captures_input)
    }

    /// A bracketed paste into the open editor's focused input or the attachments pane; `false`
    /// when nothing here is taking text.
    pub(super) fn on_paste(&mut self, text: &str) -> bool {
        if let Some(attach) = &mut self.attach {
            return attach.on_paste(text);
        }
        match &mut self.mode {
            Mode::Browse => false,
            Mode::Form(form) => {
                match form.focus {
                    CField::Name => {
                        form.name.on_paste(text);
                    }
                    CField::Description => {
                        form.description.on_paste(text);
                    }
                    CField::Body => form.body.on_paste(text),
                }
                true
            }
            Mode::Confirm { .. } => true,
        }
    }

    /// The scope changed: the commands, the editor, the pane and the write in flight belong to
    /// the workspace that was left. The notice survives.
    pub(super) fn on_scope_change(&mut self) {
        let notice = self.notice.take();
        *self = Self {
            notice,
            ..Self::default()
        };
    }

    /// A key the tab did not take for the view switch.
    pub(super) fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if self.attach.is_some() {
            return self.on_attach_key(key, ctx);
        }
        match self.mode {
            Mode::Browse => self.on_browse_key(key, ctx),
            Mode::Form(_) => self.on_form_key(key, ctx),
            Mode::Confirm { .. } => self.on_confirm_key(key, ctx),
        }
    }

    // --- replies -------------------------------------------------------------------------------

    /// A reply addressed to the Skills tab: every one that carries a snapshot refreshes it, and
    /// the write this view has in flight lands.
    pub(super) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Skills(snapshot) => {
                if self.take(snapshot, ctx) {
                    self.clamp();
                }
            }
            StoreReply::SkillImports(imports) => {
                if self.take(&imports.snapshot, ctx) {
                    self.clamp();
                }
            }
            StoreReply::SkillWritten { snapshot, outcome } => match snapshot {
                Ok(snapshot) => {
                    if self.take(snapshot, ctx) {
                        self.land_binding(outcome, None, ctx.keys());
                        self.clamp();
                    }
                }
                Err(why)
                    if self.busy == Some(outcome.request_name())
                        && super::write_kind(outcome) == BindingKind::Command =>
                {
                    self.land_binding(outcome, Some(why), ctx.keys());
                }
                Err(_) => {}
            },
            StoreReply::McpServerWritten { snapshot, .. }
            | StoreReply::EnvPresetWritten { snapshot, .. } => {
                if let Ok(snapshot) = snapshot
                    && self.take(snapshot, ctx)
                {
                    self.clamp();
                }
            }
            StoreReply::CommandWritten { snapshot, outcome } => match snapshot {
                Ok(snapshot) => {
                    if self.take(snapshot, ctx) {
                        self.land(outcome, None, ctx.keys());
                        self.clamp();
                    }
                }
                Err(why) if self.busy == Some(outcome.request_name()) => {
                    self.land(outcome, Some(why), ctx.keys());
                }
                Err(_) => {}
            },
            StoreReply::SkillsStale { snapshot, what } => {
                if !self.take(snapshot, ctx) {
                    return;
                }
                // Another kind's write shares `set_skill_binding`'s name: only a command's own
                // reply frees what this view has in flight (MOD-127 M2 R3).
                if super::stale_kind(*what) == BindingKind::Command && self.busy.take().is_some() {
                    let detach = matches!(
                        self.sent.take(),
                        Some(Sent::Binding {
                            change: BindingChange::Detach,
                            ..
                        })
                    );
                    self.stale(*what, detach, ctx.keys());
                }
                self.clamp();
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            StoreReply::Failed { request, message }
                if COMMAND_REQUEST_NAMES.contains(request) && self.busy == Some(*request) =>
            {
                self.refused(message);
            }
            // An attach of another kind shares `set_skill_binding`'s name: only a refusal of this
            // view's own kind frees what it has in flight (MOD-127 M3 R2, L3).
            StoreReply::BindingFailed {
                kind: BindingKind::Command,
                message,
            } if self.busy == Some(REQUEST_NAMES[4]) => self.refused(message),
            _ => {}
        }
    }

    /// Closes the editor, the delete question and the attachments pane when they are on `id`,
    /// the record a delete removed or a stale answer found gone; any on another record stays
    /// (MOD-127 M3 R2, M2).
    fn close_on(&mut self, id: CommandId) {
        let on_it = match &self.mode {
            Mode::Form(form) => form.edit.is_some_and(|(edit, _)| edit == id),
            Mode::Confirm { id: asked, .. } => *asked == id,
            Mode::Browse => false,
        };
        if on_it {
            self.mode = Mode::Browse;
        }
        if self
            .attach
            .as_ref()
            .is_some_and(|pane| pane.target() == BindingRef::from(id))
        {
            self.attach = None;
        }
    }

    /// A refused write leaves the editor or the question's row as it was: nothing was written.
    fn refused(&mut self, message: &str) {
        self.busy = None;
        self.sent = None;
        self.deleting = None;
        self.notice = Some(Notice::Error(message.to_owned()));
    }

    /// Takes `snapshot` as the view's own when it answers the scope in force.
    fn take(&mut self, snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) -> bool {
        if !in_scope(snapshot, ctx) {
            return false;
        }
        self.snapshot = Some(snapshot.clone());
        self.unavailable = None;
        true
    }

    /// The command write in flight landed. `unread` is the re-read's failure: the write landed,
    /// and the notice says the list drawn is the one held.
    fn land(&mut self, outcome: &CommandWrite, unread: Option<&str>, keys: &Keys) {
        if self.busy != Some(outcome.request_name()) {
            return;
        }
        let landed = match outcome {
            CommandWrite::Created { command, name } => {
                self.select(*command);
                self.mode = Mode::Browse;
                format!("created `{name}`")
            }
            CommandWrite::Edited { command, name } => {
                self.select(*command);
                self.mode = Mode::Browse;
                format!("saved `{name}`")
            }
            CommandWrite::Deleted { command, bindings } => {
                // Only what is open on the deleted record closes: the editor or the pane may have
                // been opened on another since (MOD-127 M3 R2, M2).
                self.close_on(*command);
                self.scroll.reset();
                let name = self.deleting.take().unwrap_or_default();
                if *bindings == 0 {
                    format!("deleted `{name}`")
                } else {
                    format!(
                        "deleted `{name}` and its {}",
                        label::plural(
                            usize::try_from(*bindings).unwrap_or(usize::MAX),
                            "attachment",
                            "attachments"
                        )
                    )
                }
            }
        };
        self.busy = None;
        self.notice = Some(match unread {
            None => Notice::Info(landed),
            Some(why) => Notice::Error(landed_unread(
                &landed,
                why,
                keys.label(views::COMMANDS_BROWSE, Act::Reload).as_deref(),
            )),
        });
    }

    /// The attachment write in flight landed: the pane's form closes, or keeps later edits.
    fn land_binding(&mut self, outcome: &SkillWrite, unread: Option<&str>, keys: &Keys) {
        if self.busy != Some(outcome.request_name())
            || super::write_kind(outcome) != BindingKind::Command
        {
            return;
        }
        let landed = match (outcome, self.sent.take()) {
            (SkillWrite::Attached { key, updated_at }, Some(Sent::Binding { change, target })) => {
                let kept = self
                    .attach
                    .as_mut()
                    .is_some_and(|pane| pane.on_landed(*key, &change, Some(*updated_at)));
                if kept {
                    match keys.label(views::ATTACH_FORM, Act::FormSave) {
                        Some(save) => format!(
                            "attached to {target} \u{2014} later edits kept, {save} saves them"
                        ),
                        None => format!("attached to {target} \u{2014} later edits kept"),
                    }
                } else {
                    format!("attached to {target}")
                }
            }
            (SkillWrite::Detached { key }, Some(Sent::Binding { change, target })) => {
                if let Some(pane) = &mut self.attach {
                    pane.on_landed(*key, &change, None);
                }
                format!("detached from {target}")
            }
            _ => {
                self.busy = None;
                self.attach = None;
                self.notice = Some(Notice::Error(format!(
                    "`{}` landed",
                    outcome.request_name()
                )));
                return;
            }
        };
        self.busy = None;
        self.notice = Some(match unread {
            None => Notice::Info(landed),
            Some(why) => Notice::Error(landed_unread(
                &landed,
                why,
                keys.label(views::COMMANDS_BROWSE, Act::Reload).as_deref(),
            )),
        });
    }

    /// A write lost its token or its row: the snapshot is fresh; the editor takes the new token
    /// and keeps its text, a pane's form likewise.
    fn stale(&mut self, what: StaleWhat, detach: bool, keys: &Keys) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        match what {
            StaleWhat::Command(id) => match (snapshot.command(id), &mut self.mode) {
                // A stale delete: the name it held is no longer in flight (MOD-127 M3 R2, M2).
                _ if self.deleting.take().is_some() => {
                    self.close_on(id);
                    self.notice = Some(Notice::Error(ALREADY_GONE.to_owned()));
                }
                // Only an editor on the record itself: one on another keeps its own token.
                (Some(command), Mode::Form(form))
                    if form.edit.is_some_and(|(edit, _)| edit == id) =>
                {
                    form.edit = Some((id, command.updated_at));
                    let kept = "changed elsewhere since you opened it \u{2014} your text is kept";
                    self.notice = Some(Notice::Error(
                        match keys.label(views::COMMANDS_FORM, Act::FormSave) {
                            Some(save) => format!("{kept}; {save} saves it over the new row"),
                            None => kept.to_owned(),
                        },
                    ));
                }
                (Some(_), _) => {}
                (None, Mode::Form(form)) if form.edit.is_some_and(|(edit, _)| edit == id) => {
                    self.close_on(id);
                    self.notice = Some(Notice::Error(COMMAND_GONE.to_owned()));
                }
                (None, _) => {
                    self.close_on(id);
                    self.notice = Some(Notice::Error(ALREADY_GONE.to_owned()));
                }
            },
            StaleWhat::Binding(_) => {
                if let Some(pane) = &mut self.attach {
                    pane.on_stale(snapshot);
                }
                let sentence = if detach {
                    "this attachment changed elsewhere \u{2014} nothing was detached; its row \
                     shows it as it is now"
                        .to_owned()
                } else {
                    let kept = "this attachment changed elsewhere \u{2014} your form is kept";
                    match keys.label(views::ATTACH_FORM, Act::FormSave) {
                        Some(save) => format!("{kept}; {save} saves over it"),
                        None => kept.to_owned(),
                    }
                };
                self.notice = Some(Notice::Error(sentence));
            }
            // Another kind's write: this view holds none.
            StaleWhat::Skill(_)
            | StaleWhat::Version(_)
            | StaleWhat::McpServer(_)
            | StaleWhat::EnvPreset(_) => {}
        }
    }

    // --- keys ----------------------------------------------------------------------------------

    /// Browse: each candidate act of the chord through `views::COMMANDS_BROWSE`, the first this
    /// view uses taken; anything else passes for the shell. Motion follows the focus: the list
    /// focused moves the cursor, the pane focused scrolls it.
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        let (focus, rows) = (ctx.focus(), self.pane_rows.get());
        for act in ctx.keys().actions(views::COMMANDS_BROWSE, chord) {
            if Step::by_focus(act, focus, |step| self.scroll.follow(step, rows)) {
                return Handled::Consumed;
            }
            match act {
                Act::ListDown => self.move_cursor(true),
                Act::ListUp => self.move_cursor(false),
                Act::Reload => {
                    self.notice = None;
                    ctx.request(StoreRequest::Skills(ctx.scope.clone()));
                }
                Act::New => {
                    if self.snapshot.is_some() {
                        self.notice = None;
                        self.mode = Mode::Form(Box::new(CommandForm::new()));
                    }
                }
                Act::Edit | Act::Delete | Act::LibraryAttach => {
                    self.notice = None;
                    self.on_command_key(act, ctx);
                }
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// An edit, delete or attach key; with no command under the cursor it does nothing.
    fn on_command_key(&mut self, act: Act, ctx: &Ctx<'_>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(command) = snapshot.commands.get(self.cursor) else {
            return;
        };
        match act {
            Act::Edit => self.mode = Mode::Form(Box::new(CommandForm::of(command))),
            Act::Delete => {
                let bindings = bindings_of(snapshot, command.id);
                let yes = ctx.keys().label(views::COMMANDS_CONFIRM, Act::ConfirmYes);
                self.notice = Some(Notice::Info(delete_question(
                    &command.name,
                    bindings,
                    yes.as_deref(),
                )));
                self.mode = Mode::Confirm {
                    id: command.id,
                    name: command.name.clone(),
                };
            }
            Act::LibraryAttach => self.attach = Some(AttachPane::new(command.id)),
            _ => {}
        }
    }

    /// The delete question, through `views::COMMANDS_CONFIRM`: `confirm.yes` deletes, anything
    /// else keeps the command (a key the stack passes, a tab switch, goes on to the shell).
    fn on_confirm_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::Confirm { id, name } = &self.mode else {
            return Handled::Pass;
        };
        let (id, name) = (*id, name.clone());
        let chord = ctx.pressed(&key);
        match ctx.keys().actions(views::COMMANDS_CONFIRM, chord).first() {
            Some(Act::ConfirmYes) => {
                self.mode = Mode::Browse;
                if let Some(busy) = self.busy {
                    self.notice = Some(Notice::Error(in_flight(busy)));
                } else {
                    self.deleting = Some(name);
                    self.send(
                        StoreRequest::DeleteCommand {
                            scope: ctx.scope.clone(),
                            id,
                        },
                        ctx,
                    );
                }
                Handled::Consumed
            }
            Some(Act::ConfirmNo) => {
                self.mode = Mode::Browse;
                self.notice = Some(Notice::Info(KEPT.to_owned()));
                Handled::Consumed
            }
            _ if views::COMMANDS_CONFIRM.passes(chord) => Handled::Pass,
            _ => {
                self.mode = Mode::Browse;
                self.notice = Some(Notice::Info(KEPT.to_owned()));
                Handled::Consumed
            }
        }
    }

    /// The editor, widget first: the focused input sees the key (the body breaks the line on
    /// `Enter`, the one-line inputs save on it); what it passes resolves through
    /// `views::COMMANDS_FORM`: `form.next_field`/`prev_field` move, `form.save` saves. Any other
    /// key is `modal_rest`'s.
    fn on_form_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::Form(form) = &mut self.mode else {
            return Handled::Pass;
        };
        let outcome = match form.focus {
            CField::Name => form.name.on_key(key),
            CField::Description => form.description.on_key(key),
            CField::Body => form.body.on_key(key, PAGE),
        };
        match outcome {
            FieldOutcome::Consumed => {
                // An edit answers the refusal the last save met: the editor shows its own now.
                if matches!(self.notice, Some(Notice::Error(_))) {
                    self.notice = None;
                }
                Handled::Consumed
            }
            FieldOutcome::Submit => {
                self.save(ctx);
                Handled::Consumed
            }
            FieldOutcome::Cancel => {
                if let Some(busy) = self.busy {
                    self.notice = Some(Notice::Error(in_flight(busy)));
                } else {
                    self.mode = Mode::Browse;
                    self.notice = None;
                }
                Handled::Consumed
            }
            FieldOutcome::Pass => {
                let chord = ctx.pressed(&key);
                match ctx.keys().actions(views::COMMANDS_FORM, chord).first() {
                    Some(Act::FormNextField) => {
                        form.step(true);
                        Handled::Consumed
                    }
                    Some(Act::FormPrevField) => {
                        form.step(false);
                        Handled::Consumed
                    }
                    Some(Act::FormSave) => {
                        self.save(ctx);
                        Handled::Consumed
                    }
                    _ => modal_rest(views::COMMANDS_FORM, chord),
                }
            }
        }
    }

    /// The editor's save: a write in flight; a refusal the store would give (its sentence,
    /// nothing sent); nothing changed; otherwise the create or the edit with only the columns
    /// that differ.
    fn save(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Mode::Form(form) = &self.mode else {
            return;
        };
        if let Some((_, sentence)) = form.refusal(self.snapshot.as_ref()) {
            self.notice = Some(Notice::Error(sentence));
            return;
        }
        let draft = form.draft();
        let request = match form.edit {
            None => StoreRequest::CreateCommand {
                scope: ctx.scope.clone(),
                draft: Box::new(draft),
            },
            Some((id, token)) => {
                let Some(current) = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.command(id))
                else {
                    self.notice = Some(Notice::Error(COMMAND_GONE.to_owned()));
                    return;
                };
                let patch = patch_of(current, &draft);
                if patch == CommandPatch::default() {
                    self.notice = Some(Notice::Info(NO_CHANGES.to_owned()));
                    return;
                }
                StoreRequest::EditCommand {
                    scope: ctx.scope.clone(),
                    id,
                    expected: token,
                    patch: Box::new(patch),
                }
            }
        };
        self.send(request, ctx);
    }

    /// The attachments pane's key: its outcome is a notice, a close, or a write to send.
    fn on_attach_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let (Some(pane), Some(snapshot)) = (&mut self.attach, &self.snapshot) else {
            self.attach = None;
            return Handled::Pass;
        };
        if let Some(busy) = self.busy
            && pane.in_form()
            && FieldEvent::of(&key) == Some(FieldEvent::Cancel)
        {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return Handled::Consumed;
        }
        match pane.on_key(key, snapshot, ctx) {
            AttachOutcome::Consumed => {}
            AttachOutcome::Pass => return Handled::Pass,
            AttachOutcome::Close => self.attach = None,
            AttachOutcome::Notice(notice) => self.notice = Some(notice),
            AttachOutcome::Save { request, sent } => match self.busy {
                Some(busy) => self.notice = Some(Notice::Error(in_flight(busy))),
                None => {
                    self.sent = Some(*sent);
                    self.send(*request, ctx);
                }
            },
        }
        Handled::Consumed
    }

    /// Every write: `busy`, the notice, the request.
    fn send(&mut self, request: StoreRequest, ctx: &Ctx<'_>) {
        self.busy = Some(request.name());
        self.notice = Some(Notice::Info(SAVING.to_owned()));
        ctx.request(request);
    }

    // --- state ---------------------------------------------------------------------------------

    /// `j`/`k`: one row, no wrap.
    fn move_cursor(&mut self, down: bool) {
        let last = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.commands.len().saturating_sub(1));
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
        self.scroll.reset();
        self.notice = None;
    }

    /// The row under the cursor, for the tab's history location: `{index}:{id}`.
    pub(super) fn location_cursor(&self) -> String {
        match self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.commands.get(self.cursor))
        {
            Some(command) => format!("{}:{}", self.cursor, command.id),
            None => self.cursor.to_string(),
        }
    }

    /// The cursor back on a [`location_cursor`](Self::location_cursor): onto its command wherever
    /// the list now holds it, else on its row. Only while browsing with nothing open.
    pub(super) fn restore_cursor(&mut self, cursor: &str) -> bool {
        let (index, command) = cursor
            .split_once(':')
            .map_or((cursor, None), |(index, command)| {
                (index, command.parse().ok())
            });
        let Ok(index) = index.parse::<usize>() else {
            return false;
        };
        if !matches!(self.mode, Mode::Browse) || self.attach.is_some() {
            return false;
        }
        let last = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.commands.len().saturating_sub(1));
        self.cursor = index.min(last);
        match command {
            Some(command) => self.select(command),
            None => self.scroll.reset(),
        }
        true
    }

    /// The cursor onto `command`, the record shown from its top.
    fn select(&mut self, command: CommandId) {
        if let Some(index) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.commands.iter().position(|row| row.id == command))
        {
            self.cursor = index;
        }
        self.scroll.reset();
    }

    /// Keeps the cursor on a row after the snapshot changed; the pane closes if its command left.
    fn clamp(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        self.cursor = self.cursor.min(snapshot.commands.len().saturating_sub(1));
        if let Some(pane) = &mut self.attach {
            if pane.exists(snapshot) {
                pane.clamp(snapshot);
            } else {
                self.attach = None;
            }
        }
    }

    // --- frames --------------------------------------------------------------------------------

    /// The view over `area`: the attachments pane over the whole content while it is open, else
    /// the list and the record, then the notice.
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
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
        match (&self.attach, &self.snapshot) {
            (Some(pane), Some(snapshot)) => pane.render(frame, content, snapshot, ctx),
            _ => self.render_browse(frame, content, ctx),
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

    /// The keys of the shown mode, through [`key_stack`](Self::key_stack).
    pub(super) fn key_hint(&self, keys: &Keys) -> String {
        match (&self.attach, &self.snapshot) {
            (Some(pane), Some(_)) => pane.hint(keys),
            _ => match &self.mode {
                Mode::Browse => keys.hint(views::COMMANDS_BROWSE, BROWSE_HINT),
                Mode::Form(_) => keys.hint(views::COMMANDS_FORM, FORM_HINT),
                Mode::Confirm { .. } => keys.hint(views::COMMANDS_CONFIRM, CONFIRM_HINT),
            },
        }
    }

    /// The list on the left, the pane on the right, each a kit pane. The list leads the view, so
    /// it carries the view chips.
    fn render_browse(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let areas = ctx.split(area, super::library::LAYOUT);
        let prompt = !matches!(self.mode, Mode::Browse);
        let (list_area, pane_area) = capture_area(&areas, area, prompt);
        let activity = areas.activity.is_some_and(|rect| !rect.is_empty())
            && !(areas.list.is_none() && areas.detail.is_empty());
        let (list_focus, pane_focus) = if prompt {
            (Focus::Unfocused, holder(ctx, activity))
        } else {
            (ctx.pane_focus(PaneId::List), ctx.pane_focus(PaneId::Detail))
        };
        let list_area = list_area.filter(|rect| !rect.is_empty());
        if let Some(list_area) = list_area {
            self.render_list(frame, list_area, list_focus, ctx);
        }
        if !pane_area.is_empty() {
            let leads = list_area.is_none();
            self.render_pane(frame, pane_area, pane_focus, prompt, leads, ctx);
        }
    }

    /// The commands as a kit list: one row each, the name, the cursor in the gutter.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let rows: Vec<Row<'static>> = self
            .snapshot
            .iter()
            .flat_map(|snapshot| snapshot.commands.iter())
            .map(|command| Row {
                line: Line::styled(
                    format!("  {}", cells::fit(&command.name, NAME_WIDTH)),
                    theme.base,
                ),
                kind: RowKind::Item,
            })
            .collect();
        let selected = (!rows.is_empty()).then_some(self.cursor);
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(frame, inner, &rows, selected, offset, ctx.accent(), theme);
        let hints = key_line(ctx.keys().hint(views::COMMANDS_BROWSE, LIST_HINT), theme);
        super::framed(view_chips(KitPane::new(""), VIEW), focus, hints, ctx)
            .scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// The right-hand pane: the editor while it is open, else the record through the views'
    /// shared [`render_detail`].
    fn render_pane(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        focus: Focus,
        prompt: bool,
        leads: bool,
        ctx: &Ctx<'_>,
    ) {
        if let Mode::Form(form) = &self.mode {
            self.render_form(frame, area, form, focus, leads, ctx);
            return;
        }
        let (title, detail) = self.detail(ctx);
        let pane = DetailPane {
            title: &title,
            focus,
            leads: leads.then_some(VIEW),
            scroll: &self.scroll,
            rows: &self.pane_rows,
            stack: views::COMMANDS_BROWSE,
            detail_hint: DETAIL_HINT,
            scroll_hint: SCROLL_HINT,
            prompt_hint: prompt.then(|| self.key_hint(ctx.keys())),
        };
        render_detail(frame, area, pane, detail, ctx);
    }

    /// The editor in a kit pane: the name and the description through `kit::form`, then the body
    /// stacked under its label across the form's width, given the rows the others leave; the
    /// refusal of the draft under the input it is about.
    fn render_form(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        form: &CommandForm,
        focus: Focus,
        leads: bool,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let keys = ctx.keys();
        let title = match form.edit {
            Some(_) => format!("{} \u{b7} edit", CommandForm::line(&form.name)),
            None => "new command".to_owned(),
        };
        let refusal = (!form.is_blank() || form.edit.is_some())
            .then(|| form.refusal(self.snapshot.as_ref()))
            .flatten();
        let inner = KitPane::inner(area);
        let mut widget = FormWidget::new().editing(true);
        // The name, the description and the body's label take a row each; a help and a refusal
        // may take two more.
        let body_rows = inner.height.saturating_sub(5).max(BODY_MIN_ROWS);
        let width = widget.content_width(inner.width);
        for (index, field) in CField::ALL.into_iter().enumerate() {
            let mut row = match field {
                CField::Name => Field::new(field.label(), Value::Text(&form.name)),
                CField::Description => Field::new(field.label(), Value::Text(&form.description)),
                CField::Body => {
                    let mut lines =
                        form.body
                            .lines(width, body_rows, form.focus == CField::Body, theme);
                    lines.resize(usize::from(body_rows), Line::default());
                    Field::new(field.label(), Value::Lines(lines)).stacked()
                }
            };
            let help = match field {
                CField::Name => Some(NAME_HELP),
                CField::Description => None,
                CField::Body => Some(BODY_HELP),
            };
            if let Some(help) = help {
                row = row.help(help);
            }
            if let Some((blamed, sentence)) = &refusal
                && *blamed == field
            {
                row = row.error(sentence.as_str());
            }
            widget = widget.field(row);
            if field == form.focus {
                widget = widget.focus(index);
            }
        }
        let layout = widget.layout(inner.width, ctx.accent(), theme);
        layout.render(frame, inner, layout.offset(inner.height));
        let hints = key_line(self.key_hint(keys), theme);
        let pane = if leads {
            view_chips_if_room(KitPane::new(&title), &title, VIEW, area.width)
        } else {
            KitPane::new(&title)
        };
        super::framed(pane, focus, hints, ctx).render(frame, area, theme);
    }

    /// The record pane's title and what it shows: a refusal, the empty states, or the command:
    /// its description, then its body line by line.
    fn detail(&self, ctx: &Ctx<'_>) -> (String, Detail<'_>) {
        let theme = ctx.theme;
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
        let Some(command) = snapshot.commands.get(self.cursor) else {
            let hint = ctx.keys().hint(views::COMMANDS_BROWSE, EMPTY_HINT);
            let next = if hint.is_empty() {
                EMPTY_NEXT.to_owned()
            } else {
                hint
            };
            return (String::new(), Detail::Empty(NO_COMMANDS, next));
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        if !command.description.is_empty() {
            lines.push(Line::styled(command.description.clone(), theme.dim));
            lines.push(Line::default());
        }
        lines.extend(
            command
                .body
                .lines()
                .map(|line| Line::styled(line.to_owned(), theme.base)),
        );
        (format!("/{}", command.name), Detail::Lines(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::BLANK_COMMAND_BODY;

    fn draft(name: &str, description: &str, body: &str) -> CommandDraft {
        CommandDraft {
            name: name.to_owned(),
            description: description.to_owned(),
            body: body.to_owned(),
        }
    }

    /// MOD-127 M3 T10: a refusal is blamed on the input its lead words name; the core's
    /// sentences are its own, and a typed name it quotes never moves the blame.
    #[test]
    fn a_refusal_is_blamed_on_the_input_it_is_about() {
        let sentence = draft_refusal(&draft("Bad Body", "", "x")).expect("a bad name");
        assert_eq!(blamed(&sentence), CField::Name, "{sentence}");
        let sentence = draft_refusal(&draft("review", "a\0b", "x")).expect("a NUL");
        assert_eq!(blamed(&sentence), CField::Description, "{sentence}");
        let sentence = draft_refusal(&draft("review", "", "  \n")).expect("a blank body");
        assert_eq!(sentence, BLANK_COMMAND_BODY);
        assert_eq!(blamed(&sentence), CField::Body);
        let sentence =
            draft_refusal(&draft("review", "", &"x".repeat(40 * 1024))).expect("too long");
        assert_eq!(blamed(&sentence), CField::Body, "{sentence}");
        assert_eq!(draft_refusal(&draft("review", "", "Read the diff.")), None);
    }

    #[test]
    fn the_patch_holds_only_the_columns_that_differ() {
        let command = Command {
            id: CommandId::new(),
            name: "review".to_owned(),
            description: "Review".to_owned(),
            body: "Read.".to_owned(),
            created_by: UserId::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(
            patch_of(&command, &draft("review", "Review", "Read.")),
            CommandPatch::default()
        );
        assert_eq!(
            patch_of(&command, &draft("review", "Review", "Read.\nList.")),
            CommandPatch {
                body: Some("Read.\nList.".to_owned()),
                ..CommandPatch::default()
            }
        );
    }
}
