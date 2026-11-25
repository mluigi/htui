//! The attachments pane of the Skills view (MOD-9 milestone 3, plan D83; blueprint D101-D104):
//! one skill's attachments, a `global` row, then each scope project's row and its non-override
//! graphs' phases, with a form for one row and a picker of the project's repo names.
//!
//! The pane holds no snapshot and sends nothing: every method takes the view's
//! [`SkillsSnapshot`], and a save comes back to the view as [`AttachOutcome::Save`], which owns
//! the one-write-at-a-time rule, the notice and the landing (`library.rs`, D98). The form's
//! `effective:` line runs the writer's own [`canonical_globs`] on every draw, and its repo line the
//! writer's own sentences, so what the form shows before save is what the store would store or
//! refuse (D79, D93). The store checks everything again behind its compare-and-set (D78).
//!
//! A `glob` attachment fires over the step's file set (MOD-9 D111); a project or phase row whose
//! globs reach a repo with no path on this box says so (MOD-9 D126).
//!
//! A form over a row with **no** attachment is prefilled from the imported `source` of the skill's
//! head (milestone 4, import plan D96): ANA-22 §7.3's activation, globs and languages, read back
//! through [`prefill_from_source`], the one definition the import itself used. A stored row is
//! never re-seeded, and the prefill feeds the fields, never the row: [`build`] over the fields is
//! still the only source of what a save writes.

use chrono::{DateTime, Utc};
use htui_core::model::skill::resolve;
use htui_core::model::skill_glob::{SkillGlobs, canonical_globs, split_list};
use htui_core::model::skill_import::prefill_from_source;
use htui_core::model::skill_language;
use htui_core::model::{
    Activation, Attachment, Binding, BindingChange, BindingKey, BindingKind, BindingLevel,
    BindingRef, ItemKindId, PhaseId, ProjectId, SkillGlob, WorkspaceId,
};
use htui_core::model::{Command, EnvPreset, McpServer, resolve_most_specific};
use htui_core::store::{
    glob_names_unknown_repo, global_glob_names_a_repo, workspace_glob_names_a_repo,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::library::{Notice, Sent};
use super::{framed, holder, view_chips};
use crate::app::{Ctx, Handled};
use crate::keys::translate::FieldEvent;
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, views};
use crate::skills::{ProjectSkills, SkillEntry, SkillsSnapshot, WorkspaceSkills};
use crate::store_worker::StoreRequest;
use crate::ui::cells;
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{Field, Form as FormRows, Value};
use crate::ui::kit::label;
use crate::ui::kit::list::{self, Row, RowKind};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::{FieldOutcome, TextField};
use crossterm::event::KeyEvent;

/// A row's label field, in cells: a label is fitted to it with `cells::fit`, so the summary stays
/// on the row and in one column.
const LABEL_WIDTH: usize = 28;

/// The form's label column, in cells: `activation` and `effective:`, the widest labels, so a
/// value starts two cells after them, as before the kit (MOD-115 M4 E5).
const FORM_LABEL: u16 = 10;

/// The form panel's height, borders included: seven lines (the five inputs, `effective:`, and
/// the help or refusal line).
const FORM_HEIGHT: u16 = 9;

/// A row with no attachment.
const NO_ROW: &str = "\u{2014}";

/// The form's last line: the any-repo rule of a bare glob (R-30), unless the repo refusal takes
/// its place.
const GLOB_HELP: &str =
    "a bare glob matches in every repo of the project; <repo>:<glob> matches in that repo only";

/// `Ctrl+R` on the global row.
const GLOBAL_HAS_NO_REPOS: &str = "a global attachment's globs cannot name a repo";

/// `Ctrl+R` on the workspace row (MOD-127 D7).
const WORKSPACE_HAS_NO_REPOS: &str = "a workspace attachment's globs cannot name a repo";

/// A pin the form cannot read.
const BAD_PIN: &str = "pin is `latest` or a version number";

/// A position the form cannot read.
const BAD_POSITION: &str = "position is a whole number, 0 or more";

/// `Ctrl+R` on a form over `kind`, a kind that has no globs (MOD-127 M2 D4, M3 D5): `an MCP
/// server has no globs: it is always on or off`, and the same for a command or an env preset.
fn has_no_globs(kind: BindingKind) -> String {
    format!("{} has no globs: it is always on or off", a_kind(kind))
}

/// The kind with its article, for a sentence: `a command`, `an env preset`.
const fn a_kind(kind: BindingKind) -> &'static str {
    match kind {
        BindingKind::Skill => "a skill",
        BindingKind::McpServer => "an MCP server",
        BindingKind::Command => "a command",
        BindingKind::EnvPreset => "an env preset",
    }
}

/// The server form's last line, in the place of the globs' help; [`toggle_help`] words it for
/// the other kinds that are only on or off.
const SERVER_HELP: &str = "an attached server starts in every step it applies to; `off` hides \
                           one a broader level attached";

/// The last line of a form over `kind`, a kind that is only on or off (MOD-127 M3 D5): what an
/// attachment of it does, and what `off` does.
const fn toggle_help(kind: BindingKind) -> &'static str {
    match kind {
        BindingKind::Skill | BindingKind::McpServer => SERVER_HELP,
        BindingKind::Command => {
            "an attached command is placed in every step prompt it applies to; `off` hides one a \
             broader level attached"
        }
        BindingKind::EnvPreset => {
            "an attached env preset is set in every step it applies to; `off` hides one a broader \
             level attached"
        }
    }
}

/// `x` on a row with no attachment.
const NOTHING_ATTACHED: &str = "nothing attached here";

/// Any key but `y` at the detach question.
const KEPT: &str = "kept";

/// The hint row in Browse.
const BROWSE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::AttachChoose, "edit"),
    Hint::One(Act::AttachDetach, "detach"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The hint row on the form: `choice.toggle` (`Space`) cycles the activation (MOD-115 M2 RV1
/// H2: named through the keys in force); `Esc` is the form's, written as is (MD7).
const FORM_HINT: HintSpec = &[
    Hint::All(Act::FormNextField, "field"),
    Hint::One(Act::ChoiceToggle, "activation"),
    Hint::One(Act::AttachRepo, "repo"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The hint row on a server's form (MOD-127 M2 T8): the activation is its one input, so there is
/// no field to move to and no repo to pick.
const SERVER_FORM_HINT: HintSpec = &[
    Hint::One(Act::ChoiceToggle, "activation"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The activation row's own label in the form body ([`activation_label`]).
const ACTIVATION_HINT: HintSpec = &[Hint::One(Act::ChoiceToggle, "cycles")];

/// The hint row in the repo picker.
const PICKER_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::AttachChoose, "insert"),
    Hint::One(Act::Back, "back"),
];

/// The hint row at the detach question.
const CONFIRM_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "detach"),
    Hint::Text("any other key keeps it"),
];

/// The attachments of one skill or one MCP server (D83, MOD-127 M2 D12). Holds no snapshot; every
/// method takes the view's.
#[derive(Debug)]
pub(super) struct AttachPane {
    /// Whose attachments.
    target: BindingRef,
    /// The highlighted row, an index into [`rows`].
    cursor: usize,
    /// Browsing, the form, the picker, or the detach question.
    mode: AttachMode,
}

/// What the pane's keys are doing.
#[derive(Debug, Default)]
enum AttachMode {
    /// Moving through the rows.
    #[default]
    Browse,
    /// The form over one row.
    Form(Form),
    /// The repo picker over the form's project (`Ctrl+R`).
    Picker {
        /// The form the picked name goes into.
        form: Form,
        /// Index into the project's `repos`.
        cursor: usize,
    },
    /// `x` asked; `y` detaches (the kinds editor's modal question).
    ConfirmDetach {
        /// The row's key.
        key: BindingKey,
        /// The row's `updated_at`: the detach's compare-and-set token.
        token: DateTime<Utc>,
        /// What the notice calls the row.
        target: String,
    },
}

/// One line of the pane, by index into the snapshot (the `settings/kinds.rs` precedent): rebuilt
/// from every reply, and an index that outlives its snapshot is caught by the clamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ARow {
    /// The global attachment.
    Global,
    /// One workspace's attachment (MOD-127 M1): the scope's workspace.
    Workspace(WorkspaceId),
    /// One scope project's attachment.
    Project {
        /// Index into `snapshot.projects`.
        p: usize,
    },
    /// One item kind's attachment (MOD-127 M1): the kind of a scope project.
    ItemKind(ProjectId, ItemKindId),
    /// One phase's attachment.
    Phase {
        /// Index into `snapshot.projects`.
        p: usize,
        /// Index into that project's `graphs`.
        g: usize,
        /// Index into that graph's phases.
        i: usize,
    },
}

/// The open form: which row, the four text inputs and the activation, and the token it opened on.
#[derive(Debug)]
struct Form {
    /// The attachment's key.
    key: BindingKey,
    /// What the title and the notices call the row.
    target: String,
    /// The row's `updated_at`; `None` when no row sat there (an attach).
    token: Option<DateTime<Utc>>,
    /// `Space` cycles it.
    activation: Activation,
    /// `latest` (or empty) or a version number.
    pin: TextField,
    /// A whole number, 0 or more.
    position: TextField,
    /// A comma list of language names (D93's splitter).
    languages: TextField,
    /// A comma list of globs, braces and classes kept whole (D93).
    globs: TextField,
    /// Which input the keys go to.
    focus: FormField,
}

/// The form's inputs, in tab order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FormField {
    /// `Space` cycles `always → glob → off`.
    #[default]
    Activation,
    /// The pin.
    Pin,
    /// The position.
    Position,
    /// The languages.
    Languages,
    /// The globs.
    Globs,
}

impl FormField {
    /// A skill's fields, in tab order.
    const ALL: [Self; 5] = [
        Self::Activation,
        Self::Pin,
        Self::Position,
        Self::Languages,
        Self::Globs,
    ];

