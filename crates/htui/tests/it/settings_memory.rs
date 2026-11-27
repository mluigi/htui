//! Settings › Hierarchy › Memory (MOD-163 M3, D20-D22): a project's memory pane, opened from its
//! row, driven through a [`SectionBench`] with replies built from fixed-timestamp entries (a
//! `MemStore` stamps real time), and once end to end through a [`Harness`] over the worker.
#![cfg(feature = "testkit")]

use chrono::{DateTime, TimeZone as _, Utc};
use htui::app::Action;
use htui::keys::{load_str, views};
use htui::memory::{
    MemoryDetail, MemoryWrite, PIN_NO_HEAD, PIN_NOT_CHECKED_OUT, PIN_PATH_GONE, PIN_REPO_GONE,
    PinMove, READ_NAME,
};
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::tabs::settings::hierarchy::PICK_A_PROJECT;
use htui::ui::tabs::settings::memory::{
    CLASH_QUESTION, CLASH_QUESTION_AMEND, CLOSED_ELSEWHERE, MEMORY_NEEDS_THE_DATABASE,
    RUN_ENTRY_FACTS, UNAVAILABLE, UNCHANGED,
};
use htui::ui::tabs::settings::memory_detail::{NEAREST_LABEL, NOT_CHECKED};
use htui::ui::tabs::settings::{AgentsSection, HierarchySection, SettingsSection, SettingsTab};
use htui_core::fixtures::ids;
use htui_core::model::{
    MEMORY_PIN_PATHS_MAX, MEMORY_STAMPS_MAX, MemoryBaseline, MemoryCitation, MemoryEntry,
    MemoryEntryId, MemoryEvidence, MemoryKind, MemoryNeighbour, MemoryPin, MemoryRevision,
    MemoryShowing, MemorySource, MemoryState, MemorySuspicion, MemoryUsage, ProjectId,
    RequirementStamp, RunProvenance, RunStatus, SuspectReason,
};
use htui_core::store::{MemStore, ReadStore as _};
use htui_store::Backend;
use uuid::Uuid;

/// A fixed instant in November 2026.
fn at(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

/// One entry of the demo `vulkan-tutorials` project with a fixed id and fixed timestamps.
fn entry(
    n: u128,
    kind: MemoryKind,
    subject: &str,
    body: &str,
    state: MemoryState,
    version: i32,
    day: u32,
) -> MemoryEntry {
    MemoryEntry {
        id: MemoryEntryId::from_uuid(Uuid::from_u128(n)),
        project_id: ids::PROJECT_VULKAN,
        kind,
        subject: subject.to_owned(),
        body: body.to_owned(),
        state,
        version,
        confirmed_at: at(day),
        superseded_by: None,
        created_by: ids::USER,
        created_at: at(1),
        updated_at: at(day),
        source: MemorySource::Person,
        provenance: None,
        evidence: None,
        usage: MemoryUsage::default(),
        freshness: htui_core::model::MemoryFreshness::default(),
    }
}

/// The live list, newest first: an active gotcha at version 2 a person trusted, an active
/// decision, and a fact the sweep doubted on the 4th for its pin, with a turn's note.
fn live() -> Vec<MemoryEntry> {
    let mut rows = vec![
        entry(
            1,
            MemoryKind::Gotcha,
            "Build cache",
            "Clear target/ when the sqlx offline data goes stale.",
            MemoryState::Active,
            2,
            7,
        ),
        entry(
            2,
            MemoryKind::Decision,
            "Error crates",
            "Library crates use thiserror; binaries use anyhow.",
            MemoryState::Active,
            1,
            5,
        ),
        entry(
            3,
            MemoryKind::Fact,
            "Shader dir",
            "Shaders live under assets/shaders.",
            MemoryState::Suspect,
            1,
            3,
        ),
    ];
    rows[0].freshness.trusted = true;
    rows[2].freshness.suspect = Some(MemorySuspicion {
        reason: SuspectReason::Pin,
        since: at(4),
    });
    rows[2].freshness.suspect_note = Some("the shaders moved but the rule holds".to_owned());
    rows
}

/// Every state: the live list plus a retired and a superseded entry.
fn every() -> Vec<MemoryEntry> {
    let mut all = live();
    all.push(entry(
        4,
        MemoryKind::Lesson,
        "Flaky test",
        "The swapchain test needs a display.",
        MemoryState::Retired,
        2,
        2,
    ));
    all.push(entry(
        5,
        MemoryKind::Fact,
        "Old shader dir",
        "Shaders lived under res/.",
        MemoryState::Superseded,
        2,
        1,
    ));
    all
}

/// A bench whose Hierarchy section holds the demo tree, the cursor on `vulkan-tutorials`, its
/// memory pane open and answered with `entries`.
async fn opened(entries: Option<Vec<MemoryEntry>>) -> (SectionBench, HierarchySection) {
    answered(&StoreReply::Memory {
        project: ids::PROJECT_VULKAN,
        entries,
    })
    .await
}

/// The demo tree's reply to `Hierarchy(WORKSPACE_GRAPHICS)`.
async fn demo_tree() -> StoreReply {
    serve(
        &Backend::memory(MemStore::demo()),
        &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS),
    )
    .await
}

/// As [`opened`], the pane's read answered with `first`.
async fn answered(first: &StoreReply) -> (SectionBench, HierarchySection) {
    let bench = SectionBench::new().await;
    let mut section = HierarchySection::new().with_home(Some("/home/x"));
    bench.reply(&mut section, &demo_tree().await);
    bench.key(&mut section, "j");
    bench.key(&mut section, "m");
    let _ = bench.drained();
    bench.reply(&mut section, first);
    (bench, section)
}

/// Types `text` one key at a time.
fn type_text(bench: &SectionBench, section: &mut HierarchySection, text: &str) {
    for c in text.chars() {
        let chord = if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        bench.key(section, &chord);
    }
}

/// Feeds each chord in turn.
fn keys(bench: &SectionBench, section: &mut HierarchySection, chords: &[&str]) {
    for chord in chords {
        bench.key(section, chord);
    }
}

/// The store requests the section emitted since the last drain.
fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// The section at 100x30 with its hint row under it, as text.
fn frame(bench: &SectionBench, section: &HierarchySection) -> String {
    format!(
        "{}\n{}",
        bench.render_section(section, 100),
        bench.key_hint(section)
    )
}

/// Whether the frame holds `sentence`, wrapped or not.
fn shows(frame: &str, sentence: &str) -> bool {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat(frame).contains(&flat(sentence))
}

/// `n`, a subject, `Enter`, a body, `Ctrl+S`: a new entry's write.
fn create(bench: &SectionBench, section: &mut HierarchySection, subject: &str, body: &str) {
    bench.key(section, "n");
    type_text(bench, section, subject);
    bench.key(section, "enter");
    type_text(bench, section, body);
    bench.key(section, "ctrl-s");
}

#[tokio::test]
async fn m_on_a_project_row_opens_the_pane_and_reads_its_live_entries() {
    let bench = SectionBench::new().await;
    let mut section = HierarchySection::new().with_home(Some("/home/x"));
    let tree = serve(
        &Backend::memory(MemStore::demo()),
        &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS),
    )
    .await;
    bench.reply(&mut section, &tree);
    bench.key(&mut section, "j");
    let _ = bench.drained();

    bench.key(&mut section, "m");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryEntries {
                project,
                all: false
            }] if *project == ids::PROJECT_VULKAN
        ),
        "{sent:?}"
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert!(section.captures_input(), "sections do not cycle over it");
    // Re-activation reads the pane's list again beside the tree.
    let wanted = section.wants_requests(&htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    });
    assert!(
        wanted
            .iter()
            .any(|request| matches!(request, StoreRequest::MemoryEntries { .. })),
        "{wanted:?}"
    );
}

/// `m` on the row `down` steps below the workspace row of `tree`, the cursor row naming `name`: no
/// request, the tree keeps the keys, and the notice says to pick a project.
async fn m_refuses_off_a_project_row(tree: &StoreReply, down: usize, name: &str) {
    let bench = SectionBench::new().await;
    let mut section = HierarchySection::new().with_home(Some("/home/x"));
    bench.reply(&mut section, tree);
    for _ in 0..down {
        bench.key(&mut section, "j");
    }
    let _ = bench.drained();
    let before = frame(&bench, &section);
    assert!(
        before
            .lines()
            .any(|line| line.contains('\u{258c}') && line.contains(name)),
        "the cursor is on {name}: {before}"
    );

    bench.key(&mut section, "m");

    let sent = requests(&bench);
    assert!(sent.is_empty(), "{name}: {sent:?}");
    assert_eq!(section.key_stack(), Some(views::HIERARCHY_BROWSE), "{name}");
    assert!(
        shows(&frame(&bench, &section), PICK_A_PROJECT),
        "{name}: {}",
        frame(&bench, &section)
    );
}

