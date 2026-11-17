//! The Prompt sub-tab: the prompt this item would be given, and the audit that explains it
//! (MOD-2 plan D102, blueprint B.16).
//!
//! The sixth sub-tab, and the only one that renders something no row holds: the reply carries an
//! assembled prompt, not a `SELECT`. It still holds no store handle (`R-NF-3`, `runs.rs:5`) — the
//! Backlog tab issues the request with the other five reads and the deferred task answers it.
//!
//! MOD-115 M4: the counts and the budget's, a skill's level and its activation words are the
//! kit's (`label::plural`, `setting_source`, `skill_level`, `activation`; MOD-83); the record's
//! own words (`head_tail`, `no_path`, a choice's reason) stay, the audit's vocabulary (D-17, Q3).
//! The template keys are the pane's hint, not the picker row's (MOD-82), and a row wider than the
//! pane ends in `…` (D-24): it is clipped, not wrapped, so the rows keep their numbering.
//!
//! **Nothing here parses the text.** The header lines are built from `trim_record`'s own fields and
//! the body is the canonical text verbatim, so a `</section>` inside a document body is inert
//! (blueprint H-28).

use htui_core::model::{ChoiceReason, ItemId, SkillChoice};
use htui_core::prompt::{
    CommandChoice, CommandOutcome, EnvChoice, EnvOutcome, EnvSource, McpChoice, McpOutcome,
    Section, TrimRecord,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Text};
use ratatui::widgets::Paragraph;

use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Keys, Stack, views};
use crate::preview::PromptPreview;
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::label::{self, plural};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::tabs::backlog::detail::{
    CHOOSE_UNBOUND, DetailId, DetailTab, Framing, Told, message, no_item, unavailable,
};
use crate::ui::{Theme, cells};
use crossterm::event::KeyEvent;

/// How wide the label gutter is: every header line is `label` then the value.
const LABEL: usize = 10;

/// The separator between the audit header and the prompt text.
const RULE: &str = "────────────────────────────────────────";

/// The pane's keys (MOD-82: they left the picker row): `n/p template` with the defaults, read
/// through `BACKLOG_PROMPT` so a rebound key shows its own label.
const PROMPT_HINT: HintSpec = &[Hint::Pair(
    Act::PromptNextTemplate,
    Act::PromptPrevTemplate,
    "template",
)];

/// What the pane says when the project has no template, and where one is made.
const NO_TEMPLATES: &str = "No prompt templates in this project.";

/// Where a prompt template is created: the Skills tab's Templates view.
const MAKE_TEMPLATE: NextStep<'static> = NextStep("Skills \u{203a} Templates creates one");

/// The prompt one item would be given, with its digest, its budget, its section table, its excerpt
/// audit and its declared stand-ins above the canonical text.
#[derive(Debug, Default)]
pub struct PromptTab {
    /// The selected item, so a reply for another one is dropped.
    item: Option<ItemId>,
    /// The last reply for [`item`](Self::item).
    preview: Option<PromptPreview>,
    /// Why there is no preview, when the **store** failed rather than the assembler.
    ///
    /// Held separately from [`preview`](Self::preview) because the two are different facts: an
    /// `Err` outcome is a prompt that refused to assemble and still has a template, a budget and a
    /// record; this is a read that never got that far. Without it the pane would sit on
    /// "Assembling the prompt…" for the life of the selection (plan D11: never a blank pane, and
    /// never a lie either).
    failed: Option<String>,
    /// First visible line.
    scroll: Scroll,
    /// The rendered rows, rebuilt on every reply. Held rather than recomputed per frame: the
    /// prompt text is up to the whole token budget, and a render runs on the UI task.
    lines: Vec<Row>,
    /// How the detail pane and the list beside it are drawn this frame (`DetailTab::framing`,
    /// MOD-115 M4 RV2-L1; RV, repair 2): what the no-item and failed-read steps read.
    told: Told,
}

/// One rendered row of the pane: its text, and whether it is drawn in `Theme::dim` (MOD-9 D46).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Row {
    text: String,
    dim: bool,
}

impl Row {
    /// A row in the normal style.
    fn plain(text: String) -> Self {
        Self { text, dim: false }
    }

    /// This row as the rows it renders to: one per `\n`-separated piece, a trailing `\r` dropped,
    /// each keeping the style. For every row `render_lines` builds this equals the old
    /// `rows.join("\n").lines()` (review finding M5): only the last row could differ, and it is a
    /// line of `assembled.text.lines()` or an `AssembleError` sentence, neither of which ends in
    /// `\n`.
    fn split(self) -> impl Iterator<Item = Self> {
        let dim = self.dim;
        self.text
            .split('\n')
            .map(|piece| piece.strip_suffix('\r').unwrap_or(piece).to_owned())
            .map(move |text| Self { text, dim })
            .collect::<Vec<_>>()
            .into_iter()
    }
}

impl PromptTab {
    /// Identity of the Prompt sub-tab.
    pub const ID: DetailId = DetailId("prompt");

    /// A sub-tab with no preview yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The template name one step around [`available`](PromptPreview::available) from the one
    /// showing, or `None` when there is nothing to cycle to.
    ///
    /// Wrapping, and a list of one cycles to itself — which is deliberately *not* nothing: the
    /// request still goes out, so `n` on a single-template project re-previews rather than
    /// silently doing nothing.
    fn cycle(&self, forward: bool) -> Option<String> {
        let preview = self.preview.as_ref()?;
        let names = &preview.available;
        if names.is_empty() {
            return None;
        }
        let current = preview
            .template
            .as_ref()
            .and_then(|row| names.iter().position(|name| *name == row.name))
            .unwrap_or(0);
        let step = if forward { 1 } else { names.len() - 1 };
        names.get((current + step) % names.len()).cloned()
    }