    /// A server's, a command's and an env preset's: the activation alone (MOD-127 M2 D4, M3 D5:
    /// no pin, position or globs).
    const SERVER: [Self; 1] = [Self::Activation];

    /// The fields of a form over `kind`, in tab order.
    const fn of(kind: BindingKind) -> &'static [Self] {
        match kind {
            BindingKind::Skill => &Self::ALL,
            BindingKind::McpServer | BindingKind::Command | BindingKind::EnvPreset => &Self::SERVER,
        }
    }

    /// The next (or previous) field of a form over `kind`, wrapping.
    fn step(self, forward: bool, kind: BindingKind) -> Self {
        let fields = Self::of(kind);
        let at = fields.iter().position(|field| *field == self).unwrap_or(0);
        let len = fields.len();
        fields[if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        }]
    }
}

/// What a key did, for the view to act on: the pane never sends and never writes the notice.
#[derive(Debug)]
pub(super) enum AttachOutcome {
    /// Used; nothing for the view to do.
    Consumed,
    /// Not the pane's: the view passes it on.
    Pass,
    /// `Esc` or `a` in Browse: the view drops the pane.
    Close,
    /// A line for the view's notice.
    Notice(Notice),
    /// A write for the view to send, unless one is already in flight.
    Save {
        /// The request (boxed: it and `sent` are most of the enum's size).
        request: Box<StoreRequest>,
        /// What it carries, for the landing (D98).
        sent: Box<Sent>,
    },
}

impl From<Handled> for AttachOutcome {
    /// `modal_rest`'s answer as the pane's (MOD-67 M4).
    fn from(handled: Handled) -> Self {
        match handled {
            Handled::Consumed => Self::Consumed,
            Handled::Pass => Self::Pass,
        }
    }
}

/// A key on the form's activation, which is not typed (a choice field, MOD-67 M4 D10; MOD-115
/// M2 D7): `choice.toggle` (`Space`) through `stack` cycles `always \u{2192} glob \u{2192} off`
/// (`always \u{2192} off` for a server),
/// and the canonical `Enter`/`Esc` (`field.submit`/`field.cancel` after the shell's translation,
/// [`FieldEvent::of`]) submit and cancel as a text field's do; anything else passes to the form's
/// stack. The toggle resolves from `pressed`, the chord the user pressed (`Ctx::pressed`,
/// MOD-115 M2 RV1 M): a rebound `[field]` chord the shell delivered as its canonical key is the
/// text field's, never the choice's.
fn activation_key(
    form: &mut Form,
    key: KeyEvent,
    pressed: KeyChord,
    keys: &Keys,
    stack: Stack<'_>,
) -> FieldOutcome {
    if keys.actions(stack, pressed).contains(&Act::ChoiceToggle) {
        // A server, a command or an env preset is never matched against paths: it cycles
        // `always` and `off` only.
        let server = form.key.target.kind() != BindingKind::Skill;
        form.activation = match form.activation {
            Activation::Always if server => Activation::Off,
            Activation::Always => Activation::Glob,
            Activation::Glob => Activation::Off,
            Activation::Off => Activation::Always,
        };
        return FieldOutcome::Consumed;
    }
    match FieldEvent::of(&key) {
        Some(FieldEvent::Submit) => FieldOutcome::Submit,
        Some(FieldEvent::Cancel) => FieldOutcome::Cancel,
        _ => FieldOutcome::Pass,
    }
}

impl AttachPane {
    /// The pane over `target`, cursor on the `global` row.
    pub(super) fn new(target: impl Into<BindingRef>) -> Self {
        Self {
            target: target.into(),
            cursor: 0,
            mode: AttachMode::Browse,
        }
    }

    /// Whose attachments the pane shows.
    pub(super) const fn target(&self) -> BindingRef {
        self.target
    }

    /// Whether what the pane shows is still in `snapshot`: its skill in the library, its server
    /// among the servers.
    pub(super) fn exists(&self, snapshot: &SkillsSnapshot) -> bool {
        match self.target {
            BindingRef::Skill(skill) => snapshot.entry(skill).is_some(),
            BindingRef::McpServer(server) => snapshot.mcp_server(server).is_some(),
            BindingRef::Command(command) => snapshot.command(command).is_some(),
            BindingRef::EnvPreset(preset) => snapshot.env_preset(preset).is_some(),
        }
    }

    /// A bracketed paste into the form's focused text field (MOD-22 review M-1); `false` when the
    /// pane is not taking text. The activation toggle, the picker and the detach question are not
    /// fields: a paste there is swallowed, so its letters answer nothing.
    pub(super) fn on_paste(&mut self, text: &str) -> bool {
        let form = match &mut self.mode {
            AttachMode::Browse => return false,
            AttachMode::Form(form) => form,
            _ => return true,
        };
        let field = match form.focus {
            FormField::Activation => return true,
            FormField::Pin => &mut form.pin,
            FormField::Position => &mut form.position,
            FormField::Languages => &mut form.languages,
            FormField::Globs => &mut form.globs,
        };
        field.on_paste(text);
        true
    }

