//! Tests of `runs`.
#![cfg(test)]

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
    FOLLOW_UP_EMPTY, FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_CANCELLED, FOLLOW_UP_SESSION_ENDED,
    GateOutcome, PermissionStatus, ProjectRef, RelaySessionId, RunCommandId, Scope,
    executor_scrub_refusal,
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

/// `run` placed on `name` (MOD-130 M4 T2), chosen at the `source` level.
fn placed(run: RunSummary, id: TargetId, name: &str, source: TargetSource) -> RunSummary {
    RunSummary {
        target_id: Some(id),
        target_name: Some(name.to_owned()),
        target_source: Some(source),
        ..run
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

/// Hand-built verdicts over `runs` (blueprint §9.6): every one `Ok`, or every one refused.
fn verdicts(item: ItemId, runs: &[RunSummary], allow: bool, document: DocumentId) -> ItemActions {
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

/// The first confirmation's figures for `FEAT-1`, an `open` item whose latest graph run
/// finished `done`, with no record, citation or child: its checklist proposes `done`.
fn preview() -> Preview {
    preview_at(Status::Open, true)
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

/// The resolution the checklist has picked.
fn picked(pane: &RunsTab) -> Resolution {
    match &pane.mode {
        Mode::CloseOut(CloseOutStage::Checklist(checklist)) => checklist.preview.resolution,
        other => panic!("not at the checklist: {other:?}"),
    }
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

// -----------------------------------------------------------------------------------------
// The action keys (MOD-4 plan D168, blueprint §9.3): criterion 21's reachability.
// -----------------------------------------------------------------------------------------

/// The sentence a hand-built refusal carries, so a test can tell which verdict a key read.
fn refused(verdict: &str) -> String {
    format!("{verdict} is refused")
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

/// A frame of `item` with this kind.
fn frame(item: ItemId, kind: FrameKind) -> StoreReply {
    StoreReply::RunStream(RunFrame {
        item,
        run: None,
        kind,
    })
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

/// The list's lines, each trimmed of its padding.
fn listed(pane: &RunsTab, shell: &Shell) -> Vec<String> {
    let (lines, _) = pane.list_lines(&shell.keys, &shell.theme);
    lines
        .iter()
        .map(|line| text(line).trim_end().to_owned())
        .collect()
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

mod actions;
mod answers;
mod checklist_ask;
mod collect_key;
mod cursor;
mod flow;
mod focus;
mod liveness;
mod rows;
mod run_on_picker;
mod words;
