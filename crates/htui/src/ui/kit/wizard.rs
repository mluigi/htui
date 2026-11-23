//! A step machine for wizards (MOD-117 M2 D14): an ordered plan of steps, a cursor on one, the
//! moves forward and back, and the crumb line that shows where the person is.
//!
//! [`Wizard::advance`] moves to the next step, or answers [`Moved::Done`] on the last one (the
//! host decides what done means: nothing closes here); [`Wizard::back`] moves to the previous
//! step, or answers [`Moved::Closed`] on the first. A choice made on a step can change which
//! steps follow (a kind with clouds has a clouds step): [`Wizard::replan`] swaps the plan and
//! keeps the current step, or, when the new plan lacks it, falls back to the nearest earlier
//! step that is in it. The crumb line reads `type › kind › version › name & port › preview`,
//! the steps done dim, the current one in the host's accent, the ones to come plain.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::Theme;

/// Between two crumbs.
const SEPARATOR: &str = " \u{203a} ";

/// One step of a wizard: a small value with the word its crumb shows.
pub trait WizardStep: Copy + Eq {
    /// The crumb's word.
    fn label(self) -> &'static str;
}

/// What a move did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    /// The cursor is on another step.
    Step,
    /// `advance` on the last step: the cursor stays; the host finishes.
    Done,
    /// `back` on the first step: the cursor stays; the host closes the wizard.
    Closed,
}

/// The plan and the cursor on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wizard<S: WizardStep> {
    /// The steps in order; never empty.
    steps: Vec<S>,
    /// The current step's index in `steps`.
    at: usize,
}

impl<S: WizardStep> Wizard<S> {
    /// A wizard on the first of `steps`.
    ///
    /// # Panics
    ///
    /// When `steps` is empty: a wizard has a step.
    #[must_use]
    pub fn new(steps: Vec<S>) -> Self {
        assert!(!steps.is_empty(), "a wizard has at least one step");
        Self { steps, at: 0 }
    }

    /// The current step.
    #[must_use]
    pub fn current(&self) -> S {
        self.steps[self.at]
    }

    /// The current step's place, from 1, and how many steps the plan has.
    #[must_use]
    pub fn position(&self) -> (usize, usize) {
        (self.at + 1, self.steps.len())
    }

    /// The steps of the plan, in order.
    #[must_use]
    pub fn steps(&self) -> &[S] {
        &self.steps
    }

    /// The next step, or [`Moved::Done`] on the last one.
    pub fn advance(&mut self) -> Moved {
        if self.at + 1 < self.steps.len() {
            self.at += 1;
            Moved::Step
        } else {
            Moved::Done
        }
    }

    /// The previous step, or [`Moved::Closed`] on the first one.
    pub fn back(&mut self) -> Moved {
        if self.at > 0 {
            self.at -= 1;
            Moved::Step
        } else {
            Moved::Closed
        }
    }

    /// A new plan: the cursor stays on the current step, or, when `steps` lacks it, goes to the
    /// nearest earlier step of the old plan that `steps` holds (its first step when none is).
    /// An empty plan is refused (the old one is kept): never a panic.
    pub fn replan(&mut self, steps: Vec<S>) {
        debug_assert!(!steps.is_empty(), "a new plan has at least one step");
        if steps.is_empty() {
            return;
        }
        let at = self.steps[..=self.at]
            .iter()
            .rev()
            .find_map(|step| steps.iter().position(|each| each == step));
        debug_assert!(
            at.is_some(),
            "a new plan keeps the current step or an earlier one"
        );
        self.at = at.unwrap_or(0);
        self.steps = steps;
    }

