//! The `transcripts` topic of `tests`.
#![cfg(test)]

use super::*;

fn of_step(store: &MemVectorStore, step: StepId) -> Vec<ConceptPoint> {
    store
        .points()
        .into_iter()
        .filter(|p| p.subject.owner() == Owner::Step(step))
        .collect()
}

fn seqs(points: &[ConceptPoint]) -> BTreeSet<i32> {
    points.iter().filter_map(|p| p.subject.seq()).collect()
}

fn ids_of(points: &[ConceptPoint]) -> BTreeSet<Uuid> {
    points.iter().map(ConceptPoint::id).collect()
}

async fn add_note(read: &MemStore, item: ItemId, body: &str) -> Note {
    read.add_note(NewNote {
        id: NoteId::new(),
        item_id: item,
        body: body.into(),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        via_step_id: None,
        created_at: Utc::now(),
    })
    .await
    .unwrap()
}

fn text_event(step: StepId, seq: i32, turn: i32, text: &str) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": text }),
        raw: None,
        at: Utc::now(),
    }
}

fn plan_event(step: StepId, seq: i32, turn: i32, content: &str) -> SessionEvent {
    SessionEvent {
        kind: EventKind::Plan,
        payload: serde_json::json!({
            "entries": [{ "content": content, "status": "pending", "priority": "high" }],
        }),
        ..text_event(step, seq, turn, "")
    }
}

async fn append(read: &MemStore, events: &[SessionEvent]) {
    assert_eq!(
        read.append_events(StepFence::Unleased, events)
            .await
            .unwrap(),
        events.len()
    );
}

#[test]
fn indexable_cuts_trims_and_refuses_blank_or_credential_text() {
    assert_eq!(indexable("  some text \n").as_deref(), Some("some text"));
    assert_eq!(indexable(" \n\t "), None);
    assert_eq!(indexable(&format!("token {} here", credential())), None);
    let long = "é".repeat(INDEXED_TEXT_BYTES); // two bytes each
    let cut = indexable(&long).unwrap();
    assert_eq!(cut.len(), INDEXED_TEXT_BYTES, "cut on a char boundary");
    // M3 R1 L2: a cut inside a token run is checked over the whole run, so a credential
    // across the cut leaves the text out (D7), as one inside it does.
    let tail = format!(
        "{} {}",
        "a ".repeat(INDEXED_TEXT_BYTES / 2 - 4),
        credential()
    );
    assert_eq!(indexable(&tail), None);
    // A run with no credential across the cut backs off to its start.
    let run = format!(
        "{} {}",
        "a ".repeat(INDEXED_TEXT_BYTES / 2 - 4),
        "x".repeat(64)
    );
    let cut = indexable(&run).unwrap();
    assert!(!cut.contains('x'), "{}", &cut[cut.len() - 20..]);
}

/// A JWT longer than any fixed back-off: its first two segments are unbounded.
fn long_jwt() -> String {
    format!(
        "eyJ{}.eyJ{}.{}",
        "Q7".repeat(165),
        "Q7".repeat(165),
        "Q7".repeat(15)
    )
}

/// M3 R1 L2: a person's note with a JWT longer than 256 bytes across the 8 KiB index cut,
/// wherever the cut lands in it, indexes no fragment of it: the whole run is checked, the
/// JWT matches, and the note is left out (D7).
#[test]
fn a_long_jwt_across_the_index_cut_leaves_the_note_out() {
    let jwt = long_jwt();
    for into in (1..jwt.len()).step_by(37) {
        let lead = INDEXED_TEXT_BYTES - into;
        let body = format!("{} {jwt} tail", "w".repeat(lead - 1));
        assert_eq!(body.find("eyJ"), Some(lead), "{into}");
        let note = Note {
            id: NoteId::new(),
            item_id: ids::HTUI_FEAT_1,
            body,
            created_by: ids::USER,
            box_id: None,
            via_step_id: None,
            created_at: Utc::now(),
        };
        let points = note_points("FEAT-1", ids::PROJECT_HTUI, &note);
        assert!(points.is_empty(), "{into} bytes in: {points:?}");
    }
}

/// M3 R1 L3: a plan is cut to its one section's characters out of a token run, and the
/// section it keeps passes the credential check.
#[test]
fn a_plan_is_cut_out_of_a_token_run() {
    let step = StepTranscript {
        project_id: ids::PROJECT_HTUI,
        item_id: ids::HTUI_FEAT_1,
        run_id: ids::RUN_1,
        step_id: StepId::new(),
        phase: "plan".into(),
        head: 0,
        events: Vec::new(),
    };
    // `[pending] ` and 397 words are 1995 characters: the cut lands 5 into the run.
    let content = format!("{}{} end", "word ".repeat(397), "x".repeat(600));
    let points = transcript_points("FEAT-1", &step, &plan_event(step.step_id, 0, 0, &content));
    assert_eq!(points.len(), 1, "{points:?}");
    assert!(points[0].text.ends_with("word"), "{}", points[0].text);
    assert!(!points[0].text.contains('x'));
}

