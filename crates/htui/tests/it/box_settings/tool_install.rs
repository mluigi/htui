//! The `tool_install` topic of `box_settings`.

use super::*;

/// An agent install's plan, as Settings > Agents' pre-flight answers it: every value made up.
fn agent_plan() -> InstallPlan {
    InstallPlan {
        agent_id: AgentId::new(),
        agent_name: "declared".to_owned(),
        tool: "demo_server".to_owned(),
        registry_id: "demo-acp".to_owned(),
        registry_name: "Demo".to_owned(),
        version: "1.2.3".to_owned(),
        platform: "linux-x86_64".to_owned(),
        archive_url: "http://127.0.0.1:1/archive.zip".to_owned(),
        format: ArchiveFormat::Zip,
        content_length: None,
        sha256: None,
        cmd: "./demo_server".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        license: None,
        license_url: None,
        root: PathBuf::from("/tmp/htui-agents"),
        install_dir: PathBuf::from("/tmp/htui-agents/demo-acp/1.2.3"),
        existing_versions: Vec::new(),
        available_bytes: None,
        need_bytes: None,
        args_differ: false,
        consent: None,
        recorded: None,
        registry_cached_age_secs: None,
        planned_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// An agent install's end: a re-probe that kept the stored row.
fn agent_done() -> InstallOutcome {
    InstallOutcome::Failed {
        record: InstallRecord {
            sha256: "ab".repeat(32),
            published: false,
            archive: "http://127.0.0.1:1/archive.zip".to_owned(),
            platform: "linux-x86_64".to_owned(),
            installed_at: DateTime::<Utc>::UNIX_EPOCH,
        },
        version: "1.2.3".to_owned(),
        status: ProbeStatus::Missing,
        stderr_tail: None,
        restored: None,
        probe: ProbeOutcome::Kept {
            reason: "kept for the test",
        },
    }
}

/// The manual steps a plan that failed on the network leaves.
fn manual_steps() -> ManualSteps {
    ManualSteps {
        registry_url: "https://example.invalid/releases".to_owned(),
        id: "faketool".to_owned(),
        platform: "linux-x86_64".to_owned(),
        version: Some("1.2.0".to_owned()),
        unpack_into: PathBuf::from("/opt/htui/tools/faketool/1.2.0"),
        cmd: Some("faketool".to_owned()),
        override_key: "HTUI_TOOL_FAKETOOL".to_owned(),
    }
}

/// The frame a plan that failed on the network arrives in.
fn network_failure(steps: &ManualSteps) -> StoreReply {
    StoreReply::Install(InstallFrame::Failed {
        message: "the release could not be read".to_owned(),
        manual: Some(Box::new(steps.clone())),
    })
}

/// MOD-131 M4 P60 (M2-D4 both ways): a target install's own frames, its plan and its end, are
/// Settings › Targets'; they leave the tools view alone, with the question open or an install
/// running.
#[tokio::test]
async fn a_target_installs_frames_leave_the_tools_view_alone() {
    let plan = agent_plan();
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
        agent_name: plan.agent_name.clone(),
        remote: htui_agent::install::target::RemoteInstallOutcome::Installed {
            record: InstallRecord {
                sha256: "ab".repeat(32),
                published: true,
                archive: plan.archive_url.clone(),
                platform: plan.platform.clone(),
                installed_at: DateTime::<Utc>::UNIX_EPOCH,
            },
            version: plan.version.clone(),
            dir: plan.install_dir.clone(),
            status: ProbeStatus::Ready,
            removed_versions: Vec::new(),
            digest_changed: false,
        },
        verdict: Ok(Some(ProbeStatus::Ready)),
    };
    let target_frames = [
        StoreReply::Install(InstallFrame::TargetPlan(Box::new(target_plan))),
        StoreReply::Install(InstallFrame::TargetDone(Box::new(target_done))),
    ];

    // Pending: the question stays open, and `y` still confirms it.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let tool = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&tool));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));

    // Running: the row keeps its progress cell and nothing is read again.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(
        &mut section,
        &progress(InstallPhase::Downloading, 10, Some(100)),
    );
    let before = bench.render_section(&section, 100);
    for frame in &target_frames {
        bench.reply(&mut section, frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
}

/// M2-D4 (M1 R1b in reverse): an agent install's frames never touch Boxes, idle, with a consent
/// open or with manual steps on screen.
#[tokio::test]
async fn an_agent_installs_frames_leave_the_tools_view_alone() {
    let agent_frames = || {
        [
            StoreReply::Install(InstallFrame::Plan(Box::new(agent_plan()))),
            progress(InstallPhase::Downloading, 10, Some(100)),
            StoreReply::Install(InstallFrame::Cancelling),
            StoreReply::Install(InstallFrame::Failed {
                message: "an agent's install failed".to_owned(),
                manual: None,
            }),
            StoreReply::Install(InstallFrame::Failed {
                message: "an agent's registry could not be read".to_owned(),
                manual: Some(Box::new(manual_steps())),
            }),
            StoreReply::Install(InstallFrame::Cancelled),
            StoreReply::Install(InstallFrame::Done(Box::new(agent_done()))),
        ]
    };

    // Manual: the steps stay on screen.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.reply(&mut section, &network_failure(&manual_steps()));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    assert!(before.contains("the release could not be read"), "{before}");
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());

    // Idle.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let before = bench.render_section(&section, 100);
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());

    // Pending: the consent stays open.
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    for frame in agent_frames() {
        bench.reply(&mut section, &frame);
    }
    // A plan for nobody here: not this section's `Planning`.
    bench.reply(
        &mut section,
        &plan_frame(&tool_plan("othertool", ToolAction::Install, None)),
    );
    assert_eq!(bench.render_section(&section, 100), before);
    assert!(requests(&bench).is_empty());
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// The re-reads a finished install sends: the boxes, the versions from the cache and, because the
/// install just changed what is on the box, the readiness read again (`ready_refresh`); a re-read
/// in Browse serves both from the cache.
#[track_caller]
fn assert_rereads(sent: &[StoreRequest], ready_refresh: bool) {
    assert!(
        matches!(
            sent,
            [
                StoreRequest::Boxes,
                StoreRequest::ToolVersions { refresh: false },
                StoreRequest::BundleReadiness { refresh }
            ] if *refresh == ready_refresh
        ),
        "{sent:?}"
    );
}

/// M2-D4: `ToolDone` says what was installed, then re-reads the boxes and the versions.
#[tokio::test]
async fn tool_done_says_installed_and_rereads_boxes_and_versions() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.reply(
        &mut section,
        &plan_frame(&tool_plan("othertool", ToolAction::Install, None)),
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &installed("othertool", ToolAction::Install, "2.0.0", None),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("installed othertool 2.0.0"), "{frame}");
}

