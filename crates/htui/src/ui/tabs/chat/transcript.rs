//! What a chat looks like: frames in, lines out (`R-TUI-6`).
//!
//! The transcript keeps its **own** coalescing. The recorder's is about rows — one
//! `assistant_text` per contiguous run, flushed on a bound — and it happens after the frame has
//! already gone to the screen, so a tab that waited for it would render a turn only once it was
//! over. Two coalescers with one rule (`message_id` groups a run) is the price of streaming.

use htui_agent::driver::{AgentSessionRef, PermissionRequestId};
use htui_agent::event::{
    DriverEnvelope, DriverEvent, PermissionOption, PlanEntry, StopReason, TerminalReason, ToolKind,
};
use htui_core::model::SessionEvent;
use ratatui::text::{Line, Span};

use crate::app::Handled;
use crate::keys::Act;
use crate::ui::Theme;
use crate::ui::diff::diff_style;
use crate::ui::kit::label::{self, Mark, Tone, plural};

/// Where a tool call stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStatus {
    /// The agent has not reported an end yet.
    Running,
    /// It finished.
    Completed,
    /// It failed, was rejected, or was cancelled.
    Failed {
        /// Set only on a row `htui` synthesized (`docs/ANA-4.md` §4.3).
        reason: Option<TerminalReason>,
    },
}

impl CallStatus {
    /// How the call stands as shown (MOD-115 M3 D-16): a glyph and a word. `CallStatus` is the
    /// Chat's own, so its mark is built here rather than in `kit::label`, which never imports a
    /// tab; the glyphs are the kit's run-status ones.
    #[must_use]
    pub const fn mark(&self) -> Mark {
        match self {
            Self::Running => Mark {
                glyph: "\u{25d0}",
                word: "running",
                tone: Tone::Running,
            },
            Self::Completed => Mark {
                glyph: "\u{25cf}",
                word: "done",
                tone: Tone::Done,
            },
            Self::Failed { reason: None } => Mark {
                glyph: "\u{2717}",
                word: "failed",
                tone: Tone::Failed,
            },
            Self::Failed {
                reason: Some(TerminalReason::Rejected),
            } => Mark {
                glyph: "\u{2717}",
                word: "rejected",
                tone: Tone::Failed,
            },
            Self::Failed {
                reason: Some(TerminalReason::Cancelled),
            } => Mark {
                glyph: "\u{2298}",
                word: "cancelled",
                tone: Tone::Dim,
            },
        }
    }
}

/// How an edit proposal stands (MOD-115 M3 MOD-83): `true` allowed, `false` rejected, `None` while
/// its request is parked.
const fn proposal_mark(accepted: Option<bool>) -> Mark {
    match accepted {
        Some(true) => Mark {
            glyph: "\u{25cf}",
            word: "accepted",
            tone: Tone::Done,
        },
        Some(false) => Mark {
            glyph: "\u{2717}",
            word: "rejected",
            tone: Tone::Failed,
        },
        None => Mark {
            glyph: "\u{26a0}",
            word: "waiting on you",
            tone: Tone::NeedsYou,
        },
    }
}

/// How a permission request was answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// The chosen option, or `None` for a cancellation or a refusal.
    pub option_id: Option<String>,
    /// `user` or `policy` (ANA-9 §4.3).
    pub by: String,
    /// `true` when the answer **refused** the call rather than settling it some other way.
    ///
    /// An absent `option_id` alone cannot tell a refusal from a cancellation, and they are
    /// different facts about what happened to the user's work: a cancellation is something they
    /// asked for, a denial is something a policy did to them. MOD-2 D85's whole purpose is to make
    /// the second visible, so the transcript has to be able to say which.
    pub denied: bool,
}

/// One rendered thing in a chat.
#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptRow {
    /// The assembled prompt that opened the session.
    Prompt {
        /// What was sent.
        text: String,
    },
    /// A follow-up the user typed.
    FollowUp {
        /// What was sent.
        text: String,
    },
    /// Agent text, coalesced per `message_id`.
    Assistant {
        /// The text so far.
        text: String,
        /// The run's grouping key.
        message_id: Option<String>,
    },
    /// Agent reasoning, coalesced the same way and foldable.
    Thought {
        /// The text so far.
        text: String,
        /// The run's grouping key.
        message_id: Option<String>,
    },
    /// A tool call and how it ended.
    ToolCall {
        /// The transport's call id.
        id: String,
        /// What the agent called it.
        title: String,
        /// The ten-value ACP kind.
        kind: ToolKind,
        /// Where it stands.
        status: CallStatus,
    },
    /// A proposed edit, as a diff.
    EditProposal {
        /// The enclosing call, when there was one.
        id: Option<String>,
        /// The file.
        path: String,
        /// The unified diff.
        diff: String,
        /// `true` allowed, `false` rejected, `None` while a request is parked.
        accepted: Option<bool>,
    },
    /// A permission request, with its options and its answer once it has one.
    Permission {
        /// Correlates the request with its answer.
        request_id: PermissionRequestId,
        /// The call being gated.
        tool_call_id: Option<String>,
        /// What the agent offered.
        options: Vec<PermissionOption>,
        /// `None` while the user has not answered.
        resolved: Option<Resolution>,
    },
    /// The agent's complete plan.
    Plan {
        /// Every entry, as of this update.
        entries: Vec<PlanEntry>,
    },
    /// A usage report, already rendered to one line.
    Usage {
        /// The line.
        line: String,
    },
    /// Something went wrong.
    Error {
        /// The machine-readable code.
        code: String,
        /// The message.
        message: String,
    },
    /// The end of a turn.
    Done {
        /// Why it ended.
        stop_reason: StopReason,
    },
    /// MOD-37 M5: a promoted chat's resume failed and it opened with the handoff prompt instead.
    ResumeFailed {
        /// Why, as the driver said it (the adapter's stderr tail included).
        reason: String,
        /// `promote::CONTEXT_NOT_CARRIED`.
        note: String,
    },
    /// Anything else the protocol said, named but not interpreted.
    Other {
        /// The transport's own name for it.
        update: String,
    },
}

/// The rendered conversation.
#[derive(Debug, Default)]
pub struct Transcript {
    rows: Vec<TranscriptRow>,
    /// Thoughts collapse to one line each by default (`R-TUI-6`: "collapsed thoughts").
    fold_thoughts: bool,
    /// Where the view is.
    scroll: Scroll,
    /// Lines the last render produced, so `k` from the tail can step back one **line** rather
    /// than mistaking the row count for a line index (a row can render many lines).
    rendered: std::cell::Cell<usize>,
    /// Height the last render was given, for the same reason.
    height: std::cell::Cell<usize>,
    /// Each row's lines as last rendered (MOD-115 M3 RV3 L4): a frame renders only the rows
    /// that changed since the last one.
    cache: std::cell::RefCell<LineCache>,
    /// How many rows the cache has rendered, for the tests that pin what it re-renders.
    #[cfg(test)]
    renders: std::cell::Cell<usize>,
    /// The agent-side session id, taken from the banner rather than rendered as a row.
    session_ref: Option<AgentSessionRef>,
    /// MOD-47 M4 T6b: text a followed replay heard but its rows do not hold yet, and whether it
    /// is a thought. Drawn after the rows, counted by [`Transcript::lines`], and never a row.
    live_tail: Option<(String, bool)>,
}

/// What [`Transcript::lines`] drew: the window's lines and the scrollbar's numbers (MOD-115 M3
/// D5), every line the rows render to and the first one drawn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    /// The lines in view, at most the height asked for.
    pub lines: Vec<Line<'static>>,
    /// Every line the rows render to.
    pub total: usize,
    /// The first line drawn.
    pub first: usize,
}

