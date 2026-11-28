//! The `flow` topic of `backlog`.

use super::*;

/// MOD-11 T6: a session that writes its step's output through htui's `document_write`, on its own
/// token, over the in-process client of the host the runtime opened its lease on — the production
/// path, with no test author.
#[derive(Debug, Clone)]
struct ToolWriter(htui_mcp::McpHost<Backend>);

impl htui_agent::registry::TransportBuilder for ToolWriter {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: htui_agent::driver::DriverCaps,
    ) -> Result<Box<dyn htui_agent::driver::AgentDriver>, htui_agent::error::DriverError> {
        Ok(Box::new(ToolWriting {
            inner: htui_agent::fake::FakeDriver::new(agent.name.clone(), caps, one_turn()),
            host: self.0.clone(),
        }))
    }
}

/// [`ToolWriter`]'s driver.
#[derive(Debug)]
struct ToolWriting {
    inner: htui_agent::fake::FakeDriver,
    host: htui_mcp::McpHost<Backend>,
}

impl htui_agent::driver::AgentDriver for ToolWriting {
    fn name(&self) -> &str {
        htui_agent::driver::AgentDriver::name(&self.inner)
    }

    fn caps(&self) -> htui_agent::driver::DriverCaps {
        htui_agent::driver::AgentDriver::caps(&self.inner)
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        let token = spec
            .mcp
            .first()
            .and_then(|server| server.env.get(htui_mcp::ENV_TOKEN))
            .cloned();
        let host = self.host.clone();
        let inner = htui_agent::driver::AgentDriver::start(&self.inner, spec, prompt);
        Box::pin(async move {
            let session = inner.await?;
            let token = token.expect("the spec carries htui's server");
            let mut client = host.client(&token).expect("the session's token is live");
            client.initialize().await.expect("initialize is answered");
            let written = client
                .call(
                    "document_write",
                    json!({ "body": "What the step found, through the tool." }),
                )
                .await
                .expect("the call is answered");
            assert!(!written.is_error, "{}", written.text);
            Ok(session)
        })
    }
}

/// MOD-11 T6 (B-9): `ANA-2` started with `R` on a runtime with a real `McpHost` and **no author**:
/// the research step's document came through `document_write`, so the Runs pane's `a` is live on
/// it and approving walks on.
#[tokio::test]
async fn runs_pane_approve_is_enabled_by_a_tool_written_document() {
    let store = seeded_store().await;
    let host = htui_mcp::McpHost::new(Backend::memory(store.clone())).expect("a binary path");
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(ToolWriter(host.clone())));
    let runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_clock(Arc::new(Fixed))
    .with_tool_host(Arc::new(host));
    let mut harness = Harness::over(store.clone())
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runtime);
    harness.drive().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive().await;
    for _ in 0..TO_ANA_2 {
        harness.key("j");
        harness.drive().await;
    }
    sub_tab(&mut harness, 1);
    harness.key("R");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "`R` started a run");

    let run = store.runs(ids::HTUI_ANA_2).await.expect("the read")[0].id;
    let research = store
        .run_steps(run)
        .await
        .expect("the read")
        .into_iter()
        .find(|step| step.position == 0)
        .expect("the research step");
    assert_eq!(research.status, StepStatus::AwaitingApproval);
    let heads = store.documents(ids::HTUI_ANA_2).await.expect("the read");
    assert!(
        heads
            .iter()
            .any(|head| head.kind == "research" && head.produced_by_step_id == Some(research.id)),
        "the tool wrote the step's output: {heads:?}"
    );
    let verdicts = run_worker::actions(
        &Backend::memory(store.clone()),
        ids::HTUI_ANA_2,
        &LiveChats::default(),
    )
    .await
    .expect("the verdicts read");
    assert_eq!(verdicts.steps[&research.id].approve, Ok(()));

    harness.key("a");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the approval was not refused");
    let approved = store
        .run_steps(run)
        .await
        .expect("the read")
        .into_iter()
        .find(|step| step.id == research.id)
        .expect("the research step");
    assert_eq!(approved.status, StepStatus::Done, "approved and walked on");
}

// ---------------------------------------------------------------------------------------------
// The Runs pane's flow view (MOD-28 plan D1-D15).
// ---------------------------------------------------------------------------------------------

