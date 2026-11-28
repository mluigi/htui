//! The Skills view of the Skills tab (MOD-9 milestone 3, plan D82; blueprint D98-D100): the skill
//! library, any version's body or a line diff between two versions, a token estimate, an editor
//! that appends a version, create and rename, and the attachments pane (`attach`).
//!
//! Every read and write goes through `StoreRequest` (`R-NF-3`): the view holds no store handle and
//! no `UserId`, renders from the last [`SkillsSnapshot`] and never patches a row into it. A write
//! **lands on its own reply** (MOD-59): only a `SkillWritten` naming the write in flight closes
//! the draft; a plain `Skills` read never does, so a read served ahead of the write leaves the
//! draft, the token and `busy` alone. A `SkillsStale` keeps the draft and moves the token to the
//! row as it is now.
//!
//! The token a version save carries is the head when the editor opened, not the version shown:
//! editing v1 while v2 is head saves v3 (milestone 1's OQ-5, as the Templates view).
//!
//! The estimate is the skill's own block as the assembler renders it, without the section frame it
//! shares with the other skills (D99, F-I): what adding this skill to a prompt costs.
//!
//! Milestone 4 adds the import (import plan D102, `.claude/plans/mod-9-skill-import.plan.md`): `I`
//! opens a one-line path form, `Enter` sends `ImportSkills` and returns to Browse while the worker
//! walks, and the reply either says the counts in the notice or, when a file was refused or
//! skipped, opens a per-file report.

use core::cell::Cell;

use chrono::{DateTime, Utc};
use htui_core::model::skill::validate_name;
use htui_core::model::{
    Activation, BindingChange, BindingKind, BindingLevel, BoundSkill, SkillId, SkillPatch,
    SkillVersion,
};
use htui_core::prompt::edit_help::HelpTarget;
use htui_core::prompt::{TokenEstimator, render};
use htui_core::store::{invalid_skill_name, skill_body_refusal};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::agent_help::{AgentHelp, HelpOutcome, Report, accepted};
use super::attach::{AttachOutcome, AttachPane};
use super::{
    Detail, DetailPane, framed, holder, joined, render_detail, view_chips, view_chips_if_room,
};
use crate::app::{Action, Ctx, Handled};
use crate::editor::{ExternalEdit, ExternalEditOutcome, NO_CHANGES, WAIT_FLAG, edited};
use crate::keys::translate::FieldEvent;
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::skill_import::ImportOutcome;
use crate::skills::{READ_NAME, REQUEST_NAMES, SkillEntry, SkillWrite, SkillsSnapshot, StaleWhat};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::templates::TemplateBody;
use crate::ui::cells;
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{Field, Form, Value};
use crate::ui::kit::list::{self, GUTTER, Row, RowKind, ellipsize, selection_band};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::{Focus, Pane as KitPane, capture_area};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::shell::{ListSize, PaneId, TabLayout};
use crate::ui::{FieldOutcome, TextArea, TextField, diff};
use crossterm::event::KeyEvent;

/// How many rows the notice may wrap to before it is cut; one when it fits.
pub(super) const NOTICE_LINES: usize = 2;

/// The `StoreRequest::ImportSkills` name: what `busy` holds while a walk is in flight. The slice
/// index rather than a literal, so the two cannot drift (`request_names_match_the_name_arms`).
const IMPORT_NAME: &str = REQUEST_NAMES[5];

/// The list's width, borders included: two spaces, the name fitted to [`NAME_WIDTH`] cells, ` v`
/// and a head of up to three digits make 29 cells.
const LIST_WIDTH: u16 = 32;

/// The Skills tab's default layout (MOD-115 M2 D2, blueprint D-3), the Library's and the
/// Templates view's alike: a [`LIST_WIDTH`]-cell list beside the pane, as
/// `[Length(32), Min(1)]` split them before the shell kept layouts. Cells, not a percentage:
/// none reproduces 32 cells at every width.
pub(super) const LAYOUT: TabLayout = TabLayout {
    list: ListSize::Cells(LIST_WIDTH),
    ..TabLayout::DEFAULT
};

/// A library row's name field, in cells: a name is fitted to it with `cells::fit`.
const NAME_WIDTH: usize = 22;

/// The pane before the first reply.
const NOT_READ: &str = "skills not read yet";

/// [`NOT_READ`]'s next step (MOD-115 M4 E5).
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// The pane after a refused read, before the message.
const UNAVAILABLE: &str = "skills unavailable";

/// The pane with no skill under the cursor (an empty library).
const SELECT_A_SKILL: &str = "select a skill";

/// [`SELECT_A_SKILL`]'s next step in an empty library, through `LIBRARY_BROWSE`.
const EMPTY_LIBRARY_HINT: HintSpec = &[
    Hint::One(Act::New, "creates one"),
    Hint::One(Act::LibraryImport, "imports some"),
];

/// [`EMPTY_LIBRARY_HINT`] with every key unbound.
const EMPTY_LIBRARY_NEXT: &str = "a new or imported skill shows here";

/// [`SELECT_A_SKILL`]'s next step on a skill with no version yet, through `LIBRARY_BROWSE`.
const NO_VERSION_HINT: HintSpec = &[Hint::One(Act::Edit, "writes its first version")];

/// [`NO_VERSION_HINT`] with the key unbound.
const NO_VERSION_NEXT: &str = "its first version shows here";

/// The import form's help, under its path field.
const IMPORT_HELP: &str = "a SKILL.md or rules file, or a directory: its */SKILL.md, and the \
                           *.md / *.mdc of a rules directory";

/// `Esc` over a modified draft, the first time.
const UNSAVED: &str = "unsaved changes \u{2014} Esc again discards";

/// A write went out.
pub(super) const SAVING: &str = "saving\u{2026}";

/// A `SkillsStale` for a skill the library no longer holds.
const SKILL_GONE: &str = "the skill is gone";

/// A rename over a row that changed since the form opened. `save` is `FormSave`'s label through
/// `LIBRARY_INFO` (MOD-67 M6 D4); with none bound the clause goes.
fn skill_changed_elsewhere(save: Option<&str>) -> String {
    let kept = "changed elsewhere since you opened it \u{2014} your text is kept";
    match save {
        Some(save) => format!("{kept}; {save} saves it over the new row"),
        None => kept.to_owned(),
    }
}

/// An attachment save over a row that changed since the form opened. `save` is `FormSave`'s
/// label through `ATTACH_FORM` (MOD-67 M6 D4); with none bound the clause goes.
fn binding_changed_elsewhere(save: Option<&str>) -> String {
    let kept = "this attachment changed elsewhere \u{2014} your form is kept";
    match save {
        Some(save) => format!("{kept}; {save} saves over it"),
        None => kept.to_owned(),
    }
}

/// A detach over a row that changed or went since the question was asked: nothing was detached,
/// and the pane shows the row as it is now.
const DETACH_CHANGED_ELSEWHERE: &str = "this attachment changed elsewhere \u{2014} nothing was \
                                        detached; its row shows it as it is now";

/// Every Browse key, the shell's activity pane's hint ([`key_hint`](LibraryView::key_hint), M4
/// C8); the list and the body show their own ([`LIST_HINT`], [`DETAIL_HINT`]). 96 cells with the
/// defaults: `j/k` carries no word, and `r reload` is
/// left out, so the row fits 100 columns with its ` \u{b7} ` separators; MOD-67 M4). `I import`
/// took the room `h/l view` had: the view chips name both views (MOD-115 M4 E5).
const BROWSE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::Pair(Act::SkillsPrevVersion, Act::SkillsNextVersion, "version"),
    Hint::One(Act::SkillsBase, "base"),
    Hint::One(Act::SkillsDiff, "diff"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::SkillsEditExternally, "$EDITOR"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::LibraryImport, "import"),
    Hint::One(Act::LibraryInfo, "info"),
    Hint::One(Act::LibraryAttach, "attach"),
];

/// The list pane's keys while browsing (MOD-115 M4 E5, Q2: a pane shows its own keys): the
/// list's motion, as every list's hint leads with it, then a new skill and the import, the
/// Browse row's keys before the port that are not the shown skill's; 22 of its 28 cells. The
/// view switch is the chips' (L-skills repair 1: the Browse row never had the room for it).
const LIST_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::One(Act::New, "new"),
    Hint::One(Act::LibraryImport, "import"),
];

/// The body pane's keys while browsing (MOD-115 M4 E5): the shown skill's, the version and the
/// diff first; [`BROWSE_HINT`] is all of them, on the shell's activity pane.
const DETAIL_HINT: HintSpec = &[
    Hint::Pair(Act::SkillsPrevVersion, Act::SkillsNextVersion, "version"),
    Hint::One(Act::SkillsBase, "base"),
    Hint::One(Act::SkillsDiff, "diff"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::LibraryInfo, "info"),
    Hint::One(Act::LibraryAttach, "attach"),
    Hint::One(Act::SkillsEditExternally, "$EDITOR"),
];

