//! The `memory` topic of `tests`.
#![cfg(test)]

use super::*;

// MOD-167 M1 T3: memory entries, one point each, active ones only.

fn new_memory(kind: MemoryKind, subject: &str, body: &str) -> NewMemoryEntry {
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    NewMemoryEntry {
        id: MemoryEntryId::new(),
        kind,
        subject: MemorySubject::new(subject, &scrubber).expect("a plain subject"),
        body: MemoryBody::new(body, &scrubber).expect("a plain body"),
        created_by: ids::USER,
        box_id: None,
    }
}

async fn add_memory(
    read: &MemStore,
    project: ProjectId,
    kind: MemoryKind,
    subject: &str,
    body: &str,
) -> MemoryEntry {
    read.create_memory_entry(project, new_memory(kind, subject, body))
        .await
        .expect("the store takes the entry")
}

async fn retire_memory(read: &MemStore, entry: &MemoryEntry) {
    read.retire_memory_entry(entry.id, entry.version, ids::USER, None)
        .await
        .expect("the entry is live");
}

async fn amend_memory_body(read: &MemStore, entry: &MemoryEntry, body: &str) -> MemoryEntry {
    let scrubber = MinimalScrubber::new(Vec::<String>::new());
    let patch = MemoryPatch {
        body: Some(MemoryBody::new(body, &scrubber).expect("a plain body")),
        author_id: ids::USER,
        ..MemoryPatch::default()
    };
    match read
        .amend_memory_entry(entry.id, entry.version, patch)
        .await
        .expect("the entry is live")
    {
        MemoryUpdate::Updated(head) => head,
        MemoryUpdate::Diverged { .. } => panic!("the version is the entry's"),
    }
}

fn memory_of(store: &MemVectorStore, id: MemoryEntryId) -> Vec<ConceptPoint> {
    store
        .points()
        .into_iter()
        .filter(|p| p.subject.owner() == Owner::Memory(id))
        .collect()
}

fn memory_owners(store: &MemVectorStore) -> BTreeSet<MemoryEntryId> {
    of_type(store, PointType::Memory)
        .iter()
        .filter_map(|p| p.subject.owner().memory())
        .collect()
}

/// The one point of `entry`, whose `scope` and `key` the test names.
fn memory_point_of(store: &MemVectorStore, entry: &MemoryEntry) -> ConceptPoint {
    let [point]: [ConceptPoint; 1] = memory_of(store, entry.id)
        .try_into()
        .expect("one point per entry");
    point
}

/// S2, S3: an active entry of each project is one point under its own ID, its project and the
/// project's slug; an entry of a workspace's scope row says so and is filed under `@platform`.
#[tokio::test]
async fn the_first_sync_indexes_each_active_entry_once_under_its_project() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let gotcha = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target/ when the sqlx offline data goes stale.",
    )
    .await;
    let fact = add_memory(
        &read,
        ids::PROJECT_AGY,
        MemoryKind::Fact,
        "Agy hosts",
        "agy runs on the build box.",
    )
    .await;
    let decision = add_memory(
        &read,
        ids::PROJECT_SCOPE_PLATFORM,
        MemoryKind::Decision,
        "Error crates",
        "Library crates use thiserror; binaries use anyhow.",
    )
    .await;
    let wide =
        workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
    assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));

    let report = Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, store.points().len());
    assert_eq!(of_type(&store, PointType::Memory).len(), 3);
    for (entry, scope) in [
        (&gotcha, MemoryScope::Project),
        (&fact, MemoryScope::Project),
        (&decision, MemoryScope::Workspace),
    ] {
        let slug = read.project(entry.project_id).await.unwrap().unwrap().slug;
        let point = memory_point_of(&store, entry);
        assert_eq!(point.id(), memory_point_id(entry.id));
        assert_eq!(point.key, slug);
        assert_eq!(point.project_id, entry.project_id);
        assert_eq!(point.updated_at, entry.updated_at);
        assert_eq!(
            point.text,
            format!("{}\n\n{}", entry.subject, entry.body),
            "S2: the subject, a blank line, the body"
        );
        assert_eq!(
            point.subject,
            Subject::Memory {
                id: entry.id,
                kind: entry.kind,
                scope,
                version: entry.version,
                source: MemorySource::Person,
                trusted: false,
                subject: entry.subject.clone(),
                body: entry.body.clone(),
            }
        );
    }
    assert_eq!(memory_point_of(&store, &decision).key, "@platform");
}

