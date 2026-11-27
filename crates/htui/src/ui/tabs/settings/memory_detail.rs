//! One memory entry's detail (MOD-166 M3 D9): why it is in the project's prompts, the evidence it
//! rests on, what keeps it fresh, the nearest entries (MOD-167 M2), how its prompts went, the runs
//! that showed it and its history.
//!
//! Pure: [`detail_lines`] draws from the row the memory pane lists plus the store's
//! [`MemoryDetail`] answer, and the pane scrolls what it returns. The sections are a heading line
//! then indented lines; a fact with nothing to say reads `none`. The nearest entries are
//! candidates for a person to judge: the section is read-only and nothing acts on them.
//!
//! [`detail_lines`]: crate::ui::tabs::settings::memory_detail::detail_lines
//! [`MemoryDetail`]: crate::memory::MemoryDetail

use htui_core::model::{MemoryEntry, MemorySource};
use ratatui::style::Style;
use ratatui::text::Line;

use crate::memory::MemoryDetail;
use crate::ui::Theme;
use crate::ui::kit::text::wrapped;

/// A reply-fed section before the store answered.
pub const READING: &str = "reading...";

/// The opening of a reply-fed section whose read was refused: `read failed: <message>`.
pub const READ_FAILED: &str = "read failed";

/// What the `nearest entries` section says about its rows (MOD-167 M2 S10): the indexer's cosine
/// is a hint, not a verdict.
pub const NEAREST_LABEL: &str =
    "candidates for a person to judge, by raw cosine; nothing acts on them";

/// The `nearest entries` section of an entry no indexer pass has checked at its current version.
pub const NOT_CHECKED: &str = "not checked yet";

/// The separator of a line's segments.
const DOT: &str = " \u{b7} ";

/// The indent of a section's lines under its heading.
const INDENT: &str = "  ";

/// How many characters of an id a line names.
const ID_SHOWN: usize = 8;

/// How many characters of a commit a line names.
const COMMIT_SHOWN: usize = 12;

/// Where the store's answer stands.
#[derive(Debug, Clone, Copy)]
pub enum DetailRead<'a> {
    /// Asked, not answered yet: the reply-fed sections say [`READING`].
    Reading,
    /// Refused: the reply-fed sections say [`READ_FAILED`] and the message.
    Failed(&'a str),
    /// Answered.
    Read(&'a MemoryDetail),
}

impl<'a> DetailRead<'a> {
    /// The answer, once there is one.
    const fn detail(self) -> Option<&'a MemoryDetail> {
        match self {
            Self::Read(detail) => Some(detail),
            Self::Reading | Self::Failed(_) => None,
        }
    }

    /// What a reply-fed section says while there is no answer.
    fn pending(self) -> Option<String> {
        match self {
            Self::Reading => Some(READING.to_owned()),
            Self::Failed(message) => Some(format!("{READ_FAILED}: {message}")),
            Self::Read(_) => None,
        }
    }
}

