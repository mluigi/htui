//! The requirements sub-tab's forms (MOD-39 plan P11, the Requirements tab's moved): a new area,
//! an amended requirement, and a withdraw that ends with the requirement's key typed back, the
//! close-out pattern. A new requirement is MOD-118 M3's modal (`new.rs`).
//!
//! `TextField` carries the one-line fields (area code and title, the deciding item's key) and
//! `TextArea`, reused as it is, the body and the rationale. `TextArea` breaks the line on `Enter`,
//! so a form saves on `Ctrl+S` from any field, and on `Enter` only from a one-line last field
//! (MOD-39 blueprint F-1). A form answers each key with a [`FormOutcome`]; the tab validates and
//! sends, so what a form holds never reaches the store but through `StoreRequest`.
//!
//! MOD-67 M4: a form's text fields see only plain keys, and only the keys its focused widget uses
//! are the form's: the field moves and the save are acts the tab resolves on a
//! [`FormOutcome::Pass`]. MOD-115 M2 D7: the priority resolves its keys through the keymap.
//!
//! MOD-118 M4 D14: an amend or withdraw *draft* is reviewed on the same forms. The amend form is
//! prefilled with the head overlaid with the draft and has no deciding item (the proposing run's
//! item decides); the withdraw form starts at the typed key. `ctrl-s` accepts what the form
//! holds, and the reject act (`ctrl-r`, the item drafts') rejects the draft.
//!
//! MOD-115 M3 D6: the forms draw through `kit::form`, one label column for every field, the
//! focused one marked by the kit's gutter in the tab's accent (MOD-85: no label in
//! `theme.accent`), the priority a choice (`‹ must ›`), and each form's rule the help under the
//! field it is about.

use htui_core::model::{DraftRef, Priority, ProjectId, RequirementId};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use crate::keys::translate::FieldEvent;
use crate::keys::{Act, KeyChord, Keys, is_plain, views};
use crate::ui::kit::form::{Field, Form, Value};
use crate::ui::kit::label;
use crate::ui::{FieldOutcome, TextArea, TextField, Theme};
use crossterm::event::KeyEvent;

/// How many rows `PageUp`/`PageDown` move the body or the rationale.
const PAGE: u16 = 5;

/// The label column every form shares (the kit caps it at a third of the pane).
const LABEL: u16 = 15;

/// The area code's rule, the help under the code field.
const CODE_RULE: &str = "A code is a capital letter, then 1 to 15 capitals or digits.";

/// What a withdraw does, the help under the withdraw's field.
const WITHDRAWN_STAYS: &str =
    "A withdrawn requirement stays listed, dimmed, and takes no new citation.";

/// A form with the shared label column.
fn form<'a>() -> Form<'a> {
    Form::new().label_width(LABEL)
}

/// What one key did to a form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormOutcome {
    /// The form took it; nothing for the tab to do.
    Stay,
    /// `Esc`: close the form, send nothing.
    Cancel,
    /// Validate and send (or, for a withdraw's first stage, go on).
    Submit,
    /// A key the focused widget did not use: the tab resolves it (MOD-67 M4).
    Pass,
}

/// `a`: a new area in a project.
#[derive(Debug)]
pub(crate) struct AreaForm {
    /// The project the area goes in.
    pub(crate) project: ProjectId,
    /// The code (`^[A-Z][A-Z0-9]{1,15}$`).
    pub(crate) code: TextField,
    /// The title.
    pub(crate) title: TextField,
    /// Which field has the keys.
    pub(crate) focus: AreaFocus,
}

/// The area form's two fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AreaFocus {
    /// The code.
    Code,
    /// The title.
    Title,
}

impl AreaForm {
    /// An empty form for `project`, on the code.
    pub(crate) fn new(project: ProjectId) -> Self {
        Self {
            project,
            code: TextField::new(),
            title: TextField::new(),
            focus: AreaFocus::Code,
        }
    }

    /// A bracketed paste into the focused field (MOD-22 review M-1).
    pub(crate) fn on_paste(&mut self, text: &str) {
        match self.focus {
            AreaFocus::Code => self.code.on_paste(text),
            AreaFocus::Title => self.title.on_paste(text),
        };
    }

