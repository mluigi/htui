//! The `tools` topic of `box_settings`.

use super::*;

/// M2-D1: the `code tools` row is this box's alone; another box's detail reads as before.
#[tokio::test]
async fn the_code_tools_row_shows_on_this_box_only() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.reply(&mut section, &two_rows());

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
    assert!(frame.contains("code tools"), "{frame}");

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert!(!frame.contains("code tools"), "{frame}");
}

/// M2-D1: the summary counts the rows the box probe found and the ones with a newer release, and
/// names the key that lists them; `reading…` before the first read.
#[tokio::test]
async fn the_code_tools_summary_counts_installed_and_updates() {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!("{:<16}reading\u{2026}", "code tools")),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("faketool", Ok("1.2.0")),
            latest("othertool", Ok("2.0.0")),
            latest("thirdtool", Err("rate limited")),
            latest("fourthtool", Ok("0.1.0")),
        ]),
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!(
            "{:<16}1 of 4 installed \u{b7} 1 update \u{b7} c lists them",
            "code tools"
        )),
        "{frame}"
    );
}

/// M2-D2: a refused versions read is this section's to say: the row says why, and the shell
/// keeps it off the status line.
#[tokio::test]
async fn a_refused_versions_read_is_absorbed_and_shown_in_the_row() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "tool_versions",
            message: "no agent runtime".to_owned(),
        },
    );

    assert!(section.absorbs_failure("tool_versions"));
    assert!(!section.absorbs_failure("boxes"), "only the versions read");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&format!(
            "{:<16}unavailable: no agent runtime",
            "code tools"
        )),
        "{frame}"
    );
}

/// M2-D3: `c` opens the tools view over this box; on another box it says why not.
#[tokio::test]
async fn c_opens_the_tools_view_on_this_box_and_says_why_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    bench.reply(&mut section, &two_rows());

    bench.key(&mut section, "k");
    assert_eq!(bench.key(&mut section, "c"), Handled::Consumed);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools are listed for this box only"),
        "{frame}"
    );
    assert!(!frame.contains("code tools on"), "{frame}");

    bench.key(&mut section, "j");
    bench.key(&mut section, "c");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("code tools on DESKTOP-HTUI (this box)"),
        "{frame}"
    );
    assert!(
        !frame.contains(&host_row("DESKTOP-HTUI")),
        "the view replaces the detail: {frame}"
    );
    assert!(
        !section.captures_input(),
        "the tab still offers its section keys"
    );
}

/// M2-D1: one row per seed key, in reply order, with what is installed, the latest and a state
/// word: every word but `reading…`, which only a re-read draws.
#[tokio::test]
async fn the_tools_view_lists_every_row_with_its_state() {
    let snapshot = demo_with_tools(&[
        ("faketool", "1.0.0"),
        ("othertool", "2.0.0"),
        ("plaintool", ""),
        ("lonetool", "1.0.0"),
    ])
    .await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("faketool", Ok("1.2.0")),
            latest("othertool", Ok("2.0.0")),
            latest("plaintool", Ok("3.0.0")),
            latest("newtool", Ok("0.9.0")),
            latest("lonetool", Err("rate limited")),
            latest("gonetool", Err("offline")),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = bench.render_section(&section, 100);
    let words = words(&frame);
    for expected in [
        "faketool 1.0.0 1.2.0 - update available",
        "othertool 2.0.0 2.0.0 - current",
        "plaintool \u{2014} 3.0.0 - installed",
        "newtool \u{2014} 0.9.0 - not installed",
        "lonetool 1.0.0 \u{2014} - latest unknown: rate limited",
        "gonetool \u{2014} \u{2014} - not installed \u{b7} latest unknown: offline",
    ] {
        assert!(words.contains(expected), "`{expected}` in {frame}");
    }
    let order: Vec<usize> = [
        "faketool",
        "othertool",
        "plaintool",
        "newtool",
        "lonetool",
        "gonetool",
    ]
    .iter()
    .map(|key| frame.find(key).expect("listed"))
    .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "reply order: {frame}"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tools_view", frame);
    });

    // A re-read in flight: every row says so until the reply.
    bench.key(&mut section, "r");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        frame.matches("reading\u{2026}").count(),
        6,
        "every row is being read: {frame}"
    );
}

