//! Step creation and the compare-and-sets, close-out, documents, notes and phase agents.

use super::*;

fn a_document(item: ItemId, kind: &str, step: Option<StepId>) -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: item,
        kind: kind.to_owned(),
        title: format!("{kind} of {item}"),
        body: String::new(),
        produced_by_step_id: step,
        created_by: ids::USER,
        created_at: Utc::now(),
    }
}

/// Drives a fresh step of `run` to `awaiting_approval` through the two legal moves.
async fn gated_step(store: &MemStore, spec: NewRunStep) -> StepId {
    let id = spec.id;
    store.create_step(spec).await.expect("the step lands");
    let now = Utc::now();
    store
        .transition_step(id, StepStatus::Pending, StepStatus::Running, now)
        .await
        .expect("pending -> running is legal");
    store
        .transition_step(id, StepStatus::Running, StepStatus::AwaitingApproval, now)
        .await
        .expect("running -> awaiting_approval is legal");
    id
}

/// `create_step`, the two compare-and-sets and the order `run_steps` returns: the judge
/// (`fanout_index = -1`) sorts before its candidates.
#[tokio::test]
async fn step_creation_and_the_two_compare_and_sets_follow_the_law() {
    let store = MemStore::demo();
    let candidate = new_step(ids::RUN_2, 1, 1, 0);
    let step = candidate.id;
    let row = store
        .create_step(candidate)
        .await
        .expect("a step of an existing run lands");
    assert_eq!(row.status, StepStatus::Pending, "a step starts pending");
    assert_eq!(row.started_at, None);
    assert_eq!(row.selected, None);
    assert_eq!(row.promoted_at, None);

    assert!(
        matches!(
            store.create_step(new_step(ids::RUN_2, 1, 1, 0)).await,
            Err(StoreError::Constraint(_))
        ),
        "`(run_id, position, attempt, fanout_index)` is unique"
    );
    assert!(
        matches!(
            store.create_step(new_step(RunId::new(), 0, 1, 0)).await,
            Err(StoreError::Constraint(_))
        ),
        "an unknown run is a foreign key refusal, like append_events"
    );

    let judge = new_step(ids::RUN_2, 1, 1, -1);
    let judge_id = judge.id;
    store
        .create_step(judge)
        .await
        .expect("-1 is the judge step");
    let ids_in_order: Vec<StepId> = store
        .run_steps(ids::RUN_2)
        .await
        .expect("the steps read back")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(
        ids_in_order,
        vec![ids::STEP_R2_PRD, judge_id, step],
        "(position, attempt, fanout_index) order puts the judge first"
    );
    assert!(
        store
            .run_steps(RunId::new())
            .await
            .expect("a list read is total")
            .is_empty(),
        "an unknown run has no steps, and is not NotFound"
    );

    let started = Utc::now();
    let finished = started + TimeDelta::minutes(1);
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, started)
            .await
            .expect("the CAS is answered")
    );
    assert!(
        !store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, started)
            .await
            .expect("the CAS is answered"),
        "a stale `from` on a legal pair is Ok(false)"
    );
    assert!(
        store
            .transition_step(step, StepStatus::Running, StepStatus::Done, finished)
            .await
            .expect("the CAS is answered")
    );
    let settled = store
        .run_steps(ids::RUN_2)
        .await
        .expect("the steps read back")
        .into_iter()
        .find(|row| row.id == step)
        .expect("the step");
    assert_eq!(settled.started_at, Some(started));
    assert_eq!(settled.finished_at, Some(finished));
    assert!(
        matches!(
            store
                .transition_step(step, StepStatus::Done, StepStatus::Running, finished)
                .await,
            Err(StoreError::Constraint(_))
        ),
        "done reaches only superseded"
    );
    assert!(
        matches!(
            store
                .transition_step(
                    StepId::new(),
                    StepStatus::Done,
                    StepStatus::Running,
                    finished
                )
                .await,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "a missing row is NotFound even when the pair is illegal (plan D14)"
    );

    assert!(
        store
            .transition_run(ids::RUN_2, RunStatus::Queued, RunStatus::Running, started)
            .await
            .expect("the CAS is answered")
    );
    assert!(
        store
            .transition_run(ids::RUN_2, RunStatus::Running, RunStatus::Done, finished)
            .await
            .expect("the CAS is answered")
    );
    let run = store
        .run(ids::RUN_2)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(run.started_at, Some(started));
    assert_eq!(run.finished_at, Some(finished));
    assert!(
        matches!(
            store
                .transition_run(ids::RUN_2, RunStatus::Done, RunStatus::Queued, finished)
                .await,
            Err(StoreError::Constraint(_))
        ),
        "a terminal run reaches nothing"
    );
    assert_eq!(
        store
            .item(ids::HTUI_FEAT_3)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "no run or step move touches the item"
    );
}