    /// The crumb line: each step's label, ` › ` between; the steps before the current one in
    /// `theme.dim`, the current one in `accent`, the ones after in `theme.base`.
    #[must_use]
    pub fn crumbs(&self, theme: &Theme, accent: Style) -> Line<'static> {
        let mut spans = Vec::with_capacity(self.steps.len() * 2);
        for (index, step) in self.steps.iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(SEPARATOR, theme.dim));
            }
            let style = match index.cmp(&self.at) {
                core::cmp::Ordering::Less => theme.dim,
                core::cmp::Ordering::Equal => accent,
                core::cmp::Ordering::Greater => theme.base,
            };
            spans.push(Span::styled(step.label(), style));
        }
        Line::from(spans)
    }

    /// The crumb line folded to `width` cells: whole crumbs on each line, a separator ending
    /// the line it follows, so a narrow pane still shows every step and the current one. A
    /// crumb wider than `width` gets a line of its own (the host clips it).
    #[must_use]
    pub fn crumb_lines(&self, theme: &Theme, accent: Style, width: u16) -> Vec<Line<'static>> {
        let width = usize::from(width);
        let mut lines = Vec::new();
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut used = 0;
        for span in self.crumbs(theme, accent).spans {
            let cells = span.width();
            if span.content != SEPARATOR && !spans.is_empty() && used + cells > width {
                if let Some(last) = spans.last_mut()
                    && last.content == SEPARATOR
                {
                    last.content = SEPARATOR.trim_end().into();
                }
                lines.push(Line::from(core::mem::take(&mut spans)));
                used = 0;
            }
            used += cells;
            spans.push(span);
        }
        if !spans.is_empty() {
            lines.push(Line::from(spans));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier};

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Step {
        One,
        Two,
        Three,
        Four,
    }

    impl WizardStep for Step {
        fn label(self) -> &'static str {
            match self {
                Self::One => "one",
                Self::Two => "two",
                Self::Three => "three",
                Self::Four => "four",
            }
        }
    }

    fn three() -> Wizard<Step> {
        Wizard::new(vec![Step::One, Step::Two, Step::Three])
    }

    #[test]
    fn advance_and_back_walk_the_steps() {
        let mut wizard = three();
        assert_eq!((wizard.current(), wizard.position()), (Step::One, (1, 3)));
        assert_eq!(wizard.advance(), Moved::Step);
        assert_eq!(wizard.advance(), Moved::Step);
        assert_eq!((wizard.current(), wizard.position()), (Step::Three, (3, 3)));
        assert_eq!(wizard.advance(), Moved::Done, "the last step finishes");
        assert_eq!(wizard.current(), Step::Three, "and stays");
        assert_eq!(wizard.back(), Moved::Step);
        assert_eq!(wizard.current(), Step::Two);
    }

    #[test]
    fn back_on_the_first_step_closes() {
        let mut wizard = three();
        assert_eq!(wizard.back(), Moved::Closed);
        assert_eq!(wizard.current(), Step::One, "the cursor stays");
    }

    #[test]
    fn replan_keeps_the_current_step() {
        let mut wizard = three();
        let _ = wizard.advance();
        wizard.replan(vec![Step::One, Step::Two, Step::Four, Step::Three]);
        assert_eq!((wizard.current(), wizard.position()), (Step::Two, (2, 4)));
        assert_eq!(wizard.advance(), Moved::Step);
        assert_eq!(wizard.current(), Step::Four, "the new plan's next step");
        wizard.replan(vec![Step::Four]);
        assert_eq!((wizard.current(), wizard.position()), (Step::Four, (1, 1)));
    }

    #[test]
    fn replan_without_the_current_step_falls_back() {
        let mut wizard = three();
        let _ = wizard.advance();
        let _ = wizard.advance();
        wizard.replan(vec![Step::One, Step::Four]);
        assert_eq!(
            wizard.current(),
            Step::One,
            "the nearest earlier step the plan holds"
        );
        let mut wizard = three();
        let _ = wizard.advance();
        let _ = wizard.advance();
        wizard.replan(vec![Step::One, Step::Two, Step::Four]);
        assert_eq!((wizard.current(), wizard.position()), (Step::Two, (2, 3)));
    }

    #[test]
    fn crumbs_mark_done_and_current() {
        let theme = Theme::default();
        let accent = Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD);
        let mut wizard = three();
        let _ = wizard.advance();
        let line = wizard.crumbs(&theme, accent);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "one \u{203a} two \u{203a} three");
        let styled: Vec<(&str, Style)> = line
            .spans
            .iter()
            .filter(|span| span.content != SEPARATOR)
            .map(|span| (span.content.as_ref(), span.style))
            .collect();
        assert_eq!(
            styled,
            [("one", theme.dim), ("two", accent), ("three", theme.base)]
        );
    }

    #[test]
    fn crumbs_fold_at_a_separator_when_narrow() {
        let theme = Theme::default();
        let accent = Style::default().fg(Color::Magenta);
        let mut wizard = Wizard::new(vec![Step::One, Step::Two, Step::Three, Step::Four]);
        for _ in 0..3 {
            let _ = wizard.advance();
        }
        let text = |width: u16| -> Vec<String> {
            wizard
                .crumb_lines(&theme, accent, width)
                .iter()
                .map(|line| line.to_string().trim_end().to_owned())
                .collect()
        };
        // Wide enough: the one line `crumbs` draws.
        assert_eq!(text(40), ["one \u{203a} two \u{203a} three \u{203a} four"]);
        // Narrow: whole crumbs on each line, the separator ending the earlier one, so the
        // current crumb (the last) still shows.
        assert_eq!(
            text(16),
            ["one \u{203a} two \u{203a}", "three \u{203a} four"]
        );
        let folded = wizard.crumb_lines(&theme, accent, 16);
        assert!(folded.iter().all(|line| line.width() <= 16));
        assert_eq!(
            folded[1].spans.last().map(|span| span.style),
            Some(accent),
            "the current crumb keeps its accent"
        );
        // A crumb wider than the line still gets a line of its own.
        assert_eq!(text(3).len(), 4);
    }
}