    /// The other field (`form.next_field` and `form.prev_field`: two fields, one toggle).
    pub(crate) fn toggle(&mut self) {
        self.focus = match self.focus {
            AreaFocus::Code => AreaFocus::Title,
            AreaFocus::Title => AreaFocus::Code,
        };
    }

    /// A plain key: `Enter` on the code moves to the title and on the title submits, `Esc`
    /// cancels; a key the field does not use passes (the tab moves the focus on it, MOD-67 M4).
    pub(crate) fn on_key(&mut self, key: KeyEvent) -> FormOutcome {
        let field = match self.focus {
            AreaFocus::Code => &mut self.code,
            AreaFocus::Title => &mut self.title,
        };
        match field.on_key(key) {
            FieldOutcome::Submit if self.focus == AreaFocus::Code => {
                self.focus = AreaFocus::Title;
                FormOutcome::Stay
            }
            FieldOutcome::Submit => FormOutcome::Submit,
            FieldOutcome::Cancel => FormOutcome::Cancel,
            FieldOutcome::Consumed => FormOutcome::Stay,
            FieldOutcome::Pass => FormOutcome::Pass,
        }
    }

    /// The code as typed, trimmed.
    pub(crate) fn code(&self) -> String {
        self.code.text().unwrap_or_default().trim().to_owned()
    }

    /// The title as typed, trimmed.
    pub(crate) fn title(&self) -> String {
        self.title.text().unwrap_or_default().trim().to_owned()
    }

    /// Draws the form into the pane's inner `area`: the code with its rule as help, and the
    /// title; `accent` marks the focused field (`ctx.accent()`).
    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, accent: Style, theme: &Theme) {
        let focus = match self.focus {
            AreaFocus::Code => 0,
            AreaFocus::Title => 1,
        };
        form()
            .field(Field::new("code", Value::Text(&self.code)).help(CODE_RULE))
            .field(Field::new("title", Value::Text(&self.title)))
            .focus(focus)
            .editing(true)
            .render(frame, area, 0, accent, theme);
    }
}

/// The requirement draft a form reviews (MOD-118 M4 D14): its reference, and who proposed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftNote {
    /// The draft.
    pub(crate) draft: DraftRef,
    /// `<project slug>:<item key>`, for the pane title.
    pub(crate) proposer: String,
}

/// What a requirement form saves (MOD-118 M3: a new requirement is the modal's, so an amend).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FormTarget {
    /// `e`: an amend (`AmendRequirement`).
    Amend {
        /// The requirement.
        id: RequirementId,
        /// Its key, for the pane title.
        key: String,
        /// The version the form opened on, or the head a stale answer showed: the compare-and-set
        /// token.
        expected_version: i32,
    },
    /// MOD-118 M4 D14: an amend *draft*, accepted with what the form holds
    /// (`AcceptRequirementDraft`); nothing is typed for the deciding item.
    AmendDraft {
        /// The draft and who proposed it.
        note: DraftNote,
        /// The requirement the draft amends.
        id: RequirementId,
        /// Its key, for the pane title.
        key: String,
        /// The version the draft was proposed against: shown, never sent (the store checks it).
        expected_version: i32,
    },
}

/// `e`: body, rationale, priority and the deciding item's key.
pub(crate) struct RequirementForm {
    /// What `Ctrl+S` writes.
    pub(crate) target: FormTarget,
    /// The body.
    pub(crate) body: TextArea,
    /// The rationale; may stay empty.
    pub(crate) rationale: TextArea,
    /// `m` must, `l` later.
    pub(crate) priority: Priority,
    /// The deciding item's key.
    pub(crate) deciding: TextField,
    /// Which field has the keys.
    pub(crate) focus: FormFocus,
}

/// Lengths, never the text: the body and the rationale are user prose.
impl core::fmt::Debug for RequirementForm {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RequirementForm")
            .field("target", &self.target)
            .field("body_len", &self.body.len())
            .field("rationale_len", &self.rationale.len())
            .field("priority", &self.priority)
            .field("deciding_len", &self.deciding.len())
            .field("focus", &self.focus)
            .finish()
    }
}

/// The requirement form's fields, in `Tab` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormFocus {
    /// The body.
    Body,
    /// The rationale.
    Rationale,
    /// The priority toggle.
    Priority,
    /// The deciding item's key.
    Deciding,
}