/// MOD-28 D1, D10: `v` on `ANA-1`'s fan-out run draws its two candidates side by side, the winner
/// checked and the loser superseded; a second `v` is back on the list.
#[tokio::test]
async fn v_draws_the_fan_out_run_as_a_flow() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, 1);
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("candidate 1")
            && frame.contains("\u{25cf} done \u{2713}")
            && frame.contains("candidate 2")
            && frame.contains("\u{21b7} superseded"),
        "both candidates are drawn, each titled by its place:\n{frame}"
    );
    assert!(!frame.contains("kind   status"), "no list header:\n{frame}");
    insta::assert_snapshot!("runs_flow_fanout", frame);

    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("kind   status"),
        "the list is back:\n{frame}"
    );
}

/// MOD-28 D11: a modal footer is drawn under the flow exactly as under the list.
#[tokio::test]
async fn the_reject_note_renders_under_the_flow() {
    let mut harness = parked().await;
    harness.key("v");
    harness.key("x");
    type_text(&mut harness, "needs work");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("reject with a note:") && frame.contains("research"),
        "the note is under the parked step's node:\n{frame}"
    );
    insta::assert_snapshot!("runs_flow_reject_note", frame);
}

/// MOD-28 D5: a queued run with no step yet shows its run line and says so.
#[tokio::test]
async fn a_run_with_no_steps_says_so_in_the_flow() {
    let store = MemStore::demo();
    store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: bare_snapshot(),
            repo_scope: Vec::new(),
            queued_at: demo_at(2, 8),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the run is queued");
    // No run runtime: nothing claims the run, so it never gets a step.
    let mut harness = polled(store).await;
    down(&mut harness, TO_ANA_2).await;
    sub_tab(&mut harness, 1);
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("No steps yet.") && frame.contains("queued"),
        "the run line, then the empty canvas:\n{frame}"
    );
}

/// MOD-28 D7, ANA-12 invariant 2: an action key in the flow is answered as in the list, through
/// the real worker (blueprint E14).
#[tokio::test]
async fn an_action_key_in_flow_answers_as_in_the_list() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, 1);
    past_the_rework_run(&mut harness);

    let verdicts = run_worker::actions(
        &Backend::memory(MemStore::demo()),
        ids::HTUI_FEAT_1,
        &LiveChats::default(),
    )
    .await
    .expect("the verdicts read");
    let sentence = verdicts.steps[&ids::STEP_PRD]
        .approve
        .clone()
        .expect_err("a `done` step cannot be approved");

    harness.key("v");
    harness.key("a");
    harness.drive().await;
    assert_eq!(harness.app().status.as_deref(), Some(sentence.as_str()));
}

/// MOD-72 D1, D5, D6: `FEAT-1`'s plan step recorded the fixture's one tool call, a `read`, so its
/// node's third line is `⚒ read×1`; no other node draws a chip. Laid out `ide` ([`backlog_ide`]):
/// the default layout's detail pane is too short for the flow's `implement` node.
#[tokio::test]
async fn the_flow_draws_the_plan_step_s_tool_call_as_a_chip() {
    let mut harness = backlog_ide().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, 1);
    past_the_rework_run(&mut harness);
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{2692} read\u{d7}1"),
        "the plan step's chip:\n{frame}"
    );
    assert_eq!(
        frame.matches('\u{2692}').count(),
        1,
        "only the plan step made a call:\n{frame}"
    );
    insta::assert_snapshot!("runs_flow_tool_chips", frame);
}

/// The cell `needle` starts at in a frame, `(column, row)`. Every glyph in a Backlog frame is one
/// cell wide (box drawing, `…`, `✓`, `·`), so a char count is a column.
fn cell_of(frame: &str, needle: &str) -> (u16, u16) {
    frame
        .lines()
        .enumerate()
        .find_map(|(row, line)| {
            let byte = line.find(needle)?;
            Some((
                u16::try_from(line[..byte].chars().count()).expect("the column fits"),
                u16::try_from(row).expect("the row fits"),
            ))
        })
        .unwrap_or_else(|| panic!("`{needle}` is drawn:\n{frame}"))
}

/// The first list line of the step whose place is `place` (`candidate 2`) in a frame: the line
/// above the one that names it (MOD-115 M4 E10), where the cursor's `▸` is.
fn listed<'a>(frame: &'a str, place: &str) -> &'a str {
    let lines: Vec<&str> = frame.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.contains(place))
        .unwrap_or_else(|| panic!("`{place}` is listed:\n{frame}"));
    lines[at.saturating_sub(1)]
}

