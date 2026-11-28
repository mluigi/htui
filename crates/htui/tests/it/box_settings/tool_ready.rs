//! The `tool_ready` topic of `box_settings`.

use super::*;

// -------------------------------------------------------------------------------------------
// MOD-128 M2 T5: the `ready` cell of the code tools list. The catalogue ties a row to its entry
// (`install` equals the row's seed key), so these cases name the bundled keys; the runner's own
// read is `htui-agent`'s and `agent_worker`'s.
// -------------------------------------------------------------------------------------------

/// One entry's status: `readiness`, `detail` beside it, nothing else worth a case here.
fn ready_status(key: &str, readiness: Readiness, detail: &str) -> EntryStatus {
    EntryStatus {
        key: key.to_owned(),
        readiness,
        installed: Some("1.0.0".to_owned()),
        path: Some(format!("/usr/local/bin/{key}")),
        daemon_version: None,
        llm: LlmSeen::NotProbed,
        detail: detail.to_owned(),
        read_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The reply a readiness read answers with.
fn ready_reply(rows: Vec<EntryStatus>) -> StoreReply {
    StoreReply::BundleReadiness(rows)
}

/// The readiness request's own name, the one a refusal of it carries.
fn ready_name() -> &'static str {
    StoreRequest::BundleReadiness { refresh: false }.name()
}

/// A section over the demo box with the bundled `gortex` and `graphify` probed and the latest
/// versions of those two and a made-up `faketool` (no catalogue entry installs it) read; the
/// readiness has not answered.
async fn ready_bench() -> (SectionBench, BoxesSection) {
    let snapshot = demo_with_tools(&[("gortex", "0.64.11"), ("graphify", "0.9.63")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("gortex", Ok("0.64.11")),
            latest("graphify", Ok("0.9.63")),
            latest("faketool", Ok("1.2.0")),
        ]),
    );
    let _ = bench.drained();
    (bench, section)
}

/// The three rows' readiness: `gortex` ready, `graphify` with its daemon-less probe saying
/// `not running` (a made-up stderr tail), and no row for `faketool`.
fn ready_rows() -> StoreReply {
    ready_reply(vec![
        ready_status("gortex", Readiness::Ready, ""),
        ready_status(
            "graphify",
            Readiness::NotRunning,
            "daemon not reachable: no socket",
        ),
    ])
}

/// The tools view's frame, at the width the other cases draw.
fn tools_frame(bench: &SectionBench, section: &BoxesSection) -> String {
    bench.render_section(section, 100)
}

/// T5: a row whose seed key some catalogue entry installs says that entry's state word in a
/// `ready` cell, and a row no entry installs says `-`.
#[tokio::test]
async fn a_tools_row_with_an_entry_shows_its_ready_word() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    let words = words(&frame);
    for expected in [
        "gortex 0.64.11 0.64.11 ready current",
        "graphify 0.9.63 0.9.63 not running current",
        "faketool \u{2014} 1.2.0 - not installed",
    ] {
        assert!(words.contains(expected), "`{expected}` in {frame}");
    }
}

/// T5: the cell is one more column: the existing three keep their cells and the state word is
/// unchanged, and `tool_summary`'s line over the same read says what it said before.
#[tokio::test]
async fn the_ready_cell_leaves_the_summary_and_the_state_word_alone() {
    let (bench, mut section) = ready_bench().await;
    let before = bench.render_section(&section, 100);
    bench.reply(&mut section, &ready_rows());

    let after = bench.render_section(&section, 100);
    assert_eq!(
        before, after,
        "the Browse detail does not change with the readiness answer"
    );
    assert!(
        words(&after).contains("code tools 2 of 3 installed \u{b7} c lists them"),
        "{after}"
    );

    // `c` lists the tools: on every row the state word (`current`, `not installed`) follows the
    // ready cell, the same one before the readiness answers and after.
    let (bench, mut section) = ready_bench().await;
    bench.key(&mut section, "c");
    let waiting = words(&tools_frame(&bench, &section));
    bench.reply(&mut section, &ready_rows());
    let answered = words(&tools_frame(&bench, &section));
    for (row, cell) in [
        ("gortex 0.64.11 0.64.11", "ready"),
        ("graphify 0.9.63 0.9.63", "not running"),
    ] {
        assert!(
            waiting.contains(&format!("{row} reading\u{2026} current")),
            "{row}: {waiting}"
        );
        assert!(
            answered.contains(&format!("{row} {cell} current")),
            "{row}: {answered}"
        );
    }
    for frame in [&waiting, &answered] {
        assert!(
            frame.contains("faketool \u{2014} 1.2.0 - not installed"),
            "{frame}"
        );
    }
}