#[tokio::test]
async fn m_on_the_workspace_or_a_repo_row_says_pick_a_project() {
    let backend = Backend::memory(MemStore::demo());
    let tree = serve(&backend, &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS)).await;
    m_refuses_off_a_project_row(&tree, 0, "Graphics (graphics)").await;

    // The demo seeds no repo: one under `vulkan-tutorials` puts a repo row below the project's.
    let tree = serve(
        &backend,
        &StoreRequest::CreateRepo {
            project: ids::PROJECT_VULKAN,
            name: "core".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        },
    )
    .await;
    m_refuses_off_a_project_row(&tree, 2, "core").await;
}

#[tokio::test]
async fn the_list_shows_kind_subject_state_source_and_date() {
    let (bench, section) = opened(Some(live())).await;
    insta::assert_snapshot!("list", frame(&bench, &section));
}

/// `e` as a run's capture step wrote it (MOD-164): `source` run, provenance present.
fn by_run(mut e: MemoryEntry) -> MemoryEntry {
    e.source = MemorySource::Run;
    e.provenance = Some(RunProvenance::default());
    e
}

#[tokio::test]
async fn the_source_column_names_a_person_or_a_run() {
    let mut entries = live();
    entries[1] = by_run(entries[1].clone());
    entries[2] = by_run(entries[2].clone());
    let (bench, section) = opened(Some(entries)).await;
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("active                person  2026-11-07  trusted"),
        "a person's entry says person after its state: {shown}"
    );
    let run_row = shown
        .lines()
        .find(|line| line.contains("Error crates"))
        .unwrap_or_default();
    assert!(
        run_row
            .trim_end()
            .ends_with("active                run     2026-11-05"),
        "a run's entry says run after its state, and an untrusted one no mark: {shown}"
    );
    insta::assert_snapshot!("source", shown);
}

#[tokio::test]
async fn a_toggles_every_state_and_rereads() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "a");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryEntries {
                project,
                all: true
            }] if *project == ids::PROJECT_VULKAN
        ),
        "{sent:?}"
    );
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: ids::PROJECT_VULKAN,
            entries: Some(every()),
        },
    );
    insta::assert_snapshot!("all", frame(&bench, &section));
}

#[tokio::test]
async fn n_form_enter_body_ctrl_s_creates() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "n");
    assert_eq!(section.key_stack(), Some(views::MEMORY_EDIT));
    type_text(&bench, &mut section, "Vulkan SDK");
    bench.key(&mut section, "enter");
    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY));
    type_text(&bench, &mut section, "Install 1.4 or later.");
    bench.key(&mut section, "ctrl-s");

    let sent = requests(&bench);
    match sent.as_slice() {
        [
            StoreRequest::CreateMemoryEntry {
                project,
                all,
                kind,
                subject,
                body,
            },
        ] => {
            assert_eq!(*project, ids::PROJECT_VULKAN);
            assert!(!all);
            assert_eq!(*kind, MemoryKind::Fact);
            assert_eq!(subject.as_str(), "Vulkan SDK");
            assert_eq!(body.as_str(), "Install 1.4 or later.");
        }
        other => panic!("one create, not {other:?}"),
    }
}

#[tokio::test]
async fn the_kind_choice_cycles_the_four_kinds() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "n");
    bench.key(&mut section, "tab");
    for (chord, shown) in [
        ("right", "decision"),
        ("l", "gotcha"),
        ("right", "lesson"),
        ("right", "fact"),
        ("left", "lesson"),
    ] {
        bench.key(&mut section, chord);
        assert!(
            frame(&bench, &section).contains(shown),
            "{chord} shows {shown}"
        );
    }
    bench.key(&mut section, "tab");
    type_text(&bench, &mut section, "Lesson one");
    bench.key(&mut section, "enter");
    type_text(&bench, &mut section, "Learned.");
    bench.key(&mut section, "ctrl-s");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::CreateMemoryEntry {
                kind: MemoryKind::Lesson,
                ..
            }]
        ),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_scrub_refusal_stays_in_the_form_and_sends_nothing() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "n");
    type_text(&bench, &mut section, "key sk-ant-api03-do-not-print-me");
    bench.key(&mut section, "enter");

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_EDIT));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "anthropic_api_key"), "{shown}");

    // A body refusal stays in the body editor, nothing sent.
    let (bench, mut section) = opened(Some(live())).await;
    create(
        &bench,
        &mut section,
        "Keys",
        "key sk-ant-api03-do-not-print-me",
    );
    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY));
    assert!(shows(&frame(&bench, &section), "anthropic_api_key"));
}

#[tokio::test]
async fn e_then_ctrl_s_amends_with_the_token() {
    let (bench, mut section) = opened(Some(live())).await;

    keys(&bench, &mut section, &["e", "enter"]);
    type_text(&bench, &mut section, " Twice.");
    bench.key(&mut section, "ctrl-s");

    let sent = requests(&bench);
    match sent.as_slice() {
        [
            StoreRequest::AmendMemoryEntry {
                project,
                id,
                expected,
                kind,
                subject,
                body,
                ..
            },
        ] => {
            assert_eq!(*project, ids::PROJECT_VULKAN);
            assert_eq!(*id, live()[0].id);
            assert_eq!(*expected, 2);
            assert_eq!(*kind, MemoryKind::Gotcha);
            assert_eq!(subject.as_str(), "Build cache");
            assert_eq!(
                body.as_str(),
                "Clear target/ when the sqlx offline data goes stale. Twice."
            );
        }
        other => panic!("one amend, not {other:?}"),
    }
}

#[tokio::test]
async fn an_unchanged_amend_writes_nothing() {
    let (bench, mut section) = opened(Some(live())).await;

    keys(&bench, &mut section, &["e", "enter", "ctrl-s"]);

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert!(shows(&frame(&bench, &section), UNCHANGED));
}

#[tokio::test]
async fn a_stale_reply_keeps_the_text_and_moves_the_token() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["e", "enter"]);
    type_text(&bench, &mut section, " Mine.");
    bench.key(&mut section, "ctrl-s");
    let _ = bench.drained();

    let mut head = live()[0].clone();
    head.version = 3;
    head.body = "Theirs.".to_owned();
    let mut fresh = live();
    fresh[0] = head.clone();
    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(head),
            entries: fresh,
        },
    );

    let shown = frame(&bench, &section);
    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY));
    assert!(
        shows(&shown, "goes stale. Mine."),
        "the text is kept: {shown}"
    );
    assert!(shows(&shown, "changed elsewhere"), "{shown}");
    bench.key(&mut section, "ctrl-s");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::AmendMemoryEntry { expected: 3, .. }]
        ),
        "{sent:?}"
    );
}

#[tokio::test]
async fn d_asks_then_retires() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "j");

    bench.key(&mut section, "d");

    assert_eq!(bench.key_hint(&section), "y retire \u{b7} n/Esc stop");
    assert!(shows(&frame(&bench, &section), "retire `Error crates`?"));
    assert!(requests(&bench).is_empty(), "nothing before the answer");
    bench.key(&mut section, "y");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::RetireMemoryEntry { id, expected: 1, .. }] if *id == live()[1].id
        ),
        "{sent:?}"
    );

    let fresh: Vec<MemoryEntry> = live()
        .into_iter()
        .filter(|row| row.id != live()[1].id)
        .collect();
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Retired { id: live()[1].id },
            entries: Ok(fresh),
        },
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert!(shows(&frame(&bench, &section), "retired `Error crates`"));
}

/// A new entry on a taken subject, answered with the holder.
async fn clashed() -> (SectionBench, HierarchySection) {
    let (bench, mut section) = opened(Some(live())).await;
    create(&bench, &mut section, "build cache", "Mine.");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::MemorySubjectTaken {
            project: ids::PROJECT_VULKAN,
            existing: Box::new(live()[0].clone()),
        },
    );
    (bench, section)
}

