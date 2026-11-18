//! Session events: the ordered, scrubbed replay log of a run step (`docs/ANA-9.md` §4.3).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::ids::{RunId, StepId};
use crate::model::run::StepStatus;

str_enum!(
    /// `session_event.kind` (§4.3). The payload contract per kind is the table in §4.3: the
    /// driver may add keys, never rename the documented ones.
    EventKind {
        /// The assembled initial prompt; always `seq = 0`, `turn = 0`.
        Prompt => "prompt",
        /// A user follow-up.
        FollowUp => "follow_up",
        /// Agent text, contiguous chunks already coalesced by the driver.
        AssistantText => "assistant_text",
        /// Agent reasoning, coalesced the same way.
        Thought => "thought",
        /// A tool call.
        ToolCall => "tool_call",
        /// The result of a tool call.
        ToolResult => "tool_result",
        /// A proposed edit.
        EditProposal => "edit_proposal",
        /// A permission request from the agent.
        PermissionRequest => "permission_request",
        /// The answer to a permission request.
        PermissionAnswer => "permission_answer",
        /// A plan update.
        Plan => "plan",
        /// A token/cost usage report.
        Usage => "usage",
        /// An error.
        Error => "error",
        /// End of turn.
        Done => "done",
        /// Any protocol update not mapped above, stored verbatim.
        Other => "other",
    }
);

str_enum!(
    /// `session_event.role` (§4.3).
    EventRole {
        /// Written by the user.
        User => "user",
        /// Written by the agent.
        Agent => "agent",
        /// Written by `htui` itself.
        Htui => "htui",
    }
);

/// A row of `session_event` (§4.3). `seq` is the total replay order per step; `at` is
/// informational and ordering never uses it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEvent {
    /// `session_event.run_step_id`.
    pub run_step_id: StepId,
    /// `session_event.seq`: 0-based, assigned by `htui` at capture.
    pub seq: i32,
    /// `session_event.turn`: increments on each prompt or follow-up.
    pub turn: i32,
    /// `session_event.kind`.
    pub kind: EventKind,
    /// `session_event.role`.
    pub role: EventRole,
    /// `session_event.tool_call_id`: pairs a call with its result, proposal or permission events.
    pub tool_call_id: Option<String>,
    /// `session_event.payload` (`JSONB`): the per-kind contract of §4.3.
    pub payload: Value,
    /// `session_event.raw` (`JSONB`): the wire message, kept only when the project opts in.
    pub raw: Option<Value>,
    /// `session_event.at`: capture time on the executing box.
    pub at: DateTime<Utc>,
}

/// One step's live state and the rows of its log from a `seq` on
/// ([`ReadStore::step_tail`](crate::store::ReadStore::step_tail), MOD-43 M2 P3): what a follower
/// of a step another box runs re-reads on each hint.
///
/// The status and the rows are read together, in one statement on Postgres and under one lock in
/// memory, so a terminal status never comes with a row set read before the last flush committed.
#[derive(Debug, Clone, PartialEq)]
pub struct StepTail {
    /// `run_step.run_id`.
    pub run: RunId,
    /// `run_step.status` at the read.
    pub status: StepStatus,
    /// The step's `session_event` rows with `seq >= from`, in `seq` order; may be empty.
    pub events: Vec<SessionEvent>,
}

impl EventKind {
    /// Whether this kind belongs to a transcript: exactly ANA-37 §7.2's indexed four, `prompt`,
    /// `follow_up`, `assistant_text` and `plan` (MOD-112 M2 D10). `transcript_read`'s tail keeps
    /// these and M3's indexer reads the same, so the tail and search agree; the rest (thoughts,
    /// tool traffic, permissions, usage, errors) is the bulky and secret-prone part.
    ///
    /// An exhaustive `match`: a new kind is decided here deliberately.
    #[must_use]
    pub const fn is_transcript(self) -> bool {
        match self {
            Self::Prompt | Self::FollowUp | Self::AssistantText | Self::Plan => true,
            Self::Thought
            | Self::ToolCall
            | Self::ToolResult
            | Self::EditProposal
            | Self::PermissionRequest
            | Self::PermissionAnswer
            | Self::Usage
            | Self::Error
            | Self::Done
            | Self::Other => false,
        }
    }
}

