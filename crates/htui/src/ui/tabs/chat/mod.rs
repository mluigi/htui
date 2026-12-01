//! The Chat tab: a live conversation with an agent (`R-TUI-6`, MOD-2 milestone 3).
//!
//! The tab holds no store handle and no session (`R-NF-3`): it asks for a chat with
//! [`StoreRequest::ChatStart`], is answered with [`StoreReply::ChatAccepted`], and then receives
//! one [`StoreReply::Chat`] frame per recorded event until the session ends. Everything it renders
//! comes out of those frames, which are the recorder's **scrubbed** copies — the screen is never
//! less masked than the row (`R-SEC-3`).
//!
//! Since milestone 4 the tab has a second mode: a [`ReplayState`] holds one **past** step, opened
//! by a [`StoreReply::StepEvents`] the shell addressed here on the Runs pane's behalf (D39). It
//! is a read of persisted rows and nothing more — the rows are decoded into the same envelopes a
//! live session sends and rendered by the same [`Transcript`] (`R-HIS-2`, `R-TUI-6`), and while
//! it is open the tab sends nothing at all (D40). A live session underneath keeps receiving its
//! frames the whole time and is exactly where it was when `Esc` closes the replay.
//!
//! Since MOD-43 M2 a replay of a step another box is still running may be **followed**: the store
//! worker, which answered the `StepEvents`, sends the step's new rows as unasked
//! [`StoreReply::StepTail`] frames at that request's address until the step rests, and the replay
//! merges them in `seq` order. The replay still sends nothing: the follow is the worker's, and
//! `on_key_replay` still takes no [`Ctx`].
//!
//! Milestone 4 also let a chat start with the store unreachable, in which case its rows went to the
//! offline buffer instead of to Postgres, and the header said so (D42) from a writer label the
//! acceptance carried. Since MOD-25 an offline chat is refused before it starts and the buffer has
//! been removed; CLEAN-7 took the label off `StoreReply::ChatAccepted`.
//!
//! Since MOD-4 milestone 6 the tab also drives a **promoted graph step** (plan D165): the Runs
//! pane's `p` asks the shell to promote on this tab's behalf, the `Orch(Promoted)` reply names
//! the step, and the session the chat runtime binds to it answers at the same address. The header
//! then reads `promoted · <phase> · <resumed | handoff> · …`, and every command is keyed by the
//! step's own id as it is for any chat. `Esc Esc` ends the session and leaves the step promoted.
//!
//! Since MOD-115 M3 (D5) the tab draws one kit [`Pane`], titled by the session (or the replayed
//! step): the transcript's scrollbar runs on its right border beside the transcript's rows only,
//! the composer is its last inner row and the mode's hints sit on its bottom border.

pub mod composer;
pub mod permission;
pub mod transcript;

use std::collections::BTreeMap;

use htui_agent::driver::{AgentSessionRef, DriverCaps, PermissionAnswer};
use htui_agent::event::{DriverEnvelope, DriverEvent};
use htui_core::model::{AgentSummary, Scope, SessionEvent, StepId};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::{Ctx, Handled, RevealTarget};
use crate::keys::{Act, Context, Hint, HintSpec, KeyChord, Keys, Stack, is_plain, views};
use crate::run_worker::{OrchReply, Via};
use crate::store_worker::{ChatFrame, CoordinatorTarget, StoreReply, StoreRequest, TurnVia};
use crate::ui::cells::{self, cell_width};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::label::plural;
use crate::ui::kit::pane::{Focus, Pane};
use crate::ui::kit::text::{Tone, notice};
use crate::ui::shell::PaneId;
use crate::ui::tabs::registry::{Tab, TabId};
use composer::{Composer, ComposerOutcome};
use crossterm::event::KeyEvent;
use permission::PermissionStrip;
use transcript::{Transcript, TranscriptRow};

pub use composer::ComposerOutcome as ChatComposerOutcome;

/// What replaces a value the session does not have yet.
const NONE: &str = "\u{2014}";

/// How much of a [`StepId`] the replay header shows — the **last** eight hex digits, never the
/// first.
///
/// A `StepId` is a UUIDv7, so its head is a timestamp: two steps of one run share it, and the
/// demo fixture's ids share their first ten characters by construction. The tail is the part that
/// differs, which is the only part worth eight columns of a header that has to name *which* step
/// this is.
const STEP_TAIL: usize = 8;

/// The last line while a replay is open (`CHAT_REPLAY`): the three keys that do anything, and the
/// way out.
const REPLAY_HINT: HintSpec = &[
    Hint::One(Act::Back, "leave replay"),
    Hint::One(Act::ChatThoughts, "thoughts"),
    Hint::Pair(Act::ListDown, Act::ListUp, "scroll"),
];

/// The open composer's keys (`CAPTURE`): `field.submit` and `field.cancel` through the keys in
/// force (MOD-115 M2 RV1 H2, M3 MD-A).
const COMPOSE_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "send"),
    Hint::One(Act::FieldCancel, "leave"),
];

/// A parked permission request (`CHAT_LIVE`): the digits are `answer.option_*` (MOD-115 M2 D7).
const PARKED_HINT: HintSpec = &[
    Hint::Many(permission::ANSWERS, "answer"),
    Hint::One(Act::ChatCompose, "compose"),
    Hint::One(Act::ChatThoughts, "thoughts"),
];

/// A chat that has ended (`CHAT_LIVE`).
const ENDED_HINT: HintSpec = &[
    Hint::Text("this chat has ended"),
    Hint::One(Act::ChatCompose, "compose"),
    Hint::One(Act::ChatCoordinator, "coordinator"),
];

/// A live chat (`CHAT_LIVE`), before the doubled end key.
const LIVE_HINT: HintSpec = &[Hint::One(Act::ChatCompose, "compose")];

/// A live chat (`CHAT_LIVE`), after the doubled end key.
const LIVE_HINT_TAIL: HintSpec = &[
    Hint::One(Act::ChatThoughts, "thoughts"),
    Hint::Pair(Act::ListDown, Act::ListUp, "scroll"),
];

/// No chat yet (`CHAT_LIVE`).
const IDLE_HINT: HintSpec = &[
    Hint::One(Act::ChatCompose, "compose the first prompt"),
    Hint::One(Act::ChatNextAgent, "next agent"),
    Hint::One(Act::ChatCoordinator, "coordinator"),
];

/// The empty Chat when no agent is enabled, and its next step.
const NO_AGENT: &str = "no agent is registered on this box";
const NO_AGENT_NEXT: &str = "Settings \u{203a} Agents adds one";

/// The empty Chat with an agent to talk to.
const NO_CHAT: &str = "type a prompt to start a chat";

/// The empty Chat's next step: the compose key in force (`chat.compose` through `CHAT_LIVE`), or
/// where to bind one when it is unbound.
fn compose_next(keys: &Keys) -> String {
    keys.label(views::CHAT_LIVE, Act::ChatCompose).map_or_else(
        || "bind [chat] compose to write the first prompt".to_owned(),
        |key| format!("{key} composes the first prompt"),
    )
}