impl RequirementForm {
    /// An amend form prefilled from the requirement as the snapshot shows it, on the body.
    pub(crate) fn amend(
        id: RequirementId,
        key: String,
        expected_version: i32,
        body: &str,
        rationale: &str,
        priority: Priority,
    ) -> Self {
        Self {
            target: FormTarget::Amend {
                id,
                key,
                expected_version,
            },
            body: TextArea::with_text(body),
            rationale: TextArea::with_text(rationale),
            priority,
            deciding: TextField::new(),
            focus: FormFocus::Body,
        }
    }

    /// MOD-118 M4 D14: the form reviewing an amend draft: the head's fields overlaid with the
    /// draft's, on the body, with no deciding item.
    pub(crate) fn amend_draft(
        note: DraftNote,
        id: RequirementId,
        key: String,
        expected_version: i32,
        body: &str,
        rationale: &str,
        priority: Priority,
    ) -> Self {
        Self {
            target: FormTarget::AmendDraft {
                note,
                id,
                key,
                expected_version,
            },
            ..Self::amend(
                id,
                String::new(),
                expected_version,
                body,
                rationale,
                priority,
            )
        }
    }

    /// The draft this form reviews, `None` for the amend of a requirement itself.
    pub(crate) const fn draft(&self) -> Option<&DraftNote> {
        match &self.target {
            FormTarget::AmendDraft { note, .. } => Some(note),
            FormTarget::Amend { .. } => None,
        }
    }