/// The pane's keys while its lines overflow it, through `LIBRARY_BROWSE` whatever the mode:
/// they close the detail pane's hints when it is focused, after the view's own keys, so they are
/// the first a narrow pane drops (MOD-115 M4 E5, T3; MOD-82 carried: no key literal in a title).
pub(super) const SCROLL_HINT: HintSpec = &[
    Hint::Pair(Act::PaneScrollDown, Act::PaneScrollUp, "scroll"),
    Hint::Pair(Act::PanePageUp, Act::PanePageDown, "page"),
];

/// The hint row while naming or describing a new skill, through `LIBRARY_PROMPT`: the field's
/// `field.submit` names its key in force (MOD-115 M4 MD-A); `Esc` is never rebound (M2 MD7).
const NAMING_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "next"),
    Hint::Text("Esc cancel"),
];

/// The hint row on the rename form (`Esc` is the field's).
const INFO_HINT: HintSpec = &[
    Hint::One(Act::FormNextField, "field"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The hint row in the editor, before the cursor's `L{line}:C{col}` (`Esc` is the area's). Save
/// and the way out lead, as in the Templates editor (MOD-115 M4 RV3-L3): a narrow pane drops the
/// keys whole from the end (`kit::pane::fit_hints`), so `Esc cancel` is the last it gives up.
const EDIT_HINT: HintSpec = &[
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
    Hint::One(Act::SkillsAskAgent, "ask agent"),
    Hint::One(Act::FormExternalEditor, "$EDITOR"),
];

/// The hint row while a `Ctrl+E` handoff holds the draft: `$EDITOR` has the keys.
const HANDED_OFF_HINT: HintSpec = &[Hint::Text("the draft is in $EDITOR")];

/// `Ctrl+G` with no project in the workspace (MOD-55 P7): a help turn is a chat run, and a run
/// belongs to a project.
const NO_PROJECT: &str = "no project in this workspace \u{2014} agent help records its run in one";

/// The hint row on the import form, through `LIBRARY_PROMPT`: `field.submit` in force (MOD-115
/// M4 MD-A), and the field's `Esc`.
const IMPORT_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "import"),
    Hint::Text("Esc cancel"),
];

/// The hint row on the import report.
const REPORT_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// An import went out.
const IMPORTING: &str = "importing\u{2026}";

/// `Enter` on an empty path.
const ENTER_A_PATH: &str = "type a path to a SKILL.md file or a directory";

/// An import that found nothing to import.
const NOTHING_IMPORTED: &str = "nothing to import at that path";

/// `SkillsStale` over an open editor: the Templates view's sentence (`templates.rs`). `save` is
/// `FormSave`'s label through `LIBRARY_EDITOR` (MOD-67 M6 D4); with none bound the sentence says
/// what saving writes.
fn version_changed_elsewhere(head: i32, save: Option<&str>) -> String {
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

/// A key while a write is in flight: one at a time (`settings/prompt.rs`' rule).
pub(super) fn in_flight(busy: &str) -> String {
    format!("`{busy}` is still in flight")
}

/// MOD-59 D5: a write that applied although its re-read failed. It landed; the view still draws
/// what it held, and `reload` (`Reload`'s label through `LIBRARY_BROWSE`, MOD-67 M6 D4) reads
/// again; with none bound the clause goes.
pub(super) fn landed_unread(landed: &str, why: &str, reload: Option<&str>) -> String {
    match reload {
        Some(reload) => format!("{landed} \u{2014} the re-read failed, {reload} reloads: {why}"),
        None => format!("{landed} \u{2014} the re-read failed: {why}"),
    }
}

/// D99 (F-I): the estimate of one skill's block as `render::skills` writes it, `version` and
/// `body` as given; without the `<section name="skills">` frame the assembler adds once for all
/// skills.
fn estimate(name: &str, version: i32, body: &str) -> i64 {
    render::skills(&[BoundSkill {
        skill_id: SkillId::default(),
        name: name.to_owned(),
        version: Some(version),
        position: 0,
        body: body.to_owned(),
        level: BindingLevel::Global,
        activation: Activation::Always,
        globs: Vec::new(),
    }])
    .map_or(0, |rendered| {
        TokenEstimator::DEFAULT.estimate(&rendered.content)
    })
}

/// The Skills view: the library, one skill's body or diff, the editor, and the attachments pane.
/// Holds no store handle and no `UserId` (`R-NF-3`); renders from the last `SkillsSnapshot`.
#[derive(Debug, Default)]
pub(super) struct LibraryView {
    /// The last read, or `None` before the first reply.
    snapshot: Option<SkillsSnapshot>,
    /// `Some(message)` after a refused `READ_NAME`: the pane says so instead of a stale library.
    unavailable: Option<String>,
    /// The highlighted skill, an index into `snapshot.skills`.
    cursor: usize,
    /// The version shown; `None` is the head.
    shown: Option<i32>,
    /// What `d` diffs against, once `b` chose it; `None` is the shown version's predecessor.
    base: Option<i32>,
    /// Which pane Browse shows.
    pane: Pane,
    /// The pane's first drawn row. Back to the top whenever the pane shows something else.
    scroll: Scroll,
    /// The pane's rows at the last draw, what `scroll` clamps against. A `Cell` because the count
    /// is known only in `render(&self)`.
    pane_rows: Cell<usize>,
    /// Browsing, naming, renaming, or editing.
    mode: Mode,
    /// The attachments pane, while open (D83).
    attach: Option<AttachPane>,
    /// The write in flight, by `StoreRequest::name`: one at a time, because the staleness index
    /// keeps only the newest request of a kind.
    busy: Option<&'static str>,
    /// What the write in flight carries, for the landing (D98).
    sent: Option<Sent>,
    /// The last outcome, on the view's last rows.
    notice: Option<Notice>,
    /// What `E`/`Ctrl+E` asked `$EDITOR` for, until `on_external_edit`.
    external: Option<Pending>,
    /// The editor's last drawn height: what `PageUp`/`PageDown` move by.
    page: Cell<u16>,
}

/// The right-hand pane in Browse.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Pane {
    /// The shown version's description and body.
    #[default]
    Body,
    /// The diff from the base to the shown version.
    Diff,
}

/// What the keys are doing.
#[derive(Debug, Default)]
enum Mode {
    /// Moving through the library.
    #[default]
    Browse,
    /// `n`, step 1: the new skill's name.
    Naming {
        /// The name.
        field: TextField,
    },
    /// `n`, step 2: its description (may be empty).
    Describing {
        /// The name step 1 accepted.
        name: String,
        /// The description.
        field: TextField,
    },
    /// `i`: rename and re-describe.
    Info(InfoForm),
    /// `e`, `n`'s step 3, or an `$EDITOR` return.
    Editing(Editor),
    /// `I`: the path to import. One field, because one line is one path — a path may contain a
    /// space, and nothing here splits on one (import plan OQ-24).
    ImportPath {
        /// The path, exactly as typed.
        field: TextField,
    },
    /// The answer to an import, one row per file in the order the files were named or found.
    ///
    /// **Opened only when something was refused or skipped** (import plan D102). A clean import
    /// says so in the notice instead, because a report the reader must dismiss to learn that
    /// nothing went wrong is a report most people learn to dismiss.
    Report {
        /// Every outcome, in order.
        outcomes: Vec<ImportOutcome>,
        /// The highlighted row.
        cursor: usize,
    },
}

/// The rename form. Its `updated_at` is the compare-and-set token (D76).
#[derive(Debug)]
struct InfoForm {
    /// Which skill.
    skill: SkillId,
    /// `skill.updated_at` when the form opened, or as a `SkillsStale` last showed it.
    token: DateTime<Utc>,
    /// The name.
    name: TextField,
    /// The description.
    description: TextField,
    /// `0`: the name; `1`: the description.
    focus: usize,
}

/// What an open editor saves.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// `n`: the skill and its v1 (`CreateSkill`).
    New {
        /// The name step 1 accepted.
        name: String,
        /// The description step 2 took.
        description: String,
    },
    /// `e`: a new version of a skill (`SaveSkillVersion`).
    Version {
        /// Which skill.
        skill: SkillId,
        /// Its name, for the title and the estimate.
        name: String,
    },
}

impl Target {
    /// The skill's name.
    fn name(&self) -> &str {
        match self {
            Self::New { name, .. } | Self::Version { name, .. } => name,
        }
    }
}

/// An open editor. Never `Debug`s a body.
struct Editor {
    /// What `Ctrl+S` writes.
    target: Target,
    /// The head when the editor opened: the compare-and-set token (`0` for a new skill, D89).
    token: i32,
    /// The version the draft started from, for the title (`None`: a new skill).
    from: Option<i32>,
    /// The draft.
    area: TextArea,
    /// The text the draft started from: `Esc` asks only when the draft differs.
    original: String,
    /// `Esc` warned about unsaved changes; the next one discards.
    esc_armed: bool,
    /// MOD-55: the agent help, while open; the draft is locked under it. Boxed: it would
    /// otherwise set the size of every [`Mode`].
    help: Option<Box<AgentHelp>>,
}