/// `StoreRequest::name` of a promotion (blueprint D209): its refusal is this tab's to show, since
/// the shell asked for it on the tab's behalf.
const PROMOTE_STEP: &str = crate::run_worker::ORCH_NAMES[5];

/// `StoreRequest::StepEvents`'s name, the one a failed replay read is answered under.
const STEP_EVENTS: &str = "step_events";

/// The live chat, once one has been accepted.
#[derive(Debug, Clone)]
pub struct ChatSessionState {
    /// The step every event is recorded against; the key for every later command.
    pub step_id: StepId,
    /// The agent-side session id, for a later `session/load`.
    pub session_ref: Option<AgentSessionRef>,
    /// What this transport can do.
    pub caps: DriverCaps,
    /// MOD-11 D18: the session answers permission requests through `htui`'s prompt port, whatever
    /// `caps` says.
    pub prompts: bool,
    /// How the session ended, once it has.
    pub ended: Option<htui_agent::event::StopReason>,
}

/// The rule line a coordinator conversation puts between two turns.
const NEXT_TURN: &str = "next turn";

/// The Chat tab's coordinator conversation (MOD-136 M3 D7): who it talks to and the turn on
/// screen. The tab holds one session, so entering the mode is declined while a plain chat is live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinatorView {
    /// Whom the next message goes to: the scope's, or the owner once a reply (or a reveal) named it.
    pub target: CoordinatorTarget,
    /// The display key, `api coordinator`; "coordinator" until the first reply names it.
    pub key: String,
    /// The turn on screen, streamed here or followed.
    pub step: Option<StepId>,
    /// Whether `step` is a turn another process hosts, read by `StepEvents` and its tail.
    pub following: bool,
}

/// The graph step the live chat drives, when it was opened by a promotion (MOD-4 plan D165)
/// rather than by a prompt: what the header names instead of the agent picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotedHeader {
    /// The promoted step, which the session records against.
    pub step: StepId,
    /// `run_step.phase_name`.
    pub phase: String,
    /// The step's agent.
    pub agent: String,
    /// The step's model.
    pub model: Option<String>,
    /// Whether the chat resumed the step's session or opened with the handoff prompt: what
    /// `Promoted` asked for, turned to `Handoff` by a `resume_failed` event (MOD-37 M5).
    pub via: Via,
}

/// A past step, reopened read-only (D40, `R-HIS-2`).
///
/// "Read-only" is a property of what the tab can **send**, not of what it draws greyed out: while
/// this is `Some` the whole key path is `ChatTab::on_key_replay`, which is handed the keys in force
/// and no [`Ctx`], and so cannot issue a request even by mistake. The live session underneath is
/// untouched and comes back exactly as it was when `Esc` closes this.
///
/// Since MOD-43 M2 (P10) a step another box is still running is **followed**: the store worker
/// sends its new rows as [`StoreReply::StepTail`] frames, unasked, and the replay merges them in
/// `seq` order. Following changes what the replay draws, never what it can send.
#[derive(Debug)]
pub struct ReplayState {
    /// The step whose log is on screen.
    pub step_id: StepId,
    /// Its rows, decoded and rendered through the live path (D37, `R-TUI-6`).
    pub transcript: Transcript,
    /// The reply carried `None`: this box has no rows for the step (D38). Distinct from a step
    /// that recorded nothing, which is a conversation that happened and said nothing. A tail
    /// that brings rows clears it (MOD-43 M2 P-FC 1): a running step simply had none yet.
    pub missing: bool,
    /// Every row on screen by `seq`, each decoded once (at open, or as its tail arrived), so a
    /// late row rebuilds the transcript without decoding the rest again (MOD-43 M2 P10).
    pub log: BTreeMap<i32, DriverEnvelope>,
    /// Whether the store worker still follows the step: `false` at open and after the follow's
    /// last frame.
    pub following: bool,
    /// MOD-47 M4 T6b: the open recorder row's text the live relay heard, ahead of its flush
    /// (D3). At most one per replay; never in [`ReplayState::log`].
    pub live_tail: Option<LiveTail>,
}

/// The pending text of a followed step's open recorder row (MOD-47 M4 D3), as the live relay
/// delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTail {
    /// The recorder's `next_seq` while the row is open.
    pub base_seq: i32,
    /// The `message_id` of the chunks, when the agent gave one.
    pub message_id: Option<String>,
    /// Whether the text is a thought.
    pub thought: bool,
    /// The scrubbed stable prefix received so far.
    pub text: String,
}

impl ReplayState {
    /// A replay of `events`, as a [`StoreReply::StepEvents`] opens it: not yet followed.
    fn open(step_id: StepId, events: Option<&[SessionEvent]>) -> Self {
        let log: BTreeMap<i32, DriverEnvelope> = events
            .unwrap_or_default()
            .iter()
            .map(|row| (row.seq, htui_agent::replay::envelope_or_other(row)))
            .collect();
        let mut transcript = Transcript::new();
        transcript.rebuild(log.values());
        Self {
            step_id,
            transcript,
            missing: events.is_none(),
            log,
            following: false,
            live_tail: None,
        }
    }

    /// Puts the pending tail on the transcript.
    fn sync_tail(&mut self) {
        let tail = self
            .live_tail
            .as_ref()
            .map(|tail| (tail.text.as_str(), tail.thought));
        self.transcript.set_live_tail(tail);
    }

    /// Applies one [`StoreReply::StepLive`] delta by D3's rules (MOD-47 M4 T6b): ignored unless
    /// the step is followed, stale when its `base_seq` is at or below a `seq` the log holds.
    /// Same `base_seq`: `offset == len` appends, `offset < len` truncates then appends,
    /// `offset > len` drops the tail. A higher `base_seq` with `offset == 0` replaces it, a
    /// lower one is old news. With no tail, only `offset == 0` starts one. Sends nothing, reads
    /// nothing (D40).
    pub fn apply_live(&mut self, delta: &htui_core::model::LiveDelta) {
        if !self.following || delta.step_id != self.step_id {
            return;
        }
        if self
            .log
            .keys()
            .next_back()
            .is_some_and(|held| delta.base_seq <= *held)
        {
            return;
        }
        let offset = delta.offset as usize;
        let fresh = || LiveTail {
            base_seq: delta.base_seq,
            message_id: delta.message_id.clone(),
            thought: delta.thought,
            text: delta.text.clone(),
        };
        match self.live_tail.as_mut() {
            Some(tail) if tail.base_seq == delta.base_seq => {
                if offset <= tail.text.len() && tail.text.is_char_boundary(offset) {
                    tail.text.truncate(offset);
                    tail.text.push_str(&delta.text);
                    tail.message_id.clone_from(&delta.message_id);
                    tail.thought = delta.thought;
                } else {
                    // A gap, or a cut inside a character: nothing to trust until a reset.
                    self.live_tail = None;
                }
            }
            Some(tail) if delta.base_seq < tail.base_seq => return,
            Some(_) | None if offset == 0 => self.live_tail = Some(fresh()),
            Some(_) | None => self.live_tail = None,
        }
        self.sync_tail();
    }

