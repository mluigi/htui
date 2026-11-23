//! The component catalogue section of the Settings tab (MOD-117 M1 D13): the source row (the
//! published URL, the revision applied and its age), then every component kind grouped by type,
//! and the keys that update the catalogue and add, edit and delete kinds.
//!
//! A section like `Personas`: both tables are global, so the read is unscoped and a scope change
//! moves nothing. It holds no store handle (`R-NF-3`): every write is one request served by
//! [`crate::component_kind_settings`] in the store loop, and the update is the agent runtime's.
//! Neither table is mirrored (D5), so offline the read is refused and the section says
//! "unavailable", as `Project types` does, and absorbs the refusal.
//!
//! `U` sends one update and ignores a second until it answers; its report shows under the source
//! row until the next read after the one it asks for. `n` opens the empty kind form, `e` the URL
//! form on the source row and the kind form on a kind (one-container kinds edit every field,
//! a kind of several containers its name, versions, default version and tag pattern only), `d`
//! asks before deleting a person's kind; a bundled kind is never deleted. A save runs the
//! store's own rule ([`refusal`]) first, so a refused spec is never sent; an
//! edit carries the `updated_at` its form opened on, and a spent token reloads the form.
//!
//! [`refusal`]: htui_core::model::ComponentKindSpec::refusal

use core::cell::Cell;

use chrono::{DateTime, Utc};
use htui_core::model::component_kind::{
    COMPONENT_SPEC_FORMAT, PUBLISHED_CATALOGUE_URL, catalogue_url_refusal,
};
use htui_core::model::{
    CatalogueSourceUsed, CatalogueUpdateReport, ComponentCatalogueState, ComponentKind,
    ComponentKindId, ComponentKindSpec, ComponentType, EnvTemplate, KindContainer, KindOrigin,
    KindPort, NewComponentKind, PasswordSpec, Scope,
};
use htui_core::store::component_kind_is_bundled;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::app::{Ctx, Handled};
use crate::component_kind_settings::{READ_NAME, REQUEST_NAMES, UPDATE_NAME};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::form::{self, Form, Value};
use crate::ui::kit::list::{self, RowKind};
use crate::ui::kit::pane::ScrollSpan;
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::kit::{chips::key_line, modal::modal_rest};
use crate::ui::tabs::settings::{SectionId, SettingsSection, answers, asked};
use crate::ui::{FieldOutcome, TextField, Theme};
use crossterm::event::KeyEvent;

/// The Browse keys over a readable catalogue: `j/k select · n new · e edit · d delete · U update`
/// with the default keys.
pub const HINT_BROWSE: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "select"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::Delete, "delete"),
    Hint::One(Act::CatalogueUpdate, "update"),
];

/// The keys while the catalogue is unavailable: none (Personas' rule).
pub const HINT_UNAVAILABLE: HintSpec = &[];

/// The Browse keys while an update runs: all but `U`, which waits for its answer.
pub const HINT_UPDATING: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "select"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::Delete, "delete"),
];

/// The forms' keys: `Tab/Shift+Tab field · Enter save · Esc cancel` with the compiled keys.
pub const HINT_FORM: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::One(Act::FieldSubmit, "save"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The delete question's keys: `y delete · n/Esc stop`.
pub const HINT_DELETING: HintSpec = &[
    Hint::One(Act::ConfirmYes, "delete"),
    Hint::All(Act::ConfirmNo, "stop"),
];

/// The section's title, in the strip.
pub const TITLE: &str = "Catalogue";

/// Before the first read answered.
pub const NOT_READ: &str = "catalogue not read yet";

/// The opening of a refused read, drawn `{UNAVAILABLE}: {message}`.
pub const UNAVAILABLE: &str = "catalogue unavailable";

/// The source row's opening with a published URL in force: `published · <url>`.
pub const PUBLISHED: &str = "published";

/// The source row's opening with none.
pub const BUNDLED_ONLY: &str = "bundled only \u{b7} no published URL set";

/// The source row's age before any catalogue was applied.
pub const NEVER_APPLIED: &str = "not applied yet";

/// A bundled kind as the catalogue wrote it.
pub const BUNDLED: &str = "bundled";

/// A bundled kind a person changed.
pub const BUNDLED_EDITED: &str = "bundled, edited";

/// A person's kind.
pub const USER: &str = "user";

/// While the update runs, on the notice row.
pub const UPDATING: &str = "updating the catalogue\u{2026}";

/// `d` on the source row.
pub const NO_KIND: &str = "no component kind is selected";

/// An edit whose token was spent: the form now holds the kind as it is.
pub const CHANGED_SINCE_OPENED: &str =
    "this kind changed since the form opened \u{2014} reloaded; save again to write over it";

/// An edit whose token was spent with no form of that kind open.
pub const CHANGED_ELSEWHERE: &str = "this kind changed elsewhere; nothing was written";

/// A save that would write what the kind already holds.
pub const UNCHANGED: &str = "nothing changed; nothing was written";

/// The URL form's help: what a blank field means.
pub const URL_HELP: &str = "blank uses the built-in published URL";

/// The kind form's labels, in tab order (D13).
pub const FIELD_LABELS: [&str; 12] = [
    "slug",
    "name",
    "type",
    "image",
    "versions",
    "default version",
    "container port",
    "host port",
    "volume",
    "password variable",
    "project env",
    "tag pattern",
];

const SLUG: &str = FIELD_LABELS[0];
const NAME: &str = FIELD_LABELS[1];
const TYPE: &str = FIELD_LABELS[2];
const IMAGE: &str = FIELD_LABELS[3];
const VERSIONS: &str = FIELD_LABELS[4];
const DEFAULT_VERSION: &str = FIELD_LABELS[5];
const CONTAINER_PORT: &str = FIELD_LABELS[6];
const HOST_PORT: &str = FIELD_LABELS[7];
const VOLUME: &str = FIELD_LABELS[8];
const PASSWORD: &str = FIELD_LABELS[9];
const PROJECT_ENV: &str = FIELD_LABELS[10];
const TAG_PATTERN: &str = FIELD_LABELS[11];

/// The URL form's one label.
pub const URL_LABEL: &str = "published URL";

/// The fields a kind of several containers edits (D13).
const MULTI_LABELS: [&str; 4] = [NAME, VERSIONS, DEFAULT_VERSION, TAG_PATTERN];

/// The `type` field holds no type.
pub const TYPE_REFUSAL: &str = "`type` is one of database, cache, queue, cloud_emulator, \
                                object_storage, search, custom_image";

/// A port field holds no port.
pub const PORT_REFUSAL: &str = "a port is a number from 1 to 65535";

/// A `project env` entry without `=`.
pub const PROJECT_ENV_REFUSAL: &str = "`project env` is `NAME=template; NAME=template`";

/// The container and port a new kind starts with (D13).
const NEW_KEY: &str = "main";

/// How many registry tags a new kind keeps by default (the file's default, D2).
const NEW_MAX_VERSIONS: u16 = 10;

/// The separator of a row's segments.
const DOT: &str = " \u{b7} ";

/// `Settings › Catalogue` (MOD-117 M1 D13).
#[derive(Debug, Default)]
pub struct ComponentCatalogueSection {
    /// The kinds, as the last `ComponentKinds` reply listed them (type, name, slug).
    kinds: Vec<ComponentKind>,
    /// The catalogue state; `None` before any apply.
    state: Option<ComponentCatalogueState>,
    /// Whether any read has answered yet: before it, the pane says [`NOT_READ`].
    read: bool,
    /// `Some(message)` after `Failed { request: READ_NAME }`.
    unavailable: Option<String>,
    /// 0 is the source row; `n` is `kinds[n - 1]`. No wrap.
    cursor: usize,
    /// What the section is doing.
    mode: Mode,
    /// `U`'s update is in flight: a second waits for its answer; the rest of the section works
    /// (an edit's compare-and-set covers the race).
    updating: bool,
    /// The write in flight, by request name; one at a time.
    busy: Option<&'static str>,
    /// The last outcome, on the notice row.
    notice: Option<Notice>,
    /// The last update's report, under the source row.
    last_report: Option<CatalogueUpdateReport>,
    /// The `SetComponentCatalogueUrl` replies still owed (answered by a `ComponentKinds` read;
    /// `busy` keeps at most one in flight, and `App::is_fresh` never drops it on a plain
    /// `ComponentKinds` read).
    urls_owed: usize,
    /// The reads still to come that keep the update's report (MOD-117 M2 T6): the URL saves owed
    /// when the update answered, then the read it asks for; once they are in, the next read drops
    /// it.
    report_reads: usize,
    /// A kind just saved: the next read puts the cursor on it.
    follow: Option<ComponentKindId>,
    /// The list's `(lines, first line drawn)` as of the last render, for the pane's scrollbar.
    scroll: Cell<Option<ScrollSpan>>,
}

/// What the section is doing (D13).
#[derive(Debug, Default)]
enum Mode {
    /// The list and the cursor; captures nothing.
    #[default]
    Browsing,
    /// `n` or `e`: a kind form, or the URL form on the source row.
    Form(Editor),
    /// `d` on a person's kind: the y/n question, then the delete in flight.
    Deleting {
        /// The kind the question names.
        id: ComponentKindId,
        /// Its slug, for the question.
        slug: String,
        /// Whether `y` was pressed.
        sent: bool,
    },
}

/// One line on the notice row.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// Read and move on.
    Info(String),
    /// Has to be acted on, drawn in `theme.error`.
    Error(String),
}

