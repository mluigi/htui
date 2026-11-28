//! The `liveness` topic of `tests`.
#![cfg(test)]

use super::*;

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