/// MOD-167 M1 F1 R1: the point carries the entry's source and its trust mark, whoever wrote
/// it; a run's entry says `run`, and a person marking it trusted moves both.
#[tokio::test]
async fn a_memory_point_carries_the_entrys_source_and_trust() {
    let read = MemStore::demo();
    let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
    let entry = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Trust",
        "Plain.",
    )
    .await;
    let marks = |entry: &MemoryEntry| match memory_point(&owner, entry).unwrap().subject {
        Subject::Memory {
            source, trusted, ..
        } => (source, trusted),
        other => panic!("not a memory subject: {other:?}"),
    };
    assert_eq!(marks(&entry), (MemorySource::Person, false));
    let run_written = MemoryEntry {
        source: MemorySource::Run,
        ..entry.clone()
    };
    assert_eq!(marks(&run_written), (MemorySource::Run, false));
    let trusted = MemoryEntry {
        freshness: MemoryFreshness {
            trusted: true,
            ..entry.freshness.clone()
        },
        ..run_written
    };
    assert_eq!(marks(&trusted), (MemorySource::Run, true));
}

/// MOD-167 M1 F1 R1: a trust change is a store write that moves `version`, so the version-only
/// in-step test is enough: the next sync rebuilds the point with the new mark, and only it.
#[tokio::test]
async fn marking_an_entry_trusted_rebuilds_its_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let entry = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Trust",
        "Plain.",
    )
    .await;
    let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let steady_before = memory_point_of(&store, &steady);
    assert!(matches!(
        memory_point_of(&store, &entry).subject,
        Subject::Memory { trusted: false, .. }
    ));

    let MemoryUpdate::Updated(head) = read
        .set_memory_trusted(entry.id, entry.version, true, ids::USER, None)
        .await
        .expect("the entry is live")
    else {
        panic!("the version is the entry's");
    };
    assert!(head.freshness.trusted);
    assert!(
        head.version > entry.version,
        "a trust change moves the version the indexer compares"
    );
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_upserted, 1, "{report:?}");
    assert_eq!(report.points_deleted, 0);
    assert!(matches!(
        memory_point_of(&store, &entry).subject,
        Subject::Memory { trusted: true, version, .. } if version == head.version
    ));
    assert_eq!(memory_point_of(&store, &steady), steady_before);
}

/// S5: only an active entry is indexed; a suspect, a retired and a superseded one are not,
/// and the entry that replaced the superseded one is.
#[tokio::test]
async fn suspect_retired_and_superseded_entries_get_no_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let live = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Live",
        "In force.",
    )
    .await;
    let suspect = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Doubted",
        "A pin moved.",
    )
    .await;
    let retired = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Retired",
        "A person retired it.",
    )
    .await;
    let old = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Replaced",
        "The old text.",
    )
    .await;
    read.flag_memory_suspect(
        suspect.id,
        suspect.version,
        SuspectReason::Pin,
        None,
        Utc::now(),
    )
    .await
    .expect("an active entry can be flagged");
    retire_memory(&read, &retired).await;
    let MemorySupersede::Superseded { new, .. } = read
        .supersede_memory_entry(
            old.id,
            old.version,
            new_memory(MemoryKind::Fact, "Replaced", "The new text."),
        )
        .await
        .expect("the old entry is live")
    else {
        panic!("the version is the entry's");
    };

    Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(memory_owners(&store), BTreeSet::from([live.id, new.id]));
}

#[tokio::test]
async fn a_second_sync_writes_no_memory_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    assert_eq!(memory_owners(&store).len(), 2);

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 0);
    assert_eq!(store.points(), before);
}

/// S6: an amended entry is rebuilt alone, under the same ID with the new version.
#[tokio::test]
async fn an_amended_entry_is_rebuilt_alone_under_the_same_id() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let amended = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let steady_before = memory_point_of(&store, &steady);

    let head = amend_memory_body(&read, &amended, "A body about quokkas.").await;
    assert_eq!(head.version, amended.version + 1);
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_upserted, 1, "{report:?}");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(
        guard.asked(),
        0,
        "a rebuild under the same ID deletes nothing"
    );

    let point = memory_point_of(&store, &amended);
    assert_eq!(point.id(), memory_point_id(amended.id));
    assert_eq!(point.text, "One\n\nA body about quokkas.");
    assert!(matches!(
        point.subject,
        Subject::Memory { version, ref body, .. }
            if version == head.version && body == "A body about quokkas."
    ));
    assert_eq!(memory_point_of(&store, &steady), steady_before);
}