#[tokio::test]
async fn a_clash_asks_and_e_opens_the_existing_entry() {
    let (bench, mut section) = clashed().await;

    let shown = frame(&bench, &section);
    assert!(shows(&shown, CLASH_QUESTION), "{shown}");
    assert!(shows(&shown, "Build cache"), "{shown}");
    assert_eq!(
        bench.key_hint(&section),
        "e edit it \u{b7} r replace it \u{b7} Esc back"
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_CLASH));

    bench.key(&mut section, "e");

    assert_eq!(section.key_stack(), Some(views::MEMORY_EDIT));
    assert!(shows(&frame(&bench, &section), "edit `Build cache`"));
    keys(&bench, &mut section, &["enter", "ctrl-s"]);
    assert!(requests(&bench).is_empty(), "the holder, unchanged");
}

#[tokio::test]
async fn a_clash_and_r_supersedes_the_existing_entry() {
    let (bench, mut section) = clashed().await;

    bench.key(&mut section, "r");

    let sent = requests(&bench);
    match sent.as_slice() {
        [
            StoreRequest::SupersedeMemoryEntry {
                old,
                expected,
                kind,
                subject,
                body,
                ..
            },
        ] => {
            assert_eq!(*old, live()[0].id);
            assert_eq!(*expected, 2);
            assert_eq!(*kind, MemoryKind::Fact);
            assert_eq!(subject.as_str(), "build cache");
            assert_eq!(body.as_str(), "Mine.");
        }
        other => panic!("one supersede, not {other:?}"),
    }
}

/// `Esc` over the question goes back to the body, the draft kept.
#[tokio::test]
async fn esc_over_a_clash_goes_back_to_the_body() {
    let (bench, mut section) = clashed().await;

    bench.key(&mut section, "esc");

    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY));
    assert!(shows(&frame(&bench, &section), "Mine."));
}

/// MOD-163 O-1: an amend's clash offers only "edit it": no replace hint, and `r` sends nothing.
#[tokio::test]
async fn an_amend_clash_offers_only_edit() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["j", "e"]);
    for _ in 0.."Error crates".len() {
        bench.key(&mut section, "backspace");
    }
    type_text(&bench, &mut section, "Build cache");
    keys(&bench, &mut section, &["enter", "ctrl-s"]);
    let sent = requests(&bench);
    assert!(
        matches!(sent.as_slice(), [StoreRequest::AmendMemoryEntry { .. }]),
        "{sent:?}"
    );
    bench.reply(
        &mut section,
        &StoreReply::MemorySubjectTaken {
            project: ids::PROJECT_VULKAN,
            existing: Box::new(live()[0].clone()),
        },
    );

    let shown = frame(&bench, &section);
    assert!(shows(&shown, CLASH_QUESTION_AMEND), "{shown}");
    assert!(!shows(&shown, CLASH_QUESTION), "{shown}");
    assert!(!bench.key_hint(&section).contains("replace"));
    assert_eq!(bench.key_hint(&section), "e edit it \u{b7} Esc back");
    assert_eq!(section.key_stack(), Some(views::MEMORY_CLASH_AMEND));

    bench.key(&mut section, "r");
    assert!(requests(&bench).is_empty(), "no supersede for an amend");
    assert_eq!(section.key_stack(), Some(views::MEMORY_CLASH_AMEND));

    bench.key(&mut section, "e");
    assert_eq!(section.key_stack(), Some(views::MEMORY_EDIT));
    assert!(shows(&frame(&bench, &section), "edit `Build cache`"));
}

#[tokio::test]
async fn none_shows_memory_needs_the_database_and_refuses_writes() {
    let (bench, mut section) = opened(None).await;

    assert!(shows(&frame(&bench, &section), MEMORY_NEEDS_THE_DATABASE));
    for chord in ["n", "e", "b", "d"] {
        bench.key(&mut section, chord);
        assert!(requests(&bench).is_empty(), "{chord} sends nothing");
        assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE), "{chord}");
    }
    assert!(shows(&frame(&bench, &section), MEMORY_NEEDS_THE_DATABASE));
}

#[tokio::test]
async fn esc_closes_the_pane_back_to_the_tree() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "esc");

    assert_eq!(section.key_stack(), Some(views::HIERARCHY_BROWSE));
    assert!(!section.captures_input());
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "vulkan-tutorials"), "{shown}");
    assert!(!shows(&shown, "Build cache"), "{shown}");
}

#[tokio::test]
async fn the_pane_hints_read_from_the_keys_in_force() {
    let keys_in_force =
        load_str("version = 2\n[settings.memory]\nall = [\"x\"]\n").expect("the file loads");
    let bench = SectionBench::new().await.with_keys(keys_in_force);
    let mut section = HierarchySection::new().with_home(Some("/home/x"));
    let tree = serve(
        &Backend::memory(MemStore::demo()),
        &StoreRequest::Hierarchy(ids::WORKSPACE_GRAPHICS),
    )
    .await;
    bench.reply(&mut section, &tree);
    keys(&bench, &mut section, &["j", "m"]);
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: ids::PROJECT_VULKAN,
            entries: Some(live()),
        },
    );
    let _ = bench.drained();

    let hint = bench.key_hint(&section);
    assert!(hint.contains("x all"), "{hint}");
    assert!(!hint.contains("a all"), "{hint}");
    bench.key(&mut section, "x");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryEntries { all: true, .. }]
        ),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_reply_for_another_project_is_ignored() {
    let (bench, mut section) = opened(Some(live())).await;
    let before = frame(&bench, &section);

    let other = ProjectId::default();
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: other,
            entries: Some(Vec::new()),
        },
    );
    bench.reply(
        &mut section,
        &StoreReply::MemorySubjectTaken {
            project: other,
            existing: Box::new(live()[1].clone()),
        },
    );

    assert_eq!(frame(&bench, &section), before);
}

#[tokio::test]
async fn an_end_to_end_create_lands_through_the_worker() {
    let store = MemStore::demo();
    let mut harness =
        Harness::over(store.clone()).with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(AgentsSection::new()),
            Box::new(HierarchySection::new()),
        ])));
    harness.settle().await;
    harness.key("l");
    harness.settle().await;
    harness.key("j");
    harness.key("m");
    harness.settle().await;
    harness.key("n");
    for c in "Shaders".chars() {
        harness.key(&c.to_string());
    }
    harness.key("enter");
    for c in "Under assets.".chars() {
        harness.key(&if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        });
    }
    harness.key("ctrl-s");
    harness.settle().await;

    let rows = store
        .memory_entries(ids::PROJECT_VULKAN, None)
        .await
        .expect("the memory store never fails")
        .expect("the memory store holds memory");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].subject, "Shaders");
    assert_eq!(rows[0].body, "Under assets.");
    assert_eq!(rows[0].kind, MemoryKind::Fact);
    assert_eq!(harness.app().status, None, "nothing failed");
    assert!(harness.render().contains("saved `Shaders`"));
}

/// T4 verify finding (repair by the main thread): a re-read that answers offline while the retire
/// question or a new entry's clash question is open refuses `y` and `r` in place, as every other
/// write key does (blueprint §T4.4: "Writes are refused in place, nothing sent").
#[tokio::test]
async fn retire_and_replace_are_refused_in_place_once_the_reread_answers_offline() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["j", "d"]);
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: ids::PROJECT_VULKAN,
            entries: None,
        },
    );
    bench.key(&mut section, "y");
    assert!(requests(&bench).is_empty(), "y sends nothing offline");
    assert!(shows(&frame(&bench, &section), MEMORY_NEEDS_THE_DATABASE));

    let (bench, mut section) = clashed().await;
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: ids::PROJECT_VULKAN,
            entries: None,
        },
    );
    bench.key(&mut section, "r");
    assert!(requests(&bench).is_empty(), "r sends nothing offline");
    assert!(shows(&frame(&bench, &section), MEMORY_NEEDS_THE_DATABASE));
}

/// The list row drawn under the cursor (`▌`).
fn cursor_row(frame: &str) -> &str {
    frame
        .lines()
        .find(|line| line.starts_with('\u{258c}'))
        .unwrap_or_default()
}

/// How many times the frame holds `sentence`, wrapped or not.
fn count(frame: &str, sentence: &str) -> usize {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat(frame).matches(&flat(sentence)).count()
}