/// Each row's lines as last rendered, beside the row they were rendered from, and what every
/// row was rendered with (MOD-115 M3 RV3 L4). A row that differs from its copy (a streamed
/// chunk, a call's result, a proposal's answer) is rendered again; another theme, another
/// unfold key or the thoughts folded the other way render every row again.
#[derive(Debug, Default)]
struct LineCache {
    theme: Option<Theme>,
    unfold: Option<String>,
    fold_thoughts: bool,
    rows: Vec<(TranscriptRow, Vec<Line<'static>>)>,
}

impl LineCache {
    /// Brings the cache up to `rows`, rendering through `render` each row it does not hold as
    /// is.
    fn refresh(
        &mut self,
        rows: &[TranscriptRow],
        fold_thoughts: bool,
        theme: &Theme,
        unfold: Option<&str>,
        render: impl Fn(&TranscriptRow) -> Vec<Line<'static>>,
    ) {
        if self.theme.as_ref() != Some(theme)
            || self.unfold.as_deref() != unfold
            || self.fold_thoughts != fold_thoughts
        {
            self.rows.clear();
            self.theme = Some(*theme);
            self.unfold = unfold.map(str::to_owned);
            self.fold_thoughts = fold_thoughts;
        }
        self.rows.truncate(rows.len());
        for (index, row) in rows.iter().enumerate() {
            match self.rows.get_mut(index) {
                Some((cached, _)) if cached == row => {}
                Some(slot) => *slot = (row.clone(), render(row)),
                None => self.rows.push((row.clone(), render(row))),
            }
        }
    }
}

/// Where the view is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Scroll {
    /// Pinned to the newest line: a streaming turn stays visible without a keystroke.
    #[default]
    Tail,
    /// Parked at a line the user scrolled to.
    At(usize),
}

