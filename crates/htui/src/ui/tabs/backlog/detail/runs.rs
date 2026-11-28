//! The Runs sub-tab: the item's runs, newest first, each with its steps under it.
//!
//! The steps are here because they are the way into a replay (MOD-2 D39): `J` / `K` move a cursor
//! over the flattened `(run, step)` list and `Enter` emits [`Action::Replay`] for the step under
//! it. The pane does not read the step's rows itself — it holds no store handle (`R-NF-3`) — and
//! it does not know which tab will show them either; naming the step is its whole part.
//!
//! Every step is two lines at the pane's 43 columns (MOD-4 plan D169, blueprint D197): the phase
//! (the step's name), its status mark, usage and duration, then its place in words (`try 2`,
//! `candidate 1`, `judge`; MOD-115 M4 E10), the gate, the prompt figure and the agent/model.
//! Statuses, kinds, modes and gate outcomes read through `kit::label`.
//!
//! The close-out's naming and typed stages and the cancel question are kit questions over the
//! pane's content (`kit::modal::Ask`, MOD-115 M4 C7), their keys on the modal's border; the
//! close-out's checklist is a kit modal drawn as the run-on picker is (`checklist.rs`, MOD-135
//! M2 D4); the rejection note and the follow-up stay field rows under the list.
//!
//! The pane is also where a run is driven (MOD-4 plan D166-D168). Each action key reads its
//! verdict from the `RunActions` answer, which the worker computes with the engine's own guards
//! (blueprint D182): an enabled key sends its `Orch` request, a refused one puts the guard's
//! sentence on the status line and sends nothing.
//!
//! | Key | On | Sends |
//! |---|---|---|
//! | `a` / `x` | step | approve (`AnswerGate`) / reject with a typed note |
//! | `r` | step | `RetryStep` |
//! | `p` | step | promote to chat (`Action::Promote`, served for the Chat tab) |
//! | `s` | step | `SelectFanout` with the step as the winner |
//! | `A` | step | `AcceptArtifact` |
//! | `o` | step | opens the step's output document read-only, over the pane (D173) |
//! | `c` | run | `CancelRun`, after a `y` |
//! | `T` | run | a retry of the run's cleanup |
//! | `u` / `R` | item | `Unblock` / `StartRun` |
//! | `O` | item | `StartRun` on a box picked from a list (MOD-43 M1, `run_on.rs`) |
//! | `C` | item | close-out: the checklist (resolution, re-confirms), a `y`, the key typed back (D167, MOD-135 M2) |
//! | `t` | the checklist | `CoordinatorAsk`: the project's coordinator reads the checklist again (MOD-136 M3 D2) |
//! | `1`-`9` | step with a pending request | `AnswerPermission` with that option (MOD-42 D14) |
//! | `i` | running engine step | a typed follow-up (`FollowUp`, MOD-70 D14) |
//! | `v` | pane | the list or the flow view of the cursor's run (MOD-28 D1, D8) |
//! | `+` / `-` / `=` | flow | zoom in, zoom out, fit the run (MOD-28 D8) |
//!
//! MOD-42 plan D14: every `Runs` reply also asks for the item's `RelayView`. A step whose session
//! parked a stage-3 permission request takes two more lines, the scrubbed summary and the strip,
//! and while the cursor is on it every digit is the pane's; anywhere else a digit passes on to the
//! global tab select. A run with a pending cancel says `cancel requested` under its grid. A step's
//! newest follow-up takes one line (queued, sent) or up to three (refused: the label and its
//! reason), from column 2 (MOD-70 D14, blueprint B-7).
//!
//! MOD-43 M3: the `RelayView` reply also carries the item's liveness evidence, and each running
//! step, and each run that has a word of its own, takes a two-line label: the mark and an age,
//! then the detail. A step reads `◉ working` (an event stored within the quiet window), `◎ quiet`
//! (alive by its lease but nothing stored lately, or nothing yet), `⚠ waiting on you` (its open
//! requests and the oldest's tool), `⧗ overdue` (past its phase's deadline, measured from the
//! walk's own start stamp), or `? unknown` (the lease lapsed, was given back or was never held;
//! dim when the pane is offline). A queued run reads `◌ queued` while its box's executor checks
//! in and `⊗ no worker` when it has not within the no-worker window, never has, or is an executor
//! this build does not know; a running run between steps whose lease is gone reads `? unknown`.
//! Every age is as of the last read, on the store's clock: it moves when the next reply comes
//! back (every poll of a live item and every hint), never on a redraw.
//!
//! MOD-28: `v` draws the run under the cursor as a flow (`execution_graph.rs`). The flow's selected
//! node *is* the cursor, so every key above acts the same in both views (ANA-12 invariant 2).
//! `PageUp`/`PageDown` do nothing there.
//!
//! MOD-72: in the flow, a node's third line counts its step's tool calls by kind
//! (`⚒ read×5 exec×3`). Every `Runs` reply in the flow, `v` into it, and an `Events` frame of the
//! item while it is drawn (MOD-43 M2 P5) ask for them (`ToolCalls`); the list never does.
//!
//! MOD-71: in the flow, while browsing, the pane takes the mouse (D1): a click on a node moves the
//! cursor there, a drag on empty canvas pans, and the wheel zooms at the pointer. Every other view
//! and every modal leaves the terminal's own text selection alone.
//!
//! The close-out's checklist (MOD-135 M2 D4, `checklist.rs`) shows the counts, the resolution,
//! the integration records, the suspect citations and the open children. On its resolution row
//! `←`/`→` (and `h`/`l`) pick the resolution among `checklist.closable`, the ones the close-out
//! law allows for the item's status, whether its latest graph run finished and whether that
//! run's work landed (`Resolution::closes_from`, MOD-144, MOD-135), starting on the checklist's
//! proposal (MOD-39 plan P13). `j`/`k` move to a suspect citation, where the same keys flip it
//! between `leave` (every citation's start) and `re-confirm`; the typed key sends the
//! re-confirmations with the close-out. A `close-out` waiting row opens the same checklist
//! through [`DetailTab::close_out`] (D7).

mod checklist;
mod execution_graph;
mod run_on;

use core::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use htui_agent::event::{PermissionOption, PermissionOptionKind};
use htui_core::model::{
    CAPTURE_KEY, COLLECT_KEY, Document, DocumentId, FOLLOW_UP_CHAT_RUN, FOLLOW_UP_JUDGE,
    FOLLOW_UP_NOT_RUNNING, FOLLOW_UP_QUEUED, FOLLOW_UP_REFUSED, FOLLOW_UP_SENT, FollowUpText,
    FollowUpView, ItemId, Labels, LiveView, Liveness, PREPARE_KEY, PermissionId, REVALIDATE_KEY,
    RelayOption, RelayOptionKind, RelayView, Resolution, RunCommandStatus, RunId, RunKind,
    RunLiveness, RunMode, RunStatus, RunStepSummary, RunSummary, STAGE_KEYS, StepId, StepOpening,
    StepPermission, StepStatus, TargetSource, ToolCallCount, UsageTotals, missing_tags_in,
};
use htui_core::model::{Since, Why};
use htui_core::seed::LOCAL_TARGET_ID;
use htui_core::store::StoreError;
use htui_orch::closeout::Preview;
use htui_orch::land::short_hash;
use htui_orch::target::collect::display_path;
use htui_orch::{Command, CommandOutcome, GateAnswer, UnblockCase};
use htui_worker::{CollectAsk, CollectQuestion};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;

use self::checklist::{CHECKLIST_HINT, Checklist};
use self::execution_graph::{ExecutionGraph, by_step, drawable};
use self::run_on::{Picker, RunOnStage, seen_ago};
use crate::app::{Action, Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::run_worker::{Enabled, FrameKind, ItemActions, ORCH_NAMES, OrchReply, OrchRequest};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::Theme;
use crate::ui::cells::{self, cell_width};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::label::{self, Mark, plural};
use crate::ui::kit::modal::{Ask, CHROME, modal_rest};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::kit::text::STAMP;
use crate::ui::tabs::backlog::detail::{DetailId, DetailTab, Framing, Told, message, no_item};
use crate::ui::tabs::chat::permission::PermissionStrip;
use crate::ui::text_field::{FieldOutcome, TextField};
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};

/// What an action key says while the verdicts it reads have not arrived.
pub const NOT_LOADED: &str = "the run actions have not loaded yet";

/// What a step key says with no step under the cursor.
pub const NO_STEP: &str = "no step is under the cursor";

/// What a run key says with no run under the cursor.
pub const NO_RUN: &str = "no run is under the cursor";

/// What `Enter` on an empty rejection note says: ANA-2's `reject with note` requires one.
pub const NOTE_NEEDED: &str = "a rejection needs a note";

/// What the typed close-out stage says to a key that is not the item's (D167).
pub const NOT_THE_KEY: &str = "that is not the item's key";

/// What the close-out's naming stage says to an empty submit (MOD-150 M2 D8): `duplicate` and
/// `superseded` close only with the item they link to.
pub const NAME_NEEDED: &str = "type the key of the item it links to";

/// `Orch(CloseOutPreview)`'s and `Orch(Command(CloseOut))`'s names (blueprint D209), which a
/// refusal is answered under.
const CLOSE_OUT_PREVIEW: &str = "close_out_preview";
/// See [`CLOSE_OUT_PREVIEW`].
const CLOSE_OUT: &str = "close_out";

/// What `o` says when the step's document is not in this box's store (D173).
pub const NOT_ON_BOX: &str = "the document is not on this box";

/// `StoreRequest::Document`'s name, which a refused read is answered under.
const DOCUMENT: &str = "document";

/// `StoreRequest::RunOnChoices`'s name, which a refused read of the boxes is answered under
/// (MOD-43 M1 P11).
const RUN_ON_CHOICES: &str = "run_on_choices";

/// `Command::StartRun`'s and `Command::Unblock`'s names (`ORCH_NAMES`), which the missing-tags
/// offer reads (MOD-43 M1 P12).
const START_RUN: &str = "start_run";
/// See [`START_RUN`].
const UNBLOCK: &str = "unblock";

/// `StoreRequest::AnswerPermission`'s name, which a refused answer is answered under (MOD-42
/// blueprint B-13).
const ANSWER_PERMISSION: &str = "answer_permission";

/// `StoreRequest::FollowUp`'s name, which a refused follow-up is answered under (MOD-70 plan D13).
const FOLLOW_UP: &str = "follow_up";

/// `StoreRequest::CoordinatorAsk`'s name, which a refused re-ask is answered under (MOD-136 M3 T7).
const COORDINATOR_ASK: &str = "coordinator_ask";

/// `StoreRequest::RelayView`'s name, which a failed relay and liveness read is answered under
/// (MOD-43 M3 R1b).
const RELAY_VIEW: &str = "relay_view";

/// The line under a run with a pending cancel (MOD-42 plan D14). The pane's own label: the
/// runtime's sentence is longer than the pane is wide.
const CANCEL_REQUESTED_LINE: &str = "cancel requested";

/// The line under a run a command is queued behind (R-51).
const WAITING_LINE: &str = "waiting for the walk";

/// MOD-28 D5: what the flow view says under a run with no step yet.
const NO_STEPS_YET: &str = "No steps yet.";

/// [`NO_STEPS_YET`]'s next step (MOD-115 M4 L-runs): nothing to press, the walk adds them.
const NO_STEPS_NEXT: &str = "its steps show here as it takes them";

/// The no-item state's next step while the list's motion is unbound (`detail::no_item`).
const CHOOSE_UNBOUND: &str = "a chosen item's runs show here";

/// The item with no run.
const NO_RUNS: &str = "No runs for this item.";

/// [`NO_RUNS`]' next step (MOD-115 M4 L-runs, plan item 2): the start key through the browse
/// stack, so a rebound one is the one named, or where to bind one.
fn no_runs_next(keys: &Keys) -> String {
    keys.label(views::RUNS_BROWSE, Act::RunsStartRun)
        .map_or_else(
            || "a key bound to start_run in keys.toml starts one".to_owned(),
            |key| format!("{key} starts one"),
        )
}

/// MOD-132 M3 P10: what the pane and the Waiting overlay say while `backlog.runs.collect` is
/// bound to no key.
pub const COLLECT_UNBOUND: &str = "bind backlog.runs.collect in keys.toml to collect it";

/// MOD-132 M3 P10: the line under a parked collect step, `<key> collects the branch` through the
/// browse stack, so a rebound key is the one named, or [`COLLECT_UNBOUND`].
fn collect_next(keys: &Keys) -> String {
    keys.label(views::RUNS_BROWSE, Act::RunsCollect)
        .map_or_else(
            || COLLECT_UNBOUND.to_owned(),
            |key| format!("{key} collects the branch"),
        )
}

/// What a relayed request with no summary asks for (MOD-42 blueprint B-14: the transport named no
/// call, or the scrubber refused it).
const NO_SUMMARY: &str = "a permission";

/// MOD-132 M3 P9: the collect question's title, and its last line.
const COLLECT_QUESTION_TITLE: &str = "Collect branch";
/// See [`COLLECT_QUESTION_TITLE`].
const COLLECT_QUESTION: &str = "collect it?";

/// MOD-132 M3 P9: the collect question's hint, `y collect · n not now` under the defaults.
const CONFIRM_COLLECT_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "collect"),
    Hint::One(Act::ConfirmNo, "not now"),
];

/// The close-out question's title (MOD-115 M4 C7), both stages.
const CLOSE_OUT_TITLE: &str = "Close out";

/// The cancel question's title and its question (MOD-115 M4 C7).
const CANCEL_TITLE: &str = "Cancel run";
/// See [`CANCEL_TITLE`].
const CANCEL_QUESTION: &str = "cancel this run?";

/// MOD-135 R1b F2: why a close-out waiting row did not open the checklist over a typed note or
/// follow-up, which the pane keeps.
const CLOSE_OUT_AFTER_TYPING: &str = "finish or drop the typed text, then close the item out";
/// MOD-135 R1b F2: why it did not open while the run-on offer's unblock is on its way, whose
/// answer starts the run.
const CLOSE_OUT_AFTER_START: &str = "a run is starting on the chosen box; close the item out after";

/// The cancel question's hint (MOD-67 M5): `y cancel it · n keep it` under the defaults.
const CONFIRM_CANCEL_HINT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "cancel it"),
    Hint::One(Act::ConfirmNo, "keep it"),
];

/// What the close-out says while it counts.
const COUNTING_HINT: HintSpec = &[Hint::Text("counting what the close-out writes\u{2026}")];

/// The close-out checklist's hint with no suspect citation: the resolution's
/// `choice.prev`/`next`, then its answers (`←/→ resolution · y next · n cancel` under the
/// defaults; MOD-115 M2 RV1 H2: the keys in force). `next`, not `continue`: on the modal's border
/// at the pane's 43 columns the hint has 35 cells, and the typed stage is what `y` goes on to
/// (MOD-115 M4 C7).
const WARN_HINT: HintSpec = &[
    Hint::Glyphs(Act::ChoicePrev, Act::ChoiceNext, "resolution"),
    Hint::One(Act::ConfirmYes, "next"),
    Hint::One(Act::ConfirmNo, "cancel"),
];

/// The browse row under the run list (ANA-26 §8): `J/K step · Enter replay · v flow · ? keys`
/// under the defaults.
const RUNS_LIST_HINT: HintSpec = &[
    Hint::Pair(Act::RunsNextStep, Act::RunsPrevStep, "step"),
    Hint::One(Act::BacklogReplay, "replay"),
    Hint::One(Act::RunsToggleView, "flow"),
    Hint::One(Act::Help, "keys"),
];

/// The browse row under the flow: `J/K step · +/- zoom · v list · ? keys` under the defaults.
const RUNS_FLOW_HINT: HintSpec = &[
    Hint::Pair(Act::RunsNextStep, Act::RunsPrevStep, "step"),
    Hint::Pair(Act::RunsZoomIn, Act::RunsZoomOut, "zoom"),
    Hint::One(Act::RunsToggleView, "list"),
    Hint::One(Act::Help, "keys"),
];

/// The browse row of an item with no run: `R start run · ? keys` under the defaults.
const RUNS_EMPTY_HINT: HintSpec = &[
    Hint::One(Act::RunsStartRun, "start run"),
    Hint::One(Act::Help, "keys"),
];

/// The rejection note's hint: the field's own keys, `field.submit` through the keys in force
/// (MOD-115 M2 RV1 H2) and `Esc` as written (MD7).
const REJECT_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "reject"),
    Hint::Text("Esc cancel"),
];

/// The follow-up input's hint: the field's own keys, as [`REJECT_HINT`].
const FOLLOW_UP_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "send"),
    Hint::Text("Esc cancel"),
];

/// The close-out's typed stage's hint: the field's own keys, as [`REJECT_HINT`].
const TYPED_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "close"),
    Hint::Text("Esc cancel"),
];

/// The close-out's naming stage's hint (MOD-150 M2 review L4): [`TYPED_HINT`]'s keys, but the
/// submit moves on to the typed stage rather than closing.
const NAMING_HINT: HintSpec = &[
    Hint::One(Act::FieldSubmit, "next"),
    Hint::Text("Esc cancel"),
];

/// What the close-out says while its command is in flight.
const IN_FLIGHT_HINT: HintSpec = &[Hint::Text("closing\u{2026}")];

/// The document view's hint (`read-only · J/K scroll · Esc close` under the defaults: the first
/// chords of `pane.scroll_down`/`scroll_up`; `j`/`k` scroll too).
const ARTIFACT_HINT: HintSpec = &[
    Hint::Text("read-only"),
    Hint::Pair(Act::PaneScrollDown, Act::PaneScrollUp, "scroll"),
    Hint::One(Act::Back, "close"),
];

/// The width of a detail pane at 100x30, which every step line fills exactly (MOD-4 plan D169,
/// blueprint D197).
const PANE: usize = 43;

/// The run grid: `kind`, `status`, `box`, `started`, single-spaced (43 columns). Two lines per run:
/// `kind` over `mode`, `started` over `finished`, because six columns do not fit the 43 a detail
/// pane has at 100x30 and folding the pairs that belong together keeps every field visible. The
/// status is its mark (MOD-115 M4 E10: `⚠ needs you`, 11 cells), and the mode's word
/// (`automatic`) runs under the kind and the status, [`MODE_WIDTH`].
const RUN_GRID: [usize; 4] = [6, 11, 12, 11];

/// The run grid's line 2 under the kind and status columns: the mode's word.
const MODE_WIDTH: usize = RUN_GRID[0] + 1 + RUN_GRID[1];

/// The step grid's line 1 (D197, MOD-115 M4 E10): cursor, phase, status mark, usage, duration,
/// single-spaced. `1 + 15 + 12 + 6 + 5` plus five spaces is exactly [`PANE`]; the phase, the
/// step's name, leads, and the column is the widest step mark (`↷ superseded`).
const STATUS_WIDTH: usize = 12;
/// See [`STATUS_WIDTH`].
const USAGE_WIDTH: usize = 6;
/// See [`STATUS_WIDTH`].
const DURATION_WIDTH: usize = 5;

/// The step grid's line 2 (D197, MOD-115 M4 E10): an indent under the phase, the step's place
/// ([`place`]) in a column as wide as its run's widest, the gate, then a tail: `4 + place + 10 +
/// 1 + tail` is exactly [`PANE`]. A tail that does not fit whole beside a place wraps to a line
/// of its own at the indent ([`tail_line`]). The reason, opening and request lines under a step
/// start at the same indent.
const INDENT: usize = 4;
/// See [`INDENT`].
const GATE_WIDTH: usize = 10;

/// MOD-43 M3 P-FC 1: where a liveness label's second line, its detail, starts: two cells in from
/// its first line at [`INDENT`].
const DETAIL_INDENT: usize = INDENT + 2;

/// The widest a place column grows ([`place_width`]): the whole of line 2 but the gate, so any
/// place a real run has (`try 12 · candidate 3` is 20 cells) reads whole; the tail then wraps
/// ([`tail_line`]). Only a place past 27 cells (a try or a candidate in the millions) is cut.
const PLACE_MAX: usize = PANE - INDENT - 1 - GATE_WIDTH - 1;

/// MOD-70 blueprint B-7: where a step's follow-up lines start. Two columns, not [`INDENT`]: PRD
/// Q7's pending label is 40 columns and has to be read whole, so each line keeps 41 for its text.
const FOLLOW_UP_INDENT: usize = 2;

/// What replaces a timestamp a run has not reached yet, and any figure a step does not have.
const PENDING: &str = "\u{2014}";

/// The duration of a step that has not finished: no clock is read in `render` (D170).
const RUNNING: &str = "\u{2026}";

/// Marks the step the cursor is on. Unselected step rows carry a space of the same width, so the
/// columns do not shift as the cursor moves.
const CURSOR: &str = "\u{25b8}";

/// Marks a step whose prompt was trimmed (D106). One character, because it shares the tail with
/// the token figure; the record that says *what* was trimmed is the `Prompt` sub-tab's.
const TRIMMED: &str = "!";

/// Width of the phase column (D197): the step's name, which leads line 1 (MOD-115 M4 E10).
const PHASE_WIDTH: usize = 15;

/// The bound [`indicator`] has to fit in (hazard H-26): the widest figure, `~-2147.5M !` over
/// `i32::MIN`, is exactly this wide.
const INDICATOR_WIDTH: usize = 11;

// Hazard H-26: a tail that does not fit beside its place wraps to [`tail_line`]'s `PANE - INDENT`
// cells, which hold the widest indicator and its space whole.
const _: () = assert!(INDICATOR_WIDTH < PANE - INDENT);

/// The `Runs` reply as a table of kind, mode, status, box, started and finished, with two lines
/// per step under each run.
#[derive(Debug, Default)]
pub struct RunsTab {
    /// The runs of the selected item, newest first.
    runs: Vec<RunSummary>,
    /// Whether an item is selected at all.
    item: Option<ItemId>,
    /// First visible run.
    scroll: Scroll,
    /// Index into [`RunsTab::entries`]: runs in reply order, steps in each run's own order
    /// (`RunSummary.steps` sorted by `(position, attempt, fanout_index)`, then stably by
    /// [`stage_band`] in [`RunsTab::on_runs`]).
    ///
    /// `None` while there is no run, which is also every state before the first `Runs` reply.
    selected: Option<usize>,
    /// Every action's verdict for [`RunsTab::item`] (blueprint D182); `None` until the first
    /// `RunActions` reply for it.
    actions: Option<ItemActions>,
    /// The item this pane's `RunStream` subscription is for (blueprint D199). Left alone by an
    /// item change: the next `Runs` reply subscribes again.
    subscribed: Option<ItemId>,
    /// What the pane is doing: browsing, or waiting on typed text or an answer.
    mode: Mode,
    /// MOD-42 plan D14: the last `RelayView` for [`RunsTab::item`]; `None` until the first one.
    relay: Option<RelayView>,
    /// MOD-43 M3 P10: the liveness evidence the last `RelayView` reply carried for
    /// [`RunsTab::item`]; [`LiveView::Unread`] until the first one.
    live: LiveView,
    /// MOD-43 M3 P10: what [`RunsTab::relabel`] derived from [`RunsTab::live`], the runs and the
    /// relay's requests. Drawing only looks these up: no derivation and no clock on draw.
    labels: Labels,
    /// The request this pane last sent an `AnswerPermission` for, until a refusal frees it.
    ///
    /// A second answer to it would supersede the first in the app's staleness gate
    /// (`App::dispatch`), dropping the first's `PermissionAnswered` and leaving only the second's
    /// `already answered` refusal on the status line; and a relay view read before the answer
    /// landed may still list it as pending. Ids are never reused, so a stale entry matches nothing.
    answering: Option<PermissionId>,
    /// R-51: the runs a command is queued behind a live walk of, from a `Waiting` frame until the
    /// next frame that invalidates.
    waiting: BTreeSet<RunId>,
    /// MOD-28 D14: list or flow. Starts as list, and an item change leaves it alone.
    view: View,
    /// MOD-28 D13: the flow, behind a `RefCell` because `DetailTab::render` takes `&self` and
    /// rataflow draws through `impl Widget for &mut Flow` only.
    graph: RefCell<ExecutionGraph>,
    /// MOD-72 D7: the last `ToolCalls` reply for [`RunsTab::item`], by step. An item change
    /// clears it; only the flow view asks for it (plan D4), and a toggle back keeps it (E14).
    tool_calls: BTreeMap<StepId, Vec<ToolCallCount>>,
    /// MOD-71 D5: the flow canvas the last frame drew, which a press is hit-tested against;
    /// `None` on every frame without one. Written in `render` (`&self`), read by `on_mouse`.
    canvas: Cell<Option<Rect>>,
    /// MOD-71 D5, D11: a left press that started on the canvas and is not released yet, so its
    /// drag and release reach the flow even past the pane's edge. `v`, an item change, a
    /// capturing mode, a press off the canvas and a lost capture (MOD-74 D3) end it, through
    /// `end_gesture` (D4).
    gesture: bool,
    /// MOD-69 plan D8: a reveal's run and step, applied by the next `Runs` reply (or at once by
    /// `focus` when the loaded rows hold it). An item change and a cursor move (`J`, `K`, a
    /// clicked node) disarm it.
    pending_focus: Option<(Option<RunId>, Option<StepId>)>,
    /// How the detail pane and the list beside it are drawn this frame (`DetailTab::framing`,
    /// MOD-115 M4 RV2-L1; RV, repair 2): what the no-item and failed-read steps read.
    told: Told,
    /// MOD-43 M1 P12: the item a plain `R` was sent for, until its answer or the next key. A
    /// missing-tags refusal of that start opens the run-on picker over the boxes that have them.
    offer: Option<ItemId>,
}

/// One place the cursor can be (blueprint D198): a step, or the header of a run with no step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// A step; `run` indexes [`RunsTab::runs`].
    Step {
        /// Its run.
        run: usize,
        /// The step.
        step: StepId,
    },
    /// A run with no step yet.
    Run {
        /// The run.
        run: usize,
    },
}

/// An [`Entry`] by identity rather than position, so a re-read can find it again (D198).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKey {
    /// A step.
    Step(StepId),
    /// A run with no step.
    Run(RunId),
}

/// MOD-28 D1, D14: which view of the runs the pane draws. Per pane, not per item, never persisted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The run list (MOD-4 D197).
    #[default]
    List,
    /// The cursor's run as a `rataflow` graph (MOD-28).
    Flow,
}

/// The pane's modes. Anything but [`Mode::Browse`] captures the keyboard (blueprint D201).
#[derive(Debug, Default)]
enum Mode {
    /// The run list, the cursor and the action keys.
    #[default]
    Browse,
    /// `x`: the note a rejection needs, typed.
    RejectNote {
        /// The step's run.
        run: RunId,
        /// The parked step.
        step: StepId,
        /// The note.
        field: TextField,
    },
    /// `i`: the follow-up typed for a running step's session (MOD-70 D14). No run: the request
    /// names the step alone (blueprint B-8).
    FollowUp {
        /// The running step.
        step: StepId,
        /// The follow-up.
        field: TextField,
    },
    /// `c`: `y` cancels the run, `n` or `Esc` does not.
    ConfirmCancel {
        /// The run to cancel.
        run: RunId,
    },
    /// `b` over a repo that needs the person's consent (MOD-132 M3 P9): `y` sends `Collect` with
    /// the asked consents, `n` or `Esc` sends nothing.
    ///
    /// The question is the one captured at `b` and is not re-read while the dialog is open (R1
    /// F4). A `y` over facts that moved since fails closed: the collect re-checks the tip, the
    /// local tip and the paths against each consent (M1), and a repo they no longer match goes
    /// back to `needs_consent`, so the next `b` asks again.
    ConfirmCollect {
        /// The parked run.
        run: RunId,
        /// What the `collect` verdict asked at `b`, one question per repo.
        ask: CollectAsk,
    },
    /// `C`: the close-out's checklist, then its typed confirmation (MOD-4 plan D167, MOD-135 M2).
    CloseOut(CloseOutStage),
    /// The read-only body view of a step's output document (MOD-4 plan D173).
    Artifact {
        /// The document asked for.
        id: DocumentId,
        /// Its row, once the `Document` reply is in.
        doc: Option<Box<Document>>,
        /// First visible body row, counted after wrapping.
        scroll: Scroll,
        /// The width the body last wrapped at, which is what a scroll key clamps against: only
        /// `render` knows it. `0` until the first draw, read as [`PANE`].
        width: Cell<u16>,
    },
    /// `O`, or the missing-tags offer: the run-on picker (MOD-43 M1 P11, P12; `run_on.rs`).
    RunOn(RunOnStage),
}

/// Where a close-out confirmation is (MOD-15's slug confirmation, `settings/hierarchy.rs`).
#[derive(Debug)]
enum CloseOutStage {
    /// `CloseOutPreview` is on its way.
    Counting,
    /// The checklist is shown (MOD-135 M2 D4); `←`/`→` pick the resolution in
    /// `Preview::resolution` (MOD-39 plan P13) or flip a citation, and `y` goes on to the naming
    /// stage when the resolution needs a link none stands for, else to the typed stage, which
    /// sends it.
    Checklist(Box<Checklist>),
    /// MOD-150 M2 D8: `duplicate` with no live canonical, or `superseded` with no live
    /// supersessor: the key of the item it links to has to be typed first.
    Naming {
        /// The checklist, and the resolution that needs the link.
        checklist: Box<Checklist>,
        /// What was typed.
        field: TextField,
    },
    /// The item key has to be typed back.
    Typed {
        /// The checklist, and the key to match.
        checklist: Box<Checklist>,
        /// The item named in the naming stage, which `CloseOut` sends; `None` when no naming
        /// stage was asked.
        names: Option<String>,
        /// What was typed.
        field: TextField,
    },
    /// `CloseOut` is on its way; every key waits for its answer.
    InFlight,
}

impl RunsTab {
    /// Identity of the Runs sub-tab.
    pub const ID: DetailId = DetailId("runs");

    /// A sub-tab with no runs yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The step under the cursor, or `None` when the cursor is on no step.
    ///
    /// The one question the modules above this one ask the pane, and what its `Enter` replays.
    #[must_use]
    pub fn selected_step(&self) -> Option<StepId> {
        match self.entry()? {
            Entry::Step { step, .. } => Some(step),
            Entry::Run { .. } => None,
        }
    }

    /// Every cursor entry: each run's steps, or the run itself when it has none (D198).
    fn entries(&self) -> Vec<Entry> {
        self.runs
            .iter()
            .enumerate()
            .flat_map(|(run, summary)| {
                if summary.steps.is_empty() {
                    vec![Entry::Run { run }]
                } else {
                    summary
                        .steps
                        .iter()
                        .map(|step| Entry::Step { run, step: step.id })
                        .collect()
                }
            })
            .collect()
    }

    /// The entry under the cursor.
    fn entry(&self) -> Option<Entry> {
        self.entries().get(self.selected?).copied()
    }

    /// The run of the entry under the cursor.
    fn entry_run(&self) -> Option<&RunSummary> {
        let (Entry::Step { run, .. } | Entry::Run { run }) = self.entry()?;
        self.runs.get(run)
    }

    /// The step under the cursor, with its run.
    fn entry_step(&self) -> Option<(RunId, &RunStepSummary)> {
        let Entry::Step { run, step } = self.entry()? else {
            return None;
        };
        let run = self.runs.get(run)?;
        let step = run.steps.iter().find(|summary| summary.id == step)?;
        Some((run.id, step))
    }

    /// Moves the cursor, clamped to both ends. A pane with no entry keeps `None`. The user's move
    /// disarms a reveal still waiting on its rows (MOD-69 plan D8).
    fn move_cursor(&mut self, delta: isize) {
        self.pending_focus = None;
        let Some(last) = self.entries().len().checked_sub(1) else {
            self.selected = None;
            return;
        };
        let current = self.selected.unwrap_or(0);
        self.selected = Some(current.saturating_add_signed(delta).min(last));
    }

    /// MOD-28 D7, D12: rebuilds the flow from the cursor's run, the cursor's step selected. Only
    /// while the flow is shown: the list never pays for it, and `v` syncs on the way in.
    ///
    /// `get_mut`, not `borrow_mut`: `render_flow` holds the only runtime borrow (review N1).
    fn sync_graph(&mut self, theme: &Theme) {
        if self.view != View::Flow {
            return;
        }
        let step = self.selected_step();
        let run = match self.entry() {
            Some(Entry::Step { run, .. } | Entry::Run { run }) => self.runs.get(run),
            None => None,
        };
        self.graph
            .get_mut()
            .sync(run, step, &self.tool_calls, theme);
    }

    /// MOD-74 D4: the one way a gesture ends: the pane's flag and rataflow's drag state together,
    /// so neither outlives the other (`RunsTab::gesture`, `ExecutionGraph::end_gesture`).
    fn end_gesture(&mut self) {
        self.gesture = false;
        self.graph.get_mut().end_gesture();
    }

    /// MOD-71 D6: a clicked node moves the cursor to that step's entry in the cursor's run (only
    /// that run is on the canvas), then the flow syncs, as `J`/`K` do. A step the entries don't
    /// hold leaves the cursor where it is.
    fn select_step(&mut self, step: StepId, theme: &Theme) {
        self.pending_focus = None; // MOD-69 plan D8: the user's move beats a waiting reveal
        let run = match self.entry() {
            Some(Entry::Step { run, .. } | Entry::Run { run }) => run,
            None => return,
        };
        let at = self.entries().iter().position(
            |entry| matches!(entry, Entry::Step { run: r, step: s } if *r == run && *s == step),
        );
        if at.is_some() {
            self.selected = at;
        }
        self.sync_graph(theme);
    }

    /// The entry a reveal targets (MOD-69 plan D8): the step's entry in **any** run (`select_step`
    /// searches only the cursor's run), else — `step` being `None` — the run's first entry. `None`
    /// when the rows do not hold it: a `step` the rows lack does not fall back to its run.
    fn focus_index(&self, run: Option<RunId>, step: Option<StepId>) -> Option<usize> {
        let entries = self.entries();
        if let Some(step) = step {
            return entries
                .iter()
                .position(|entry| matches!(entry, Entry::Step { step: s, .. } if *s == step));
        }
        let index = self
            .runs
            .iter()
            .position(|summary| Some(summary.id) == run)?;
        entries.iter().position(|entry| {
            matches!(entry, Entry::Step { run: r, .. } | Entry::Run { run: r } if *r == index)
        })
    }

    /// Applies the pending focus to the rows on hand. `true` = it landed, and is disarmed.
    fn apply_focus(&mut self) -> bool {
        let Some((run, step)) = self.pending_focus else {
            return false;
        };
        match self.focus_index(run, step) {
            Some(at) => {
                self.selected = Some(at);
                self.pending_focus = None;
                true
            }
            None => false,
        }
    }

    /// First run to draw: the scrolled-to one, except that the cursor is never scrolled off the
    /// top - the offset is derived here rather than being a second thing `J` has to keep right.
    fn first_visible(&self) -> usize {
        let cursor_run = self
            .entry_run()
            .and_then(|run| self.runs.iter().position(|summary| summary.id == run.id))
            .unwrap_or(usize::MAX);
        self.scroll.skip().min(cursor_run)
    }

    /// What an entry is across a re-read: its run's index moves, its ids do not (D198).
    fn entry_key(&self, entry: Entry) -> Option<EntryKey> {
        match entry {
            Entry::Step { step, .. } => Some(EntryKey::Step(step)),
            Entry::Run { run } => self.runs.get(run).map(|run| EntryKey::Run(run.id)),
        }
    }

    /// A `Runs` reply: the rows, the cursor kept on its entry (D198), the subscription for this
    /// item when it has none yet (D199), and the verdicts over the new rows.
    fn on_runs(&mut self, runs: &[RunSummary], ctx: &Ctx<'_>) {
        // MOD-136 M3 T7: the next read ends an "asked the coordinator" notice.
        if let Mode::CloseOut(CloseOutStage::Checklist(checklist)) = &mut self.mode {
            checklist.read();
        }
        let kept = self.entry().and_then(|entry| self.entry_key(entry));
        self.runs = runs.to_vec();
        // MOD-132 M3 P7: the store orders by position, which puts every stage first; a stable
        // sort by band draws them where the run does them, so the list, the cursor and the flow
        // agree.
        for run in &mut self.runs {
            run.steps.sort_by_key(|step| stage_band(step.position));
        }
        let entries = self.entries();
        self.selected = kept
            .and_then(|kept| {
                entries
                    .iter()
                    .position(|entry| self.entry_key(*entry) == Some(kept))
            })
            .or_else(|| (!entries.is_empty()).then_some(0));
        // MOD-69 plan D8: a reveal's focus beats the kept cursor; one the reply does not hold is
        // dropped silently and the cursor stays where D198 put it.
        if self.pending_focus.is_some() && !self.apply_focus() {
            tracing::debug!("the revealed step is not in the runs reply");
            self.pending_focus = None;
        }
        self.relabel();
        self.sync_graph(ctx.theme);
        let Some(item) = self.item else {
            return;
        };
        if self.subscribed != Some(item) {
            ctx.request(StoreRequest::RunStream { item });
            self.subscribed = Some(item);
        }
        ctx.request(StoreRequest::RunActions(item));
        ctx.request(StoreRequest::RelayView { item });
        // MOD-72 D4: the chips, only while they are drawn; last, so the list's requests are
        // byte-identical to before.
        if self.view == View::Flow {
            ctx.request(StoreRequest::ToolCalls { item });
        }
    }

    /// MOD-43 M3 P10: [`RunsTab::labels`] from the last liveness read, the runs and the relay's
    /// open requests. A label whose run or step has moved on since the read (a step no longer
    /// `running`, a queued run that started) is dropped, so a `Runs` reply clears it before the
    /// next view comes back.
    fn relabel(&mut self) {
        let open = self
            .relay
            .as_ref()
            .map_or(&[][..], |relay| relay.permissions.as_slice());
        let mut labels = htui_core::model::labels(&self.live, &self.runs, open);
        let running: BTreeSet<StepId> = self
            .runs
            .iter()
            .filter(|run| run.status == RunStatus::Running)
            .flat_map(|run| &run.steps)
            .filter(|step| step.status == StepStatus::Running)
            .map(|step| step.id)
            .collect();
        labels.steps.retain(|step, _| running.contains(step));
        let status: BTreeMap<RunId, RunStatus> =
            self.runs.iter().map(|run| (run.id, run.status)).collect();
        labels.runs.retain(|run, label| {
            let want = match label {
                RunLiveness::Unknown(_) => RunStatus::Running,
                RunLiveness::Waiting { .. }
                | RunLiveness::NoWorker { .. }
                | RunLiveness::UnknownExecutor { .. }
                | RunLiveness::Offline => RunStatus::Queued,
            };
            status.get(run) == Some(&want)
        });
        self.labels = labels;
    }

    /// MOD-42 plan D14: the pending request on `step`, as the last `RelayView` had it.
    fn pending_on(&self, step: StepId) -> Option<&StepPermission> {
        self.relay
            .as_ref()?
            .permissions
            .iter()
            .find(|pending| pending.run_step_id == step)
    }

    /// MOD-70 plan D5, D14: `step`'s newest follow-up, as the last `RelayView` had it.
    fn follow_up_on(&self, step: StepId) -> Option<&FollowUpView> {
        self.relay
            .as_ref()?
            .follow_ups
            .iter()
            .find(|view| view.run_step_id == step)
    }

    /// MOD-70 D14: `i` opens the follow-up input on a running main step of a graph run; anywhere
    /// else it says why (D12) and sends nothing. The store re-checks every guard (D3).
    fn open_follow_up(&mut self, ctx: &Ctx<'_>) {
        let refusal = match self.entry_step() {
            None => Err(NO_STEP),
            Some(_)
                if self
                    .entry_run()
                    .is_some_and(|run| run.kind == RunKind::Chat) =>
            {
                Err(FOLLOW_UP_CHAT_RUN)
            }
            Some((_, step)) if step.fanout_index < 0 => Err(FOLLOW_UP_JUDGE),
            Some((_, step)) if step.status != StepStatus::Running => Err(FOLLOW_UP_NOT_RUNNING),
            Some((_, step)) => Ok(step.id),
        };
        match refusal {
            Ok(step) => {
                self.mode = Mode::FollowUp {
                    step,
                    field: TextField::new(),
                };
            }
            Err(sentence) => ctx.emit(Action::Error(sentence.to_owned())),
        }
    }

    /// The pending request on the step under the cursor, which the digits answer.
    fn pending_under_cursor(&self) -> Option<&StepPermission> {
        self.pending_on(self.selected_step()?)
    }

    /// Whether the last `RelayView` lists a pending cancel of `run`.
    fn cancel_requested(&self, run: RunId) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.cancels.contains(&run))
    }

    /// Asks for this item's runs again.
    fn re_read(&self, ctx: &Ctx<'_>) {
        if let Some(item) = self.item {
            ctx.request(StoreRequest::Runs(item));
        }
    }

    /// The close-out's transitions on an `Orch` answer (D167): the preview moves `Counting` to
    /// `Checklist` (MOD-135 M2), and `ClosedOut` ends an in-flight close-out. MOD-43 M1 P12: the offer's
    /// `Unblocked` (`Reopen`) starts the run on the box it chose; any other case ends it.
    fn on_orch(&mut self, reply: &OrchReply, ctx: &Ctx<'_>) {
        match (reply, &self.mode) {
            (OrchReply::Done(outcome), Mode::RunOn(RunOnStage::Unblocking { on, .. })) => {
                if let CommandOutcome::Unblocked { item, case, .. } = &**outcome
                    && Some(*item) == self.item
                {
                    if *case == UnblockCase::Reopen {
                        ctx.request(command(run_on::start_on(*item, *on, ctx)));
                    }
                    self.mode = Mode::Browse;
                }
            }
            (OrchReply::CloseOutPreview(preview), Mode::CloseOut(CloseOutStage::Counting)) => {
                let checklist = Checklist::new((**preview).clone());
                self.mode = Mode::CloseOut(CloseOutStage::Checklist(Box::new(checklist)));
            }
            (OrchReply::Done(outcome), Mode::CloseOut(CloseOutStage::InFlight))
                if matches!(**outcome, CommandOutcome::ClosedOut { .. }) =>
            {
                self.mode = Mode::Browse;
            }
            _ => {}
        }
    }

    /// The current mode's stack (MOD-67 M5 D4): the only place a mode maps to its keys;
    /// `on_key`, `footer` and the Backlog tab read it.
    fn stack(&self) -> Stack<'static> {
        match &self.mode {
            Mode::Browse => views::RUNS_BROWSE,
            Mode::RejectNote { .. }
            | Mode::FollowUp { .. }
            | Mode::CloseOut(
                CloseOutStage::Naming { .. }
                | CloseOutStage::Typed { .. }
                | CloseOutStage::InFlight,
            ) => views::CAPTURE,
            Mode::ConfirmCancel { .. } | Mode::ConfirmCollect { .. } => views::RUNS_CANCEL,
            Mode::CloseOut(CloseOutStage::Checklist(_)) => views::RUNS_CONFIRM,
            Mode::CloseOut(CloseOutStage::Counting) => views::RUNS_COUNTING,
            Mode::Artifact { .. } => views::RUNS_ARTIFACT,
            Mode::RunOn(_) => views::RUNS_PICK,
        }
    }

    /// A key while the pane captures (blueprint D201), through the mode's stack (MOD-67 M5 D4):
    /// the mode's acts and widget keys answer, and every other chord is swallowed unless the
    /// stack's modal global layer lets it through (`modal_rest`: CONTROL, ALT, function keys), so
    /// `ctrl-c` still quits, `F1` opens help and `alt-y` answers no question (D7).
    fn modal_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let stack = self.stack();
        let chord = ctx.pressed(&key);
        let (mode, handled) = match core::mem::take(&mut self.mode) {
            Mode::Browse => (Mode::Browse, Handled::Pass),
            Mode::RejectNote { run, step, field } => reject_key(run, step, field, key, ctx),
            Mode::FollowUp { step, field } => follow_up_key(step, field, key, ctx),
            Mode::ConfirmCancel { run } => match ctx.keys().actions(stack, chord).first() {
                Some(Act::ConfirmYes) => {
                    ctx.request(command(Command::CancelRun { run }));
                    (Mode::Browse, Handled::Consumed)
                }
                Some(Act::ConfirmNo) => (Mode::Browse, Handled::Consumed),
                _ => (Mode::ConfirmCancel { run }, modal_rest(stack, chord)),
            },
            Mode::ConfirmCollect { run, ask } => match ctx.keys().actions(stack, chord).first() {
                Some(Act::ConfirmYes) => {
                    ctx.request(command(Command::Collect {
                        run,
                        consents: ask.consents(),
                    }));
                    (Mode::Browse, Handled::Consumed)
                }
                Some(Act::ConfirmNo) => (Mode::Browse, Handled::Consumed),
                _ => (Mode::ConfirmCollect { run, ask }, modal_rest(stack, chord)),
            },
            Mode::CloseOut(stage) => match self.item {
                Some(item) => close_out_key(item, stage, key, stack, ctx),
                None => (Mode::Browse, Handled::Consumed),
            },
            Mode::RunOn(stage) => match self.item {
                Some(item) => stage.on_key(item, stack, chord, ctx),
                None => (Mode::Browse, Handled::Consumed),
            },
            Mode::Artifact {
                id,
                doc,
                mut scroll,
                width,
            } => {
                // `pane.scroll_*` (`J`/`K`, and `j`/`k` by the view's defaults) and
                // `pane.page_*` scroll the body, `common.back` (`Esc`) closes the view.
                let act = ctx.keys().actions(stack, chord).first().copied();
                if act == Some(Act::Back) {
                    (Mode::Browse, Handled::Consumed)
                } else {
                    let handled = match act {
                        Some(
                            act @ (Act::PaneScrollDown
                            | Act::PaneScrollUp
                            | Act::PanePageDown
                            | Act::PanePageUp),
                        ) => {
                            let len = doc
                                .as_ref()
                                .map_or(0, |doc| artifact_rows(doc, width.get()).len());
                            scroll.apply(act, len)
                        }
                        _ => modal_rest(stack, chord),
                    };
                    let mode = Mode::Artifact {
                        id,
                        doc,
                        scroll,
                        width,
                    };
                    (mode, handled)
                }
            }
        };
        self.mode = mode;
        handled
    }

    /// `backlog.runs.toggle_view` (`v`): the list or the flow of the cursor's run (MOD-28 D1,
    /// D8).
    fn toggle_view(&mut self, ctx: &Ctx<'_>) {
        // MOD-71 D11, MOD-74 D4: the gesture ends with the view.
        self.end_gesture();
        self.view = match self.view {
            View::List => View::Flow,
            View::Flow => View::List,
        };
        // MOD-72 D4: into the flow, the chips are asked for once.
        if self.view == View::Flow
            && let Some(item) = self.item
        {
            ctx.request(StoreRequest::ToolCalls { item });
        }
        self.sync_graph(ctx.theme);
    }

    /// A `Document` reply: the artifact view's body, or back to the list when the box does not
    /// hold it (D173).
    fn on_document(&mut self, doc: Option<&Document>, ctx: &Ctx<'_>) {
        let Mode::Artifact { id, doc: slot, .. } = &mut self.mode else {
            return;
        };
        match doc {
            Some(doc) if doc.id == *id => *slot = Some(Box::new(doc.clone())),
            Some(_) => {}
            None => {
                ctx.emit(Action::Error(NOT_ON_BOX.to_owned()));
                self.mode = Mode::Browse;
            }
        }
    }

    /// One action verb in [`Mode::Browse`] (MOD-4 plan D168, blueprint §9.3): `backlog.runs.*`'s
    /// `approve`, `reject`, `retry`, `promote`, `select`, `accept` and `open` on the step under
    /// the cursor, `cancel_run`, `cleanup` and `collect` on its run, `unblock`, `start_run`,
    /// `start_run_on` (MOD-43 M1) and `close_out` on the item, and `follow_up` on a running step (MOD-67 M5: acts, not
    /// characters).
    ///
    /// Each verb reads its verdict first: none yet says so, a refusal puts the guard's sentence
    /// on the status line, and only an `Ok` sends. Every request goes through `ctx.request`, so it
    /// is stamped with the Backlog tab's origin and its reply comes back here.
    fn action(&mut self, act: Act, ctx: &mut Ctx<'_>) -> Handled {
        let Some(item) = self.item else {
            return Handled::Pass;
        };
        // MOD-70 D14: a follow-up has no `RunActions` verdict, so it waits on none.
        if act == Act::RunsFollowUp {
            self.open_follow_up(ctx);
            return Handled::Consumed;
        }
        let Some(actions) = &self.actions else {
            ctx.emit(Action::Error(NOT_LOADED.to_owned()));
            return Handled::Consumed;
        };
        match act {
            Act::RunsUnblock => {
                if allowed(&actions.unblock, ctx) {
                    ctx.request(command(Command::Unblock { item }));
                }
            }
            Act::RunsStartRun => {
                if allowed(&actions.run, ctx) {
                    ctx.request(command(Command::StartRun {
                        item,
                        mode: RunMode::Manual,
                        repo_scope: None,
                        workspace: Some(ctx.scope.workspace_id),
                        on: None,
                    }));
                    // MOD-43 M1 P12: a missing-tags refusal of it offers the boxes that fit.
                    self.offer = Some(item);
                }
            }
            // MOD-43 M1 P11: the `R` verdict, then the boxes to pick from.
            Act::RunsStartOn => {
                if allowed(&actions.run, ctx) {
                    ctx.request(StoreRequest::RunOnChoices { item });
                    self.mode = Mode::RunOn(RunOnStage::Loading { offer: None });
                }
            }
            Act::RunsCloseOut => {
                if allowed(&actions.close_out, ctx) {
                    ctx.request(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }));
                    self.mode = Mode::CloseOut(CloseOutStage::Counting);
                }
            }
            // MOD-132 M3 P9: the run's `collect` verdict; a repo that needs consent asks first.
            Act::RunsCollect => {
                let Some(run) = self.entry_run().map(|run| run.id) else {
                    ctx.emit(Action::Error(NO_RUN.to_owned()));
                    return Handled::Consumed;
                };
                let verdict = actions.runs.get(&run).map_or_else(
                    || Err(NOT_LOADED.to_owned()),
                    |verdicts| verdicts.collect.clone(),
                );
                match verdict {
                    Err(sentence) => ctx.emit(Action::Error(sentence)),
                    Ok(ask) if ask.questions.is_empty() => {
                        ctx.request(command(Command::Collect {
                            run,
                            consents: Vec::new(),
                        }));
                    }
                    Ok(ask) => self.mode = Mode::ConfirmCollect { run, ask },
                }
            }
            Act::RunsCancelRun | Act::RunsCleanup => {
                let Some(run) = self.entry_run().map(|run| run.id) else {
                    ctx.emit(Action::Error(NO_RUN.to_owned()));
                    return Handled::Consumed;
                };
                let verdict = actions.runs.get(&run).map_or_else(
                    || Err(NOT_LOADED.to_owned()),
                    |verdicts| {
                        if act == Act::RunsCancelRun {
                            verdicts.cancel.clone()
                        } else {
                            verdicts.cleanup.clone()
                        }
                    },
                );
                if allowed(&verdict, ctx) {
                    if act == Act::RunsCancelRun {
                        self.mode = Mode::ConfirmCancel { run };
                    } else {
                        ctx.request(StoreRequest::Orch(OrchRequest::Cleanup { run }));
                    }
                }
            }
            Act::RunsApprove
            | Act::RunsReject
            | Act::RunsRetry
            | Act::RunsPromote
            | Act::RunsOpen
            | Act::RunsSelect
            | Act::RunsAccept => {
                let Some((run, step)) = self.entry_step() else {
                    ctx.emit(Action::Error(NO_STEP.to_owned()));
                    return Handled::Consumed;
                };
                let Some(verdicts) = actions.steps.get(&step.id) else {
                    ctx.emit(Action::Error(NOT_LOADED.to_owned()));
                    return Handled::Consumed;
                };
                let (id, position, attempt) = (step.id, step.position, step.attempt);
                match act {
                    Act::RunsApprove if allowed(&verdicts.approve, ctx) => {
                        ctx.request(command(Command::AnswerGate {
                            run,
                            step: id,
                            answer: GateAnswer::Approved,
                        }));
                    }
                    Act::RunsReject if allowed(&verdicts.reject, ctx) => {
                        self.mode = Mode::RejectNote {
                            run,
                            step: id,
                            field: TextField::new(),
                        };
                    }
                    Act::RunsRetry if allowed(&verdicts.retry, ctx) => {
                        ctx.request(command(Command::RetryStep { run, step: id }));
                    }
                    Act::RunsPromote if allowed(&verdicts.promote, ctx) => {
                        ctx.emit(Action::Promote { run, step: id });
                    }
                    Act::RunsSelect if allowed(&verdicts.select, ctx) => {
                        ctx.request(command(Command::SelectFanout {
                            run,
                            position,
                            attempt,
                            winner: id,
                        }));
                    }
                    Act::RunsAccept if allowed(&verdicts.accept, ctx) => {
                        // D185: only the worker knows whether a chat is live on the step.
                        ctx.request(command(Command::AcceptArtifact {
                            run,
                            step: id,
                            chat_live: false,
                        }));
                    }
                    Act::RunsOpen => match &verdicts.open {
                        Ok(document) => {
                            ctx.request(StoreRequest::Document(*document));
                            self.mode = Mode::Artifact {
                                id: *document,
                                doc: None,
                                scroll: Scroll::default(),
                                width: Cell::new(0),
                            };
                        }
                        Err(sentence) => ctx.emit(Action::Error(sentence.clone())),
                    },
                    _ => {}
                }
            }
            _ => return Handled::Pass,
        }
        Handled::Consumed
    }
}

/// Whether a frame of the pane's item means its rows changed: every kind but the subscription's
/// acknowledgement (D172), a command's wait (R-51) and landed event rows (MOD-43 M2 P5, which
/// `on_reply` answers with the chips alone). Another writer's hint (`Hinted`) does. Written out,
/// so a new kind has to be placed deliberately.
const fn invalidates(kind: &FrameKind) -> bool {
    match kind {
        FrameKind::Subscribed | FrameKind::Waiting | FrameKind::Events { .. } => false,
        FrameKind::Started
        | FrameKind::SessionDone { .. }
        | FrameKind::Rested(_)
        | FrameKind::Changed
        | FrameKind::Adopted
        | FrameKind::Error(_)
        | FrameKind::Hinted => true,
    }
}

/// The artifact view's rows at `width` columns (`0` reads as [`PANE`]): `<kind> v<version> ·
/// <title>`, then the body line by line, each wrapped by `cells::wrap`. The `bool` marks the
/// title's rows.
///
/// Wrapped here rather than by `Paragraph::wrap`, so the scroll clamps against the rows the reader
/// sees: a document of long paragraphs has many more of those than it has lines.
fn artifact_rows(doc: &Document, width: u16) -> Vec<(bool, String)> {
    let width = if width == 0 { PANE } else { usize::from(width) };
    let title = format!("{} v{} · {}", doc.kind, doc.version, doc.title);
    let mut rows: Vec<(bool, String)> = cells::wrap(&title, width)
        .into_iter()
        .map(|row| (true, row))
        .collect();
    for line in doc.body.lines() {
        rows.extend(cells::wrap(line, width).into_iter().map(|row| (false, row)));
    }
    rows
}

/// Draws the artifact view (D173): the document read-only over the pane, `Esc` to leave. Its
/// keys ([`ARTIFACT_HINT`] through [`views::RUNS_ARTIFACT`], MOD-67 M5) are the shell's hint row
/// since M6 T2, so the document has the whole pane.
///
/// Records the width it wrapped at in `width`, which is what the next scroll key clamps against.
fn render_artifact(
    frame: &mut Frame<'_>,
    body: Rect,
    doc: Option<&Document>,
    scroll: Scroll,
    width: &Cell<u16>,
    theme: &Theme,
) {
    let Some(doc) = doc else {
        message(frame, body, "Opening the document\u{2026}", theme);
        return;
    };
    width.set(body.width);
    let rows = artifact_rows(doc, body.width);
    // A pane that widened since the last key has fewer rows than the offset assumed.
    let last = u16::try_from(rows.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .map(|(title, row)| Line::styled(row, if title { theme.title } else { theme.base }))
        .collect();
    frame.render_widget(
        Paragraph::new(lines).scroll((scroll.offset().min(last), 0)),
        body,
    );
}

/// A key in [`Mode::RejectNote`]: `Enter` with a note rejects, `Enter` without one says a note is
/// needed, `Esc` goes back to the list and everything else is typed. A key the field does not
/// use is `modal_rest`'s through [`views::CAPTURE`] (MOD-67 M5): `F1` and the CONTROL/ALT chords
/// pass, the rest is swallowed.
fn reject_key(
    run: RunId,
    step: StepId,
    mut field: TextField,
    key: KeyEvent,
    ctx: &Ctx<'_>,
) -> (Mode, Handled) {
    match field.on_key(key) {
        FieldOutcome::Submit => {
            let note = field.text().unwrap_or_default().trim().to_owned();
            if note.is_empty() {
                ctx.emit(Action::Error(NOTE_NEEDED.to_owned()));
                (Mode::RejectNote { run, step, field }, Handled::Consumed)
            } else {
                ctx.request(command(Command::AnswerGate {
                    run,
                    step,
                    answer: GateAnswer::Rejected { note },
                }));
                (Mode::Browse, Handled::Consumed)
            }
        }
        FieldOutcome::Cancel => (Mode::Browse, Handled::Consumed),
        FieldOutcome::Consumed => (Mode::RejectNote { run, step, field }, Handled::Consumed),
        FieldOutcome::Pass => (
            Mode::RejectNote { run, step, field },
            modal_rest(views::CAPTURE, ctx.pressed(&key)),
        ),
    }
}

/// A key in [`Mode::FollowUp`] (MOD-70 D14): `Enter` sends the text when it is a follow-up, and
/// otherwise says why and stays, so the text can be edited (an empty text and a credential-shaped
/// one alike, D2); `Esc` goes back to the list and everything else is typed. A key the field
/// does not use is `modal_rest`'s through [`views::CAPTURE`], as the rejection note's.
fn follow_up_key(
    step: StepId,
    mut field: TextField,
    key: KeyEvent,
    ctx: &Ctx<'_>,
) -> (Mode, Handled) {
    match field.on_key(key) {
        FieldOutcome::Submit => {
            match FollowUpText::new(field.text().unwrap_or_default().to_owned()) {
                Ok(text) => {
                    ctx.request(StoreRequest::FollowUp { step, text });
                    (Mode::Browse, Handled::Consumed)
                }
                Err(why) => {
                    ctx.emit(Action::Error(why.to_string()));
                    (Mode::FollowUp { step, field }, Handled::Consumed)
                }
            }
        }
        FieldOutcome::Cancel => (Mode::Browse, Handled::Consumed),
        FieldOutcome::Consumed => (Mode::FollowUp { step, field }, Handled::Consumed),
        FieldOutcome::Pass => (
            Mode::FollowUp { step, field },
            modal_rest(views::CAPTURE, ctx.pressed(&key)),
        ),
    }
}

/// The resolutions the picker offers: the checklist's `closable` (MOD-135 M2 D4), ANA-11 §4.2
/// under MOD-144's law and the landed-work law, in `Resolution::ALL` order (MOD-39 plan P13).
/// The store stays the authority.
fn resolutions(preview: &Preview) -> Vec<Resolution> {
    preview.checklist.closable.clone()
}

/// The next (`forward`) or previous legal resolution after the preview's, wrapping; the first
/// legal one when the preview's is not legal. The preview's own when nothing closes the item,
/// which the preview's guard has already refused.
fn cycle(preview: &Preview, forward: bool) -> Resolution {
    let current = preview.resolution;
    let legal = resolutions(preview);
    let Some(at) = legal.iter().position(|&resolution| resolution == current) else {
        return legal.first().copied().unwrap_or(current);
    };
    let next = if forward {
        (at + 1) % legal.len()
    } else {
        (at + legal.len() - 1) % legal.len()
    };
    legal[next]
}

/// A key in [`Mode::CloseOut`], stage by stage (D167), through the stage's `stack`: the mode it
/// leaves the pane in, and whether the key was used.
///
/// Counting and the checklist leave on `confirm.no` (`n`/`Esc`), the checklist goes on with
/// `confirm.yes` (`y`); every other act of the checklist's is [`Checklist::on_act`]'s: the list
/// keys move between its rows, and `choice.prev`/`next` (`←`/`→`, `h`/`l`) and `choice.toggle`
/// (Space, a step forward) pick the resolution or flip a citation (MOD-39 plan P13, MOD-115 M2
/// D7, MOD-135 M2 D4); the naming stage (MOD-150 M2 D8) and the typed stage leave on `Esc` only, because `n` is a letter
/// there; in flight, every key waits for the answer. A key no stage used is `modal_rest`'s.
fn close_out_key(
    item: ItemId,
    stage: CloseOutStage,
    key: KeyEvent,
    stack: Stack<'_>,
    ctx: &Ctx<'_>,
) -> (Mode, Handled) {
    let chord = ctx.pressed(&key);
    let (stage, handled) = match stage {
        CloseOutStage::Counting => match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmNo) => return (Mode::Browse, Handled::Consumed),
            _ => (CloseOutStage::Counting, modal_rest(stack, chord)),
        },
        CloseOutStage::Checklist(mut checklist) => match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmYes) if needs_a_name(&checklist.preview) => (
                CloseOutStage::Naming {
                    checklist,
                    field: TextField::new(),
                },
                Handled::Consumed,
            ),
            Some(Act::ConfirmYes) => (
                CloseOutStage::Typed {
                    checklist,
                    names: None,
                    field: TextField::new(),
                },
                Handled::Consumed,
            ),
            Some(Act::ConfirmNo) => return (Mode::Browse, Handled::Consumed),
            // MOD-136 M3 T7 (D2's re-ask): a person's turn on this item's checklist; its
            // answer is the notice line, and its proposals arrive with a later read.
            Some(Act::RunsAskCoordinator) => {
                ctx.request(StoreRequest::CoordinatorAsk { item });
                checklist.asked();
                (CloseOutStage::Checklist(checklist), Handled::Consumed)
            }
            Some(&act) if checklist.on_act(act) => {
                (CloseOutStage::Checklist(checklist), Handled::Consumed)
            }
            _ => (
                CloseOutStage::Checklist(checklist),
                modal_rest(stack, chord),
            ),
        },
        CloseOutStage::Naming {
            checklist,
            mut field,
        } => match field.on_key(key) {
            FieldOutcome::Submit => match field.text().map(str::trim).filter(|t| !t.is_empty()) {
                Some(name) => (
                    CloseOutStage::Typed {
                        names: Some(name.to_owned()),
                        checklist,
                        field: TextField::new(),
                    },
                    Handled::Consumed,
                ),
                None => {
                    field.clear();
                    ctx.emit(Action::Error(NAME_NEEDED.to_owned()));
                    (
                        CloseOutStage::Naming { checklist, field },
                        Handled::Consumed,
                    )
                }
            },
            FieldOutcome::Cancel => return (Mode::Browse, Handled::Consumed),
            FieldOutcome::Consumed => (
                CloseOutStage::Naming { checklist, field },
                Handled::Consumed,
            ),
            FieldOutcome::Pass => (
                CloseOutStage::Naming { checklist, field },
                modal_rest(stack, chord),
            ),
        },
        CloseOutStage::Typed {
            checklist,
            names,
            mut field,
        } => match field.on_key(key) {
            FieldOutcome::Submit if field.text() == Some(checklist.preview.key.as_str()) => {
                ctx.request(command(Command::CloseOut {
                    item,
                    resolution: checklist.preview.resolution,
                    names,
                    reconfirm: checklist.reconfirm(),
                    follow_ups: checklist.follow_ups(),
                }));
                (CloseOutStage::InFlight, Handled::Consumed)
            }
            FieldOutcome::Submit => {
                field.clear();
                ctx.emit(Action::Error(NOT_THE_KEY.to_owned()));
                (
                    CloseOutStage::Typed {
                        checklist,
                        names,
                        field,
                    },
                    Handled::Consumed,
                )
            }
            FieldOutcome::Cancel => return (Mode::Browse, Handled::Consumed),
            FieldOutcome::Consumed => (
                CloseOutStage::Typed {
                    checklist,
                    names,
                    field,
                },
                Handled::Consumed,
            ),
            FieldOutcome::Pass => (
                CloseOutStage::Typed {
                    checklist,
                    names,
                    field,
                },
                modal_rest(stack, chord),
            ),
        },
        CloseOutStage::InFlight => (CloseOutStage::InFlight, modal_rest(stack, chord)),
    };
    (Mode::CloseOut(stage), handled)
}

/// A verdict's answer: `true` when the action may go, else the guard's sentence is on the status
/// line and nothing is sent.
fn allowed(verdict: &Enabled, ctx: &Ctx<'_>) -> bool {
    match verdict {
        Ok(()) => true,
        Err(sentence) => {
            ctx.emit(Action::Error(sentence.clone()));
            false
        }
    }
}

/// An `Orch` command, as the store request that carries it.
fn command(command: Command) -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(command))
}

/// A question the pane asks in a kit modal (MOD-115 M4 C7, [`RunsTab::question`]).
#[derive(Debug)]
struct Question<'a> {
    /// The modal's title.
    title: &'static str,
    /// What is asked, one line each (wrapped by the modal).
    lines: Vec<String>,
    /// The typed answer's field, for the close-out's typed stage: on its own row under the
    /// lines, so a narrow modal keeps what is typed whole (MOD-81).
    input: Option<&'a TextField>,
    /// The keys, on the modal's bottom border.
    hint: String,
}

/// Whether the picked resolution needs an item named before the typed key (MOD-150 M2 D8):
/// `duplicate` with no live canonical, `superseded` with no live supersessor.
fn needs_a_name(preview: &Preview) -> bool {
    match preview.resolution {
        Resolution::Duplicate => preview.duplicate_of.is_none(),
        Resolution::Superseded => preview.superseded_by.is_empty(),
        _ => false,
    }
}

/// The close-out's summary (D167, MOD-115 M4 E10): the item, the resolution's word, the runs and
/// commit rows counted with [`plural`], and the summary version it writes. A `duplicate` or
/// `superseded` close-out then names its link (MOD-150 M2 D8): the live one, else `names`, the
/// item typed at the naming stage; any other resolution names none. MOD-135 M2 D5: `reconfirms`
/// citations set to re-confirm add ` · re-confirms <n citation(s)>`; none adds nothing, so a
/// close-out without re-confirmations reads as before. MOD-135 M3 D8: `follow_ups` drafts set to
/// accept then add ` · creates <n follow-up(s)>`, and none adds nothing.
fn close_out_summary(
    preview: &Preview,
    names: Option<&str>,
    reconfirms: usize,
    follow_ups: usize,
) -> String {
    let link = match preview.resolution {
        Resolution::Duplicate => preview
            .duplicate_of
            .as_deref()
            .or(names)
            .map(|key| format!(" \u{b7} duplicate of {key}")),
        Resolution::Superseded if !preview.superseded_by.is_empty() => Some(format!(
            " \u{b7} superseded by {}",
            preview.superseded_by.join(", ")
        )),
        Resolution::Superseded => names.map(|key| format!(" \u{b7} superseded by {key}")),
        _ => None,
    };
    let reconfirms = if reconfirms > 0 {
        format!(
            " \u{b7} re-confirms {}",
            plural(reconfirms, "citation", "citations")
        )
    } else {
        String::new()
    };
    let creates = if follow_ups > 0 {
        format!(
            " \u{b7} creates {}",
            plural(follow_ups, "follow-up", "follow-ups")
        )
    } else {
        String::new()
    };
    format!(
        "close {} as {} \u{b7} {} \u{b7} {} \u{b7} summary v{}{}{reconfirms}{creates}",
        preview.key,
        label::resolution(preview.resolution),
        plural(preview.runs, "run", "runs"),
        plural(preview.rows, "commit row", "commit rows"),
        preview.version,
        link.unwrap_or_default()
    )
}

/// The naming stage's question (MOD-150 M2 D8), by the resolution that needs the link.
const fn naming_question(resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Superseded => "superseded by which item? type its key:",
        Resolution::Duplicate => "duplicate of which item? type its key:",
        // Unreachable: only these two reach the naming stage ([`needs_a_name`]).
        _ => "which item? type its key:",
    }
}

/// The style a run status renders with. `Theme::status_style` is about items, not runs.
fn run_style(theme: &Theme, status: RunStatus) -> Style {
    match status {
        RunStatus::Queued => theme.base,
        // MOD-143 S2: a waiting run's progress is its children's, so it reads as running.
        RunStatus::Running | RunStatus::Waiting => theme.running,
        RunStatus::AwaitingApproval => theme.warning,
        // MOD-125: a stopped run waits for a deliberate resume, not an answer, so it is dim.
        RunStatus::Done | RunStatus::Stopped => theme.dim,
        RunStatus::Failed | RunStatus::Cancelled => theme.error,
    }
}

/// The style a step status renders with: the run palette, plus the two states only a step has.
fn step_style(theme: &Theme, status: StepStatus) -> Style {
    match status {
        StepStatus::Pending | StepStatus::Superseded => theme.dim,
        StepStatus::Running => theme.running,
        StepStatus::AwaitingApproval => theme.warning,
        StepStatus::Done | StepStatus::Stopped => theme.dim,
        StepStatus::Failed | StepStatus::Cancelled => theme.error,
    }
}

/// D106's token figure, which leads line 2's tail.
///
/// Under a thousand is exact (`~812`), thousands are whole and **rounded** (`~36k`), and a million
/// or more takes one decimal (`~1.2M`). The `~` is not decoration: every number in a `trim_record`
/// is an estimate by a named estimator, and a step row has no room to say which one.
///
/// Total over the whole of `i32`, including the negatives a malformed `JSONB` document can put in
/// `estimated_after`: a list must render a nonsense figure, not panic on it.
fn figure(tokens: i32) -> String {
    let tokens = i64::from(tokens);
    let thousands = (tokens + 500 * tokens.signum()) / 1_000;
    if tokens.abs() < 1_000 {
        format!("~{tokens}")
    } else if thousands.abs() < 1_000 {
        format!("~{thousands}k")
    } else {
        // Rounded tenths of a million, so `999 500` reads `~1.0M` rather than `~1000k`.
        let tenths = (tokens + 50_000 * tokens.signum()) / 100_000;
        format!("~{}.{}M", tenths / 10, (tenths % 10).abs())
    }
}

/// D106's prompt indicator, or `None` for a step no assembler wrote a record for.
///
/// The two `RunStepSummary` fields are independent — a record can carry a trim and no readable
/// `estimated_after` — so the marker renders alone rather than suppressing itself for want of a
/// number it never needed.
fn indicator(step: &RunStepSummary) -> Option<String> {
    match (step.prompt_tokens, step.trimmed) {
        (None, false) => None,
        (None, true) => Some(TRIMMED.to_owned()),
        (Some(tokens), false) => Some(figure(tokens)),
        (Some(tokens), true) => Some(format!("{} {TRIMMED}", figure(tokens))),
    }
}

/// A blank cell of `width` columns.
fn blank(width: usize) -> String {
    " ".repeat(width)
}

/// Four cells on [`RUN_GRID`], single-spaced.
fn run_grid(values: [(&str, Style); 4]) -> Line<'static> {
    let mut spans = Vec::with_capacity(7);
    for (at, ((text, style), width)) in values.into_iter().zip(RUN_GRID).enumerate() {
        if at > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(cells::fit(text, width), style));
    }
    Line::from(spans)
}

/// The run grid's line 2: the mode's word under the kind and status columns ([`MODE_WIDTH`]),
/// the box column blank, then `finished` under `started`.
fn mode_line(mode: &str, finished: &str, style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(cells::fit(mode, MODE_WIDTH), style),
        Span::raw(" "),
        Span::styled(blank(RUN_GRID[2]), style),
        Span::raw(" "),
        Span::styled(cells::fit(finished, RUN_GRID[3]), style),
    ])
}

/// The run grid's two header lines, `kind status box started` over `mode … finished`.
fn header_lines(theme: &Theme) -> [Line<'static>; 2] {
    let title = theme.title;
    [
        run_grid([
            ("kind", title),
            ("status", title),
            ("box", title),
            ("started", title),
        ]),
        mode_line("mode", "finished", title),
    ]
}

/// A status mark as one cell's text: the glyph, a space, the word (`⚠ needs you`; MOD-115 M4
/// E10). The cell's style stays the pane's ([`run_style`], [`step_style`]).
fn mark_text(mark: Mark) -> String {
    format!("{} {}", mark.glyph, mark.word)
}

/// A timestamp in the pane's [`STAMP`] format, or [`PENDING`].
fn stamp(at: Option<chrono::DateTime<chrono::Utc>>) -> String {
    at.map_or_else(|| PENDING.to_owned(), |at| at.format(STAMP).to_string())
}

/// A run's target line, `runs on {name} · from {source}` (MOD-130 M4 P1): where the cascade put
/// the run and which level chose it, dimmed and fitted to the pane. A run sent to a box from the
/// run-on picker reads `runs on {name} · picked for this run` (MOD-43 M1 P13). `None` when there is nothing
/// to explain: a chat run (no target, D17), and the built-in local target chosen by the default,
/// which is every run as it ran before targets. A target whose row no longer answers reads
/// `a removed target`.
fn target_line(run: &RunSummary, theme: &Theme) -> Option<Line<'static>> {
    let id = run.target_id?;
    let source = run.target_source.unwrap_or(TargetSource::Default);
    if id == LOCAL_TARGET_ID && source == TargetSource::Default {
        return None;
    }
    let name = run.target_name.as_deref().unwrap_or("a removed target");
    let why = if source == TargetSource::Picked {
        "picked for this run".to_owned()
    } else {
        format!("from {}", source.as_str())
    };
    Some(Line::from(Span::styled(
        cells::fit(&format!("runs on {name} \u{b7} {why}"), PANE),
        theme.dim,
    )))
}

/// One run's lines: `kind status box started`, `mode … finished`, the target line (when the run
/// has one worth saying), `cancel requested` while a cancel of it is pending (MOD-42 plan D14),
/// and the failure when there is one, fitted to the pane.
fn run_lines(run: &RunSummary, cancel_requested: bool, theme: &Theme) -> Vec<Line<'static>> {
    let started = stamp(run.started_at);
    let finished = stamp(run.finished_at);
    let status = mark_text(label::run_status(run.status));
    let mut lines = vec![
        run_grid([
            (label::run_kind(run.kind), theme.base),
            (&status, run_style(theme, run.status)),
            (&run.box_hostname, theme.base),
            (&started, theme.base),
        ]),
        mode_line(label::run_mode(run.mode), &finished, theme.dim),
    ];
    lines.extend(target_line(run, theme));
    if cancel_requested {
        lines.push(Line::from(Span::styled(
            cells::fit(CANCEL_REQUESTED_LINE, PANE),
            theme.warning,
        )));
    }
    if let Some(failure) = &run.failure {
        lines.push(Line::from(Span::styled(
            cells::fit(failure, PANE),
            theme.error,
        )));
    }
    lines
}

/// Where a step sits in its phase, in words (MOD-115 M4 E10, which retired the `p.a/i` slot id):
/// `try {attempt}` past the first attempt, `candidate {n}` (counted from one) in a fan-out slot
/// and `judge` for its judge, the try first when there are both (`try 2 · candidate 1`); empty
/// for a plain first try. Its position is the row order, so it is not repeated.
///
/// `siblings` are the steps of its run, which [`fanout_word`] reads.
fn place(step: &RunStepSummary, siblings: &[RunStepSummary]) -> String {
    match (try_word(step), fanout_word(step, siblings)) {
        (Some(attempt), Some(candidate)) => format!("{attempt} \u{b7} {candidate}"),
        (Some(place), None) | (None, Some(place)) => place,
        (None, None) => String::new(),
    }
}

/// The try half of a [`place`]: `try {attempt}` past the first attempt, `None` for a first try.
pub(super) fn try_word(step: &RunStepSummary) -> Option<String> {
    (step.attempt > 1).then(|| format!("try {}", step.attempt))
}

/// The fan-out half of a [`place`]: `candidate {n}` (counted from one) in a fan-out slot and
/// `judge` for its judge, `None` for a step alone in its slot. `siblings` are the steps of its
/// run: a fan-out slot is known by a sibling at the same `(position, attempt)` with a non-zero
/// `fanout_index`.
pub(super) fn fanout_word(step: &RunStepSummary, siblings: &[RunStepSummary]) -> Option<String> {
    let fanned = siblings.iter().any(|sibling| {
        sibling.position == step.position
            && sibling.attempt == step.attempt
            && sibling.fanout_index != 0
    });
    match (fanned, step.fanout_index) {
        (false, _) => None,
        (true, index) if index < 0 => Some("judge".to_owned()),
        (true, index) => Some(format!("candidate {}", i64::from(index) + 1)),
    }
}

/// The place column of a run's step lines: its widest [`place`], at most [`PLACE_MAX`]; `0` when
/// no step of it has one.
fn place_width(siblings: &[RunStepSummary]) -> usize {
    siblings
        .iter()
        .map(|step| cell_width(&place(step, siblings)))
        .max()
        .unwrap_or(0)
        .min(PLACE_MAX)
}

/// The gate cell: the outcome's word or `—`, then `*` for a promoted step and `✓` for a selected
/// one.
fn gate(step: &RunStepSummary) -> String {
    let mut gate = step
        .gate_outcome
        .map_or(PENDING, label::gate_outcome)
        .to_owned();
    if step.promoted_at.is_some() {
        gate.push('*');
    }
    if step.selected == Some(true) {
        gate.push('\u{2713}');
    }
    gate
}

/// Line 2's tail: D106's indicator, then [`who`].
fn tail(step: &RunStepSummary) -> String {
    let who = who(step.agent_name.as_deref(), step.model.as_deref());
    match indicator(step) {
        Some(figure) => format!("{figure} {who}"),
        None => who,
    }
}

/// MOD-76 D3 (R-44): `agent/model`, the model shortened before it is fitted: a trailing
/// `-YYYYMMDD` goes, then a leading `{agent}-`, each skipped when it would leave the model empty.
/// A missing agent or model is [`PENDING`], and the rules run only when both are present.
fn who(agent: Option<&str>, model: Option<&str>) -> String {
    let (Some(agent), Some(model)) = (agent, model) else {
        return format!("{}/{}", agent.unwrap_or(PENDING), model.unwrap_or(PENDING));
    };
    let model = match model.rsplit_once('-') {
        Some((head, date))
            if !head.is_empty()
                && date.len() == 8
                && date.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            head
        }
        _ => model,
    };
    let model = model
        .strip_prefix(agent)
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(model);
    format!("{agent}/{model}")
}

/// MOD-132 M3 P7: the collect stage's title in the list and the flow.
const COLLECT_TITLE: &str = "collect branch";

/// MOD-132 M3 P7: the stage a step at `position` is, by [`STAGE_KEYS`]: -5..=-1 are revalidate,
/// capture, pick, prepare and collect, and no other position is a stage. `RunStepSummary` carries no role or
/// key, so the position names it: the store holds a stage to exactly a negative position
/// (`chk_run_step_stage`, `run_step_refusal`), and the engine writes each key at its own
/// `*_POSITION`, which `htui-core`'s `run.rs` pins.
fn stage_of(position: i32) -> Option<&'static str> {
    let at = usize::try_from(position.checked_add(5)?).ok()?;
    STAGE_KEYS.get(at).copied()
}

/// MOD-132 M3 P7: the band a step at `position` is drawn in, in the order the run does it: 0 for
/// pick and prepare, 1 for the nodes, 2 for collect (after the last node), 3 for capture (after
/// collect), 4 for revalidate (after capture). The list, the cursor and the flow all order a run's steps by it first.
fn stage_band(position: i32) -> u8 {
    match stage_of(position) {
        None => 1,
        Some(COLLECT_KEY) => 2,
        Some(CAPTURE_KEY) => 3,
        Some(REVALIDATE_KEY) => 4,
        Some(_) => 0,
    }
}

/// MOD-132 M3 P7: what a step is called in the list and the flow: `prepare · <target>` (or
/// `prepare` when the run's target has no name), `collect branch`, `capture` and `pick` for the
/// stages, and every other step its phase.
fn step_title(step: &RunStepSummary, target: Option<&str>) -> String {
    match stage_of(step.position) {
        None => step.phase_name.clone(),
        Some(PREPARE_KEY) => target.map_or_else(
            || PREPARE_KEY.to_owned(),
            |name| format!("{PREPARE_KEY} \u{b7} {name}"),
        ),
        Some(COLLECT_KEY) => COLLECT_TITLE.to_owned(),
        Some(key) => key.to_owned(),
    }
}

/// One step's two lines (D197, MOD-115 M4 E10): the phase (the step's [`step_title`], `target` the
/// run's target name, MOD-132 M3 P7), its status mark, its
/// usage and duration; then its [`place`] in the run's place column, its gate and the tail, the
/// tail left blank when it wraps to [`tail_line`]. `siblings` are the steps of its run, which the
/// place is read against, and `places` their [`place_width`], computed once per run (RV2-L2).
///
/// The cursor's `▸` and the phase take `accent` on the step under the cursor (the tab's accent,
/// `Ctx::accent`: focus, MOD-85), dim elsewhere; the glyph carries the cursor without colour.
fn step_lines(
    step: &RunStepSummary,
    siblings: &[RunStepSummary],
    target: Option<&str>,
    places: usize,
    on_cursor: bool,
    accent: Style,
    theme: &Theme,
) -> [Line<'static>; 2] {
    let name = if on_cursor { accent } else { theme.dim };
    let mark = if on_cursor { CURSOR } else { " " };
    let first = Line::from(vec![
        Span::styled(mark, name),
        Span::raw(" "),
        Span::styled(cells::fit(&step_title(step, target), PHASE_WIDTH), name),
        Span::raw(" "),
        Span::styled(
            cells::fit(&mark_text(label::step_status(step.status)), STATUS_WIDTH),
            step_style(theme, step.status),
        ),
        Span::raw(" "),
        Span::styled(
            cells::pad_left(&usage_cell(step.usage.as_ref()), USAGE_WIDTH),
            theme.dim,
        ),
        Span::raw(" "),
        Span::styled(
            cells::pad_left(&duration_cell(step), DURATION_WIDTH),
            theme.dim,
        ),
    ]);
    let mut second = vec![Span::raw(blank(INDENT))];
    if places > 0 {
        second.push(Span::styled(
            cells::fit(&place(step, siblings), places),
            theme.dim,
        ));
        second.push(Span::raw(" "));
    }
    let room = tail_room(places);
    let tail = if wraps(step, places) {
        String::new()
    } else {
        tail(step)
    };
    second.extend([
        Span::styled(cells::fit(&gate(step), GATE_WIDTH), theme.dim),
        Span::raw(" "),
        Span::styled(cells::fit(&tail, room), theme.dim),
    ]);
    [first, Line::from(second)]
}

/// The cells line 2 leaves its tail beside a place column `places` wide (`0`: none).
fn tail_room(places: usize) -> usize {
    let place = if places > 0 { places + 1 } else { 0 };
    PANE - INDENT - GATE_WIDTH - 1 - place
}

/// Whether `step`'s tail wraps to [`tail_line`]: only beside a place, and only when it does not
/// fit there whole (repair 1: a fan-out's `~36k ! claude/opus` kept the old fixed 24 cells whole,
/// and a place must not cut it). A step with no place keeps one line and its tail is fitted.
fn wraps(step: &RunStepSummary, places: usize) -> bool {
    places > 0 && cell_width(&tail(step)) > tail_room(places)
}

/// A step's tail on a line of its own under its place, when it does not fit beside it
/// ([`wraps`]): the indicator and agent/model at the indent, fitted to the pane's other cells.
fn tail_line(step: &RunStepSummary, places: usize, theme: &Theme) -> Option<Line<'static>> {
    wraps(step, places).then(|| {
        Line::from(vec![
            Span::raw(blank(INDENT)),
            Span::styled(cells::fit(&tail(step), PANE - INDENT), theme.dim),
        ])
    })
}

/// A parked step's reason on a third line (R-3): `Some` only for an awaiting step with a
/// non-empty `gate_note`, indented to the status column and fitted to the pane.
fn note_line(step: &RunStepSummary, theme: &Theme) -> Option<Line<'static>> {
    if step.status != StepStatus::AwaitingApproval {
        return None;
    }
    let note = step.gate_note.as_deref().filter(|note| !note.is_empty())?;
    Some(Line::from(vec![
        Span::raw(blank(INDENT)),
        Span::styled(cells::fit(note, PANE - INDENT), theme.warning),
    ]))
}

/// MOD-43 M3 P-FC 1: what an *unknown* says offline, under `? unknown · offline`.
const OFFLINE_DETAIL: &str = "the database is offline";

/// MOD-43 M3 P8, P-FC 1: a liveness label's two lines. Line 1 at [`INDENT`] is the mark and the
/// age, `⊗ no worker · 6 min`, in the mark's tone; line 2 at [`DETAIL_INDENT`] is the detail,
/// dim, cut to the pane with `…`.
fn liveness_lines(
    mark: Mark,
    age: Option<String>,
    detail: &str,
    theme: &Theme,
) -> [Line<'static>; 2] {
    let head = match age {
        Some(age) => format!("{} \u{b7} {age}", mark_text(mark)),
        None => mark_text(mark),
    };
    [
        Line::from(vec![
            Span::raw(blank(INDENT)),
            Span::styled(
                cells::fit(&head, PANE - INDENT),
                label::tone_style(mark.tone, theme),
            ),
        ]),
        Line::from(vec![
            Span::raw(blank(DETAIL_INDENT)),
            Span::styled(cells::fit(detail, PANE - DETAIL_INDENT), theme.dim),
        ]),
    ]
}

/// A deadline, exact: its non-zero units from days down to seconds (`1 h 30 min`, `2 h`,
/// `1 min 59 s`, `45 s`), where [`seen_ago`] rounds an age down to one. Zero reads `0 s`.
fn exact_duration(seconds: u32) -> String {
    let units = [
        (seconds / 86_400, "d"),
        (seconds % 86_400 / 3_600, "h"),
        (seconds % 3_600 / 60, "min"),
        (seconds % 60, "s"),
    ];
    let parts: Vec<String> = units
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count} {unit}"))
        .collect();
    if parts.is_empty() {
        "0 s".to_owned()
    } else {
        parts.join(" ")
    }
}

/// The age and the detail of an *unknown* (P6 rule 1, P7).
fn why_parts(why: &Why) -> (Option<String>, String) {
    match why {
        Why::GivenBack { ago } => (
            Some(seen_ago(*ago)),
            format!("lease given back {} ago", seen_ago(*ago)),
        ),
        Why::Lapsed { ago } => (
            Some(seen_ago(*ago)),
            format!("lease lapsed {} ago", seen_ago(*ago)),
        ),
        Why::NoLease => (None, "no lease held".to_owned()),
        Why::Offline => (Some("offline".to_owned()), OFFLINE_DETAIL.to_owned()),
    }
}

/// MOD-43 M3 P8: a running step's label lines (`◉ working · 12 s` over `last event 12 s ago`).
fn step_liveness_lines(live: &Liveness, theme: &Theme) -> [Line<'static>; 2] {
    let (age, detail) = match live {
        Liveness::Working { ago } | Liveness::Quiet(Since::LastEvent { ago }) => (
            Some(seen_ago(*ago)),
            format!("last event {} ago", seen_ago(*ago)),
        ),
        Liveness::Quiet(Since::Started { ago }) => (
            Some(seen_ago(*ago)),
            format!("no event in {}", seen_ago(*ago)),
        ),
        Liveness::Quiet(Since::Nothing) => (None, "no event yet".to_owned()),
        Liveness::WaitingOnYou { count, tool, ago } => {
            let requests = plural(*count, "request", "requests");
            (
                Some(seen_ago(*ago)),
                match tool {
                    Some(tool) => format!("{requests} \u{b7} {tool}"),
                    None => requests,
                },
            )
        }
        Liveness::Overdue { past, deadline } => (
            Some(seen_ago(*past)),
            format!("past its {} deadline", exact_duration(*deadline)),
        ),
        Liveness::Unknown(why) => why_parts(why),
    };
    liveness_lines(label::liveness(live), age, &detail, theme)
}

/// MOD-43 M3 P8: a run's own label lines (`⊗ no worker · 6 min` over `worker on build-1 not
/// seen`). The age is line 1's; an executor this build does not know reads `` unknown `cron` on
/// build-1 ``.
fn run_liveness_lines(live: &RunLiveness, theme: &Theme) -> [Line<'static>; 2] {
    let (age, detail) = match live {
        RunLiveness::Waiting {
            host,
            executor,
            ago,
        } => (
            Some(seen_ago(*ago)),
            on_host(
                executor.as_str(),
                host,
                &format!("seen {} ago", seen_ago(*ago)),
            ),
        ),
        RunLiveness::NoWorker {
            host,
            executor,
            ago: Some(ago),
        } => (
            Some(seen_ago(*ago)),
            on_host(executor.as_str(), host, "not seen"),
        ),
        RunLiveness::NoWorker {
            host,
            executor,
            ago: None,
        } => (None, on_host(executor.as_str(), host, "never seen")),
        RunLiveness::UnknownExecutor { host, executor } => {
            (None, on_host(&format!("unknown `{executor}`"), host, ""))
        }
        RunLiveness::Unknown(why) => why_parts(why),
        RunLiveness::Offline => why_parts(&Why::Offline),
    };
    liveness_lines(label::run_liveness(live), age, &detail, theme)
}

/// `<who> on <host> <what>` (no `what`: `<who> on <host>`), the host cut first (P8) so `who`
/// and `what` stay whole in a detail line's cells; [`liveness_lines`] then fits the whole.
fn on_host(who: &str, host: &str, what: &str) -> String {
    let tail = if what.is_empty() {
        String::new()
    } else {
        format!(" {what}")
    };
    let rest = cell_width(who) + cell_width(" on ") + cell_width(&tail);
    let room = (PANE - DETAIL_INDENT).saturating_sub(rest).max(1);
    format!("{who} on {}{tail}", cells::clip(host, room))
}

/// MOD-132 M3 P10: the line under a parked collect step ([`collect_next`]), at the indent and
/// wrapped to the pane, so [`COLLECT_UNBOUND`] is whole on two; none for any other step.
fn collect_key_lines(step: &RunStepSummary, keys: &Keys, theme: &Theme) -> Vec<Line<'static>> {
    if step.status != StepStatus::AwaitingApproval || stage_of(step.position) != Some(COLLECT_KEY) {
        return Vec::new();
    }
    cells::wrap(&collect_next(keys), PANE - INDENT)
        .into_iter()
        .map(|row| {
            Line::from(vec![
                Span::raw(blank(INDENT)),
                Span::styled(cells::fit(&row, PANE - INDENT), theme.warning),
            ])
        })
        .collect()
}

/// MOD-132 M3 P9: the collect question's lines: per repo, `` `web` changes <paths> `` when it
/// runs host-executing paths and `` `web` replaces <branch> at <short> `` when it rewrites the
/// branch, then [`COLLECT_QUESTION`]. Each path is escaped as the orchestrator shows it.
fn collect_lines(ask: &CollectAsk) -> Vec<String> {
    let mut lines: Vec<String> = ask.questions.iter().flat_map(question_lines).collect();
    lines.push(COLLECT_QUESTION.to_owned());
    lines
}

/// One repo's lines in [`collect_lines`].
fn question_lines(question: &CollectQuestion) -> Vec<String> {
    let name = &question.repo_name;
    let consent = &question.consent;
    let mut lines = Vec::new();
    if !consent.config_paths.is_empty() {
        let paths: Vec<String> = consent
            .config_paths
            .iter()
            .map(|path| display_path(path))
            .collect();
        lines.push(format!("`{name}` changes {}", paths.join(", ")));
    }
    if consent.force
        && let Some(from) = &consent.from
    {
        lines.push(format!(
            "`{name}` replaces {} at {}",
            question.local_branch,
            short_hash(from)
        ));
    }
    lines
}

/// MOD-37 M5 (ANA-27 T5): the two lines under a step whose promoted chat opened without its
/// context, split at `; ` so neither is cut at the pane's 35 free columns. Joined with a space they
/// are `promote::CONTEXT_NOT_CARRIED`, and `resume failed; ` before it.
const OPENING_HANDOFF: [&str; 2] = ["context not carried;", "handoff prompt only"];
/// See [`OPENING_HANDOFF`].
const OPENING_RESUME_FAILED: [&str; 2] =
    ["resume failed; context not carried;", "handoff prompt only"];

/// MOD-37 M5: [`OPENING_HANDOFF`] or [`OPENING_RESUME_FAILED`] under a step whose `opening` says
/// the context was not carried, at any status; nothing for `resumed` or no opening.
fn opening_lines(step: &RunStepSummary, theme: &Theme) -> Vec<Line<'static>> {
    let parts = match step.opening {
        Some(StepOpening::Handoff) => OPENING_HANDOFF,
        Some(StepOpening::ResumeFailed) => OPENING_RESUME_FAILED,
        Some(StepOpening::Resumed) | None => return Vec::new(),
    };
    parts
        .iter()
        .map(|part| {
            Line::from(vec![
                Span::raw(blank(INDENT)),
                Span::styled(cells::fit(part, PANE - INDENT), theme.dim),
            ])
        })
        .collect()
}

/// A relayed request's options as the strip takes them (MOD-42 blueprint F-19: the orphan rule
/// forbids a `From` between core's and the agent crate's types).
fn strip_options(options: &[RelayOption]) -> Vec<PermissionOption> {
    options
        .iter()
        .map(|option| PermissionOption {
            id: option.id.clone(),
            label: option.label.clone(),
            kind: match option.kind {
                RelayOptionKind::AllowOnce => PermissionOptionKind::AllowOnce,
                RelayOptionKind::AllowAlways => PermissionOptionKind::AllowAlways,
                RelayOptionKind::RejectOnce => PermissionOptionKind::RejectOnce,
                RelayOptionKind::RejectAlways => PermissionOptionKind::RejectAlways,
            },
        })
        .collect()
}

/// MOD-42 plan D14: the two lines under a step with a pending request, each exactly [`PANE`]
/// wide: `asks: <summary>` from the status column, then the answer strip.
fn permission_lines(pending: &StepPermission, keys: &Keys, theme: &Theme) -> [Line<'static>; 2] {
    let summary = pending.summary.as_deref().unwrap_or(NO_SUMMARY);
    let asks = Line::from(vec![
        Span::raw(blank(INDENT)),
        Span::styled(
            cells::fit(&format!("asks: {summary}"), PANE - INDENT),
            theme.warning,
        ),
    ]);
    let mut spans = cells::clip_spans(
        &PermissionStrip::line(
            &strip_options(&pending.options),
            keys,
            views::RUNS_BROWSE,
            theme,
        )
        .spans,
        PANE,
    );
    let used: usize = spans.iter().map(|span| cell_width(&span.content)).sum();
    spans.push(Span::raw(blank(PANE.saturating_sub(used))));
    [asks, Line::from(spans)]
}

/// MOD-70 D14, blueprint B-7: the lines under a step with a follow-up, each exactly [`PANE`] wide
/// from [`FOLLOW_UP_INDENT`]: queued (a warning: it waits on the turn), sent, or refused and its
/// reason wrapped to at most two lines. Never the text (OQ-6): the view has none.
fn follow_up_lines(view: &FollowUpView, theme: &Theme) -> Vec<Line<'static>> {
    let line = |text: &str, style: Style| {
        Line::from(vec![
            Span::raw(blank(FOLLOW_UP_INDENT)),
            Span::styled(cells::fit(text, PANE - FOLLOW_UP_INDENT), style),
        ])
    };
    match view.status {
        RunCommandStatus::Pending => vec![line(FOLLOW_UP_QUEUED, theme.warning)],
        RunCommandStatus::Applied => vec![line(FOLLOW_UP_SENT, theme.dim)],
        RunCommandStatus::Refused => {
            let mut lines = vec![line(FOLLOW_UP_REFUSED, theme.dim)];
            if let Some(reason) = &view.resolution {
                lines.extend(
                    cells::wrap(reason, PANE - FOLLOW_UP_INDENT)
                        .iter()
                        .take(2)
                        .map(|row| line(row, theme.dim)),
                );
            }
            lines
        }
    }
}

/// D170's usage cell: dollars when the usage document carries a cost, else tokens, else `—`. At
/// most [`USAGE_WIDTH`] characters over the whole of `i64`.
///
/// Computed in `i128`, so rounding `i64::MAX` cannot overflow.
fn usage_cell(usage: Option<&Value>) -> String {
    let Some(totals) =
        usage.and_then(|usage| serde_json::from_value::<UsageTotals>(usage.clone()).ok())
    else {
        return PENDING.to_owned();
    };
    let cost = i128::from(totals.cost_micros.unwrap_or(0));
    if cost > 0 {
        let cents = (cost + 5_000) / 10_000;
        if cents < 10_000 {
            return format!("${}.{:02}", cents / 100, cents % 100);
        }
        let dollars = (cost + 500_000) / 1_000_000;
        return if dollars < 100_000 {
            format!("${dollars}")
        } else {
            ">$99k".to_owned()
        };
    }
    let tokens = i128::from(totals.input_tokens.unwrap_or(0))
        + i128::from(totals.output_tokens.unwrap_or(0));
    if tokens <= 0 {
        return PENDING.to_owned();
    }
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let thousands = (tokens + 500) / 1_000;
    if thousands < 1_000 {
        return format!("{thousands}k");
    }
    // Tenths of a million below ten million, so `999 500` reads `1.0M` rather than `1000k`.
    let tenths = (tokens + 50_000) / 100_000;
    if tenths < 100 {
        return format!("{}.{}M", tenths / 10, tenths % 10);
    }
    let millions = (tokens + 500_000) / 1_000_000;
    if millions < 1_000 {
        format!("{millions}M")
    } else {
        ">999M".to_owned()
    }
}

/// D170's duration cell: `finished_at - started_at`, `…` while running, `—` before starting. At
/// most [`DURATION_WIDTH`] characters.
fn duration_cell(step: &RunStepSummary) -> String {
    let Some(started) = step.started_at else {
        return PENDING.to_owned();
    };
    let Some(finished) = step.finished_at else {
        return RUNNING.to_owned();
    };
    let seconds = (finished - started).num_seconds().max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3_600 {
        return format!("{}m", seconds / 60);
    }
    let hours = seconds / 3_600;
    if hours < 100 {
        format!("{hours}h{:02}", (seconds % 3_600) / 60)
    } else {
        ">99h".to_owned()
    }
}

impl DetailTab for RunsTab {
    fn id(&self) -> DetailId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Runs"
    }

    fn on_item_change(&mut self, item: Option<ItemId>) {
        self.item = item;
        self.runs.clear();
        self.scroll.reset();
        self.selected = None;
        self.actions = None;
        self.relay = None;
        self.live = LiveView::Unread; // MOD-43 M3 P10
        self.labels = Labels::default();
        self.tool_calls.clear();
        self.answering = None;
        self.mode = Mode::Browse;
        self.offer = None; // MOD-43 M1 P12
        self.end_gesture(); // MOD-71 D11, MOD-74 D4
        self.pending_focus = None; // MOD-69 plan D8
    }

    /// MOD-135 M2 D7: a `close-out` waiting row opens the close-out as `C` does, minus the
    /// `RunActions` verdict, which may not have loaded yet: the engine's preview guard answers,
    /// and a refusal puts its sentence on the status line.
    ///
    /// MOD-135 R1b F2: over an item already selected the pane may be in another mode. One that
    /// sends nothing on leaving (the artifact view, the run-on picker while it loads or picks,
    /// the cancel and collect questions) is left, as a fresh reveal leaves it. One that holds
    /// typed text, or the run-on offer's unblock whose answer starts the run, is kept, and the
    /// status line says why. A close-out already up, at any stage, is what was asked for.
    fn close_out(&mut self, ctx: &Ctx<'_>) {
        let Some(item) = self.item else {
            return;
        };
        let kept = match &self.mode {
            Mode::CloseOut(_) => return,
            Mode::RejectNote { .. } | Mode::FollowUp { .. } => CLOSE_OUT_AFTER_TYPING,
            Mode::RunOn(RunOnStage::Unblocking { .. }) => CLOSE_OUT_AFTER_START,
            Mode::Browse
            | Mode::Artifact { .. }
            | Mode::ConfirmCancel { .. }
            | Mode::ConfirmCollect { .. }
            | Mode::RunOn(RunOnStage::Loading { .. } | RunOnStage::Picking(_)) => {
                ctx.request(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }));
                self.mode = Mode::CloseOut(CloseOutStage::Counting);
                return;
            }
        };
        ctx.emit(Action::Error(kept.to_owned()));
    }

    fn focus(&mut self, run: Option<RunId>, step: Option<StepId>, ctx: &Ctx<'_>) {
        self.pending_focus = Some((run, step));
        // The item was already selected (`go` short-circuited): the rows are loaded, and a target
        // they hold lands now; the Backlog's `Runs` re-read covers one they do not (blueprint A-5).
        if self.apply_focus() {
            self.sync_graph(ctx.theme);
        }
    }

    /// Browsing resolves through [`views::RUNS_BROWSE`] (MOD-67 M5): `backlog.runs.next_step`/
    /// `prev_step` (`J`/`K`) move the cursor, `backlog.replay` (`Enter`) replays the step under
    /// it, the action verbs act, `pane.page_*` walk a long run list, and a chord matches with its
    /// modifiers (D7: `ctrl-J` is no act).
    ///
    /// `backlog.replay` with no step under the cursor declines, so the Backlog tab is what
    /// answers it with the miss — the pane never consumes a key it cannot act on — and so does
    /// every act that is the tab's (`list.*`, `pane.*_subtab`, `backlog.*`, `common.edit`) or
    /// the shell's.
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if !matches!(self.mode, Mode::Browse) {
            return self.modal_key(key, ctx);
        }
        // MOD-43 M1 P12: any key after `R` drops its offer; `R` itself arms it again.
        self.offer = None;
        let chord = ctx.pressed(&key);
        // MOD-42 D14: while the step under the cursor has a pending request, `answer.option_*`
        // (the digits) is this pane's, as the chat's parked strip takes it (`chat/mod.rs`);
        // otherwise the chord passes on, and a digit selects a tab (MOD-115 M2 D7: no fixed key).
        if let Some(index) = ctx
            .keys()
            .actions(self.stack(), chord)
            .first()
            .and_then(|act| act.answer_index())
            && let Some(digit) = u32::try_from(index + 1)
                .ok()
                .and_then(|n| char::from_digit(n, 10))
            && let Some(pending) = self.pending_under_cursor()
        {
            // One answer per request: a digit while it is in flight is swallowed.
            if self.answering != Some(pending.id)
                && let Some(option) =
                    PermissionStrip::pick_from(&strip_options(&pending.options), digit)
            {
                let permission = pending.id;
                ctx.request(StoreRequest::AnswerPermission {
                    permission,
                    option_id: option.id,
                });
                self.answering = Some(permission);
            }
            return Handled::Consumed;
        }
        for act in ctx.keys().actions(self.stack(), chord) {
            match act {
                Act::RunsNextStep => {
                    self.move_cursor(1);
                    self.sync_graph(ctx.theme);
                }
                Act::RunsPrevStep => {
                    self.move_cursor(-1);
                    self.sync_graph(ctx.theme);
                }
                // D6: the pane's half of `Enter`; with no step under the cursor it declines and
                // the Backlog tab answers with the miss.
                Act::BacklogReplay => match self.selected_step() {
                    Some(step_id) => ctx.emit(Action::Replay { step_id }),
                    None => continue,
                },
                Act::RunsToggleView => self.toggle_view(ctx),
                Act::RunsZoomIn if self.view == View::Flow => self.graph.get_mut().zoom_in(),
                Act::RunsZoomOut if self.view == View::Flow => self.graph.get_mut().zoom_out(),
                Act::RunsZoomFit if self.view == View::Flow => self.graph.get_mut().fit(),
                // MOD-28 D8: the list's page keys do nothing in the flow, and leave its scroll
                // alone.
                Act::PanePageUp | Act::PanePageDown if self.view == View::Flow => {}
                Act::PanePageUp | Act::PanePageDown => {
                    return self.scroll.apply(act, self.runs.len());
                }
                Act::RunsApprove
                | Act::RunsReject
                | Act::RunsRetry
                | Act::RunsPromote
                | Act::RunsCancelRun
                | Act::RunsOpen
                | Act::RunsSelect
                | Act::RunsUnblock
                | Act::RunsFollowUp
                | Act::RunsAccept
                | Act::RunsStartRun
                | Act::RunsStartOn
                | Act::RunsCloseOut
                | Act::RunsCleanup
                | Act::RunsCollect => {
                    let handled = self.action(act, ctx);
                    // MOD-71 D11, MOD-74 D4: a mode that captures input ends a live gesture
                    // (blueprint B-8).
                    if self.captures_input() {
                        self.end_gesture();
                    }
                    return handled;
                }
                // `list.*`, `pane.*_subtab`, `backlog.*`, `common.edit`: the tab's; a zoom in
                // the list; a global act: the shell's.
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
    }

    /// MOD-115 M2 §7: the list's motion moves the step cursor while the detail is focused, as
    /// its own `J`/`K` (`Act::RunsNextStep`/`RunsPrevStep`) do; the flow follows it.
    fn step(&mut self, step: Step, ctx: &Ctx<'_>) -> Handled {
        self.move_cursor(step.delta());
        self.sync_graph(ctx.theme);
        Handled::Consumed
    }

    fn key_stack(&self) -> Stack<'static> {
        self.stack()
    }

    /// MOD-22 review M-1: a bracketed paste into the rejection note, the follow-up (MOD-70 D14) or
    /// the typed-back key. The `y`/`n` questions are not fields: a paste there is dropped, so its
    /// `y` confirms nothing.
    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        match &mut self.mode {
            Mode::RejectNote { field, .. }
            | Mode::FollowUp { field, .. }
            | Mode::CloseOut(
                CloseOutStage::Naming { field, .. } | CloseOutStage::Typed { field, .. },
            ) => {
                field.on_paste(text);
                Handled::Consumed
            }
            _ => Handled::Pass,
        }
    }

    /// MOD-71 D1: the flow view while browsing. The list, a modal and the artifact view keep the
    /// terminal's own text selection, and so does a flow with no canvas to click (review L2): no
    /// item, no run, or a cursor run with no step yet — what `render_flow` needs to draw one.
    fn wants_mouse(&self) -> bool {
        self.view == View::Flow
            && matches!(self.mode, Mode::Browse)
            && self.item.is_some()
            && self.entry_run().is_some_and(|run| !run.steps.is_empty())
    }

    /// MOD-71 D5, D6: a left press or the wheel inside the canvas the last frame drew, and the
    /// drag and release of a press that started there, go to the flow; right and middle buttons,
    /// and anything outside, pass. A click on a node moves the cursor (`select_step`). A forwarded
    /// event that completed a click or moved the viewport is `Consumed`, so it is redrawn
    /// (blueprint E4); one that changed nothing on screen (a press, a drag after a press on a
    /// node, a wheel tick at the zoom clamp) passes, so a motion flood costs no redraw and keeps
    /// the status line (review L4).
    fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        if !self.wants_mouse() {
            self.end_gesture(); // MOD-71 D11, MOD-74 D4
            return Handled::Pass;
        }
        let inside = self
            .canvas
            .get()
            .is_some_and(|canvas| canvas.contains(Position::new(mouse.column, mouse.row)));
        let forward = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                // MOD-74 B-1: a press while a gesture is live (its release never reported) ends
                // it, rataflow's drag state included, before it starts the next one.
                if self.gesture {
                    self.end_gesture();
                }
                self.gesture = inside;
                inside
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => inside,
            MouseEventKind::Drag(MouseButton::Left) => self.gesture,
            MouseEventKind::Up(MouseButton::Left) => core::mem::take(&mut self.gesture),
            _ => false,
        };
        if !forward {
            return Handled::Pass;
        }
        let graph = self.graph.get_mut();
        let before = graph.viewport();
        let clicked = graph.on_mouse(mouse);
        let moved = graph.viewport() != before;
        match clicked {
            Some(step) => {
                self.select_step(step, ctx.theme);
                Handled::Consumed
            }
            None if moved => Handled::Consumed,
            None => Handled::Pass,
        }
    }

    /// MOD-74 D3: capture went off above the pane; a held button must not resume the old anchor.
    fn on_mouse_lost(&mut self) {
        self.end_gesture();
    }

    /// MOD-41 plan D16: an item is selected and one of its runs is `queued`, `running` or
    /// `awaiting_approval`, as the last `Runs` reply had it.
    fn has_active_run(&self) -> bool {
        self.item.is_some() && self.runs.iter().any(|run| run.status.is_active())
    }

    /// The pane's replies (blueprint §9.5): its rows, its verdicts, the stream's invalidations,
    /// the answers to what it sent, and the document it opened.
    ///
    /// Every `Orch` answer and every refusal of an orchestrator request re-reads the runs, so a
    /// compare-and-set miss renders the rows as they are (D171); so does every frame of the item's
    /// stream but the acknowledgement (D172), a wait (R-51) and landed event rows, which ask the
    /// flow's chips alone (MOD-43 M2 P5).
    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Runs(runs) => self.on_runs(runs, ctx),
            StoreReply::RunActions(actions) if Some(actions.item) == self.item => {
                self.actions = Some((**actions).clone());
            }
            StoreReply::RunStream(frame)
                if Some(frame.item) == self.item && matches!(frame.kind, FrameKind::Waiting) =>
            {
                self.waiting.extend(frame.run);
            }
            // MOD-43 M2 P5: rows of a step landed, which moves only the flow's chips; the list
            // draws none and asks nothing.
            StoreReply::RunStream(frame)
                if Some(frame.item) == self.item
                    && matches!(frame.kind, FrameKind::Events { .. }) =>
            {
                if self.view == View::Flow {
                    ctx.request(StoreRequest::ToolCalls { item: frame.item });
                }
            }
            StoreReply::RunStream(frame)
                if Some(frame.item) == self.item && invalidates(&frame.kind) =>
            {
                // Only a frame that ends the wait clears it: the walk's own `Changed` and
                // `SessionDone` land while the command is still queued behind it (R-51).
                if matches!(
                    frame.kind,
                    FrameKind::Rested(_) | FrameKind::Error(_) | FrameKind::Adopted
                ) {
                    match frame.run {
                        Some(run) => {
                            self.waiting.remove(&run);
                        }
                        None => self.waiting.clear(),
                    }
                }
                if let FrameKind::Error(sentence) = &frame.kind {
                    ctx.emit(Action::Error(sentence.clone()));
                }
                self.re_read(ctx);
            }
            StoreReply::Orch(reply) => {
                self.re_read(ctx);
                self.on_orch(reply, ctx);
            }
            StoreReply::Failed { request, message } if ORCH_NAMES.contains(request) => {
                self.re_read(ctx);
                let ends = match &self.mode {
                    Mode::CloseOut(CloseOutStage::Counting) => *request == CLOSE_OUT_PREVIEW,
                    Mode::CloseOut(CloseOutStage::InFlight) => *request == CLOSE_OUT,
                    // MOD-43 M1 P12: a refused unblock ends the offer; nothing starts.
                    Mode::RunOn(RunOnStage::Unblocking { .. }) => *request == UNBLOCK,
                    _ => false,
                };
                if ends {
                    // The refusal is on the status line already (`app/update.rs`).
                    self.mode = Mode::Browse;
                }
                // MOD-43 M1 P12 (R-ORCH-10): `R`'s start refused for missing tags offers the
                // boxes that have them. The refusal has blocked the item already.
                if *request == START_RUN
                    && let Some(item) = self.offer.take()
                    && Some(item) == self.item
                    && matches!(self.mode, Mode::Browse)
                    && let Some(missing) = missing_tags_in(message)
                {
                    ctx.request(StoreRequest::RunOnChoices { item });
                    self.mode = Mode::RunOn(RunOnStage::Loading {
                        offer: Some(missing),
                    });
                }
            }
            // MOD-43 M1 P11: this item's boxes, for a picker still waiting on them.
            StoreReply::RunOnChoices {
                item,
                this_box,
                choices,
            } if Some(*item) == self.item => {
                if let Mode::RunOn(RunOnStage::Loading { offer }) = &mut self.mode {
                    let offer = offer.take();
                    self.mode = match Picker::new(offer, *this_box, choices) {
                        Ok(picker) => Mode::RunOn(RunOnStage::Picking(picker)),
                        Err(sentence) => {
                            ctx.emit(Action::Error(sentence));
                            Mode::Browse
                        }
                    };
                }
            }
            // The read failed (offline, or a store error): its sentence is on the status line
            // already, and the picker closes rather than wait for a list that will not come.
            StoreReply::Failed { request, .. }
                if *request == RUN_ON_CHOICES
                    && matches!(self.mode, Mode::RunOn(RunOnStage::Loading { .. })) =>
            {
                self.mode = Mode::Browse;
            }
            StoreReply::Failed { request, .. }
                if *request == DOCUMENT && matches!(self.mode, Mode::Artifact { .. }) =>
            {
                self.mode = Mode::Browse;
            }
            StoreReply::Document(doc) => self.on_document(doc.as_ref().as_ref(), ctx),
            // MOD-42 D14, B-13: the relay view of this item; an answer, applied or refused,
            // re-reads the runs (a refusal's sentence is on the status line already), and the
            // re-read brings a fresh view.
            // MOD-43 M3 P10: with the liveness read of the same moment, which relabels.
            StoreReply::RelayView { item, view, live } if Some(*item) == self.item => {
                self.relay = Some((**view).clone());
                self.live = live.clone();
                self.relabel();
            }
            // MOD-43 M3 R1b: a failed read leaves no age to keep (its sentence is on the status
            // line already). A lost database reads offline, as the mirror's next view will; any
            // other failure forgets the last read, so a later `Runs` reply cannot relabel from it
            // and freeze `working · 12 s`. The read was this item's: an item change resets
            // `live` itself.
            StoreReply::Failed { request, message } if *request == RELAY_VIEW => {
                let lost = StoreError::Unreachable(String::new()).to_string();
                self.live = if message.starts_with(&lost) {
                    LiveView::Offline
                } else {
                    LiveView::Unread
                };
                self.relabel();
            }
            // MOD-72 D4, D7: this item's chips; another item's reply is dropped.
            StoreReply::ToolCalls { item, counts } if Some(*item) == self.item => {
                self.tool_calls = by_step(counts);
                self.sync_graph(ctx.theme);
            }
            StoreReply::PermissionAnswered { .. } => self.re_read(ctx),
            StoreReply::Failed { request, .. } if *request == ANSWER_PERMISSION => {
                // Refused, so the request may be answered again.
                self.answering = None;
                self.re_read(ctx);
            }
            // MOD-70 D13: a follow-up, queued or refused (its sentence is on the status line
            // already), re-reads the runs, and the re-read brings the relay view that draws it.
            StoreReply::FollowUpQueued { .. } => self.re_read(ctx),
            StoreReply::Failed { request, .. } if *request == FOLLOW_UP => self.re_read(ctx),
            // MOD-136 M3 T7: a refused re-ask (no coordinator is set) says why on the checklist;
            // its sentence is on the status line already.
            StoreReply::Failed { request, message } if *request == COORDINATOR_ASK => {
                if let Mode::CloseOut(CloseOutStage::Checklist(checklist)) = &mut self.mode {
                    checklist.refused(message);
                }
            }
            _ => {}
        }
    }

    /// The mode's keys (MOD-67 M6 T2): `hint_spec` through the mode's stack; nothing with no item
    /// selected, nor while a question is up, whose modal carries its keys (MOD-115 M4 C7).
    fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        self.item?;
        // MOD-43 M1 P11, MOD-135 M2 D4: the run-on picker's and the checklist's keys are on
        // their border, as a question's are.
        if self.question(keys).is_some()
            || matches!(
                self.mode,
                Mode::RunOn(_) | Mode::CloseOut(CloseOutStage::Checklist(_))
            )
        {
            return None;
        }
        let hint = keys.hint(self.stack(), self.hint_spec());
        key_line(hint, theme)
    }

    /// The list or the flow, then the field a mode types into under it, then a question's modal
    /// over the whole content (MOD-115 M4 C7). The question is drawn whatever the list holds, so
    /// the close-out of an item with no run is on screen too: `C` needs no run
    /// (`close_out_enabled`).
    fn framing(&self, framing: Framing) {
        self.told.set(framing);
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        // MOD-71 D5: only a frame that draws the canvas records it (render_flow).
        self.canvas.set(None);
        if self.item.is_none() {
            no_item(
                frame,
                area,
                views::RUNS_BROWSE,
                CHOOSE_UNBOUND,
                self.told.list(),
                ctx,
            );
            return;
        }
        self.render_content(frame, area, ctx);
        if let Some(question) = self.question(ctx.keys()) {
            let mut ask = Ask::new(question.title).hint(&question.hint);
            for line in &question.lines {
                ask = ask.line(Line::styled(line.as_str(), ctx.theme.base));
            }
            if let Some(field) = question.input {
                ask = ask.input("", field);
            }
            let content = ask.render(frame, area, ctx.theme);
            clear_beside(frame, area, content);
        }
        if let Mode::RunOn(stage) = &self.mode {
            let hint = ctx.keys().hint(self.stack(), self.hint_spec());
            let content = stage.render(frame, area, &hint, ctx);
            clear_beside(frame, area, content);
        }
        if let Mode::CloseOut(CloseOutStage::Checklist(checklist)) = &self.mode {
            let hint = ctx.keys().hint(self.stack(), self.hint_spec());
            let content = checklist.render(frame, area, &hint, ctx);
            clear_beside(frame, area, content);
        }
    }
}

/// Review L7: blanks the cells of `area` on the rows a question's box spans, left and right of
/// the box, so no run row shows through beside it on a pane shorter than the table. `content` is
/// the box's content rect ([`Ask::render`]): the box is one border cell around it, and a padding
/// column and a border cell to its right (`CHROME`).
fn clear_beside(frame: &mut Frame<'_>, area: Rect, content: Rect) {
    let top = content.y.saturating_sub(1).max(area.y);
    let bottom = content.bottom().saturating_add(1).min(area.bottom());
    let left = content.x.saturating_sub(1);
    let right = content.right().saturating_add(CHROME - 1);
    let buffer = frame.buffer_mut();
    let area = area.intersection(buffer.area);
    for y in top..bottom.min(area.bottom()) {
        for x in (area.left()..area.right()).filter(|&x| x < left || x >= right) {
            buffer[(x, y)].reset();
        }
    }
}

impl RunsTab {
    /// What [`DetailTab::render`] draws under a question: the artifact view, or the list or the
    /// flow above the footer a field mode types into.
    fn render_content(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        if let Mode::Artifact {
            doc, scroll, width, ..
        } = &self.mode
        {
            render_artifact(frame, area, doc.as_deref(), *scroll, width, ctx.theme);
            return;
        }

        let footer = self.footer(area.width, ctx.theme);
        let height = footer
            .iter()
            .map(|line| line.width().max(1).div_ceil(usize::from(area.width.max(1))))
            .sum::<usize>();
        let [list, prompt] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(u16::try_from(height).unwrap_or(u16::MAX)),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(footer).wrap(Wrap { trim: false }), prompt);
        if self.runs.is_empty() {
            let next = no_runs_next(ctx.keys());
            empty::render(frame, list, NO_RUNS, NextStep(&next), ctx.theme);
            return;
        }
        if self.view == View::Flow {
            self.render_flow(frame, list, area, ctx.keys(), ctx.theme);
            return;
        }

        // The header stays on top, and the runs under it scroll so the cursor's lines are always
        // in the rows the footer leaves: D197 made every step two lines, and one long run can be
        // more than a pane.
        let [head, body] =
            Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(list);
        frame.render_widget(Paragraph::new(Vec::from(header_lines(ctx.theme))), head);
        let (lines, cursor_end) = self.list_lines_in(ctx.keys(), ctx.theme, ctx.accent());
        let skip = cursor_end.saturating_sub(usize::from(body.height));
        frame.render_widget(
            Paragraph::new(lines).scroll((u16::try_from(skip).unwrap_or(u16::MAX), 0)),
            body,
        );
    }

    /// MOD-28 D11: the flow branch of `render`. The head is what the list says about the cursor's
    /// run and step, and the rest is the canvas, or "No steps yet." under a run with none. `pane`
    /// is the whole pane, footer included, whose size alone decides a resize reveal (MOD-71 D7,
    /// review M1).
    fn render_flow(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        pane: Rect,
        keys: &Keys,
        theme: &Theme,
    ) {
        let Some(run) = self.entry_run() else {
            return;
        };
        let lines = self.flow_head(run, keys, theme);
        let [head, canvas] = Layout::vertical([
            Constraint::Length(u16::try_from(lines.len()).unwrap_or(u16::MAX)),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(lines), head);
        if run.steps.is_empty() {
            empty::render(frame, canvas, NO_STEPS_YET, NextStep(NO_STEPS_NEXT), theme);
            return;
        }
        // MOD-71 D5, blueprint B-7: the canvas a press is hit-tested against, only when
        // rataflow records it on this draw.
        if drawable(canvas) {
            self.canvas.set(Some(canvas));
        }
        self.graph.borrow_mut().render(frame, canvas, pane);
    }

    /// MOD-28 review L3, H1: the flow's head, the lines the list draws for `run` and the cursor's
    /// step that a node has no room for: the run header (failure, pending cancel, a queued
    /// command), the step's parked reason, how its chat opened, the pending request the digits
    /// answer, so a digit in the flow never answers a request the pane does not show, and its
    /// follow-up's lines (MOD-70 D14: queued, sent or refused with its reason).
    fn flow_head(&self, run: &RunSummary, keys: &Keys, theme: &Theme) -> Vec<Line<'static>> {
        let mut lines = run_lines(run, self.cancel_requested(run.id), theme);
        if self.waiting.contains(&run.id) {
            lines.push(Line::styled(cells::fit(WAITING_LINE, PANE), theme.warning));
        }
        // MOD-43 M3 P10: the run's label after its header, the cursor step's first of its lines.
        if let Some(live) = self.labels.runs.get(&run.id) {
            lines.extend(run_liveness_lines(live, theme));
        }
        if let Some((_, step)) = self.entry_step() {
            if let Some(live) = self.labels.steps.get(&step.id) {
                lines.extend(step_liveness_lines(live, theme));
            }
            lines.extend(note_line(step, theme));
            lines.extend(collect_key_lines(step, keys, theme));
            lines.extend(opening_lines(step, theme));
            if let Some(pending) = self.pending_on(step.id) {
                lines.extend(permission_lines(pending, keys, theme));
            }
            if let Some(view) = self.follow_up_on(step.id) {
                lines.extend(follow_up_lines(view, theme));
            }
        }
        lines
    }

    /// The runs from the first visible one, each with its steps, and the line index just past the
    /// cursor's entry (0 with no cursor): what the list has to show to keep the cursor in view.
    /// The step cursor takes the theme's accent; [`list_lines_in`](Self::list_lines_in) takes
    /// the tab's.
    #[cfg(test)]
    fn list_lines(&self, keys: &Keys, theme: &Theme) -> (Vec<Line<'static>>, usize) {
        self.list_lines_in(keys, theme, theme.accent)
    }

    /// [`list_lines`](Self::list_lines), the step under the cursor in `accent` (the tab's,
    /// `Ctx::accent`; MOD-85).
    fn list_lines_in(
        &self,
        keys: &Keys,
        theme: &Theme,
        accent: Style,
    ) -> (Vec<Line<'static>>, usize) {
        let cursor = self.entry();
        let step_cursor = self.selected_step();
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut cursor_end = 0;
        for (at, run) in self.runs.iter().enumerate().skip(self.first_visible()) {
            let mut header = run_lines(run, self.cancel_requested(run.id), theme);
            if self.waiting.contains(&run.id) {
                header.push(Line::styled(cells::fit(WAITING_LINE, PANE), theme.warning));
            }
            // MOD-43 M3 P10: the run's own label closes its header.
            if let Some(live) = self.labels.runs.get(&run.id) {
                header.extend(run_liveness_lines(live, theme));
            }
            if cursor == Some(Entry::Run { run: at }) {
                // A run with no step is its own entry (D198); the run grid has no cursor column,
                // so its kind cell is the selection band instead (MOD-115 M4 E9: legible
                // without colour, where the accent alone was not).
                if let Some(kind) = header.first_mut().and_then(|line| line.spans.first_mut()) {
                    kind.style = kind.style.patch(theme.selected);
                }
                cursor_end = lines.len() + header.len();
            }
            lines.extend(header);
            // RV2-L2: the place column's width once per run, not once per step and line.
            let places = place_width(&run.steps);
            for step in &run.steps {
                let on_cursor = step_cursor == Some(step.id);
                lines.extend(step_lines(
                    step,
                    &run.steps,
                    run.target_name.as_deref(),
                    places,
                    on_cursor,
                    accent,
                    theme,
                ));
                lines.extend(tail_line(step, places, theme));
                // MOD-43 M3 P10: with the step's own rows, before the requests it summarises.
                if let Some(live) = self.labels.steps.get(&step.id) {
                    lines.extend(step_liveness_lines(live, theme));
                }
                lines.extend(note_line(step, theme));
                // MOD-132 M3 P10: a parked collect names the key that answers it.
                lines.extend(collect_key_lines(step, keys, theme));
                // MOD-37 M5 (ANA-27 T5): how the step's chat opened, after R-3's reason.
                lines.extend(opening_lines(step, theme));
                // MOD-42 D14: the request's two lines belong to the step, so the cursor's end
                // counts them and the scroll keeps them in view.
                if let Some(pending) = self.pending_on(step.id) {
                    lines.extend(permission_lines(pending, keys, theme));
                }
                // MOD-70 D14: so do the follow-up's.
                if let Some(view) = self.follow_up_on(step.id) {
                    lines.extend(follow_up_lines(view, theme));
                }
                if on_cursor {
                    cursor_end = lines.len();
                }
            }
        }
        (lines, cursor_end)
    }

    /// What a field mode asks, drawn under the run list: its label and its field. The keys that
    /// end it, and the browse row (ANA-26 §8), are the pane's hints since MOD-67 M6 T2
    /// ([`hint_spec`](Self::hint_spec)). A question is a kit modal instead
    /// ([`question`](Self::question)); the rejection note and the follow-up are not questions.
    fn footer(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        match &self.mode {
            Mode::RejectNote { field, .. } => vec![
                Line::styled("reject with a note:", theme.title),
                field.line(width, true, theme),
            ],
            Mode::FollowUp { field, .. } => vec![
                Line::styled("follow-up for the running step:", theme.title),
                field.line(width, true, theme),
            ],
            Mode::Browse
            | Mode::Artifact { .. }
            | Mode::ConfirmCancel { .. }
            | Mode::ConfirmCollect { .. }
            | Mode::CloseOut(_)
            | Mode::RunOn(_) => Vec::new(),
        }
    }

    /// What the pane asks in a kit modal (MOD-115 M4 C7): the close-out's naming and typed
    /// stages, and the cancel question (the checklist is drawn as the run-on picker is, MOD-135
    /// M2 D4); `None` in every other mode. Its keys go on the modal's
    /// border, through `keys` and the mode's stack, so the pane draws none while it is up.
    fn question(&self, keys: &Keys) -> Option<Question<'_>> {
        let (title, lines, input) = match &self.mode {
            Mode::ConfirmCancel { .. } => (CANCEL_TITLE, vec![CANCEL_QUESTION.to_owned()], None),
            Mode::ConfirmCollect { ask, .. } => (COLLECT_QUESTION_TITLE, collect_lines(ask), None),
            Mode::CloseOut(CloseOutStage::Naming { checklist, field }) => (
                CLOSE_OUT_TITLE,
                vec![
                    close_out_summary(
                        &checklist.preview,
                        None,
                        checklist.accepted(),
                        checklist.accepted_follow_ups(),
                    ),
                    naming_question(checklist.preview.resolution).to_owned(),
                ],
                Some(field),
            ),
            Mode::CloseOut(CloseOutStage::Typed {
                checklist,
                names,
                field,
            }) => (
                CLOSE_OUT_TITLE,
                vec![
                    close_out_summary(
                        &checklist.preview,
                        names.as_deref(),
                        checklist.accepted(),
                        checklist.accepted_follow_ups(),
                    ),
                    format!("type {} to close it:", checklist.preview.key),
                ],
                Some(field),
            ),
            _ => return None,
        };
        Some(Question {
            title,
            lines,
            input,
            hint: keys.hint(self.stack(), self.hint_spec()),
        })
    }

    /// The current mode's keys (ANA-26 §8, MOD-67 M5): browsing, the list's, the flow's, or an
    /// item with no run's; a question's or a field's; the document view's. Rendered through
    /// [`stack`](Self::stack), so a rebound key shows its own chord.
    fn hint_spec(&self) -> HintSpec {
        match &self.mode {
            Mode::Browse if self.runs.is_empty() => RUNS_EMPTY_HINT,
            Mode::Browse => match self.view {
                View::List => RUNS_LIST_HINT,
                View::Flow => RUNS_FLOW_HINT,
            },
            Mode::Artifact { .. } => ARTIFACT_HINT,
            Mode::RejectNote { .. } => REJECT_HINT,
            Mode::FollowUp { .. } => FOLLOW_UP_HINT,
            Mode::ConfirmCancel { .. } => CONFIRM_CANCEL_HINT,
            Mode::ConfirmCollect { .. } => CONFIRM_COLLECT_HINT,
            Mode::CloseOut(CloseOutStage::Counting) => COUNTING_HINT,
            Mode::CloseOut(CloseOutStage::Checklist(checklist)) if checklist.has_rows() => {
                CHECKLIST_HINT
            }
            Mode::CloseOut(CloseOutStage::Checklist(_)) => WARN_HINT,
            Mode::CloseOut(CloseOutStage::Naming { .. }) => NAMING_HINT,
            Mode::CloseOut(CloseOutStage::Typed { .. }) => TYPED_HINT,
            Mode::CloseOut(CloseOutStage::InFlight) => IN_FLIGHT_HINT,
            Mode::RunOn(stage) => stage.hint_spec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, Emit, TopBarState};
    use crate::keys::{KeyChord, Keys};
    use crate::run_worker::{RunActions, RunFrame, StepActions};
    use crate::store_worker::Origin;
    use chrono::TimeDelta;
    use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use htui_core::fixtures::{demo_at, ids};
    use htui_core::model::{BoxChoice, BoxChoices, BoxId, Executor};
    use htui_core::model::{
        CAPTURE_POSITION, COLLECT_POSITION, PREPARE_POSITION, REVALIDATE_POSITION, Status, TargetId,
    };
    use htui_core::model::{CollectConsent, RepoId};
    use htui_core::model::{
        FOLLOW_UP_EMPTY, FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_CANCELLED,
        FOLLOW_UP_SESSION_ENDED, GateOutcome, PermissionStatus, ProjectRef, RelaySessionId,
        RunCommandId, Scope, executor_scrub_refusal,
    };
    use htui_core::model::{LivenessRead, LivenessWindows, RunEvidence, StepEvidence, WaitBox};
    use htui_core::seed::LOCAL_TARGET_NAME;
    use htui_core::store::{MemStore, ReadStore};
    use htui_orch::Rest;
    use htui_worker::CollectQuestion;
    use serde_json::json;

    /// Everything a `Ctx` borrows, kept alive for the length of a test.
    struct Shell {
        scope: Scope,
        projects: Vec<ProjectRef>,
        top_bar: TopBarState,
        keys: Keys,
        theme: Theme,
        emit: Emit,
    }

    impl Shell {
        fn new() -> Self {
            Self {
                scope: Scope {
                    workspace_id: ids::WORKSPACE_PLATFORM,
                    project_ids: Vec::new(),
                },
                projects: Vec::new(),
                top_bar: TopBarState::default(),
                keys: Keys::compiled().clone(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &self.projects,
                &self.top_bar,
                &self.keys,
                &self.theme,
                Origin::Tab(crate::ui::tabs::BacklogTab::ID),
                &self.emit,
            )
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// The fixture's finished `FEAT-1` walk: one run (`RUN_1`), four steps. MOD-144's demo also
    /// gives `FEAT-1` the stepless rework run `RUN_4` (its state `running`); these cases draw the
    /// walk, so it is left out.
    async fn feat_1_runs() -> Vec<RunSummary> {
        MemStore::demo()
            .runs(ids::HTUI_FEAT_1)
            .await
            .expect("the memory store never fails")
            .into_iter()
            .filter(|run| run.id == ids::RUN_1)
            .collect()
    }

    /// A Runs pane holding the fixture's `FEAT-1` runs: one run, four steps. What the reply made
    /// it ask for (its subscription and its verdicts) is drained.
    async fn pane(shell: &Shell) -> RunsTab {
        let runs = feat_1_runs().await;
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    #[tokio::test]
    async fn a_runs_reply_puts_the_cursor_on_the_first_step() {
        let shell = Shell::new();
        let pane = pane(&shell).await;
        assert_eq!(pane.entries().len(), 4, "the FEAT-1 run has four steps");
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
    }

    #[tokio::test]
    async fn the_step_cursor_moves_and_clamps_at_both_ends() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;

        assert_eq!(
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

        for _ in 0..8 {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        }
        assert_eq!(
            pane.selected_step(),
            Some(ids::STEP_REVIEW),
            "the cursor stops on the last step rather than running off it"
        );

        for _ in 0..8 {
            pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        }
        assert_eq!(
            pane.selected_step(),
            Some(ids::STEP_PRD),
            "and stops on the first going back"
        );
    }

    /// MOD-115 M2 §7: with the detail focused the list's motion moves the step cursor, a row as
    /// `J` and `K` do, or to either end; nothing is asked of the store.
    #[tokio::test]
    async fn a_step_moves_the_step_cursor_as_j_and_k_do() {
        use crate::ui::kit::scroll::Step;

        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        assert_eq!(pane.step(Step::Down, &shell.ctx()), Handled::Consumed);
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN), "a row, as `J`");
        assert_eq!(pane.step(Step::Bottom, &shell.ctx()), Handled::Consumed);
        assert_eq!(
            pane.selected_step(),
            Some(ids::STEP_REVIEW),
            "the last step"
        );
        assert_eq!(pane.step(Step::Down, &shell.ctx()), Handled::Consumed);
        assert_eq!(pane.selected_step(), Some(ids::STEP_REVIEW), "clamped");
        assert_eq!(pane.step(Step::Top, &shell.ctx()), Handled::Consumed);
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD), "the first step");
        assert_eq!(pane.step(Step::Up, &shell.ctx()), Handled::Consumed);
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD), "clamped");
        assert!(shell.emit.take().is_empty(), "a cursor move reads nothing");
    }

    #[tokio::test]
    async fn enter_emits_a_replay_of_the_step_under_the_cursor() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());

        assert_eq!(
            pane.on_key(key(KeyCode::Enter), &mut shell.ctx()),
            Handled::Consumed
        );
        let emitted = shell.emit.take();
        assert_eq!(emitted.len(), 1);
        assert!(
            matches!(&emitted[0], Action::Replay { step_id } if *step_id == ids::STEP_PLAN),
            "the pane names the step and nothing else: {:?}",
            emitted[0]
        );
    }

    /// A pane with nothing to replay consumes neither `Enter` nor a cursor it does not have, so
    /// the Backlog tab's own keys are what answer it.
    #[tokio::test]
    async fn a_pane_with_no_step_passes_enter_on() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_ANA_2));

        assert_eq!(pane.selected_step(), None);
        assert_eq!(
            pane.on_key(key(KeyCode::Enter), &mut shell.ctx()),
            Handled::Pass
        );
        assert!(shell.emit.is_empty());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        assert_eq!(pane.selected_step(), None, "nothing to move over");
    }

    /// The width a detail pane has at the 100x30 the snapshots render at: hazard H-26 is that the
    /// second line clips, and a narrower or wider test area would not see it.
    const PANE_WIDTH: u16 = 43;

    /// The pane drawn at [`PANE_WIDTH`], one `String` per row, trailing blanks trimmed.
    fn lines(pane: &RunsTab, shell: &Shell) -> Vec<String> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(PANE_WIDTH, 16))
            .expect("the test backend is constructible");
        term.draw(|frame| pane.render(frame, frame.area(), &shell.ctx()))
            .expect("the pane draws");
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

    /// The char column `needle` starts at in `line`: the grid is counted in characters, and the
    /// cursor, the gate's `—` and a cut's `…` are several bytes each.
    fn column(line: &str, needle: &str) -> Option<usize> {
        line.find(needle).map(|byte| line[..byte].chars().count())
    }

    /// D106: the fixture's `implement` step is the one with a `trim_record`, and its figure leads
    /// the tail of the step's second line, after the gate (the run has no place column).
    #[tokio::test]
    async fn a_step_with_a_trim_record_takes_two_lines() {
        let shell = Shell::new();
        let pane = pane(&shell).await;
        let lines = lines(&pane, &shell);
        let at = lines
            .iter()
            .position(|line| line.contains("implement"))
            .expect("the `implement` step is listed");
        let second = lines
            .get(at + 1)
            .expect("the `implement` row has a second line");
        assert!(
            second.contains("~36k"),
            "the figure sits on the step's second line, not on the row above: {second:?}"
        );
        assert_eq!(
            column(second, "~36k"),
            Some(INDENT + GATE_WIDTH + 1),
            "and after the gate: the tail leads with the figure"
        );
    }

    /// MOD-80 D1: a running run or step is `running`, a parked one a `warning`; cyan is focus.
    #[test]
    fn run_and_step_statuses_take_the_running_and_warning_roles() {
        let theme = Theme::default();
        assert_eq!(run_style(&theme, RunStatus::Running), theme.running);
        assert_eq!(
            run_style(&theme, RunStatus::AwaitingApproval),
            theme.warning
        );
        assert_eq!(step_style(&theme, StepStatus::Running), theme.running);
        assert_eq!(
            step_style(&theme, StepStatus::AwaitingApproval),
            theme.warning
        );
    }

    /// The `!` is `trimmed`, the figure is `estimated_after`, and neither clips at [`PANE_WIDTH`]
    /// (hazard H-26).
    #[tokio::test]
    async fn the_figure_is_thousands_with_a_bang_when_trimmed() {
        let shell = Shell::new();
        let pane = pane(&shell).await;
        assert!(
            lines(&pane, &shell)
                .iter()
                .any(|line| line.contains("~36k !")),
            "the demo record is 35 988 tokens with four dropped sections"
        );

        assert_eq!(figure(812), "~812", "under a thousand is exact");
        assert_eq!(figure(999), "~999");
        assert_eq!(figure(1_000), "~1k");
        assert_eq!(
            figure(35_988),
            "~36k",
            "thousands round rather than truncate"
        );
        assert_eq!(figure(35_499), "~35k");
        assert_eq!(figure(999_499), "~999k");
        assert_eq!(figure(999_500), "~1.0M", "and never render as `~1000k`");
        assert_eq!(figure(1_234_567), "~1.2M");
        assert_eq!(figure(0), "~0");
        assert_eq!(
            figure(-7),
            "~-7",
            "a malformed record renders, it does not panic"
        );
        assert_eq!(figure(35_988), "~36k");

        // Hazard H-26 over the whole domain, not just the plausible part of it: `estimated_after`
        // is an untyped `JSONB` number and the cell it lands in does not grow.
        for tokens in [0, 999, 1_000, 999_500, 35_988, i32::MAX, i32::MIN] {
            let step = RunStepSummary {
                prompt_tokens: Some(tokens),
                trimmed: true,
                ..feat_1_runs().await[0].steps[0].clone()
            };
            let rendered = indicator(&step).expect("a step with a figure has a second line");
            assert!(
                cell_width(&rendered) <= INDICATOR_WIDTH,
                "`{rendered}` does not fit the narrowest tail"
            );
        }
    }

    /// MOD-76 D3 (R-44): a trailing `-YYYYMMDD` goes, then a leading `{agent}-`.
    #[test]
    fn the_model_loses_its_date_and_its_agent_prefix() {
        assert_eq!(
            who(Some("claude"), Some("claude-sonnet-4-5-20250929")),
            "claude/sonnet-4-5"
        );
        assert_eq!(
            who(Some("x"), Some("sonnet-4-5-20250929")),
            "x/sonnet-4-5",
            "the date goes without a prefix to strip"
        );
        assert_eq!(
            who(Some("claude"), Some("claude-sonnet-4-5")),
            "claude/sonnet-4-5",
            "the prefix goes without a date to drop"
        );
    }

    /// MOD-76 D3.3 (R-44): a model no rule matches is kept, and so is one a rule would empty.
    #[test]
    fn a_model_no_rule_matches_or_would_empty_is_kept() {
        for (agent, model) in [
            ("claude", "sonnet"),
            ("agy", "default"),
            ("scripted", "sonnet"),
        ] {
            assert_eq!(who(Some(agent), Some(model)), format!("{agent}/{model}"));
        }
        assert_eq!(
            who(Some("claude"), Some("claude-")),
            "claude/claude-",
            "the prefix alone is kept"
        );
        assert_eq!(
            who(Some("claude"), Some("-20250929")),
            "claude/-20250929",
            "the date alone is kept"
        );
        for tail in ["-2025092", "-202509290", "-2025092x"] {
            let model = format!("sonnet{tail}");
            assert_eq!(
                who(Some("claude"), Some(&model)),
                format!("claude/{model}"),
                "`{tail}` is not eight digits"
            );
        }
    }

    /// MOD-76 D3.4 (R-44): a missing agent or model is still [`PENDING`].
    #[test]
    fn a_missing_agent_or_model_is_a_dash() {
        assert_eq!(who(None, Some("m")), "\u{2014}/m");
        assert_eq!(who(Some("a"), None), "a/\u{2014}");
        assert_eq!(who(None, None), "\u{2014}/\u{2014}");
    }

    /// MOD-76 D3 (R-44): `claude/sonnet-4-5` (17 columns) fits beside `~36k ! ` in the 24-column
    /// tail, uncut.
    #[tokio::test]
    async fn an_abbreviated_model_fits_beside_the_widest_indicator() {
        let step = RunStepSummary {
            prompt_tokens: Some(35_988),
            trimmed: true,
            agent_name: Some("claude".to_owned()),
            model: Some("claude-sonnet-4-5-20250929".to_owned()),
            ..feat_1_runs().await[0].steps[0].clone()
        };
        let theme = Theme::default();
        let [_, second] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            false,
            theme.accent,
            &theme,
        );
        assert_eq!(second.width(), PANE, "{:?}", text(&second));
        let rendered = text(&second);
        assert!(
            rendered.trim_end().ends_with("~36k ! claude/sonnet-4-5"),
            "{rendered:?}"
        );
        assert!(
            !rendered.contains('\u{2026}'),
            "nothing is cut: {rendered:?}"
        );
    }

    /// Every step is two lines (D169), whether or not it has a prompt record: the second line
    /// always carries the gate and the agent/model, so the figure no longer decides the height.
    #[tokio::test]
    async fn every_step_takes_two_lines() {
        let shell = Shell::new();
        let pane = pane(&shell).await;
        let lines = lines(&pane, &shell);
        for phase in ["prd", "plan", "implement", "review"] {
            let at = lines
                .iter()
                .position(|line| line.contains(phase))
                .unwrap_or_else(|| panic!("the `{phase}` step is listed"));
            let next = lines.get(at + 1).map_or("", String::as_str);
            let gate = next
                .chars()
                .skip(INDENT)
                .take(GATE_WIDTH)
                .collect::<String>();
            assert!(
                next.chars().take(INDENT).all(|c| c == ' ') && !gate.trim().is_empty(),
                "`{phase}`'s second line starts with its gate at the status column: {next:?}"
            );
        }
        assert_eq!(
            lines.iter().filter(|line| line.contains('~')).count(),
            1,
            "exactly one step carries a prompt figure"
        );
        assert_eq!(
            lines.iter().filter(|line| !line.is_empty()).count(),
            2 + 2 + 4 * 2,
            "the header, the run and four two-line steps (ANA-26 §8's browse row is the shell's \
             hint row since MOD-67 M6 T2)"
        );
    }

    /// R-3: a parked step's reason takes a third line under its two, indented to the status
    /// column; a step without a note keeps two.
    #[tokio::test]
    async fn a_parked_step_shows_its_reason_on_a_third_line() {
        const NOTE: &str = "judge failed: orderings disagree";
        let shell = Shell::new();
        let mut runs = feat_1_runs().await;
        runs[0].steps[2].status = StepStatus::AwaitingApproval;
        runs[0].steps[2].gate_note = Some(NOTE.to_owned());
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let _ = shell.emit.take();
        let lines = lines(&pane, &shell);
        let at = lines
            .iter()
            .position(|line| line.contains("implement"))
            .expect("the `implement` step is listed");
        let third = lines.get(at + 2).expect("the parked step has a third line");
        assert!(
            third.starts_with(&" ".repeat(INDENT)) && third.contains(NOTE),
            "the reason sits on the third line, indented: {third:?}"
        );
        assert!(
            !lines.get(at + 3).is_some_and(|line| line.contains(NOTE)),
            "once"
        );
        assert_eq!(
            lines.iter().filter(|line| !line.is_empty()).count(),
            2 + 2 + 4 * 2 + 1,
            "only the parked step with a note grew"
        );
    }

    /// MOD-80 review M1: what waits on a person reads as a warning, not as focus: a pending
    /// cancel, a parked step's reason, the `asks:` line and the waiting-for-the-walk line.
    #[tokio::test]
    async fn the_lines_that_need_a_person_are_warnings() {
        let theme = Theme::default();
        // The styled, non-blank spans of `line`.
        let styles = |line: &Line<'static>| -> Vec<Style> {
            line.spans
                .iter()
                .filter(|span| !span.content.trim().is_empty())
                .map(|span| span.style)
                .collect()
        };
        let run = feat_1_runs().await.remove(0);
        let lines = run_lines(&run, true, &theme);
        let cancel = lines
            .iter()
            .find(|line| text(line).trim() == CANCEL_REQUESTED_LINE)
            .expect("a pending cancel has its line");
        assert_eq!(styles(cancel), [theme.warning], "cancel requested");

        let mut step = run.steps[0].clone();
        step.status = StepStatus::AwaitingApproval;
        step.gate_note = Some("needs a second look".to_owned());
        let note = note_line(&step, &theme).expect("a parked step with a note has a line");
        assert_eq!(styles(&note), [theme.warning], "the parked reason");

        let pending = pending_on(
            ids::RUN_1,
            ids::STEP_PRD,
            Some("execute: cargo test"),
            two_options(),
        );
        let [asks, _] = permission_lines(&pending, Keys::compiled(), &theme);
        assert_eq!(styles(&asks), [theme.warning], "the asks: line");

        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_reply(
            &StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run: Some(ids::RUN_1),
                kind: FrameKind::Waiting,
            }),
            &mut shell.ctx(),
        );
        let (listed, _) = pane.list_lines(Keys::compiled(), &theme);
        let waiting = listed
            .iter()
            .find(|line| text(line).trim() == WAITING_LINE)
            .expect("the list shows the wait");
        assert_eq!(waiting.style, theme.warning, "the list's waiting line");
        let run = pane
            .runs
            .iter()
            .find(|run| run.id == ids::RUN_1)
            .expect("RUN_1 is listed");
        let head = pane.flow_head(run, Keys::compiled(), &theme);
        let waiting = head
            .iter()
            .find(|line| text(line).trim() == WAITING_LINE)
            .expect("the flow head shows the wait");
        assert_eq!(waiting.style, theme.warning, "the flow head's waiting line");
    }

    /// R-3: the reason line is the pane's 43 columns whatever the note holds, cut with
    /// `cells::ELLIPSIS`.
    #[tokio::test]
    async fn a_reason_line_is_forty_three_columns_whatever_the_note() {
        let theme = Theme::default();
        let mut step = feat_1_runs().await[0].steps[0].clone();
        step.status = StepStatus::AwaitingApproval;
        let note = format!("first\nsecond\tthird {}", "x".repeat(300));
        step.gate_note = Some(note);
        let line = note_line(&step, &theme).expect("a parked step with a note has a line");
        assert_eq!(line.width(), PANE);
        assert!(text(&line).ends_with(cells::ELLIPSIS), "{:?}", text(&line));
        assert!(text(&line).chars().all(|c| !c.is_control()));
        step.gate_note = Some(String::new());
        assert!(note_line(&step, &theme).is_none(), "an empty note is none");
        step.gate_note = Some("a note".to_owned());
        step.status = StepStatus::Running;
        assert!(note_line(&step, &theme).is_none(), "only a parked step");
    }

    /// The text of the list's lines, trailing blanks trimmed: every line, where [`lines`] stops at
    /// the test terminal's sixteen rows.
    fn list_text(pane: &RunsTab, theme: &Theme) -> Vec<String> {
        pane.list_lines(Keys::compiled(), theme)
            .0
            .iter()
            .map(|line| text(line).trim_end().to_owned())
            .collect()
    }

    /// MOD-37 M5 (ANA-27 T5): a step whose promoted chat opened without its context carries two
    /// more lines, verbatim and indented to the status column, after R-3's reason when both exist.
    /// `resumed` adds nothing, and the lines show at any status.
    #[tokio::test]
    async fn an_opening_without_its_context_adds_two_lines_under_the_step() {
        const NOTE: &str = "judge failed: orderings disagree";
        let shell = Shell::new();
        let mut runs = feat_1_runs().await;
        runs[0].steps[2].status = StepStatus::AwaitingApproval;
        runs[0].steps[2].gate_note = Some(NOTE.to_owned());
        runs[0].steps[2].opening = Some(StepOpening::ResumeFailed);
        runs[0].steps[1].opening = Some(StepOpening::Resumed);
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        let _ = shell.emit.take();
        let lines = lines(&pane, &shell);
        let at = lines
            .iter()
            .position(|line| line.contains("implement"))
            .expect("the `implement` step is listed");
        assert!(
            lines[at + 2].contains(NOTE),
            "R-3's reason comes first: {lines:#?}"
        );
        assert_eq!(lines[at + 3], "    resume failed; context not carried;");
        assert_eq!(lines[at + 4], "    handoff prompt only");
        assert_eq!(
            lines.iter().filter(|line| !line.is_empty()).count(),
            2 + 2 + 4 * 2 + 1 + 2,
            "only the parked step grew: its reason and its two opening lines; `resumed` adds none"
        );

        // A step that is done still says how its chat opened. Seventeen lines are more than the
        // test terminal's rows, so the list itself is read.
        runs[0].steps[0].opening = Some(StepOpening::Handoff);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let _ = shell.emit.take();
        let lines = list_text(&pane, &shell.theme);
        let at = lines
            .iter()
            .position(|line| line.contains("prd"))
            .expect("the `prd` step is listed");
        assert_eq!(lines[at + 2], "    context not carried;");
        assert_eq!(lines[at + 3], "    handoff prompt only");
        assert_eq!(lines.len(), 2 + 4 * 2 + 1 + 2 + 2, "{lines:#?}");
    }

    /// MOD-37 M5 (blueprint H-3, A-6): neither opening sentence fits the 35 free columns whole, so
    /// each is two lines split at `; `, verbatim, and no line is cut or wider than the pane.
    #[tokio::test]
    async fn opening_lines_fit_the_pane_and_are_never_cut() {
        let theme = Theme::default();
        let mut step = feat_1_runs().await[0].steps[0].clone();
        for (opening, parts) in [
            (StepOpening::Handoff, OPENING_HANDOFF),
            (StepOpening::ResumeFailed, OPENING_RESUME_FAILED),
        ] {
            step.opening = Some(opening);
            let lines = opening_lines(&step, &theme);
            assert_eq!(lines.len(), 2, "{opening}: two lines");
            for (line, part) in lines.iter().zip(parts) {
                assert!(line.width() <= PANE, "{opening}: {:?}", text(line));
                let shown = text(line);
                assert!(!shown.trim_end().ends_with(cells::ELLIPSIS), "{shown:?}");
                assert_eq!(
                    shown.trim_end(),
                    format!("{}{part}", " ".repeat(INDENT)),
                    "{opening}: verbatim, at the status column"
                );
            }
        }
        for opening in [Some(StepOpening::Resumed), None] {
            step.opening = opening;
            assert!(opening_lines(&step, &theme).is_empty(), "{opening:?}");
        }
        assert_eq!(
            OPENING_HANDOFF.join(" "),
            htui_orch::promote::CONTEXT_NOT_CARRIED
        );
        assert_eq!(
            OPENING_RESUME_FAILED.join(" "),
            format!("resume failed; {}", htui_orch::promote::CONTEXT_NOT_CARRIED)
        );
    }

    /// The text of a line, spans joined.
    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// A 40-character agent name.
    const LONG_AGENT: &str = "an-agent-whose-name-is-forty-characters!";

    /// A 60-character model id.
    const LONG_MODEL: &str = "a-model-id-sixty-characters-long-which-no-column-could-hold-";

    /// Every fixture step, plus the synthetic extremes of blueprint §9.6.
    async fn extremes() -> Vec<RunStepSummary> {
        let mut steps = feat_1_runs().await[0].steps.clone();
        let base = steps[0].clone();
        steps.push(RunStepSummary {
            phase_name: "research:judge".to_owned(),
            position: 123,
            attempt: 45,
            fanout_index: -1,
            ..base.clone()
        });
        steps.push(RunStepSummary {
            status: StepStatus::AwaitingApproval,
            gate_outcome: Some(GateOutcome::Rejected),
            promoted_at: Some(demo_at(1, 0)),
            selected: Some(true),
            ..base.clone()
        });
        steps.push(RunStepSummary {
            prompt_tokens: Some(i32::MIN),
            trimmed: true,
            agent_name: Some(LONG_AGENT.to_owned()),
            model: Some(LONG_MODEL.to_owned()),
            ..base.clone()
        });
        steps.push(RunStepSummary {
            usage: Some(json!({ "cost_micros": i64::MAX })),
            started_at: Some(demo_at(0, 0)),
            finished_at: Some(demo_at(0, 0) + TimeDelta::hours(1_000)),
            ..base.clone()
        });
        steps.push(RunStepSummary {
            usage: Some(json!({ "input_tokens": i64::MAX, "output_tokens": i64::MAX })),
            status: StepStatus::Superseded,
            ..base.clone()
        });
        // MOD-76 D3 (R-44): the widest indicator beside a dated, agent-prefixed model.
        steps.push(RunStepSummary {
            prompt_tokens: Some(35_988),
            trimmed: true,
            agent_name: Some("claude".to_owned()),
            model: Some("claude-sonnet-4-5-20250929".to_owned()),
            ..base
        });
        steps
    }

    /// D169, D197: every step line is exactly the pane's 43 columns, with each field in its own
    /// column (MOD-115 M4 E10): phase at 2, status mark at 18, usage at 31 and duration at 38;
    /// the second line's place column as wide as the run's widest place.
    #[tokio::test]
    async fn every_step_row_fits_forty_three_columns() {
        let theme = Theme::default();
        let steps = extremes().await;
        let places = place_width(&steps);
        assert_eq!(
            places,
            cell_width("try 45 \u{b7} judge"),
            "the judge's place is the widest"
        );
        for step in &steps {
            for on_cursor in [false, true] {
                let [first, second] = step_lines(
                    step,
                    &steps,
                    None,
                    place_width(&steps),
                    on_cursor,
                    theme.accent,
                    &theme,
                );
                let wrapped = tail_line(step, place_width(&steps), &theme);
                for line in [&first, &second].into_iter().chain(wrapped.as_ref()) {
                    assert_eq!(
                        line.width(),
                        PANE,
                        "{:?} is not {PANE} columns wide",
                        text(line)
                    );
                }
                let chars: Vec<char> = text(&first).chars().collect();
                for gap in [1, 17, 30, 37] {
                    assert_eq!(
                        chars[gap], ' ',
                        "column {gap} separates two cells: {chars:?}"
                    );
                }
                let cell = |from: usize, to: usize| -> String {
                    chars[from..to].iter().collect::<String>().trim().to_owned()
                };
                assert_eq!(
                    cell(2, 17),
                    cells::fit(&step.phase_name, PHASE_WIDTH).trim(),
                    "the phase starts at column 2"
                );
                assert_eq!(
                    cell(18, 30),
                    mark_text(label::step_status(step.status)),
                    "the status mark starts at column 18"
                );
                assert_eq!(cell(31, 37), usage_cell(step.usage.as_ref()), "usage at 31");
                assert_eq!(cell(38, 43), duration_cell(step), "duration at 38");
                assert_eq!(chars[0], if on_cursor { '\u{25b8}' } else { ' ' });

                let tail: Vec<char> = text(&second).chars().collect();
                assert!(tail[..INDENT].iter().all(|c| *c == ' '), "{tail:?}");
                assert_eq!(tail[INDENT + places], ' ', "{tail:?}");
                assert_eq!(tail[INDENT + places + 1 + GATE_WIDTH], ' ', "{tail:?}");
            }
        }

        assert!(
            text(&judge_line(&steps, &theme)).starts_with("    try 45 \u{b7} judge"),
            "the judge's place opens its second line: {:?}",
            text(&judge_line(&steps, &theme))
        );
        let [_, gate] = step_lines(
            &steps[5],
            &steps,
            None,
            place_width(&steps),
            false,
            theme.accent,
            &theme,
        );
        assert!(
            text(&gate).contains("rejected*\u{2713}"),
            "promoted and selected both mark the gate: {:?}",
            text(&gate)
        );
        // Repair 1: beside the judge's 14-cell place the long tail wraps to its own line.
        let long = tail_line(&steps[6], place_width(&steps), &theme)
            .expect("a long tail beside a place wraps");
        assert!(
            text(&long).trim_end().ends_with('\u{2026}'),
            "a long agent/model is cut with `…`: {:?}",
            text(&long)
        );
        assert!(text(&long).contains("~-2147.5M !"), "{:?}", text(&long));
    }

    /// The second line of [`extremes`]'s judge.
    fn judge_line(steps: &[RunStepSummary], theme: &Theme) -> Line<'static> {
        let [_, second] = step_lines(
            &steps[4],
            steps,
            None,
            place_width(steps),
            false,
            theme.accent,
            theme,
        );
        second
    }

    /// E10: the place names the fan-out candidates from one, and the judge by its word; a step
    /// alone in its slot has none, and its line opens with the phase.
    #[tokio::test]
    async fn a_fanout_slot_names_its_candidates() {
        let base = feat_1_runs().await[0].steps[0].clone();
        let steps: Vec<RunStepSummary> = [0, 1, -1]
            .into_iter()
            .map(|fanout_index| RunStepSummary {
                position: 2,
                attempt: 1,
                fanout_index,
                ..base.clone()
            })
            .collect();
        let theme = Theme::default();
        let places: Vec<String> = steps
            .iter()
            .map(|step| {
                let [_, second] = step_lines(
                    step,
                    &steps,
                    None,
                    place_width(&steps),
                    false,
                    theme.accent,
                    &theme,
                );
                text(&second)
                    .chars()
                    .skip(INDENT)
                    .take(place_width(&steps))
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        assert_eq!(places, ["candidate 1", "candidate 2", "judge"]);

        let [single, second] = step_lines(
            &base,
            std::slice::from_ref(&base),
            None,
            place_width(std::slice::from_ref(&base)),
            false,
            theme.accent,
            &theme,
        );
        assert!(
            text(&single).starts_with("  prd      "),
            "a step alone in its slot leads with its phase: {:?}",
            text(&single)
        );
        assert!(
            text(&second).starts_with("    approved"),
            "and has no place: {:?}",
            text(&second)
        );
    }

    /// D169: a run with a `failure` gains a third header line, fitted to the pane.
    #[tokio::test]
    async fn a_run_with_a_failure_gets_a_third_line_that_fits() {
        let theme = Theme::default();
        let run = feat_1_runs().await.remove(0);
        assert_eq!(
            run_lines(&run, false, &theme).len(),
            2,
            "no failure, two lines"
        );

        let failed = RunSummary {
            status: RunStatus::Failed,
            failure: Some(format!(
                "stage 3 refused the prompt:\n{}",
                "a sentence far too long for the pane ".repeat(3)
            )),
            ..run
        };
        let lines = run_lines(&failed, false, &theme);
        assert_eq!(lines.len(), 3);
        let third = text(&lines[2]);
        assert_eq!(lines[2].width(), PANE, "{third:?}");
        assert!(
            third.starts_with("stage 3 refused the prompt: a"),
            "{third:?}"
        );
        assert!(third.ends_with('\u{2026}'), "{third:?}");
    }

    /// The run grid (MOD-115 M4 E10): the status column holds the widest run mark, and the mode
    /// runs under the kind and the status; `awaiting_approval` reads `⚠ needs you`.
    #[tokio::test]
    async fn the_run_lines_keep_the_run_grid() {
        let theme = Theme::default();
        let [kind, mode] = header_lines(&theme);
        assert_eq!(
            text(&kind).trim_end(),
            "kind   status      box          started"
        );
        assert_eq!(
            text(&mode).trim_end(),
            format!("mode{}finished", " ".repeat(28))
        );

        let run = feat_1_runs().await.remove(0);
        let lines = run_lines(&run, false, &theme);
        assert_eq!(
            text(&lines[0]).trim_end(),
            "graph  \u{25cf} done      DESKTOP-HTUI 09-02 08:00"
        );
        assert_eq!(
            text(&lines[1]).trim_end(),
            format!("manual{}09-02 12:00", " ".repeat(26))
        );

        let parked = RunSummary {
            status: RunStatus::AwaitingApproval,
            finished_at: None,
            ..run
        };
        let lines = run_lines(&parked, false, &theme);
        assert!(
            text(&lines[0]).starts_with("graph  \u{26a0} needs you DESKTOP-HTUI"),
            "{:?}",
            text(&lines[0])
        );
        assert_eq!(
            text(&lines[1]).trim_end(),
            format!("manual{}\u{2014}", " ".repeat(26))
        );
    }

    /// `run` placed on `name` (MOD-130 M4 T2), chosen at the `source` level.
    fn placed(run: RunSummary, id: TargetId, name: &str, source: TargetSource) -> RunSummary {
        RunSummary {
            target_id: Some(id),
            target_name: Some(name.to_owned()),
            target_source: Some(source),
            ..run
        }
    }

    /// MOD-130 M4 P1: a plain local run (the default target, the default source), a chat run and
    /// a run queued before M2 read exactly as they did: no target line.
    #[tokio::test]
    async fn a_local_default_run_adds_no_target_line() {
        let theme = Theme::default();
        let run = feat_1_runs().await.remove(0);
        assert_eq!(run_lines(&run, false, &theme).len(), 2, "no target: chat");
        let local = placed(
            run,
            LOCAL_TARGET_ID,
            LOCAL_TARGET_NAME,
            TargetSource::Default,
        );
        assert!(target_line(&local, &theme).is_none());
        assert_eq!(run_lines(&local, false, &theme).len(), 2);
    }

    /// P1: a local run a level pinned names its target and the level.
    #[tokio::test]
    async fn a_pinned_local_run_names_its_target_and_level() {
        let theme = Theme::default();
        let run = placed(
            feat_1_runs().await.remove(0),
            LOCAL_TARGET_ID,
            LOCAL_TARGET_NAME,
            TargetSource::Project,
        );
        let lines = run_lines(&run, false, &theme);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            text(&lines[2]).trim_end(),
            "runs on this box \u{b7} from project"
        );
    }

    /// P1: a child-box run reads its target and the level, dimmed, under the mode line.
    #[tokio::test]
    async fn a_child_box_run_names_its_target() {
        let theme = Theme::default();
        let run = placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            "docker-here",
            TargetSource::Item,
        );
        let lines = run_lines(&run, false, &theme);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            text(&lines[2]).trim_end(),
            "runs on docker-here \u{b7} from item"
        );
        assert_eq!(lines[2].spans[0].style, theme.dim);
    }

    /// P1: a long target name is clipped to the pane like the lines around it.
    #[tokio::test]
    async fn a_long_target_name_is_clipped_to_the_pane() {
        let theme = Theme::default();
        let run = placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            &"a-target-with-a-very-long-name ".repeat(3),
            TargetSource::Workspace,
        );
        let line = target_line(&run, &theme).expect("a child target names itself");
        assert_eq!(line.width(), PANE, "{:?}", text(&line));
        assert!(text(&line).ends_with('\u{2026}'), "{:?}", text(&line));
        assert!(text(&line).starts_with("runs on a-target-with"));
    }

    /// P1: a target whose row no longer answers still shows the line.
    #[tokio::test]
    async fn a_missing_target_row_reads_a_removed_target() {
        let theme = Theme::default();
        let run = RunSummary {
            target_id: Some(TargetId::new()),
            target_name: None,
            target_source: Some(TargetSource::Settings),
            ..feat_1_runs().await.remove(0)
        };
        let line = target_line(&run, &theme).expect("the line stays");
        assert_eq!(
            text(&line).trim_end(),
            "runs on a removed target \u{b7} from settings"
        );
    }

    /// D17: a chat run has no target, so nothing is shown for it.
    #[tokio::test]
    async fn a_chat_run_adds_no_target_line() {
        let theme = Theme::default();
        let run = RunSummary {
            target_id: None,
            target_name: None,
            target_source: None,
            ..feat_1_runs().await.remove(0)
        };
        assert!(target_line(&run, &theme).is_none());
    }

    /// A failed run reads header, mode, target, failure.
    #[tokio::test]
    async fn a_failed_run_reads_the_target_before_the_failure() {
        let theme = Theme::default();
        let run = RunSummary {
            status: RunStatus::Failed,
            failure: Some("stage 3 refused the prompt".to_owned()),
            ..placed(
                feat_1_runs().await.remove(0),
                TargetId::new(),
                "docker-here",
                TargetSource::Item,
            )
        };
        let lines = run_lines(&run, true, &theme);
        let rows: Vec<String> = lines
            .iter()
            .map(|line| text(line).trim_end().to_owned())
            .collect();
        assert_eq!(lines.len(), 5, "{rows:#?}");
        assert!(rows[2].starts_with("runs on docker-here"), "{rows:#?}");
        assert_eq!(rows[3], "cancel requested", "{rows:#?}");
        assert_eq!(rows[4], "stage 3 refused the prompt", "{rows:#?}");
    }

    /// A Runs pane over `FEAT-1`'s run, placed on a child box's target.
    async fn child_box_pane(shell: &Shell) -> RunsTab {
        let run = placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            "docker-here",
            TargetSource::Item,
        );
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    /// The list with a child-box run, snapshot.
    #[tokio::test]
    async fn the_list_names_a_child_box_target() {
        let shell = Shell::new();
        let pane = child_box_pane(&shell).await;
        insta::assert_snapshot!(
            "the_list_names_a_child_box_target",
            drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
        );
    }

    /// The flow head with a child-box run, snapshot.
    #[tokio::test]
    async fn the_flow_head_names_a_child_box_target() {
        let shell = Shell::new();
        let mut pane = child_box_pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        insta::assert_snapshot!(
            "the_flow_head_names_a_child_box_target",
            drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
        );
    }

    /// MOD-132 M3 P7: each reserved position names its stage, pinned against the engine's
    /// constants; no other position names one.
    #[test]
    fn stage_of_maps_each_reserved_position_to_its_key() {
        assert_eq!(stage_of(CAPTURE_POSITION), Some(CAPTURE_KEY));
        assert_eq!(stage_of(PREPARE_POSITION), Some(PREPARE_KEY));
        assert_eq!(stage_of(COLLECT_POSITION), Some(COLLECT_KEY));
        assert_eq!(stage_of(REVALIDATE_POSITION), Some(REVALIDATE_KEY));
        for (at, key) in (-5..).zip(STAGE_KEYS) {
            assert_eq!(stage_of(at), Some(key), "position {at}");
        }
        for position in [i32::MIN, -6, 0, 1, i32::MAX] {
            assert_eq!(stage_of(position), None, "position {position}");
        }
    }

    /// MOD-166 M2 D1, A6: revalidate is drawn after capture, which is after collect, after the
    /// nodes, after pick and prepare.
    #[test]
    fn stage_band_puts_revalidate_after_capture() {
        let bands = [
            stage_band(-3),
            stage_band(PREPARE_POSITION),
            stage_band(0),
            stage_band(COLLECT_POSITION),
            stage_band(CAPTURE_POSITION),
            stage_band(REVALIDATE_POSITION),
        ];
        assert_eq!(bands, [0, 0, 1, 2, 3, 4]);
    }

    /// The name of the child-box target [`staged_run`] runs on; short enough that
    /// `prepare · box-2` fills the phase column whole.
    const STAGED_TARGET: &str = "box-2";

    /// A stage row at the reserved `position`, its key as its phase, on `base`'s other fields; only
    /// a done one keeps `base`'s times.
    fn stage_step(base: &RunStepSummary, position: i32, status: StepStatus) -> RunStepSummary {
        let settled = status == StepStatus::Done;
        RunStepSummary {
            started_at: base.started_at.filter(|_| settled),
            finished_at: base.finished_at.filter(|_| settled),
            id: StepId::new(),
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: stage_of(position).expect("a reserved position").to_owned(),
            status,
            agent_id: None,
            model: None,
            agent_name: None,
            gate_outcome: None,
            gate_note: None,
            prompt_tokens: None,
            trimmed: false,
            usage: None,
            selected: None,
            promoted_at: None,
            opening: None,
            ..base.clone()
        }
    }

    /// `FEAT-1`'s walk driven on [`STAGED_TARGET`], its steps in the store's order (by position):
    /// capture, prepare and collect, then the four nodes. Prepare is done, the rest pending.
    async fn staged_run() -> RunSummary {
        let run = placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            STAGED_TARGET,
            TargetSource::Item,
        );
        let base = run.steps[0].clone();
        let mut steps = vec![
            stage_step(&base, CAPTURE_POSITION, StepStatus::Pending),
            stage_step(&base, PREPARE_POSITION, StepStatus::Done),
            stage_step(&base, COLLECT_POSITION, StepStatus::Pending),
        ];
        steps.extend(run.steps.iter().cloned());
        RunSummary { steps, ..run }
    }

    /// A Runs pane over `run`, what its reply asked for drained.
    fn pane_over(shell: &Shell, run: RunSummary) -> RunsTab {
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    /// The titles [`staged_run`]'s steps are drawn under, in drawn order: prepare first, the
    /// nodes, collect after the last node, capture last.
    async fn staged_titles() -> Vec<String> {
        let nodes = feat_1_runs().await.remove(0).steps;
        let mut titles = vec![format!("prepare \u{b7} {STAGED_TARGET}")];
        titles.extend(nodes.into_iter().map(|step| step.phase_name));
        titles.extend(["collect branch".to_owned(), "capture".to_owned()]);
        titles
    }

    /// MOD-132 M3 P7: a driven run lists prepare first, collect after the last node and capture
    /// last, whatever the store's order; snapshot.
    #[tokio::test]
    async fn a_driven_run_lists_prepare_first_and_collect_last() {
        let shell = Shell::new();
        let pane = pane_over(&shell, staged_run().await);
        let titles: Vec<String> = pane.runs[0]
            .steps
            .iter()
            .map(|step| step_title(step, Some(STAGED_TARGET)))
            .collect();
        assert_eq!(titles, staged_titles().await);
        let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 24);
        let rows: Vec<&String> = drawn
            .iter()
            .filter(|row| {
                ["prepare", "collect branch", "capture"]
                    .iter()
                    .any(|title| row.contains(title))
            })
            .collect();
        assert_eq!(rows.len(), 3, "{drawn:#?}");
        assert!(rows[0].contains("prepare \u{b7} box-2"), "{drawn:#?}");
        assert!(rows[1].contains("collect branch"), "{drawn:#?}");
        assert!(rows[2].contains("capture"), "{drawn:#?}");
        insta::assert_snapshot!("the_list_names_the_stages", drawn.join("\n"));
    }

    /// MOD-132 M3 P7: the flow draws the stages in the list's order, under the same titles;
    /// snapshot.
    #[tokio::test]
    async fn the_flow_names_the_stages() {
        let shell = Shell::new();
        let mut pane = pane_over(&shell, staged_run().await);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 72);
        let at = |title: &str| {
            drawn
                .iter()
                .position(|row| row.contains(title))
                .unwrap_or_else(|| panic!("{title} is drawn: {drawn:#?}"))
        };
        let (prepare, collect, capture) = (
            at("prepare \u{b7} box-2"),
            at("collect branch"),
            at("capture"),
        );
        let node = at(&staged_titles().await[1]);
        assert!(
            prepare < node && node < collect && collect < capture,
            "{drawn:#?}"
        );
        insta::assert_snapshot!("the_flow_names_the_stages", drawn.join("\n"));
    }

    /// [`staged_run`] with a `revalidate` row after its `capture` row, the store's order (by
    /// position): `status` and `note` are the new row's (MOD-166 M2 T5).
    async fn revalidated_run(status: StepStatus, note: Option<&str>) -> RunSummary {
        let run = staged_run().await;
        let base = run.steps[0].clone();
        let mut row = stage_step(&base, REVALIDATE_POSITION, status);
        row.gate_note = note.map(str::to_owned);
        let mut steps = vec![row];
        steps.extend(run.steps.iter().cloned());
        RunSummary { steps, ..run }
    }

    /// MOD-166 M2 T5: the list names the re-validation row `revalidate` and draws it last, after
    /// `capture`, whether it is done or was skipped; snapshot. The list does not show a stage
    /// row's note (the detail does), so a skipped row draws as a done one (R1b E7): one snapshot.
    #[tokio::test]
    async fn the_list_names_the_revalidate_row_after_capture() {
        let mut done_drawn = None;
        for (name, status, note) in [
            ("done", StepStatus::Done, None),
            (
                "skipped",
                StepStatus::Done,
                Some("skipped: no light model configured"),
            ),
        ] {
            let shell = Shell::new();
            let run = revalidated_run(status, note).await;
            let pane = pane_over(&shell, run);
            let titles: Vec<String> = pane.runs[0]
                .steps
                .iter()
                .map(|step| step_title(step, Some(STAGED_TARGET)))
                .collect();
            let mut expected = staged_titles().await;
            expected.push("revalidate".to_owned());
            assert_eq!(titles, expected, "{name}");
            let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 26);
            let at = |title: &str| {
                drawn
                    .iter()
                    .position(|row| row.contains(title))
                    .unwrap_or_else(|| panic!("{title} is drawn ({name}): {drawn:#?}"))
            };
            assert!(at("capture") < at("revalidate"), "{name}: {drawn:#?}");
            match &done_drawn {
                None => {
                    insta::assert_snapshot!(
                        "the_list_names_the_revalidate_row_done",
                        drawn.join("\n")
                    );
                    done_drawn = Some(drawn);
                }
                Some(done) => assert_eq!(&drawn, done, "{name}: the list shows no note"),
            }
        }
    }

    /// MOD-166 M2 T5: the flow draws `revalidate` after `capture`, under its key.
    #[tokio::test]
    async fn the_flow_draws_the_revalidate_row_after_capture() {
        let shell = Shell::new();
        let mut pane = pane_over(&shell, revalidated_run(StepStatus::Done, None).await);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 90);
        let at = |title: &str| {
            drawn
                .iter()
                .position(|row| row.contains(title))
                .unwrap_or_else(|| panic!("{title} is drawn: {drawn:#?}"))
        };
        assert!(at("collect branch") < at("capture"), "{drawn:#?}");
        assert!(at("capture") < at("revalidate"), "{drawn:#?}");
        insta::assert_snapshot!(
            "the_flow_draws_the_revalidate_row_after_capture",
            drawn.join("\n")
        );
    }

    /// MOD-132 M3 P7: a prepare whose target has no name reads `prepare`; every stage reads its
    /// title and a node its phase.
    #[tokio::test]
    async fn a_prepare_without_a_target_name_reads_prepare() {
        let run = staged_run().await;
        let at = |position: i32| {
            run.steps
                .iter()
                .find(|step| step.position == position)
                .expect("the stage is in the run")
        };
        assert_eq!(step_title(at(PREPARE_POSITION), None), "prepare");
        assert_eq!(
            step_title(at(PREPARE_POSITION), Some("box-2")),
            "prepare \u{b7} box-2"
        );
        assert_eq!(step_title(at(COLLECT_POSITION), None), "collect branch");
        assert_eq!(step_title(at(CAPTURE_POSITION), None), "capture");
        let base = at(CAPTURE_POSITION);
        let revalidate = stage_step(base, REVALIDATE_POSITION, StepStatus::Pending);
        assert_eq!(step_title(&revalidate, None), "revalidate");
        let pick = RunStepSummary {
            position: -3,
            ..at(PREPARE_POSITION).clone()
        };
        assert_eq!(step_title(&pick, Some("box-2")), "pick");
        let node = at(0);
        assert_eq!(step_title(node, Some("box-2")), node.phase_name);

        let shell = Shell::new();
        let pane = pane_over(
            &shell,
            RunSummary {
                target_name: None,
                ..run.clone()
            },
        );
        let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 24);
        let row = drawn
            .iter()
            .find(|row| row.contains("prepare"))
            .unwrap_or_else(|| panic!("prepare is drawn: {drawn:#?}"));
        assert!(!row.contains('\u{b7}'), "{row:?}");
    }

    /// MOD-132 M3 P7: `J` and `K` walk the steps in the order they are drawn, stages included.
    #[tokio::test]
    async fn the_cursor_walks_the_stages_in_drawn_order() {
        let shell = Shell::new();
        let mut pane = pane_over(&shell, staged_run().await);
        let expected = staged_titles().await;
        let title = |pane: &RunsTab| {
            let (_, step) = pane.entry_step().expect("a step is under the cursor");
            step_title(step, Some(STAGED_TARGET))
        };
        let mut down = vec![title(&pane)];
        for _ in 1..expected.len() {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
            down.push(title(&pane));
            let drawn = lines(&pane, &shell);
            let fitted = cells::fit(&title(&pane), PHASE_WIDTH);
            assert!(
                drawn
                    .iter()
                    .any(|row| row.starts_with(CURSOR) && row.contains(fitted.trim_end())),
                "the cursor row is the step's: {drawn:#?}"
            );
        }
        assert_eq!(down, expected);
        let mut up = vec![title(&pane)];
        for _ in 1..expected.len() {
            pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
            up.push(title(&pane));
        }
        up.reverse();
        assert_eq!(up, expected);
    }

    /// D170: no clock is read in `render`, so a step still running has no duration yet.
    #[tokio::test]
    async fn a_running_step_shows_no_duration() {
        let running = RunStepSummary {
            status: StepStatus::Running,
            finished_at: None,
            ..feat_1_runs().await[0].steps[0].clone()
        };
        assert_eq!(duration_cell(&running), "\u{2026}");
        let theme = Theme::default();
        let [first, _] = step_lines(
            &running,
            std::slice::from_ref(&running),
            None,
            place_width(std::slice::from_ref(&running)),
            false,
            theme.accent,
            &theme,
        );
        assert!(text(&first).ends_with("    \u{2026}"), "{:?}", text(&first));

        let unstarted = RunStepSummary {
            started_at: None,
            ..running
        };
        assert_eq!(duration_cell(&unstarted), PENDING);
    }

    /// D170 over the whole domain: the two cells never outgrow their width.
    #[test]
    fn usage_and_duration_cells_never_exceed_their_width() {
        assert_eq!(usage_cell(None), PENDING);
        assert_eq!(usage_cell(Some(&json!({}))), PENDING);
        assert_eq!(usage_cell(Some(&json!("not an object"))), PENDING);
        assert_eq!(
            usage_cell(Some(&json!({ "cost_micros": 420_000 }))),
            "$0.42"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "cost_micros": 12_340_000 }))),
            "$12.34"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "cost_micros": 123_000_000 }))),
            "$123"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "cost_micros": 100_000_000_000_i64 }))),
            ">$99k"
        );
        assert_eq!(
            usage_cell(Some(
                &json!({ "cost_micros": 0, "input_tokens": 700, "output_tokens": 112 })
            )),
            "812",
            "no cost falls back to tokens"
        );
        assert_eq!(usage_cell(Some(&json!({ "input_tokens": 12_000 }))), "12k");
        assert_eq!(
            usage_cell(Some(&json!({ "output_tokens": 1_234_567 }))),
            "1.2M"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "output_tokens": 999_500 }))),
            "1.0M"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "output_tokens": 45_000_000 }))),
            "45M"
        );
        assert_eq!(
            usage_cell(Some(&json!({ "output_tokens": 1_000_000_000 }))),
            ">999M"
        );
        assert_eq!(usage_cell(Some(&json!({ "input_tokens": -5 }))), PENDING);

        let mut figures = vec![i64::MIN, -1, 0, 1, i64::MAX];
        for exponent in 0..19 {
            let power = 10_i64.pow(exponent);
            figures.extend([power - 1, power, power + power / 2, 5 * power - 1]);
        }
        for figure in figures {
            for document in [
                json!({ "cost_micros": figure }),
                json!({ "input_tokens": figure, "output_tokens": figure }),
                json!({ "input_tokens": figure }),
            ] {
                let cell = usage_cell(Some(&document));
                assert!(
                    cell_width(&cell) <= USAGE_WIDTH,
                    "`{cell}` from {document} is wider than {USAGE_WIDTH}"
                );
            }
        }

        let base = RunStepSummary {
            id: StepId::new(),
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: None,
            model: None,
            status: StepStatus::Done,
            gate_outcome: None,
            started_at: Some(demo_at(0, 0)),
            finished_at: None,
            prompt_tokens: None,
            trimmed: false,
            usage: None,
            selected: None,
            exit_code: None,
            verify_outcome: None,
            promoted_at: None,
            agent_name: None,
            gate_note: None,
            opening: None,
        };
        let span = |seconds: i64| RunStepSummary {
            finished_at: Some(demo_at(0, 0) + TimeDelta::seconds(seconds)),
            ..base.clone()
        };
        assert_eq!(duration_cell(&span(45)), "45s");
        assert_eq!(duration_cell(&span(12 * 60 + 59)), "12m");
        assert_eq!(duration_cell(&span(3_600 + 4 * 60)), "1h04");
        assert_eq!(duration_cell(&span(99 * 3_600 + 59 * 60 + 59)), "99h59");
        assert_eq!(duration_cell(&span(100 * 3_600)), ">99h");
        assert_eq!(
            duration_cell(&span(-30)),
            "0s",
            "a negative span is no time at all"
        );
        let mut seconds = vec![
            0,
            59,
            60,
            3_599,
            3_600,
            359_999,
            360_000,
            i64::from(i32::MAX),
        ];
        // Up to about 25 000 years: `chrono`'s own range ends not far past that.
        seconds.extend((0..26).map(|exponent| 3_i64.pow(exponent) / 7));
        for seconds in seconds {
            let cell = duration_cell(&span(seconds));
            assert!(
                cell_width(&cell) <= DURATION_WIDTH,
                "`{cell}` for {seconds}s is wider than {DURATION_WIDTH}"
            );
        }
    }

    /// MOD-60 D1: the phase is fitted in cells, so a CJK phase name leaves the first line
    /// exactly the pane wide and the usage figure in its column at cell 31.
    #[tokio::test]
    async fn a_wide_phase_name_keeps_the_usage_column() {
        let theme = Theme::default();
        let step = RunStepSummary {
            phase_name: "\u{5b9f}\u{88c5}".repeat(6),
            ..feat_1_runs().await[0].steps[0].clone()
        };
        let [first, _] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            false,
            theme.accent,
            &theme,
        );
        let widths: Vec<usize> = first
            .spans
            .iter()
            .map(|span| cell_width(&span.content))
            .collect();
        assert_eq!(widths.iter().sum::<usize>(), PANE, "{first:?}");
        assert_eq!(widths[..6].iter().sum::<usize>(), 31, "{first:?}");
        assert_eq!(
            first.spans[6].content.trim_start(),
            usage_cell(step.usage.as_ref())
        );
    }

    /// MOD-60 D1: the summary and the strip are cut in cells, so CJK in either keeps both
    /// lines exactly the pane wide.
    #[test]
    fn a_wide_permission_summary_is_forty_three_cells() {
        let theme = Theme::default();
        let summary = "\u{6f22}".repeat(40);
        let options = vec![
            option(
                "allow",
                &"\u{8a31}\u{53ef}".repeat(10),
                RelayOptionKind::AllowOnce,
            ),
            option("reject", "Reject once", RelayOptionKind::RejectOnce),
        ];
        let pending = pending_on(ids::RUN_1, ids::STEP_PRD, Some(&summary), options);
        for line in permission_lines(&pending, Keys::compiled(), &theme) {
            let used: usize = line
                .spans
                .iter()
                .map(|span| cell_width(&span.content))
                .sum();
            assert_eq!(used, PANE, "{line:?}");
        }
    }

    /// MOD-60 D4: an artifact's body wraps by cells, so no row of a CJK document is wider
    /// than the pane and its last character is still on a row.
    #[test]
    fn a_wide_document_wraps_by_cells() {
        let body = format!("{}\u{7d42}", "\u{6f22}".repeat(49));
        let rows = artifact_rows(&document(DocumentId::new(), &body), 20);
        for (_, row) in &rows {
            assert!(cell_width(row) <= 20, "{row:?} against 20");
        }
        let kept: String = rows
            .iter()
            .filter(|(title, _)| !title)
            .map(|(_, row)| row.as_str())
            .collect();
        assert_eq!(kept, body);
    }

    // -----------------------------------------------------------------------------------------
    // The action keys (MOD-4 plan D168, blueprint §9.3): criterion 21's reachability.
    // -----------------------------------------------------------------------------------------

    /// The sentence a hand-built refusal carries, so a test can tell which verdict a key read.
    fn refused(verdict: &str) -> String {
        format!("{verdict} is refused")
    }

    /// Hand-built verdicts over `runs` (blueprint §9.6): every one `Ok`, or every one refused.
    fn verdicts(
        item: ItemId,
        runs: &[RunSummary],
        allow: bool,
        document: DocumentId,
    ) -> ItemActions {
        let verdict = |name: &str| if allow { Ok(()) } else { Err(refused(name)) };
        ItemActions {
            item,
            key: "FEAT-1".to_owned(),
            run: verdict("run"),
            unblock: verdict("unblock"),
            close_out: verdict("close_out"),
            runs: runs
                .iter()
                .map(|run| {
                    (
                        run.id,
                        RunActions {
                            cancel: verdict("cancel"),
                            cleanup: verdict("cleanup"),
                            collect: if allow {
                                Ok(CollectAsk::default())
                            } else {
                                Err(refused("collect"))
                            },
                        },
                    )
                })
                .collect(),
            steps: runs
                .iter()
                .flat_map(|run| &run.steps)
                .map(|step| {
                    (
                        step.id,
                        StepActions {
                            approve: verdict("approve"),
                            reject: verdict("reject"),
                            retry: verdict("retry"),
                            promote: verdict("promote"),
                            accept: verdict("accept"),
                            select: verdict("select"),
                            open: if allow {
                                Ok(document)
                            } else {
                                Err(refused("open"))
                            },
                        },
                    )
                })
                .collect(),
        }
    }

    /// A `FEAT-1` pane holding hand-built verdicts, its emit queue drained, and the document its
    /// `open` verdicts name.
    async fn driven(shell: &Shell, allow: bool) -> (RunsTab, DocumentId) {
        let mut pane = pane(shell).await;
        let document = DocumentId::new();
        let actions = verdicts(ids::HTUI_FEAT_1, &pane.runs, allow, document);
        pane.on_reply(&StoreReply::RunActions(Box::new(actions)), &mut shell.ctx());
        let _ = shell.emit.take();
        (pane, document)
    }

    /// The command an emitted action sends, when it sends one.
    fn sent_command(action: &Action) -> Option<&Command> {
        match action {
            Action::Store(StoreRequest::Orch(OrchRequest::Command(command))) => Some(command),
            _ => None,
        }
    }

    /// `code` on a pane whose verdicts all refuse: the verdict's sentence and nothing else.
    async fn assert_refused(code: KeyEvent, verdict: &str) {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, false).await;
        assert_eq!(pane.on_key(code, &mut shell.ctx()), Handled::Consumed);
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if *sentence == refused(verdict)),
            "{code:?} is refused with `{verdict}`'s sentence and sends nothing: {emitted:?}"
        );
        assert!(!pane.captures_input(), "a refused key opens nothing");
    }

    /// `code` on a pane whose verdicts all allow, the cursor `down` entries down: the one action it
    /// emitted.
    async fn allowed_emit(code: KeyEvent, down: usize) -> (RunsTab, Action, DocumentId) {
        let shell = Shell::new();
        let (mut pane, document) = driven(&shell, true).await;
        for _ in 0..down {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        }
        assert_eq!(pane.on_key(code, &mut shell.ctx()), Handled::Consumed);
        let mut emitted = shell.emit.take();
        assert_eq!(emitted.len(), 1, "one action: {emitted:?}");
        (pane, emitted.remove(0), document)
    }

    fn shift(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
    }

    #[tokio::test]
    async fn a_approves_a_parked_step() {
        let (pane, action, _) = allowed_emit(key(KeyCode::Char('a')), 1).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::AnswerGate {
                run: pane.runs[0].id,
                step: ids::STEP_PLAN,
                answer: GateAnswer::Approved,
            })
        );
        assert_refused(key(KeyCode::Char('a')), "approve").await;
    }

    #[tokio::test]
    async fn r_retries() {
        let (pane, action, _) = allowed_emit(key(KeyCode::Char('r')), 0).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::RetryStep {
                run: pane.runs[0].id,
                step: ids::STEP_PRD,
            })
        );
        assert_refused(key(KeyCode::Char('r')), "retry").await;
    }

    /// `p` names the step and nothing else: the shell asks for the promotion from the Chat tab
    /// (D165), so its replies land where the chat opens.
    #[tokio::test]
    async fn p_emits_promote() {
        let (pane, action, _) = allowed_emit(key(KeyCode::Char('p')), 2).await;
        assert!(
            matches!(action, Action::Promote { run, step }
                if run == pane.runs[0].id && step == pane.runs[0].steps[2].id),
            "{action:?}"
        );
        assert_refused(key(KeyCode::Char('p')), "promote").await;
    }

    #[tokio::test]
    async fn s_selects_a_candidate() {
        let (pane, action, _) = allowed_emit(key(KeyCode::Char('s')), 3).await;
        let step = &pane.runs[0].steps[3];
        assert_eq!(
            sent_command(&action),
            Some(&Command::SelectFanout {
                run: pane.runs[0].id,
                position: step.position,
                attempt: step.attempt,
                winner: step.id,
            })
        );
        assert_refused(key(KeyCode::Char('s')), "select").await;
    }

    #[tokio::test]
    async fn u_unblocks() {
        let (_, action, _) = allowed_emit(key(KeyCode::Char('u')), 0).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::Unblock {
                item: ids::HTUI_FEAT_1
            })
        );
        assert_refused(key(KeyCode::Char('u')), "unblock").await;
    }

    /// `chat_live` is sent `false`: only the worker knows, and it overwrites it (D185).
    #[tokio::test]
    async fn shift_a_accepts_the_artifact() {
        let (pane, action, _) = allowed_emit(shift('A'), 1).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::AcceptArtifact {
                run: pane.runs[0].id,
                step: ids::STEP_PLAN,
                chat_live: false,
            })
        );
        assert_refused(shift('A'), "accept").await;
    }

    #[tokio::test]
    async fn shift_r_starts_a_run() {
        let (_, action, _) = allowed_emit(shift('R'), 0).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::StartRun {
                item: ids::HTUI_FEAT_1,
                mode: RunMode::Manual,
                repo_scope: None,
                // MOD-125 D3: the run is recorded under the scope it was started from.
                workspace: Some(ids::WORKSPACE_PLATFORM),
                on: None,
            })
        );
        assert_refused(shift('R'), "run").await;
    }

    /// R-25: the run under the cursor, whichever of its steps the cursor is on.
    #[tokio::test]
    async fn t_retries_the_cleanup() {
        let (pane, action, _) = allowed_emit(shift('T'), 2).await;
        assert!(
            matches!(&action, Action::Store(StoreRequest::Orch(OrchRequest::Cleanup { run }))
                if *run == pane.runs[0].id),
            "{action:?}"
        );
        assert_refused(shift('T'), "cleanup").await;
    }

    /// A document row for the artifact view.
    fn document(id: DocumentId, body: &str) -> Document {
        Document {
            id,
            item_id: ids::HTUI_FEAT_1,
            kind: "plan".to_owned(),
            version: 2,
            title: "Plan: TUI scaffold".to_owned(),
            body: body.to_owned(),
            produced_by_step_id: Some(ids::STEP_PLAN),
            created_by: ids::USER,
            created_at: demo_at(1, 0),
        }
    }

    /// D173: `o` reads the document and shows it over the pane, read-only: every action key is
    /// swallowed, `j` scrolls and `Esc` goes back to the list.
    #[tokio::test]
    async fn o_opens_the_artifact_read_only() {
        let shell = Shell::new();
        let (mut pane, id) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        assert_eq!(
            pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx()),
            Handled::Consumed
        );
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Store(StoreRequest::Document(asked))] if *asked == id),
            "`o` reads the verdict's document: {emitted:?}"
        );
        assert!(pane.captures_input(), "the view takes the keyboard");

        let body = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        pane.on_reply(
            &StoreReply::Document(Box::new(Some(document(id, &body)))),
            &mut shell.ctx(),
        );
        let drawn = lines(&pane, &shell);
        assert_eq!(drawn[0], "plan v2 · Plan: TUI scaffold");
        assert_eq!(drawn[1], "line 1");

        for pressed in ['a', 'x', 'q', 'R', 'C', '1'] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(pressed)), &mut shell.ctx()),
                Handled::Consumed,
                "`{pressed}` is swallowed"
            );
        }
        assert!(shell.emit.is_empty(), "read-only: nothing was sent");
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        assert_eq!(lines(&pane, &shell)[0], "line 1", "`j` scrolls the body");
        assert_eq!(
            pane.on_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "a `CONTROL` chord still reaches the shell"
        );

        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input(), "`Esc` closes the view");
        assert!(lines(&pane, &shell)[0].starts_with("kind"));

        pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(&StoreReply::Document(Box::new(None)), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_ON_BOX),
            "{emitted:?}"
        );
        assert!(
            !pane.captures_input(),
            "a document this box lacks closes the view"
        );

        assert_refused(key(KeyCode::Char('o')), "open").await;
    }

    /// Before the verdicts arrive a key says so and sends nothing; a step key needs a step.
    #[tokio::test]
    async fn an_action_key_needs_its_verdicts_and_its_entry() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        let _ = shell.emit.take();
        pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_LOADED),
            "{emitted:?}"
        );

        // A run with no step yet is an entry of its own (D198): run keys act on it, step keys
        // say there is no step.
        let mut run = feat_1_runs().await.remove(0);
        run.steps.clear();
        pane.on_reply(&StoreReply::Runs(vec![run.clone()]), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::RunActions(Box::new(verdicts(
                ids::HTUI_FEAT_1,
                std::slice::from_ref(&run),
                true,
                DocumentId::new(),
            ))),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();
        assert_eq!(pane.selected_step(), None);
        pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NO_STEP),
            "{emitted:?}"
        );
        pane.on_key(shift('T'), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Store(StoreRequest::Orch(OrchRequest::Cleanup { run: id }))] if *id == run.id),
            "{emitted:?}"
        );

        // With no item there is nothing to act on, and the key is not this pane's.
        pane.on_item_change(None);
        assert_eq!(
            pane.on_key(key(KeyCode::Char('a')), &mut shell.ctx()),
            Handled::Pass
        );
    }

    /// M4 OQ-4's human path: a slot parked for selection lists its candidates and the judge, and
    /// `s` on a candidate names it the winner.
    #[tokio::test]
    async fn a_parked_fanout_shows_its_candidates_and_s_picks_one() {
        let shell = Shell::new();
        let mut run = feat_1_runs().await.remove(0);
        run.status = RunStatus::AwaitingApproval;
        let base = run.steps[1].clone();
        run.steps = [0, 1, -1]
            .into_iter()
            .map(|fanout_index| RunStepSummary {
                id: StepId::new(),
                position: 1,
                attempt: 1,
                fanout_index,
                status: StepStatus::AwaitingApproval,
                ..base.clone()
            })
            .collect();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run.clone()]), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::RunActions(Box::new(verdicts(
                ids::HTUI_FEAT_1,
                std::slice::from_ref(&run),
                true,
                DocumentId::new(),
            ))),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();

        let drawn = lines(&pane, &shell);
        for slot in ["candidate 1", "candidate 2", "judge"] {
            assert!(
                drawn.iter().any(|line| line.contains(slot)),
                "`{slot}` is listed: {drawn:#?}"
            );
        }

        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('s')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::SelectFanout {
                run: run.id,
                position: 1,
                attempt: 1,
                winner: run.steps[1].id,
            }]
        );
    }

    // -----------------------------------------------------------------------------------------
    // The modes (MOD-4 plan D167, D168, blueprint D201).
    // -----------------------------------------------------------------------------------------

    /// Types `text` one key at a time, asserting the pane takes every one of them.
    fn type_text(pane: &mut RunsTab, shell: &Shell, text: &str) {
        for c in text.chars() {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(c)), &mut shell.ctx()),
                Handled::Consumed,
                "`{c}` is typed, not navigated"
            );
        }
    }

    /// The footer the pane draws under its list, then its keys (the pane's hints since MOD-67 M6
    /// T2), as text: what the pane's last rows read before M6. A question (MOD-115 M4 C7) reads
    /// as its lines, its prompt and what is typed, then the keys on its modal's border; the
    /// close-out checklist (MOD-135 M2 D4) as its lines, then the keys on its border.
    fn footer(pane: &RunsTab) -> Vec<String> {
        let theme = Theme::default();
        let mut rows: Vec<String> = pane
            .footer(43, &theme)
            .iter()
            .map(|line| text(line).trim_end().to_owned())
            .collect();
        if let Mode::CloseOut(CloseOutStage::Checklist(checklist)) = &pane.mode {
            rows.extend(checklist.lines(&theme).iter().map(|(line, _)| text(line)));
            rows.push(Keys::compiled().hint(pane.stack(), pane.hint_spec()));
            return rows;
        }
        match pane.question(Keys::compiled()) {
            Some(question) => {
                rows.extend(question.lines.iter().cloned());
                if let Some(field) = question.input {
                    rows.push(field.text().unwrap_or_default().trim_end().to_owned());
                }
                rows.push(question.hint);
            }
            None => rows.extend(
                pane.key_hint(Keys::compiled(), &theme)
                    .map(|line| text(&line).trim_end().to_owned()),
            ),
        }
        rows
    }

    #[tokio::test]
    async fn x_asks_for_a_note_then_rejects() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        assert_eq!(
            pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(shell.emit.is_empty(), "`x` only opens the note");
        assert!(pane.captures_input());

        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOTE_NEEDED),
            "{emitted:?}"
        );
        assert!(pane.captures_input(), "the note stays open");

        type_text(&mut pane, &shell, "  needs work: check jkl  ");
        assert_eq!(
            footer(&pane)[1],
            "  needs work: check jkl",
            "the note is on screen"
        );
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::AnswerGate {
                run: pane.runs[0].id,
                step: ids::STEP_PLAN,
                answer: GateAnswer::Rejected {
                    note: "needs work: check jkl".to_owned()
                },
            }],
            "the trimmed note: {emitted:?}"
        );
        assert!(!pane.captures_input(), "and back to the list");

        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        type_text(&mut pane, &shell, "never mind");
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input(), "`Esc` drops the note");
        assert!(shell.emit.is_empty(), "and sends nothing");

        assert_refused(key(KeyCode::Char('x')), "reject").await;
    }

    #[tokio::test]
    async fn c_asks_then_cancels() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let run = pane.runs[0].id;
        pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
        assert!(shell.emit.is_empty(), "`c` only asks");
        assert_eq!(
            footer(&pane),
            ["cancel this run?", "y cancel it · n keep it"]
        );
        // T5 repair: the question answers only yes or no, so its `?` box lists no choice keys.
        assert_eq!(pane.stack(), views::RUNS_CANCEL);
        assert!(
            Keys::compiled()
                .help_lines(pane.stack(), |_| false)
                .iter()
                .all(|line| line.heading != "Choice")
        );

        for swallowed in ['q', 'j', 'x', '1'] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(swallowed)), &mut shell.ctx()),
                Handled::Consumed
            );
        }
        assert!(
            shell.emit.is_empty() && pane.captures_input(),
            "anything else is swallowed"
        );

        pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
        assert!(
            !pane.captures_input() && shell.emit.is_empty(),
            "`n` keeps the run"
        );

        pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CancelRun { run }]
        );
        assert!(!pane.captures_input());

        assert_refused(key(KeyCode::Char('c')), "cancel").await;
    }

    /// The first confirmation's figures for `FEAT-1`, an `open` item whose latest graph run
    /// finished `done`, with no record, citation or child: its checklist proposes `done`.
    fn preview() -> Preview {
        preview_at(Status::Open, true)
    }

    /// [`preview`] for an item at `status` whose latest graph run did (`finished`) or did not
    /// finish: the checklist's law decides its proposal and what closes it (MOD-135 M2 D1).
    fn preview_at(status: Status, finished: bool) -> Preview {
        checklist::tests::preview_of(checklist::tests::checklist_of(
            status,
            finished,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ))
    }

    /// `C` on an allowed pane, then [`preview`]'s answer: the pane at the warning.
    async fn warned(shell: &Shell) -> RunsTab {
        warned_with(shell, preview()).await
    }

    /// `C` on an allowed pane, then `preview` as the answer: the pane at the warning.
    async fn warned_with(shell: &Shell, preview: Preview) -> RunsTab {
        let (mut pane, _) = driven(shell, true).await;
        pane.on_key(shift('C'), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(),
                [Action::Store(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }))]
                    if *item == ids::HTUI_FEAT_1),
            "`C` asks for the counts first: {emitted:?}"
        );
        assert!(pane.captures_input(), "and waits for them");
        assert_eq!(
            footer(&pane),
            ["counting what the close-out writes\u{2026}"]
        );
        pane.on_reply(
            &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(preview))),
            &mut shell.ctx(),
        );
        assert!(
            is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
            "an `Orch` answer re-reads the runs (D171)"
        );
        pane
    }

    #[tokio::test]
    async fn shift_c_counts_then_asks_for_the_key() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        assert_eq!(
            footer(&pane),
            [
                "close FEAT-1 as done · 1 run · 3 commit rows · summary v2",
                "resolution: done (proposed)",
                "integration: nothing to land",
                "←/→ resolution · y next · n cancel"
            ]
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(
            footer(&pane),
            [
                "close FEAT-1 as done · 1 run · 3 commit rows · summary v2",
                "type FEAT-1 to close it:",
                "",
                "Enter close · Esc cancel"
            ]
        );
        assert!(
            shell.emit.is_empty(),
            "nothing is written before the key is typed"
        );

        // `Esc`/`n` leave at the first two stages.
        let mut pane = warned(&shell).await;
        pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
        assert!(!pane.captures_input());
        pane.on_key(shift('C'), &mut shell.ctx());
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input(), "`Esc` while counting leaves too");
        let _ = shell.emit.take();

        // A refused preview (a run went live meanwhile) closes the counting stage.
        pane.on_key(shift('C'), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::Failed {
                request: CLOSE_OUT_PREVIEW,
                message: "run is live".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(!pane.captures_input());

        assert_refused(shift('C'), "close_out").await;
    }

    /// MOD-38 PRD D2: the first confirmation names the resolution the item closes as, and the
    /// typed key sends that resolution: an `open` item with no finished run closes as
    /// `withdrawn` (plan D6, MOD-144).
    #[tokio::test]
    async fn the_close_out_warn_names_the_resolution() {
        let shell = Shell::new();
        let unfinished = preview_at(Status::Open, false);
        assert_eq!(unfinished.resolution, Resolution::Withdrawn);
        let mut pane = warned_with(&shell, unfinished).await;
        assert_eq!(
            footer(&pane)[0],
            "close FEAT-1 as withdrawn · 1 run · 3 commit rows · summary v2"
        );

        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Withdrawn,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
    }

    /// The resolution the checklist has picked.
    fn picked(pane: &RunsTab) -> Resolution {
        match &pane.mode {
            Mode::CloseOut(CloseOutStage::Checklist(checklist)) => checklist.preview.resolution,
            other => panic!("not at the checklist: {other:?}"),
        }
    }

    /// `presses` of `code` at the warning, each consumed: the resolutions picked, in order.
    fn walk(pane: &mut RunsTab, shell: &Shell, code: KeyCode, presses: usize) -> Vec<Resolution> {
        (0..presses)
            .map(|_| {
                assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
                picked(pane)
            })
            .collect()
    }

    /// MOD-39 plan P13: `→` on a finished `open` item walks every resolution in declaration
    /// order and wraps; nothing is sent while picking.
    #[tokio::test]
    async fn right_on_a_finished_preview_walks_all_six_resolutions() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        assert_eq!(picked(&pane), Resolution::Done);
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Right, 6),
            [
                Resolution::Concluded,
                Resolution::Rejected,
                Resolution::Withdrawn,
                Resolution::Superseded,
                Resolution::Duplicate,
                Resolution::Done,
            ]
        );
        assert!(shell.emit.is_empty(), "picking sends nothing");
        assert!(pane.captures_input(), "and stays at the warning");
    }

    /// MOD-39 plan P13: `←` and `h` walk back, wrapping from the first resolution to the last.
    #[tokio::test]
    async fn left_walks_back_and_wraps() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Left, 1),
            [Resolution::Duplicate]
        );
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Char('h'), 1),
            [Resolution::Superseded]
        );
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Char('l'), 2),
            [Resolution::Duplicate, Resolution::Done]
        );
    }

    /// ANA-11 §4.2: a `blocked` item cannot close as `done` or `concluded`, so the picker offers
    /// the four others, starting on `withdrawn`.
    #[tokio::test]
    async fn a_blocked_preview_offers_the_four_non_success_resolutions() {
        let shell = Shell::new();
        let blocked = preview_at(Status::Blocked, false);
        assert_eq!(blocked.resolution, Resolution::Withdrawn);
        let mut pane = warned_with(&shell, blocked.clone()).await;
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Char('l'), 4),
            [
                Resolution::Superseded,
                Resolution::Duplicate,
                Resolution::Rejected,
                Resolution::Withdrawn,
            ]
        );
        assert_eq!(
            resolutions(&blocked),
            [
                Resolution::Rejected,
                Resolution::Withdrawn,
                Resolution::Superseded,
                Resolution::Duplicate,
            ]
        );
    }

    /// MOD-144 PD18: a `blocked` item whose latest graph run finished still cannot close as
    /// `done` or `concluded` (it is unblocked first), so the picker offers the same four and
    /// starts on `withdrawn`.
    #[tokio::test]
    async fn a_blocked_finished_preview_offers_the_four_non_done() {
        let blocked = preview_at(Status::Blocked, true);
        assert_eq!(
            blocked.resolution,
            Resolution::default_for(Status::Blocked, Some(""))
        );
        assert_eq!(blocked.resolution, Resolution::Withdrawn);
        let unfinished = preview_at(Status::Blocked, false);
        assert_eq!(resolutions(&blocked), resolutions(&unfinished));
        assert!(
            !resolutions(&blocked).contains(&Resolution::Done)
                && !resolutions(&blocked).contains(&Resolution::Concluded),
            "{:?}",
            resolutions(&blocked)
        );
        let done = Preview {
            resolution: Resolution::Done,
            ..blocked.clone()
        };
        assert_eq!(cycle(&done, true), Resolution::Rejected);

        let shell = Shell::new();
        let mut pane = warned_with(&shell, blocked).await;
        assert_eq!(picked(&pane), Resolution::Withdrawn);
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Char('l'), 4),
            [
                Resolution::Superseded,
                Resolution::Duplicate,
                Resolution::Rejected,
                Resolution::Withdrawn,
            ]
        );
    }

    /// MOD-39 plan P13, MOD-144: an `open` item with no finished run is closable; its picker
    /// starts on `withdrawn` and offers the same four as `blocked`. A `closed` item has none. A
    /// resolution that is not legal steps to the first legal one.
    #[tokio::test]
    async fn an_open_preview_starts_on_withdrawn() {
        assert_eq!(
            Resolution::default_for(Status::Open, None),
            Resolution::Withdrawn
        );
        let open = preview_at(Status::Open, false);
        assert_eq!(open.resolution, Resolution::Withdrawn);
        let blocked = preview_at(Status::Blocked, false);
        let closed = preview_at(Status::Closed, false);
        assert_eq!(resolutions(&open), resolutions(&blocked));
        assert!(resolutions(&closed).is_empty());
        let done = Preview {
            resolution: Resolution::Done,
            ..open.clone()
        };
        assert_eq!(cycle(&done, true), Resolution::Rejected);
        assert_eq!(cycle(&done, false), Resolution::Rejected);

        let shell = Shell::new();
        let mut pane = warned_with(&shell, open).await;
        assert_eq!(picked(&pane), Resolution::Withdrawn);
        assert_eq!(
            walk(&mut pane, &shell, KeyCode::Left, 4),
            [
                Resolution::Rejected,
                Resolution::Duplicate,
                Resolution::Superseded,
                Resolution::Withdrawn,
            ]
        );
    }

    /// MOD-39 plan P13: the typed key sends the resolution picked, not the one the preview
    /// started on.
    #[tokio::test]
    async fn the_chosen_resolution_is_what_close_out_sends() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        walk(&mut pane, &shell, KeyCode::Char('l'), 2);
        assert_eq!(picked(&pane), Resolution::Rejected);

        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Rejected,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
    }

    /// MOD-150 M2 D8: `duplicate` with no live canonical asks for the item it duplicates before
    /// the typed key; the summary then names it, and the close-out sends it.
    #[tokio::test]
    async fn a_duplicate_with_no_canonical_asks_for_it() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        walk(&mut pane, &shell, KeyCode::Left, 1);
        assert_eq!(picked(&pane), Resolution::Duplicate);

        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert!(
            matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Naming { .. })),
            "{:?}",
            pane.mode
        );
        assert_eq!(
            footer(&pane),
            [
                "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2",
                "duplicate of which item? type its key:",
                "",
                "Enter next · Esc cancel",
            ]
        );
        type_text(&mut pane, &shell, "FIX-17");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert!(shell.emit.is_empty(), "naming sends nothing");
        assert_eq!(
            footer(&pane),
            [
                "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2 · duplicate of \
                 FIX-17",
                "type FEAT-1 to close it:",
                "",
                "Enter close · Esc cancel",
            ]
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Duplicate,
                names: Some("FIX-17".to_owned()),
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
    }

    /// MOD-150 M2 D8: a live canonical stands, so `y` goes straight to the typed key, the
    /// summary names the canonical, and the close-out names nothing.
    #[tokio::test]
    async fn a_standing_canonical_skips_the_naming() {
        let shell = Shell::new();
        let standing = Preview {
            resolution: Resolution::Duplicate,
            duplicate_of: Some("FIX-17".to_owned()),
            ..preview()
        };
        let mut pane = warned_with(&shell, standing).await;
        assert_eq!(
            footer(&pane)[0],
            "close FEAT-1 as duplicate · 1 run · 3 commit rows · summary v2 · duplicate of FIX-17"
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert!(
            matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Typed { .. })),
            "{:?}",
            pane.mode
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Duplicate,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
    }

    /// MOD-150 M2 D8: an empty name is refused on the status line and the question stays; `Esc`
    /// leaves the close-out.
    #[tokio::test]
    async fn the_naming_refuses_an_empty_key_and_esc_leaves() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        walk(&mut pane, &shell, KeyCode::Left, 1);
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());

        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NAME_NEEDED),
            "{emitted:?}"
        );
        assert!(
            matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Naming { .. })),
            "{:?}",
            pane.mode
        );

        type_text(&mut pane, &shell, "FIX");
        assert_eq!(
            pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(matches!(pane.mode, Mode::Browse), "{:?}", pane.mode);
        assert!(shell.emit.is_empty(), "nothing is sent");
    }

    /// MOD-150 M2 D8: `superseded` asks for its supersessor the same way when none stands, and
    /// names the standing ones, sorted as the preview has them, when they do.
    #[tokio::test]
    async fn a_superseded_close_out_asks_for_or_names_its_supersessor() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        walk(&mut pane, &shell, KeyCode::Left, 2);
        assert_eq!(picked(&pane), Resolution::Superseded);
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(footer(&pane)[1], "superseded by which item? type its key:");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert!(
            matches!(shell.emit.take().as_slice(), [Action::Error(sentence)] if sentence == NAME_NEEDED)
        );
        type_text(&mut pane, &shell, "agy:FIX-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert!(footer(&pane)[0].ends_with(" · superseded by agy:FIX-1"));
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert_eq!(
            shell
                .emit
                .take()
                .iter()
                .filter_map(sent_command)
                .collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Superseded,
                names: Some("agy:FIX-1".to_owned()),
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );

        let standing = Preview {
            resolution: Resolution::Superseded,
            superseded_by: vec!["FIX-2".to_owned(), "agy:FIX-1".to_owned()],
            ..preview()
        };
        let mut pane = warned_with(&shell, standing).await;
        assert!(
            footer(&pane)[0].ends_with(" · superseded by FIX-2, agy:FIX-1"),
            "{:?}",
            footer(&pane)
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert!(
            matches!(&pane.mode, Mode::CloseOut(CloseOutStage::Typed { .. })),
            "{:?}",
            pane.mode
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert_eq!(
            shell
                .emit
                .take()
                .iter()
                .filter_map(sent_command)
                .collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Superseded,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
    }

    /// MOD-150 M2 D8: the naming field takes a paste, as the typed key's does.
    #[tokio::test]
    async fn the_naming_field_takes_a_paste() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        walk(&mut pane, &shell, KeyCode::Left, 1);
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(pane.on_paste("FIX-17", &mut shell.ctx()), Handled::Consumed);
        assert_eq!(footer(&pane)[2], "FIX-17");
    }

    /// MOD-39 plan P13: the warning names the picker in its hint and the picked resolution in its
    /// title line.
    #[tokio::test]
    async fn the_warn_footer_names_the_picker() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        assert!(
            footer(&pane)[3].contains("←/→ resolution"),
            "{:?}",
            footer(&pane)
        );
        walk(&mut pane, &shell, KeyCode::Right, 2);
        assert_eq!(
            footer(&pane),
            [
                "close FEAT-1 as rejected · 1 run · 3 commit rows · summary v2",
                "resolution: rejected",
                "integration: nothing to land",
                "←/→ resolution · y next · n cancel"
            ]
        );
    }

    /// [`preview`] with one suspect citation: `R-ENT-1` addresses, stamped at v1, now at v2.
    fn cited() -> Preview {
        checklist::tests::preview_of(checklist::tests::checklist_of(
            Status::Open,
            true,
            vec![checklist::tests::suspect(
                "R-ENT-1",
                htui_core::model::CitationKind::Addresses,
                1,
                2,
            )],
            Vec::new(),
            Vec::new(),
        ))
    }

    /// MOD-135 M2 D5: `j` to the citation, Space to re-confirm it, `y`, the key and `Enter`: the
    /// close-out carries the re-confirmation at the version the checklist showed, and the typed
    /// stage's summary counts it.
    #[tokio::test]
    async fn the_typed_key_sends_the_accepted_reconfirmations() {
        let shell = Shell::new();
        let preview = cited();
        let requirement = preview.checklist.suspect[0].requirement.id;
        let mut pane = warned_with(&shell, preview).await;
        for code in [KeyCode::Char('j'), KeyCode::Char(' ')] {
            assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
        }
        assert_eq!(
            footer(&pane)[4],
            "R-ENT-1 addresses v1\u{2192}v2: re-confirm",
            "{:?}",
            footer(&pane)
        );
        assert_eq!(
            picked(&pane),
            Resolution::Done,
            "the citation row leaves the pick"
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(
            footer(&pane)[0],
            "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             re-confirms 1 citation"
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Done,
                names: None,
                reconfirm: vec![htui_core::model::AcceptedReconfirm {
                    requirement,
                    kind: htui_core::model::CitationKind::Addresses,
                    version: 2,
                }],
                follow_ups: Vec::new(),
            }]
        );

        // Left on `leave`, the citation is not sent, and the summary reads as before.
        let mut pane = warned_with(&shell, cited()).await;
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(
            footer(&pane)[0],
            "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2"
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert!(
            matches!(
                shell.emit.take().iter().filter_map(sent_command).collect::<Vec<_>>().as_slice(),
                [Command::CloseOut { reconfirm, .. }] if reconfirm.is_empty()
            ),
            "nothing is re-confirmed unless pressed (R-ID-6)"
        );
    }

    /// MOD-135 M3 D8: `j` to the follow-up, Space to accept it, `y`, the key and `Enter`: the
    /// close-out carries the draft, and the typed stage's summary counts it.
    #[tokio::test]
    async fn the_typed_key_sends_the_accepted_follow_ups() {
        let shell = Shell::new();
        let follow_up = checklist::tests::follow_up(7, "Retry the landing", Some("FEAT"));
        let draft = follow_up.draft.id;
        let preview = Preview {
            follow_ups: vec![follow_up],
            ..preview()
        };
        let mut pane = warned_with(&shell, preview).await;
        for code in [KeyCode::Char('j'), KeyCode::Char(' ')] {
            assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
        }
        let shown = footer(&pane);
        assert!(
            shown
                .iter()
                .any(|line| line
                    == "draft:7: accept \u{b7} htui \u{b7} FEAT \u{b7} Retry the landing"),
            "{shown:?}"
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert!(
            footer(&pane)[0].ends_with("summary v2 \u{b7} creates 1 follow-up"),
            "{:?}",
            footer(&pane)
        );
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        assert_eq!(
            shell
                .emit
                .take()
                .iter()
                .filter_map(sent_command)
                .collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Done,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: vec![draft],
            }]
        );
    }

    /// MOD-135 M2 D7: the hook opens the close-out with no `RunActions` loaded: it asks for the
    /// preview and counts, and the engine's guard is what answers.
    #[tokio::test]
    async fn the_close_out_hook_opens_the_checklist_without_a_verdict() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        let _ = shell.emit.take();
        assert!(pane.actions.is_none(), "no verdict has arrived");
        pane.close_out(&shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(),
                [Action::Store(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }))]
                    if *item == ids::HTUI_FEAT_1),
            "{emitted:?}"
        );
        assert_eq!(pane.stack(), views::RUNS_COUNTING);
        pane.on_reply(
            &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(cited()))),
            &mut shell.ctx(),
        );
        assert_eq!(pane.stack(), views::RUNS_CONFIRM, "the checklist is up");

        // A second ask while a close-out is up changes nothing.
        let _ = shell.emit.take();
        pane.close_out(&shell.ctx());
        assert!(shell.emit.is_empty());
        assert_eq!(pane.stack(), views::RUNS_CONFIRM);

        // With no item there is nothing to close.
        let mut empty = RunsTab::new();
        empty.close_out(&shell.ctx());
        assert!(shell.emit.is_empty() && !empty.captures_input());
    }

    /// MOD-135 R1b F2: the hook over an already-selected item leaves a transient mode (the
    /// artifact view, the run-on picker while it loads or picks, the cancel and collect questions)
    /// and opens the checklist, as a fresh reveal does.
    #[tokio::test]
    async fn the_close_out_hook_leaves_a_transient_mode_for_the_checklist() {
        let shell = Shell::new();
        let picker =
            || Picker::new(None, None, &run_on_choices(&[])).expect("the fixture lists boxes");
        let transient: Vec<(&str, Mode)> = vec![
            (
                "artifact",
                Mode::Artifact {
                    id: DocumentId::default(),
                    doc: None,
                    scroll: Scroll::default(),
                    width: Cell::new(0),
                },
            ),
            (
                "run-on loading",
                Mode::RunOn(RunOnStage::Loading { offer: None }),
            ),
            ("run-on picking", Mode::RunOn(RunOnStage::Picking(picker()))),
            ("cancel question", Mode::ConfirmCancel { run: ids::RUN_1 }),
            (
                "collect question",
                Mode::ConfirmCollect {
                    run: ids::RUN_1,
                    ask: CollectAsk::default(),
                },
            ),
        ];
        for (name, mode) in transient {
            let mut pane = pane(&shell).await;
            pane.mode = mode;
            pane.close_out(&shell.ctx());
            let emitted = shell.emit.take();
            assert!(
                matches!(emitted.as_slice(),
                    [Action::Store(StoreRequest::Orch(OrchRequest::CloseOutPreview { item }))]
                        if *item == ids::HTUI_FEAT_1),
                "{name}: {emitted:?}"
            );
            assert_eq!(pane.stack(), views::RUNS_COUNTING, "{name}");
            pane.on_reply(
                &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(cited()))),
                &mut shell.ctx(),
            );
            assert_eq!(
                pane.stack(),
                views::RUNS_CONFIRM,
                "{name}: the checklist is up"
            );
        }
    }

    /// MOD-135 R1b F2: the hook keeps a mode that holds typed text or an action on its way, and
    /// the status line says why the checklist did not open; nothing is asked for.
    #[tokio::test]
    async fn the_close_out_hook_keeps_typed_text_and_says_so() {
        let shell = Shell::new();
        let kept: Vec<(&str, Mode, &str)> = vec![
            (
                "rejection note",
                Mode::RejectNote {
                    run: ids::RUN_1,
                    step: ids::STEP_PLAN,
                    field: TextField::new(),
                },
                CLOSE_OUT_AFTER_TYPING,
            ),
            (
                "follow-up",
                Mode::FollowUp {
                    step: ids::STEP_PLAN,
                    field: TextField::new(),
                },
                CLOSE_OUT_AFTER_TYPING,
            ),
            (
                "unblocking",
                Mode::RunOn(RunOnStage::Unblocking {
                    on: BoxId::default(),
                    host: "ODD-BOX".to_owned(),
                }),
                CLOSE_OUT_AFTER_START,
            ),
        ];
        for (name, mode, sentence) in kept {
            let mut pane = pane(&shell).await;
            pane.mode = mode;
            let stack = pane.stack();
            pane.close_out(&shell.ctx());
            let emitted = shell.emit.take();
            assert!(
                matches!(emitted.as_slice(), [Action::Error(said)] if said == sentence),
                "{name}: {emitted:?}"
            );
            assert_eq!(pane.stack(), stack, "{name}: the mode is kept");
        }

        // A close-out already up, at any stage, is the close-out: nothing to say or ask.
        let closing: Vec<(&str, Mode)> = vec![
            ("counting", Mode::CloseOut(CloseOutStage::Counting)),
            (
                "typed",
                Mode::CloseOut(CloseOutStage::Typed {
                    checklist: Box::new(Checklist::new(cited())),
                    names: None,
                    field: TextField::new(),
                }),
            ),
            ("in flight", Mode::CloseOut(CloseOutStage::InFlight)),
        ];
        for (name, mode) in closing {
            let mut pane = pane(&shell).await;
            pane.mode = mode;
            let stack = pane.stack();
            pane.close_out(&shell.ctx());
            assert!(shell.emit.take().is_empty(), "{name}");
            assert_eq!(pane.stack(), stack, "{name}");
        }
    }

    /// MOD-135 M2 D4: the checklist's border names the row keys only when there are rows to move
    /// to, and the pane's own hint row is empty while it is up.
    #[tokio::test]
    async fn the_hint_lists_rows_only_with_citations() {
        let shell = Shell::new();
        let pane = warned(&shell).await;
        assert_eq!(
            Keys::compiled().hint(pane.stack(), pane.hint_spec()),
            "\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"
        );
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
        let pane = warned_with(&shell, cited()).await;
        let hint = Keys::compiled().hint(pane.stack(), pane.hint_spec());
        assert_eq!(
            hint,
            "j/k row \u{b7} \u{2190}/\u{2192} pick \u{b7} y next \u{b7} t ask"
        );
        assert_eq!(cell_width(&hint), 35, "it fits the border at 43 columns");
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
        let (inside, border) = asked(&rows, "Close out");
        assert!(border.contains(&hint), "{rows:#?}");
        assert!(inside.contains("R-ENT-1 addresses"), "{rows:#?}");
    }

    /// D167: the typed stage wants the item's key exactly; a wrong key clears the field, `n` is a
    /// letter there, and once sent every key waits for the answer.
    #[tokio::test]
    async fn the_close_out_key_must_match_and_other_keys_are_swallowed() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        for swallowed in ['x', 'q', 'j', 'G', '3'] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(swallowed)), &mut shell.ctx()),
                Handled::Consumed
            );
        }
        assert!(
            footer(&pane)[0].starts_with("close FEAT-1"),
            "still warning"
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());

        type_text(&mut pane, &shell, "FEAT-2n");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_THE_KEY),
            "{emitted:?}"
        );
        assert_eq!(footer(&pane)[2], "", "the field is cleared");

        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(
            emitted.iter().filter_map(sent_command).collect::<Vec<_>>(),
            [&Command::CloseOut {
                item: ids::HTUI_FEAT_1,
                resolution: Resolution::Done,
                names: None,
                reconfirm: Vec::new(),
                follow_ups: Vec::new(),
            }]
        );
        for swallowed in [KeyCode::Esc, KeyCode::Char('y'), KeyCode::Enter] {
            assert_eq!(
                pane.on_key(key(swallowed), &mut shell.ctx()),
                Handled::Consumed
            );
        }
        assert!(shell.emit.is_empty() && pane.captures_input(), "in flight");

        pane.on_reply(
            &StoreReply::Orch(OrchReply::Done(Box::new(CommandOutcome::ClosedOut {
                item: ids::HTUI_FEAT_1,
                summary: DocumentId::new(),
                version: 2,
            }))),
            &mut shell.ctx(),
        );
        assert!(!pane.captures_input(), "the answer ends the close-out");

        // A refused close-out ends it too; the sentence is the status line's.
        let mut pane = warned(&shell).await;
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        type_text(&mut pane, &shell, "FEAT-1");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::Failed {
                request: CLOSE_OUT,
                message: "refused".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(!pane.captures_input());

        // `Esc` leaves the typed stage.
        let mut pane = warned(&shell).await;
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input());
    }

    /// D201: the pane captures exactly while it is not browsing, and a `CONTROL` chord always
    /// passes so `ctrl-c` quits from any mode.
    #[tokio::test]
    async fn captures_input_follows_the_mode() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!pane.captures_input(), "browsing");
        assert_eq!(pane.on_key(ctrl_c, &mut shell.ctx()), Handled::Pass);

        for (opener, name) in [
            (key(KeyCode::Char('x')), "a note"),
            (key(KeyCode::Char('c')), "a y/n"),
            (shift('C'), "a close-out"),
            (key(KeyCode::Char('o')), "a document"),
        ] {
            pane.on_key(opener, &mut shell.ctx());
            assert!(pane.captures_input(), "{name} captures");
            assert_eq!(
                pane.on_key(ctrl_c, &mut shell.ctx()),
                Handled::Pass,
                "{name} lets `ctrl-c` through"
            );
            pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
            assert!(!pane.captures_input(), "{name} ends on `Esc`");
        }

        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert!(!pane.captures_input(), "a new item drops whatever was open");
    }

    // -----------------------------------------------------------------------------------------
    // The subscription and the re-reads (MOD-4 plan D171, D172, blueprint D198, D199).
    // -----------------------------------------------------------------------------------------

    /// The store requests an emit queue held, in order.
    fn requests(emitted: Vec<Action>) -> Vec<StoreRequest> {
        emitted
            .into_iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    /// Whether `requests` is exactly one `Runs` read of `item`.
    fn is_one_re_read(requests: &[StoreRequest], item: ItemId) -> bool {
        matches!(requests, [StoreRequest::Runs(asked)] if *asked == item)
    }

    /// D199: the pane subscribes for its own item on the first `Runs` reply, and asks for the
    /// verdicts on every one.
    #[tokio::test]
    async fn the_first_runs_reply_subscribes_once_and_asks_for_the_actions() {
        let shell = Shell::new();
        let runs = feat_1_runs().await;
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [
                StoreRequest::RunStream { item: streamed },
                StoreRequest::RunActions(asked),
                StoreRequest::RelayView { item: relayed },
            ] if *streamed == ids::HTUI_FEAT_1
                && *asked == ids::HTUI_FEAT_1
                && *relayed == ids::HTUI_FEAT_1),
            "MOD-42 D14: the relay view rides along with the verdicts: {sent:?}"
        );

        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [
                StoreRequest::RunActions(asked),
                StoreRequest::RelayView { item: relayed },
            ] if *asked == ids::HTUI_FEAT_1 && *relayed == ids::HTUI_FEAT_1),
            "one subscription per item: {sent:?}"
        );

        // An item with no run is subscribed for too: the reply is empty, the item is the pane's.
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [
                StoreRequest::RunStream { item: streamed },
                StoreRequest::RunActions(asked),
                StoreRequest::RelayView { item: relayed },
            ] if *streamed == ids::HTUI_ANA_2
                && *asked == ids::HTUI_ANA_2
                && *relayed == ids::HTUI_ANA_2),
            "{sent:?}"
        );

        // Verdicts for another item are not this pane's.
        let other = verdicts(ids::HTUI_FEAT_1, &runs, true, DocumentId::new());
        pane.on_reply(&StoreReply::RunActions(Box::new(other)), &mut shell.ctx());
        pane.on_key(shift('R'), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == NOT_LOADED),
            "{emitted:?}"
        );
    }

    /// D171: an `Orch` answer, and a refusal of any orchestrator request, re-read the runs so the
    /// pane shows the rows as they are after a compare-and-set miss.
    #[tokio::test]
    async fn a_refusal_re_reads_the_runs() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_reply(
            &StoreReply::Failed {
                request: "retry_step",
                message: "step is `superseded`".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));

        for name in ORCH_NAMES {
            pane.on_reply(
                &StoreReply::Failed {
                    request: name,
                    message: String::new(),
                },
                &mut shell.ctx(),
            );
            assert!(
                is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
                "`{name}`"
            );
        }

        pane.on_reply(
            &StoreReply::Orch(OrchReply::CleanedUp {
                run: pane.runs[0].id,
            }),
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));

        pane.on_reply(
            &StoreReply::Failed {
                request: "notes",
                message: "not an orchestrator request".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(
            shell.emit.is_empty(),
            "another read's refusal is not the pane's"
        );
    }

    /// A frame of `item` with this kind.
    fn frame(item: ItemId, kind: FrameKind) -> StoreReply {
        StoreReply::RunStream(RunFrame {
            item,
            run: None,
            kind,
        })
    }

    /// D172: every frame but the acknowledgement is an invalidation, all six kinds of it.
    #[tokio::test]
    async fn a_run_stream_frame_re_reads_the_runs() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let kinds = [
            FrameKind::Started,
            FrameKind::SessionDone {
                step: ids::STEP_PLAN,
            },
            FrameKind::Rested(Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(1),
                failure: None,
            }),
            FrameKind::Changed,
            FrameKind::Adopted,
            FrameKind::Error("the walk failed".to_owned()),
        ];
        for kind in kinds {
            let name = format!("{kind:?}");
            pane.on_reply(&frame(ids::HTUI_FEAT_1, kind), &mut shell.ctx());
            assert!(
                is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
                "{name} re-reads"
            );
        }
        pane.on_reply(
            &frame(ids::HTUI_ANA_2, FrameKind::Changed),
            &mut shell.ctx(),
        );
        assert!(
            shell.emit.is_empty(),
            "another item's frame is not this pane's"
        );
    }

    /// MOD-43 M2 P5: another writer changed the item's rows, so the pane re-reads them, whether
    /// the hint names one run or none.
    #[tokio::test]
    async fn a_hinted_frame_re_reads_the_runs() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let _ = shell.emit.take();
        for run in [None, Some(ids::RUN_1)] {
            pane.on_reply(
                &StoreReply::RunStream(RunFrame {
                    item: ids::HTUI_FEAT_1,
                    run,
                    kind: FrameKind::Hinted,
                }),
                &mut shell.ctx(),
            );
            assert!(
                is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
                "a hint for {run:?} re-reads"
            );
        }
    }

    /// MOD-43 M2 P5, R-51: only `Rested`, `Error` and `Adopted` end a command's wait, so a hint,
    /// of the waiting run or of none, keeps the line.
    #[tokio::test]
    async fn a_hinted_frame_keeps_the_waiting_line() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let frame = |run, kind| {
            StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run,
                kind,
            })
        };
        let shown = |pane: &_| {
            lines(pane, &shell)
                .iter()
                .any(|line| line.trim() == "waiting for the walk")
        };
        pane.on_reply(
            &frame(Some(ids::RUN_1), FrameKind::Waiting),
            &mut shell.ctx(),
        );
        assert!(shown(&pane));
        for run in [Some(ids::RUN_1), None] {
            pane.on_reply(&frame(run, FrameKind::Hinted), &mut shell.ctx());
            let _ = shell.emit.take();
            assert!(shown(&pane), "a hint for {run:?} keeps the line");
        }
    }

    /// MOD-43 M2 P5: event rows landed, so the flow asks for its chips, exactly that; the list
    /// draws no chips and asks nothing.
    #[tokio::test]
    async fn an_events_frame_reads_the_chips_in_flow_only() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let _ = shell.emit.take();
        let events = frame(
            ids::HTUI_FEAT_1,
            FrameKind::Events {
                step: ids::STEP_PLAN,
            },
        );
        pane.on_reply(&events, &mut shell.ctx());
        assert!(shell.emit.take().is_empty(), "the list asks nothing");

        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        let _ = shell.emit.take();
        pane.on_reply(&events, &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(),
                [Action::Store(StoreRequest::ToolCalls { item })] if *item == ids::HTUI_FEAT_1),
            "the flow asks only for the chips: {emitted:?}"
        );
    }

    /// MOD-43 M2 P5: a hint of another item is not the pane's, in either view.
    #[tokio::test]
    async fn a_frame_for_another_item_is_dropped() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let _ = shell.emit.take();
        let kinds = [
            FrameKind::Hinted,
            FrameKind::Events {
                step: ids::STEP_PLAN,
            },
        ];
        for view in [View::List, View::Flow] {
            if pane.view != view {
                pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
                let _ = shell.emit.take();
            }
            assert_eq!(pane.view, view);
            for kind in kinds.clone() {
                let name = format!("{kind:?} in {view:?}");
                pane.on_reply(&frame(ids::HTUI_ANA_2, kind), &mut shell.ctx());
                assert!(shell.emit.take().is_empty(), "{name} is dropped");
            }
        }
    }

    /// R-41: the sentence of a dropped failure rides the stream's `Error` frame, which keeps the
    /// subscription's `seq` and so survives the staleness check an `Orch` `Failed` does not.
    #[tokio::test]
    async fn a_run_stream_error_frame_reaches_the_status_line() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_reply(
            &frame(
                ids::HTUI_FEAT_1,
                FrameKind::Error("the walk failed".to_owned()),
            ),
            &mut shell.ctx(),
        );
        let emitted = shell.emit.take();
        assert!(
            emitted
                .iter()
                .any(|action| matches!(action, Action::Error(s) if s == "the walk failed")),
            "{emitted:?}"
        );
        assert!(is_one_re_read(&requests(emitted), ids::HTUI_FEAT_1));
        pane.on_reply(
            &frame(ids::HTUI_ANA_2, FrameKind::Error("not mine".to_owned())),
            &mut shell.ctx(),
        );
        assert!(
            shell.emit.is_empty(),
            "another item's error is not reported"
        );
    }

    #[tokio::test]
    async fn the_subscription_ack_does_not_re_read() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_reply(
            &StoreReply::RunStream(RunFrame::subscribed(ids::HTUI_FEAT_1)),
            &mut shell.ctx(),
        );
        assert!(shell.emit.is_empty(), "the acknowledgement changes nothing");
    }

    /// D198: a re-read of the same item keeps the cursor on the step it was on, even when a new
    /// run lands above it; a step that is gone gives way to the first entry.
    #[tokio::test]
    async fn a_re_read_keeps_the_cursor_on_its_step() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let implement = pane.runs[0].steps[2].id;
        assert_eq!(pane.selected_step(), Some(implement));

        let mut newer = feat_1_runs().await.remove(0);
        newer.id = RunId::new();
        newer.steps.clear();
        let mut runs = vec![newer];
        runs.extend(feat_1_runs().await);
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        assert_eq!(
            pane.selected_step(),
            Some(implement),
            "the cursor follows its step, not its index"
        );

        // The stepless run is an entry of its own, and it is kept too.
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        assert_eq!(pane.entry_run().map(|run| run.id), Some(runs[0].id));
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        assert_eq!(pane.entry_run().map(|run| run.id), Some(runs[0].id));
        assert_eq!(pane.selected_step(), None);

        runs.remove(0);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert_eq!(
            pane.selected_step(),
            Some(ids::STEP_PRD),
            "an entry that is gone gives way to the first one"
        );
    }

    /// A new item's reply re-seats the cursor instead of leaving it on an index of the old one.
    #[tokio::test]
    async fn a_new_item_takes_the_cursor_with_it() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert_eq!(pane.selected_step(), None);

        pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
        assert_eq!(
            pane.selected_step(),
            None,
            "an item with no run has no step"
        );
    }

    // -----------------------------------------------------------------------------------------
    // MOD-28: the flow view (plan D5, D7, D8, D11, D14).
    // -----------------------------------------------------------------------------------------

    /// `FEAT-1`'s run with a fresh run id and fresh step ids, a second run to cross into.
    async fn copied_run() -> RunSummary {
        let mut run = feat_1_runs().await.remove(0);
        run.id = RunId::new();
        for step in &mut run.steps {
            step.id = StepId::new();
        }
        run
    }

    /// `FEAT-1`'s run with a fresh id and no step, as a just-queued run reads.
    async fn stepless_run() -> RunSummary {
        let mut run = feat_1_runs().await.remove(0);
        run.id = RunId::new();
        run.steps.clear();
        run
    }

    #[tokio::test]
    async fn v_toggles_the_flow_view_and_is_typed_in_a_modal() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        assert_eq!(pane.view, View::List, "the pane starts on the list");
        assert_eq!(
            pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert_eq!(pane.view, View::Flow);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::List);

        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        assert_eq!(
            pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert_eq!(pane.view, View::List, "`v` in the note is a letter");
        assert_eq!(footer(&pane)[1], "v", "and it is typed");
    }

    #[tokio::test]
    async fn j_and_k_in_flow_move_the_same_cursor_across_runs() {
        let shell = Shell::new();
        let first = feat_1_runs().await.remove(0);
        let second = copied_run().await;
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(
            &StoreReply::Runs(vec![first.clone(), second.clone()]),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.graph.borrow().shown_run(), Some(first.id));
        assert_eq!(
            pane.graph.borrow().selected(),
            Some(first.steps[0].id.to_string())
        );

        for _ in 0..4 {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        }
        assert_eq!(pane.selected_step(), Some(second.steps[0].id));
        assert_eq!(pane.graph.borrow().shown_run(), Some(second.id));
        assert_eq!(
            pane.graph.borrow().selected(),
            Some(second.steps[0].id.to_string())
        );

        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        assert_eq!(pane.selected_step(), Some(first.steps[3].id));
        assert_eq!(pane.graph.borrow().shown_run(), Some(first.id));
        assert_eq!(
            pane.graph.borrow().selected(),
            Some(first.steps[3].id.to_string())
        );
    }

    /// ANA-12 invariant 2: the flow's selected node is the list's cursor, so an action key sends
    /// exactly what it sends in the list.
    #[tokio::test]
    async fn action_keys_in_flow_send_what_the_list_sends() {
        for (code, down) in [
            (KeyCode::Char('a'), 1),
            (KeyCode::Char('s'), 3),
            (KeyCode::Enter, 1),
            (KeyCode::Char('r'), 0),
        ] {
            let (_, listed, _) = allowed_emit(key(code), down).await;

            let shell = Shell::new();
            let (mut pane, _) = driven(&shell, true).await;
            pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
            assert!(
                matches!(requests(shell.emit.take()).as_slice(),
                    [StoreRequest::ToolCalls { item }] if *item == ids::HTUI_FEAT_1),
                "`v` asks only for the chips"
            );
            for _ in 0..down {
                pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
            }
            assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
            let flowed = shell.emit.take();
            assert_eq!(flowed.len(), 1, "{code:?} sends one action: {flowed:?}");
            assert_eq!(
                format!("{:?}", flowed[0]),
                format!("{listed:?}"),
                "{code:?} {down} down"
            );
        }
    }

    #[tokio::test]
    async fn plus_minus_and_equals_pass_in_the_list_view() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        for c in ['+', '-', '='] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(c)), &mut shell.ctx()),
                Handled::Pass,
                "`{c}` is not the list's"
            );
        }

        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(
            pane.on_key(key(KeyCode::Char('+')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(pane.graph.borrow().zoom() > 1.0);
        for c in ['-', '='] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(c)), &mut shell.ctx()),
                Handled::Consumed,
                "`{c}` is the flow's"
            );
        }
    }

    #[tokio::test]
    async fn page_keys_are_a_no_op_in_flow() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        let mut runs = vec![stepless_run().await];
        runs.extend(feat_1_runs().await);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let scroll = pane.scroll;
        for code in [KeyCode::PageDown, KeyCode::PageUp] {
            assert_eq!(pane.on_key(key(code), &mut shell.ctx()), Handled::Consumed);
            assert_eq!(
                pane.scroll, scroll,
                "{code:?} leaves the list's scroll alone"
            );
        }
    }

    #[tokio::test]
    async fn a_runs_re_read_keeps_the_cursor_node_selected() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let implement = pane.runs[0].steps[2].id;

        let mut runs = vec![stepless_run().await];
        runs.extend(feat_1_runs().await);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert_eq!(pane.selected_step(), Some(implement));
        assert_eq!(pane.graph.borrow().selected(), Some(implement.to_string()));
    }

    #[tokio::test]
    async fn the_flow_view_draws_the_run_line_then_the_canvas() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let lines = lines(&pane, &shell);
        assert!(lines[0].starts_with("graph"), "{lines:#?}");
        assert!(lines.iter().any(|line| line.contains("prd")), "{lines:#?}");
        assert!(
            !lines.iter().any(|line| line.contains("kind")),
            "no list header: {lines:#?}"
        );
    }

    #[tokio::test]
    async fn a_run_with_no_steps_says_so_in_flow() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        let mut runs = vec![stepless_run().await];
        runs.extend(feat_1_runs().await);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let lines = lines(&pane, &shell);
        // Rows 0 and 1 are the run header (review L3).
        assert!(lines[0].starts_with("graph"), "{lines:#?}");
        // MOD-115 M4 L-runs: the canvas under the head is an empty state, its next step under it.
        let at = lines
            .iter()
            .position(|line| line.trim() == NO_STEPS_YET)
            .unwrap_or_else(|| panic!("{lines:#?}"));
        assert!(at >= 2, "under the head: {lines:#?}");
        assert_eq!(lines[at + 1].trim(), NO_STEPS_NEXT, "{lines:#?}");
    }

    /// MOD-115 M4 L-runs (plan item 2): an item with no run is an empty state whose next step is
    /// the start key in force, through the browse stack.
    #[tokio::test]
    async fn an_item_with_no_run_names_the_key_that_starts_one() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
        let lines = lines(&pane, &shell);
        let at = lines
            .iter()
            .position(|line| line.trim() == "No runs for this item.")
            .unwrap_or_else(|| panic!("{lines:#?}"));
        assert_eq!(lines[at + 1].trim(), "R starts one", "{lines:#?}");
        assert_eq!(
            no_runs_next(Keys::compiled()),
            "R starts one",
            "the label is the browse stack's"
        );
    }

    /// MOD-115 M4 L-runs: with no item under the list's cursor the pane is an empty state, its next
    /// step the list's motion.
    #[tokio::test]
    async fn no_item_is_an_empty_state_with_a_next_step() {
        let shell = Shell::new();
        let pane = RunsTab::new();
        let lines = lines(&pane, &shell);
        let at = lines
            .iter()
            .position(|line| line.trim() == "No item selected.")
            .unwrap_or_else(|| panic!("{lines:#?}"));
        assert_eq!(lines[at + 1].trim(), "j/k chooses one", "{lines:#?}");
    }

    /// MOD-28 review L3: the flow's head is the list's whole run header (the failure, a pending
    /// cancel, a queued command), and the cursor step's parked reason under it.
    #[tokio::test]
    async fn the_flow_view_shows_the_run_s_failure_and_the_cursor_step_s_note() {
        let shell = Shell::new();
        let mut run = feat_1_runs().await.remove(0);
        run.status = RunStatus::Failed;
        run.failure = Some("the box went away".to_owned());
        run.steps[1].status = StepStatus::AwaitingApproval;
        run.steps[1].gate_note = Some("needs a second look".to_owned());
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let lines = lines(&pane, &shell);
        assert!(lines[0].starts_with("graph"), "{lines:#?}");
        assert!(
            lines[1].starts_with("manual"),
            "the run's mode line: {lines:#?}"
        );
        assert!(
            lines[2].contains("the box went away"),
            "the failure: {lines:#?}"
        );
        assert!(
            lines[3].contains("needs a second look"),
            "the cursor step's note: {lines:#?}"
        );
    }

    /// MOD-37 M5 (ANA-27 T5): the flow's head carries the cursor step's opening lines too, as the
    /// list does; a `resumed` step has none.
    #[tokio::test]
    async fn the_flow_head_shows_the_cursor_steps_opening() {
        let shell = Shell::new();
        let mut run = feat_1_runs().await.remove(0);
        run.steps[1].opening = Some(StepOpening::Handoff);
        run.steps[2].opening = Some(StepOpening::Resumed);
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let lines = lines(&pane, &shell);
        assert!(lines[0].starts_with("graph"), "{lines:#?}");
        assert_eq!(lines[2], "    context not carried;", "{lines:#?}");
        assert_eq!(lines[3], "    handoff prompt only", "{lines:#?}");

        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let run = pane.runs[0].clone();
        let head: Vec<String> = pane
            .flow_head(&run, Keys::compiled(), &shell.theme)
            .iter()
            .map(|line| text(line).trim_end().to_owned())
            .collect();
        assert!(
            !head
                .iter()
                .any(|line| line.contains("context not carried")
                    || line.contains("handoff prompt only")),
            "a resumed step's head has no opening line: {head:#?}"
        );
    }

    /// MOD-28 review H1: a digit in the flow answers the request the flow draws, as in the list.
    #[tokio::test]
    async fn the_flow_view_draws_the_pending_request_a_digit_answers() {
        let shell = Shell::new();
        let (mut pane, pending) = asking(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        let lines = lines(&pane, &shell);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("asks: execute: cargo test")),
            "the request's summary: {lines:#?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("Allow once")),
            "its strip: {lines:#?}"
        );

        assert_eq!(
            pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
            Handled::Consumed
        );
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
                if *permission == pending.id && option_id == "reject"),
            "{sent:?}"
        );
    }

    /// MOD-28 review L4: with no request pending, the flow keeps neither `Tab` nor a digit, so
    /// both reach the global keys.
    #[tokio::test]
    async fn tab_and_a_digit_pass_in_flow_with_no_pending_request() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        for code in [KeyCode::Tab, KeyCode::BackTab, KeyCode::Char('3')] {
            assert_eq!(
                pane.on_key(key(code), &mut shell.ctx()),
                Handled::Pass,
                "{code:?}"
            );
        }
        assert!(shell.emit.is_empty());
    }

    #[tokio::test]
    async fn the_flow_view_survives_an_item_change() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert_eq!(pane.view, View::Flow);
    }

    // -----------------------------------------------------------------------------------------
    // MOD-72: the tool-call chips (plan D4, D7).
    // -----------------------------------------------------------------------------------------

    /// One `read` call on `step`.
    fn read_on(step: StepId) -> ToolCallCount {
        ToolCallCount {
            step,
            tool_kind: "read".to_owned(),
            calls: 1,
        }
    }

    /// D4: into the flow asks once; back to the list asks nothing.
    #[tokio::test]
    async fn v_into_the_flow_asks_for_the_tool_calls_once() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::ToolCalls { item }]
                if *item == ids::HTUI_FEAT_1),
            "{sent:?}"
        );
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(shell.emit.take().is_empty(), "the list never asks");
    }

    /// D4, blueprint E15: in the flow, every `Runs` reply asks for the chips, last; the list's
    /// lists stay as `the_first_runs_reply_subscribes_once_and_asks_for_the_actions` pins them.
    #[tokio::test]
    async fn a_runs_reply_in_flow_asks_for_the_tool_calls_last() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [
                StoreRequest::RunActions(asked),
                StoreRequest::RelayView { item: relayed },
                StoreRequest::ToolCalls { item: counted },
            ] if *asked == ids::HTUI_FEAT_1
                && *relayed == ids::HTUI_FEAT_1
                && *counted == ids::HTUI_FEAT_1),
            "{sent:?}"
        );
    }

    /// D7: a reply for this item lands in the map and the flow draws it.
    #[tokio::test]
    async fn a_tool_calls_reply_draws_the_chips_in_flow() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::ToolCalls {
                item: ids::HTUI_FEAT_1,
                counts: vec![read_on(ids::STEP_PLAN)],
            },
            &mut shell.ctx(),
        );
        assert_eq!(pane.tool_calls[&ids::STEP_PLAN].len(), 1);
        let lines = lines(&pane, &shell);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("\u{2692} read\u{d7}1")),
            "{lines:#?}"
        );
    }

    /// D4: another item's chips are not this pane's.
    #[tokio::test]
    async fn a_tool_calls_reply_for_another_item_is_dropped() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::ToolCalls {
                item: ids::HTUI_ANA_2,
                counts: vec![read_on(ids::STEP_PLAN)],
            },
            &mut shell.ctx(),
        );
        assert!(pane.tool_calls.is_empty());
    }

    /// D7: an item change clears the map.
    #[tokio::test]
    async fn an_item_change_forgets_the_tool_calls() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::ToolCalls {
                item: ids::HTUI_FEAT_1,
                counts: vec![read_on(ids::STEP_PLAN)],
            },
            &mut shell.ctx(),
        );
        assert!(!pane.tool_calls.is_empty(), "the reply applied");
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert!(pane.tool_calls.is_empty());
    }

    // -----------------------------------------------------------------------------------------
    // MOD-71: the mouse in the flow view (plan D1, D5, D6, D11).
    // -----------------------------------------------------------------------------------------

    /// `kind` at `(column, row)`, no modifier.
    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// The cell `needle` starts at in `lines`, `(column, row)`: [`lines`] draws at `(0, 0)`, so a
    /// char column is the terminal cell a press reports.
    fn cell(lines: &[String], needle: &str) -> (u16, u16) {
        lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let at = column(line, needle)?;
                Some((
                    u16::try_from(at).expect("the column fits"),
                    u16::try_from(row).expect("the row fits"),
                ))
            })
            .unwrap_or_else(|| panic!("`{needle}` is drawn: {lines:#?}"))
    }

    /// A `FEAT-1` pane in the flow, drawn once, so a press has a canvas to land on (blueprint
    /// H-9); what `v` asked for is drained.
    async fn flowing(shell: &Shell) -> (RunsTab, Vec<String>) {
        let mut pane = pane(shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        let lines = lines(&pane, shell);
        (pane, lines)
    }

    /// A blank canvas cell left of every node, on the `1.1` node's text row.
    fn blank_cell(lines: &[String]) -> (u16, u16) {
        let (_, row) = cell(lines, "plan");
        assert_eq!(
            lines[usize::from(row)].chars().nth(2),
            Some(' '),
            "{lines:#?}"
        );
        (2, row)
    }

    /// D1: the flow while browsing takes the mouse; the list, every modal and the artifact view
    /// keep the terminal's own text selection.
    #[tokio::test]
    async fn the_mouse_is_wanted_in_the_flow_while_browsing_only() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        assert!(!pane.wants_mouse(), "the list");
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(pane.wants_mouse(), "the flow");
        for (opener, name) in [
            (key(KeyCode::Char('x')), "a note"),
            (key(KeyCode::Char('c')), "a y/n"),
            (shift('C'), "a close-out"),
            (key(KeyCode::Char('o')), "a document"),
        ] {
            pane.on_key(opener, &mut shell.ctx());
            assert!(pane.captures_input(), "{name} opened");
            assert!(!pane.wants_mouse(), "{name} keeps the terminal's selection");
            pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
            assert!(pane.wants_mouse(), "{name} closed: the flow again");
        }
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(!pane.wants_mouse(), "back on the list");
    }

    /// Review L2: a flow with nothing to click keeps the terminal's selection: no item, an item
    /// with no run, and a cursor run with no step yet draw no canvas.
    #[tokio::test]
    async fn an_empty_flow_does_not_want_the_mouse() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        assert!(!pane.wants_mouse(), "no item");

        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert!(!pane.wants_mouse(), "an item with no run");

        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(
            &StoreReply::Runs(vec![stepless_run().await]),
            &mut shell.ctx(),
        );
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        assert_eq!(pane.view, View::Flow);
        assert!(!pane.wants_mouse(), "a run with no step yet");

        let (pane, _) = flowing(&shell).await;
        assert!(pane.wants_mouse(), "a run with steps");
    }

    /// D6: a click on a node moves the shared cursor to its step, and the flow selects it.
    #[tokio::test]
    async fn a_click_on_a_node_moves_the_cursor() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Down(MouseButton::Left), column, row),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "a press changes nothing on screen yet (review L4)"
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Up(MouseButton::Left), column, row),
                &mut shell.ctx()
            ),
            Handled::Consumed,
            "the release is the click"
        );
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));
        assert_eq!(
            pane.graph.borrow().selected(),
            Some(ids::STEP_PLAN.to_string())
        );
        assert!(shell.emit.is_empty(), "a click sends nothing");
    }

    /// D5: a press outside the canvas the last frame drew passes, and so does any press before
    /// the first flow frame (plan Risks).
    #[tokio::test]
    async fn a_press_outside_the_canvas_passes() {
        let shell = Shell::new();
        let (mut drawn, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        let press = MouseEventKind::Down(MouseButton::Left);
        assert_eq!(
            drawn.on_mouse(mouse(press, 0, 0), &mut shell.ctx()),
            Handled::Pass,
            "the run line is not the canvas"
        );
        assert_eq!(drawn.selected_step(), Some(ids::STEP_PRD));

        let mut pane = pane(&shell).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(pane.wants_mouse());
        assert_eq!(
            pane.on_mouse(mouse(press, column, row), &mut shell.ctx()),
            Handled::Pass,
            "no frame has drawn a canvas yet"
        );
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
    }

    /// D5: a pan carried past the pane's edge still reaches the flow and ends there; after it, a
    /// drag with no press is nobody's.
    #[tokio::test]
    async fn a_drag_that_leaves_the_canvas_still_ends() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = blank_cell(&lines);
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert!(pane.gesture, "the press started on the canvas");
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column, 0),
                &mut shell.ctx()
            ),
            Handled::Consumed,
            "the drag past the canvas still pans"
        );
        pane.on_mouse(
            mouse(MouseEventKind::Up(MouseButton::Left), column, 0),
            &mut shell.ctx(),
        );
        assert!(!pane.gesture, "the release past the canvas ended it");
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column, row),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "no gesture is live"
        );
    }

    /// D11: `v`, a modal and an item change each end a live gesture, so its drag is nobody's.
    #[tokio::test]
    async fn v_an_item_change_and_a_modal_end_a_live_gesture() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let _ = shell.emit.take();
        let (column, row) = blank_cell(&lines(&pane, &shell));
        let press = mouse(MouseEventKind::Down(MouseButton::Left), column, row);
        let drag = mouse(MouseEventKind::Drag(MouseButton::Left), column, row);

        pane.on_mouse(press, &mut shell.ctx());
        assert!(pane.gesture);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert!(!pane.gesture);
        assert!(
            !pane.graph.borrow().is_dragging(),
            "`v` ended rataflow's too"
        );
        assert_eq!(
            pane.on_mouse(drag, &mut shell.ctx()),
            Handled::Pass,
            "`v` ended it"
        );

        pane.on_mouse(press, &mut shell.ctx());
        assert!(pane.gesture);
        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.gesture);
        assert!(
            !pane.graph.borrow().is_dragging(),
            "the note ended rataflow's too"
        );
        assert_eq!(
            pane.on_mouse(drag, &mut shell.ctx()),
            Handled::Pass,
            "the note ended it"
        );

        pane.on_mouse(press, &mut shell.ctx());
        assert!(pane.gesture);
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
        let _ = shell.emit.take();
        let _ = lines(&pane, &shell);
        assert!(!pane.gesture);
        assert!(
            !pane.graph.borrow().is_dragging(),
            "the item change ended rataflow's too"
        );
        assert_eq!(
            pane.on_mouse(drag, &mut shell.ctx()),
            Handled::Pass,
            "the item change ended it"
        );
    }

    /// MOD-74 D3, D4: capture lost above the pane ends a live pan, the pane's flag and rataflow's
    /// drag state both, so a button held across the off-and-on cannot resume the old anchor.
    #[tokio::test]
    async fn a_lost_capture_ends_a_live_pan() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = blank_cell(&lines);
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 2),
                &mut shell.ctx()
            ),
            Handled::Consumed,
            "the drag pans"
        );
        let before = pane.graph.borrow().viewport();
        pane.on_mouse_lost();
        assert!(!pane.gesture);
        assert!(!pane.graph.borrow().is_dragging());
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 6, row + 4),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "no gesture is live"
        );
        assert_eq!(pane.graph.borrow().viewport(), before);
    }

    /// MOD-74 B-1: a press off the canvas while a gesture is live (its release was never
    /// reported) ends it through `end_gesture`, rataflow's drag state included.
    #[tokio::test]
    async fn a_press_off_the_canvas_ends_a_live_gesture() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = blank_cell(&lines);
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert!(pane.gesture);
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "the run line is not the canvas"
        );
        assert!(!pane.gesture);
        assert!(!pane.graph.borrow().is_dragging());
    }

    /// MOD-74 D6, blueprint E3: a frame drawn mid-pan (through the pane's `RefCell`, as the app
    /// redraws after every consumed drag) re-anchors the pan where the pointer is, so the next
    /// drag carries on by whole cells, and the release still ends it.
    #[tokio::test]
    async fn a_redraw_mid_pan_keeps_the_pan_under_the_pointer() {
        let shell = Shell::new();
        let (mut pane, drawn) = flowing(&shell).await;
        let (column, row) = blank_cell(&drawn);
        let start = pane.graph.borrow().viewport();
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 2),
                &mut shell.ctx()
            ),
            Handled::Consumed
        );
        let _ = lines(&pane, &shell);
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 5, row + 3),
                &mut shell.ctx()
            ),
            Handled::Consumed
        );
        let now = pane.graph.borrow().viewport();
        // Up to float association, as execution_graph's `assert_near` (blueprint H-8, E4).
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(
            near(now.x, start.x + 5.0) && near(now.y, start.y + 3.0) && near(now.zoom, start.zoom),
            "{start:?} -> {now:?}"
        );
        pane.on_mouse(
            mouse(MouseEventKind::Up(MouseButton::Left), column + 5, row + 3),
            &mut shell.ctx(),
        );
        assert!(!pane.gesture);
        assert!(!pane.graph.borrow().is_dragging());
    }

    /// D5: the right and middle buttons have no meaning in the flow.
    #[tokio::test]
    async fn right_and_middle_presses_pass() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        for button in [MouseButton::Right, MouseButton::Middle] {
            assert_eq!(
                pane.on_mouse(
                    mouse(MouseEventKind::Down(button), column, row),
                    &mut shell.ctx()
                ),
                Handled::Pass,
                "{button:?}"
            );
        }
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
    }

    /// Review L4: an event that changes nothing on screen — a wheel tick at the 2.0 clamp, a
    /// drag after a press on a node (rataflow ignores it) — passes, so a motion flood costs no
    /// redraw and keeps the status line; a pan drag and the click still consume.
    #[tokio::test]
    async fn an_event_that_changes_nothing_passes() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        let wheel = mouse(MouseEventKind::ScrollUp, column, row);
        while pane.graph.borrow().zoom() < 2.0 - 1e-9 {
            assert_eq!(pane.on_mouse(wheel, &mut shell.ctx()), Handled::Consumed);
        }
        assert_eq!(
            pane.on_mouse(wheel, &mut shell.ctx()),
            Handled::Pass,
            "the wheel at the clamp"
        );

        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 1),
                &mut shell.ctx()
            ),
            Handled::Pass,
            "a drag from a node moves nothing"
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Up(MouseButton::Left), column + 3, row + 1),
                &mut shell.ctx()
            ),
            Handled::Consumed,
            "and its release is still the click"
        );
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = blank_cell(&lines);
        pane.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), column, row),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::Drag(MouseButton::Left), column + 3, row + 1),
                &mut shell.ctx()
            ),
            Handled::Consumed,
            "a pan drag redraws"
        );
    }

    /// Review M1: a head line that comes and goes (here a `Waiting` frame's) moves the canvas
    /// inside an unchanged pane, which is no resize: a pan that took the cursor node off screen
    /// stays where the user put it (D7).
    #[tokio::test]
    async fn a_head_line_keeps_a_pan() {
        let shell = Shell::new();
        let (mut pane, drawn) = flowing(&shell).await;
        let (column, row) = blank_cell(&drawn);
        for (kind, row) in [
            (MouseEventKind::Down(MouseButton::Left), row),
            (MouseEventKind::Drag(MouseButton::Left), row - 10),
            (MouseEventKind::Up(MouseButton::Left), row - 10),
        ] {
            pane.on_mouse(mouse(kind, column, row), &mut shell.ctx());
        }
        let panned = lines(&pane, &shell);
        assert!(
            !panned.iter().any(|line| line.contains("prd")),
            "the pan took the cursor node off screen: {panned:#?}"
        );

        pane.on_reply(
            &StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run: Some(ids::RUN_1),
                kind: FrameKind::Waiting,
            }),
            &mut shell.ctx(),
        );
        let waiting = lines(&pane, &shell);
        assert!(
            waiting
                .iter()
                .any(|line| line.trim() == "waiting for the walk"),
            "{waiting:#?}"
        );
        assert!(
            !waiting.iter().any(|line| line.contains("prd")),
            "the head line revealed the cursor: {waiting:#?}"
        );
    }

    /// D5, D9: the wheel zooms the flow at the pointer, only over the canvas.
    #[tokio::test]
    async fn the_wheel_zooms_inside_the_canvas_only() {
        let shell = Shell::new();
        let (mut pane, lines) = flowing(&shell).await;
        let (column, row) = cell(&lines, "plan");
        assert_eq!(
            pane.on_mouse(
                mouse(MouseEventKind::ScrollUp, column, row),
                &mut shell.ctx()
            ),
            Handled::Consumed
        );
        assert!(pane.graph.borrow().zoom() > 1.0);
        assert_eq!(
            pane.on_mouse(mouse(MouseEventKind::ScrollUp, 0, 0), &mut shell.ctx()),
            Handled::Pass
        );
    }

    // -----------------------------------------------------------------------------------------
    // What is on screen (verifier findings: the modal of an item with no run, the fold, the
    // wrapped document).
    // -----------------------------------------------------------------------------------------

    /// `C` needs no run: an item that is done, failed or blocked with none closes out, and its
    /// confirmation is drawn over the empty list rather than taking the keyboard unseen.
    #[tokio::test]
    async fn shift_c_on_an_item_with_no_run_shows_the_close_out() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        pane.on_reply(&StoreReply::Runs(Vec::new()), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::RunActions(Box::new(verdicts(
                ids::HTUI_ANA_2,
                &[],
                true,
                DocumentId::new(),
            ))),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();

        pane.on_key(shift('C'), &mut shell.ctx());
        assert!(pane.captures_input(), "the close-out is open");
        let drawn = lines(&pane, &shell);
        assert!(
            drawn
                .iter()
                .any(|line| line.trim() == "No runs for this item."),
            "{drawn:#?}"
        );
        assert_eq!(
            pane.key_hint(Keys::compiled(), &Theme::default())
                .map(|line| line.to_string())
                .as_deref(),
            Some("counting what the close-out writes\u{2026}"),
            "the counting stage is on the shell's hint row: {drawn:#?}"
        );

        pane.on_reply(
            &StoreReply::Orch(OrchReply::CloseOutPreview(Box::new(preview()))),
            &mut shell.ctx(),
        );
        let drawn = lines(&pane, &shell);
        assert!(
            drawn
                .iter()
                .any(|line| line.contains("close FEAT-1 as done \u{b7}")),
            "the warning is on screen, in its modal: {drawn:#?}"
        );
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let drawn = lines(&pane, &shell);
        assert!(
            drawn
                .iter()
                .any(|line| line.contains("type FEAT-1 to close it:")),
            "the typed stage is on screen: {drawn:#?}"
        );
    }

    /// A run with more steps than the pane has rows: the cursor is followed below the fold, the
    /// header stays on top, and a modal's footer does not cover the step it is about.
    #[tokio::test]
    async fn the_cursor_is_followed_below_the_fold() {
        let shell = Shell::new();
        let mut run = feat_1_runs().await.remove(0);
        let base = run.steps[0].clone();
        run.steps = (0..12)
            .map(|position| RunStepSummary {
                id: StepId::new(),
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: format!("phase {position}"),
                ..base.clone()
            })
            .collect();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run.clone()]), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::RunActions(Box::new(verdicts(
                ids::HTUI_FEAT_1,
                std::slice::from_ref(&run),
                true,
                DocumentId::new(),
            ))),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();

        /// The drawn row the cursor is on.
        fn cursor_row(drawn: &[String]) -> Option<&String> {
            drawn.iter().find(|line| line.starts_with(CURSOR))
        }

        for _ in 0..11 {
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        }
        assert_eq!(pane.selected_step(), Some(run.steps[11].id));
        let drawn = lines(&pane, &shell);
        assert!(drawn[0].starts_with("kind"), "the header stays: {drawn:#?}");
        assert!(
            cursor_row(&drawn).is_some_and(|line| line.contains("phase 11")),
            "the last step is on screen with the cursor on it: {drawn:#?}"
        );

        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        let drawn = lines(&pane, &shell);
        assert!(
            drawn.iter().any(|line| line == "reject with a note:"),
            "{drawn:#?}"
        );
        assert!(
            cursor_row(&drawn).is_some_and(|line| line.contains("phase 11")),
            "the note's footer does not cover the step it rejects: {drawn:#?}"
        );
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());

        for _ in 0..11 {
            pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        }
        let drawn = lines(&pane, &shell);
        assert!(
            cursor_row(&drawn).is_some_and(|line| line.contains("phase 0 ")),
            "and back up to the first: {drawn:#?}"
        );
    }

    /// D173: a document of long paragraphs wraps into more rows than it has lines, and its last
    /// row is still reachable.
    #[tokio::test]
    async fn a_wrapped_document_scrolls_to_its_last_row() {
        let shell = Shell::new();
        let (mut pane, id) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('o')), &mut shell.ctx());
        let body = (0..10)
            .map(|line| {
                (0..40)
                    .map(|word| format!("w{line}x{word}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        pane.on_reply(
            &StoreReply::Document(Box::new(Some(document(id, &body)))),
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();
        let _ = lines(&pane, &shell);

        for _ in 0..50 {
            pane.on_key(key(KeyCode::PageDown), &mut shell.ctx());
        }
        let drawn = lines(&pane, &shell);
        assert!(
            drawn[0].contains("w9x39"),
            "`PageDown` stops with the last row on top: {drawn:#?}"
        );
        pane.on_key(key(KeyCode::Char('k')), &mut shell.ctx());
        let drawn = lines(&pane, &shell);
        assert!(
            drawn[1].contains("w9x39"),
            "and `k` walks back one row: {drawn:#?}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // MOD-42 plan D14: the relayed permission requests and the pending cancels.
    // -----------------------------------------------------------------------------------------

    /// An option of a relayed request.
    fn option(id: &str, label: &str, kind: RelayOptionKind) -> RelayOption {
        RelayOption {
            id: id.to_owned(),
            label: label.to_owned(),
            kind,
        }
    }

    /// ` 1  Allow once   2  Reject once` (MOD-115 M3 D5: the keys are chips).
    fn two_options() -> Vec<RelayOption> {
        vec![
            option("allow", "Allow once", RelayOptionKind::AllowOnce),
            option("reject", "Reject once", RelayOptionKind::RejectOnce),
        ]
    }

    /// A pending request on `step` of `run`.
    fn pending_on(
        run: RunId,
        step: StepId,
        summary: Option<&str>,
        options: Vec<RelayOption>,
    ) -> StepPermission {
        StepPermission {
            id: PermissionId::new(),
            run_id: run,
            run_step_id: step,
            session: RelaySessionId::new(),
            request_id: "req-1".to_owned(),
            tool_call_id: Some("call-1".to_owned()),
            summary: summary.map(str::to_owned),
            options,
            status: PermissionStatus::Pending,
            option_id: None,
            answered_by: None,
            answered_box: None,
            created_at: demo_at(1, 9),
            answered_at: None,
            resolved_at: None,
        }
    }

    /// A `RelayView` reply for `item`.
    fn relay(item: ItemId, permissions: Vec<StepPermission>, cancels: Vec<RunId>) -> StoreReply {
        StoreReply::RelayView {
            item,
            view: Box::new(RelayView {
                permissions,
                cancels,
                follow_ups: Vec::new(),
            }),
            live: LiveView::Unread,
        }
    }

    /// The `FEAT-1` pane with a two-option request pending on `prd`, the step under the cursor.
    async fn asking(shell: &Shell) -> (RunsTab, StepPermission) {
        let mut pane = pane(shell).await;
        let pending = pending_on(
            ids::RUN_1,
            ids::STEP_PRD,
            Some("execute: cargo test"),
            two_options(),
        );
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, vec![pending.clone()], Vec::new()),
            &mut shell.ctx(),
        );
        assert!(shell.emit.is_empty(), "a relay view asks for nothing");
        (pane, pending)
    }

    /// D14: a digit on a step with a pending request answers it with that option's id.
    #[tokio::test]
    async fn a_digit_answers_the_pending_request_under_the_cursor() {
        let shell = Shell::new();
        let (mut pane, pending) = asking(&shell).await;
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));

        assert_eq!(
            pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
            Handled::Consumed
        );
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
                if *permission == pending.id && option_id == "reject"),
            "one answer, the second option's id: {sent:?}"
        );
    }

    /// MOD-115 M2 D7: the answers are `answer.option_*` rows: a rebound option answers, and its
    /// old digit passes on (it selects a tab).
    #[tokio::test]
    async fn a_rebound_answer_answers_and_its_old_digit_passes() {
        let mut shell = Shell::new();
        shell.keys = crate::keys::load_str("version = 2\n[answer]\noption_2 = \"f8\"\n")
            .expect("the keys load");
        let (mut pane, pending) = asking(&shell).await;
        // RV1 H2: the request's options name the answers in force.
        let [_, options] = permission_lines(&pending, &shell.keys, &Theme::default());
        let options = text(&options);
        assert!(
            options.contains(" 1  Allow once") && options.contains(" F8  Reject once"),
            "{options:?}"
        );
        assert!(!options.contains(" 2 "), "{options:?}");
        assert_eq!(
            pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
            Handled::Pass
        );
        assert!(
            requests(shell.emit.take()).is_empty(),
            "`2` answers nothing"
        );
        assert_eq!(
            pane.on_key(key(KeyCode::F(8)), &mut shell.ctx()),
            Handled::Consumed
        );
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
                if *permission == pending.id && option_id == "reject"),
            "the second option's id: {sent:?}"
        );
    }

    /// MOD-115 M2 RV1 H2: the rejection note, the follow-up and the close-out's naming and typed
    /// stages name the submit key in force (`Enter` under the compiled keys); `Esc` is written as
    /// is (MD7). MOD-150 M2 review L4: the naming stage's submit moves on to the typed stage, so
    /// its verb is `next`, not `close`.
    #[test]
    fn the_field_hints_name_the_submit_key_in_force() {
        let keys = crate::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
            .expect("the keys load");
        for (spec, verb) in [
            (REJECT_HINT, "reject"),
            (FOLLOW_UP_HINT, "send"),
            (NAMING_HINT, "next"),
            (TYPED_HINT, "close"),
        ] {
            assert_eq!(
                Keys::compiled().hint(views::CAPTURE, spec),
                format!("Enter {verb} \u{b7} Esc cancel")
            );
            assert_eq!(
                keys.hint(views::CAPTURE, spec),
                format!("Ctrl+t {verb} \u{b7} Esc cancel")
            );
        }
    }

    /// MOD-115 M2 D7: the close-out warning's resolution keys are the `[choice]` rows: a rebound
    /// one cycles the resolution, the old letter no longer does.
    #[tokio::test]
    async fn a_rebound_resolution_key_cycles_and_the_old_letter_does_not() {
        let mut shell = Shell::new();
        shell.keys = crate::keys::load_str("version = 2\n[choice]\nnext = \"ctrl-n\"\n")
            .expect("the keys load");
        let mut pane = warned(&shell).await;
        // RV1 H2: the warning's hint names the resolution keys in force.
        assert_eq!(
            shell.keys.hint(pane.stack(), pane.hint_spec()),
            "\u{2190}/Ctrl+n resolution \u{b7} y next \u{b7} n cancel"
        );
        assert_eq!(
            Keys::compiled().hint(pane.stack(), pane.hint_spec()),
            "\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"
        );
        let before = footer(&pane);
        pane.on_key(key(KeyCode::Char('l')), &mut shell.ctx());
        assert_eq!(footer(&pane), before, "`l` is no resolution key now");
        pane.on_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &mut shell.ctx(),
        );
        let after = footer(&pane);
        assert_ne!(after, before, "`ctrl-n` cycles the resolution");
        // `choice.toggle` steps forward too, as the `?` box lists it.
        pane.on_key(key(KeyCode::Char(' ')), &mut shell.ctx());
        assert_ne!(footer(&pane), after, "Space cycles the resolution");
    }

    /// MOD-115 M2 RV1 repair 1 (MD4): before M2 the warning took only its arrows and `h`/`l`,
    /// so a version-1 `[confirm] yes = ["space"]` continued it on `Space`, and still does:
    /// `choice.toggle` steps aside here, and the hint names `Space` as the continue key.
    #[tokio::test]
    async fn a_version_1_yes_on_space_continues_the_warning() {
        let mut shell = Shell::new();
        shell.keys =
            crate::keys::load_str("version = 1\n[confirm]\nyes = [\"space\"]\n").expect("loads");
        let mut pane = warned(&shell).await;
        assert_eq!(
            shell.keys.hint(pane.stack(), pane.hint_spec()),
            "\u{2190}/\u{2192} resolution \u{b7} Space next \u{b7} n cancel"
        );
        let resolution = picked(&pane);
        assert_eq!(
            pane.on_key(key(KeyCode::Char(' ')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(
            matches!(
                &pane.mode,
                Mode::CloseOut(CloseOutStage::Typed { checklist, .. })
                    if checklist.preview.resolution == resolution
            ),
            "Space nexts: {:?}",
            pane.mode
        );
    }

    /// D14: a second digit while the first answer is in flight sends nothing. Its
    /// `AnswerPermission` would supersede the first in the app's staleness gate
    /// (`App::dispatch`), so the first answer's `PermissionAnswered` would be dropped and the
    /// second's `already answered` refusal would be all the status line showed. The request stays
    /// taken while a relay view drawn before the answer still lists it; a refusal frees it.
    #[tokio::test]
    async fn a_second_digit_while_the_answer_is_in_flight_sends_nothing() {
        let shell = Shell::new();
        let (mut pane, pending) = asking(&shell).await;

        assert_eq!(
            pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert_eq!(
            pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
            Handled::Consumed,
            "the step still shows its request, so the digit is still the pane's"
        );
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
                if *permission == pending.id && option_id == "allow"),
            "exactly one answer, the first digit's: {sent:?}"
        );

        // A view read before the answer landed still lists the request as pending.
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, vec![pending.clone()], Vec::new()),
            &mut shell.ctx(),
        );
        pane.on_reply(
            &StoreReply::PermissionAnswered {
                permission: pending.id,
            },
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();
        assert_eq!(
            pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(
            shell.emit.is_empty(),
            "an answered request is never answered again: {:?}",
            shell.emit.take()
        );

        // A refused answer leaves the request open to another try.
        let (mut pane, pending) = asking(&shell).await;
        pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::Failed {
                request: "answer_permission",
                message: htui_core::model::EXECUTOR_GONE.to_owned(),
            },
            &mut shell.ctx(),
        );
        let _ = shell.emit.take();
        pane.on_key(key(KeyCode::Char('2')), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::AnswerPermission { permission, option_id }]
                if *permission == pending.id && option_id == "reject"),
            "after a refusal the next digit answers again: {sent:?}"
        );
    }

    /// D14, OQ-4: offline the relay read is an empty view (`try_serve`); the pane takes it
    /// quietly - no request, no strip, no `cancel requested`, and the digits stay tab select.
    #[tokio::test]
    async fn an_empty_relay_view_draws_nothing_and_digits_pass() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        let before = lines(&pane, &shell);
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, Vec::new(), Vec::new()),
            &mut shell.ctx(),
        );
        assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
        assert_eq!(
            pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
            Handled::Pass
        );
        assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
        assert_eq!(
            lines(&pane, &shell),
            before,
            "the drawing is the one with no view"
        );
    }

    /// D14, `chat/mod.rs`: while a request is pending every digit is the pane's, so one past the
    /// offered options neither answers nor switches the tab.
    #[tokio::test]
    async fn a_digit_past_the_offered_options_is_consumed_and_sends_nothing() {
        let shell = Shell::new();
        let (mut pane, _) = asking(&shell).await;
        for digit in ['3', '5', '9'] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(digit)), &mut shell.ctx()),
                Handled::Consumed,
                "`{digit}`"
            );
        }
        assert!(shell.emit.is_empty(), "{:?}", shell.emit.take());
    }

    /// D14: with nothing pending under the cursor a digit passes on to the global tab select.
    #[tokio::test]
    async fn a_digit_with_no_pending_request_passes_to_tab_select() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        assert_eq!(
            pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
            Handled::Pass,
            "no relay view at all"
        );

        let elsewhere = pending_on(ids::RUN_1, ids::STEP_PLAN, None, two_options());
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, vec![elsewhere], Vec::new()),
            &mut shell.ctx(),
        );
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
        for digit in ['1', '2', '9'] {
            assert_eq!(
                pane.on_key(key(KeyCode::Char(digit)), &mut shell.ctx()),
                Handled::Pass,
                "a request on another step does not take `{digit}`"
            );
        }
        assert!(shell.emit.is_empty());
    }

    /// D14: a relay view answered for another item is not this pane's, and an item change drops
    /// the one it kept.
    #[tokio::test]
    async fn a_relay_view_for_another_item_is_dropped() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        let pending = pending_on(ids::RUN_1, ids::STEP_PRD, None, two_options());
        pane.on_reply(
            &relay(ids::HTUI_ANA_2, vec![pending], Vec::new()),
            &mut shell.ctx(),
        );
        assert_eq!(
            pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
            Handled::Pass
        );
        assert!(shell.emit.is_empty());

        let (mut pane, _) = asking(&shell).await;
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(feat_1_runs().await), &mut shell.ctx());
        let _ = shell.emit.take();
        assert_eq!(
            pane.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
            Handled::Pass,
            "an item change forgets the relay view until the next one arrives"
        );
    }

    /// D14: the summary and the strip are two more lines, each exactly the pane's 43 columns
    /// whatever they hold, drawn right under the step's own two.
    #[tokio::test]
    async fn a_step_with_a_pending_request_takes_two_more_lines_each_forty_three_wide() {
        let theme = Theme::default();
        let long = "a summary far too long for any pane ".repeat(6);
        let four = vec![
            option(
                "allow-once",
                "Allow this one call of a very long tool",
                RelayOptionKind::AllowOnce,
            ),
            option(
                "allow-always",
                "Allow every call like it from now on",
                RelayOptionKind::AllowAlways,
            ),
            option(
                "reject-once",
                "Reject this one call",
                RelayOptionKind::RejectOnce,
            ),
            option(
                "reject-always",
                "Reject every call like it",
                RelayOptionKind::RejectAlways,
            ),
        ];
        assert!(cell_width(&long) >= 200);
        for (summary, options) in [
            (Some("execute: cargo test"), two_options()),
            (Some(long.as_str()), two_options()),
            (None, two_options()),
            (Some("edit: src/lib.rs"), four),
        ] {
            let pending = pending_on(ids::RUN_1, ids::STEP_PRD, summary, options);
            let [asks, strip] = permission_lines(&pending, Keys::compiled(), &theme);
            for line in [&asks, &strip] {
                assert_eq!(
                    line.width(),
                    PANE,
                    "{:?} is not {PANE} columns wide",
                    text(line)
                );
            }
            let asks = text(&asks);
            assert!(asks.starts_with(&blank(INDENT)), "{asks:?}");
            let shown = summary.unwrap_or("a permission");
            assert!(
                asks.trim_start()
                    .starts_with(&format!("asks: {}", &shown[..shown.len().min(10)])),
                "{asks:?}"
            );
            assert!(text(&strip).contains(" 1  "), "{:?}", text(&strip));
        }

        let shell = Shell::new();
        let (pane, _) = asking(&shell).await;
        let drawn = lines(&pane, &shell);
        let at = drawn
            .iter()
            .position(|line| line.contains("prd"))
            .expect("the `prd` step is listed");
        assert!(
            drawn[at + 2].contains("asks: execute: cargo test"),
            "the summary is right under the step's second line: {drawn:#?}"
        );
        assert!(
            drawn[at + 3].contains(" 1  Allow once   2  Reject once"),
            "and the strip under it: {drawn:#?}"
        );
        assert!(
            drawn[at + 4].contains("plan"),
            "the next step follows: {drawn:#?}"
        );
        assert_eq!(
            drawn.iter().filter(|line| !line.is_empty()).count(),
            2 + 2 + 4 * 2 + 2,
            "the header, the run, four two-line steps and the request's two"
        );
    }

    /// D14: a run with a pending cancel says so under its grid, which does not move.
    #[tokio::test]
    async fn a_run_with_a_pending_cancel_says_cancel_requested() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        let before = lines(&pane, &shell);
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, Vec::new(), vec![ids::RUN_1]),
            &mut shell.ctx(),
        );
        let after = lines(&pane, &shell);
        assert_eq!(
            after[..4],
            before[..4],
            "the header and the run grid are unchanged"
        );
        assert_eq!(
            after[4].trim(),
            "cancel requested",
            "one more line, under the grid: {after:#?}"
        );
        // The browse row stays on the pane's last row (ANA-26 §8); the list above it moves down.
        assert_eq!(after.last(), before.last(), "{after:#?}");
        assert_eq!(
            after[5..after.len() - 1],
            before[4..before.len() - 2],
            "{after:#?}"
        );
    }

    /// R-51: a `Waiting` frame shows the run waiting without a re-read, and the next frame that
    /// invalidates clears it.
    #[tokio::test]
    async fn a_waiting_frame_shows_the_run_waiting_and_a_later_frame_clears_it() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let before = lines(&pane, &shell);
        assert!(
            !before
                .iter()
                .any(|line| line.contains("waiting for the walk"))
        );
        pane.on_reply(
            &StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run: Some(ids::RUN_1),
                kind: FrameKind::Waiting,
            }),
            &mut shell.ctx(),
        );
        assert!(shell.emit.is_empty(), "a wait is not a re-read");
        let waiting = lines(&pane, &shell);
        assert!(
            waiting
                .iter()
                .any(|line| line.trim() == "waiting for the walk"),
            "{waiting:#?}"
        );
        assert!(waiting.iter().all(|line| cell_width(line) <= PANE));
        pane.on_reply(
            &StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run: Some(ids::RUN_1),
                kind: FrameKind::Rested(Rest {
                    run: RunStatus::AwaitingApproval,
                    position: Some(1),
                    failure: None,
                }),
            }),
            &mut shell.ctx(),
        );
        assert!(
            is_one_re_read(&requests(shell.emit.take()), ids::HTUI_FEAT_1),
            "the rest re-reads once"
        );
        let after = lines(&pane, &shell);
        assert!(
            !after
                .iter()
                .any(|line| line.contains("waiting for the walk"))
        );
    }

    /// R-51 (review F1): the walk's own frames (`Changed` at a step start, `SessionDone` after
    /// one) land while the command is still queued, so they keep the line; the rest ends it.
    #[tokio::test]
    async fn a_walks_own_frames_keep_the_waiting_line() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let frame = |kind| {
            StoreReply::RunStream(RunFrame {
                item: ids::HTUI_FEAT_1,
                run: Some(ids::RUN_1),
                kind,
            })
        };
        let shown = |pane: &_| {
            lines(pane, &shell)
                .iter()
                .any(|line| line.trim() == "waiting for the walk")
        };
        pane.on_reply(&frame(FrameKind::Waiting), &mut shell.ctx());
        assert!(shown(&pane));
        for kind in [
            FrameKind::Changed,
            FrameKind::SessionDone {
                step: ids::STEP_PRD,
            },
            FrameKind::Started,
        ] {
            pane.on_reply(&frame(kind.clone()), &mut shell.ctx());
            let _ = shell.emit.take();
            assert!(shown(&pane), "{kind:?} keeps the line");
        }
        pane.on_reply(&frame(FrameKind::Adopted), &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(!shown(&pane), "Adopted ends the wait");
        pane.on_reply(&frame(FrameKind::Waiting), &mut shell.ctx());
        pane.on_reply(&frame(FrameKind::Error("x".into())), &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(!shown(&pane), "Error ends the wait");
    }

    /// D14, B-13: an answer, applied or refused, re-reads the runs; the refusal's sentence is on
    /// the status line already.
    #[tokio::test]
    async fn an_answer_reply_re_reads_the_runs() {
        let shell = Shell::new();
        let (mut pane, pending) = asking(&shell).await;
        pane.on_reply(
            &StoreReply::PermissionAnswered {
                permission: pending.id,
            },
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));

        pane.on_reply(
            &StoreReply::Failed {
                request: "answer_permission",
                message: htui_core::model::EXECUTOR_GONE.to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));
    }

    // -----------------------------------------------------------------------------------------
    // MOD-70 plan D13, D14: a typed follow-up for a running engine step.
    // -----------------------------------------------------------------------------------------

    /// The `FEAT-1` pane with its cursor step, `prd`, running on the main slot, after `edit` had
    /// its say over the run; with every verdict allowed when `actions`, else with none loaded.
    async fn following(shell: &Shell, actions: bool, edit: fn(&mut RunSummary)) -> RunsTab {
        let mut runs = feat_1_runs().await;
        runs[0].steps[0].status = StepStatus::Running;
        runs[0].steps[0].fanout_index = 0;
        edit(&mut runs[0]);
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        if actions {
            let actions = verdicts(ids::HTUI_FEAT_1, &pane.runs, true, DocumentId::new());
            pane.on_reply(&StoreReply::RunActions(Box::new(actions)), &mut shell.ctx());
        }
        let _ = shell.emit.take();
        assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
        pane
    }

    /// The newest follow-up of `step`, as the relay view carries it.
    fn follow_up(step: StepId, status: RunCommandStatus, resolution: Option<&str>) -> FollowUpView {
        FollowUpView {
            id: RunCommandId::new(),
            run_id: ids::RUN_1,
            run_step_id: step,
            status,
            resolution: resolution.map(str::to_owned),
            issued_at: demo_at(1, 9),
            resolved_at: None,
        }
    }

    /// A `RelayView` reply for `item` carrying `follow_ups` and nothing else.
    fn relay_with(item: ItemId, follow_ups: Vec<FollowUpView>) -> StoreReply {
        StoreReply::RelayView {
            item,
            view: Box::new(RelayView {
                permissions: Vec::new(),
                cancels: Vec::new(),
                follow_ups,
            }),
            live: LiveView::Unread,
        }
    }

    /// D14: `i` on a running main step opens the input, for that step, and sends nothing yet.
    #[tokio::test]
    async fn i_on_a_running_main_step_opens_the_follow_up_input() {
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        assert_eq!(
            pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(
            matches!(pane.mode, Mode::FollowUp { step, .. } if step == ids::STEP_PRD),
            "the input is the cursor step's: {:?}",
            pane.mode
        );
        assert!(pane.captures_input());
        assert!(shell.emit.is_empty(), "`i` only opens the input");
        let footer = footer(&pane);
        assert_eq!(footer.len(), 3, "{footer:?}");
        assert_eq!(footer[0], "follow-up for the running step:");
        assert_eq!(footer[2], "Enter send · Esc cancel");
    }

    /// D12, D14: `i` anywhere but a running main step of a graph run says why and sends nothing,
    /// whether or not the run actions have loaded: a follow-up has no verdict to wait on.
    #[tokio::test]
    async fn i_says_why_on_a_judge_a_parked_or_a_done_step() {
        /// What a case does to the run before `i`.
        type Edit = fn(&mut RunSummary);
        let cases: [(&str, Edit, &str); 4] = [
            (
                "a judge",
                |run| run.steps[0].fanout_index = -1,
                FOLLOW_UP_JUDGE,
            ),
            (
                "a parked step",
                |run| run.steps[0].status = StepStatus::AwaitingApproval,
                FOLLOW_UP_NOT_RUNNING,
            ),
            (
                "a done step",
                |run| run.steps[0].status = StepStatus::Done,
                FOLLOW_UP_NOT_RUNNING,
            ),
            ("a chat", |run| run.kind = RunKind::Chat, FOLLOW_UP_CHAT_RUN),
        ];
        for actions in [true, false] {
            for (name, edit, sentence) in cases {
                let shell = Shell::new();
                let mut pane = following(&shell, actions, edit).await;
                assert_eq!(
                    pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx()),
                    Handled::Consumed,
                    "{name}"
                );
                let emitted = shell.emit.take();
                assert!(
                    matches!(emitted.as_slice(), [Action::Error(said)] if said == sentence),
                    "{name} (actions loaded: {actions}) says `{sentence}` and sends nothing: \
                     {emitted:?}"
                );
                assert!(!pane.captures_input(), "{name} opens nothing");
            }
        }
    }

    /// D13, D14: `Enter` sends the text as typed, for the step, and goes back to the list.
    #[tokio::test]
    async fn enter_sends_a_follow_up_and_returns_to_browse() {
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
        type_text(&mut pane, &shell, "use the smaller fixture");
        assert_eq!(footer(&pane)[1], "use the smaller fixture", "on screen");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::FollowUp { step, text }]
                if *step == ids::STEP_PRD && text.as_str() == "use the smaller fixture"),
            "one follow-up, the text as typed: {sent:?}"
        );
        assert!(!pane.captures_input(), "and back to the list");
        assert!(matches!(pane.mode, Mode::Browse));
    }

    /// D2, D12: an empty or blank follow-up says it needs text and stays open.
    #[tokio::test]
    async fn an_empty_follow_up_stays_open_with_its_sentence() {
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
        type_text(&mut pane, &shell, "   ");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(said)] if said == FOLLOW_UP_EMPTY),
            "{emitted:?}"
        );
        assert!(
            matches!(pane.mode, Mode::FollowUp { step, .. } if step == ids::STEP_PRD),
            "the input stays open: {:?}",
            pane.mode
        );
    }

    /// D2, I-5: a credential-shaped follow-up is refused on the typing box, by the rule's name and
    /// never by the key, and the input stays open so the text can be edited.
    #[tokio::test]
    async fn a_credential_shaped_follow_up_stays_open_and_sends_nothing() {
        let key_text = format!("sk-ant-api03-{}", "a".repeat(30));
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
        assert_eq!(
            pane.on_paste(&format!("try {key_text}"), &mut shell.ctx()),
            Handled::Consumed
        );
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(said)]
                if said.contains("anthropic_api_key") && !said.contains("sk-ant")),
            "the rule, not the key, and nothing sent: {emitted:?}"
        );
        assert!(matches!(pane.mode, Mode::FollowUp { .. }), "still open");
    }

    /// D14: `Esc` leaves the input and sends nothing, as the rejection note's does.
    #[tokio::test]
    async fn esc_leaves_the_follow_up_input() {
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
        type_text(&mut pane, &shell, "never mind");
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(
            pane.on_key(ctrl_c, &mut shell.ctx()),
            Handled::Pass,
            "the input lets `ctrl-c` through"
        );
        pane.on_key(key(KeyCode::Esc), &mut shell.ctx());
        assert!(!pane.captures_input(), "`Esc` drops the follow-up");
        assert!(shell.emit.is_empty(), "and sends nothing");
    }

    /// MOD-22 review M-1's rule for the new field: a bracketed paste is typed into it.
    #[tokio::test]
    async fn a_paste_reaches_the_follow_up_field() {
        let shell = Shell::new();
        let mut pane = following(&shell, true, |_| {}).await;
        pane.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
        assert_eq!(
            pane.on_paste("use the smaller fixture", &mut shell.ctx()),
            Handled::Consumed
        );
        assert_eq!(footer(&pane)[1], "use the smaller fixture");
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx());
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::FollowUp { text, .. }]
                if text.as_str() == "use the smaller fixture"),
            "{sent:?}"
        );
    }

    /// D13: a follow-up, queued or refused, re-reads the runs (and so the relay view); the
    /// refusal's sentence is on the status line already.
    #[tokio::test]
    async fn a_follow_up_reply_re_reads_the_runs() {
        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_reply(
            &StoreReply::FollowUpQueued {
                step: ids::STEP_PRD,
            },
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));

        pane.on_reply(
            &StoreReply::Failed {
                request: "follow_up",
                message: FOLLOW_UP_SESSION_ENDED.to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(is_one_re_read(
            &requests(shell.emit.take()),
            ids::HTUI_FEAT_1
        ));
    }

    /// D14, blueprint B-7: a step's newest follow-up is one more line (queued, sent) or three
    /// (refused: the label and its reason, wrapped), each exactly the pane's 43 columns from
    /// column 2, and PRD Q7's pending label is read whole.
    #[tokio::test]
    async fn a_step_with_a_follow_up_takes_its_lines_each_forty_three_wide() {
        let theme = Theme::default();
        for (status, resolution, expected) in [
            (RunCommandStatus::Pending, None, 1),
            (RunCommandStatus::Applied, None, 1),
            (RunCommandStatus::Refused, Some(FOLLOW_UP_SESSION_ENDED), 3),
        ] {
            let view = follow_up(ids::STEP_PRD, status, resolution);
            let drawn = follow_up_lines(&view, &theme);
            assert_eq!(drawn.len(), expected, "{status:?}: {drawn:?}");
            for line in &drawn {
                assert_eq!(line.width(), PANE, "{:?} is not {PANE} wide", text(line));
                assert!(
                    text(line).starts_with(&blank(FOLLOW_UP_INDENT)),
                    "{:?} starts at column {FOLLOW_UP_INDENT}",
                    text(line)
                );
            }
            let first = text(&drawn[0]);
            let label = match status {
                RunCommandStatus::Pending => FOLLOW_UP_QUEUED,
                RunCommandStatus::Applied => FOLLOW_UP_SENT,
                _ => FOLLOW_UP_REFUSED,
            };
            assert_eq!(first.trim(), label, "the label, whole");
            if let Some(resolution) = resolution {
                let reason: Vec<String> = drawn[1..]
                    .iter()
                    .map(|line| text(line).trim().to_owned())
                    .collect();
                assert_eq!(reason.join(" "), resolution, "the reason, whole");
            }
        }

        let shell = Shell::new();
        let mut pane = pane(&shell).await;
        pane.on_reply(
            &relay_with(
                ids::HTUI_FEAT_1,
                vec![follow_up(ids::STEP_PRD, RunCommandStatus::Pending, None)],
            ),
            &mut shell.ctx(),
        );
        let drawn = lines(&pane, &shell);
        let at = drawn
            .iter()
            .position(|line| line.contains("prd"))
            .expect("the `prd` step is listed");
        assert_eq!(
            drawn[at + 2],
            format!("{}{FOLLOW_UP_QUEUED}", blank(FOLLOW_UP_INDENT)),
            "the pending line is right under the step's second line: {drawn:#?}"
        );
        assert!(
            drawn[at + 3].contains("plan"),
            "the next step follows: {drawn:#?}"
        );
        assert_eq!(
            drawn.iter().filter(|line| !line.is_empty()).count(),
            2 + 2 + 4 * 2 + 1,
            "only the step with the follow-up grew: {drawn:#?}"
        );

        pane.on_reply(
            &relay_with(
                ids::HTUI_FEAT_1,
                vec![follow_up(
                    ids::STEP_PRD,
                    RunCommandStatus::Refused,
                    Some(FOLLOW_UP_SESSION_ENDED),
                )],
            ),
            &mut shell.ctx(),
        );
        let drawn = lines(&pane, &shell);
        assert!(drawn[at + 2].contains(FOLLOW_UP_REFUSED), "{drawn:#?}");
        assert!(
            drawn[at + 5].contains("plan"),
            "three lines, then the next step: {drawn:#?}"
        );
    }

    /// Blueprint B-7: every reason D12 refuses a queued follow-up with fits two lines of the 41
    /// columns a follow-up line has, the scrubber's with the longest rule name in `scrub.rs`.
    #[test]
    fn every_follow_up_resolution_fits_two_lines() {
        let theme = Theme::default();
        let scrubbed: Vec<String> = [
            "anthropic_api_key",
            "aws_access_key_id",
            "stripe_secret_key",
        ]
        .into_iter()
        .map(executor_scrub_refusal)
        .collect();
        let mut reasons = vec![
            FOLLOW_UP_SESSION_ENDED,
            FOLLOW_UP_SESSION_CANCELLED,
            FOLLOW_UP_RUN_CANCELLED,
        ];
        reasons.extend(scrubbed.iter().map(String::as_str));
        for reason in reasons {
            let rows = cells::wrap(reason, PANE - FOLLOW_UP_INDENT);
            assert!(
                rows.len() <= 2,
                "{reason:?} takes {} lines: {rows:?}",
                rows.len()
            );
            let view = follow_up(ids::STEP_PRD, RunCommandStatus::Refused, Some(reason));
            let drawn = follow_up_lines(&view, &theme);
            let shown: Vec<String> = drawn
                .iter()
                .skip(1)
                .map(|line| text(line).trim().to_owned())
                .collect();
            assert_eq!(shown.join(" "), reason, "nothing of {reason:?} is cut");
        }
    }

    // -----------------------------------------------------------------------------------------
    // MOD-69 plan D8: a reveal's run and step (blueprint §4.4).
    // -----------------------------------------------------------------------------------------

    /// Two runs, newest first: a copy of `FEAT-1`'s run with fresh ids, then the fixture's
    /// `RUN_1` with `STEP_PRD`..`STEP_REVIEW`. The cursor's first entry is the copy's first step.
    async fn two_runs() -> Vec<RunSummary> {
        let mut runs = vec![copied_run().await];
        runs.extend(feat_1_runs().await);
        runs
    }

    /// A pane holding [`two_runs`] for `FEAT-1`, what the reply asked for drained.
    async fn two_run_pane(shell: &Shell) -> RunsTab {
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(two_runs().await), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    #[tokio::test]
    async fn a_focus_armed_before_the_runs_reply_moves_the_cursor_to_the_step() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.focus(None, Some(ids::STEP_REVIEW), &shell.ctx());
        assert_eq!(pane.selected_step(), None, "no rows yet: the focus waits");

        pane.on_reply(&StoreReply::Runs(two_runs().await), &mut shell.ctx());
        assert_eq!(pane.selected_step(), Some(ids::STEP_REVIEW));
        assert_eq!(pane.pending_focus, None, "a landed focus is disarmed");
    }

    #[tokio::test]
    async fn a_focus_on_loaded_runs_applies_at_once() {
        let shell = Shell::new();
        let mut pane = two_run_pane(&shell).await;
        pane.focus(Some(ids::RUN_1), Some(ids::STEP_IMPL), &shell.ctx());
        assert_eq!(pane.selected_step(), Some(ids::STEP_IMPL));
        assert_eq!(pane.pending_focus, None);
        assert!(
            shell.emit.is_empty(),
            "the rows are on hand: nothing is asked"
        );
    }

    #[tokio::test]
    async fn a_focus_finds_a_step_in_a_run_other_than_the_cursors() {
        let shell = Shell::new();
        let mut pane = two_run_pane(&shell).await;
        let newer = pane.runs[0].id;
        assert_eq!(pane.entry_run().map(|run| run.id), Some(newer));

        pane.focus(None, Some(ids::STEP_PLAN), &shell.ctx());
        assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));
        assert_eq!(pane.entry_run().map(|run| run.id), Some(ids::RUN_1));
    }

    #[tokio::test]
    async fn a_focus_with_no_step_lands_on_the_runs_first_entry() {
        let shell = Shell::new();
        let stepless = stepless_run().await;
        let mut runs = two_runs().await;
        runs.push(stepless.clone());
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());

        pane.focus(Some(ids::RUN_1), None, &shell.ctx());
        assert_eq!(
            pane.selected_step(),
            Some(ids::STEP_PRD),
            "the run's first step"
        );

        pane.focus(Some(stepless.id), None, &shell.ctx());
        assert_eq!(pane.entry_run().map(|run| run.id), Some(stepless.id));
        assert_eq!(
            pane.selected_step(),
            None,
            "a run with no step is its own entry"
        );
    }

    #[tokio::test]
    async fn a_focus_the_reply_does_not_hold_leaves_the_cursor_and_says_nothing() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.focus(None, Some(StepId::new()), &shell.ctx());
        let runs = two_runs().await;
        let first = runs[0].steps[0].id;
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());

        assert_eq!(pane.selected_step(), Some(first), "D198's first entry");
        assert_eq!(pane.pending_focus, None, "a missed focus is dropped");
        assert!(
            !shell
                .emit
                .take()
                .iter()
                .any(|action| matches!(action, Action::Error(_))),
            "a missed focus is silent"
        );

        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        let moved = pane.selected_step();
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert_eq!(
            pane.selected_step(),
            moved,
            "a second reply does not move it"
        );

        // A step the rows lack does not fall back to its run's first entry.
        pane.focus(Some(ids::RUN_1), Some(StepId::new()), &shell.ctx());
        assert_eq!(pane.selected_step(), moved);
    }

    #[tokio::test]
    async fn an_item_change_disarms_a_pending_focus() {
        let shell = Shell::new();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.focus(None, Some(ids::STEP_REVIEW), &shell.ctx());
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        assert_eq!(pane.pending_focus, None);

        let runs = two_runs().await;
        let first = runs[0].steps[0].id;
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert_eq!(pane.selected_step(), Some(first));
    }
    /// A move the user makes beats a reveal still waiting on its rows: `J`, `K` or a clicked
    /// node disarms it, so a later `Runs` reply (a poll, a re-read after a failed one) keeps the
    /// cursor where the user put it (repair round 1).
    #[tokio::test]
    async fn a_cursor_move_disarms_a_pending_focus() {
        let shell = Shell::new();
        let newer = vec![copied_run().await];
        // The same copy plus `RUN_1` (`copied_run` mints fresh ids on every call).
        let mut runs = newer.clone();
        runs.extend(feat_1_runs().await);

        for user_move in ["J", "K", "click"] {
            let mut pane = RunsTab::new();
            pane.on_item_change(Some(ids::HTUI_FEAT_1));
            pane.on_reply(&StoreReply::Runs(newer.clone()), &mut shell.ctx());
            pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
            // The rows lack the step: the focus stays armed for the next reply.
            pane.focus(None, Some(ids::STEP_REVIEW), &shell.ctx());
            assert!(pane.pending_focus.is_some(), "{user_move}: armed");

            match user_move {
                "J" => drop(pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx())),
                "K" => drop(pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx())),
                _ => pane.select_step(newer[0].steps[0].id, &Theme::default()),
            }
            let moved = pane.selected_step();
            assert_eq!(pane.pending_focus, None, "{user_move}: disarmed");

            pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
            let _ = shell.emit.take();
            assert_eq!(
                pane.selected_step(),
                moved,
                "{user_move}: the reply keeps the user's cursor"
            );
        }
    }

    // -----------------------------------------------------------------------------------------
    // MOD-115 M4 L-runs: the step in words (E10), the marks in their columns (D-18), the
    // questions as kit modals (C7), the accents (E9) and the chord pressed (MD-A).
    // -----------------------------------------------------------------------------------------

    /// The fixture's first step at `(position, attempt, fanout_index)`, with a fresh id.
    async fn at_slot(position: i32, attempt: i32, fanout_index: i32) -> RunStepSummary {
        RunStepSummary {
            id: StepId::new(),
            position,
            attempt,
            fanout_index,
            ..feat_1_runs().await[0].steps[0].clone()
        }
    }

    /// A fan-out slot at `(2, attempt)`: two candidates and their judge.
    async fn fanned_out(attempt: i32) -> Vec<RunStepSummary> {
        vec![
            at_slot(2, attempt, 0).await,
            at_slot(2, attempt, 1).await,
            at_slot(2, attempt, -1).await,
        ]
    }

    /// E10: a step's place reads in words for every slot shape: nothing for a plain first try,
    /// `try n` past the first attempt, `candidate n` (counted from one) in a fan-out slot and
    /// `judge` for its judge, the try first when there are both. Its position is the row order.
    #[tokio::test]
    async fn every_slot_shape_reads_its_place_in_words() {
        let plain = at_slot(0, 1, 0).await;
        assert_eq!(place(&plain, std::slice::from_ref(&plain)), "");
        let retried = at_slot(0, 2, 0).await;
        assert_eq!(place(&retried, std::slice::from_ref(&retried)), "try 2");

        let slot = fanned_out(1).await;
        let places: Vec<String> = slot.iter().map(|step| place(step, &slot)).collect();
        assert_eq!(places, ["candidate 1", "candidate 2", "judge"]);

        let again = fanned_out(3).await;
        let places: Vec<String> = again.iter().map(|step| place(step, &again)).collect();
        assert_eq!(
            places,
            [
                "try 3 \u{b7} candidate 1",
                "try 3 \u{b7} candidate 2",
                "try 3 \u{b7} judge"
            ]
        );
        assert!(
            places.iter().all(|place| !place.contains('/')),
            "no slot id is left: {places:?}"
        );
    }

    /// E10: the step's name, its phase, leads its first line, and its second line opens with
    /// its place in a column as wide as its run's widest place, so a fan-out's gates line up; a
    /// run with no place opens the second line with the gate.
    #[tokio::test]
    async fn the_phase_leads_and_the_second_line_opens_with_the_place() {
        let theme = Theme::default();
        let slot = fanned_out(1).await;
        let lines: Vec<[String; 2]> = slot
            .iter()
            .map(|step| {
                step_lines(
                    step,
                    &slot,
                    None,
                    place_width(&slot),
                    false,
                    theme.accent,
                    &theme,
                )
                .map(|l| text(&l))
            })
            .collect();
        assert!(lines[0][0].starts_with("  prd "), "{:?}", lines[0][0]);
        assert!(
            lines[0][1].starts_with("    candidate 1 approved"),
            "{:?}",
            lines[0][1]
        );
        assert!(
            lines[2][1].starts_with("    judge       approved"),
            "{:?}",
            lines[2][1]
        );
        let gates: Vec<Option<usize>> = lines
            .iter()
            .map(|[_, second]| column(second, "approved"))
            .collect();
        assert!(gates.iter().all(|gate| *gate == gates[0]), "{gates:?}");

        let plain = at_slot(0, 1, 0).await;
        let [_, second] = step_lines(
            &plain,
            std::slice::from_ref(&plain),
            None,
            place_width(std::slice::from_ref(&plain)),
            false,
            theme.accent,
            &theme,
        );
        assert!(
            text(&second).starts_with("    approved "),
            "{:?}",
            text(&second)
        );
    }

    /// `fanned_out(attempt)` with `who` as every step's agent/model and the `~36k !` indicator
    /// when `figure`.
    async fn fanned_out_by(attempt: i32, model: &str, figure: bool) -> Vec<RunStepSummary> {
        let mut slot = fanned_out(attempt).await;
        for step in &mut slot {
            step.agent_name = Some("claude".to_owned());
            step.model = Some(model.to_owned());
            step.prompt_tokens = figure.then_some(35_988);
            step.trimmed = figure;
        }
        slot
    }

    /// A step's lines as the list draws them: [`step_lines`], then the wrapped tail if any.
    fn drawn(step: &RunStepSummary, slot: &[RunStepSummary], theme: &Theme) -> Vec<String> {
        let [first, second] = step_lines(
            step,
            slot,
            None,
            place_width(slot),
            false,
            theme.accent,
            theme,
        );
        let mut lines = vec![first, second];
        lines.extend(tail_line(step, place_width(slot), theme));
        for line in &lines {
            assert_eq!(line.width(), PANE, "{:?} is not {PANE} wide", text(line));
        }
        lines.iter().map(text).collect()
    }

    /// Repair 1 (review): no slot shape cuts its place or its tail. A retried fan-out's place
    /// (`try 2 \u{b7} candidate 1`, 19 cells) reads whole, so its candidates stay told apart; a
    /// tail that does not fit whole beside the place and the gate (`~36k ! claude/opus`, whole
    /// at the old fixed 24 cells) wraps to a line of its own under the place, whole.
    #[tokio::test]
    async fn a_fanout_keeps_its_place_and_its_tail_whole() {
        let theme = Theme::default();
        for attempt in [1, 2, 12] {
            let slot = fanned_out_by(attempt, "claude-opus", true).await;
            for step in &slot {
                let lines = drawn(step, &slot, &theme);
                let whole = place(step, &slot);
                assert!(
                    lines[1].starts_with(&format!("    {whole} ")),
                    "the place whole: {lines:#?}"
                );
                assert_eq!(tail(step), "~36k ! claude/opus");
                assert!(
                    lines.iter().any(|line| line.contains("~36k ! claude/opus")),
                    "the tail whole: {lines:#?}"
                );
                assert!(
                    lines.iter().all(|line| !line.contains('\u{2026}')),
                    "nothing is cut: {lines:#?}"
                );
            }
        }
    }

    /// Repair 1: a tail that fits beside the place stays on the place's line (two lines, as
    /// before the port), and a step with no place never wraps: its tail has the line's 28 cells.
    #[tokio::test]
    async fn a_tail_wraps_only_beside_a_place_it_does_not_fit() {
        let theme = Theme::default();
        let slot = fanned_out_by(1, "claude-opus", false).await;
        let lines = drawn(&slot[0], &slot, &theme);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[1].contains("claude/opus"), "{lines:#?}");

        let wide = fanned_out_by(1, "claude-opus", true).await;
        let lines = drawn(&wide[0], &wide, &theme);
        assert_eq!(lines.len(), 3, "{lines:#?}");
        assert!(
            lines[2].starts_with("    ~36k ! claude/opus"),
            "under the place: {lines:#?}"
        );
        assert!(
            !lines[1].contains("claude"),
            "not twice, nor cut on the place's line: {lines:#?}"
        );

        let mut plain = at_slot(0, 1, 0).await;
        plain.agent_name = Some(LONG_AGENT.to_owned());
        plain.model = Some(LONG_MODEL.to_owned());
        let lines = drawn(&plain, std::slice::from_ref(&plain), &theme);
        assert_eq!(lines.len(), 2, "no place, no wrap: {lines:#?}");
    }

    /// D-18, E10: every step status reads its mark (glyph and word) whole in the status column,
    /// `↷ superseded` being the widest, and both of every step's lines stay the pane's 43 cells:
    /// the phase at 2, the mark at 18, the usage at 31 and the duration at 38.
    #[tokio::test]
    async fn every_step_status_mark_fits_its_column() {
        let theme = Theme::default();
        let base = feat_1_runs().await[0].steps[0].clone();
        let widest = StepStatus::ALL
            .iter()
            .map(|&status| {
                let mark = label::step_status(status);
                cell_width(mark.glyph) + 1 + cell_width(mark.word)
            })
            .max();
        assert_eq!(widest, Some(STATUS_WIDTH), "the column is the widest mark");
        for &status in StepStatus::ALL {
            let mark = label::step_status(status);
            let step = RunStepSummary {
                status,
                ..base.clone()
            };
            for on_cursor in [false, true] {
                let lines = step_lines(
                    &step,
                    std::slice::from_ref(&step),
                    None,
                    place_width(std::slice::from_ref(&step)),
                    on_cursor,
                    theme.accent,
                    &theme,
                );
                for line in &lines {
                    assert_eq!(line.width(), PANE, "{status}: {:?}", text(line));
                }
                let chars: Vec<char> = text(&lines[0]).chars().collect();
                let cell = |from: usize, to: usize| -> String {
                    chars[from..to].iter().collect::<String>().trim().to_owned()
                };
                assert_eq!(cell(2, 17), "prd", "{status}");
                assert_eq!(
                    cell(18, 30),
                    format!("{} {}", mark.glyph, mark.word),
                    "{status}"
                );
                assert_eq!(cell(31, 37), usage_cell(step.usage.as_ref()), "{status}");
                assert_eq!(cell(38, 43), duration_cell(&step), "{status}");
                assert!(
                    !text(&lines[0]).contains(status.as_str()) || status.as_str() == mark.word,
                    "no raw status: {:?}",
                    text(&lines[0])
                );
            }
        }
    }

    /// E10: a run reads its status mark and its kind and mode as words, and its two grid lines
    /// are the pane's 43 cells for every status, kind and mode (`⚠ needs you`, `automatic`).
    #[tokio::test]
    async fn every_run_status_kind_and_mode_reads_as_words() {
        let theme = Theme::default();
        let run = feat_1_runs().await.remove(0);
        for &status in RunStatus::ALL {
            for &kind in RunKind::ALL {
                for &mode in RunMode::ALL {
                    let lines = run_lines(
                        &RunSummary {
                            status,
                            kind,
                            mode,
                            ..run.clone()
                        },
                        false,
                        &theme,
                    );
                    let mark = label::run_status(status);
                    for line in &lines[..2] {
                        assert_eq!(line.width(), PANE, "{:?}", text(line));
                    }
                    let first = text(&lines[0]);
                    assert!(first.starts_with(label::run_kind(kind)), "{first:?}");
                    assert!(
                        first.contains(&format!(" {} {} ", mark.glyph, mark.word)),
                        "{first:?}"
                    );
                    assert!(
                        text(&lines[1]).starts_with(label::run_mode(mode)),
                        "{:?}",
                        text(&lines[1])
                    );
                }
            }
        }
    }

    /// E10: the gate cell reads the outcome's word, then `*` for a promoted step and `✓` for a
    /// selected one; no outcome yet is `—`.
    #[tokio::test]
    async fn the_gate_cell_reads_the_outcome_in_words() {
        let base = feat_1_runs().await[0].steps[0].clone();
        for &outcome in GateOutcome::ALL {
            let step = RunStepSummary {
                gate_outcome: Some(outcome),
                promoted_at: Some(demo_at(1, 0)),
                selected: Some(true),
                ..base.clone()
            };
            assert_eq!(
                gate(&step),
                format!("{}*\u{2713}", label::gate_outcome(outcome))
            );
            assert!(cell_width(&gate(&step)) <= GATE_WIDTH);
        }
        let open = RunStepSummary {
            gate_outcome: None,
            ..base
        };
        assert_eq!(gate(&open), PENDING);
    }

    /// E10: the close-out's summary names the resolution's word and counts with `plural`: never
    /// `1 runs` or `1 commit rows`.
    #[test]
    fn the_close_out_summary_counts_in_words() {
        assert_eq!(
            close_out_summary(&preview(), None, 0, 0),
            "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2"
        );
        let other = Preview {
            resolution: Resolution::Duplicate,
            runs: 2,
            rows: 1,
            ..preview()
        };
        assert_eq!(
            close_out_summary(&other, None, 0, 0),
            "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2"
        );
        // MOD-150 M2 D8: the standing canonical wins over a typed name; other resolutions name
        // no link at all.
        let standing = Preview {
            duplicate_of: Some("agy:FIX-1".to_owned()),
            ..other.clone()
        };
        assert_eq!(
            close_out_summary(&standing, Some("FIX-17"), 0, 0),
            "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2 \
             \u{b7} duplicate of agy:FIX-1"
        );
        assert_eq!(
            close_out_summary(&other, Some("FIX-17"), 0, 0),
            "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2 \
             \u{b7} duplicate of FIX-17"
        );
        let done = Preview {
            duplicate_of: Some("FIX-17".to_owned()),
            superseded_by: vec!["FIX-2".to_owned()],
            ..preview()
        };
        assert_eq!(
            close_out_summary(&done, None, 0, 0),
            close_out_summary(&preview(), None, 0, 0)
        );
        // MOD-135 M3 D8: accepted follow-ups come after the re-confirms; none adds nothing.
        assert_eq!(
            close_out_summary(&preview(), None, 1, 2),
            "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             re-confirms 1 citation \u{b7} creates 2 follow-ups"
        );
        assert_eq!(
            close_out_summary(&preview(), None, 0, 1),
            "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             creates 1 follow-up"
        );
    }

    /// The pane drawn at `width` x `height`, one `String` per row, trailing blanks trimmed.
    fn drawn_at(pane: &RunsTab, shell: &Shell, width: u16, height: u16) -> Vec<String> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
            .expect("the test backend is constructible");
        term.draw(|frame| pane.render(frame, frame.area(), &shell.ctx()))
            .expect("the pane draws");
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

    /// The question box titled `title` in `rows`: its rows inside the borders, joined, and its
    /// bottom border.
    fn asked(rows: &[String], title: &str) -> (String, String) {
        let top = rows
            .iter()
            .position(|row| row.contains(&format!("\u{256d} {title} ")))
            .unwrap_or_else(|| panic!("no `{title}` box: {rows:#?}"));
        let bottom = top
            + rows[top..]
                .iter()
                .position(|row| row.contains('\u{2570}'))
                .unwrap_or_else(|| panic!("the `{title}` box is closed: {rows:#?}"));
        (rows[top + 1..bottom].join(" "), rows[bottom].clone())
    }

    /// C7: the close-out's warning is a kit question over the Runs content: its summary inside
    /// the box, its keys on the box's bottom border whole at the pane's 43 columns, and none on
    /// the pane, nor a footer row under the list.
    #[tokio::test]
    async fn the_close_out_warning_asks_in_a_modal() {
        let shell = Shell::new();
        let pane = warned(&shell).await;
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
        let (inside, border) = asked(&rows, "Close out");
        assert!(
            inside.contains("close FEAT-1 as done") && inside.contains("commit rows"),
            "{rows:#?}"
        );
        assert!(
            border.contains("\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"),
            "the keys, whole, on the border: {border:?}"
        );
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
        assert!(pane.footer(PANE_WIDTH, &shell.theme).is_empty());
        assert!(
            rows.iter().any(|row| row.contains("kind   status")),
            "the list stays under it: {rows:#?}"
        );
    }

    /// C7: the typed stage asks for the key in the same box: the summary, then the line naming the
    /// key and what is typed on its own row, `field.submit`'s keys on its border.
    #[tokio::test]
    async fn the_typed_close_out_asks_for_the_key_in_the_modal() {
        let shell = Shell::new();
        let mut pane = warned(&shell).await;
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        type_text(&mut pane, &shell, "FEAT");
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
        let (inside, border) = asked(&rows, "Close out");
        assert!(inside.contains("close FEAT-1 as done"), "{rows:#?}");
        assert!(inside.contains("type FEAT-1 to close it:"), "{rows:#?}");
        // What is typed is on its own row, the whole content width (MOD-81).
        assert!(
            rows.iter()
                .any(|row| row.split('\u{2502}').any(|cell| cell.trim() == "FEAT")),
            "{rows:#?}"
        );
        assert!(
            border.contains("Enter close \u{b7} Esc cancel"),
            "{border:?}"
        );
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    }

    /// C7: `c` asks whether to cancel the run in a kit question, its answers on the border.
    #[tokio::test]
    async fn the_cancel_question_is_a_modal() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
        let (inside, border) = asked(&rows, "Cancel run");
        assert!(inside.contains("cancel this run?"), "{rows:#?}");
        assert!(
            border.contains("y cancel it \u{b7} n keep it"),
            "{border:?}"
        );
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    }

    /// The questions name their keys through the keys in force: a rebound `confirm.yes` is on
    /// the border.
    #[tokio::test]
    async fn the_questions_name_a_rebound_answer() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
        let rebound =
            crate::keys::load_str("version = 2\n[confirm]\nyes = \"Y\"\n").expect("loads");
        let question = pane.question(&rebound).expect("the cancel question");
        assert_eq!(question.hint, "Y cancel it \u{b7} n keep it");
    }

    // -----------------------------------------------------------------------------------------
    // MOD-132 M3 P9, P10: the collect key, its question, and the key named.
    // -----------------------------------------------------------------------------------------

    /// A 40-hex tip of one repeated digit.
    fn tip(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// A collect question: `web` with host-executing paths over a branch it rewrites, or `api`
    /// with paths alone over a branch that did not exist.
    fn collect_question(rewrite: bool) -> CollectQuestion {
        let (name, from) = if rewrite {
            ("web", Some(tip('b')))
        } else {
            ("api", None)
        };
        CollectQuestion {
            repo: RepoId::new(),
            repo_name: name.to_owned(),
            local_branch: "htui/item/FEAT-1".to_owned(),
            consent: CollectConsent {
                tip: tip('a'),
                force: from.is_some(),
                from,
                config_paths: vec![".github/workflows/ci.yml".to_owned(), ".envrc".to_owned()],
            },
        }
    }

    /// A `FEAT-1` pane whose verdicts all allow, the cursor's run's `collect` verdict `collect`.
    async fn collecting(shell: &Shell, collect: Result<CollectAsk, String>) -> RunsTab {
        let mut pane = pane(shell).await;
        let mut actions = verdicts(ids::HTUI_FEAT_1, &pane.runs, true, DocumentId::new());
        let run = pane.runs[0].id;
        actions
            .runs
            .get_mut(&run)
            .expect("the run's verdicts")
            .collect = collect;
        pane.on_reply(&StoreReply::RunActions(Box::new(actions)), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    /// P9: `b` on a run that runs on this box puts the guard's sentence on the status line and
    /// sends nothing.
    #[tokio::test]
    async fn b_on_a_local_run_shows_the_not_driven_sentence() {
        let shell = Shell::new();
        let probe = pane(&shell).await;
        let sentence = format!(
            "run {} cannot be collected: it runs on this box, so its work is here already",
            probe.runs[0].id
        );
        let mut pane = collecting(&shell, Err(sentence.clone())).await;
        assert_eq!(
            pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx()),
            Handled::Consumed
        );
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(said)] if *said == sentence),
            "{emitted:?}"
        );
        assert!(!pane.captures_input(), "a refused collect asks nothing");
        assert_refused(key(KeyCode::Char('b')), "collect").await;
    }

    /// P9: `b` with no repo to confirm sends `Collect` at once, with no consent.
    #[tokio::test]
    async fn b_with_nothing_to_confirm_sends_collect_at_once() {
        let (pane, action, _) = allowed_emit(key(KeyCode::Char('b')), 0).await;
        assert_eq!(
            sent_command(&action),
            Some(&Command::Collect {
                run: pane.runs[0].id,
                consents: Vec::new(),
            })
        );
        assert!(!pane.captures_input(), "nothing to confirm asks nothing");
    }

    /// P9: `b` over a repo that needs the person's consent asks first, naming its paths and the
    /// rewrite; `y` sends exactly the asked consents, `n` sends nothing. Snapshot.
    #[tokio::test]
    async fn b_over_a_needs_consent_repo_asks_first() {
        let ask = CollectAsk {
            questions: vec![collect_question(false), collect_question(true)],
        };
        let shell = Shell::new();
        let mut pane = collecting(&shell, Ok(ask.clone())).await;
        let run = pane.runs[0].id;
        assert_eq!(
            pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(shell.emit.take().is_empty(), "nothing is sent before `y`");
        assert!(pane.captures_input(), "the question captures the keys");
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 24);
        let (inside, border) = asked(&rows, "Collect branch");
        // The modal wraps each line; the lines themselves are pinned below.
        assert!(inside.contains("`web` replaces"), "{rows:#?}");
        assert!(inside.contains("bbbbbbb"), "{rows:#?}");
        assert!(inside.contains("collect it?"), "{rows:#?}");
        assert!(border.contains("y collect \u{b7} n not now"), "{border:?}");
        assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
        let question = pane
            .question(Keys::compiled())
            .expect("the collect question");
        assert_eq!(
            question.lines,
            [
                "`api` changes .github/workflows/ci.yml, .envrc",
                "`web` changes .github/workflows/ci.yml, .envrc",
                "`web` replaces htui/item/FEAT-1 at bbbbbbb",
                "collect it?",
            ]
        );
        insta::assert_snapshot!("the_collect_question", rows.join("\n"));

        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        let sent: Vec<&Command> = emitted.iter().filter_map(sent_command).collect();
        assert_eq!(
            sent,
            [&Command::Collect {
                run,
                consents: ask.consents(),
            }]
        );
        assert!(!pane.captures_input(), "`y` goes back to browsing");

        let mut pane = collecting(&shell, Ok(ask)).await;
        pane.on_key(key(KeyCode::Char('b')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('n')), &mut shell.ctx());
        assert!(shell.emit.take().is_empty(), "`n` sends nothing");
        assert!(!pane.captures_input(), "`n` goes back to browsing");
    }

    /// [`staged_run`] parked at its `collect` stage.
    async fn parked_at_collect() -> RunSummary {
        let mut run = staged_run().await;
        run.status = RunStatus::AwaitingApproval;
        for step in &mut run.steps {
            if stage_of(step.position) == Some(COLLECT_KEY) {
                step.status = StepStatus::AwaitingApproval;
            }
        }
        run
    }

    /// The list's rows as text.
    fn list_texts(pane: &RunsTab, keys: &Keys, theme: &Theme) -> Vec<String> {
        pane.list_lines(keys, theme)
            .0
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    /// P10: a parked collect step names the collect key on the line after its own.
    #[tokio::test]
    async fn the_parked_collect_step_names_its_key() {
        let shell = Shell::new();
        let pane = pane_over(&shell, parked_at_collect().await);
        let rows = list_texts(&pane, Keys::compiled(), &shell.theme);
        let collect = rows
            .iter()
            .position(|row| row.contains(COLLECT_TITLE))
            .unwrap_or_else(|| panic!("the collect step is listed: {rows:#?}"));
        let named = rows
            .iter()
            .position(|row| row.trim() == "b collects the branch")
            .unwrap_or_else(|| panic!("the key is named: {rows:#?}"));
        assert!(named > collect + 1, "under the step's two lines: {rows:#?}");
        assert_eq!(
            rows.iter().filter(|row| row.contains("collects")).count(),
            1,
            "{rows:#?}"
        );

        // A collect step that is not parked names nothing.
        let shell = Shell::new();
        let pane = pane_over(&shell, staged_run().await);
        let rows = list_texts(&pane, Keys::compiled(), &shell.theme);
        assert!(
            !rows.iter().any(|row| row.contains("collects")),
            "{rows:#?}"
        );
    }

    /// P10: a rebound collect key is the one the pane names; an unbound one says where to bind
    /// it.
    #[tokio::test]
    async fn a_rebound_collect_key_is_the_one_named() {
        let shell = Shell::new();
        let pane = pane_over(&shell, parked_at_collect().await);
        let rebound = crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = \"ctrl-b\"\n")
            .expect("loads");
        let rows = list_texts(&pane, &rebound, &shell.theme);
        assert!(
            rows.iter()
                .any(|row| row.trim() == "Ctrl+b collects the branch"),
            "{rows:#?}"
        );
        let unbound =
            crate::keys::load_str("version = 2\n[backlog.runs]\ncollect = []\n").expect("loads");
        let rows = list_texts(&pane, &unbound, &shell.theme);
        let joined: Vec<&str> = rows.iter().map(|row| row.trim()).collect();
        assert!(
            joined
                .join(" ")
                .contains("bind backlog.runs.collect in keys.toml to collect it"),
            "whole, wrapped under the step: {rows:#?}"
        );
    }

    /// E9 (MOD-85): the run entry under the cursor (a run with no step) is the selection band
    /// on its kind cell, legible without colour; the other cells keep their roles.
    #[tokio::test]
    async fn the_run_entry_cursor_is_the_band_on_its_kind_cell() {
        use ratatui::style::Modifier;

        let shell = Shell::new();
        let mut runs = feat_1_runs().await;
        runs[0].steps.clear();
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let _ = shell.emit.take();
        let theme = Theme::monochrome();
        let (lines, _) = pane.list_lines(Keys::compiled(), &theme);
        let kind = &lines[0].spans[0];
        assert_eq!(kind.content.trim(), "graph");
        assert!(
            kind.style.add_modifier.contains(Modifier::REVERSED),
            "{kind:?}"
        );
        assert!(
            !lines[0].spans[2]
                .style
                .add_modifier
                .contains(Modifier::REVERSED),
            "only the kind cell"
        );
    }

    /// E9 (MOD-85): the step under the cursor marks its `▸` and its name in the tab's accent
    /// (focus), the glyph carrying it without colour; the other steps' names stay dim.
    #[tokio::test]
    async fn the_step_cursor_takes_the_tab_accent_beside_its_mark() {
        let theme = Theme::default();
        let accent = Style::new().fg(ratatui::style::Color::Magenta);
        let step = feat_1_runs().await[0].steps[0].clone();
        let [on, _] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            true,
            accent,
            &theme,
        );
        assert_eq!(on.spans[0].content, CURSOR);
        assert_eq!(on.spans[0].style, accent);
        assert_eq!(on.spans[2].content.trim(), "prd");
        assert_eq!(on.spans[2].style, accent);
        let [off, _] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            false,
            accent,
            &theme,
        );
        assert_eq!(off.spans[0].content, " ");
        assert_eq!(off.spans[2].style, theme.dim);
    }

    /// E9 (MOD-85) in monochrome: the step cursor still reads with no colour, the `▸` glyph and the
    /// tab accent's modifier on the name, against the dim names of the other steps.
    #[tokio::test]
    async fn the_step_cursor_reads_without_colour() {
        use ratatui::style::Modifier;

        let theme = Theme::monochrome();
        let accent = theme.tab_accent("backlog");
        assert_eq!(
            (accent.fg, accent.bg),
            (None, None),
            "no colour: {accent:?}"
        );
        let step = feat_1_runs().await[0].steps[0].clone();
        let [on, _] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            true,
            accent,
            &theme,
        );
        assert_eq!(on.spans[0].content, CURSOR);
        assert_eq!(on.spans[2].content.trim(), "prd");
        assert_eq!(on.spans[2].style, accent);
        assert!(
            on.spans[2].style.add_modifier.contains(Modifier::BOLD),
            "{:?}",
            on.spans[2].style
        );
        let [off, _] = step_lines(
            &step,
            std::slice::from_ref(&step),
            None,
            place_width(std::slice::from_ref(&step)),
            false,
            accent,
            &theme,
        );
        assert_eq!(off.spans[0].content, " ");
        assert_eq!(off.spans[2].style, theme.dim);
        assert_ne!(
            on.spans[2].style, off.spans[2].style,
            "the cursor stands out"
        );
    }

    /// MD-A: a field mode resolves what it passes from the chord pressed (`Ctx::pressed`): a
    /// pressed `ctrl-n` the shell delivered as `Down` passes, a pressed `Down` is swallowed; so
    /// the warning reads its acts from the pressed chord (a pressed `ctrl-b` delivered as `Left`
    /// picks no resolution).
    #[tokio::test]
    async fn the_modes_resolve_from_the_chord_pressed() {
        let shell = Shell::new();
        let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
        let down = key(KeyCode::Down);
        for opener in [key(KeyCode::Char('x')), key(KeyCode::Char('i'))] {
            let (mut pane, _) = driven(&shell, true).await;
            if opener.code == KeyCode::Char('i') {
                let mut runs = pane.runs.clone();
                runs[0].steps[0].status = StepStatus::Running;
                pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
            }
            pane.on_key(opener, &mut shell.ctx());
            let _ = shell.emit.take();
            assert!(pane.captures_input(), "{opener:?} opens a field");
            assert_eq!(
                pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("ctrl-n"))),
                Handled::Pass,
                "{opener:?}"
            );
            assert_eq!(
                pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("down"))),
                Handled::Consumed,
                "{opener:?}"
            );
        }

        let mut pane = warned(&shell).await;
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        assert_eq!(
            pane.on_key(down, &mut shell.ctx().with_pressed(down, chord("ctrl-n"))),
            Handled::Pass,
            "the typed key's field"
        );

        let mut pane = warned(&shell).await;
        let left = key(KeyCode::Left);
        assert_eq!(
            pane.on_key(left, &mut shell.ctx().with_pressed(left, chord("ctrl-b"))),
            Handled::Pass
        );
        assert_eq!(picked(&pane), Resolution::Done, "no resolution was picked");
        assert_eq!(
            pane.on_key(left, &mut shell.ctx().with_pressed(left, chord("left"))),
            Handled::Consumed
        );
        assert_eq!(picked(&pane), Resolution::Duplicate);
    }

    // -----------------------------------------------------------------------------------------
    // The run-on picker and the missing-tags offer (MOD-43 M1 P11, P12, P13).
    // -----------------------------------------------------------------------------------------

    /// The second machine of the hand-built choices.
    fn second() -> BoxId {
        BoxId::from_uuid(uuid::Uuid::from_u128(0x5ec0))
    }

    /// A machine `host`, seen `ago` before the read, lacking `missing`.
    fn machine(
        box_id: BoxId,
        host: &str,
        executor: Executor,
        ago: TimeDelta,
        missing: &[&str],
    ) -> BoxChoice {
        BoxChoice {
            box_id,
            hostname: host.to_owned(),
            executor,
            last_seen_at: run_on_clock() - ago,
            missing: missing.iter().map(|tag| (*tag).to_owned()).collect(),
            no_checkout: Vec::new(),
        }
    }

    /// The database clock of the hand-built read.
    fn run_on_clock() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
    }

    /// Four machines by hostname: this box (seen 12 s ago, ready), `SECOND-BOX` (a worker, ready),
    /// `TINY-BOX` (lacks `cuda` and `gpu`) and `ODD-BOX` (an executor this build does not know).
    /// `missing` is what this box lacks, for the offer.
    fn run_on_choices(this_lacks: &[&str]) -> BoxChoices {
        BoxChoices {
            at: run_on_clock(),
            boxes: vec![
                machine(
                    ids::BOX,
                    "DESKTOP-HTUI",
                    Executor::Tui,
                    TimeDelta::seconds(12),
                    this_lacks,
                ),
                machine(
                    BoxId::from_uuid(uuid::Uuid::from_u128(0x0dd)),
                    "ODD-BOX",
                    Executor::Other("robot".to_owned()),
                    TimeDelta::hours(3) + TimeDelta::minutes(59),
                    &[],
                ),
                machine(
                    second(),
                    "SECOND-BOX",
                    Executor::Worker,
                    TimeDelta::minutes(4),
                    &[],
                ),
                machine(
                    BoxId::from_uuid(uuid::Uuid::from_u128(0x7e7)),
                    "TINY-BOX",
                    Executor::Tui,
                    TimeDelta::days(2),
                    &["cuda", "gpu"],
                ),
            ],
        }
    }

    /// The `RunOnChoices` reply for `FEAT-1`.
    fn choices_reply(choices: BoxChoices) -> StoreReply {
        StoreReply::RunOnChoices {
            item: ids::HTUI_FEAT_1,
            this_box: Some(ids::BOX),
            choices: Box::new(choices),
        }
    }

    /// Whether `emitted` asks for `FEAT-1`'s box choices.
    fn asks_for_choices(emitted: &[Action]) -> bool {
        emitted.iter().any(|action| {
            matches!(action, Action::Store(StoreRequest::RunOnChoices { item })
                if *item == ids::HTUI_FEAT_1)
        })
    }

    /// The `StartRun` sent to `on`.
    fn started_on(on: BoxId) -> Command {
        Command::StartRun {
            item: ids::HTUI_FEAT_1,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: Some(ids::WORKSPACE_PLATFORM),
            on: Some(on),
        }
    }

    /// A `FEAT-1` pane whose verdicts allow, with `O`'s picker open over [`run_on_choices`].
    async fn picking(shell: &Shell) -> RunsTab {
        let (mut pane, _) = driven(shell, true).await;
        assert_eq!(pane.on_key(shift('O'), &mut shell.ctx()), Handled::Consumed);
        assert!(asks_for_choices(&shell.emit.take()));
        pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    #[tokio::test]
    async fn o_shift_opens_the_picker_and_y_starts_on_the_chosen_box() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        assert_eq!(pane.on_key(shift('O'), &mut shell.ctx()), Handled::Consumed);
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Store(StoreRequest::RunOnChoices { item })]
                if *item == ids::HTUI_FEAT_1),
            "`O` asks for the boxes and nothing else: {emitted:?}"
        );
        assert!(pane.captures_input(), "the picker is up while it loads");
        pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
        assert!(shell.emit.take().is_empty(), "the list sends nothing");
        // DESKTOP-HTUI, then ODD-BOX, then SECOND-BOX.
        for _ in 0..2 {
            pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        }
        assert_eq!(
            pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx()),
            Handled::Consumed
        );
        let emitted = shell.emit.take();
        assert_eq!(emitted.len(), 1, "{emitted:?}");
        assert_eq!(sent_command(&emitted[0]), Some(&started_on(second())));
        assert!(!pane.captures_input(), "a choice goes back to browsing");
    }

    #[tokio::test]
    async fn the_picker_names_executor_age_and_missing_tags() {
        let shell = Shell::new();
        let pane = picking(&shell).await;
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 16);
        let joined = rows.join("\n");
        for needle in [
            "Run on",
            "DESKTOP-HTUI \u{b7} this box",
            "tui \u{b7} seen 12 s \u{b7} ready",
            "robot \u{b7} seen 3 h \u{b7} ready",
            "worker \u{b7} seen 4 min \u{b7} ready",
            "tui \u{b7} seen 2 d \u{b7} needs cuda, gpu",
            "j/k move \u{b7} y choose \u{b7} n close",
        ] {
            assert!(joined.contains(needle), "{needle:?}:\n{joined}");
        }
        insta::assert_snapshot!("the_run_on_picker", joined);
    }

    #[tokio::test]
    async fn a_box_missing_tags_or_with_an_unknown_executor_is_not_chosen() {
        let shell = Shell::new();
        let mut pane = picking(&shell).await;
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence
                == "box ODD-BOX's executor `robot` is not known to this build; set it in \
                    Settings \u{203a} Boxes or choose another box"),
            "{emitted:?}"
        );
        assert!(pane.captures_input(), "the picker stays up");
        for _ in 0..2 {
            pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        }
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)]
                if sentence == "box TINY-BOX is missing tags: cuda, gpu"),
            "{emitted:?}"
        );
        assert!(pane.captures_input(), "the picker stays up");
        assert_eq!(
            pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(shell.emit.take().is_empty(), "closing sends nothing");
        assert!(!pane.captures_input());
    }

    /// `choices` with `SECOND-BOX` lacking a checkout of `repos`.
    fn second_without_checkout(mut choices: BoxChoices, repos: &[&str]) -> BoxChoices {
        for choice in &mut choices.boxes {
            if choice.box_id == second() {
                choice.no_checkout = repos.iter().map(|repo| (*repo).to_owned()).collect();
            }
        }
        choices
    }

    /// The engine's `NoCheckout` sentence for `SECOND-BOX`.
    const SECOND_NO_CHECKOUT: &str = "box SECOND-BOX has no checkout of core, docs; open htui on \
                                      that box and set the path in Settings \u{203a} Hierarchy, \
                                      or choose another box";

    /// MOD-43 M1 R1a: a box with no checkout of the item's repos is listed, says so in place of
    /// `ready`, and `y` on it puts the engine's sentence on the status line and sends nothing.
    #[tokio::test]
    async fn a_box_with_no_checkout_is_listed_but_not_chosen() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(shift('O'), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &choices_reply(second_without_checkout(
                run_on_choices(&[]),
                &["core", "docs"],
            )),
            &mut shell.ctx(),
        );
        // Wide enough for the whole line.
        let joined = drawn_at(&pane, &shell, 100, 16).join("\n");
        assert!(
            joined.contains("worker \u{b7} seen 4 min \u{b7} no checkout of core, docs"),
            "{joined}"
        );
        // DESKTOP-HTUI, then ODD-BOX, then SECOND-BOX.
        for _ in 0..2 {
            pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        }
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)]
                if sentence == SECOND_NO_CHECKOUT),
            "{emitted:?}"
        );
        assert!(pane.captures_input(), "the picker stays up");
    }

    /// MOD-43 M1 R1a: the offer lists a box with the tags but no checkout, and `y` on it is
    /// refused before `Unblock`, so the item is never unblocked for a start that would fail.
    #[tokio::test]
    async fn the_offer_never_unblocks_for_a_box_with_no_checkout() {
        let shell = Shell::new();
        let mut pane = refused_for_gpu(&shell).await;
        pane.on_reply(
            &choices_reply(second_without_checkout(
                run_on_choices(&["gpu"]),
                &["core", "docs"],
            )),
            &mut shell.ctx(),
        );
        let joined = drawn_at(&pane, &shell, 100, 16).join("\n");
        assert!(joined.contains("no checkout of core, docs"), "{joined}");
        // ODD-BOX, then SECOND-BOX.
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)]
                if sentence == SECOND_NO_CHECKOUT),
            "no Unblock, only the reason: {emitted:?}"
        );
        assert!(pane.captures_input(), "the offer stays up");
    }

    #[tokio::test]
    async fn o_on_an_item_that_cannot_start_shows_the_r_verdict() {
        assert_refused(shift('O'), "run").await;
    }

    /// `R` on `FEAT-1` refused for `gpu`: the pane with the offer loading, its emit drained.
    async fn refused_for_gpu(shell: &Shell) -> RunsTab {
        let (mut pane, _) = driven(shell, true).await;
        pane.on_key(shift('R'), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::Failed {
                request: "start_run",
                message: "orchestrator: item FEAT-1: missing tags: gpu".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(
            asks_for_choices(&shell.emit.take()),
            "the refusal asks for the boxes"
        );
        assert!(pane.captures_input(), "the offer is up while it loads");
        pane
    }

    #[tokio::test]
    async fn a_missing_tags_refusal_offers_the_boxes_that_have_them() {
        let shell = Shell::new();
        let mut pane = refused_for_gpu(&shell).await;
        pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
        let rows = drawn_at(&pane, &shell, PANE_WIDTH, 16);
        let joined = rows.join("\n");
        assert!(joined.contains("Run on a box with gpu"), "{joined}");
        // The run grid names DESKTOP-HTUI as the run's box; the offer does not list it.
        assert!(
            !joined.contains("this box"),
            "this box lacks gpu:\n{joined}"
        );
        assert!(
            !joined.contains("TINY-BOX"),
            "TINY-BOX lacks gpu:\n{joined}"
        );
        insta::assert_snapshot!("the_run_on_offer", joined);

        // ODD-BOX, then SECOND-BOX.
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert_eq!(emitted.len(), 1, "{emitted:?}");
        assert_eq!(
            sent_command(&emitted[0]),
            Some(&Command::Unblock {
                item: ids::HTUI_FEAT_1
            })
        );
        assert!(pane.captures_input(), "it waits for the unblock");

        pane.on_reply(
            &StoreReply::Orch(OrchReply::Done(Box::new(CommandOutcome::Unblocked {
                item: ids::HTUI_FEAT_1,
                case: UnblockCase::Reopen,
                rest: None,
            }))),
            &mut shell.ctx(),
        );
        let emitted = shell.emit.take();
        let commands: Vec<&Command> = emitted.iter().filter_map(sent_command).collect();
        assert_eq!(commands, [&started_on(second())], "{emitted:?}");
        assert!(!pane.captures_input(), "the start goes back to browsing");
    }

    #[tokio::test]
    async fn a_refused_unblock_ends_the_offer() {
        let shell = Shell::new();
        let mut pane = refused_for_gpu(&shell).await;
        pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('j')), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::Failed {
                request: "unblock",
                message: "orchestrator: the item is not blocked".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(!pane.captures_input());
        let commands: Vec<Command> = shell
            .emit
            .take()
            .iter()
            .filter_map(sent_command)
            .cloned()
            .collect();
        assert!(commands.is_empty(), "nothing starts: {commands:?}");
    }

    #[tokio::test]
    async fn any_other_key_drops_the_offer() {
        let shell = Shell::new();
        let mut pane = refused_for_gpu(&shell).await;
        pane.on_reply(&choices_reply(run_on_choices(&["gpu"])), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('x')), &mut shell.ctx());
        assert!(!pane.captures_input(), "`x` drops the offer");
        assert!(shell.emit.take().is_empty(), "and sends nothing");

        // A refusal that is not about tags, or a key between `R` and its refusal, offers nothing.
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(shift('R'), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::Failed {
                request: "start_run",
                message: "orchestrator: item FEAT-1 is blocked".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(!asks_for_choices(&shell.emit.take()));
        assert!(!pane.captures_input());
        pane.on_key(shift('R'), &mut shell.ctx());
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::Failed {
                request: "start_run",
                message: "orchestrator: item FEAT-1: missing tags: gpu".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert!(!asks_for_choices(&shell.emit.take()));
        assert!(!pane.captures_input());
    }

    #[tokio::test]
    async fn an_offer_with_no_fitting_box_says_so() {
        let shell = Shell::new();
        let mut pane = refused_for_gpu(&shell).await;
        let mut choices = run_on_choices(&["gpu"]);
        for choice in &mut choices.boxes {
            choice.missing = vec!["gpu".to_owned()];
        }
        pane.on_reply(&choices_reply(choices), &mut shell.ctx());
        let emitted = shell.emit.take();
        assert!(
            matches!(emitted.as_slice(), [Action::Error(sentence)] if sentence == "no box has gpu"),
            "{emitted:?}"
        );
        assert!(!pane.captures_input());
    }

    #[tokio::test]
    async fn a_failed_choices_read_leaves_the_picker() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        pane.on_key(shift('O'), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::Failed {
                request: "run_on_choices",
                message: htui_store::DATABASE_UNREACHABLE.to_owned(),
            },
            &mut shell.ctx(),
        );
        // The sentence is on the status line already (`app/update.rs`).
        assert!(shell.emit.take().is_empty());
        assert!(!pane.captures_input(), "a failed read leaves the picker");

        pane.on_key(shift('O'), &mut shell.ctx());
        let _ = shell.emit.take();
        assert!(pane.captures_input());
        assert_eq!(
            pane.on_key(key(KeyCode::Esc), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(!pane.captures_input(), "`Esc` leaves the loading picker");
        // A late reply opens nothing.
        pane.on_reply(&choices_reply(run_on_choices(&[])), &mut shell.ctx());
        assert!(!pane.captures_input());
    }

    #[tokio::test]
    async fn a_picked_run_reads_picked_for_this_run() {
        let shell = Shell::new();
        let run = placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            "SECOND-BOX",
            TargetSource::Picked,
        );
        let line = target_line(&run, &shell.theme).expect("a picked run names its box");
        assert_eq!(
            text(&line).trim_end(),
            "runs on SECOND-BOX \u{b7} picked for this run"
        );
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
        let _ = shell.emit.take();
        insta::assert_snapshot!(
            "the_list_names_a_picked_run",
            drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
        );
    }

    #[tokio::test]
    async fn a_rebound_run_on_key_is_the_one_used() {
        let mut shell = Shell::new();
        shell.keys =
            crate::keys::load_str("version = 2\n[backlog.runs]\nstart_run_on = \"ctrl-b\"\n")
                .expect("the keys load");
        let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
        let (mut pane, _) = driven(&shell, true).await;
        let o = shift('O');
        assert_eq!(
            pane.on_key(o, &mut shell.ctx().with_pressed(o, chord("O"))),
            Handled::Pass
        );
        assert!(shell.emit.take().is_empty(), "`O` is no longer the key");
        let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_eq!(
            pane.on_key(
                ctrl_b,
                &mut shell.ctx().with_pressed(ctrl_b, chord("ctrl-b"))
            ),
            Handled::Consumed
        );
        assert!(asks_for_choices(&shell.emit.take()));
        assert!(pane.captures_input());
    }

    // -- MOD-43 M3 P10: the liveness lines -------------------------------------------------------

    /// The liveness read's clock: every age below is measured from it.
    fn live_at() -> chrono::DateTime<chrono::Utc> {
        demo_at(3, 12)
    }

    fn secs(n: i64) -> TimeDelta {
        TimeDelta::seconds(n)
    }

    /// A copy of `FEAT-1`'s walk under a fresh id with `status`: a running one keeps one step,
    /// running under a fresh id; a queued one has none.
    async fn live_run(status: RunStatus) -> RunSummary {
        let mut run = feat_1_runs().await.remove(0);
        run.id = RunId::new();
        run.status = status;
        run.finished_at = None;
        run.failure = None;
        run.steps.truncate(1);
        if status == RunStatus::Queued {
            run.steps.clear();
            run.started_at = None;
        }
        for step in &mut run.steps {
            step.id = StepId::new();
            step.status = StepStatus::Running;
            step.gate_outcome = None;
            step.gate_note = None;
            step.finished_at = None;
            step.opening = None;
        }
        run
    }

    /// `run`'s evidence: a live lease (another minute), its box's `worker` seen 20 s ago, and each
    /// running step started 10 min ago with an event stored 12 s ago.
    fn evidence(run: &RunSummary) -> RunEvidence {
        RunEvidence {
            run: run.id,
            kind: run.kind,
            status: run.status,
            lease_held: true,
            lease_expires_at: Some(live_at() + secs(60)),
            waits_on: WaitBox {
                box_id: run.target_box_id,
                hostname: run.box_hostname.clone(),
                executor: Executor::Worker,
                executor_seen_at: Some(live_at() - secs(20)),
            },
            steps: run
                .steps
                .iter()
                .filter(|step| step.status == StepStatus::Running)
                .map(|step| StepEvidence {
                    step: step.id,
                    started_at: Some(live_at() - secs(600)),
                    last_stored_at: Some(live_at() - secs(12)),
                    deadline_seconds: None,
                    promoted: false,
                })
                .collect(),
        }
    }

    /// A `RelayView` reply for `FEAT-1` with `permissions` and the evidence of `runs`, read at
    /// [`live_at`] under the default windows.
    fn live_reply(permissions: Vec<StepPermission>, runs: Vec<RunEvidence>) -> StoreReply {
        StoreReply::RelayView {
            item: ids::HTUI_FEAT_1,
            view: Box::new(RelayView {
                permissions,
                cancels: Vec::new(),
                follow_ups: Vec::new(),
            }),
            live: LiveView::Read(Box::new(LivenessRead {
                at: live_at(),
                windows: LivenessWindows::default(),
                runs,
            })),
        }
    }

    /// A `FEAT-1` pane over `runs`, what the reply asked for drained.
    fn pane_of(shell: &Shell, runs: Vec<RunSummary>) -> RunsTab {
        let mut pane = RunsTab::new();
        pane.on_item_change(Some(ids::HTUI_FEAT_1));
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let _ = shell.emit.take();
        pane
    }

    /// The list's lines, each trimmed of its padding.
    fn listed(pane: &RunsTab, shell: &Shell) -> Vec<String> {
        let (lines, _) = pane.list_lines(&shell.keys, &shell.theme);
        lines
            .iter()
            .map(|line| text(line).trim_end().to_owned())
            .collect()
    }

    /// The two lines of the label that starts with `glyph`, at the indent and the detail's.
    fn label_of(rows: &[String], glyph: &str) -> (String, String) {
        let at = rows
            .iter()
            .position(|row| row.trim_start().starts_with(glyph))
            .unwrap_or_else(|| panic!("a `{glyph}` label is drawn: {rows:#?}"));
        assert!(rows[at].starts_with(&blank(INDENT)), "{rows:#?}");
        assert!(rows[at + 1].starts_with(&blank(DETAIL_INDENT)), "{rows:#?}");
        (rows[at].trim().to_owned(), rows[at + 1].trim().to_owned())
    }

    /// A pending request on `step` parked `ago` before the read, with `summary`.
    fn open_on(run: RunId, step: StepId, summary: &str, ago: i64) -> StepPermission {
        let mut permission = pending_on(run, step, Some(summary), two_options());
        permission.created_at = live_at() - secs(ago);
        permission
    }

    /// One running step's label, pinned for each of the five (P6), at the indent under the step.
    #[tokio::test]
    async fn a_running_step_shows_its_liveness_line() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Running).await;
        let step = run.steps[0].id;
        let lapsed = || {
            let mut e = evidence(&run);
            e.lease_expires_at = Some(live_at() - secs(6 * 60));
            e
        };
        let quiet = || {
            let mut e = evidence(&run);
            e.steps[0].last_stored_at = Some(live_at() - secs(4 * 60 + 5));
            e
        };
        let overdue = || {
            let mut e = evidence(&run);
            e.steps[0].deadline_seconds = Some(7_200);
            e.steps[0].started_at = Some(live_at() - secs(7_200 + 12 * 60));
            e
        };
        let cases = [
            (
                "working",
                evidence(&run),
                Vec::new(),
                ("◉ working · 12 s", "last event 12 s ago"),
            ),
            (
                "quiet",
                quiet(),
                Vec::new(),
                ("◎ quiet · 4 min", "last event 4 min ago"),
            ),
            (
                "waiting on you",
                evidence(&run),
                vec![open_on(run.id, step, "execute: cargo test", 3 * 60)],
                ("⚠ waiting on you · 3 min", "1 request · execute"),
            ),
            (
                "overdue",
                overdue(),
                Vec::new(),
                ("⧗ overdue · 12 min", "past its 2 h deadline"),
            ),
            (
                "unknown",
                lapsed(),
                Vec::new(),
                ("? unknown · 6 min", "lease lapsed 6 min ago"),
            ),
        ];
        for (name, evidence, permissions, (head, detail)) in cases {
            let mut pane = pane_of(&shell, vec![run.clone()]);
            pane.on_reply(&live_reply(permissions, vec![evidence]), &mut shell.ctx());
            let rows = listed(&pane, &shell);
            let glyph = head.split(' ').next().expect("a glyph");
            assert_eq!(
                label_of(&rows, glyph),
                (head.to_owned(), detail.to_owned()),
                "{name}"
            );
            // Right after the step's own rows: its two grid lines.
            let at = rows
                .iter()
                .position(|row| row.trim_start().starts_with(glyph))
                .expect("drawn");
            let header = run_lines(&pane.runs[0], false, &shell.theme).len();
            assert_eq!(at, header + 2, "{name}: {rows:#?}");
        }
    }

    /// P6 rule 5 and rule 1's other reasons: no stored event, nothing at all, a released lease,
    /// no lease.
    #[tokio::test]
    async fn every_quiet_and_unknown_reason_reads_its_detail() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Running).await;
        let mut started = evidence(&run);
        started.steps[0].last_stored_at = None;
        started.steps[0].started_at = Some(live_at() - secs(3 * 60));
        let mut nothing = started.clone();
        nothing.steps[0].started_at = None;
        let mut given_back = evidence(&run);
        given_back.lease_held = false;
        given_back.lease_expires_at = Some(live_at() - secs(2 * 60));
        let mut no_lease = evidence(&run);
        no_lease.lease_expires_at = None;
        let cases = [
            (started, ("◎ quiet · 3 min", "no event in 3 min")),
            (nothing, ("◎ quiet", "no event yet")),
            (
                given_back,
                ("? unknown · 2 min", "lease given back 2 min ago"),
            ),
            (no_lease, ("? unknown", "no lease held")),
        ];
        for (evidence, (head, detail)) in cases {
            let mut pane = pane_of(&shell, vec![run.clone()]);
            pane.on_reply(&live_reply(Vec::new(), vec![evidence]), &mut shell.ctx());
            let glyph = head.split(' ').next().expect("a glyph");
            assert_eq!(
                label_of(&listed(&pane, &shell), glyph),
                (head.to_owned(), detail.to_owned())
            );
        }
    }

    /// P7: a queued run whose box's executor has not checked in for six minutes reads
    /// `no worker` with its box and the age, under the run's header.
    #[tokio::test]
    async fn a_queued_run_shows_no_worker_with_its_box_and_age() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Queued).await;
        let host = run.box_hostname.clone();
        let mut queued = evidence(&run);
        queued.waits_on.executor_seen_at = Some(live_at() - secs(6 * 60));
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(&live_reply(Vec::new(), vec![queued]), &mut shell.ctx());
        let rows = listed(&pane, &shell);
        assert_eq!(
            label_of(&rows, "⊗"),
            (
                "⊗ no worker · 6 min".to_owned(),
                format!("worker on {host} not seen")
            )
        );
        let header = run_lines(&pane.runs[0], false, &shell.theme).len();
        assert_eq!(
            rows.len(),
            header + 2,
            "the label closes the run: {rows:#?}"
        );

        // Seen within the window: queued, with the age.
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(
            &live_reply(Vec::new(), vec![evidence(&run)]),
            &mut shell.ctx(),
        );
        assert_eq!(
            label_of(&listed(&pane, &shell), "◌"),
            (
                "◌ queued · 20 s".to_owned(),
                format!("worker on {host} seen 20 s ago")
            )
        );
    }

    /// P7: an executor that never checked in reads `never seen`, with no age.
    #[tokio::test]
    async fn a_queued_run_shows_no_worker_with_its_box_and_age_never_seen() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Queued).await;
        let mut queued = evidence(&run);
        queued.waits_on.executor = Executor::Tui;
        queued.waits_on.executor_seen_at = None;
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(&live_reply(Vec::new(), vec![queued]), &mut shell.ctx());
        assert_eq!(
            label_of(&listed(&pane, &shell), "⊗"),
            (
                "⊗ no worker".to_owned(),
                format!("tui on {} never seen", run.box_hostname)
            )
        );
    }

    /// P7: a box whose executor this build does not know: nothing will take the run.
    #[tokio::test]
    async fn a_queued_run_shows_no_worker_with_its_box_and_age_unknown_executor() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Queued).await;
        let mut queued = evidence(&run);
        queued.waits_on.executor = Executor::Other("cron".to_owned());
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(&live_reply(Vec::new(), vec![queued]), &mut shell.ctx());
        assert_eq!(
            label_of(&listed(&pane, &shell), "⊗"),
            (
                "⊗ no worker".to_owned(),
                format!("unknown `cron` on {}", run.box_hostname)
            )
        );
    }

    /// P6 rule 2: the count of the step's open requests, the oldest's tool and its age.
    #[tokio::test]
    async fn waiting_on_you_counts_the_steps_open_requests_and_names_the_tool() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Running).await;
        let step = run.steps[0].id;
        let newer = open_on(run.id, step, "edit: src/lib.rs", 30);
        let oldest = open_on(run.id, step, "execute: cargo test", 3 * 60 + 40);
        let elsewhere = open_on(run.id, StepId::new(), "fetch: docs", 10 * 60);
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(
            &live_reply(vec![newer, oldest, elsewhere], vec![evidence(&run)]),
            &mut shell.ctx(),
        );
        assert_eq!(
            label_of(&listed(&pane, &shell), "⚠ waiting"),
            (
                "⚠ waiting on you · 3 min".to_owned(),
                "2 requests · execute".to_owned()
            )
        );
    }

    /// P7: offline nothing is read, so every running step reads unknown and every queued run
    /// too, both dim.
    #[tokio::test]
    async fn offline_every_live_run_reads_unknown() {
        let shell = Shell::new();
        let running = live_run(RunStatus::Running).await;
        let queued = live_run(RunStatus::Queued).await;
        let mut pane = pane_of(&shell, vec![queued, running]);
        pane.on_reply(
            &StoreReply::RelayView {
                item: ids::HTUI_FEAT_1,
                view: Box::default(),
                live: LiveView::Offline,
            },
            &mut shell.ctx(),
        );
        let (lines, _) = pane.list_lines(&shell.keys, &shell.theme);
        let heads: Vec<&Line<'_>> = lines
            .iter()
            .filter(|line| text(line).trim_start().starts_with('?'))
            .collect();
        assert_eq!(heads.len(), 2, "the queued run and the running step");
        for head in heads {
            assert_eq!(text(head).trim(), "? unknown · offline");
            assert_eq!(head.spans[1].style, shell.theme.dim, "offline reads dim");
        }
        let rows = listed(&pane, &shell);
        assert_eq!(
            label_of(&rows, "?").1,
            "the database is offline",
            "{rows:#?}"
        );
    }

    /// Unread (every helper-built reply before M3): no liveness line, so every existing test
    /// keeps its text.
    #[tokio::test]
    async fn an_unread_view_draws_no_liveness() {
        let shell = Shell::new();
        let running = live_run(RunStatus::Running).await;
        let queued = live_run(RunStatus::Queued).await;
        let mut pane = pane_of(&shell, vec![queued.clone(), running.clone()]);
        let before = listed(&pane, &shell);
        pane.on_reply(
            &relay(ids::HTUI_FEAT_1, Vec::new(), Vec::new()),
            &mut shell.ctx(),
        );
        assert_eq!(pane.labels, Labels::default());
        assert_eq!(listed(&pane, &shell), before);
        for glyph in ["◉", "◎", "⧗", "?", "⊗"] {
            assert!(
                before
                    .iter()
                    .all(|row| !row.trim_start().starts_with(glyph)),
                "{before:#?}"
            );
        }
        // An item change forgets the last read.
        pane.on_reply(
            &live_reply(Vec::new(), vec![evidence(&queued), evidence(&running)]),
            &mut shell.ctx(),
        );
        assert_eq!(pane.labels.steps.len() + pane.labels.runs.len(), 2);
        pane.on_item_change(Some(ids::HTUI_ANA_2));
        assert_eq!(pane.live, LiveView::Unread);
        assert_eq!(pane.labels, Labels::default());
    }

    /// R1b (finding 3): the deadline reads exact, never rounded down to its unit.
    #[test]
    fn a_deadline_reads_exact() {
        for (seconds, want) in [
            (5_400, "1 h 30 min"),
            (119, "1 min 59 s"),
            (7_200, "2 h"),
            (45, "45 s"),
            (3_661, "1 h 1 min 1 s"),
            (3_605, "1 h 5 s"),
            (90_000, "1 d 1 h"),
            (0, "0 s"),
        ] {
            assert_eq!(exact_duration(seconds), want, "{seconds} s");
        }
    }

    /// R1b (finding 3): an overdue step's detail names its deadline exactly (5400 s is not `1 h`),
    /// and a deadline too long for the pane is cut with `…` like the rest of the line.
    #[tokio::test]
    async fn an_overdue_detail_names_its_exact_deadline() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Running).await;
        for (deadline, want) in [
            (5_400, "past its 1 h 30 min deadline"),
            (119, "past its 1 min 59 s deadline"),
            (7_200, "past its 2 h deadline"),
            (45, "past its 45 s deadline"),
        ] {
            let mut e = evidence(&run);
            e.steps[0].deadline_seconds = Some(deadline);
            e.steps[0].started_at = Some(live_at() - secs(i64::from(deadline) + 12 * 60));
            let mut pane = pane_of(&shell, vec![run.clone()]);
            pane.on_reply(&live_reply(Vec::new(), vec![e]), &mut shell.ctx());
            let rows = listed(&pane, &shell);
            assert_eq!(
                label_of(&rows, "⧗"),
                ("⧗ overdue · 12 min".to_owned(), want.to_owned()),
                "{rows:#?}"
            );
        }
        let mut e = evidence(&run);
        e.steps[0].deadline_seconds = Some(172_799);
        e.steps[0].started_at = Some(live_at() - secs(172_799 + 60));
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(&live_reply(Vec::new(), vec![e]), &mut shell.ctx());
        let rows = listed(&pane, &shell);
        let (_, detail) = label_of(&rows, "⧗");
        assert!(detail.ends_with('…'), "{rows:#?}");
        assert!(cell_width(&detail) <= PANE - DETAIL_INDENT, "{rows:#?}");
    }

    /// R1b (finding 4): a failed relay read leaves no age frozen. A store error drops every label
    /// (the next `Runs` reply relabels from nothing), the unreachable database reads offline.
    #[tokio::test]
    async fn a_failed_relay_read_freezes_no_age() {
        let shell = Shell::new();
        let running = live_run(RunStatus::Running).await;
        let queued = live_run(RunStatus::Queued).await;
        let runs = vec![queued.clone(), running.clone()];
        let read = || live_reply(Vec::new(), vec![evidence(&queued), evidence(&running)]);

        let mut pane = pane_of(&shell, runs.clone());
        let before = listed(&pane, &shell);
        pane.on_reply(&read(), &mut shell.ctx());
        assert_eq!(pane.labels.steps.len() + pane.labels.runs.len(), 2);
        pane.on_reply(
            &StoreReply::Failed {
                request: "relay_view",
                message: StoreError::Backend("syntax error".to_owned()).to_string(),
            },
            &mut shell.ctx(),
        );
        assert_eq!(pane.live, LiveView::Unread);
        assert_eq!(pane.labels, Labels::default());
        assert_eq!(listed(&pane, &shell), before, "no label is drawn");
        pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
        assert_eq!(
            pane.labels,
            Labels::default(),
            "a later Runs reply relabels from nothing"
        );

        let mut pane = pane_of(&shell, runs.clone());
        pane.on_reply(&read(), &mut shell.ctx());
        pane.on_reply(
            &StoreReply::Failed {
                request: "relay_view",
                message: StoreError::Unreachable("connection reset".to_owned()).to_string(),
            },
            &mut shell.ctx(),
        );
        assert_eq!(pane.live, LiveView::Offline);
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        let rows = listed(&pane, &shell);
        let heads: Vec<&String> = rows
            .iter()
            .filter(|row| row.trim_start().starts_with('?'))
            .collect();
        assert_eq!(heads.len(), 2, "{rows:#?}");
        assert!(
            heads.iter().all(|row| row.trim() == "? unknown · offline"),
            "{rows:#?}"
        );

        // Another request's failure leaves the labels alone.
        let mut pane = pane_of(&shell, vec![queued.clone(), running.clone()]);
        pane.on_reply(&read(), &mut shell.ctx());
        let labels = pane.labels.clone();
        pane.on_reply(
            &StoreReply::Failed {
                request: "tool_calls",
                message: "store error".to_owned(),
            },
            &mut shell.ctx(),
        );
        assert_eq!(pane.labels, labels);
    }

    /// The cursor's end counts the step's label lines, so the scroll keeps them in view.
    #[tokio::test]
    async fn the_cursor_end_counts_the_liveness_line() {
        let shell = Shell::new();
        let run = live_run(RunStatus::Running).await;
        let mut pane = pane_of(&shell, vec![run.clone()]);
        assert_eq!(pane.selected_step(), Some(run.steps[0].id));
        let (_, unread) = pane.list_lines(&shell.keys, &shell.theme);
        pane.on_reply(
            &live_reply(Vec::new(), vec![evidence(&run)]),
            &mut shell.ctx(),
        );
        let (lines, end) = pane.list_lines(&shell.keys, &shell.theme);
        assert_eq!(end, unread + 2, "both label lines");
        assert_eq!(end, lines.len());
        assert_eq!(text(&lines[end - 2]).trim(), "◉ working · 12 s");
    }

    /// P10: the flow's head shows the run's label after its header and the cursor step's label
    /// first among the step's lines.
    #[tokio::test]
    async fn the_flow_head_shows_the_run_and_cursor_step_labels() {
        let shell = Shell::new();
        let mut run = live_run(RunStatus::Running).await;
        run.kind = RunKind::Graph;
        let mut parked = run.steps[0].clone();
        parked.id = StepId::new();
        parked.status = StepStatus::AwaitingApproval;
        parked.gate_note = Some("needs a second look".to_owned());
        run.steps.push(parked);
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        assert_eq!(pane.view, View::Flow);
        let mut lapsed = evidence(&run);
        lapsed.lease_expires_at = Some(live_at() - secs(60));
        pane.on_reply(&live_reply(Vec::new(), vec![lapsed]), &mut shell.ctx());
        let head: Vec<String> = pane
            .flow_head(&pane.runs[0], &shell.keys, &shell.theme)
            .iter()
            .map(|line| text(line).trim().to_owned())
            .collect();
        let header = run_lines(&pane.runs[0], false, &shell.theme).len();
        assert_eq!(
            head[header..],
            ["? unknown · 1 min", "lease lapsed 1 min ago"],
            "the cursor step's label: {head:#?}"
        );

        // A running graph run between steps, its lease gone: the run's own label.
        let mut between = live_run(RunStatus::Running).await;
        between.steps.clear();
        let mut pane = pane_of(&shell, vec![between.clone()]);
        pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
        let mut gone = evidence(&between);
        gone.lease_held = false;
        gone.lease_expires_at = Some(live_at() - secs(2 * 60));
        pane.on_reply(&live_reply(Vec::new(), vec![gone]), &mut shell.ctx());
        let head: Vec<String> = pane
            .flow_head(&pane.runs[0], &shell.keys, &shell.theme)
            .iter()
            .map(|line| text(line).trim().to_owned())
            .collect();
        let header = run_lines(&pane.runs[0], false, &shell.theme).len();
        assert_eq!(
            head[header..],
            ["? unknown · 2 min", "lease given back 2 min ago"],
            "{head:#?}"
        );
    }

    /// A `Runs` reply relabels from the last view: a step that left `running` loses its line, and
    /// a queued run that started loses its queued label, before the next view comes back.
    #[tokio::test]
    async fn a_runs_reply_relabels_from_the_last_view() {
        let shell = Shell::new();
        let running = live_run(RunStatus::Running).await;
        let queued = live_run(RunStatus::Queued).await;
        let mut pane = pane_of(&shell, vec![queued.clone(), running.clone()]);
        pane.on_reply(
            &live_reply(Vec::new(), vec![evidence(&queued), evidence(&running)]),
            &mut shell.ctx(),
        );
        assert!(pane.labels.steps.contains_key(&running.steps[0].id));
        assert!(pane.labels.runs.contains_key(&queued.id));

        let mut done = running.clone();
        done.steps[0].status = StepStatus::Done;
        let mut started = queued.clone();
        started.status = RunStatus::Running;
        pane.on_reply(&StoreReply::Runs(vec![started, done]), &mut shell.ctx());
        let _ = shell.emit.take();
        assert_eq!(
            pane.labels,
            Labels::default(),
            "nothing the rows contradict"
        );
        let rows = listed(&pane, &shell);
        assert!(
            rows.iter()
                .all(|row| !row.contains("working") && !row.contains("queued ·")),
            "{rows:#?}"
        );

        // Back to running: the same view labels it again.
        pane.on_reply(
            &StoreReply::Runs(vec![queued.clone(), running.clone()]),
            &mut shell.ctx(),
        );
        assert_eq!(pane.labels.steps.len() + pane.labels.runs.len(), 2);
    }

    /// Every label line is the pane's width; a 64-character hostname is cut first, so the
    /// executor and the verdict stay whole, and the glyph and the word are never cut.
    #[tokio::test]
    async fn the_liveness_lines_fit_the_pane() {
        let shell = Shell::new();
        let host = "h".repeat(64);
        let mut run = live_run(RunStatus::Queued).await;
        run.box_hostname.clone_from(&host);
        let mut queued = evidence(&run);
        queued.waits_on.executor_seen_at = None;
        let mut pane = pane_of(&shell, vec![run.clone()]);
        pane.on_reply(&live_reply(Vec::new(), vec![queued]), &mut shell.ctx());
        let (lines, _) = pane.list_lines(&shell.keys, &shell.theme);
        for line in &lines {
            assert!(cell_width(&text(line)) <= PANE, "{:?}", text(line));
        }
        let (head, detail) = label_of(&listed(&pane, &shell), "⊗");
        assert_eq!(head, "⊗ no worker");
        assert!(detail.starts_with("worker on hhh"), "{detail}");
        assert!(detail.ends_with("\u{2026} never seen"), "{detail}");
        assert_eq!(cell_width(&detail), PANE - DETAIL_INDENT, "{detail}");
    }

    /// One run per label at fixed evidence: three running steps (working, waiting on you,
    /// overdue) in one run, a quiet and an unknown one, and two queued runs; the pane's width and
    /// a wide one.
    async fn liveness_pane(shell: &Shell) -> RunsTab {
        let mut busy = live_run(RunStatus::Running).await;
        let base = busy.steps[0].clone();
        busy.steps = (0..3)
            .map(|at| RunStepSummary {
                id: StepId::new(),
                attempt: at + 1,
                ..base.clone()
            })
            .collect();
        let quiet = live_run(RunStatus::Running).await;
        let lapsed = live_run(RunStatus::Running).await;
        let waiting = live_run(RunStatus::Queued).await;
        let mut absent = live_run(RunStatus::Queued).await;
        absent.box_hostname = "build-box-in-the-basement".to_owned();
        let mut busy_e = evidence(&busy);
        busy_e.steps[2].deadline_seconds = Some(7_200);
        busy_e.steps[2].started_at = Some(live_at() - secs(7_200 + 12 * 60));
        let mut quiet_e = evidence(&quiet);
        quiet_e.steps[0].last_stored_at = Some(live_at() - secs(4 * 60));
        let mut lapsed_e = evidence(&lapsed);
        lapsed_e.lease_expires_at = Some(live_at() - secs(6 * 60));
        let mut absent_e = evidence(&absent);
        absent_e.waits_on.executor_seen_at = Some(live_at() - secs(6 * 60));
        let permissions = vec![
            open_on(busy.id, busy.steps[1].id, "execute: cargo test", 3 * 60),
            open_on(busy.id, busy.steps[1].id, "edit: src/lib.rs", 20),
        ];
        let runs = vec![
            waiting.clone(),
            absent.clone(),
            busy.clone(),
            quiet.clone(),
            lapsed.clone(),
        ];
        let mut pane = pane_of(shell, runs);
        pane.on_reply(
            &live_reply(
                permissions,
                vec![evidence(&waiting), absent_e, busy_e, quiet_e, lapsed_e],
            ),
            &mut shell.ctx(),
        );
        pane
    }

    /// Snapshot: one run per label, at the pane's width and a wide one.
    #[tokio::test]
    async fn runs_liveness_list() {
        let shell = Shell::new();
        let pane = liveness_pane(&shell).await;
        insta::assert_snapshot!(
            "runs_liveness_list",
            drawn_at(&pane, &shell, PANE_WIDTH, 64).join("\n")
        );
        insta::assert_snapshot!(
            "runs_liveness_list_wide",
            drawn_at(&pane, &shell, 80, 64).join("\n")
        );
    }

    /// Snapshot: offline, a queued run and a running step read unknown.
    #[tokio::test]
    async fn runs_liveness_offline() {
        let shell = Shell::new();
        let running = live_run(RunStatus::Running).await;
        let queued = live_run(RunStatus::Queued).await;
        let mut pane = pane_of(&shell, vec![queued, running]);
        pane.on_reply(
            &StoreReply::RelayView {
                item: ids::HTUI_FEAT_1,
                view: Box::default(),
                live: LiveView::Offline,
            },
            &mut shell.ctx(),
        );
        insta::assert_snapshot!(
            "runs_liveness_offline",
            drawn_at(&pane, &shell, PANE_WIDTH, 24).join("\n")
        );
    }

    /// `warned_with` a checklist that lists one suspect citation, so its hint row is the long one.
    async fn warned_with_a_row(shell: &Shell) -> RunsTab {
        let checklist = checklist::tests::checklist_of(
            Status::Open,
            true,
            vec![checklist::tests::suspect(
                "R-ENT-1",
                htui_core::model::CitationKind::Addresses,
                1,
                2,
            )],
            Vec::new(),
            Vec::new(),
        );
        warned_with(shell, checklist::tests::preview_of(checklist)).await
    }

    /// MOD-136 M3 T7 (D2's re-ask): `t` on the checklist sends one `CoordinatorAsk` for the item,
    /// stays on the checklist and says it asked; the person's own choices are untouched.
    #[tokio::test]
    async fn t_on_the_checklist_asks_the_coordinator() {
        let shell = Shell::new();
        let mut pane = warned_with_a_row(&shell).await;
        assert_eq!(
            pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx()),
            Handled::Consumed
        );
        let sent = requests(shell.emit.take());
        assert!(
            matches!(sent.as_slice(), [StoreRequest::CoordinatorAsk { item }]
                if *item == ids::HTUI_FEAT_1),
            "one ask for the item and nothing else: {sent:?}"
        );
        assert!(pane.captures_input(), "the checklist stays up");
        assert!(
            footer(&pane)
                .iter()
                .any(|row| row == "asked the coordinator"),
            "the checklist says it asked: {:?}",
            footer(&pane)
        );
        // The next read of the runs clears the notice: the turn's rows come with it.
        let runs = feat_1_runs().await;
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert!(
            !footer(&pane)
                .iter()
                .any(|row| row == "asked the coordinator"),
            "a read clears the notice: {:?}",
            footer(&pane)
        );
    }

    /// A refused ask (no coordinator is set) puts its sentence on the checklist's notice line,
    /// which a read does not clear.
    #[tokio::test]
    async fn a_refused_ask_shows_its_sentence_on_the_checklist() {
        let shell = Shell::new();
        let mut pane = warned_with_a_row(&shell).await;
        pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx());
        let _ = shell.emit.take();
        pane.on_reply(
            &StoreReply::Failed {
                request: "coordinator_ask",
                message: "htui has no coordinator agent: Settings sets one".to_owned(),
            },
            &mut shell.ctx(),
        );
        let rows = footer(&pane);
        assert!(
            rows.iter()
                .any(|row| row == "htui has no coordinator agent: Settings sets one"),
            "the sentence is on the notice line: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row == "asked the coordinator"),
            "the refusal replaces the claim: {rows:?}"
        );
        let runs = feat_1_runs().await;
        pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
        assert!(
            footer(&pane)
                .iter()
                .any(|row| row == "htui has no coordinator agent: Settings sets one"),
            "a read leaves a refusal on the checklist"
        );
    }

    /// `t` is the checklist's: on a run row with no checklist up it sends nothing.
    #[tokio::test]
    async fn t_without_a_checklist_sends_nothing() {
        let shell = Shell::new();
        let (mut pane, _) = driven(&shell, true).await;
        let handled = pane.on_key(key(KeyCode::Char('t')), &mut shell.ctx());
        assert_eq!(handled, Handled::Pass, "the pane leaves `t` alone");
        assert!(shell.emit.take().is_empty(), "nothing is sent");
    }

    /// Snapshot: the checklist's hint row names `t` through the stack.
    #[tokio::test]
    async fn the_checklist_hint_names_the_ask_key() {
        let shell = Shell::new();
        let pane = warned_with_a_row(&shell).await;
        insta::assert_snapshot!(
            "checklist_hint_ask_coordinator",
            Keys::compiled().hint(pane.stack(), pane.hint_spec())
        );
    }

    /// The catalogue's row resolves in the checklist's stack and nowhere a browse key lives.
    #[test]
    fn the_ask_key_is_the_checklists_alone() {
        let keys = Keys::compiled();
        let chord = KeyChord::new(KeyCode::Char('t'), KeyModifiers::NONE);
        assert_eq!(
            keys.actions(views::RUNS_CONFIRM, chord),
            [Act::RunsAskCoordinator]
        );
        assert!(
            keys.actions(views::RUNS_BROWSE, chord).is_empty(),
            "browsing has no `t`"
        );
    }
}