impl Notice {
    /// The sentence.
    fn text(&self) -> &str {
        match self {
            Self::Info(text) | Self::Error(text) => text,
        }
    }
}

/// An open form. `Debug` hand-written: labels and focus only, never typed text.
struct Editor {
    /// What a save writes.
    target: Target,
    /// The inputs.
    fields: Vec<Field>,
    /// Index into `fields`.
    focus: usize,
}

impl core::fmt::Debug for Editor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let target = match &self.target {
            Target::Url => "url",
            Target::New => "new",
            Target::Edit { .. } => "edit",
        };
        f.debug_struct("Editor")
            .field("target", &target)
            .field(
                "fields",
                &self
                    .fields
                    .iter()
                    .map(|field| field.label)
                    .collect::<Vec<_>>(),
            )
            .field("focus", &self.focus)
            .finish()
    }
}

/// What an open form writes.
enum Target {
    /// The published URL (`e` on the source row).
    Url,
    /// A new person's kind (`n`).
    New,
    /// One kind under CAS (`e` on a kind).
    Edit {
        /// The kind as the form opened on it: its id, its token (`updated_at`) and the spec the
        /// fields left out keep. Boxed: a row is large.
        opened: Box<ComponentKind>,
    },
}

/// One labelled input.
struct Field {
    /// One of [`FIELD_LABELS`], or [`URL_LABEL`].
    label: &'static str,
    /// The buffer.
    input: TextField,
}

impl Field {
    /// A field holding `text`.
    fn new(label: &'static str, text: &str) -> Self {
        Self {
            label,
            input: TextField::with_text(text),
        }
    }

    /// What was typed. Never masked here.
    fn text(&self) -> &str {
        self.input.text().unwrap_or_default()
    }
}

/// A refusal before anything is sent: the field it names and the sentence.
#[derive(Debug)]
struct Refusal {
    /// The field the focus moves to.
    field: &'static str,
    /// The sentence.
    reason: String,
}

impl Refusal {
    /// A refusal naming `field`.
    fn at(field: &'static str, reason: impl Into<String>) -> Self {
        Self {
            field,
            reason: reason.into(),
        }
    }
}

impl ComponentCatalogueSection {
    /// Stable identity.
    pub const ID: SectionId = SectionId("component_catalogue");

    /// A section with nothing read yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The kind under the cursor; `None` on the source row.
    fn selected(&self) -> Option<&ComponentKind> {
        self.cursor
            .checked_sub(1)
            .and_then(|index| self.kinds.get(index))
    }