/// `supersede_step` is §4.4's loop half and `fail_run` is §4.3's failure row; both refuse
/// through the law rather than through a stale compare-and-set.
#[tokio::test]
async fn supersede_and_fail_run_refuse_what_the_law_forbids() {
    let store = MemStore::demo();
    store
        .supersede_step(ids::STEP_R2_PRD)
        .await
        .expect("pending -> superseded is legal");
    assert!(
        matches!(
            store.supersede_step(ids::STEP_R2_PRD).await,
            Err(StoreError::Constraint(_))
        ),
        "superseded reaches nothing"
    );
    assert!(matches!(
        store.supersede_step(StepId::new()).await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));

    let at = Utc::now();
    store
        .fail_run(ids::RUN_2, "boom", at)
        .await
        .expect("queued -> failed is legal");
    let run = store
        .run(ids::RUN_2)
        .await
        .expect("the run reads back")
        .expect("it exists");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.failure.as_deref(), Some("boom"));
    assert_eq!(run.finished_at, Some(at));
    assert!(
        matches!(
            store.fail_run(ids::RUN_2, "again", at).await,
            Err(StoreError::Constraint(_))
        ),
        "a terminal run cannot fail twice"
    );
    assert!(matches!(
        store.fail_run(RunId::new(), "boom", at).await,
        Err(StoreError::NotFound { entity: "run", .. })
    ));
}

/// `finish_step` writes the settle columns and never `status`; `usage` and `trim_record`
/// `None` leave the column, every other field overwrites.
#[tokio::test]
async fn finish_step_settles_the_columns_and_leaves_usage_when_it_is_none() {
    let store = MemStore::demo();
    let finished = Utc::now();
    store
        .finish_step(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            StepOutcome {
                exit_code: Some(0),
                usage: Some(json!({ "input_tokens": 3 })),
                trim_record: Some(json!({ "trimmed": [] })),
                verify_outcome: Some(VerifyOutcome::Pass),
                verify_exit_code: Some(0),
                finished_at: finished,
            },
        )
        .await
        .expect("the settle lands");
    store
        .finish_step(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            StepOutcome {
                exit_code: Some(1),
                finished_at: finished,
                ..StepOutcome::default()
            },
        )
        .await
        .expect("the second settle lands");

    let row = store.read(|state| {
        state
            .steps
            .get(&ids::STEP_R2_PRD)
            .cloned()
            .expect("the fixture step")
    });
    assert_eq!(
        row.status,
        StepStatus::Pending,
        "finish_step never moves status"
    );
    assert_eq!(row.exit_code, Some(1), "exit_code overwrites");
    assert_eq!(
        row.usage,
        Some(json!({ "input_tokens": 3 })),
        "a `None` usage leaves the column"
    );
    assert_eq!(
        row.trim_record,
        Some(json!({ "trimmed": [] })),
        "a `None` trim_record leaves the column"
    );
    assert_eq!(
        row.verify_outcome, None,
        "verify_outcome is not one of the two that leave"
    );
    assert!(matches!(
        store
            .finish_step(StepFence::Unleased, StepId::new(), StepOutcome::default())
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));
}