    /// Rebuilds [`lines`](Self::lines) from the reply.
    ///
    /// The `join` and the re-split are what [`render`](DetailTab::render) used to do **every
    /// frame**, on the UI task, over up to a whole token budget of text — review finding M5. They
    /// are the same two operations, run once per reply, so every row is byte-for-byte the one
    /// `Text::raw(lines.join("\n"))` produced, including the rows a note with an embedded newline
    /// would have contributed. What it buys is that one element of [`lines`](Self::lines) is now
    /// exactly one rendered row, which is what the field's doc already claimed and what makes
    /// [`Scroll`]'s clamp against `lines.len()` true rather than a lower bound.
    ///
    /// The `picker` row counts the templates; their keys are the pane's hint since MOD-115 M4
    /// ([`DetailTab::key_hint`]), so no key is read here.
    fn rebuild(&mut self) {
        let rows = match self.preview.as_ref() {
            Some(preview) => render_lines(preview),
            None => Vec::new(),
        };
        self.lines = rows.into_iter().flat_map(Row::split).collect();
    }
}

/// Every line the pane shows, top to bottom (blueprint B.16).
fn render_lines(preview: &PromptPreview) -> Vec<Row> {
    let mut lines = Vec::new();
    let template = match preview.template.as_ref() {
        Some(row) => format!("{} v{}", row.name, row.version),
        None => "none".to_owned(),
    };
    lines.push(Row::plain(labelled("template", &template)));
    let count = plural(preview.available.len(), "template", "templates");
    lines.push(Row::plain(labelled("picker", &count)));

    // Bound once, and used again at the bottom for the text. The second `match` that used to read
    // `preview.outcome` there needed an `unreachable!` arm to say what this binding says by
    // construction — and an `unreachable!` in a render path is a panic in the event loop if the
    // reasoning behind it ever stops holding (finding L5).
    let assembled = match &preview.outcome {
        Ok(assembled) => {
            lines.push(Row::plain(labelled("digest", &assembled.digest)));
            assembled
        }
        Err(message) => {
            // A refusal is a preview: it is what the run would have said, in the words it would
            // have used, and it is the one thing this pane can tell a maintainer who has just
            // mistyped a `token_budget`.
            lines.push(Row::plain(labelled("refused", message)));
            return lines;
        }
    };
    let record = &assembled.trim;

    lines.push(Row::plain(labelled(
        "budget",
        &format!(
            "{} ({}) \u{b7} reserve {:.2} \u{b7} target {}",
            record.budget,
            label::setting_source(record.budget_source),
            record.reserve,
            record.target
        ),
    )));
    lines.push(Row::plain(labelled(
        "tokens",
        &format!(
            "{} \u{2192} {} \u{b7} {}",
            record.estimated_before, record.estimated_after, record.estimator
        ),
    )));
    lines.extend(excerpt_lines(record).into_iter().map(Row::plain));
    lines.push(Row::default());
    lines.extend(section_lines(&record.sections).into_iter().map(Row::plain));
    lines.push(Row::default());
    // MOD-9 D46: every candidate the assembler decided, the inactive ones dim, so a skill that did
    // not render says why here rather than only in the record.
    for (index, choice) in record.skill_choices.iter().enumerate() {
        let label = if index == 0 { "skills" } else { "" };
        lines.push(Row {
            text: labelled(label, &choice_line(choice)),
            dim: !choice.active,
        });
    }
    if !record.skill_choices.is_empty() {
        lines.push(Row::default());
    }
    // MOD-127 M2 D10: one row per MCP server the step resolved, in the same style: a server that
    // did not launch (off, unsupported, a secret missing) is dim and says why.
    for (index, choice) in record.mcp_choices.iter().enumerate() {
        let label = if index == 0 { "mcp" } else { "" };
        lines.push(Row {
            text: labelled(label, &mcp_line(choice)),
            dim: choice.outcome != McpOutcome::Rendered,
        });
    }
    if !record.mcp_choices.is_empty() {
        lines.push(Row::default());
    }
    // MOD-127 M3 D10: one row per command and one per env preset the step resolved, in the `mcp`
    // style: one the prompt or the launch did not carry (off, not placed, a secret missing) is dim
    // and says why.
    for (index, choice) in record.command_choices.iter().enumerate() {
        let label = if index == 0 { "command" } else { "" };
        lines.push(Row {
            text: labelled(label, &command_line(choice)),
            dim: choice.outcome != CommandOutcome::Rendered,
        });
    }
    for (index, choice) in record.env_choices.iter().enumerate() {
        let label = if index == 0 { "env" } else { "" };
        lines.push(Row {
            text: labelled(label, &env_line(choice)),
            dim: choice.outcome != EnvOutcome::Applied,
        });
    }
    if !(record.command_choices.is_empty() && record.env_choices.is_empty()) {
        lines.push(Row::default());
    }
    for (index, note) in record.notes.iter().enumerate() {
        let label = if index == 0 { "notes" } else { "" };
        lines.push(Row::plain(labelled(label, note)));
    }
    lines.push(Row::plain(RULE.to_owned()));
    lines.extend(
        assembled
            .text
            .lines()
            .map(|line| Row::plain(line.to_owned())),
    );
    lines
}

