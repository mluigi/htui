//! The Backlog's item form (MOD-13 milestone 2): `N` mints an item, `e` edits the selected one,
//! over the seven `version`-covered spec columns (ANA-9 §4.2).
//!
//! [`ItemForm`] is a capturing panel drawn in the detail pane's rect (D8), opened on an
//! [`ItemFormContext`] the worker read through the writer (D3). It is pure — no `Ctx` — and answers
//! the tab with an [`ItemFormOutcome`], as [`FilterForm`](super::filter::FilterForm) does.
//!
//! - **Ctrl+S saves after the widget** (A6, MOD-67 M5 D8): every text widget passes chords, so
//!   the save (`form.save`, resolved through [`views::ITEM_FORM`]) reaches the form, and a rebound
//!   plain save (`f2`) works on every field. `Enter` on a one-line field moves on and never saves
//!   (D8).
//! - **The validator gives early feedback** (D4): `item_spec`'s checks run against the form's
//!   catalogue, and a refusal is the notice line, with nothing sent. The worker runs them again as
//!   the authority.
//! - **An edit sends only what changed** (D5, A4): a widget whose text is still what it opened
//!   with keeps the item's stored value unparsed, so a legacy tag never blocks a title fix; no
//!   change at all is `NOTHING_TO_SAVE`.
//! - **A stale save opens the three-way view** (milestone 3 D3–D5, [`super::divergence`]).
//!   `m`/`t` rebase the form on the head, with a new token and reason `divergence_resolution`.
//!   `Esc` returns to it unchanged.
//! - **Ctrl+E hands Body or Paths to `$EDITOR`** (milestone 4 D1–D5): the form answers
//!   [`ItemFormOutcome::External`] and records the field; [`ItemForm::on_external_edit`] puts the
//!   text back, minus a final newline the editor added (D5). Saving is still Ctrl+S's
//!   compare-and-set.
//! - **The new form's project picker re-reads that project's catalogue** (blueprint E7): kinds,
//!   graphs and repos are per project. Keys are swallowed until the reply re-targets the form.
//!
//! - **A draft opens as a prefilled new-item form** (MOD-112 M5 D12): [`ItemForm::open_draft`]
//!   fills kind, title and body from a pending draft in its target project. Ctrl+S accepts it
//!   (`AcceptDraft`, checked and answered as a mint), `backlog.item.reject_draft` (Ctrl+R)
//!   rejects it, and `Esc` leaves it pending.
//!
//! Redaction (blueprint E10): the form's `Debug` prints lengths, never the body or the paths.

use crossterm::event::KeyEvent;
use htui_core::model::item_spec::{self, NOTHING_TO_SAVE};
use htui_core::model::{
    Draft, DraftRef, EditReason, ItemId, ItemKindId, ItemSpec, ProjectId, ProjectRef, SpecChanges,
    SpecError, StepGraphId,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::divergence::{Divergence, ViewOutcome, rebased_on, still_behind};
use crate::editor::{
    ExternalEdit, ExternalEditOutcome, NO_CHANGES, WAIT_FLAG, edited, strip_added_newline,
    without_controls,
};
use crate::item_writes::{ItemDivergence, ItemFormContext};
use crate::keys::translate::FieldEvent;
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, views};
use crate::store_worker::StoreRequest;
use crate::ui::kit::form::{self, Form, Value};
use crate::ui::kit::text::{self, Tone, wrapped};
use crate::ui::{FieldOutcome, TextArea, TextField, Theme};

/// Lines `PageUp`/`PageDown` move in the paths and body areas.
pub const PAGE: u16 = 5;

/// The shell's hint row on a text field, through the form's stack (`Tab field · Ctrl+s save · Esc
/// cancel` under the defaults).
pub const HINT_TEXT: HintSpec = &[
    Hint::One(Act::FormNextField, "field"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The shell's hint row on a picker: its value keys are `choice.prev`/`next` (`←/→ choose`
/// under the defaults; MOD-115 M2 RV1 H2: the keys in force).
pub const HINT_PICK: HintSpec = &[
    Hint::Glyphs(Act::ChoicePrev, Act::ChoiceNext, "choose"),
    Hint::One(Act::FormNextField, "field"),
    Hint::Text("Esc cancel"),
];

/// The shell's hint row on the paths and body areas (milestone 4 D7): Ctrl+E in place of `Tab
/// field`, which still cycles. Milestone 4 cut it to fit the detail pane; the row it now takes is
/// the terminal's width (MOD-67 M6 T2), but the compose hints share it and their snapshots pin it.
pub const HINT_AREA: HintSpec = &[
    Hint::One(Act::FormExternalEditor, "$EDITOR"),
    Hint::One(Act::FormSave, "save"),
    Hint::Text("Esc cancel"),
];

/// The shell's hint row on a draft's form (MOD-112 M5 D12), on every field: the save accepts,
/// `backlog.item.reject_draft` rejects, `Esc` leaves the draft pending (`Ctrl+s accept · Ctrl+r
/// reject · Esc later` under the defaults; an unbound key drops out).
pub const HINT_DRAFT: HintSpec = &[
    Hint::One(Act::FormSave, "accept"),
    Hint::One(Act::DraftReject, "reject"),
    Hint::Text("Esc later"),
];

/// The refusal of a save in a project without item kinds: an item needs one.
pub const NO_KINDS: &str = "this project has no item kinds; Settings \u{2192} Kinds adds one";

/// Rows the paths area takes.
const PATHS_HEIGHT: u16 = 3;

/// Rows the notice takes at least: a notice (a refusal or `still_behind`) wraps to two at the
/// detail pane's width. A longer notice (a D11 hedge after a long store message) grows into the
/// body's rows, then the fixed rows (review H1).
const NOTICE_HEIGHT: u16 = 2;

/// One focusable part of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The project picker; a new form only (D8).
    Project,
    /// The item-kind picker.
    Kind,
    /// The title, one line.
    Title,
    /// The priority, one line, an `i16`.
    Priority,
    /// The required tags, a comma list.
    Tags,
    /// The step-graph picker: the kind's default or one of the graphs the project may use (its
    /// own, a workspace's that holds it, the library's; MOD-138 D12).
    Graph,
    /// The touched paths, one per line.
    Paths,
    /// The body.
    Body,
}

/// Every field in `Tab` order; an edit form skips the first.
const ORDER: [Field; 8] = [
    Field::Project,
    Field::Kind,
    Field::Title,
    Field::Priority,
    Field::Tags,
    Field::Graph,
    Field::Paths,
    Field::Body,
];

/// What the form is waiting on; it swallows every key but chords meanwhile (D8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// The project picker moved to this project; its catalogue is being read (E7).
    Reloading(ProjectId),
    /// A `MintItem` is in flight, or a draft's `AcceptDraft` (MOD-112 M5 D12), which answers
    /// as a mint.
    Minting,
    /// An `EditItem` is in flight.
    Editing,
    /// A draft's `RejectDraft` is in flight (MOD-112 M5 D12).
    Rejecting,
}