/// Review R4-1: a stale holder whose subject no longer folds to the draft's has freed it. The
/// question ends, the draft goes back to its editor, and `Ctrl+S` there creates.
#[tokio::test]
async fn a_clash_whose_holder_was_renamed_frees_the_subject() {
    let (bench, mut section) = clashed().await;
    bench.key(&mut section, "r");
    let _ = bench.drained();

    let mut head = live()[0].clone();
    head.subject = "Old build cache".to_owned();
    head.version = 3;
    let mut fresh = live();
    fresh[0] = head.clone();
    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(head),
            entries: fresh,
        },
    );

    let shown = frame(&bench, &section);
    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY), "{shown}");
    assert!(shows(&shown, "Mine."), "the draft is kept: {shown}");
    assert!(shows(&shown, "the subject is free now"), "{shown}");
    assert!(shows(&shown, "Ctrl+s saves"), "{shown}");
    bench.key(&mut section, "r");
    assert!(
        requests(&bench).is_empty(),
        "r types; it supersedes nothing"
    );
    bench.key(&mut section, "ctrl-s");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::CreateMemoryEntry { subject, .. }] if subject.as_str() == "build cache"
        ),
        "{sent:?}"
    );
}

/// A clash answered again while its question is open names the new holder.
#[tokio::test]
async fn a_second_clash_names_the_new_holder() {
    let (bench, mut section) = clashed().await;
    bench.key(&mut section, "r");
    let _ = bench.drained();
    let mut holder = live()[0].clone();
    holder.id = MemoryEntryId::from_uuid(Uuid::from_u128(9));
    holder.version = 5;
    bench.reply(
        &mut section,
        &StoreReply::MemorySubjectTaken {
            project: ids::PROJECT_VULKAN,
            existing: Box::new(holder.clone()),
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_CLASH));
    bench.key(&mut section, "r");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::SupersedeMemoryEntry { old, expected: 5, .. }] if *old == holder.id
        ),
        "{sent:?}"
    );
}

/// Review R4-2 and R4-3: a stale retire whose entry moved to another row follows it there, and
/// the question still names it; `y` retires it under the head's version.
#[tokio::test]
async fn a_stale_retire_follows_its_entry_to_its_new_row() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["j", "j", "d", "y"]);
    let _ = bench.drained();

    let mut head = live()[2].clone();
    head.version = 2;
    head.updated_at = at(9);
    let fresh = vec![head.clone(), live()[0].clone(), live()[1].clone()];
    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(head.clone()),
            entries: fresh,
        },
    );

    let shown = frame(&bench, &section);
    assert!(cursor_row(&shown).contains("Shader dir"), "{shown}");
    assert!(shows(&shown, "retire `Shader dir`?"), "{shown}");
    assert!(shows(&shown, "changed elsewhere"), "{shown}");
    bench.key(&mut section, "y");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::RetireMemoryEntry { id, expected: 2, .. }] if *id == head.id
        ),
        "{sent:?}"
    );
}

/// Review R4-2: a re-read keeps the cursor on the entry it was on, wherever that entry now is.
#[tokio::test]
async fn an_all_toggle_reread_keeps_the_highlighted_entry() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "a");
    let mut retired = every()[3].clone();
    retired.updated_at = at(9);
    let mut all = vec![retired];
    all.extend(live());
    bench.reply(
        &mut section,
        &StoreReply::Memory {
            project: ids::PROJECT_VULKAN,
            entries: Some(all),
        },
    );

    let shown = frame(&bench, &section);
    assert!(cursor_row(&shown).contains("Error crates"), "{shown}");
}

/// Review R4-3: the retire question is drawn from the question itself, so a failed write leaves
/// it asking, and it is drawn once.
#[tokio::test]
async fn a_failed_retire_still_asks() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["j", "d"]);
    assert_eq!(
        count(&frame(&bench, &section), "retire `Error crates`?"),
        1,
        "asked once"
    );
    bench.key(&mut section, "y");
    let _ = bench.drained();
    assert!(
        shows(&frame(&bench, &section), "retire `Error crates`?"),
        "in flight"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "retire_memory_entry",
            message: "connection closed".to_owned(),
        },
    );

    let shown = frame(&bench, &section);
    assert_eq!(section.key_stack(), Some(views::MEMORY_RETIRE));
    assert_eq!(count(&shown, "retire `Error crates`?"), 1, "{shown}");
    bench.key(&mut section, "y");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::RetireMemoryEntry { .. }]
        ),
        "asked again, answered again"
    );
}

/// Review R4-4: a subject is quoted verbatim, only its control characters escaped.
#[tokio::test]
async fn a_subject_reads_verbatim_with_its_control_characters_escaped() {
    let quoted = entry(
        7,
        MemoryKind::Fact,
        "Don't \"x\"",
        "Quotes.",
        MemoryState::Active,
        1,
        6,
    );
    let broken = entry(
        8,
        MemoryKind::Fact,
        "two\nlines",
        "A break.",
        MemoryState::Active,
        1,
        5,
    );
    let (bench, mut section) = opened(Some(vec![quoted.clone(), broken])).await;

    bench.key(&mut section, "d");
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "retire `Don't \"x\"`?"), "{shown}");
    keys(&bench, &mut section, &["esc", "j", "d"]);
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "retire `two\\nlines`?"), "{shown}");

    keys(&bench, &mut section, &["esc", "k", "d", "y"]);
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Retired { id: quoted.id },
            entries: Ok(Vec::new()),
        },
    );
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "retired `Don't \"x\"`"), "{shown}");
}

/// Review R4-6 and R4-5: a refused first read draws the refusal, and a write key says the same,
/// not that memory needs the database.
#[tokio::test]
async fn a_refused_read_shows_unavailable_and_refuses_writes_as_such() {
    let (bench, mut section) = answered(&StoreReply::Failed {
        request: READ_NAME,
        message: "pool timed out".to_owned(),
    })
    .await;

    assert!(shows(
        &frame(&bench, &section),
        &format!("{UNAVAILABLE}: pool timed out")
    ));
    bench.key(&mut section, "n");
    let shown = frame(&bench, &section);
    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert_eq!(
        count(&shown, UNAVAILABLE),
        2,
        "the pane and the notice: {shown}"
    );
    assert!(!shows(&shown, MEMORY_NEEDS_THE_DATABASE), "{shown}");
}

/// Review R4-5: a tree that no longer holds the pane's project closes the pane.
#[tokio::test]
async fn the_pane_closes_when_its_project_leaves_the_tree() {
    let (bench, mut section) = opened(Some(live())).await;
    let StoreReply::Hierarchy(Some(mut tree)) = demo_tree().await else {
        panic!("the demo tree reads");
    };
    tree.projects
        .retain(|entry| entry.project.id != ids::PROJECT_VULKAN);

    bench.reply(&mut section, &StoreReply::Hierarchy(Some(tree)));

    assert_eq!(section.key_stack(), Some(views::HIERARCHY_BROWSE));
    let shown = frame(&bench, &section);
    assert!(
        shows(&shown, "the project is gone; its memory pane closed"),
        "{shown}"
    );
}

/// Review R4-5: a failed write frees the pane for the next one; the editor keeps its text.
#[tokio::test]
async fn a_failed_write_frees_the_pane() {
    let (bench, mut section) = opened(Some(live())).await;
    create(&bench, &mut section, "Vulkan SDK", "Install it.");
    assert_eq!(requests(&bench).len(), 1);
    bench.key(&mut section, "ctrl-s");
    assert!(requests(&bench).is_empty(), "one write at a time");

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "create_memory_entry",
            message: "connection closed".to_owned(),
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_BODY));
    assert!(shows(&frame(&bench, &section), "Install it."));
    bench.key(&mut section, "ctrl-s");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::CreateMemoryEntry { .. }]
        ),
        "free again"
    );
}

/// Review R4-5: a landed write whose re-read failed keeps the list it had and says both.
#[tokio::test]
async fn a_written_reply_whose_reread_failed_keeps_the_list() {
    let (bench, mut section) = opened(Some(live())).await;
    create(&bench, &mut section, "Vulkan SDK", "Install it.");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Created {
                id: MemoryEntryId::from_uuid(Uuid::from_u128(9)),
            },
            entries: Err("pool closed".to_owned()),
        },
    );

    let shown = frame(&bench, &section);
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert!(shows(&shown, "Build cache"), "the list is kept: {shown}");
    assert!(
        shows(&shown, "saved \u{b7} the list was not re-read: pool closed"),
        "{shown}"
    );
}

/// Review R4-5: a stale answer whose entry closed elsewhere ends the edit.
#[tokio::test]
async fn a_stale_reply_whose_head_closed_returns_to_browse() {
    for state in [MemoryState::Retired, MemoryState::Superseded] {
        let (bench, mut section) = opened(Some(live())).await;
        keys(&bench, &mut section, &["e", "enter"]);
        type_text(&bench, &mut section, " Mine.");
        bench.key(&mut section, "ctrl-s");
        let _ = bench.drained();

        let mut head = live()[0].clone();
        head.state = state;
        head.version = 3;
        bench.reply(
            &mut section,
            &StoreReply::MemoryStale {
                project: ids::PROJECT_VULKAN,
                head: Box::new(head),
                entries: live()[1..].to_vec(),
            },
        );

        let shown = frame(&bench, &section);
        assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE), "{state:?}");
        assert!(shows(&shown, CLOSED_ELSEWHERE), "{state:?}: {shown}");
    }
}