/// `R-ORCH-2`'s four answers and §4.8's promotion, which lifts the step and its run in one
/// transaction; the item is not written (MOD-144: it reads `needs you` from the run).
#[tokio::test]
async fn gate_answers_write_their_outcome_and_promotion_lifts_the_step_and_its_run() {
    let store = MemStore::demo();
    let at = Utc::now();
    let approved = gated_step(&store, new_step(ids::RUN_2, 1, 1, 0)).await;
    let rejected = gated_step(&store, new_step(ids::RUN_2, 2, 1, 0)).await;
    let retried = gated_step(&store, new_step(ids::RUN_2, 3, 1, 0)).await;
    let skipped = gated_step(&store, new_step(ids::RUN_2, 4, 1, 0)).await;

    assert!(
        store
            .answer_gate(approved, GateOutcome::Approved, Some("ok".to_owned()), at)
            .await
            .expect("the answer is recorded")
    );
    assert!(
        !store
            .answer_gate(approved, GateOutcome::Approved, None, at)
            .await
            .expect("the answer is recorded"),
        "a step that is not awaiting cannot be answered twice"
    );
    for (step, outcome) in [
        (rejected, GateOutcome::Rejected),
        (retried, GateOutcome::Retried),
        (skipped, GateOutcome::Skipped),
    ] {
        assert!(
            store
                .answer_gate(step, outcome, None, at)
                .await
                .expect("the answer is recorded")
        );
    }
    let by_id =
        |id: StepId| store.read(move |state| state.steps.get(&id).cloned().expect("the step"));
    assert_eq!(by_id(approved).status, StepStatus::Done);
    assert_eq!(by_id(approved).gate_outcome, Some(GateOutcome::Approved));
    assert_eq!(by_id(approved).gate_note.as_deref(), Some("ok"));
    assert_eq!(by_id(approved).finished_at, Some(at));
    assert_eq!(by_id(rejected).status, StepStatus::Failed);
    assert_eq!(by_id(retried).status, StepStatus::Superseded);
    assert_eq!(by_id(skipped).status, StepStatus::Done);
    assert!(matches!(
        store
            .answer_gate(StepId::new(), GateOutcome::Approved, None, at)
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));

    store
        .transition_run(ids::RUN_2, RunStatus::Queued, RunStatus::Running, at)
        .await
        .expect("the run starts");
    store
        .promote_step(rejected, at)
        .await
        .expect("a failed step under a live run can be promoted");
    assert_eq!(by_id(rejected).status, StepStatus::AwaitingApproval);
    assert_eq!(by_id(rejected).promoted_at, Some(at));
    assert_eq!(
        store
            .run(ids::RUN_2)
            .await
            .expect("the run reads back")
            .expect("it exists")
            .status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        store
            .item(ids::HTUI_FEAT_3)
            .await
            .expect("the item reads back")
            .expect("it exists")
            .status,
        Status::Open,
        "MOD-144: the promotion leaves the item row alone"
    );
    assert!(
        matches!(
            store.promote_step(approved, at).await,
            Err(StoreError::Constraint(_))
        ),
        "a done step is not promotable"
    );
    assert!(matches!(
        store.promote_step(StepId::new(), at).await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));
}

/// ANA-2 §4.5's bookkeeping is one transaction (plan D6): a refused winner leaves every
/// candidate exactly as it was.
#[tokio::test]
async fn select_fanout_settles_every_candidate_or_none() {
    let store = MemStore::demo();
    let at = Utc::now();
    let winner = gated_step(&store, new_step(ids::RUN_2, 1, 1, 0)).await;
    let loser = gated_step(&store, new_step(ids::RUN_2, 1, 1, 1)).await;
    let failed = gated_step(&store, new_step(ids::RUN_2, 1, 1, 2)).await;
    let elsewhere = gated_step(&store, new_step(ids::RUN_2, 2, 1, 0)).await;
    let judge = new_step(ids::RUN_2, 1, 1, -1);
    let judge_id = judge.id;
    store.create_step(judge).await.expect("the judge lands");
    store
        .answer_gate(failed, GateOutcome::Rejected, None, at)
        .await
        .expect("the third candidate fails");

    assert!(
        matches!(
            store.select_fanout(ids::RUN_2, 1, 1, elsewhere, None).await,
            Err(StoreError::Constraint(_))
        ),
        "a winner from another position is refused"
    );
    assert!(matches!(
        store
            .select_fanout(ids::RUN_2, 1, 1, StepId::new(), None)
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));
    let by_id =
        |id: StepId| store.read(move |state| state.steps.get(&id).cloned().expect("the step"));
    assert_eq!(
        by_id(loser).selected,
        None,
        "a refused selection writes nothing at all"
    );

    store
        .select_fanout(ids::RUN_2, 1, 1, winner, Some("shorter diff".to_owned()))
        .await
        .expect("the selection lands");
    assert_eq!(by_id(winner).selected, Some(true));
    assert_eq!(by_id(winner).status, StepStatus::Done);
    assert_eq!(by_id(loser).selected, Some(false));
    assert_eq!(by_id(loser).status, StepStatus::Superseded);
    assert_eq!(by_id(failed).selected, Some(false));
    assert_eq!(
        by_id(failed).status,
        StepStatus::Failed,
        "a failed loser keeps its status"
    );
    assert_eq!(by_id(judge_id).status, StepStatus::Done);
    assert_eq!(by_id(judge_id).gate_note.as_deref(), Some("shorter diff"));
    assert_eq!(
        by_id(elsewhere).selected,
        None,
        "another position is not part of this fan-out"
    );

    // MOD-125 M3 (L-7): a stopped loser and a stopped judge, in a slot of their own.
    let kept = gated_step(&store, new_step(ids::RUN_2, 4, 1, 0)).await;
    let mut halted = Vec::new();
    for fanout in [1, -1] {
        let spec = new_step(ids::RUN_2, 4, 1, fanout);
        let id = spec.id;
        store.create_step(spec).await.expect("the step lands");
        for (from, to) in [
            (StepStatus::Pending, StepStatus::Running),
            (StepStatus::Running, StepStatus::Stopped),
        ] {
            assert!(
                store
                    .transition_step(id, from, to, at)
                    .await
                    .expect("the move reads"),
                "{from} -> {to} is a sanctioned move"
            );
        }
        halted.push(id);
    }
    store
        .select_fanout(ids::RUN_2, 4, 1, kept, Some("cut short".to_owned()))
        .await
        .expect("the selection lands");
    assert_eq!(
        (by_id(halted[0]).selected, by_id(halted[0]).status),
        (Some(false), StepStatus::Superseded),
        "a stopped loser is superseded"
    );
    assert_eq!(
        (
            by_id(halted[1]).status,
            by_id(halted[1]).gate_note.as_deref()
        ),
        (StepStatus::Superseded, Some("cut short")),
        "a stopped judge is superseded, never done, with the reason"
    );
    assert_eq!(by_id(kept).status, StepStatus::Done);
}