    /// Puts the cursor back inside the list after a read replaced the rows.
    fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.kinds.len());
    }

    /// Sends one write and holds the guard until its answer.
    fn send(&mut self, request: StoreRequest, ctx: &Ctx<'_>) {
        self.busy = Some(request.name());
        if matches!(request, StoreRequest::SetComponentCatalogueUrl { .. }) {
            // Its answer is a read (`App::is_fresh` lets it arrive alongside `ComponentKinds`).
            self.urls_owed += 1;
        }
        ctx.request(request);
    }

    /// Asks for the kinds again; `App::is_fresh` keeps at most one `ComponentKinds` reply live,
    /// so no counter is kept for it.
    fn read_again(&mut self, ctx: &Ctx<'_>) {
        ctx.request(StoreRequest::ComponentKinds);
    }

    /// The stack of the current mode: the only place a mode maps to its keys.
    fn stack(&self) -> Stack<'static> {
        match &self.mode {
            Mode::Browsing => views::COMPONENT_CATALOGUE_BROWSE,
            Mode::Form(_) => views::COMPONENT_CATALOGUE_FORM,
            Mode::Deleting { .. } => views::COMPONENT_CATALOGUE_DELETE,
        }
    }

    /// One key in Browse, through `COMPONENT_CATALOGUE_BROWSE`.
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::COMPONENT_CATALOGUE_BROWSE, chord) {
            match act {
                Act::ListDown => {
                    if self.cursor < self.kinds.len() {
                        self.cursor += 1;
                    }
                }
                Act::ListUp => self.cursor = self.cursor.saturating_sub(1),
                Act::CatalogueUpdate => self.update(ctx),
                Act::New | Act::Edit | Act::Delete => self.open(act, ctx.keys()),
                _ => continue, // a global act (or `settings.*`, which the tab took first)
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// `U`: one update at a time; a second is ignored until the first answers.
    fn update(&mut self, ctx: &Ctx<'_>) {
        if self.unavailable.is_some() || self.updating {
            return;
        }
        self.updating = true;
        self.notice = Some(Notice::Info(UPDATING.to_owned()));
        ctx.request(StoreRequest::UpdateComponentCatalogue);
    }

    /// `n`, `e` or `d` in Browse.
    fn open(&mut self, act: Act, keys: &Keys) {
        if self.unavailable.is_some() || !self.read {
            return;
        }
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let (mode, notice) = match (act, self.selected()) {
            (Act::New, _) => (Mode::Form(Editor::create()), None),
            (Act::Edit, None) => (Mode::Form(Editor::url(self.state.as_ref())), None),
            (Act::Edit, Some(kind)) => (Mode::Form(Editor::edit(kind)), None),
            (Act::Delete, None) => {
                self.notice = Some(Notice::Error(NO_KIND.to_owned()));
                return;
            }
            (Act::Delete, Some(kind)) if kind.origin == KindOrigin::Bundled => {
                self.notice = Some(Notice::Error(component_kind_is_bundled(&kind.slug)));
                return;
            }
            (Act::Delete, Some(kind)) => {
                let question = asked(
                    &delete_question(&kind.slug),
                    &answers(keys, views::COMPONENT_CATALOGUE_DELETE),
                );
                (
                    Mode::Deleting {
                        id: kind.id,
                        slug: kind.slug.clone(),
                        sent: false,
                    },
                    Some(Notice::Info(question)),
                )
            }
            _ => return,
        };
        self.mode = mode;
        self.notice = notice;
    }

    /// One key while a form is open: the focused field first, then the form's navigation
    /// through `COMPONENT_CATALOGUE_FORM`.
    fn on_form_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let Mode::Form(editor) = &mut self.mode else {
            return Handled::Pass;
        };
        let outcome = match editor.fields.get_mut(editor.focus) {
            Some(field) => field.input.on_key(key),
            None => FieldOutcome::Pass,
        };
        match outcome {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Submit => {
                self.save(ctx);
                Handled::Consumed
            }
            FieldOutcome::Cancel => {
                self.mode = Mode::Browsing;
                self.notice = None;
                Handled::Consumed
            }
            FieldOutcome::Pass => {
                let stack = views::COMPONENT_CATALOGUE_FORM;
                let chord = ctx.pressed(&key);
                let len = editor.fields.len().max(1);
                match ctx.keys().actions(stack, chord).first() {
                    Some(Act::FormNextField) => editor.focus = (editor.focus + 1) % len,
                    Some(Act::FormPrevField) => editor.focus = (editor.focus + len - 1) % len,
                    _ => return modal_rest(stack, chord),
                }
                Handled::Consumed
            }
        }
    }

    /// A save: the URL, a new kind or an edit, each checked by the store's own rule first.
    fn save(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Mode::Form(editor) = &mut self.mode else {
            return;
        };
        let request = match editor.request() {
            Ok(Some(request)) => request,
            Ok(None) => {
                self.mode = Mode::Browsing;
                self.notice = Some(Notice::Info(UNCHANGED.to_owned()));
                return;
            }
            Err(refusal) => {
                editor.focus_on(refusal.field);
                self.notice = Some(Notice::Error(refusal.reason));
                return;
            }
        };
        if let StoreRequest::AddComponentKind { new } = &request {
            self.follow = Some(new.id);
        }
        self.notice = None;
        self.send(request, ctx);
    }

    /// One key in the delete question, through `COMPONENT_CATALOGUE_DELETE`.
    fn on_delete_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let stack = views::COMPONENT_CATALOGUE_DELETE;
        let chord = ctx.pressed(&key);
        let Mode::Deleting { id, sent, .. } = &mut self.mode else {
            return Handled::Pass;
        };
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmYes | Act::ConfirmNo) if *sent => Handled::Consumed,
            Some(Act::ConfirmYes) => {
                *sent = true;
                let request = StoreRequest::DeleteComponentKind { id: *id };
                self.notice = None;
                self.send(request, ctx);
                Handled::Consumed
            }
            Some(Act::ConfirmNo) => {
                self.mode = Mode::Browsing;
                self.notice = None;
                Handled::Consumed
            }
            _ => modal_rest(stack, chord),
        }
    }

    /// A read answered: the rows, the state, the cursor and the report's lifetime.
    fn on_kinds(&mut self, kinds: &[ComponentKind], state: Option<&ComponentCatalogueState>) {
        self.kinds = kinds.to_vec();
        self.state = state.cloned();
        self.read = true;
        self.unavailable = None;
        if self.report_reads > 0 {
            // A URL save owed when the update answered, or the update's own read: the report stays.
            self.report_reads -= 1;
        } else {
            self.last_report = None;
        }
        if let Some(id) = self.follow.take()
            && let Some(index) = self.kinds.iter().position(|kind| kind.id == id)
        {
            self.cursor = index + 1;
        }
        self.clamp();
        if self.busy == Some(REQUEST_NAMES[4]) {
            // The URL was saved: the read is its answer.
            self.busy = None;
            self.urls_owed = self.urls_owed.saturating_sub(1);
            if matches!(&self.mode, Mode::Form(editor) if matches!(editor.target, Target::Url)) {
                self.mode = Mode::Browsing;
            }
            self.notice = Some(Notice::Info(url_saved(self.state.as_ref())));
        }
    }

    /// A kind was added or edited: the form closes and the list is read again.
    fn on_saved(&mut self, row: &ComponentKind, ctx: &Ctx<'_>) {
        if !matches!(self.busy, Some(name) if name == REQUEST_NAMES[1] || name == REQUEST_NAMES[2])
        {
            return;
        }
        self.busy = None;
        if let Some(at) = self.kinds.iter().position(|kind| kind.id == row.id) {
            self.kinds[at] = row.clone();
        } else {
            self.kinds.push(row.clone());
        }
        self.follow = Some(row.id);
        self.mode = Mode::Browsing;
        self.notice = Some(Notice::Info(format!("saved `{}`", row.slug)));
        self.read_again(ctx);
    }

    /// An edit's token was spent: the open form reloads the kind as it is now and says so.
    fn on_stale(&mut self, row: &ComponentKind) {
        if self.busy == Some(REQUEST_NAMES[2]) {
            self.busy = None;
        }
        if let Some(at) = self.kinds.iter().position(|kind| kind.id == row.id) {
            self.kinds[at] = row.clone();
        }
        let editing = matches!(
            &self.mode,
            Mode::Form(Editor { target: Target::Edit { opened }, .. }) if opened.id == row.id
        );
        if editing {
            let focus = match &self.mode {
                Mode::Form(editor) => editor.focus,
                _ => 0,
            };
            let mut editor = Editor::edit(row);
            editor.focus = focus.min(editor.fields.len().saturating_sub(1));
            self.mode = Mode::Form(editor);
            self.notice = Some(Notice::Error(CHANGED_SINCE_OPENED.to_owned()));
        } else {
            self.notice = Some(Notice::Error(CHANGED_ELSEWHERE.to_owned()));
        }
    }

    /// The source row, the report and the kinds as a kit list, or the empty states.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let width = usize::from(area.width.saturating_sub(1));
        if let Some(why) = &self.unavailable {
            let lines: Vec<Line<'static>> = wrapped(&format!("{UNAVAILABLE}: {why}"), width.max(1))
                .into_iter()
                .map(|line| notice(&line, Tone::Error, theme))
                .collect();
            frame.render_widget(Paragraph::new(lines), area);
            return;
        }
        if !self.read {
            frame.render_widget(
                Paragraph::new(vec![Line::styled(NOT_READ, theme.dim)]),
                area,
            );
            return;
        }
        let rows = self.rows(width, Utc::now(), theme);
        let total = rows.len();
        let selected = rows
            .iter()
            .position(|(cursor, _)| *cursor == Some(self.cursor))
            .unwrap_or(0);
        let block_end = rows
            .iter()
            .rposition(|(cursor, _)| *cursor == Some(self.cursor))
            .unwrap_or(selected);
        let rows: Vec<list::Row<'static>> = rows.into_iter().map(|(_, row)| row).collect();
        let offset =
            list::scroll_into_view(block_end, 0, usize::from(area.height), total).min(selected);
        list::render(
            frame,
            area,
            &rows,
            Some(selected),
            offset,
            ctx.accent(),
            theme,
        );
        self.scroll.set(Some(ScrollSpan::new(total, offset)));
    }

    /// Every list row, each with the cursor position it belongs to (`None` for a type header):
    /// the source row (and the report under it), then the kinds under their type, the cursor
    /// kind's versions, containers and project env wrapped beneath it.
    fn rows(
        &self,
        width: usize,
        now: DateTime<Utc>,
        theme: &Theme,
    ) -> Vec<(Option<usize>, list::Row<'static>)> {
        let item = |text: String| list::Row {
            line: Line::styled(text, theme.base),
            kind: RowKind::Item,
        };
        let note = |text: String| list::Row {
            line: Line::styled(text, theme.dim),
            kind: RowKind::Note,
        };
        let detail_width = width.saturating_sub(4).max(1);
        let mut rows = vec![(Some(0), item(source_line(self.state.as_ref(), now)))];
        if let Some(report) = &self.last_report {
            for line in wrapped(&report_line(report), detail_width) {
                rows.push((Some(0), note(format!("    {line}"))));
            }
        }
        let mut group = None;
        for (index, kind) in self.kinds.iter().enumerate() {
            let kind_type = kind.spec.component_type;
            if group != Some(kind_type) {
                group = Some(kind_type);
                rows.push((
                    None,
                    list::Row {
                        line: Line::styled(kind_type.label().to_owned(), theme.title),
                        kind: RowKind::Note,
                    },
                ));
            }
            let at = index + 1;
            rows.push((Some(at), item(kind_line(kind))));
            if at == self.cursor {
                for detail in detail_lines(kind) {
                    for line in wrapped(&detail, detail_width) {
                        rows.push((Some(at), note(format!("    {line}"))));
                    }
                }
            }
        }
        rows
    }

    /// The pane while a form is open.
    fn form_lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let Mode::Form(editor) = &self.mode else {
            return Vec::new();
        };
        let theme = ctx.theme;
        let mut lines = vec![Line::styled(editor.header(), theme.base)];
        if matches!(editor.target, Target::Url) {
            lines.push(Line::styled(URL_HELP, theme.dim));
        }
        lines.push(Line::default());
        lines.extend(editor.form().lines(width, ctx.accent(), theme));
        lines
    }

    /// The notice row's lines, wrapped: the last outcome, else [`UPDATING`] while the update runs.
    fn notice_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let updating = Notice::Info(UPDATING.to_owned());
        let said = match &self.notice {
            Some(said) => said,
            None if self.updating => &updating,
            None => return Vec::new(),
        };
        let tone = match said {
            Notice::Error(_) => Tone::Error,
            Notice::Info(_) => Tone::Info,
        };
        wrapped(said.text(), usize::from(width).max(1))
            .into_iter()
            .map(|line| notice(&line, tone, theme))
            .collect()
    }

    /// The hint spec for the mode.
    fn hint_spec(&self) -> HintSpec {
        match &self.mode {
            Mode::Browsing if self.unavailable.is_some() || !self.read => HINT_UNAVAILABLE,
            Mode::Browsing if self.updating => HINT_UPDATING,
            Mode::Browsing => HINT_BROWSE,
            Mode::Form(_) => HINT_FORM,
            Mode::Deleting { .. } => HINT_DELETING,
        }
    }
}

