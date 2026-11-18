//! One memory entry's detail (MOD-166 M3 D9): why it is in the project's prompts, the evidence it
//! rests on, what keeps it fresh, how its prompts went, the runs that showed it and its history.
//!
//! Pure: [`detail_lines`] draws from the row the memory pane lists plus the store's
//! [`MemoryDetail`] answer, and the pane scrolls what it returns. The sections are a heading line
//! then indented lines; a fact with nothing to say reads `none`.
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

/// The lines of `entry`'s detail at `width` cells: six sections, in D9's order.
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