/// The lines of `entry`'s detail at `width` cells: seven sections, in D9's order (MOD-167 M2
/// put the nearest entries after the freshness).
#[must_use]
pub fn detail_lines(
    entry: &MemoryEntry,
    read: DetailRead<'_>,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut out = Sheet {
        lines: Vec::new(),
        width: width.max(1),
        theme,
    };
    out.heading("why this is here");
    out.line(
        &format!(
            "{}{DOT}{}{DOT}{}{DOT}v{}",
            entry.kind.as_str(),
            entry.subject,
            entry.state.as_str(),
            entry.version
        ),
        theme.base,
    );
    out.line(&source_line(entry, read.detail()), theme.base);

    out.heading("evidence");
    let citations = entry
        .evidence
        .as_ref()
        .map(|evidence| evidence.citations.as_slice())
        .unwrap_or_default();
    if citations.is_empty() {
        out.none();
    }
    for citation in citations {
        out.line(
            &format!(
                "step {}: \"{}\"",
                short(&citation.step_id.to_string()),
                citation.quote
            ),
            theme.base,
        );
    }

    out.heading("freshness");
    let freshness = &entry.freshness;
    out.line(&format!("trusted: {}", yes(freshness.trusted)), theme.base);
    out.line(
        &format!("person-touched: {}", yes(freshness.person_touched)),
        theme.base,
    );
    out.line(&pin_line(entry, read.detail()), theme.base);
    let stamps = if freshness.stamps.is_empty() {
        "none".to_owned()
    } else {
        freshness
            .stamps
            .iter()
            .map(|stamp| format!("{} v{}", stamp.key, stamp.version))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.line(&format!("stamps: {stamps}"), theme.base);
    let suspect = freshness.suspect.as_ref().map_or_else(
        || "none".to_owned(),
        |suspicion| {
            format!(
                "{} since {}",
                suspicion.reason.as_str(),
                suspicion.since.format("%Y-%m-%d")
            )
        },
    );
    out.line(&format!("suspect: {suspect}"), theme.base);
    out.line(
        &format!(
            "note: {}",
            freshness.suspect_note.as_deref().unwrap_or("none")
        ),
        theme.base,
    );

    out.heading("nearest entries");
    out.line(NEAREST_LABEL, theme.dim);
    match read {
        DetailRead::Read(detail) => match &detail.neighbours {
            None => out.line(NOT_CHECKED, theme.dim),
            Some(rows) if rows.is_empty() => out.none(),
            Some(rows) => {
                for row in rows {
                    out.line(
                        &format!(
                            "{:.3}{DOT}{}{DOT}{}",
                            row.cosine,
                            row.subject,
                            row.state.as_str()
                        ),
                        theme.base,
                    );
                }
            }
        },
        _ => out.pending(read),
    }

    out.heading("usage");
    let usage = entry.usage;
    let baseline = freshness.baseline;
    out.line(
        &format!(
            "shown {}{DOT}done {}{DOT}failed {}; since the last confirm: shown {}{DOT}failed {}",
            usage.shown,
            usage.done,
            usage.failed,
            usage.shown.saturating_sub(baseline.shown).max(0),
            usage.failed.saturating_sub(baseline.failed).max(0)
        ),
        theme.base,
    );

    out.heading("shown in");
    match read {
        DetailRead::Read(detail) => {
            if detail.showings.is_empty() {
                out.none();
            }
            for showing in &detail.showings {
                out.line(
                    &format!(
                        "{} {} {} {}{DOT}{} steps, {} failed",
                        showing.queued_at.format("%Y-%m-%d"),
                        short(&showing.run_id.to_string()),
                        showing.item_key.as_deref().unwrap_or("-"),
                        showing.status.as_str(),
                        showing.steps,
                        showing.failed
                    ),
                    theme.base,
                );
            }
        }
        _ => out.pending(read),
    }

    out.heading("revisions");
    match read {
        DetailRead::Read(detail) => {
            if detail.revisions.is_empty() {
                out.none();
            }
            for revision in detail.revisions.iter().rev() {
                out.line(
                    &format!(
                        "v{} {} {} {} by {}",
                        revision.version,
                        revision.created_at.format("%Y-%m-%d"),
                        revision.reason,
                        revision.state.as_str(),
                        if revision.author_id.is_some() {
                            "person"
                        } else {
                            "htui"
                        }
                    ),
                    theme.base,
                );
            }
        }
        _ => out.pending(read),
    }
    out.lines
}

/// The lines being drawn, at one width.
struct Sheet<'t> {
    lines: Vec<Line<'static>>,
    width: usize,
    theme: &'t Theme,
}

impl Sheet<'_> {
    /// A section's heading, a blank line before every one but the first.
    fn heading(&mut self, text: &str) {
        if !self.lines.is_empty() {
            self.lines.push(Line::default());
        }
        self.lines
            .push(Line::styled(text.to_owned(), self.theme.title));
    }

    /// One indented line, wrapped under its indent.
    fn line(&mut self, text: &str, style: Style) {
        let room = self.width.saturating_sub(INDENT.len()).max(1);
        self.lines.extend(
            wrapped(text, room)
                .into_iter()
                .map(|line| Line::styled(format!("{INDENT}{line}"), style)),
        );
    }

    /// A section with nothing in it.
    fn none(&mut self) {
        self.line("none", self.theme.dim);
    }

    /// A reply-fed section with no answer yet, or a refused one.
    fn pending(&mut self, read: DetailRead<'_>) {
        if let Some(said) = read.pending() {
            let style = match read {
                DetailRead::Failed(_) => self.theme.error,
                _ => self.theme.dim,
            };
            self.line(&said, style);
        }
    }
}

