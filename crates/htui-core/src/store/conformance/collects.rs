//! MOD-132 M2 T1 collect rows, box targets, box choices and liveness.

use super::*;

// ---- MOD-132 M2 T1: a driven run's `run_collect` rows (P1, P5, P6, P8-P10) --------------------
//
// A driven run's prepare writes one `prepared` row per repo (`record_prepared`, once per pair); its
// collect stage moves them to `waiting` (`await_collect`); a person's request moves `waiting`,
// `needs_consent` and `refused` rows to `requested` while the run is parked
// (`request_collect`); the driving box finds the run (`pending_collects`) and settles each row
// (`settle_collect`). The fenced writes name the run's stage row when refused.

/// The seed base every case records (40 lowercase hex).
pub(super) const COLLECT_BASE: &str = "1111111111111111111111111111111111111111";

/// A collected tip.
pub(super) const COLLECT_TIP: &str = "2222222222222222222222222222222222222222";

/// A local tip a rewrite would drop.
pub(super) const COLLECT_FROM: &str = "3333333333333333333333333333333333333333";

/// The local branch's tip when a consent was asked (MOD-132 M3 P1); apart from
/// [`COLLECT_FROM`], so a swapped column shows.
pub(super) const COLLECT_LOCAL: &str = "4444444444444444444444444444444444444444";

/// A driven run (P1) of a fresh item over `repos` fresh repos (in `repo_id` order): its work on a
/// docker target's child box, driven and claimed by the fixture box under the answered owner.
pub(super) async fn driven_run<S: WriteStore>(
    case: &str,
    store: &S,
    name: &str,
    repos: usize,
) -> (RunId, Vec<RepoId>, Uuid) {
    let mut scope = Vec::new();
    for index in 0..repos {
        scope.push(
            store
                .create_repo(new_repo(
                    ids::PROJECT_HTUI,
                    &format!("{name}-{index}"),
                    false,
                ))
                .await
                .expect(case)
                .id,
        );
    }
    scope.sort_unstable();
    let child = driven_child_box(case, store, name).await;
    let item = mint_tagged(case, store, name, &[]).await;
    let run = run_on_box(case, store, item, scope.clone(), child, Some(ids::BOX)).await;
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, seam_clock(), LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: the driving box claims the driven run"
    );
    assert!(
        run_row(case, store, run).await.is_driven(),
        "{case}: the run is driven (P1)"
    );
    (run, scope, owner)
}

/// The `prepared` row prepare records for `repo` of `run` (P4's names).
pub(super) fn prepared_row(run: RunId, repo: RepoId) -> NewRunCollect {
    NewRunCollect {
        run_id: run,
        repo_id: repo,
        target_dir: format!("htui-runs/{run}/{repo}"),
        run_branch: format!("htui/run/{run}"),
        base: COLLECT_BASE.to_owned(),
        local_branch: format!("htui/run/{run}"),
    }
}

/// A `running` stage row of `run` at `position` keyed `key`, with no agent, as the engine writes
/// it (P6, P8).
pub(super) async fn running_stage<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    position: i32,
    key: &str,
) -> StepId {
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position,
            attempt: 1,
            fanout_index: 0,
            phase_name: key.to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Stage,
            parent_step_id: None,
            node_key: Some(key.to_owned()),
        })
        .await
        .unwrap_or_else(|error| panic!("{case}: the `{key}` stage row is created: {error}"))
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, seam_clock())
            .await
            .expect(case),
        "{case}: the `{key}` row runs"
    );
    step
}

/// A driven run walked to its collect stage: prepare recorded every repo and passed, the collect
/// row parked the run, every row `waiting`. Answers the run, its repos, the owner and the
/// collect row.
pub(super) async fn parked_driven_run<S: WriteStore>(
    case: &str,
    store: &S,
    name: &str,
    repos: usize,
) -> (RunId, Vec<RepoId>, Uuid, StepId) {
    let (run, scope, owner) = driven_run(case, store, name, repos).await;
    let fence = StepFence::Lease(owner);
    let prepare = running_stage(case, store, run, PREPARE_POSITION, PREPARE_KEY).await;
    for &repo in &scope {
        assert!(
            store
                .record_prepared(fence, &prepared_row(run, repo))
                .await
                .expect(case),
            "{case}: prepare records {repo}"
        );
    }
    assert!(
        store
            .pass_step(fence, prepare, None, seam_clock())
            .await
            .expect(case),
        "{case}: prepare passes"
    );
    let collect = running_stage(case, store, run, COLLECT_POSITION, COLLECT_KEY).await;
    assert_eq!(
        store.await_collect(fence, run).await.expect(case),
        repos,
        "{case}: every row waits"
    );
    assert_eq!(
        store.park_step(fence, collect).await.expect(case),
        ParkOutcome::Parked,
        "{case}: the collect row parks the run"
    );
    (run, scope, owner, collect)
}

/// `(repo_id, state)` of `run`'s rows, in the store's order.
pub(super) async fn collect_states<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
) -> Vec<(RepoId, CollectState)> {
    store
        .run_collects(run)
        .await
        .expect(case)
        .into_iter()
        .map(|row| (row.repo_id, row.state))
        .collect()
}

/// `run`'s row of `repo`.
pub(super) async fn collect_row<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    repo: RepoId,
) -> RunCollect {
    store
        .run_collects(run)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.repo_id == repo)
        .unwrap_or_else(|| panic!("{case}: {run} has a row of {repo}"))
}

/// A consent to `tip`, naming `paths`.
pub(super) fn consent_to(tip: &str, paths: &[&str]) -> CollectConsent {
    CollectConsent {
        tip: tip.to_owned(),
        from: Some(COLLECT_FROM.to_owned()),
        force: true,
        config_paths: paths.iter().map(|path| (*path).to_owned()).collect(),
    }
}

