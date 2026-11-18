//! `transcript_read` (MOD-112 M2 D10): the transcript tail of one step of the session's own item.
//!
//! The step must be one of `runs(item)`'s steps: a step of any other item reads as no step at
//! all (ANA-36 Q11, `R-PRM-1`; other items' transcripts only reach an agent as M4's search
//! snippets). The tail holds exactly the transcript kinds ([`EventKind::is_transcript`]), their
//! text as [`SessionEvent::transcript_text`] renders it, which is what M3's indexer reads too.
//! Pages walk back from the newest event: at most [`TRANSCRIPT_EVENTS_PAGE`] events and
//! [`TRANSCRIPT_PAGE_BYTES`] of text, each event cut at [`TRANSCRIPT_EVENT_BYTES`], returned in
//! `seq` order; `before:<seq>` names the next older page. Reads only `runs` and `step_events`.

use serde::Serialize;

use super::{ReadRefusal, cut, steps_of, unknown_cursor};
use crate::model::{EventKind, EventRole, ItemId, SessionEvent, StepId, StepStatus};
use crate::store::WorkerStore;

/// The transcript events one `transcript_read` page holds at most.
pub const TRANSCRIPT_EVENTS_PAGE: usize = 20;
/// The text bytes one `transcript_read` page holds at most; its first event always fits.
pub const TRANSCRIPT_PAGE_BYTES: usize = 24 * 1024;
/// The text bytes of one event `transcript_read` returns; a longer text is cut on a char boundary.
pub const TRANSCRIPT_EVENT_BYTES: usize = 8 * 1024;

/// One page of a step's transcript, newest last (D10).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscriptPage {
    /// `run_step.id`.
    pub step: StepId,
    /// `run_step.phase_name`.
    pub phase: String,
    /// `run_step.attempt`.
    pub attempt: i32,
    /// `run_step.fanout_index`.
    pub fanout: i32,
    /// `run_step.status`.
    pub status: StepStatus,
    /// `agent.name` of the step's agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The page's transcript events, in `seq` order.
    pub events: Vec<TranscriptEvent>,
    /// The cursor of the next older page, when older transcript events remain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One event of a [`TranscriptPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptEvent {
    /// `session_event.seq`.
    pub seq: i32,
    /// `session_event.turn`.
    pub turn: i32,
    /// `session_event.kind`: one of the transcript kinds.
    pub kind: EventKind,
    /// `session_event.role`: who wrote the event (`R-ID-6`).
    pub role: EventRole,
    /// [`SessionEvent::transcript_text`], cut at [`TRANSCRIPT_EVENT_BYTES`].
    pub text: String,
    /// Whether `text` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub truncated: bool,
}

/// The transcript tail of `step`, a step of `item`'s runs, from before `cursor` (D10).
///
/// # Errors
///
/// [`ReadRefusal::Invalid`] for a `step` that is not a step id (`step is not a step id`) or a
/// cursor other than `before:<seq>` (`unknown cursor`); [`ReadRefusal::OutOfScope`] for a step
/// that is not one of `item`'s (`step <id> is not a step of this item`); [`ReadRefusal::Store`]
/// when a read fails.
pub async fn transcript_read<S: WorkerStore>(
    store: &S,
    item: ItemId,
    step: &str,
    cursor: Option<&str>,
) -> Result<TranscriptPage, ReadRefusal> {
    let step: StepId = step
        .parse()
        .map_err(|_| ReadRefusal::Invalid("step is not a step id".to_owned()))?;
    let before = before_cursor(cursor)?;
    let runs = store.runs(item).await?;
    let Some(summary) = steps_of(&runs).get(&step).copied() else {
        return Err(ReadRefusal::OutOfScope(format!(
            "step {step} is not a step of this item"
        )));
    };
    let mut events = store.step_events(step).await?.unwrap_or_default();
    events.retain(|event| event.kind.is_transcript() && before.is_none_or(|seq| event.seq < seq));
    events.sort_by_key(|event| event.seq);
    let transcript: Vec<(&SessionEvent, String)> = events
        .iter()
        .filter_map(|event| event.transcript_text().map(|text| (event, text)))
        .collect();

    // Walk back from the newest: the first event always fits, being cut to a third of the page.
    let mut page = Vec::new();
    let mut bytes = 0;
    for (event, text) in transcript.iter().rev() {
        if page.len() == TRANSCRIPT_EVENTS_PAGE {
            break;
        }
        let (text, truncated) = cut(text, TRANSCRIPT_EVENT_BYTES);
        if !page.is_empty() && bytes + text.len() > TRANSCRIPT_PAGE_BYTES {
            break;
        }
        bytes += text.len();
        page.push(TranscriptEvent {
            seq: event.seq,
            turn: event.turn,
            kind: event.kind,
            role: event.role,
            text,
            truncated,
        });
    }
    page.reverse();
    let next_cursor = (page.len() < transcript.len())
        .then(|| page.first().map(|event| format!("before:{}", event.seq)))
        .flatten();
    Ok(TranscriptPage {
        step,
        phase: summary.phase_name.clone(),
        attempt: summary.attempt,
        fanout: summary.fanout_index,
        status: summary.status,
        agent: summary.agent_name.clone(),
        events: page,
        next_cursor,
    })
}