/// What one key did to the form, for the tab to act on.
#[derive(Debug)]
pub enum ItemFormOutcome {
    /// The form edited, moved or refused; it stays open and nothing is sent.
    Stay,
    /// A key the form did not use that [`views::ITEM_FORM`]'s modal layer lets through
    /// (`ctrl-c`, `Ctrl+f`, `F1`): the tab passes it.
    Pass,
    /// `Esc`: close the form, send nothing.
    Cancel,
    /// The new form's project picker moved (E7): read that project's catalogue.
    Reload(ProjectId),
    /// Checked and ready; the form is already `busy`.
    Save(StoreRequest),
    /// Ctrl+E on Body or Paths (milestone 4 D3): hand this text to `$EDITOR`. The outcome comes
    /// back through [`ItemForm::on_external_edit`]; the tab emits `Action::EditExternally`.
    External(ExternalEdit),
}

/// The open item form, new or edit.
///
/// Holds a snapshot of `ctx.projects` from when it opened; the tab drops the form on a scope
/// change, so the snapshot never outlives its scope.
pub struct ItemForm {
    /// `ctx.projects` at open (a new form); empty on an edit, whose project is fixed.
    projects: Vec<ProjectRef>,
    /// The catalogue the form checks against, and for an edit the item and its token.
    context: ItemFormContext,
    /// The chosen kind; `None` only when `context.kinds` is empty.
    kind: Option<ItemKindId>,
    /// The chosen graph; `None` is the kind's default.
    graph: Option<StepGraphId>,
    /// The title as typed.
    title: TextField,
    /// The priority as typed.
    priority: TextField,
    /// The required tags as typed.
    tags: TextField,
    /// The touched paths as typed, one per line.
    paths: TextArea,
    /// The body as typed.
    body: TextArea,
    /// Each widget's text right after open, read back from it: what "unchanged" means (A4).
    opened: Opened,
    /// The focused field; the form opens on Title.
    focus: Field,
    /// A read or write in flight.
    busy: Option<Busy>,
    /// The last refusal or reply, on the form's last rows.
    notice: Option<String>,
    /// The revision reason a save sends: `Edited`, or `DivergenceResolution` once rebased
    /// (milestone 3 D6).
    reason: EditReason,
    /// The open three-way view (milestone 3 D3): while `Some`, every key and paste goes to it,
    /// not the fields.
    resolving: Option<Divergence>,
    /// The field handed to `$EDITOR` (milestone 4 D3) until its outcome comes back. A field, never
    /// text, so `Debug` may print it.
    external: Option<Field>,
    /// MOD-112 M5 D12: the pending draft this new-item form is open on; a save accepts it and
    /// `backlog.item.reject_draft` rejects it. Kept across a project reload.
    draft: Option<DraftRef>,
}

/// The widgets' texts right after open.
struct Opened {
    title: String,
    priority: String,
    tags: String,
    paths: String,
    body: String,
}

/// Lengths only: the body and the paths are prose (blueprint E10).
impl core::fmt::Debug for Opened {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Opened")
            .field("title_len", &self.title.len())
            .field("priority_len", &self.priority.len())
            .field("tags_len", &self.tags.len())
            .field("paths_len", &self.paths.len())
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Never the body or the paths (blueprint E10, the `RequirementForm` precedent): `BacklogTab`
/// derives `Debug`, and the form holds an `Item` whose own `Debug` prints its body.
impl core::fmt::Debug for ItemForm {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ItemForm")
            .field("project", &self.context.project)
            .field(
                "item",
                &self
                    .context
                    .item
                    .as_ref()
                    .map(|item| (item.id, item.key.as_str())),
            )
            .field("kind", &self.kind)
            .field("graph", &self.graph)
            .field("focus", &self.focus)
            .field("busy", &self.busy)
            .field("notice_len", &self.notice.as_ref().map(String::len))
            .field("body_len", &self.body.len())
            .field("paths_len", &self.paths.len())
            .field("reason", &self.reason)
            .field(
                "resolving",
                &self.resolving.as_ref().map(Divergence::head_version),
            )
            .field("external", &self.external)
            .field("draft", &self.draft)
            .finish_non_exhaustive()
    }
}

/// The text each widget opens with.
struct Texts {
    title: String,
    priority: String,
    tags: String,
    paths: String,
    body: String,
}

impl Texts {
    /// A new form's: priority `0`, the rest empty.
    fn blank() -> Self {
        Self {
            title: String::new(),
            priority: "0".to_owned(),
            tags: String::new(),
            paths: String::new(),
            body: String::new(),
        }
    }

    /// A stored spec's, through `tags_text`/`paths_text`.
    fn of(spec: &ItemSpec) -> Self {
        Self {
            title: spec.title.clone(),
            priority: spec.priority.to_string(),
            tags: item_spec::tags_text(&spec.required_tags),
            paths: item_spec::paths_text(&spec.touched_paths),
            body: spec.body.clone(),
        }
    }
}

/// One step through `len` options from `at`, wrapping.
const fn wrap(at: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        at
    } else if forward {
        (at + 1) % len
    } else {
        (at + len - 1) % len
    }
}