/// MOD-71 D1, D6, ANA-12 invariant 2: in the flow, a click on `ANA-1`'s losing candidate moves the
/// shared cursor to it, so `a` answers for that step, and the list shows the cursor there.
#[tokio::test]
async fn a_click_in_the_flow_moves_the_cursor_an_action_key_reads() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, 1);
    // MOD-115 M2 MD8 (T7): the Backlog claims a list and a detail, so the shell takes the mouse
    // for pane focus and seams whichever Runs view is shown.
    assert!(harness.app().wants_mouse(), "a list + detail tab");
    harness.key("v");
    harness.drive_to_end().await;
    assert!(harness.app().wants_mouse(), "the flow wants the mouse");
    let (column, row) = cell_of(&harness.render(), "\u{21b7} superseded");
    harness.mouse(MouseEventKind::Down(MouseButton::Left), column, row);
    harness.mouse(MouseEventKind::Up(MouseButton::Left), column, row);

    let verdicts = run_worker::actions(
        &Backend::memory(MemStore::demo()),
        ids::HTUI_ANA_1,
        &LiveChats::default(),
    )
    .await
    .expect("the verdicts read");
    let sentence = verdicts.steps[&ids::STEP_R3_RESEARCH_B]
        .approve
        .clone()
        .expect_err("a step of a finished run cannot be approved");
    harness.key("a");
    harness.drive().await;
    assert_eq!(harness.app().status.as_deref(), Some(sentence.as_str()));

    harness.key("v");
    harness.drive_to_end().await;
    assert!(harness.app().wants_mouse(), "still a list + detail tab");
    let frame = harness.render();
    assert!(
        listed(&frame, "candidate 2").contains('\u{25b8}'),
        "the list's cursor is on the clicked step:\n{frame}"
    );
}

/// MOD-71 D5, D9: a drag on empty canvas moves the drawn nodes by the drag, and the wheel redraws
/// them at another zoom; neither moves the cursor.
#[tokio::test]
async fn a_drag_pans_and_the_wheel_zooms_the_flow() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, 1);
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    let (column, row) = cell_of(&frame, "\u{25cf} done \u{2713}");
    let below = frame
        .lines()
        .nth(usize::from(row + 8))
        .and_then(|line| line.chars().nth(usize::from(column)));
    assert_eq!(below, Some(' '), "a blank canvas cell:\n{frame}");

    harness.mouse(MouseEventKind::Down(MouseButton::Left), column, row + 8);
    harness.mouse(MouseEventKind::Drag(MouseButton::Left), column + 2, row + 9);
    harness.mouse(MouseEventKind::Up(MouseButton::Left), column + 2, row + 9);
    let panned = harness.render();
    assert_eq!(
        cell_of(&panned, "\u{25cf} done \u{2713}"),
        (column + 2, row + 1),
        "the nodes moved by the drag:\n{panned}"
    );

    harness.mouse(MouseEventKind::ScrollDown, column + 2, row + 9);
    let zoomed = harness.render();
    assert_ne!(zoomed, panned, "the wheel redrew the flow");

    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        listed(&frame, "candidate 1").contains('\u{25b8}'),
        "the cursor stayed on the first candidate:\n{frame}"
    );
}

/// MOD-74 D1, D3, review L3, end to end (App -> Backlog -> DetailRegistry -> RunsTab): a pan
/// whose release `?` swallowed ends when capture goes off, so once the box closes a bare drag,
/// with no press first, pans nothing from the stale anchor.
#[tokio::test]
async fn a_lost_capture_ends_the_flow_s_pan_end_to_end() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, 1);
    harness.key("v");
    harness.drive_to_end().await;
    assert!(harness.app().mouse_capture(), "the flow takes the mouse");
    let frame = harness.render();
    let (column, row) = cell_of(&frame, "\u{25cf} done \u{2713}");
    let below = frame
        .lines()
        .nth(usize::from(row + 8))
        .and_then(|line| line.chars().nth(usize::from(column)));
    assert_eq!(below, Some(' '), "a blank canvas cell:\n{frame}");

    harness.mouse(MouseEventKind::Down(MouseButton::Left), column, row + 8);
    harness.mouse(MouseEventKind::Drag(MouseButton::Left), column + 2, row + 9);
    let panned = harness.render();
    assert_eq!(
        cell_of(&panned, "\u{25cf} done \u{2713}"),
        (column + 2, row + 1),
        "the drag pans:\n{panned}"
    );

    harness.key("?");
    assert!(harness.app().help_visible, "`?` opened the box");
    assert!(
        !harness.app().mouse_capture(),
        "the box takes the mouse away"
    );
    harness.key("?");
    assert!(!harness.app().help_visible, "`?` closed the box");
    assert!(harness.app().mouse_capture(), "the flow takes it back");

    let _ = harness.render();
    harness.mouse(
        MouseEventKind::Drag(MouseButton::Left),
        column + 5,
        row + 11,
    );
    let after = harness.render();
    assert_eq!(
        cell_of(&after, "\u{25cf} done \u{2713}"),
        (column + 2, row + 1),
        "a bare drag pans nothing:\n{after}"
    );
}