    /// Merges one [`StoreReply::StepTail`] of this step (MOD-43 M2 P10).
    ///
    /// A `seq` already held is dropped. When every new row lands above the highest held, each
    /// goes through [`Transcript::apply`], the live path; a row below it (a gap filled late)
    /// rebuilds the transcript from the whole log instead, which keeps the reader's folding and
    /// scroll. Only the new rows are decoded, and nothing is read or sent (`R-NF-3`, D40).
    ///
    /// A live tail clears `missing`, rows or none (MOD-43 M2 P-FC 1, R1b): the worker read the
    /// step's `run_step` row, so a running step with no rows yet recorded nothing, and is not
    /// "not on this box". The last frame of a follow (`live: false`) proves nothing of the kind:
    /// its step may be gone.
    fn merge(&mut self, rows: &[SessionEvent], live: bool) {
        if live {
            self.missing = false;
        }
        let highest = self.log.keys().next_back().copied();
        let mut fresh: Vec<&SessionEvent> = rows
            .iter()
            .filter(|row| !self.log.contains_key(&row.seq))
            .collect();
        fresh.sort_by_key(|row| row.seq);
        fresh.dedup_by_key(|row| row.seq);
        if let Some(lowest) = fresh.first().map(|row| row.seq) {
            self.missing = false;
            let in_order = highest.is_none_or(|highest| lowest > highest);
            for row in fresh {
                let envelope = htui_agent::replay::envelope_or_other(row);
                if in_order {
                    self.transcript.apply(&envelope);
                }
                self.log.insert(row.seq, envelope);
            }
            if !in_order {
                self.transcript.rebuild(self.log.values());
            }
        }
        self.following = live;
        // The row the tail was the start of has flushed, or the follow ended: rows are the record.
        let flushed = self.live_tail.as_ref().is_some_and(|tail| {
            self.log
                .keys()
                .next_back()
                .is_some_and(|held| *held >= tail.base_seq)
        });
        if !live || flushed {
            self.live_tail = None;
        }
        self.sync_tail();
    }
}

/// The one line a replay shows instead of a transcript, or `None` when it has rows to show.
///
/// The two messages are two different facts and must not read as one (D38): a step this box never
/// synced is *unknown*, and rendering it as an empty conversation is the one reading `R-HIS-1`
/// forbids.
fn replay_body(replay: &ReplayState) -> Option<&'static str> {
    if replay.missing {
        Some("this step is not on this box")
    } else if replay.transcript.is_empty() && replay.live_tail.is_none() {
        Some("this step recorded nothing")
    } else {
        None
    }
}

/// The tab.
#[derive(Debug)]
pub struct ChatTab {
    /// The registry, enabled rows only, in name order.
    agents: Vec<AgentSummary>,
    /// Which agent `a` has landed on.
    agent_index: usize,
    /// The live session, or `None` before the first prompt.
    session: Option<ChatSessionState>,
    /// A start that has been asked for and not yet answered.
    pending_start: bool,
    /// The promoted step whose `ChatFollow` this tab has already sent, when its `Promoted` reply
    /// asked for it (T7). The first acceptance of that step then sends none: a second follow
    /// would supersede the first in the shell's staleness index and reopen the window.
    followed: Option<StepId>,
    transcript: Transcript,
    composer: Composer,
    /// `Esc` once arms the cancel; `Esc` again ends the session. Any other key disarms it, so an
    /// `Esc` typed to leave the composer cannot end a conversation by itself.
    ///
    /// Opening a replay disarms it too. The pair is a sequence over the *live* view, and the `Esc`
    /// that leaves a replay is navigation: reading it as the second half would end the
    /// conversation the user opened the replay over, which is the one thing `Esc Esc` exists to
    /// make deliberate.
    cancel_armed: bool,
    /// The last refusal, shown in place of the transcript.
    refusal: Option<String>,
    /// A past step open over the top of all of it, or `None` for the live view (D40).
    replay: Option<ReplayState>,
    /// The promoted step the chat drives, or `None` for a chat the tab started itself (D165).
    promoted: Option<PromotedHeader>,
    /// The coordinator conversation the tab is in, or `None` for an agent chat (D7).
    coordinator: Option<CoordinatorView>,
    /// The `seq` of every row of a followed coordinator turn already on screen.
    followed_seqs: std::collections::BTreeSet<i32>,
}

impl Default for ChatTab {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatTab {
    /// Identity of the Chat tab.
    pub const ID: TabId = TabId("chat");