/// A field's value: the stored one while its widget still holds the text it opened with (A4),
/// else the widget's text parsed.
fn field<T: Clone>(
    stored: Option<&T>,
    typed: &str,
    opened: &str,
    parse: impl FnOnce(&str) -> Result<T, SpecError>,
) -> Result<T, SpecError> {
    match stored {
        Some(stored) if typed == opened => Ok(stored.clone()),
        _ => parse(typed),
    }
}

impl ItemForm {
    /// `N`: text blank, priority `0`, kind = `kind` when it is one of `context.kinds` else the
    /// first, graph the kind default, focus Title. `projects` is `ctx.projects` (scope order).
    #[must_use]
    pub fn open_new(
        context: ItemFormContext,
        projects: &[ProjectRef],
        kind: Option<ItemKindId>,
    ) -> Self {
        let kind = kind
            .filter(|hint| context.kinds.iter().any(|known| known.id == *hint))
            .or_else(|| context.kinds.first().map(|first| first.id));
        let texts = Texts::blank();
        Self::build(context, projects.to_vec(), kind, None, &texts, &texts)
    }

    /// MOD-112 M5 D12: the new-item form on a pending `draft`, whose target catalogue `context`
    /// is. The picker holds `projects` (scope order) with the target first, named `target` (its
    /// slug, review R1 L4b), when they lack it, the target selected; kind = the draft's when the
    /// catalogue holds it, else the first; title and body the draft's; priority `0`, tags, paths
    /// and graph blank (a person's to set). Focus Title.
    #[must_use]
    pub fn open_draft(
        context: ItemFormContext,
        projects: &[ProjectRef],
        draft: &Draft,
        target: &str,
    ) -> Self {
        let kind = draft
            .kind_id
            .filter(|proposed| context.kinds.iter().any(|known| known.id == *proposed))
            .or_else(|| context.kinds.first().map(|first| first.id));
        let texts = Texts {
            title: draft.title.clone(),
            body: draft.body.clone(),
            ..Texts::blank()
        };
        let mut picker = Vec::with_capacity(projects.len() + 1);
        if !projects
            .iter()
            .any(|known| known.project_id == context.project)
        {
            // Outside the scope's projects (a draft for a project the scope lost): the picker
            // still names it, by the slug the read answered, and offers the scope's after it.
            picker.push(ProjectRef {
                project_id: context.project,
                slug: target.to_owned(),
                name: String::new(),
                position: -1,
            });
        }
        picker.extend_from_slice(projects);
        let mut form = Self::build(context, picker, kind, None, &texts, &texts);
        form.draft = Some(draft.reference());
        form
    }

    /// `e`: every widget from the item's stored spec, through `tags_text`/`paths_text`, focus
    /// Title. `None` when `context.item` is `None`.
    #[must_use]
    pub fn open_edit(context: ItemFormContext) -> Option<Self> {
        let spec = ItemSpec::of(context.item.as_ref()?);
        let texts = Texts::of(&spec);
        Some(Self::build(
            context,
            Vec::new(),
            Some(spec.kind_id),
            spec.step_graph_id,
            &texts,
            &texts,
        ))
    }

    /// D5: the form rebased on the head after `m`/`t`. `opened` holds the head's texts, so A4's
    /// "unchanged keeps the stored value" now means "unchanged from the head"; the widgets hold
    /// `resolved`'s texts; kind and graph are `resolved`'s; the token is `head.version`; the reason
    /// `DivergenceResolution`; focus Title; the notice `rebased_on(head.version, save)`, `save` the
    /// form's save key as `keys` binds it (MOD-67 M6 D4). `None` when `context.item` is `None`
    /// (`open_edit`'s rule).
    #[must_use]
    pub fn open_resolution(
        context: ItemFormContext,
        resolved: &ItemSpec,
        keys: &Keys,
    ) -> Option<Self> {
        let head = context.item.as_ref()?;
        let (opened, version) = (Texts::of(&ItemSpec::of(head)), head.version);
        let mut form = Self::build(
            context,
            Vec::new(),
            Some(resolved.kind_id),
            resolved.step_graph_id,
            &opened,
            &Texts::of(resolved),
        );
        form.reason = EditReason::DivergenceResolution;
        form.notice = Some(rebased_on(
            version,
            keys.label(views::ITEM_FORM, Act::FormSave).as_deref(),
        ));
        Some(form)
    }

    /// The form with its widgets over `shown`, and `opened` read back from throwaway widgets
    /// over `opened`, so the `\r` normalisation applies to both sides alike.
    fn build(
        context: ItemFormContext,
        projects: Vec<ProjectRef>,
        kind: Option<ItemKindId>,
        graph: Option<StepGraphId>,
        opened: &Texts,
        shown: &Texts,
    ) -> Self {
        let (title, priority, tags) = (
            TextField::with_text(&shown.title),
            TextField::with_text(&shown.priority),
            TextField::with_text(&shown.tags),
        );
        let (paths, body) = (
            TextArea::with_text(&shown.paths),
            TextArea::with_text(&shown.body),
        );
        let line = |text: &str| {
            TextField::with_text(text)
                .text()
                .unwrap_or_default()
                .to_owned()
        };
        let area = |text: &str| TextArea::with_text(text).text().to_owned();
        let opened = Opened {
            title: line(&opened.title),
            priority: line(&opened.priority),
            tags: line(&opened.tags),
            paths: area(&opened.paths),
            body: area(&opened.body),
        };
        Self {
            projects,
            context,
            kind,
            graph,
            title,
            priority,
            tags,
            paths,
            body,
            opened,
            focus: Field::Title,
            busy: None,
            notice: None,
            reason: EditReason::Edited,
            resolving: None,
            external: None,
            draft: None,
        }
    }

    /// E7: the reload landed. Kind and graph reset, text kept, busy cleared.
    pub fn retarget(&mut self, context: ItemFormContext) {
        self.kind = context.kinds.first().map(|first| first.id);
        self.graph = None;
        self.context = context;
        self.busy = None;
        self.notice = None;
    }

    /// What the form is waiting on, if anything.
    #[must_use]
    pub const fn busy(&self) -> Option<Busy> {
        self.busy
    }

    /// The draft the form is open on (MOD-112 M5 D12); `None` on a plain new or edit form.
    #[must_use]
    pub const fn draft(&self) -> Option<DraftRef> {
        self.draft
    }