/// MOD-115 M2 §7, MD8 (T7 repair 2): with the list zoomed the flow is off screen, so a click on
/// the list where the flow was last drawn moves no step cursor, and the wheel there is the list's
/// motion, not the hidden graph's zoom.
#[tokio::test]
async fn a_click_on_the_zoomed_list_misses_the_hidden_flow() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, 1);
    harness.key("v");
    harness.drive_to_end().await;
    let (column, row) = cell_of(&harness.render(), "\u{21b7} superseded");
    harness.key("z");
    let zoomed = harness.render();
    assert!(
        !zoomed.contains("\u{21b7} superseded"),
        "the list is zoomed and the flow hidden:\n{zoomed}"
    );
    assert!(
        !harness.app().tabs.active().is_some_and(Tab::wants_mouse),
        "the hidden flow wants no mouse"
    );
    harness.mouse(MouseEventKind::Down(MouseButton::Left), column, row);
    harness.mouse(MouseEventKind::Up(MouseButton::Left), column, row);

    harness.key("z");
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        listed(&frame, "candidate 1").contains('\u{25b8}'),
        "the cursor stayed on the first candidate:\n{frame}"
    );
    assert!(
        !listed(&frame, "candidate 2").contains('\u{25b8}'),
        "the click reached no hidden step:\n{frame}"
    );
}

// ---------------------------------------------------------------------------------------------
// The Graph sub-tab (MOD-14 plan D2-D8, blueprint §3 T3).
// ---------------------------------------------------------------------------------------------

/// Steps right of Body to the Graph sub-tab.
const TO_GRAPH: usize = 2;

/// Rows down from the arrival row to htui `FEAT-2`.
const TO_FEAT_2: usize = 4;

/// `backlog()` with the Backlog named as the tab that reveals items, as `register_all` does: the
/// Graph's `Enter` is an `Action::Reveal`, which reveals nothing without this (blueprint §6 D-1).
async fn revealing_backlog() -> Harness {
    let mut harness = backlog().await;
    harness.app().reveal_tabs = vec![(RevealKind::Item, BacklogTab::ID)];
    harness
}

/// D6: `Enter` on a graph node moves the list cursor to it; the Graph stays the active sub-tab
/// and now shows the new item's neighbourhood.
#[tokio::test]
async fn enter_on_a_graph_node_re_roots_the_backlog() {
    let mut harness = revealing_backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, TO_GRAPH);
    // One `J` from FEAT-1's root row is htui ANA-1 (blueprint §1.3).
    harness.key("J");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_item(&frame, "ANA-1"), "re-rooted on ANA-1:\n{frame}");
    assert!(
        frame.contains("agy:ANA-1"),
        "only an htui root labels agy ANA-1 so:\n{frame}"
    );
    assert!(
        frame.contains("depth 2/3"),
        "the Graph is still active:\n{frame}"
    );
    assert_eq!(harness.app().status, None);
    insta::assert_snapshot!("graph_re_rooted", frame);

    harness.key("j");
    harness.drive_to_end().await;
    assert!(
        on_item(&harness.render(), "ANA-2"),
        "the list cursor was on htui ANA-1, not agy ANA-1"
    );
}

/// D6 through `BacklogTab::reveal`: a node of the workspace's other project is revealed, and its
/// folded group unfolds.
#[tokio::test]
async fn enter_reveals_a_node_of_the_other_project_and_unfolds_its_group() {
    let mut harness = revealing_backlog().await;
    harness.key("G");
    harness.drive_to_end().await;
    for _ in 0..3 {
        harness.key("k");
        harness.drive_to_end().await;
    }
    harness.key("enter");
    harness.drive_to_end().await;
    assert!(
        !harness.render().contains("ACP transport upgrade"),
        "the agy group is folded"
    );

    harness.key("g");
    harness.drive_to_end().await;
    // From the workspace's own (empty) header, MOD-147 M3: past the htui header to the arrival
    // row, then on to FEAT-2.
    down(&mut harness, 2 + TO_FEAT_2).await;
    assert!(on_item(&harness.render(), "FEAT-2"));
    sub_tab(&mut harness, TO_GRAPH);
    // One `J` from FEAT-2's root row is agy FEAT-1: `agy` < `htui` breaks the key tie.
    harness.key("J");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_item(&frame, "FEAT-1"), "re-rooted on FEAT-1:\n{frame}");
    assert!(
        frame.contains("htui:FEAT-2"),
        "an agy root labels htui FEAT-2:\n{frame}"
    );
    assert!(frame.contains("▾ agy (3)"), "the group unfolded:\n{frame}");
    assert!(
        frame.contains("ACP transport upgrade"),
        "and shows its rows:\n{frame}"
    );

    harness.key("j");
    harness.drive_to_end().await;
    assert!(
        on_item(&harness.render(), "FIX-1"),
        "the list cursor was on agy FEAT-1"
    );
}

