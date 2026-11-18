//! The close-out checklist (MOD-135 M2 D4): what `C` shows once the engine's preview is in, a kit
//! [`Modal`] over the Runs pane, as the run-on picker (`run_on.rs`) is drawn.
//!
//! Its lines, in order: the close-out's summary line; row 0, the resolution, ` (proposed)` while it
//! is the checklist's proposal; when the latest graph run finished but its work has not landed,
//! the records that hold `done` back; the integration records, one per line (`nothing to land`
//! with none), earlier runs dim; the suspect citations, one row each, set to `re-confirm` or
//! `leave`; and the item's open children, in the warning style.
//!
//! `list.down`/`list.up` move the cursor over the rows; `choice.prev`/`next`/`toggle` cycle the
//! resolution over `checklist.closable` on row 0 and flip a citation between `re-confirm` and
//! `leave` on its row. Every citation starts on `leave`: nothing is re-confirmed unless the person
//! presses (R-ID-6). Rows are drawn ellipsized, every other line wraps, and the window keeps the
//! cursor's row in view.

use htui_core::model::AcceptedReconfirm;
use htui_orch::closeout::{Preview, integration_outcome};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{CLOSE_OUT_TITLE, close_out_summary, cycle};
use crate::app::Ctx;
use crate::keys::{Act, Hint, HintSpec};
use crate::ui::Theme;
use crate::ui::cells;
use crate::ui::kit::label::{self, plural};
use crate::ui::kit::list::{GUTTER, ellipsize, selection_band};
use crate::ui::kit::modal::{CHROME, Modal, ModalSize};
use crate::ui::kit::text::{STAMP, wrapped};

/// The integration line of an item none of whose runs wrote a record (every repo `local`).
pub(super) const INTEGRATION_NONE: &str = "integration: nothing to land";

/// The heading over the integration records.
pub(super) const INTEGRATION_HEAD: &str = "integration:";

/// The heading over the suspect citations.
pub(super) const SUSPECT_HEAD: &str = "suspect citations:";

/// A suspect citation the close-out re-stamps at the version shown.
pub(super) const RECONFIRM: &str = "re-confirm";

/// A suspect citation the close-out leaves suspect: every citation's start (R-ID-6).
pub(super) const LEAVE: &str = "leave";

/// After the resolution while it is the checklist's proposal.
pub(super) const PROPOSED: &str = " (proposed)";

/// The checklist's keys with suspect citations: the rows, the pick, then `y`
/// (`j/k row · ←/→ pick · y next` under the defaults, 27 cells, which a question's border holds
/// at the pane's 43 columns); the `?` box lists every key. With no citation the pane's
/// `WARN_HINT` names the resolution keys instead.
pub(super) const CHECKLIST_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "row"),
    Hint::Glyphs(Act::ChoicePrev, Act::ChoiceNext, "pick"),
    Hint::One(Act::ConfirmYes, "next"),
];

/// The widest the content grows, in cells: a question's (`Ask`) width.
const MAX_WIDTH: u16 = 60;

/// The narrowest the content is drawn, so its border still holds the keys.
const MIN_WIDTH: usize = 30;

/// Columns a `Fit` modal leaves free on the screen, two each side (`kit::modal`), so the lines
/// are wrapped at the width they are drawn at.
const MARGIN_COLS: u16 = 4;

/// The indent of an integration record under its heading.
const RECORD_INDENT: &str = "  ";

/// The close-out checklist on screen (MOD-135 M2 D4): the preview with its checklist, the cursor
/// (0 = the resolution row, 1..=n = `preview.checklist.suspect[i - 1]`), and what each suspect
/// citation is set to.
#[derive(Debug)]
pub(super) struct Checklist {
    /// The engine's preview; `preview.resolution` is the resolution picked.
    pub(super) preview: Preview,
    /// The row under the cursor.
    cursor: usize,
    /// Per suspect citation, in `preview.checklist.suspect` order: `true` = re-confirm.
    accepted: Vec<bool>,
}

impl Checklist {
    /// The checklist over `preview`: the cursor on the resolution, every citation on `leave`.
    pub(super) fn new(preview: Preview) -> Self {
        let accepted = vec![false; preview.checklist.suspect.len()];
        Self {
            preview,
            cursor: 0,
            accepted,
        }
    }