impl Editor {
    /// `n`: the empty kind form (type `custom_image`; one container and one port `main`).
    fn create() -> Self {
        let mut fields: Vec<Field> = FIELD_LABELS
            .iter()
            .map(|label| Field::new(label, ""))
            .collect();
        fields[2] = Field::new(TYPE, ComponentType::CustomImage.as_str());
        Self {
            target: Target::New,
            fields,
            focus: 0,
        }
    }

    /// `e` on the source row: the URL, blank for the built-in one.
    fn url(state: Option<&ComponentCatalogueState>) -> Self {
        let url = state.and_then(|state| state.url.as_deref()).unwrap_or("");
        Self {
            target: Target::Url,
            fields: vec![Field::new(URL_LABEL, url)],
            focus: 0,
        }
    }

    /// `e` on a kind: every field of a one-container kind but the slug, or the four a kind of
    /// several containers edits (D13), prefilled.
    fn edit(kind: &ComponentKind) -> Self {
        let spec = &kind.spec;
        let text = |label: &str| -> String {
            let container = spec.containers.first();
            let port = container.and_then(|container| container.ports.first());
            match label {
                NAME => spec.name.clone(),
                TYPE => spec.component_type.as_str().to_owned(),
                IMAGE => container.map(|c| c.image.clone()).unwrap_or_default(),
                VERSIONS => spec.versions.join(", "),
                DEFAULT_VERSION => spec.default_version.clone(),
                CONTAINER_PORT => port.map(|p| p.container.to_string()).unwrap_or_default(),
                HOST_PORT => port.map(|p| p.host.to_string()).unwrap_or_default(),
                VOLUME => container.and_then(|c| c.volume.clone()).unwrap_or_default(),
                PASSWORD => spec
                    .password
                    .as_ref()
                    .map(|password| password.container_var.clone())
                    .unwrap_or_default(),
                PROJECT_ENV => container
                    .map(|c| {
                        c.project_env
                            .iter()
                            .map(|env| format!("{}={}", env.name, env.value))
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default(),
                TAG_PATTERN => spec.tag_pattern.clone().unwrap_or_default(),
                _ => String::new(),
            }
        };
        let labels: &[&'static str] = if spec.containers.len() > 1 {
            &MULTI_LABELS
        } else {
            &FIELD_LABELS[1..]
        };
        Self {
            fields: labels
                .iter()
                .map(|label| Field::new(label, &text(label)))
                .collect(),
            target: Target::Edit {
                opened: Box::new(kind.clone()),
            },
            focus: 0,
        }
    }

    /// The text of the field labelled `label`; `None` when the form has no such field.
    fn text(&self, label: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| field.label == label)
            .map(Field::text)
    }

    /// Moves the focus to the field a refusal names, or to the first when it names none here.
    fn focus_on(&mut self, label: &str) {
        self.focus = self
            .fields
            .iter()
            .position(|field| field.label == label)
            .unwrap_or(self.focus);
    }

    /// The request a save sends, `Ok(None)` when it would write what is stored, or the refusal
    /// that keeps it unsent.
    fn request(&self) -> Result<Option<StoreRequest>, Refusal> {
        match &self.target {
            Target::Url => {
                let typed = self.text(URL_LABEL).unwrap_or_default().trim();
                if typed.is_empty() {
                    return Ok(Some(StoreRequest::SetComponentCatalogueUrl { url: None }));
                }
                if let Some(why) = catalogue_url_refusal(typed) {
                    return Err(Refusal::at(URL_LABEL, why));
                }
                Ok(Some(StoreRequest::SetComponentCatalogueUrl {
                    url: Some(typed.to_owned()),
                }))
            }
            Target::New => {
                let slug = self.text(SLUG).unwrap_or_default().trim().to_owned();
                let spec = self.spec(&new_spec())?;
                if let Some(why) = spec.refusal(&slug) {
                    return Err(Refusal::at(refused_field(&why), why));
                }
                Ok(Some(StoreRequest::AddComponentKind {
                    new: Box::new(NewComponentKind {
                        id: ComponentKindId::new(),
                        slug,
                        spec,
                    }),
                }))
            }
            Target::Edit { opened } => {
                let spec = self.spec(&opened.spec)?;
                if let Some(why) = spec.refusal(&opened.slug) {
                    return Err(Refusal::at(refused_field(&why), why));
                }
                if spec == opened.spec {
                    return Ok(None);
                }
                Ok(Some(StoreRequest::EditComponentKind {
                    id: opened.id,
                    expected: opened.updated_at,
                    spec: Box::new(spec),
                }))
            }
        }
    }

    /// `base` with every field the form holds written over it.
    fn spec(&self, base: &ComponentKindSpec) -> Result<ComponentKindSpec, Refusal> {
        let mut spec = base.clone();
        if let Some(name) = self.text(NAME) {
            spec.name = name.trim().to_owned();
        }
        if let Some(word) = self.text(TYPE) {
            spec.component_type =
                parse_type(word).ok_or_else(|| Refusal::at(TYPE, TYPE_REFUSAL))?;
        }
        if let Some(versions) = self.text(VERSIONS) {
            spec.versions = versions
                .split(',')
                .map(str::trim)
                .filter(|version| !version.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(default) = self.text(DEFAULT_VERSION) {
            spec.default_version = default.trim().to_owned();
        }
        if let Some(pattern) = self.text(TAG_PATTERN) {
            let pattern = pattern.trim();
            spec.tag_pattern = (!pattern.is_empty()).then(|| pattern.to_owned());
        }
        if let Some(var) = self.text(PASSWORD) {
            let var = var.trim();
            spec.password = if var.is_empty() {
                None
            } else {
                Some(PasswordSpec {
                    container_var: var.to_owned(),
                    project_var: spec
                        .password
                        .as_ref()
                        .and_then(|password| password.project_var.clone()),
                })
            };
        }
        if spec.containers.len() == 1 {
            let label = spec.name.clone();
            let is_new = matches!(self.target, Target::New);
            let container = &mut spec.containers[0];
            if is_new {
                container.label = label;
            }
            self.container(container)?;
        }
        Ok(spec)
    }

    /// The one container's fields written over `container`.
    fn container(&self, container: &mut KindContainer) -> Result<(), Refusal> {
        if let Some(image) = self.text(IMAGE) {
            container.image = image.trim().to_owned();
        }
        if let Some(volume) = self.text(VOLUME) {
            let volume = volume.trim();
            container.volume = (!volume.is_empty()).then(|| volume.to_owned());
        }
        if let Some(env) = self.text(PROJECT_ENV) {
            container.project_env = parse_project_env(env)?;
        }
        let (Some(inside), Some(host)) = (self.text(CONTAINER_PORT), self.text(HOST_PORT)) else {
            return Ok(());
        };
        let inside = inside.trim();
        if inside.is_empty() {
            if !container.ports.is_empty() {
                container.ports.remove(0);
            }
            return Ok(());
        }
        let inside = parse_port(inside).ok_or_else(|| Refusal::at(CONTAINER_PORT, PORT_REFUSAL))?;
        let host = match host.trim() {
            "" => inside,
            typed => parse_port(typed).ok_or_else(|| Refusal::at(HOST_PORT, PORT_REFUSAL))?,
        };
        match container.ports.first_mut() {
            Some(port) => {
                port.container = inside;
                port.host = host;
            }
            None => container.ports.push(KindPort {
                name: NEW_KEY.to_owned(),
                container: inside,
                host,
            }),
        }
        Ok(())
    }

    /// The pane's first line.
    fn header(&self) -> String {
        match &self.target {
            Target::Url => "the published catalogue URL".to_owned(),
            Target::New => "new component kind".to_owned(),
            Target::Edit { opened } if opened.spec.containers.len() > 1 => format!(
                "edit `{}` ({} containers: name, versions and tags only)",
                opened.slug,
                opened.spec.containers.len()
            ),
            Target::Edit { opened } => format!("edit `{}`", opened.slug),
        }
    }

    /// The fields as a kit form, the focused one carrying the marker.
    fn form(&self) -> Form<'_> {
        self.fields
            .iter()
            .fold(Form::new(), |form, field| {
                form.field(form::Field::new(field.label, Value::Text(&field.input)))
            })
            .focus(self.focus)
            .editing(true)
    }
}

/// The spec a new kind starts from (D13): a custom image, one container and one port `main`
/// (the port is added once a container port is typed).
fn new_spec() -> ComponentKindSpec {
    ComponentKindSpec {
        component_type: ComponentType::CustomImage,
        name: String::new(),
        description: String::new(),
        versions: Vec::new(),
        default_version: String::new(),
        tag_pattern: None,
        max_versions: NEW_MAX_VERSIONS,
        password: None,
        services: None,
        containers: vec![KindContainer {
            key: NEW_KEY.to_owned(),
            label: String::new(),
            image: String::new(),
            ports: Vec::new(),
            volume: None,
            docker_socket: false,
            default_on: true,
            command: Vec::new(),
            serves: Vec::new(),
            env: std::collections::BTreeMap::new(),
            project_env: Vec::new(),
            healthcheck: None,
        }],
    }
}

/// The field a store refusal is about, by the words it opens with; the name otherwise.
fn refused_field(why: &str) -> &'static str {
    let lower = why.to_ascii_lowercase();
    [
        ("slug", SLUG),
        ("default", DEFAULT_VERSION),
        ("version", VERSIONS),
        ("tag", TAG_PATTERN),
        ("image", IMAGE),
        ("volume", VOLUME),
        ("password", PASSWORD),
        ("project_env", PROJECT_ENV),
        ("placeholder", PROJECT_ENV),
        ("port", CONTAINER_PORT),
    ]
    .into_iter()
    .find(|(word, _)| lower.contains(word))
    .map_or(NAME, |(_, field)| field)
}

/// A type by its stored word (`custom_image`) or the words a person reads (`custom image`).
fn parse_type(word: &str) -> Option<ComponentType> {
    let word = word.trim();
    ComponentType::ALL
        .iter()
        .copied()
        .find(|kind| kind.as_str() == word || kind.label() == word)
}

/// A port from 1 to 65535.
fn parse_port(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|port| *port >= 1)
}

