//! The Env presets view of the Skills tab (MOD-127 M3 D12, T11): the toolbox's env presets beside
//! the skill library, the MCP servers and the commands, the same shape as the Commands view.
//!
//! A list of presets on the left, the shown preset's description and entries on the right, a
//! form to create or edit one (`n`, `e`: a name, a description and the entries on a multi-line
//! [`TextArea`], one `NAME=value` per line, `NAME=@SECRET` a project secret by name and `@@` a
//! literal `@`: M2's syntax, through [`super::pairs`]), a question before a delete (`d`) that
//! names its attachments, and the attachments pane (`a`) over a
//! [`BindingRef::EnvPreset`](htui_core::model::BindingRef::EnvPreset). The view holds no store
//! handle: it renders from the last [`SkillsSnapshot`] and sends
//! [`StoreRequest::CreateEnvPreset`], [`StoreRequest::EditEnvPreset`],
//! [`StoreRequest::DeleteEnvPreset`] and, through the pane, [`StoreRequest::SetSkillBinding`].
//!
//! A preset has no versions (D4): an edit is a compare-and-set on `updated_at`, and a stale token
//! keeps the form's text. The form refuses what the store would, in the store's own sentence,
//! while typing and again when `form.save` is pressed: a key under htui's reserved prefix, a key
//! listed twice, a literal under a key that looks secret. A secret's value is never typed here,
//! only its name.

use core::cell::Cell;

use chrono::{DateTime, Utc};
use htui_core::model::{
    BindingChange, BindingKind, BindingRef, EnvPreset, EnvPresetId, EnvPresetPatch, NewEnvPreset,
    UserId, new_env_preset_refusal,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::attach::{AttachOutcome, AttachPane};
use super::library::{
    NOTICE_LINES, Notice, SAVING, SCROLL_HINT, Sent, in_flight, in_scope, landed_unread,
};
use super::pairs::{delete_question, pair_line, pair_lines, parse_pair_lines, unshown};
use super::{Detail, DetailPane, holder, render_detail, view_chips, view_chips_if_room};
use crate::app::{Ctx, Handled};
use crate::editor::NO_CHANGES;
use crate::keys::translate::FieldEvent;
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::skills::{
    ENV_PRESET_REQUEST_NAMES, EnvPresetDraft, EnvPresetWrite, READ_NAME, REQUEST_NAMES, SkillWrite,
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

/// A list row's name field, in cells: the list's 29 usable cells hold two spaces, the name, a
/// space and the entry count.
const NAME_WIDTH: usize = 17;

/// This view's chip among [`VIEWS`](super::VIEWS).
const VIEW: usize = 4;

/// How many lines `PageUp`/`PageDown` move the entries' cursor.
const PAGE: u16 = 10;

/// The rows the form keeps for the entries at the least, however short the pane.
const ENTRIES_MIN_ROWS: u16 = 3;

/// The pane before the first reply.
const NOT_READ: &str = "env presets not read yet";

/// [`NOT_READ`]'s next step.
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// The pane after a refused read, before the message.
const UNAVAILABLE: &str = "env presets unavailable";

/// The pane with no preset.
const NO_PRESETS: &str = "no env presets";

/// [`NO_PRESETS`]'s next step, through `ENV_PRESETS_BROWSE`.
const EMPTY_HINT: HintSpec = &[Hint::One(Act::New, "creates one")];

/// [`EMPTY_HINT`] with the key unbound.
const EMPTY_NEXT: &str = "a new env preset shows here";

/// The preset under the cursor went while the form was open on it.
const PRESET_GONE: &str = "the env preset is gone";

/// `delete` on a preset another session deleted first.
const ALREADY_GONE: &str = "the env preset was already deleted elsewhere";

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

/// The form's hint row (`Esc` is the field's).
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
const NAME_HELP: &str = "starts with a-z; then a-z, 0-9, `_` and `-`";
const ENTRIES_HELP: &str = "NAME=value per line; NAME=@SECRET a project secret, @@ a literal @";

/// The Env presets view. Holds no store handle (`R-NF-3`); renders from the last snapshot.
#[derive(Debug, Default)]
pub(super) struct EnvPresetsView {
    /// The last read, or `None` before the first reply.
    snapshot: Option<SkillsSnapshot>,
    /// `Some(message)` after a refused read.
    unavailable: Option<String>,
    /// The highlighted preset, an index into `snapshot.env_presets`.
    cursor: usize,
    /// The record pane's scroll.
    scroll: Scroll,
    /// The record pane's rows at the last draw.
    pane_rows: Cell<usize>,
    /// Browsing, the form, or the delete question.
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
    /// Moving through the presets.
    #[default]
    Browse,
    /// `n` or `e`.
    Form(Box<PresetForm>),
    /// `d`: the question, until a key answers it.
    Confirm {
        /// Which preset.
        id: EnvPresetId,
        /// Its name, for the notices.
        name: String,
    },
}

/// One input of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PField {
    /// `env_preset.name`.
    Name,
    /// `env_preset.description`.
    Description,
    /// `env_preset.entries`: one `NAME=value` per line.
    Entries,
}

impl PField {
    /// The inputs, in tab order.
    const ALL: [Self; 3] = [Self::Name, Self::Description, Self::Entries];

    /// The row's label.
    const fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Entries => "entries",
        }
    }
}

