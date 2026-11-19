//! The Requirements tab's right pane in Browse (MOD-39 plan P7, P10): one requirement's body,
//! rationale, `priority · state · version`, its coverage and its revision trail; or what a project
//! or an area header says.
//!
//! MOD-118 M1 D7: moved here for the Workspaces tab's requirements sub-tab, which draws the
//! detail under its tree without the coverage section (the tree's `↳` rows say it); the old tab
//! still asks for it until T5 removes the tab and the argument.
//!
//! Lines are built here and drawn by the tab, which scrolls them (`J`/`K`, `PgUp`/`PgDn`). Offline
//! the mirror holds no revisions, and the pane says so in one line rather than showing an empty
//! trail (PRD "Offline", blueprint F-14).
//!
//! MOD-115 M3 (MOD-83): every value is shown by its label, never its internal name: the state as a
//! `kit::label` mark, a citing item's state (MOD-144: derived) as `kit::status`'s, the citation
//! kind and the resolution as `kit::label`'s words, the counts through `kit::label::plural`.

use htui_core::model::{CoverageRow, ProjectRef, RequirementArea, RequirementState};
use ratatui::text::{Line, Span};

use crate::requirements::{ProjectRequirements, RequirementDetail, RevisionRow};
use crate::ui::Theme;
use crate::ui::cells::{self, cell_width};
use crate::ui::kit::text::{STAMP, wrapped};
use crate::ui::kit::{label, status};

/// What the Revisions heading says over a detail read from the mirror, and where to fix it.
pub(crate) const REVISIONS_NEED_THE_DATABASE: &str =
    "revisions need the database \u{b7} Settings \u{203a} Connection";

/// A requirement no item cites.
const NO_COVERAGE: &str = "no item cites it";

/// A project row, this user owning its spec.
const OWNED: &str = "you own these requirements";

/// A project row, another user owning its spec (PRD D1).
const READ_ONLY: &str = "read-only: another user owns these requirements";

/// A project row with no spec yet.
const UNCLAIMED: &str = "no spec yet: the first write claims it";

/// The widest citation kind (`addresses`, `withdraws`).
const KIND_WIDTH: usize = 9;

/// A citation stamped at a version the requirement has since moved past.
const SUSPECT: &str = "! suspect";

/// The widest revision reason the store writes (`withdrawn`).
const REASON_WIDTH: usize = 9;

/// `text` wrapped to `width`, one hard line at a time: a blank line of the body stays blank.
fn paragraph(text: &str, width: usize, style: ratatui::style::Style) -> Vec<Line<'static>> {
    text.lines()
        .flat_map(|line| {
            let rows = wrapped(line, width);
            if rows.is_empty() {
                vec![String::new()]
            } else {
                rows
            }
        })
        .map(|row| Line::styled(row, style))
        .collect()
}

/// One requirement, `width` columns wide (plan P7): the body; its rationale, when it has one;
/// `must · ● active · v2`; the coverage rows, a suspect one marked in `theme.error`; the
/// revisions, each with the key of the item that decided it, or [`REVISIONS_NEED_THE_DATABASE`].
/// Without `coverage` (MOD-118 M1 D7) the coverage section is left out.
pub(crate) fn lines(
    detail: &RequirementDetail,
    width: u16,
    coverage: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = usize::from(width).max(1);
    let requirement = &detail.requirement;
    let body_style = match requirement.state {
        RequirementState::Withdrawn => theme.dim,
        RequirementState::Active => theme.base,
    };
    let mut out = paragraph(&requirement.body, width, body_style);
    out.push(Line::default());
    if !requirement.rationale.trim().is_empty() {
        let text = format!("rationale: {}", requirement.rationale);
        out.extend(paragraph(&text, width, theme.dim));
    }
    let mut facts = vec![Span::styled(
        format!("{} \u{b7} ", label::priority(requirement.priority)),
        theme.base,
    )];
    facts.extend(label::spans(
        label::requirement_state(requirement.state),
        theme,
    ));
    facts.push(Span::styled(
        format!(" \u{b7} v{}", requirement.version),
        theme.base,
    ));
    out.push(Line::from(facts));
    out.push(Line::default());
    if coverage {
        out.push(Line::styled("Coverage", theme.title));
        if detail.coverage.is_empty() {
            out.push(Line::styled(NO_COVERAGE, theme.dim));
        } else {
            out.extend(self::coverage(&detail.coverage, theme));
        }
        out.push(Line::default());
    }
    out.push(Line::styled("Revisions", theme.title));
    match &detail.revisions {
        Some(rows) => out.extend(rows.iter().map(|row| revision(row, theme))),
        // L-req repair 2: wrapped, as the rationale is; the pane does not wrap, and at 80 columns
        // the next step would be cut past its 42nd cell.
        None => out.extend(paragraph(REVISIONS_NEED_THE_DATABASE, width, theme.dim)),
    }
    out
}

