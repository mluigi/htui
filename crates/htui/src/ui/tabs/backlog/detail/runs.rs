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
mod lines;
mod run_on;
pub(super) use lines::*;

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
mod tests;