/// MOD-132 M2 P5: `record_prepared` writes one `prepared` row per (run, repo) and answers `false`,
/// writing nothing, for a second; its refusals (the shape, an unknown run, another owner's lease
/// naming the prepare row, an unknown repo) write nothing.
pub(super) async fn record_prepared_is_once_per_run_and_repo<S: WriteStore>(store: &S) {
    const CASE: &str = "record_prepared_is_once_per_run_and_repo";
    let (run, repos, owner) = driven_run(CASE, store, "prepared once", 2).await;
    let fence = StepFence::Lease(owner);
    let prepare = running_stage(CASE, store, run, PREPARE_POSITION, PREPARE_KEY).await;

    let bad = NewRunCollect {
        base: "main".to_owned(),
        ..prepared_row(run, repos[0])
    };
    assert_eq!(
        store.record_prepared(fence, &bad).await,
        Err(StoreError::Constraint(
            bad.refusal().expect("a base that is no hash is refused")
        )),
        "{CASE}: a base that is no hash is Constraint"
    );
    let blank = NewRunCollect {
        target_dir: String::new(),
        ..prepared_row(run, repos[0])
    };
    assert_eq!(
        store.record_prepared(fence, &blank).await,
        Err(StoreError::Constraint(collect_column_is_blank(
            "target_dir"
        ))),
        "{CASE}: a blank target dir is Constraint"
    );
    let unknown = RunId::new();
    assert!(
        matches!(
            store
                .record_prepared(fence, &prepared_row(unknown, repos[0]))
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );
    assert_eq!(
        store
            .record_prepared(
                StepFence::Lease(Uuid::now_v7()),
                &prepared_row(run, repos[0])
            )
            .await,
        Err(StoreError::Fenced { step: prepare }),
        "{CASE}: another owner's write is Fenced, naming the prepare row"
    );
    assert_eq!(
        store
            .record_prepared(StepFence::Unleased, &prepared_row(run, repos[0]))
            .await,
        Err(StoreError::Fenced { step: prepare }),
        "{CASE}: an unleased write on a leased run is Fenced"
    );
    let stray = RepoId::new();
    assert_eq!(
        store
            .record_prepared(fence, &prepared_row(run, stray))
            .await,
        Err(StoreError::Constraint(references_no_row(
            "run_collect.repo_id",
            stray,
            "repo"
        ))),
        "{CASE}: an unknown repo is Constraint"
    );
    assert!(
        store.run_collects(run).await.expect(CASE).is_empty(),
        "{CASE}: the refusals wrote nothing"
    );

    assert!(
        store
            .record_prepared(fence, &prepared_row(run, repos[1]))
            .await
            .expect(CASE),
        "{CASE}: the first write of a pair is true"
    );
    let again = NewRunCollect {
        target_dir: "htui-runs/elsewhere".to_owned(),
        base: COLLECT_TIP.to_owned(),
        ..prepared_row(run, repos[1])
    };
    assert!(
        !store.record_prepared(fence, &again).await.expect(CASE),
        "{CASE}: a second write of the pair is false"
    );
    assert!(
        store
            .record_prepared(fence, &prepared_row(run, repos[0]))
            .await
            .expect(CASE),
        "{CASE}: the other repo's first write is true"
    );

    let rows = store.run_collects(run).await.expect(CASE);
    assert_eq!(
        rows.iter().map(|row| row.repo_id).collect::<Vec<_>>(),
        repos,
        "{CASE}: one row per repo, in repo_id order"
    );
    for (row, repo) in rows.iter().zip(&repos) {
        let want = prepared_row(run, *repo);
        assert_eq!(
            (
                row.run_id,
                row.target_dir.as_str(),
                row.run_branch.as_str(),
                row.base.as_str(),
                row.local_branch.as_str(),
                row.state,
            ),
            (
                run,
                want.target_dir.as_str(),
                want.run_branch.as_str(),
                COLLECT_BASE,
                want.local_branch.as_str(),
                CollectState::Prepared,
            ),
            "{CASE}: the row holds the first write's facts, prepared"
        );
        assert_eq!(
            (
                &row.tip,
                &row.rewritten_from,
                &row.local_tip,
                &row.config_paths,
                &row.refusal,
                &row.consent,
                row.requested_by,
                row.requested_at,
            ),
            (&None, &None, &None, &Vec::new(), &None, &None, None, None),
            "{CASE}: no outcome and no request yet"
        );
    }
    assert!(
        store.run_collects(unknown).await.expect(CASE).is_empty(),
        "{CASE}: an unknown run has no rows"
    );
}

/// MOD-132 M2 P8: `await_collect` moves `prepared` rows to `waiting` and nothing else; it is
/// fenced, naming the collect row.
pub(super) async fn await_collect_moves_only_prepared<S: WriteStore>(store: &S) {
    const CASE: &str = "await_collect_moves_only_prepared";
    let (run, repos, owner, collect) = parked_driven_run(CASE, store, "awaited", 3).await;
    let fence = StepFence::Lease(owner);
    assert_eq!(
        store.await_collect(fence, run).await.expect(CASE),
        0,
        "{CASE}: waiting rows do not move again"
    );
    assert_eq!(
        store
            .request_collect(run, &[], ids::USER, seam_clock())
            .await
            .expect(CASE),
        RequestCollect::Requested(3),
        "{CASE}: the request moves the three"
    );
    assert!(
        store
            .settle_collect(
                fence,
                run,
                repos[0],
                &CollectSettle::Refused {
                    reason: "the target is gone".to_owned()
                },
                seam_clock(),
            )
            .await
            .expect(CASE),
        "{CASE}: one row is refused"
    );
    assert!(
        store
            .settle_collect(fence, run, repos[1], &CollectSettle::Nothing, seam_clock())
            .await
            .expect(CASE),
        "{CASE}: one row has nothing"
    );
    let late = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "awaited-late", false))
        .await
        .expect(CASE)
        .id;
    assert!(
        store
            .record_prepared(fence, &prepared_row(run, late))
            .await
            .expect(CASE),
        "{CASE}: a late row is prepared"
    );
    let before = collect_states(CASE, store, run).await;

    assert_eq!(
        store
            .await_collect(StepFence::Lease(Uuid::now_v7()), run)
            .await,
        Err(StoreError::Fenced { step: collect }),
        "{CASE}: another owner's await is Fenced, naming the collect row"
    );
    assert!(
        matches!(
            store.await_collect(fence, RunId::new()).await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );
    assert_eq!(
        collect_states(CASE, store, run).await,
        before,
        "{CASE}: the refusals moved nothing"
    );

    assert_eq!(
        store.await_collect(fence, run).await.expect(CASE),
        1,
        "{CASE}: only the prepared row moves"
    );
    let mut want = before;
    for (repo, state) in &mut want {
        if *repo == late {
            *state = CollectState::Waiting;
        }
    }
    assert_eq!(
        collect_states(CASE, store, run).await,
        want,
        "{CASE}: refused, nothing and requested rows are left alone"
    );
}