    /// A tab with no session and no agents read yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            agents: Vec::new(),
            agent_index: 0,
            session: None,
            pending_start: false,
            followed: None,
            transcript: Transcript::new(),
            composer: Composer::default(),
            cancel_armed: false,
            refusal: None,
            replay: None,
            coordinator: None,
            followed_seqs: std::collections::BTreeSet::new(),
            promoted: None,
        }
    }

    /// The agent a new chat would talk to.
    #[must_use]
    pub fn agent(&self) -> Option<&AgentSummary> {
        self.agents.get(self.agent_index)
    }

    /// The live session, for assertions.
    #[must_use]
    pub const fn session(&self) -> Option<&ChatSessionState> {
        self.session.as_ref()
    }

    /// The past step on screen, for assertions.
    #[must_use]
    pub const fn replay(&self) -> Option<&ReplayState> {
        self.replay.as_ref()
    }

    /// The coordinator conversation the tab is in (MOD-136 M3 D7), for assertions.
    #[must_use]
    pub const fn coordinator(&self) -> Option<&CoordinatorView> {
        self.coordinator.as_ref()
    }

    /// The promoted step the chat drives, for assertions.
    #[must_use]
    pub const fn promoted(&self) -> Option<&PromotedHeader> {
        self.promoted.as_ref()
    }

    /// Every key while a replay is open — the whole of D40's read-only guarantee.
    ///
    /// It takes the keys in force and no [`Ctx`], which is the point: a mode that *cannot* reach
    /// the request sink is one a reviewer can check by looking at this signature, rather than by
    /// trusting that no arm below grew a `ctx.request` later. A key resolves through
    /// [`views::CHAT_REPLAY`] first: `common.back` (`Esc`) leaves, and the transcript's acts
    /// scroll and fold exactly as they do live. A key none of them took that the live tab would
    /// act on (`i`, `Enter`, a digit, `a`) is consumed and does nothing, because a finished step
    /// takes no prompt and answers no permission request (D41): the chords `CHAT_LIVE` binds to a
    /// `[chat]` or `[answer]` row, so `alt-2` still reaches the shell. Anything else is the shell's
    /// (`q`, `Tab`, `?`).
    /// Resolving first lets a key file give the replay's own acts one of those keys
    /// (`[common] back = ["i"]`, M5 R1 M1); under the defaults none of them has one.
    ///
    /// The digits are *consumed* rather than passed on for the same reason the live tab consumes
    /// them: a `2` typed at a permission row must not fall through to the global tab-select
    /// binding and move the user off the conversation they are reading. The swallowed keys are
    /// what `CHAT_LIVE` binds to a `[chat]` or `[answer]` row (MOD-115 M2 D7), so they follow a
    /// rebind.
    fn on_key_replay(&mut self, key: KeyEvent, keys: &Keys) -> Handled {
        let handled = match keys
            .actions(views::CHAT_REPLAY, KeyChord::from_event(key))
            .first()
            .copied()
        {
            Some(Act::Back) => {
                // Nothing else is touched: the session, its transcript and the composer's text
                // are all exactly as replay found them. The cancel is disarmed rather than
                // restored, and deliberately so - it was disarmed when the replay opened,
                // precisely so that *this* key cannot be the second half of an `Esc Esc` that
                // ends the live chat.
                self.replay = None;
                return Handled::Consumed;
            }
            // A global act (the tab select on a digit) is no transcript act: `Pass` here.
            Some(act) => self
                .replay
                .as_mut()
                .map_or(Handled::Pass, |replay| replay.transcript.on_act(act)),
            None => Handled::Pass,
        };
        // MOD-115 M2 D7: what the live tab would do with the chord (a `[chat]` or `[answer]` row
        // through `CHAT_LIVE`: the digits, `i`, `a`, `Enter` by default) is swallowed, derived
        // from the keys in force rather than listed.
        if handled == Handled::Pass
            && keys
                .actions(views::CHAT_LIVE, KeyChord::from_event(key))
                .iter()
                .any(|act| {
                    act.spec()
                        .is_some_and(|spec| matches!(spec.context, Context::Chat | Context::Answer))
                })
        {
            return Handled::Consumed;
        }
        handled
    }

    /// The replay header, the pane's title while a replay is open: which step is on screen, how
    /// much of it there is, and that it is over. The key that leaves it is the bottom border's
    /// (`REPLAY_HINT`, MOD-115 M3 D5), so the title names none.
    fn replay_header(replay: &ReplayState) -> String {
        let id = replay.step_id.to_string();
        let step = id.get(id.len().saturating_sub(STEP_TAIL)..).unwrap_or(&id);
        // MOD-43 M2 P10: a step another box still runs says so in place of `read-only`; the
        // replay stays read-only all the same (D40).
        let mode = if replay.following {
            "following"
        } else {
            "read-only"
        };
        format!(
            "replay · step …{step} · {} · {mode}",
            plural(replay.transcript.len(), "row", "rows")
        )
    }

    /// The current mode's stack, which [`Tab::key_stack`] reports and the hints label through.
    fn stack(&self) -> Stack<'static> {
        if self.replay.is_some() {
            views::CHAT_REPLAY
        } else if self.composer.is_active() {
            views::CAPTURE
        } else {
            views::CHAT_LIVE
        }
    }

    /// Whether an agent chat (not a coordinator conversation) is starting or live: the tab holds
    /// one session, so the coordinator mode is not entered over it.
    fn agent_chat_is_live(&self) -> bool {
        self.coordinator.is_none()
            && (self.pending_start
                || self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.ended.is_none()))
    }

    /// Whether a turn of this tab's coordinator conversation is streaming here.
    fn turn_is_live(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.ended.is_none())
    }

    /// Clears whatever conversation is on screen, for the next one to start on a clean tab.
    fn clear_conversation(&mut self) {
        self.transcript = Transcript::new();
        self.session = None;
        self.promoted = None;
        self.pending_start = false;
        self.followed = None;
        self.cancel_armed = false;
        self.replay = None;
        self.followed_seqs.clear();
    }

    /// Enters the coordinator mode for `target` over a clean tab and opens the composer (D7).
    fn enter_coordinator(&mut self, target: CoordinatorTarget, key: String) {
        self.clear_conversation();
        self.coordinator = Some(CoordinatorView {
            target,
            key,
            step: None,
            following: false,
        });
        self.composer.enter();
    }

    /// Puts the rule that tells a coordinator's next turn from the one above it.
    fn rule_between_turns(&mut self) {
        if self.transcript.is_empty() {
            return;
        }
        self.transcript.apply(&DriverEnvelope {
            event: DriverEvent::Other(htui_agent::event::OtherEvent {
                update: NEXT_TURN.to_owned(),
                body: serde_json::Value::Null,
            }),
            raw: None,
            at: chrono::Utc::now(),
        });
    }

    /// Whether the coordinator mode is following `step`'s rows from the store.
    fn follows(&self, step: StepId) -> bool {
        self.coordinator
            .as_ref()
            .is_some_and(|view| view.following && view.step == Some(step))
    }

    /// Appends the rows of a followed coordinator turn not yet on screen, in `seq` order.
    fn apply_followed(&mut self, rows: &[SessionEvent]) {
        let mut fresh: Vec<&SessionEvent> = rows
            .iter()
            .filter(|row| !self.followed_seqs.contains(&row.seq))
            .collect();
        fresh.sort_by_key(|row| row.seq);
        for row in fresh {
            if self.followed_seqs.insert(row.seq) {
                self.transcript
                    .apply(&htui_agent::replay::envelope_or_other(row));
            }
        }
    }

    /// Sends what the composer submitted: the first text starts a chat, later ones are follow-ups.
    fn submit(&mut self, text: String, ctx: &mut Ctx<'_>) {
        // A coordinator conversation: a message always opens a turn (R-TUI-6), so every submit is
        // one `CoordinatorSend`, whether a turn is live, ended or followed from elsewhere.
        if let Some(view) = &self.coordinator {
            self.refusal = None;
            ctx.request(StoreRequest::CoordinatorSend {
                target: view.target,
                text,
            });
            return;
        }
        // A session that has **ended** is history: its step accepts no more turns, so the next
        // prompt opens a new chat rather than being refused by a step nobody is listening on.
        let live = self
            .session
            .as_ref()
            .filter(|session| session.ended.is_none());
        match live {
            Some(session) => ctx.request(StoreRequest::ChatSend {
                step_id: session.step_id,
                text,
            }),
            None => {
                let started = self
                    .agent()
                    .map(|summary| summary.agent.id)
                    .zip(ctx.projects.first().map(|project| project.project_id));
                let Some((agent_id, project_id)) = started else {
                    self.refusal = Some("no agent and project to chat in".to_owned());
                    return;
                };
                self.pending_start = true;
                self.refusal = None;
                // The transcript of the finished chat stays on screen until the new one is
                // accepted, which is when it is replaced (`on_reply`).
                ctx.request(StoreRequest::ChatStart {
                    project_id,
                    agent_id,
                    model: None,
                    prompt: text,
                });
            }
        }
    }

    /// Answers the parked request with the option a digit picked.
    fn answer(&mut self, digit: char, ctx: &mut Ctx<'_>) -> Handled {
        let (Some(session), Some(row)) = (self.session.as_ref(), self.transcript.parked()) else {
            return Handled::Pass;
        };
        let TranscriptRow::Permission { request_id, .. } = row else {
            return Handled::Pass;
        };
        let Some(option) = PermissionStrip::pick(row, digit) else {
            return Handled::Pass;
        };
        // A coordinator's request is answered by the host, which finds the store's row of the
        // step's one open request: a chat frame does not carry the store's id (S8, claim 19).
        if let Some(view) = &self.coordinator {
            if let CoordinatorTarget::Owner(owner) = view.target {
                ctx.request(StoreRequest::CoordinatorAnswer {
                    owner,
                    step_id: session.step_id,
                    option_id: option.id,
                });
                return Handled::Consumed;
            }
            return Handled::Pass;
        }
        ctx.request(StoreRequest::ChatAnswer {
            step_id: session.step_id,
            request_id: request_id.clone(),
            answer: PermissionAnswer::Selected(option.id),
        });
        Handled::Consumed
    }

    /// The header, the pane's title (MOD-115 M3 D5): who is talking, about which project, in
    /// which session — `<agent> · <model> · <project> · session <ref>`.
    ///
    /// A promoted step's chat names the step instead (D165): `promoted · <phase> · <resumed |
    /// handoff> · <agent> · <model> · session <ref>`. Either is fitted to `width`, the title's
    /// room, so the pane never clips it ([`fit_header`]).
    fn header(&self, ctx: &Ctx<'_>, width: u16) -> String {
        let session = self
            .session
            .as_ref()
            .and_then(|state| state.session_ref.as_ref())
            .map_or(NONE.to_owned(), |reference| reference.as_str().to_owned());
        let (lead, middle) = match (&self.coordinator, &self.promoted) {
            // The coordinator's agent and model are the project's setting, which the tab does not
            // read: the header names what it knows (D7).
            (Some(view), _) => (view.key.clone(), String::new()),
            (None, Some(promoted)) => {
                let via = match promoted.via {
                    Via::Resumed => "resumed",
                    Via::Handoff => "handoff",
                };
                let model = promoted.model.as_deref().unwrap_or("default");
                (
                    format!("promoted · {}", promoted.phase),
                    format!(" · {via} · {} · {model}", promoted.agent),
                )
            }
            (None, None) => {
                let agent = self
                    .agent()
                    .map_or(NONE.to_owned(), |summary| summary.agent.name.clone());
                let model = self
                    .agent()
                    .and_then(|summary| summary.agent.default_model.clone())
                    .unwrap_or_else(|| "default".to_owned());
                let project = ctx
                    .projects
                    .first()
                    .map_or(NONE.to_owned(), |project| project.name.clone());
                (agent, format!(" · {model} · {project}"))
            }
        };
        fit_header(&lead, &middle, &session, usize::from(width))
    }

    /// The line naming what this transport cannot do, or `None` when it can do everything.
    ///
    /// `DriverCaps` is authoritative and `agent.transport` is not (§4.3): the banner is computed
    /// from what the driver answered, so a degraded CLI session says so without the tab knowing
    /// what a CLI session is.
    ///
    /// MOD-11 D18: a session with `htui`'s prompt port announces and answers permission requests
    /// although its caps stay the row's (all-false for a CLI row, which the interlock reads), so it
    /// is not bannered as unable to.
    fn caps_banner(&self) -> Option<String> {
        // A coordinator turn's capabilities are the host's: nothing here for the tab to say.
        if self.coordinator.is_some() {
            return None;
        }
        let state = self.session.as_ref()?;
        let caps = state.caps;
        let mut missing: Vec<&str> = Vec::new();
        if !caps.permission_requests && !state.prompts {
            missing.push("permission requests");
        }
        if !caps.edit_proposals {
            missing.push("edit proposals");
        }
        if !caps.plans {
            missing.push("plans");
        }
        (!missing.is_empty()).then(|| format!("this agent cannot: {}", missing.join(", ")))
    }

    /// The Chat's keys for the shell's hint row (MOD-67 M6 T2), each labelled through the current
    /// mode's stack (MOD-67 M5 D9), so a rebound key shows its new chord.
    ///
    /// A refusal takes this line while there is a live conversation to keep on screen, and is
    /// cleared by the next key or the next frame.
    fn hint_text(&self, keys: &Keys) -> String {
        let stack = self.stack();
        // A replay offers three keys and no refusal can apply to it: nothing it can do fails.
        if self.replay.is_some() {
            return keys.hint(stack, REPLAY_HINT);
        }
        if let Some(refusal) = &self.refusal
            && self.session.is_some()
        {
            return refusal.clone();
        }
        if self.composer.is_active() {
            return keys.hint(stack, COMPOSE_HINT);
        }
        if self.cancel_armed {
            // MOD-67 M6 D4: the end key in force, as the live hint doubles it. Only `ChatEnd`
            // arms, so it is bound whenever this shows; unbound, the line is empty.
            return keys
                .label(stack, Act::ChatEnd)
                .map(|end| format!("{end} again ends this chat"))
                .unwrap_or_default();
        }
        if self.transcript.parked().is_some() {
            return keys.hint(stack, PARKED_HINT);
        }
        match &self.session {
            Some(state) if state.ended.is_some() => keys.hint(stack, ENDED_HINT),
            // The end key is pressed twice, which no `Hint` element spells: its label is doubled
            // by hand, and an unbound end drops out like any element.
            Some(_) => [
                keys.hint(stack, LIVE_HINT),
                keys.label(stack, Act::ChatEnd)
                    .map(|label| format!("{label} {label} end"))
                    .unwrap_or_default(),
                keys.hint(stack, LIVE_HINT_TAIL),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · "),
            None => keys.hint(stack, IDLE_HINT),
        }
    }
}