/// S6: a retire moves the entry out of the active listing, so its point is an orphan the
/// re-listing confirms gone.
#[tokio::test]
async fn retiring_an_entry_removes_its_point_at_the_next_sync() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let gone = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let kept = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(memory_owners(&store), BTreeSet::from([gone.id, kept.id]));

    retire_memory(&read, &gone).await;
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_deleted, 1, "{report:?}");
    assert_eq!(report.points_upserted, 0);
    assert_eq!(guard.asked(), 1);
    assert_eq!(memory_owners(&store), BTreeSet::from([kept.id]));
}

/// S6: a project deleted from the store takes its entries with it, and the reconcile removes
/// their points; another project's stay.
#[tokio::test]
async fn a_deleted_projects_entries_lose_their_points_at_the_reconcile() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let doomed = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let kept = add_memory(&read, ids::PROJECT_AGY, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(memory_owners(&store), BTreeSet::from([doomed.id, kept.id]));

    read.delete_project(ids::PROJECT_HTUI).await.unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert!(!report.abandoned);
    assert_eq!(memory_owners(&store), BTreeSet::from([kept.id]));
}

// MOD-167 M2 T4: the near-duplicate check, after the rows.

/// The `(entry, version)` pairs among `entries` that `read` holds a check for, in the
/// collection of `s`, made with `embedder` (plan S2, S6, S7).
async fn checks_of(
    read: &MemStore,
    s: &Scope,
    embedder: &crate::embed::EmbedderIdentity,
    entries: &[MemoryEntryId],
) -> BTreeSet<(MemoryEntryId, i32)> {
    read.memory_neighbour_checks(
        &IndexedCollection::Workspace(s.workspace_id),
        &serde_json::to_value(embedder).unwrap(),
        entries,
    )
    .await
    .unwrap()
}

/// S4, S6, S7: the first sync records one check per active entry of the scope at its version,
/// keyed by the workspace's collection and the vector store's embedder. Each lists at most
/// [`MEMORY_NEIGHBOURS`] neighbours, never itself, and a scope-row entry is among a project
/// entry's.
#[tokio::test]
async fn the_first_sync_records_one_neighbour_check_per_active_entry() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let asked = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target when the sqlx offline data goes stale.",
    )
    .await;
    let twin = add_memory(
        &read,
        ids::PROJECT_SCOPE_PLATFORM,
        MemoryKind::Decision,
        "Build cache reset",
        "Clear target when the sqlx offline data goes stale on any box.",
    )
    .await;
    let mut all = vec![asked.clone(), twin.clone()];
    for (project, subject, body) in [
        (
            ids::PROJECT_HTUI,
            "Error crates",
            "Library crates use thiserror.",
        ),
        (
            ids::PROJECT_HTUI,
            "Test runner",
            "Run nextest for the gate.",
        ),
        (ids::PROJECT_AGY, "Agy hosts", "agy runs elsewhere."),
        (ids::PROJECT_AGY, "Pane keys", "Every key is configurable."),
        (
            ids::PROJECT_AGY,
            "Postgres port",
            "The test database listens on 5440.",
        ),
    ] {
        all.push(add_memory(&read, project, MemoryKind::Fact, subject, body).await);
    }
    let wide =
        workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
    assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));

    Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .unwrap();
    let identity = MemVectorStore::embedder_identity();
    let every: Vec<MemoryEntryId> = all.iter().map(|entry| entry.id).collect();
    assert_eq!(
        checks_of(&read, &wide, &identity, &every).await,
        all.iter().map(|entry| (entry.id, entry.version)).collect()
    );
    // The key is the workspace's collection and the store's embedder, nothing else.
    let other = crate::embed::EmbedderIdentity::hash(384);
    assert!(checks_of(&read, &wide, &other, &every).await.is_empty());
    assert!(
        read.memory_neighbour_checks(
            &IndexedCollection::Global,
            &serde_json::to_value(&identity).unwrap(),
            &every,
        )
        .await
        .unwrap()
        .is_empty()
    );
    for entry in &all {
        let rows = read
            .memory_neighbours(entry.id)
            .await
            .unwrap()
            .expect("a checked entry");
        assert_eq!(
            rows.len(),
            usize::try_from(MEMORY_NEIGHBOURS).unwrap(),
            "{rows:?}"
        );
        assert!(rows.iter().all(|row| row.entry != entry.id), "never itself");
    }
    let rows = read.memory_neighbours(asked.id).await.unwrap().unwrap();
    assert!(
        rows.iter().any(|row| row.entry == twin.id),
        "the scope row's entry is a neighbour: {rows:?}"
    );
}