/// MOD-132 M2 P5, P10: `request_collect` moves nothing of a run that is not `awaiting_approval`,
/// and is NotFound for an unknown run.
pub(super) async fn request_collect_refuses_a_run_that_is_not_waiting<S: WriteStore>(store: &S) {
    const CASE: &str = "request_collect_refuses_a_run_that_is_not_waiting";
    let (run, repos, owner) = driven_run(CASE, store, "not waiting", 2).await;
    let fence = StepFence::Lease(owner);
    for &repo in &repos {
        store
            .record_prepared(fence, &prepared_row(run, repo))
            .await
            .expect(CASE);
    }
    running_stage(CASE, store, run, COLLECT_POSITION, COLLECT_KEY).await;
    assert_eq!(store.await_collect(fence, run).await.expect(CASE), 2);
    let before = store.run_collects(run).await.expect(CASE);

    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::Running,
        "{CASE}: the run is not parked"
    );
    assert_eq!(
        store
            .request_collect(
                run,
                &[(repos[0], consent_to(COLLECT_TIP, &[]))],
                ids::USER,
                seam_clock()
            )
            .await
            .expect(CASE),
        RequestCollect::RunNotWaiting,
        "{CASE}: a running run is not waiting"
    );
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        before,
        "{CASE}: nothing moved"
    );
    assert!(
        matches!(
            store
                .request_collect(RunId::new(), &[], ids::USER, seam_clock())
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );

    assert!(
        store
            .transition_run(run, RunStatus::Running, RunStatus::Stopped, seam_clock())
            .await
            .expect(CASE),
        "{CASE}: the run stops"
    );
    assert_eq!(
        store
            .request_collect(run, &[], ids::USER, seam_clock())
            .await
            .expect(CASE),
        RequestCollect::RunNotWaiting,
        "{CASE}: a stopped run is not waiting"
    );
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        before,
        "{CASE}: nothing moved"
    );
}

/// MOD-132 M2 P5, P10: on a parked run, `request_collect` moves `waiting`, `needs_consent` and
/// `refused` rows to `requested` with their repo's consent (or none), the user and the instant,
/// and leaves `prepared`, `requested`, `collected` and `nothing` rows alone; with no row to move
/// it is `NothingToCollect`.
pub(super) async fn request_collect_moves_only_requestable_rows_with_their_consent<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "request_collect_moves_only_requestable_rows_with_their_consent";
    let (run, repos, owner, _) = parked_driven_run(CASE, store, "requested", 5).await;
    let fence = StepFence::Lease(owner);
    let first_at = seam_clock();
    assert_eq!(
        store
            .request_collect(run, &[], ids::USER, first_at)
            .await
            .expect(CASE),
        RequestCollect::Requested(5),
        "{CASE}: every waiting row moves"
    );
    for row in store.run_collects(run).await.expect(CASE) {
        assert_eq!(
            (row.state, &row.consent, row.requested_by, row.requested_at),
            (
                CollectState::Requested,
                &None,
                Some(ids::USER),
                Some(first_at)
            ),
            "{CASE}: requested, no consent, by the user at the instant"
        );
    }
    let settle = async |repo: RepoId, outcome: CollectSettle| {
        assert!(
            store
                .settle_collect(fence, run, repo, &outcome, seam_clock())
                .await
                .expect(CASE),
            "{CASE}: {repo} settles {outcome:?}"
        );
    };
    settle(
        repos[0],
        CollectSettle::NeedsConsent {
            tip: COLLECT_TIP.to_owned(),
            rewritten_from: Some(COLLECT_FROM.to_owned()),
            local_tip: Some(COLLECT_FROM.to_owned()),
            config_paths: vec![".envrc".to_owned()],
        },
    )
    .await;
    settle(
        repos[1],
        CollectSettle::Refused {
            reason: "the target is gone".to_owned(),
        },
    )
    .await;
    settle(
        repos[2],
        CollectSettle::Collected {
            tip: COLLECT_TIP.to_owned(),
        },
    )
    .await;
    settle(repos[3], CollectSettle::Nothing).await;
    let late = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "requested-late", false))
        .await
        .expect(CASE)
        .id;
    store
        .record_prepared(fence, &prepared_row(run, late))
        .await
        .expect(CASE);
    let before = store.run_collects(run).await.expect(CASE);

    let consent = consent_to(COLLECT_TIP, &[".envrc"]);
    let second_at = first_at + TimeDelta::seconds(1);
    assert_eq!(
        store
            .request_collect(
                run,
                &[
                    (repos[0], consent.clone()),
                    (repos[2], consent_to(COLLECT_FROM, &[])),
                    (RepoId::new(), consent_to(COLLECT_FROM, &[])),
                ],
                ids::USER,
                second_at,
            )
            .await
            .expect(CASE),
        RequestCollect::Requested(2),
        "{CASE}: the needs_consent and the refused row move"
    );
    let after = store.run_collects(run).await.expect(CASE);
    for (old, new) in before.iter().zip(&after) {
        if new.repo_id == repos[0] || new.repo_id == repos[1] {
            let want_consent = (new.repo_id == repos[0]).then(|| consent.clone());
            assert_eq!(
                (new.state, &new.consent, new.requested_by, new.requested_at),
                (
                    CollectState::Requested,
                    &want_consent,
                    Some(ids::USER),
                    Some(second_at)
                ),
                "{CASE}: {} is requested again, with its own consent or none",
                new.repo_id
            );
            assert_eq!(
                (
                    &new.tip,
                    &new.rewritten_from,
                    &new.local_tip,
                    &new.config_paths
                ),
                (
                    &old.tip,
                    &old.rewritten_from,
                    &old.local_tip,
                    &old.config_paths
                ),
                "{CASE}: the consent prompt's facts stay until the collect settles"
            );
            if new.repo_id == repos[0] {
                assert_eq!(
                    new.local_tip.as_deref(),
                    Some(COLLECT_FROM),
                    "{CASE}: the needs_consent row keeps the local tip it was asked over"
                );
            }
            assert_eq!(
                new.refusal, None,
                "{CASE}: a requested row holds no refusal (chk_run_collect_refusal)"
            );
        } else {
            assert_eq!(
                new, old,
                "{CASE}: {} ({}) is left alone, a consent naming it ignored",
                new.repo_id, old.state
            );
        }
    }

    settle(repos[0], CollectSettle::Nothing).await;
    settle(repos[1], CollectSettle::Nothing).await;
    settle(repos[4], CollectSettle::Nothing).await;
    let settled = store.run_collects(run).await.expect(CASE);
    assert_eq!(
        store
            .request_collect(run, &[], ids::USER, seam_clock())
            .await
            .expect(CASE),
        RequestCollect::NothingToCollect,
        "{CASE}: nothing waiting, nothing refused, nothing needing consent"
    );
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        settled,
        "{CASE}: and nothing moved"
    );
}

