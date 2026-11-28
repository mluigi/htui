//! The close-out checklist (MOD-135 M2 D4): what `C` shows once the engine's preview is in, a kit
//! [`Modal`] over the Runs pane, as the run-on picker (`run_on.rs`) is drawn.
//!
//! Its lines, in order: the close-out's summary line; row 0, the resolution, ` (proposed)` while it
//! is the checklist's proposal; when the latest graph run finished but its work has not landed,
//! the records that hold `done` back; the integration records, one per line (`nothing to land`
//! with none), earlier runs dim; the suspect citations, one row each, set to `re-confirm` or
//! `leave`, a coordinator's proposal for one (MOD-136 M2 S5) named after its choice with its
//! rationale on a dim line under it; the pending follow-up drafts (MOD-135 M3 D8), one row each, set to `accept` or
//! `leave`, a draft whose kind was deleted followed by a dim line saying so; and the item's open
//! children, in the warning style.
//!
//! `list.down`/`list.up` move the cursor over the rows; `choice.prev`/`next`/`toggle` cycle the
//! resolution over `checklist.closable` on row 0, flip a citation between `re-confirm` and
//! `leave` on its row, and flip a follow-up between `accept` and `leave` on its row unless its
//! kind is gone. Every citation and every follow-up starts on `leave`: nothing is re-confirmed or
//! created unless the person presses (R-ID-6). Rows are drawn ellipsized, every other line wraps,
//! and the window keeps the cursor's row in view.

use htui_core::model::{AcceptedReconfirm, CitationAction, DraftId};
use htui_core::store::follow_up_has_no_kind;
use htui_orch::closeout::{FollowUp, Preview, integration_outcome};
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

/// The heading over the follow-up drafts (MOD-135 M3 D8).
pub(super) const FOLLOW_UPS_HEAD: &str = "follow-ups:";

/// A follow-up draft the close-out accepts, minting its item (MOD-135 M3 D2).
pub(super) const ACCEPT: &str = "accept";

/// After the resolution while it is the checklist's proposal.
pub(super) const PROPOSED: &str = " (proposed)";

/// After a suspect citation's choice while a coordinator's turn proposed something for it
/// (MOD-136 M2 S5): `proposed: re-confirm` or `proposed: amend draft:<n>`. The choice stays
/// `leave`; the proposal is only read.
pub(super) const PROPOSED_CITATION: &str = " \u{b7} proposed: ";

/// The notice line after the ask key (MOD-136 M3 D2's re-ask), until the next read of the runs.
pub(super) const ASKED: &str = "asked the coordinator";

/// The indent of a proposal's rationale under its citation's row.
const RATIONALE_INDENT: &str = "    ";

/// The checklist's keys with suspect citations: the rows, the pick, `y`, then the coordinator
/// re-ask (`j/k row · ←/→ pick · y next · t ask` under the defaults, 35 cells, which a question's
/// border holds at the pane's 43 columns); the `?` box lists every key. With no citation the pane's
/// `WARN_HINT` names the resolution keys instead.
pub(super) const CHECKLIST_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "row"),
    Hint::Glyphs(Act::ChoicePrev, Act::ChoiceNext, "pick"),
    Hint::One(Act::ConfirmYes, "next"),
    Hint::One(Act::RunsAskCoordinator, "ask"),
];

/// The widest the content grows, in cells: a question's (`Ask`) width.
const MAX_WIDTH: u16 = 60;

/// The narrowest the content is drawn, so its border still holds the keys.
const MIN_WIDTH: usize = 30;

/// Columns a `Fit` modal leaves free on the screen, two each side (`kit::modal`), so the lines
/// are wrapped at the width they are drawn at.
const MARGIN_COLS: u16 = 4;

/// The cells a line's content may take when the modal is widest: `MAX_WIDTH` less the gutter
/// column. A coordinator's rationale is cut to it so one proposal takes one line;
/// [`Checklist::render`] cuts it again to the width it draws at when the terminal leaves less.
const CUT_WIDTH: u16 = MAX_WIDTH - 1;

/// The indent of an integration record under its heading.
const RECORD_INDENT: &str = "  ";