/// S4: a check once made for `(entry, version)` is not made again: a second sync makes no
/// neighbour query and leaves the rows as they were.
#[tokio::test]
async fn a_second_sync_makes_no_neighbour_query() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = (
        read.memory_neighbours(one.id).await.unwrap(),
        read.memory_neighbours(two.id).await.unwrap(),
    );
    assert!(before.0.is_some() && before.1.is_some());

    let counting = Counting::over(&store);
    let report = Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 0);
    assert_eq!(
        before,
        (
            read.memory_neighbours(one.id).await.unwrap(),
            read.memory_neighbours(two.id).await.unwrap(),
        )
    );
}

/// S2, S4: an amended entry is checked again at its new version, alone, and the old
/// version's check stays.
#[tokio::test]
async fn an_amended_entry_is_checked_again_and_the_old_versions_check_stays() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let amended = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let head = amend_memory_body(&read, &amended, "An amended body.").await;
    assert!(head.version > amended.version);

    let counting = Counting::over(&store);
    Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(
        counting.neighbour_queries.load(Ordering::SeqCst),
        1,
        "the amended entry alone"
    );
    assert_eq!(
        checks_of(
            &read,
            &s,
            &MemVectorStore::embedder_identity(),
            &[amended.id, steady.id]
        )
        .await,
        BTreeSet::from([
            (amended.id, amended.version),
            (amended.id, head.version),
            (steady.id, steady.version),
        ])
    );
}

/// S4: a suspect, a retired and a superseded entry, and one whose text a credential rule
/// refuses (no point is built), are not checked; the live entry and the superseding one are.
#[tokio::test]
async fn an_entry_without_a_point_is_not_checked() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let live = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Live",
        "In force.",
    )
    .await;
    let suspect = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Doubted",
        "A pin moved.",
    )
    .await;
    let retired = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Retired",
        "A person retired it.",
    )
    .await;
    let old = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Replaced",
        "The old text.",
    )
    .await;
    let leaked = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Leaked",
        "Looks plain when it is written.",
    )
    .await;
    read.flag_memory_suspect(
        suspect.id,
        suspect.version,
        SuspectReason::Pin,
        None,
        Utc::now(),
    )
    .await
    .expect("an active entry can be flagged");
    retire_memory(&read, &retired).await;
    let MemorySupersede::Superseded { new, .. } = read
        .supersede_memory_entry(
            old.id,
            old.version,
            new_memory(MemoryKind::Fact, "Replaced", "The new text."),
        )
        .await
        .expect("the old entry is live")
    else {
        panic!("the version is the entry's");
    };

    // A rule added since refuses the leaked entry's text, so no point is built for it.
    let refusing = Unlisted {
        memory_tainted: Some((leaked.id, 0)),
        ..Unlisted::over(&read)
    };
    Indexer::sync(&refusing, &s, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(memory_owners(&store), BTreeSet::from([live.id, new.id]));
    let every = [live.id, suspect.id, retired.id, old.id, new.id, leaked.id];
    assert_eq!(
        checks_of(&read, &s, &MemVectorStore::embedder_identity(), &every).await,
        BTreeSet::from([(live.id, live.version), (new.id, new.version)])
    );
}

/// S4: the incremental pass checks a new entry in the pass that builds it, and a listed
/// in-step entry that has no check (one an M1 reconcile indexed); an entry it is not given
/// stays unchecked.
#[tokio::test]
async fn sync_changes_checks_a_new_entry_and_a_listed_in_step_one_with_no_check() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let era = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Era",
        "Indexed before checks existed.",
    )
    .await;
    let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
    store
        .upsert(vec![memory_point(&owner, &era).expect("a plain text")])
        .await
        .unwrap();
    let fresh = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Lesson,
        "Fresh",
        "Written after the last pass.",
    )
    .await;
    let unlisted = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Unlisted",
        "No pass was told about it.",
    )
    .await;
    let changes = IndexChanges {
        projects: BTreeMap::from([(
            ids::PROJECT_HTUI,
            ProjectChanges {
                memory_entries: BTreeSet::from([era.id, fresh.id]),
                ..ProjectChanges::default()
            },
        )]),
    };

    let counting = Counting::over(&store);
    let report = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 1, "{report:?}");
    assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 2);
    let identity = MemVectorStore::embedder_identity();
    assert_eq!(
        checks_of(&read, &s, &identity, &[era.id, fresh.id, unlisted.id]).await,
        BTreeSet::from([(era.id, era.version), (fresh.id, fresh.version)])
    );
    let rows = read.memory_neighbours(era.id).await.unwrap().unwrap();
    assert_eq!(
        rows.iter().map(|row| row.entry).collect::<Vec<_>>(),
        vec![fresh.id],
        "the check runs after the pass's own upserts"
    );

    let again = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(again.points_upserted, 0, "{again:?}");
    assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 2);
}