/// MOD-132 M2 P10: `pending_collects` lists the runs a box drives that are parked with a
/// `requested` row, and no other.
pub(super) async fn pending_collects_keys_on_the_executing_box_and_a_requested_row<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "pending_collects_keys_on_the_executing_box_and_a_requested_row";
    let (run, repos, owner, _) = parked_driven_run(CASE, store, "pending", 2).await;
    let child = run_row(CASE, store, run).await.target_box_id;
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: waiting rows are no request"
    );
    store
        .request_collect(run, &[], ids::USER, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        vec![run],
        "{CASE}: the driving box owes the collect"
    );
    assert_eq!(
        store.pending_collects(child).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: the target box does not"
    );
    assert_eq!(
        store.pending_collects(BoxId::new()).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: an unknown box owes nothing"
    );

    let (other, _, _, _) = parked_driven_run(CASE, store, "pending later", 1).await;
    store
        .request_collect(other, &[], ids::USER, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        vec![run, other],
        "{CASE}: both, in queued order"
    );

    let fence = StepFence::Lease(owner);
    store
        .settle_collect(fence, run, repos[0], &CollectSettle::Nothing, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        vec![run, other],
        "{CASE}: one requested row is enough"
    );
    store
        .settle_collect(
            fence,
            run,
            repos[1],
            &CollectSettle::Refused {
                reason: "the target is gone".to_owned(),
            },
            seam_clock(),
        )
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        vec![other],
        "{CASE}: a run with no requested row is not owed"
    );
    assert!(
        store
            .transition_run(
                other,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                seam_clock()
            )
            .await
            .expect(CASE),
        "{CASE}: the other run unparks"
    );
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: a running run is not owed, whatever its rows"
    );
}

/// MOD-132 M2 R1 F2: `pending_collects` also lists a parked run whose every `run_collect` row is
/// home (`collected` or `nothing`) with none `requested`: a collect that settled every repo and
/// died before its unpark, which the driving box's collect then ends. A run with no row, one
/// with a row still to collect, one that is not parked and one another box drives are not
/// listed.
pub(super) async fn pending_collects_lists_a_parked_run_whose_every_row_is_home<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "pending_collects_lists_a_parked_run_whose_every_row_is_home";
    let (run, repos, owner, _) = parked_driven_run(CASE, store, "home", 2).await;
    let child = run_row(CASE, store, run).await.target_box_id;
    let (empty, _, _, _) = parked_driven_run(CASE, store, "home empty", 0).await;
    let fence = StepFence::Lease(owner);
    store
        .request_collect(run, &[], ids::USER, seam_clock())
        .await
        .expect(CASE);
    store
        .settle_collect(
            fence,
            run,
            repos[0],
            &CollectSettle::Collected {
                tip: COLLECT_TIP.to_owned(),
            },
            seam_clock(),
        )
        .await
        .expect(CASE);
    store
        .settle_collect(
            fence,
            run,
            repos[1],
            &CollectSettle::NeedsConsent {
                tip: COLLECT_TIP.to_owned(),
                rewritten_from: None,
                local_tip: None,
                config_paths: vec![".envrc".to_owned()],
            },
            seam_clock(),
        )
        .await
        .expect(CASE);
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: a row still to collect is a person's to request"
    );

    store
        .request_collect(run, &[], ids::USER, seam_clock())
        .await
        .expect(CASE);
    store
        .settle_collect(fence, run, repos[1], &CollectSettle::Nothing, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        store
            .run_collects(run)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.state)
            .collect::<Vec<_>>(),
        [CollectState::Collected, CollectState::Nothing],
        "{CASE}: every row is home"
    );
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        vec![run],
        "{CASE}: the driving box owes the run its end; a run with no row is not owed"
    );
    assert_eq!(
        store.pending_collects(child).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: the target box does not"
    );
    assert!(
        store
            .transition_run(
                empty,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                seam_clock()
            )
            .await
            .expect(CASE),
        "{CASE}: the empty run unparks"
    );
    assert!(
        store
            .transition_run(
                run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                seam_clock()
            )
            .await
            .expect(CASE),
        "{CASE}: the run unparks"
    );
    assert_eq!(
        store.pending_collects(ids::BOX).await.expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: a running run is not owed, whatever its rows"
    );
}

