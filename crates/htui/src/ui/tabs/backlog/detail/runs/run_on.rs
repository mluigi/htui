//! The run-on picker (MOD-43 M1 P11, P12): which machine a run of the item goes to.
//!
//! `backlog.runs.start_run_on` (`O`) reads the `R` verdict and asks for the item's
//! `WriteStore::box_choices` ([`StoreRequest::RunOnChoices`](crate::store_worker::StoreRequest::RunOnChoices)); the picker lists this user's
//! machines, each on two lines: its hostname (`· this box` on this box), then its executor, how
//! long ago it was last seen (by the database's clock, so this box's clock never skews it) and
//! the item's required tags it lacks, else the item's repos it has no checkout of, or `ready`.
//! `j`/`k` move, `y` chooses, `n`/`Esc` closes
//! ([`views::RUNS_PICK`](crate::keys::views::RUNS_PICK)). A box that lacks tags or a checkout, or
//! whose executor this build does not know, is listed dim, and `y` on it says why on the status
//! line and sends nothing.
//!
//! The offer (P12, `R-ORCH-10`): a plain `R` whose start is refused for missing tags opens the
//! picker over only the boxes that have them. Choosing one unblocks the item the refusal blocked
//! ([`RunOnStage::Unblocking`]) and, once `Unblocked` comes back, starts it there; a box with no
//! checkout is refused before the unblock, so the offer never unblocks an item it cannot start.
//! The offer is unsolicited, so any key but its own drops it.

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::{
    BoxChoice, BoxChoices, BoxId, Executor, ItemId, RunMode, TargetRefusal, missing_tags_failure,
};
use htui_orch::Command;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{Mode, command};
use crate::app::{Action, Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, KeyChord, Stack};
use crate::ui::cells;
use crate::ui::kit::list::{GUTTER, ellipsize, selection_band};
use crate::ui::kit::modal::{Ask, Modal, ModalSize, modal_rest};

/// The picker's title.
pub(super) const TITLE: &str = "Run on";

/// What the picker says while its boxes are read.
pub(super) const LOADING_LINE: &str = "reading the boxes\u{2026}";

/// The note after this box's hostname.
pub(super) const THIS_BOX: &str = "\u{b7} this box";

/// A box that lacks none of the item's tags.
pub(super) const READY: &str = "ready";

/// What `O` says when no machine is listed at all.
pub(super) const NO_BOX: &str = "no machine is registered to run on";

/// The picker's keys: `j/k move · y choose · n close` under the defaults.
pub(super) const PICK_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::ConfirmYes, "choose"),
    Hint::One(Act::ConfirmNo, "close"),
];

/// While the boxes are read, or the offer's unblock is on its way: it can only be closed.
pub(super) const WAIT_HINT: HintSpec = &[Hint::One(Act::ConfirmNo, "close")];

/// The narrowest the picker's content is drawn, so its border still holds the keys.
const MIN_WIDTH: usize = 30;

/// The indent of a box's second line, under its hostname.
const DETAIL_INDENT: &str = "  ";

/// Where the picker is.
#[derive(Debug)]
pub(super) enum RunOnStage {
    /// `RunOnChoices` is on its way. `offer` holds the missing tags when this is P12's offer.
    Loading {
        /// The tags the refused start lacked; `None` for `O`'s plain picker.
        offer: Option<Vec<String>>,
    },
    /// The boxes are listed.
    Picking(Picker),
    /// The offer's choice: `Unblock` is on its way, and its `Unblocked` starts the run on `on`.
    Unblocking {
        /// The box chosen.
        on: BoxId,
        /// Its hostname, for the line the modal shows meanwhile.
        host: String,
    },
}

/// The listed boxes and the cursor over them.
#[derive(Debug)]
pub(super) struct Picker {
    /// The tags the offer is for; `None` for the plain picker.
    offer: Option<Vec<String>>,
    /// The boxes listed: every machine, or for an offer only those that lack no tag.
    rows: Vec<BoxChoice>,
    /// This process's box, which its row names.
    this_box: Option<BoxId>,
    /// The database clock of the read, which every age is counted from.
    at: DateTime<Utc>,
    /// Index into `rows`.
    cursor: usize,
}

impl Picker {
    /// The picker over `choices`, or the sentence that says why there is nothing to pick: an
    /// offer with no box that has its tags, or no machine at all.
    pub(super) fn new(
        offer: Option<Vec<String>>,
        this_box: Option<BoxId>,
        choices: &BoxChoices,
    ) -> Result<Self, String> {
        let rows: Vec<BoxChoice> = choices
            .boxes
            .iter()
            .filter(|choice| offer.is_none() || choice.missing.is_empty())
            .cloned()
            .collect();
        if rows.is_empty() {
            return Err(offer.map_or_else(
                || NO_BOX.to_owned(),
                |tags| format!("no box has {}", tags.join(", ")),
            ));
        }
        Ok(Self {
            offer,
            rows,
            this_box,
            at: choices.at,
            cursor: 0,
        })
    }