impl Editor {
    /// An editor over `text` (line ends normalised by `TextArea::with_text`), cursor at byte 0.
    fn new(target: Target, token: i32, from: Option<i32>, text: &str) -> Self {
        let area = TextArea::with_text(text);
        Self {
            target,
            token,
            from,
            original: area.text().to_owned(),
            area,
            esc_armed: false,
            help: None,
        }
    }

    /// The version a save writes.
    fn saves(&self) -> i32 {
        self.token + 1
    }
}

/// Lengths, never the text: `original` is a body, as the draft is (`TextArea`'s rule).
impl core::fmt::Debug for Editor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Editor")
            .field("target", &self.target)
            .field("token", &self.token)
            .field("from", &self.from)
            .field("area", &self.area)
            .field("original_len", &self.original.len())
            .field("esc_armed", &self.esc_armed)
            .field("help", &self.help)
            .finish()
    }
}

/// An `$EDITOR` handoff in flight: the editor the outcome opens, or returns to.
#[derive(Debug)]
struct Pending {
    /// The editor.
    editor: Editor,
    /// Whether the handoff came from the in-app editor (`Ctrl+E`) rather than from Browse (`E`).
    resume: bool,
}

/// The write in flight and what it carries (D98): the bodies the estimate and the "later edits
/// kept" rule compare with, and the attachment's change and name for the landing and the stale
/// sentence. Nothing else: which skill or row was written, its name and its new token are the
/// reply's outcome (MOD-59), never a search for what was sent. Custom `Debug`: body lengths only.
pub(super) enum Sent {
    /// `CreateSkill`.
    Create {
        /// Version 1's body.
        body: String,
    },
    /// `EditSkill`: the outcome names the skill and its name.
    Rename,
    /// `SaveSkillVersion`.
    Version {
        /// The body.
        body: String,
    },
    /// `SetSkillBinding`.
    Binding {
        /// Attach or detach.
        change: BindingChange,
        /// What the notice calls the row.
        target: String,
    },
}

impl core::fmt::Debug for Sent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Create { body } => f
                .debug_struct("Create")
                .field("body_len", &body.len())
                .finish(),
            Self::Rename => f.write_str("Rename"),
            Self::Version { body } => f
                .debug_struct("Version")
                .field("body_len", &body.len())
                .finish(),
            Self::Binding { change, target } => f
                .debug_struct("Binding")
                .field("change", change)
                .field("target", target)
                .finish(),
        }
    }
}

/// One line of report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Notice {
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

/// One report row: its sign, its text, and whether it is something the maintainer must act on.
///
/// The sign is the outcome's own verb — `+` written, `=` unchanged, `!` refused, `\u{b7}` left
/// alone — because a report is read down a column, and the word for each would be the same word
/// nine times over.
fn outcome_row(outcome: &ImportOutcome) -> (char, String, bool) {
    match outcome {
        ImportOutcome::Imported { name, version, .. }
        | ImportOutcome::Updated { name, version, .. } => {
            ('+', format!("{name} v{version}"), false)
        }
        ImportOutcome::Unchanged { name, path } => {
            ('=', format!("{name} \u{2014} unchanged ({path})"), false)
        }
        ImportOutcome::Refused { path, message } => {
            ('!', format!("{path} \u{2014} {message}"), true)
        }
        ImportOutcome::Skipped { path, reason } => {
            ('\u{b7}', format!("{path} \u{2014} {reason}"), true)
        }
    }
}

/// A prompt's key its field passed (MOD-67 M4 PA-2): `global.next_tab`/`prev_tab` pass, so the
/// shell switches tabs with the prompt kept; anything else is `modal_rest`'s through
/// `views::LIBRARY_PROMPT`.
fn prompt_rest(key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
    let chord = ctx.pressed(&key);
    match ctx.keys().actions(views::LIBRARY_PROMPT, chord).first() {
        Some(Act::NextTab | Act::PrevTab) => Handled::Pass,
        _ => modal_rest(views::LIBRARY_PROMPT, chord),
    }
}