/// Review R4-5: every mode draws at 40 columns without a panic.
#[tokio::test]
async fn the_pane_renders_at_width_40() {
    let narrow = |bench: &SectionBench, section: &HierarchySection| {
        let shown = bench.render_section(section, 40);
        assert!(shown.contains("memory"), "{shown}");
    };
    let (bench, mut section) = opened(Some(live())).await;
    narrow(&bench, &section);
    bench.key(&mut section, "d");
    narrow(&bench, &section);
    keys(&bench, &mut section, &["esc", "n"]);
    narrow(&bench, &section);
    type_text(
        &bench,
        &mut section,
        "A subject long enough to wrap twice at forty",
    );
    bench.key(&mut section, "enter");
    narrow(&bench, &section);
    let (bench, section) = clashed().await;
    narrow(&bench, &section);
    let (bench, section) = opened(None).await;
    narrow(&bench, &section);
}

/// MOD-166 M3 D8: the cursor row's notes keep the body, then for a suspect entry since when and
/// the re-validation turn's note.
#[tokio::test]
async fn the_cursor_notes_of_a_suspect_entry_say_since_when_and_the_note() {
    let (bench, mut section) = opened(Some(live())).await;
    let first = frame(&bench, &section);
    assert!(!shows(&first, "suspect since"), "{first}");

    keys(&bench, &mut section, &["j", "j"]);

    let shown = frame(&bench, &section);
    assert!(cursor_row(&shown).contains("suspect: pin"), "{shown}");
    let body = shown
        .find("Shaders live under assets/shaders.")
        .expect("the body");
    let since = shown.find("suspect since 2026-11-04").expect("since");
    let note = shown
        .find("note: the shaders moved but the rule holds")
        .expect("the note");
    assert!(body < since && since < note, "{shown}");
}

/// `entries` with `live()[0]` pinned at `commit`.
fn pinned_at(commit: &str) -> Vec<MemoryEntry> {
    let mut rows = live();
    rows[0].version = 3;
    rows[0].freshness.pin = Some(MemoryPin {
        repo_id: None,
        commit: commit.to_owned(),
        paths: vec!["build.rs".to_owned()],
        box_id: None,
    });
    rows
}

/// MOD-166 M3 D4, D5: `c` re-confirms the cursor row under its version, and the landed notice
/// says what happened to the pin.
#[tokio::test]
async fn c_reconfirms_under_the_rows_version_and_says_where_the_pin_went() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "c");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::ReconfirmMemoryEntry { project, all: false, id, expected: 2 }]
                if *project == ids::PROJECT_VULKAN && *id == live()[0].id
        ),
        "{sent:?}"
    );
    let commit = "0123456789abcdef0123456789abcdef01234567";
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Reconfirmed {
                id: live()[0].id,
                pin: PinMove::Moved,
            },
            entries: Ok(pinned_at(commit)),
        },
    );
    let shown = frame(&bench, &section);
    assert!(
        shows(
            &shown,
            "re-confirmed `Build cache` \u{b7} pin moved to 0123456789ab"
        ),
        "{shown}"
    );
    assert!(!shows(&shown, "0123456789abc"), "12 characters: {shown}");

    let kept = [
        PIN_PATH_GONE,
        PIN_REPO_GONE,
        PIN_NOT_CHECKED_OUT,
        PIN_NO_HEAD,
    ]
    .map(|why| {
        (
            PinMove::Kept { why },
            format!("re-confirmed `Build cache` \u{b7} pin kept: {why}"),
        )
    });
    for (pin, said) in kept.into_iter().chain([
        (
            PinMove::Unchanged,
            "re-confirmed `Build cache` \u{b7} pin already at the head".to_owned(),
        ),
        (PinMove::Unpinned, "re-confirmed `Build cache`".to_owned()),
    ]) {
        bench.key(&mut section, "c");
        let sent = requests(&bench);
        assert!(
            matches!(
                sent.as_slice(),
                [StoreRequest::ReconfirmMemoryEntry { expected: 3, .. }]
            ),
            "the re-read version: {sent:?}"
        );
        bench.reply(
            &mut section,
            &StoreReply::MemoryWritten {
                project: ids::PROJECT_VULKAN,
                written: MemoryWrite::Reconfirmed {
                    id: live()[0].id,
                    pin,
                },
                entries: Ok(pinned_at(commit)),
            },
        );
        let shown = frame(&bench, &section);
        assert!(shows(&shown, &said), "{pin:?}: {shown}");
        if pin == PinMove::Unpinned {
            assert!(!shows(&shown, "`Build cache` \u{b7} pin"), "{shown}");
        }
    }
}

/// A landed re-confirm whose re-read failed has no new commit to name.
#[tokio::test]
async fn a_moved_pin_without_a_reread_names_no_commit() {
    let (bench, mut section) = opened(Some(pinned_at("feedfacefeedfacefeed"))).await;
    bench.key(&mut section, "c");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Reconfirmed {
                id: live()[0].id,
                pin: PinMove::Moved,
            },
            entries: Err("pool closed".to_owned()),
        },
    );

    let shown = frame(&bench, &section);
    assert!(
        shows(
            &shown,
            "re-confirmed `Build cache` \u{b7} pin moved \u{b7} the list was not re-read: pool closed"
        ),
        "{shown}"
    );
    assert!(!shows(&shown, "feedface"), "{shown}");
}

/// MOD-166 M3 D4: `t` flips the cursor row's trust mark under its version.
#[tokio::test]
async fn t_flips_the_trust_mark_under_the_rows_version() {
    let (bench, mut section) = opened(Some(live())).await;

    bench.key(&mut section, "t");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::SetMemoryTrusted { project, all: false, id, expected: 2, trusted: false }]
                if *project == ids::PROJECT_VULKAN && *id == live()[0].id
        ),
        "a trusted row is untrusted: {sent:?}"
    );
    let mut fresh = live();
    fresh[0].freshness.trusted = false;
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Trusted {
                id: live()[0].id,
                trusted: false,
            },
            entries: Ok(fresh.clone()),
        },
    );
    assert!(shows(&frame(&bench, &section), "untrusted `Build cache`"));

    keys(&bench, &mut section, &["j", "t"]);

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::SetMemoryTrusted { id, expected: 1, trusted: true, .. }]
                if *id == live()[1].id
        ),
        "an untrusted row is trusted: {sent:?}"
    );
    fresh[1].freshness.trusted = true;
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Trusted {
                id: live()[1].id,
                trusted: true,
            },
            entries: Ok(fresh),
        },
    );
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "trusted `Error crates`"), "{shown}");
    assert!(!shows(&shown, "untrusted `Error crates`"), "{shown}");
}

/// MOD-166 M3 D11: offline, the new keys are refused in place, as edit and retire are.
#[tokio::test]
async fn the_entry_keys_are_refused_offline() {
    let (bench, mut section) = opened(None).await;

    for chord in ["enter", "c", "t", "p"] {
        bench.key(&mut section, chord);
        assert!(requests(&bench).is_empty(), "{chord} sends nothing");
        assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE), "{chord}");
    }
    assert!(shows(&frame(&bench, &section), MEMORY_NEEDS_THE_DATABASE));
}

/// MOD-166 M3 D11: one write at a time; a second key over a write in flight says what it waits
/// on and sends nothing.
#[tokio::test]
async fn the_entry_keys_wait_for_a_write_in_flight() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "c");
    assert_eq!(requests(&bench).len(), 1);

    for chord in ["t", "c", "p", "enter"] {
        bench.key(&mut section, chord);
        assert!(requests(&bench).is_empty(), "{chord} sends nothing");
        let shown = frame(&bench, &section);
        assert!(shows(&shown, "still re-confirming the entry"), "{shown}");
    }

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "reconfirm_memory_entry",
            message: "connection closed".to_owned(),
        },
    );
    bench.key(&mut section, "t");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::SetMemoryTrusted { .. }]
        ),
        "free again"
    );
}

