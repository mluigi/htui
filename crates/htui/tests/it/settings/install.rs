//! The `install` topic of `settings`.

use super::*;

/// A section holding `rows`, with the cursor where a fresh registry read leaves it.
/// A pre-flight is two requests and usually gone before a key lands, but a plan task that ends
/// without a frame would strand the section in `Planning` with no way out but a restart — `i` and
/// `r` are both refused there and `Esc` belongs to `Manual`. So `x` cancels a pre-flight too
/// (review finding, MOD-20 T8). The runtime serves the cancel, and a task already swept answers
/// `Failed { "install_cancel" }`, which lands on `Idle` either way.
#[tokio::test]
async fn x_cancels_a_pre_flight_that_has_not_answered() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);

    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);
    let asked = bench.drained();
    assert!(
        asked
            .iter()
            .any(|action| matches!(action, Action::Store(StoreRequest::InstallPlan { .. }))),
        "`i` asks for a plan: {asked:?}"
    );

    assert_eq!(
        bench.key(&mut section, "x"),
        Handled::Consumed,
        "`x` is bound while planning, not only while downloading"
    );
    let asked = bench.drained();
    assert!(
        asked
            .iter()
            .any(|action| matches!(action, Action::Store(StoreRequest::InstallCancel))),
        "and it asks the runtime to drop the pre-flight: {asked:?}"
    );
    assert!(
        bench.key_hint(&section).contains("x cancel install"),
        "the hint offers the key it binds"
    );
}

/// Plan D19's cursor: `j`/`k` only, no wrap at either end.
///
/// Where the cursor is, is asserted two ways because it has two jobs: it is the accented line, and
/// it is the row `i` acts on. A test that only read the highlight would pass on a section that
/// installs the wrong row.
#[tokio::test]
async fn j_and_k_move_the_row_cursor_and_stop_at_both_ends() {
    let bench = SectionBench::new().await;
    let mut section = section_over(
        &bench,
        vec![
            registry_row("alpha", false),
            registry_row("beta", false),
            registry_row("gamma", false),
        ],
    );

    assert!(
        accented_lines(&section, &bench.ctx())[0].starts_with("alpha"),
        "a fresh registry read leaves the cursor on the first row"
    );

    bench.key(&mut section, "j");
    assert!(accented_lines(&section, &bench.ctx())[0].starts_with("beta"));

    // Three more `j` on a three-row table: the cursor stops on the last row rather than wrapping
    // round to the first, because a wrap makes `i` install a row the user did not aim at.
    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    assert!(accented_lines(&section, &bench.ctx())[0].starts_with("gamma"));
    let _ = bench.drained();
    bench.key(&mut section, "i");
    assert_eq!(
        bench.errors(),
        vec!["nothing declares how to install `gamma`".to_owned()],
        "`i` acts on the row the cursor is on"
    );

    for _ in 0..5 {
        bench.key(&mut section, "k");
    }
    assert!(accented_lines(&section, &bench.ctx())[0].starts_with("alpha"));
    let _ = bench.drained();
    bench.key(&mut section, "i");
    assert_eq!(
        bench.errors(),
        vec!["nothing declares how to install `alpha`".to_owned()],
    );
}

/// `i` on a row that declares no source is refused **by the row**: the answer is in the document
/// the section is already holding, so no request leaves and no byte is fetched.
#[tokio::test]
async fn i_on_a_row_without_an_install_block_is_refused_by_name_and_sends_nothing() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("undeclared", false)]);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);
    let emitted = bench.drained();
    assert_eq!(
        emitted
            .iter()
            .filter_map(|action| match action {
                Action::Error(message) => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec!["nothing declares how to install `undeclared`".to_owned()],
    );
    assert!(
        !emitted
            .iter()
            .any(|action| matches!(action, Action::Store(_))),
        "the refusal is parsed from the row in hand, not asked of the store: {emitted:?}"
    );
    assert!(
        !render_section(&section, &bench.ctx()).contains("install demo-acp"),
        "and no consent pane opens"
    );
}

/// `i` on a row that does declare one asks for the pre-flight and **nothing else**: `R-AGT-10`'s
/// rule is that the user is told what will be fetched before anything is.
#[tokio::test]
async fn i_asks_for_a_plan_and_never_for_a_confirm() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);
    let emitted = bench.drained();
    assert_eq!(emitted.len(), 1, "one request, no status line: {emitted:?}");
    assert!(
        matches!(
            &emitted[0],
            Action::Store(StoreRequest::InstallPlan { agent_id: asked }) if *asked == agent_id
        ),
        "`i` pre-flights the highlighted row: {emitted:?}"
    );
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "planning\u{2026}",
        "and the cell says the pre-flight is running"
    );
}