    /// Whether the checklist lists a suspect citation, so the cursor has rows to move over.
    pub(super) fn has_rows(&self) -> bool {
        !self.accepted.is_empty()
    }

    /// One act of [`views::RUNS_CONFIRM`](crate::keys::views::RUNS_CONFIRM) other than its
    /// answers: `list.down`/`list.up` move the cursor, and `choice.prev`/`next`/`toggle` cycle the
    /// resolution on row 0 (`toggle` steps forward) or flip the citation under the cursor.
    /// `true` when the act was the checklist's.
    pub(super) fn on_act(&mut self, act: Act) -> bool {
        match act {
            Act::ListDown => self.cursor = (self.cursor + 1).min(self.accepted.len()),
            Act::ListUp => self.cursor = self.cursor.saturating_sub(1),
            Act::ChoicePrev | Act::ChoiceNext | Act::ChoiceToggle => {
                match self.cursor.checked_sub(1) {
                    None => self.preview.resolution = cycle(&self.preview, act != Act::ChoicePrev),
                    Some(row) => {
                        if let Some(accepted) = self.accepted.get_mut(row) {
                            *accepted = !*accepted;
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// The citations set to re-confirm, in `suspect` order, each at the requirement version the
    /// checklist shows (MOD-135 M2 D5): what `Command::CloseOut` carries.
    pub(super) fn reconfirm(&self) -> Vec<AcceptedReconfirm> {
        self.preview
            .checklist
            .suspect
            .iter()
            .zip(&self.accepted)
            .filter(|&(_, &accepted)| accepted)
            .map(|(citation, _)| AcceptedReconfirm {
                requirement: citation.requirement.id,
                kind: citation.kind,
                version: citation.requirement.version,
            })
            .collect()
    }

    /// How many citations are set to re-confirm.
    pub(super) fn accepted(&self) -> usize {
        self.accepted.iter().filter(|&&accepted| accepted).count()
    }

    /// The checklist's lines in order (D4), each with its row: `Some(0)` the resolution,
    /// `Some(i)` the `i`th suspect citation, `None` a line the cursor never lands on.
    pub(super) fn lines(&self, theme: &Theme) -> Vec<(Line<'static>, Option<usize>)> {
        let preview = &self.preview;
        let checklist = &preview.checklist;
        let mut lines = vec![(
            styled(close_out_summary(preview, None, 0), theme.base),
            None,
        )];
        let proposed = if preview.resolution == checklist.proposed {
            PROPOSED
        } else {
            ""
        };
        lines.push((
            styled(
                format!(
                    "resolution: {}{proposed}",
                    label::resolution(preview.resolution)
                ),
                theme.base,
            ),
            Some(0),
        ));
        if checklist.finished && !checklist.landed {
            let unlanded: Vec<String> = checklist
                .records
                .iter()
                .filter(|row| {
                    Some(row.record.run_id) == checklist.latest_run && !row.record.state.is_landed()
                })
                .map(|row| format!("`{}` {}", row.repo_name, row.record.state))
                .collect();
            lines.push((
                styled(
                    format!("done needs landed work: {}", unlanded.join(", ")),
                    theme.warning,
                ),
                None,
            ));
        }
        if checklist.records.is_empty() {
            lines.push((styled(INTEGRATION_NONE.to_owned(), theme.base), None));
        } else {
            lines.push((styled(INTEGRATION_HEAD.to_owned(), theme.base), None));
            for row in &checklist.records {
                let style = if Some(row.record.run_id) == checklist.latest_run {
                    theme.base
                } else {
                    theme.dim
                };
                lines.push((
                    styled(
                        format!(
                            "{RECORD_INDENT}{} {} {}: {}",
                            row.run_queued_at.format(STAMP),
                            row.repo_name,
                            row.record.mode,
                            integration_outcome(&row.record, &checklist.key)
                        ),
                        style,
                    ),
                    None,
                ));
            }
        }
        if self.has_rows() {
            lines.push((styled(SUSPECT_HEAD.to_owned(), theme.base), None));
            for (index, (citation, &accepted)) in
                checklist.suspect.iter().zip(&self.accepted).enumerate()
            {
                lines.push((
                    styled(
                        format!(
                            "{} {} v{}\u{2192}v{}: {}",
                            citation.requirement.key,
                            citation.kind,
                            citation.requirement_version,
                            citation.requirement.version,
                            if accepted { RECONFIRM } else { LEAVE }
                        ),
                        theme.base,
                    ),
                    Some(index + 1),
                ));
            }
        }
        if checklist.has_open_children() {
            let keys: Vec<&str> = checklist
                .open_children
                .iter()
                .map(|child| child.key.as_str())
                .collect();
            lines.push((
                styled(
                    format!(
                        "parent of {}: {}",
                        plural(keys.len(), "open child", "open children"),
                        keys.join(", ")
                    ),
                    theme.warning,
                ),
                None,
            ));
        }
        lines
    }

    /// The checklist centred over `area`, `hint` on its border; the content rect. A gutter
    /// column marks the cursor's row, rows are cut to the width and every other line wraps.
    pub(super) fn render(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        hint: &str,
        ctx: &Ctx<'_>,
    ) -> Rect {
        let theme = ctx.theme;
        let lines = self.lines(theme);
        let wanted = lines
            .iter()
            .map(|(line, _)| line.width())
            .max()
            .unwrap_or(0)
            // The gutter, and the hint and title on the border with their chrome.
            .saturating_add(1)
            .max(cells::cell_width(hint) + 2)
            .max(cells::cell_width(CLOSE_OUT_TITLE) + 4)
            .max(MIN_WIDTH);
        let room = area.width.saturating_sub(MARGIN_COLS + CHROME);
        let content_w = u16::try_from(wanted)
            .unwrap_or(u16::MAX)
            .min(MAX_WIDTH)
            .min(room);
        let rows = layout(&lines, content_w.saturating_sub(1));
        let content = Modal::new(CLOSE_OUT_TITLE)
            .size(ModalSize::Fit {
                content_w,
                content_h: u16::try_from(rows.len()).unwrap_or(u16::MAX),
            })
            .hint(hint)
            .render(frame, area, theme);
        if content.width < 2 || content.height == 0 {
            return content;
        }
        let inner = content.width - 1;
        let rows = if inner == content_w.saturating_sub(1) {
            rows
        } else {
            layout(&lines, inner)
        };
        // The rows that fit, the cursor's always among them.
        let at = rows
            .iter()
            .position(|(_, row)| *row == Some(self.cursor))
            .unwrap_or(0);
        let first = (at + 1).saturating_sub(usize::from(content.height));
        for ((line, row), y) in rows
            .into_iter()
            .skip(first)
            .zip(content.y..content.bottom())
        {
            let on = row == Some(self.cursor);
            let gutter = if on {
                Span::styled(GUTTER, theme.accent)
            } else {
                Span::raw(" ")
            };
            frame.render_widget(
                Paragraph::new(Line::from(gutter)),
                Rect::new(content.x, y, 1, 1),
            );
            let line = if on {
                selection_band(line, inner, theme)
            } else {
                ellipsize(line, inner)
            };
            frame.render_widget(Paragraph::new(line), Rect::new(content.x + 1, y, inner, 1));
        }
        content
    }
}

/// `text` as a one-span line in `style`.
fn styled(text: String, style: Style) -> Line<'static> {
    Line::from(Span::styled(text, style))
}

/// The drawn rows of `lines` at `width` cells: a row as given (the draw cuts it), any other line
/// as given when it fits, else wrapped in its first span's style.
fn layout(
    lines: &[(Line<'static>, Option<usize>)],
    width: u16,
) -> Vec<(Line<'static>, Option<usize>)> {
    let mut rows = Vec::new();
    for (line, row) in lines {
        if row.is_some() || line.width() <= usize::from(width) {
            rows.push((line.clone(), *row));
            continue;
        }
        let style = line.spans.first().map_or(line.style, |span| span.style);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        rows.extend(
            wrapped(&text, usize::from(width))
                .into_iter()
                .map(|piece| (styled(piece, style), None)),
        );
    }
    rows
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::{DateTime, TimeZone, Utc};
    use htui_core::fixtures::ids;
    use htui_core::model::{
        CitationKind, CloseOutChecklist, CloseOutRecord, IntegrateMode, Integration,
        IntegrationState, ItemCitation, ItemState, OpenChild, Priority, ProjectId, RepoId,
        Requirement, RequirementAreaId, RequirementId, RequirementState, Resolution, RunId, Status,
        UserId,
    };

    use super::*;

    /// The clock every fixture row is stamped at: `09-02 14:00`.
    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, 2, 14, 0, 0)
            .single()
            .expect("a valid instant")
    }

    /// The checklist of `FEAT-1` with `status`, `finished`, these suspect citations, records and
    /// children. The latest graph run is the last record's (none with no record); `landed`,
    /// `proposed` and `closable` follow the close-out law as `CloseOutChecklist::assemble`
    /// derives them.
    pub(crate) fn checklist_of(
        status: Status,
        finished: bool,
        suspect: Vec<ItemCitation>,
        records: Vec<CloseOutRecord>,
        children: Vec<OpenChild>,
    ) -> CloseOutChecklist {
        let latest_run = records.last().map(|row| row.record.run_id);
        let landed = records
            .iter()
            .filter(|row| Some(row.record.run_id) == latest_run)
            .all(|row| row.record.state.is_landed());
        let proposed = Resolution::default_for(status, (finished && landed).then_some(""));
        let closable = if status == Status::Closed {
            Vec::new()
        } else {
            Resolution::ALL
                .iter()
                .copied()
                .filter(|resolution| resolution.closes_from(status, finished))
                .filter(|resolution| landed || !resolution.needs_landed_work())
                .collect()
        };
        CloseOutChecklist {
            item: ids::HTUI_FEAT_1,
            key: "FEAT-1".to_owned(),
            title: "TUI scaffold".to_owned(),
            status,
            state: ItemState::Open,
            live_run: None,
            latest_run,
            finished,
            landed,
            waiting: false,
            records,
            proposed,
            closable,
            suspect,
            open_children: children,
        }
    }

    /// The preview of `FEAT-1` over `checklist`: one run, three commit rows, summary v2.
    pub(crate) fn preview_of(checklist: CloseOutChecklist) -> Preview {
        Preview {
            key: checklist.key.clone(),
            title: checklist.title.clone(),
            status: checklist.status,
            finished: checklist.finished,
            resolution: checklist.proposed,
            runs: 1,
            rows: 3,
            version: 2,
            duplicate_of: None,
            superseded_by: Vec::new(),
            checklist,
        }
    }

    /// A suspect `kind` citation of `key`, stamped at `stamp`, the requirement now at `now`.
    pub(crate) fn suspect(key: &str, kind: CitationKind, stamp: i32, now: i32) -> ItemCitation {
        ItemCitation {
            requirement: Requirement {
                id: RequirementId::new(),
                project_id: ProjectId::new(),
                area_id: RequirementAreaId::new(),
                area_code: "ENT".to_owned(),
                number: Some(1),
                key: key.to_owned(),
                refines_id: None,
                child_number: None,
                body: "The body.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                state: RequirementState::Active,
                version: now,
                created_by: UserId::new(),
                created_at: at(),
                updated_at: at(),
            },
            kind,
            requirement_version: stamp,
            proposed_by_step_id: None,
            suspect: true,
        }
    }

    /// A `push` record of `run` in `repo`, its run queued at `queued_at`.
    fn record(
        run: RunId,
        repo: &str,
        state: IntegrationState,
        queued_at: DateTime<Utc>,
    ) -> CloseOutRecord {
        CloseOutRecord {
            record: Integration {
                run_id: run,
                repo_id: RepoId::new(),
                project_id: ProjectId::new(),
                mode: IntegrateMode::Push,
                remote: "git@forge:htui.git".to_owned(),
                target_branch: "main".to_owned(),
                state,
                refusal: None,
                landed_hash: (state == IntegrationState::Landed)
                    .then(|| "0123456789abcdef".to_owned()),
                pr_ref: None,
                pr_url: None,
                created_at: queued_at,
                updated_at: queued_at,
            },
            repo_name: repo.to_owned(),
            run_queued_at: queued_at,
        }
    }

    /// An open child keyed `key`.
    fn child(key: &str) -> OpenChild {
        OpenChild {
            item: htui_core::model::ItemId::new(),
            project_id: ProjectId::new(),
            key: key.to_owned(),
            status: Status::Open,
        }
    }

    /// A finished `open` item's checklist with `suspect` citations and nothing else.
    fn with_citations(suspect: Vec<ItemCitation>) -> Checklist {
        Checklist::new(preview_of(checklist_of(
            Status::Open,
            true,
            suspect,
            Vec::new(),
            Vec::new(),
        )))
    }

    /// The lines' texts, each with its row.
    fn texts(checklist: &Checklist) -> Vec<(String, Option<usize>)> {
        checklist
            .lines(&Theme::default())
            .into_iter()
            .map(|(line, row)| {
                (
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect(),
                    row,
                )
            })
            .collect()
    }

    #[test]
    fn a_checklist_without_citations_has_one_row_and_starts_on_the_proposal() {
        let mut checklist = with_citations(Vec::new());
        assert!(!checklist.has_rows());
        assert_eq!(checklist.cursor, 0);
        assert_eq!(checklist.preview.resolution, Resolution::Done);
        let rows: Vec<_> = texts(&checklist)
            .into_iter()
            .filter(|(_, row)| row.is_some())
            .collect();
        assert_eq!(rows, [("resolution: done (proposed)".to_owned(), Some(0))]);
        assert!(
            checklist.on_act(Act::ListDown),
            "the move is the checklist's"
        );
        assert_eq!(
            checklist.cursor, 0,
            "with no citation row 0 is the only one"
        );
        assert!(checklist.reconfirm().is_empty() && checklist.accepted() == 0);
        assert!(
            !checklist.on_act(Act::ConfirmYes),
            "an answer is the pane's"
        );
    }

    #[test]
    fn list_keys_move_between_the_resolution_and_the_citations() {
        let mut checklist = with_citations(vec![
            suspect("R-ENT-1", CitationKind::Addresses, 1, 2),
            suspect("R-ENT-2", CitationKind::Amends, 3, 4),
        ]);
        assert!(checklist.has_rows());
        let mut seen = Vec::new();
        for act in [
            Act::ListDown,
            Act::ListDown,
            Act::ListDown,
            Act::ListUp,
            Act::ListUp,
            Act::ListUp,
        ] {
            assert!(checklist.on_act(act));
            seen.push(checklist.cursor);
        }
        assert_eq!(seen, [1, 2, 2, 1, 0, 0], "clamped at both ends");
    }

    #[test]
    fn choice_keys_flip_a_citation_and_cycle_the_resolution_only_over_closable() {
        // A finished item whose work has not landed: `done` and `concluded` are not closable.
        let checklist = checklist_of(
            Status::Open,
            true,
            vec![suspect("R-ENT-1", CitationKind::Addresses, 1, 2)],
            vec![record(RunId::new(), "api", IntegrationState::Pending, at())],
            Vec::new(),
        );
        assert_eq!(
            checklist.closable,
            [
                Resolution::Rejected,
                Resolution::Withdrawn,
                Resolution::Superseded,
                Resolution::Duplicate,
            ]
        );
        let mut checklist = Checklist::new(preview_of(checklist));
        assert_eq!(checklist.preview.resolution, Resolution::Withdrawn);
        let mut walked = Vec::new();
        for _ in 0..4 {
            assert!(checklist.on_act(Act::ChoiceNext));
            walked.push(checklist.preview.resolution);
        }
        assert_eq!(
            walked,
            [
                Resolution::Superseded,
                Resolution::Duplicate,
                Resolution::Rejected,
                Resolution::Withdrawn,
            ]
        );
        assert!(checklist.on_act(Act::ChoicePrev));
        assert_eq!(checklist.preview.resolution, Resolution::Rejected);
        assert!(checklist.on_act(Act::ChoiceToggle));
        assert_eq!(checklist.preview.resolution, Resolution::Withdrawn);
        assert_eq!(checklist.accepted(), 0, "row 0's keys flip no citation");

        checklist.on_act(Act::ListDown);
        for (act, accepted) in [
            (Act::ChoiceToggle, 1),
            (Act::ChoiceNext, 0),
            (Act::ChoicePrev, 1),
        ] {
            assert!(checklist.on_act(act));
            assert_eq!(checklist.accepted(), accepted, "{act:?}");
        }
        assert_eq!(
            checklist.preview.resolution,
            Resolution::Withdrawn,
            "a citation row's keys leave the resolution"
        );
    }

    #[test]
    fn reconfirm_lists_the_accepted_at_the_version_shown() {
        let first = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let second = suspect("R-ENT-2", CitationKind::Amends, 3, 4);
        let third = suspect("R-ENT-3", CitationKind::Reserves, 1, 5);
        let mut checklist = with_citations(vec![first.clone(), second, third.clone()]);
        for act in [
            Act::ListDown,
            Act::ChoiceToggle,
            Act::ListDown,
            Act::ListDown,
            Act::ChoiceToggle,
        ] {
            checklist.on_act(act);
        }
        assert_eq!(checklist.accepted(), 2);
        assert_eq!(
            checklist.reconfirm(),
            [
                AcceptedReconfirm {
                    requirement: first.requirement.id,
                    kind: CitationKind::Addresses,
                    version: 2,
                },
                AcceptedReconfirm {
                    requirement: third.requirement.id,
                    kind: CitationKind::Reserves,
                    version: 5,
                },
            ]
        );
        let rows: Vec<_> = texts(&checklist)
            .into_iter()
            .filter(|(_, row)| row.is_some_and(|row| row > 0))
            .map(|(text, _)| text)
            .collect();
        assert_eq!(
            rows,
            [
                "R-ENT-1 addresses v1\u{2192}v2: re-confirm",
                "R-ENT-2 amends v3\u{2192}v4: leave",
                "R-ENT-3 reserves v1\u{2192}v5: re-confirm",
            ]
        );
    }

    #[test]
    fn the_lines_show_outcomes_the_landing_wait_and_open_children() {
        let earlier = record(
            RunId::new(),
            "api",
            IntegrationState::Landed,
            at() - chrono::TimeDelta::days(1),
        );
        let latest = RunId::new();
        let pending = record(latest, "api", IntegrationState::Pending, at());
        let landed = record(latest, "web", IntegrationState::Landed, at());
        let checklist = Checklist::new(preview_of(checklist_of(
            Status::Open,
            true,
            vec![suspect("R-ENT-1", CitationKind::Addresses, 1, 2)],
            vec![earlier.clone(), pending.clone(), landed.clone()],
            Vec::new(),
        )));
        let outcome = |row: &CloseOutRecord| integration_outcome(&row.record, "FEAT-1");
        assert_eq!(
            texts(&checklist),
            [
                (
                    "close FEAT-1 as withdrawn \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2"
                        .to_owned(),
                    None
                ),
                ("resolution: withdrawn (proposed)".to_owned(), Some(0)),
                ("done needs landed work: `api` pending".to_owned(), None),
                (INTEGRATION_HEAD.to_owned(), None),
                (
                    format!("  09-01 14:00 api push: {}", outcome(&earlier)),
                    None
                ),
                (
                    format!("  09-02 14:00 api push: {}", outcome(&pending)),
                    None
                ),
                (
                    format!("  09-02 14:00 web push: {}", outcome(&landed)),
                    None
                ),
                (SUSPECT_HEAD.to_owned(), None),
                ("R-ENT-1 addresses v1\u{2192}v2: leave".to_owned(), Some(1)),
            ]
        );
        let theme = Theme::default();
        let lines = checklist.lines(&theme);
        assert_eq!(lines[2].0.spans[0].style, theme.warning, "the wait warns");
        assert_eq!(
            lines[4].0.spans[0].style, theme.dim,
            "an earlier run is dim"
        );
        assert_eq!(lines[5].0.spans[0].style, theme.base, "the latest is not");

        // A `local` item wrote no record, and two open children are named in the warning style.
        let local = Checklist::new(preview_of(checklist_of(
            Status::Open,
            true,
            Vec::new(),
            Vec::new(),
            vec![child("FEAT-4"), child("FEAT-5")],
        )));
        let texts = texts(&local);
        assert_eq!(
            texts[1..],
            [
                ("resolution: done (proposed)".to_owned(), Some(0)),
                (INTEGRATION_NONE.to_owned(), None),
                ("parent of 2 open children: FEAT-4, FEAT-5".to_owned(), None),
            ]
        );
        let lines = local.lines(&theme);
        assert_eq!(lines[3].0.spans[0].style, theme.warning);

        // Another resolution than the proposal drops the mark.
        let mut picked = local;
        picked.on_act(Act::ChoiceNext);
        assert_eq!(
            texts_of_row0(&picked),
            "resolution: concluded",
            "only the proposal is marked"
        );
    }

    /// Row 0's text.
    fn texts_of_row0(checklist: &Checklist) -> String {
        texts(checklist)
            .into_iter()
            .find(|(_, row)| *row == Some(0))
            .map(|(text, _)| text)
            .expect("row 0 is always listed")
    }
}