    /// The fields in `Tab` order: a draft's has no deciding item (the proposing item decides).
    const fn order(&self) -> &'static [FormFocus] {
        match self.target {
            FormTarget::Amend { .. } => &[
                FormFocus::Body,
                FormFocus::Rationale,
                FormFocus::Priority,
                FormFocus::Deciding,
            ],
            FormTarget::AmendDraft { .. } => {
                &[FormFocus::Body, FormFocus::Rationale, FormFocus::Priority]
            }
        }
    }

    /// The next (`forward`) or previous field, wrapping (`form.next_field`, `form.prev_field`).
    pub(crate) fn cycle(&mut self, forward: bool) {
        let order = self.order();
        let at = order
            .iter()
            .position(|focus| *focus == self.focus)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        self.focus = order[next];
    }

    /// A bracketed paste into the focused field (MOD-22 review M-1). The priority toggle is not a
    /// field: a paste there is dropped, so its `m` and `l` toggle nothing.
    pub(crate) fn on_paste(&mut self, text: &str) {
        match self.focus {
            FormFocus::Body => self.body.on_paste(text),
            FormFocus::Rationale => self.rationale.on_paste(text),
            FormFocus::Priority => {}
            FormFocus::Deciding => {
                self.deciding.on_paste(text);
            }
        }
    }

    /// A key to the focused field (MOD-115 M2 D7). On the priority the key resolves through
    /// `views::REQUIREMENTS_FORM`, first matching candidate wins: `requirements.priority_must`
    /// (`m`) is must, `priority_later` (`l`) later, and `choice.prev`/`next`/`toggle` (`h`/`←`,
    /// `→`, `Space`) toggle; the canonical `Esc` (`field.cancel` after the shell's translation)
    /// cancels. The text fields take plain keys only (a chord never reaches them, so the
    /// `TextArea` never sees `ctrl-s`); `Enter` on the deciding key submits and `Esc` anywhere
    /// cancels. A key the field does not use passes: the tab moves the focus `Body → Rationale →
    /// Priority (→ Deciding)` or saves on it.
    ///
    /// MOD-115 M2 RV1 M: `key` is the event the widgets read (the shell's `[field]` translation
    /// made a rebound editing chord canonical) and `pressed` the chord the user pressed
    /// (`Ctx::pressed`): the priority resolves its keys from `pressed`, so `field.left =
    /// ["ctrl-b"]` never toggles it.
    pub(crate) fn on_pressed(
        &mut self,
        key: KeyEvent,
        pressed: KeyChord,
        keys: &Keys,
    ) -> FormOutcome {
        if self.focus != FormFocus::Priority && !is_plain(&key) {
            return FormOutcome::Pass;
        }
        match self.focus {
            FormFocus::Body | FormFocus::Rationale => {
                let area = if self.focus == FormFocus::Body {
                    &mut self.body
                } else {
                    &mut self.rationale
                };
                match area.on_key(key, PAGE) {
                    FieldOutcome::Cancel => FormOutcome::Cancel,
                    FieldOutcome::Consumed => FormOutcome::Stay,
                    // A `TextArea` never submits since MOD-67 M4 D6: `ctrl-s` passes, and only
                    // `form.save` saves.
                    FieldOutcome::Submit | FieldOutcome::Pass => FormOutcome::Pass,
                }
            }
            FormFocus::Priority => {
                let chosen = keys
                    .actions(views::REQUIREMENTS_FORM, pressed)
                    .into_iter()
                    .find_map(|act| match act {
                        Act::RequirementsPriorityMust => Some(Some(Priority::Must)),
                        Act::RequirementsPriorityLater => Some(Some(Priority::Later)),
                        Act::ChoicePrev | Act::ChoiceNext | Act::ChoiceToggle => Some(None),
                        _ => None,
                    });
                match chosen {
                    Some(Some(priority)) => self.priority = priority,
                    Some(None) => {
                        self.priority = match self.priority {
                            Priority::Must => Priority::Later,
                            Priority::Later => Priority::Must,
                        };
                    }
                    None if FieldEvent::of(&key) == Some(FieldEvent::Cancel) => {
                        return FormOutcome::Cancel;
                    }
                    None => return FormOutcome::Pass,
                }
                FormOutcome::Stay
            }
            FormFocus::Deciding => match self.deciding.on_key(key) {
                FieldOutcome::Submit => FormOutcome::Submit,
                FieldOutcome::Cancel => FormOutcome::Cancel,
                FieldOutcome::Consumed => FormOutcome::Stay,
                FieldOutcome::Pass => FormOutcome::Pass,
            },
        }
    }

    /// [`on_pressed`](Self::on_pressed) for a key the shell did not translate: the chord pressed
    /// is the key's own.
    #[cfg(test)]
    pub(crate) fn on_key(&mut self, key: KeyEvent, keys: &Keys) -> FormOutcome {
        self.on_pressed(key, KeyChord::from_event(key), keys)
    }

    /// The deciding key as typed, trimmed.
    pub(crate) fn deciding(&self) -> String {
        self.deciding.text().unwrap_or_default().trim().to_owned()
    }

    /// Draws the form into the pane's inner `area`: the body and the rationale (stacked
    /// `TextArea`s, each label over its text across the form's width, two thirds and a third of
    /// the rows the one-line fields leave), the priority as a choice and the deciding item;
    /// `accent` marks the focused field (`ctx.accent()`). Only the priority is not typed into, so
    /// it alone is banded whole (the kit's browsing marker).
    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, accent: Style, theme: &Theme) {
        // MOD-118 M4 D14: a draft's review has no deciding item to type.
        let deciding = u16::from(self.draft().is_none());
        // MOD-115 M3 RV3 (review M2): the text areas are stacked, the label on a row of its own
        // and the text across the form's width under it. Repair: the two label rows are taken
        // out with the one-line fields' before the text rows are split, so a short pane still
        // fits every field rather than pushing the last one off.
        let labels = 2;
        let [body, rationale, _, _, _] = Layout::vertical([
            Constraint::Fill(2),
            Constraint::Fill(1),
            Constraint::Length(labels),
            Constraint::Length(1),
            Constraint::Length(deciding),
        ])
        .areas(area);
        let shared = form();
        let width = shared.content_width(area.width);
        let text = |field: &TextArea, rows: u16, focus: FormFocus| {
            let rows = rows.max(1);
            let mut lines = field.lines(width, rows, self.focus == focus, theme);
            lines.resize(usize::from(rows), Line::default());
            Value::Lines(lines)
        };
        let form = shared
            .field(Field::new("body", text(&self.body, body.height, FormFocus::Body)).stacked())
            .field(
                Field::new(
                    "rationale",
                    text(&self.rationale, rationale.height, FormFocus::Rationale),
                )
                .stacked(),
            )
            .field(Field::new(
                "priority",
                Value::Choice(label::priority(self.priority)),
            ));
        let form = if self.draft().is_none() {
            form.field(Field::new("deciding item", Value::Text(&self.deciding)))
        } else {
            form
        };
        let focus = self
            .order()
            .iter()
            .position(|focus| *focus == self.focus)
            .unwrap_or(0);
        // Shorter still than one row per text area, the focused field is scrolled into view.
        let laid = form
            .focus(focus)
            .editing(self.focus != FormFocus::Priority)
            .layout(area.width, accent, theme);
        laid.render(frame, area, laid.offset(area.height));
    }
}