/// S4: a pass its guard abandons records no check, on the full reconcile and on the
/// incremental pass; the next granted pass does.
#[tokio::test]
async fn an_abandoned_pass_records_no_neighbour_check() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let identity = MemVectorStore::embedder_identity();
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;

    let guard = CountingGuard::answering(false);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert!(report.abandoned);
    assert_eq!(memory_owners(&store), BTreeSet::from([one.id, two.id]));
    assert!(
        checks_of(&read, &s, &identity, &[one.id, two.id])
            .await
            .is_empty()
    );
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(
        checks_of(&read, &s, &identity, &[one.id, two.id])
            .await
            .len(),
        2
    );

    let since = clock(&read).await;
    let three = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Three",
        "Third.",
    )
    .await;
    retire_memory(&read, &two).await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    let guard = CountingGuard::answering(false);
    let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert!(report.abandoned);
    assert!(
        checks_of(&read, &s, &identity, &[three.id])
            .await
            .is_empty()
    );
    Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(
        checks_of(&read, &s, &identity, &[three.id]).await,
        BTreeSet::from([(three.id, three.version)])
    );
}

/// S2, S7: a store whose embedder differs holds a collection built under another model, so
/// every entry is checked again and the rows are replaced; the same embedder then checks
/// nothing more.
#[tokio::test]
async fn a_store_with_another_embedder_checks_every_entry_again() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    let both = [one.id, two.id];
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let first = MemVectorStore::embedder_identity();
    assert_eq!(checks_of(&read, &s, &first, &both).await.len(), 2);

    let other = crate::embed::EmbedderIdentity::hash(384);
    let swapped = Counting {
        embedder: Some(other.clone()),
        ..Counting::over(&store)
    };
    let report = Indexer::sync(&read, &s, &swapped, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(swapped.neighbour_queries.load(Ordering::SeqCst), 2);
    assert_eq!(
        checks_of(&read, &s, &other, &both).await,
        BTreeSet::from([(one.id, one.version), (two.id, two.version)])
    );
    assert!(
        checks_of(&read, &s, &first, &both).await.is_empty(),
        "the rows were replaced, not added"
    );

    Indexer::sync(&read, &s, &swapped, &Unguarded)
        .await
        .unwrap();
    assert_eq!(swapped.neighbour_queries.load(Ordering::SeqCst), 2);
}

/// D3: two near-identical entries are each other's neighbour, and the sync changes neither:
/// state, version, subject and body are as they were.
#[tokio::test]
async fn a_check_never_changes_an_entry() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache",
        "Clear target when the sqlx offline data goes stale.",
    )
    .await;
    let two = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "Build cache reset",
        "Clear target when the sqlx offline data goes stale!",
    )
    .await;
    let before = read
        .memory_entries(ids::PROJECT_HTUI, None)
        .await
        .unwrap()
        .unwrap();

    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let changes = listing_memory(ids::PROJECT_HTUI, &[one.id, two.id]);
    Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
        .await
        .unwrap();

    let after = read
        .memory_entries(ids::PROJECT_HTUI, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before, after);
    let rows = read.memory_neighbours(one.id).await.unwrap().unwrap();
    assert_eq!(rows.first().map(|row| row.entry), Some(two.id), "{rows:?}");
    assert!(rows[0].cosine > 0.9, "{rows:?}");
}

/// A hand-built change set: `project` with these memory entries.
fn listing_memory(project: ProjectId, entries: &[MemoryEntryId]) -> IndexChanges {
    IndexChanges {
        projects: BTreeMap::from([(
            project,
            ProjectChanges {
                memory_entries: entries.iter().copied().collect(),
                ..ProjectChanges::default()
            },
        )]),
    }
}