/// `i` while a probe is running is refused by name: the rows on screen do not answer the question
/// the user just asked, so an install planned against them would be planned against stale facts.
#[tokio::test]
async fn i_while_a_probe_runs_is_refused() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    bench.key(&mut section, "r");
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);
    let emitted = bench.drained();
    assert_eq!(
        emitted
            .iter()
            .filter_map(|action| match action {
                Action::Error(message) => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec!["a probe is running".to_owned()],
    );
    assert!(
        !emitted
            .iter()
            .any(|action| matches!(action, Action::Store(_))),
        "and nothing is asked of the store: {emitted:?}"
    );
}

/// Hazard H-10 at the section: a second `i` while a pre-flight or an install runs is refused, and
/// so is `r` — a probe spawns a process per agent and the install is about to spawn one itself.
#[tokio::test]
async fn i_and_r_are_both_refused_while_an_install_is_in_flight() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    bench.key(&mut section, "i");
    let _ = bench.drained();

    bench.key(&mut section, "i");
    assert_eq!(
        bench.errors(),
        vec!["an install is already running".to_owned()]
    );
    bench.key(&mut section, "r");
    assert_eq!(
        bench.errors(),
        vec!["an install is running; probe afterwards".to_owned()]
    );
}

/// Plan D19's local modality: with a plan on screen the section consumes every key it is offered,
/// so a `j` or an `r` cannot move the ground under a consent the user has not answered yet.
///
/// The tab's own `h`/`l`/`[`/`]`/arrows never reach here — `SettingsTab::on_key` takes them first —
/// which is what keeps a pending plan from trapping the user in the section.
#[tokio::test]
async fn a_pending_plan_swallows_every_key_but_y_n_and_esc() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row, registry_row("second", true)]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    let _ = bench.drained();

    for chord in ["j", "k", "r", "i", "x"] {
        assert_eq!(
            bench.key(&mut section, chord),
            Handled::Consumed,
            "`{chord}` is this section's own key, so the pane swallows it"
        );
    }
    // `App::on_key` offers the active tab a key **before** the `Tab` and `Global` keymaps and
    // returns as soon as the tab says `Consumed` (`app/state.rs:380-421`). A pane that consumed
    // everything would therefore kill `q`, `?`, `Tab` and the digit tab-switches while it is open,
    // and the user could not even quit. The pane is modal over the table below it, not over the app.
    for chord in ["q", "g", "?"] {
        assert_eq!(
            bench.key(&mut section, chord),
            Handled::Pass,
            "`{chord}` belongs to the global table and must still reach it"
        );
    }
    assert!(
        bench.drained().is_empty(),
        "and none of them asks anything of the store"
    );
    assert!(
        accented_lines(&section, &bench.ctx())[0].starts_with("declared"),
        "the cursor did not move under the pane"
    );

    assert_eq!(bench.key(&mut section, "n"), Handled::Consumed);
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        !rendered.contains("install Demo 1.2.3"),
        "`n` closes the pane: {rendered}"
    );
    assert!(
        rendered.contains("install declined"),
        "and says so on the hint line: {rendered}"
    );
    assert!(
        bench.drained().is_empty(),
        "a declined plan is not confirmed"
    );
}

/// `y` is the only key that starts a download, and it carries the plan back unchanged: plan D12's
/// rule that what the user said yes to is what is installed.
#[tokio::test]
async fn y_confirms_exactly_the_plan_that_was_shown() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    let plan = demo_plan(agent_id, "declared", Some(&"ab".repeat(32)));
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(plan.clone()))),
    );
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    let emitted = bench.drained();
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    let Action::Store(StoreRequest::InstallConfirm { plan: confirmed }) = &emitted[0] else {
        panic!("`y` confirms: {emitted:?}")
    };
    assert_eq!(**confirmed, plan, "byte for byte the plan that was drawn");
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "planning\u{2026}",
        "the cell moves to the install's own first phase"
    );
}