    /// The edited item's id; `None` on a new form.
    #[must_use]
    pub fn item_id(&self) -> Option<ItemId> {
        self.context.item.as_ref().map(|item| item.id)
    }

    /// The project the form writes in.
    #[must_use]
    pub const fn project(&self) -> ProjectId {
        self.context.project
    }

    /// The focused field.
    #[must_use]
    pub const fn focus(&self) -> Field {
        self.focus
    }

    /// The notice line, if one is set.
    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The compare-and-set token: `context.item`'s version; `None` on a new form.
    #[must_use]
    pub fn token(&self) -> Option<i32> {
        self.context.item.as_ref().map(|item| item.version)
    }

    /// The reason the next save sends.
    #[must_use]
    pub const fn reason(&self) -> EditReason {
        self.reason
    }

    /// The open three-way view, if any (the tab draws it over the whole area, D4).
    #[must_use]
    pub const fn resolving(&self) -> Option<&Divergence> {
        self.resolving.as_ref()
    }

    /// D1, D3: a divergence the tab matched to this form's save opens the view. `mine` is
    /// `typed_spec()`, which `busy` kept equal to what was sent. On an `Err` (unreachable: the
    /// sent spec passed it), the form settles with that sentence instead. Busy clears, the notice
    /// clears. A new form, which cannot be `Editing`, is left alone.
    pub fn open_divergence(&mut self, divergence: &ItemDivergence) {
        if self.context.item.is_none() {
            return;
        }
        self.busy = None;
        self.notice = None;
        let mine = match self.typed_spec() {
            Ok(mine) => mine,
            Err(sentence) => {
                self.notice = Some(sentence);
                return;
            }
        };
        if let Some(ancestor) = self.context.item.as_ref() {
            self.resolving = Some(Divergence::open(ancestor, &self.context, mine, divergence));
        }
    }

    /// A reply ended the flight: busy cleared, the notice set (or cleared with `None`).
    pub fn settle(&mut self, notice: Option<String>) {
        self.busy = None;
        self.notice = notice;
    }

    /// D4: the `$EDITOR` handoff came back. No field out (`external` is `None`): ignored.
    /// `Edited` replaces only the handed-out field's text (control characters dropped, then D5),
    /// puts the cursor at its end, focuses it and says `edited`, naming `keys`' save key (MOD-67 M6);
    /// the token, reason, `opened` and every other field are untouched, so A4's "unchanged" still
    /// compares against what the form opened with. `Unchanged` says `NO_CHANGES` (+ `WAIT_FLAG`
    /// when quick); `Failed` says its sentence; neither touches the text.
    pub fn on_external_edit(&mut self, outcome: ExternalEditOutcome, keys: &Keys) {
        let Some(field) = self.external.take() else {
            return;
        };
        match outcome {
            ExternalEditOutcome::Edited(returned) => {
                // Unreachable `None`: only an area is handed out. Logged (the field, never text)
                // so a future non-area handoff shows.
                let Some((area, _)) = self.area_mut(field) else {
                    tracing::debug!(?field, "an $EDITOR outcome for a field that is not an area");
                    return;
                };
                // Filtered first (review L2), so a return that differs only by control characters
                // reads as unchanged. D5's baseline is the widget: nothing reaches the form between
                // the handoff and its outcome (the event loop runs them back to back).
                let returned = without_controls(&returned);
                let text = strip_added_newline(area.text(), &returned);
                if text == area.text() {
                    self.notice = Some(NO_CHANGES.to_owned());
                } else {
                    *area = TextArea::with_text(text);
                    // Review L4: at the end, so a long body's edited tail is what the area shows.
                    area.set_cursor(usize::MAX);
                    self.focus = field;
                    self.notice = Some(edited(
                        keys.label(views::ITEM_FORM, Act::FormSave).as_deref(),
                    ));
                }
            }
            ExternalEditOutcome::Unchanged { quick } => {
                let wait = if quick { WAIT_FLAG } else { "" };
                self.notice = Some(format!("{NO_CHANGES}{wait}"));
            }
            ExternalEditOutcome::Failed(message) => self.notice = Some(message),
        }
    }

    /// The text area behind `field` and its part of the temp-file stem (D3): Paths or Body;
    /// `None` for a one-line field or a picker.
    fn area_mut(&mut self, field: Field) -> Option<(&mut TextArea, &'static str)> {
        match field {
            Field::Paths => Some((&mut self.paths, "paths")),
            Field::Body => Some((&mut self.body, "body")),
            Field::Project
            | Field::Kind
            | Field::Title
            | Field::Priority
            | Field::Tags
            | Field::Graph => None,
        }
    }

    /// The temp-file stem (D3) for an area's `part`: `<key>-body` / `<key>-paths`, `new-body` /
    /// `new-paths` on a new form. `editor::run` sanitises it (D25).
    fn stem(&self, part: &str) -> String {
        let owner = self
            .context
            .item
            .as_ref()
            .map_or("new", |item| item.key.as_str());
        format!("{owner}-{part}")
    }

    /// Ctrl+E while idle (D1, D3): Body or Paths answer `External` with that field's text and
    /// record it in `external`; any other field swallows it (`Stay`). The notice is left alone,
    /// as the Templates handoff leaves it: the outcome always sets it.
    fn hand_off(&mut self) -> ItemFormOutcome {
        let field = self.focus;
        let Some((area, part)) = self.area_mut(field) else {
            return ItemFormOutcome::Stay;
        };
        let text = area.text().to_owned();
        let stem = self.stem(part);
        self.external = Some(field);
        ItemFormOutcome::External(ExternalEdit { text, stem })
    }

