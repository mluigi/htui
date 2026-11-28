//! The coordinator turn's seed facts (MOD-136 M3 S6): what a coordinator is told when its turn
//! opens, read from the store and held as plain values for [`crate::prompt::coordinator::render`].
//!
//! Pure over reads: the runs and the waiting rows are [`runs_below`] and [`waiting_below`]'s first
//! page (so no proposal's text is in them, M2 S10), the memory is the project's `Active` entries
//! through the run-start freeze's own selection, and the tail is the previous turn's last lines.
//! Nothing here is serialised.

use super::{PageQuery, RunsBelow, WaitingBelow, runs_below, waiting_below};
use crate::model::{
    CoordinatorOwner, EventKind, KeyQualifier, MemoryKind, MemoryState, ReadReach, SessionEvent,
};
use crate::prompt::{MEMORY_TOKEN_CAP, TokenEstimator, select_memory};
use crate::reads::ReadRefusal;
use crate::store::WorkerStore;

/// The size of the first page of runs and of waiting rows a seed holds.
pub const SEED_PAGE: u8 = 50;
/// How many lines of the previous turn a seed's tail holds.
pub const TAIL_LINES: usize = 20;
/// The most bytes of one tail line.
pub const TAIL_LINE_BYTES: usize = 1024;

/// What a coordinator turn's seed is rendered from.
#[derive(Debug, Clone)]
pub struct SeedFacts {
    /// The owner's display key (`api coordinator`, `@platform coordinator`).
    pub coordinator: String,
    /// The first page of `run_query`'s answer.
    pub runs: RunsBelow,
    /// The first page of `waiting_query`'s answer.
    pub waiting: WaitingBelow,
    /// The project's `Active` memory entries the freeze's selection keeps, in its order.
    pub memory: Vec<SeedMemory>,
    /// The previous turn's last lines, oldest first.
    pub tail: Vec<TailLine>,
}

/// One memory entry of a seed.
#[derive(Debug, Clone)]
pub struct SeedMemory {
    /// `memory_entry.kind`.
    pub kind: MemoryKind,
    /// `memory_entry.subject`.
    pub subject: String,
    /// `memory_entry.body`.
    pub body: String,
}

/// One line of the previous turn.
#[derive(Debug, Clone)]
pub struct TailLine {
    /// Who wrote it.
    pub author: TailAuthor,
    /// What was written, cut to [`TAIL_LINE_BYTES`].
    pub text: String,
}

/// Who wrote a [`TailLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailAuthor {
    /// A person: a `prompt` or `follow_up` row.
    Person,
    /// The coordinator: an agent-text row.
    Coordinator,
}

/// The facts of a turn for `owner`: the first page of [`runs_below`] and of [`waiting_below`],
/// the project's `Active` memory entries the run-start freeze would keep (its order and token
/// cap; `Active` already leaves the suspect ones out), and `tail` (the previous turn's events)
/// as [`tail_lines`].
///
/// # Errors
/// [`ReadRefusal::Store`] when a read fails.
pub async fn seed_facts<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    owner: CoordinatorOwner,
    tail: &[SessionEvent],
) -> Result<SeedFacts, ReadRefusal> {
    let page = PageQuery {
        cursor: None,
        limit: SEED_PAGE,
    };
    let runs = runs_below(store, reach, owner, &page).await?;
    let waiting = waiting_below(store, reach, owner, &page).await?;
    let entries = store
        .memory_entries(owner.project(), Some(vec![MemoryState::Active]))
        .await?
        .unwrap_or_default();
    let memory = select_memory(&entries, MEMORY_TOKEN_CAP, TokenEstimator::DEFAULT)
        .map(|frozen| {
            frozen
                .entries
                .into_iter()
                .map(|entry| SeedMemory {
                    kind: entry.kind,
                    subject: entry.subject,
                    body: entry.body,
                })
                .collect()
        })
        .unwrap_or_default();
    let slugs = KeyQualifier::new(
        reach
            .projects
            .iter()
            .map(|known| (known.id, known.slug.clone(), Vec::new())),
    );
    Ok(SeedFacts {
        coordinator: slugs.coordinator(owner.project()),
        runs,
        waiting,
        memory,
        tail: tail_lines(tail),
    })
}

/// The last [`TAIL_LINES`] `prompt`, `follow_up` (a [`TailAuthor::Person`]) and `assistant_text`
/// (a [`TailAuthor::Coordinator`]) rows of `events`, in `seq` order, each text cut to
/// [`TAIL_LINE_BYTES`] on a char boundary. The text is the row's `payload["text"]`; a row with none
/// is skipped, as is every other kind.
///
/// A turn records its whole opening (header, seed, `## ask`) as its `prompt` row, so a `prompt`
/// row's line is [`ask_of`] that opening, not the opening itself.
#[must_use]
pub fn tail_lines(events: &[SessionEvent]) -> Vec<TailLine> {
    let mut rows: Vec<(i32, TailAuthor, &str)> = events
        .iter()
        .filter_map(|row| {
            let author = match row.kind {
                EventKind::Prompt | EventKind::FollowUp => TailAuthor::Person,
                EventKind::AssistantText => TailAuthor::Coordinator,
                _ => return None,
            };
            let text = row.payload.get("text")?.as_str()?;
            let text = if row.kind == EventKind::Prompt {
                ask_of(text)?
            } else {
                text
            };
            Some((row.seq, author, text))
        })
        .collect();
    rows.sort_by_key(|(seq, _, _)| *seq);
    let skip = rows.len().saturating_sub(TAIL_LINES);
    rows.split_off(skip)
        .into_iter()
        .map(|(_, author, text)| TailLine {
            author,
            text: cut_bytes(text, TAIL_LINE_BYTES).to_owned(),
        })
        .collect()
}