/// T5: a state that is not `ready` puts its detail under the list when the cursor is on that row,
/// and only then.
#[tokio::test]
async fn a_row_that_is_not_ready_says_why_under_the_list_while_the_cursor_is_on_it() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        !words(&frame).contains("daemon not reachable"),
        "the cursor is on a ready row: {frame}"
    );

    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("not running: daemon not reachable: no socket"),
        "{frame}"
    );

    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        !words(&frame).contains("daemon not reachable"),
        "the cursor moved off it: {frame}"
    );
}

/// T5: a wrong surface says what was found and what the catalogue wants, which its state word
/// alone does not.
#[tokio::test]
async fn a_wrong_surface_row_says_found_and_want_under_the_list() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &ready_reply(vec![ready_status(
            "gortex",
            Readiness::WrongSurface {
                found: "0.63.0".to_owned(),
                want: ">=0.64.11, <0.65.0".to_owned(),
            },
            "",
        )]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 wrong surface current"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("wrong surface: found 0.63.0, want >=0.64.11, <0.65.0"),
        "{frame}"
    );
}

/// T5: an unknown state's reason is its detail, and a warming or not installed one has nothing
/// more to say than its word.
#[tokio::test]
async fn an_unknown_row_says_its_reason_and_a_warming_one_says_nothing_more() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status(
                "gortex",
                Readiness::Unknown {
                    why: "the status read ran past 5000 ms".to_owned(),
                },
                "the status read ran past 5000 ms",
            ),
            ready_status("graphify", Readiness::Warming, ""),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("unknown: the status read ran past 5000 ms"),
        "{frame}"
    );
    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("graphify 0.9.63 0.9.63 warming"),
        "{frame}"
    );
    assert!(!words(&frame).contains("warming:"), "{frame}");
    assert!(!words(&frame).contains("ran past"), "{frame}");
}

/// T5: before the readiness answers, a row with an entry says `reading…` and a row with none says
/// `-`; the answer replaces the first.
#[tokio::test]
async fn before_the_readiness_answers_a_row_with_an_entry_reads_reading() {
    let (bench, mut section) = ready_bench().await;
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    let words_before = words(&frame);
    for expected in [
        "gortex 0.64.11 0.64.11 reading\u{2026} current",
        "graphify 0.9.63 0.9.63 reading\u{2026} current",
        "faketool \u{2014} 1.2.0 - not installed",
    ] {
        assert!(words_before.contains(expected), "`{expected}` in {frame}");
    }

    bench.reply(&mut section, &ready_rows());
    let frame = tools_frame(&bench, &section);
    assert!(!frame.contains("reading\u{2026}"), "{frame}");
}

/// T5: a re-read in flight reads `reading…` over a row that already has an answer, until the next
/// one lands; a row with no entry still says `-`.
#[tokio::test]
async fn a_reread_in_flight_reads_reading_until_the_next_answer() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");
    let _ = bench.drained();

    bench.key(&mut section, "r");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 reading\u{2026}"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("faketool \u{2014} 1.2.0 - "),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status("gortex", Readiness::Warming, ""),
            ready_status("graphify", Readiness::Ready, ""),
        ]),
    );
    // The versions' own re-read is still out, and says so in the state cell beside it.
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 warming reading\u{2026}"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("graphify 0.9.63 0.9.63 ready reading\u{2026}"),
        "{frame}"
    );
}