/// MOD-166 M3 D4: re-confirm and trust write a live entry only; a closed one is refused in place.
#[tokio::test]
async fn the_entry_writes_refuse_a_closed_entry() {
    let (bench, mut section) = opened(Some(every())).await;
    keys(&bench, &mut section, &["j", "j", "j"]);

    for chord in ["c", "t", "p"] {
        bench.key(&mut section, chord);
        assert!(requests(&bench).is_empty(), "{chord} sends nothing");
        let shown = frame(&bench, &section);
        assert!(
            shows(
                &shown,
                "`Flaky test` is retired: only a live entry is written"
            ),
            "{chord}: {shown}"
        );
    }
}

/// MOD-166 M3 D4: a run's entry keeps the pin and keys its run wrote; `p` says so in place.
#[tokio::test]
async fn p_on_a_run_entry_is_refused_in_place() {
    let mut entries = live();
    entries[0] = by_run(entries[0].clone());
    let (bench, mut section) = opened(Some(entries)).await;

    bench.key(&mut section, "p");

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, RUN_ENTRY_FACTS), "{shown}");
    assert_eq!(
        RUN_ENTRY_FACTS,
        "a run's entry keeps the pin and keys its run wrote: re-confirm or trust it"
    );
}

/// MOD-166 M3 D7: the list's hint names the new keys from the keys in force.
#[tokio::test]
async fn the_browse_hint_names_the_entry_keys() {
    let (bench, section) = opened(Some(live())).await;

    let hint = bench.key_hint(&section);

    for part in ["Enter why", "c re-confirm", "t trust", "p pin"] {
        assert!(hint.contains(part), "{part}: {hint}");
    }
}

/// An id of any kind from a readable UUID.
fn uid<T: From<Uuid>>(text: &str) -> T {
    Uuid::parse_str(text).expect("a UUID").into()
}

/// `live()[2]` ("Shader dir", suspect for its pin, with a note) as a run wrote it, at version 3:
/// its provenance, two citations, a pin, two stamps, usage past its baseline, and a person's
/// touch.
fn run_entry() -> MemoryEntry {
    let mut e = live()[2].clone();
    e.version = 3;
    e.source = MemorySource::Run;
    e.provenance = Some(RunProvenance {
        run_id: Some(uid("a1b2c3d4-0000-7000-8000-000000000001")),
        step_id: Some(uid("b1000000-0000-7000-8000-000000000001")),
        item_id: Some(uid("e1000000-0000-7000-8000-000000000001")),
        agent_id: None,
        model: Some("claude-opus-5-5".to_owned()),
        commit: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
    });
    e.evidence = Some(MemoryEvidence {
        citations: vec![
            MemoryCitation {
                step_id: uid("b1000000-0000-7000-8000-000000000001"),
                quote: "Shaders load from assets/shaders at startup.".to_owned(),
            },
            MemoryCitation {
                step_id: uid("b2000000-0000-7000-8000-000000000002"),
                quote: "The pipeline reads every .spv under assets/shaders.".to_owned(),
            },
        ],
    });
    e.usage = MemoryUsage {
        shown: 12,
        done: 9,
        failed: 2,
    };
    e.freshness.person_touched = true;
    e.freshness.baseline = MemoryBaseline {
        shown: 9,
        failed: 1,
    };
    e.freshness.pin = Some(MemoryPin {
        repo_id: Some(uid("f1000000-0000-7000-8000-000000000001")),
        commit: "fedcba9876543210fedcba9876543210fedcba98".to_owned(),
        paths: vec!["assets/shaders".to_owned(), "src/pipeline.rs".to_owned()],
        box_id: Some(uid("c0ffee00-0000-7000-8000-000000000001")),
    });
    e.freshness.stamps = vec![
        RequirementStamp {
            requirement_id: uid("d1000000-0000-7000-8000-000000000001"),
            key: "R-GFX-3".to_owned(),
            version: 3,
        },
        RequirementStamp {
            requirement_id: uid("d2000000-0000-7000-8000-000000000002"),
            key: "R-GFX-7".to_owned(),
            version: 1,
        },
    ];
    e
}

/// One revision of `entry` at `version`.
fn revision(
    entry: &MemoryEntry,
    version: i32,
    reason: &str,
    state: MemoryState,
    by_person: bool,
    day: u32,
) -> MemoryRevision {
    MemoryRevision {
        entry_id: entry.id,
        version,
        kind: entry.kind,
        subject: entry.subject.clone(),
        body: entry.body.clone(),
        state,
        author_id: by_person.then_some(ids::USER),
        box_id: None,
        reason: reason.to_owned(),
        created_at: at(day),
    }
}

/// What the store answers for [`run_entry`]: its project's repo, its item's key, two runs that
/// showed it (newest first), its three revisions (oldest first, as the store answers) and its two
/// nearest entries (one retired).
fn run_detail() -> MemoryDetail {
    let e = run_entry();
    MemoryDetail {
        revisions: vec![
            revision(&e, 1, "created", MemoryState::Active, false, 2),
            revision(&e, 2, "reconfirmed", MemoryState::Active, true, 3),
            revision(&e, 3, "suspected", MemoryState::Suspect, false, 4),
        ],
        showings: vec![
            MemoryShowing {
                run_id: uid("a2000000-0000-7000-8000-000000000002"),
                item_id: Some(uid("e1000000-0000-7000-8000-000000000001")),
                item_key: Some("VK-12".to_owned()),
                status: RunStatus::Done,
                queued_at: at(6),
                steps: 2,
                failed: 0,
            },
            MemoryShowing {
                run_id: uid("a3000000-0000-7000-8000-000000000003"),
                item_id: None,
                item_key: None,
                status: RunStatus::Failed,
                queued_at: at(5),
                steps: 1,
                failed: 1,
            },
        ],
        repos: vec![(
            uid("f1000000-0000-7000-8000-000000000001"),
            "shaders-repo".to_owned(),
        )],
        item_key: Some("VK-12".to_owned()),
        neighbours: Some(vec![
            MemoryNeighbour {
                entry: uid("a4000000-0000-7000-8000-000000000004"),
                subject: "Asset dir".to_owned(),
                state: MemoryState::Retired,
                cosine: 0.912,
            },
            MemoryNeighbour {
                entry: uid("a5000000-0000-7000-8000-000000000005"),
                subject: "Error crates".to_owned(),
                state: MemoryState::Active,
                cosine: 0.7,
            },
        ]),
    }
}

/// The live list with [`run_entry`] in place of the third row.
fn with_run_entry() -> Vec<MemoryEntry> {
    let mut rows = live();
    rows[2] = run_entry();
    rows
}

/// The detail reply for `entry` carrying `detail`.
fn detail_reply(entry: &MemoryEntry, detail: MemoryDetail) -> StoreReply {
    StoreReply::MemoryDetail {
        project: ids::PROJECT_VULKAN,
        id: entry.id,
        detail: Box::new(detail),
    }
}

/// MOD-166 M3 D9: `Enter` opens the cursor row's detail and reads it; the three reply-fed
/// sections (nearest entries, shown in, revisions) say "reading..." until the answer lands.
#[tokio::test]
async fn enter_opens_the_detail_and_reads_it() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    keys(&bench, &mut section, &["j", "j"]);

    bench.key(&mut section, "enter");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryDetail { project, id }]
                if *project == ids::PROJECT_VULKAN && *id == run_entry().id
        ),
        "{sent:?}"
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "why this is here"), "{shown}");
    assert!(shows(&shown, "reading..."), "{shown}");
    assert!(!shows(&shown, "a2000000"), "{shown}");

    bench.reply(&mut section, &detail_reply(&run_entry(), run_detail()));

    let shown = frame(&bench, &section);
    assert!(!shows(&shown, "reading..."), "{shown}");
    assert!(shows(&shown, NEAREST_LABEL), "{shown}");
    insta::assert_snapshot!("detail_run", shown);
}

/// MOD-167 M2 S10: an entry no indexer pass has checked says so, rather than listing nothing.
#[tokio::test]
async fn the_detail_says_when_the_nearest_entries_were_not_checked() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    keys(&bench, &mut section, &["j", "j"]);
    bench.key(&mut section, "enter");
    let shown = frame(&bench, &section);
    assert!(shows(&shown, NEAREST_LABEL), "{shown}");
    assert!(shows(&shown, "reading..."), "{shown}");

    let unchecked = MemoryDetail {
        neighbours: None,
        ..run_detail()
    };
    bench.reply(&mut section, &detail_reply(&run_entry(), unchecked));

    let shown = frame(&bench, &section);
    assert!(shows(&shown, "nearest entries"), "{shown}");
    assert!(shows(&shown, NEAREST_LABEL), "{shown}");
    assert!(shows(&shown, NOT_CHECKED), "{shown}");
    assert_eq!(NOT_CHECKED, "not checked yet");
    assert!(!shows(&shown, "0.912"), "{shown}");
}