impl Transcript {
    /// An empty transcript with thoughts folded.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fold_thoughts: true,
            ..Self::default()
        }
    }

    /// A finished step's persisted rows, rendered through the live path (D37, `R-TUI-6`).
    ///
    /// The rows are decoded by [`htui_agent::replay`] and then handed to [`Transcript::apply`]
    /// one by one — the *same* method a live frame goes through. That is the whole point: a
    /// replay that rendered through a second code path would drift from the live one, and the
    /// first thing it would drift on is the kind an adapter added last week.
    ///
    /// The lossy decode is deliberate (D37): a row nobody can read still reaches the screen as a
    /// dim `<kind>` line rather than costing the reader the rest of the conversation.
    #[must_use]
    pub fn from_rows(rows: &[SessionEvent]) -> Self {
        let mut transcript = Self::new();
        for envelope in htui_agent::replay::envelopes(rows) {
            transcript.apply(&envelope);
        }
        transcript
    }

    /// Rebuilds the rows from `envelopes`, in the order given, through [`Transcript::apply`],
    /// keeping what the reader chose: the thoughts' folding and the scroll position (MOD-43 M2
    /// P10). A followed replay calls it when a row lands below one it already drew, so the
    /// conversation reads in `seq` order however its rows arrived. The line cache renders again
    /// only the rows that differ from the last frame's.
    pub fn rebuild<'a>(&mut self, envelopes: impl IntoIterator<Item = &'a DriverEnvelope>) {
        self.rows.clear();
        self.session_ref = None;
        for envelope in envelopes {
            self.apply(envelope);
        }
    }

    /// Whether thoughts are folded, for the tests of a rebuild in the Chat tab.
    #[cfg(test)]
    pub(super) const fn thoughts_folded(&self) -> bool {
        self.fold_thoughts
    }

    /// Sets or clears the live tail (MOD-47 M4 T6b): one extra trailing text row, agent text or a
    /// thought as [`Transcript::append_text`] would show it, drawn after the rows. It touches
    /// neither the rows nor the line cache of the others, and the tail's lines count in
    /// [`Transcript::lines`]' numbers, so paging and the follow-the-tail position see them.
    pub fn set_live_tail(&mut self, tail: Option<(&str, bool)>) {
        self.live_tail = tail.map(|(text, thought)| (text.to_owned(), thought));
    }

    /// The live tail's lines, rendered as the row it stands for.
    fn live_tail_lines(&self, theme: &Theme, unfold: Option<&str>) -> Vec<Line<'static>> {
        self.live_tail
            .as_ref()
            .map_or_else(Vec::new, |(text, thought)| {
                let (text, message_id) = (text.clone(), None);
                let row = if *thought {
                    TranscriptRow::Thought { text, message_id }
                } else {
                    TranscriptRow::Assistant { text, message_id }
                };
                self.render_row(&row, theme, unfold)
            })
    }

    /// Every row, for assertions.
    #[must_use]
    pub fn rows(&self) -> &[TranscriptRow] {
        &self.rows
    }

    /// How many rows are on screen — which is not how many rows were persisted: a `tool_result`
    /// folds into its call and the session banner becomes the header.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The agent-side session id the banner carried.
    #[must_use]
    pub fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.session_ref.as_ref()
    }

    /// The newest permission request nobody has answered.
    #[must_use]
    pub fn parked(&self) -> Option<&TranscriptRow> {
        self.rows
            .iter()
            .rev()
            .find(|row| matches!(row, TranscriptRow::Permission { resolved: None, .. }))
    }

    /// Applies one frame.
    pub fn apply(&mut self, envelope: &DriverEnvelope) {
        match &envelope.event {
            DriverEvent::AssistantChunk(chunk) => {
                self.append_text(&chunk.text, chunk.message_id.as_deref(), false);
            }
            DriverEvent::ThoughtChunk(chunk) => {
                self.append_text(&chunk.text, chunk.message_id.as_deref(), true);
            }
            DriverEvent::ToolCall(call) => self.rows.push(TranscriptRow::ToolCall {
                id: call.tool_call_id.clone(),
                title: call.title.clone(),
                kind: call.tool_kind,
                status: CallStatus::Running,
            }),
            // A result is not its own row: it is how the call it belongs to ended, which is what
            // makes a turn readable as "what the agent did" rather than as a protocol log.
            DriverEvent::ToolResult(result) => {
                if let Some(TranscriptRow::ToolCall { status, .. }) =
                    self.rows.iter_mut().rev().find(|row| {
                        matches!(row, TranscriptRow::ToolCall { id, .. } if id == &result.tool_call_id)
                    })
                {
                    *status = match result.status {
                        htui_agent::event::ToolResultStatus::Completed => CallStatus::Completed,
                        htui_agent::event::ToolResultStatus::Failed => CallStatus::Failed {
                            reason: result.terminal_reason,
                        },
                    };
                }
            }
            DriverEvent::EditProposal(proposal) => {
                let existing = self.rows.iter_mut().find(|row| {
                    matches!(row, TranscriptRow::EditProposal { id, path, .. }
                             if id == &proposal.tool_call_id && path == &proposal.path)
                });
                match existing {
                    // The recorder dedups `(tool_call_id, path)` in the store; the screen shows the
                    // same one row updated, not a second copy of the same file.
                    Some(TranscriptRow::EditProposal { diff, accepted, .. }) => {
                        diff.clone_from(&proposal.diff);
                        *accepted = proposal.accepted;
                    }
                    _ => self.rows.push(TranscriptRow::EditProposal {
                        id: proposal.tool_call_id.clone(),
                        path: proposal.path.clone(),
                        diff: proposal.diff.clone(),
                        accepted: proposal.accepted,
                    }),
                }
            }
            DriverEvent::PermissionRequest(request) => self.rows.push(TranscriptRow::Permission {
                request_id: request.request_id.clone(),
                tool_call_id: request.tool_call_id.clone(),
                options: request.options.clone(),
                resolved: None,
            }),
            DriverEvent::Plan(plan) => {
                // A plan update is always the complete list: replace the row, never append to it.
                if let Some(TranscriptRow::Plan { entries }) = self
                    .rows
                    .iter_mut()
                    .find(|row| matches!(row, TranscriptRow::Plan { .. }))
                {
                    entries.clone_from(&plan.entries);
                } else {
                    self.rows.push(TranscriptRow::Plan {
                        entries: plan.entries.clone(),
                    });
                }
            }
            DriverEvent::Usage(usage) => self.rows.push(TranscriptRow::Usage {
                line: usage_line(usage),
            }),
            DriverEvent::Error(error) => self.rows.push(TranscriptRow::Error {
                code: error.code.clone(),
                message: error.message.clone(),
            }),
            DriverEvent::Done(done) => self.rows.push(TranscriptRow::Done {
                stop_reason: done.stop_reason,
            }),
            DriverEvent::Other(other) => self.apply_other(other),
            // Plan D93: a transport whose own policy settled a request reports the answer instead
            // of parking it. It resolves the request the same way `htui`'s own answer does — and
            // when there is no parked row to resolve, because a transport with no permission
            // channel never announced one, what the user saw live is the verbatim `other` the
            // transport sent beside it (ANA-4 §6.2) and the answer is a row of the replay.
            DriverEvent::PermissionAnswer(answer) => {
                let resolution = Resolution {
                    option_id: answer.option_id.clone(),
                    by: answer.by.as_str().to_owned(),
                    denied: answer.denied,
                };
                if !self.resolve(answer.request_id.as_str(), resolution.clone()) {
                    // Nothing to resolve, because this transport never announced a request: the
                    // CLI's own `--permission-mode` refused the call and only *reported* it
                    // (§4.3, D85). The answer is still the one thing the user needs to see — it is
                    // why their tool call failed — so it becomes a row of its own rather than
                    // being dropped. Without this the chat tab showed the failed `tool_result` and
                    // no reason for it, live **and** on replay, which is the whole of what D85 was
                    // for.
                    self.rows.push(TranscriptRow::Permission {
                        request_id: answer.request_id.clone(),
                        tool_call_id: answer.tool_call_id.clone(),
                        // No options: there was never a choice to offer. The renderer reads the
                        // resolution, not the list, so an empty one costs nothing and inventing
                        // entries would claim the user could have answered.
                        options: Vec::new(),
                        resolved: Some(resolution),
                    });
                }
            }
        }
    }

    /// The rows `htui` authors itself (the prompt, a follow-up, a permission answer and a failed
    /// resume) arrive shaped as `other`; so does the banner.
    fn apply_other(&mut self, other: &htui_agent::event::OtherEvent) {
        let str_of = |key: &str| {
            other
                .body
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let text = || str_of("text").unwrap_or_default();
        match other.update.as_str() {
            "prompt" => self.rows.push(TranscriptRow::Prompt { text: text() }),
            "follow_up" => self.rows.push(TranscriptRow::FollowUp { text: text() }),
            "permission_answer" => self.resolve_permission(&other.body),
            // The banner is the header's, not a row's: it says which session this is, which is a
            // property of the whole conversation.
            htui_agent::acp::SESSION_STARTED => {
                self.session_ref = other
                    .body
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                    .map(AgentSessionRef::new);
            }
            // MOD-37 M5 (ANA-27 T5): the resume failed and the chat opened with the handoff. Live
            // and on replay alike, the sentence is this one row.
            htui_agent::event::RESUME_FAILED => self.rows.push(TranscriptRow::ResumeFailed {
                reason: str_of("reason").unwrap_or_default(),
                note: str_of("note")
                    .unwrap_or_else(|| htui_orch::promote::CONTEXT_NOT_CARRIED.to_owned()),
            }),
            update => self.rows.push(TranscriptRow::Other {
                update: update.to_owned(),
            }),
        }
    }

    /// Marks the matching permission row answered.
    fn resolve_permission(&mut self, body: &serde_json::Value) {
        let request_id = body
            .get("request_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let resolution = Resolution {
            option_id: body
                .get("option_id")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
            by: body
                .get("by")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("policy")
                .to_owned(),
            // Absent on every row written before MOD-2 milestone 8, which is why the event's own
            // field is `#[serde(default)]` (D94) and why this reads the same way: a row that
            // carries no `denied` key was written when a denial could not be reported at all, and
            // an answer that picked an option is not one.
            denied: body
                .get("denied")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        };
        // The replay path, where the same answer arrives as a persisted row. Its return is
        // discarded on purpose: a replayed log carries the denial's own `permission_answer` row,
        // and `apply` has already pushed a `Permission` row for it if there was nothing to
        // resolve, so a second one here would double it.
        let _ = self.resolve(request_id, resolution);
    }

    /// Marks the newest matching `permission_request` row answered, whoever answered it.
    ///
    /// Answers **whether a row matched**. Nothing matching is not an error — it is a transport
    /// that answered before it asked, which is exactly what a CLI policy denial is — but the
    /// caller has to know, because an answer with no request still has to reach the screen
    /// somehow.
    fn resolve(&mut self, request_id: &str, resolution: Resolution) -> bool {
        if let Some(TranscriptRow::Permission { resolved, .. }) =
            self.rows.iter_mut().rev().find(|row| {
                matches!(row, TranscriptRow::Permission { request_id: id, .. }
                         if id.as_str() == request_id)
            })
        {
            *resolved = Some(resolution);
            return true;
        }
        false
    }

    /// Appends a chunk to the open run of the same kind and key, or starts a new one.
    fn append_text(&mut self, text: &str, message_id: Option<&str>, thought: bool) {
        let open = self.rows.last_mut().and_then(|row| match (row, thought) {
            (TranscriptRow::Assistant { text, message_id }, false)
            | (TranscriptRow::Thought { text, message_id }, true) => Some((text, message_id)),
            _ => None,
        });
        if let Some((buffer, key)) = open
            && key.as_deref() == message_id
        {
            buffer.push_str(text);
            return;
        }
        let (text, message_id) = (text.to_owned(), message_id.map(ToOwned::to_owned));
        self.rows.push(if thought {
            TranscriptRow::Thought { text, message_id }
        } else {
            TranscriptRow::Assistant { text, message_id }
        });
    }

    /// Scrolling and folding: the act the Chat tab resolved through its stack (MOD-67 M5),
    /// `list.down`/`up`, `chat.top`/`bottom` and `chat.thoughts`; every other act is `Pass`.
    pub fn on_act(&mut self, act: Act) -> Handled {
        match act {
            Act::ListDown => {
                // MOD-115 M3 RV3 (review L1): a step that reaches the last page is the tail
                // again, so the view follows what streams in from there; never past it.
                self.scroll = match self.scroll {
                    Scroll::At(line) if line + 1 < self.last_page() => Scroll::At(line + 1),
                    Scroll::Tail | Scroll::At(_) => Scroll::Tail,
                };
                Handled::Consumed
            }
            Act::ListUp => {
                self.scroll = match self.scroll {
                    // The tail shows the last `height` lines, so stepping back from it means the
                    // line just above that window — not `rows.len()`, which counts rows. A chat
                    // that fits one page has no such line, so it stays the tail and keeps
                    // following what streams in (MOD-115 M3 RV4).
                    Scroll::Tail if self.last_page() == 0 => Scroll::Tail,
                    Scroll::Tail => Scroll::At(self.last_page().saturating_sub(1)),
                    Scroll::At(line) => Scroll::At(line.min(self.last_page()).saturating_sub(1)),
                };
                Handled::Consumed
            }
            Act::ChatTop => {
                self.scroll = Scroll::At(0);
                Handled::Consumed
            }
            Act::ChatBottom => {
                self.scroll = Scroll::Tail;
                Handled::Consumed
            }
            Act::ChatThoughts => {
                self.fold_thoughts = !self.fold_thoughts;
                Handled::Consumed
            }
            _ => Handled::Pass,
        }
    }

    /// The first line of the last page as of the last render: where the tail starts.
    fn last_page(&self) -> usize {
        self.rendered.get().saturating_sub(self.height.get())
    }

    /// The last `resume_failed` row's lines, or none: what a chat whose handoff start failed too
    /// shows above its refusal (MOD-37 review L-6). `unfold` as [`Transcript::lines`] takes it.
    #[must_use]
    pub fn resume_failed_lines(&self, theme: &Theme, unfold: Option<&str>) -> Vec<Line<'static>> {
        self.rows
            .iter()
            .rev()
            .find(|row| matches!(row, TranscriptRow::ResumeFailed { .. }))
            .map(|row| self.render_row(row, theme, unfold))
            .unwrap_or_default()
    }

    /// The transcript as lines, tail-first when nothing has been scrolled. `unfold` is the
    /// thoughts key a folded thought names, `ChatThoughts`'s label through the stack the
    /// transcript is read in (MOD-67 M6 D4); with none bound a folded thought names no key.
    /// The window comes with the scrollbar's numbers ([`Shown`]), and only the rows that changed
    /// since the last call are rendered again (MOD-115 M3 RV3 L4).
    #[must_use]
    pub fn lines(&self, height: usize, theme: &Theme, unfold: Option<&str>) -> Shown {
        let mut cache = self.cache.borrow_mut();
        cache.refresh(&self.rows, self.fold_thoughts, theme, unfold, |row| {
            #[cfg(test)]
            self.renders.set(self.renders.get() + 1);
            self.render_row(row, theme, unfold)
        });
        let tail = self.live_tail_lines(theme, unfold);
        let total = cache
            .rows
            .iter()
            .map(|(_, lines)| lines.len())
            .sum::<usize>()
            + tail.len();
        self.rendered.set(total);
        self.height.set(height);
        // MOD-115 M3 RV3 (review L1): a view parked past the last page (thoughts folded again)
        // shows the last page.
        let first = match self.scroll {
            Scroll::Tail => total.saturating_sub(height),
            Scroll::At(line) => line.min(total.saturating_sub(height)),
        };
        let lines = cache
            .rows
            .iter()
            .flat_map(|(_, lines)| lines)
            .chain(&tail)
            .skip(first)
            .take(height)
            .cloned()
            .collect();
        Shown {
            lines,
            total,
            first,
        }
    }

    /// One row's lines; a folded thought names `unfold` ([`Transcript::lines`]).
    fn render_row(
        &self,
        row: &TranscriptRow,
        theme: &Theme,
        unfold: Option<&str>,
    ) -> Vec<Line<'static>> {
        match row {
            // MOD-115 M3 MOD-85: `you` is a speaker label (the title role), not focus.
            TranscriptRow::Prompt { text } | TranscriptRow::FollowUp { text } => {
                vec![Line::from(vec![
                    Span::styled("you  ", theme.title),
                    Span::styled(text.clone(), theme.base),
                ])]
            }
            TranscriptRow::Assistant { text, .. } => text
                .lines()
                .map(|line| Line::styled(line.to_owned(), theme.base))
                .collect(),
            TranscriptRow::Thought { text, .. } => {
                if self.fold_thoughts {
                    let summary = text.lines().next().unwrap_or_default();
                    let folded = match unfold {
                        Some(unfold) => format!("thought  {summary} ({unfold} to unfold)"),
                        None => format!("thought  {summary}"),
                    };
                    vec![Line::styled(folded, theme.dim)]
                } else {
                    text.lines()
                        .map(|line| Line::styled(format!("thought  {line}"), theme.dim))
                        .collect()
                }
            }
            TranscriptRow::ToolCall {
                title,
                kind,
                status,
                ..
            } => {
                // MOD-115 M3 MOD-83: the kind in words, how it stands as a mark (D-16).
                let mut spans = vec![Span::styled(
                    format!("{} {title}  ", label::tool_kind(*kind)),
                    theme.base,
                )];
                spans.extend(label::spans(status.mark(), theme));
                vec![Line::from(spans)]
            }
            TranscriptRow::EditProposal {
                path,
                diff,
                accepted,
                ..
            } => {
                let mut head = vec![Span::styled(format!("edit  {path}  "), theme.title)];
                head.extend(label::spans(proposal_mark(*accepted), theme));
                let mut lines = vec![Line::from(head)];
                lines.extend(diff.lines().map(|line| {
                    let style = diff_style(line, theme);
                    Line::styled(line.to_owned(), style)
                }));
                lines
            }
            TranscriptRow::Permission {
                options, resolved, ..
            } => {
                let text = match resolved {
                    Some(Resolution {
                        option_id,
                        by,
                        denied,
                    }) => {
                        // `denied` before the absent option: both a refusal and a cancellation
                        // carry `option_id: None`, and reporting a policy refusal as "cancelled"
                        // would tell the user they stopped their own tool call.
                        // MOD-115 M3 MOD-83: the chosen option by its label, not the agent's
                        // id (`allow_always`); an id no option carries is shown as is.
                        let chosen = match (denied, option_id.as_deref()) {
                            (true, _) => "denied",
                            (false, Some(option)) => options
                                .iter()
                                .find(|candidate| candidate.id == option)
                                .map_or(option, |candidate| candidate.label.as_str()),
                            (false, None) => "cancelled",
                        };
                        format!("permission  {chosen} (by {by})")
                    }
                    None => format!(
                        "permission  waiting on you ({})",
                        plural(options.len(), "option", "options")
                    ),
                };
                // MOD-115 M3 MOD-85: an unanswered request needs a person (MOD-80 D1).
                let style = if resolved.is_some() {
                    theme.dim
                } else {
                    theme.warning
                };
                vec![Line::styled(text, style)]
            }
            TranscriptRow::Plan { entries } => {
                let mut lines = vec![Line::styled("plan".to_owned(), theme.title)];
                // MOD-115 M3 MOD-83: each entry's state as a mark, never `[in_progress]`.
                lines.extend(entries.iter().map(|entry| {
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(label::spans(label::plan_entry(entry.status), theme));
                    spans.push(Span::styled(format!("  {}", entry.content), theme.dim));
                    Line::from(spans)
                }));
                lines
            }
            TranscriptRow::Usage { line } => vec![Line::styled(line.clone(), theme.dim)],
            TranscriptRow::Error { code, message } => vec![Line::styled(
                format!("error  {code}: {message}"),
                theme.error,
            )],
            // MOD-115 M3 MOD-83: an ordinary end says no more; any other reason is named.
            TranscriptRow::Done { stop_reason } => {
                let text = match stop_reason {
                    StopReason::EndTurn => "\u{2014} turn ended \u{2014}".to_owned(),
                    reason => format!(
                        "\u{2014} turn ended: {} \u{2014}",
                        label::stop_reason(*reason)
                    ),
                };
                vec![Line::styled(text, theme.dim)]
            }
            TranscriptRow::ResumeFailed { reason, note } => {
                let mut reason = reason.lines();
                let first = reason.next().unwrap_or_default();
                let mut lines = vec![Line::styled(format!("resume failed  {first}"), theme.error)];
                lines.extend(reason.map(|line| Line::styled(format!("  {line}"), theme.dim)));
                // MOD-115 M3 MOD-85: what the chat opened with is the reader's to know.
                lines.push(Line::styled(note.clone(), theme.warning));
                lines
            }
            TranscriptRow::Other { update } => {
                vec![Line::styled(
                    format!("· {}", other_label(update)),
                    theme.dim,
                )]
            }
        }
    }
}