/// `W`: the deciding item's key, then the requirement's key typed back.
#[derive(Debug)]
pub(crate) enum WithdrawForm {
    /// Stage 1: which item decides the withdraw.
    Deciding {
        /// The requirement.
        id: RequirementId,
        /// Its key: what stage 2 wants typed back.
        key: String,
        /// The compare-and-set token.
        expected_version: i32,
        /// The deciding key.
        field: TextField,
    },
    /// Stage 2: the requirement's key, typed back.
    Typed {
        /// The requirement.
        id: RequirementId,
        /// Its key.
        key: String,
        /// The compare-and-set token.
        expected_version: i32,
        /// The key stage 1 accepted, trimmed; empty on a draft's review.
        deciding: String,
        /// What is typed.
        field: TextField,
        /// MOD-118 M4 D14: the withdraw *draft* this form reviews, which starts at this stage:
        /// the proposing item decides, so no deciding key is asked.
        draft: Option<DraftNote>,
    },
}

impl WithdrawForm {
    /// Stage 1 over `id`.
    pub(crate) fn new(id: RequirementId, key: String, expected_version: i32) -> Self {
        Self::Deciding {
            id,
            key,
            expected_version,
            field: TextField::new(),
        }
    }

    /// MOD-118 M4 D14: the review of a withdraw draft: the typed key only.
    pub(crate) fn review_draft(
        note: DraftNote,
        id: RequirementId,
        key: String,
        expected_version: i32,
    ) -> Self {
        Self::Typed {
            id,
            key,
            expected_version,
            deciding: String::new(),
            field: TextField::new(),
            draft: Some(note),
        }
    }

    /// The draft this form reviews, `None` for the withdraw of a requirement itself.
    pub(crate) const fn draft(&self) -> Option<&DraftNote> {
        match self {
            Self::Typed { draft, .. } => draft.as_ref(),
            Self::Deciding { .. } => None,
        }
    }

    /// The requirement's key.
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Deciding { key, .. } | Self::Typed { key, .. } => key,
        }
    }

    /// The requirement.
    pub(crate) const fn id(&self) -> RequirementId {
        match self {
            Self::Deciding { id, .. } | Self::Typed { id, .. } => *id,
        }
    }

    /// Moves the compare-and-set token to `head` (a stale answer).
    pub(crate) const fn set_expected_version(&mut self, head: i32) {
        match self {
            Self::Deciding {
                expected_version, ..
            }
            | Self::Typed {
                expected_version, ..
            } => *expected_version = head,
        }
    }

    /// A bracketed paste into the stage's field (MOD-22 review M-1).
    pub(crate) fn on_paste(&mut self, text: &str) {
        match self {
            Self::Deciding { field, .. } | Self::Typed { field, .. } => field.on_paste(text),
        };
    }

    /// A plain key: the stage's field takes it; `Enter` submits the stage, `Esc` cancels, a key
    /// the field does not use passes (MOD-67 M4).
    pub(crate) fn on_key(&mut self, key: KeyEvent) -> FormOutcome {
        let field = match self {
            Self::Deciding { field, .. } | Self::Typed { field, .. } => field,
        };
        match field.on_key(key) {
            FieldOutcome::Submit => FormOutcome::Submit,
            FieldOutcome::Cancel => FormOutcome::Cancel,
            FieldOutcome::Consumed => FormOutcome::Stay,
            FieldOutcome::Pass => FormOutcome::Pass,
        }
    }

    /// Draws the form into the pane's inner `area`; `body` is the requirement's, as the snapshot
    /// shows it, one hard line at a time (a `Line` drops the `\n` of a `TextArea` body). Under it
    /// the stage's form: the deciding item with what a withdraw does as its help, then the key
    /// typed back with what to type; `accent` marks the focused field (`ctx.accent()`).
    pub(crate) fn render(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        body: &str,
        accent: Style,
        theme: &Theme,
    ) {
        let mut lines = body_lines(body, theme);
        lines.push(Line::default());
        let stage = match self {
            Self::Deciding { field, .. } => form()
                .field(Field::new("deciding item", Value::Text(field)).help(WITHDRAWN_STAYS))
                .focus(0),
            Self::Typed {
                key,
                field,
                draft: Some(_),
                ..
            } => form()
                .field(Field::new("key", Value::Text(field)).help(format!(
                    "type {key} to accept this withdraw. {WITHDRAWN_STAYS}"
                )))
                .focus(0),
            Self::Typed {
                key,
                deciding,
                field,
                ..
            } => form()
                .field(Field::new(
                    "deciding item",
                    Value::ReadOnly(deciding.as_str().into()),
                ))
                .field(
                    Field::new("key", Value::Text(field))
                        .help(format!("type {key} to withdraw it. {WITHDRAWN_STAYS}")),
                )
                .focus(1),
        };
        lines.extend(stage.editing(true).lines(area.width, accent, theme));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
    }
}

