//! The `run_admission` topic of `pg_criteria`.

use super::*;

/// Plan D6: two writers arriving together at one `(item, kind)` get consecutive versions, never
/// the same one.
///
/// The conformance case `write_document_allocates_its_version` delegates this here: `MemStore`
/// holds a `RwLock` and cannot show it. What makes it hold on Postgres is the
/// `SELECT 1 FROM item ... FOR UPDATE` `write_document` takes before its
/// `COALESCE(MAX(version), 0) + 1` — the row the second writer would otherwise have to wait for
/// does not exist in `document` yet, so the parent is the only row both contend on. Without that
/// lock both statements read `MAX(version) = 2` and both write `3`.
#[tokio::test(flavor = "multi_thread")]
async fn document_versions_do_not_collide_under_contention() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let left = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let right = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("third pool")
        .store;

    let plan = |title: &str| htui_core::model::NewDocument {
        id: htui_core::model::DocumentId::new(),
        item_id: ids::HTUI_FEAT_1,
        kind: "plan".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    };

    let (one, two) = tokio::join!(
        left.write_document(plan("Left")),
        right.write_document(plan("Right")),
    );
    let mut versions = [
        one.expect("the first write must not fail").version,
        two.expect("the second write must not fail").version,
    ];
    versions.sort_unstable();
    assert_eq!(
        versions,
        [3, 4],
        "the fixture holds plan v1 and v2, so the two concurrent writers take 3 and 4 - never 3 \
         twice (plan D6)"
    );

    let stored = sqlx::query_scalar!(
        "SELECT version FROM document WHERE item_id = $1 AND kind = 'plan' ORDER BY version",
        ids::HTUI_FEAT_1.as_uuid(),
    )
    .fetch_all(&db.pool)
    .await
    .expect("read the versions back");
    assert_eq!(
        stored,
        vec![1, 2, 3, 4],
        "and the table agrees: no gap, no repeat"
    );

    db.drop_db().await;
}

/// MOD-144 Δ8 (Postgres only): "one live graph run per item" is `create_run`'s check under the
/// item's `FOR UPDATE`, backed by `uq_run_item_live`. Two creates for one item queued behind a
/// held item lock serialise on it: the first in line admits, the second reads the first's run
/// and is refused with `startable`'s sentence, and the item holds exactly one live graph run.
#[tokio::test(flavor = "multi_thread")]
async fn two_creates_racing_on_one_item_admit_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let mut holder = db.pool.begin().await.expect("begin the item holder");
    sqlx::query("SELECT 1 FROM item WHERE id = $1 FOR UPDATE")
        .bind(item.as_uuid())
        .execute(&mut *holder)
        .await
        .expect("lock the item row");
    let spawn_create = || {
        let store = db.store.clone();
        tokio::spawn(async move { store.create_run(race_run(item)).await })
    };
    let first = spawn_create();
    lock_waiters(&db.pool, 1).await;
    let second = spawn_create();
    lock_waiters(&db.pool, 2).await;
    holder.rollback().await.expect("release the item row");

    let first = first.await.expect("the first create task");
    let second = second.await.expect("the second create task");
    let admitted = first.expect("the first in line admits");
    match second {
        Err(htui_core::store::StoreError::Constraint(text)) => assert_eq!(
            text,
            htui_core::store::not_startable("ANA-2", ItemState::Queued),
            "the second create names the item and the run the first one queued"
        ),
        other => panic!("the second create is refused by the live-run check, got {other:?}"),
    }
    let live: Vec<RunId> = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM run WHERE item_id = $1 AND kind = 'graph' \
            AND status IN ('queued','running','awaiting_approval','stopped')",
    )
    .bind(item.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the item's live graph runs")
    .into_iter()
    .map(RunId::from)
    .collect();
    assert_eq!(
        live,
        vec![admitted.id],
        "one live graph run, the admitted one"
    );

    db.drop_db().await;
}