    /// The modal's title: `Run on`, or `Run on a box with <tags>` for an offer.
    fn title(&self) -> String {
        title(self.offer.as_deref())
    }

    /// A box's two lines: its hostname, then
    /// `executor · seen <age> · ready|needs <tags>|no checkout of <repos>`.
    fn lines(&self, choice: &BoxChoice) -> [String; 2] {
        let host = if self.this_box == Some(choice.box_id) {
            format!("{} {THIS_BOX}", choice.hostname)
        } else {
            choice.hostname.clone()
        };
        let fit = if !choice.missing.is_empty() {
            format!("needs {}", choice.missing.join(", "))
        } else if !choice.no_checkout.is_empty() {
            format!("no checkout of {}", choice.no_checkout.join(", "))
        } else {
            READY.to_owned()
        };
        let detail = format!(
            "{DETAIL_INDENT}{} \u{b7} seen {} \u{b7} {fit}",
            choice.executor,
            seen_ago(self.at - choice.last_seen_at)
        );
        [host, detail]
    }

    /// The box centred over `area`, sized to its rows, `hint` on its border; the content rect.
    fn render(&self, frame: &mut Frame<'_>, area: Rect, hint: &str, ctx: &Ctx<'_>) -> Rect {
        let theme = ctx.theme;
        let lines: Vec<[String; 2]> = self.rows.iter().map(|row| self.lines(row)).collect();
        let title = self.title();
        let width = lines
            .iter()
            .flatten()
            .map(|line| cells::cell_width(line))
            .max()
            .unwrap_or(0)
            // The gutter, and the hint and title on the border with their chrome.
            .saturating_add(1)
            .max(cells::cell_width(hint) + 2)
            .max(cells::cell_width(&title) + 4)
            .max(MIN_WIDTH);
        let content = Modal::new(&title)
            .size(ModalSize::Fit {
                content_w: u16::try_from(width).unwrap_or(u16::MAX),
                content_h: u16::try_from(lines.len() * 2).unwrap_or(u16::MAX),
            })
            .hint(hint)
            .render(frame, area, theme);
        if content.width < 2 {
            return content;
        }
        // The boxes that fit, the cursor's always among them.
        let fits = usize::from(content.height / 2).max(1);
        let first = (self.cursor + 1).saturating_sub(fits);
        let inner = content.width - 1;
        for (slot, (index, (row, text))) in self
            .rows
            .iter()
            .zip(&lines)
            .enumerate()
            .skip(first)
            .take(fits)
            .enumerate()
        {
            let on = index == self.cursor;
            let style = if refusal(row).is_none() {
                theme.base
            } else {
                theme.dim
            };
            for (offset, line) in text.iter().enumerate() {
                let y = usize::from(content.y) + slot * 2 + offset;
                let Ok(y) = u16::try_from(y) else { continue };
                if y >= content.bottom() {
                    continue;
                }
                let gutter = if on {
                    Span::styled(GUTTER, theme.accent)
                } else {
                    Span::raw(" ")
                };
                frame.render_widget(
                    Paragraph::new(Line::from(gutter)),
                    Rect::new(content.x, y, 1, 1),
                );
                let line_style = if offset == 0 { style } else { theme.dim };
                let line = Line::from(Span::styled(line.clone(), line_style));
                let line = if on {
                    selection_band(line, inner, theme)
                } else {
                    ellipsize(line, inner)
                };
                frame.render_widget(Paragraph::new(line), Rect::new(content.x + 1, y, inner, 1));
            }
        }
        content
    }
}

/// The modal's title for an offer of `tags`, or the plain picker's.
fn title(offer: Option<&[String]>) -> String {
    offer.map_or_else(
        || TITLE.to_owned(),
        |tags| format!("{TITLE} a box with {}", tags.join(", ")),
    )
}

/// Why `choice` cannot be chosen, or `None`, in the engine's order: an executor this build does
/// not know (its own sentence, P5), then the item's tags it lacks (`R-ORCH-10`'s words), then the
/// item's repos it has no checkout of (the engine's `NoCheckout` sentence, P7).
pub(super) fn refusal(choice: &BoxChoice) -> Option<String> {
    if let Executor::Other(executor) = &choice.executor {
        return Some(
            TargetRefusal::UnknownExecutor {
                name: choice.hostname.clone(),
                host: choice.hostname.clone(),
                executor: executor.clone(),
            }
            .to_string(),
        );
    }
    if !choice.missing.is_empty() {
        return Some(format!(
            "box {} is {}",
            choice.hostname,
            missing_tags_failure(&choice.missing)
        ));
    }
    (!choice.no_checkout.is_empty()).then(|| {
        TargetRefusal::NoCheckout {
            name: choice.hostname.clone(),
            host: choice.hostname.clone(),
            repos: choice.no_checkout.clone(),
        }
        .to_string()
    })
}