/// `ANA-1  addresses v1  ! suspect  ● done  —`, one line per citing item.
///
/// The suspect marker comes straight after the stamp it judges (as the item's Reqs sub-tab puts
/// it), not at the end of the row: the pane does not wrap, and at 80 columns it is 42 wide, so a
/// last column would be cut first. Its column is there only when some row is suspect, and the
/// resolution, last, is not padded.
fn coverage(rows: &[CoverageRow], theme: &Theme) -> Vec<Line<'static>> {
    let key_width = rows
        .iter()
        .map(|row| cell_width(&row.item.key))
        .max()
        .unwrap_or(0);
    let mark_width = |row: &CoverageRow| {
        let mark = status::mark(row.item.state());
        cell_width(mark.glyph) + 1 + cell_width(mark.word)
    };
    let status_width = rows.iter().map(mark_width).max().unwrap_or(0);
    let any_suspect = rows.iter().any(|row| row.suspect);
    rows.iter()
        .map(|row| {
            let resolution = row
                .resolution
                .map_or("\u{2014}", label::resolution)
                .to_owned();
            let mut spans = vec![
                Span::styled(cells::pad(&row.item.key, key_width), theme.key),
                Span::raw("  "),
                Span::styled(
                    cells::pad(label::citation(row.kind), KIND_WIDTH),
                    theme.base,
                ),
                Span::raw(" "),
                Span::styled(
                    cells::pad(&format!("v{}", row.requirement_version), 3),
                    theme.base,
                ),
                Span::raw(" "),
            ];
            if row.suspect {
                spans.push(Span::styled(SUSPECT, theme.error));
                spans.push(Span::raw("  "));
            } else if any_suspect {
                spans.push(Span::raw(cells::pad("", cell_width(SUSPECT) + 2)));
            }
            spans.extend(status::spans(row.item.state(), theme));
            spans.push(Span::raw(" ".repeat(status_width - mark_width(row))));
            spans.push(Span::raw("  "));
            spans.push(Span::styled(resolution, theme.dim));
            Line::from(spans)
        })
        .collect()
}

/// `v2   amended   by ANA-2  09-05 10:00`.
fn revision(row: &RevisionRow, theme: &Theme) -> Line<'static> {
    let by = row
        .deciding_key
        .as_ref()
        .map_or_else(String::new, |key| format!("by {key}"));
    Line::from(vec![
        Span::styled(
            cells::pad(&format!("v{}", row.revision.version), 4),
            theme.base,
        ),
        Span::raw(" "),
        Span::styled(cells::pad(&row.revision.reason, REASON_WIDTH), theme.base),
        Span::raw(" "),
        Span::styled(cells::pad(&by, 12), theme.key),
        Span::raw(" "),
        Span::styled(row.revision.created_at.format(STAMP).to_string(), theme.dim),
    ])
}

