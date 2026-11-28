//! The `log_level` topic of `box_settings`.

use super::*;

// ---- the worker log level (MOD-122 M2 D11) ----

/// The detail pane's worker level row for `level`: the 14-wide label column and the form's
/// two-cell gap, then the value. The row is `worker level`, the name the Logs tab and the README
/// use for it (R1 L2).
fn log_level_row(level: &str) -> String {
    format!("{:<16}{level}", "worker level")
}

/// The demo snapshot with the fixture box's settings blob replaced by `settings`.
async fn demo_with_settings(settings: Value) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.settings = settings;
    snapshot
}

/// The one `SetBoxLogLevel` in `requests`, or a panic naming what went out instead.
#[track_caller]
fn only_level(requests: &[StoreRequest]) -> (BoxId, LogShipLevel) {
    match requests {
        [StoreRequest::SetBoxLogLevel { box_id, level }] => (*box_id, *level),
        other => panic!("expected exactly one set_box_log_level: {other:?}"),
    }
}

/// MOD-122 M2 D7, D11: the row shows the box's level, `warn` when the key is missing or unknown;
/// a box that is not a headless worker says where the level applies, a worker box does not.
#[tokio::test]
async fn the_boxes_section_shows_each_box_s_worker_log_level() {
    for settings in [
        json!({}),
        json!({ "log_level": "loud" }),
        json!({ "log_level": 7 }),
    ] {
        let (bench, section) = bench_with(&demo_with_settings(settings.clone()).await).await;
        let frame = bench.render_section(&section, 100);
        assert!(
            frame.contains(&log_level_row("warn")),
            "{settings}: {frame}"
        );
        assert!(
            words(&frame).contains("applies to `htui worker` on this box"),
            "a TUI box says where the level applies: {frame}"
        );
    }

    let snapshot = demo_with_settings(json!({ "executor": "worker", "log_level": "debug" })).await;
    let (bench, section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("debug")), "{frame}");
    assert!(
        !words(&frame).contains("applies to `htui worker` on this box"),
        "a worker box needs no such note: {frame}"
    );
    assert!(
        words(&frame).contains("v cycles"),
        "the help names the key: {frame}"
    );
}

/// MOD-122 M2 D11, F8: `v` cycles `off → error → warn → info → debug → off` over the listed box
/// and sends the next level at once; no editor opens.
#[tokio::test]
async fn v_cycles_the_worker_log_level_and_saves_at_once() {
    for (from, to) in [
        (json!({}), LogShipLevel::Info),
        (json!({ "log_level": "off" }), LogShipLevel::Error),
        (json!({ "log_level": "error" }), LogShipLevel::Warn),
        (json!({ "log_level": "warn" }), LogShipLevel::Info),
        (json!({ "log_level": "info" }), LogShipLevel::Debug),
        (json!({ "log_level": "debug" }), LogShipLevel::Off),
    ] {
        let (bench, mut section) = bench_with(&demo_with_settings(from.clone()).await).await;

        assert_eq!(bench.key(&mut section, "v"), Handled::Consumed, "{from}");
        assert!(!section.captures_input(), "`v` opens no editor");
        assert_eq!(only_level(&requests(&bench)), (ids::BOX, to), "{from}");
    }

    // The reply to the write is the read that shows it.
    let (bench, mut section) = bench_with(&demo_with_settings(json!({})).await).await;
    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    feed(
        &bench,
        &mut section,
        &demo_with_settings(json!({ "log_level": "info" })).await,
    );
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("info")), "{frame}");
    bench.key(&mut section, "v");
    assert_eq!(
        only_level(&requests(&bench)),
        (ids::BOX, LogShipLevel::Debug),
        "the reply freed the next write"
    );
}

/// MOD-122 M2 D11: the browse hint offers the key.
#[tokio::test]
async fn the_browse_hint_offers_the_log_level() {
    let (bench, section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let hint = bench.key_hint(&section);
    assert!(hint.contains("v worker level"), "{hint}");
}

/// MOD-122 M2 D11: a refused write shows the store's sentence, keeps the level on screen and frees
/// the next write.
#[tokio::test]
async fn a_refused_log_level_write_keeps_the_old_level_and_says_why() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_box_log_level",
            message: "store unreachable".to_owned(),
        },
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&log_level_row("warn")), "{frame}");
    assert!(last_line(&frame).contains("store unreachable"), "{frame}");
    bench.key(&mut section, "v");
    assert_eq!(
        only_level(&requests(&bench)),
        (ids::BOX, LogShipLevel::Info),
        "a second `v` retries"
    );
}

/// MOD-122 M2 F9: a box gone under the write answers `BoxesStale`, and the section says it was
/// deleted elsewhere over the list without it.
#[tokio::test]
async fn a_log_level_write_on_a_vanished_box_says_deleted_elsewhere() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;

    bench.key(&mut section, "k");
    bench.key(&mut section, "v");
    let (box_id, _) = only_level(&requests(&bench));
    assert_eq!(box_id, BoxId::from_uuid(Uuid::from_u128(1)), "SECOND-BOX");
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(snap_of(MemStore::demo()).await)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("deleted elsewhere"), "{frame}");
    assert!(!frame.contains("SECOND-BOX"), "{frame}");
    assert!(!section.captures_input());
}

/// MOD-122 M2 R1 L6: `v` cycles from Browse only, so the row's help names the key only there; an
/// open editor or the executor confirm keeps the rest of the help.
#[tokio::test]
async fn the_level_help_names_its_key_only_in_browse() {
    for key in ["t", "e", "w"] {
        let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
        assert_eq!(bench.key(&mut section, key), Handled::Consumed, "{key}");
        let frame = bench.render_section(&section, 100);
        let words = words(&frame);
        assert!(
            words.contains("applies to `htui worker` on this box"),
            "{key}: {frame}"
        );
        assert!(!words.contains("v cycles"), "{key}: {frame}");
    }
}

/// MOD-122 M2 D11: `v` over a write in flight sends nothing and says so in words.
#[tokio::test]
async fn v_while_a_save_is_in_flight_sends_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "v");
    only_level(&requests(&bench));
    assert_eq!(bench.key(&mut section, "v"), Handled::Consumed);

    assert!(requests(&bench).is_empty(), "the second `v` sends nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the worker level \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-122 M2 D11: with no box to act on (before the first read, over a refused read, over an
/// empty list) `v` passes and sends nothing.
#[tokio::test]
async fn v_passes_with_no_box_to_act_on() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "v"), Handled::Pass, "not read yet");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(
        bench.key(&mut section, "v"),
        Handled::Pass,
        "a refused read"
    );

    let mut empty = snap_of(MemStore::demo()).await;
    empty.boxes.clear();
    let (bench, mut section) = bench_with(&empty).await;
    assert_eq!(bench.key(&mut section, "v"), Handled::Pass, "an empty list");
    assert!(requests(&bench).is_empty());
}