/// MOD-132 M2 P9: `settle_collect` writes each outcome's state and facts over a `requested` row,
/// overwriting the last outcome's and clearing the consent; a row that is not `requested` (or
/// not there) answers `false` and is left alone.
pub(super) async fn settle_collect_writes_each_outcome_and_clears_consent<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "settle_collect_writes_each_outcome_and_clears_consent";
    let (run, repos, owner, _) = parked_driven_run(CASE, store, "settled", 4).await;
    let fence = StepFence::Lease(owner);
    let consents: Vec<(RepoId, CollectConsent)> = repos
        .iter()
        .map(|repo| (*repo, consent_to(COLLECT_TIP, &[".envrc"])))
        .collect();
    store
        .request_collect(run, &consents, ids::USER, seam_clock())
        .await
        .expect(CASE);
    let at = seam_clock() + TimeDelta::seconds(5);
    let outcomes = [
        CollectSettle::Collected {
            tip: COLLECT_TIP.to_owned(),
        },
        CollectSettle::Nothing,
        CollectSettle::NeedsConsent {
            tip: COLLECT_TIP.to_owned(),
            rewritten_from: Some(COLLECT_FROM.to_owned()),
            local_tip: Some(COLLECT_LOCAL.to_owned()),
            config_paths: vec![".envrc".to_owned(), "tools/run.sh".to_owned()],
        },
        CollectSettle::Refused {
            reason: "the target refused the bundle".to_owned(),
        },
    ];
    for (repo, outcome) in repos.iter().zip(&outcomes) {
        assert!(
            store
                .settle_collect(fence, run, *repo, outcome, at)
                .await
                .expect(CASE),
            "{CASE}: {outcome:?} settles a requested row"
        );
    }
    let facts = |row: &RunCollect| {
        (
            row.state,
            row.tip.clone(),
            row.rewritten_from.clone(),
            row.local_tip.clone(),
            row.config_paths.clone(),
            row.refusal.clone(),
            row.consent.clone(),
            row.updated_at,
        )
    };
    let rows = store.run_collects(run).await.expect(CASE);
    assert_eq!(
        rows.iter().map(facts).collect::<Vec<_>>(),
        vec![
            (
                CollectState::Collected,
                Some(COLLECT_TIP.to_owned()),
                None,
                None,
                Vec::new(),
                None,
                None,
                at
            ),
            (
                CollectState::Nothing,
                None,
                None,
                None,
                Vec::new(),
                None,
                None,
                at
            ),
            (
                CollectState::NeedsConsent,
                Some(COLLECT_TIP.to_owned()),
                Some(COLLECT_FROM.to_owned()),
                Some(COLLECT_LOCAL.to_owned()),
                vec![".envrc".to_owned(), "tools/run.sh".to_owned()],
                None,
                None,
                at
            ),
            (
                CollectState::Refused,
                None,
                None,
                None,
                Vec::new(),
                Some("the target refused the bundle".to_owned()),
                None,
                at
            ),
        ],
        "{CASE}: each outcome's facts, the consent cleared, updated at the instant"
    );

    for (repo, outcome) in repos.iter().zip(&outcomes) {
        assert!(
            !store
                .settle_collect(fence, run, *repo, &CollectSettle::Nothing, seam_clock())
                .await
                .expect(CASE),
            "{CASE}: a {:?} row is not requested: false",
            outcome.state()
        );
    }
    let late = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "settled-late", false))
        .await
        .expect(CASE)
        .id;
    store
        .record_prepared(fence, &prepared_row(run, late))
        .await
        .expect(CASE);
    assert!(
        !store
            .settle_collect(fence, run, late, &CollectSettle::Nothing, seam_clock())
            .await
            .expect(CASE),
        "{CASE}: a prepared row is not requested: false"
    );
    assert!(
        !store
            .settle_collect(
                fence,
                run,
                RepoId::new(),
                &CollectSettle::Nothing,
                seam_clock()
            )
            .await
            .expect(CASE),
        "{CASE}: no row: false"
    );
    let mut want = rows;
    want.push(collect_row(CASE, store, run, late).await);
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        want,
        "{CASE}: the falses wrote nothing"
    );

    assert_eq!(
        store
            .request_collect(run, &[], ids::USER, seam_clock())
            .await
            .expect(CASE),
        RequestCollect::Requested(2),
        "{CASE}: the needs_consent and the refused row are asked for again"
    );
    for repo in [repos[2], repos[3]] {
        assert!(
            store
                .settle_collect(
                    fence,
                    run,
                    repo,
                    &CollectSettle::Collected {
                        tip: COLLECT_FROM.to_owned()
                    },
                    at,
                )
                .await
                .expect(CASE),
            "{CASE}: {repo} is collected"
        );
        assert_eq!(
            facts(&collect_row(CASE, store, run, repo).await),
            (
                CollectState::Collected,
                Some(COLLECT_FROM.to_owned()),
                None,
                None,
                Vec::new(),
                None,
                None,
                at
            ),
            "{CASE}: the last outcome's rewrite, local tip, paths and refusal are overwritten"
        );
    }
}