impl Tab for ChatTab {
    fn id(&self) -> TabId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Chat"
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        // Unscoped, like the Settings section that lists the same rows: `agent` is a global table.
        vec![StoreRequest::Agents]
    }

    /// MOD-136 S9: a coordinator row's reveal (the shell has focused this tab). M3 binds it to
    /// the conversation (D7): the tab enters the coordinator mode for the row's owner and opens
    /// the composer, sending nothing until a message is submitted. An agent chat that is live is
    /// not replaced: the tab says so. Any other target is not this tab's.
    fn reveal(&mut self, target: &RevealTarget, _ctx: &mut Ctx<'_>) -> bool {
        let RevealTarget::Coordinator { owner, key, .. } = target else {
            return false;
        };
        if self.agent_chat_is_live() {
            self.refusal = Some(format!(
                "{key}: end this chat first: the tab holds one conversation"
            ));
            return true;
        }
        let target = CoordinatorTarget::Owner(*owner);
        if self
            .coordinator
            .as_ref()
            .is_some_and(|view| view.target == target)
        {
            self.refusal = None;
            self.replay = None;
            self.composer.enter();
        } else {
            self.enter_coordinator(target, key.clone());
        }
        true
    }

    fn on_scope_change(&mut self, _scope: &Scope) {
        // A live session belongs to the project it started in and is **not** dropped by a scope
        // change: the process is still running, and abandoning the handle would orphan it. The
        // header keeps naming the new scope's first project, which is where the *next* chat goes.
    }

    /// The stack of the Chat's current mode (MOD-67 M5 D4, PA-4): the replay's while one is open,
    /// `CAPTURE` while the composer is, else the live view's (idle, live, parked or ended: one key
    /// set, the agent cycle declined once a session exists, the answers ahead of it).
    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    /// The live view's stack, whatever mode the chat is in (MOD-115 review): what the about panel
    /// labels the tab's actions through, so an open composer does not blank them.
    fn browse_stack(&self) -> Stack<'static> {
        views::CHAT_LIVE
    }

    /// The current mode's keys (MOD-67 M6 T2): `hint_text`, in `theme.dim`. The pane draws them
    /// on its bottom border itself (MOD-115 M3 D5); the shell reads them for the activity
    /// placeholder only (C2).
    fn key_hint(&self, _width: u16, ctx: &Ctx<'_>) -> Option<Line<'static>> {
        let hint = self.hint_text(ctx.keys());
        key_line(hint, ctx.theme)
    }

    /// Each mode resolves through its stack (MOD-67 M5 D4, D5): the open composer reads its
    /// canonical events (the shell's `[field]` translation, MOD-115 M2 D7), a parked request
    /// answers on `answer.option_*` through `CHAT_LIVE`, and the replay's swallow takes what the
    /// replay's own acts left (M5 R1 M1) of the live tab's `[chat]` and `[answer]` chords.
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        // A refusal is transient: it says what the last key could not do, and the next one clears
        // it whatever it was.
        self.refusal = None;
        // The delivered (canonical) chord is the composer's, so a `[field]` chord the shell
        // translated (`field.cancel = "ctrl-o"` into `Esc`) is never passed as a CONTROL chord;
        // the live view's own acts resolve from the chord pressed (MOD-115 M3 MD-A).
        let chord = KeyChord::from_event(key);
        let pressed = ctx.pressed(&key);
        // Before the composer, before the digits, before anything that could send: a replay is a
        // mode with no command path at all (D40), and `on_key_replay` is handed no `ctx` to prove
        // it. An open composer underneath keeps its text — it simply cannot be typed into until
        // `Esc` puts the live view back.
        if self.replay.is_some() {
            return self.on_key_replay(key, ctx.keys());
        }
        // The composer owns every key while it is open, so the tab's own single letters stay
        // single letters everywhere else; but it is offered only what `CAPTURE` does not pass. A
        // chord or a function key is the shell's (`Ctrl+F`, `Ctrl+C`, `F1`), never composer text:
        // every other text widget passes it the same way (`TextField::on_key`, MOD-64 F7).
        if self.composer.is_active() {
            if views::CAPTURE.passes(chord) {
                return Handled::Pass;
            }
            if let ComposerOutcome::Submit(text) = self.composer.on_key(key) {
                self.submit(text, ctx);
            }
            // Every other outcome is consumed too: an open composer answers `Pass` for nothing,
            // and were it to, the key must still not reach the live view below (M5 R1 L3).
            return Handled::Consumed;
        }

        // A digit answers the parked request, and **every** digit is consumed while one is
        // waiting: a `4` with three options on screen must not fall through to the global
        // tab-select binding and move the user off the conversation the agent is blocked on.
        // MOD-115 M2 D7: the answers are `answer.option_*` rows (the digits by default).
        if let Some(index) = ctx
            .keys()
            .actions(views::CHAT_LIVE, pressed)
            .first()
            .and_then(|act| act.answer_index())
            && let Some(digit) = u32::try_from(index + 1)
                .ok()
                .and_then(|n| char::from_digit(n, 10))
            && self.transcript.parked().is_some()
        {
            self.answer(digit, ctx);
            self.cancel_armed = false;
            return Handled::Consumed;
        }

        let first = ctx
            .keys()
            .actions(views::CHAT_LIVE, pressed)
            .first()
            .copied();
        let handled = match first {
            Some(Act::ChatCompose) => {
                self.composer.enter();
                Handled::Consumed
            }
            // MOD-136 M3 D7: the scope's coordinator. An agent chat that is live keeps the tab.
            Some(Act::ChatCoordinator) => {
                if self.coordinator.is_some() {
                    self.composer.enter();
                } else if self.agent_chat_is_live() {
                    self.refusal =
                        Some("end this chat first: the tab holds one conversation".to_owned());
                } else {
                    let project = match ctx.scope.project_ids.as_slice() {
                        [only] => Some(*only),
                        _ => None,
                    };
                    self.enter_coordinator(
                        CoordinatorTarget::Scope {
                            workspace: ctx.scope.workspace_id,
                            project,
                        },
                        "coordinator".to_owned(),
                    );
                }
                Handled::Consumed
            }
            // The agent cycle leaves the coordinator mode once no turn of it is streaming (one
            // session per tab).
            Some(Act::ChatNextAgent) if self.coordinator.is_some() && !self.turn_is_live() => {
                self.coordinator = None;
                self.clear_conversation();
                if !self.agents.is_empty() {
                    self.agent_index = (self.agent_index + 1) % self.agents.len();
                }
                Handled::Consumed
            }
            // Declined with a session or no agent: `chat.next_agent` is no transcript act, so the
            // arm below passes it.
            Some(Act::ChatNextAgent) if self.session.is_none() && !self.agents.is_empty() => {
                self.agent_index = (self.agent_index + 1) % self.agents.len();
                Handled::Consumed
            }
            Some(Act::ChatEnd) => {
                match (self.cancel_armed, self.session.as_ref()) {
                    (true, Some(session)) => {
                        ctx.request(StoreRequest::ChatCancel {
                            step_id: session.step_id,
                        });
                        self.cancel_armed = false;
                    }
                    (false, Some(_)) => {
                        self.cancel_armed = true;
                        return Handled::Consumed;
                    }
                    _ => {}
                }
                Handled::Consumed
            }
            Some(act) => self.transcript.on_act(act),
            None => Handled::Pass,
        };
        // Any key but the end disarms it; a chord never did (the old guard returned before
        // this), so a rebound `[chat] end = "ctrl-e"` still arms on `ctrl-e`.
        if first != Some(Act::ChatEnd) && is_plain(&key) {
            self.cancel_armed = false;
        }
        handled
    }

    /// MOD-22 review M-1: a bracketed paste into the open composer. A replay has no command path
    /// and a closed composer takes nothing, so both drop it.
    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        if self.replay.is_some() || !self.composer.on_paste(text) {
            return Handled::Pass;
        }
        self.refusal = None;
        Handled::Consumed
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Agents(agents) => {
                self.agents = agents
                    .iter()
                    .filter(|summary| summary.agent.enabled)
                    .cloned()
                    .collect();
                self.agent_index = self.agent_index.min(self.agents.len().saturating_sub(1));
            }
            StoreReply::ChatAccepted {
                step_id,
                session_ref,
                caps,
                prompts,
            } => {
                self.pending_start = false;
                self.refusal = None;
                // Blueprint D185: a promotion's chat streams at the promotion's address, an `Orch`
                // one, and the next `Orch` request from this tab (a refused second promotion)
                // would make every frame after it stale. Its frames follow this tab to a chat
                // request's address instead, which nothing else it sends supersedes.
                //
                // The follow went out when the promotion answered (T7), so that no frame can
                // arrive between the two; only an acceptance sent again by a refused promotion
                // (D185) follows here.
                if self.promoted.is_some() && self.followed != Some(*step_id) {
                    ctx.request(StoreRequest::ChatFollow { step_id: *step_id });
                }
                self.followed = None;
                // An agent chat is the tab's one conversation now.
                self.coordinator = None;
                // A chat the tab started itself, after a promoted one has ended, is not the
                // promoted step's: its header goes back to naming the agent picker.
                if self
                    .promoted
                    .as_ref()
                    .is_some_and(|promoted| promoted.step != *step_id)
                {
                    self.promoted = None;
                }
                self.session = Some(ChatSessionState {
                    step_id: *step_id,
                    session_ref: session_ref.clone(),
                    caps: *caps,
                    prompts: *prompts,
                    ended: None,
                });
            }
            // MOD-136 M3 D7: a message reached a coordinator turn. The owner the host resolved is what
            // the conversation names from now on. An opened turn streams here (its frames follow at
            // this request's address); a follow-up of a turn this tab streams moves the frames to
            // this request's address (`ChatFollow`, a later `coordinator_send` would make the old
            // address stale), and one of a turn hosted elsewhere is read from the store (MOD-43).
            StoreReply::CoordinatorTurn {
                owner,
                key,
                step,
                via,
                ..
            } => {
                self.refusal = None;
                self.cancel_armed = false;
                let streamed = self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.step_id == *step && session.ended.is_none());
                let (target, following) = (CoordinatorTarget::Owner(*owner), self.follows(*step));
                let view = self.coordinator.get_or_insert_with(|| CoordinatorView {
                    target,
                    key: key.clone(),
                    step: None,
                    following: false,
                });
                view.target = target;
                view.key.clone_from(key);
                match via {
                    TurnVia::Opened => {
                        view.step = Some(*step);
                        view.following = false;
                        self.followed_seqs.clear();
                        self.rule_between_turns();
                        self.session = Some(ChatSessionState {
                            step_id: *step,
                            session_ref: None,
                            caps: DriverCaps::default(),
                            prompts: true,
                            ended: None,
                        });
                    }
                    TurnVia::FollowUp if streamed => {
                        ctx.request(StoreRequest::ChatFollow { step_id: *step });
                    }
                    TurnVia::FollowUp if following => {}
                    TurnVia::FollowUp => {
                        view.step = Some(*step);
                        view.following = true;
                        self.followed_seqs.clear();
                        self.session = None;
                        self.rule_between_turns();
                        ctx.request(StoreRequest::StepEvents(*step));
                    }
                }
            }
            // A followed coordinator turn is rendered in the live view, not as a replay: the
            // composer stays usable (each submit is a `CoordinatorSend`).
            StoreReply::StepEvents { step_id, events } if self.follows(*step_id) => {
                self.apply_followed(events.as_deref().unwrap_or_default());
            }
            StoreReply::StepTail {
                step_id,
                events,
                live,
            } if self.follows(*step_id) => {
                self.apply_followed(events);
                if !*live && let Some(view) = self.coordinator.as_mut() {
                    view.following = false;
                }
            }
            // The reply is addressed to this tab even though the Runs pane pressed the key
            // (D39): the shell stamped the request with the Chat tab's origin, so replay arrives
            // through the ordinary read path and the tab needs no store handle for it (`R-NF-3`).
            // Decoding runs here, on the UI task — it is serde over rows the reply already
            // carries, with no I/O.
            StoreReply::StepEvents { step_id, events } => {
                // An `Esc` armed before the replay opened is not the first half of the pair that
                // leaves it: disarming here is what stops the *next* `Esc` after the replay closes
                // from cancelling the live chat outright.
                self.cancel_armed = false;
                self.replay = Some(ReplayState::open(*step_id, events.as_deref()));
            }
            // MOD-43 M2 P10: a followed step's new rows, for the replay of that step only. The
            // merge decodes the new rows and does no I/O, and it sends nothing (D40).
            StoreReply::StepTail {
                step_id,
                events,
                live,
            } => {
                if let Some(replay) = self
                    .replay
                    .as_mut()
                    .filter(|replay| replay.step_id == *step_id)
                {
                    replay.merge(events, *live);
                }
            }
            // MOD-47 M4 T6b: text the live relay heard for the followed step's open row, for the
            // replay of that step only. Droppable; nothing is read or sent (D40).
            StoreReply::StepLive { step_id, delta } => {
                if let Some(replay) = self
                    .replay
                    .as_mut()
                    .filter(|replay| replay.step_id == *step_id)
                {
                    replay.apply_live(delta);
                }
            }
            StoreReply::Chat(ChatFrame::Event(envelope)) => {
                self.transcript.apply(envelope);
                // MOD-37 M5 (ANA-27 T5): the resume failed and the chat fell back to the handoff
                // prompt, so the header stops saying `resumed`. `via` was set by `Promoted` before
                // the bind; no other reply carries the outcome.
                if let DriverEvent::Other(other) = &envelope.event
                    && other.update == htui_agent::event::RESUME_FAILED
                    && let Some(promoted) = self.promoted.as_mut()
                {
                    promoted.via = Via::Handoff;
                }
                // The banner carries the agent-side session id, and it arrives as a frame rather
                // than in the acceptance because only the session task ever sees it.
                if let (Some(session), Some(reference)) =
                    (self.session.as_mut(), self.transcript.session_ref())
                {
                    session.session_ref = Some(reference.clone());
                }
            }
            StoreReply::Chat(ChatFrame::Ended { stop_reason }) => {
                if let Some(session) = self.session.as_mut() {
                    session.ended = Some(*stop_reason);
                }
            }
            StoreReply::Chat(ChatFrame::Failed { message }) => {
                self.pending_start = false;
                self.refusal = Some(message.clone());
            }
            // MOD-4 plan D165: the shell asked for the promotion on this tab's behalf, and the
            // engine's writes are done. The chat opens on the promoted step: its acceptance and
            // every frame after it arrive at this reply's address. No chat of this process is
            // live, because the promotion's `chat_open` guard refused otherwise (D185), so the
            // old conversation is history and is cleared here.
            StoreReply::Orch(OrchReply::Promoted {
                step,
                phase,
                agent,
                model,
                via,
                ..
            }) => {
                self.promoted = Some(PromotedHeader {
                    step: *step,
                    phase: phase.clone(),
                    agent: agent.clone(),
                    model: model.clone(),
                    via: *via,
                });
                self.coordinator = None;
                self.followed_seqs.clear();
                self.transcript = Transcript::new();
                self.session = None;
                self.pending_start = true;
                self.refusal = None;
                self.cancel_armed = false;
                self.replay = None;
                // The chat's frames are addressed at this reply's request, an `Orch` one that any
                // later `Orch` request supersedes, and they can start before the acceptance is
                // read: follow now, not then (T7).
                ctx.request(StoreRequest::ChatFollow { step_id: *step });
                self.followed = Some(*step);
            }
            StoreReply::Failed { request, message }
                if request.starts_with("chat_")
                    || request.starts_with("coordinator_")
                    || *request == PROMOTE_STEP =>
            {
                self.pending_start = false;
                self.refusal = Some(message.clone());
            }
            // MOD-43 M3 R1a (carried M2 low): a failed `step_events` read ended this origin's
            // follow in the store worker, so no more tails come: the open replay stops saying
            // `following` and reads as a non-live replay. Its rows stay on screen.
            StoreReply::Failed { request, .. } if *request == STEP_EVENTS => {
                if let Some(replay) = self.replay.as_mut() {
                    replay.following = false;
                }
                if let Some(view) = self.coordinator.as_mut() {
                    view.following = false;
                }
            }
            _ => {}
        }
    }

    /// MOD-115 M3 D5: one kit pane titled by the session (or the replayed step), its one pane
    /// being `PaneId::Detail` (C1). The content is drawn into the pane's inner rect first, so the
    /// transcript's scrollbar knows its numbers when the frame is drawn (C3): the banner, the
    /// body, the permission strip and the composer, top to bottom, the bar beside the body only.
    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let inner = Pane::inner(area);
        let replay = self.replay.as_ref();
        // A replay draws neither: the capability banner is a property of the *live* transport,
        // and a strip offering options over a finished step would be a question nobody can
        // answer (D41). The rows themselves still render the request, as history.
        let (banner, parked) = match replay {
            Some(_) => (None, None),
            None => (self.caps_banner(), self.transcript.parked()),
        };
        let [banner_area, body, strip, composer] = Layout::vertical([
            Constraint::Length(u16::from(banner.is_some())),
            Constraint::Min(1),
            Constraint::Length(u16::from(parked.is_some())),
            Constraint::Length(1),
        ])
        .areas(inner);

        if let Some(text) = banner {
            frame.render_widget(
                Paragraph::new(notice(&text, Tone::Error, ctx.theme)),
                banner_area,
            );
        }

        // The transcript's numbers for the scrollbar, when a transcript is what the body shows.
        let mut scroll = None;
        if let Some(replay) = replay {
            // The same renderer the live view uses, over rows instead of frames (`R-TUI-6`).
            match replay_body(replay) {
                Some(text) => {
                    frame.render_widget(Paragraph::new(notice(text, Tone::Info, ctx.theme)), body);
                }
                None => {
                    let unfold = ctx.keys().label(views::CHAT_REPLAY, Act::ChatThoughts);
                    let shown =
                        replay
                            .transcript
                            .lines(body.height as usize, ctx.theme, unfold.as_deref());
                    scroll = Some((shown.total, shown.first));
                    frame.render_widget(Paragraph::new(shown.lines), body);
                }
            }
        }
        // A refusal never replaces a live conversation: it is one line under it, because losing
        // the transcript to "answer the permission request first" would cost far more than the
        // message is worth. Only a chat that never started shows it in the body.
        else if self.session.is_none()
            && let Some(refusal) = &self.refusal
        {
            // MOD-37 review L-6: a resume whose handoff failed too has a `resume_failed` line, and
            // it goes above the refusal: it is why the header says `handoff`.
            let unfold = ctx.keys().label(views::CHAT_LIVE, Act::ChatThoughts);
            let mut lines = self
                .transcript
                .resume_failed_lines(ctx.theme, unfold.as_deref());
            lines.push(Line::styled(refusal.clone(), ctx.theme.error));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), body);
        } else if self.session.is_none() && !self.pending_start {
            // MOD-115 M3: an empty state says what is missing and the next step (audit item 2).
            let (what, next) = if self.agents.is_empty() {
                (NO_AGENT, NO_AGENT_NEXT.to_owned())
            } else {
                (NO_CHAT, compose_next(ctx.keys()))
            };
            empty::render(frame, body, what, NextStep(&next), ctx.theme);
        } else {
            let unfold = ctx.keys().label(views::CHAT_LIVE, Act::ChatThoughts);
            let shown = self
                .transcript
                .lines(body.height as usize, ctx.theme, unfold.as_deref());
            scroll = Some((shown.total, shown.first));
            frame.render_widget(Paragraph::new(shown.lines), body);
        }

        if let Some(row) = parked {
            PermissionStrip::render(frame, strip, row, ctx.keys(), views::CHAT_LIVE, ctx.theme);
        }
        let focus = ctx.pane_focus(PaneId::Detail);
        // Not under a replay: the composer belongs to the live view, and a replay must not show
        // an input line for a step that can take no input. MOD-115 M3 RV3 (review L2): the tab
        // accent marks the focused pane alone, so an unfocused pane's composer is dim.
        if replay.is_none() {
            let accent = match focus {
                Focus::Focused => ctx.accent(),
                Focus::Unfocused => ctx.theme.dim,
            };
            Composer::render(frame, composer, &self.composer, accent, ctx.theme);
        }

        // The title's room: the pane draws ` {title} ` two cells past the corner and stops one
        // rule cell short of the other, so a header fitted to six cells under the width is never
        // clipped by it — the promoted header's session ref stays whole (D165).
        let title = match replay {
            Some(replay) => Self::replay_header(replay),
            None => self.header(ctx, area.width.saturating_sub(6)),
        };
        let mut pane = Pane::new(&title).focus(focus).accent(ctx.accent());
        if let Some(hints) = key_line(self.hint_text(ctx.keys()), ctx.theme) {
            pane = pane.hints(hints);
        }
        if let Some((total, first)) = scroll {
            pane = pane.scrollbar(total, first).scrollbar_span(body);
        }
        pane.render(frame, area, ctx.theme);
    }
}

/// `lead`, `middle` and the session ref as one header line of at most `width` cells (D165, MOD-60
/// D9). The session ref is the one field here that exists to be read back (a later
/// `session/load`), so it is never cut: a line too wide drops the `session ` label first, then
/// cuts the fields before the ref with an ellipsis.
fn fit_header(lead: &str, middle: &str, session: &str, width: usize) -> String {
    let mut tail = format!(" · session {session}");
    if cell_width(lead) + cell_width(middle) + cell_width(&tail) > width {
        tail = format!(" · {session}");
    }
    let room = width.saturating_sub(cell_width(&tail));
    // A lead cut through a wide cluster comes back a cell short; that leftover cell would only
    // hold a second ellipsis, so a cut lead takes the middle's room with it.
    let middle = if cell_width(lead) > room {
        String::new()
    } else {
        cells::clip(middle, room - cell_width(lead))
    };
    let lead = cells::clip(lead, room);
    format!("{lead}{middle}{tail}")
}

#[cfg(test)]
mod tests;
