//! The `tools` topic of `skills`.

use super::*;

// --- the Tools view (MOD-128 M1 T6) ---------------------------------------------------------------

/// Switches the open Skills tab to the Tools view: `skills.prev_view` once, wrapping back from
/// the Library to the last view.
fn to_tools(harness: &mut Harness) {
    harness.key("h");
}

/// One project's stored tools switches, as `(entry, part, enabled)`.
async fn tool_switches(
    store: &MemStore,
    project: htui_core::model::ProjectId,
) -> Vec<(String, Option<String>, bool)> {
    store
        .bundle_switches(&[project])
        .await
        .expect("the switches read")
        .into_iter()
        .map(|row| (row.entry, row.part, row.enabled))
        .collect()
}

/// MOD-128 M1 T6 (plan D8, D11): in the Platform workspace (`htui`, `agy`, both coding) Gortex is
/// on by default; `space` on its row switches it off for the chosen project only, `p` moves to
/// the next project where it is still on, and a reopened view reads the switch back.
#[tokio::test]
async fn switching_gortex_off_for_one_project_leaves_the_other_on() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    to_tools(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "for htui (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("on \u{b7} default for coding"),
        "{frame}"
    );

    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), None, false)]
    );
    assert!(tool_switches(&store, ids::PROJECT_AGY).await.is_empty());
    let frame = harness.render();
    assert!(
        line_with(&frame, "  Gortex ").contains("off \u{b7} switched"),
        "{frame}"
    );

    harness.key("p");
    let frame = harness.render();
    assert!(titled(&frame, "for agy (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("on \u{b7} default for coding"),
        "{frame}"
    );

    let mut reopened = open_platform_over(store.clone()).await;
    to_tools(&mut reopened);
    let frame = reopened.render();
    assert!(titled(&frame, "for htui (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("off \u{b7} switched"),
        "the reopened view reads the switch: {frame}"
    );
}

/// MOD-128 M1 T6 (plan D8): a part's own off is a row of its own, so switching its entry off and
/// on again (which clears the entry's row, back at its default) leaves the part off.
#[tokio::test]
async fn a_part_switched_off_survives_an_entry_off_and_on() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    to_tools(&mut harness);
    harness.key("j");
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), Some("mcp".to_owned()), false)]
    );
    let frame = harness.render();
    assert!(
        line_with(&frame, "    mcp ").contains("mcp \u{b7} off \u{b7} switched"),
        "{frame}"
    );
    insta::assert_snapshot!("tools_part_off", frame);

    harness.key("k");
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [
            ("gortex".to_owned(), None, false),
            ("gortex".to_owned(), Some("mcp".to_owned()), false),
        ]
    );
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), Some("mcp".to_owned()), false)],
        "the entry is back at its default, the part still off"
    );
    harness.key("j");
    let frame = harness.render();
    assert!(
        line_with(&frame, "    mcp ").contains("mcp \u{b7} off \u{b7} switched"),
        "{frame}"
    );
}

/// MOD-128 M1 T6: the entries in key order, each with its parts indented beneath, the chosen
/// project in the record pane's title.
#[tokio::test]
async fn tools_view() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    to_tools(&mut harness);
    harness.settle().await;
    let frame = harness.render();
    for name in ["Gortex", "Graphify", "Headroom", "Serena"] {
        assert!(frame.contains(&format!("  {name} ")), "{name}: {frame}");
    }
    assert!(frame.contains("mandatory reader"), "{frame}");
    // MOD-128 M2 T4: the harness has no agent runtime, so both reads are refused: the row says
    // `unknown`, the record says why, and the latest release is unknown too.
    assert!(
        line_with(&frame, "  Gortex ").contains("\u{b7} unknown \u{25cf} on"),
        "{frame}"
    );
    assert!(
        frame.contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    assert!(
        frame.contains("latest unknown: no agent runtime in this build"),
        "{frame}"
    );
    assert!(
        !frame.contains("next milestone"),
        "readiness is no longer the next milestone's: {frame}"
    );
    insta::assert_snapshot!("tools", frame);
}

/// MOD-128 M2 T4 (D10): the Tools view asks for the readiness and the latest versions when first
/// shown, once and never by itself; `skills.tools_probe` (`t`) asks again, and neither request is
/// a daemon's start: the harness refuses both for want of a runtime and the view says so in its
/// own rows, not on the shell's status line.
#[tokio::test]
async fn the_tools_view_reads_the_box_once_and_t_reads_it_again() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    assert_eq!(
        harness.queued(),
        0,
        "the Skills view asks nothing of the box"
    );
    to_tools(&mut harness);
    assert_eq!(harness.queued(), 2, "readiness and latest versions");
    harness.settle().await;
    harness.key("l");
    harness.key("h");
    assert_eq!(harness.queued(), 0, "shown again: nothing new");
    harness.key("t");
    assert_eq!(harness.queued(), 2, "`t` reads both again");
    harness.key("t");
    assert_eq!(
        harness.queued(),
        2,
        "and not twice while the answers are out"
    );
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    assert!(
        !frame.contains("still in flight"),
        "the answers landed, so the second `t`'s notice is gone: {frame}"
    );
    let lowered = frame.to_lowercase();
    for banned in ["start", "launch", "not configured"] {
        assert!(
            !lowered.contains(banned),
            "the pane says `{banned}`: {frame}"
        );
    }
    insta::assert_snapshot!("tools_probed", frame);
}

/// MOD-128 M2 T4 (D6, D7): the daemon and binary parts have their own word, and the entry that
/// has an LLM probe says its provider was not read, never `not configured`.
#[tokio::test]
async fn the_parts_and_the_llm_fact_say_what_was_read() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    to_tools(&mut harness);
    harness.settle().await;
    let frame = harness.render();
    assert!(
        line_with(&frame, "llm provider").contains("not read"),
        "{frame}"
    );
    harness.key("j");
    harness.key("j");
    let frame = harness.render();
    assert!(frame.contains("Gortex \u{203a} daemon"), "{frame}");
    assert!(
        line_with(&frame, "status").contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    insta::assert_snapshot!("tools_daemon_part", frame);
}

/// MOD-128 M1 T6: the view at 80 columns, in the Graphics workspace. MOD-128 M2 T4: drawn before
/// the two reads are answered, so every readiness and the latest versions say `reading…`.
#[tokio::test]
async fn tools_view_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo()).size(80, 24);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    to_tools(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "for vulkan-tutorials"), "{frame}");
    insta::assert_snapshot!("tools_80", frame);
}