/// The close-out checklist on screen (MOD-135 M2 D4): the preview with its checklist, the cursor
/// (0 = the resolution row, 1..=n = `preview.checklist.suspect[i - 1]`, n+1..=n+m =
/// `preview.follow_ups[i - n - 1]`), what each suspect citation is set to, and what each
/// follow-up is set to (MOD-135 M3 D8).
#[derive(Debug)]
pub(super) struct Checklist {
    /// The engine's preview; `preview.resolution` is the resolution picked.
    pub(super) preview: Preview,
    /// The row under the cursor.
    cursor: usize,
    /// Per suspect citation, in `preview.checklist.suspect` order: `true` = re-confirm.
    accepted: Vec<bool>,
    /// Per follow-up draft, in `preview.follow_ups` order: `true` = accept.
    follow: Vec<bool>,
    /// The notice line under the rows (MOD-136 M3 D2): [`ASKED`] until the next read of the runs,
    /// or the sentence a refused ask came back with, which stays (`true` = a refusal).
    notice: Option<(String, bool)>,
}

impl Checklist {
    /// The checklist over `preview`: the cursor on the resolution, every citation and every
    /// follow-up on `leave`.
    pub(super) fn new(preview: Preview) -> Self {
        let accepted = vec![false; preview.checklist.suspect.len()];
        let follow = vec![false; preview.follow_ups.len()];
        Self {
            preview,
            cursor: 0,
            accepted,
            follow,
            notice: None,
        }
    }

    /// The re-ask went out: say so until the runs are read again.
    pub(super) fn asked(&mut self) {
        self.notice = Some((ASKED.to_owned(), false));
    }

    /// The re-ask was refused with `sentence`: it replaces the notice and stays.
    pub(super) fn refused(&mut self, sentence: &str) {
        self.notice = Some((sentence.to_owned(), true));
    }

    /// The runs were read again: a notice that only says the ask went out is done; a refusal
    /// stays.
    pub(super) fn read(&mut self) {
        if self.notice.as_ref().is_some_and(|(_, refusal)| !refusal) {
            self.notice = None;
        }
    }

    /// Whether the checklist lists a suspect citation or a follow-up, so the cursor has rows to
    /// move over.
    pub(super) fn has_rows(&self) -> bool {
        !self.accepted.is_empty() || !self.follow.is_empty()
    }