/// MOD-132 M2 P9: `settle_collect` is fenced: another owner's or an unleased settle is `Fenced`,
/// naming the collect row, and writes nothing; an unknown run is NotFound.
pub(super) async fn settle_collect_is_fenced<S: WriteStore>(store: &S) {
    const CASE: &str = "settle_collect_is_fenced";
    let (run, repos, _, collect) = parked_driven_run(CASE, store, "fenced", 1).await;
    store
        .request_collect(
            run,
            &[(repos[0], consent_to(COLLECT_TIP, &[]))],
            ids::USER,
            seam_clock(),
        )
        .await
        .expect(CASE);
    let before = store.run_collects(run).await.expect(CASE);
    for fence in [StepFence::Lease(Uuid::now_v7()), StepFence::Unleased] {
        assert_eq!(
            store
                .settle_collect(fence, run, repos[0], &CollectSettle::Nothing, seam_clock())
                .await,
            Err(StoreError::Fenced { step: collect }),
            "{CASE}: {fence:?} is Fenced, naming the collect row"
        );
    }
    assert!(
        matches!(
            store
                .settle_collect(
                    StepFence::Unleased,
                    RunId::new(),
                    repos[0],
                    &CollectSettle::Nothing,
                    seam_clock()
                )
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        before,
        "{CASE}: the row is still requested, with its consent"
    );
}

/// MOD-132 M2 P5: a `refused` row needs its reason, and a tip is a commit hash: both stores refuse
/// the outcome before writing (`chk_run_collect_refusal` is the backstop).
pub(super) async fn settle_collect_refuses_a_refusal_without_a_reason<S: WriteStore>(store: &S) {
    const CASE: &str = "settle_collect_refuses_a_refusal_without_a_reason";
    let (run, repos, owner, _) = parked_driven_run(CASE, store, "no reason", 1).await;
    let fence = StepFence::Lease(owner);
    store
        .request_collect(run, &[], ids::USER, seam_clock())
        .await
        .expect(CASE);
    let before = store.run_collects(run).await.expect(CASE);
    for reason in ["", "  "] {
        assert_eq!(
            store
                .settle_collect(
                    fence,
                    run,
                    repos[0],
                    &CollectSettle::Refused {
                        reason: reason.to_owned()
                    },
                    seam_clock(),
                )
                .await,
            Err(StoreError::Constraint(collect_column_is_blank("refusal"))),
            "{CASE}: a refusal of {reason:?} is Constraint"
        );
    }
    assert_eq!(
        store
            .settle_collect(
                fence,
                run,
                repos[0],
                &CollectSettle::Collected {
                    tip: "HEAD".to_owned()
                },
                seam_clock(),
            )
            .await,
        Err(StoreError::Constraint(collect_hash_refused("tip", "HEAD"))),
        "{CASE}: a tip that is no hash is Constraint"
    );
    assert_eq!(
        store.run_collects(run).await.expect(CASE),
        before,
        "{CASE}: nothing was written"
    );
}

/// MOD-132 M2 P6, P8: a driven run's `prepare` stage row at -2 and `collect` row at -1, with no
/// agent, are accepted by `create_step`; prepare passes, and the collect row parks the run.
pub(super) async fn driven_stage_rows_sit_at_minus_two_and_minus_one<S: WriteStore>(store: &S) {
    const CASE: &str = "driven_stage_rows_sit_at_minus_two_and_minus_one";
    let (run, _, _, collect) = parked_driven_run(CASE, store, "staged", 1).await;
    let rows = store
        .run_steps(run)
        .await
        .expect(CASE)
        .into_iter()
        .map(|row| {
            (
                row.position,
                row.role,
                row.node_key,
                row.status,
                row.agent_id,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        vec![
            (
                PREPARE_POSITION,
                StepRole::Stage,
                Some(PREPARE_KEY.to_owned()),
                StepStatus::Done,
                None
            ),
            (
                COLLECT_POSITION,
                StepRole::Stage,
                Some(COLLECT_KEY.to_owned()),
                StepStatus::AwaitingApproval,
                None
            ),
        ],
        "{CASE}: prepare done at -2, collect parked at -1"
    );
    assert_eq!(
        run_row(CASE, store, run).await.status,
        RunStatus::AwaitingApproval,
        "{CASE}: the collect row {collect} parked the run"
    );
}

/// MOD-132 M2 P9: `finish_run(Done)` of a driven run writes records from its `collect` stage
/// row's commits alone: a `push` repo its walk committed to but its collect did not bring home
/// gets no record.
pub(super) async fn finish_done_of_a_driven_run_counts_only_its_collect_commits<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "finish_done_of_a_driven_run_counts_only_its_collect_commits";
    let collected = integration_repo(CASE, store, "collected").await;
    let walked = integration_repo(CASE, store, "walked").await;
    let mut scope = vec![collected.id, walked.id];
    scope.sort_unstable();
    let (child, target) = driven_child_box(CASE, store, "integrated").await;
    let item = minted(CASE, store, "driven-integrated").await;
    let mut spec = NewRun {
        target_box_id: child,
        executing_box_id: Some(ids::BOX),
        target: Some(ResolvedTarget {
            target,
            source: TargetSource::Item,
        }),
        ..new_run(ids::PROJECT_HTUI, item, scope)
    };
    spec.graph_snapshot.integrate = [&collected, &walked]
        .into_iter()
        .map(|repo| integrate_entry(repo, IntegrateMode::Push))
        .collect();
    let run = store.create_run(spec).await.expect(CASE).id;
    let owner = Uuid::now_v7();
    let at = seam_clock();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the driving box claims the driven run"
    );
    assert!(
        run_row(CASE, store, run).await.is_driven(),
        "{CASE}: the run is driven (P1)"
    );
    let fence = StepFence::Lease(owner);
    let commit = |step: StepId, repo: RepoId| RunStepCommit {
        run_step_id: step,
        repo_id: repo,
        before_hash: "0000000000000000000000000000000000000000".to_owned(),
        after_hash: Some("1111111111111111111111111111111111111111".to_owned()),
    };
    let walk = running_step(CASE, store, run, (0, 1, 0), at).await;
    store
        .record_commits(
            fence,
            walk,
            &[commit(walk, collected.id), commit(walk, walked.id)],
        )
        .await
        .expect(CASE);
    let collect = running_stage(CASE, store, run, COLLECT_POSITION, COLLECT_KEY).await;
    store
        .record_commits(fence, collect, &[commit(collect, collected.id)])
        .await
        .expect(CASE);
    for step in [walk, collect] {
        assert!(
            store
                .transition_step(step, StepStatus::Running, StepStatus::Done, at)
                .await
                .expect(CASE),
            "{CASE}: running -> done is a sanctioned move"
        );
    }
    store
        .finish_run(run, RunStatus::Done, None, at)
        .await
        .expect(CASE);

    assert_eq!(
        integration_states(CASE, store, run).await,
        [(collected.id, IntegrationState::Pending)],
        "{CASE}: a record for the repo collect brought home, none for the one only the walk \
         committed to"
    );
}

/// MOD-132 M2 P5: `run_collect` rows go with their run (`ON DELETE CASCADE`), here through their
/// project's delete.
pub(super) async fn run_collect_rows_go_with_their_run<S: WriteStore>(store: &S) {
    const CASE: &str = "run_collect_rows_go_with_their_run";
    let (run, repos, _, _) = parked_driven_run(CASE, store, "cascaded", 2).await;
    assert_eq!(
        collect_states(CASE, store, run).await,
        repos
            .iter()
            .map(|repo| (*repo, CollectState::Waiting))
            .collect::<Vec<_>>(),
        "{CASE}: two waiting rows"
    );
    store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert!(
        matches!(store.run(run).await, Ok(None)),
        "{CASE}: the run is gone"
    );
    assert!(
        store.run_collects(run).await.expect(CASE).is_empty(),
        "{CASE}: and its rows with it"
    );
}

/// MOD-43 M1 (P1, P2): `box_target` binds one `local` target to this machine on its first ask,
/// named its hostname, and answers the same row on the next; the row is `local`, so the target
/// editors refuse it. A container is refused with the P2 sentence, an unknown box is `NotFound`.
/// The name-collision suffix needs a second machine, so it is pinned per backend (`mem.rs`,
/// `pg_criteria.rs`).
pub(super) async fn box_target_binds_one_local_target_per_machine<S: WriteStore>(store: &S) {
    const CASE: &str = "box_target_binds_one_local_target_per_machine";
    let machine = fixture_box_row(store, CASE).await;

    let first = store.box_target(ids::BOX).await.expect(CASE);
    assert_eq!(first.kind, TargetKind::Local, "{CASE}: a local target");
    assert_eq!(first.box_id, Some(ids::BOX), "{CASE}: bound to this box");
    assert_eq!(first.name, machine.hostname, "{CASE}: named its hostname");
    assert_ne!(
        first.id,
        seed::LOCAL_TARGET_ID,
        "{CASE}: a row of its own, not the seeded one"
    );
    assert_eq!(first.locator, json!({}), "{CASE}: no locator");
    assert_eq!(
        (first.retired_at, first.created_at),
        (None, first.updated_at),
        "{CASE}: live, both stamps equal"
    );
    let again = store.box_target(ids::BOX).await.expect(CASE);
    assert_eq!(again, first, "{CASE}: the same row on a second ask");
    assert_eq!(
        store.target(first.id).await.expect(CASE),
        first,
        "{CASE}: target() reads it back"
    );
    let locals: Vec<(TargetId, Option<BoxId>)> = store
        .targets()
        .await
        .expect(CASE)
        .into_iter()
        .filter(|target| target.kind == TargetKind::Local)
        .map(|target| (target.id, target.box_id))
        .collect();
    assert!(
        locals.contains(&(seed::LOCAL_TARGET_ID, None))
            && locals.contains(&(first.id, Some(ids::BOX))),
        "{CASE}: targets() lists the seeded row and the bound one, got {locals:?}"
    );

    // A container runs no local target.
    let docker = store
        .create_target(new_target("box docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "dev-rust".to_owned(),
            target: docker.id,
        })
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.box_target(child).await,
        &box_target_refused("dev-rust"),
        "a container",
    );
    not_found_on(
        CASE,
        store.box_target(BoxId::new()).await,
        "box",
        "an unknown box",
    );

    // The row is `local`: built in for every target editor.
    constraint_exactly(
        CASE,
        store
            .edit_target(
                first.id,
                first.updated_at,
                TargetEdit {
                    name: Some("renamed".to_owned()),
                    ..TargetEdit::default()
                },
            )
            .await,
        &target_built_in(),
        "an edit",
    );
    constraint_exactly(
        CASE,
        store.retire_target(first.id, first.updated_at).await,
        &target_built_in(),
        "a retire",
    );
    constraint_exactly(
        CASE,
        store.delete_target(first.id).await,
        &target_built_in(),
        "a delete",
    );
    assert_eq!(
        store.target(first.id).await.expect(CASE),
        first,
        "{CASE}: every refusal wrote nothing"
    );
}