/// `NAME=template; NAME=template`, blank entries dropped.
fn parse_project_env(text: &str) -> Result<Vec<EnvTemplate>, Refusal> {
    text.split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .split_once('=')
                .map(|(name, value)| EnvTemplate {
                    name: name.trim().to_owned(),
                    value: value.trim().to_owned(),
                })
                .ok_or_else(|| Refusal::at(PROJECT_ENV, PROJECT_ENV_REFUSAL))
        })
        .collect()
}

/// The source row (D13): `published · <url>` or [`BUNDLED_ONLY`], then `r<revision> · updated
/// <age>` (or [`NEVER_APPLIED`]).
fn source_line(state: Option<&ComponentCatalogueState>, now: DateTime<Utc>) -> String {
    let url = state
        .and_then(|state| state.url.as_deref())
        .or(PUBLISHED_CATALOGUE_URL);
    let source = match url {
        Some(url) => format!("{PUBLISHED}{DOT}{url}"),
        None => BUNDLED_ONLY.to_owned(),
    };
    match state {
        Some(state) => format!(
            "{source}{DOT}r{}{DOT}updated {}",
            state.revision,
            state.updated_ago(now)
        ),
        None => format!("{source}{DOT}{NEVER_APPLIED}"),
    }
}

/// An update's report on one line (D13): `added 2 · updated 3 · 14 versions · kept 1 edited ·
/// failed: floci (…)`, with what else it did where it did anything.
pub(crate) fn report_line(report: &CatalogueUpdateReport) -> String {
    let outcome = &report.outcome;
    let versions: usize = outcome.versions_added.values().map(Vec::len).sum();
    let mut parts = vec![
        format!("added {}", outcome.added.len()),
        format!("updated {}", outcome.updated.len()),
        format!("{versions} versions"),
    ];
    if !outcome.kept_edited.is_empty() {
        parts.push(format!("kept {} edited", outcome.kept_edited.len()));
    }
    if !outcome.conflicted.is_empty() {
        parts.push(format!("conflicted: {}", outcome.conflicted.join(", ")));
    }
    if !outcome.shadowed.is_empty() {
        parts.push(format!("yours kept: {}", outcome.shadowed.join(", ")));
    }
    if !outcome.unpublished.is_empty() {
        parts.push(format!(
            "no longer published: {}",
            outcome.unpublished.join(", ")
        ));
    }
    if !outcome.newer_format.is_empty() {
        parts.push(format!(
            "from a newer htui: {}",
            outcome.newer_format.join(", ")
        ));
    }
    if let Some((file, stored)) = outcome.file_skipped {
        parts.push(format!("file r{file} is older than r{stored}: kinds kept"));
    }
    if let CatalogueSourceUsed::Bundled { reason, .. } = &report.used {
        parts.push(format!("{BUNDLED} file: {reason}"));
    }
    if !report.tag_failures.is_empty() {
        let failed: Vec<String> = report
            .tag_failures
            .iter()
            .map(|(slug, why)| format!("{slug} ({why})"))
            .collect();
        parts.push(format!("failed: {}", failed.join(", ")));
    }
    parts.join(DOT)
}

/// A kind's row (D13): `Name · slug · image:default · :port[+n] · bundled|bundled, edited|user`.
fn kind_line(kind: &ComponentKind) -> String {
    let spec = &kind.spec;
    let mut parts = vec![spec.name.clone(), kind.slug.clone()];
    if let Some(container) = spec.containers.first() {
        parts.push(format!("{}:{}", container.image, spec.default_version));
    }
    let mut ports = spec
        .containers
        .iter()
        .flat_map(|container| container.ports.iter());
    if let Some(first) = ports.next() {
        let more = ports.count();
        parts.push(if more == 0 {
            format!(":{}", first.host)
        } else {
            format!(":{}+{more}", first.host)
        });
    }
    parts.push(origin_word(kind).to_owned());
    parts.join(DOT)
}