/// The open form. Its `updated_at` is the compare-and-set token of an edit.
#[derive(Debug)]
struct PresetForm {
    /// `Some((id, token))` for an edit, `None` for a new preset.
    edit: Option<(EnvPresetId, DateTime<Utc>)>,
    /// The name.
    name: TextField,
    /// The description.
    description: TextField,
    /// The entries, one per line.
    entries: TextArea,
    /// Where the keys go.
    focus: PField,
}

impl PresetForm {
    /// An empty form for a new preset.
    fn new() -> Self {
        Self {
            edit: None,
            name: TextField::new(),
            description: TextField::new(),
            entries: TextArea::new(),
            focus: PField::Name,
        }
    }

    /// A form over `preset`, its fields as the record says; or why it cannot open, an entry the
    /// lines could not read back the same (MOD-127 M3 R2, L2), by its key.
    fn of(preset: &EnvPreset) -> Result<Self, String> {
        if let Some(why) = unshown("env", &preset.entries, true) {
            return Err(why);
        }
        Ok(Self {
            edit: Some((preset.id, preset.updated_at)),
            name: TextField::with_text(&preset.name),
            description: TextField::with_text(&preset.description),
            entries: TextArea::with_text(&pair_lines(&preset.entries)),
            focus: PField::Name,
        })
    }

    /// The name or the description, trimmed.
    fn line(field: &TextField) -> &str {
        field.text().unwrap_or_default().trim()
    }

    /// Whether anything is typed: an untouched form shows its help, not a refusal of its blanks.
    fn is_blank(&self) -> bool {
        Self::line(&self.name).is_empty()
            && Self::line(&self.description).is_empty()
            && self.entries.text().trim().is_empty()
    }

    /// The next (or previous) input, wrapping.
    fn step(&mut self, forward: bool) {
        let at = PField::ALL
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        let len = PField::ALL.len();
        self.focus = PField::ALL[if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        }];
    }

    /// What a save writes, or why the entries cannot be read (a place, never a typed word).
    fn draft(&self) -> Result<EnvPresetDraft, String> {
        Ok(EnvPresetDraft {
            name: Self::line(&self.name).to_owned(),
            description: Self::line(&self.description).to_owned(),
            entries: parse_pair_lines(self.entries.text())?,
        })
    }

    /// The first sentence refusing the form, and the input it is about; `None` when it would
    /// save. The entries' syntax, the store's own chain ([`new_env_preset_refusal`]) over the
    /// draft, and a taken name.
    fn refusal(&self, snapshot: Option<&SkillsSnapshot>) -> Option<(PField, String)> {
        let draft = match self.draft() {
            Ok(draft) => draft,
            Err(why) => return Some((PField::Entries, why)),
        };
        if let Some(sentence) = draft_refusal(&draft) {
            return Some((blamed(&sentence), sentence));
        }
        let taken = snapshot
            .and_then(|snapshot| snapshot.env_preset_by_name(&draft.name))
            .is_some_and(|other| self.edit.is_none_or(|(id, _)| id != other.id));
        taken.then(|| (PField::Name, format!("`{}` exists", draft.name)))
    }
}