/// MOD-144: `finish_run` moves the run only. Finishing `done`, `failed` or `cancelled` leaves
/// the item row byte-identical: its status, its `updated_at` (no write fired the trigger) and its
/// `closed_at` (only `close_out` stamps it). Read raw, so a store read cannot hide a write.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_a_run_never_writes_its_item() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let owner = uuid::Uuid::now_v7();
    let raw = async || -> (String, String, Option<String>) {
        sqlx::query_as("SELECT status, updated_at::text, closed_at::text FROM item WHERE id = $1")
            .bind(item.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the item row raw")
    };

    for (to, failure) in [
        (RunStatus::Done, None),
        (RunStatus::Failed, Some("boom")),
        (RunStatus::Cancelled, None),
    ] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("the item is open with no live run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, owner, Utc::now(), TimeDelta::minutes(5))
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "the fixture box has a free slot"
        );
        let before = raw().await;
        db.store
            .finish_run(run, to, failure, Utc::now())
            .await
            .expect("the finish must not fail");
        assert_eq!(
            raw().await,
            before,
            "finishing a run `{to}` writes nothing to its item"
        );
        assert_eq!(before.0, "open", "the item stays `open` throughout");
    }

    db.drop_db().await;
}

/// R-ORCH-10's claim-time check (MOD-7 milestone 3, D80, D81) and MOD-58 plan D3: a run aimed at
/// another box is `NotClaimable` even when its item needs a tag the claiming box lacks, and the
/// refusal writes nothing. `claim_run` decides claimability before the tag check, so an armed tag
/// rule never gets a turn.
///
/// The second box is a real row, planted raw because no `WriteStore` method creates one (plan D1,
/// D2), and `create_run` needs it to exist for the run's `target_box_id` foreign key. The untyped
/// form keeps `.sqlx/` where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_tags_run_aimed_at_another_box_is_not_claimable() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the second box");

    let item = db
        .store
        .mint_item(NewItem {
            required_tags: vec!["cuda".to_owned()],
            ..race_item(ids::KIND_HTUI_FEAT, "needs a GPU toolchain")
        })
        .await
        .expect("the mint lands")
        .id;
    // The tag rule has to be armed for this case to mean anything: without it the run would
    // answer `NotClaimable` for the same reason whether or not the rule is ordered first.
    assert_eq!(
        db.store
            .missing_tags(item, ids::BOX)
            .await
            .expect("the tags read back"),
        vec!["cuda".to_owned()],
        "the tag rule is armed: the claiming box probes rust/msvc/cmake and declares gpu"
    );

    let run = db
        .store
        .create_run(NewRun {
            target_box_id: other,
            ..race_run(item)
        })
        .await
        .expect("the run is queued");
    assert_eq!(
        run.target_box_id, other,
        "the run is aimed at the second box, so this cannot pass by aiming at `ids::BOX`"
    );

    let at = Utc::now();
    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(run.id, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::NotClaimable,
        "a run aimed at another box is not claimable, and that outranks the tag rule"
    );
    assert_eq!(
        db.store.run(run.id).await.expect("the run reads back"),
        Some(run.clone()),
        "the refusal wrote nothing to the run: not even the `MissingTags` failure row"
    );
    // `lease_owner` is a column the `Run` struct does not carry, so the row comparison above
    // cannot see it: the refused branch has to be pinned through the CAS it would have gone
    // through, which is `Ok(false)` when no lease owner matches.
    assert!(
        !db.store
            .refresh_lease(run.id, owner, TimeDelta::minutes(5))
            .await
            .expect("the lease refresh is answered"),
        "the refusal took no lease"
    );
    assert_eq!(
        db.store
            .item(item)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "the refusal wrote nothing to the item either: it is not blocked"
    );

    db.drop_db().await;
}

/// Blueprint D94: a run with no item has no tags to check, so the tag rule is never reached and
/// the claim is admitted. The tag query joins through `run.item_id`, so a `NULL` one finds no row
/// and `missing` stays empty.
///
/// The run is planted raw because `NewRun.item_id` is a non-optional `ItemId`, so `create_run`
/// cannot mint this shape (plan D4). `repo_scope` is written out as an explicit empty array rather
/// than left to the column's `'{}'` default, so a future migration moving that default cannot
/// change what this case plants. An empty scope shares no repo (hazard H-10), so the live-rows
/// query returns nothing and the claim cannot be refused for overlap - the tag rule is the only
/// rule left, and the tag rule is what this case says is never reached.
///
/// It leans on the fixture box being free: nothing is `running` on `ids::BOX` when the case
/// starts, so §4.7's slot rule admits the claim. The first slot is enough, but a fixture that
/// started a run on the box would answer `SlotFull` and blame the tag rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_no_item_is_never_refused_for_tags() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let id = RunId::new();
    let at = Utc::now();
    assert_eq!(
        db.store
            .active_runs_on_box(ids::BOX)
            .await
            .expect("the slot count is answered"),
        0,
        "the precondition: the fixture box starts free, or this case would answer `SlotFull`"
    );
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         graph_snapshot, started_by, queued_at, repo_scope) \
         VALUES ($1, $2, NULL, 'graph', 'manual', 'queued', $3, '{}'::jsonb, $4, $5, '{}'::uuid[])",
    )
    .bind(id.as_uuid())
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(at)
    .execute(&db.pool)
    .await
    .expect("plant a queued run with no item");

    let owner = uuid::Uuid::now_v7();
    assert_eq!(
        db.store
            .claim_run(id, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim is answered"),
        Claim::Admitted,
        "no item, no tags, no refusal: the tag rule is never reached"
    );
    let claimed = db
        .store
        .run(id)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(claimed.status, RunStatus::Running);
    assert_eq!(claimed.executing_box_id, Some(ids::BOX));
    assert_leased_for(
        "a_run_with_no_item_is_never_refused_for_tags",
        &claimed,
        TimeDelta::minutes(5),
        "the admitted claim wrote the lease its TTL asked for",
    );

    db.drop_db().await;
}