impl LibraryView {
    /// The browse mode's stack, whatever mode the view is in (MOD-115 review).
    pub(super) const fn browse_stack() -> Stack<'static> {
        views::LIBRARY_BROWSE
    }

    /// The current mode's stack (MOD-67 M4 D4), always one: the attachments pane's while it is
    /// open, else an open agent help's, else the mode's. `SkillsTab::key_stack`, `on_key` and
    /// the hint read it.
    pub(super) fn key_stack(&self) -> Stack<'static> {
        if let Some(pane) = &self.attach {
            return pane.key_stack();
        }
        match &self.mode {
            Mode::Browse => views::LIBRARY_BROWSE,
            Mode::Naming { .. } | Mode::Describing { .. } | Mode::ImportPath { .. } => {
                views::LIBRARY_PROMPT
            }
            Mode::Info(_) => views::LIBRARY_INFO,
            Mode::Editing(editor) => match &editor.help {
                Some(help) => help.key_stack(),
                None => views::LIBRARY_EDITOR,
            },
            Mode::Report { .. } => views::LIBRARY_REPORT,
        }
    }

    /// Whether an editor, a prompt, the rename form, or the attachments pane's form, picker or
    /// question is taking every key (D100).
    pub(super) fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse | Mode::Report { .. })
            || self.attach.as_ref().is_some_and(AttachPane::captures_input)
    }

    /// A bracketed paste into the open prompt, form or editor (MOD-22 review M-1); `false` when
    /// nothing here is taking text.
    pub(super) fn on_paste(&mut self, text: &str) -> bool {
        if let Some(attach) = &mut self.attach {
            return attach.on_paste(text);
        }
        match &mut self.mode {
            Mode::Browse | Mode::Report { .. } => return false,
            Mode::Naming { field }
            | Mode::Describing { field, .. }
            | Mode::ImportPath { field } => {
                field.on_paste(text);
            }
            Mode::Info(form) => {
                let field = if form.focus == 0 {
                    &mut form.name
                } else {
                    &mut form.description
                };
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
                editor.esc_armed = false;
                self.notice = None;
            }
        }
        true
    }

    /// The scope changed: the library, the editor, the pane, the pending handoff and the write in
    /// flight all belong to the workspace that was left. The notice survives, as in the Templates
    /// view.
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
            Mode::Naming { .. } | Mode::Describing { .. } => self.on_naming_key(key, ctx),
            Mode::Info(_) => self.on_info_key(key, ctx),
            Mode::Editing(_) => self.on_editor_key(key, ctx),
            Mode::ImportPath { .. } => self.on_import_key(key, ctx),
            Mode::Report { .. } => self.on_report_key(key, ctx),
        }
    }

    /// A reply addressed to the Skills tab (§6.4).
    pub(super) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        // MOD-55: the open help sees every reply first (A-1: its per-state table is what makes a
        // stray frame harmless). Its frames match none of the arms below; an editor and the
        // attachments pane are never open together.
        if let Mode::Editing(editor) = &mut self.mode
            && let Some(help) = editor.help.as_mut()
        {
            let outcome = help.on_reply(reply, ctx);
            if outcome != HelpOutcome::Consumed {
                self.apply_help(outcome, ctx.keys());
            }
        }
        match reply {
            StoreReply::Skills(snapshot) => {
                if !in_scope(snapshot, ctx) {
                    return;
                }
                // A read never lands a write (MOD-59 D4): only the write's own reply does.
                self.snapshot = Some((**snapshot).clone());
                self.unavailable = None;
                self.clamp();
            }
            StoreReply::SkillWritten { snapshot, outcome } => match snapshot {
                Ok(snapshot) => {
                    if !in_scope(snapshot, ctx) {
                        return;
                    }
                    self.snapshot = Some((**snapshot).clone());
                    self.unavailable = None;
                    self.land(outcome, None, ctx.keys());
                    self.clamp();
                }
                // No snapshot to check the scope by: only the write in flight owns this reply, and
                // a scope change has already forgotten that (`on_scope_change`).
                Err(why)
                    if self.busy == Some(outcome.request_name())
                        && super::write_kind(outcome) == BindingKind::Skill =>
                {
                    if self.snapshot.is_none() {
                        self.unavailable = Some(why.clone());
                    }
                    self.land(outcome, Some(why), ctx.keys());
                }
                Err(_) => {}
            },
            StoreReply::SkillsStale { snapshot, what } => {
                if !in_scope(snapshot, ctx) {
                    return;
                }
                self.snapshot = Some((**snapshot).clone());
                self.unavailable = None;
                // A server's write shares `set_skill_binding`'s name: only a skill's own reply
                // frees what this view has in flight (MOD-127 M2 R3).
                if super::stale_kind(*what) == BindingKind::Skill && self.busy.take().is_some() {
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
            StoreReply::SkillImports(imports) => {
                if !in_scope(&imports.snapshot, ctx) {
                    return;
                }
                self.snapshot = Some(imports.snapshot.clone());
                self.unavailable = None;
                self.land_import(&imports.report);
                self.clamp();
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            // Only the write in flight: a refusal of one `on_scope_change` dropped must not free
            // the next (the Requirements tab's guard; MOD-59 review L8).
            StoreReply::Failed { request, message }
                if REQUEST_NAMES.contains(request) && self.busy == Some(*request) =>
            {
                self.refused(message);
            }
            // Every toolbox kind's attach shares `set_skill_binding`'s name: only a skill's
            // refusal frees what this view has in flight (MOD-127 M3 R2, L3).
            StoreReply::BindingFailed {
                kind: BindingKind::Skill,
                message,
            } if self.busy == Some(REQUEST_NAMES[4]) => self.refused(message),
            _ => {}
        }
    }

    /// A refused write leaves the draft, the form or the question's row as it was: nothing was
    /// written.
    fn refused(&mut self, message: &str) {
        self.busy = None;
        self.sent = None;
        self.notice = Some(Notice::Error(message.to_owned()));
    }

    /// The `$EDITOR` handoff came back. No handoff pending (the scope changed meanwhile, or the
    /// Templates view asked for it): ignored (D100).
    pub(super) fn on_external_edit(&mut self, outcome: ExternalEditOutcome, ctx: &mut Ctx<'_>) {
        let Some(Pending { mut editor, resume }) = self.external.take() else {
            return;
        };
        match outcome {
            ExternalEditOutcome::Edited(text) => {
                editor.area = TextArea::with_text(&text);
                editor.esc_armed = false;
                self.notice = Some(match skill_body_refusal(editor.area.text()) {
                    Some(sentence) => Notice::Error(sentence),
                    None => Notice::Info(edited(
                        ctx.keys()
                            .label(views::LIBRARY_EDITOR, Act::FormSave)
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
        // the version the next `Ctrl+S` writes.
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
        match (&self.attach, &self.snapshot, &self.mode, self.handed_off()) {
            (Some(pane), Some(snapshot), _, _) => pane.render(frame, content, snapshot, ctx),
            (_, _, Mode::Editing(editor), _) | (_, _, Mode::Browse, Some(editor)) => {
                self.render_editor(frame, content, editor, ctx);
            }
            (_, _, Mode::Report { outcomes, cursor }, _) => {
                self.render_report(frame, content, outcomes, *cursor, ctx);
            }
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

    /// The keys of the shown mode (MOD-67 M6 T2), drawn on the pane that holds the keyboard and,
    /// for Browse, on the shell's activity pane (MOD-115 M4 C4, C8), through
    /// [`key_stack`](Self::key_stack): the attachments pane's while it is open, an open agent
    /// help's, the editor's after the cursor's `L:C`, else the mode's.
    pub(super) fn key_hint(&self, keys: &Keys) -> String {
        match (&self.attach, &self.snapshot, &self.mode, self.handed_off()) {
            (Some(pane), Some(_), _, _) => pane.hint(keys),
            (_, _, Mode::Editing(editor), _) => match &editor.help {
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
            (_, _, Mode::Browse, Some(_)) => keys.hint(self.key_stack(), HANDED_OFF_HINT),
            (_, _, Mode::Report { .. }, _) => keys.hint(self.key_stack(), REPORT_HINT),
            (_, _, mode, _) => {
                let spec = match mode {
                    Mode::Naming { .. } | Mode::Describing { .. } => NAMING_HINT,
                    Mode::Info(_) => INFO_HINT,
                    Mode::ImportPath { .. } => IMPORT_HINT,
                    Mode::Browse | Mode::Editing(_) | Mode::Report { .. } => BROWSE_HINT,
                };
                keys.hint(self.key_stack(), spec)
            }
        }
    }

    // --- keys ----------------------------------------------------------------------------------

    /// Browse (§6.3; MOD-67 M4 L-A §2): each candidate act of the chord through
    /// `views::LIBRARY_BROWSE`, the first this view uses taken. Chord equality includes the
    /// modifiers, so `ctrl-e` is not `e`. Anything else passes for the shell to resolve through the
    /// same stack (`q`, `Tab`, the digits, `?`). The tab took `skills.switch_view` first.
    ///
    /// MOD-115 M2 §7: only motion follows the focus. With the list focused `list.*` move the
    /// cursor; with the pane focused they scroll it (`pane.scroll_*`'s scroll); with the
    /// activity pane focused they are taken and nothing moves. Every other act acts whatever
    /// pane is focused.
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        let (focus, rows) = (ctx.focus(), self.pane_rows.get());
        for act in ctx.keys().actions(views::LIBRARY_BROWSE, chord) {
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
                        self.mode = Mode::Naming {
                            field: TextField::new(),
                        };
                    }
                }
                Act::LibraryImport => {
                    self.notice = None;
                    self.mode = Mode::ImportPath {
                        field: TextField::new(),
                    };
                }
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                Act::SkillsPrevVersion
                | Act::SkillsNextVersion
                | Act::SkillsBase
                | Act::SkillsDiff
                | Act::Edit
                | Act::SkillsEditExternally
                | Act::LibraryInfo
                | Act::LibraryAttach => {
                    self.notice = None;
                    self.on_skill_key(act, ctx);
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// A version, diff, edit, rename or attach key. With no skill under the cursor (an empty
    /// library, or nothing read yet) it does nothing. A skill with no version row (only a
    /// hand-written row reaches that) opens `e`/`E` on an empty body over head token 0, which the
    /// writer saves as v1; `i` and `a` work as for any skill; the version, base and diff keys have
    /// nothing to act on (MOD-9 D127, D134).
    fn on_skill_key(&mut self, act: Act, ctx: &Ctx<'_>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(entry) = snapshot.skills.get(self.cursor) else {
            return;
        };
        let (skill, name) = (entry.skill.id, entry.skill.name.clone());
        let versions: Vec<i32> = entry.versions.iter().map(|row| row.version).collect();
        // MOD-9 D127: no early return on a missing head any more — only the keys that read a
        // version need one.
        let head = snapshot.head(skill).map(|row| row.version);
        let shown = self
            .shown_row(snapshot, skill)
            .map(|row| (row.version, row.body.clone()));
        let versioned = head.zip(shown.as_ref().map(|(version, _)| *version));
        // What `e` and `E` edit: the shown version over the head's token, or, with no version,
        // an empty body over token 0 (`add_skill_version`'s "no version yet", MOD-9 D127).
        let (token, from, body) = match (head, shown) {
            (Some(head), Some((version, body))) => (head, Some(version), body),
            _ => (0, None, String::new()),
        };
        match act {
            Act::SkillsPrevVersion | Act::SkillsNextVersion => {
                let Some((head, shown_version)) = versioned else {
                    return;
                };
                let index = versions
                    .iter()
                    .position(|version| *version == shown_version)
                    .unwrap_or(0);
                let index = if act == Act::SkillsPrevVersion {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(versions.len().saturating_sub(1))
                };
                let version = versions.get(index).copied().unwrap_or(head);
                self.shown = (version != head).then_some(version);
                self.scroll.reset();
            }
            Act::SkillsBase => {
                let Some((_, shown_version)) = versioned else {
                    return;
                };
                self.base = Some(shown_version);
                self.notice = Some(Notice::Info(format!("base v{shown_version}")));
            }
            Act::SkillsDiff => {
                let Some((_, shown_version)) = versioned else {
                    return;
                };
                if self.pane == Pane::Diff {
                    self.pane = Pane::Body;
                } else if self.base.is_none() && !versions.contains(&(shown_version - 1)) {
                    self.notice = Some(Notice::Info(format!(
                        "v{shown_version} has no earlier version"
                    )));
                    return;
                } else {
                    self.pane = Pane::Diff;
                }
                self.scroll.reset();
            }
            Act::Edit => {
                let target = Target::Version { skill, name };
                self.mode = Mode::Editing(Editor::new(target, token, from, &body));
            }
            Act::SkillsEditExternally => {
                ctx.emit(Action::EditExternally(ExternalEdit {
                    text: body.clone(),
                    stem: name.clone(),
                }));
                let target = Target::Version { skill, name };
                self.external = Some(Pending {
                    editor: Editor::new(target, token, from, &body),
                    resume: false,
                });
            }
            Act::LibraryInfo => {
                self.mode = Mode::Info(InfoForm {
                    skill,
                    token: entry.skill.updated_at,
                    name: TextField::with_text(&name),
                    description: TextField::with_text(&entry.skill.description),
                    focus: 0,
                });
            }
            Act::LibraryAttach => self.attach = Some(AttachPane::new(skill)),
            _ => {}
        }
    }

    /// `n`'s two prompts. A refused name keeps the prompt open, so a typo is one `Backspace` away.
    /// The field sees a key first (`Enter` and `Esc` are its own); what it passes goes to
    /// [`prompt_rest`].
    fn on_naming_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let outcome = match &mut self.mode {
            Mode::Naming { field } | Mode::Describing { field, .. } => field.on_key(key),
            _ => return Handled::Pass,
        };
        match outcome {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Pass => prompt_rest(key, ctx),
            FieldOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
            FieldOutcome::Submit => {
                match core::mem::take(&mut self.mode) {
                    Mode::Naming { field } => self.named(field, ctx.keys()),
                    Mode::Describing { name, field } => {
                        let description = field.text().unwrap_or_default().to_owned();
                        self.notice = None;
                        self.mode = Mode::Editing(Editor::new(
                            Target::New { name, description },
                            0,
                            None,
                            "",
                        ));
                    }
                    other => self.mode = other,
                }
                Handled::Consumed
            }
        }
    }

    /// The import form (import plan D102). `Enter` sends one path and returns to Browse, so the
    /// library is on screen while the worker walks; `Esc` closes it and sends nothing.
    fn on_import_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::ImportPath { field } = &mut self.mode else {
            return Handled::Pass;
        };
        match field.on_key(key) {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Pass => prompt_rest(key, ctx),
            FieldOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
            FieldOutcome::Submit => {
                let path = field.text().unwrap_or_default().trim().to_owned();
                if path.is_empty() {
                    self.notice = Some(Notice::Error(ENTER_A_PATH.to_owned()));
                } else if let Some(busy) = self.busy {
                    self.notice = Some(Notice::Error(in_flight(busy)));
                } else {
                    self.busy = Some(IMPORT_NAME);
                    self.notice = Some(Notice::Info(IMPORTING.to_owned()));
                    self.mode = Mode::Browse;
                    ctx.request(StoreRequest::ImportSkills {
                        scope: ctx.scope.clone(),
                        paths: vec![path],
                    });
                }
                Handled::Consumed
            }
        }
    }

    /// The import report, through `views::LIBRARY_REPORT`: `list.down`/`up` move, the pane acts
    /// scroll, `common.reload` re-reads the library behind it, `common.back` returns to Browse.
    /// Every other key passes, so the tab and the shell keep theirs.
    fn on_report_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::LIBRARY_REPORT, chord) {
            let Mode::Report { outcomes, cursor } = &mut self.mode else {
                return Handled::Pass;
            };
            match act {
                Act::Back => {
                    self.mode = Mode::Browse;
                    self.notice = None;
                    self.scroll.reset();
                }
                Act::ListDown => *cursor = (*cursor + 1).min(outcomes.len().saturating_sub(1)),
                Act::ListUp => *cursor = cursor.saturating_sub(1),
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                Act::Reload => ctx.request(StoreRequest::Skills(ctx.scope.clone())),
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// `Enter` on a new name (D71): an invalid or taken name is refused and the prompt stays;
    /// otherwise the description prompt opens.
    ///
    /// A taken name sends the user to the browse edit key `keys` binds (MOD-67 M6 D4).
    fn named(&mut self, field: TextField, keys: &Keys) {
        let name = field.text().unwrap_or_default().to_owned();
        let refusal = if validate_name(&name) {
            self.snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.by_name(&name).is_some())
                .then(|| match keys.label(views::LIBRARY_BROWSE, Act::Edit) {
                    Some(edit) => format!("`{name}` exists \u{2014} select it and press {edit}"),
                    None => format!("`{name}` exists"),
                })
        } else {
            Some(invalid_skill_name(&name))
        };
        if let Some(refusal) = refusal {
            self.notice = Some(Notice::Error(refusal));
            self.mode = Mode::Naming { field };
            return;
        }
        self.notice = None;
        self.mode = Mode::Describing {
            name,
            field: TextField::new(),
        };
    }

    /// The rename form, widget first (MOD-67 M4 PA-3): the focused field's `Enter` saves and its
    /// `Esc` closes; what it passes resolves through `views::LIBRARY_INFO`, where
    /// `form.next_field`/`prev_field` (`Tab`, `Shift+Tab`, `Down`, `Up`) move and `form.save`
    /// (`Ctrl+s`) saves. Any other key is `modal_rest`'s.
    fn on_info_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::Info(form) = &mut self.mode else {
            return Handled::Pass;
        };
        let field = if form.focus == 0 {
            &mut form.name
        } else {
            &mut form.description
        };
        match field.on_key(key) {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Submit => {
                self.save_info(ctx);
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
                match ctx.keys().actions(views::LIBRARY_INFO, chord).first() {
                    Some(Act::FormNextField | Act::FormPrevField) => {
                        form.focus = 1 - form.focus;
                        Handled::Consumed
                    }
                    Some(Act::FormSave) => {
                        self.save_info(ctx);
                        Handled::Consumed
                    }
                    _ => modal_rest(views::LIBRARY_INFO, chord),
                }
            }
        }
    }

    /// The rename form's save: a write in flight; a name `validate_name` refuses; nothing changed;
    /// otherwise `EditSkill` with only the changed fields (D76).
    fn save_info(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let (Mode::Info(form), Some(snapshot)) = (&self.mode, &self.snapshot) else {
            return;
        };
        let name = form.name.text().unwrap_or_default().to_owned();
        let description = form.description.text().unwrap_or_default().to_owned();
        if !validate_name(&name) {
            self.notice = Some(Notice::Error(invalid_skill_name(&name)));
            return;
        }
        let Some(entry) = snapshot.entry(form.skill) else {
            self.notice = Some(Notice::Error(SKILL_GONE.to_owned()));
            return;
        };
        let patch = SkillPatch {
            name: (name != entry.skill.name).then_some(name),
            description: (description != entry.skill.description).then_some(description),
        };
        if patch == SkillPatch::default() {
            self.notice = Some(Notice::Info(NO_CHANGES.to_owned()));
            return;
        }
        let (skill, token) = (form.skill, form.token);
        self.send(
            StoreRequest::EditSkill {
                scope: ctx.scope.clone(),
                skill,
                expected: token,
                patch,
            },
            Sent::Rename,
            ctx,
        );
    }

    /// The editor, widget first (MOD-67 M4 PA-3): the area takes text and `Esc` (its `Cancel`);
    /// every chord it passes, `ctrl-s` included (D6), resolves through `views::LIBRARY_EDITOR`:
    /// `form.save` saves, `skills.ask_agent` opens the agent help, `form.external_editor` hands the
    /// draft to `$EDITOR`, and `global.next_tab`/`prev_tab` pass so the shell switches tabs with
    /// the draft kept (PA-2). Any other key is `modal_rest`'s. An open agent help (MOD-55) takes
    /// every key first: the draft is locked under it, and the editor's verbs are refused until it
    /// closes.
    fn on_editor_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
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
                    editor.esc_armed = false;
                    self.notice = None;
                }
                Handled::Consumed
            }
            FieldOutcome::Cancel => {
                if let Some(busy) = busy {
                    // The save's reply closes the editor or keeps it; leaving now would leave the
                    // reply with no editor to land on.
                    self.notice = Some(Notice::Error(in_flight(busy)));
                } else if editor.esc_armed || editor.area.text() == editor.original {
                    self.mode = Mode::Browse;
                    self.notice = None;
                } else {
                    editor.esc_armed = true;
                    self.notice = Some(Notice::Info(UNSAVED.to_owned()));
                }
                Handled::Consumed
            }
            // A `TextArea` never submits since MOD-67 M4 D6: `ctrl-s` passes, and only
            // `form.save` below saves.
            FieldOutcome::Submit | FieldOutcome::Pass => {
                let chord = ctx.pressed(&key);
                match ctx.keys().actions(views::LIBRARY_EDITOR, chord).first() {
                    Some(Act::FormSave) => self.save_editor(ctx),
                    Some(Act::SkillsAskAgent) => self.open_help(ctx),
                    Some(Act::FormExternalEditor) => self.hand_off(ctx),
                    Some(Act::NextTab | Act::PrevTab) => return Handled::Pass,
                    _ => return modal_rest(views::LIBRARY_EDITOR, chord),
                }
                Handled::Consumed
            }
        }
    }

    /// `Ctrl+S` in the editor, first match wins: a write in flight; a blank (or NUL) body, nothing
    /// sent (D77); a version that says what the head says (the view prevents the duplicate the
    /// store would append); otherwise `CreateSkill` or `SaveSkillVersion`.
    fn save_editor(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Mode::Editing(editor) = &self.mode else {
            return;
        };
        let body = editor.area.text().to_owned();
        if let Some(sentence) = skill_body_refusal(&body) {
            self.notice = Some(Notice::Error(sentence));
            return;
        }
        let (request, sent) = match &editor.target {
            Target::New { name, description } => (
                StoreRequest::CreateSkill {
                    scope: ctx.scope.clone(),
                    name: name.clone(),
                    description: description.clone(),
                    body: TemplateBody::new(body.clone()),
                },
                Sent::Create { body },
            ),
            Target::Version { skill, .. } => {
                let head = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.head(*skill));
                if let Some(head) = head.filter(|head| head.body == body) {
                    self.notice = Some(Notice::Info(format!(
                        "v{} already says this \u{2014} nothing to save",
                        head.version
                    )));
                    return;
                }
                (
                    StoreRequest::SaveSkillVersion {
                        scope: ctx.scope.clone(),
                        skill: *skill,
                        expected: editor.token,
                        body: TemplateBody::new(body.clone()),
                    },
                    Sent::Version { body },
                )
            }
        };
        self.send(request, sent, ctx);
    }

    /// `Ctrl+G` (MOD-55 P7, P8): the agent help opens on the draft as it is (blank for a new
    /// skill), for the active project, the scope's first, as the Chat tab picks it. Not while a
    /// save is in flight, for `Esc`'s reason; not with no project, which a run needs.
    fn open_help(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Some(project) = ctx.projects.first().map(|project| project.project_id) else {
            self.notice = Some(Notice::Error(NO_PROJECT.to_owned()));
            return;
        };
        let Mode::Editing(editor) = &mut self.mode else {
            return;
        };
        editor.help = Some(Box::new(AgentHelp::open(
            HelpTarget::Skill {
                name: editor.target.name().to_owned(),
            },
            project,
            editor.area.text(),
            ctx,
        )));
        editor.esc_armed = false;
        self.notice = None;
    }

    /// What the open help's key or reply did. An accepted proposal replaces the draft as the
    /// `$EDITOR` return does (`on_external_edit`'s `Edited` arm): skills have no `parse`, so the
    /// only check is `skill_body_refusal`'s, shown and not enforced; `Ctrl+S` stays the gate.
    /// `original` is left alone, so `Esc` still asks first.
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
                editor.esc_armed = false;
                self.notice = Some(match skill_body_refusal(editor.area.text()) {
                    Some(sentence) => Notice::Error(sentence),
                    None => Notice::Info(accepted(
                        keys.label(views::LIBRARY_EDITOR, Act::FormSave).as_deref(),
                    )),
                });
            }
        }
        Handled::Consumed
    }

    /// `Ctrl+E`: the draft goes to `$EDITOR`, and the editor waits in the pending handoff. Not
    /// while a save is in flight, for `Esc`'s reason.
    fn hand_off(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Mode::Editing(editor) = core::mem::take(&mut self.mode) else {
            return;
        };
        ctx.emit(Action::EditExternally(ExternalEdit {
            text: editor.area.text().to_owned(),
            stem: editor.target.name().to_owned(),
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

    /// A key while the attachments pane is open: the pane decides, the view sends.
    fn on_attach_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let (Some(pane), Some(snapshot)) = (&mut self.attach, &self.snapshot) else {
            self.attach = None;
            return Handled::Pass;
        };
        // The form's save is in flight: its reply closes the form or keeps it, so the cancel
        // waits for it, as the editor's does. The canonical `Esc` is `field.cancel` after the
        // shell's translation (MOD-115 M2 D7), so it is decoded, not resolved.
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
                None => self.send(*request, *sent, ctx),
            },
        }
        Handled::Consumed
    }

    /// Every write (D98): `busy`, what it carries, the notice, the request.
    fn send(&mut self, request: StoreRequest, sent: Sent, ctx: &Ctx<'_>) {
        self.busy = Some(request.name());
        self.sent = Some(sent);
        self.notice = Some(Notice::Info(SAVING.to_owned()));
        ctx.request(request);
    }

    // --- replies -------------------------------------------------------------------------------

    /// MOD-59 D4: the write in flight landed. `outcome` is the store's own answer, so nothing here
    /// searches the snapshot for what was sent; a reply for any other write, and every plain
    /// `Skills` read, leaves the draft, the token and `busy` alone. `unread` is the re-read's
    /// failure (D5): the write landed, and the notice says the library drawn is the one held.
    fn land(&mut self, outcome: &SkillWrite, unread: Option<&str>, keys: &Keys) {
        if self.busy != Some(outcome.request_name())
            || super::write_kind(outcome) != BindingKind::Skill
        {
            return;
        }
        let landed = match (outcome, self.sent.take()) {
            (SkillWrite::Created { skill, name }, Some(Sent::Create { body })) => {
                self.landed_version(*skill, name, 1, &body, keys)
            }
            (SkillWrite::Versioned { skill, version }, Some(Sent::Version { body })) => {
                let name = snapshot_name(self.snapshot.as_ref(), *skill);
                self.landed_version(*skill, &name, *version, &body, keys)
            }
            (SkillWrite::Edited { skill, name }, Some(Sent::Rename)) => {
                self.select(*skill);
                self.mode = Mode::Browse;
                format!("saved `{name}`")
            }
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
            // `send` sets `busy` and `sent` together, so the write `busy` names has its own
            // `Sent` and this arm is unreachable. Were it reached, the write has still landed:
            // the draft closes rather than stay "saving…" with nothing in flight (MOD-59 review
            // L1).
            _ => {
                self.busy = None;
                self.mode = Mode::Browse;
                self.attach = None;
                let name = outcome.request_name();
                self.notice = Some(Notice::Error(
                    match keys.label(views::LIBRARY_BROWSE, Act::Reload) {
                        Some(reload) => format!("`{name}` landed \u{2014} {reload} reloads"),
                        None => format!("`{name}` landed"),
                    },
                ));
                return;
            }
        };
        self.busy = None;
        self.notice = Some(match unread {
            None => Notice::Info(landed),
            Some(why) => Notice::Error(landed_unread(
                &landed,
                why,
                keys.label(views::LIBRARY_BROWSE, Act::Reload).as_deref(),
            )),
        });
    }

    /// An import came back (import plan D102): the counts in the notice, or the report when a file
    /// was refused or skipped. Only the import's own reply lands it — the reply is its own variant,
    /// so a `Skills` read can never be mistaken for it.
    ///
    /// The report opens only over Browse. Keys typed while the walk was in flight may have opened
    /// an editor or a form, and a report that replaced it would throw a draft away: there the
    /// notice says what the report would have, in counts.
    fn land_import(&mut self, report: &[ImportOutcome]) {
        if self.busy != Some(IMPORT_NAME) {
            return;
        }
        self.busy = None;
        let count =
            |wanted: fn(&ImportOutcome) -> bool| report.iter().filter(|row| wanted(row)).count();
        let written = count(|row| matches!(row, ImportOutcome::Imported { .. }));
        let updated = count(|row| matches!(row, ImportOutcome::Updated { .. }));
        let unchanged = count(|row| matches!(row, ImportOutcome::Unchanged { .. }));
        let refused = count(|row| matches!(row, ImportOutcome::Refused { .. }));
        let skipped = count(|row| matches!(row, ImportOutcome::Skipped { .. }));
        let counts = format!("imported {written}, updated {updated}, unchanged {unchanged}");
        if refused + skipped == 0 {
            self.notice = Some(Notice::Info(if report.is_empty() {
                NOTHING_IMPORTED.to_owned()
            } else {
                counts
            }));
            return;
        }
        if matches!(self.mode, Mode::Browse) && self.attach.is_none() {
            self.notice = None;
            self.scroll.reset();
            self.mode = Mode::Report {
                outcomes: report.to_vec(),
                cursor: 0,
            };
        } else {
            self.notice = Some(Notice::Error(format!(
                "{counts}, refused {refused}, skipped {skipped}"
            )));
        }
    }

    /// A version landed (a create's v1 or an append): the cursor goes onto the skill and the pane
    /// back to its head's body; the answer is the notice's text. `skill` is the write's own
    /// outcome, so a create whose re-read failed, which the held library does not show yet, still
    /// lands (MOD-59 D5; `select` leaves the cursor on an unknown id). Keys typed while the save
    /// was in flight still edited the draft; when they did, the editor stays open on them with the
    /// token at the saved version, so the next `Ctrl+S` appends them (the Templates view's rule).
    fn landed_version(
        &mut self,
        skill: SkillId,
        name: &str,
        version: i32,
        body: &str,
        keys: &Keys,
    ) -> String {
        let tokens = estimate(name, version, body);
        self.select(skill);
        let verb = if version == 1 {
            format!("created `{name}` v1")
        } else {
            format!("saved v{version}")
        };
        let Mode::Editing(editor) = &mut self.mode else {
            return format!("{verb} \u{b7} ~{tokens} tokens");
        };
        if editor.area.text() == body {
            self.mode = Mode::Browse;
            format!("{verb} \u{b7} ~{tokens} tokens")
        } else {
            editor.target = Target::Version {
                skill,
                name: name.to_owned(),
            };
            editor.token = version;
            editor.from = Some(version);
            body.clone_into(&mut editor.original);
            editor.esc_armed = false;
            match keys.label(views::LIBRARY_EDITOR, Act::FormSave) {
                Some(save) => format!(
                    "{verb} \u{b7} ~{tokens} tokens \u{2014} later edits kept, {save} saves them \
                     as v{}",
                    version + 1
                ),
                None => format!("{verb} \u{b7} ~{tokens} tokens \u{2014} later edits kept"),
            }
        }
    }

    /// A write missed its token, or its row is gone (§6.4's second table): the draft keeps its
    /// text and takes the token as it is now, so the next `Ctrl+S` is a deliberate overwrite.
    fn stale(&mut self, what: StaleWhat, detach: bool, keys: &Keys) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        match what {
            StaleWhat::Version(skill) => match (snapshot.head(skill), &mut self.mode) {
                (Some(head), Mode::Editing(editor)) => {
                    editor.token = head.version;
                    self.notice = Some(Notice::Error(version_changed_elsewhere(
                        head.version,
                        keys.label(views::LIBRARY_EDITOR, Act::FormSave).as_deref(),
                    )));
                }
                (Some(_), _) => {}
                (None, _) => self.gone(),
            },
            StaleWhat::Skill(skill) => match (snapshot.entry(skill), &mut self.mode) {
                (Some(entry), Mode::Info(form)) => {
                    form.token = entry.skill.updated_at;
                    self.notice = Some(Notice::Error(skill_changed_elsewhere(
                        keys.label(views::LIBRARY_INFO, Act::FormSave).as_deref(),
                    )));
                }
                (Some(_), _) => {}
                (None, _) => self.gone(),
            },
            // The MCP servers, Commands and Env presets views' writes (MOD-127 M2 T8, M3); no
            // Skills editor holds one.
            StaleWhat::McpServer(_) | StaleWhat::Command(_) | StaleWhat::EnvPreset(_) => {}
            StaleWhat::Binding(_) => {
                if let Some(pane) = &mut self.attach {
                    pane.on_stale(snapshot);
                }
                let sentence = if detach {
                    DETACH_CHANGED_ELSEWHERE.to_owned()
                } else {
                    binding_changed_elsewhere(
                        keys.label(views::ATTACH_FORM, Act::FormSave).as_deref(),
                    )
                };
                self.notice = Some(Notice::Error(sentence));
            }
        }
    }

    /// The skill a draft belonged to is gone: back to Browse.
    fn gone(&mut self) {
        self.mode = Mode::Browse;
        self.notice = Some(Notice::Error(SKILL_GONE.to_owned()));
    }

    // --- state ---------------------------------------------------------------------------------

    /// The version shown for `skill`: the pinned one, else the head. A pin the snapshot no longer
    /// holds falls back to the head.
    fn shown_row<'a>(
        &self,
        snapshot: &'a SkillsSnapshot,
        skill: SkillId,
    ) -> Option<&'a SkillVersion> {
        self.shown
            .and_then(|version| snapshot.version(skill, version))
            .or_else(|| snapshot.head(skill))
    }

    /// `j`/`k`: one row, no wrap; the version, the base and the pane go back to the head's body.
    fn move_cursor(&mut self, down: bool) {
        let last = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.skills.len().saturating_sub(1));
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
        self.reset_pane();
        self.notice = None;
    }

    /// The row under the cursor, for the tab's history location (MOD-115 M2 §8): its index and,
    /// on a skill, the skill's id (`{index}:{id}`, RV3), so Back finds the skill again after a
    /// create, an import or a delete moved its row.
    pub(super) fn location_cursor(&self) -> String {
        match self.entry_at(self.cursor) {
            Some(entry) => format!("{}:{}", self.cursor, entry.skill.id),
            None => self.cursor.to_string(),
        }
    }

    /// MOD-115 M2 §8: the cursor back on a [`location_cursor`](Self::location_cursor): onto its
    /// skill wherever the library now holds it ([`select`](Self::select)), else on its row
    /// (clamped to the library), the head's body shown from its top, as a move shows it. Only
    /// while browsing with nothing open over the list: a prompt, the attachments pane or a
    /// handed-off draft keeps its row. Whether it moved; a cursor with no row moves nothing.
    pub(super) fn restore_cursor(&mut self, cursor: &str) -> bool {
        let (index, skill) = cursor
            .split_once(':')
            .map_or((cursor, None), |(index, skill)| (index, skill.parse().ok()));
        let Ok(index) = index.parse::<usize>() else {
            return false;
        };
        if !matches!(self.mode, Mode::Browse)
            || self.attach.is_some()
            || self.handed_off().is_some()
        {
            return false;
        }
        let last = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.skills.len().saturating_sub(1));
        self.cursor = index.min(last);
        match skill {
            Some(skill) => self.select(skill),
            None => self.reset_pane(),
        }
        true
    }

    /// The library's entry on row `index`, if the library is read and holds that row.
    fn entry_at(&self, index: usize) -> Option<&SkillEntry> {
        self.snapshot.as_ref()?.skills.get(index)
    }

    /// The cursor onto `skill`, its head's body shown.
    fn select(&mut self, skill: SkillId) {
        if let Some(index) = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .skills
                .iter()
                .position(|entry| entry.skill.id == skill)
        }) {
            self.cursor = index;
        }
        self.reset_pane();
    }

    /// The head's body, from its top.
    fn reset_pane(&mut self) {
        self.shown = None;
        self.base = None;
        self.pane = Pane::Body;
        self.scroll.reset();
    }

    /// Keeps the cursors on a row after the snapshot changed; the pane closes if its skill left.
    fn clamp(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        self.cursor = self.cursor.min(snapshot.skills.len().saturating_sub(1));
        if let Some(pane) = &mut self.attach {
            if pane.exists(snapshot) {
                pane.clamp(snapshot);
            } else {
                self.attach = None;
            }
        }
    }

    // --- frames --------------------------------------------------------------------------------

    /// Browse, the prompts and the rename form: the list on the left, the pane on the right, each
    /// a kit pane (MOD-115 M4 E5). The list leads the view, so it carries the view chips. An open
    /// prompt holds the keyboard, so the pane it is drawn in is the focused one (C4); otherwise
    /// the shell's focus decides. Each pane draws its hints only while focused (Q2).
    fn render_browse(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        // MOD-115 M2 B5: the panes the shell's layout gives the tab, claimed for the focus,
        // the hidden-pane note and the mouse; today's 32-cell list by default. A hidden pane is
        // an empty rect, which draws nothing.
        let areas = ctx.split(area, LAYOUT);
        let prompt = !matches!(self.mode, Mode::Browse);
        // T7 repair: a prompt or the rename form takes every key, so with another pane zoomed
        // the pane is drawn over the zoomed one rather than into its own empty rect.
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
            self.render_list(frame, list_area, list_focus, ctx);
        }
        if !pane_area.is_empty() {
            // RV3-M1: with the list off screen the pane leads the view, so it names it.
            let leads = list_area.is_none();
            self.render_pane(frame, pane_area, pane_focus, prompt, leads, ctx);
        }
    }

    /// The library as a kit list (MOD-115 M4 E5): one row per skill after the gutter, the cursor
    /// the gutter and band (MOD-85), kept in view; the view chips on the top border.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let rows: Vec<Row<'static>> = self
            .snapshot
            .iter()
            .flat_map(|snapshot| snapshot.skills.iter())
            .map(|entry| {
                let head = entry
                    .versions
                    .iter()
                    .map(|row| row.version)
                    .max()
                    .unwrap_or(0);
                Row {
                    line: Line::styled(browse_row(&entry.skill.name, head), theme.base),
                    kind: RowKind::Item,
                }
            })
            .collect();
        let selected = (!rows.is_empty()).then_some(self.cursor);
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(frame, inner, &rows, selected, offset, ctx.accent(), theme);
        let hints = key_line(ctx.keys().hint(views::LIBRARY_BROWSE, LIST_HINT), ctx.theme);
        framed(view_chips(KitPane::new(""), 0), focus, hints, ctx)
            .scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// The right-hand pane through the views' shared [`render_detail`] (MOD-115 M4 RV3-L4): the
    /// Library's browse stack and hints, or an open prompt's keys. While the list is off screen
    /// (`leads`: hidden or another pane zoomed) the pane leads the view, so it carries the view
    /// chips, its title kept whole (RV3-M1).
    fn render_pane(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        focus: Focus,
        prompt: bool,
        leads: bool,
        ctx: &Ctx<'_>,
    ) {
        let (title, detail) = self.detail(ctx);
        let pane = DetailPane {
            title: &title,
            focus,
            leads: leads.then_some(0),
            scroll: &self.scroll,
            rows: &self.pane_rows,
            stack: views::LIBRARY_BROWSE,
            detail_hint: DETAIL_HINT,
            scroll_hint: SCROLL_HINT,
            prompt_hint: prompt.then(|| self.key_hint(ctx.keys())),
        };
        render_detail(frame, area, pane, detail, ctx);
    }

    /// The right-hand pane's title and what it shows: a prompt or the rename form, a refusal, the
    /// empty states, the shown body, or the diff.
    fn detail(&self, ctx: &Ctx<'_>) -> (String, Detail<'_>) {
        let theme = ctx.theme;
        match &self.mode {
            Mode::Naming { field } => {
                let form = Form::new()
                    .field(Field::new("name", Value::Text(field)))
                    .focus(0)
                    .editing(true);
                return ("new skill".to_owned(), Detail::Form(form));
            }
            Mode::Describing { name, field } => {
                let form = Form::new()
                    .field(Field::new("name", Value::ReadOnly(name.as_str().into())))
                    .field(Field::new("description", Value::Text(field)))
                    .focus(1)
                    .editing(true);
                return ("new skill".to_owned(), Detail::Form(form));
            }
            Mode::Info(form) => {
                let name = snapshot_name(self.snapshot.as_ref(), form.skill);
                let fields = Form::new()
                    .field(Field::new("name", Value::Text(&form.name)))
                    .field(Field::new("description", Value::Text(&form.description)))
                    .focus(form.focus)
                    .editing(true);
                return (format!("{name} \u{b7} rename"), Detail::Form(fields));
            }
            Mode::ImportPath { field } => {
                let form = Form::new()
                    .field(Field::new("path", Value::Text(field)).help(IMPORT_HELP))
                    .focus(0)
                    .editing(true);
                return ("import skills".to_owned(), Detail::Form(form));
            }
            Mode::Browse | Mode::Editing(_) | Mode::Report { .. } => {}
        }
        if let Some(why) = &self.unavailable {
            return (
                String::new(),
                Detail::Unavailable(format!("{UNAVAILABLE}: {why}")),
            );
        }
        let keys = ctx.keys();
        let next = |spec: HintSpec, unbound: &str| {
            let hint = keys.hint(views::LIBRARY_BROWSE, spec);
            if hint.is_empty() {
                unbound.to_owned()
            } else {
                hint
            }
        };
        let Some(snapshot) = &self.snapshot else {
            return (
                String::new(),
                Detail::Empty(NOT_READ, NOT_READ_NEXT.to_owned()),
            );
        };
        let Some(entry) = snapshot.skills.get(self.cursor) else {
            return (
                String::new(),
                Detail::Empty(SELECT_A_SKILL, next(EMPTY_LIBRARY_HINT, EMPTY_LIBRARY_NEXT)),
            );
        };
        let (skill, name) = (entry.skill.id, entry.skill.name.as_str());
        let (Some(head), Some(shown)) = (snapshot.head(skill), self.shown_row(snapshot, skill))
        else {
            return (
                name.to_owned(),
                Detail::Empty(SELECT_A_SKILL, next(NO_VERSION_HINT, NO_VERSION_NEXT)),
            );
        };
        if self.pane == Pane::Body {
            let mut lines = Vec::new();
            if !entry.skill.description.is_empty() {
                lines.push(Line::styled(entry.skill.description.clone(), theme.dim));
                lines.push(Line::default());
            }
            lines.extend(
                shown
                    .body
                    .lines()
                    .map(|line| Line::styled(line.to_owned(), theme.base)),
            );
            return (
                format!(
                    "{name} v{} (head v{}) \u{b7} ~{} tokens",
                    shown.version,
                    head.version,
                    estimate(name, shown.version, &shown.body)
                ),
                Detail::Lines(lines),
            );
        }
        let base = self.base.unwrap_or(shown.version - 1);
        let Some(old) = snapshot.version(skill, base) else {
            return (
                format!("{name} v{}", shown.version),
                Detail::Lines(vec![Line::styled(
                    format!("v{} has no base to diff against", shown.version),
                    theme.dim,
                )]),
            );
        };
        let unified = diff::unified(
            &old.body,
            &shown.body,
            &format!("{name} v{base}"),
            &format!("{name} v{}", shown.version),
        );
        (
            format!("diff v{base} \u{2192} v{}", shown.version),
            Detail::Lines(diff::lines(&unified, theme)),
        )
    }

    /// The import report over the whole content, a kit pane with the view chips: one block of
    /// rows per outcome, wrapped (no message is cut), the cursor's block in the gutter and band
    /// (MOD-115 M4 E5, MOD-85: the `>` marker is gone), the rows that need acting on in the error
    /// style.
    fn render_report(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        outcomes: &[ImportOutcome],
        cursor: usize,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let content = inner.width.saturating_sub(1);
        // `{sign} ` leads a block's first row; its other rows are indented as far.
        let text_width = usize::from(content.saturating_sub(2)).max(1);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (at, outcome) in outcomes.iter().enumerate() {
            let (sign, text, problem) = outcome_row(outcome);
            let style = if problem { theme.error } else { theme.dim };
            let rows = cells::wrap(&text, text_width);
            for (index, row) in rows.into_iter().enumerate() {
                let lead = if index == 0 {
                    format!("{sign} ")
                } else {
                    "  ".to_owned()
                };
                let line = Line::from(vec![
                    Span::styled(lead, theme.base),
                    Span::styled(row, style),
                ]);
                let (gutter, line) = if at == cursor {
                    (
                        Span::styled(GUTTER, ctx.accent()),
                        selection_band(line, content, theme),
                    )
                } else {
                    (Span::raw(" "), ellipsize(line, content))
                };
                let mut spans = vec![gutter];
                spans.extend(line.spans);
                lines.push(Line::from(spans));
            }
        }
        let total = lines.len();
        self.pane_rows.set(total);
        frame.render_widget(
            Paragraph::new(lines).scroll((self.scroll.offset(), 0)),
            inner,
        );
        let mut pane = view_chips(KitPane::new("import report"), 0)
            .focus(holder(ctx, false))
            .accent(ctx.accent())
            .scrollbar(total, self.scroll.skip());
        if let Some(hints) = key_line(self.key_hint(ctx.keys()), ctx.theme) {
            pane = pane.hints(hints);
        }
        pane.render(frame, area, theme);
    }

    /// The editor over the whole content, its title carrying the draft's estimate (D82). An open
    /// agent help draws in the draft's place (MOD-55 B-2): a panel under a locked draft, or the
    /// proposal over all of it.
    fn render_editor(&self, frame: &mut Frame<'_>, area: Rect, editor: &Editor, ctx: &Ctx<'_>) {
        let draft = match &editor.help {
            Some(help) => help.render(frame, area, ctx, 0),
            None => Some(area),
        };
        if let Some(draft) = draft {
            self.render_draft(frame, draft, editor, ctx);
        }
    }

    /// The draft's pane: the name, the versions and the estimate as its title, the view chips while
    /// the whole title fits beside them (`view_chips_if_room`), and the text with its cursor (dim
    /// under an open help, which has the keys and the focus). The text's rect is claimed for an
    /// in-pane editor (MOD-57 P2), inside the pane, so the name and versions stay visible beside
    /// it.
    fn render_draft(&self, frame: &mut Frame<'_>, area: Rect, editor: &Editor, ctx: &Ctx<'_>) {
        let name = editor.target.name();
        let tokens = estimate(name, editor.saves(), editor.area.text());
        let title = match (&editor.target, editor.from) {
            (Target::New { .. }, _) => {
                format!("{name} \u{b7} new, saves v1 \u{b7} ~{tokens} tokens")
            }
            // MOD-9 D127: a skill with no version row has nothing to edit from.
            (Target::Version { .. }, None) => format!(
                "{name} \u{b7} no version yet, saves v{} \u{b7} ~{tokens} tokens",
                editor.saves()
            ),
            (Target::Version { .. }, Some(from)) => format!(
                "{name} \u{b7} editing from v{from}, saves v{} \u{b7} ~{tokens} tokens",
                editor.saves()
            ),
        };
        let inner = KitPane::inner(area);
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
        let mut pane = view_chips_if_room(KitPane::new(&title), &title, 0, area.width)
            .focus(focus)
            .accent(ctx.accent());
        if let Some(hints) = key_line(self.key_hint(ctx.keys()), ctx.theme) {
            pane = pane.hints(hints);
        }
        pane.render(frame, area, ctx.theme);
    }
}

/// A skill's name in `snapshot`, else its id.
fn snapshot_name(snapshot: Option<&SkillsSnapshot>, skill: SkillId) -> String {
    snapshot
        .and_then(|snapshot| snapshot.entry(skill))
        .map_or_else(|| skill.to_string(), |entry| entry.skill.name.clone())
}

/// Whether a snapshot answers the scope the view is in now: a write's reply that crossed a scope
/// change belongs to the workspace that was left.
pub(super) fn in_scope(snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) -> bool {
    snapshot
        .projects
        .iter()
        .map(|entry| entry.project)
        .eq(ctx.scope.project_ids.iter().copied())
}

/// One browse row: two spaces, the name fitted to [`NAME_WIDTH`] cells, then ` v` and the head.
fn browse_row(name: &str, head: i32) -> String {
    format!("  {} v{head:<3}", cells::fit(name, NAME_WIDTH))
}

#[cfg(test)]
mod tests;