/// T5: the readiness read refused is this section's to say, like the versions': the cell reads
/// `unavailable`, the reason is under the list on that row, and the shell keeps it off the status
/// line.
#[tokio::test]
async fn a_refused_readiness_read_is_absorbed_and_shown_in_the_cell() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "no agent runtime".to_owned(),
        },
    );
    bench.key(&mut section, "c");

    assert!(section.absorbs_failure(ready_name()));
    assert!(
        section.absorbs_failure("tool_versions"),
        "still the versions'"
    );
    assert!(!section.absorbs_failure("boxes"));
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 unavailable current"),
        "{frame}"
    );
    assert!(
        words(&frame).contains("unavailable: no agent runtime"),
        "{frame}"
    );
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("faketool \u{2014} 1.2.0 - not installed"),
        "{frame}"
    );
    assert!(
        !words(&frame).contains("unavailable: no agent runtime"),
        "a row with no entry has no readiness to refuse: {frame}"
    );
}

/// T5: a later answer replaces a refusal, and a refusal replaces an answer.
#[tokio::test]
async fn an_answer_replaces_a_refusal_and_a_refusal_an_answer() {
    let (bench, mut section) = ready_bench().await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "no agent runtime".to_owned(),
        },
    );
    bench.reply(&mut section, &ready_rows());
    bench.key(&mut section, "c");
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 ready"),
        "{frame}"
    );
    assert!(!frame.contains("unavailable"), "{frame}");

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: ready_name(),
            message: "the bundle readiness task panicked".to_owned(),
        },
    );
    let frame = tools_frame(&bench, &section);
    assert!(
        words(&frame).contains("gortex 0.64.11 0.64.11 unavailable"),
        "{frame}"
    );
}

/// T5: the cell is matched through the catalogue's `install`, not by name in the section: every
/// bundled entry that installs a key gives that key's row its status, and every key no entry
/// installs reads `-`.
#[tokio::test]
async fn every_bundled_install_key_gets_its_entrys_cell() {
    let catalogue = htui_core::model::bundle::bundled();
    let installs: Vec<(&String, &str)> = catalogue
        .entries
        .iter()
        .filter_map(|(key, entry)| entry.install.as_deref().map(|install| (key, install)))
        .collect();
    assert!(!installs.is_empty(), "the catalogue installs something");

    let snapshot = demo_with_tools(&[]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    let mut rows: Vec<ToolLatest> = installs
        .iter()
        .map(|(_, install)| latest(install, Ok("1.0.0")))
        .collect();
    rows.push(latest("faketool", Ok("1.0.0")));
    bench.reply(&mut section, &StoreReply::ToolVersions(rows));
    bench.reply(
        &mut section,
        &ready_reply(
            installs
                .iter()
                .map(|(key, _)| ready_status(key, Readiness::Warming, ""))
                .collect(),
        ),
    );
    bench.key(&mut section, "c");

    let frame = words(&tools_frame(&bench, &section));
    for (_, install) in &installs {
        assert!(
            frame.contains(&format!("{install} \u{2014} 1.0.0 warming not installed")),
            "`{install}` in {frame}"
        );
    }
    assert!(
        frame.contains("faketool \u{2014} 1.0.0 - not installed"),
        "{frame}"
    );
}

/// T5: a view of several rows, each state a reader can meet, as it is drawn: the ready cell is
/// the one new column, and a state that says more shows its line under the list.
#[tokio::test]
async fn the_ready_cell_in_the_tools_view_as_drawn() {
    let snapshot = demo_with_tools(&[
        ("gortex", "0.64.11"),
        ("graphify", "0.9.63"),
        ("headroom", "0.44.0"),
    ])
    .await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(
        &mut section,
        &StoreReply::ToolVersions(vec![
            latest("gortex", Ok("0.65.0")),
            latest("graphify", Ok("0.9.63")),
            latest("headroom", Ok("0.44.0")),
            latest("serena", Ok("1.0.0")),
            latest("faketool", Ok("1.2.0")),
        ]),
    );
    bench.reply(
        &mut section,
        &ready_reply(vec![
            ready_status(
                "gortex",
                Readiness::NotRunning,
                "daemon not reachable: no socket",
            ),
            ready_status("graphify", Readiness::Ready, ""),
            ready_status(
                "headroom",
                Readiness::WrongSurface {
                    found: "0.30.0".to_owned(),
                    want: ">=0.44.0".to_owned(),
                },
                "",
            ),
            ready_status("serena", Readiness::NotInstalled, ""),
        ]),
    );
    bench.key(&mut section, "c");

    let frame = tools_frame(&bench, &section);
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tools_view_ready", frame);
    });
}