/// `body` as lines, one per hard line; the paragraph around them wraps each.
fn body_lines(body: &str, theme: &Theme) -> Vec<Line<'static>> {
    body.lines()
        .map(|line| Line::styled(line.to_owned(), theme.base))
        .collect()
}

#[cfg(test)]
mod tests {
    use htui_core::model::{DraftId, DraftRef, Priority, RequirementId};

    use super::{DraftNote, FormFocus, FormOutcome, RequirementForm, WithdrawForm, body_lines};
    use crate::keys::{Act, KeyChord, Keys, load_str, views};
    use crate::ui::Theme;

    fn on_priority(priority: Priority) -> RequirementForm {
        let mut form = RequirementForm::amend(
            RequirementId::new(),
            "R-AREA-1".to_owned(),
            1,
            "",
            "",
            priority,
        );
        form.focus = FormFocus::Priority;
        form
    }

    fn press(form: &mut RequirementForm, spec: &str, keys: &Keys) -> FormOutcome {
        let key = KeyChord::parse_strict(spec)
            .expect("a valid spec")
            .to_event();
        form.on_key(key, keys)
    }

    /// MOD-115 M2 D7 (T0 verify, T5R): every chord the `?` box lists over the form for the
    /// priority's rows acts on the priority as its entry says, so the help line and the
    /// behaviour agree: `l` is listed as later only, since on the priority it always sets later.
    #[test]
    fn every_listed_priority_chord_acts() {
        let keys = Keys::compiled();
        let lines = keys.help_lines(views::REQUIREMENTS_FORM, |_| true);
        // The chords the box lists for `act`: its entry's labels, read back as the row's chords.
        let listed = |act: Act| -> Vec<String> {
            let spec = act.spec().expect("a row");
            let suffix = format!(" {}", spec.help);
            let entry = lines
                .iter()
                .flat_map(|line| &line.entries)
                .find(|entry| entry.ends_with(&suffix))
                .unwrap_or_else(|| panic!("{act:?} is listed: {lines:?}"));
            let labels = entry.strip_suffix(&suffix).expect("the suffix");
            labels
                .split('/')
                .map(|label| {
                    keys.chords(spec.context, act)
                        .iter()
                        .find(|chord| chord.label() == label)
                        .unwrap_or_else(|| panic!("{label} is a chord of {act:?}"))
                        .spec()
                })
                .collect()
        };
        assert_eq!(listed(Act::RequirementsPriorityMust), ["m"]);
        assert_eq!(listed(Act::RequirementsPriorityLater), ["l"]);
        assert!(
            !listed(Act::ChoiceNext).contains(&"l".to_owned()),
            "`l` sets later on the priority, so the box does not call it the next option"
        );
        for spec in listed(Act::RequirementsPriorityMust) {
            let mut form = on_priority(Priority::Later);
            assert_eq!(press(&mut form, &spec, keys), FormOutcome::Stay, "{spec}");
            assert_eq!(form.priority, Priority::Must, "{spec}");
        }
        for spec in listed(Act::RequirementsPriorityLater) {
            for from in [Priority::Must, Priority::Later] {
                let mut form = on_priority(from);
                assert_eq!(press(&mut form, &spec, keys), FormOutcome::Stay, "{spec}");
                assert_eq!(form.priority, Priority::Later, "{spec}");
            }
        }
        for act in [Act::ChoicePrev, Act::ChoiceNext, Act::ChoiceToggle] {
            for spec in listed(act) {
                for (from, to) in [
                    (Priority::Must, Priority::Later),
                    (Priority::Later, Priority::Must),
                ] {
                    let mut form = on_priority(from);
                    assert_eq!(press(&mut form, &spec, keys), FormOutcome::Stay, "{spec}");
                    assert_eq!(form.priority, to, "{act:?} {spec} toggles");
                }
            }
        }
        let mut form = on_priority(Priority::Must);
        assert_eq!(press(&mut form, "esc", keys), FormOutcome::Cancel);
        assert_eq!(press(&mut form, "x", keys), FormOutcome::Pass);
        assert_eq!(press(&mut form, "ctrl-s", keys), FormOutcome::Pass);
    }