/// The line a `prompt` row contributes to the tail: the person's ask in the turn's opening, which
/// is the text after the `## ask` heading up to the section that follows it (`render` puts the
/// `## checklist target` or the `## waiting below` section next, whichever it writes first), so
/// the fixed header and the seed never take the line's bytes.
///
/// `None` for a checklist turn's opening: its ask is htui's own sentence, not a person's. A text
/// with no `## ask` heading is no opening of a turn, so it is kept whole.
fn ask_of(opening: &str) -> Option<&str> {
    const ASK: &str = "\n## ask\n";
    const CHECKLIST: &str = "\n\n## checklist target\n";
    const WAITING: &str = "\n\n## waiting below\n";
    let Some(at) = opening.find(ASK) else {
        return Some(opening);
    };
    let ask = &opening[at + ASK.len()..];
    match (ask.find(CHECKLIST), ask.find(WAITING)) {
        (Some(checklist), waiting) if waiting.is_none_or(|waiting| checklist < waiting) => None,
        (_, Some(waiting)) => Some(&ask[..waiting]),
        (_, None) => Some(ask.trim_end_matches('\n')),
    }
}

/// `text` cut to at most `max` bytes, on a char boundary.
fn cut_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use serde_json::json;

    use super::*;
    use crate::fixtures::ids;
    use crate::model::{
        CoordinatorRunSpec, CoordinatorStart, EventRole, MemoryBody, MemoryEntryId, MemorySubject,
        NewDraft, NewMemoryEntry, StepId,
    };
    use crate::scrub::MinimalScrubber;
    use crate::store::{DraftStore, MemStore, StepFence, WriteStore};

    const HTUI: CoordinatorOwner = CoordinatorOwner::Project(ids::PROJECT_HTUI);

    fn first() -> PageQuery {
        PageQuery {
            cursor: None,
            limit: SEED_PAGE,
        }
    }

    fn new_entry(subject: &str, body: &str) -> NewMemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        NewMemoryEntry {
            id: MemoryEntryId::new(),
            kind: MemoryKind::Fact,
            subject: MemorySubject::new(subject, &scrubber).expect("a subject"),
            body: MemoryBody::new(body, &scrubber).expect("a body"),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        }
    }

    fn row(seq: i32, kind: EventKind, text: Option<&str>) -> SessionEvent {
        SessionEvent {
            run_step_id: StepId::new(),
            seq,
            turn: 0,
            kind,
            role: EventRole::Htui,
            tool_call_id: None,
            payload: text.map_or_else(|| json!({}), |text| json!({ "text": text })),
            raw: None,
            at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// S6: the runs and the waiting rows are the two reads' first page; a retired and a
    /// superseded entry are not in the memory; a planted draft's title is in no part of the facts.
    #[tokio::test]
    async fn seed_facts_gathers_the_reads_and_only_the_active_memory() {
        let store = MemStore::demo();
        let owner = HTUI;
        let reach = WorkerStore::read_reach(&store, owner.project(), owner.workspace())
            .await
            .expect("the owner's project exists");

        let kept = store
            .create_memory_entry(ids::PROJECT_HTUI, new_entry("Kept subject", "kept body"))
            .await
            .expect("created");
        let retired = store
            .create_memory_entry(
                ids::PROJECT_HTUI,
                new_entry("Retired subject", "retired body"),
            )
            .await
            .expect("created");
        store
            .retire_memory_entry(retired.id, retired.version, ids::USER, Some(ids::BOX))
            .await
            .expect("retired");
        let old = store
            .create_memory_entry(ids::PROJECT_HTUI, new_entry("Old subject", "old body"))
            .await
            .expect("created");
        store
            .supersede_memory_entry(old.id, old.version, new_entry("New subject", "new body"))
            .await
            .expect("superseded");

        let spec = CoordinatorRunSpec::mint(
            owner,
            ids::BOX,
            ids::USER,
            ids::AGENT_CLAUDE,
            "sonnet".to_owned(),
        );
        assert_eq!(
            WriteStore::start_coordinator_run(&store, &spec)
                .await
                .expect("starts"),
            CoordinatorStart::Started
        );
        store
            .propose_draft(
                StepFence::Unleased,
                NewDraft {
                    id: crate::model::DraftId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: "PLANTED-DRAFT-TITLE".to_owned(),
                    body: "PLANTED-DRAFT-BODY".to_owned(),
                    step: spec.step_id,
                },
            )
            .await
            .expect("a draft");

        let facts = seed_facts(&store, &reach, owner, &[])
            .await
            .expect("the facts");
        assert_eq!(
            facts.runs,
            runs_below(&store, &reach, owner, &first())
                .await
                .expect("a page")
        );
        assert_eq!(
            facts.waiting,
            waiting_below(&store, &reach, owner, &first())
                .await
                .expect("a page")
        );
        assert!(
            facts
                .waiting
                .waiting
                .iter()
                .any(|line| line.draft.is_some()),
            "the planted draft waits: {:?}",
            facts.waiting
        );
        assert_eq!(facts.coordinator, "htui coordinator");

        let mut subjects: Vec<&str> = facts.memory.iter().map(|m| m.subject.as_str()).collect();
        subjects.sort_unstable();
        assert_eq!(subjects, ["Kept subject", "New subject"]);
        assert_eq!(kept.state, MemoryState::Active);

        let shown = format!("{facts:?}");
        assert!(!shown.contains("PLANTED-DRAFT"), "{shown}");
        assert!(!shown.contains("Retired subject"), "{shown}");
        assert!(!shown.contains("Old subject"), "{shown}");
    }

    /// S6: the last 20 of 30 rows, in order, with their authors; tool-call rows and rows with no
    /// text are skipped.
    #[test]
    fn tail_lines_keeps_the_last_twenty_with_their_authors() {
        let mut rows = Vec::new();
        for n in 0..30 {
            let (kind, text) = match n % 3 {
                0 => (EventKind::Prompt, format!("person {n}")),
                1 => (EventKind::AssistantText, format!("agent {n}")),
                _ => (EventKind::FollowUp, format!("person {n}")),
            };
            rows.push(row(2 * n, kind, Some(&text)));
            rows.push(row(2 * n + 1, EventKind::ToolCall, Some("a tool call")));
        }
        rows.push(row(100, EventKind::AssistantText, None));
        let lines = tail_lines(&rows);
        assert_eq!(lines.len(), TAIL_LINES);
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        let expected: Vec<String> = (10..30)
            .map(|n| {
                if n % 3 == 1 {
                    format!("agent {n}")
                } else {
                    format!("person {n}")
                }
            })
            .collect();
        assert_eq!(texts, expected);
        for (n, line) in (10..30).zip(&lines) {
            let want = if n % 3 == 1 {
                TailAuthor::Coordinator
            } else {
                TailAuthor::Person
            };
            assert_eq!(line.author, want, "{}", line.text);
        }
    }

    /// A turn's `prompt` row is its whole opening: the tail line is the person's ask alone, so a
    /// message past the header's size keeps its end, a heading inside it is no cut, and a checklist
    /// turn's opening (htui's own ask) adds no person line.
    #[test]
    fn a_prompt_rows_tail_line_is_the_ask_not_the_opening() {
        use crate::prompt::coordinator::{CoordinatorAsk, SeedPart, render};
        let facts = SeedFacts {
            coordinator: "htui coordinator".to_owned(),
            runs: RunsBelow {
                runs: Vec::new(),
                total: 0,
                next_cursor: None,
            },
            waiting: WaitingBelow {
                waiting: Vec::new(),
                total: 0,
                next_cursor: None,
            },
            memory: Vec::new(),
            tail: Vec::new(),
        };
        let opening = |ask: CoordinatorAsk| render(&facts, &ask, SeedPart::Full);

        // Past the header's ~480 bytes: the whole ask survives, headed or not.
        let long = format!("{}\n## notes\nand the end", "w".repeat(900));
        let lines = tail_lines(&[row(
            0,
            EventKind::Prompt,
            Some(&opening(CoordinatorAsk::Message(long.clone()))),
        )]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, long);
        assert_eq!(lines[0].author, TailAuthor::Person);

        // A checklist turn's ask is htui's sentence: no person line.
        let checklist = opening(CoordinatorAsk::Checklist {
            item: ids::HTUI_ANA_1,
            key: "ANA-1".to_owned(),
        });
        assert!(checklist.contains("## checklist target"), "{checklist}");
        assert!(tail_lines(&[row(0, EventKind::Prompt, Some(&checklist))]).is_empty());

        // A prompt text that is no opening is kept whole.
        let plain = tail_lines(&[row(0, EventKind::Prompt, Some("just words"))]);
        assert_eq!(plain[0].text, "just words");
    }

    /// S6: a 3 KiB text is cut to 1 KiB on a char boundary.
    #[test]
    fn a_long_tail_line_is_cut_on_a_char_boundary() {
        let text = "é".repeat(1500);
        assert_eq!(text.len(), 3000);
        let lines = tail_lines(&[row(0, EventKind::AssistantText, Some(&text))]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text.len(), TAIL_LINE_BYTES);
        assert!(text.starts_with(&lines[0].text));
        let odd = format!("a{}", "é".repeat(1500));
        let lines = tail_lines(&[row(0, EventKind::Prompt, Some(&odd))]);
        assert_eq!(
            lines[0].text.len(),
            TAIL_LINE_BYTES - 1,
            "a split é is dropped"
        );
    }
}