/// MOD-131 M4 P60 (MOD-179 M2-D4 both ways): a target install's own frames, its plan and its
/// end, are Settings › Targets'; they leave this section's question open and its running install
/// running.
#[tokio::test]
async fn a_target_installs_frames_leave_the_agents_pane_alone() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    let plan = demo_plan(agent_id, "declared", Some(&"ab".repeat(32)));
    let target_plan = htui_agent::install::target::TargetInstallPlan {
        target: htui_core::model::TargetId::new(),
        target_name: "devbox".to_owned(),
        place: "dev.example".to_owned(),
        home: PathBuf::from("/home/ci"),
        plan: plan.clone(),
    };
    let target_done = htui_agent::install::target::TargetInstallDone {
        target: target_plan.target,
        target_name: "devbox".to_owned(),
        agent_name: "declared".to_owned(),
        remote: htui_agent::install::target::RemoteInstallOutcome::Failed {
            record: InstallRecord {
                sha256: "ab".repeat(32),
                published: true,
                archive: plan.archive_url.clone(),
                platform: plan.platform.clone(),
                installed_at: htui_core::fixtures::demo_at(0, 0),
            },
            version: "1.2.3".to_owned(),
            status: ProbeStatus::Missing,
            stderr_tail: None,
            restored: None,
        },
        verdict: Err("the re-probe failed".to_owned()),
    };
    let target_frames = [
        StoreReply::Install(InstallFrame::TargetPlan(Box::new(target_plan))),
        StoreReply::Install(InstallFrame::TargetDone(Box::new(target_done))),
    ];

    // Pending: the question stays, and `y` still confirms this section's own plan.
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(plan.clone()))),
    );
    let _ = bench.drained();
    let before = render_section(&section, &bench.ctx());
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(render_section(&section, &bench.ctx()), before);
    assert!(bench.drained().is_empty());

    // Running: the cell keeps the install's phase and nothing is read again.
    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    let _ = bench.drained();
    let before = render_section(&section, &bench.ctx());
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(render_section(&section, &bench.ctx()), before);
    assert!(bench.drained().is_empty());
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "planning\u{2026}"
    );
}

/// The consent pane, every line of plan D13 in order — and both wordings of the digest line, since
/// eight of the registry's forty entries publish no `sha256` and the honest sentence for those is
/// what the user is agreeing to.
#[tokio::test]
async fn the_consent_pane_renders_every_line_and_both_digest_wordings() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);

    let published = demo_plan(agent_id, "declared", Some(&"ab".repeat(32)));
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(published.clone()))),
    );
    let rendered = render_section(&section, &bench.ctx());
    for line in published.consent_lines() {
        assert!(
            rendered.contains(line.trim_end()),
            "the pane draws `{line}`:\n{rendered}"
        );
    }
    assert!(
        rendered.contains("sha256 published: verified before unpacking"),
        "{rendered}"
    );
    assert!(
        bench
            .key_hint(&section)
            .contains("y install \u{b7} n cancel"),
        "the hint line stands in for a help entry: {rendered}"
    );

    let unpublished = demo_plan(agent_id, "declared", None);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(unpublished))),
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains(
            "none published: htui cannot verify this download and will record what it receives"
        ),
        "{rendered}"
    );
}

/// The progress cell, one phase at a time (plan D19).
///
/// The `unpacking` case is the one a live run found: `unpack` counts *completed entries*, so a
/// single-entry archive reports `done = 0` for the whole unpack and then jumps to `done == total`.
/// A percentage computed from that reads `0%` for the entire phase, which is why a zero numerator
/// renders the phase word alone.
#[tokio::test]
async fn the_progress_cell_renders_each_phase_and_never_a_misleading_zero() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    for (phase, done, total, expected) in [
        (InstallPhase::Planning, 0, None, "planning\u{2026}"),
        (
            InstallPhase::Downloading,
            0,
            Some(100),
            "downloading\u{2026}",
        ),
        (InstallPhase::Downloading, 42, Some(100), "downloading 42%"),
        (
            InstallPhase::Downloading,
            12 * 1024 * 1024,
            None,
            "downloading 12.0 MB",
        ),
        (InstallPhase::Verifying, 0, None, "verifying\u{2026}"),
        (InstallPhase::Unpacking, 0, Some(4096), "unpacking\u{2026}"),
        (InstallPhase::Unpacking, 4096, Some(4096), "unpacking 100%"),
        (InstallPhase::Probing, 0, None, "probing\u{2026}"),
    ] {
        bench.reply(
            &mut section,
            &StoreReply::Install(InstallFrame::Progress { phase, done, total }),
        );
        let rendered = render_section(&section, &bench.ctx());
        // Through [`as_drawn`]: three of the eight phase cells are longer than the 13 columns
        // `on this box` draws in since D76, and what this case is about — that a zero numerator
        // renders the phase word instead of `0%` — is decided in the first twelve of them.
        assert_eq!(
            on_box_cell(&rendered, "declared"),
            as_drawn(expected),
            "{phase} {done}/{total:?}:\n{rendered}"
        );
        assert!(
            bench.key_hint(&section).contains("x cancel install"),
            "the hint line offers the way out: {rendered}"
        );
    }
}