impl SessionEvent {
    /// The transcript text of this event (MOD-112 M2 D10, ANA-37 §7.2; M3's indexer reads the
    /// same): `payload.text` for `prompt`, `follow_up` and `assistant_text` (§4.3), a `plan`'s
    /// `entries` as one `[<status>] <content>` line each, and `None` for every other kind or a
    /// payload missing them.
    #[must_use]
    pub fn transcript_text(&self) -> Option<String> {
        match self.kind {
            EventKind::Prompt | EventKind::FollowUp | EventKind::AssistantText => {
                self.payload.get("text")?.as_str().map(ToOwned::to_owned)
            }
            EventKind::Plan => {
                let lines: Vec<String> = self
                    .payload
                    .get("entries")?
                    .as_array()?
                    .iter()
                    .map(|entry| {
                        let field =
                            |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("");
                        format!("[{}] {}", field("status"), field("content"))
                    })
                    .collect();
                Some(lines.join("\n"))
            }
            // Listed, not `_`: a new kind is decided here deliberately, as in `is_transcript`.
            EventKind::Thought
            | EventKind::ToolCall
            | EventKind::ToolResult
            | EventKind::EditProposal
            | EventKind::PermissionRequest
            | EventKind::PermissionAnswer
            | EventKind::Usage
            | EventKind::Error
            | EventKind::Done
            | EventKind::Other => None,
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixtures::{demo_data, ids};

    #[test]
    fn is_transcript_is_the_four_indexed_kinds() {
        let transcript: Vec<EventKind> = EventKind::ALL
            .iter()
            .copied()
            .filter(|kind| kind.is_transcript())
            .collect();
        assert_eq!(
            transcript,
            [
                EventKind::Prompt,
                EventKind::FollowUp,
                EventKind::AssistantText,
                EventKind::Plan,
            ]
        );
    }

    #[test]
    fn transcript_text_reads_text_and_renders_plan_entries() {
        let events = demo_data().events;
        let of = |kind: EventKind| {
            events
                .iter()
                .find(|event| event.run_step_id == ids::STEP_PLAN && event.kind == kind)
                .unwrap_or_else(|| panic!("the fixture holds a `{kind}` event"))
        };
        assert_eq!(
            of(EventKind::Plan).transcript_text().as_deref(),
            Some(
                "[completed] Split the crates\n\
                 [in_progress] Fix the store seam\n\
                 [pending] Snapshot the shell"
            )
        );
        assert_eq!(
            of(EventKind::Prompt).transcript_text().as_deref(),
            Some("Plan the TUI scaffold against the store seam.")
        );
        assert_eq!(
            of(EventKind::AssistantText).transcript_text().as_deref(),
            Some("Reading the PRD and the ANA-9 seam.")
        );
        assert_eq!(of(EventKind::ToolResult).transcript_text(), None);
        assert_eq!(
            of(EventKind::Thought).transcript_text(),
            None,
            "a thought carries `text` yet is not transcript"
        );

        let mut bare = of(EventKind::AssistantText).clone();
        bare.payload = json!({ "chunks": 2 });
        assert_eq!(bare.transcript_text(), None, "no `text`, no transcript");
        let mut follow_up = bare.clone();
        follow_up.kind = EventKind::FollowUp;
        follow_up.payload = json!({ "text": "And the cache?" });
        assert_eq!(
            follow_up.transcript_text().as_deref(),
            Some("And the cache?")
        );
        let mut plan = bare;
        plan.kind = EventKind::Plan;
        plan.payload = json!({ "steps": [] });
        assert_eq!(plan.transcript_text(), None, "a plan without `entries`");
    }
}