/// MOD-167 M2: the nearest entries push the revisions below the first screen of the `detail_run`
/// snapshot; scrolling brings every row back.
#[tokio::test]
async fn the_revisions_scroll_into_view_below_the_nearest_entries() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    keys(&bench, &mut section, &["j", "j", "enter"]);
    bench.reply(&mut section, &detail_reply(&run_entry(), run_detail()));
    let top = frame(&bench, &section);
    assert!(!shows(&top, "v1 2026-11-02"), "{top}");

    for _ in 0..10 {
        bench.key(&mut section, "j");
    }

    let end = frame(&bench, &section);
    for row in [
        "v3 2026-11-04 suspected suspect by htui",
        "v2 2026-11-03 reconfirmed active by person",
        "v1 2026-11-02 created active by htui",
    ] {
        assert!(shows(&end, row), "{row}: {end}");
    }
}

/// D9: a person's entry cites no step: its evidence reads `none`, its source a person.
#[tokio::test]
async fn the_detail_of_a_persons_entry_has_no_evidence() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &detail_reply(&live()[0], MemoryDetail::default()),
    );

    let shown = frame(&bench, &section);
    assert!(
        shows(&shown, "gotcha \u{b7} Build cache \u{b7} active \u{b7} v2"),
        "{shown}"
    );
    assert!(
        shows(&shown, "written by a person on 2026-11-01"),
        "{shown}"
    );
    assert!(shows(&shown, "evidence none"), "{shown}");
    assert!(shows(&shown, "trusted: yes"), "{shown}");
    assert!(shows(&shown, "pin: none"), "{shown}");
    assert!(shows(&shown, "stamps: none"), "{shown}");
    assert!(shows(&shown, "shown in none"), "{shown}");
    assert!(shows(&shown, "revisions none"), "{shown}");
}

/// A9: a refused detail read leaves the view open, saying why in place of "reading...".
#[tokio::test]
async fn a_refused_detail_read_says_so_in_the_view() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "memory_detail",
            message: "pool closed".to_owned(),
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "read failed: pool closed"), "{shown}");
    assert!(!shows(&shown, "reading..."), "{shown}");
}

/// D9: `Back` returns to the list with the cursor on the entry the detail showed.
#[tokio::test]
async fn back_from_the_detail_keeps_the_cursor() {
    let (bench, mut section) = opened(Some(live())).await;
    keys(&bench, &mut section, &["j", "enter"]);
    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));

    bench.key(&mut section, "esc");

    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    let shown = frame(&bench, &section);
    assert!(cursor_row(&shown).contains("Error crates"), "{shown}");
}

/// D9: the actions work from the detail as from the list, and the view stays open over the
/// re-read, asking for its detail again.
#[tokio::test]
async fn a_reconfirm_from_the_detail_keeps_it_open_and_reads_it_again() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "enter");
    bench.reply(
        &mut section,
        &detail_reply(&live()[0], MemoryDetail::default()),
    );
    let _ = bench.drained();

    bench.key(&mut section, "c");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::ReconfirmMemoryEntry { id, expected: 2, .. }] if *id == live()[0].id
        ),
        "{sent:?}"
    );
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::Reconfirmed {
                id: live()[0].id,
                pin: PinMove::Unpinned,
            },
            entries: Ok(live()),
        },
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryDetail { id, .. }] if *id == live()[0].id
        ),
        "{sent:?}"
    );
    assert!(shows(
        &frame(&bench, &section),
        "re-confirmed `Build cache`"
    ));
}

/// D7: the detail's hint names its keys from the keys in force.
#[tokio::test]
async fn the_detail_hint_names_its_keys() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "enter");

    let hint = bench.key_hint(&section);

    for part in ["j/k scroll", "c re-confirm", "t trust", "p pin", "Esc back"] {
        assert!(hint.contains(part), "{part}: {hint}");
    }
}

/// `live()` with its first row (a person's) pinned to two paths and stamped with one key.
fn with_facts() -> Vec<MemoryEntry> {
    let mut rows = live();
    rows[0].freshness.pin = Some(MemoryPin {
        repo_id: Some(uid("f1000000-0000-7000-8000-000000000001")),
        commit: "fedcba9876543210fedcba9876543210fedcba98".to_owned(),
        paths: vec!["build.rs".to_owned(), "src/lib.rs".to_owned()],
        box_id: None,
    });
    rows[0].freshness.stamps = vec![RequirementStamp {
        requirement_id: uid("d1000000-0000-7000-8000-000000000001"),
        key: "R-BLD-1".to_owned(),
        version: 3,
    }];
    rows
}

/// MOD-166 M3 D10: `p` on a person's entry opens the form over its pin's paths and its stamps'
/// keys.
#[tokio::test]
async fn p_opens_the_facts_form_prefilled() {
    let (bench, mut section) = opened(Some(with_facts())).await;

    bench.key(&mut section, "p");

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "build.rs src/lib.rs"), "{shown}");
    assert!(shows(&shown, "R-BLD-1"), "{shown}");
    assert!(shows(&shown, "`Build cache`"), "{shown}");
    let hint = bench.key_hint(&section);
    for part in ["Tab/Shift+Tab field", "Ctrl+s save", "Esc cancel"] {
        assert!(hint.contains(part), "{part}: {hint}");
    }
}

/// D10: a path that is not a repo path is refused in place, by name, and nothing is sent.
#[tokio::test]
async fn a_bad_path_is_refused_in_place_naming_it() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, " ../secrets");

    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "`../secrets`"), "{shown}");
}

/// D10: at most `MEMORY_PIN_PATHS_MAX` paths and `MEMORY_STAMPS_MAX` keys; more is refused in
/// place.
#[tokio::test]
async fn too_many_paths_or_keys_are_refused_in_place() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, " a.rs, b.rs c.rs d.rs");

    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let shown = frame(&bench, &section);
    assert!(
        shows(&shown, &format!("at most {MEMORY_PIN_PATHS_MAX} paths")),
        "{shown}"
    );

    let (bench, mut section) = opened(Some(with_facts())).await;
    keys(&bench, &mut section, &["p", "tab"]);
    bench.paste(&mut section, " R-A-1 R-A-2,R-A-3 R-A-4 R-A-5");

    bench.key(&mut section, "ctrl-s");

    assert!(requests(&bench).is_empty());
    let shown = frame(&bench, &section);
    assert!(
        shows(
            &shown,
            &format!("at most {MEMORY_STAMPS_MAX} requirement keys")
        ),
        "{shown}"
    );
}

/// D10: a form saved as it opened writes nothing and says so.
#[tokio::test]
async fn an_unchanged_facts_form_writes_nothing() {
    let (bench, mut section) = opened(Some(with_facts())).await;

    keys(&bench, &mut section, &["p", "ctrl-s"]);

    assert!(requests(&bench).is_empty());
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    assert!(shows(&frame(&bench, &section), UNCHANGED));
}

/// D10: `Ctrl+S` sends the paths (split on whitespace and commas, normalised) and the keys under
/// the row's version; the landed write goes back to the list.
#[tokio::test]
async fn save_sends_the_facts_under_the_rows_version() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, ",./docs/a.md");
    bench.key(&mut section, "tab");
    bench.paste(&mut section, " R-GFX-3,  R-BLD-1");

    bench.key(&mut section, "ctrl-s");

    let sent = requests(&bench);
    let [
        StoreRequest::SetMemoryFacts {
            project,
            all: false,
            id,
            expected: 2,
            paths,
            keys: stamped,
        },
    ] = sent.as_slice()
    else {
        panic!("{sent:?}");
    };
    assert_eq!(*project, ids::PROJECT_VULKAN);
    assert_eq!(*id, live()[0].id);
    assert_eq!(paths, &["build.rs", "src/lib.rs", "docs/a.md"]);
    assert_eq!(stamped, &["R-BLD-1", "R-GFX-3"]);
    assert_eq!(
        section.key_stack(),
        Some(views::MEMORY_FACTS),
        "open until the reply"
    );

    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::FactsSet { id: live()[0].id },
            entries: Ok(with_facts()),
        },
    );
    assert_eq!(section.key_stack(), Some(views::MEMORY_BROWSE));
    let shown = frame(&bench, &section);
    assert!(
        shows(&shown, "saved pin and keys of `Build cache`"),
        "{shown}"
    );
}