/// `x` asks the runtime to stop, and the cell says so at once rather than after the install
/// notices: a cancel the user cannot see is a cancel they press twice.
#[tokio::test]
async fn x_while_an_install_runs_asks_for_a_cancel_and_the_cell_says_so() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "x"), Handled::Consumed);
    let emitted = bench.drained();
    assert!(
        matches!(&emitted[..], [Action::Store(StoreRequest::InstallCancel)]),
        "{emitted:?}"
    );
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "cancelling\u{2026}"
    );

    bench.reply(&mut section, &StoreReply::Install(InstallFrame::Cancelled));
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        on_box_cell(&rendered, "declared"),
        "not probed",
        "a cancelled install leaves the cell where it was"
    );
    assert!(rendered.contains("install cancelled"), "{rendered}");
}

/// Plan D20's fallback: a failure the user can route around is rendered as the steps, derived
/// entirely from the plan and the helper, and `Esc` puts them away.
#[tokio::test]
async fn a_failed_install_with_manual_steps_renders_them_under_the_table() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    let plan = demo_plan(agent_id, "declared", None);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(plan.clone()))),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    let steps: ManualSteps = plan.manual_steps("http://127.0.0.1:1");
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the registry could not be reached".to_owned(),
            manual: Some(Box::new(steps.clone())),
        }),
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("the registry could not be reached"),
        "{rendered}"
    );
    for line in steps.lines() {
        assert!(rendered.contains(line.trim_end()), "`{line}`:\n{rendered}");
    }
    assert!(bench.key_hint(&section).contains("Esc close"), "{rendered}");
    assert_eq!(
        on_box_cell(&rendered, "declared"),
        "not probed",
        "and the row is back to what the probe last said about it"
    );

    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);
    assert!(
        !render_section(&section, &bench.ctx()).contains("make ./demo_server executable"),
        "`Esc` closes the steps"
    );
}

/// A failure the user cannot route around is one sentence on the hint line, not a pane.
///
/// The sentence is shorter than MOD-20 wrote it: the idle hint gained `a authenticate` (MOD-21
/// D20); since MOD-23 D245 the keys and the notice are two lines, so the notice no longer shares
/// the keys' row. What this case is about is that a failure with no steps *is* a notice, and a
/// fixture long enough to be clipped at the frame's edge would be asserting the width rather than
/// the routing.
#[tokio::test]
async fn a_failure_without_manual_steps_is_a_notice() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the archive is refused: an entry escapes".to_owned(),
            manual: None,
        }),
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("the archive is refused: an entry escapes"),
        "{rendered}"
    );
    assert!(
        bench.key_hint(&section).contains("i install"),
        "and the section is idle again: {rendered}"
    );
}

/// `R-AGT-6` at the section: `Done` is not a status, it is the cue to read the registry again.
/// There is no "installed" state anywhere in this file — the probe's row is what the cell shows.
#[tokio::test]
async fn a_done_frame_reads_the_registry_again_rather_than_claiming_success() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Done(Box::new(InstallOutcome::Installed {
            record: demo_record(),
            version: "1.2.3".to_owned(),
            dir: PathBuf::from("/tmp/htui-agents/demo-acp/1.2.3"),
            row: probed_box(agent_id),
            status: ProbeStatus::Ready,
            removed_versions: vec!["1.2.2".to_owned()],
            digest_changed: false,
        }))),
    );
    let emitted = bench.drained();
    assert!(
        matches!(&emitted[..], [Action::Store(StoreRequest::Agents)]),
        "the probe is the authority, so the section re-reads what it wrote: {emitted:?}"
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(rendered.contains("installed demo-acp 1.2.3"), "{rendered}");
    assert_eq!(
        on_box_cell(&rendered, "declared"),
        "not probed",
        "the cell shows the row it has, not a claim the install made"
    );

    // What the fresh read brings back is what the cell then says, whatever the verdict was.
    let mut probed = row;
    probed.on_box = Some(probed_box(agent_id));
    bench.reply(&mut section, &StoreReply::Agents(vec![probed]));
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "9.9.9"
    );
}

