//! The requirements sub-tab's detail under its tree (MOD-39 plan P7, P10; MOD-118 M1 D7): one
//! requirement's body, rationale, `priority · state · version` and its revision trail; or what an
//! area header says. Its coverage is not here: the tree's `↳` rows say it (the removed
//! Requirements tab's coverage section and project header pane went with it, MOD-118 M1 T5).
//!
//! Lines are built here and drawn by the tab, which scrolls them (`J`/`K`, `PgUp`/`PgDn`). Offline
//! the mirror holds no revisions, and the pane says so in one line rather than showing an empty
//! trail (PRD "Offline", blueprint F-14).
//!
//! MOD-115 M3 (MOD-83): every value is shown by its label, never its internal name: the state as a
//! `kit::label` mark and the counts through `kit::label::plural`.

use htui_core::model::{RequirementArea, RequirementState};
use ratatui::text::{Line, Span};

use crate::requirements::{ProjectRequirements, RequirementDetail, RevisionRow};
use crate::ui::Theme;
use crate::ui::cells;
use crate::ui::kit::label;
use crate::ui::kit::text::{STAMP, wrapped};

/// What the Revisions heading says over a detail read from the mirror, and where to fix it.
pub(crate) const REVISIONS_NEED_THE_DATABASE: &str =
    "revisions need the database \u{b7} Settings \u{203a} Connection";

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
/// `must · ● active · v2`; the revisions, each with the key of the item that decided it, or
/// [`REVISIONS_NEED_THE_DATABASE`]. No coverage section: the tree's `↳` rows say it (MOD-118 M1
/// D7).
pub(crate) fn lines(detail: &RequirementDetail, width: u16, theme: &Theme) -> Vec<Line<'static>> {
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
    out.push(Line::styled("Revisions", theme.title));
    match &detail.revisions {
        Some(rows) => out.extend(rows.iter().map(|row| revision(row, theme))),
        // L-req repair 2: wrapped, as the rationale is; the pane does not wrap, and at 80 columns
        // the next step would be cut past its 42nd cell.
        None => out.extend(paragraph(REVISIONS_NEED_THE_DATABASE, width, theme.dim)),
    }
    out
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

    /// MOD-118 M1 D7: the detail leaves the coverage to the tree's `↳` rows.
    #[tokio::test]
    async fn the_detail_lists_the_facts_and_revisions_and_no_coverage() {
        let theme = Theme::default();
        let drawn = text(&lines(&r_ent_1().await, 53, &theme));
        assert!(
            drawn.contains("must \u{b7} \u{25cf} active \u{b7} v2"),
            "{drawn}"
        );
        assert!(
            drawn.contains("rationale: Keys are what people type."),
            "{drawn}"
        );
        assert!(drawn.contains("Revisions"), "{drawn}");
        assert!(drawn.contains("by ANA-2"), "{drawn}");
        assert!(!drawn.contains(REVISIONS_NEED_THE_DATABASE), "{drawn}");
        assert!(!drawn.contains("Coverage"), "{drawn}");
        assert!(!drawn.contains("ANA-1"), "no citing item: {drawn}");
        assert!(!drawn.contains("suspect"), "{drawn}");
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
    /// and the counts pluralised.
    #[tokio::test]
    async fn the_detail_shows_labels_not_internal_values() {
        let theme = Theme::default();
        let mut detail = r_ent_1().await;
        detail.requirement.state = htui_core::model::RequirementState::Withdrawn;
        let drawn = text(&lines(&detail, 53, &theme));
        assert!(
            drawn.contains("must \u{b7} \u{2715} withdrawn \u{b7} v2"),
            "{drawn}"
        );
        let state = lines(&detail, 53, &theme)
            .into_iter()
            .flat_map(|line| line.spans)
            .find(|span| span.content == "withdrawn")
            .map(|span| span.style)
            .expect("the state's word is drawn");
        assert_eq!(state, theme.dim, "a withdrawn mark reads dim");
    }

    /// MOD-115 M3, MOD-83: an area's count says `1 requirement`, never `1 requirements`. (The
    /// project header's pane went with the Requirements tab, MOD-118 M1 T5.)
    #[tokio::test]
    async fn the_header_counts_are_pluralised() {
        use super::super::tests::platform;
        let theme = Theme::default();
        let (snapshot, _, _) = platform().await;
        let entry = snapshot
            .project(ids::PROJECT_HTUI)
            .expect("htui's requirements");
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
        let drawn = lines(&detail, 53, &theme);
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
        let drawn = lines(&detail, area.width, &theme);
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