/// Who wrote the entry and when: a person, or the run (its item, model and commit).
fn source_line(entry: &MemoryEntry, detail: Option<&MemoryDetail>) -> String {
    let on = entry.created_at.format("%Y-%m-%d");
    let provenance = entry.provenance.as_ref();
    if entry.source == MemorySource::Person || provenance.is_none() {
        return format!("written by a person on {on}");
    }
    let provenance = provenance.cloned().unwrap_or_default();
    let run = provenance
        .run_id
        .map_or_else(|| "-".to_owned(), |run| short(&run.to_string()));
    let item = detail
        .and_then(|detail| detail.item_key.clone())
        .or_else(|| provenance.item_id.map(|item| short(&item.to_string())))
        .unwrap_or_else(|| "-".to_owned());
    let model = provenance.model.unwrap_or_else(|| "-".to_owned());
    let commit = provenance
        .commit
        .map_or_else(|| "-".to_owned(), |commit| commit_shown(&commit));
    format!("written by run {run} (item {item}, {model}, commit {commit}) on {on}")
}

/// The pin: its repo (by name once the detail names it; `repo gone` when deleted), its commit,
/// its paths and the box it was read on.
fn pin_line(entry: &MemoryEntry, detail: Option<&MemoryDetail>) -> String {
    let Some(pin) = &entry.freshness.pin else {
        return "pin: none".to_owned();
    };
    let repo = match pin.repo_id {
        None => "repo gone".to_owned(),
        Some(id) => detail
            .and_then(|detail| detail.repos.iter().find(|(repo, _)| *repo == id))
            .map_or_else(
                || format!("repo {}", short(&id.to_string())),
                |(_, name)| name.clone(),
            ),
    };
    let mut line = format!(
        "pin: {repo} @ {}: {}",
        commit_shown(&pin.commit),
        pin.paths.join(", ")
    );
    if let Some(at) = pin.box_id {
        line.push_str(&format!(" (box {})", short(&at.to_string())));
    }
    line
}