/// How long ago, rounded down to its unit: `12 s`, `4 min`, `3 h`, `2 d`. A negative age (a
/// row seen after the read's clock) reads `0 s`.
#[must_use]
pub(super) fn seen_ago(age: TimeDelta) -> String {
    let seconds = age.num_seconds().max(0);
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3_600 => format!("{} min", seconds / 60),
        3_600..86_400 => format!("{} h", seconds / 3_600),
        _ => format!("{} d", seconds / 86_400),
    }
}

/// The picked start: `R`'s command, sent to `on`.
pub(super) fn start_on(item: ItemId, on: BoxId, ctx: &Ctx<'_>) -> Command {
    Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: Some(ctx.scope.workspace_id),
        on: Some(on),
    }
}

impl RunOnStage {
    /// Whether this stage is P12's offer, which any key but its own drops.
    const fn is_offer(&self) -> bool {
        match self {
            Self::Loading { offer } => offer.is_some(),
            Self::Picking(picker) => picker.offer.is_some(),
            Self::Unblocking { .. } => false,
        }
    }

    /// The keys this stage's border names.
    pub(super) const fn hint_spec(&self) -> HintSpec {
        match self {
            Self::Picking(_) => PICK_HINT,
            Self::Loading { .. } | Self::Unblocking { .. } => WAIT_HINT,
        }
    }

    /// One key while the picker is up, resolved through [`views::RUNS_PICK`](
    /// crate::keys::views::RUNS_PICK): the mode it leaves the pane in, and whether the key was
    /// its. `confirm.no` closes every stage; an offer is dropped by any key but its own, and the
    /// plain picker swallows the rest unless the modal layer lets it through (`modal_rest`).
    pub(super) fn on_key(
        self,
        item: ItemId,
        stack: Stack<'_>,
        chord: KeyChord,
        ctx: &Ctx<'_>,
    ) -> (Mode, Handled) {
        let act = ctx.keys().actions(stack, chord).first().copied();
        if act == Some(Act::ConfirmNo) {
            return (Mode::Browse, Handled::Consumed);
        }
        let rest = modal_rest(stack, chord);
        match self {
            Self::Picking(mut picker) => match act {
                Some(Act::ListDown) => {
                    picker.cursor = (picker.cursor + 1).min(picker.rows.len().saturating_sub(1));
                    (Mode::RunOn(Self::Picking(picker)), Handled::Consumed)
                }
                Some(Act::ListUp) => {
                    picker.cursor = picker.cursor.saturating_sub(1);
                    (Mode::RunOn(Self::Picking(picker)), Handled::Consumed)
                }
                Some(Act::ConfirmYes) => {
                    let Some(choice) = picker.rows.get(picker.cursor) else {
                        return (Mode::Browse, Handled::Consumed);
                    };
                    if let Some(reason) = refusal(choice) {
                        ctx.emit(Action::Error(reason));
                        return (Mode::RunOn(Self::Picking(picker)), Handled::Consumed);
                    }
                    let on = choice.box_id;
                    if picker.offer.is_some() {
                        // The refusal blocked the item (P12): unblock it, then start it there.
                        ctx.request(command(Command::Unblock { item }));
                        let host = choice.hostname.clone();
                        (
                            Mode::RunOn(Self::Unblocking { on, host }),
                            Handled::Consumed,
                        )
                    } else {
                        ctx.request(command(start_on(item, on, ctx)));
                        (Mode::Browse, Handled::Consumed)
                    }
                }
                _ if picker.offer.is_some() => (Mode::Browse, rest),
                _ => (Mode::RunOn(Self::Picking(picker)), rest),
            },
            stage if stage.is_offer() => (Mode::Browse, rest),
            stage => (Mode::RunOn(stage), rest),
        }
    }

    /// Draws the stage over `area`, `hint` on its border; the content rect.
    pub(super) fn render(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        hint: &str,
        ctx: &Ctx<'_>,
    ) -> Rect {
        let (title, line) = match self {
            Self::Picking(picker) => return picker.render(frame, area, hint, ctx),
            Self::Loading { offer } => (title(offer.as_deref()), LOADING_LINE.to_owned()),
            Self::Unblocking { host, .. } => (
                TITLE.to_owned(),
                format!("unblocking the item to start it on {host}\u{2026}"),
            ),
        };
        Ask::new(&title)
            .hint(hint)
            .line(Line::styled(line, ctx.theme.base))
            .render(frame, area, ctx.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_ago_rounds_down_to_its_unit() {
        let cases = [
            (0, "0 s"),
            (12, "12 s"),
            (59, "59 s"),
            (60, "1 min"),
            (4 * 60 + 59, "4 min"),
            (3_599, "59 min"),
            (3_600, "1 h"),
            (3 * 3_600 + 59 * 60, "3 h"),
            (86_399, "23 h"),
            (86_400, "1 d"),
            (2 * 86_400 + 86_399, "2 d"),
            (-5, "0 s"),
        ];
        for (seconds, want) in cases {
            assert_eq!(seen_ago(TimeDelta::seconds(seconds)), want, "{seconds} s");
        }
    }
}