/// D10: a refused write (a D5 refusal included) keeps the form and its text; it can be sent
/// again.
#[tokio::test]
async fn a_failed_facts_write_keeps_the_form() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, " docs/a.md");
    bench.key(&mut section, "ctrl-s");
    assert_eq!(requests(&bench).len(), 1);

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_memory_facts",
            message: "not at core main head: docs/a.md; nothing was written".to_owned(),
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    assert!(shows(&frame(&bench, &section), "src/lib.rs docs/a.md"));
    bench.key(&mut section, "ctrl-s");
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::SetMemoryFacts { .. }]
        ),
        "free again"
    );
}

/// D10: a stale answer keeps the form's text and moves its version to the head's.
#[tokio::test]
async fn a_stale_facts_write_rebases_the_form() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, " docs/a.md");
    bench.key(&mut section, "ctrl-s");
    let _ = bench.drained();

    let mut fresh = with_facts();
    fresh[0].version = 5;
    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(fresh[0].clone()),
            entries: fresh,
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "src/lib.rs docs/a.md"), "{shown}");
    assert!(shows(&shown, "changed elsewhere"), "{shown}");
    bench.key(&mut section, "ctrl-s");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::SetMemoryFacts { expected: 5, .. }]
        ),
        "{sent:?}"
    );
}

/// D10: `Esc` leaves the form for where it was opened; from the detail, a landed write goes
/// back to the detail and reads it again.
#[tokio::test]
async fn the_facts_form_goes_back_to_the_detail_it_came_from() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    keys(&bench, &mut section, &["enter", "p"]);
    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    bench.key(&mut section, "esc");
    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let _ = bench.drained();

    bench.key(&mut section, "p");
    bench.paste(&mut section, " docs/a.md");
    bench.key(&mut section, "ctrl-s");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::MemoryWritten {
            project: ids::PROJECT_VULKAN,
            written: MemoryWrite::FactsSet { id: live()[0].id },
            entries: Ok(with_facts()),
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    assert!(
        matches!(
            requests(&bench).as_slice(),
            [StoreRequest::MemoryDetail { .. }]
        ),
        "the detail is read again"
    );
}

/// Review M1: a detail answer that lands while the pin and keys form sits over the detail is
/// kept, so `Esc` shows the read detail.
#[tokio::test]
async fn a_detail_answer_behind_the_facts_form_lands() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    keys(&bench, &mut section, &["enter", "p"]);
    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let _ = bench.drained();

    bench.reply(&mut section, &detail_reply(&live()[0], run_detail()));
    bench.key(&mut section, "esc");

    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    assert!(
        requests(&bench).is_empty(),
        "the answer is in: no read again"
    );
    let shown = frame(&bench, &section);
    assert!(!shows(&shown, "reading..."), "{shown}");
    assert!(shows(&shown, "VK-12"), "{shown}");
}

/// Review M1: leaving the form for a detail still unanswered asks for it again, as does a stale
/// answer while the form is open over the detail.
#[tokio::test]
async fn leaving_the_facts_form_for_an_unanswered_detail_reads_it_again() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    keys(&bench, &mut section, &["enter", "p"]);
    let _ = bench.drained();

    bench.key(&mut section, "esc");

    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryDetail { id, .. }] if *id == live()[0].id
        ),
        "{sent:?}"
    );

    bench.key(&mut section, "p");
    bench.paste(&mut section, " docs/a.md");
    bench.key(&mut section, "ctrl-s");
    let _ = bench.drained();
    let mut fresh = with_facts();
    fresh[0].version = 5;
    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(fresh[0].clone()),
            entries: fresh,
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_FACTS));
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryDetail { id, .. }] if *id == live()[0].id
        ),
        "the detail behind the form is read again: {sent:?}"
    );
}

/// Review L1: a refused detail read lands only on a detail still reading; a re-read refused
/// after an answer keeps the answer.
#[tokio::test]
async fn a_refused_reread_keeps_the_answer_shown() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    keys(&bench, &mut section, &["j", "j", "enter"]);
    bench.reply(&mut section, &detail_reply(&run_entry(), run_detail()));

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "memory_detail",
            message: "pool closed".to_owned(),
        },
    );

    let shown = frame(&bench, &section);
    assert!(!shows(&shown, "read failed"), "{shown}");
    assert!(shows(&shown, "VK-12"), "{shown}");
}

/// Review L5: a stale answer while the detail is open says so and reads the detail again.
#[tokio::test]
async fn a_stale_answer_under_the_detail_reads_it_again() {
    let (bench, mut section) = opened(Some(live())).await;
    bench.key(&mut section, "enter");
    bench.reply(
        &mut section,
        &detail_reply(&live()[0], MemoryDetail::default()),
    );
    let _ = bench.drained();
    let mut fresh = live();
    fresh[0].version = 4;

    bench.reply(
        &mut section,
        &StoreReply::MemoryStale {
            project: ids::PROJECT_VULKAN,
            head: Box::new(fresh[0].clone()),
            entries: fresh,
        },
    );

    assert_eq!(section.key_stack(), Some(views::MEMORY_DETAIL));
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::MemoryDetail { id, .. }] if *id == live()[0].id
        ),
        "{sent:?}"
    );
    let shown = frame(&bench, &section);
    assert!(shows(&shown, "changed elsewhere"), "{shown}");
    assert!(shows(&shown, "v4"), "the re-read row: {shown}");
}

/// Review L5: a detail answer for another entry is not shown.
#[tokio::test]
async fn a_detail_answer_for_another_entry_is_ignored() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    bench.key(&mut section, "enter");

    bench.reply(&mut section, &detail_reply(&run_entry(), run_detail()));

    let shown = frame(&bench, &section);
    assert!(shows(&shown, "reading..."), "{shown}");
    assert!(!shows(&shown, "VK-12"), "{shown}");
}

/// `run_detail()` with `n` revisions, enough to scroll at 100x30.
fn long_detail(n: i32) -> MemoryDetail {
    let e = run_entry();
    MemoryDetail {
        revisions: (1..=n)
            .map(|version| revision(&e, version, "amended", MemoryState::Active, true, 2))
            .collect(),
        ..run_detail()
    }
}

/// Review L5: `j`/`k` scroll the detail, `j` stops at its end, and after a shorter re-read both
/// move from the end the shorter answer has.
#[tokio::test]
async fn the_detail_scrolls_and_clamps_after_a_shorter_reread() {
    let (bench, mut section) = opened(Some(with_run_entry())).await;
    keys(&bench, &mut section, &["j", "j", "enter"]);
    bench.reply(&mut section, &detail_reply(&run_entry(), long_detail(60)));
    let top = frame(&bench, &section);

    bench.key(&mut section, "j");
    let one = frame(&bench, &section);
    assert_ne!(one, top, "j scrolls");
    bench.key(&mut section, "k");
    assert_eq!(frame(&bench, &section), top, "k scrolls back");

    for _ in 0..200 {
        bench.key(&mut section, "j");
    }
    let end = frame(&bench, &section);
    bench.key(&mut section, "j");
    assert_eq!(frame(&bench, &section), end, "j stops at the end");

    bench.reply(&mut section, &detail_reply(&run_entry(), long_detail(30)));
    let shorter_end = frame(&bench, &section);
    assert!(
        shows(&shorter_end, "v1 2026-11-02 amended"),
        "at the shorter end: {shorter_end}"
    );

    bench.key(&mut section, "k");
    let up = frame(&bench, &section);
    assert_ne!(up, shorter_end, "k moves at once from the shorter end");
    bench.key(&mut section, "j");
    assert_eq!(
        frame(&bench, &section),
        shorter_end,
        "j goes back to the end"
    );
}

/// Review L5: `Enter` saves the pin and keys form, as `Ctrl+S` does.
#[tokio::test]
async fn enter_saves_the_facts_form() {
    let (bench, mut section) = opened(Some(with_facts())).await;
    bench.key(&mut section, "p");
    bench.paste(&mut section, " docs/a.md");

    bench.key(&mut section, "enter");

    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [StoreRequest::SetMemoryFacts { expected: 2, paths, .. }]
                if paths == &["build.rs", "src/lib.rs", "docs/a.md"]
        ),
        "{sent:?}"
    );
}

/// Review L9: the form's help says what separates paths, so a path holding either cannot be
/// pinned.
#[tokio::test]
async fn the_facts_help_says_what_separates_paths() {
    let (bench, mut section) = opened(Some(with_facts())).await;

    bench.key(&mut section, "p");

    let shown = frame(&bench, &section);
    assert!(
        shows(&shown, "a path holding a space or a comma cannot be pinned"),
        "{shown}"
    );
}