/// Hazard H-17: a `StoreReply::Agents` from a scope change mid-download must not close the pane.
///
/// The module doc's warning is about `probing`, and it stays true of `probing`. The install state
/// deliberately does not join it: a probe that loses its in-flight flag re-renders one column, an
/// install that loses its state leaves a running download with no way to cancel it.
#[tokio::test]
async fn an_agents_reply_does_not_clear_an_install_in_flight() {
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row.clone()]);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(demo_plan(
            agent_id, "declared", None,
        )))),
    );
    bench.key(&mut section, "y");
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Progress {
            phase: InstallPhase::Downloading,
            done: 42,
            total: Some(100),
        }),
    );
    let _ = bench.drained();

    bench.reply(&mut section, &StoreReply::Agents(vec![row]));
    let rendered = render_section(&section, &bench.ctx());
    assert_eq!(
        on_box_cell(&rendered, "declared"),
        as_drawn("downloading 42%"),
        "the download is still running and still says so: {rendered}"
    );
    assert!(
        bench.key_hint(&section).contains("x cancel install"),
        "and can still be stopped: {rendered}"
    );
}

/// A `Failed` reply naming one of the three install requests is the shell's message to render, not
/// the section's: `App::update` has already put it on the status line, so all that is left here is
/// to stop saying an install is running.
#[tokio::test]
async fn a_refused_install_request_leaves_the_section_idle() {
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    bench.key(&mut section, "i");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "install_plan",
            message: "this runtime has no installer".to_owned(),
        },
    );
    assert_eq!(
        on_box_cell(&render_section(&section, &bench.ctx()), "declared"),
        "not probed"
    );
    bench.key(&mut section, "i");
    let emitted = bench.drained();
    assert!(
        matches!(
            &emitted[..],
            [Action::Store(StoreRequest::InstallPlan { .. })]
        ),
        "a refused pre-flight does not lock the section out of a second try: {emitted:?}"
    );
}

/// MOD-179 M2 R1a: `install_cancel` is shared with a Boxes code tool install, and the runtime
/// refuses one with nothing to stop. Only a stream of this section's (`Planning`, `Running`)
/// returns to idle on it: a refused Boxes `x` leaves an open consent and a manual pane alone.
#[tokio::test]
async fn a_refused_install_cancel_leaves_a_consent_or_manual_pane_open() {
    let refused_cancel = || StoreReply::Failed {
        request: "install_cancel",
        message: "no install is running".to_owned(),
    };

    // Pending: the consent stays, and `y` still confirms it.
    let bench = SectionBench::new().await;
    let row = registry_row("declared", true);
    let agent_id = row.agent.id;
    let mut section = section_over(&bench, vec![row]);
    let plan = demo_plan(agent_id, "declared", None);
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Plan(Box::new(plan.clone()))),
    );
    let _ = bench.drained();
    let before = render_section(&section, &bench.ctx());
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(render_section(&section, &bench.ctx()), before);
    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    assert!(
        matches!(
            &bench.drained()[..],
            [Action::Store(StoreRequest::InstallConfirm { .. })]
        ),
        "the consent survived the refusal"
    );

    // Manual: the steps stay on screen.
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the registry could not be reached".to_owned(),
            manual: Some(Box::new(plan.manual_steps("http://127.0.0.1:1"))),
        }),
    );
    let before = render_section(&section, &bench.ctx());
    assert!(
        before.contains("the registry could not be reached"),
        "{before}"
    );
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(render_section(&section, &bench.ctx()), before);

    // Planning: this section's own pre-flight is what the refusal ends.
    let bench = SectionBench::new().await;
    let mut section = section_over(&bench, vec![registry_row("declared", true)]);
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.reply(&mut section, &refused_cancel());
    bench.key(&mut section, "i");
    assert!(
        matches!(
            &bench.drained()[..],
            [Action::Store(StoreRequest::InstallPlan { .. })]
        ),
        "a refused cancel of a pre-flight leaves the section idle"
    );
}