/// The store's refusal of `draft`, the sentence both stores give.
fn draft_refusal(draft: &EnvPresetDraft) -> Option<String> {
    new_env_preset_refusal(&NewEnvPreset {
        id: EnvPresetId::new(),
        name: draft.name.clone(),
        description: draft.description.clone(),
        entries: draft.entries.clone(),
        created_by: UserId::new(),
    })
}

/// The input a store refusal is about, by the words before its first backtick (the core quotes
/// a typed name or key between backticks, and a typed word must not decide the field): the
/// name's and the description's columns by name, anything else the entries.
fn blamed(sentence: &str) -> PField {
    let lead = sentence.split('`').next().unwrap_or(sentence);
    if lead.contains("env_preset.name") {
        PField::Name
    } else if lead.contains("env_preset.description") {
        PField::Description
    } else {
        PField::Entries
    }
}

/// The patch from `current` to `draft`: only the columns that differ.
fn patch_of(current: &EnvPreset, draft: &EnvPresetDraft) -> EnvPresetPatch {
    EnvPresetPatch {
        name: (draft.name != current.name).then(|| draft.name.clone()),
        description: (draft.description != current.description).then(|| draft.description.clone()),
        entries: (draft.entries != current.entries).then(|| draft.entries.clone()),
    }
}