    /// The stack that holds the form's keys (MOD-67 M5 D4): [`views::ITEM_DIVERGENCE`] while the
    /// view is open, else [`views::ITEM_FORM`] (busy included).
    #[must_use]
    pub const fn key_stack(&self) -> Stack<'static> {
        if self.resolving.is_some() {
            views::ITEM_DIVERGENCE
        } else {
            views::ITEM_FORM
        }
    }

    /// Feeds one key, resolved through [`views::ITEM_FORM`] (MOD-67 M5).
    ///
    /// In order: an open divergence view takes every key (milestone 3 D5); while busy `form.save`
    /// and `form.external_editor` are swallowed, what the modal layer admits passes and everything
    /// else is swallowed, `Esc` included (D8); then the focused widget takes the key (a picker its
    /// `[choice]` keys, `Enter` and `Esc`); then what it left resolves: `form.save` saves (A6),
    /// `form.external_editor` hands Body or Paths to `$EDITOR` (milestone 4 D1; swallowed on any
    /// other field), `form.next_field`/`prev_field` move the focus. Anything else is swallowed
    /// unless the modal layer passes it (`ctrl-c`, `F1`).
    ///
    /// MOD-115 M2 RV1 M: `key` is the event the widgets read (the shell's `[field]` translation
    /// made a rebound editing chord canonical) and `pressed` the chord the user pressed
    /// (`Ctx::pressed`): the form's own acts resolve from `pressed`, so `field.left = ["ctrl-b"]`
    /// never picks on a picker.
    pub fn on_pressed(&mut self, key: KeyEvent, pressed: KeyChord, keys: &Keys) -> ItemFormOutcome {
        if self.resolving.is_some() {
            return self.on_view_key(pressed, keys);
        }
        let stack = views::ITEM_FORM;
        let chord = pressed;
        let acts = keys.actions(stack, chord);
        if self.busy.is_some() {
            let swallowed = acts.iter().any(|act| {
                matches!(
                    act,
                    Act::FormSave | Act::FormExternalEditor | Act::DraftReject
                )
            });
            return if !swallowed && stack.passes(chord) {
                ItemFormOutcome::Pass
            } else {
                ItemFormOutcome::Stay
            };
        }
        match self.focus {
            Field::Project | Field::Kind | Field::Graph => {
                if let Some(outcome) = self.on_picker_key(&key, &acts) {
                    return outcome;
                }
            }
            Field::Title | Field::Priority | Field::Tags => {
                let text = match self.focus {
                    Field::Title => &mut self.title,
                    Field::Priority => &mut self.priority,
                    _ => &mut self.tags,
                };
                match text.on_key(key) {
                    // D8: `Enter` moves on; only `form.save` saves.
                    FieldOutcome::Submit => {
                        self.move_focus(true);
                        return ItemFormOutcome::Stay;
                    }
                    FieldOutcome::Cancel => return ItemFormOutcome::Cancel,
                    FieldOutcome::Consumed => return ItemFormOutcome::Stay,
                    FieldOutcome::Pass => {}
                }
            }
            Field::Paths | Field::Body => {
                let area = if self.focus == Field::Paths {
                    &mut self.paths
                } else {
                    &mut self.body
                };
                match area.on_key(key, PAGE) {
                    FieldOutcome::Cancel => return ItemFormOutcome::Cancel,
                    FieldOutcome::Consumed => return ItemFormOutcome::Stay,
                    FieldOutcome::Submit | FieldOutcome::Pass => {}
                }
            }
        }
        for act in acts {
            match act {
                Act::FormSave => return self.save(),
                // Milestone 4 D1: Body or Paths hand out; any other field swallows it.
                Act::FormExternalEditor => return self.hand_off(),
                // MOD-112 M5 D12: a draft's form rejects it; any other form declines the act.
                Act::DraftReject => match self.draft {
                    Some(draft) => {
                        self.busy = Some(Busy::Rejecting);
                        self.notice = None;
                        return ItemFormOutcome::Save(StoreRequest::RejectDraft {
                            draft: draft.id,
                        });
                    }
                    None => continue,
                },
                Act::FormNextField => self.move_focus(true),
                Act::FormPrevField => self.move_focus(false),
                _ => continue,
            }
            return ItemFormOutcome::Stay;
        }
        if stack.passes(chord) {
            ItemFormOutcome::Pass
        } else {
            ItemFormOutcome::Stay
        }
    }

    /// [`on_pressed`](Self::on_pressed) for a key the shell did not translate: the chord pressed
    /// is the key's own.
    #[cfg(test)]
    pub fn on_key(&mut self, key: KeyEvent, keys: &Keys) -> ItemFormOutcome {
        self.on_pressed(key, KeyChord::from_event(key), keys)
    }

    /// Into the focused text widget; dropped on a picker, while busy or while the view is open.
    pub fn on_paste(&mut self, text: &str) {
        if self.busy.is_some() || self.resolving.is_some() {
            return;
        }
        match self.focus {
            // An unmasked field never refuses a paste.
            Field::Title => _ = self.title.on_paste(text),
            Field::Priority => _ = self.priority.on_paste(text),
            Field::Tags => _ = self.tags.on_paste(text),
            Field::Paths => self.paths.on_paste(text),
            Field::Body => self.body.on_paste(text),
            Field::Project | Field::Kind | Field::Graph => {}
        }
    }

    /// A key while the view is open (D5), `pressed` the chord the user pressed (`Ctx::pressed`,
    /// MOD-115 M4 MD-A). `Esc` closes it and keeps the text, focus, token and reason; `m`/`t`
    /// rebase the form on the head with the resolved spec. `Ctrl+E` is no act in
    /// [`views::ITEM_DIVERGENCE`], so it passes like any CONTROL chord (MOD-67 M5): no editor
    /// opens over the view.
    fn on_view_key(&mut self, pressed: KeyChord, keys: &Keys) -> ItemFormOutcome {
        let Some(view) = self.resolving.as_mut() else {
            return ItemFormOutcome::Stay;
        };
        match view.on_pressed(pressed, keys) {
            ViewOutcome::Stay => ItemFormOutcome::Stay,
            ViewOutcome::Pass => ItemFormOutcome::Pass,
            ViewOutcome::Back => {
                self.notice = Some(still_behind(
                    view.head_version(),
                    keys.label(views::ITEM_FORM, Act::FormSave).as_deref(),
                ));
                self.resolving = None;
                ItemFormOutcome::Stay
            }
            ViewOutcome::Resolve(side) => {
                if let Some(view) = self.resolving.take() {
                    let (context, resolved) = view.resolve(side);
                    if let Some(form) = Self::open_resolution(context, &resolved, keys) {
                        *self = form;
                    }
                }
                ItemFormOutcome::Stay
            }
        }
    }

    /// Moves the focus one field, wrapping.
    fn move_focus(&mut self, forward: bool) {
        let fields = self.fields();
        let at = fields
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        self.focus = fields[wrap(at, fields.len(), forward)];
    }

    /// A picker's own keys (MOD-115 M2 D7): the first `choice.prev`/`next` among the chord's
    /// candidates `acts` in [`views::ITEM_FORM`] (`Left`/`h`, `Right`/`l`) chooses, with wrap; the
    /// canonical `Enter` (`field.submit` after the shell's translation) moves on and `Esc`
    /// cancels. `None` for any other key, which the form then resolves (`Down`/`Up` are
    /// `form.next_field`/`prev_field` by default), so an `Alt+h` never picks.
    fn on_picker_key(&mut self, key: &KeyEvent, acts: &[Act]) -> Option<ItemFormOutcome> {
        match FieldEvent::of(key) {
            Some(FieldEvent::Submit) => {
                self.move_focus(true);
                return Some(ItemFormOutcome::Stay);
            }
            Some(FieldEvent::Cancel) => return Some(ItemFormOutcome::Cancel),
            _ => {}
        }
        acts.iter().find_map(|act| match act {
            Act::ChoicePrev => Some(self.pick(false)),
            Act::ChoiceNext => Some(self.pick(true)),
            _ => None,
        })
    }

    /// Moves the focused picker one option. The project picker answers [`ItemFormOutcome::Reload`]
    /// and waits for the catalogue (E7); one with a single project has nowhere to go.
    fn pick(&mut self, forward: bool) -> ItemFormOutcome {
        match self.focus {
            Field::Project => {
                let at = self
                    .projects
                    .iter()
                    .position(|known| known.project_id == self.context.project)
                    .unwrap_or(0);
                let Some(next) = self
                    .projects
                    .get(wrap(at, self.projects.len(), forward))
                    .map(|known| known.project_id)
                else {
                    return ItemFormOutcome::Stay;
                };
                if next == self.context.project {
                    return ItemFormOutcome::Stay;
                }
                self.busy = Some(Busy::Reloading(next));
                return ItemFormOutcome::Reload(next);
            }
            Field::Kind => {
                let kinds: Vec<ItemKindId> =
                    self.context.kinds.iter().map(|kind| kind.id).collect();
                let at = kinds
                    .iter()
                    .position(|id| Some(*id) == self.kind)
                    .unwrap_or(0);
                if let Some(next) = kinds.get(wrap(at, kinds.len(), forward)) {
                    self.kind = Some(*next);
                }
            }
            Field::Graph => {
                let options = self.graph_options();
                let at = options.iter().position(|id| *id == self.graph).unwrap_or(0);
                self.graph = options[wrap(at, options.len(), forward)];
            }
            Field::Title | Field::Priority | Field::Tags | Field::Paths | Field::Body => {}
        }
        ItemFormOutcome::Stay
    }

    /// Ctrl+S: the checked request and the form busy with it, or the refusal in the notice and
    /// nothing sent.
    fn save(&mut self) -> ItemFormOutcome {
        match self.request() {
            Ok((request, busy)) => {
                self.busy = Some(busy);
                self.notice = None;
                ItemFormOutcome::Save(request)
            }
            Err(sentence) => {
                self.notice = Some(sentence);
                ItemFormOutcome::Stay
            }
        }
    }

    /// The request a save sends, checked against the form's catalogue (D4), with the busy state
    /// it puts the form in; or the sentence that refuses it.
    fn request(&self) -> Result<(StoreRequest, Busy), String> {
        let spec = self.typed_spec()?;
        let ctx = self.context.spec_context();
        match &self.context.item {
            None => {
                let spec = item_spec::check_spec(&spec, &ctx).map_err(|err| err.to_string())?;
                let project = self.context.project;
                // MOD-112 M5 D12: a draft's form accepts it as the form now holds it.
                let request = match self.draft {
                    Some(draft) => StoreRequest::AcceptDraft {
                        draft: draft.id,
                        project,
                        spec,
                    },
                    None => StoreRequest::MintItem { project, spec },
                };
                Ok((request, Busy::Minting))
            }
            Some(item) => {
                let changes = SpecChanges::between(&ItemSpec::of(item), &spec);
                if changes.is_empty() {
                    return Err(NOTHING_TO_SAVE.to_owned());
                }
                let changes =
                    item_spec::check_changes(&changes, &ctx).map_err(|err| err.to_string())?;
                // The version the form's text came from: the opened item's, or the head's once
                // rebased (milestone 3 D5), with the matching reason (D6).
                Ok((
                    StoreRequest::EditItem {
                        id: item.id,
                        expected_version: item.version,
                        changes,
                        reason: self.reason,
                    },
                    Busy::Editing,
                ))
            }
        }
    }

    /// The spec the widgets hold. On an edit, a widget whose text is what it opened with keeps
    /// the stored value unparsed (A4); every other field is parsed, the body taken as typed.
    fn typed_spec(&self) -> Result<ItemSpec, String> {
        let kind_id = self.kind.ok_or_else(|| NO_KINDS.to_owned())?;
        self.parsed(kind_id).map_err(|err| err.to_string())
    }

    /// [`typed_spec`](Self::typed_spec) past the kind: the text fields, kept or parsed.
    fn parsed(&self, kind_id: ItemKindId) -> Result<ItemSpec, SpecError> {
        let base = self.context.item.as_ref().map(ItemSpec::of);
        let base = base.as_ref();
        let opened = &self.opened;
        Ok(ItemSpec {
            kind_id,
            title: field(
                base.map(|base| &base.title),
                self.title.text().unwrap_or_default(),
                &opened.title,
                item_spec::parse_title,
            )?,
            body: field(
                base.map(|base| &base.body),
                self.body.text(),
                &opened.body,
                |text| Ok(text.to_owned()),
            )?,
            priority: field(
                base.map(|base| &base.priority),
                self.priority.text().unwrap_or_default(),
                &opened.priority,
                item_spec::parse_priority,
            )?,
            required_tags: field(
                base.map(|base| &base.required_tags),
                self.tags.text().unwrap_or_default(),
                &opened.tags,
                item_spec::parse_tags,
            )?,
            touched_paths: field(
                base.map(|base| &base.touched_paths),
                self.paths.text(),
                &opened.paths,
                |text| Ok(item_spec::parse_paths(text)),
            )?,
            step_graph_id: self.graph,
            // MOD-130 M1 D11, D16: no target widget yet, so an edit keeps the stored target.
            target_id: base.and_then(|base| base.target_id),
        })
    }

    /// The fields this form has, in `Tab` order: an edit has no project picker.
    fn fields(&self) -> &'static [Field] {
        if self.context.item.is_some() {
            &ORDER[1..]
        } else {
            &ORDER
        }
    }

    /// The graph picker's options: the kind default, the graphs the project may use (its own, then
    /// a workspace's, then the library's; MOD-138 D12), then on an edit the item's own graph when
    /// it is not among them: an override (A3), or a workspace graph the item kept after its project
    /// left the workspace.
    fn graph_options(&self) -> Vec<Option<StepGraphId>> {
        let mut options = vec![None];
        options.extend(self.context.graphs.iter().map(|graph| Some(graph.id)));
        if let Some(own) = self
            .context
            .item
            .as_ref()
            .and_then(|item| item.step_graph_id)
            && !options.contains(&Some(own))
        {
            options.push(Some(own));
        }
        options
    }

    /// The project the picker draws: the one being read while reloading, else the form's.
    fn shown_project(&self) -> ProjectId {
        match self.busy {
            Some(Busy::Reloading(project)) => project,
            _ => self.context.project,
        }
    }

    /// A project's slug from the snapshot, or `?` for one it lacks.
    fn slug(&self, project: ProjectId) -> &str {
        self.projects
            .iter()
            .find(|known| known.project_id == project)
            .map_or("?", |known| known.slug.as_str())
    }

    /// What a picker shows between its `‹ ›`.
    fn picker_label(&self, field: Field) -> String {
        match field {
            Field::Project => self.slug(self.shown_project()).to_owned(),
            Field::Kind => match self.kind {
                None => "(none)".to_owned(),
                Some(id) => self
                    .context
                    .kinds
                    .iter()
                    .find(|kind| kind.id == id)
                    .map_or_else(
                        || "?".to_owned(),
                        |kind| format!("{} {}", kind.prefix, kind.name),
                    ),
            },
            Field::Graph => match self.graph {
                None => "kind default".to_owned(),
                Some(id) => self
                    .context
                    .graphs
                    .iter()
                    .chain(&self.context.item_graph)
                    .find(|graph| graph.id == id && !graph.is_override)
                    .map_or_else(
                        || "override (this item's)".to_owned(),
                        |graph| self.context.label(graph),
                    ),
            },
            Field::Title | Field::Priority | Field::Tags | Field::Paths | Field::Body => {
                String::new()
            }
        }
    }

    /// `field` as a `kit::form` row (MOD-115 M4 L-forms): a picker its `‹ word ›` (`choice`, the
    /// [`picker_label`](Self::picker_label)), a one-line field its widget, and Paths or Body their
    /// label over `rows` rows of their text, `width` cells wide (stacked).
    fn form_row<'a>(
        &'a self,
        field: Field,
        choice: &'a str,
        (width, rows): (u16, u16),
        theme: &Theme,
    ) -> form::Field<'a> {
        let area = |area: &TextArea| {
            let mut lines = area.lines(width, rows, self.focus == field, theme);
            lines.resize(usize::from(rows), Line::default());
            Value::Lines(lines)
        };
        match field {
            Field::Project => form::Field::new("project", Value::Choice(choice)),
            Field::Kind => form::Field::new("kind", Value::Choice(choice)),
            Field::Title => form::Field::new("title", Value::Text(&self.title)),
            Field::Priority => form::Field::new("priority", Value::Text(&self.priority)),
            Field::Tags => form::Field::new("tags", Value::Text(&self.tags)),
            Field::Graph => form::Field::new("graph", Value::Choice(choice)),
            Field::Paths => form::Field::new("paths (one per line)", area(&self.paths)).stacked(),
            Field::Body => form::Field::new("body", area(&self.body)).stacked(),
        }
    }
}