#[tokio::test]
async fn the_first_sync_indexes_notes_and_item_run_transcripts() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    read.start_chat_run(&chat).await.unwrap();
    append(
        &read,
        &[text_event(
            chat.step_id,
            0,
            0,
            "a free chat about the store",
        )],
    )
    .await;

    let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, store.points().len());
    let feat = read.item(ids::HTUI_FEAT_1).await.unwrap().unwrap();
    let notes = of_type(&store, PointType::Note);
    assert_eq!(notes.len(), 2, "{notes:?}");
    for point in &notes {
        assert_eq!(point.key, feat.key);
        assert_eq!(point.project_id, ids::PROJECT_HTUI);
        assert!(matches!(
            point.subject,
            Subject::Note { item, by_step: None, chunk: 0, .. } if item == feat.id
        ));
    }
    assert_eq!(
        ids_of(&notes),
        BTreeSet::from([note_point_id(ids::NOTE_1, 0), note_point_id(ids::NOTE_2, 0)])
    );
    let plan = of_step(&store, ids::STEP_PLAN);
    assert_eq!(seqs(&plan), BTreeSet::from([0, 1, 5]), "{plan:?}");
    assert!(plan.iter().all(|p| p.key == feat.key));
    assert!(plan.iter().all(|p| p.point_type() == PointType::Transcript));
    assert!(
        of_step(&store, chat.step_id).is_empty(),
        "a free chat is never indexed"
    );
    assert_eq!(
        of_type(&store, PointType::Transcript).len(),
        plan.len(),
        "STEP_PLAN is the demo's one step with events"
    );
}

#[tokio::test]
async fn a_second_sync_writes_no_note_or_transcript_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert!(!of_type(&store, PointType::Note).is_empty());
    assert!(!of_type(&store, PointType::Transcript).is_empty());
    let before = store.points();
    let upserted = store.upserted();
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.upserted(), upserted);
    assert_eq!(guard.asked(), 0);
    assert_eq!(store.points(), before);
}

#[tokio::test]
async fn a_long_note_is_cut_to_8_kib_and_chunked() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let line = "A long note line about the vector index and its chunking.\n";
    let body = line.repeat(20 * 1024 / line.len() + 1);
    assert!(body.len() > 20 * 1024);
    let note = add_note(&read, ids::HTUI_FEAT_1, &body).await;
    Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    let points: Vec<_> = of_type(&store, PointType::Note)
        .into_iter()
        .filter(|p| p.subject.owner() == Owner::Note(note.id))
        .collect();
    let n = u32::try_from(points.len()).unwrap();
    assert!(n >= 4, "8 KiB in 2000-character chunks: {n}");
    assert_eq!(
        ids_of(&points),
        (0..n).map(|c| note_point_id(note.id, c)).collect()
    );
    assert!(
        points
            .iter()
            .all(|p| p.text.chars().count() <= MAX_CHUNK_CHARS)
    );
    let total: usize = points.iter().map(|p| p.text.len()).sum();
    assert!(total <= INDEXED_TEXT_BYTES, "{total}");
    let key = ids_key(&read).await;
    assert!(points.iter().all(|p| !p.text.starts_with(&key)));
}

/// The key of `FEAT-1`, which no note or transcript text is prefixed with (D4).
async fn ids_key(read: &MemStore) -> String {
    read.item(ids::HTUI_FEAT_1).await.unwrap().unwrap().key
}

#[tokio::test]
async fn a_note_with_a_credential_is_left_out() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let secret = add_note(
        &read,
        ids::HTUI_FEAT_1,
        &format!("pasted by a person: {}", credential()),
    )
    .await;
    let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    let notes = of_type(&store, PointType::Note);
    assert!(
        notes
            .iter()
            .all(|p| p.subject.owner() != Owner::Note(secret.id))
    );
    assert!(store.points().iter().all(|p| !p.text.contains("sk-ant")));
    assert_eq!(
        ids_of(&notes),
        BTreeSet::from([note_point_id(ids::NOTE_1, 0), note_point_id(ids::NOTE_2, 0)]),
        "the other notes are indexed"
    );
    assert_eq!(report.points_upserted, store.points().len());
    let again = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(
        again.points_upserted, 0,
        "a left-out note stays out quietly"
    );
}