/// A project header's pane: who owns its requirements, and how many there are.
pub(crate) fn project_lines(
    project: &ProjectRef,
    entry: &ProjectRequirements,
    width: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let owner = match (&entry.spec, entry.maintainer) {
        (None, _) => UNCLAIMED,
        (Some(_), true) => OWNED,
        (Some(_), false) => READ_ONLY,
    };
    let mut out = vec![Line::styled(project.name.clone(), theme.title)];
    out.extend(paragraph(owner, usize::from(width).max(1), theme.dim));
    out.push(Line::default());
    out.push(Line::styled(
        format!(
            "{} \u{b7} {}",
            label::plural(entry.areas.len(), "area", "areas"),
            label::plural(entry.requirements.len(), "requirement", "requirements")
        ),
        theme.base,
    ));
    out
}

/// An area header's pane: its code, title and how many requirements it holds.
pub(crate) fn area_lines(
    area: &RequirementArea,
    entry: &ProjectRequirements,
    width: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let count = entry.in_area(area.id).count();
    let mut out = vec![Line::styled(
        format!("{} {}", area.code, area.title),
        theme.title,
    )];
    if !area.description.trim().is_empty() {
        out.extend(paragraph(
            &area.description,
            usize::from(width).max(1),
            theme.dim,
        ));
    }
    out.push(Line::default());
    out.push(Line::styled(
        label::plural(count, "requirement", "requirements"),
        theme.base,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::{REVISIONS_NEED_THE_DATABASE, lines};
    use crate::requirements::{self, RequirementDetail};
    use crate::ui::Theme;
    use crate::ui::cells::cell_width;
    use htui_core::fixtures::ids;
    use htui_core::store::MemStore;
    use htui_store::Backend;

    fn text(lines: &[ratatui::text::Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn r_ent_1() -> RequirementDetail {
        requirements::detail(&Backend::memory(MemStore::demo()), ids::REQ_ENT_1)
            .await
            .expect("the demo's R-ENT-1")
    }

    #[tokio::test]
    async fn the_detail_lists_coverage_and_revisions() {
        let theme = Theme::default();
        let drawn = text(&lines(&r_ent_1().await, 53, true, &theme));
        assert!(
            drawn.contains("must \u{b7} \u{25cf} active \u{b7} v2"),
            "{drawn}"
        );
        assert!(
            drawn.contains("rationale: Keys are what people type."),
            "{drawn}"
        );
        let suspect = drawn
            .lines()
            .find(|line| line.starts_with("ANA-1"))
            .expect("ANA-1 cites R-ENT-1");
        assert!(suspect.contains("addresses v1  ! suspect"), "{suspect}");
        let amends = drawn
            .lines()
            .find(|line| line.starts_with("ANA-2"))
            .expect("ANA-2 amended R-ENT-1");
        assert!(!amends.contains("suspect"), "{amends}");
        assert!(drawn.contains("by ANA-2"), "{drawn}");
        assert!(!drawn.contains(REVISIONS_NEED_THE_DATABASE), "{drawn}");
        assert!(drawn.contains("Coverage"), "{drawn}");
    }

    /// MOD-118 M1 D7: the sub-tab's detail leaves the coverage section to the tree's `↳` rows.
    #[tokio::test]
    async fn without_coverage_the_section_goes() {
        let theme = Theme::default();
        let drawn = text(&lines(&r_ent_1().await, 53, false, &theme));
        assert!(!drawn.contains("Coverage"), "{drawn}");
        assert!(!drawn.contains("ANA-1"), "{drawn}");
        assert!(drawn.contains("Revisions"), "{drawn}");
        assert!(drawn.contains("by ANA-2"), "{drawn}");
    }

    /// The pane draws without wrapping, so a row is cut at its right edge. At 80x24 the detail
    /// pane is 42 columns inside its border: the suspect marker must fit in them, whatever the
    /// citing item's state (`needs you` is the widest).
    #[tokio::test]
    async fn the_suspect_marker_survives_an_80_column_terminal() {
        use htui_core::model::{RunStatus, Status};
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::{Paragraph, Widget as _};

        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        for row in &mut detail.coverage {
            row.item.status = Status::Open;
            row.item.latest_run_status = Some(RunStatus::AwaitingApproval);
        }
        let area = Rect::new(0, 0, 42, 40);
        let mut buffer = Buffer::empty(area);
        Paragraph::new(lines(&detail, area.width, true, &theme)).render(area, &mut buffer);
        let drawn: Vec<String> = (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect();
        let suspect = drawn
            .iter()
            .find(|line| line.starts_with("ANA-1"))
            .unwrap_or_else(|| panic!("ANA-1 is drawn: {drawn:#?}"));
        assert!(suspect.contains("! suspect"), "{suspect}");
    }

    /// MOD-60: the key column is measured in cells, so a wide key does not push its row's kind
    /// a cell right of the others'.
    #[tokio::test]
    async fn a_wide_key_keeps_the_kind_column() {
        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        assert!(detail.coverage.len() >= 2, "R-ENT-1 has two citing items");
        detail.coverage[0].item.key = "\u{6f22}\u{5b57}-1".to_owned();
        let rows = super::coverage(&detail.coverage, &theme);
        let offsets: Vec<usize> = rows
            .iter()
            .zip(&detail.coverage)
            .map(|(line, row)| {
                let drawn: String = line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                let at = drawn
                    .find(crate::ui::kit::label::citation(row.kind))
                    .unwrap_or_else(|| panic!("{drawn:?} shows its kind"));
                cell_width(&drawn[..at])
            })
            .collect();
        assert!(
            offsets.windows(2).all(|pair| pair[0] == pair[1]),
            "the kind starts at one cell offset on every row: {offsets:?}"
        );
    }

    /// MOD-60 D12: the `by` column is padded by cells, so a wide deciding key does not push its
    /// row's stamp right of the others'.
    #[tokio::test]
    async fn a_wide_deciding_key_keeps_the_stamp_column() {
        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        let revisions = detail.revisions.as_mut().expect("the demo has revisions");
        assert!(revisions.len() >= 2, "R-ENT-1 has two revisions");
        revisions[0].deciding_key = Some("\u{6f22}\u{5b57}-1".to_owned());
        revisions[1].deciding_key = Some("ANA-2".to_owned());
        let offsets: Vec<(String, usize)> = revisions
            .iter()
            .map(|row| {
                let line = super::revision(row, &theme);
                let drawn: String = line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                let stamp = line.spans.last().expect("the stamp is drawn");
                let before: usize = line.spans[..line.spans.len() - 1]
                    .iter()
                    .map(|span| cell_width(&span.content))
                    .sum();
                assert!(!stamp.content.is_empty(), "{drawn:?} shows its stamp");
                (drawn, before)
            })
            .collect();
        assert!(
            offsets.windows(2).all(|pair| pair[0].1 == pair[1].1),
            "the stamp starts at one cell offset on every row: {offsets:#?}"
        );
    }

    /// MOD-115 M3, MOD-83: no internal value reaches the pane. The state is a glyph and a word,
    /// a citing item's status the item's mark (`◐ running`, not `in_progress`), its kind and
    /// resolution `kit::label`'s words, and the counts pluralised.
    #[tokio::test]
    async fn the_detail_shows_labels_not_internal_values() {
        use htui_core::model::{CitationKind, Resolution, RunStatus, Status};
        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        detail.coverage[0].item.status = Status::Open;
        detail.coverage[0].item.latest_run_status = Some(RunStatus::Running);
        detail.coverage[0].kind = CitationKind::Amends;
        detail.coverage[1].item.status = Status::Open;
        detail.coverage[1].item.latest_run_status = Some(RunStatus::AwaitingApproval);
        detail.coverage[1].resolution = Some(Resolution::Superseded);
        detail.requirement.state = htui_core::model::RequirementState::Withdrawn;
        let drawn = text(&lines(&detail, 53, true, &theme));
        assert!(
            drawn.contains("must \u{b7} \u{2715} withdrawn \u{b7} v2"),
            "{drawn}"
        );
        assert!(drawn.contains("\u{25d0} running"), "{drawn}");
        assert!(drawn.contains("\u{26a0} needs you"), "{drawn}");
        assert!(drawn.contains("superseded"), "{drawn}");
        for raw in ["in_progress", "awaiting_approval", "needs_you"] {
            assert!(!drawn.contains(raw), "`{raw}`: {drawn}");
        }
        let state = lines(&detail, 53, true, &theme)
            .into_iter()
            .flat_map(|line| line.spans)
            .find(|span| span.content == "withdrawn")
            .map(|span| span.style)
            .expect("the state's word is drawn");
        assert_eq!(state, theme.dim, "a withdrawn mark reads dim");
    }

    /// MOD-115 M3, MOD-83: a project's and an area's counts say `1 area`, never `1 areas`.
    #[tokio::test]
    async fn the_header_counts_are_pluralised() {
        use super::super::tests::platform;
        let theme = Theme::default();
        let (snapshot, projects, _) = platform().await;
        let entry = snapshot
            .project(ids::PROJECT_HTUI)
            .expect("htui's requirements");
        let project = projects
            .iter()
            .find(|row| row.project_id == ids::PROJECT_HTUI)
            .expect("htui");
        let drawn = text(&super::project_lines(project, entry, 53, &theme));
        assert!(drawn.contains("2 areas \u{b7} 3 requirements"), "{drawn}");
        let mut one = entry.clone();
        one.areas.truncate(1);
        one.requirements.truncate(1);
        let drawn = text(&super::project_lines(project, &one, 53, &theme));
        assert!(drawn.contains("1 area \u{b7} 1 requirement"), "{drawn}");
        let sto = entry
            .areas
            .iter()
            .find(|area| area.id == ids::AREA_STO)
            .expect("STO");
        let drawn = text(&super::area_lines(sto, entry, 53, &theme));
        assert!(drawn.contains("1 requirement"), "{drawn}");
        assert!(!drawn.contains("1 requirements"), "{drawn}");
    }

    /// Blueprint F-14: the mirror holds no revisions, and the pane says so.
    #[tokio::test]
    async fn revisions_none_says_they_need_the_database() {
        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        detail.revisions = None;
        let drawn = lines(&detail, 53, true, &theme);
        let note = drawn
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content == REVISIONS_NEED_THE_DATABASE)
            })
            .expect("the note is drawn");
        assert_eq!(note.style, theme.dim);
        assert!(
            !text(&drawn).contains("by ANA-2"),
            "no revision row is drawn"
        );
    }

    /// L-req repair 2: the pane draws without wrapping, so the offline note wraps itself; at
    /// 80x24 the detail is 42 columns inside its border, and the next step is drawn whole.
    #[tokio::test]
    async fn the_offline_next_step_survives_an_80_column_terminal() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::{Paragraph, Widget as _};

        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        detail.revisions = None;
        let area = Rect::new(0, 0, 42, 40);
        let drawn = lines(&detail, area.width, true, &theme);
        let mut buffer = Buffer::empty(area);
        Paragraph::new(drawn.clone()).render(area, &mut buffer);
        let rows: Vec<String> = (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        let start = rows
            .iter()
            .position(|row| row.starts_with("revisions need"))
            .unwrap_or_else(|| panic!("the note is drawn: {rows:#?}"));
        let note = rows[start..]
            .iter()
            .take_while(|row| !row.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(note, REVISIONS_NEED_THE_DATABASE, "{rows:#?}");
        assert!(
            drawn[start..].iter().all(|line| line.style == theme.dim),
            "the note is dim"
        );
    }
}