    /// The pane's stack in its mode (MOD-67 M4 D4); `LibraryView::key_stack` returns it while the
    /// pane is open.
    pub(super) fn key_stack(&self) -> Stack<'static> {
        match self.mode {
            AttachMode::Browse => views::ATTACH_BROWSE,
            AttachMode::Form(_) => views::ATTACH_FORM,
            AttachMode::Picker { .. } => views::ATTACH_PICKER,
            AttachMode::ConfirmDetach { .. } => views::ATTACH_CONFIRM,
        }
    }

    /// Whether the form, the picker or the detach question is taking every key.
    pub(super) fn captures_input(&self) -> bool {
        !matches!(self.mode, AttachMode::Browse)
    }

    /// The write the form sent landed. Keys typed on the form while it was in flight still
    /// edited it: when the form no longer builds what was sent, it stays open on those edits with
    /// `token`, so the next `Ctrl+S` writes them over the row just saved (the library editor's
    /// "later edits kept" rule), and this answers `true`. Otherwise (a detach, or nothing typed
    /// since) the pane goes back to its rows.
    ///
    /// `token` is the `updated_at` of the row this write landed, from the write's own outcome
    /// (MOD-59 DV-1), not the re-read's row: another session may have written over that one
    /// already, and a token taken from it would save over their row unchecked. `None` for a
    /// detach.
    pub(super) fn on_landed(
        &mut self,
        key: BindingKey,
        change: &BindingChange,
        token: Option<DateTime<Utc>>,
    ) -> bool {
        if let (
            AttachMode::Form(form) | AttachMode::Picker { form, .. },
            BindingChange::Attach(sent),
            Some(token),
        ) = (&mut self.mode, change, token)
            && form.key == key
            && build(form).as_ref() != Ok(sent)
        {
            form.token = Some(token);
            return true;
        }
        self.mode = AttachMode::Browse;
        false
    }

    /// Whether the form is open (not the picker over it): what `Esc` would close.
    pub(super) fn in_form(&self) -> bool {
        matches!(self.mode, AttachMode::Form(_))
    }

    /// The write the form sent missed its token: the form keeps its text and takes the row's
    /// token as it is now, so the next `Ctrl+S` is a deliberate overwrite. With no form open (a
    /// detach went stale) there is nothing to keep.
    pub(super) fn on_stale(&mut self, snapshot: &SkillsSnapshot) {
        if let AttachMode::Form(form) | AttachMode::Picker { form, .. } = &mut self.mode {
            form.token = snapshot.binding(form.key).map(|row| row.updated_at);
        }
    }

    /// Keeps the cursor on a row after the snapshot changed.
    pub(super) fn clamp(&mut self, snapshot: &SkillsSnapshot) {
        self.cursor = self.cursor.min(rows(snapshot).len().saturating_sub(1));
    }

    /// One key (the table of blueprint §6.6), resolved through the mode's stack
    /// ([`key_stack`](Self::key_stack), read before the mode is taken: the take leaves `Browse`).
    pub(super) fn on_key(
        &mut self,
        key: KeyEvent,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let stack = self.key_stack();
        let chord = ctx.pressed(&key);
        match core::mem::take(&mut self.mode) {
            AttachMode::Browse => self.on_browse_key(stack, chord, snapshot, ctx),
            AttachMode::Form(form) => self.on_form_key(stack, form, key, snapshot, ctx),
            AttachMode::Picker { form, cursor } => {
                self.on_picker_key(stack, form, cursor, chord, snapshot, ctx)
            }
            AttachMode::ConfirmDetach {
                key: row,
                token,
                target,
            } => self.on_confirm_key(stack, row, token, target, chord, ctx),
        }
    }

    /// Browse, through `views::ATTACH_BROWSE`: each candidate act of the chord, the first this
    /// pane uses taken. `common.back` and the Library's own `skills.library.attach` close the
    /// pane. Every other key passes, so the view switch still works and the pane stays open
    /// behind it.
    fn on_browse_key(
        &mut self,
        stack: Stack<'static>,
        chord: KeyChord,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let rows = rows(snapshot);
        for act in ctx.keys().actions(stack, chord) {
            match act {
                Act::ListDown => {
                    self.cursor = (self.cursor + 1).min(rows.len().saturating_sub(1));
                }
                Act::ListUp => self.cursor = self.cursor.saturating_sub(1),
                Act::AttachChoose => return self.choose(&rows, snapshot, ctx),
                Act::AttachDetach => return self.ask_detach(&rows, snapshot, ctx),
                Act::Reload => ctx.request(StoreRequest::Skills(ctx.scope.clone())),
                Act::Back | Act::LibraryAttach => return AttachOutcome::Close,
                _ => continue,
            }
            return AttachOutcome::Consumed;
        }
        AttachOutcome::Pass
    }

    /// `attach.choose` in Browse: the form over the cursor's row.
    fn choose(&mut self, rows: &[ARow], snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) -> AttachOutcome {
        if let Some(row) = rows.get(self.cursor) {
            let (form, hint) = self.open_form(*row, snapshot, ctx);
            self.mode = AttachMode::Form(form);
            // §7.3's last row: a model-decided or manual file became `always` here, and the
            // maintainer is told so beside the form rather than only in the report.
            if let Some(hint) = hint {
                return AttachOutcome::Notice(Notice::Info(hint.to_owned()));
            }
        }
        AttachOutcome::Consumed
    }

    /// `attach.detach` in Browse: the question over the cursor's row, or why there is nothing to
    /// detach.
    fn ask_detach(
        &mut self,
        rows: &[ARow],
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let Some(row) = rows.get(self.cursor) else {
            return AttachOutcome::Consumed;
        };
        let key = self.key_of(*row, snapshot);
        let Some(stored) = snapshot.binding(key) else {
            return AttachOutcome::Notice(Notice::Info(NOTHING_ATTACHED.to_owned()));
        };
        let target = target(*row, snapshot, ctx);
        let name = target_name(snapshot, self.target);
        let yes = ctx.keys().label(views::ATTACH_CONFIRM, Act::ConfirmYes);
        let question = detach_question(&name, &target, yes.as_deref());
        self.mode = AttachMode::ConfirmDetach {
            key,
            token: stored.updated_at,
            target,
        };
        AttachOutcome::Notice(Notice::Info(question))
    }

    /// `Enter` on a row: the stored attachment, or the defaults for a new one (`always`, `latest`,
    /// 0, nothing typed). The globs field holds the stored globs minus the stored languages'
    /// expansion (D102), so a re-save is the same attachment and the field shows what was typed.
    ///
    /// A new one is prefilled from the imported `source` of the version it would put in force — the
    /// head, since its pin starts at `latest` (import plan D96) — and answers §7.3's hint beside
    /// it. The source is re-read here rather than carried over from the import, so a skill imported
    /// last week and attached today is prefilled too; a version typed in the TUI has `source = {}`
    /// and prefills nothing. **A stored row is never re-seeded**: a maintainer who saved `off` over
    /// an imported `always` finds it still `off`.
    fn open_form(
        &self,
        row: ARow,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> (Form, Option<&'static str>) {
        let key = self.key_of(row, snapshot);
        let target = target(row, snapshot, ctx);
        let Some(stored) = snapshot.binding(key) else {
            // Only a skill's head carries an imported `source` to prefill from.
            let prefill = match self.target {
                BindingRef::Skill(skill) => snapshot
                    .head(skill)
                    .map(|head| prefill_from_source(&head.source))
                    .unwrap_or_default(),
                BindingRef::McpServer(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => {
                    Default::default()
                }
            };
            let form = Form {
                key,
                target,
                token: None,
                activation: prefill.activation.unwrap_or(Activation::Always),
                pin: TextField::with_text("latest"),
                position: TextField::with_text("0"),
                languages: TextField::with_text(&prefill.languages.join(", ")),
                globs: TextField::with_text(&prefill.globs.join(", ")),
                focus: FormField::Activation,
            };
            return (form, prefill.hint);
        };
        let expanded = skill_language::expand(&stored.languages).unwrap_or_default();
        let typed: Vec<&str> = stored
            .globs
            .iter()
            .filter(|glob| !expanded.contains(glob))
            .map(String::as_str)
            .collect();
        let form = Form {
            key,
            target,
            token: Some(stored.updated_at),
            activation: stored.activation,
            pin: TextField::with_text(
                &stored
                    .pinned_version
                    .map_or_else(|| "latest".to_owned(), |pin| pin.to_string()),
            ),
            position: TextField::with_text(&stored.position.to_string()),
            languages: TextField::with_text(&stored.languages.join(", ")),
            globs: TextField::with_text(&typed.join(", ")),
            focus: FormField::Activation,
        };
        (form, None)
    }

    /// The form (D103: `Enter` and `form.save` both save, `Esc` closes without asking), widget
    /// first (MOD-67 M4 PA-3): the focused field, or the activation's own keys, see the key; what
    /// they pass resolves through `views::ATTACH_FORM`: `attach.repo` opens the picker,
    /// `form.save` saves, `form.next_field`/`prev_field` (`Tab`, `Down`, `Shift+Tab`, `Up`) move
    /// the focus. Any other key is `modal_rest`'s: a stray letter on the activation is swallowed,
    /// so it neither lands in a field nor reaches the shell, while `F1` and ALT chords pass.
    fn on_form_key(
        &mut self,
        stack: Stack<'static>,
        mut form: Form,
        key: KeyEvent,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let outcome = match form.focus {
            FormField::Activation => {
                activation_key(&mut form, key, ctx.pressed(&key), ctx.keys(), stack)
            }
            FormField::Pin => form.pin.on_key(key),
            FormField::Position => form.position.on_key(key),
            FormField::Languages => form.languages.on_key(key),
            FormField::Globs => form.globs.on_key(key),
        };
        match outcome {
            FieldOutcome::Consumed => {}
            FieldOutcome::Submit => return self.save(form, ctx),
            // The mode was taken: leaving it so closes the form.
            FieldOutcome::Cancel => return AttachOutcome::Consumed,
            FieldOutcome::Pass => {
                let chord = ctx.pressed(&key);
                match ctx.keys().actions(stack, chord).first() {
                    Some(Act::AttachRepo) => return self.open_picker(form, snapshot, ctx),
                    Some(Act::FormSave) => return self.save(form, ctx),
                    Some(Act::FormNextField) => {
                        form.focus = form.focus.step(true, form.key.target.kind());
                    }
                    Some(Act::FormPrevField) => {
                        form.focus = form.focus.step(false, form.key.target.kind());
                    }
                    _ => {
                        self.mode = AttachMode::Form(form);
                        return modal_rest(stack, chord).into();
                    }
                }
            }
        }
        self.mode = AttachMode::Form(form);
        AttachOutcome::Consumed
    }

    /// `Ctrl+R`: the project's repo names, or why there are none to pick.
    fn open_picker(
        &mut self,
        form: Form,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let refusal = match form.key.project {
            _ if form.key.target.kind() != BindingKind::Skill => {
                Some(has_no_globs(form.key.target.kind()))
            }
            None if form.key.workspace.is_some() => Some(WORKSPACE_HAS_NO_REPOS.to_owned()),
            None => Some(GLOBAL_HAS_NO_REPOS.to_owned()),
            Some(project) => snapshot
                .project(project)
                .is_none_or(|entry| entry.repos.is_empty())
                .then(|| format!("project `{}` has no repos", slug(ctx, project))),
        };
        if let Some(refusal) = refusal {
            self.mode = AttachMode::Form(form);
            return AttachOutcome::Notice(Notice::Error(refusal));
        }
        self.mode = AttachMode::Picker { form, cursor: 0 };
        AttachOutcome::Consumed
    }

    /// The picker, through `views::ATTACH_PICKER`. `attach.choose` inserts `<repo>:` into the
    /// globs field at its cursor (`TextField::on_paste`, MOD-115 M2: no key event is forged),
    /// after `, ` when the text before the cursor ends in anything but `,` or whitespace;
    /// `common.back` returns to the form. Any other key is `modal_rest`'s.
    fn on_picker_key(
        &mut self,
        stack: Stack<'static>,
        mut form: Form,
        mut cursor: usize,
        chord: KeyChord,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        let repos: &[String] = form
            .key
            .project
            .and_then(|project| snapshot.project(project))
            .map_or(&[], |entry| entry.repos.as_slice());
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::ListDown) => {
                cursor = (cursor + 1).min(repos.len().saturating_sub(1));
            }
            Some(Act::ListUp) => cursor = cursor.saturating_sub(1),
            Some(Act::AttachChoose) => {
                if let Some(repo) = repos.get(cursor) {
                    // A glob typed right before the cursor is a list entry of its own: `, ` keeps
                    // the qualifier off it.
                    let separator = form
                        .globs
                        .before_cursor()
                        .and_then(|before| before.chars().last())
                        .is_some_and(|last| last != ',' && !last.is_whitespace());
                    let inserted = format!("{}{repo}:", if separator { ", " } else { "" });
                    // Unmasked, so the paste always fits (it grows the field).
                    form.globs.on_paste(&inserted);
                    form.focus = FormField::Globs;
                }
                self.mode = AttachMode::Form(form);
                return AttachOutcome::Consumed;
            }
            Some(Act::Back) => {
                self.mode = AttachMode::Form(form);
                return AttachOutcome::Consumed;
            }
            _ => {
                self.mode = AttachMode::Picker { form, cursor };
                return modal_rest(stack, chord).into();
            }
        }
        self.mode = AttachMode::Picker { form, cursor };
        AttachOutcome::Consumed
    }

    /// The detach question, through `views::ATTACH_CONFIRM`: `confirm.yes` detaches,
    /// `confirm.no` keeps. A key the stack passes (CONTROL, ALT and function keys: `ctrl-c`
    /// quits, `F1` opens help) leaves the question open; any other key keeps the attachment.
    /// Chord equality includes the modifiers, so `alt-y` detaches nothing (ANA-26 §2.6 defect 3).
    fn on_confirm_key(
        &mut self,
        stack: Stack<'static>,
        row: BindingKey,
        token: DateTime<Utc>,
        target: String,
        chord: KeyChord,
        ctx: &Ctx<'_>,
    ) -> AttachOutcome {
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmYes) => {}
            Some(Act::ConfirmNo) => return AttachOutcome::Notice(Notice::Info(KEPT.to_owned())),
            _ if stack.passes(chord) => {
                self.mode = AttachMode::ConfirmDetach {
                    key: row,
                    token,
                    target,
                };
                return AttachOutcome::Pass;
            }
            _ => return AttachOutcome::Notice(Notice::Info(KEPT.to_owned())),
        }
        AttachOutcome::Save {
            request: Box::new(StoreRequest::SetSkillBinding {
                scope: ctx.scope.clone(),
                key: row,
                expected: Some(token),
                change: BindingChange::Detach,
            }),
            sent: Box::new(Sent::Binding {
                change: BindingChange::Detach,
                target,
            }),
        }
    }

    /// `Ctrl+S` / `Enter` on the form: the pin and the position are read here, the lists split by
    /// D93's rule and run through [`canonical_globs`]; the first refusal is the notice and the form
    /// stays. The store re-checks everything (D78, D79); a refusal of its own comes back as
    /// `Failed` and leaves the form as it is. The form stays open until the reply lands.
    fn save(&mut self, form: Form, ctx: &Ctx<'_>) -> AttachOutcome {
        let built = build(&form);
        let key = form.key;
        let (token, target) = (form.token, form.target.clone());
        self.mode = AttachMode::Form(form);
        let attachment = match built {
            Ok(attachment) => attachment,
            Err(why) => return AttachOutcome::Notice(Notice::Error(why)),
        };
        let change = BindingChange::Attach(attachment);
        AttachOutcome::Save {
            request: Box::new(StoreRequest::SetSkillBinding {
                scope: ctx.scope.clone(),
                key,
                expected: token,
                change: change.clone(),
            }),
            sent: Box::new(Sent::Binding { change, target }),
        }
    }

    /// The key a row writes under.
    fn key_of(&self, row: ARow, snapshot: &SkillsSnapshot) -> BindingKey {
        let global = BindingKey::global(self.target);
        match row {
            ARow::Global => global,
            ARow::Workspace(workspace) => BindingKey::workspace(self.target, workspace),
            ARow::Project { p } => BindingKey {
                project: snapshot.projects.get(p).map(|entry| entry.project),
                ..global
            },
            ARow::ItemKind(project, kind) => BindingKey::item_kind(self.target, project, kind),
            ARow::Phase { p, g, i } => {
                let entry = snapshot.projects.get(p);
                BindingKey {
                    project: entry.map(|entry| entry.project),
                    phase: entry.and_then(|entry| phase_id(entry, g, i)),
                    ..global
                }
            }
        }
    }

    // --- frames --------------------------------------------------------------------------------

    /// Draws the pane into `area` (MOD-115 M4 E5): the rows as a kit pane carrying the view chips
    /// (it leads the view), and under it the form or the picker. Whichever holds the keyboard is
    /// the focused pane and carries [`hint`](Self::hint) (C4, Q2).
    pub(super) fn render(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) {
        let (rows_area, panel) = match &self.mode {
            AttachMode::Form(_) | AttachMode::Picker { .. } => {
                let [rows_area, panel] =
                    Layout::vertical([Constraint::Min(3), Constraint::Length(FORM_HEIGHT)])
                        .areas(area);
                (rows_area, Some(panel))
            }
            AttachMode::Browse | AttachMode::ConfirmDetach { .. } => (area, None),
        };
        let focus = holder(ctx, false);
        let hints = key_line(self.hint(ctx.keys()), ctx.theme);
        let (rows_focus, rows_hints) = match panel {
            Some(_) => (Focus::Unfocused, None),
            None => (focus, hints.clone()),
        };
        let title = format!("attachments \u{b7} {}", target_name(snapshot, self.target));
        let pane = framed(
            view_chips(Pane::new(&title), 0),
            rows_focus,
            rows_hints,
            ctx,
        );
        self.render_rows(frame, rows_area, pane, snapshot, ctx);
        match (&self.mode, panel) {
            (AttachMode::Form(form), Some(panel)) => {
                let verb = if form.token.is_some() {
                    "edit"
                } else {
                    "attach"
                };
                let title = format!(
                    "{verb} {} \u{b7} {}",
                    target_name(snapshot, self.target),
                    form.target
                );
                let pane = framed(Pane::new(&title), focus, hints, ctx);
                render_form(frame, panel, pane, form, snapshot, ctx);
            }
            (AttachMode::Picker { form, cursor }, Some(panel)) => {
                if let Some(project) = form.key.project {
                    let title = format!("repos of {}", slug(ctx, project));
                    let pane = framed(Pane::new(&title), focus, hints, ctx);
                    render_picker(frame, panel, pane, project, *cursor, snapshot, ctx);
                }
            }
            _ => {}
        }
    }

    /// The pane's keys in its mode, through [`key_stack`](Self::key_stack): the Skills tab's part
    /// of the hints, drawn on the pane that holds the keyboard (MOD-115 M4 C4).
    pub(super) fn hint(&self, keys: &Keys) -> String {
        let spec = match &self.mode {
            AttachMode::Form(form) if form.key.target.kind() != BindingKind::Skill => {
                SERVER_FORM_HINT
            }
            AttachMode::Form(_) => FORM_HINT,
            AttachMode::Picker { .. } => PICKER_HINT,
            AttachMode::ConfirmDetach { .. } => CONFIRM_HINT,
            AttachMode::Browse => BROWSE_HINT,
        };
        keys.hint(self.key_stack(), spec)
    }

    /// The rows through `kit::list` in `pane`: the cursor's in the gutter and band (MOD-85, not
    /// `selected`), kept in view; the project and global rows in the title role.
    fn render_rows(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        pane: Pane<'_>,
        snapshot: &SkillsSnapshot,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let inner = Pane::inner(area);
        let winners = self.winners(snapshot);
        let rows: Vec<Row<'static>> = rows(snapshot)
            .into_iter()
            .map(|row| {
                let star = if winners.contains(&row) { '*' } else { ' ' };
                let label = label(row, snapshot, ctx);
                let summary = self.summary(row, snapshot);
                let style = if matches!(row, ARow::Phase { .. } | ARow::ItemKind(..)) {
                    theme.base
                } else {
                    theme.title
                };
                Row {
                    line: Line::styled(row_text(star, &label, &summary), style),
                    kind: RowKind::Item,
                }
            })
            .collect();
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(
            frame,
            inner,
            &rows,
            Some(self.cursor),
            offset,
            ctx.accent(),
            theme,
        );
        pane.scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// A row's summary: `—` with no attachment, else `<activation> · <v N | latest> · pos <p>`,
    /// then `<n> globs` (with ` ?` when a qualifier names a repo the project no longer has, D79's
    /// rename case) and, on a project or phase `glob` row, `no path here: <repos>` naming the
    /// project's repos its globs reach that have no path on this box (MOD-9 D126). A global row
    /// spans every project and a glob that no longer compiles is the form's to report, so neither
    /// adds the warning.
    fn summary(&self, row: ARow, snapshot: &SkillsSnapshot) -> String {
        let Some(stored) = snapshot.binding(self.key_of(row, snapshot)) else {
            return NO_ROW.to_owned();
        };
        // A server, a command or an env preset has neither a pin, a position nor globs: its row
        // says only on or off.
        if self.target.kind() != BindingKind::Skill {
            return label::activation(stored.activation).to_owned();
        }
        let mut parts = vec![
            label::activation(stored.activation).to_owned(),
            stored
                .pinned_version
                .map_or_else(|| "latest".to_owned(), |pin| format!("v{pin}")),
            format!("pos {}", stored.position),
        ];
        if !stored.globs.is_empty() {
            let repos = stored
                .project_id
                .and_then(|project| snapshot.project(project))
                .map_or(&[][..], |entry| entry.repos.as_slice());
            let stale =
                stored.project_id.is_some() && first_unknown_repo(&stored.globs, repos).is_some();
            let mark = if stale { " ?" } else { "" };
            parts.push(format!(
                "{}{mark}",
                label::plural(stored.globs.len(), "glob", "globs")
            ));
        }
        // MOD-9 D126: ANA-22 §9's "the editor warns when the scoped project has repos with no
        // path row" — a glob that can only reach such repos would record `no_path` here.
        if stored.activation == Activation::Glob
            && let Some(entry) = stored.project_id.and_then(|p| snapshot.project(p))
            && let Ok(compiled) = SkillGlobs::compile(&stored.globs)
        {
            let missing: Vec<&str> = entry
                .unrooted
                .iter()
                .map(String::as_str)
                .filter(|repo| compiled.reaches(repo))
                .collect();
            if !missing.is_empty() {
                parts.push(format!("no path here: {}", missing.join(", ")));
            }
        }
        parts.join(" \u{b7} ")
    }

    /// D104: the rows that win somewhere. For each scope project and each phase of its
    /// non-override graphs (or no phase, for a project with none), [`resolve`] over this skill's
    /// global row and the project's rows that apply there; the one candidate's level names the row
    /// that wins, which is the row the run would record. An `off` winner counts: it is what hides
    /// the broader attachment.
    fn winners(&self, snapshot: &SkillsSnapshot) -> Vec<ARow> {
        let subject = match self.target {
            BindingRef::Skill(skill) => snapshot.entry(skill).map(Subject::Skill),
            BindingRef::McpServer(server) => snapshot.mcp_server(server).map(Subject::Server),
            BindingRef::Command(command) => snapshot.command(command).map(Subject::Command),
            BindingRef::EnvPreset(preset) => snapshot.env_preset(preset).map(Subject::EnvPreset),
        };
        let Some(subject) = subject else {
            return Vec::new();
        };
        let target = self.target;
        let mine = |row: &&Binding| row.target == target;
        let workspaces: Vec<Option<&WorkspaceSkills>> = if snapshot.workspaces.is_empty() {
            vec![None]
        } else {
            snapshot.workspaces.iter().map(Some).collect()
        };
        let mut winners = Vec::new();
        for workspace in workspaces {
            for (p, project) in snapshot.projects.iter().enumerate() {
                let mut phases: Vec<Option<(usize, usize, PhaseId)>> = project
                    .graphs
                    .iter()
                    .enumerate()
                    .flat_map(|(g, (_, phases))| {
                        phases
                            .iter()
                            .enumerate()
                            .map(move |(i, phase)| Some((g, i, phase.id)))
                    })
                    .collect();
                if phases.is_empty() {
                    phases.push(None);
                }
                // An item of no kind meets no item-kind row; an item of each kind meets its own.
                let kinds: Vec<Option<ItemKindId>> = std::iter::once(None)
                    .chain(project.item_kinds.iter().map(|kind| Some(kind.id)))
                    .collect();
                for at in phases {
                    let phase = at.map(|(_, _, id)| id);
                    for kind in &kinds {
                        let applies: Vec<&Binding> = snapshot
                            .global
                            .iter()
                            .filter(mine)
                            .chain(
                                workspace
                                    .map_or(&[][..], |entry| entry.bindings.as_slice())
                                    .iter()
                                    .filter(mine),
                            )
                            .chain(project.bindings.iter().filter(mine).filter(|row| {
                                (row.phase_id.is_none() || row.phase_id == phase)
                                    && (row.item_kind_id.is_none() || row.item_kind_id == *kind)
                            }))
                            .collect();
                        let Some(level) = subject.winning_level(&applies) else {
                            continue;
                        };
                        let row = match (level, at, kind, workspace) {
                            (BindingLevel::Global, ..) => ARow::Global,
                            (BindingLevel::Workspace, _, _, Some(entry)) => {
                                ARow::Workspace(entry.workspace)
                            }
                            (BindingLevel::Project, ..) => ARow::Project { p },
                            (BindingLevel::ItemKind, _, Some(kind), _) => {
                                ARow::ItemKind(project.project, *kind)
                            }
                            (BindingLevel::Phase, Some((g, i, _)), ..) => ARow::Phase { p, g, i },
                            // A level whose key the scope does not carry cannot have won here.
                            _ => continue,
                        };
                        if !winners.contains(&row) {
                            winners.push(row);
                        }
                    }
                }
            }
        }
        winners
    }
}

