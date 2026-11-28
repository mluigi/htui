//! The `deletes` topic of `pg_criteria`.

use super::*;

/// Review M1: `delete_project` counts and deletes in one **snapshot**, not merely in one
/// transaction.
///
/// At `READ COMMITTED` every statement of a transaction takes its own snapshot and the counting
/// `SELECT` takes no row lock, so a child row committed between `project_reach`'s `count(*)` and
/// the `DELETE FROM project` is cascaded away without ever having been counted. That is PRD D13's
/// success metric - "the counts shown match what the cascade removes" - failing on the one
/// operation that destroys history, which is why it is worth a deterministic case rather than a
/// raced one.
///
/// Deterministic, and it does not need `delete_project` to pause anywhere: a second connection
/// inserts a `session_event` under one of the project's steps and **holds the transaction open**.
/// The count runs first and cannot see an uncommitted row, and the insert has taken a
/// `FOR KEY SHARE` lock on its `run_step` row, so the cascade blocks there until the commit -
/// which lands strictly between the count and the delete, every run.
///
/// Either answer is honest and the case accepts both: a report that names the extra row, or a
/// refusal that leaves the project standing. What it refuses is a report that is one short of what
/// the cascade took.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_committed_mid_delete_is_never_missing_from_the_count() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    /// How many `session_event` rows a project delete reaches, by `project_reach`'s own predicate.
    async fn events_of(pool: &PgPool, project: ProjectId) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM session_event e \
               JOIN run_step s ON s.id = e.run_step_id \
               JOIN run r ON r.id = s.run_id \
              WHERE r.project_id = $1 \
                 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1)",
        )
        .bind(project.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count session_event")
    }

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");

    let before = events_of(&db.pool, project).await;
    assert!(
        before > 0,
        "the fixture seeds the project events, so a short count has something to be short of"
    );

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO session_event (run_step_id, seq, kind, role, payload, at) \
         VALUES ($1, 2147483647, 'other', 'htui', '{}'::jsonb, now())",
    )
    .bind(step)
    .execute(&mut racer)
    .await
    .expect("the racing insert");

    let store = db.store.clone();
    let deleting = tokio::spawn(async move { store.delete_project(project).await });
    // The counting statement is behind us and the cascade is parked on the `run_step` row lock.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    match deleting.await.expect("the delete task") {
        Ok(reach) => {
            assert_eq!(
                events_of(&db.pool, project).await,
                0,
                "the cascade ran, so the project keeps no event"
            );
            assert_eq!(
                reach.session_events,
                u64::try_from(before + 1).expect("a count is not negative"),
                "the report names the row committed mid-delete: the counts shown are the counts \
                 the act took (PRD D13)"
            );
        }
        Err(err) => {
            assert!(
                db.store
                    .project(project)
                    .await
                    .expect("the project read")
                    .is_some(),
                "a refused delete took nothing, so the project stands: {err}"
            );
            assert_eq!(
                events_of(&db.pool, project).await,
                before + 1,
                "and so do its events, the racing one included"
            );
        }
    }

    db.drop_db().await;
}

/// Review L1: `command_run` cascades from `run_step` (`0001_init.sql:537-544`) and belongs in the
/// count.
///
/// Plan V11 pinned the cascade list and this table is not on it; nothing in the tree writes it yet,
/// so `store::conformance`'s case would report `0` and be right by accident for as long as that
/// holds. The row is therefore inserted here by hand - the only way to tell "counted and zero" from
/// "not counted at all" before MOD-16's queue exists.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_run_is_counted_and_taken_by_the_project_delete() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");

    sqlx::query(
        "INSERT INTO command_run (run_step_id, box_id, class, command, cwd) \
         VALUES ($1, $2, 'test', 'cargo test', '/srv/htui')",
    )
    .bind(step)
    .bind(ids::BOX.as_uuid())
    .execute(&db.pool)
    .await
    .expect("queue one command_run under the project");

    let reach = db
        .store
        .delete_reach(DeleteTarget::Project(project))
        .await
        .expect("the reach read")
        .expect("the fixture project has a reach");
    assert_eq!(
        reach.command_runs, 1,
        "the queued command is part of what the delete would take (review L1)"
    );

    let report = db
        .store
        .delete_project(project)
        .await
        .expect("the delete lands");
    assert_eq!(
        report.command_runs, 1,
        "and part of what it says it took (PRD D13)"
    );
    assert_eq!(
        common::count(&db.pool, "command_run").await,
        0,
        "the cascade from run_step took it, counted or not"
    );

    db.drop_db().await;
}