/// MOD-43 M1 (P4): `box_choices` lists this user's machines (a container is left out) by
/// hostname bytes then id, each with its executor (`tui` by default), `last_seen_at` and the
/// item's required tags it lacks; `missing` follows a `required_tags` edit and a declared tag.
/// `at` is not before any `last_seen_at`. An unknown item is `NotFound`.
pub(super) async fn box_choices_list_machines_with_executor_age_and_missing_tags<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "box_choices_list_machines_with_executor_age_and_missing_tags";
    let machine = fixture_box_row(store, CASE).await;
    let docker = store
        .create_target(new_target("choices docker", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "dev-rust".to_owned(),
            target: docker.id,
        })
        .await
        .expect(CASE);
    let item = mint_tagged(CASE, store, "needs two tags", &["m43-gpu", "m43-cuda"]).await;
    let choice_of = async |item: ItemId| {
        let choices = store.box_choices(item).await.expect(CASE);
        let mine = choices
            .boxes
            .iter()
            .find(|choice| choice.box_id == ids::BOX)
            .unwrap_or_else(|| panic!("{CASE}: this machine is listed"))
            .clone();
        (choices, mine)
    };

    let (choices, mine) = choice_of(item).await;
    let mut machines: Vec<(String, BoxId)> = store
        .boxes()
        .await
        .expect(CASE)
        .into_iter()
        .filter(|record| record.row.kind == BoxKind::Machine)
        .map(|record| (record.row.hostname, record.row.id))
        .collect();
    machines.sort_by(|left, right| {
        left.0
            .as_bytes()
            .cmp(right.0.as_bytes())
            .then_with(|| left.1.cmp(&right.1))
    });
    assert_eq!(
        choices
            .boxes
            .iter()
            .map(|choice| (choice.hostname.clone(), choice.box_id))
            .collect::<Vec<_>>(),
        machines,
        "{CASE}: this user's machines by hostname bytes, then id; the container left out"
    );
    assert!(
        choices.boxes.iter().all(|choice| choice.box_id != child),
        "{CASE}: no container"
    );
    assert_eq!(mine.hostname, machine.hostname, "{CASE}: its hostname");
    assert_eq!(
        mine.executor,
        Executor::of(&machine.settings),
        "{CASE}: Executor::of its settings"
    );
    assert_eq!(mine.executor, Executor::Tui, "{CASE}: tui by default");
    assert_eq!(
        mine.last_seen_at, machine.last_seen_at,
        "{CASE}: its last_seen_at"
    );
    assert!(
        choices
            .boxes
            .iter()
            .all(|choice| choices.at >= choice.last_seen_at),
        "{CASE}: at ({}) is not before any last_seen_at",
        choices.at
    );
    assert_eq!(
        mine.missing,
        tags(&["m43-cuda", "m43-gpu"]),
        "{CASE}: the required tags it lacks, sorted by bytes"
    );

    // A `required_tags` edit moves `missing`.
    let head = store.item(item).await.expect(CASE).expect(CASE);
    let outcome = store
        .update_item(
            item,
            head.version,
            ItemPatch {
                required_tags: Some(tags(&["m43-gpu", "m43-npu"])),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "retagged".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect(CASE);
    assert!(
        matches!(outcome, UpdateOutcome::Updated(_)),
        "{CASE}: the tag edit applies, got {outcome:?}"
    );
    assert_eq!(
        choice_of(item).await.1.missing,
        tags(&["m43-gpu", "m43-npu"]),
        "{CASE}: missing follows the required_tags edit"
    );

    // A declared tag covers one.
    let mut declared = machine.declared_tags.clone();
    declared.push("m43-gpu".to_owned());
    let edited = store
        .edit_box(
            ids::BOX,
            machine.edit_version,
            BoxEdit {
                declared_tags: Some(declared),
                ..BoxEdit::default()
            },
        )
        .await
        .expect(CASE);
    assert!(
        matches!(edited, CasOutcome::Applied(_)),
        "{CASE}: the box edit applies, got {edited:?}"
    );
    assert_eq!(
        choice_of(item).await.1.missing,
        tags(&["m43-npu"]),
        "{CASE}: a declared tag leaves missing"
    );

    // MOD-43 M1 (P7): the item's primary repo has no checkout anywhere. Another machine names
    // it; this box never does, because its isolator answers a local run.
    store
        .create_repo(new_repo(ids::PROJECT_HTUI, "m43-choices-core", true))
        .await
        .expect(CASE);
    let (choices, mine) = choice_of(item).await;
    assert_eq!(
        mine.no_checkout,
        Vec::<String>::new(),
        "{CASE}: this box is never asked for a checkout"
    );
    for choice in choices
        .boxes
        .iter()
        .filter(|choice| choice.box_id != ids::BOX)
    {
        assert_eq!(
            choice.no_checkout,
            tags(&["m43-choices-core"]),
            "{CASE}: another machine names the primary it has no checkout of"
        );
    }

    not_found_on(
        CASE,
        store.box_choices(ItemId::new()).await,
        "item",
        "an unknown item",
    );
}

/// MOD-43 M3 (P4): `liveness` reads an item's `queued` and `running` runs with their lease and the
/// box each waits for or runs on, a running run's `running` steps with the newest stored event and
/// the snapshot's phase deadline, and the two windows from their `app_setting` rows. Generic, so
/// no box beats: this store's box reads `executor_seen_at: None`. A finished run is absent, and an
/// unknown item answers no run, never `NotFound`.
pub(super) async fn liveness_reads_leases_stored_events_deadlines_and_windows<S: WriteStore>(
    store: &S,
) {
    use crate::model::{LivenessWindows, RunEvidence, StepEvidence, WaitBox};

    const CASE: &str = "liveness_reads_leases_stored_events_deadlines_and_windows";
    let machine = fixture_box_row(store, CASE).await;
    let item = minted(CASE, store, "is its agent still alive").await;
    let read = async || store.liveness(item).await.expect(CASE);

    let bare = read().await;
    assert_eq!(bare.runs, Vec::new(), "{CASE}: no run yet");
    assert_eq!(
        bare.windows,
        LivenessWindows::default(),
        "{CASE}: unset windows are the defaults"
    );

    let mut snapshot = run_snapshot();
    snapshot.phases = vec![crate::model::SnapshotPhase {
        position: 0,
        name: "implement".to_owned(),
        fan_out: 1,
        gate: Gate::Never,
        gate_effective: Gate::Never,
        gate_hard: false,
        retry_limit: 0,
        input_kinds: Vec::new(),
        output_kind: "code".to_owned(),
        isolation: Isolation::Worktree,
        command_queue: CommandQueue::Off,
        verify_command: None,
        deadline_seconds: Some(600),
        template: crate::model::SnapshotTemplate {
            name: "implement".to_owned(),
            version: 1,
        },
        token_budget: None,
        candidates: Vec::new(),
        judge: None,
        persona: None,
        role: crate::model::NodeRole::Step,
        palette: false,
        plan_scope: None,
        divide: None,
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    }];
    let run = store
        .create_run(NewRun {
            graph_snapshot: snapshot,
            ..new_run(ids::PROJECT_HTUI, item, Vec::new())
        })
        .await
        .expect(CASE)
        .id;
    let waits_on = WaitBox {
        box_id: ids::BOX,
        hostname: machine.hostname.clone(),
        executor: Executor::of(&machine.settings),
        executor_seen_at: None,
    };
    let queued = read().await;
    assert_eq!(
        queued.runs,
        vec![RunEvidence {
            run,
            kind: RunKind::Graph,
            status: RunStatus::Queued,
            lease_held: false,
            lease_expires_at: None,
            waits_on: waits_on.clone(),
            steps: Vec::new(),
        }],
        "{CASE}: the queued run, waiting on this box, never seen (nothing beats in a case)"
    );

    // Claimed: `running`, its lease held and live by the store's clock. A step that is not
    // `running` is not evidence.
    let owner = Uuid::now_v7();
    let at = seam_clock();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the run is claimed"
    );
    store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE);
    let step = running_step(CASE, store, run, (0, 1, 0), at).await;
    let running = read().await;
    let [evidence] = running.runs.as_slice() else {
        panic!("{CASE}: one run, got {:?}", running.runs);
    };
    assert_eq!(
        (evidence.run, evidence.status, evidence.lease_held),
        (run, RunStatus::Running, true),
        "{CASE}: the claimed run is running under a held lease"
    );
    let expires = evidence
        .lease_expires_at
        .unwrap_or_else(|| panic!("{CASE}: a claim stamps the lease's expiry"));
    assert!(
        expires > running.at,
        "{CASE}: the lease is live at the read: {expires} <= {}",
        running.at
    );
    assert_eq!(
        evidence.waits_on, waits_on,
        "{CASE}: it runs on the box that claimed it"
    );
    assert_eq!(
        evidence.steps,
        vec![StepEvidence {
            step,
            started_at: Some(at),
            last_stored_at: None,
            deadline_seconds: Some(600),
            promoted: false,
        }],
        "{CASE}: the running step, its phase's deadline, nothing stored yet"
    );

    // One stored batch: the step's newest stored stamp, read no later than `at`.
    let before = running.at;
    assert_eq!(
        store
            .append_events(
                StepFence::Lease(owner),
                &[chat_event(step, 0), chat_event(step, 1)]
            )
            .await
            .expect(CASE),
        2,
        "{CASE}: both rows land"
    );
    let stored = read().await;
    let last = stored.runs[0].steps[0]
        .last_stored_at
        .unwrap_or_else(|| panic!("{CASE}: a stored batch stamps the step"));
    assert!(
        before <= last && last <= stored.at,
        "{CASE}: the stamp is the store's clock between the reads: {before} <= {last} <= {}",
        stored.at
    );

    // A window written through Settings > Queue is read; the other stays the default.
    applied(
        CASE,
        store
            .set_queue_setting(
                QueueTarget::App,
                QueueSetting::LivenessQuietSeconds,
                json!(30),
                QueueToken::Stamp(None),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        read().await.windows,
        LivenessWindows {
            quiet: TimeDelta::seconds(30),
            no_worker: LivenessWindows::default().no_worker,
        },
        "{CASE}: the quiet window is the stored one, the no-worker window the default"
    );

    // A finished run is not evidence.
    store
        .fail_run(run, "the agent is gone", seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        read().await.runs,
        Vec::new(),
        "{CASE}: a finished run is absent"
    );

    assert_eq!(
        store.liveness(ItemId::new()).await.expect(CASE).runs,
        Vec::new(),
        "{CASE}: an unknown item answers no run, never NotFound"
    );
}