/// Where a kind came from, in words.
fn origin_word(kind: &ComponentKind) -> &'static str {
    match (kind.origin, kind.edited) {
        (KindOrigin::User, _) => USER,
        (KindOrigin::Bundled, true) => BUNDLED_EDITED,
        (KindOrigin::Bundled, false) => BUNDLED,
    }
}

/// The cursor kind's detail (D13): its versions, each container and the project env.
fn detail_lines(kind: &ComponentKind) -> Vec<String> {
    let spec = &kind.spec;
    let mut lines = vec![format!(
        "versions {} (default {})",
        spec.versions.join(", "),
        spec.default_version
    )];
    if kind.spec_format > COMPONENT_SPEC_FORMAT {
        lines.push(format!(
            "written by a newer htui (format {}); edit it there",
            kind.spec_format
        ));
    }
    let several = spec.containers.len() > 1;
    for container in &spec.containers {
        let mut parts = vec![format!("{}: {}", container.key, container.image)];
        for port in &container.ports {
            parts.push(format!(
                "{} {}\u{2192}{}",
                port.name, port.host, port.container
            ));
        }
        if let Some(volume) = &container.volume {
            parts.push(format!("volume {volume}"));
        }
        if several {
            parts.push(if container.default_on { "on" } else { "off" }.to_owned());
        }
        lines.push(parts.join(DOT));
    }
    for env in spec
        .containers
        .iter()
        .flat_map(|container| container.project_env.iter())
    {
        lines.push(format!("{}={}", env.name, env.value));
    }
    lines
}

/// The delete question (D11).
fn delete_question(slug: &str) -> String {
    format!("delete component kind `{}`?", slug.escape_debug())
}

/// What the source row now says after a URL save.
fn url_saved(state: Option<&ComponentCatalogueState>) -> String {
    match state.and_then(|state| state.url.as_deref()) {
        Some(url) => format!("published URL set to {url}"),
        None => "published URL cleared".to_owned(),
    }
}

/// The refusal of a write key while a write is in flight.
fn in_flight(busy: &str) -> String {
    let doing = match busy {
        "add_component_kind" => "adding the kind",
        "edit_component_kind" => "saving the kind",
        "delete_component_kind" => "deleting the kind",
        "set_component_catalogue_url" => "saving the URL",
        _ => "writing",
    };
    format!("still {doing} \u{2014} wait for the store's answer")
}

impl SettingsSection for ComponentCatalogueSection {
    fn id(&self) -> SectionId {
        Self::ID
    }

    fn title(&self) -> &str {
        TITLE
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        // Unscoped: both tables are global.
        vec![StoreRequest::ComponentKinds]
    }

    fn on_scope_change(&mut self, _scope: &Scope) {}