/// Review M3: the cascade is **measured**, not re-derived.
///
/// `store::conformance`'s `project_delete_takes_everything_and_says_so` compares `delete_reach`
/// with `delete_project` - two outputs of the same counting query - so a table missing from both
/// the counter and [`DeleteReach`](htui_core::store::DeleteReach) passes it unnoticed. That is how
/// `command_run` survived plan V11's own fact-check (review L1), and it is why this twin exists:
/// it never asks the counter what the cascade removed. It `count(*)`s every table of the chain
/// before and after and asserts the difference equals the report, field by field.
///
/// The fixture leaves five of those tables empty for this project - `repo`, `repo_box_path`,
/// `phase_agent`, `run_step_commit`, `command_run` - and `0 == 0` would pass for any of them, so
/// each is seeded with one row first. The rows go in through SQL rather than through the seam:
/// a case that measured `WriteStore` with `WriteStore` would be self-confirming in exactly the way
/// this one is written to stop being.
///
/// MOD-163's two memory tables are the exception (blueprint P-6): one entry and one amend go in
/// through the store, which is safe because the case still measures them with `count(*)`.
/// MOD-139's `run_plan` is seeded by SQL like the first five.
///
/// `workspace_box_path` is in the list and must **not** move: a project is not a workspace.
#[tokio::test(flavor = "multi_thread")]
async fn every_cascade_table_loses_exactly_what_the_report_names() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let project = ids::PROJECT_HTUI;

    let step: uuid::Uuid = sqlx::query_scalar(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = $1 OR r.item_id IN (SELECT id FROM item WHERE project_id = $1) \
          ORDER BY s.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a run_step");
    let phase: uuid::Uuid = sqlx::query_scalar(
        "SELECT p.id FROM step_graph_phase p JOIN step_graph g ON g.id = p.graph_id \
          WHERE g.project_id = $1 ORDER BY p.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("the fixture gives the project a phase");

    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) \
         VALUES ($1, 'measured', NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) RETURNING id",
    )
    .bind(project.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("seed a repo");
    sqlx::query("INSERT INTO repo_box_path (repo_id, box_id, local_path) VALUES ($1, $2, '/src')")
        .bind(repo)
        .bind(ids::BOX.as_uuid())
        .execute(&db.pool)
        .await
        .expect("seed a repo_box_path");
    sqlx::query(
        "INSERT INTO phase_agent (phase_id, position, agent_id, model) VALUES ($1, 99, $2, 'm')",
    )
    .bind(phase)
    .bind(ids::AGENT_CLAUDE.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed a phase_agent");
    // The commit's repo is the **sibling** project's, and deliberately so: `run_step_commit.repo_id`
    // has no cascade (`0001_init.sql:503`), and Postgres runs that check while the `repo` row is
    // being cascaded away rather than at the end of the statement, so a project holding a commit
    // against one of its *own* repos cannot be deleted at all - a raw `23503` where PRD D13
    // promises a delete. Nothing in the tree writes `run_step_commit` yet, so the case is latent
    // and is reported rather than papered over here; this case is about the counting, and it takes
    // the one shape that isolates it.
    let sibling_repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) \
         VALUES ($1, 'sibling', NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) RETURNING id",
    )
    .bind(ids::PROJECT_AGY.as_uuid())
    .fetch_one(&db.pool)
    .await
    .expect("seed the sibling project's repo");
    sqlx::query(
        "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash) VALUES ($1, $2, 'abc')",
    )
    .bind(step)
    .bind(sibling_repo)
    .execute(&db.pool)
    .await
    .expect("seed a run_step_commit");
    // `run_step_tree.repo_id` has no cascade either (`0003_orchestration.sql:94`), so it takes the
    // sibling project's repo for the reason spelled out above. Seeded rather than left at zero so
    // the `run_step_trees` entry below cannot pass on `0 == 0` (blueprint §3.9(b)).
    sqlx::query(
        "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
         VALUES ($1, $2, 'worktree', '/trees/abc', 'main', true)",
    )
    .bind(step)
    .bind(sibling_repo)
    .execute(&db.pool)
    .await
    .expect("seed a run_step_tree");
    sqlx::query(
        "INSERT INTO command_run (run_step_id, box_id, class, command, cwd) \
         VALUES ($1, $2, 'test', 'cargo test', '/src')",
    )
    .bind(step)
    .bind(ids::BOX.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed a command_run");
    // MOD-163 plan D8 (blueprint P-6): one memory entry with one amend, written through the store,
    // so `memory_entries` / `memory_revisions` below are 1 and 2 rather than `0 == 0`.
    let scrubber = MinimalScrubber::new([]);
    let entry = db
        .store
        .create_memory_entry(
            project,
            NewMemoryEntry {
                id: MemoryEntryId::new(),
                kind: MemoryKind::Fact,
                subject: MemorySubject::new("Cascade", &scrubber).expect("subject"),
                body: MemoryBody::new("A project delete takes its memory.", &scrubber)
                    .expect("body"),
                created_by: ids::USER,
                box_id: None,
            },
        )
        .await
        .expect("seed a memory entry");
    let amended = db
        .store
        .amend_memory_entry(
            entry.id,
            entry.version,
            MemoryPatch {
                author_id: ids::USER,
                ..MemoryPatch::default()
            },
        )
        .await
        .expect("amend the memory entry");
    assert!(
        matches!(amended, MemoryUpdate::Updated(ref head) if head.version == 2),
        "the re-confirming amend lands at version 2, got {amended:?}"
    );
    // MOD-139 plan D5: one plan revision on the fixture step, so `run_plans` below is 1 rather than
    // `0 == 0`.
    sqlx::query(
        "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                               body, digest) \
         SELECT gen_random_uuid(), s.run_id, 0, s.id, 'parts', 0, '{}'::jsonb, 'sha256:measured' \
           FROM run_step s WHERE s.id = $1",
    )
    .bind(step)
    .execute(&db.pool)
    .await
    .expect("seed a run_plan");
    // MOD-150 M3 D8: one document link inside the project, so `document_links` below is 1 rather
    // than `0 == 0`.
    sqlx::query(
        "INSERT INTO item_artifact_link (from_item_id, kind, to_document_id) \
         SELECT d.item_id, 'relates', d.id FROM document d \
          WHERE d.project_id = $1 AND d.item_id IS NOT NULL ORDER BY d.id LIMIT 1",
    )
    .bind(project.as_uuid())
    .execute(&db.pool)
    .await
    .expect("seed an item_artifact_link");
    // MOD-149 plan D5: one nested child of `R-ENT-1`, so `requirement_child_counters` below is 1
    // rather than `0 == 0`.
    db.store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                id: RequirementId::new(),
                body: "A nested child goes with its parent.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: Some(ids::REQ_ENT_1),
            },
        )
        .await
        .expect("seed a nested requirement");

    /// Every table of PRD D13's chain, paired with the [`DeleteReach`] field that claims it.
    ///
    /// Thirty-three entries for thirty-three fields: a field added without an entry leaves the struct
    /// literal below incomplete and the crate does not compile. MOD-38's six requirement tables
    /// follow, in `DeleteReach` field order with MOD-149's `requirement_child_counter` after the
    /// key counter, then MOD-163's two memory tables (plan D8), and MOD-139's `run_plan` closes it.
    /// MOD-150 M3's `item_artifact_link` sits after `document`, as `document_links` does in
    /// `DeleteReach`.
    ///
    /// `TABLES` and `claimed` are zipped **positionally**, so a new name goes where its field sits
    /// in `DeleteReach` and never simply at the end: `run_step_trees` is struct index 16, between
    /// `run_step_commits` and `command_runs`, and appending it to both arrays would compile while
    /// comparing every later field against the wrong table (T1 audit A-3).
    const TABLES: [&str; 33] = [
        "workspace_project",
        "workspace_box_path",
        "item",
        "item_key_counter",
        "item_kind",
        "step_graph",
        "step_graph_phase",
        "phase_agent",
        "prompt_template",
        "repo",
        "repo_box_path",
        "toolbox_binding",
        "run",
        "run_step",
        "session_event",
        "run_step_commit",
        "run_step_tree",
        "command_run",
        "item_note",
        "item_revision",
        "item_link",
        "document",
        "item_artifact_link",
        "requirement_spec",
        "requirement_area",
        "requirement_key_counter",
        "requirement_child_counter",
        "requirement",
        "requirement_revision",
        "item_requirement",
        "memory_entry",
        "memory_entry_revision",
        "run_plan",
    ];

    let mut before = Vec::with_capacity(TABLES.len());
    for table in TABLES {
        before.push(common::count(&db.pool, table).await);
    }

    let report = db
        .store
        .delete_project(project)
        .await
        .expect("the delete lands");

    // Destructured rather than read through `report.field`, so a field added to `DeleteReach`
    // without a line here is a compile error rather than a silent gap - which is the whole
    // complaint this case answers.
    let DeleteReach {
        workspace_links,
        workspace_box_paths,
        items,
        item_key_counters,
        item_kinds,
        step_graphs,
        phases,
        phase_agents,
        prompt_templates,
        repos,
        repo_box_paths,
        skill_bindings,
        runs,
        run_steps,
        session_events,
        run_step_commits,
        run_step_trees,
        command_runs,
        notes,
        revisions,
        links,
        documents,
        document_links,
        requirement_specs,
        requirement_areas,
        requirement_key_counters,
        requirement_child_counters,
        requirements,
        requirement_revisions,
        item_requirements,
        memory_entries,
        memory_revisions,
        run_plans,
    } = report;
    let claimed: [u64; 33] = [
        workspace_links,
        workspace_box_paths,
        items,
        item_key_counters,
        item_kinds,
        step_graphs,
        phases,
        phase_agents,
        prompt_templates,
        repos,
        repo_box_paths,
        skill_bindings,
        runs,
        run_steps,
        session_events,
        run_step_commits,
        run_step_trees,
        command_runs,
        notes,
        revisions,
        links,
        documents,
        document_links,
        requirement_specs,
        requirement_areas,
        requirement_key_counters,
        requirement_child_counters,
        requirements,
        requirement_revisions,
        item_requirements,
        memory_entries,
        memory_revisions,
        run_plans,
    ];

    for ((table, was), says) in TABLES.into_iter().zip(before).zip(claimed) {
        let now = common::count(&db.pool, table).await;
        let took = u64::try_from(was - now).expect("a cascade removes rows, it does not add them");
        assert_eq!(
            took, says,
            "`{table}` lost {took} rows and the report claims {says}: the counts shown are the \
             counts the act took, measured rather than re-counted (PRD D13, review M3)"
        );
    }
    assert_eq!(
        workspace_box_paths, 0,
        "a project is not a workspace, so no box path of one moves"
    );
    assert!(
        (
            phase_agents,
            run_step_commits,
            run_step_trees,
            command_runs,
            repo_box_paths,
            memory_entries,
            memory_revisions,
            run_plans,
            document_links,
            requirement_child_counters
        ) == (1, 1, 1, 1, 1, 1, 2, 1, 1, 1),
        "the eleven seeded tables are non-zero, so none of them passed on `0 == 0`"
    );

    db.drop_db().await;
}