/// MOD-125 M3 D2: what the generic case cannot read back once the run is terminal. A stopped
/// run's cancel row is resolved `applied` with no resolution, its pending follow-up refused
/// with `FOLLOW_UP_RUN_CANCELLED` and its windows closed, all in the one write.
#[tokio::test]
async fn cancel_stopped_run_applies_the_cancel_and_closes_the_windows() {
    let store = MemStore::demo();
    let owner = Uuid::now_v7();
    let at = Utc::now();
    let run = store
        .create_run(graph_run(ids::HTUI_ANA_2, ids::PROJECT_HTUI, Vec::new()))
        .await
        .expect("the run lands")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim reads"),
        Claim::Admitted
    );
    let spec = new_step(run, 0, 1, 0);
    let step = spec.id;
    store.create_step(spec).await.expect("the step lands");
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect("the move reads")
    );
    let session = RelaySessionId::new();
    assert!(
        store
            .open_follow_ups(run, step, session, owner)
            .await
            .expect("the window opens")
    );
    let asked = crate::model::RunCommandId::new();
    store
        .request_follow_up(NewFollowUp {
            id: asked,
            run_step_id: step,
            text: FollowUpText::new("use the smaller fixture".to_owned()).expect("prose"),
            issued_by: ids::USER,
            issued_box: ids::BOX,
        })
        .await
        .expect("the follow-up is queued");
    assert!(store.stop_run(run, owner).await.expect("the stop reads"));
    let CancelRequest::Inserted(cancel) = store
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect("the cancel lands")
    else {
        panic!("a stopped run's cancel writes its row");
    };
    // The cancel itself refuses the follow-up; put it back to pending to see this write's.
    store.write(|state| {
        let row = state.run_commands.get_mut(&asked).expect("the follow-up");
        row.status = RunCommandStatus::Pending;
        row.resolution = None;
        row.resolved_at = None;
    });

    assert!(
        store
            .cancel_stopped_run(run, Some(ids::BOX), at)
            .await
            .expect("the cancel reads")
    );
    store.read(|state| {
        let applied = &state.run_commands[&cancel];
        assert_eq!(
            (applied.status, applied.resolution.as_deref()),
            (RunCommandStatus::Applied, None),
            "the pending cancel is applied"
        );
        let refused = &state.run_commands[&asked];
        assert_eq!(
            (refused.status, refused.resolution.as_deref()),
            (
                RunCommandStatus::Refused,
                Some(crate::model::FOLLOW_UP_RUN_CANCELLED)
            ),
            "the pending follow-up is refused with the run"
        );
        assert!(
            state
                .follow_up_windows
                .values()
                .filter(|window| window.run_id == run)
                .all(|window| window.closed_at.is_some()),
            "every window of the run is closed"
        );
    });
}