/// Plan D31's row against a real server: what `store::conformance`'s `verify_run_is_recorded`
/// asserts of both stores, plus the two things only Postgres can answer.
///
/// The first is `command_run.output`. ANA-2 §4.2 caps a verify's captured output at 64 KiB per
/// stream before it reaches the seam, so a row can carry ~128 KiB plus the command's own text.
/// `TEXT` has no declared limit and the column is not `VARCHAR(n)`, but that is a claim about the
/// DDL rather than about the round trip: a driver that truncated, re-encoded or normalised line
/// endings would pass every `MemStore` assertion and lose the tail of the one artefact a human
/// reads after a failed verify. So this writes 70 KiB - the cap plus slack - of text chosen to
/// exercise the encoder rather than the allocator, and compares it byte for byte.
///
/// The second is the ordering. `MemStore` sorts in Rust; Postgres sorts in the statement, and
/// `ORDER BY queued_at, id` over a `timestamptz` and a `uuid` is a different comparison from
/// `chrono`'s and `Uuid`'s. Three rows queued out of insertion order, two of them sharing a
/// `queued_at` to the microsecond, pin that the tiebreak is the `id` and not the heap.
#[tokio::test(flavor = "multi_thread")]
async fn command_run_round_trips_and_orders_by_queued_at() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let t0 = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);

    // 70 KiB: the 64 KiB tail cap plus slack, and not one repeated byte — a `TEXT` round trip that
    // survives 70 000 `a`s says less about the encoder than one that survives multi-byte
    // characters, embedded newlines and a NUL-adjacent control character.
    let output: String = "error: `λ` unresolved\r\n\ttest \u{1}line\n"
        .repeat(2_000)
        .chars()
        .take(70 * 1024)
        .collect();

    let base = NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: "verify".to_owned(),
        command: "cargo test --all-features".to_owned(),
        cwd: "/srv/trees/prd/core".to_owned(),
        status: CommandRunStatus::Done,
        exit_code: Some(101),
        output: Some(output.clone()),
        queued_at: t0,
        started_at: Some(t0),
        finished_at: Some(t0 + TimeDelta::seconds(3)),
    };

    let written = db
        .store
        .record_command_run(base.clone())
        .await
        .expect("the row lands");
    assert_eq!(
        written.output.as_deref(),
        Some(output.as_str()),
        "the writer hands back exactly what it was given"
    );

    // Two more rows: one queued a second earlier, one sharing `queued_at` with the first. Written
    // last-first, so insertion order and `queued_at` order disagree.
    let earlier = NewCommandRun {
        id: CommandRunId::new(),
        status: CommandRunStatus::Failed,
        exit_code: None,
        output: Some("no `sh` on PATH".to_owned()),
        queued_at: t0 - TimeDelta::seconds(1),
        started_at: None,
        finished_at: None,
        ..base.clone()
    };
    db.store
        .record_command_run(earlier.clone())
        .await
        .expect("the earlier row lands");
    let tied = NewCommandRun {
        id: CommandRunId::new(),
        output: None,
        ..base.clone()
    };
    assert!(
        tied.id > base.id,
        "UUIDv7 ids are minted in order, so the tie must break towards the later row"
    );
    db.store
        .record_command_run(tied.clone())
        .await
        .expect("the tied row lands");

    let rows = db
        .store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect("the read");
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![earlier.id, base.id, tied.id],
        "`ORDER BY queued_at, id`: the earlier row first, then the tie broken by id"
    );
    assert_eq!(
        rows.get(1).and_then(|row| row.output.as_deref()),
        Some(output.as_str()),
        "and 70 KiB of `TEXT` comes back byte for byte"
    );
    assert_eq!(
        rows.first().map(|row| row.status),
        Some(CommandRunStatus::Failed),
        "the `status` column decodes through the `CHECK` list's text"
    );
    assert_eq!(
        rows.first().and_then(|row| row.exit_code),
        None,
        "a command that never ran has no exit code"
    );
    assert_eq!(
        rows.get(2).map(|row| row.queued_at),
        Some(t0),
        "the caller's instant survives the round trip at microsecond precision"
    );

    // An unknown box is the foreign key's refusal, not the step's.
    let no_box = db
        .store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            box_id: BoxId::new(),
            ..base.clone()
        })
        .await;
    assert!(
        matches!(&no_box, Err(htui_core::store::StoreError::Constraint(text)) if text.contains("command_run")),
        "an unknown box is a 23503 naming the table, got {no_box:?}"
    );
    let no_step = db
        .store
        .record_command_run(NewCommandRun {
            id: CommandRunId::new(),
            run_step_id: StepId::new(),
            box_id: BoxId::new(),
            ..base.clone()
        })
        .await;
    assert!(
        matches!(
            no_step,
            Err(htui_core::store::StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "and the step is checked before the box, got {no_step:?}"
    );
    assert_eq!(
        common::count(&db.pool, "command_run").await,
        3,
        "neither refusal left a row behind — the insert is its own transaction"
    );

    db.drop_db().await;
}

/// Plan D33's column, read as a column rather than through the projection that carries it.
///
/// `store::conformance`'s `trees_and_commits_round_trip` asserts `run_step.isolation_path` through
/// `run_steps`, which is a `SELECT` this crate also owns: a batch that wrote the wrong path and a
/// projection that read the wrong column would agree with each other. This reads the column
/// directly, and it reads `updated_at` either side of the write - the one thing the seam cannot
/// show, because nothing sets it by hand. `trg_run_step_updated_at` (`0001_init.sql:574-580`) is
/// what has to move it, and the §4.4 cache cursor rides on its doing so.
#[tokio::test(flavor = "multi_thread")]
async fn upsert_step_tree_writes_the_primary_isolation_path() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let repo = async |name: &str, is_primary: bool| -> RepoId {
        db.store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: name.to_owned(),
                default_branch: Some("main".to_owned()),
                is_primary,
                remote_url: None,
                vcs: htui_core::model::Vcs::Git,
            })
            .await
            .expect("the repo lands")
            .id
    };
    let core = repo("core", true).await;
    let docs = repo("docs", false).await;

    let column = async || -> (Option<String>, DateTime<Utc>) {
        let row = sqlx::query!(
            "SELECT isolation_path, updated_at FROM run_step WHERE id = $1",
            ids::STEP_R2_PRD.as_uuid(),
        )
        .fetch_one(&db.pool)
        .await
        .expect("the fixture step exists");
        (row.isolation_path, row.updated_at)
    };

    let (before, stamped_before) = column().await;
    assert_eq!(before, None, "nothing has written the column yet");

    let tree = |repo_id: RepoId, path: &str| RunStepTree {
        run_step_id: ids::STEP_R2_PRD,
        repo_id,
        mode: Isolation::Worktree,
        path: path.to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    };
    // `docs` first, so batch order and the rule disagree.
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[
                tree(docs, "/srv/trees/prd/docs"),
                tree(core, "/srv/trees/prd/core"),
            ],
        )
        .await
        .expect("the two-row batch lands");

    let (after, stamped_after) = column().await;
    assert_eq!(
        after.as_deref(),
        Some("/srv/trees/prd/core"),
        "the primary repo's path is the step's, whatever order the batch listed"
    );
    assert!(
        stamped_after > stamped_before,
        "the `UPDATE` fired `trg_run_step_updated_at`, which is what the cache cursor rides on"
    );

    // A batch with no primary in it falls back to the lowest `repo_id`, which is a batch of one.
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[tree(docs, "/srv/trees/prd/docs")],
        )
        .await
        .expect("the one-row batch lands");
    assert_eq!(
        column().await.0.as_deref(),
        Some("/srv/trees/prd/docs"),
        "a batch with no primary chooses its lowest `repo_id`"
    );

    db.store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[])
        .await
        .expect("the empty batch is a check, not a write");
    assert_eq!(
        column().await.0.as_deref(),
        Some("/srv/trees/prd/docs"),
        "an empty batch names no tree, so it leaves the column alone"
    );

    db.drop_db().await;
}