impl ItemForm {
    /// The focused field's keys for the shell's hint row (MOD-67 M5 D9, M6 T2), through
    /// [`views::ITEM_FORM`]: the pickers', the one-line fields' or the text areas'. On a draft's
    /// form (MOD-112 M5 D12) [`HINT_DRAFT`] on every field: what the person decides.
    #[must_use]
    pub fn key_hint(&self, keys: &Keys) -> String {
        let spec = match self.focus {
            Field::Project | Field::Kind | Field::Graph => HINT_PICK,
            Field::Title | Field::Priority | Field::Tags => HINT_TEXT,
            Field::Paths | Field::Body => HINT_AREA,
        };
        let spec = if self.draft.is_some() {
            HINT_DRAFT
        } else {
            spec
        };
        keys.hint(views::ITEM_FORM, spec)
    }
}

/// The item form's pane title (MOD-115 M4 D-9): `Edit ANA-1 (v1)` for an edit, `New item ·
/// {slug}` for a new item, `Draft draft:7 · {slug}` on a draft (MOD-112 M5 D12). The Backlog
/// draws the pane it titles, in the detail's place.
#[must_use]
pub fn title(form: &ItemForm) -> String {
    match (&form.context.item, form.draft) {
        (Some(item), _) => format!("Edit {} (v{})", item.key, item.version),
        (None, Some(draft)) => format!("Draft {draft} \u{b7} {}", form.slug(form.context.project)),
        (None, None) => format!("New item \u{b7} {}", form.slug(form.context.project)),
    }
}