    /// MOD-115 M2 D7: a rebound priority key works, and the old letter no longer does.
    #[test]
    fn a_rebound_priority_key_works_and_the_old_one_does_not() {
        let keys = load_str(
            "version = 2\n[requirements]\npriority_must = \"M\"\npriority_later = \"alt-l\"\n\
             [choice]\ntoggle = \"z\"\n",
        )
        .expect("the file loads");
        // MOD-115 M2 RV4: the hint row and the `?` box name the rebound keys, not `m/l`/`Space`.
        assert_eq!(
            keys.hint(views::REQUIREMENTS_FORM, super::super::PRIORITY_HINT),
            "M/Alt+l priority"
        );
        let entries: Vec<String> = keys
            .help_lines(views::REQUIREMENTS_FORM, |_| true)
            .into_iter()
            .flat_map(|line| line.entries)
            .collect();
        for listed in ["M priority must", "Alt+l priority later", "z toggle"] {
            assert!(entries.iter().any(|entry| entry == listed), "{entries:?}");
        }
        let mut form = on_priority(Priority::Later);
        assert_eq!(press(&mut form, "m", &keys), FormOutcome::Pass);
        assert_eq!(form.priority, Priority::Later);
        assert_eq!(press(&mut form, "M", &keys), FormOutcome::Stay);
        assert_eq!(form.priority, Priority::Must);
        assert_eq!(press(&mut form, "alt-l", &keys), FormOutcome::Stay);
        assert_eq!(form.priority, Priority::Later);
        assert_eq!(press(&mut form, "space", &keys), FormOutcome::Pass);
        assert_eq!(press(&mut form, "z", &keys), FormOutcome::Stay);
        assert_eq!(form.priority, Priority::Must);
        // `l` is still `choice.next`, which toggles.
        assert_eq!(press(&mut form, "l", &keys), FormOutcome::Stay);
        assert_eq!(form.priority, Priority::Later);
    }

    /// MOD-115 M2 RV1 M: the priority resolves its keys from the chord pressed, not from the
    /// `[field]` translation's canonical event: with `field.left = ["ctrl-b"]`, `ctrl-b` arrives
    /// as `Left` and toggles nothing, while a pressed `Left` still toggles.
    #[test]
    fn a_translated_field_chord_never_sets_the_priority() {
        let keys = load_str("version = 2\n[field]\nleft = [\"ctrl-b\"]\n").expect("loads");
        let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
        let left = chord("left").to_event();
        let mut form = on_priority(Priority::Must);
        assert_eq!(
            form.on_pressed(left, chord("ctrl-b"), &keys),
            FormOutcome::Pass
        );
        assert_eq!(form.priority, Priority::Must);
        assert_eq!(
            form.on_pressed(left, chord("left"), &keys),
            FormOutcome::Stay
        );
        assert_eq!(form.priority, Priority::Later);
    }

    /// A chord never reaches a text field: the body passes `ctrl-s` to the tab.
    #[test]
    fn a_chord_on_a_text_field_passes() {
        let mut form = on_priority(Priority::Must);
        form.focus = FormFocus::Body;
        assert_eq!(
            press(&mut form, "alt-m", Keys::compiled()),
            FormOutcome::Pass
        );
        assert_eq!(press(&mut form, "m", Keys::compiled()), FormOutcome::Stay);
        assert_eq!(form.body.text(), "m");
    }