/// What a pane's attachments attach, as the snapshot holds it.
enum Subject<'a> {
    /// A skill and its versions.
    Skill(&'a SkillEntry),
    /// An MCP server.
    Server(&'a McpServer),
    /// A command (MOD-127 M3).
    Command(&'a Command),
    /// An env preset (MOD-127 M3).
    EnvPreset(&'a EnvPreset),
}

impl Subject<'_> {
    /// The level whose attachment wins among `applies`, the rows that apply at one place: the
    /// skill's [`resolve`] (D104); for a server, a command or a preset (MOD-127 M2 D5, M3 D6)
    /// [`resolve_most_specific`], their resolvers' rule, over the borrowed record, so a draw
    /// copies no record (M3 R2, M1).
    fn winning_level(&self, applies: &[&Binding]) -> Option<BindingLevel> {
        match self {
            Self::Skill(entry) => resolve(
                applies
                    .iter()
                    .map(|row| ((*row).clone(), entry.skill.name.clone()))
                    .collect(),
                &entry.versions,
            )
            .into_iter()
            .next()
            .map(|winner| winner.level),
            Self::Server(server) => most_specific_level(*server, applies),
            Self::Command(command) => most_specific_level(*command, applies),
            Self::EnvPreset(preset) => most_specific_level(*preset, applies),
        }
    }
}

/// The level of the attachment of `record` that wins among `applies`, every one of them about
/// `record`: [`resolve_most_specific`] over the borrowed record.
fn most_specific_level<T>(record: &T, applies: &[&Binding]) -> Option<BindingLevel> {
    resolve_most_specific(
        applies
            .iter()
            .map(|row| (record, row.level(), row.activation)),
        |_| (),
        |_| "",
    )
    .into_iter()
    .next()
    .map(|winner| winner.level)
}

/// The pane's rows (D83, MOD-127 D1): `global`; the scope's workspace; then per scope project its
/// row and, under it, its item kinds and each phase of its non-override graphs, graphs by name and
/// phases by position (the snapshot's order): specificity order.
fn rows(snapshot: &SkillsSnapshot) -> Vec<ARow> {
    let mut rows = vec![ARow::Global];
    rows.extend(
        snapshot
            .workspaces
            .iter()
            .map(|entry| ARow::Workspace(entry.workspace)),
    );
    for (p, project) in snapshot.projects.iter().enumerate() {
        rows.push(ARow::Project { p });
        rows.extend(
            project
                .item_kinds
                .iter()
                .map(|kind| ARow::ItemKind(project.project, kind.id)),
        );
        for (g, (_, phases)) in project.graphs.iter().enumerate() {
            rows.extend((0..phases.len()).map(|i| ARow::Phase { p, g, i }));
        }
    }
    rows
}

/// `projects[p].graphs[g]`'s phase `i`, by id.
fn phase_id(project: &ProjectSkills, g: usize, i: usize) -> Option<PhaseId> {
    project
        .graphs
        .get(g)
        .and_then(|(_, phases)| phases.get(i))
        .map(|phase| phase.id)
}

/// A row's label: `global`, `workspace <name>`, the project's slug, `  item kind <prefix>` or
/// `  <graph> › <phase>` under its project.
fn label(row: ARow, snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) -> String {
    match row {
        ARow::Global => "global".to_owned(),
        ARow::Workspace(workspace) => format!(
            "{} {}",
            label::skill_level(BindingLevel::Workspace),
            workspace_name(snapshot, workspace)
        ),
        ARow::ItemKind(project, kind) => format!(
            "  {} {}",
            label::skill_level(BindingLevel::ItemKind),
            item_kind_prefix(snapshot, project, kind)
        ),
        ARow::Project { p } => snapshot
            .projects
            .get(p)
            .map_or_else(String::new, |entry| slug(ctx, entry.project)),
        ARow::Phase { p, g, i } => format!("  {}", graph_phase(snapshot, p, g, i)),
    }
}

/// What the form's title and the notices call a row: `global`, `workspace <name>`, the slug,
/// `<slug> item kind <prefix>` or `<slug> <graph> › <phase>`.
fn target(row: ARow, snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) -> String {
    match row {
        ARow::Global | ARow::Workspace(_) | ARow::Project { .. } => label(row, snapshot, ctx),
        ARow::ItemKind(project, _) => format!(
            "{} {}",
            slug(ctx, project),
            label(row, snapshot, ctx).trim_start()
        ),
        ARow::Phase { p, g, i } => {
            let project = snapshot
                .projects
                .get(p)
                .map_or_else(String::new, |entry| slug(ctx, entry.project));
            format!("{project} {}", graph_phase(snapshot, p, g, i))
        }
    }
}

/// A workspace's name from the snapshot, else the id's first eight chars.
fn workspace_name(snapshot: &SkillsSnapshot, workspace: WorkspaceId) -> String {
    snapshot.workspace(workspace).map_or_else(
        || workspace.to_string().chars().take(8).collect(),
        |entry| entry.name.clone(),
    )
}

/// An item kind's prefix from its project's entry, else the id's first eight chars.
fn item_kind_prefix(snapshot: &SkillsSnapshot, project: ProjectId, kind: ItemKindId) -> String {
    snapshot
        .project(project)
        .and_then(|entry| entry.item_kinds.iter().find(|row| row.id == kind))
        .map_or_else(
            || kind.to_string().chars().take(8).collect(),
            |row| row.prefix.clone(),
        )
}

/// `<graph> › <phase>`.
fn graph_phase(snapshot: &SkillsSnapshot, p: usize, g: usize, i: usize) -> String {
    snapshot
        .projects
        .get(p)
        .and_then(|entry| entry.graphs.get(g))
        .and_then(|(graph, phases)| {
            phases
                .get(i)
                .map(|phase| format!("{} \u{203a} {}", graph.name, phase.name))
        })
        .unwrap_or_default()
}

/// A skill's or a server's name from the snapshot, else its id (a skill never leaves the library,
/// but a reply can race the pane, and a server can be deleted under it).
fn target_name(snapshot: &SkillsSnapshot, target: BindingRef) -> String {
    match target {
        BindingRef::Skill(skill) => snapshot
            .entry(skill)
            .map(|entry| entry.skill.name.clone())
            .unwrap_or_else(|| skill.to_string()),
        BindingRef::McpServer(server) => snapshot
            .mcp_server(server)
            .map(|row| row.name.clone())
            .unwrap_or_else(|| server.to_string()),
        BindingRef::Command(command) => snapshot
            .command(command)
            .map(|row| row.name.clone())
            .unwrap_or_else(|| command.to_string()),
        BindingRef::EnvPreset(preset) => snapshot
            .env_preset(preset)
            .map(|row| row.name.clone())
            .unwrap_or_else(|| preset.to_string()),
    }
}

/// A project's slug from the scope's projects, else the id's first eight chars (the Templates
/// view's rule).
pub(super) fn slug(ctx: &Ctx<'_>, project: ProjectId) -> String {
    ctx.projects
        .iter()
        .find(|entry| entry.project_id == project)
        .map_or_else(
            || project.to_string().chars().take(8).collect(),
            |entry| entry.slug.clone(),
        )
}

/// One attachments row: the winner star, the label fitted to [`LABEL_WIDTH`] cells, the summary.
fn row_text(star: char, label: &str, summary: &str) -> String {
    format!("{star} {} {summary}", cells::fit(label, LABEL_WIDTH))
}

/// The first stored or typed glob whose qualifier names no repo in `repos`, as
/// `(glob, repo)`. Entries that do not parse are skipped: [`canonical_globs`] reports those.
fn first_unknown_repo(globs: &[String], repos: &[String]) -> Option<(String, String)> {
    globs.iter().find_map(|glob| {
        let repo = SkillGlob::parse(glob).ok()?.repo?;
        (!repos.contains(&repo)).then(|| (glob.clone(), repo))
    })
}

/// The first qualified glob, as `(glob, repo)`: what a global row may not hold.
fn first_qualified(globs: &[String]) -> Option<(String, String)> {
    globs.iter().find_map(|glob| {
        let repo = SkillGlob::parse(glob).ok()?.repo?;
        Some((glob.clone(), repo))
    })
}

/// The form's attachment, or the first sentence refusing it.
fn build(form: &Form) -> Result<Attachment, String> {
    // A server, a command or an env preset has no pin, position or globs (MOD-127 M2 D4, M3
    // D5): the activation is all it holds.
    if form.key.target.kind() != BindingKind::Skill {
        return Ok(Attachment {
            pinned_version: None,
            position: 0,
            activation: form.activation,
            globs: Vec::new(),
            languages: Vec::new(),
        });
    }
    let pin = form.pin.text().unwrap_or_default().trim();
    let pinned_version = match pin {
        "" | "latest" => None,
        text => match text.parse::<i32>() {
            Ok(version) if version >= 1 => Some(version),
            _ => return Err(BAD_PIN.to_owned()),
        },
    };
    let position = match form.position.text().unwrap_or_default().trim() {
        "" => 0,
        text => match text.parse::<i32>() {
            Ok(position) if position >= 0 => position,
            _ => return Err(BAD_POSITION.to_owned()),
        },
    };
    let globs = split_list(form.globs.text().unwrap_or_default());
    let languages = split_list(form.languages.text().unwrap_or_default());
    canonical_globs(&globs, &languages).map_err(|err| err.to_string())?;
    Ok(Attachment {
        pinned_version,
        position,
        activation: form.activation,
        globs,
        languages,
    })
}

/// The activation row's own help: `choice.toggle` through the keys in force (MOD-115 M2 RV1 H2),
/// `  (Space cycles)` under the compiled keys; nothing while the toggle is unbound.
fn activation_label(keys: &Keys) -> String {
    let hint = keys.hint(views::ATTACH_FORM, ACTIVATION_HINT);
    if hint.is_empty() {
        String::new()
    } else {
        format!("  ({hint})")
    }
}

/// The form panel in `pane` (MOD-115 M4 E5): the five inputs and the `effective:` line through
/// `kit::form`, the focused one in the form's gutter and band (MOD-85: the activation is no
/// longer marked by `selected`), then the help line — or, in its place, the sentence the store
/// would refuse a qualifier with.
///
/// Lane deviation (L-skills repair 2) from blueprint §4.1, which asked for the activation as a
/// `Value::Choice` with its key as `.help`, `effective:` as `Value::ReadOnly`, and the refusal and
/// [`GLOB_HELP`] as the globs row's `.error` and `.help`. A kit `.help` shows only under the
/// focused row, so the glob help and the any-repo rule would leave the screen whenever the globs
/// row is not focused (content parity, the Definition of ported item 7), and `FORM_HEIGHT`'s
/// seven inner rows hold no help and error both: they stay one always-shown last row. The
/// activation stays an inline `Value::Lines` choice so the key that cycles it stays beside it
/// whatever is focused, and `effective:` stays `Value::Lines` so a refused qualifier keeps the
/// error role on it.
fn render_form(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: Pane<'_>,
    form: &Form,
    snapshot: &SkillsSnapshot,
    ctx: &Ctx<'_>,
) {
    let theme = ctx.theme;
    // The activation is a choice: its word through `kit::label`, and the key that cycles it
    // beside it, on its one row.
    let activation = Value::Lines(vec![Line::from(vec![
        Span::styled("\u{2039} ", theme.dim),
        Span::styled(label::activation(form.activation), theme.base),
        Span::styled(" \u{203a}", theme.dim),
        Span::styled(activation_label(ctx.keys()), theme.dim),
    ])]);
    // A server's, a command's or an env preset's form is its activation and a help line: no
    // pin, position or globs (D4).
    let kind = form.key.target.kind();
    if kind != BindingKind::Skill {
        let rows = FormRows::new()
            .field(Field::new("activation", activation))
            .focus(0)
            .editing(false)
            .label_width(FORM_LABEL);
        let inner = Pane::inner(area);
        let mut lines = rows.lines(inner.width, ctx.accent(), theme);
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(toggle_help(kind), theme.dim),
        ]));
        frame.render_widget(Paragraph::new(lines), inner);
        pane.render(frame, area, theme);
        return;
    }
    let typed = split_list(form.globs.text().unwrap_or_default());
    let languages = split_list(form.languages.text().unwrap_or_default());
    let effective = canonical_globs(&typed, &languages);
    let shown = match &effective {
        Ok(globs) if globs.is_empty() => Line::styled("none", theme.dim),
        Ok(globs) => Line::styled(globs.join(", "), theme.base),
        Err(err) => Line::styled(err.to_string(), theme.error),
    };
    let focus = FormField::ALL
        .iter()
        .position(|field| *field == form.focus)
        .unwrap_or(0);
    let rows = FormRows::new()
        .field(Field::new("activation", activation))
        .field(Field::new("pin", Value::Text(&form.pin)))
        .field(Field::new("position", Value::Text(&form.position)))
        .field(Field::new("languages", Value::Text(&form.languages)))
        .field(Field::new("globs", Value::Text(&form.globs)))
        .field(Field::new("effective:", Value::Lines(vec![shown])))
        .focus(focus)
        .editing(form.focus != FormField::Activation)
        .label_width(FORM_LABEL);
    let inner = Pane::inner(area);
    let mut lines = rows.lines(inner.width, ctx.accent(), theme);
    let last = match repo_refusal(form, effective.as_deref().unwrap_or(&[]), snapshot, ctx) {
        Some(sentence) => Span::styled(sentence, theme.error),
        None => Span::styled(GLOB_HELP, theme.dim),
    };
    // Under the labels, past the form's gutter.
    lines.push(Line::from(vec![Span::raw(" "), last]));
    frame.render_widget(Paragraph::new(lines), inner);
    pane.render(frame, area, theme);
}