/// Draws the form's rows into `inner`, the inner rect of the pane the Backlog draws in the
/// detail pane's place (D8; MOD-115 M4 D-9: the frame is a kit pane titled [`title`]).
///
/// The rows are `kit::form` rows (MOD-115 M4 L-forms): the one-line fields, then Paths and Body
/// as their labels over their text, the focused field marked by the gutter in `accent`
/// (`ctx.accent()`) and the band; a picker is banded whole, a field typed into only on its label,
/// so its cursor shows. The notice is the form's last rows, after the gutter. A pane too short
/// for every row scrolls the focused field into view.
///
/// Returns the rect the pane claims for an in-pane editor (MOD-57 P2): the field handed to
/// `$EDITOR`, else the focused one when it is Paths, else the body, each the text under its
/// label, after the gutter. The paths rect is `PATHS_HEIGHT` rows, under `MIN_PANE`, so a Paths
/// edit gets the whole tab body (R0 F1).
pub fn render(
    frame: &mut Frame<'_>,
    inner: Rect,
    form: &ItemForm,
    accent: Style,
    theme: &Theme,
) -> Rect {
    let fields = form.fields();
    let one_line = u16::try_from(fields.len().saturating_sub(2)).unwrap_or(u16::MAX);
    let width = Form::new().content_width(inner.width);
    // The notice in rows of at most the content's width in cells: broken at spaces, and inside a
    // word only when the word alone is wider (a long path in a refusal). Wrapped here, because
    // the layout sizes the notice from this count before drawing it (the `kit::text::wrapped`
    // precedent), and a count that disagreed would cut off the D11 hedge.
    let mut notice_lines = form
        .notice
        .as_deref()
        .map(|sentence| wrapped(sentence, usize::from(width)))
        .unwrap_or_default();
    // Every row but the body and the notice: the one-line rows, the paths and their label, and
    // the body label (the keys are the pane's hints since MOD-67 M6 T2).
    let fixed = one_line.saturating_add(PATHS_HEIGHT + 2);
    // The notice grows into the body's rows when it has to (a small terminal), and past them
    // into the fixed rows (review H1), down to the focused field's and one more: the form
    // scrolls that field into view, and a focused body keeps a row. A notice longer than that
    // loses its first rows: the D11 hedge ends the sentence and is what stops a second Ctrl+S
    // from minting a duplicate, so only the store's own message before it is cut.
    let spare = inner.height.saturating_sub(fixed);
    let focused = match form.focus {
        Field::Paths => PATHS_HEIGHT + 1,
        Field::Body => 2,
        Field::Project
        | Field::Kind
        | Field::Title
        | Field::Priority
        | Field::Tags
        | Field::Graph => 1,
    };
    let room = inner.height.saturating_sub(focused + 1);
    let wanted = u16::try_from(notice_lines.len()).unwrap_or(u16::MAX);
    let notice_height = wanted.min(room).max(NOTICE_HEIGHT);
    if wanted > notice_height {
        notice_lines.drain(..usize::from(wanted - notice_height));
    }
    let body_height = match form.focus {
        Field::Body => spare.saturating_sub(notice_height).max(1),
        _ => spare.saturating_sub(notice_height),
    };
    let choices: Vec<String> = fields
        .iter()
        .map(|field| form.picker_label(*field))
        .collect();
    let rows = |field: Field| match field {
        Field::Paths => PATHS_HEIGHT,
        Field::Body => body_height,
        Field::Project
        | Field::Kind
        | Field::Title
        | Field::Priority
        | Field::Tags
        | Field::Graph => 1,
    };
    let mut kit = Form::new();
    for (field, choice) in fields.iter().zip(&choices) {
        kit = kit.field(form.form_row(*field, choice, (width, rows(*field)), theme));
    }
    let focus = fields
        .iter()
        .position(|field| *field == form.focus)
        .unwrap_or(0);
    let editing = !matches!(form.focus, Field::Project | Field::Kind | Field::Graph);
    let laid = kit
        .focus(focus)
        .editing(editing)
        .layout(inner.width, accent, theme);
    let above = Rect {
        height: inner.height.saturating_sub(notice_height),
        ..inner
    };
    // A pane too short for every row scrolls the focused field into view (the kit's
    // `FormLines::offset`), down to Paths and Body.
    let offset = u16::try_from(laid.offset(above.height)).unwrap_or(u16::MAX);
    laid.render(frame, above, usize::from(offset));
    // The text rows under a label, after the gutter, inside the pane: the form's lines `line`
    // to `line + height`, less those scrolled off its top.
    let text_at = |line: u16, height: u16| {
        let shown = line.max(offset);
        Rect {
            x: inner.x.saturating_add(1),
            y: above.y.saturating_add(shown - offset),
            width,
            height: line.saturating_add(height).saturating_sub(shown),
        }
        .intersection(above)
    };
    let paths_line = one_line + 1;
    let paths = text_at(paths_line, PATHS_HEIGHT);
    let body = text_at(paths_line + PATHS_HEIGHT + 1, body_height);
    let notice = Rect {
        x: inner.x.saturating_add(1),
        y: above.bottom(),
        width,
        height: inner.bottom().saturating_sub(above.bottom()),
    };
    frame.render_widget(
        Paragraph::new(
            notice_lines
                .iter()
                .map(|line| text::notice(line, Tone::Error, theme))
                .collect::<Vec<_>>(),
        ),
        notice,
    );
    match form.external.unwrap_or(form.focus) {
        Field::Paths => paths,
        _ => body,
    }
}

/// D11: a mint's `Failed` that may have followed a COMMIT whose answer was lost. `save` is
/// `FormSave`'s label through `ITEM_FORM`, the form that stays open (MOD-67 M6 D4); with none
/// bound the sentence says to look first.
#[must_use]
pub fn mint_may_have_landed(why: &str, save: Option<&str>) -> String {
    let hedge = format!("{why} \u{2014} it may have been written; the list is being re-read");
    match save {
        Some(save) => format!("{hedge}, look for it before {save}"),
        None => format!("{hedge}, look for it first"),
    }
}

/// Review L4: the same hedge for a mint whose form a scope change closed. Nothing is re-read and
/// no form is open, so it promises neither; it points at the scope the mint was sent to.
#[must_use]
pub fn mint_may_have_landed_in_the_old_scope(why: &str) -> String {
    format!(
        "{why} \u{2014} the new item may have been written in the scope you left; look for it \
         there before creating it again"
    )
}

#[cfg(test)]
mod tests;
