//! The `registry` topic of `settings`.

use super::*;

#[tokio::test]
async fn the_demo_registry_lists_every_seeded_agent() {
    let mut harness = settings_over(MemStore::demo()).await;
    let frame = harness.render();

    assert!(frame.contains("claude"), "the first seeded agent");
    assert!(frame.contains("agy"), "the second seeded agent");
    assert!(
        frame.contains("not probed"),
        "no probe has run in the fixture"
    );
    // Two seeds are `acp` and one is `cli` since MOD-2 D79 gave the CLI transport its own row
    // rather than hiding it inside `claude`'s; all three are `subscription`. The fixture is derived
    // from them, so both transports appear here without this test naming either agent.
    // MOD-83: the transport's display label, never its wire value.
    assert!(frame.contains("ACP"), "the transport column");
    assert!(frame.contains("CLI"), "and the degraded transport's row");
    assert!(frame.contains("subscription"), "the billing column");
    insta::assert_snapshot!("agents_demo", frame);
}

#[tokio::test]
async fn an_agent_no_fixture_contains_appears_from_its_row_alone() {
    // The same claim `R-AGT-5` makes about drivers, made about the UI: a registry row the
    // codebase does not know about renders with no code change. `Harness::over` is what lets the
    // store be written to before the shell reads it.
    let store = MemStore::demo();
    let mut extra: Agent = MemStore::demo()
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .next()
        .expect("the fixture seeds at least one agent")
        .agent;
    extra.id = AgentId::new();
    extra.name = "kappa".to_owned();
    extra.default_model = Some("k1".to_owned());
    store
        .upsert_agent(&extra, None)
        .await
        .expect("the row saves");

    let mut harness = settings_over(store).await;
    let frame = harness.render();

    assert!(frame.contains("kappa"), "the unknown agent is listed");
    assert!(frame.contains("claude"), "and the seeded ones still are");
    insta::assert_snapshot!("agents_unknown_row", frame);
}

#[tokio::test]
async fn an_empty_registry_says_so_rather_than_drawing_a_bare_table() {
    let mut harness = settings_over(MemStore::new()).await;
    let frame = harness.render();

    assert!(frame.contains("no agents registered"), "{frame}");
    insta::assert_snapshot!("agents_empty", frame);
}

#[tokio::test]
async fn a_failed_read_says_the_registry_needs_postgres() {
    // `agent` and `agent_box` are not mirrored (`docs/ANA-9.md` §4.4), so an offline backend
    // answers `Unreachable` and the section has nothing to fall back to. The reply is injected
    // rather than provoked because a `Backend::Memory` cannot be offline.
    let bench = SectionBench::new().await;
    let mut section = AgentsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Agents(
            MemStore::demo()
                .agents()
                .await
                .expect("the memory store never fails"),
        ),
    );
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "agents",
            message: "the store is unreachable: agent registry is not mirrored".to_owned(),
        },
    );

    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("agent registry needs Postgres"),
        "a failed read says why, and does not fall back to the rows it had: {rendered}"
    );
    assert!(
        !rendered.contains("claude"),
        "the stale rows are dropped, not left on screen as if they were current: {rendered}"
    );
}

#[tokio::test]
async fn the_section_asks_for_the_registry_once_and_unscoped() {
    let section = AgentsSection::new();
    let requests = section.wants_requests(&demo_scope().await);

    assert_eq!(requests.len(), 1);
    assert!(
        matches!(requests[0], StoreRequest::Agents),
        "the agent registry is a global table, so the read carries no scope"
    );
}

/// The `on this box` column, one row per outcome of plan D50.
#[tokio::test]
async fn the_status_column_renders_each_probe_outcome() {
    let bench = SectionBench::new().await;
    let rows = vec![
        probed_row(
            "ready-on",
            true,
            Some("0.48.0"),
            Some(json!({ "status": "ready", "source": "probe" })),
        ),
        probed_row(
            "ready-off",
            false,
            Some("0.48.0"),
            Some(json!({ "status": "ready", "source": "probe" })),
        ),
        probed_row(
            "gone",
            false,
            None,
            Some(json!({ "status": "missing", "source": "probe" })),
        ),
        probed_row(
            "needs-auth",
            false,
            Some("1.1.26"),
            Some(json!({ "status": "unauthenticated", "source": "probe" })),
        ),
        probed_row(
            "broke",
            false,
            None,
            Some(json!({ "status": "failed", "source": "probe" })),
        ),
        // A row written before `0002` existed: no `probe` document at all, so the pre-probe rule
        // still decides what the column says.
        probed_row("legacy", true, Some("9.9.9"), None),
    ];

    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(rows));
    let rendered = render_section(&section, &bench.ctx());

    for (row, expected) in [
        ("ready-on", "0.48.0"),
        ("ready-off", "0.48.0 (off)"),
        // MOD-83, D-18: the verdicts a version cannot express, as their `kit::label` marks.
        ("gone", "\u{2717} missing"),
        ("needs-auth", NEEDS_LOGIN),
        ("broke", "\u{2717} failed"),
        ("legacy", "9.9.9"),
    ] {
        let line = row_line(&rendered, row);
        // Still through [`as_drawn`] after D76's third donor took the eighth column back to 15 at
        // the bordered 98 (17 at this render): every verdict here now fits whole, but the install
        // progress cells are longer than any width this section can hand out, so the helper stays
        // on the path that expectation is compared through.
        assert!(
            line.ends_with(&as_drawn(expected)),
            "the `on this box` column of `{row}` reads `{expected}`: {line}"
        );
    }

    insta::assert_snapshot!("agents_probed", rendered);
}