/// S9: a failing neighbour query fails the pass with no row written for that entry, and the
/// next sync, which looks for the missing check, records it.
#[tokio::test]
async fn a_failing_neighbour_query_fails_the_pass_and_the_next_sync_checks() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    let both = [one.id, two.id];
    let identity = MemVectorStore::embedder_identity();

    let counting = Counting::over(&store);
    counting.neighbours_fail.store(true, Ordering::SeqCst);
    let err = Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .expect_err("the failed query fails the pass");
    assert!(matches!(err, StoreError::Backend(_)), "{err:?}");
    assert_eq!(memory_owners(&store), BTreeSet::from(both));
    assert!(checks_of(&read, &s, &identity, &both).await.is_empty());

    // The failed pass ended before the transcripts loop, so the next one still writes those.
    counting.neighbours_fail.store(false, Ordering::SeqCst);
    let queries = counting.neighbour_queries.load(Ordering::SeqCst);
    Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(
        counting.neighbour_queries.load(Ordering::SeqCst),
        queries + 2
    );
    assert_eq!(
        checks_of(&read, &s, &identity, &both).await,
        BTreeSet::from([(one.id, one.version), (two.id, two.version)])
    );
}

/// MOD-167 M2 F1 L1, L2: a store that holds no point for a selected entry answers `None`, which
/// is a skip and not a failed pass: no row for that entry, every other entry checked, the
/// transcripts indexed, and the next pass asks for the missing check again.
#[tokio::test]
async fn an_entry_with_no_point_is_skipped_and_the_pass_goes_on() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    let three = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Three",
        "Third.",
    )
    .await;
    let all = [one.id, two.id, three.id];
    let identity = MemVectorStore::embedder_identity();

    let counting = Counting::over(&store);
    counting.no_point.lock().unwrap().insert(two.id);
    Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .expect("a missing point does not fail the pass");
    assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 3);
    assert_eq!(
        checks_of(&read, &s, &identity, &all).await,
        BTreeSet::from([(one.id, one.version), (three.id, three.version)]),
        "no row for the entry with no point"
    );
    assert_eq!(read.memory_neighbours(two.id).await.unwrap(), None);
    assert!(
        !of_type(&store, PointType::Transcript).is_empty(),
        "the transcripts loop still ran"
    );

    // No check exists for it, so the next pass asks again and records it once a point is there.
    counting.no_point.lock().unwrap().clear();
    Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .unwrap();
    assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 4);
    assert_eq!(
        checks_of(&read, &s, &identity, &all).await,
        BTreeSet::from([
            (one.id, one.version),
            (two.id, two.version),
            (three.id, three.version)
        ])
    );
}

/// MOD-167 M2 F1 L1: a score that is not finite is dropped from the answer before it is
/// recorded (both stores refuse one as a constraint violation), and the rest is recorded.
#[tokio::test]
async fn a_non_finite_score_is_dropped_and_the_rest_recorded() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
    let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    let three = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Three",
        "Third.",
    )
    .await;

    let counting = Counting::over(&store);
    counting.nan_score.store(true, Ordering::SeqCst);
    Indexer::sync(&read, &s, &counting, &Unguarded)
        .await
        .expect("the non-finite score is dropped, not recorded");
    for entry in [&one, &two, &three] {
        let rows = read
            .memory_neighbours(entry.id)
            .await
            .unwrap()
            .expect("a checked entry");
        assert_eq!(rows.len(), 1, "two neighbours, one dropped: {rows:?}");
        assert!(rows.iter().all(|row| row.cosine.is_finite()), "{rows:?}");
    }
}