/// One skill choice as the pane lists it: `<name> v<N|?> · <level> · <activation> → <outcome>`,
/// where the outcome is `active` for `always`, `matched <repo:path>` for `matched` (MOD-9 D125),
/// the reason otherwise. The level and the activation are `kit::label`'s words; the reason is the
/// record's (D-17). CR and LF in a name or a path become spaces, so one choice is one row.
fn choice_line(choice: &SkillChoice) -> String {
    let version = choice
        .version
        .map_or_else(|| "?".to_owned(), |version| version.to_string());
    let outcome = match (choice.reason, &choice.path) {
        (ChoiceReason::Always, _) => "active".to_owned(),
        (ChoiceReason::Matched, Some(path)) => {
            format!("matched {}", path.replace(['\n', '\r'], " "))
        }
        (reason, _) => reason.as_str().to_owned(),
    };
    format!(
        "{} v{version} \u{b7} {} \u{b7} {} \u{2192} {outcome}",
        choice.name.replace(['\n', '\r'], " "),
        label::skill_level(choice.level),
        label::activation(choice.activation),
    )
}

/// One MCP choice as the pane lists it: `<name> \u{b7} <level> \u{b7} <activation> \u{2192} <outcome>`,
/// where the outcome is `rendered`, or `skipped <reason>` in the record's words (`secret_missing`
/// carries the secret's **name**, never a value). The level and the activation are `kit::label`'s
/// words, as a skill's.
fn mcp_line(choice: &McpChoice) -> String {
    let outcome = match &choice.outcome {
        McpOutcome::Rendered => "rendered".to_owned(),
        McpOutcome::Skipped(reason) => format!("skipped {}", reason.describe()),
    };
    format!(
        "{} \u{b7} {} \u{b7} {} \u{2192} {outcome}",
        choice.name.replace(['\n', '\r'], " "),
        label::skill_level(choice.level),
        label::activation(choice.activation),
    )
}

/// One command choice as the pane lists it, in [`mcp_line`]'s shape: the outcome is `rendered`,
/// or `skipped <reason>` (`off`, `not_placed`).
fn command_line(choice: &CommandChoice) -> String {
    let outcome = match &choice.outcome {
        CommandOutcome::Rendered => "rendered".to_owned(),
        CommandOutcome::Skipped(reason) => format!("skipped {}", reason.describe()),
    };
    format!(
        "{} \u{b7} {} \u{b7} {} \u{2192} {outcome}",
        choice.name.replace(['\n', '\r'], " "),
        label::skill_level(choice.level),
        label::activation(choice.activation),
    )
}

/// One env preset choice as the pane lists it, in [`mcp_line`]'s shape: the outcome is
/// `applied` followed by its keys (a secret's key names the secret, `KEY=@NAME` as the form
/// writes it; a key a later preset set again says by whom), or `skipped <reason>` (`off`,
/// `secret_missing <NAME>`). Names only: a value is in no record.
fn env_line(choice: &EnvChoice) -> String {
    let outcome = match &choice.outcome {
        EnvOutcome::Applied => {
            let keys: Vec<String> = choice
                .keys
                .iter()
                .map(|key| {
                    let text = match &key.from {
                        EnvSource::Literal => key.key.clone(),
                        EnvSource::Secret(name) => format!("{}=@{name}", key.key),
                    };
                    match &key.replaced_by {
                        Some(by) => format!("{text} (replaced by {by})"),
                        None => text,
                    }
                })
                .collect();
            if keys.is_empty() {
                "applied".to_owned()
            } else {
                format!("applied {}", keys.join(", "))
            }
        }
        EnvOutcome::Skipped(reason) => format!("skipped {}", reason.describe()),
    };
    format!(
        "{} \u{b7} {} \u{b7} {} \u{2192} {outcome}",
        choice.name.replace(['\n', '\r'], " "),
        label::skill_level(choice.level),
        label::activation(choice.activation),
    )
}

/// The `excerpts` and `roots` lines of §4.5's audit.
///
/// Two lines rather than one because `roots` is what ANA-5 §12 criterion 12 is about and a
/// 43-column detail pane would clip it off the end of a combined line.
fn excerpt_lines(record: &TrimRecord) -> Vec<String> {
    let audit = &record.excerpts;
    let providers = if audit.provider_set.is_empty() {
        "no provider".to_owned()
    } else {
        audit.provider_set.join(", ")
    };
    let roots = if audit.roots.is_empty() {
        // The preview's scope is the project's repos (MOD-7 milestone 4, D120), so an empty list
        // means the project has none; a repo with no path records `no_path` like any other root.
        "none \u{b7} this project has no repo".to_owned()
    } else {
        audit
            .roots
            .iter()
            .map(|root| format!("{} {}", root.repo, root.source.as_str()))
            .collect::<Vec<_>>()
            .join(" \u{b7} ")
    };
    vec![
        labelled(
            "excerpts",
            &format!(
                "{providers} \u{b7} considered {} \u{b7} selected {}",
                audit.considered, audit.selected
            ),
        ),
        labelled("roots", &roots),
    ]
}

