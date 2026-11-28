//! The `qdrant` topic of `settings`.

use super::*;

/// A Qdrant snapshot with the URL stored and no key.
fn qdrant_stored() -> QdrantSnapshot {
    QdrantSnapshot {
        url: UrlRowState::Set {
            url: htui_core::qdrant::QdrantUrl::parse("https://qdrant.example:6334")
                .expect("a valid URL"),
            token: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
        },
        url_override: None,
        key_state: QdrantState::NotStored,
        key_override: false,
        old_url: None,
    }
}

/// MOD-63: the hints advertise `r reload`, so `r` re-reads, and the unavailable state (whose only
/// hint is `r reload`) recovers through it without leaving the section.
#[tokio::test]
async fn qdrant_r_re_reads_and_recovers_the_unavailable_state() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "r"), Handled::Consumed);
    assert!(
        matches!(requests_of(&bench).as_slice(), [StoreRequest::QdrantInfo]),
        "one read from the browse state"
    );

    let mut section = QdrantSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "qdrant_info",
            message: "the keyring is locked".to_owned(),
        },
    );
    let _ = bench.drained();
    let rendered = render_section(&section, &bench.ctx());
    assert!(bench.key_hint(&section).contains("r reload"), "{rendered}");
    assert!(!bench.key_hint(&section).contains("e edit"), "{rendered}");

    assert_eq!(bench.key(&mut section, "r"), Handled::Consumed);
    assert!(
        matches!(requests_of(&bench).as_slice(), [StoreRequest::QdrantInfo]),
        "one read from the unavailable state"
    );
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        bench.key_hint(&section).contains("e edit"),
        "the fresh snapshot ends the outage: {rendered}"
    );
}

/// A write remembers its name until the reply, so its snapshot says what it did and its failure
/// lands on the section.
#[tokio::test]
async fn a_qdrant_write_says_what_it_did_or_why_it_failed() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(
        matches!(
            requests_of(&bench).as_slice(),
            [StoreRequest::ClearQdrantUrl { .. }]
        ),
        "y sends the clear"
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        bench
            .key_hint(&section)
            .contains("\u{b7} clearing the Qdrant URL for every box\u{2026}"),
        "{rendered}"
    );
    bench.reply(
        &mut section,
        &StoreReply::Qdrant(QdrantSnapshot {
            url: UrlRowState::NotSet,
            ..qdrant_stored()
        }),
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("the Qdrant URL is cleared for every box"),
        "{rendered}"
    );

    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "clear_qdrant_url",
            message: "the keyring refused the delete".to_owned(),
        },
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("the keyring refused the delete"),
        "{rendered}"
    );
    assert!(
        !bench.key_hint(&section).contains("clearing the Qdrant URL"),
        "{rendered}"
    );
}

/// One write at a time: while one is out, `e` and `c` are refused by name, and `r` is not refused
/// because it is how a lost reply recovers.
#[tokio::test]
async fn a_qdrant_write_in_flight_refuses_e_and_c_but_not_r() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    let _ = bench.drained();

    for chord in ["e", "c"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Consumed);
        assert!(requests_of(&bench).is_empty(), "`{chord}` sends nothing");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
        let rendered = render_section(&section, &bench.ctx());
        assert!(
            rendered.contains(
                "still clearing the Qdrant URL for every box \u{2014} wait for the store's answer"
            ),
            "`{chord}` is refused by name: {rendered}"
        );
    }

    assert_eq!(bench.key(&mut section, "r"), Handled::Consumed);
    assert!(
        matches!(requests_of(&bench).as_slice(), [StoreRequest::QdrantInfo]),
        "one read, with a write still out"
    );
}

/// MOD-10 M4 R1 L-5: Enter on an empty key field, or one holding only spaces, leaves the stored key
/// alone and says so, as the URL row does; removing the key stays on `c`, behind its question.
#[tokio::test]
async fn an_empty_qdrant_key_submit_sends_nothing() {
    let bench = SectionBench::new().await;
    for typed in ["", "   "] {
        let mut section = QdrantSection::new();
        bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
        let _ = bench.drained();

        bench.key(&mut section, "j");
        assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
        if !typed.is_empty() {
            assert_eq!(bench.paste(&mut section, typed), Handled::Consumed);
        }
        assert_eq!(bench.key(&mut section, "Enter"), Handled::Consumed);

        assert!(
            requests_of(&bench).is_empty(),
            "{typed:?} sends no key write"
        );
        assert!(!section.captures_input(), "{typed:?} closes the field");
        let rendered = render_section(&section, &bench.ctx());
        assert!(
            rendered.contains("nothing typed; the stored API key is unchanged"),
            "{typed:?}: {rendered}"
        );
    }
}