/// The `seq` a `before:<seq>` cursor names: `None` is the newest page.
///
/// # Errors
///
/// [`ReadRefusal::Invalid`] (`unknown cursor`) for anything but `before:` and ASCII digits.
fn before_cursor(cursor: Option<&str>) -> Result<Option<i32>, ReadRefusal> {
    cursor
        .map(|cursor| {
            cursor
                .strip_prefix("before:")
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse::<i32>().ok())
                .ok_or_else(unknown_cursor)
        })
        .transpose()
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use chrono::{TimeDelta, Utc};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::fixtures::{demo_data, ids};
    use crate::model::{Claim, GraphSnapshot, NewRun, NewRunStep, RunId, RunMode, StepRole};
    use crate::reads::READ_BUDGET;
    use crate::store::{MemStore, RecorderStore, StepFence, WriteStore};

    /// A run of `ANA-2` claimed by a fresh owner, with `steps` `implement` steps by `claude`
    /// (as `tools_read.rs::leased_step` builds one; `FEAT-1` has a live run, so it takes no
    /// other): the steps and the fence that writes them.
    async fn leased_steps(store: &MemStore, steps: i32) -> (Vec<StepId>, StepFence) {
        let owner = Uuid::now_v7();
        let snapshot: GraphSnapshot = serde_json::from_value(
            demo_data().runs[0]
                .graph_snapshot
                .clone()
                .expect("the fixture run carries a snapshot"),
        )
        .expect("the fixture snapshot decodes");
        let run = RunId::new();
        WriteStore::create_run(
            store,
            NewRun {
                workspace_id: None,
                id: run,
                project_id: ids::PROJECT_HTUI,
                item_id: ids::HTUI_ANA_2,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: snapshot,
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                target: None,
            },
        )
        .await
        .expect("the run is created");
        assert_eq!(
            WriteStore::claim_run(
                store,
                run,
                ids::BOX,
                owner,
                Utc::now(),
                TimeDelta::minutes(5)
            )
            .await
            .expect("the claim is answered"),
            Claim::Admitted
        );
        let mut ids = Vec::new();
        for position in 0..steps {
            let step = WriteStore::create_step(
                store,
                NewRunStep {
                    id: StepId::new(),
                    run_id: run,
                    position,
                    attempt: 1,
                    fanout_index: 0,
                    phase_name: "implement".to_owned(),
                    agent_id: Some(ids::AGENT_CLAUDE),
                    model: Some("opus".to_owned()),
                    role: StepRole::Step,
                    parent_step_id: None,
                    node_key: None,
                },
            )
            .await
            .expect("the step is created");
            ids.push(step.id);
        }
        (ids, StepFence::Lease(owner))
    }

    /// An agent event of `step` at `seq`.
    fn event(step: StepId, seq: i32, kind: EventKind, text: &str) -> SessionEvent {
        let payload = if kind == EventKind::ToolResult {
            json!({ "status": "completed", "output": text })
        } else {
            json!({ "text": text })
        };
        SessionEvent {
            run_step_id: step,
            seq,
            turn: 0,
            kind,
            role: EventRole::Agent,
            tool_call_id: (kind == EventKind::ToolResult).then(|| format!("call_{seq}")),
            payload,
            raw: None,
            at: Utc::now(),
        }
    }

    async fn read(
        store: &MemStore,
        item: ItemId,
        step: StepId,
        cursor: Option<&str>,
    ) -> TranscriptPage {
        transcript_read(store, item, &step.to_string(), cursor)
            .await
            .unwrap_or_else(|refusal| panic!("{step} {cursor:?}: {refusal}"))
    }

    fn seqs(page: &TranscriptPage) -> Vec<i32> {
        page.events.iter().map(|event| event.seq).collect()
    }

    #[tokio::test]
    async fn the_tail_of_a_step_of_the_item_holds_only_the_transcript_kinds() {
        let store = MemStore::demo();
        let page = read(&store, ids::HTUI_FEAT_1, ids::STEP_PLAN, None).await;
        assert_eq!(page.step, ids::STEP_PLAN);
        assert_eq!(page.phase, "plan");
        assert_eq!(seqs(&page), [0, 1, 5]);
        assert_eq!(
            page.events
                .iter()
                .map(|event| (event.kind, event.role))
                .collect::<Vec<_>>(),
            [
                (EventKind::Prompt, EventRole::Htui),
                (EventKind::AssistantText, EventRole::Agent),
                (EventKind::Plan, EventRole::Agent),
            ]
        );
        assert_eq!(
            page.events[0].text,
            "Plan the TUI scaffold against the store seam."
        );
        assert!(
            page.events[2]
                .text
                .starts_with("[completed] Split the crates\n")
        );
        assert!(page.events.iter().all(|event| !event.truncated));
        assert_eq!(page.next_cursor, None);
        let value = serde_json::to_value(&page).expect("the page serialises");
        assert_eq!(value["events"][1]["kind"], "assistant_text");
        assert_eq!(value["events"][1]["role"], "agent");
        assert!(value["events"][1].get("truncated").is_none());
        assert!(value.get("next_cursor").is_none());
    }

    #[tokio::test]
    async fn a_step_of_another_item_or_none_is_out_of_scope() {
        let store = MemStore::demo();
        let stranger = StepId::new();
        for (item, step) in [
            (ids::HTUI_FIX_1, ids::STEP_PLAN),
            (ids::HTUI_FEAT_1, stranger),
        ] {
            let refusal = transcript_read(&store, item, &step.to_string(), None)
                .await
                .expect_err("not a step of this item");
            assert!(matches!(refusal, ReadRefusal::OutOfScope(_)), "{refusal:?}");
            assert_eq!(
                refusal.to_string(),
                format!("out of scope: step {step} is not a step of this item")
            );
        }
        let refusal = transcript_read(&store, ids::HTUI_FEAT_1, "nope", None)
            .await
            .expect_err("not a step id");
        assert_eq!(
            refusal.to_string(),
            "invalid arguments: step is not a step id"
        );
    }

    #[tokio::test]
    async fn the_tail_pages_backwards_by_cursor() {
        let store = MemStore::demo();
        let (steps, fence) = leased_steps(&store, 1).await;
        let step = steps[0];
        let events: Vec<SessionEvent> = (0..90)
            .map(|seq| {
                let kind = if seq % 2 == 0 {
                    EventKind::AssistantText
                } else {
                    EventKind::ToolResult
                };
                event(step, seq, kind, &format!("event {seq}"))
            })
            .collect();
        RecorderStore::append_events(&store, fence, &events)
            .await
            .expect("the events are stored");

        let newest = read(&store, ids::HTUI_ANA_2, step, None).await;
        assert_eq!(seqs(&newest), (50..=88).step_by(2).collect::<Vec<_>>());
        assert!(
            newest
                .events
                .iter()
                .all(|event| event.kind == EventKind::AssistantText)
        );
        assert_eq!(newest.phase, "implement");
        assert_eq!(newest.agent.as_deref(), Some("claude"));
        assert_eq!(newest.next_cursor.as_deref(), Some("before:50"));

        let older = read(&store, ids::HTUI_ANA_2, step, Some("before:50")).await;
        assert_eq!(seqs(&older), (10..=48).step_by(2).collect::<Vec<_>>());
        assert_eq!(older.next_cursor.as_deref(), Some("before:10"));

        let oldest = read(&store, ids::HTUI_ANA_2, step, Some("before:10")).await;
        assert_eq!(seqs(&oldest), [0, 2, 4, 6, 8]);
        assert_eq!(oldest.next_cursor, None);

        for foreign in ["q:20", "runs:1", "before:", "before:-1", "before:x"] {
            let refusal =
                transcript_read(&store, ids::HTUI_ANA_2, &step.to_string(), Some(foreign))
                    .await
                    .expect_err(foreign);
            assert_eq!(
                refusal.to_string(),
                "invalid arguments: unknown cursor",
                "`{foreign}`"
            );
        }
    }

    #[tokio::test]
    async fn a_long_event_is_cut_and_a_page_stays_within_the_read_budget() {
        let store = MemStore::demo();
        let (steps, fence) = leased_steps(&store, 2).await;
        let (step, silent) = (steps[0], steps[1]);
        let long = "x".repeat(20 * 1024);
        let events: Vec<SessionEvent> = (0..7)
            .map(|seq| event(step, seq, EventKind::AssistantText, &long))
            .collect();
        RecorderStore::append_events(&store, fence, &events)
            .await
            .expect("the events are stored");

        let mut cursor: Option<String> = None;
        let mut pages = Vec::new();
        loop {
            let page = read(&store, ids::HTUI_ANA_2, step, cursor.as_deref()).await;
            assert!(
                page.events
                    .iter()
                    .all(|event| event.truncated && event.text.len() == TRANSCRIPT_EVENT_BYTES)
            );
            let bytes = serde_json::to_vec(&page)
                .expect("the page serialises")
                .len();
            assert!(bytes <= READ_BUDGET, "{bytes} bytes");
            pages.push(seqs(&page));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages, [vec![4, 5, 6], vec![1, 2, 3], vec![0]]);

        let empty = read(&store, ids::HTUI_ANA_2, silent, None).await;
        assert!(empty.events.is_empty());
        assert_eq!(empty.next_cursor, None);
    }
}