    /// The forms: `h` and `l` are letters there.
    fn captures_input(&self) -> bool {
        matches!(self.mode, Mode::Form(_))
    }

    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        match &mut self.mode {
            Mode::Form(editor) => {
                if let Some(field) = editor.fields.get_mut(editor.focus) {
                    field.input.on_paste(text);
                }
                Handled::Consumed
            }
            Mode::Browsing | Mode::Deleting { .. } => Handled::Pass,
        }
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        match self.mode {
            Mode::Browsing => self.on_browse_key(key, ctx),
            Mode::Form(_) => self.on_form_key(key, ctx),
            Mode::Deleting { .. } => self.on_delete_key(key, ctx),
        }
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::ComponentKinds { kinds, state } => {
                self.on_kinds(kinds, state.as_ref());
            }
            StoreReply::ComponentKindSaved(row) => self.on_saved(row, ctx),
            StoreReply::ComponentKindStale(row) => self.on_stale(row),
            StoreReply::ComponentKindDeleted(id) => {
                if self.busy == Some(REQUEST_NAMES[3]) {
                    self.busy = None;
                }
                if let Mode::Deleting { slug, .. } = &self.mode {
                    self.notice = Some(Notice::Info(format!("deleted `{slug}`")));
                    self.mode = Mode::Browsing;
                }
                self.kinds.retain(|kind| kind.id != *id);
                self.clamp();
                self.read_again(ctx);
            }
            StoreReply::ComponentCatalogueUpdated(report) => {
                self.updating = false;
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|said| said.text() == UPDATING)
                {
                    self.notice = None;
                }
                self.last_report = Some((**report).clone());
                // The URL saves owed now land before the update's own read, and keep the report too.
                self.report_reads = self.urls_owed + 1;
                self.read_again(ctx);
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.report_reads = self.report_reads.saturating_sub(1);
                self.kinds.clear();
                self.state = None;
                self.read = true;
                self.unavailable = Some(message.clone());
                self.clamp();
            }
            StoreReply::Failed { request, message } if *request == UPDATE_NAME => {
                self.updating = false;
                self.notice = Some(Notice::Error(message.clone()));
                self.read_again(ctx);
            }
            StoreReply::Failed { request, message }
                if REQUEST_NAMES[1..5].contains(request) && self.busy == Some(*request) =>
            {
                // The store's sentence, bare (B-11); a form stays open over its text, the delete
                // question closes. A refused URL save owes no read.
                if *request == REQUEST_NAMES[4] {
                    self.urls_owed = self.urls_owed.saturating_sub(1);
                    self.report_reads = self.report_reads.saturating_sub(1);
                }
                self.busy = None;
                self.follow = None;
                if matches!(self.mode, Mode::Deleting { .. }) {
                    self.mode = Mode::Browsing;
                }
                self.notice = Some(Notice::Error(message.clone()));
            }
            _ => {}
        }
    }

    /// Its own read: the pane already says "unavailable".
    fn absorbs_failure(&self, request: &str) -> bool {
        request == READ_NAME
    }

    fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        key_line(keys.hint(self.stack(), self.hint_spec()), theme)
    }

    fn scroll(&self) -> Option<ScrollSpan> {
        self.scroll.get()
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let notice = self.notice_lines(area.width, ctx.theme);
        let [pane, notice_area] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(u16::try_from(notice.len()).unwrap_or(u16::MAX)),
        ])
        .areas(area);
        self.scroll.set(None);
        if matches!(self.mode, Mode::Form(_)) {
            frame.render_widget(Paragraph::new(self.form_lines(pane.width, ctx)), pane);
        } else {
            self.render_list(frame, pane, ctx);
        }
        if let Some(span) = self.scroll.get() {
            self.scroll.set(Some(span.rows(pane)));
        }
        if !notice.is_empty() {
            frame.render_widget(Paragraph::new(notice), notice_area);
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use htui_core::model::CatalogueMergeOutcome;
    use htui_core::store::{ComponentKindStore as _, MemStore};

    use super::*;
    use crate::app::Action;
    use crate::testkit::SectionBench;

    /// The demo store's kinds and catalogue state: the bundled file applied (D10).
    async fn demo() -> (Vec<ComponentKind>, Option<ComponentCatalogueState>) {
        let store = MemStore::demo();
        let kinds = store.component_kinds().await.expect("a memory read");
        let state = store
            .component_catalogue_state()
            .await
            .expect("a memory read");
        (kinds, state)
    }

    /// A bench and a section the demo catalogue was delivered to.
    async fn bench() -> (SectionBench, ComponentCatalogueSection, Vec<ComponentKind>) {
        let (kinds, state) = demo().await;
        let bench = SectionBench::new().await;
        let mut section = ComponentCatalogueSection::new();
        bench.reply(
            &mut section,
            &StoreReply::ComponentKinds {
                kinds: kinds.clone(),
                state,
            },
        );
        let _ = bench.drained();
        (bench, section, kinds)
    }

    /// The store requests emitted since the last drain.
    fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
        bench
            .drained()
            .into_iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    /// The section at 100x30, its lines with the gutter and trailing blanks cut.
    fn lines(bench: &SectionBench, section: &ComponentCatalogueSection) -> Vec<String> {
        bench
            .render_section(section, 100)
            .lines()
            .map(|line| {
                line.chars()
                    .skip(1)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// The frame's words joined by single spaces, so a wrapped sentence reads as one.
    fn flat(bench: &SectionBench, section: &ComponentCatalogueSection) -> String {
        bench
            .render_section(section, 100)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// `text` typed one key at a time (no spaces).
    fn type_text(bench: &SectionBench, section: &mut ComponentCatalogueSection, text: &str) {
        for c in text.chars() {
            bench.key(section, &c.to_string());
        }
    }

    /// Moves the cursor onto the kind `slug`.
    fn select(
        bench: &SectionBench,
        section: &mut ComponentCatalogueSection,
        kinds: &[ComponentKind],
        slug: &str,
    ) {
        let at = kinds
            .iter()
            .position(|kind| kind.slug == slug)
            .expect("the demo has the kind");
        for _ in 0..=at {
            bench.key(section, "j");
        }
    }

    fn report() -> CatalogueUpdateReport {
        let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
        CatalogueUpdateReport {
            used: CatalogueSourceUsed::Published {
                url: "https://example.test/components.toml".to_owned(),
                revision: 2,
            },
            outcome: CatalogueMergeOutcome {
                added: words(&["a", "b"]),
                updated: words(&["c", "d", "e"]),
                kept_edited: [("postgres".to_owned(), words(&["name"]))].into(),
                versions_added: [
                    ("postgres".to_owned(), vec!["15".to_owned(); 10]),
                    ("mysql".to_owned(), vec!["8.0".to_owned(); 4]),
                ]
                .into(),
                ..CatalogueMergeOutcome::default()
            },
            tag_failures: vec![("floci".to_owned(), "registry unreachable".to_owned())],
        }
    }

    #[tokio::test]
    async fn the_rows_group_kinds_by_type_after_the_source_row() {
        let (bench, section, kinds) = bench().await;
        let lines = lines(&bench, &section);
        assert!(lines[0].starts_with(BUNDLED_ONLY), "{lines:#?}");
        assert_eq!(lines[1], "database", "{lines:#?}");
        assert_eq!(
            lines[2], "MySQL \u{b7} mysql \u{b7} mysql:8.4 \u{b7} :3306 \u{b7} bundled",
            "{lines:#?}"
        );
        assert!(
            lines[3].starts_with("PostgreSQL \u{b7} postgres"),
            "{lines:#?}"
        );
        // The headers follow D2's order, each once, over the types the demo holds.
        let headers: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|line| ComponentType::ALL.iter().any(|kind| kind.label() == *line))
            .collect();
        let mut expected: Vec<&str> = kinds
            .iter()
            .map(|kind| kind.spec.component_type.label())
            .collect();
        expected.dedup();
        assert_eq!(headers, expected);
        assert_eq!(
            headers,
            [
                "database",
                "cache",
                "queue",
                "cloud emulator",
                "object storage",
                "search"
            ]
        );
        // The ports past the first are counted: Azurite has three, floci five containers.
        assert!(
            lines.iter().any(|line| line.contains(":10000+2")),
            "{lines:#?}"
        );
        assert!(
            lines.iter().any(|line| line
                .starts_with("floci \u{b7} floci \u{b7} floci/floci:latest \u{b7} :4566+4")),
            "{lines:#?}"
        );
    }

    #[test]
    fn the_source_row_reads_the_url_revision_and_age() {
        assert_eq!(PUBLISHED_CATALOGUE_URL, None, "no URL is built in");
        let now = Utc::now();
        assert_eq!(
            source_line(None, now),
            "bundled only \u{b7} no published URL set \u{b7} not applied yet"
        );
        let mut state = ComponentCatalogueState {
            revision: 1,
            source: htui_core::model::CatalogueSource::Bundled,
            updated_at: now,
            url: None,
        };
        assert_eq!(
            source_line(Some(&state), now),
            "bundled only \u{b7} no published URL set \u{b7} r1 \u{b7} updated today"
        );
        state.revision = 3;
        state.updated_at = now - TimeDelta::days(3);
        state.url = Some("https://example.test/components.toml".to_owned());
        assert_eq!(
            source_line(Some(&state), now),
            "published \u{b7} https://example.test/components.toml \u{b7} r3 \u{b7} updated 3 \
             days ago"
        );
    }

    #[tokio::test]
    async fn u_sends_one_update_and_ignores_a_second_until_it_answers() {
        let (bench, mut section, kinds) = bench().await;
        bench.key(&mut section, "U");
        let sent = requests(&bench);
        assert!(
            matches!(sent.as_slice(), [StoreRequest::UpdateComponentCatalogue]),
            "{sent:?}"
        );
        bench.key(&mut section, "U");
        assert!(requests(&bench).is_empty(), "a second `U` waits");
        assert!(flat(&bench, &section).contains(UPDATING));

        bench.reply(
            &mut section,
            &StoreReply::ComponentCatalogueUpdated(Box::new(report())),
        );
        let sent = requests(&bench);
        assert!(
            matches!(sent.as_slice(), [StoreRequest::ComponentKinds]),
            "the answer asks for the kinds again: {sent:?}"
        );
        bench.key(&mut section, "U");
        assert_eq!(requests(&bench).len(), 1, "the update answered: `U` sends");

        // A refused update ends it too, says why and reads again.
        bench.reply(
            &mut section,
            &StoreReply::Failed {
                request: UPDATE_NAME,
                message: "no agent runtime in this build".to_owned(),
            },
        );
        let sent = requests(&bench);
        assert!(
            matches!(sent.as_slice(), [StoreRequest::ComponentKinds]),
            "{sent:?}"
        );
        assert!(flat(&bench, &section).contains("no agent runtime in this build"));
        bench.key(&mut section, "U");
        assert_eq!(requests(&bench).len(), 1);
        let _ = kinds;
    }

    #[tokio::test]
    async fn n_e_and_d_work_while_an_update_runs() {
        let (bench, mut section, kinds) = bench().await;
        bench.key(&mut section, "U");
        assert_eq!(requests(&bench).len(), 1);

        bench.key(&mut section, "n");
        assert!(section.captures_input(), "`n` opens the form");
        bench.key(&mut section, "esc");
        assert!(!section.captures_input());
        assert!(
            flat(&bench, &section).contains(UPDATING),
            "the update still runs: {}",
            flat(&bench, &section)
        );
        select(&bench, &mut section, &kinds, "postgres");
        bench.key(&mut section, "d");
        assert!(
            flat(&bench, &section).contains(&component_kind_is_bundled("postgres")),
            "`d` answers as it does in Browse: {}",
            flat(&bench, &section)
        );
        bench.key(&mut section, "U");
        assert!(requests(&bench).is_empty(), "`U` still waits");

        // The answer lands under an open form and leaves it open.
        bench.key(&mut section, "e");
        assert!(section.captures_input(), "`e` opens the form");
        bench.reply(
            &mut section,
            &StoreReply::ComponentCatalogueUpdated(Box::new(report())),
        );
        assert!(section.captures_input(), "the form stays open");
        let sent = requests(&bench);
        assert!(
            matches!(sent.as_slice(), [StoreRequest::ComponentKinds]),
            "{sent:?}"
        );
        bench.key(&mut section, "esc");
        bench.key(&mut section, "U");
        assert_eq!(requests(&bench).len(), 1, "the update answered: `U` sends");
    }

    #[tokio::test]
    async fn the_report_line_counts_and_names_failures() {
        assert_eq!(
            report_line(&report()),
            "added 2 \u{b7} updated 3 \u{b7} 14 versions \u{b7} kept 1 edited \u{b7} failed: \
             floci (registry unreachable)"
        );
        let mut bundled = report();
        bundled.used = CatalogueSourceUsed::Bundled {
            revision: 1,
            reason: "no published URL set".to_owned(),
        };
        bundled.tag_failures.clear();
        assert!(
            report_line(&bundled).ends_with("bundled file: no published URL set"),
            "{}",
            report_line(&bundled)
        );
        let mut gone = report();
        gone.outcome.unpublished = vec!["old".to_owned(), "older".to_owned()];
        gone.tag_failures.clear();
        assert_eq!(
            report_line(&gone),
            "added 2 \u{b7} updated 3 \u{b7} 14 versions \u{b7} kept 1 edited \u{b7} no longer \
             published: old, older"
        );

        // Under the source row until the read after the one the update asks for.
        let (bench, mut section, kinds) = bench().await;
        let (_, state) = demo().await;
        bench.key(&mut section, "U");
        bench.reply(
            &mut section,
            &StoreReply::ComponentCatalogueUpdated(Box::new(report())),
        );
        let read = StoreReply::ComponentKinds { kinds, state };
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert!(shown[1].trim().starts_with("added 2"), "{shown:#?}");
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert_eq!(shown[1], "database", "the next read drops it: {shown:#?}");
    }

    /// MOD-117 M2 T6: a read another request asked for (the URL form's save, answered by a
    /// read) lands between the update's answer and the read the update asks for: the report
    /// stays through both, and only the read after the update's own drops it.
    #[tokio::test]
    async fn the_report_lives_until_the_updates_own_read() {
        let (bench, mut section, kinds) = bench().await;
        let (_, state) = demo().await;
        bench.key(&mut section, "U");
        assert_eq!(requests(&bench).len(), 1);
        // The source row's `e`: the URL form, saved while the update runs.
        bench.key(&mut section, "e");
        assert!(
            section.captures_input(),
            "`e` on the source row opens the URL form"
        );
        type_text(&bench, &mut section, "https://example.test/components.toml");
        bench.key(&mut section, "enter");
        let sent = requests(&bench);
        assert!(
            matches!(
                sent.as_slice(),
                [StoreRequest::SetComponentCatalogueUrl { .. }]
            ),
            "{sent:?}"
        );
        bench.reply(
            &mut section,
            &StoreReply::ComponentCatalogueUpdated(Box::new(report())),
        );
        let read = StoreReply::ComponentKinds { kinds, state };
        // The URL save's answer: a read the update did not ask for.
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert!(shown[1].trim().starts_with("added 2"), "{shown:#?}");
        // The update's own read keeps it too.
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert!(shown[1].trim().starts_with("added 2"), "{shown:#?}");
        // The next one drops it.
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert_eq!(shown[1], "database", "the next read drops it: {shown:#?}");

        // Under `App::is_fresh`, a superseded `ComponentKinds` never arrives: a `read_again`
        // before `ComponentCatalogueUpdated` must not leave a phantom read owed.
        bench.key(&mut section, "U");
        bench.reply(
            &mut section,
            &StoreReply::Failed {
                request: UPDATE_NAME,
                message: "transient".to_owned(),
            },
        );
        let _ = requests(&bench); // `ComponentKinds` superseded when the next update answers.
        bench.key(&mut section, "U");
        bench.reply(
            &mut section,
            &StoreReply::ComponentCatalogueUpdated(Box::new(report())),
        );
        let _ = requests(&bench);
        // Only the update's own `ComponentKinds` passes the staleness gate.
        bench.reply(&mut section, &read);
        assert!(lines(&bench, &section)[1].trim().starts_with("added 2"));
        // The very next read drops the report (no drift from the superseded read).
        bench.reply(&mut section, &read);
        let shown = lines(&bench, &section);
        assert_eq!(
            shown[1], "database",
            "no phantom read owed after a superseded ComponentKinds: {shown:#?}"
        );
    }

    #[tokio::test]
    async fn the_form_refuses_an_invalid_spec_without_sending() {
        let (bench, mut section, _) = bench().await;
        bench.key(&mut section, "n");
        assert!(section.captures_input());
        type_text(&bench, &mut section, "Bad");
        bench.key(&mut section, "enter");
        assert!(requests(&bench).is_empty(), "a refused spec is not sent");
        assert!(section.captures_input(), "the form stays open");
        let new_spec = {
            let mut spec = new_spec();
            spec.containers[0].label = String::new();
            spec
        };
        let why = new_spec.refusal("Bad").expect("an empty kind is refused");
        assert!(flat(&bench, &section).contains(&why), "{why}");

        // A bad port is refused by the form itself, at that field.
        bench.key(&mut section, "esc");
        bench.key(&mut section, "n");
        for _ in 0..6 {
            bench.key(&mut section, "tab");
        }
        type_text(&bench, &mut section, "x");
        bench.key(&mut section, "enter");
        assert!(requests(&bench).is_empty());
        assert!(flat(&bench, &section).contains(PORT_REFUSAL));
    }

    #[tokio::test]
    async fn d_on_a_bundled_kind_sends_nothing() {
        let (bench, mut section, kinds) = bench().await;
        select(&bench, &mut section, &kinds, "postgres");
        bench.key(&mut section, "d");
        assert!(requests(&bench).is_empty());
        assert!(!section.captures_input());
        assert!(
            flat(&bench, &section).contains(&component_kind_is_bundled("postgres")),
            "{}",
            flat(&bench, &section)
        );
        // On the source row `d` names no kind either.
        bench.key(&mut section, "k");
        bench.key(&mut section, "k");
        bench.key(&mut section, "d");
        assert!(requests(&bench).is_empty());
        assert!(flat(&bench, &section).contains(NO_KIND));
    }

    #[tokio::test]
    async fn a_multi_container_kind_edits_versions_only() {
        let (bench, mut section, kinds) = bench().await;
        select(&bench, &mut section, &kinds, "floci");
        bench.key(&mut section, "e");
        let shown = flat(&bench, &section);
        for label in MULTI_LABELS {
            assert!(shown.contains(label), "{label}: {shown}");
        }
        for label in [IMAGE, CONTAINER_PORT, VOLUME, PROJECT_ENV, SLUG] {
            assert!(!shown.contains(&format!("{label} ")), "{label}: {shown}");
        }
        bench.key(&mut section, "tab");
        type_text(&bench, &mut section, ",v2");
        bench.key(&mut section, "enter");
        let sent = requests(&bench);
        let floci = kinds
            .iter()
            .find(|kind| kind.slug == "floci")
            .expect("floci");
        let [
            StoreRequest::EditComponentKind {
                id, expected, spec, ..
            },
        ] = sent.as_slice()
        else {
            panic!("one edit: {sent:?}");
        };
        assert_eq!((*id, *expected), (floci.id, floci.updated_at));
        assert_eq!(spec.versions, ["latest", "nightly", "v2"]);
        assert_eq!(spec.containers, floci.spec.containers);
    }

    #[tokio::test]
    async fn a_stale_edit_reloads_the_form_and_says_so() {
        let (bench, mut section, kinds) = bench().await;
        select(&bench, &mut section, &kinds, "mysql");
        bench.key(&mut section, "e");
        type_text(&bench, &mut section, "X");
        bench.key(&mut section, "enter");
        assert_eq!(requests(&bench).len(), 1);

        let mut current = kinds
            .iter()
            .find(|kind| kind.slug == "mysql")
            .expect("mysql")
            .clone();
        current.spec.name = "MySQL8".to_owned();
        current.updated_at += TimeDelta::seconds(1);
        bench.reply(
            &mut section,
            &StoreReply::ComponentKindStale(Box::new(current.clone())),
        );
        let shown = flat(&bench, &section);
        assert!(shown.contains(CHANGED_SINCE_OPENED), "{shown}");
        assert!(
            shown.contains("MySQL8"),
            "the form holds the kind now: {shown}"
        );
        assert!(section.captures_input(), "the form stays open");

        type_text(&bench, &mut section, "Y");
        bench.key(&mut section, "enter");
        let sent = requests(&bench);
        let [StoreRequest::EditComponentKind { expected, spec, .. }] = sent.as_slice() else {
            panic!("one edit: {sent:?}");
        };
        assert_eq!(
            *expected, current.updated_at,
            "the retry carries the new token"
        );
        assert_eq!(spec.name, "MySQL8Y");
    }
}