/// M2-D4: an update says so.
#[tokio::test]
async fn tool_done_says_updated_and_rereads_boxes_and_versions() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &installed("faketool", ToolAction::Update, "1.2.0", None),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("updated faketool 1.2.0"), "{frame}");
}

/// M2-D4: a failure names the verb, the reason and the version a rollback restored.
#[tokio::test]
async fn a_failed_tool_install_says_what_was_restored() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &failed_install(
            "faketool",
            ToolAction::Update,
            "the probe found no faketool",
            Some("1.0.0"),
        ),
    );
    assert_rereads(&requests(&bench), true);
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("update of faketool failed: the probe found no faketool; 1.0.0 restored"),
        "{frame}"
    );
}

/// M2-D4: an install a copy earlier on `PATH` shadows says where that copy is.
#[tokio::test]
async fn a_shadowed_install_names_the_other_copy() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);

    bench.reply(
        &mut section,
        &installed(
            "faketool",
            ToolAction::Update,
            "1.0.0",
            Some("/usr/bin/faketool"),
        ),
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains(
            "updated faketool 1.0.0; another copy comes first on PATH: /usr/bin/faketool"
        ),
        "{frame}"
    );
}

/// M2-D4: a refused plan request (the claim held by an agent install, no runtime) is the shell's
/// sentence; the section returns to a state a second `i` starts from.
#[tokio::test]
async fn a_refused_tool_plan_returns_to_idle() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_install_plan",
            message: "an install is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("planning\u{2026}"), "{frame}");
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));
}

/// M2-D2b: `r` in the tools view reads every key again; MOD-128 M2 T5: the readiness too.
#[tokio::test]
async fn r_in_the_tools_view_asks_for_a_fresh_read() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "r");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [
                StoreRequest::Boxes,
                StoreRequest::ToolVersions { refresh: true },
                StoreRequest::BundleReadiness { refresh: true }
            ]
        ),
        "{sent:?}"
    );
}

/// M2-D2b: `r` in Browse recovers lost replies, network-free inside the cache's lifetime.
#[tokio::test]
async fn r_in_browse_reads_from_the_cache() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "r");
    assert_rereads(&requests(&bench), false);
}