/// The store's sentence for the first qualifier it would refuse (D78, D79): any qualifier on the
/// global row, one naming a repo the project does not have on a project or phase row.
fn repo_refusal(
    form: &Form,
    globs: &[String],
    snapshot: &SkillsSnapshot,
    ctx: &Ctx<'_>,
) -> Option<String> {
    match form.key.project {
        None if form.key.workspace.is_some() => {
            first_qualified(globs).map(|(glob, repo)| workspace_glob_names_a_repo(&glob, &repo))
        }
        None => first_qualified(globs).map(|(glob, repo)| global_glob_names_a_repo(&glob, &repo)),
        Some(project) => {
            let repos = snapshot
                .project(project)
                .map_or(&[][..], |entry| entry.repos.as_slice());
            first_unknown_repo(globs, repos)
                .map(|(glob, repo)| glob_names_unknown_repo(&glob, &repo, &slug(ctx, project)))
        }
    }
}

/// The picker panel: `project`'s repos, one per row through `kit::list` (the cursor in the
/// gutter and band, MOD-85), in `pane`, which holds the keyboard (MOD-115 M4 C4).
fn render_picker(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: Pane<'_>,
    project: ProjectId,
    cursor: usize,
    snapshot: &SkillsSnapshot,
    ctx: &Ctx<'_>,
) {
    let theme = ctx.theme;
    let inner = Pane::inner(area);
    let rows: Vec<Row<'static>> = snapshot
        .project(project)
        .map_or(&[][..], |entry| entry.repos.as_slice())
        .iter()
        .map(|repo| Row {
            line: Line::styled(repo.clone(), theme.base),
            kind: RowKind::Item,
        })
        .collect();
    let offset = list::scroll_into_view(cursor, 0, usize::from(inner.height), rows.len());
    list::render(
        frame,
        inner,
        &rows,
        Some(cursor),
        offset,
        ctx.accent(),
        theme,
    );
    pane.scrollbar(rows.len(), offset)
        .render(frame, area, theme);
}