/// The section table: a header and one row per `trim_record.sections` entry, in render order.
fn section_lines(sections: &[Section]) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<24}{:>8}{:>8}  {}",
        "section", "before", "after", "strategy"
    )];
    for section in sections {
        // The name is padded in cells (MOD-60 D1): a `Documents` name carries a runtime
        // `document.kind`. Padded, not fitted: the column never clipped.
        let mut row = format!(
            "{}{:>8}{:>8}  {}",
            cells::pad(&section.name.render(), 24),
            section.tokens_before,
            section.tokens_after,
            section.strategy.as_str(),
        );
        // The marker's two numbers are the record's own (blueprint rule 11), so a reader can check
        // the elision in the text against the row that accounts for it.
        if let (Some(elided_lines), Some(elided_bytes)) =
            (section.elided_lines, section.elided_bytes)
        {
            row.push_str(&format!(
                "  elided {elided_lines} lines / {elided_bytes} bytes"
            ));
        }
        if let Some(stubbed) = section.stubbed {
            row.push_str(&format!("  stubbed {stubbed}"));
        }
        if let Some(dropped) = section.dropped {
            row.push_str(&format!("  dropped {dropped}"));
        }
        lines.push(row);
    }
    lines
}

/// `label` in the gutter, then `value`. An empty label is a continuation line.
fn labelled(label: &str, value: &str) -> String {
    format!("{label:<LABEL$}{value}")
}