/// A reload sent just before a write lands first; it answers the reload, so the section never
/// says the settings were cleared before the clear has run, and the clear's refusal still lands.
#[tokio::test]
async fn a_qdrant_reload_just_before_a_write_is_not_taken_as_its_answer() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    bench.key(&mut section, "r");
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(
        matches!(
            requests_of(&bench).as_slice(),
            [
                StoreRequest::QdrantInfo,
                StoreRequest::ClearQdrantUrl { .. }
            ]
        ),
        "the read, then the clear"
    );

    // The read's pre-clear snapshot comes back first.
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        !rendered.contains("the Qdrant URL is cleared for every box"),
        "the read is not the clear's answer: {rendered}"
    );
    assert!(
        bench
            .key_hint(&section)
            .contains("\u{b7} clearing the Qdrant URL for every box\u{2026}"),
        "the clear is still out: {rendered}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "clear_qdrant_url",
            message: "the keyring refused the delete".to_owned(),
        },
    );
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        rendered.contains("the keyring refused the delete"),
        "the refusal lands on the section: {rendered}"
    );
    assert!(
        !rendered.contains("the Qdrant URL is cleared for every box"),
        "{rendered}"
    );
}

/// The backend a `--demo` shell (and the harness) runs on: `Memory`, which has no keyring.
fn qdrant_demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The demo answer to a Qdrant read: every row `NotApplicable`, no override and no old URL.
#[track_caller]
fn assert_qdrant_not_applicable(reply: StoreReply, path: &str) {
    match reply {
        StoreReply::Qdrant(snapshot) => {
            assert_eq!(snapshot.url, UrlRowState::NotApplicable, "{path}");
            assert_eq!(snapshot.key_state, QdrantState::NotApplicable, "{path}");
            assert_eq!(snapshot.url_override, None, "{path}");
            assert!(!snapshot.key_override, "{path}");
            assert_eq!(snapshot.old_url, None, "{path}");
        }
        other => panic!("{path}: expected a not-applicable Qdrant snapshot, got {other:?}"),
    }
}

/// A demo write's refusal: `Failed`, named by the request, saying a demo has no keyring.
#[track_caller]
fn assert_qdrant_demo_refusal(reply: StoreReply, name: &str, path: &str) {
    match reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, name, "{path}");
            assert_eq!(message, DEMO_SESSION, "{path}");
        }
        other => panic!("{path}: expected `{name}` refused, got {other:?}"),
    }
}

/// One request through a spawned store loop over the demo backend: the path `--demo` takes
/// (CLEAN-8 #9, blueprint A-2), where `serve` is the harness's.
async fn through_the_demo_loop(request: StoreRequest) -> StoreReply {
    let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = tokio::sync::mpsc::unbounded_channel();
    let worker = htui::store_worker::spawn(Started::detached(qdrant_demo()), req_rx, rep_tx);
    req_tx
        .send(RequestEnvelope {
            seq: 1,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), rep_rx.recv())
        .await
        .expect("the loop answers within five seconds")
        .expect("the loop answers");
    assert_eq!(envelope.seq, 1, "the answer goes to the request's address");
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    envelope.reply
}

/// CLEAN-8 #9: a demo session's Qdrant read consults no keyring, through `serve` (the harness)
/// and through the spawned loop (`--demo`) alike. Under a broken fake keyring (R1 L-2): a
/// regression that reads one is never the real OS keyring, and answers `Unreadable` instead of
/// `NotApplicable`.
#[tokio::test]
async fn qdrant_demo_reads_no_keyring() {
    let _keyring = htui_store::testkit::mock_keyring_broken().await;
    assert_qdrant_not_applicable(
        htui::store_worker::serve(&qdrant_demo(), &StoreRequest::QdrantInfo).await,
        "serve",
    );
    assert_qdrant_not_applicable(
        through_the_demo_loop(StoreRequest::QdrantInfo).await,
        "the spawned loop",
    );
}