/// An uninterpreted update named in words (MOD-115 M3 MOD-83): the names the agents are known to
/// send read as a phrase, and any other wire name is spelled out with its `_`, `/` and `<>`
/// punctuation turned into spaces, so the datum stays on screen without a snake_case value.
fn other_label(update: &str) -> String {
    let known = match update {
        "available_commands_update" => Some("agent commands updated"),
        "config_option_update" => Some("agent settings updated"),
        "current_mode_update" => Some("agent mode changed"),
        "session_info_update" => Some("session info updated"),
        htui_agent::acp::MODEL_UNAVAILABLE => Some("model unavailable"),
        "unhandled_request" => Some("unhandled agent request"),
        "unknown_session_message" => Some("unrecognised agent message"),
        htui_agent::cli::UNPARSED => Some("unparsed agent output"),
        _ => None,
    };
    if let Some(known) = known {
        return known.to_owned();
    }
    let words = update
        .split(['_', '/', '<', '>'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty() {
        "agent update".to_owned()
    } else {
        words
    }
}

/// A usage report as one line: what it cost and how full the context is.
fn usage_line(usage: &htui_agent::event::UsageEvent) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let (Some(used), Some(size)) = (usage.context_used, usage.context_size) {
        parts.push(format!("context {used}/{size}"));
    }
    if let Some(total) = usage.cost_micros_total {
        // Labelled an estimate because both the SDK and the CLI document it as one (ANA-4 risk 13).
        parts.push(format!("~${:.4}", total as f64 / 1_000_000.0));
    }
    if parts.is_empty() {
        "usage".to_owned()
    } else {
        format!("usage  {}", parts.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use htui_agent::event::{
        DoneEvent, EditProposalEvent, OtherEvent, PermissionAnswerEvent, PermissionOptionKind,
        PermissionRequestEvent, TextChunk, ToolCallEvent, ToolResultEvent, ToolResultStatus,
    };
    use htui_agent::record::AnsweredBy;
    use ratatui::style::Modifier;
    use serde_json::json;

    fn envelope(event: DriverEvent) -> DriverEnvelope {
        DriverEnvelope {
            event,
            raw: None,
            at: Utc::now(),
        }
    }

    fn chunk(text: &str, id: &str) -> DriverEnvelope {
        envelope(DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some(id.to_owned()),
        }))
    }

    #[test]
    fn chunks_of_one_message_coalesce_and_a_new_key_starts_a_row() {
        let mut transcript = Transcript::new();
        transcript.apply(&chunk("hel", "m1"));
        transcript.apply(&chunk("lo", "m1"));
        transcript.apply(&chunk("next", "m2"));
        assert_eq!(
            transcript.rows(),
            &[
                TranscriptRow::Assistant {
                    text: "hello".to_owned(),
                    message_id: Some("m1".to_owned())
                },
                TranscriptRow::Assistant {
                    text: "next".to_owned(),
                    message_id: Some("m2".to_owned())
                },
            ]
        );
    }

    #[test]
    fn a_tool_result_folds_into_its_call_rather_than_becoming_a_row() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "Read main.rs".to_owned(),
            tool_kind: ToolKind::Read,
            input: json!({}),
            locations: Vec::new(),
        })));
        transcript.apply(&envelope(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: "call-1".to_owned(),
            status: ToolResultStatus::Failed,
            output: None,
            locations: Vec::new(),
            terminal_reason: Some(TerminalReason::Rejected),
        })));
        assert_eq!(transcript.rows().len(), 1, "one call, one row");
        assert!(matches!(
            &transcript.rows()[0],
            TranscriptRow::ToolCall {
                status: CallStatus::Failed {
                    reason: Some(TerminalReason::Rejected)
                },
                ..
            }
        ));
    }

    #[test]
    fn a_second_proposal_for_one_file_updates_the_row_it_already_has() {
        let mut transcript = Transcript::new();
        let proposal = |diff: &str, accepted: Option<bool>| {
            envelope(DriverEvent::EditProposal(EditProposalEvent {
                tool_call_id: Some("call-1".to_owned()),
                path: "src/a.rs".to_owned(),
                diff: diff.to_owned(),
                accepted,
            }))
        };
        transcript.apply(&proposal("@@ first", None));
        transcript.apply(&proposal("@@ second", Some(true)));
        assert_eq!(transcript.rows().len(), 1);
        assert!(matches!(
            &transcript.rows()[0],
            TranscriptRow::EditProposal { diff, accepted: Some(true), .. } if diff == "@@ second"
        ));
    }

    #[test]
    fn a_permission_request_is_parked_until_its_answer_arrives() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::PermissionRequest(
            PermissionRequestEvent {
                request_id: PermissionRequestId::new("req-1"),
                tool_call_id: Some("call-1".to_owned()),
                options: vec![PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                }],
            },
        )));
        assert!(transcript.parked().is_some(), "nobody has answered yet");

        transcript.apply(&envelope(DriverEvent::Other(OtherEvent {
            update: "permission_answer".to_owned(),
            body: json!({ "request_id": "req-1", "option_id": "allow", "by": "user" }),
        })));
        assert!(
            transcript.parked().is_none(),
            "an answered request is no longer waiting on the user"
        );
    }

    /// A refusal by a transport that never asked is still the reason the user's tool call failed,
    /// so it is on the screen (MOD-2 D85, review gate MEDIUM).
    ///
    /// The CLI transport declares `permission_requests: false` and, without `htui`'s prompt port
    /// (MOD-11 D18), announces nothing; its `--permission-mode` refuses a call and *reports* the
    /// answer. Before this, `resolve` found no
    /// parked row and returned silently, so the chat tab showed a failed `tool_result` and no
    /// reason for it — live **and** on replay. The comment then in the code claimed the user saw
    /// "the verbatim `other` the transport sent beside it", and no such row exists: the mapper
    /// emits the typed answer alone.
    #[test]
    fn a_policy_denial_with_no_request_is_still_a_row() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::PermissionAnswer(
            PermissionAnswerEvent {
                request_id: PermissionRequestId::new("toolu_1"),
                tool_call_id: Some("toolu_1".to_owned()),
                option_id: None,
                by: AnsweredBy::Policy,
                cancelled: false,
                denied: true,
            },
        )));
        let rows = transcript.rows();
        assert_eq!(rows.len(), 1, "the refusal is a row of its own: {rows:?}");
        let theme = Theme::default();
        let text = transcript
            .render_row(&rows[0], &theme, Some("t"))
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(
            text.contains("denied") && text.contains("policy"),
            "and it reads as a refusal by a policy, not as something the user did: {text:?}"
        );
        assert!(
            !text.contains("cancelled"),
            "a denial is not a cancellation — both carry no `option_id`, and calling a policy \
             refusal `cancelled` tells the user they stopped their own tool call: {text:?}"
        );
        assert!(
            transcript.parked().is_none(),
            "and nothing is waiting on the user, because nothing ever asked"
        );
    }

    #[test]
    fn the_banner_becomes_the_session_id_and_not_a_row() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::Other(OtherEvent {
            update: htui_agent::acp::SESSION_STARTED.to_owned(),
            body: json!({ "session_id": "abc-123", "protocol_version": 1 }),
        })));
        assert!(transcript.rows().is_empty(), "the header shows it");
        assert_eq!(
            transcript.session_ref().map(AgentSessionRef::as_str),
            Some("abc-123")
        );
    }

    /// MOD-37 M5 (ANA-27 T5): `htui`'s `resume_failed` notice is one row, its reason then the
    /// note, live and on replay alike; a body with no note still says the context was not carried.
    #[test]
    fn a_resume_failed_notice_is_one_row_with_its_reason_and_note() {
        use chrono::TimeZone as _;
        use htui_core::fixtures::ids;
        use htui_core::model::{EventKind, EventRole};
        use htui_orch::promote::CONTEXT_NOT_CARRIED;

        const REASON: &str = "session/load failed: gone\nstderr: no such session";
        let notice = |body: serde_json::Value| OtherEvent {
            update: htui_agent::event::RESUME_FAILED.to_owned(),
            body,
        };
        let body = json!({ "session_id": "s1", "reason": REASON, "note": CONTEXT_NOT_CARRIED });
        let expected = [TranscriptRow::ResumeFailed {
            reason: REASON.to_owned(),
            note: CONTEXT_NOT_CARRIED.to_owned(),
        }];

        let mut live = Transcript::new();
        live.apply(&envelope(DriverEvent::Other(notice(body.clone()))));
        assert_eq!(live.rows(), &expected, "one row, live");

        let theme = Theme::default();
        let lines = live.render_row(&live.rows()[0], &theme, Some("t"));
        let shown: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "resume failed  session/load failed: gone",
                "  stderr: no such session",
                CONTEXT_NOT_CARRIED,
            ],
        );
        assert_eq!(lines[0].style, theme.error, "the failure");
        assert_eq!(lines[1].style, theme.dim, "the rest of the reason");
        assert_eq!(
            lines[2].style, theme.warning,
            "what the chat opened with, which a person has to know (MOD-85)"
        );

        let persisted = SessionEvent {
            run_step_id: ids::STEP_PLAN,
            seq: 3,
            turn: 0,
            kind: EventKind::Other,
            role: EventRole::Htui,
            tool_call_id: None,
            payload: serde_json::to_value(notice(body)).expect("an other event encodes"),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        };
        assert_eq!(
            Transcript::from_rows(&[persisted]).rows(),
            &expected,
            "replay reaches the same row"
        );

        let mut bare = Transcript::new();
        bare.apply(&envelope(DriverEvent::Other(notice(
            json!({ "session_id": "s1", "reason": "gone" }),
        ))));
        assert_eq!(
            bare.rows(),
            &[TranscriptRow::ResumeFailed {
                reason: "gone".to_owned(),
                note: CONTEXT_NOT_CARRIED.to_owned(),
            }],
            "an absent note reads as the context not carried"
        );
    }

    #[test]
    fn a_plan_update_replaces_the_plan_rather_than_appending_one() {
        let mut transcript = Transcript::new();
        let plan = |entries: Vec<PlanEntry>| {
            envelope(DriverEvent::Plan(htui_agent::event::PlanEvent { entries }))
        };
        let entry = |content: &str| PlanEntry {
            content: content.to_owned(),
            status: htui_agent::event::PlanEntryStatus::Pending,
            priority: htui_agent::event::PlanEntryPriority::High,
        };
        transcript.apply(&plan(vec![entry("one")]));
        transcript.apply(&plan(vec![entry("one"), entry("two")]));
        assert_eq!(transcript.rows().len(), 1, "one plan, replaced in place");
        assert!(matches!(
            &transcript.rows()[0],
            TranscriptRow::Plan { entries } if entries.len() == 2
        ));
    }

    #[test]
    fn thoughts_fold_to_one_line_until_t_unfolds_them() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::ThoughtChunk(TextChunk {
            text: "first\nsecond\nthird".to_owned(),
            message_id: None,
        })));
        let theme = Theme::default();
        assert_eq!(
            transcript.lines(20, &theme, Some("t")).lines.len(),
            1,
            "folded"
        );
        // MOD-67 M6 D4: the folded row names the thoughts key in force, and none unbound.
        let named = |unfold| transcript.lines(20, &theme, unfold).lines[0].to_string();
        assert_eq!(named(Some("T")), "thought  first (T to unfold)");
        assert_eq!(named(None), "thought  first");

        transcript.on_act(Act::ChatThoughts);
        assert_eq!(
            transcript.lines(20, &theme, Some("t")).lines.len(),
            3,
            "unfolded"
        );
    }

    /// The fixture's `plan` step is eight persisted rows and seven rendered ones: the
    /// `tool_result` folds into its call, and every other row keeps its place and its order.
    #[tokio::test]
    async fn from_rows_renders_a_persisted_step_the_way_the_live_path_would() {
        use htui_core::fixtures::ids;
        use htui_core::store::{MemStore, ReadStore as _};

        let rows = MemStore::demo()
            .step_events(ids::STEP_PLAN)
            .await
            .expect("the memory store never fails")
            .expect("the fixture's plan step has a log");
        assert_eq!(rows.len(), 8, "the fixture's own row count");

        let transcript = Transcript::from_rows(&rows);
        assert_eq!(transcript.len(), 7);
        assert!(matches!(
            transcript.rows(),
            [
                TranscriptRow::Prompt { .. },
                TranscriptRow::Assistant { .. },
                TranscriptRow::Thought { .. },
                TranscriptRow::ToolCall {
                    status: CallStatus::Completed,
                    ..
                },
                TranscriptRow::Plan { .. },
                TranscriptRow::Usage { .. },
                TranscriptRow::Done {
                    stop_reason: StopReason::EndTurn
                },
            ]
        ));
    }

    /// The decoder stamps one grouping key per persisted row, so two text rows stay two rows
    /// rather than being glued into one by the transcript's own coalescing.
    #[tokio::test]
    async fn two_recorded_text_rows_stay_two_rows() {
        use chrono::TimeZone as _;
        use htui_core::fixtures::ids;
        use htui_core::model::{EventKind, EventRole, SessionEvent};

        let text = |seq: i32, text: &str| SessionEvent {
            run_step_id: ids::STEP_PLAN,
            seq,
            turn: 0,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: json!({ "text": text }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        };
        let transcript = Transcript::from_rows(&[text(0, "first"), text(1, "second")]);
        assert_eq!(transcript.len(), 2, "one persisted row, one rendered row");
    }

    /// MOD-43 M2 P10: a followed replay that met a late `seq` rebuilds from its whole log, in
    /// `seq` order, and the reader's folding and scroll position survive the rebuild.
    #[test]
    fn rebuild_keeps_fold_and_scroll() {
        let mut transcript = Transcript::new();
        transcript.apply(&chunk("second", "m2"));
        transcript.on_act(Act::ChatThoughts);
        transcript.on_act(Act::ChatTop);

        let log = [chunk("first", "m1"), chunk("second", "m2")];
        transcript.rebuild(log.iter());

        let mut fresh = Transcript::new();
        for envelope in &log {
            fresh.apply(envelope);
        }
        assert_eq!(
            transcript.rows(),
            fresh.rows(),
            "the rows are the log's, in order"
        );
        assert!(
            !transcript.fold_thoughts,
            "`t` unfolded the thoughts and stays so"
        );
        assert_eq!(
            transcript.scroll,
            Scroll::At(0),
            "the view stays where `g` put it"
        );
    }

    /// MOD-47 M4 T6b: a live tail is lines the paging counts, and no row.
    #[test]
    fn a_live_tail_counts_in_the_lines_and_is_no_row() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })));
        let theme = Theme::default();
        let before = transcript.lines(10, &theme, Some("t"));
        assert_eq!((before.total, before.first), (1, 0));
        transcript.set_live_tail(Some(("one\ntwo\nthree", false)));
        let shown = transcript.lines(2, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (4, 2), "the tail's lines count");
        assert_eq!(
            shown.lines[1].to_string(),
            "three",
            "the view follows the tail"
        );
        assert_eq!(transcript.rows().len(), 1, "no row");
        transcript.set_live_tail(Some(("a\nb", true)));
        let folded = transcript.lines(10, &theme, Some("t"));
        assert!(
            folded.lines[1].to_string().starts_with("thought  a"),
            "{:?}",
            folded.lines
        );
        transcript.set_live_tail(None);
        assert_eq!(transcript.lines(10, &theme, Some("t")).total, 1);
    }

    #[test]
    fn the_view_follows_the_tail_until_it_is_scrolled() {
        let mut transcript = Transcript::new();
        for n in 0..10 {
            transcript.apply(&envelope(DriverEvent::Done(DoneEvent {
                stop_reason: if n % 2 == 0 {
                    StopReason::EndTurn
                } else {
                    StopReason::Cancelled
                },
            })));
        }
        let theme = Theme::default();
        let tail = transcript.lines(3, &theme, Some("t"));
        assert_eq!(tail.lines.len(), 3);
        assert!(
            tail.lines[2].to_string().contains("cancelled"),
            "the newest line is visible: {:?}",
            tail.lines[2].to_string()
        );

        // MOD-115 M3 D5: the scrollbar's numbers are the last render's, every line and the first
        // one drawn.
        assert_eq!((tail.total, tail.first), (10, 7));

        transcript.on_act(Act::ChatTop);
        let top = transcript.lines(3, &theme, Some("t"));
        assert_eq!((top.total, top.first), (10, 0));
        assert_eq!(
            top.lines[0].to_string(),
            "\u{2014} turn ended \u{2014}",
            "`g` goes to the first line"
        );
    }

    /// MOD-115 M3 RV3 (review L1): scrolling down stops at the last page, never past it, and
    /// reaching it sticks the view to the tail again, so a line streamed afterwards is on screen
    /// without a keystroke.
    #[test]
    fn scrolling_down_stops_at_the_tail_and_sticks_to_it() {
        let mut transcript = Transcript::new();
        for n in 0..10 {
            transcript.apply(&chunk(&format!("line {n}"), &format!("m{n}")));
        }
        let theme = Theme::default();
        let _ = transcript.lines(3, &theme, Some("t"));
        transcript.on_act(Act::ChatTop);
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (10, 0));
        for _ in 0..20 {
            transcript.on_act(Act::ListDown);
        }
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!(
            (shown.total, shown.first),
            (10, 7),
            "the last page, not past the end"
        );
        assert_eq!(shown.lines.len(), 3, "a full page");

        transcript.apply(&chunk("streamed", "m10"));
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (11, 8), "the tail again");
        assert_eq!(shown.lines[2].to_string(), "streamed");

        // One step back from the tail, and one down is the tail again.
        transcript.on_act(Act::ListUp);
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (11, 7));
        transcript.on_act(Act::ListDown);
        transcript.apply(&chunk("more", "m11"));
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (12, 9), "it follows the tail");
    }

    /// MOD-115 M3 RV3 (review L1): a view parked past what the rows now render to (thoughts
    /// folded again) shows the last page, not a lone last line.
    #[test]
    fn a_view_parked_past_the_end_shows_the_last_page() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::ThoughtChunk(TextChunk {
            text: (0..10)
                .map(|n| format!("t{n}"))
                .collect::<Vec<_>>()
                .join("\n"),
            message_id: None,
        })));
        transcript.apply(&chunk("after", "m1"));
        transcript.apply(&chunk("last", "m2"));
        let theme = Theme::default();
        transcript.on_act(Act::ChatThoughts);
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (12, 9), "unfolded");
        transcript.on_act(Act::ListUp);
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (12, 8), "parked");
        transcript.on_act(Act::ChatThoughts);
        let shown = transcript.lines(3, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (3, 0), "folded: the one page");
        assert_eq!(shown.lines.len(), 3, "{shown:?}");
    }

    /// MOD-115 M3 RV4: on a chat that fits one page there is no line above the window, so a
    /// step up stays on the tail; the lines streamed after it are followed, not left below.
    #[test]
    fn a_step_up_on_a_one_page_chat_keeps_the_tail() {
        let mut transcript = Transcript::new();
        let theme = Theme::default();
        transcript.apply(&chunk("first", "m0"));
        let shown = transcript.lines(5, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (1, 0), "one page");
        transcript.on_act(Act::ListUp);
        for n in 1..12 {
            transcript.apply(&chunk(&format!("line {n}"), &format!("m{n}")));
        }
        let shown = transcript.lines(5, &theme, Some("t"));
        assert_eq!((shown.total, shown.first), (12, 7), "still the tail");
        assert_eq!(
            texts(&shown),
            ["line 7", "line 8", "line 9", "line 10", "line 11"],
            "the last five lines"
        );
    }

    /// The lines in view, as text.
    fn texts(shown: &Shown) -> Vec<String> {
        shown.lines.iter().map(ToString::to_string).collect()
    }

    /// MOD-115 M3 RV3 (review L4): a frame renders only the rows that changed since the last
    /// one. A streamed chunk re-renders its own row, with the new text on screen; a call's result
    /// re-renders the call's row above it; nothing changed renders nothing.
    #[test]
    fn a_frame_renders_only_the_rows_that_changed() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "Read main.rs".to_owned(),
            tool_kind: ToolKind::Read,
            input: json!({}),
            locations: Vec::new(),
        })));
        for n in 0..4 {
            transcript.apply(&chunk(&format!("line {n}"), &format!("m{n}")));
        }
        let theme = Theme::default();
        let first = transcript.lines(10, &theme, Some("t"));
        assert_eq!(transcript.renders.get(), 5, "every row once");
        assert_eq!(
            transcript.lines(10, &theme, Some("t")),
            first,
            "the same lines"
        );
        assert_eq!(transcript.renders.get(), 5, "and none rendered again");

        transcript.apply(&chunk(" and more", "m3"));
        let shown = transcript.lines(10, &theme, Some("t"));
        assert_eq!(transcript.renders.get(), 6, "the streamed row alone");
        assert_eq!(texts(&shown)[4], "line 3 and more", "{shown:?}");
        assert_eq!(shown.total, 5);

        transcript.apply(&envelope(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: "call-1".to_owned(),
            status: ToolResultStatus::Completed,
            output: None,
            locations: Vec::new(),
            terminal_reason: None,
        })));
        let shown = transcript.lines(10, &theme, Some("t"));
        assert_eq!(transcript.renders.get(), 7, "the call's row alone");
        assert!(texts(&shown)[0].contains("done"), "{shown:?}");
        assert!(!texts(&shown)[0].contains("running"), "{shown:?}");

        transcript.apply(&chunk("new row", "m4"));
        let shown = transcript.lines(10, &theme, Some("t"));
        assert_eq!(transcript.renders.get(), 8, "the new row alone");
        assert_eq!((shown.total, texts(&shown)[5].as_str()), (6, "new row"));
    }

    /// MOD-115 M3 RV3 (review L4): the cached lines follow what they were rendered with: the
    /// thoughts unfolded and folded again, another unfold key, another theme.
    #[test]
    fn the_cached_lines_follow_the_fold_the_unfold_key_and_the_theme() {
        let mut transcript = Transcript::new();
        transcript.apply(&envelope(DriverEvent::ThoughtChunk(TextChunk {
            text: "first\nsecond".to_owned(),
            message_id: None,
        })));
        transcript.apply(&chunk("said", "m1"));
        let theme = Theme::default();
        let folded = transcript.lines(10, &theme, Some("t"));
        assert_eq!(
            texts(&folded),
            ["thought  first (t to unfold)", "said"],
            "folded"
        );

        transcript.on_act(Act::ChatThoughts);
        let unfolded = transcript.lines(10, &theme, Some("t"));
        assert_eq!(
            texts(&unfolded),
            ["thought  first", "thought  second", "said"],
            "unfolded"
        );
        transcript.on_act(Act::ChatThoughts);
        assert_eq!(
            transcript.lines(10, &theme, Some("t")),
            folded,
            "folded again"
        );

        let rebound = transcript.lines(10, &theme, Some("T"));
        assert_eq!(texts(&rebound)[0], "thought  first (T to unfold)");
        let unbound = transcript.lines(10, &theme, None);
        assert_eq!(texts(&unbound)[0], "thought  first");

        let mono = Theme::monochrome();
        assert_ne!(mono.dim, theme.dim, "two themes to tell apart");
        let shown = transcript.lines(10, &mono, Some("t"));
        assert_eq!(shown.lines[0].style, mono.dim, "the new theme's");
        let shown = transcript.lines(10, &theme, Some("t"));
        assert_eq!(shown.lines[0].style, theme.dim, "and back");
    }

    /// The lines `row` renders to, as text.
    fn shown(row: &TranscriptRow) -> Vec<String> {
        Transcript::new()
            .render_row(row, &Theme::default(), Some("t"))
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// MOD-115 M3 MOD-83, D-16: a tool call names its kind in words (`execute` reads `run`) and
    /// how it stands as a glyph and a word, never `[ok]` or `[\u{2026}]`.
    #[test]
    fn a_tool_call_names_its_kind_and_its_state_as_a_mark() {
        let theme = Theme::default();
        let call = |kind: ToolKind, status: CallStatus| TranscriptRow::ToolCall {
            id: "call-1".to_owned(),
            title: "rm -rf build".to_owned(),
            kind,
            status,
        };
        for (status, text) in [
            (CallStatus::Running, "run rm -rf build  \u{25d0} running"),
            (CallStatus::Completed, "run rm -rf build  \u{25cf} done"),
            (
                CallStatus::Failed { reason: None },
                "run rm -rf build  \u{2717} failed",
            ),
            (
                CallStatus::Failed {
                    reason: Some(TerminalReason::Rejected),
                },
                "run rm -rf build  \u{2717} rejected",
            ),
            (
                CallStatus::Failed {
                    reason: Some(TerminalReason::Cancelled),
                },
                "run rm -rf build  \u{2298} cancelled",
            ),
        ] {
            assert_eq!(shown(&call(ToolKind::Execute, status)), [text]);
        }
        assert_eq!(
            shown(&call(ToolKind::SwitchMode, CallStatus::Completed)),
            ["switch mode rm -rf build  \u{25cf} done"],
            "no snake_case kind"
        );
        let lines = Transcript::new().render_row(
            &call(ToolKind::Read, CallStatus::Failed { reason: None }),
            &theme,
            None,
        );
        let mark = lines[0].spans.last().expect("the mark's word");
        assert_eq!(mark.style, theme.error, "a failed call reads as one");
    }

    /// MOD-115 M3 MOD-83: a plan entry's state is a glyph and a word, never `[in_progress]`.
    #[test]
    fn a_plan_entry_shows_its_state_as_a_mark() {
        use htui_agent::event::{PlanEntryPriority, PlanEntryStatus};
        let entry = |content: &str, status| PlanEntry {
            content: content.to_owned(),
            status,
            priority: PlanEntryPriority::High,
        };
        let plan = TranscriptRow::Plan {
            entries: vec![
                entry("read", PlanEntryStatus::Completed),
                entry("fix", PlanEntryStatus::InProgress),
                entry("test", PlanEntryStatus::Pending),
            ],
        };
        assert_eq!(
            shown(&plan),
            [
                "plan",
                "  \u{25cf} done  read",
                "  \u{25d0} in progress  fix",
                "  \u{25cb} pending  test",
            ]
        );
    }

    /// MOD-115 M3 MOD-83: a turn ends in words: an ordinary end says nothing more, any other
    /// reason is named, and no stop reason prints its snake_case value.
    #[test]
    fn a_turn_ends_in_words() {
        let done = |stop_reason| TranscriptRow::Done { stop_reason };
        assert_eq!(
            shown(&done(StopReason::EndTurn)),
            ["\u{2014} turn ended \u{2014}"]
        );
        assert_eq!(
            shown(&done(StopReason::MaxTokens)),
            ["\u{2014} turn ended: token limit reached \u{2014}"]
        );
        for reason in StopReason::ALL.iter() {
            let text = shown(&done(*reason)).concat();
            assert!(!text.contains('_'), "{text:?}");
        }
    }

    /// MOD-115 M3 MOD-83: a parked request counts its options in words (`1 option`, never
    /// `1 options`).
    #[test]
    fn a_parked_request_counts_its_options_in_words() {
        let option = |id: &str| PermissionOption {
            id: id.to_owned(),
            label: id.to_owned(),
            kind: PermissionOptionKind::AllowOnce,
        };
        let parked = |options: Vec<PermissionOption>| TranscriptRow::Permission {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: None,
            options,
            resolved: None,
        };
        assert_eq!(
            shown(&parked(vec![option("allow")])),
            ["permission  waiting on you (1 option)"]
        );
        assert_eq!(
            shown(&parked(vec![option("allow"), option("reject")])),
            ["permission  waiting on you (2 options)"]
        );
    }

    /// MOD-115 M3 MOD-83: an answered request names the chosen option by its label, never by
    /// the agent's own id (`allow_always`); an id no option carries is still shown as is.
    #[test]
    fn an_answered_request_names_the_option_by_its_label() {
        let answered = |option_id: &str| TranscriptRow::Permission {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: None,
            options: vec![PermissionOption {
                id: "allow_always".to_owned(),
                label: "Always Allow".to_owned(),
                kind: PermissionOptionKind::AllowAlways,
            }],
            resolved: Some(Resolution {
                option_id: Some(option_id.to_owned()),
                by: "user".to_owned(),
                denied: false,
            }),
        };
        assert_eq!(
            shown(&answered("allow_always")),
            ["permission  Always Allow (by user)"]
        );
        assert_eq!(
            shown(&answered("unknown")),
            ["permission  unknown (by user)"]
        );
    }

    /// MOD-115 M3 MOD-83: a row the tab does not interpret is named in words, never by the
    /// transport's own wire name (`available_commands_update`, `<unparsed>`, `system/init`).
    #[test]
    fn an_uninterpreted_update_is_named_in_words() {
        let other = |update: &str| TranscriptRow::Other {
            update: update.to_owned(),
        };
        assert_eq!(
            shown(&other("available_commands_update")),
            ["\u{b7} agent commands updated"]
        );
        assert_eq!(
            shown(&other(htui_agent::cli::UNPARSED)),
            ["\u{b7} unparsed agent output"]
        );
        assert_eq!(shown(&other("system/init")), ["\u{b7} system init"]);
        for update in [
            "available_commands_update",
            "config_option_update",
            "current_mode_update",
            "session_info_update",
            htui_agent::acp::MODEL_UNAVAILABLE,
            "unhandled_request",
            "unknown_session_message",
            htui_agent::cli::UNPARSED,
            "system/init",
            "_vendor.dev/some_ext",
            "",
        ] {
            let text = shown(&other(update)).concat();
            assert!(
                !text.contains(['_', '/', '<', '>']),
                "{update:?} rendered as {text:?}"
            );
            assert!(text.len() > "\u{b7} ".len(), "{update:?} rendered empty");
        }
    }

    /// MOD-115 M3 MOD-83: an edit proposal's state is a glyph and a word, never `[accepted]`.
    #[test]
    fn an_edit_proposal_shows_its_state_as_a_mark() {
        let proposal = |accepted| TranscriptRow::EditProposal {
            id: None,
            path: "src/a.rs".to_owned(),
            diff: String::new(),
            accepted,
        };
        assert_eq!(
            shown(&proposal(Some(true))),
            ["edit  src/a.rs  \u{25cf} accepted"]
        );
        assert_eq!(
            shown(&proposal(Some(false))),
            ["edit  src/a.rs  \u{2717} rejected"]
        );
        assert_eq!(
            shown(&proposal(None)),
            ["edit  src/a.rs  \u{26a0} waiting on you"]
        );
    }

    /// MOD-115 M3 MOD-85: the speaker label `you` is a title, not focus; a request nobody has
    /// answered needs a person (the warning role); an answered one is history (dim). Without
    /// colour the speaker and the warning are still bold.
    #[test]
    fn the_speaker_and_a_waiting_request_take_their_roles() {
        let permission = |resolved| TranscriptRow::Permission {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: None,
            options: Vec::new(),
            resolved,
        };
        for theme in [Theme::default(), Theme::monochrome()] {
            let transcript = Transcript::new();
            let you = transcript.render_row(
                &TranscriptRow::Prompt {
                    text: "hello".to_owned(),
                },
                &theme,
                None,
            );
            assert_eq!(you[0].spans[0].content, "you  ");
            assert_eq!(you[0].spans[0].style, theme.title);
            let waiting = transcript.render_row(&permission(None), &theme, None);
            assert_eq!(waiting[0].style, theme.warning);
            let answered = transcript.render_row(
                &permission(Some(Resolution {
                    option_id: Some("allow".to_owned()),
                    by: "user".to_owned(),
                    denied: false,
                })),
                &theme,
                None,
            );
            assert_eq!(answered[0].style, theme.dim);
        }
        let mono = Theme::monochrome();
        assert!(mono.title.add_modifier.contains(Modifier::BOLD));
        assert_eq!((mono.warning.fg, mono.title.fg), (None, None));
    }
}