/// M2-D4: `p` is refused while a code tool install runs, as Agents' probe is.
#[tokio::test]
async fn p_while_a_tool_install_runs_is_refused() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "esc");
    bench.key(&mut section, "p");

    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("an install is running; probe afterwards"),
        "{frame}"
    );
}

/// M2-D3: `Esc` returns from the tools view to the detail.
#[tokio::test]
async fn esc_leaves_the_tools_view() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    assert_eq!(bench.key(&mut section, "esc"), Handled::Consumed);

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("code tools on"), "{frame}");
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
}

/// M2-D3: one act installs or updates, and the hint says which by the highlighted row.
#[tokio::test]
async fn the_tools_hint_says_install_or_update_by_row() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i update"), "faketool is installed: {hint}");
    assert!(hint.contains("Esc back"), "{hint}");

    bench.key(&mut section, "j");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i install"), "othertool is not: {hint}");
}

/// M2-D3: every chord comes from the keys in force: a rebound `tools` opens the view, the old
/// one does not, and the summary names the new one.
#[tokio::test]
async fn a_rebound_tools_key_opens_the_view() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let bench = SectionBench::new()
        .await
        .with_keys(rebound("version = 2\n[settings.boxes]\ntools = [\"T\"]\n"));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snapshot);
    bench.reply(&mut section, &two_rows());

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("T lists them"), "{frame}");
    bench.key(&mut section, "c");
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("code tools on")
    );
    bench.key(&mut section, "T");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools on DESKTOP-HTUI (this box)"),
        "{frame}"
    );
}

/// M2-D4: a plan that lands while an editor is open does not close it under the typing; the
/// question waits, the hint and the summary row say so (R1a L2), and `c` shows it once the editor
/// is closed, over the row it was planned for.
#[tokio::test]
async fn a_tool_plan_waits_behind_an_open_editor() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let plan = tool_plan("othertool", ToolAction::Install, None);
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();

    assert!(section.captures_input(), "the tag editor is still open");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("an install question waits"), "{hint}");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("code tools install of othertool waits for an answer \u{b7} c shows it"),
        "{frame}"
    );

    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame)
            .contains("code tools install of othertool waits for an answer \u{b7} c shows it"),
        "{frame}"
    );
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&plan.consent_lines()[0]), "{frame}");
    assert!(
        !bench.key_hint(&section).contains("question waits"),
        "the question is on screen"
    );
    // Declined, the hint follows the highlighted row: othertool, which `i` installs.
    bench.key(&mut section, "n");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("i install"), "{hint}");
}

/// M2-D4: `y` confirms a plan that waited behind an editor.
#[tokio::test]
async fn a_plan_that_waited_behind_an_editor_is_confirmed_by_y() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();

    bench.key(&mut section, "esc");
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// M2-D4: a plan that failed on the network leaves its manual steps under the rows, its sentence
/// first; `Esc` leaves the view and drops them.
#[tokio::test]
async fn a_network_plan_failure_shows_the_manual_steps() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let steps = ManualSteps {
        registry_url: "https://example.invalid/releases".to_owned(),
        id: "faketool".to_owned(),
        platform: "linux-x86_64".to_owned(),
        version: Some("1.2.0".to_owned()),
        unpack_into: PathBuf::from("/opt/htui/tools/faketool/1.2.0"),
        cmd: Some("faketool".to_owned()),
        override_key: "HTUI_TOOL_FAKETOOL".to_owned(),
    };
    bench.reply(
        &mut section,
        &StoreReply::Install(InstallFrame::Failed {
            message: "the release could not be read".to_owned(),
            manual: Some(Box::new(steps.clone())),
        }),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("the release could not be read"), "{frame}");
    // A long step wraps in the pane, so the frame is read as words.
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
    assert!(!frame.contains("planning\u{2026}"), "{frame}");

    bench.key(&mut section, "esc");
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("the release could not be read"), "{frame}");
}

/// R1a M1: a plan that fails on the network after the user left the tools view opens the view
/// over the steps, the row it was planned for highlighted.
#[tokio::test]
async fn a_network_plan_failure_after_leaving_the_view_shows_the_manual_steps() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    let steps = manual_steps();
    bench.reply(&mut section, &network_failure(&steps));

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("code tools on"), "{frame}");
    assert!(frame.contains("the release could not be read"), "{frame}");
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
    assert!(
        bench.key_hint(&section).contains("i install"),
        "the cursor is on othertool's row: {}",
        bench.key_hint(&section)
    );
}