/// The attachments `preset` has in `snapshot`: global, the scope workspace's and the scope
/// projects' rows.
fn bindings_of(snapshot: &SkillsSnapshot, preset: EnvPresetId) -> usize {
    let of = |rows: &[htui_core::model::Binding]| {
        rows.iter()
            .filter(|row| snapshot.env_preset_of(row).is_some_and(|p| p.id == preset))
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

impl EnvPresetsView {
    /// The browse mode's stack, whatever mode the view is in.
    pub(super) const fn browse_stack() -> Stack<'static> {
        views::ENV_PRESETS_BROWSE
    }

    /// The current mode's stack, always one: the attachments pane's while it is open.
    pub(super) fn key_stack(&self) -> Stack<'static> {
        if let Some(pane) = &self.attach {
            return pane.key_stack();
        }
        match &self.mode {
            Mode::Browse => views::ENV_PRESETS_BROWSE,
            Mode::Form(_) => views::ENV_PRESETS_FORM,
            Mode::Confirm { .. } => views::ENV_PRESETS_CONFIRM,
        }
    }

    /// Whether the form, the question or the attachments pane's form, picker or question is
    /// taking every key.
    pub(super) fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
            || self.attach.as_ref().is_some_and(AttachPane::captures_input)
    }

    /// A bracketed paste into the open form's focused input or the attachments pane; `false`
    /// when nothing here is taking text.
    pub(super) fn on_paste(&mut self, text: &str) -> bool {
        if let Some(attach) = &mut self.attach {
            return attach.on_paste(text);
        }
        match &mut self.mode {
            Mode::Browse => false,
            Mode::Form(form) => {
                match form.focus {
                    PField::Name => {
                        form.name.on_paste(text);
                    }
                    PField::Description => {
                        form.description.on_paste(text);
                    }
                    PField::Entries => form.entries.on_paste(text),
                }
                true
            }
            Mode::Confirm { .. } => true,
        }
    }

    /// The scope changed: the presets, the form, the pane and the write in flight belong to the
    /// workspace that was left. The notice survives.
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
                        && super::write_kind(outcome) == BindingKind::EnvPreset =>
                {
                    self.land_binding(outcome, Some(why), ctx.keys());
                }
                Err(_) => {}
            },
            StoreReply::McpServerWritten { snapshot, .. }
            | StoreReply::CommandWritten { snapshot, .. } => {
                if let Ok(snapshot) = snapshot
                    && self.take(snapshot, ctx)
                {
                    self.clamp();
                }
            }
            StoreReply::EnvPresetWritten { snapshot, outcome } => match snapshot {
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
                // Another kind's write shares `set_skill_binding`'s name: only a preset's own
                // reply frees what this view has in flight (MOD-127 M2 R3).
                if super::stale_kind(*what) == BindingKind::EnvPreset && self.busy.take().is_some()
                {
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
                if ENV_PRESET_REQUEST_NAMES.contains(request) && self.busy == Some(*request) =>
            {
                self.refused(message);
            }
            // An attach of another kind shares `set_skill_binding`'s name: only a refusal of this
            // view's own kind frees what it has in flight (MOD-127 M3 R2, L3).
            StoreReply::BindingFailed {
                kind: BindingKind::EnvPreset,
                message,
            } if self.busy == Some(REQUEST_NAMES[4]) => self.refused(message),
            _ => {}
        }
    }

    /// Closes the editor, the delete question and the attachments pane when they are on `id`,
    /// the record a delete removed or a stale answer found gone; any on another record stays
    /// (MOD-127 M3 R2, M2).
    fn close_on(&mut self, id: EnvPresetId) {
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

    /// A refused write leaves the form or the question's row as it was: nothing was written.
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

    /// The preset write in flight landed. `unread` is the re-read's failure: the write landed,
    /// and the notice says the list drawn is the one held.
    fn land(&mut self, outcome: &EnvPresetWrite, unread: Option<&str>, keys: &Keys) {
        if self.busy != Some(outcome.request_name()) {
            return;
        }
        let landed = match outcome {
            EnvPresetWrite::Created { preset, name } => {
                self.select(*preset);
                self.mode = Mode::Browse;
                format!("created `{name}`")
            }
            EnvPresetWrite::Edited { preset, name } => {
                self.select(*preset);
                self.mode = Mode::Browse;
                format!("saved `{name}`")
            }
            EnvPresetWrite::Deleted { preset, bindings } => {
                // Only what is open on the deleted record closes: the editor or the pane may have
                // been opened on another since (MOD-127 M3 R2, M2).
                self.close_on(*preset);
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
                keys.label(views::ENV_PRESETS_BROWSE, Act::Reload)
                    .as_deref(),
            )),
        });
    }

    /// The attachment write in flight landed: the pane's form closes, or keeps later edits.
    fn land_binding(&mut self, outcome: &SkillWrite, unread: Option<&str>, keys: &Keys) {
        if self.busy != Some(outcome.request_name())
            || super::write_kind(outcome) != BindingKind::EnvPreset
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
                keys.label(views::ENV_PRESETS_BROWSE, Act::Reload)
                    .as_deref(),
            )),
        });
    }

    /// A write lost its token or its row: the snapshot is fresh; the form takes the new token and
    /// keeps its text, a pane's form likewise.
    fn stale(&mut self, what: StaleWhat, detach: bool, keys: &Keys) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        match what {
            StaleWhat::EnvPreset(id) => match (snapshot.env_preset(id), &mut self.mode) {
                // A stale delete: the name it held is no longer in flight (MOD-127 M3 R2, M2).
                _ if self.deleting.take().is_some() => {
                    self.close_on(id);
                    self.notice = Some(Notice::Error(ALREADY_GONE.to_owned()));
                }
                // Only an editor on the record itself: one on another keeps its own token.
                (Some(preset), Mode::Form(form))
                    if form.edit.is_some_and(|(edit, _)| edit == id) =>
                {
                    form.edit = Some((id, preset.updated_at));
                    let kept = "changed elsewhere since you opened it \u{2014} your text is kept";
                    self.notice = Some(Notice::Error(
                        match keys.label(views::ENV_PRESETS_FORM, Act::FormSave) {
                            Some(save) => format!("{kept}; {save} saves it over the new row"),
                            None => kept.to_owned(),
                        },
                    ));
                }
                (Some(_), _) => {}
                (None, Mode::Form(form)) if form.edit.is_some_and(|(edit, _)| edit == id) => {
                    self.close_on(id);
                    self.notice = Some(Notice::Error(PRESET_GONE.to_owned()));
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
            | StaleWhat::Command(_) => {}
        }
    }

    // --- keys ----------------------------------------------------------------------------------

    /// Browse: each candidate act of the chord through `views::ENV_PRESETS_BROWSE`, the first
    /// this view uses taken; anything else passes for the shell. Motion follows the focus: the
    /// list focused moves the cursor, the pane focused scrolls it.
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        let (focus, rows) = (ctx.focus(), self.pane_rows.get());
        for act in ctx.keys().actions(views::ENV_PRESETS_BROWSE, chord) {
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
                        self.mode = Mode::Form(Box::new(PresetForm::new()));
                    }
                }
                Act::Edit | Act::Delete | Act::LibraryAttach => {
                    self.notice = None;
                    self.on_preset_key(act, ctx);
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

    /// An edit, delete or attach key; with no preset under the cursor it does nothing.
    fn on_preset_key(&mut self, act: Act, ctx: &Ctx<'_>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(preset) = snapshot.env_presets.get(self.cursor) else {
            return;
        };
        match act {
            Act::Edit => match PresetForm::of(preset) {
                Ok(form) => self.mode = Mode::Form(Box::new(form)),
                Err(why) => self.notice = Some(Notice::Error(why)),
            },
            Act::Delete => {
                let bindings = bindings_of(snapshot, preset.id);
                let yes = ctx
                    .keys()
                    .label(views::ENV_PRESETS_CONFIRM, Act::ConfirmYes);
                self.notice = Some(Notice::Info(delete_question(
                    &preset.name,
                    bindings,
                    yes.as_deref(),
                )));
                self.mode = Mode::Confirm {
                    id: preset.id,
                    name: preset.name.clone(),
                };
            }
            Act::LibraryAttach => self.attach = Some(AttachPane::new(preset.id)),
            _ => {}
        }
    }

    /// The delete question, through `views::ENV_PRESETS_CONFIRM`: `confirm.yes` deletes,
    /// anything else keeps the preset (a key the stack passes, a tab switch, goes on to the
    /// shell).
    fn on_confirm_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::Confirm { id, name } = &self.mode else {
            return Handled::Pass;
        };
        let (id, name) = (*id, name.clone());
        let chord = ctx.pressed(&key);
        match ctx
            .keys()
            .actions(views::ENV_PRESETS_CONFIRM, chord)
            .first()
        {
            Some(Act::ConfirmYes) => {
                self.mode = Mode::Browse;
                if let Some(busy) = self.busy {
                    self.notice = Some(Notice::Error(in_flight(busy)));
                } else {
                    self.deleting = Some(name);
                    self.send(
                        StoreRequest::DeleteEnvPreset {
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
            _ if views::ENV_PRESETS_CONFIRM.passes(chord) => Handled::Pass,
            _ => {
                self.mode = Mode::Browse;
                self.notice = Some(Notice::Info(KEPT.to_owned()));
                Handled::Consumed
            }
        }
    }

    /// The form, widget first: the focused input sees the key (the entries break the line on
    /// `Enter`, the one-line inputs save on it); what it passes resolves through
    /// `views::ENV_PRESETS_FORM`: `form.next_field`/`prev_field` move, `form.save` saves. Any
    /// other key is `modal_rest`'s.
    fn on_form_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::Form(form) = &mut self.mode else {
            return Handled::Pass;
        };
        let outcome = match form.focus {
            PField::Name => form.name.on_key(key),
            PField::Description => form.description.on_key(key),
            PField::Entries => form.entries.on_key(key, PAGE),
        };
        match outcome {
            FieldOutcome::Consumed => {
                // An edit answers the refusal the last save met: the form shows its own now.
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
                match ctx.keys().actions(views::ENV_PRESETS_FORM, chord).first() {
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
                    _ => modal_rest(views::ENV_PRESETS_FORM, chord),
                }
            }
        }
    }

    /// The form's save: a write in flight; a refusal the store would give (its sentence, nothing
    /// sent); nothing changed; otherwise the create or the edit with only the columns that
    /// differ.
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
        let draft = match form.draft() {
            Ok(draft) => draft,
            Err(why) => {
                self.notice = Some(Notice::Error(why));
                return;
            }
        };
        let request = match form.edit {
            None => StoreRequest::CreateEnvPreset {
                scope: ctx.scope.clone(),
                draft: Box::new(draft),
            },
            Some((id, token)) => {
                let Some(current) = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.env_preset(id))
                else {
                    self.notice = Some(Notice::Error(PRESET_GONE.to_owned()));
                    return;
                };
                let patch = patch_of(current, &draft);
                if patch == EnvPresetPatch::default() {
                    self.notice = Some(Notice::Info(NO_CHANGES.to_owned()));
                    return;
                }
                StoreRequest::EditEnvPreset {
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
            .map_or(0, |snapshot| snapshot.env_presets.len().saturating_sub(1));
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
            .and_then(|snapshot| snapshot.env_presets.get(self.cursor))
        {
            Some(preset) => format!("{}:{}", self.cursor, preset.id),
            None => self.cursor.to_string(),
        }
    }

    /// The cursor back on a [`location_cursor`](Self::location_cursor): onto its preset wherever
    /// the list now holds it, else on its row. Only while browsing with nothing open.
    pub(super) fn restore_cursor(&mut self, cursor: &str) -> bool {
        let (index, preset) = cursor
            .split_once(':')
            .map_or((cursor, None), |(index, preset)| {
                (index, preset.parse().ok())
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
            .map_or(0, |snapshot| snapshot.env_presets.len().saturating_sub(1));
        self.cursor = index.min(last);
        match preset {
            Some(preset) => self.select(preset),
            None => self.scroll.reset(),
        }
        true
    }

    /// The cursor onto `preset`, the record shown from its top.
    fn select(&mut self, preset: EnvPresetId) {
        if let Some(index) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.env_presets.iter().position(|row| row.id == preset))
        {
            self.cursor = index;
        }
        self.scroll.reset();
    }

    /// Keeps the cursor on a row after the snapshot changed; the pane closes if its preset left.
    fn clamp(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        self.cursor = self
            .cursor
            .min(snapshot.env_presets.len().saturating_sub(1));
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
                Mode::Browse => keys.hint(views::ENV_PRESETS_BROWSE, BROWSE_HINT),
                Mode::Form(_) => keys.hint(views::ENV_PRESETS_FORM, FORM_HINT),
                Mode::Confirm { .. } => keys.hint(views::ENV_PRESETS_CONFIRM, CONFIRM_HINT),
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

    /// The presets as a kit list: one row each, the name and how many entries it sets, the
    /// cursor in the gutter.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let rows: Vec<Row<'static>> = self
            .snapshot
            .iter()
            .flat_map(|snapshot| snapshot.env_presets.iter())
            .map(|preset| Row {
                line: Line::styled(browse_row(preset), theme.base),
                kind: RowKind::Item,
            })
            .collect();
        let selected = (!rows.is_empty()).then_some(self.cursor);
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(frame, inner, &rows, selected, offset, ctx.accent(), theme);
        let hints = key_line(ctx.keys().hint(views::ENV_PRESETS_BROWSE, LIST_HINT), theme);
        super::framed(view_chips(KitPane::new(""), VIEW), focus, hints, ctx)
            .scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// The right-hand pane: the form while it is open, else the record through the views' shared
    /// [`render_detail`].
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
            stack: views::ENV_PRESETS_BROWSE,
            detail_hint: DETAIL_HINT,
            scroll_hint: SCROLL_HINT,
            prompt_hint: prompt.then(|| self.key_hint(ctx.keys())),
        };
        render_detail(frame, area, pane, detail, ctx);
    }

    /// The form in a kit pane: the name and the description through `kit::form`, then the
    /// entries stacked under their label across the form's width, given the rows the others
    /// leave; the refusal of the draft under the input it is about.
    fn render_form(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        form: &PresetForm,
        focus: Focus,
        leads: bool,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let keys = ctx.keys();
        let title = match form.edit {
            Some(_) => format!("{} \u{b7} edit", PresetForm::line(&form.name)),
            None => "new env preset".to_owned(),
        };
        let refusal = (!form.is_blank() || form.edit.is_some())
            .then(|| form.refusal(self.snapshot.as_ref()))
            .flatten();
        let inner = KitPane::inner(area);
        let mut widget = FormWidget::new().editing(true);
        // The name, the description and the entries' label take a row each; a help and a
        // refusal (an entry's sentence may wrap) three more.
        let entry_rows = inner.height.saturating_sub(6).max(ENTRIES_MIN_ROWS);
        let width = widget.content_width(inner.width);
        for (index, field) in PField::ALL.into_iter().enumerate() {
            let mut row = match field {
                PField::Name => Field::new(field.label(), Value::Text(&form.name)),
                PField::Description => Field::new(field.label(), Value::Text(&form.description)),
                PField::Entries => {
                    let mut lines =
                        form.entries
                            .lines(width, entry_rows, form.focus == PField::Entries, theme);
                    lines.resize(usize::from(entry_rows), Line::default());
                    Field::new(field.label(), Value::Lines(lines)).stacked()
                }
            };
            let help = match field {
                PField::Name => Some(NAME_HELP),
                PField::Description => None,
                PField::Entries => Some(ENTRIES_HELP),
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

    /// The record pane's title and what it shows: a refusal, the empty states, or the preset:
    /// its description, then its entries one per line in the form's syntax (a secret by its
    /// name, never a value).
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
        let Some(preset) = snapshot.env_presets.get(self.cursor) else {
            let hint = ctx.keys().hint(views::ENV_PRESETS_BROWSE, EMPTY_HINT);
            let next = if hint.is_empty() {
                EMPTY_NEXT.to_owned()
            } else {
                hint
            };
            return (String::new(), Detail::Empty(NO_PRESETS, next));
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        if !preset.description.is_empty() {
            lines.push(Line::styled(preset.description.clone(), theme.dim));
            lines.push(Line::default());
        }
        lines.extend(
            preset
                .entries
                .iter()
                .map(|(key, value)| Line::styled(pair_line(key, value), theme.base)),
        );
        (preset.name.clone(), Detail::Lines(lines))
    }
}

/// One list row: two spaces, the name fitted to [`NAME_WIDTH`] cells, how many entries it sets.
fn browse_row(preset: &EnvPreset) -> String {
    format!(
        "  {} {}",
        cells::fit(&preset.name, NAME_WIDTH),
        label::plural(preset.entries.len(), "entry", "entries")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::{ENV_PRESET_NEEDS_AN_ENTRY, EnvValue};

    fn draft(name: &str, description: &str, entries: &[(&str, &str)]) -> EnvPresetDraft {
        EnvPresetDraft {
            name: name.to_owned(),
            description: description.to_owned(),
            entries: entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), EnvValue::Literal((*value).to_owned())))
                .collect(),
        }
    }

    /// MOD-127 M3 T11: a refusal is blamed on the input its lead words name; the core's
    /// sentences are its own, and a typed key it quotes never moves the blame.
    #[test]
    fn a_refusal_is_blamed_on_the_input_it_is_about() {
        let sentence = draft_refusal(&draft("Bad Name", "", &[("A", "1")])).expect("a bad name");
        assert_eq!(blamed(&sentence), PField::Name, "{sentence}");
        let sentence = draft_refusal(&draft("docs", "a\0b", &[("A", "1")])).expect("a NUL");
        assert_eq!(blamed(&sentence), PField::Description, "{sentence}");
        let sentence = draft_refusal(&draft("docs", "", &[])).expect("no entry");
        assert_eq!(sentence, ENV_PRESET_NEEDS_AN_ENTRY);
        assert_eq!(blamed(&sentence), PField::Entries);
        let sentence =
            draft_refusal(&draft("docs", "", &[("API_TOKEN", "x")])).expect("a literal secret");
        assert_eq!(blamed(&sentence), PField::Entries, "{sentence}");
        let sentence = draft_refusal(&draft("docs", "", &[("env_preset.name", "x")]))
            .expect("a bad key that quotes a column");
        assert_eq!(blamed(&sentence), PField::Entries, "{sentence}");
        assert_eq!(draft_refusal(&draft("docs", "", &[("LOG", "info")])), None);
    }

    /// MOD-127 M3 T11: a parse error of the entries is the form's own, on the entries, and never
    /// echoes the typed word.
    #[test]
    fn an_unreadable_entry_is_refused_on_the_entries() {
        const SENTINEL: &str = "sentinel-secret-0451";
        let mut form = PresetForm::new();
        form.name = TextField::with_text("docs");
        form.entries = TextArea::with_text(&format!("LOG=info\n{SENTINEL}"));
        let (field, sentence) = form.refusal(None).expect("an entry with no `=`");
        assert_eq!(field, PField::Entries);
        assert!(sentence.contains("line 2"), "{sentence}");
        assert!(!sentence.contains(SENTINEL), "{sentence}");
    }

    /// MOD-127 M3 T11: a record opens in the form one entry per line, and reads back unchanged:
    /// no patch until something differs.
    #[test]
    fn a_preset_reads_back_through_its_form() {
        let preset = EnvPreset {
            id: EnvPresetId::new(),
            name: "docs".to_owned(),
            description: "Docs".to_owned(),
            entries: vec![
                ("LOG".to_owned(), EnvValue::Literal("a b".to_owned())),
                ("KEY".to_owned(), EnvValue::Secret("DOCS_KEY".to_owned())),
                ("MAIL".to_owned(), EnvValue::Literal("@home".to_owned())),
            ],
            created_by: UserId::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let form = PresetForm::of(&preset).expect("every entry shows");
        // MOD-127 M3 R2 (L1): a value with a space is the rest of its line, unquoted.
        assert_eq!(form.entries.text(), "LOG=a b\nKEY=@DOCS_KEY\nMAIL=@@home");
        let draft = form.draft().expect("the form reads");
        assert_eq!(patch_of(&preset, &draft), EnvPresetPatch::default());
        let mut changed = draft.clone();
        changed.entries.pop();
        assert_eq!(
            patch_of(&preset, &changed),
            EnvPresetPatch {
                entries: Some(changed.entries.clone()),
                ..EnvPresetPatch::default()
            }
        );
    }

    /// MOD-127 M3 R2 (L2): an old row's secret reference starting with `@` would show as `@@`,
    /// a literal: the form refuses to open on it, by key, rather than save it changed; the
    /// form's own `@@` reads back as the literal and `@` as the secret.
    #[test]
    fn a_reference_starting_with_at_does_not_open_as_a_literal() {
        let mut preset = EnvPreset {
            id: EnvPresetId::new(),
            name: "docs".to_owned(),
            description: "Docs".to_owned(),
            entries: vec![(
                "API_TOKEN".to_owned(),
                EnvValue::Secret("@DOCS_TOKEN".to_owned()),
            )],
            created_by: UserId::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let Err(why) = PresetForm::of(&preset) else {
            panic!("refused")
        };
        assert!(
            why.contains("`API_TOKEN`") && !why.contains("DOCS_TOKEN"),
            "{why}"
        );
        preset.entries = vec![
            (
                "MAIL".to_owned(),
                EnvValue::Literal("@DOCS_TOKEN".to_owned()),
            ),
            (
                "API_TOKEN".to_owned(),
                EnvValue::Secret("DOCS_TOKEN".to_owned()),
            ),
        ];
        let form = PresetForm::of(&preset).expect("every entry shows");
        assert_eq!(
            form.entries.text(),
            "MAIL=@@DOCS_TOKEN\nAPI_TOKEN=@DOCS_TOKEN"
        );
        let draft = form.draft().expect("the form reads");
        assert_eq!(draft.entries, preset.entries, "both read back the same");
        // The core's own sentence, were a reference starting with `@` ever drafted.
        let mut drafted = draft;
        drafted.entries = vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("@DOCS_TOKEN".to_owned()),
        )];
        assert_eq!(
            draft_refusal(&drafted).as_deref(),
            Some(
                "the secret reference of env `API_TOKEN` must name a project secret, not start \
                 with `@`"
            )
        );
    }
}