#[tokio::test]
async fn a_turns_newest_plan_replaces_its_plan_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    append(
        &read,
        &[plan_event(ids::STEP_PLAN, 8, 0, "Ship the indexer")],
    )
    .await;
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_upserted, 1, "{report:?}");
    assert_eq!(report.points_deleted, 0, "nothing stale");
    assert_eq!(guard.asked(), 0);
    let plans: Vec<_> = of_step(&store, ids::STEP_PLAN)
        .into_iter()
        .filter(|p| {
            matches!(
                p.subject,
                Subject::Transcript {
                    kind: EventKind::Plan,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(plans.len(), 1, "{plans:?}");
    assert_eq!(plans[0].id(), plan_point_id(ids::STEP_PLAN, 0));
    assert_eq!(plans[0].subject.seq(), Some(8));
    assert!(plans[0].text.contains("Ship the indexer"));
    assert_eq!(
        seqs(&of_step(&store, ids::STEP_PLAN)),
        BTreeSet::from([0, 1, 8])
    );
    let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!((again.points_upserted, again.points_deleted), (0, 0));
}

#[tokio::test]
async fn points_of_a_gone_note_or_step_are_deleted_after_confirmation() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let ghost_note = Note {
        id: NoteId::new(),
        item_id: ids::HTUI_FEAT_1,
        body: "a note deleted since".into(),
        created_by: ids::USER,
        box_id: None,
        via_step_id: None,
        created_at: Utc::now(),
    };
    store
        .upsert(note_points("FEAT-1", ids::PROJECT_HTUI, &ghost_note))
        .await
        .unwrap();
    let ghost_step = StepTranscript {
        project_id: ids::PROJECT_HTUI,
        item_id: ids::HTUI_FEAT_1,
        run_id: ids::RUN_1,
        step_id: StepId::new(),
        phase: "plan".into(),
        head: 0,
        events: Vec::new(),
    };
    store
        .upsert(transcript_points(
            "FEAT-1",
            &ghost_step,
            &text_event(ghost_step.step_id, 0, 0, "a step gone since"),
        ))
        .await
        .unwrap();
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_deleted, 2, "{report:?}");
    assert_eq!(guard.asked(), 2, "once per loop, each with a batch");
    assert!(
        store
            .points()
            .iter()
            .all(|p| p.subject.owner() != Owner::Note(ghost_note.id)
                && p.subject.owner() != Owner::Step(ghost_step.step_id))
    );
}

#[tokio::test]
async fn a_note_created_after_the_listing_keeps_its_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    assert!(
        before
            .iter()
            .any(|p| p.subject.owner() == Owner::Note(ids::NOTE_1))
    );
    let late = Unlisted {
        note: Some(ids::NOTE_1),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0, "the re-listing kept its points");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// M3 R1 L6: a step the transcript listing missed (created after it) keeps its points, since
/// the heads re-read lists it; the guard is never asked, nothing else being due to go.
#[tokio::test]
async fn a_step_created_after_the_listing_keeps_its_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    assert!(
        before
            .iter()
            .any(|p| p.subject.owner() == Owner::Step(ids::STEP_PLAN))
    );
    let late = Unlisted {
        step: Some(ids::STEP_PLAN),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0, "the heads re-read kept its points");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// The points of a step of `project` that the store does not have, planted as if it were
/// deleted since the last sync; its ID.
async fn plant_ghost_step(store: &MemVectorStore, project: ProjectId) -> StepId {
    let ghost = StepTranscript {
        project_id: project,
        item_id: ItemId::new(),
        run_id: ids::RUN_1,
        step_id: StepId::new(),
        phase: "plan".into(),
        head: 0,
        events: Vec::new(),
    };
    let points = transcript_points(
        "GHOST-1",
        &ghost,
        &text_event(ghost.step_id, 0, 0, "a step gone since"),
    );
    assert_eq!(points.len(), 1);
    store.upsert(points).await.unwrap();
    ghost.step_id
}

/// M3 R1 L6: a guard refusal in the transcripts loop abandons the pass there: neither that
/// project's step orphans nor a later project's are deleted.
#[tokio::test]
async fn a_refused_guard_in_the_transcripts_loop_deletes_no_transcript() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let ghosts = [
        plant_ghost_step(&store, ids::PROJECT_HTUI).await,
        plant_ghost_step(&store, ids::PROJECT_AGY).await,
    ];
    let before = store.points();

    let guard = CountingGuard::answering(false);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert!(report.abandoned);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(
        guard.asked(),
        1,
        "asked once, by the first project's transcripts"
    );
    assert_eq!(store.points(), before);
    for ghost in ghosts {
        assert!(
            store
                .points()
                .iter()
                .any(|p| p.subject.owner() == Owner::Step(ghost))
        );
    }
}