/// `run_step_tree` rows go with their step when the run above them is deleted (ANA-2 §4.6).
///
/// The Postgres-only twin the `store::conformance` case
/// `trees_and_commits_round_trip` names: `MemStore` keeps its trees in a map it clears by hand, so
/// nothing in `htui-core` can show that `0003_orchestration.sql:93`'s
/// `REFERENCES run_step(id) ON DELETE CASCADE` is what actually takes them here. The delete is the
/// **run**, not the step, so both links of the chain - `run_step.run_id` from `0001_init.sql` and
/// `run_step_tree.run_step_id` from `0003` - are exercised at once.
///
/// `run_step_tree.repo_id` deliberately has **no** cascade (a tree outlives a repo rename, never a
/// step), so the repo is expected to stand afterwards; the case asserts that too, because a
/// cascade that reached it would be a silent data loss the conformance suite cannot see.
#[tokio::test(flavor = "multi_thread")]
async fn step_tree_rows_cascade_with_their_step() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "cascade".to_owned(),
            default_branch: Some("main".to_owned()),
            is_primary: false,
            remote_url: None,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the repo lands")
        .id;
    db.store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[RunStepTree {
                run_step_id: ids::STEP_R2_PRD,
                repo_id: repo,
                mode: Isolation::Worktree,
                path: "/srv/trees/prd".to_owned(),
                base_ref: "main".to_owned(),
                dirty: false,
                files_changed: None,
            }],
        )
        .await
        .expect("the tree row lands");

    /// How many `run_step_tree` rows hang off the fixture's `RUN_2`.
    async fn trees_of(pool: &PgPool, run: RunId) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM run_step_tree t \
               JOIN run_step s ON s.id = t.run_step_id WHERE s.run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_one(pool)
        .await
        .expect("count run_step_tree")
    }

    assert_eq!(
        trees_of(&db.pool, ids::RUN_2).await,
        1,
        "the writer wrote the row this case is about to lose"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(ids::RUN_2.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the run is deleted");

    assert_eq!(
        trees_of(&db.pool, ids::RUN_2).await,
        0,
        "the tree rows went with the run's steps (0003_orchestration.sql:93)"
    );
    assert_eq!(
        db.store
            .step_trees(ids::STEP_R2_PRD)
            .await
            .expect("the read stands"),
        Vec::new(),
        "and the reader agrees"
    );
    assert!(
        db.store
            .repos(ids::PROJECT_HTUI)
            .await
            .expect("the repo read")
            .iter()
            .any(|row| row.id == repo),
        "run_step_tree.repo_id has no cascade: the repo outlives the tree"
    );

    db.drop_db().await;
}