/// M2-D3: `i` pre-flights the highlighted row's key, once, and nothing else.
#[tokio::test]
async fn i_sends_one_tool_install_plan_for_the_highlighted_key() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "j");
    assert_eq!(bench.key(&mut section, "i"), Handled::Consumed);

    let sent = requests(&bench);
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ToolInstallPlan { key }] if key == "othertool"),
        "{sent:?}"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("othertool \u{2014} 2.0.0 - planning\u{2026}"),
        "{frame}"
    );
}

/// M2-D4: `i` is refused locally, with no request, while a probe runs, while a save is in flight
/// and while this section's own install runs; each refusal says why.
#[tokio::test]
async fn i_while_probing_saving_or_installing_sends_nothing_and_says_why() {
    // Probing.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "p");
    let _ = bench.drained();
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while probing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("a probe is running; install afterwards"),
        "{frame}"
    );

    // Saving.
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "v");
    let _ = bench.drained();
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while saving");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the worker level \u{2014} wait for the store's answer"),
        "{frame}"
    );

    // Installing.
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.key(&mut section, "j");
    bench.key(&mut section, "i");
    assert!(requests(&bench).is_empty(), "nothing while installing");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("an install is already running"), "{frame}");
}

/// M2-D4: the plan opens the consent under the rows, in the plan's own words.
#[tokio::test]
async fn a_tool_plan_opens_the_consent_with_the_plans_own_lines() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));

    let frame = bench.render_section(&section, 100);
    for line in plan.consent_lines() {
        assert!(frame.contains(&line), "`{line}` in {frame}");
    }
    assert_eq!(
        bench.key_hint(&section),
        "y update \u{b7} n/Esc cancel",
        "the consent's own keys"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tool_consent", frame);
    });
}

/// M2-D4: `y` sends back exactly the plan it was shown; `n` declines and sends nothing.
#[tokio::test]
async fn y_confirms_exactly_the_plan_and_n_declines() {
    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    let plan = tool_plan("faketool", ToolAction::Update, Some("1.0.0"));
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    // The consent swallows the section's own keys: the row under it cannot move.
    assert_eq!(bench.key(&mut section, "j"), Handled::Consumed);
    assert!(requests(&bench).is_empty());

    bench.key(&mut section, "y");
    let sent = requests(&bench);
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ToolInstallConfirm { plan: sent }] if **sent == plan),
        "{sent:?}"
    );

    let (bench, mut section) = tools_bench().await;
    bench.key(&mut section, "c");
    bench.key(&mut section, "i");
    bench.reply(&mut section, &plan_frame(&plan));
    let _ = bench.drained();
    bench.key(&mut section, "n");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("install declined"), "{frame}");
    assert!(!frame.contains(&plan.consent_lines()[0]), "{frame}");
}

/// M2-D4: progress moves the running row's cell, and `x` sends one `InstallCancel`.
#[tokio::test]
async fn progress_moves_the_row_and_x_sends_install_cancel() {
    let (bench, mut section) = tools_bench().await;
    run_faketool(&bench, &mut section);
    bench.reply(&mut section, &progress(InstallPhase::Running, 1, Some(2)));

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - running 50%"),
        "{frame}"
    );
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tool_running", frame);
    });

    bench.key(&mut section, "x");
    assert!(
        matches!(requests(&bench).as_slice(), [StoreRequest::InstallCancel]),
        "one cancel"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("faketool 1.0.0 1.2.0 - cancelling\u{2026}"),
        "{frame}"
    );

    // Back in Browse the summary row shows the phase cell, and `x` still cancels.
    bench.key(&mut section, "esc");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("code tools faketool cancelling\u{2026}"),
        "{frame}"
    );
    bench.key(&mut section, "x");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::InstallCancel]
    ));
}