/// The detach question over `name` and `target`, its answer `yes` (`ConfirmYes`'s label through
/// `ATTACH_CONFIRM`, MOD-67 M6 D4); with none bound the question stands alone.
fn detach_question(name: &str, target: &str, yes: Option<&str>) -> String {
    match yes {
        Some(yes) => {
            format!("detach `{name}` from {target}? {yes} detaches, any other key keeps it")
        }
        None => format!("detach `{name}` from {target}?"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::cells::cell_width;
    use htui_core::model::resolve_commands;
    use htui_core::model::{CommandCandidate, CommandId, SkillBindingId, SkillId, UserId};

    /// MOD-127 M3 R2 (M1): a command's winning level, read over the borrowed rows, is the one
    /// `resolve_commands` (which clones each record) names: the most specific row's, `off` too.
    #[test]
    fn a_commands_winning_level_is_the_resolvers() {
        let command = Command {
            id: CommandId::new(),
            name: "review".to_owned(),
            description: String::new(),
            body: "x".repeat(32 * 1024),
            created_by: UserId::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let row = |project: bool, phase: bool, activation: Activation| Binding {
            id: SkillBindingId::new(),
            target: BindingRef::Command(command.id),
            workspace_id: None,
            project_id: project.then(ProjectId::new),
            item_kind_id: None,
            phase_id: phase.then(PhaseId::new),
            pinned_version: None,
            position: 0,
            activation,
            globs: Vec::new(),
            languages: Vec::new(),
            updated_at: Utc::now(),
        };
        let rows = [
            row(false, false, Activation::Always),
            row(true, false, Activation::Off),
            row(true, true, Activation::Always),
        ];
        for mask in 0u8..8 {
            let applies: Vec<&Binding> = rows
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, row)| row)
                .collect();
            let expected = resolve_commands(
                &applies
                    .iter()
                    .map(|row| CommandCandidate {
                        command: command.clone(),
                        level: row.level(),
                        activation: row.activation,
                    })
                    .collect::<Vec<_>>(),
            )
            .first()
            .map(|winner| winner.level);
            assert_eq!(
                Subject::Command(&command).winning_level(&applies),
                expected,
                "rows {mask:03b}"
            );
        }
    }

    /// MOD-67 M6 D4: the detach question names the answer in force through `ATTACH_CONFIRM`, and
    /// asks alone when none is bound.
    #[test]
    fn a_rebound_detach_answer_is_named() {
        let keys =
            crate::keys::load_str("version = 1\n[skills.attach]\nyes = \"Y\"\n").expect("loads");
        let yes = keys.label(views::ATTACH_CONFIRM, Act::ConfirmYes);
        assert_eq!(
            detach_question("tests", "global", yes.as_deref()),
            "detach `tests` from global? Y detaches, any other key keeps it"
        );
        assert_eq!(
            detach_question("tests", "global", None),
            "detach `tests` from global?"
        );
    }

    /// A form over the global row, focus on the activation.
    fn activation_form(activation: Activation) -> Form {
        Form {
            key: BindingKey::global(SkillId::new()),
            target: "global".to_owned(),
            token: None,
            activation,
            pin: TextField::with_text("latest"),
            position: TextField::with_text("0"),
            languages: TextField::new(),
            globs: TextField::new(),
            focus: FormField::Activation,
        }
    }

    fn event(spec: &str) -> KeyEvent {
        KeyChord::parse_strict(spec)
            .expect("a valid spec")
            .to_event()
    }

    /// MOD-115 M2 D7: the activation cycles on `choice.toggle`, so a rebound toggle cycles it and
    /// `Space` no longer does; `Enter` and `Esc` submit and cancel.
    #[test]
    fn the_activation_cycles_on_the_toggle_in_force() {
        let compiled = Keys::compiled();
        let mut form = activation_form(Activation::Always);
        let key = |form: &mut Form, spec: &str, keys: &Keys| {
            let key = event(spec);
            activation_key(
                form,
                key,
                KeyChord::from_event(key),
                keys,
                views::ATTACH_FORM,
            )
        };
        let outcome = key(&mut form, "space", compiled);
        assert_eq!(outcome, FieldOutcome::Consumed);
        assert_eq!(form.activation, Activation::Glob);
        let keys =
            crate::keys::load_str("version = 2\n[choice]\ntoggle = \"ctrl-t\"\n").expect("loads");
        let outcome = key(&mut form, "ctrl-t", &keys);
        assert_eq!(outcome, FieldOutcome::Consumed);
        assert_eq!(form.activation, Activation::Off);
        let outcome = key(&mut form, "space", &keys);
        assert_eq!(outcome, FieldOutcome::Pass, "Space is no toggle now");
        assert_eq!(form.activation, Activation::Off);
        // RV1 H2 (repair 1): the body's label names the toggle in force too.
        assert_eq!(activation_label(compiled), "  (Space cycles)");
        assert_eq!(activation_label(&keys), "  (Ctrl+t cycles)");
        // RV1 H2: the form's hint names the toggle in force.
        let hint = |keys: &Keys| keys.hint(views::ATTACH_FORM, FORM_HINT);
        assert!(
            hint(compiled).contains(" \u{b7} Space activation \u{b7} "),
            "{}",
            hint(compiled)
        );
        assert!(
            hint(&keys).contains(" \u{b7} Ctrl+t activation \u{b7} "),
            "{}",
            hint(&keys)
        );
        assert!(!hint(&keys).contains("Space"), "{}", hint(&keys));
        for (spec, expected) in [
            ("enter", FieldOutcome::Submit),
            ("esc", FieldOutcome::Cancel),
            ("ctrl-r", FieldOutcome::Pass),
            ("x", FieldOutcome::Pass),
        ] {
            let outcome = key(&mut form, spec, compiled);
            assert_eq!(outcome, expected, "{spec}");
        }
    }

    /// MOD-115 M2 RV1 M (repair 1): the activation resolves `choice.toggle` from the chord
    /// pressed, so a rebound `[field]` chord the shell delivered as the canonical key never
    /// cycles it: with `field.home` on `ctrl-a` and `choice.toggle` on `home`, `ctrl-a` arrives
    /// as `Home` and passes, while a pressed `Home` cycles.
    #[test]
    fn a_translated_field_chord_never_cycles_the_activation() {
        let keys = crate::keys::load_str(
            "version = 2\n[choice]\ntoggle = [\"home\"]\n[field]\nhome = [\"ctrl-a\"]\n",
        )
        .expect("the keys load");
        let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
        let mut form = activation_form(Activation::Always);
        let outcome = activation_key(
            &mut form,
            event("home"),
            chord("ctrl-a"),
            &keys,
            views::ATTACH_FORM,
        );
        assert_eq!(outcome, FieldOutcome::Pass, "`ctrl-a` is the text field's");
        assert_eq!(form.activation, Activation::Always);
        let outcome = activation_key(
            &mut form,
            event("home"),
            chord("home"),
            &keys,
            views::ATTACH_FORM,
        );
        assert_eq!(outcome, FieldOutcome::Consumed, "a pressed `Home` cycles");
        assert_eq!(form.activation, Activation::Glob);
    }

    /// A ZWJ family: one cluster of five code points, 2 cells.
    const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";

    /// MOD-60 D1: the label is fitted in cells, so a wide label never pushes the summary right.
    #[test]
    fn a_wide_label_keeps_the_summary_in_its_column() {
        for label in [
            "a".repeat(40),
            "\u{6f22}".repeat(20),
            "\u{6f22}".repeat(5),
            FAMILY.repeat(3),
        ] {
            let row = row_text('*', &label, "S");
            let before = row.strip_suffix('S').expect("the summary ends the row");
            assert_eq!(
                cell_width(before),
                2 + LABEL_WIDTH + 1,
                "{row:?} for {label:?}"
            );
        }
    }

    // ---- MOD-115 M4 L-skills: the pane on the kit ----------------------------------------------

    /// The pane over an empty scope (only the `global` row), its form open on `form`, drawn at
    /// 100 x 20 in `theme`, as the buffer and its rows.
    fn drawn_form(form: Form, theme: &crate::ui::Theme) -> (ratatui::buffer::Buffer, Vec<String>) {
        let BindingRef::Skill(skill) = form.key.target else {
            panic!("a skill key");
        };
        drawn(AttachMode::Form(form), skill, &no_projects(), theme)
    }

    /// A snapshot with an empty library and no project: the pane shows only the `global` row.
    fn no_projects() -> SkillsSnapshot {
        SkillsSnapshot {
            mcp_servers: Vec::new(),
            skills: Vec::new(),
            commands: Vec::new(),
            env_presets: Vec::new(),
            global: Vec::new(),
            workspaces: Vec::new(),
            projects: Vec::new(),
            bundles: crate::skills::BundleSnapshot::default(),
        }
    }

    /// The pane for `skill` in `mode` over `snapshot` and the Graphics workspace, drawn at
    /// 100 x 20 in `theme`, as the buffer and its rows.
    fn drawn(
        mode: AttachMode,
        skill: SkillId,
        snapshot: &SkillsSnapshot,
        theme: &crate::ui::Theme,
    ) -> (ratatui::buffer::Buffer, Vec<String>) {
        use crate::app::{Emit, TopBarState};
        use crate::store_worker::Origin;
        use crate::ui::tabs::SkillsTab;
        use htui_core::fixtures::ids;
        use htui_core::model::Scope;
        let scope = Scope {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_ids: snapshot
                .projects
                .iter()
                .map(|entry| entry.project)
                .collect(),
        };
        let (top_bar, emit) = (TopBarState::default(), Emit::default());
        let ctx = Ctx::new(
            &scope,
            &[],
            &top_bar,
            Keys::compiled(),
            theme,
            Origin::Tab(SkillsTab::ID),
            &emit,
        );
        let pane = AttachPane {
            target: BindingRef::Skill(skill),
            cursor: 0,
            mode,
        };
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).expect("terminal");
        terminal
            .draw(|frame| pane.render(frame, frame.area(), snapshot, &ctx))
            .expect("the frame draws");
        let buffer = terminal.backend().buffer().clone();
        let rows = (0..20)
            .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        (buffer, rows)
    }

    /// Whether `cell` is in the selection band of `theme` (MOD-85): `selected`'s colours and
    /// modifiers, which neither theme leaves empty.
    fn banded(cell: &ratatui::buffer::Cell, theme: &crate::ui::Theme) -> bool {
        let band = theme.selected;
        assert_ne!(band, ratatui::style::Style::new(), "a band that shows");
        band.fg.is_none_or(|fg| cell.fg == fg)
            && band.bg.is_none_or(|bg| cell.bg == bg)
            && cell.modifier.contains(band.add_modifier)
    }

    /// Both themes the MOD-85 decisions are pinned in: colour and monochrome.
    fn both_themes() -> [crate::ui::Theme; 2] {
        [crate::ui::Theme::default(), crate::ui::Theme::monochrome()]
    }

    /// The first row of `rows` holding `text`, as a buffer row.
    fn row_of(rows: &[String], text: &str) -> u16 {
        let y = rows
            .iter()
            .position(|row| row.contains(text))
            .unwrap_or_else(|| panic!("no row holds {text:?}: {rows:#?}"));
        u16::try_from(y).expect("a short frame")
    }

    /// MOD-115 M4 E5, MOD-85: the focused activation is marked by the form's gutter and band
    /// (legible without colour), not by `selected` on its word alone; the word is `kit::label`'s
    /// and the key that cycles it stays beside it. In colour and in monochrome.
    #[test]
    fn the_activation_is_marked_by_the_form_gutter_and_band() {
        for theme in both_themes() {
            let (buffer, rows) = drawn_form(activation_form(Activation::Glob), &theme);
            let y = row_of(&rows, "activation");
            assert_eq!(buffer[(1, y)].symbol(), list::GUTTER, "{rows:#?}");
            assert!(
                banded(&buffer[(2, y)], &theme),
                "the label is banded too: {rows:#?}"
            );
            assert!(banded(&buffer[(60, y)], &theme), "the band runs on");
            let row = &rows[usize::from(y)];
            assert!(
                row.contains("\u{2039} by glob \u{203a}  (Space cycles)"),
                "{row}"
            );
            let pin = row_of(&rows, "pin ");
            assert_eq!(
                buffer[(1, pin)].symbol(),
                " ",
                "only the focused row is marked"
            );
            assert!(!banded(&buffer[(2, pin)], &theme), "nor banded");
            assert!(
                rows.iter().any(|row| row.contains(GLOB_HELP)),
                "the any-repo rule: {rows:#?}"
            );
        }
    }

    /// MOD-115 M4 E5, MOD-85: the attachment rows' cursor is `kit::list`'s gutter and a band
    /// across the row, not `selected` on its text alone; the other rows carry neither. In colour
    /// and in monochrome.
    #[test]
    fn the_attachment_cursor_is_the_gutter_and_band() {
        let project = htui_core::fixtures::ids::PROJECT_VULKAN;
        let snapshot = SkillsSnapshot {
            mcp_servers: Vec::new(),
            projects: vec![ProjectSkills {
                project,
                bindings: Vec::new(),
                item_kinds: Vec::new(),
                graphs: Vec::new(),
                repos: vec!["app".to_owned()],
                unrooted: Vec::new(),
            }],
            ..no_projects()
        };
        for theme in both_themes() {
            let (buffer, rows) = drawn(AttachMode::Browse, SkillId::new(), &snapshot, &theme);
            let global = row_of(&rows, "global");
            assert_eq!(buffer[(1, global)].symbol(), list::GUTTER, "{rows:#?}");
            for x in [2, 10, 60, 97] {
                assert!(banded(&buffer[(x, global)], &theme), "x {x}: {rows:#?}");
            }
            let below = global + 1;
            assert_eq!(buffer[(1, below)].symbol(), " ", "{rows:#?}");
            assert!(!banded(&buffer[(10, below)], &theme), "{rows:#?}");
        }
    }

    /// MOD-115 M4 E5, MOD-85: the repo picker's cursor is `kit::list`'s gutter and band, and the
    /// picker is the focused pane under the rows. In colour and in monochrome.
    #[test]
    fn the_repo_picker_cursor_is_the_gutter_and_band() {
        let project = htui_core::fixtures::ids::PROJECT_VULKAN;
        let snapshot = SkillsSnapshot {
            mcp_servers: Vec::new(),
            projects: vec![ProjectSkills {
                project,
                bindings: Vec::new(),
                item_kinds: Vec::new(),
                graphs: Vec::new(),
                repos: vec!["app".to_owned(), "core".to_owned()],
                unrooted: Vec::new(),
            }],
            ..no_projects()
        };
        for theme in both_themes() {
            let mut form = activation_form(Activation::Glob);
            form.key.project = Some(project);
            let BindingRef::Skill(skill) = form.key.target else {
                panic!("a skill key");
            };
            let mode = AttachMode::Picker { form, cursor: 1 };
            let (buffer, rows) = drawn(mode, skill, &snapshot, &theme);
            let top = row_of(&rows, "repos of ");
            let core = row_of(&rows, "\u{2502}\u{258c}core");
            assert!(core > top, "the picker's rows: {rows:#?}");
            assert_eq!(buffer[(1, core)].symbol(), list::GUTTER, "{rows:#?}");
            for x in [2, 10, 60] {
                assert!(banded(&buffer[(x, core)], &theme), "x {x}: {rows:#?}");
            }
            let app = core - 1;
            assert!(rows[usize::from(app)].contains("app"), "{rows:#?}");
            assert_eq!(buffer[(1, app)].symbol(), " ", "{rows:#?}");
            assert!(!banded(&buffer[(2, app)], &theme), "{rows:#?}");
        }
    }

    /// MOD-115 M4 C4: with the form open it holds the keyboard: it is the focused pane, with the
    /// form's keys on its border; the rows above it are not, and carry the view chips.
    #[test]
    fn the_open_form_is_the_focused_pane() {
        let theme = crate::ui::Theme::default();
        let (buffer, rows) = drawn_form(activation_form(Activation::Always), &theme);
        let form_top = rows
            .iter()
            .position(|row| row.contains("attach "))
            .expect("the form's title");
        let accent = theme.tab_accent("skills");
        assert_eq!(
            Some(buffer[(0, u16::try_from(form_top).expect("short"))].fg),
            accent.fg
        );
        assert_eq!(Some(buffer[(0, 0)].fg), theme.border_faint.fg, "{rows:#?}");
        assert!(rows[0].contains(" Skills "), "the view chips: {rows:#?}");
        assert!(rows[19].contains("Ctrl+s save"), "{rows:#?}");
    }

    // ---- MOD-127 M1 T4: the workspace and item-kind levels ------------------------------------

    /// One item kind of `project`, named `prefix`.
    fn kind_of(project: ProjectId, prefix: &str) -> htui_core::model::ItemKind {
        htui_core::model::ItemKind {
            id: ItemKindId::new(),
            project_id: project,
            prefix: prefix.to_owned(),
            name: prefix.to_lowercase(),
            description: String::new(),
            default_graph_id: htui_core::model::StepGraphId::new(),
            position: 0,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    /// The Graphics workspace with one project holding one item kind, `MOD`, and no graph.
    fn with_levels() -> (SkillsSnapshot, ItemKindId) {
        use htui_core::fixtures::ids;
        let kind = kind_of(ids::PROJECT_VULKAN, "MOD");
        let id = kind.id;
        let snapshot = SkillsSnapshot {
            mcp_servers: Vec::new(),
            workspaces: vec![WorkspaceSkills {
                workspace: ids::WORKSPACE_GRAPHICS,
                name: "Graphics".to_owned(),
                bindings: Vec::new(),
            }],
            projects: vec![ProjectSkills {
                project: ids::PROJECT_VULKAN,
                bindings: Vec::new(),
                item_kinds: vec![kind],
                graphs: Vec::new(),
                repos: Vec::new(),
                unrooted: Vec::new(),
            }],
            ..no_projects()
        };
        (snapshot, id)
    }

    /// Runs `f` over a context in the Graphics workspace.
    fn in_graphics<R>(f: impl FnOnce(&Ctx<'_>) -> R) -> R {
        use crate::app::{Emit, TopBarState};
        use crate::store_worker::Origin;
        use crate::ui::tabs::SkillsTab;
        use htui_core::fixtures::ids;
        let scope = htui_core::model::Scope {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_ids: vec![ids::PROJECT_VULKAN],
        };
        let theme = crate::ui::Theme::default();
        let (top_bar, emit) = (TopBarState::default(), Emit::default());
        let ctx = Ctx::new(
            &scope,
            &[],
            &top_bar,
            Keys::compiled(),
            &theme,
            Origin::Tab(SkillsTab::ID),
            &emit,
        );
        f(&ctx)
    }

    /// Opens the form over `row` and saves it unchanged: the key the write goes under.
    fn saved_key(pane: &mut AttachPane, row: ARow, snapshot: &SkillsSnapshot) -> BindingKey {
        in_graphics(|ctx| {
            let rows = rows(snapshot);
            pane.cursor = rows
                .iter()
                .position(|r| *r == row)
                .expect("the row is listed");
            pane.choose(&rows, snapshot, ctx);
            let AttachMode::Form(form) = std::mem::take(&mut pane.mode) else {
                panic!("the form opened");
            };
            let AttachOutcome::Save { request, .. } = pane.save(form, ctx) else {
                panic!("a save");
            };
            let StoreRequest::SetSkillBinding { key, expected, .. } = *request else {
                panic!("a set_skill_binding");
            };
            assert_eq!(expected, None, "an attach");
            key
        })
    }

    /// MOD-127 D1: the rows run `global`, the workspace, then per project its row, its item
    /// kinds and its phases: specificity order.
    #[tokio::test]
    async fn rows_list_in_specificity_order() {
        use htui_core::fixtures::ids;
        use htui_core::store::{MemStore, WriteStore as _};
        let (mut snapshot, kind) = with_levels();
        let store = MemStore::demo();
        let graph = store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect("graphs")
            .into_iter()
            .find(|graph| !graph.is_override)
            .expect("a demo graph");
        let phases = store.phases(graph.id).await.expect("phases");
        assert!(!phases.is_empty(), "the demo graph has phases");
        let count = phases.len();
        snapshot.projects[0].graphs.push((graph, phases));
        let mut expected = vec![
            ARow::Global,
            ARow::Workspace(ids::WORKSPACE_GRAPHICS),
            ARow::Project { p: 0 },
            ARow::ItemKind(ids::PROJECT_VULKAN, kind),
        ];
        expected.extend((0..count).map(|i| ARow::Phase { p: 0, g: 0, i }));
        assert_eq!(rows(&snapshot), expected);
    }

    /// MOD-127 D2: the workspace row writes `(workspace)` and nothing else.
    #[test]
    fn attach_at_workspace_level() {
        use htui_core::fixtures::ids;
        let (snapshot, _) = with_levels();
        let skill = SkillId::new();
        let mut pane = AttachPane {
            target: BindingRef::Skill(skill),
            cursor: 0,
            mode: AttachMode::Browse,
        };
        let key = saved_key(
            &mut pane,
            ARow::Workspace(ids::WORKSPACE_GRAPHICS),
            &snapshot,
        );
        assert_eq!(key, BindingKey::workspace(skill, ids::WORKSPACE_GRAPHICS));
        assert_eq!(key.level(), BindingLevel::Workspace);
        in_graphics(|ctx| {
            assert_eq!(
                target(ARow::Workspace(ids::WORKSPACE_GRAPHICS), &snapshot, ctx),
                "workspace Graphics"
            );
        });
    }

    /// MOD-127 D2: the item-kind row writes `(project, item_kind)`.
    #[test]
    fn attach_at_item_kind_level() {
        use htui_core::fixtures::ids;
        let (snapshot, kind) = with_levels();
        let skill = SkillId::new();
        let mut pane = AttachPane {
            target: BindingRef::Skill(skill),
            cursor: 0,
            mode: AttachMode::Browse,
        };
        let row = ARow::ItemKind(ids::PROJECT_VULKAN, kind);
        let key = saved_key(&mut pane, row, &snapshot);
        assert_eq!(key, BindingKey::item_kind(skill, ids::PROJECT_VULKAN, kind));
        assert_eq!(key.level(), BindingLevel::ItemKind);
        in_graphics(|ctx| {
            assert_eq!(
                target(row, &snapshot, ctx),
                format!("{} item kind MOD", slug(ctx, ids::PROJECT_VULKAN))
            );
        });
    }
}