/// M3 R1 L6: rows really deleted from the store (the project with its items, notes and
/// runs; the store deletes no single item) lose their item, note and transcript points at the
/// next reconcile, once the re-listings confirm them gone.
#[tokio::test]
async fn deleted_rows_lose_their_note_and_transcript_points_at_the_next_reconcile() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let held = |point_type| {
        store
            .points()
            .iter()
            .filter(|p| p.point_type() == point_type)
            .count()
    };
    assert!(held(PointType::Note) > 0 && held(PointType::Transcript) > 0);
    read.delete_project(ids::PROJECT_HTUI).await.unwrap();

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert!(!report.abandoned);
    assert_eq!(held(PointType::Note), 0, "the notes' points went");
    assert_eq!(held(PointType::Transcript), 0, "and the transcripts'");
    assert_eq!(held(PointType::Item), 0);
    assert_eq!(guard.asked(), 2, "one batch per loop");
}

#[tokio::test]
async fn sync_changes_indexes_a_new_note_through_its_item() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let since = clock(&read).await;
    let note = add_note(
        &read,
        ids::HTUI_FEAT_1,
        "An incremental note about chunking.",
    )
    .await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    assert_eq!(
        changes.projects[&ids::PROJECT_HTUI].noted_items,
        BTreeSet::from([ids::HTUI_FEAT_1])
    );
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 1, "the new note alone: {report:?}");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 0);
    let point = store
        .points()
        .into_iter()
        .find(|p| p.subject.owner() == Owner::Note(note.id))
        .expect("the new note is indexed");
    assert_eq!(point.key, ids_key(&read).await);
    assert_eq!(point.text, "An incremental note about chunking.");
}

#[tokio::test]
async fn sync_changes_indexes_new_events_without_reading_the_index() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = ids_of(&store.points());
    let heads = read.index_transcript_heads(&s.project_ids).await.unwrap();
    append(
        &read,
        &[
            text_event(ids::STEP_PLAN, 8, 0, "New agent text about the cursor."),
            plan_event(ids::STEP_PLAN, 9, 0, "First newer plan"),
            plan_event(ids::STEP_PLAN, 10, 0, "Second newer plan"),
        ],
    )
    .await;
    let changes = transcripts_since(&read, &s.project_ids, &heads, IndexChanges::default()).await;
    assert!(changes.has_work());

    let counting = Counting::over(&store);
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &counting, &guard)
        .await
        .unwrap();
    assert_eq!(
        counting.reads(),
        0,
        "a transcript-only change reads no index"
    );
    assert_eq!(guard.asked(), 0);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(
        report.points_upserted, 2,
        "the text and the turn's newest plan: {report:?}"
    );
    let after = of_step(&store, ids::STEP_PLAN);
    assert_eq!(seqs(&after), BTreeSet::from([0, 1, 8, 10]));
    assert!(
        before.is_subset(&ids_of(&store.points())),
        "nothing is deleted"
    );
    let plan = after
        .iter()
        .find(|p| p.id() == plan_point_id(ids::STEP_PLAN, 0))
        .unwrap();
    assert!(plan.text.contains("Second newer plan"));
}

#[tokio::test]
async fn sync_changes_reads_rows_without_transcript_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let since = clock(&read).await;
    edit_body(&read, ids::HTUI_FEAT_1, "an edit read through indexed_of").await;
    let changes = changes_since(&read, &s.project_ids, since).await;

    let counting = Counting::over(&store);
    let report = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.items_rebuilt, 1);
    assert_eq!(counting.indexed.load(Ordering::SeqCst), 0);
    assert_eq!(
        *counting.indexed_of.lock().unwrap(),
        vec![BTreeSet::from([
            "item",
            "document",
            "requirement",
            "note",
            "memory"
        ])]
    );
}

#[tokio::test]
async fn after_sync_changes_a_full_sync_writes_no_note_or_transcript_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    let since = clock(&read).await;
    let heads = read
        .index_transcript_heads(&both.project_ids)
        .await
        .unwrap();
    add_note(&read, ids::HTUI_FEAT_1, "A note between two reconciles.").await;
    append(
        &read,
        &[
            text_event(ids::STEP_PLAN, 8, 0, "Text between two reconciles."),
            plan_event(ids::STEP_PLAN, 9, 0, "A newer plan"),
            text_event(ids::STEP_PLAN, 10, 1, "A new turn's text."),
            plan_event(ids::STEP_PLAN, 11, 1, "The new turn's plan"),
        ],
    )
    .await;
    let changes = transcripts_since(
        &read,
        &both.project_ids,
        &heads,
        changes_since(&read, &both.project_ids, since).await,
    )
    .await;
    let report = Indexer::sync_changes(&read, &both, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 5, "{report:?}");

    let full = Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(full.points_upserted, 0, "{full:?}");
    assert_eq!(full.points_deleted, 0);
}