    /// A `TextArea` body keeps its line breaks on the withdraw form: `Line` would drop the `\n`
    /// and run the lines together.
    #[test]
    fn a_multi_line_body_stays_on_its_lines() {
        let lines = body_lines("First line.\nSecond line.", &Theme::default());
        let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(text, vec!["First line.", "Second line."]);
    }

    /// A note on draft 9 by `agy:FIX-1`.
    fn note() -> DraftNote {
        DraftNote {
            draft: DraftRef {
                number: 9,
                id: DraftId::new(),
            },
            proposer: "agy:FIX-1".to_owned(),
        }
    }

    /// `form` drawn into a 80 by 20 pane, as text.
    fn drawn(render: impl FnOnce(&mut ratatui::Frame<'_>, ratatui::layout::Rect)) -> String {
        let (width, height) = (80, 20);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("a terminal");
        terminal
            .draw(|frame| render(frame, frame.area()))
            .expect("a frame");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// MOD-118 M4 D14: an amend draft's form has three fields, no deciding item, and says which
    /// draft it reviews through its target.
    #[test]
    fn an_amend_draft_form_has_no_deciding_item() {
        let mut form = RequirementForm::amend_draft(
            note(),
            RequirementId::new(),
            "R-AREA-1".to_owned(),
            2,
            "The body.",
            "The why.",
            Priority::Later,
        );
        assert_eq!(form.draft().map(|note| note.draft.number), Some(9));
        assert_eq!(
            (form.body.text(), form.rationale.text(), form.priority),
            ("The body.", "The why.", Priority::Later)
        );
        let mut seen = vec![form.focus];
        for _ in 0..3 {
            form.cycle(true);
            seen.push(form.focus);
        }
        assert_eq!(
            seen,
            [
                FormFocus::Body,
                FormFocus::Rationale,
                FormFocus::Priority,
                FormFocus::Body
            ],
            "Tab never reaches a deciding field"
        );
        form.cycle(false);
        assert_eq!(
            form.focus,
            FormFocus::Priority,
            "and Shift+Tab wraps the other way"
        );
        assert_eq!(form.deciding(), "");

        let theme = Theme::default();
        let frame = drawn(|frame, area| form.render(frame, area, theme.base, &theme));
        assert!(frame.contains("priority"), "{frame}");
        assert!(!frame.contains("deciding item"), "{frame}");
        // The amend of a requirement itself keeps the field.
        let plain = RequirementForm::amend(
            RequirementId::new(),
            "R-A-1".to_owned(),
            1,
            "",
            "",
            Priority::Must,
        );
        assert!(plain.draft().is_none());
        let frame = drawn(|frame, area| plain.render(frame, area, theme.base, &theme));
        assert!(frame.contains("deciding item"), "{frame}");
    }

    /// MOD-118 M4 D14: a withdraw draft's form is the typed-key stage alone.
    #[test]
    fn a_withdraw_draft_starts_at_the_typed_key() {
        let form =
            WithdrawForm::review_draft(note(), RequirementId::new(), "R-AREA-1".to_owned(), 3);
        assert!(matches!(form, WithdrawForm::Typed { ref deciding, .. } if deciding.is_empty()));
        assert_eq!(
            form.draft().map(|note| note.proposer.as_str()),
            Some("agy:FIX-1")
        );
        assert_eq!(form.key(), "R-AREA-1");
        let theme = Theme::default();
        let frame = drawn(|frame, area| form.render(frame, area, "The body.", theme.base, &theme));
        assert!(frame.contains("The body."), "{frame}");
        assert!(
            frame.contains("type R-AREA-1 to accept this withdraw"),
            "{frame}"
        );
        assert!(!frame.contains("deciding item"), "{frame}");
        // The withdraw of a requirement itself asks for its deciding item first.
        let plain = WithdrawForm::new(RequirementId::new(), "R-AREA-1".to_owned(), 3);
        assert!(plain.draft().is_none());
        let frame = drawn(|frame, area| plain.render(frame, area, "The body.", theme.base, &theme));
        assert!(frame.contains("deciding item"), "{frame}");
    }
}