/// CLEAN-8 #9, MOD-158 D9: a demo session refuses every Qdrant write, the URL row's, the key's
/// and the old URL's, before a keyring or a store is reached, with the Secrets section's sentence.
/// Under a broken fake keyring, as above: a regression that reaches it is refused with the
/// keyring's sentence, not the demo one.
#[tokio::test]
async fn qdrant_demo_refuses_every_write() {
    let _keyring = htui_store::testkit::mock_keyring_broken().await;
    let url = htui_core::qdrant::QdrantUrl::parse("https://q.example:6334").expect("valid");
    for request in [
        StoreRequest::SetQdrantUrl {
            url,
            expected: None,
        },
        StoreRequest::ClearQdrantUrl {
            expected: chrono::Utc::now(),
        },
        StoreRequest::SetQdrantApiKey(Redacted::new("qk-typed-123".to_owned())),
        StoreRequest::ClearQdrantApiKey,
        StoreRequest::AdoptOldQdrantUrl,
        StoreRequest::DiscardOldQdrantUrl,
    ] {
        let name = request.name();
        assert_qdrant_demo_refusal(
            htui::store_worker::serve(&qdrant_demo(), &request).await,
            name,
            "serve",
        );
    }
    assert_qdrant_demo_refusal(
        through_the_demo_loop(StoreRequest::ClearQdrantApiKey).await,
        "clear_qdrant_api_key",
        "the spawned loop",
    );
}

/// CLEAN-8 #9: a demo snapshot opens no editor, shows both rows as not applicable, refuses `e` and
/// `c` with the demo sentence and sends nothing, and `r` still re-reads.
#[tokio::test]
async fn qdrant_demo_section_offers_no_edit() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Qdrant(QdrantSnapshot::not_applicable()),
    );
    let _ = bench.drained();
    assert!(!section.captures_input(), "a demo snapshot opens no editor");
    let rendered = render_section(&section, &bench.ctx());
    assert!(rendered.contains("n/a in a demo session"), "{rendered}");

    for chord in ["e", "c"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Consumed);
        assert!(requests_of(&bench).is_empty(), "`{chord}` sends nothing");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
        let rendered = render_section(&section, &bench.ctx());
        assert!(
            rendered.contains(DEMO_SESSION),
            "`{chord}` is refused with the demo sentence: {rendered}"
        );
    }

    assert_eq!(bench.key(&mut section, "r"), Handled::Consumed);
    assert!(
        matches!(requests_of(&bench).as_slice(), [StoreRequest::QdrantInfo]),
        "`r` still re-reads in a demo"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-67 M3 L-A: Agents and Qdrant dispatch through their key stacks (D6, D14)
// -------------------------------------------------------------------------------------------

/// D14 pin (ANA-26 §2.6 defect 2), section level: the URL and key editors keep every key the
/// field passes on, except what the modal global layer admits (CONTROL, ALT, function keys).
/// `Tab` no longer leaves the field for the tab bar.
#[tokio::test]
async fn the_qdrant_editors_keep_tab_and_pass_only_ctrl_alt_and_function_keys() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    // The URL row, then the key row.
    for opening in [&["e"][..], &["j", "e"][..]] {
        for chord in opening {
            assert_eq!(bench.key(&mut section, chord), Handled::Consumed);
        }
        assert!(section.captures_input(), "{opening:?} opens an editor");
        for chord in ["tab", "backtab", "down", "up", "pageup"] {
            assert_eq!(
                bench.key(&mut section, chord),
                Handled::Consumed,
                "`{chord}` stays in the editor ({opening:?})"
            );
        }
        for chord in ["ctrl-c", "f1", "alt-x"] {
            assert_eq!(
                bench.key(&mut section, chord),
                Handled::Pass,
                "`{chord}` passes the modal global layer ({opening:?})"
            );
        }
        assert!(section.captures_input(), "the editor is still open");
        assert!(requests_of(&bench).is_empty());
        assert_eq!(bench.key(&mut section, "Esc"), Handled::Consumed);
        assert!(!section.captures_input(), "`Esc` is the field's cancel");
    }
}

/// D14 pin, App level: `Tab` and `Shift+Tab` in a Qdrant editor keep the Settings tab and the open
/// field (today the field passed them, and the shell switched tabs). Offline the URL row cannot be
/// read (MOD-158 D9), so the case opens the key editor, which works offline (blueprint P-18).
#[tokio::test]
async fn tab_in_the_qdrant_editor_keeps_the_settings_tab() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(
        root.path(),
        "qdrant-tab",
        htui_store::PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache: cache.clone(),
        since: Some(chrono::Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        QdrantSection::new(),
    )])))
    .with_tab(Box::new(htui::ui::tabs::BacklogTab::new()));
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(SettingsTab::ID));
    let frame = harness.render();
    assert!(
        frame.contains("cannot be read while Postgres is offline"),
        "the URL row offline opens nothing: {frame}"
    );
    // Blueprint P-13: the harness reads no `HTUI_QDRANT_*` from this process, so the frame is
    // the same in a sandbox that sets them and on the host.
    assert!(
        !frame.contains("HTUI_QDRANT_URL") && !frame.contains("HTUI_QDRANT_API_KEY"),
        "no override from the test process: {frame}"
    );
    harness.key("j");
    harness.key("e");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        editing_the_qdrant_key(&frame),
        "the key editor is open: {frame}"
    );

    for chord in ["tab", "backtab"] {
        harness.key(chord);
        harness.drive_to_end().await;
        assert_eq!(
            harness.app().tabs.active_id(),
            Some(SettingsTab::ID),
            "`{chord}` keeps the Settings tab"
        );
        let frame = harness.render();
        assert!(
            editing_the_qdrant_key(&frame),
            "`{chord}` keeps the editor: {frame}"
        );
    }

    cache.close().await;
    drop(root);
}