/// R1a M1: behind an open editor the failure is a notice that names the tools key; the editor
/// keeps its text, and the key shows the steps once it is closed.
#[tokio::test]
async fn a_network_plan_failure_behind_an_editor_names_the_tools_key() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    let steps = manual_steps();
    bench.reply(&mut section, &network_failure(&steps));

    assert!(section.captures_input(), "the tag editor is still open");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("the release could not be read; c shows the manual steps"),
        "{frame}"
    );
    // Closing the editor clears its notice; the row still says the steps wait.
    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("code tools manual steps wait \u{b7} c shows them"),
        "{frame}"
    );
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    for line in steps.lines() {
        assert!(words(&frame).contains(&words(&line)), "`{line}` in {frame}");
    }
}

/// R1a M1: the notice names the tools key in force.
#[tokio::test]
async fn a_network_plan_failure_behind_an_editor_names_a_rebound_tools_key() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let bench = SectionBench::new()
        .await
        .with_keys(rebound("version = 2\n[settings.boxes]\ntools = [\"T\"]\n"));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snapshot);
    bench.reply(&mut section, &two_rows());
    bench.key(&mut section, "T");
    bench.key(&mut section, "i");
    bench.key(&mut section, "esc");
    bench.key(&mut section, "t");
    bench.reply(&mut section, &network_failure(&manual_steps()));

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("the release could not be read; T shows the manual steps"),
        "{frame}"
    );
}

/// R1a L3: the reply to a save in flight closes its editor, not the notice a finished install
/// left meanwhile.
#[tokio::test]
async fn a_save_reply_keeps_the_install_notice() {
    let (bench, mut section) = tools_bench().await;
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "esc");
    bench.key(&mut section, "v");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::SetBoxLogLevel { .. }]
        ),
        "a level save in flight"
    );
    bench.reply(
        &mut section,
        &installed("faketool", ToolAction::Update, "1.2.0", None),
    );
    let _ = bench.drained();

    feed(&bench, &mut section, &snapshot);
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("updated faketool 1.2.0"), "{frame}");
    assert!(
        !bench.key_hint(&section).contains("saving"),
        "the save was answered: {}",
        bench.key_hint(&section)
    );
}

/// R1a L4: the Browse hint offers the tools key, and the cancel key while an install runs; the
/// running tools view's hint offers reload.
#[tokio::test]
async fn the_hints_offer_tools_cancel_and_reload_where_they_work() {
    let (bench, mut section) = tools_bench().await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("c tools"), "{hint}");
    assert!(!hint.contains("x cancel"), "nothing to cancel: {hint}");

    run_faketool(&bench, &mut section);
    let hint = bench.key_hint(&section);
    assert!(hint.contains("r reload"), "{hint}");
    assert!(hint.contains("x cancel"), "{hint}");

    bench.key(&mut section, "esc");
    let hint = bench.key_hint(&section);
    assert!(hint.contains("x cancel install"), "{hint}");
    assert!(hint.contains("c tools"), "{hint}");
}

/// The frame a refused `InstallCancel` answers: nothing was left to stop.
fn refused_cancel() -> StoreReply {
    StoreReply::Failed {
        request: "install_cancel",
        message: "no install is running".to_owned(),
    }
}

/// R1a L5: a refused cancel ends this section's own stream, running or planned, and leaves a
/// state it does not own alone: idle, or a question an agent's cancel shares the name with.
#[tokio::test]
async fn a_refused_cancel_ends_only_this_sections_stream() {
    // Running: back to a row a second `i` updates.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(&mut section, &refused_cancel());
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - update available"),
        "{frame}"
    );
    assert!(bench.key_hint(&section).contains("i update"));

    // Planning: a second `i` plans again.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let _ = bench.drained();
    bench.reply(&mut section, &refused_cancel());
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("planning\u{2026}")
    );
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));

    // Idle: nothing moves.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(bench.render_section(&section, 100), before);

    // Pending: the question stays, and `y` still confirms it.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &refused_cancel());
    assert_eq!(bench.render_section(&section, 100), before);
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallConfirm { .. }]
    ));
}

/// R1a L5: a refused confirm (the claim taken meanwhile) returns the running row to idle; the
/// sentence is the shell's, and a second `i` plans again.
#[tokio::test]
async fn a_refused_tool_confirm_returns_to_idle() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    assert!(
        bench
            .render_section(&section, 100)
            .contains("planning\u{2026}")
    );
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_install_confirm",
            message: "an install is already running".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("planning\u{2026}"), "{frame}");
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - update available"),
        "{frame}"
    );
    bench.key(&mut section, "i");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ToolInstallPlan { .. }]
    ));
}