impl DetailTab for PromptTab {
    fn id(&self) -> DetailId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Prompt"
    }

    fn on_item_change(&mut self, item: Option<ItemId>) {
        self.item = item;
        self.preview = None;
        self.failed = None;
        self.lines.clear();
        self.scroll.reset();
    }

    fn key_stack(&self) -> Stack<'static> {
        views::BACKLOG_PROMPT
    }

    /// Whole chords through `BACKLOG_PROMPT` (MOD-67 M5 PA-1): `backlog.prompt.next_template`/
    /// `prev_template` cycle the template, so `ctrl-n` and `alt-p` no longer do, and the four
    /// pane-scroll acts scroll. With no item or nothing to cycle the act declines and the key goes
    /// on to the tab.
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = KeyChord::from_event(key);
        for act in ctx.keys().actions(self.key_stack(), chord) {
            let forward = match act {
                Act::PromptNextTemplate => true,
                Act::PromptPrevTemplate => false,
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.lines.len());
                }
                _ => continue,
            };
            let (Some(item), Some(name)) = (self.item, self.cycle(forward)) else {
                continue;
            };
            ctx.request(StoreRequest::PromptPreview {
                item,
                template_name: Some(name),
                scope: ctx.scope.clone(),
            });
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// MOD-115 M2 §7: the list's motion scrolls the prompt while the detail is focused.
    fn step(&mut self, step: Step, _ctx: &Ctx<'_>) -> Handled {
        self.scroll.follow(step, self.lines.len())
    }

    fn on_reply(&mut self, reply: &StoreReply, _ctx: &mut Ctx<'_>) {
        if let StoreReply::Failed { request, message } = reply
            && *request == crate::store_worker::PROMPT_PREVIEW
        {
            self.preview = None;
            self.lines.clear();
            self.failed = Some(message.clone());
            self.scroll.reset();
            return;
        }
        let StoreReply::PromptPreview(preview) = reply else {
            return;
        };
        self.failed = None;
        // A preview of another item is a reply to a selection the user has already left. The
        // shell's staleness index drops most of them; this is the one that keeps a burst of `j`
        // presses from showing FEAT-1's prompt under CLEAN-1's header.
        if Some(preview.item) != self.item {
            return;
        }
        self.preview = Some((**preview).clone());
        self.rebuild();
        self.scroll.reset();
    }

    fn framing(&self, framing: Framing) {
        self.told.set(framing);
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        if self.item.is_none() {
            no_item(
                frame,
                area,
                views::BACKLOG_PROMPT,
                CHOOSE_UNBOUND,
                self.told.list(),
                ctx,
            );
            return;
        }
        let Some(preview) = self.preview.as_ref() else {
            match self.failed.as_deref() {
                Some(why) => unavailable(
                    frame,
                    area,
                    &format!("No preview: {why}"),
                    views::BACKLOG_PROMPT,
                    self.told.list(),
                    ctx,
                ),
                None => message(frame, area, "Assembling the prompt\u{2026}", ctx.theme),
            }
            return;
        };
        if preview.available.is_empty() {
            empty::render(frame, area, NO_TEMPLATES, MAKE_TEMPLATE, ctx.theme);
            return;
        }
        // No wrap: a wrapped prompt would renumber every line of the audit above it, and the pane
        // is scrolled rather than reflowed.
        //
        // Only the window, and therefore no `scroll`: `Paragraph::scroll` still needs the whole
        // `Text` built before it can throw all but `area.height` rows of it away, and building it
        // meant copying and re-parsing the prompt — up to ~400 KB for a 100 k-token one — on the UI
        // task, once per frame (finding M5). Skipping the rows here instead renders the identical
        // cells, because the pane does not wrap and one element of `lines` is one row. A row
        // wider than the pane is cut with `…` (D-24), so a clipped row says so.
        let width = usize::from(area.width);
        let window: Vec<Line<'_>> = self
            .lines
            .iter()
            .skip(self.scroll.skip())
            .take(usize::from(area.height))
            .map(|row| {
                let text = cells::clip(&row.text, width);
                if row.dim {
                    Line::styled(text, ctx.theme.dim)
                } else {
                    Line::raw(text)
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(Text::from(window)), area);
    }

    /// `PROMPT_HINT` once a preview names a template to cycle to (MOD-82: the keys left the
    /// picker row); nothing before, or with no template.
    fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        self.item?;
        if self
            .preview
            .as_ref()
            .is_none_or(|preview| preview.available.is_empty())
        {
            return None;
        }
        key_line(keys.hint(views::BACKLOG_PROMPT, PROMPT_HINT), theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::cells::cell_width;
    use htui_core::model::{Activation, BindingLevel};
    use htui_core::prompt::{SectionName, TrimStrategy};
    use ratatui::buffer::Buffer;
    use ratatui::widgets::Widget as _;

    /// MOD-60 D1: the section name is padded in cells, so a document kind in CJK leaves the
    /// `before` figure ending at cell 32 on its row, as `before` does on the header.
    #[test]
    fn a_wide_document_kind_keeps_the_numbers_in_their_columns() {
        let lines = section_lines(&[Section {
            name: SectionName::Documents("\u{6587}\u{66f8}".into()),
            tokens_before: 4321,
            tokens_after: 1234,
            strategy: TrimStrategy::None,
            trimmed: false,
            elided_lines: None,
            elided_bytes: None,
            stubbed: None,
            dropped: None,
        }]);
        let end = |line: &str, needle: &str| {
            let at = line.find(needle).expect("the figure is on the line") + needle.len();
            cell_width(&line[..at])
        };
        assert_eq!(end(&lines[0], "before"), 32, "{:?}", lines[0]);
        assert_eq!(end(&lines[1], "4321"), 32, "{:?}", lines[1]);
    }

    #[test]
    fn the_window_renders_the_cells_the_scrolled_whole_used_to() {
        // Finding M5 is a **cost** change and must not be a behaviour change, and the snapshot
        // suite only ever renders this pane at offset zero. So the claim is pinned here, directly:
        // for every offset — including the two past the end, where `Paragraph::scroll` quietly
        // renders nothing — the window this pane now builds paints the identical cells that
        // `Text::raw(lines.join("\n")).scroll((offset, 0))` painted.
        let rows: Vec<String> = (0..40)
            .map(|n| format!("row {n} with enough text to reach the right edge"))
            .collect();
        let area = Rect::new(0, 0, 20, 8);
        for offset in [0u16, 1, 7, 33, 39, 40, 100] {
            let mut whole = Buffer::empty(area);
            Paragraph::new(Text::raw(rows.join("\n")))
                .scroll((offset, 0))
                .render(area, &mut whole);

            let window: Vec<Line<'_>> = rows
                .iter()
                .skip(usize::from(offset))
                .take(usize::from(area.height))
                .map(|row| Line::raw(row.as_str()))
                .collect();
            let mut only = Buffer::empty(area);
            Paragraph::new(Text::from(window)).render(area, &mut only);

            assert_eq!(whole, only, "the two disagree at offset {offset}");
        }
    }

    /// MOD-115 M4 RV2-M1: no item under the list's cursor is the kit's empty state, its next step
    /// the list's motion through `BACKLOG_PROMPT`; a refused preview is one too, its next step
    /// the re-read.
    #[test]
    fn no_item_and_a_refused_preview_are_empty_states_with_a_next_step() {
        use crate::ui::tabs::backlog::detail::assert_empty_state;
        use crate::ui::tabs::backlog::detail::compose::bench::{Shell, drawn};

        let shell = Shell::new();
        let mut tab = PromptTab::new();
        let text = drawn(43, 6, |frame, area| tab.render(frame, area, &shell.ctx()));
        assert_empty_state(&text, "No item selected.", "j/k chooses one");

        tab.on_item_change(Some(htui_core::fixtures::ids::HTUI_FEAT_1));
        tab.on_reply(
            &StoreReply::Failed {
                request: crate::store_worker::PROMPT_PREVIEW,
                message: "store unreachable".to_owned(),
            },
            &mut shell.ctx(),
        );
        let text = drawn(43, 6, |frame, area| tab.render(frame, area, &shell.ctx()));
        assert_empty_state(
            &text,
            "No preview: store unreachable",
            "j/k away and back retries",
        );
    }

    /// MOD-115 M2 §7: with the detail focused the list's motion scrolls the prompt, a row as `J`
    /// and `K` do, or to either end, clamped to its last row.
    #[test]
    fn a_step_scrolls_the_prompt_as_its_scroll_keys_do() {
        use crate::ui::tabs::backlog::detail::compose::bench::{Shell, key};
        use crossterm::event::KeyCode;

        let shell = Shell::new();
        let filled = || PromptTab {
            lines: (0..6).map(|n| Row::plain(format!("row {n}"))).collect(),
            ..PromptTab::new()
        };
        let (mut stepped, mut keyed) = (filled(), filled());
        assert_eq!(stepped.step(Step::Down, &shell.ctx()), Handled::Consumed);
        let _ = keyed.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        assert_eq!(stepped.scroll, keyed.scroll, "a row, as `J`");
        assert_eq!(stepped.scroll.offset(), 1);
        assert_eq!(stepped.step(Step::Bottom, &shell.ctx()), Handled::Consumed);
        assert_eq!(stepped.scroll.offset(), 5, "the last of six rows");
        assert_eq!(stepped.step(Step::Up, &shell.ctx()), Handled::Consumed);
        assert_eq!(stepped.scroll.offset(), 4);
        assert_eq!(stepped.step(Step::Top, &shell.ctx()), Handled::Consumed);
        assert_eq!(stepped.scroll.offset(), 0);
    }

    #[test]
    fn one_element_of_lines_is_one_rendered_row() {
        // The other half of M5: `rebuild` now does the split `Text::raw` used to do per frame, so
        // a note carrying a newline still contributes two rows and a blank separator still
        // contributes one. Without the `join`/`lines()` round trip this is where they would part.
        let rows = [
            Row::plain("template  prd v1".to_owned()),
            Row::default(),
            Row::plain("notes     first\nsecond".to_owned()),
            Row::plain("last".to_owned()),
        ];
        let split: Vec<String> = rows
            .into_iter()
            .flat_map(Row::split)
            .map(|row| row.text)
            .collect();
        assert_eq!(
            split,
            ["template  prd v1", "", "notes     first", "second", "last",],
            "the blank line survives and the embedded newline becomes its own row"
        );
    }

    #[test]
    fn an_inactive_choice_is_a_dim_row() {
        // MOD-9 D46 / D65: one row per skill choice between the section table and the notes, the
        // `skills` label on the first; an active choice in the normal style, an inactive one dim.
        let mut assembled = htui_core::prompt::assemble(
            &htui_core::prompt::fixtures::phase_implement_attempt2(),
            &htui_core::scrub::MinimalScrubber::new([]),
        )
        .expect("the fixture assembles");
        assembled.trim.skill_choices.push(SkillChoice {
            skill: htui_core::fixtures::ids::SKILL_TESTS,
            name: "legacy\nstyle".to_owned(),
            version: None,
            level: BindingLevel::Global,
            activation: Activation::Off,
            active: false,
            reason: ChoiceReason::Off,
            path: None,
        });
        // The fixture records no note, and the block's place is "before the notes".
        assembled.trim.notes.push("a note".to_owned());
        let preview = PromptPreview {
            item: htui_core::fixtures::ids::HTUI_FEAT_1,
            available: vec!["implement".to_owned()],
            template: Some(htui_core::prompt::TemplateRef {
                name: "implement".to_owned(),
                version: 1,
            }),
            outcome: Ok(assembled),
        };

        let rows = render_lines(&preview);
        let first = labelled(
            "skills",
            "rust-style v2 \u{b7} project \u{b7} always \u{2192} active",
        );
        let second = labelled("", "legacy style v? \u{b7} global \u{b7} off \u{2192} off");
        let at = rows
            .iter()
            .position(|row| row.text == first)
            .unwrap_or_else(|| panic!("the active choice is a row: {rows:#?}"));
        assert!(
            !rows[at].dim,
            "an active choice is drawn in the normal style"
        );
        assert_eq!(
            rows.get(at + 1),
            Some(&Row {
                text: second,
                dim: true
            }),
            "the inactive choice follows, dim, its name on one row"
        );
        assert_eq!(
            rows.get(at + 2),
            Some(&Row::default()),
            "a blank row closes the block"
        );
        assert!(
            rows.get(at + 3)
                .is_some_and(|row| row.text == labelled("notes", "a note")),
            "the notes follow the block"
        );
        let table = rows
            .iter()
            .position(|row| row.text.starts_with("section "))
            .expect("the section table is rendered");
        assert!(table < at, "the block sits below the section table");
    }

    /// MOD-115 M4 (MOD-82, MOD-83): the `picker` row is the count alone, in words; the keys are
    /// the pane's hint (`the_template_keys_are_the_panes_hint`).
    #[test]
    fn the_picker_row_counts_the_templates() {
        let preview = PromptPreview {
            item: htui_core::fixtures::ids::HTUI_FEAT_1,
            available: vec!["implement".to_owned(), "review".to_owned()],
            template: None,
            outcome: Err("no template".to_owned()),
        };
        assert_eq!(
            render_lines(&preview)[1].text,
            labelled("picker", "2 templates")
        );
    }

    #[test]
    fn a_matched_choice_names_its_path() {
        // MOD-9 D125: a matched glob says which file woke it, CR and LF flattened as in names.
        let line = choice_line(&SkillChoice {
            skill: htui_core::fixtures::ids::SKILL_TESTS,
            name: "rust-glob".to_owned(),
            version: Some(1),
            level: BindingLevel::Project,
            activation: Activation::Glob,
            active: true,
            reason: ChoiceReason::Matched,
            path: Some("htui:src/lib\nx.rs".to_owned()),
        });
        assert_eq!(
            line,
            "rust-glob v1 \u{b7} project \u{b7} by glob \u{2192} matched htui:src/lib x.rs"
        );
    }

    #[test]
    fn a_no_match_choice_is_dim_and_says_so() {
        // MOD-9 D125: `no_match` is inactive, so its row is dim and names the reason.
        let mut assembled = htui_core::prompt::assemble(
            &htui_core::prompt::fixtures::phase_implement_attempt2(),
            &htui_core::scrub::MinimalScrubber::new([]),
        )
        .expect("the fixture assembles");
        assembled.trim.skill_choices.push(SkillChoice {
            skill: htui_core::fixtures::ids::SKILL_TESTS,
            name: "rust-glob".to_owned(),
            version: Some(1),
            level: BindingLevel::Project,
            activation: Activation::Glob,
            active: false,
            reason: ChoiceReason::NoMatch,
            path: None,
        });
        let preview = PromptPreview {
            item: htui_core::fixtures::ids::HTUI_FEAT_1,
            available: vec!["implement".to_owned()],
            template: Some(htui_core::prompt::TemplateRef {
                name: "implement".to_owned(),
                version: 1,
            }),
            outcome: Ok(assembled),
        };

        let rows = render_lines(&preview);
        let row = rows
            .iter()
            .find(|row| row.text.contains("rust-glob"))
            .unwrap_or_else(|| panic!("the no_match choice is a row: {rows:#?}"));
        assert!(
            row.text.ends_with("glob \u{2192} no_match"),
            "the reason is spelled out: {row:?}"
        );
        assert!(row.dim, "an inactive choice is dim: {row:?}");
    }

    #[test]
    fn mcp_choices_are_rows_and_a_skipped_one_is_dim() {
        use htui_core::model::McpServerId;
        use htui_core::prompt::SkipReason;

        let mut assembled = htui_core::prompt::assemble(
            &htui_core::prompt::fixtures::phase_implement_attempt2(),
            &htui_core::scrub::MinimalScrubber::new([]),
        )
        .expect("the fixture assembles");
        let choice = |name: &str, level, outcome| McpChoice {
            server: McpServerId::new(),
            name: name.to_owned(),
            level,
            activation: Activation::Always,
            active: true,
            outcome,
        };
        assembled.trim.mcp_choices = vec![
            choice("docs", BindingLevel::Project, McpOutcome::Rendered),
            choice(
                "wiki",
                BindingLevel::Global,
                McpOutcome::Skipped(SkipReason::SecretMissing("WIKI_TOKEN".to_owned())),
            ),
        ];
        assembled.trim.notes.push("a note".to_owned());
        let preview = PromptPreview {
            item: htui_core::fixtures::ids::HTUI_FEAT_1,
            available: vec!["implement".to_owned()],
            template: Some(htui_core::prompt::TemplateRef {
                name: "implement".to_owned(),
                version: 1,
            }),
            outcome: Ok(assembled),
        };

        let rows = render_lines(&preview);
        let at = rows
            .iter()
            .position(|row| row.text.starts_with("mcp"))
            .unwrap_or_else(|| panic!("the first choice is a row: {rows:#?}"));
        assert_eq!(
            rows[at],
            Row {
                text: labelled("mcp", "docs \u{b7} project \u{b7} always \u{2192} rendered"),
                dim: false
            }
        );
        assert_eq!(
            rows[at + 1],
            Row {
                text: labelled(
                    "",
                    "wiki \u{b7} global \u{b7} always \u{2192} skipped secret_missing WIKI_TOKEN"
                ),
                dim: true
            },
            "a skipped server is dim and names the secret, never a value"
        );
        assert_eq!(rows[at + 2], Row::default(), "a blank row closes the block");
        assert_eq!(rows[at + 3].text, labelled("notes", "a note"));
    }

    /// MOD-127 M3 D10: one `command` row per command choice and one `env` row per preset choice,
    /// in the `mcp` row style: an applied preset names its keys (and who replaced one), a skipped
    /// one is dim and says why, by name and never by value.
    #[test]
    fn command_and_env_choices_are_rows() {
        use crate::ui::tabs::backlog::detail::compose::bench::{Shell, drawn};
        use htui_core::model::{CommandId, EnvPresetId};
        use htui_core::prompt::{
            CommandChoice, CommandOutcome, EnvChoice, EnvKeyChoice, EnvOutcome, EnvSource,
            SkipReason,
        };

        let mut preview = previewed(&["implement"]);
        let assembled = preview.outcome.as_mut().expect("the fixture assembles");
        assembled.trim.skill_choices.clear();
        assembled.trim.command_choices = vec![CommandChoice {
            command: CommandId::new(),
            name: "review".to_owned(),
            level: BindingLevel::Phase,
            activation: Activation::Always,
            active: true,
            outcome: CommandOutcome::Rendered,
        }];
        let key = |key: &str, from, replaced_by: Option<&str>| EnvKeyChoice {
            key: key.to_owned(),
            from,
            replaced_by: replaced_by.map(str::to_owned),
        };
        assembled.trim.env_choices = vec![
            EnvChoice {
                preset: EnvPresetId::new(),
                name: "build".to_owned(),
                level: BindingLevel::Project,
                activation: Activation::Always,
                active: true,
                outcome: EnvOutcome::Applied,
                keys: vec![
                    key("BUILD_MODE", EnvSource::Literal, Some("ci")),
                    key(
                        "REGISTRY_URL",
                        EnvSource::Secret("REGISTRY".to_owned()),
                        None,
                    ),
                ],
            },
            EnvChoice {
                preset: EnvPresetId::new(),
                name: "team".to_owned(),
                level: BindingLevel::Phase,
                activation: Activation::Always,
                active: true,
                outcome: EnvOutcome::Skipped(SkipReason::SecretMissing("TEAM_SECRET".to_owned())),
                keys: Vec::new(),
            },
        ];

        let rows = render_lines(&preview);
        let at = rows
            .iter()
            .position(|row| row.text.starts_with(&labelled("command", "")))
            .unwrap_or_else(|| panic!("the command choice is a row: {rows:#?}"));
        assert!(!rows[at].dim, "a rendered command is not dim");
        assert!(!rows[at + 1].dim, "an applied preset is not dim");
        assert!(rows[at + 2].dim, "a skipped preset is dim");
        assert_eq!(rows[at + 3], Row::default(), "a blank row closes the block");

        let shell = Shell::new();
        let mut tab = PromptTab::new();
        tab.on_item_change(Some(htui_core::fixtures::ids::HTUI_FEAT_1));
        tab.on_reply(
            &StoreReply::PromptPreview(Box::new(preview)),
            &mut shell.ctx(),
        );
        let drawn = drawn(110, 60, |frame, area| tab.render(frame, area, &shell.ctx()));
        let text: String = drawn
            .lines()
            .skip_while(|row| !row.contains(&labelled("command", "")))
            .take(4)
            .map(|row| format!("{}\n", row.trim_end()))
            .collect();
        insta::assert_snapshot!(text);
    }

    /// The fixture's assembled prompt for FEAT-1, its budget from the app setting's default, one
    /// glob-attached skill matched, under `available` templates.
    fn previewed(available: &[&str]) -> PromptPreview {
        let mut assembled = htui_core::prompt::assemble(
            &htui_core::prompt::fixtures::phase_implement_attempt2(),
            &htui_core::scrub::MinimalScrubber::new([]),
        )
        .expect("the fixture assembles");
        assembled.trim.budget_source = htui_core::prompt::BudgetSource::AppSettingDefault;
        assembled.trim.skill_choices.push(SkillChoice {
            skill: htui_core::fixtures::ids::SKILL_TESTS,
            name: "rust-glob".to_owned(),
            version: Some(1),
            level: BindingLevel::Phase,
            activation: Activation::Glob,
            active: true,
            reason: ChoiceReason::Matched,
            path: Some("htui:src/lib.rs".to_owned()),
        });
        PromptPreview {
            item: htui_core::fixtures::ids::HTUI_FEAT_1,
            available: available.iter().map(|name| (*name).to_owned()).collect(),
            template: Some(htui_core::prompt::TemplateRef {
                name: "implement".to_owned(),
                version: 1,
            }),
            outcome: Ok(assembled),
        }
    }

    /// A pane on FEAT-1 that has landed `preview`, drawn at `width` x 40, one string per row.
    fn landed(preview: PromptPreview, width: u16) -> (PromptTab, Vec<String>) {
        use crate::ui::tabs::backlog::detail::compose::bench::{Shell, drawn};

        let shell = Shell::new();
        let mut tab = PromptTab::new();
        tab.on_item_change(Some(htui_core::fixtures::ids::HTUI_FEAT_1));
        tab.on_reply(
            &StoreReply::PromptPreview(Box::new(preview)),
            &mut shell.ctx(),
        );
        let rows = drawn(width, 40, |frame, area| {
            tab.render(frame, area, &shell.ctx())
        })
        .lines()
        .map(|row| row.trim_end().to_owned())
        .collect();
        (tab, rows)
    }

    /// MOD-83: the picker row counts the templates in words and names no key (MOD-82: the keys are
    /// the pane's hint); the budget's rung, a skill's level and its activation read as
    /// `kit::label`'s words. The audit's record words stay (D-17, Q3).
    #[test]
    fn the_header_reads_as_words() {
        let (_, rows) = landed(previewed(&["implement", "review"]), 120);
        assert_eq!(rows[1], labelled("picker", "2 templates"), "{rows:#?}");
        let (_, one) = landed(previewed(&["implement"]), 120);
        assert_eq!(one[1], labelled("picker", "1 template"), "{one:#?}");
        assert!(
            rows[3].starts_with("budget    ") && rows[3].contains(" (default) \u{b7} reserve "),
            "{rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.ends_with(
                "rust-glob v1 \u{b7} phase \u{b7} by glob \u{2192} matched htui:src/lib.rs"
            )),
            "{rows:#?}"
        );
        let text = rows.join("\n");
        assert!(!text.contains("(s)") && !text.contains("n / p"), "{text}");
        assert!(!text.contains("app_setting"), "{text}");
    }

    /// MOD-82: the template keys are the pane's hint, through `BACKLOG_PROMPT`, once there is a
    /// template to cycle to; nothing before the preview lands.
    #[test]
    fn the_template_keys_are_the_panes_hint() {
        let theme = Theme::default();
        assert!(
            PromptTab::new()
                .key_hint(Keys::compiled(), &theme)
                .is_none(),
            "no preview, nothing to cycle"
        );
        let (tab, _) = landed(previewed(&["implement", "review"]), 120);
        let hint = tab
            .key_hint(Keys::compiled(), &theme)
            .map(|line| line.to_string());
        assert_eq!(hint.as_deref(), Some("n/p template"));
        let rebound =
            crate::keys::load_str("version = 1\n[backlog.prompt]\nnext_template = \"t\"\n")
                .expect("the keys load");
        let hint = tab.key_hint(&rebound, &theme).map(|line| line.to_string());
        assert_eq!(hint.as_deref(), Some("t/p template"));
    }

    /// Plan DoD 2: a project with no template is `kit::empty`, naming where one is made, and the
    /// pane hints no template key, there being none to cycle to.
    #[test]
    fn no_templates_names_where_one_is_made() {
        let (tab, rows) = landed(previewed(&[]), 120);
        let text = rows.join("\n");
        assert!(text.contains(NO_TEMPLATES), "{rows:#?}");
        assert!(
            text.contains("Skills \u{203a} Templates creates one"),
            "{rows:#?}"
        );
        assert!(
            tab.key_hint(Keys::compiled(), &Theme::default()).is_none(),
            "no template, nothing to cycle"
        );
    }

    /// MOD-81, D-24: a row wider than the pane is cut with `…`; one that fits is drawn whole.
    #[test]
    fn a_clipped_row_ends_in_an_ellipsis() {
        let (_, rows) = landed(previewed(&["implement", "review"]), 30);
        let digest = &rows[2];
        assert!(digest.starts_with("digest    "), "{rows:#?}");
        assert!(digest.ends_with('\u{2026}'), "{digest:?}");
        assert_eq!(cell_width(digest), 30, "{digest:?}");
        assert_eq!(
            rows[0],
            labelled("template", "implement v1"),
            "a row that fits"
        );
    }
}