/// Blueprint P-13: a harness over a real backend serves the Qdrant read under the overrides it
/// was handed, never this process's, so a test that needs an override says so.
#[tokio::test]
async fn an_offline_harness_shows_the_overrides_it_was_handed() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(
        root.path(),
        "qdrant-env",
        htui_store::PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache: cache.clone(),
        since: Some(chrono::Utc::now()),
    })
    .with_qdrant_env(htui_store::secret::QdrantEnv::new(
        Some("http://env.example:6334".to_owned()),
        Some("KEY-SENTINEL".to_owned()),
    ))
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        QdrantSection::new(),
    )])));
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("HTUI_QDRANT_URL=http://env.example:6334"),
        "the URL override handed in: {frame}"
    );
    harness.key("j");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("HTUI_QDRANT_API_KEY is in force"),
        "the key override handed in: {frame}"
    );
    assert!(
        !frame.contains("KEY-SENTINEL"),
        "the key is never shown: {frame}"
    );

    cache.close().await;
    drop(root);
}

/// D14 pin (defect 1, L-A's case): Qdrant's browse arms compare whole chords, so `ctrl-e`
/// opens no editor and `ctrl-r` re-reads nothing; both reach the shell.
#[tokio::test]
async fn ctrl_e_and_ctrl_r_in_qdrant_browse_do_nothing() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    for chord in ["ctrl-e", "ctrl-r", "ctrl-c", "ctrl-j"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
        assert!(!section.captures_input(), "`{chord}` opens nothing");
        assert!(requests_of(&bench).is_empty(), "`{chord}` asks nothing");
    }
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        editing_the_qdrant_url(&rendered),
        "`ctrl-j` did not move the cursor, so `e` edits the URL row: {rendered}"
    );
}

/// Whether `frame` shows the Qdrant URL editor: its focused `new URL` row (RV2 L6). `Qdrant URL`
/// alone also matches the guides and refusals (`no Qdrant URL is stored`), editor or not.
fn editing_the_qdrant_url(frame: &str) -> bool {
    frame.contains("\u{258c}new URL")
}

/// Whether `frame` shows the Qdrant key editor: its focused `new key` row.
fn editing_the_qdrant_key(frame: &str) -> bool {
    frame.contains("\u{258c}new key")
}

/// The clear question answers `y` and `n`/`Esc`, swallows the rest, and passes what the modal
/// global layer admits; its hint lists both cancel chords (D9: `n/Esc cancel`).
#[tokio::test]
async fn the_qdrant_clear_question_answers_y_and_n_and_passes_ctrl() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    assert_eq!(bench.key(&mut section, "c"), Handled::Consumed);
    let rendered = render_section(&section, &bench.ctx());
    assert!(
        bench
            .key_hint(&section)
            .contains("y confirm \u{b7} n/Esc cancel"),
        "{rendered}"
    );
    for chord in ["j", "q", "tab", "?"] {
        assert_eq!(
            bench.key(&mut section, chord),
            Handled::Consumed,
            "`{chord}`"
        );
    }
    for chord in ["ctrl-y", "ctrl-c", "f1", "alt-y"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "`{chord}`");
    }
    assert!(requests_of(&bench).is_empty(), "nothing answered yes");
    assert!(section.captures_input(), "the question is still up");

    assert_eq!(bench.key(&mut section, "Esc"), Handled::Consumed);
    assert!(!section.captures_input(), "`Esc` cancels");
    assert_eq!(bench.key(&mut section, "c"), Handled::Consumed);
    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    assert!(
        matches!(
            requests_of(&bench).as_slice(),
            [StoreRequest::ClearQdrantUrl { .. }]
        ),
        "`y` clears"
    );
}