/// `run_step_tree` and `run_step_commit` upsert on `(run_step_id, repo_id)` and read back in
/// `repo_id` order, and a project delete counts both — two tables `MemStore` has never held.
#[tokio::test]
async fn trees_and_commits_upsert_on_their_repo_key_and_the_delete_counts_them() {
    let store = MemStore::demo();
    let core = a_repo(&store, "core").await;
    let docs = a_repo(&store, "docs").await;
    let (first, second) = if core < docs {
        (core, docs)
    } else {
        (docs, core)
    };
    let tree = |repo: RepoId, dirty: bool| RunStepTree {
        run_step_id: ids::STEP_R2_PRD,
        repo_id: repo,
        mode: Isolation::Worktree,
        path: "/tmp/tree".to_owned(),
        base_ref: "main".to_owned(),
        dirty,
        files_changed: None,
    };

    store
        .upsert_step_tree(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[tree(second, false), tree(first, false)],
        )
        .await
        .expect("both rows land");
    let rows = store
        .step_trees(ids::STEP_R2_PRD)
        .await
        .expect("the trees read back");
    assert_eq!(
        rows.iter().map(|row| row.repo_id).collect::<Vec<_>>(),
        vec![first, second],
        "repo_id order regardless of input order"
    );
    store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[tree(first, true)])
        .await
        .expect("the upsert replaces rather than inserts");
    let rows = store
        .step_trees(ids::STEP_R2_PRD)
        .await
        .expect("the trees read back");
    assert_eq!(rows.len(), 2, "still two rows");
    assert!(rows[0].dirty, "the row was replaced on its key");

    let stray = RunStepTree {
        run_step_id: ids::STEP_PLAN,
        ..tree(first, false)
    };
    assert!(
        matches!(
            store
                .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[stray])
                .await,
            Err(StoreError::Constraint(_))
        ),
        "a row for another step is refused"
    );
    assert!(
        matches!(
            store
                .upsert_step_tree(
                    StepFence::Unleased,
                    ids::STEP_R2_PRD,
                    &[tree(RepoId::new(), false)]
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "an unknown repo is a foreign key refusal"
    );
    assert!(matches!(
        store
            .upsert_step_tree(StepFence::Unleased, StepId::new(), &[])
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));
    store
        .upsert_step_tree(StepFence::Unleased, ids::STEP_R2_PRD, &[])
        .await
        .expect("an empty slice checks the step and writes nothing");

    let commit = |repo: RepoId, after: Option<&str>| RunStepCommit {
        run_step_id: ids::STEP_R2_PRD,
        repo_id: repo,
        before_hash: "abc".to_owned(),
        after_hash: after.map(ToOwned::to_owned),
    };
    store
        .record_commits(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[commit(second, None), commit(first, None)],
        )
        .await
        .expect("both rows land");
    store
        .record_commits(
            StepFence::Unleased,
            ids::STEP_R2_PRD,
            &[commit(first, Some("def"))],
        )
        .await
        .expect("the upsert replaces");
    let commits = store
        .step_commits(ids::STEP_R2_PRD)
        .await
        .expect("the commits read back");
    assert_eq!(
        commits.iter().map(|row| row.repo_id).collect::<Vec<_>>(),
        vec![first, second]
    );
    assert_eq!(commits[0].after_hash.as_deref(), Some("def"));
    assert!(matches!(
        store
            .record_commits(StepFence::Unleased, StepId::new(), &[])
            .await,
        Err(StoreError::NotFound {
            entity: "run_step",
            ..
        })
    ));
    assert!(
        store
            .step_trees(StepId::new())
            .await
            .expect("a list read is total")
            .is_empty(),
        "an unknown step has no trees, and is not NotFound"
    );

    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect("the reach is counted")
        .expect("the project exists");
    assert_eq!(reach.run_step_trees, 2, "MemStore now holds run_step_tree");
    assert_eq!(reach.run_step_commits, 2, "and run_step_commit");
    let taken = store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete lands");
    assert_eq!(taken, reach, "the report equals the act (PRD D13)");
    assert!(
        store
            .step_trees(ids::STEP_R2_PRD)
            .await
            .expect("the read is total")
            .is_empty(),
        "the rows went with their step"
    );
    assert!(
        store
            .step_commits(ids::STEP_R2_PRD)
            .await
            .expect("the read is total")
            .is_empty()
    );
}

/// The version is allocated inside the transaction, per `(item, kind)` (plan D6).
#[tokio::test]
async fn write_document_allocates_the_next_version_of_its_kind() {
    let store = MemStore::demo();
    let third = store
        .write_document(a_document(ids::HTUI_FEAT_1, "plan", Some(ids::STEP_PLAN)))
        .await
        .expect("the document lands");
    assert_eq!(third.version, 3, "the fixture holds plan v1 and v2");
    let fourth = store
        .write_document(a_document(ids::HTUI_FEAT_1, "plan", None))
        .await
        .expect("the document lands");
    assert_eq!(fourth.version, 4);
    let fresh = store
        .write_document(a_document(ids::HTUI_FEAT_1, "review", None))
        .await
        .expect("the document lands");
    assert_eq!(fresh.version, 1, "a kind with no rows starts at 1");

    assert!(matches!(
        store
            .write_document(a_document(ItemId::new(), "plan", None))
            .await,
        Err(StoreError::NotFound { entity: "item", .. })
    ));
    assert!(
        matches!(
            store
                .write_document(a_document(ids::HTUI_FEAT_1, "plan", Some(StepId::new())))
                .await,
            Err(StoreError::Constraint(_))
        ),
        "an unknown producing step is a foreign key refusal"
    );
    let duplicate = NewDocument {
        id: third.id,
        ..a_document(ids::HTUI_FEAT_1, "plan", None)
    };
    assert!(matches!(
        store.write_document(duplicate).await,
        Err(StoreError::Constraint(_))
    ));
}

/// Plan D2: `resolve_inputs` prefers this run's output, skips a fan-out loser and reports a
/// kind the item has no eligible row for — none of which `documents_of_kinds` does — and
/// (MOD-73) reads a hand-written version newer than this run's output.
#[tokio::test]
async fn resolve_inputs_prefers_this_run_and_skips_a_loser() {
    let store = MemStore::demo();
    let winner = gated_step(&store, new_step(ids::RUN_2, 1, 1, 0)).await;
    let loser = gated_step(&store, new_step(ids::RUN_2, 1, 1, 1)).await;
    let by_winner = store
        .write_document(a_document(ids::HTUI_FEAT_3, "implementation", Some(winner)))
        .await
        .expect("v1 lands");
    let by_loser = store
        .write_document(a_document(ids::HTUI_FEAT_3, "implementation", Some(loser)))
        .await
        .expect("v2 lands");
    assert_eq!((by_winner.version, by_loser.version), (1, 2));
    store
        .select_fanout(ids::RUN_2, 1, 1, winner, None)
        .await
        .expect("the selection lands");

    let kinds = ["implementation".to_owned(), "nope".to_owned()];
    let resolved = store
        .resolve_inputs(ids::HTUI_FEAT_3, ids::RUN_2, &kinds)
        .await
        .expect("the resolver answers");
    assert_eq!(
        resolved
            .iter()
            .map(|row| row.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["implementation", "nope"],
        "one entry per requested kind, in request order"
    );
    assert_eq!(
        resolved[0].document.as_ref().map(|row| row.id),
        Some(by_winner.id),
        "`selected IS NOT FALSE` excludes the loser's higher version"
    );
    assert_eq!(
        resolved[1].document, None,
        "a kind the item has no eligible row for is carried as None"
    );
    assert_eq!(
        store
            .documents_of_kinds(ids::HTUI_FEAT_3, &["implementation".to_owned()])
            .await
            .expect("the shipped read answers")
            .first()
            .map(|row| row.id),
        Some(by_loser.id),
        "documents_of_kinds excludes no loser (plan D2's contrast)"
    );

    let hand = store
        .write_document(a_document(ids::HTUI_FEAT_1, "plan", None))
        .await
        .expect("v3 lands");
    let preferred = store
        .resolve_inputs(ids::HTUI_FEAT_1, ids::RUN_1, &["plan".to_owned()])
        .await
        .expect("the resolver answers");
    assert_eq!(
        preferred[0].document.as_ref().map(|row| row.id),
        Some(hand.id),
        "a hand-written version newer than this run's output outranks it (MOD-73)"
    );

    let all = store
        .resolve_inputs(ids::HTUI_FEAT_1, ids::RUN_1, &[])
        .await
        .expect("the resolver answers");
    assert_eq!(
        all.iter().map(|row| row.kind.as_str()).collect::<Vec<_>>(),
        vec!["plan", "prd"],
        "an empty `kinds` is every kind the item has, in byte order"
    );
    assert!(
        store
            .resolve_inputs(ItemId::new(), ids::RUN_1, &["plan".to_owned()])
            .await
            .expect("the read is total")[0]
            .document
            .is_none(),
        "an unknown item resolves every kind to None rather than refusing"
    );
}

/// `R-TUI-9`'s close-out is one transaction, refused while any run of the item is active.
#[tokio::test]
async fn close_out_refuses_a_live_run_and_otherwise_writes_all_three_effects() {
    let store = MemStore::demo();
    let repo = a_repo(&store, "core").await;
    let summary = |item: ItemId, kind: &str| NewDocument {
        ..a_document(item, kind, None)
    };
    let commits = [RunStepCommit {
        run_step_id: ids::STEP_IMPL,
        repo_id: repo,
        before_hash: "abc".to_owned(),
        after_hash: Some("def".to_owned()),
    }];

    assert!(
        matches!(
            store
                .close_out(
                    ids::HTUI_FEAT_3,
                    Resolution::Withdrawn,
                    None,
                    summary(ids::HTUI_FEAT_3, "summary"),
                    &[]
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "RUN_2 is queued, so FEAT-3 cannot be closed out"
    );
    // MOD-144: FEAT-1's rework run RUN_4 is live; cancelling it leaves RUN_1 `done` as the
    // latest graph run, so FEAT-1 reads finished and the guards below are the ones asked.
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the rework run cancels");
    assert!(
        matches!(
            store
                .close_out(
                    ids::HTUI_FEAT_1,
                    Resolution::Done,
                    None,
                    summary(ids::HTUI_FEAT_1, "plan"),
                    &[]
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "the document must be a summary"
    );
    assert!(
        matches!(
            store
                .close_out(
                    ids::HTUI_FEAT_1,
                    Resolution::Done,
                    None,
                    summary(ids::HTUI_ANA_2, "summary"),
                    &[]
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "the summary must name the item being closed"
    );
    assert!(
        matches!(
            store
                .close_out(
                    ids::HTUI_ANA_2,
                    Resolution::Done,
                    None,
                    summary(ids::HTUI_ANA_2, "summary"),
                    &[]
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "open does not close as done (ANA-11 §4.2)"
    );
    assert!(matches!(
        store
            .close_out(
                ItemId::new(),
                Resolution::Withdrawn,
                None,
                summary(ItemId::new(), "summary"),
                &[]
            )
            .await,
        Err(StoreError::NotFound { entity: "item", .. })
    ));
    assert_eq!(
        store
            .documents(ids::HTUI_FEAT_1)
            .await
            .expect("the heads read back")
            .len(),
        3,
        "no refusal wrote a document"
    );

    let written = store
        .close_out(
            ids::HTUI_FEAT_1,
            Resolution::Done,
            None,
            summary(ids::HTUI_FEAT_1, "summary"),
            &commits,
        )
        .await
        .expect("the close-out lands");
    assert_eq!(written.version, 1, "the first summary of the item");
    let item = store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("the item reads back")
        .expect("it exists");
    assert_eq!(item.status, Status::Closed);
    assert_eq!(item.resolution, Some(Resolution::Done), "and says why");
    assert!(item.closed_at.is_some(), "only close-out stamps closed_at");
    assert_eq!(
        store
            .step_commits(ids::STEP_IMPL)
            .await
            .expect("the commits read back")
            .len(),
        1
    );
}

/// MOD-41 blueprint B-1: `close_out`'s per-commit check passes no fence. Close-out runs on a
/// finished item with no lease of its own, so its commits land even on a run whose lease
/// still names a dead owner, where a fenced `record_commits` under no lease is refused.
#[tokio::test]
async fn close_out_records_commits_without_a_fence() {
    let store = MemStore::demo();
    let repo = a_repo(&store, "core").await;
    let run = store.read(|state| {
        state
            .steps
            .get(&ids::STEP_IMPL)
            .expect("the fixture step")
            .run_id
    });
    assert!(
        store.read(|state| !state.lease_owners.contains_key(&run)),
        "the finished run's lease was released"
    );
    let dead = Uuid::now_v7();
    store.write(|state| state.lease_owners.insert(run, dead));
    let commit = RunStepCommit {
        run_step_id: ids::STEP_IMPL,
        repo_id: repo,
        before_hash: "abc".to_owned(),
        after_hash: Some("def".to_owned()),
    };
    assert!(
        matches!(
            store
                .record_commits(
                    StepFence::Unleased,
                    ids::STEP_IMPL,
                    std::slice::from_ref(&commit)
                )
                .await,
            Err(StoreError::Fenced { step }) if step == ids::STEP_IMPL
        ),
        "the fenced writer is refused on a run whose lease names an owner"
    );

    // MOD-144: cancel the rework run; RUN_1 `done` is then the latest, so FEAT-1 is finished.
    store
        .finish_run(ids::RUN_4, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the rework run cancels");
    store
        .close_out(
            ids::HTUI_FEAT_1,
            Resolution::Done,
            None,
            a_document(ids::HTUI_FEAT_1, "summary", None),
            std::slice::from_ref(&commit),
        )
        .await
        .expect("close-out checks the step, not a fence");
    assert_eq!(
        store
            .step_commits(ids::STEP_IMPL)
            .await
            .expect("the commits read back"),
        vec![commit],
        "the close-out's one commit row is stored"
    );
}

/// ANA-2 invariant 7's refusal note: every foreign key is checked before the insert.
#[tokio::test]
async fn add_note_writes_the_row_and_refuses_every_dangling_reference() {
    let store = MemStore::demo();
    let note = |item: ItemId, author, step| NewNote {
        id: NoteId::new(),
        item_id: item,
        body: "refused".to_owned(),
        created_by: author,
        box_id: Some(ids::BOX),
        via_step_id: step,
        created_at: Utc::now(),
    };
    let written = store
        .add_note(note(ids::HTUI_FEAT_1, ids::USER, Some(ids::STEP_IMPL)))
        .await
        .expect("the note lands");
    assert_eq!(
        store
            .notes(ids::HTUI_FEAT_1)
            .await
            .expect("the notes read back")
            .last(),
        Some(&written),
        "the returned row is the stored row"
    );
    for bad in [
        note(ItemId::new(), ids::USER, None),
        note(ids::HTUI_FEAT_1, UserId::new(), None),
        note(ids::HTUI_FEAT_1, ids::USER, Some(StepId::new())),
    ] {
        assert!(
            matches!(store.add_note(bad).await, Err(StoreError::Constraint(_))),
            "a dangling reference is a foreign key refusal"
        );
    }
    let duplicate = NewNote {
        id: written.id,
        ..note(ids::HTUI_FEAT_1, ids::USER, None)
    };
    assert!(matches!(
        store.add_note(duplicate).await,
        Err(StoreError::Constraint(_))
    ));
}

/// MOD-37 R-6: what `create_phase_agents` writes is what every inherent reader answers, and a
/// project delete takes it. The store-side half is the conformance case
/// `phase_agents_are_written_whole_and_counted`.
#[tokio::test]
async fn written_phase_agents_answer_every_reader() {
    let store = MemStore::demo();
    let implement = ids::PHASE_HTUI_IMPLEMENT;
    let row = |position: i32, agent_id: AgentId, model: &str| PhaseAgent {
        phase_id: implement,
        position,
        agent_id,
        model: model.to_owned(),
    };
    let first = row(0, ids::AGENT_CLAUDE, "sonnet");
    let second = row(1, ids::AGENT_AGY, "opus");
    store
        .create_phase_agents(implement, &[second.clone(), first.clone()])
        .await
        .expect("the rows are written");

    assert_eq!(
        store
            .phase_agents(implement)
            .await
            .expect("the read is total"),
        vec![first.clone(), second.clone()],
        "candidates come back in position order, not insertion order"
    );
    let resolved = store
        .resolve_graph(ids::HTUI_FEAT_1)
        .await
        .expect("the graph resolves")
        .expect("FEAT items have a default graph");
    assert!(
        resolved
            .phases
            .iter()
            .any(|phase| phase.phase.id == implement),
        "the implement phase is in the FEAT graph"
    );
    for phase in &resolved.phases {
        let expected = if phase.phase.id == implement {
            vec![first.clone(), second.clone()]
        } else {
            Vec::new()
        };
        assert_eq!(
            phase.agents, expected,
            "resolve_graph carries each phase's own candidates"
        );
    }

    let report = store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the project is deleted");
    assert_eq!(report.phase_agents, 2, "the delete counts the two rows");
    assert!(
        store
            .phase_agents(implement)
            .await
            .expect("the read is total")
            .is_empty(),
        "and takes them with their phase"
    );
}