/// S6: the incremental pass indexes a new entry, rebuilds an amended one and removes a retired
/// one's point, and reads no transcript: its one index read names no `transcript` type.
#[tokio::test]
async fn sync_changes_indexes_amends_and_retires_memory_entries() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let amended = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let retired = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    let steady = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Three",
        "Third.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let steady_before = memory_point_of(&store, &steady);
    let since = clock(&read).await;

    let fresh = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Lesson,
        "Four",
        "Fourth.",
    )
    .await;
    let head = amend_memory_body(&read, &amended, "An amended body.").await;
    retire_memory(&read, &retired).await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    assert_eq!(
        changes.projects[&ids::PROJECT_HTUI].memory_entries,
        BTreeSet::from([fresh.id, amended.id, retired.id])
    );

    let counting = Counting::over(&store);
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &counting, &guard)
        .await
        .unwrap();
    assert_eq!(counting.indexed.load(Ordering::SeqCst), 0);
    let reads = counting.indexed_of.lock().unwrap().clone();
    assert_eq!(reads.len(), 1, "one read of the project's points");
    assert!(reads[0].contains("memory") && !reads[0].contains("transcript"));
    assert_eq!(report.points_upserted, 2, "{report:?}");
    assert_eq!(report.points_deleted, 1);
    assert_eq!(guard.asked(), 1);
    assert_eq!(
        memory_owners(&store),
        BTreeSet::from([fresh.id, amended.id, steady.id])
    );
    assert!(matches!(
        memory_point_of(&store, &amended).subject,
        Subject::Memory { version, .. } if version == head.version
    ));
    assert_eq!(memory_point_of(&store, &steady), steady_before);

    let again = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(again.points_upserted, 0, "{again:?}");
    assert_eq!(again.points_deleted, 0);
}

/// S6: a listed entry that is not active (suspect here) has its held point doomed, though the
/// store has just answered for the row: no orphan check.
#[tokio::test]
async fn sync_changes_removes_the_point_of_an_entry_that_went_suspect() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let doubted = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let since = clock(&read).await;
    read.flag_memory_suspect(
        doubted.id,
        doubted.version,
        SuspectReason::Pin,
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    let changes = changes_since(&read, &s.project_ids, since).await;

    let report = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_deleted, 1, "{report:?}");
    assert!(memory_of(&store, doubted.id).is_empty());
}

/// MOD-159 D6: as an item, an entry created after the listing keeps its point, because the
/// re-listing finds it.
#[tokio::test]
async fn a_memory_entry_created_after_the_listing_keeps_its_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let late = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    assert_eq!(memory_owners(&store), BTreeSet::from([late.id]));

    let unlisted = Unlisted {
        memory: Some(late.id),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&unlisted, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0, "nothing is to go");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// S5: a store that cannot list memory ("not available here") indexes nothing and dooms
/// nothing: the points already held stay.
#[tokio::test]
async fn an_unavailable_memory_listing_deletes_no_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();

    let blind = Unlisted {
        memory_unavailable: true,
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&blind, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// F1 R4: the incremental pass lists nothing either when the store cannot list memory: an
/// entry created, amended or retired since indexes nothing and dooms nothing, and the guard is
/// never asked.
#[tokio::test]
async fn sync_changes_with_an_unavailable_memory_listing_indexes_and_dooms_nothing() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let amended = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let retired = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    let since = clock(&read).await;
    add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Lesson,
        "Three",
        "Third.",
    )
    .await;
    amend_memory_body(&read, &amended, "An amended body.").await;
    retire_memory(&read, &retired).await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    assert_eq!(changes.projects[&ids::PROJECT_HTUI].memory_entries.len(), 3);

    let blind = Unlisted {
        memory_unavailable: true,
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&blind, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 0);
    assert_eq!(store.points(), before);
}

/// F1 R4: an entry of a workspace's scope row, on the incremental pass, is filed under
/// `@<slug>` with the `workspace` scope, as the full reconcile files it.
#[tokio::test]
async fn sync_changes_indexes_a_scope_rows_entry_under_the_workspace_scope() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let wide =
        workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
    assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));
    Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .unwrap();
    assert!(memory_owners(&store).is_empty());
    let since = clock(&read).await;
    let decision = add_memory(
        &read,
        ids::PROJECT_SCOPE_PLATFORM,
        MemoryKind::Decision,
        "Error crates",
        "Library crates use thiserror; binaries use anyhow.",
    )
    .await;
    let changes = changes_since(&read, &wide.project_ids, since).await;

    let report = Indexer::sync_changes(&read, &wide, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_upserted, 1, "{report:?}");
    let point = memory_point_of(&store, &decision);
    assert_eq!(point.key, "@platform");
    assert_eq!(point.project_id, ids::PROJECT_SCOPE_PLATFORM);
    assert!(matches!(
        point.subject,
        Subject::Memory {
            scope: MemoryScope::Workspace,
            ..
        }
    ));
}