/// D7: a node outside the workspace is refused on the status line, and the list stays put.
#[tokio::test]
async fn enter_on_a_node_outside_the_workspace_refuses_on_the_status_line() {
    let mut harness = revealing_backlog().await;
    harness.key("G");
    harness.drive_to_end().await;
    assert!(on_item(&harness.render(), "FIX-1"), "agy FIX-1");
    sub_tab(&mut harness, TO_GRAPH);
    // Three `J` from agy FIX-1's root row is vulkan-tutorials FEAT-1 (blueprint §1.4).
    for _ in 0..3 {
        harness.key("J");
    }
    harness.key("enter");
    harness.drive_to_end().await;
    assert_eq!(
        harness.app().status.as_deref(),
        Some("vulkan-tutorials:FEAT-1 is outside this workspace")
    );
    let frame = harness.render();
    assert!(on_item(&frame, "FIX-1"), "the list did not move:\n{frame}");
    insta::assert_snapshot!("graph_outside_workspace", frame);
}

/// Review L7: under the shell's real registration, whose Backlog `Enter` row is the `replay step`
/// miss, `Enter` on the Graph's root row is consumed and nothing reaches the status line. On Body
/// the same key does fall through to the miss, which is what gives the first half its meaning.
#[tokio::test]
async fn enter_on_the_graph_root_row_is_consumed_under_the_real_registration() {
    let mut harness = Harness::demo().with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    htui::app::register_all(harness.app());
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    down(&mut harness, TO_FEAT_1).await;
    harness.key("m");
    let frame = harness.render();
    assert!(
        on_item(&frame, "FEAT-1") && frame.contains("\u{258c} FEAT-1 \u{25d0} running"),
        "the Graph, its cursor on the root row:\n{frame}"
    );
    assert_eq!(harness.app().status, None);

    harness.key("enter");
    harness.drive_to_end().await;
    assert_eq!(harness.app().status, None, "the Graph consumed `Enter`");

    sub_tab_back(&mut harness, TO_GRAPH);
    harness.key("enter");
    harness.drive_to_end().await;
    assert_eq!(
        harness.app().status.as_deref(),
        Some("select a step in the Runs pane (J/K) to replay it"),
        "from Body, the miss answers"
    );
}

/// Cycles `n` sub-tabs to the left.
fn sub_tab_back(harness: &mut Harness, n: usize) {
    for _ in 0..n {
        harness.key("h");
    }
}

/// D8: `m` lands on the Graph from whichever sub-tab is showing.
#[tokio::test]
async fn m_opens_the_graph_from_any_sub_tab() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    assert!(!harness.render().contains("depth 2/3"), "Body is showing");
    harness.key("m");
    assert!(harness.render().contains("depth 2/3"), "from Body");

    // Back one to Runs.
    harness.key("h");
    assert!(!harness.render().contains("depth 2/3"), "Runs is showing");
    harness.key("m");
    assert!(harness.render().contains("depth 2/3"), "from Runs");
}

/// D2: `+` / `-` change the view depth locally, clamp at 1 and 3, and the depth survives a new
/// selection.
#[tokio::test]
async fn plus_and_minus_change_the_graph_depth() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    harness.key("m");
    harness.key("-");
    let depth_1 = harness.render();
    assert!(depth_1.contains("depth 1/3"), "{depth_1}");
    insta::assert_snapshot!("graph_depth_1", depth_1);

    harness.key("+");
    harness.key("+");
    let depth_3 = harness.render();
    assert!(depth_3.contains("depth 3/3"), "{depth_3}");
    insta::assert_snapshot!("graph_depth_3", depth_3);

    harness.key("+");
    assert!(harness.render().contains("depth 3/3"), "`+` stops at 3");

    harness.key("j");
    harness.drive_to_end().await;
    let feat_2 = harness.render();
    assert!(on_item(&feat_2, "FEAT-2"), "{feat_2}");
    assert!(
        feat_2.contains("depth 3/3"),
        "the depth is a preference, not per item:\n{feat_2}"
    );
}