    /// One act of [`views::RUNS_CONFIRM`](crate::keys::views::RUNS_CONFIRM) other than its
    /// answers: `list.down`/`list.up` move the cursor, and `choice.prev`/`next`/`toggle` cycle the
    /// resolution on row 0 (`toggle` steps forward) or flip the citation or follow-up under the
    /// cursor (a follow-up whose kind is gone stays on `leave`). `true` when the act was the
    /// checklist's.
    pub(super) fn on_act(&mut self, act: Act) -> bool {
        match act {
            Act::ListDown => {
                self.cursor = (self.cursor + 1).min(self.accepted.len() + self.follow.len());
            }
            Act::ListUp => self.cursor = self.cursor.saturating_sub(1),
            Act::ChoicePrev | Act::ChoiceNext | Act::ChoiceToggle => {
                match self.cursor.checked_sub(1) {
                    None => self.preview.resolution = cycle(&self.preview, act != Act::ChoicePrev),
                    Some(row) => {
                        if let Some(accepted) = self.accepted.get_mut(row) {
                            *accepted = !*accepted;
                        } else if let Some(index) = row.checked_sub(self.accepted.len())
                            && self
                                .preview
                                .follow_ups
                                .get(index)
                                .is_some_and(FollowUp::acceptable)
                            && let Some(follow) = self.follow.get_mut(index)
                        {
                            *follow = !*follow;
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

    /// The follow-up drafts set to accept, in row order (MOD-135 M3 D8): what
    /// `Command::CloseOut` carries.
    pub(super) fn follow_ups(&self) -> Vec<DraftId> {
        self.preview
            .follow_ups
            .iter()
            .zip(&self.follow)
            .filter(|&(_, &accept)| accept)
            .map(|(follow_up, _)| follow_up.draft.id)
            .collect()
    }

    /// How many follow-up drafts are set to accept.
    pub(super) fn accepted_follow_ups(&self) -> usize {
        self.follow.iter().filter(|&&accept| accept).count()
    }

    /// How many citations are set to re-confirm.
    pub(super) fn accepted(&self) -> usize {
        self.accepted.iter().filter(|&&accepted| accepted).count()
    }

    /// The checklist's lines in order (D4), each with its row: `Some(0)` the resolution,
    /// `Some(i)` the `i`th suspect citation, then the follow-ups after the last citation's row,
    /// `None` a line the cursor never lands on.
    pub(super) fn lines(&self, theme: &Theme) -> Vec<(Line<'static>, Option<usize>)> {
        self.lines_cut(theme, CUT_WIDTH)
    }

    /// [`lines`](Self::lines) with a coordinator's rationale cut to `cut` cells, the width the
    /// lines are drawn at.
    fn lines_cut(&self, theme: &Theme, cut: u16) -> Vec<(Line<'static>, Option<usize>)> {
        let preview = &self.preview;
        let checklist = &preview.checklist;
        let mut lines = vec![(
            styled(close_out_summary(preview, None, 0, 0), theme.base),
            None,
        )];
        let effective_proposed = preview
            .status_request
            .as_ref()
            .and_then(|req| req.resolution)
            .filter(|res| checklist.closable.contains(res))
            .unwrap_or(checklist.proposed);
        let proposed = if preview.resolution == effective_proposed {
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
        if let Some(req) = &preview.status_request {
            let reason = req.reason.split_whitespace().collect::<Vec<_>>().join(" ");
            let by = req
                .step_label
                .as_deref()
                .map_or_else(String::new, |label| format!(" ({label})"));
            let (text, style) = match req.resolution {
                Some(res) if checklist.closable.contains(&res) => (
                    format!("  requested {}{by}: {reason}", label::resolution(res)),
                    theme.dim,
                ),
                Some(res) => (
                    format!(
                        "  requested {}{by}: {reason} (not closable now)",
                        label::resolution(res)
                    ),
                    theme.warning,
                ),
                None => (format!("  requested close{by}: {reason}"), theme.dim),
            };
            lines.push((styled(text, style), None));
        }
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
        if !self.accepted.is_empty() {
            lines.push((styled(SUSPECT_HEAD.to_owned(), theme.base), None));
            for (index, (citation, &accepted)) in
                checklist.suspect.iter().zip(&self.accepted).enumerate()
            {
                // The newest pending proposal of a coordinator's turn for this citation: shown,
                // never acted on (D6: the person's re-confirm is the only write).
                let proposal = preview.citation_proposals.iter().find(|proposal| {
                    proposal.requirement == citation.requirement.id
                        && proposal.kind == citation.kind
                });
                let proposed = proposal.map_or_else(String::new, |proposal| {
                    let action = match (proposal.action, proposal.draft) {
                        (CitationAction::Amend, Some(draft)) => format!("amend {draft}"),
                        (CitationAction::Amend, None) => "amend".to_owned(),
                        (CitationAction::Reconfirm, _) => RECONFIRM.to_owned(),
                    };
                    format!("{PROPOSED_CITATION}{action}")
                });
                lines.push((
                    styled(
                        format!(
                            "{} {} v{}\u{2192}v{}: {}{proposed}",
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
                if let Some(proposal) = proposal {
                    // One line, as the status request's reason is drawn, cut to the modal.
                    let rationale = proposal
                        .rationale
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !rationale.is_empty() {
                        lines.push((
                            ellipsize(
                                styled(format!("{RATIONALE_INDENT}{rationale}"), theme.dim),
                                cut,
                            ),
                            None,
                        ));
                    }
                }
            }
        }
        if !self.follow.is_empty() {
            lines.push((styled(FOLLOW_UPS_HEAD.to_owned(), theme.base), None));
            let first = self.accepted.len() + 1;
            for (index, (follow_up, &accept)) in
                preview.follow_ups.iter().zip(&self.follow).enumerate()
            {
                let draft = &follow_up.draft;
                // One line, as the waiting list's `draft_text` draws it.
                let title = draft.title.split_whitespace().collect::<Vec<_>>().join(" ");
                lines.push((
                    styled(
                        format!(
                            "{}: {} \u{b7} {} \u{b7} {} \u{b7} {title}",
                            draft.reference(),
                            if accept { ACCEPT } else { LEAVE },
                            follow_up.target_slug,
                            follow_up.kind_prefix.as_deref().unwrap_or("?"),
                        ),
                        theme.base,
                    ),
                    Some(first + index),
                ));
                if !follow_up.acceptable() {
                    lines.push((
                        styled(
                            format!("  {}", follow_up_has_no_kind(draft.reference())),
                            theme.dim,
                        ),
                        None,
                    ));
                }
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
        if let Some((text, refusal)) = &self.notice {
            let style = if *refusal { theme.warning } else { theme.dim };
            lines.push((styled(text.clone(), style), None));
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
        let mut lines = self.lines(theme);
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
        // A rationale is one line cut to the width drawn at, not to the widest the modal grows:
        // cut wider, a narrow terminal would wrap it into several.
        if content_w.saturating_sub(1) < CUT_WIDTH {
            lines = self.lines_cut(theme, content_w.saturating_sub(1));
        }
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
        CitationKind, CloseOutChecklist, CloseOutRecord, Draft, DraftRef, DraftStatus,
        IntegrateMode, Integration, IntegrationState, ItemCitation, ItemState, OpenChild, Priority,
        ProjectId, RepoId, Requirement, RequirementAreaId, RequirementId, RequirementState,
        Resolution, RunId, Status, StatusRequestId, UserId,
    };
    use htui_orch::closeout::{ProposedCitation, ProposedStatus};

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
            follow_ups: Vec::new(),
            status_request: None,
            citation_proposals: Vec::new(),
        }
    }

    /// A pending follow-up `draft:<number>` titled `title`, aimed at htui as a `FEAT` (`kind`
    /// names the prefix; `None` is a draft whose kind was deleted).
    pub(crate) fn follow_up(number: i64, title: &str, kind: Option<&str>) -> FollowUp {
        FollowUp {
            draft: Draft {
                id: DraftId::new(),
                number,
                project_id: ids::PROJECT_HTUI,
                kind_id: kind.map(|_| ids::KIND_HTUI_FEAT),
                title: title.to_owned(),
                body: String::new(),
                run_id: RunId::new(),
                step_id: None,
                status: DraftStatus::Pending,
                item_id: None,
                decided_by: None,
                decided_at: None,
                reason: None,
                created_at: at(),
            },
            target_slug: "htui".to_owned(),
            kind_prefix: kind.map(ToOwned::to_owned),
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

    /// A finished `open` item's checklist with `suspect` citations, `follow_ups` and `children`.
    fn with_follow_ups(
        suspect: Vec<ItemCitation>,
        follow_ups: Vec<FollowUp>,
        children: Vec<OpenChild>,
    ) -> Checklist {
        let preview = preview_of(checklist_of(
            Status::Open,
            true,
            suspect,
            Vec::new(),
            children,
        ));
        Checklist::new(Preview {
            follow_ups,
            ..preview
        })
    }

    /// MOD-135 M3 D2, D8: a follow-up row comes after the citations, starts on `leave`, and the
    /// choice keys flip it; `follow_ups` lists the accepted ones in row order.
    #[test]
    fn follow_ups_start_on_leave_and_flip_to_accept() {
        let first = follow_up(7, "Retry the landing", Some("FEAT"));
        let second = follow_up(8, "Log the retry", Some("FEAT"));
        let mut checklist = with_follow_ups(
            vec![suspect("R-ENT-1", CitationKind::Addresses, 1, 2)],
            vec![first.clone(), second.clone()],
            Vec::new(),
        );
        assert!(checklist.has_rows());
        assert!(
            checklist.follow_ups().is_empty(),
            "every follow-up starts on leave"
        );
        assert_eq!(checklist.accepted_follow_ups(), 0);
        checklist.on_act(Act::ListDown);
        checklist.on_act(Act::ListDown);
        assert_eq!(checklist.cursor, 2, "the first follow-up's row");
        assert!(checklist.on_act(Act::ChoiceToggle));
        assert_eq!(checklist.follow_ups(), [first.draft.id]);
        assert_eq!(checklist.accepted(), 0, "a follow-up row flips no citation");
        checklist.on_act(Act::ListDown);
        checklist.on_act(Act::ChoiceToggle);
        assert_eq!(checklist.follow_ups(), [first.draft.id, second.draft.id]);
        assert_eq!(checklist.accepted_follow_ups(), 2);
        checklist.on_act(Act::ListDown);
        assert_eq!(checklist.cursor, 3, "clamped at the last follow-up");
        checklist.on_act(Act::ListUp);
        checklist.on_act(Act::ChoiceNext);
        assert_eq!(checklist.follow_ups(), [second.draft.id]);
        assert_eq!(
            checklist.preview.resolution,
            Resolution::Done,
            "a follow-up row's keys leave the resolution"
        );
        let rows: Vec<_> = texts(&checklist)
            .into_iter()
            .filter(|(_, row)| row.is_some_and(|row| row > 1))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "draft:7: leave \u{b7} htui \u{b7} FEAT \u{b7} Retry the landing".to_owned(),
                    Some(2)
                ),
                (
                    "draft:8: accept \u{b7} htui \u{b7} FEAT \u{b7} Log the retry".to_owned(),
                    Some(3)
                ),
            ]
        );
    }

    /// MOD-135 M3 D2: a follow-up whose kind was deleted is listed, stays on `leave` whatever
    /// the choice keys do, and carries the store's sentence on a dim line that is not a row.
    #[test]
    fn a_follow_up_without_its_kind_cannot_be_accepted() {
        let gone = follow_up(7, "Retry the landing", None);
        let mut checklist = with_follow_ups(Vec::new(), vec![gone.clone()], Vec::new());
        assert!(checklist.has_rows());
        checklist.on_act(Act::ListDown);
        assert_eq!(checklist.cursor, 1, "the follow-up's row");
        for act in [Act::ChoiceToggle, Act::ChoiceNext, Act::ChoicePrev] {
            assert!(checklist.on_act(act));
            assert!(checklist.follow_ups().is_empty(), "{act:?}");
        }
        let gone_line = format!("  {}", follow_up_has_no_kind(gone.draft.reference()));
        let texts = texts(&checklist);
        let at = texts
            .iter()
            .position(|(text, _)| *text == gone_line)
            .unwrap_or_else(|| panic!("the kind-gone line: {texts:?}"));
        assert_eq!(texts[at].1, None, "the sentence is not a row");
        assert_eq!(
            texts[at - 1],
            (
                "draft:7: leave \u{b7} htui \u{b7} ? \u{b7} Retry the landing".to_owned(),
                Some(1)
            )
        );
        assert_eq!(
            checklist.lines(&Theme::default())[at].0.spans[0].style,
            Theme::default().dim
        );
    }

    /// MOD-135 M3 D8: the follow-ups come after the citations under their heading, a title is
    /// drawn on one line, and the open children stay last. With follow-ups and no citation,
    /// no citation heading is drawn.
    #[test]
    fn the_lines_list_follow_ups_after_the_citations() {
        let checklist = with_follow_ups(
            vec![suspect("R-ENT-1", CitationKind::Addresses, 1, 2)],
            vec![
                follow_up(7, "Retry the landing", Some("FEAT")),
                follow_up(8, "Log\n  the   retry", Some("FIX")),
            ],
            vec![child("FEAT-4")],
        );
        let lines = texts(&checklist);
        assert_eq!(
            lines[lines.len() - 6..],
            [
                (SUSPECT_HEAD.to_owned(), None),
                ("R-ENT-1 addresses v1\u{2192}v2: leave".to_owned(), Some(1)),
                (FOLLOW_UPS_HEAD.to_owned(), None),
                (
                    "draft:7: leave \u{b7} htui \u{b7} FEAT \u{b7} Retry the landing".to_owned(),
                    Some(2)
                ),
                (
                    "draft:8: leave \u{b7} htui \u{b7} FIX \u{b7} Log the retry".to_owned(),
                    Some(3)
                ),
                ("parent of 1 open child: FEAT-4".to_owned(), None),
            ]
        );

        let alone = with_follow_ups(
            Vec::new(),
            vec![follow_up(7, "Retry the landing", Some("FEAT"))],
            Vec::new(),
        );
        let lines = texts(&alone);
        assert!(
            !lines.iter().any(|(text, _)| text == SUSPECT_HEAD),
            "no empty citation heading: {lines:?}"
        );
        assert_eq!(
            lines[lines.len() - 2..],
            [
                (FOLLOW_UPS_HEAD.to_owned(), None),
                (
                    "draft:7: leave \u{b7} htui \u{b7} FEAT \u{b7} Retry the landing".to_owned(),
                    Some(1)
                ),
            ]
        );
    }

    /// A pending proposal of a coordinator's turn for `citation`: a re-confirm, or (with
    /// `draft`) an amend whose requirement draft is `draft:<number>`.
    fn proposal(citation: &ItemCitation, draft: Option<i64>, rationale: &str) -> ProposedCitation {
        ProposedCitation {
            requirement: citation.requirement.id,
            kind: citation.kind,
            action: if draft.is_some() {
                CitationAction::Amend
            } else {
                CitationAction::Reconfirm
            },
            draft: draft.map(|number| DraftRef {
                number,
                id: DraftId::new(),
            }),
            rationale: rationale.to_owned(),
        }
    }

    /// A finished `open` item's checklist with `suspect` citations and a coordinator's
    /// `proposals` for them.
    fn with_proposals(suspect: Vec<ItemCitation>, proposals: Vec<ProposedCitation>) -> Checklist {
        let preview = preview_of(checklist_of(
            Status::Open,
            true,
            suspect,
            Vec::new(),
            Vec::new(),
        ));
        Checklist::new(Preview {
            citation_proposals: proposals,
            ..preview
        })
    }

    /// The lines after the suspect-citations heading, each with its row.
    fn suspect_lines(checklist: &Checklist) -> Vec<(String, Option<usize>)> {
        let lines = texts(checklist);
        let head = lines
            .iter()
            .position(|(text, _)| text == SUSPECT_HEAD)
            .expect("the suspect-citations heading");
        lines[head + 1..].to_vec()
    }

    /// MOD-136 M2 S5, D6: a coordinator's re-confirm proposal is named after the citation's choice
    /// and its rationale is one dim line under it; the choice still starts on `leave`, and no
    /// follow-up or open-children line is added.
    #[test]
    fn a_reconfirm_proposal_shows_its_line_and_rationale_and_starts_on_leave() {
        let citation = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let checklist = with_proposals(
            vec![citation.clone()],
            vec![proposal(
                &citation,
                None,
                "The change keeps\n the  requirement true.",
            )],
        );
        assert_eq!(checklist.accepted(), 0, "the proposal pre-selects nothing");
        assert_eq!(checklist.reconfirm(), [], "and re-confirms nothing");
        assert_eq!(
            suspect_lines(&checklist),
            [
                (
                    "R-ENT-1 addresses v1\u{2192}v2: leave \u{b7} proposed: re-confirm".to_owned(),
                    Some(1)
                ),
                (
                    "    The change keeps the requirement true.".to_owned(),
                    None
                ),
            ]
        );
        let theme = Theme::default();
        let lines = checklist.lines(&theme);
        let rationale = &lines[lines.len() - 1].0;
        assert_eq!(rationale.spans[0].style, theme.dim, "the rationale is dim");
        assert_eq!(lines.len(), texts(&checklist).len());
    }

    /// MOD-136 M2 D6: flipping a proposed citation to `re-confirm` sends what it sends with no
    /// proposal; the proposal only annotates the line, and an amend proposal sends nothing.
    #[test]
    fn toggling_a_proposed_citation_sends_the_same_reconfirm_as_without_a_proposal() {
        let citation = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let mut plain = with_citations(vec![citation.clone()]);
        let mut proposed = with_proposals(
            vec![citation.clone()],
            vec![proposal(&citation, None, "Still true.")],
        );
        let mut amended = with_proposals(
            vec![citation.clone()],
            vec![proposal(&citation, Some(9), "The body is wrong.")],
        );
        for checklist in [&mut plain, &mut proposed, &mut amended] {
            for act in [Act::ListDown, Act::ChoiceToggle] {
                assert!(checklist.on_act(act));
            }
        }
        let expected = [AcceptedReconfirm {
            requirement: citation.requirement.id,
            kind: CitationKind::Addresses,
            version: 2,
        }];
        assert_eq!(plain.reconfirm(), expected);
        assert_eq!(proposed.reconfirm(), expected);
        assert_eq!(amended.reconfirm(), expected);
        assert_eq!(
            suspect_lines(&proposed)[0],
            (
                "R-ENT-1 addresses v1\u{2192}v2: re-confirm \u{b7} proposed: re-confirm".to_owned(),
                Some(1)
            )
        );
        assert_eq!(
            suspect_lines(&amended)[0],
            (
                "R-ENT-1 addresses v1\u{2192}v2: re-confirm \u{b7} proposed: amend draft:9"
                    .to_owned(),
                Some(1)
            )
        );
        proposed.on_act(Act::ChoiceToggle);
        assert_eq!(proposed.reconfirm(), [], "toggling back leaves it");
    }

    /// MOD-136 M2 S5: an amend proposal names its requirement draft by reference.
    #[test]
    fn an_amend_proposal_shows_its_draft_reference() {
        let citation = suspect("R-ENT-1", CitationKind::Amends, 3, 4);
        let checklist = with_proposals(
            vec![citation.clone()],
            vec![proposal(
                &citation,
                Some(9),
                "The body names the old field.",
            )],
        );
        assert_eq!(
            suspect_lines(&checklist),
            [
                (
                    "R-ENT-1 amends v3\u{2192}v4: leave \u{b7} proposed: amend draft:9".to_owned(),
                    Some(1)
                ),
                ("    The body names the old field.".to_owned(), None),
            ]
        );
        assert_eq!(checklist.reconfirm(), []);
    }

    /// MOD-136 M2 S5: a proposal is matched to its `(requirement, kind)`: a citation of the
    /// same requirement under another kind, and one of another requirement, draw as before, and
    /// the cursor still walks the citations only.
    #[test]
    fn a_proposal_marks_only_its_own_citation() {
        let first = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let mut other_kind = first.clone();
        other_kind.kind = CitationKind::Reserves;
        let second = suspect("R-ENT-2", CitationKind::Addresses, 1, 2);
        let checklist = with_proposals(
            vec![first, other_kind.clone(), second.clone()],
            vec![proposal(&second, None, "Holds.")],
        );
        assert_eq!(
            suspect_lines(&checklist),
            [
                ("R-ENT-1 addresses v1\u{2192}v2: leave".to_owned(), Some(1)),
                ("R-ENT-1 reserves v1\u{2192}v2: leave".to_owned(), Some(2)),
                (
                    "R-ENT-2 addresses v1\u{2192}v2: leave \u{b7} proposed: re-confirm".to_owned(),
                    Some(3)
                ),
                ("    Holds.".to_owned(), None),
            ]
        );
    }

    /// MOD-136 M2 S5: a rationale of several lines or a great length is one line cut to the
    /// width the modal draws its content at, whitespace collapsed, ending in an ellipsis.
    #[test]
    fn a_long_rationale_is_one_line_cut_to_the_modal_width() {
        let citation = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let long = "the same words \n again ".repeat(40);
        let checklist = with_proposals(
            vec![citation.clone()],
            vec![proposal(&citation, None, &long)],
        );
        let lines = suspect_lines(&checklist);
        assert_eq!(lines.len(), 2, "one citation row and one rationale line");
        let (text, row) = &lines[1];
        assert_eq!(*row, None);
        assert!(
            text.starts_with("    the same words again the same"),
            "{text}"
        );
        assert!(text.ends_with('\u{2026}'), "cut with an ellipsis: {text}");
        assert!(
            cells::cell_width(text) < usize::from(MAX_WIDTH),
            "{} cells: {text}",
            cells::cell_width(text)
        );
    }

    /// The checklist drawn into a `width` x `height` terminal, one `String` per row, trailing blanks
    /// trimmed.
    fn drawn(checklist: &Checklist, width: u16, height: u16) -> Vec<String> {
        use crate::app::{Emit, TopBarState};
        use crate::keys::Keys;
        use crate::store_worker::Origin;
        use htui_core::model::Scope;

        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: Vec::new(),
        };
        let (projects, top_bar, keys, theme, emit) = (
            Vec::new(),
            TopBarState::default(),
            Keys::compiled().clone(),
            Theme::default(),
            Emit::default(),
        );
        let ctx = Ctx::new(
            &scope,
            &projects,
            &top_bar,
            &keys,
            &theme,
            Origin::Tab(crate::ui::tabs::BacklogTab::ID),
            &emit,
        );
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
            .expect("the test backend is constructible");
        term.draw(|frame| {
            checklist.render(frame, frame.area(), "j/k row", &ctx);
        })
        .expect("the checklist draws");
        let buffer = term.backend().buffer();
        (buffer.area.top()..buffer.area.bottom())
            .map(|y| {
                let row: String = (buffer.area.left()..buffer.area.right())
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect();
                row.trim_end().to_owned()
            })
            .collect()
    }

    /// MOD-136 M2 F2: a long rationale is one line cut at the width the modal is drawn at, on a
    /// narrow terminal as on a wide one: it ends in an ellipsis inside the border and does not
    /// wrap into a second line.
    #[test]
    fn a_long_rationale_is_cut_at_the_width_drawn_on_a_narrow_terminal() {
        let citation = suspect("R-ENT-1", CitationKind::Addresses, 1, 2);
        let long = (1..=30)
            .map(|n| format!("word{n:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        let checklist = with_proposals(
            vec![citation.clone()],
            vec![proposal(&citation, None, &long)],
        );
        for width in [100_u16, 40, 34] {
            let rows = drawn(&checklist, width, 30);
            let said: Vec<&String> = rows.iter().filter(|row| row.contains("word")).collect();
            assert_eq!(
                said.len(),
                1,
                "one rationale line at {width} columns: {rows:#?}"
            );
            let row = said[0];
            assert!(
                row.trim_end_matches([' ', '\u{2502}'])
                    .ends_with('\u{2026}'),
                "cut with an ellipsis inside the border at {width} columns: {row}"
            );
            assert!(
                cells::cell_width(row) <= usize::from(width),
                "{} cells at {width} columns: {row}",
                cells::cell_width(row)
            );
        }
    }

    /// MOD-154 D6: a pending `closed` status request with a closable resolution keeps `(proposed)`
    /// on that resolution (even when `checklist.proposed` differs) and displays a dim single-line
    /// reason right under row 0 with `None` row index.
    #[test]
    fn status_request_with_closable_resolution_keeps_proposed_and_shows_dim_reason() {
        let checklist = checklist_of(
            Status::Open,
            true,
            vec![suspect("R-ENT-1", CitationKind::Addresses, 1, 2)],
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(checklist.proposed, Resolution::Done);
        let mut preview = preview_of(checklist);
        preview.resolution = Resolution::Withdrawn;
        preview.status_request = Some(ProposedStatus {
            id: StatusRequestId::new(),
            resolution: Some(Resolution::Withdrawn),
            reason: "superseded  by\n  newer work".to_owned(),
            step_label: Some("research 0.1/0".to_owned()),
        });
        let mut checklist = Checklist::new(preview);
        let theme = Theme::default();
        let got_texts = texts(&checklist);
        assert_eq!(
            got_texts[1..3],
            [
                ("resolution: withdrawn (proposed)".to_owned(), Some(0)),
                (
                    "  requested withdrawn (research 0.1/0): superseded by newer work".to_owned(),
                    None
                ),
            ]
        );
        assert_eq!(
            checklist.lines(&theme)[2].0.spans[0].style,
            theme.dim,
            "closable status request reason renders dim"
        );

        // Cursor skips the `None` line and lands on the first suspect citation (`Some(1)`).
        checklist.on_act(Act::ListDown);
        assert_eq!(checklist.cursor, 1);

        // Cycling onto `checklist.proposed` (`Done`) does not regain `(proposed)`.
        checklist.on_act(Act::ListUp);
        assert_eq!(checklist.cursor, 0);
        while checklist.preview.resolution != Resolution::Done {
            checklist.on_act(Act::ChoiceNext);
        }
        assert_eq!(
            texts_of_row0(&checklist),
            "resolution: done",
            "(proposed) follows the effective status-request proposal, not checklist.proposed"
        );
    }

    /// MOD-154 D6: a pending `closed` status request whose resolution is not closable now renders
    /// a warning `(not closable now)` line under row 0, and `(proposed)` stays on `checklist.proposed`.
    #[test]
    fn status_request_with_non_closable_resolution_warns_and_keeps_checklist_proposal() {
        let latest = RunId::new();
        let checklist = checklist_of(
            Status::Open,
            true,
            Vec::new(),
            vec![record(latest, "api", IntegrationState::Pending, at())],
            Vec::new(),
        );
        assert_eq!(checklist.proposed, Resolution::Withdrawn);
        assert!(!checklist.closable.contains(&Resolution::Done));
        let mut preview = preview_of(checklist);
        preview.status_request = Some(ProposedStatus {
            id: StatusRequestId::new(),
            resolution: Some(Resolution::Done),
            reason: "agent says\tdone".to_owned(),
            step_label: None,
        });
        let checklist = Checklist::new(preview);
        let theme = Theme::default();
        let got_texts = texts(&checklist);
        assert_eq!(
            got_texts[1..3],
            [
                ("resolution: withdrawn (proposed)".to_owned(), Some(0)),
                (
                    "  requested done: agent says done (not closable now)".to_owned(),
                    None
                ),
            ]
        );
        assert_eq!(
            checklist.lines(&theme)[2].0.spans[0].style,
            theme.warning,
            "non-closable status request reason warns"
        );
    }

    /// MOD-154 D6: a pending `closed` status request with `resolution: None` renders a dim
    /// `requested close` line under row 0 and leaves `(proposed)` on `checklist.proposed`.
    #[test]
    fn status_request_without_resolution_shows_dim_close_reason() {
        let mut preview = preview_of(checklist_of(
            Status::Open,
            true,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
        preview.status_request = Some(ProposedStatus {
            id: StatusRequestId::new(),
            resolution: None,
            reason: "ready to close".to_owned(),
            step_label: Some("implement 1.0/0".to_owned()),
        });
        let checklist = Checklist::new(preview);
        let theme = Theme::default();
        let got_texts = texts(&checklist);
        assert_eq!(
            got_texts[1..3],
            [
                ("resolution: done (proposed)".to_owned(), Some(0)),
                (
                    "  requested close (implement 1.0/0): ready to close".to_owned(),
                    None
                ),
            ]
        );
        assert_eq!(
            checklist.lines(&theme)[2].0.spans[0].style,
            theme.dim,
            "resolution-less status request reason renders dim"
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