/// F1 R2: a held point is in step by `version`, but the full reconcile still checks the text
/// again, as it does a note's: an entry whose text a credential rule added since now refuses
/// loses its point, and nothing is upserted. Another entry's point stays.
#[tokio::test]
async fn a_held_in_step_entry_whose_text_a_rule_now_refuses_loses_its_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let leaked = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let steady_before = memory_point_of(&store, &steady);
    assert_eq!(
        memory_owners(&store),
        BTreeSet::from([leaked.id, steady.id])
    );

    // The entry's version is the point's: only the credential rule moved.
    let refusing = Unlisted {
        memory_tainted: Some((leaked.id, 0)),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&refusing, &s, &store, &guard).await.unwrap();
    assert_eq!(report.points_upserted, 0, "{report:?}");
    assert_eq!(report.points_deleted, 1);
    assert_eq!(guard.asked(), 1);
    assert!(memory_of(&store, leaked.id).is_empty());
    assert_eq!(memory_point_of(&store, &steady), steady_before);

    let again = Indexer::sync(&refusing, &s, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(again.points_upserted, 0, "{again:?}");
    assert_eq!(again.points_deleted, 0);
}

/// F1 R2: a refused guard deletes no point the re-scrub doomed; the next granted pass does.
#[tokio::test]
async fn a_refused_guard_keeps_the_point_a_rule_now_refuses_until_a_granted_pass() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let leaked = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();

    let refusing = Unlisted {
        memory_tainted: Some((leaked.id, 0)),
        ..Unlisted::over(&read)
    };
    let refused = CountingGuard::answering(false);
    let report = Indexer::sync(&refusing, &s, &store, &refused)
        .await
        .unwrap();
    assert!(report.abandoned);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);

    let report = Indexer::sync(&refusing, &s, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_deleted, 1, "{report:?}");
    assert!(memory_of(&store, leaked.id).is_empty());
}

/// F1 R3: an entry amended to a new version whose text a credential rule now refuses has no
/// point to build (`built_memory`'s `None` branch): the held point is deleted, nothing is
/// upserted, on the full reconcile and on the incremental pass alike.
#[tokio::test]
async fn an_entry_rebuilt_at_a_new_version_with_a_refused_text_loses_its_held_point() {
    let s = scope(vec![ids::PROJECT_HTUI]);
    for incremental in [false, true] {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let leaked = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let steady_before = memory_point_of(&store, &steady);
        let since = clock(&read).await;
        let head = amend_memory_body(&read, &leaked, "An amended body.").await;

        let refusing = Unlisted {
            memory_tainted: Some((leaked.id, 0)),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = if incremental {
            let changes = changes_since(&read, &s.project_ids, since).await;
            Indexer::sync_changes(&refusing, &s, &changes, &store, &guard)
                .await
                .unwrap()
        } else {
            Indexer::sync(&refusing, &s, &store, &guard).await.unwrap()
        };
        assert!(head.version > leaked.version);
        assert_eq!(
            report.points_upserted, 0,
            "incremental {incremental}: {report:?}"
        );
        assert_eq!(report.points_deleted, 1, "incremental {incremental}");
        assert_eq!(guard.asked(), 1);
        assert!(memory_of(&store, leaked.id).is_empty());
        assert_eq!(memory_point_of(&store, &steady), steady_before);
    }
}

/// S2: the text passes `indexable`, so an entry whose text still matches a credential rule
/// (a rule added to the scrubber since it was written) has no point.
#[tokio::test]
async fn an_entry_whose_text_holds_a_credential_has_no_point() {
    let read = MemStore::demo();
    let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
    let entry = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Fact,
        "Token",
        "Plain.",
    )
    .await;
    assert!(memory_point(&owner, &entry).is_some());

    let leaky = MemoryEntry {
        body: format!("pasted by a person: {}", credential()),
        ..entry
    };
    assert_eq!(memory_point(&owner, &leaky), None);
}

/// MOD-159 D6: a refused guard deletes no memory point, and the next granted pass does.
#[tokio::test]
async fn a_refused_guard_deletes_no_memory_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let gone = add_memory(
        &read,
        ids::PROJECT_HTUI,
        MemoryKind::Gotcha,
        "One",
        "First.",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    retire_memory(&read, &gone).await;
    let before = store.points();

    let refused = CountingGuard::answering(false);
    let report = Indexer::sync(&read, &s, &store, &refused).await.unwrap();
    assert!(report.abandoned);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(refused.asked(), 1);
    assert_eq!(store.points(), before);

    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_deleted, 1);
    assert!(memory_of(&store, gone.id).is_empty());
}