/// `yes` or `no`.
const fn yes(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

/// An id's first [`ID_SHOWN`] characters.
fn short(id: &str) -> String {
    id.chars().take(ID_SHOWN).collect()
}

/// A commit's first [`COMMIT_SHOWN`] characters.
fn commit_shown(commit: &str) -> String {
    commit.chars().take(COMMIT_SHOWN).collect()
}

#[cfg(test)]
mod tests {
    use super::{DetailRead, NEAREST_LABEL, NOT_CHECKED, READ_FAILED, READING, detail_lines};
    use crate::memory::MemoryDetail;
    use crate::ui::Theme;
    use chrono::{TimeZone as _, Utc};
    use htui_core::fixtures::ids;
    use htui_core::model::{
        MemoryEntry, MemoryEntryId, MemoryFreshness, MemoryKind, MemoryNeighbour, MemorySource,
        MemoryState, MemoryUsage,
    };

    fn entry() -> MemoryEntry {
        let at = Utc
            .with_ymd_and_hms(2026, 11, 1, 9, 30, 0)
            .single()
            .expect("a valid instant");
        MemoryEntry {
            id: MemoryEntryId::new(),
            project_id: ids::PROJECT_VULKAN,
            kind: MemoryKind::Fact,
            subject: "Shader dir".to_owned(),
            body: "Shaders live under assets/shaders.".to_owned(),
            state: MemoryState::Active,
            version: 1,
            confirmed_at: at,
            superseded_by: None,
            created_by: ids::USER,
            created_at: at,
            updated_at: at,
            source: MemorySource::Person,
            provenance: None,
            evidence: None,
            usage: MemoryUsage::default(),
            freshness: MemoryFreshness::default(),
        }
    }

    fn neighbour(subject: &str, state: MemoryState, cosine: f32) -> MemoryNeighbour {
        MemoryNeighbour {
            entry: MemoryEntryId::new(),
            subject: subject.to_owned(),
            state,
            cosine,
        }
    }

    fn detail(neighbours: Option<Vec<MemoryNeighbour>>) -> MemoryDetail {
        MemoryDetail {
            neighbours,
            ..MemoryDetail::default()
        }
    }

    /// Every drawn line as text, at 100 cells.
    fn drawn(read: DetailRead<'_>) -> Vec<String> {
        detail_lines(&entry(), read, 100, &Theme::default())
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    /// The `nearest entries` section, without its heading: up to the next blank line.
    fn nearest(read: DetailRead<'_>) -> Vec<String> {
        let lines = drawn(read);
        let start = lines
            .iter()
            .position(|line| line == "nearest entries")
            .expect("the section is drawn");
        lines[start + 1..]
            .iter()
            .take_while(|line| !line.is_empty())
            .cloned()
            .collect()
    }

    fn label() -> String {
        format!("  {NEAREST_LABEL}")
    }

    /// S10: the section sits after `freshness` and before `usage`, and says what its rows are.
    #[test]
    fn the_nearest_section_follows_freshness_and_opens_with_its_label() {
        let read = detail(None);
        let lines = drawn(DetailRead::Read(&read));
        let position = |heading: &str| {
            lines
                .iter()
                .position(|line| line == heading)
                .unwrap_or_else(|| panic!("{heading} is drawn"))
        };

        assert!(position("freshness") < position("nearest entries"));
        assert!(position("nearest entries") < position("usage"));
        assert_eq!(
            NEAREST_LABEL,
            "candidates for a person to judge, by raw cosine; nothing acts on them"
        );
        assert_eq!(nearest(DetailRead::Read(&read))[0], label());
    }

    /// S10: no check of the entry's version reads `not checked yet`, dim.
    #[test]
    fn no_check_reads_not_checked_yet() {
        let read = detail(None);

        assert_eq!(
            nearest(DetailRead::Read(&read)),
            [label(), format!("  {NOT_CHECKED}")]
        );
        assert_eq!(NOT_CHECKED, "not checked yet");

        let theme = Theme::default();
        let lines = detail_lines(&entry(), DetailRead::Read(&read), 100, &theme);
        let styled = |text: &str| {
            lines
                .iter()
                .find(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                        == text
                })
                .unwrap_or_else(|| panic!("{text} is drawn"))
                .style
        };
        assert_eq!(styled(&label()), theme.dim);
        assert_eq!(styled(&format!("  {NOT_CHECKED}")), theme.dim);
    }

    /// S10: a check that found nothing reads `none`.
    #[test]
    fn a_check_that_found_nothing_reads_none() {
        let read = detail(Some(Vec::new()));

        assert_eq!(
            nearest(DetailRead::Read(&read)),
            [label(), "  none".to_owned()]
        );
    }

    /// S10: a row reads cosine to three decimals, the neighbour's subject and its state, in the
    /// order the store answered (cosine descending); a retired neighbour is listed too.
    #[test]
    fn rows_read_cosine_subject_and_state_in_cosine_order() {
        let read = detail(Some(vec![
            neighbour("Shader dir", MemoryState::Retired, 0.912),
            neighbour("Error crates", MemoryState::Active, 0.7),
        ]));

        assert_eq!(
            nearest(DetailRead::Read(&read)),
            [
                label(),
                "  0.912 \u{b7} Shader dir \u{b7} retired".to_owned(),
                "  0.700 \u{b7} Error crates \u{b7} active".to_owned(),
            ]
        );
    }

    /// Before the answer the section says `reading...` under its label; a refused read says why.
    #[test]
    fn the_section_says_reading_before_an_answer() {
        assert_eq!(
            nearest(DetailRead::Reading),
            [label(), format!("  {READING}")]
        );
        assert_eq!(
            nearest(DetailRead::Failed("down")),
            [label(), format!("  {READ_FAILED}: down")]
        );
    }
}
