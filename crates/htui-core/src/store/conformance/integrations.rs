//! MOD-133 M1 records, M2 landing and M3 pull request.

use super::*;

// ---- MOD-133 M1: integration records (plan D4, D6, D7) ------------------------------------
//
// A non-`local` repo of a run's snapshot (`GraphSnapshot::integrate`) gets one `pending` record
// when `finish_run(Done)` sees the run changed it; the executing box leases it
// (`take_integrations`) and settles it once (`settle_integration`); a `done` blocker releases its
// dependents only when every record of that run is landed.

/// MOD-133: a repo of `htui` named `name`, with the remote [`new_repo`] gives it.
pub(super) async fn integration_repo<S: WriteStore>(case: &str, store: &S, name: &str) -> Repo {
    store
        .create_repo(new_repo(ids::PROJECT_HTUI, name, false))
        .await
        .unwrap_or_else(|error| panic!("{case}: repo `{name}` is created: {error}"))
}

/// MOD-133 D3: `repo`'s snapshot entry under `mode`: its remote and default branch.
pub(super) fn integrate_entry(repo: &Repo, mode: IntegrateMode) -> (RepoId, IntegrateSnapshot) {
    (
        repo.id,
        IntegrateSnapshot {
            mode,
            remote: repo
                .remote_url
                .clone()
                .expect("new_repo gives every repo a remote"),
            target_branch: repo
                .default_branch
                .clone()
                .expect("new_repo gives every repo a branch"),
            run_branch: None,
        },
    )
}

/// MOD-133: a graph run of `item` whose snapshot freezes `integrate`, claimed on the fixture box by
/// `owner`, with one done step that committed `changed` (an `after_hash`) and touched `unchanged`
/// (none), then finished `to`. Its scope is every repo named.
#[expect(
    clippy::too_many_arguments,
    reason = "a case states the run's whole shape in one call"
)]
pub(super) async fn integrated_run<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    integrate: &[(&Repo, IntegrateMode)],
    changed: &[RepoId],
    unchanged: &[RepoId],
    owner: Uuid,
    to: RunStatus,
) -> RunId {
    let mut scope: Vec<RepoId> = integrate
        .iter()
        .map(|(repo, _)| repo.id)
        .chain(changed.iter().copied())
        .chain(unchanged.iter().copied())
        .collect();
    scope.sort_unstable();
    scope.dedup();
    let mut spec = new_run(ids::PROJECT_HTUI, item, scope);
    spec.graph_snapshot.integrate = integrate
        .iter()
        .map(|(repo, mode)| integrate_entry(repo, *mode))
        .collect();
    let run = store
        .create_run(spec)
        .await
        .unwrap_or_else(|error| panic!("{case}: the run of {item} is created: {error}"))
        .id;
    let at = seam_clock();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, LEASE)
            .await
            .expect(case),
        Claim::Admitted,
        "{case}: the run of {item} is claimed on the fixture box"
    );
    let step = running_step(case, store, run, (0, 1, 0), at).await;
    let commits: Vec<RunStepCommit> = changed
        .iter()
        .map(|repo| {
            (
                repo,
                Some("1111111111111111111111111111111111111111".to_owned()),
            )
        })
        .chain(unchanged.iter().map(|repo| (repo, None)))
        .map(|(repo, after_hash)| RunStepCommit {
            run_step_id: step,
            repo_id: *repo,
            before_hash: "0000000000000000000000000000000000000000".to_owned(),
            after_hash,
        })
        .collect();
    store
        .record_commits(StepFence::Lease(owner), step, &commits)
        .await
        .expect(case);
    assert!(
        store
            .transition_step(step, StepStatus::Running, StepStatus::Done, at)
            .await
            .expect(case),
        "{case}: running -> done is a sanctioned move"
    );
    let failure = (to == RunStatus::Failed).then_some("boom");
    store
        .finish_run(run, to, failure, at)
        .await
        .unwrap_or_else(|error| panic!("{case}: run {run} finishes {to}: {error}"));
    run
}

/// MOD-133: `(repo_id, state)` of `run`'s records, in the store's order.
pub(super) async fn integration_states<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
) -> Vec<(RepoId, IntegrationState)> {
    store
        .integrations(run)
        .await
        .expect(case)
        .into_iter()
        .map(|row| (row.repo_id, row.state))
        .collect()
}

/// MOD-133: `(run_id, repo_id)` of the records a take answered, in its order.
pub(super) fn taken_keys(rows: &[Integration]) -> Vec<(RunId, RepoId)> {
    rows.iter().map(|row| (row.run_id, row.repo_id)).collect()
}

/// MOD-133 D4: `finish_run(Done)` writes one `pending` record per snapshot entry whose repo the run
/// changed, carrying the snapshot's mode, remote and target and the run's project, in `repo_id`
/// order; none for a `local` repo (no entry) or for a repo whose commit row has no `after_hash`.
pub(super) async fn finish_done_writes_a_pending_integration_per_changed_non_local_repo<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "finish_done_writes_a_pending_integration_per_changed_non_local_repo";
    let item = minted(CASE, store, "integrated").await;
    let first = integration_repo(CASE, store, "pushed-a").await;
    let second = integration_repo(CASE, store, "pushed-b").await;
    let idle = integration_repo(CASE, store, "pushed-idle").await;
    let local = integration_repo(CASE, store, "local").await;
    let reviewed = integration_repo(CASE, store, "reviewed").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[
            (&first, IntegrateMode::Push),
            (&second, IntegrateMode::Push),
            (&idle, IntegrateMode::Push),
            (&reviewed, IntegrateMode::PullRequest),
        ],
        &[second.id, first.id, local.id, reviewed.id],
        &[idle.id],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;

    let rows = store.integrations(run).await.expect(CASE);
    let mut expected: Vec<(&Repo, IntegrateMode)> = vec![
        (&first, IntegrateMode::Push),
        (&second, IntegrateMode::Push),
        (&reviewed, IntegrateMode::PullRequest),
    ];
    expected.sort_by_key(|(repo, _)| repo.id);
    assert_eq!(
        rows.iter().map(|row| row.repo_id).collect::<Vec<_>>(),
        expected.iter().map(|(repo, _)| repo.id).collect::<Vec<_>>(),
        "{CASE}: one record per changed non-local repo, in repo_id order; none for `local` or \
         for the repo the run did not change"
    );
    for (row, (repo, mode)) in rows.iter().zip(&expected) {
        let (_, entry) = integrate_entry(repo, *mode);
        assert_eq!(
            (
                row.run_id,
                row.project_id,
                row.mode,
                row.remote.as_str(),
                row.target_branch.as_str(),
                row.state,
            ),
            (
                run,
                ids::PROJECT_HTUI,
                entry.mode,
                entry.remote.as_str(),
                entry.target_branch.as_str(),
                IntegrationState::Pending,
            ),
            "{CASE}: `{}` carries the snapshot's landing and the run's project",
            repo.name
        );
        assert_eq!(
            (&row.refusal, &row.landed_hash, &row.pr_ref, &row.pr_url),
            (&None, &None, &None, &None),
            "{CASE}: a pending record has no outcome yet"
        );
        assert_eq!(
            row.created_at, row.updated_at,
            "{CASE}: a fresh record was written once"
        );
    }
    assert_eq!(
        store.integrations(RunId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: an unknown run has no records"
    );
}

/// MOD-133 D4: only `done` writes records: a `failed` or `cancelled` run that changed a `push`
/// repo writes none, and neither does a `done` run whose snapshot holds no entry (`local`).
pub(super) async fn finish_failed_or_cancelled_writes_no_integration<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_failed_or_cancelled_writes_no_integration";
    let repo = integration_repo(CASE, store, "pushed").await;
    for (to, integrate) in [
        (RunStatus::Failed, vec![(&repo, IntegrateMode::Push)]),
        (RunStatus::Cancelled, vec![(&repo, IntegrateMode::Push)]),
        (RunStatus::Done, Vec::new()),
    ] {
        let item = minted(CASE, store, &format!("finished {to}")).await;
        let run = integrated_run(
            CASE,
            store,
            item,
            &integrate,
            &[repo.id],
            &[],
            Uuid::now_v7(),
            to,
        )
        .await;
        assert_eq!(
            integration_states(CASE, store, run).await,
            Vec::new(),
            "{CASE}: a `{to}` run with {} snapshot entries writes no record",
            integrate.len()
        );
    }
}

/// MOD-133 D6: `take_integrations` leases only the `pending` records of runs executing on its box,
/// filtered by run when one is named; a live foreign lease is left alone and the owner's own is
/// taken again; an out-of-range TTL is refused before anything is read.
pub(super) async fn take_integrations_leases_only_this_boxs_pending_records<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "take_integrations_leases_only_this_boxs_pending_records";
    let mine = Uuid::now_v7();
    let theirs = Uuid::now_v7();
    let first_repo = integration_repo(CASE, store, "first").await;
    let second_repo = integration_repo(CASE, store, "second").await;
    let first_item = minted(CASE, store, "first").await;
    let second_item = minted(CASE, store, "second").await;
    let first = integrated_run(
        CASE,
        store,
        first_item,
        &[(&first_repo, IntegrateMode::Push)],
        &[first_repo.id],
        &[],
        mine,
        RunStatus::Done,
    )
    .await;
    let second = integrated_run(
        CASE,
        store,
        second_item,
        &[(&second_repo, IntegrateMode::Push)],
        &[second_repo.id],
        &[],
        mine,
        RunStatus::Done,
    )
    .await;

    let refused = store
        .take_integrations(ids::BOX, mine, TimeDelta::seconds(-1), None)
        .await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: a negative TTL is refused, got {refused:?}"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(BoxId::new(), mine, LEASE, None)
                .await
                .expect(CASE)
        ),
        Vec::new(),
        "{CASE}: another box takes nothing: neither run executed there"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, mine, LEASE, Some(RunId::new()))
                .await
                .expect(CASE)
        ),
        Vec::new(),
        "{CASE}: an unknown run filters every record out"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, mine, LEASE, Some(second))
                .await
                .expect(CASE)
        ),
        vec![(second, second_repo.id)],
        "{CASE}: a named run's records only"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, theirs, LEASE, None)
                .await
                .expect(CASE)
        ),
        vec![(first, first_repo.id)],
        "{CASE}: another owner takes the free record and leaves the live lease alone"
    );
    let mut both = vec![(first, first_repo.id), (second, second_repo.id)];
    both.sort_unstable();
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, mine, LEASE, None)
                .await
                .expect(CASE)
        ),
        both.into_iter()
            .filter(|(run, _)| *run == second)
            .collect::<Vec<_>>(),
        "{CASE}: the owner takes its own lease again, and not the other owner's"
    );
    let row = store
        .integrations(first)
        .await
        .expect(CASE)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{CASE}: the first run's record exists"));
    assert_eq!(
        row.state,
        IntegrationState::Pending,
        "{CASE}: a lease leaves the record pending"
    );
}

/// MOD-133 D6: a lease whose expiry has passed by the store's clock is takeable by another owner,
/// and the owner who lost it can no longer settle the record.
pub(super) async fn take_integrations_takes_an_expired_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "take_integrations_takes_an_expired_lease";
    let lapsed = Uuid::now_v7();
    let taker = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "pushed").await;
    let item = minted(CASE, store, "expired lease").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[(&repo, IntegrateMode::Push)],
        &[repo.id],
        &[],
        lapsed,
        RunStatus::Done,
    )
    .await;
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, lapsed, TimeDelta::zero(), Some(run))
                .await
                .expect(CASE)
        ),
        vec![(run, repo.id)],
        "{CASE}: the first owner takes it with a lease that expires at once"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, taker, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        vec![(run, repo.id)],
        "{CASE}: an expired lease is free to another owner"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, lapsed, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        Vec::new(),
        "{CASE}: the new owner's lease is live, so the first owner cannot take it back"
    );
    let landed = LandOutcome::Landed {
        hash: "2222222222222222222222222222222222222222".to_owned(),
    };
    assert!(
        !store
            .settle_integration(run, repo.id, lapsed, &landed)
            .await
            .expect(CASE),
        "{CASE}: the owner that lost the lease settles nothing"
    );
    assert!(
        store
            .settle_integration(run, repo.id, taker, &landed)
            .await
            .expect(CASE),
        "{CASE}: the lease's holder settles it"
    );
}

/// MOD-133 D6: `settle_integration` lands or refuses a record once, under the owner's lease;
/// a record nobody leased, a stale owner, a settled record and an unknown pair all answer `false`
/// and write nothing; a settled record is never taken again.
pub(super) async fn settle_integration_lands_or_refuses_once<S: WriteStore>(store: &S) {
    const CASE: &str = "settle_integration_lands_or_refuses_once";
    let owner = Uuid::now_v7();
    let stale = Uuid::now_v7();
    let landing = integration_repo(CASE, store, "landing").await;
    let refusing = integration_repo(CASE, store, "refusing").await;
    let item = minted(CASE, store, "settled").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[
            (&landing, IntegrateMode::Push),
            (&refusing, IntegrateMode::Push),
        ],
        &[landing.id, refusing.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let hash = "3333333333333333333333333333333333333333".to_owned();
    let landed = LandOutcome::Landed { hash: hash.clone() };
    let reason = "non_fast_forward: main on the remote has moved".to_owned();
    let refused = LandOutcome::Refused {
        reason: reason.clone(),
    };
    let row_of = async |repo: RepoId| -> Integration {
        store
            .integrations(run)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.repo_id == repo)
            .unwrap_or_else(|| panic!("{CASE}: the record of {repo} exists"))
    };

    assert!(
        !store
            .settle_integration(run, landing.id, owner, &landed)
            .await
            .expect(CASE),
        "{CASE}: a record nobody leased is nobody's to settle"
    );
    let mut both = vec![(run, landing.id), (run, refusing.id)];
    both.sort_unstable();
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, owner, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        both,
        "{CASE}: both records are leased, in repo_id order"
    );
    let before = row_of(landing.id).await;
    assert!(
        !store
            .settle_integration(run, landing.id, stale, &landed)
            .await
            .expect(CASE),
        "{CASE}: a stale owner settles nothing"
    );
    assert_eq!(
        row_of(landing.id).await,
        before,
        "{CASE}: and writes nothing"
    );

    assert!(
        store
            .settle_integration(run, landing.id, owner, &landed)
            .await
            .expect(CASE),
        "{CASE}: the owner lands it"
    );
    let row = row_of(landing.id).await;
    assert_eq!(
        (
            row.state,
            row.landed_hash.as_deref(),
            row.refusal.as_deref()
        ),
        (IntegrationState::Landed, Some(hash.as_str()), None),
        "{CASE}: landed, with the pushed tip"
    );
    assert!(
        row.updated_at >= before.updated_at,
        "{CASE}: updated_at never moves back"
    );
    assert!(
        !store
            .settle_integration(run, landing.id, owner, &refused)
            .await
            .expect(CASE),
        "{CASE}: a settled record is settled once"
    );
    assert_eq!(
        row_of(landing.id).await.state,
        IntegrationState::Landed,
        "{CASE}: the second settle wrote nothing"
    );

    assert!(
        store
            .settle_integration(run, refusing.id, owner, &refused)
            .await
            .expect(CASE),
        "{CASE}: the owner refuses the other"
    );
    let row = row_of(refusing.id).await;
    assert_eq!(
        (
            row.state,
            row.landed_hash.as_deref(),
            row.refusal.as_deref()
        ),
        (IntegrationState::Refused, None, Some(reason.as_str())),
        "{CASE}: refused, with its typed reason"
    );
    assert!(
        !store
            .settle_integration(run, RepoId::new(), owner, &landed)
            .await
            .expect(CASE),
        "{CASE}: an unknown record answers false, not an error"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, owner, LEASE, None)
                .await
                .expect(CASE)
        ),
        Vec::new(),
        "{CASE}: settled records are never taken again (a refusal is retried by Unblock only)"
    );
}

/// MOD-133 D7 (ANA-35 §7.1): a `blocked_by` target whose latest graph run is `done` releases its
/// dependent only when no record of that run is outside `landed | pr_merged`: no records (`local`)
/// releases, a `pending` or `refused` one holds, all landed releases.
pub(super) async fn an_unlanded_integration_holds_its_dependents<S: WriteStore>(store: &S) {
    const CASE: &str = "an_unlanded_integration_holds_its_dependents";
    let owner = Uuid::now_v7();
    let target = minted(CASE, store, "integrated blocker").await;
    let dependent = minted(CASE, store, "its dependent").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, dependent, None).await;
    propose_unleased(store, dependent, LinkKind::BlockedBy, target, step)
        .await
        .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert!(
        !ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: an open target with no run holds its dependent"
    );
    let repo = integration_repo(CASE, store, "pushed").await;

    let local = integrated_run(
        CASE,
        store,
        target,
        &[],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    assert_eq!(integration_states(CASE, store, local).await, Vec::new());
    assert!(
        ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: a `done` run with no records (`local`) releases, as before MOD-133"
    );

    let refused = integrated_run(
        CASE,
        store,
        target,
        &[(&repo, IntegrateMode::Push)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    assert_eq!(
        integration_states(CASE, store, refused).await,
        vec![(repo.id, IntegrationState::Pending)]
    );
    assert!(
        !ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: a `done` run with a pending record holds its dependent"
    );
    store
        .take_integrations(ids::BOX, owner, LEASE, Some(refused))
        .await
        .expect(CASE);
    assert!(
        store
            .settle_integration(
                refused,
                repo.id,
                owner,
                &LandOutcome::Refused {
                    reason: "not_on_target: 1111111 is not on main".to_owned(),
                },
            )
            .await
            .expect(CASE),
        "{CASE}: the record is refused"
    );
    assert!(
        !ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: a refused record holds its dependent too"
    );

    let landed = integrated_run(
        CASE,
        store,
        target,
        &[(&repo, IntegrateMode::Push)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    store
        .take_integrations(ids::BOX, owner, LEASE, Some(landed))
        .await
        .expect(CASE);
    assert!(
        store
            .settle_integration(
                landed,
                repo.id,
                owner,
                &LandOutcome::Landed {
                    hash: "1111111111111111111111111111111111111111".to_owned(),
                },
            )
            .await
            .expect(CASE),
        "{CASE}: the record lands"
    );
    assert!(
        ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: every record of the latest `done` run landed, so the dependent is released"
    );
}

/// MOD-133 D2: `update_repo` sets `integrate`, leaves it on a patch that does not name it, and
/// `Some(None)` clears it back to the project's default; a new repo is created on the default.
pub(super) async fn update_repo_sets_and_clears_integrate<S: WriteStore>(store: &S) {
    const CASE: &str = "update_repo_sets_and_clears_integrate";
    let repo = integration_repo(CASE, store, "configured").await;
    assert_eq!(
        repo.integrate, None,
        "{CASE}: a repo is created on its project's default"
    );
    let set = applied(
        CASE,
        store
            .update_repo(
                repo.id,
                repo.updated_at,
                RepoPatch {
                    integrate: Some(Some(IntegrateMode::Push)),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(set.integrate, Some(IntegrateMode::Push), "{CASE}: set");
    let kept = applied(
        CASE,
        store
            .update_repo(
                repo.id,
                set.updated_at,
                RepoPatch {
                    default_branch: Some("trunk".to_owned()),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        kept.integrate,
        Some(IntegrateMode::Push),
        "{CASE}: a patch that does not name it leaves it"
    );
    let read = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == repo.id)
        .unwrap_or_else(|| panic!("{CASE}: the repo is listed"));
    assert_eq!(read, kept, "{CASE}: `repos` reads the column back");
    let cleared = applied(
        CASE,
        store
            .update_repo(
                repo.id,
                kept.updated_at,
                RepoPatch {
                    integrate: Some(None),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        cleared.integrate, None,
        "{CASE}: `Some(None)` clears it back to the project's default"
    );
}

// ---- MOD-133 M2: the landing state, the refused waiting row and the retry (E1-E5) ---------
//
// An item whose latest graph run is `done` reads `landing` while a record of **that run** is not
// landed, `landing refused` when one is refused; a refused record is a waiting row, and
// `retry_landing` puts it back to `pending` for its box to land again.

/// MOD-133 M2: takes `run`'s pending records under `owner` and settles `repo`'s with `outcome`.
pub(super) async fn settle_landing<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    repo: RepoId,
    owner: Uuid,
    outcome: &LandOutcome,
) {
    store
        .take_integrations(ids::BOX, owner, LEASE, Some(run))
        .await
        .expect(case);
    assert!(
        store
            .settle_integration(run, repo, owner, outcome)
            .await
            .expect(case),
        "{case}: the record of {repo} settles as {outcome:?}"
    );
}

/// MOD-133 M2: a refusal with a typed reason naming `what`.
pub(super) fn landing_refusal(what: &str) -> LandOutcome {
    LandOutcome::Refused {
        reason: format!("non_fast_forward: {what} on the remote has moved"),
    }
}

/// MOD-133 M2: a landed outcome.
pub(super) fn landing_landed() -> LandOutcome {
    LandOutcome::Landed {
        hash: "4444444444444444444444444444444444444444".to_owned(),
    }
}

/// MOD-133 M2 E1-E3: an item whose latest graph run is `done` reads `landing` with an unlanded
/// record, `landing refused` with a refused one (refused wins over pending), and `done` with every
/// record landed or with none; an older run's records never count, and a newer run that is not
/// `done` reads its own state. `items` (and its `latest_run_landing`), the `states` filter, the
/// link graph's node and coverage all carry it.
pub(super) async fn the_latest_done_runs_landing_derives_the_item_state<S: WriteStore>(store: &S) {
    const CASE: &str = "the_latest_done_runs_landing_derives_the_item_state";
    let owner = Uuid::now_v7();
    let first = integration_repo(CASE, store, "landing-a").await;
    let second = integration_repo(CASE, store, "landing-b").await;
    let both = [
        (&first, IntegrateMode::Push),
        (&second, IntegrateMode::Push),
    ];
    let changed = [first.id, second.id];
    let mut rows: Vec<(ItemId, ItemState, Option<RunLanding>, &str)> = Vec::new();

    let pending = minted(CASE, store, "pending landing").await;
    integrated_run(
        CASE,
        store,
        pending,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    rows.push((
        pending,
        ItemState::Landing,
        Some(RunLanding::Pending),
        "two pending records",
    ));

    let refused = minted(CASE, store, "refused landing").await;
    let run = integrated_run(
        CASE,
        store,
        refused,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, first.id, owner, &landing_refusal("main")).await;
    rows.push((
        refused,
        ItemState::LandRefused,
        Some(RunLanding::Refused),
        "a refused record beside a pending one: refused wins",
    ));

    let landed = minted(CASE, store, "landed").await;
    let run = integrated_run(
        CASE,
        store,
        landed,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    for repo in changed {
        settle_landing(CASE, store, run, repo, owner, &landing_landed()).await;
    }
    rows.push((landed, ItemState::Done, None, "every record landed"));

    let local = minted(CASE, store, "local").await;
    integrated_run(
        CASE,
        store,
        local,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    rows.push((local, ItemState::Done, None, "no records (`local`)"));

    let older = minted(CASE, store, "older refusal").await;
    let run = integrated_run(
        CASE,
        store,
        older,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, first.id, owner, &landing_refusal("main")).await;
    integrated_run(
        CASE,
        store,
        older,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    rows.push((
        older,
        ItemState::Done,
        None,
        "a newer `done` run with no records: the older run's refusal never counts",
    ));

    let reworked = minted(CASE, store, "reworked").await;
    let run = integrated_run(
        CASE,
        store,
        reworked,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, first.id, owner, &landing_refusal("main")).await;
    integrated_run(
        CASE,
        store,
        reworked,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Failed,
    )
    .await;
    rows.push((
        reworked,
        ItemState::Failed,
        None,
        "a newer `failed` run: the landing is the latest run's only",
    ));

    let listed = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE);
    for &(item, state, landing, why) in &rows {
        let summary = listed
            .iter()
            .find(|row| row.id == item)
            .unwrap_or_else(|| panic!("{CASE}: {item} is listed"));
        assert_eq!(
            (summary.state(), summary.latest_run_landing),
            (state, landing),
            "{CASE}: `items` carries the landing: {why}"
        );
        let filtered = store
            .items(
                &platform_scope(),
                &ItemFilter {
                    states: Some(vec![state]),
                    ..ItemFilter::default()
                },
            )
            .await
            .expect(CASE);
        assert!(
            filtered.iter().any(|row| row.id == item),
            "{CASE}: the `states` filter keeps a `{state}` item: {why}"
        );
        assert!(
            filtered.iter().all(|row| row.state() == state),
            "{CASE}: and only `{state}` items"
        );
        let graph = store.links(item, 0).await.expect(CASE);
        assert_eq!(
            graph
                .node(item)
                .map(|node| (node.state(), node.latest_run_landing)),
            Some((state, landing)),
            "{CASE}: the link graph's node carries the landing: {why}"
        );
        store
            .cite(item, ids::REQ_ENT_2, CitationKind::Addresses, None)
            .await
            .expect(CASE);
    }
    let coverage = store
        .requirement_coverage(ids::REQ_ENT_2)
        .await
        .expect(CASE);
    for &(item, state, _, why) in &rows {
        let row = coverage
            .iter()
            .find(|row| row.item.id == item)
            .unwrap_or_else(|| panic!("{CASE}: {item} covers R-ENT-2"));
        assert_eq!(
            row.item.state(),
            state,
            "{CASE}: coverage carries the landing: {why}"
        );
    }
    let both_states = store
        .items(
            &platform_scope(),
            &ItemFilter {
                states: Some(vec![ItemState::Landing, ItemState::LandRefused]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect(CASE);
    let mut answered = row_ids(&both_states);
    answered.sort_unstable();
    let mut expected = vec![pending, refused];
    expected.sort_unstable();
    assert_eq!(
        answered, expected,
        "{CASE}: the fixture holds no landing item (plan E9), so the filter answers the two \
         planted ones"
    );
}

/// MOD-133 M2 E4: an `open` item whose latest graph run is `done` and holds a `refused` record is
/// a waiting candidate with no active run and `refused` holding exactly that run's refused
/// records, by repo name; an item with only pending or landed records, or whose refusal belongs to
/// an older run, is not one; a `blocked` item over a refusal is a candidate for its block, with
/// `refused` empty.
pub(super) async fn waiting_candidates_hold_an_open_item_over_a_refused_landing<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "waiting_candidates_hold_an_open_item_over_a_refused_landing";
    let owner = Uuid::now_v7();
    let beta = integration_repo(CASE, store, "beta-refused").await;
    let alpha = integration_repo(CASE, store, "alpha-refused").await;
    let gamma = integration_repo(CASE, store, "gamma-pending").await;
    let three = [
        (&beta, IntegrateMode::Push),
        (&alpha, IntegrateMode::Push),
        (&gamma, IntegrateMode::Push),
    ];
    let changed = [beta.id, alpha.id, gamma.id];

    let refused = minted(CASE, store, "refused landing").await;
    let refused_run = integrated_run(
        CASE,
        store,
        refused,
        &three,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    for repo in [&beta, &alpha] {
        settle_landing(
            CASE,
            store,
            refused_run,
            repo.id,
            owner,
            &landing_refusal(&repo.name),
        )
        .await;
    }
    let pending = minted(CASE, store, "pending landing").await;
    integrated_run(
        CASE,
        store,
        pending,
        &three,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let landed = minted(CASE, store, "landed").await;
    let run = integrated_run(
        CASE,
        store,
        landed,
        &three,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    for repo in changed {
        settle_landing(CASE, store, run, repo, owner, &landing_landed()).await;
    }
    let older = minted(CASE, store, "older refusal").await;
    let run = integrated_run(
        CASE,
        store,
        older,
        &three,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, alpha.id, owner, &landing_refusal("main")).await;
    integrated_run(
        CASE,
        store,
        older,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let blocked = minted(CASE, store, "blocked over a refusal").await;
    let run = integrated_run(
        CASE,
        store,
        blocked,
        &three,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, alpha.id, owner, &landing_refusal("main")).await;
    assert!(
        store
            .transition(blocked, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked"
    );

    let candidates = store
        .waiting_candidates(&platform_scope())
        .await
        .expect(CASE);
    let candidate = candidates
        .iter()
        .find(|row| row.item.id == refused)
        .unwrap_or_else(|| panic!("{CASE}: the open item over a refused landing is listed"));
    let records = store.integrations(refused_run).await.expect(CASE);
    let queued_at = store
        .run(refused_run)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the refused run exists"))
        .queued_at;
    let expected: Vec<RefusedLanding> = [&alpha, &beta]
        .into_iter()
        .map(|repo| {
            let record = records
                .iter()
                .find(|row| row.repo_id == repo.id)
                .unwrap_or_else(|| panic!("{CASE}: the record of `{}` exists", repo.name));
            RefusedLanding {
                run: refused_run,
                repo: repo.id,
                repo_name: repo.name.clone(),
                mode: IntegrateMode::Push,
                target_branch: repo
                    .default_branch
                    .clone()
                    .expect("new_repo gives every repo a branch"),
                refusal: record
                    .refusal
                    .clone()
                    .unwrap_or_else(|| panic!("{CASE}: `{}` is refused", repo.name)),
                since: record.updated_at,
                run_queued_at: queued_at,
            }
        })
        .collect();
    assert_eq!(
        candidate.refused, expected,
        "{CASE}: `refused` holds the latest run's refused records by repo name, never the \
         pending one"
    );
    assert!(
        candidate.runs.is_empty(),
        "{CASE}: its runs are the active ones, and the done run is not active"
    );
    assert!(
        !candidates.iter().any(|row| row.item.id == pending),
        "{CASE}: not a candidate: only pending records"
    );
    // MOD-135 S1: a settled latest run makes the item a candidate for its close-out alone.
    for (item, why) in [
        (landed, "every record landed"),
        (older, "the refusal belongs to an older run"),
    ] {
        let row = candidates
            .iter()
            .find(|row| row.item.id == item)
            .unwrap_or_else(|| panic!("{CASE}: {why}: listed for its close-out"));
        assert!(
            row.refused.is_empty() && row.close_out.is_some(),
            "{CASE}: {why}: no refusal, a close-out"
        );
    }
    let blocked_row = candidates
        .iter()
        .find(|row| row.item.id == blocked)
        .unwrap_or_else(|| panic!("{CASE}: a blocked item is a candidate for its block"));
    assert_eq!(
        blocked_row.refused,
        Vec::new(),
        "{CASE}: `refused` is empty for every candidate but an open one over a refusal"
    );
    assert!(
        candidates
            .iter()
            .filter(|row| row.item.id != refused)
            .all(|row| row.refused.is_empty()),
        "{CASE}: no other candidate holds a refusal"
    );
}

/// MOD-133 M2 E5: `retry_landing` puts every `refused` record of the run back to `pending` with
/// its refusal cleared, so it is takeable again; leaves a landed and a pending record alone, and
/// answers how many moved: `0` on a second press and for an unknown run. After it the item reads
/// `landing`, is no longer a refused waiting candidate, and still holds its dependent. (A refused
/// record holds no lease through the public API, since the refusing settle clears it, so this case
/// cannot tell whether `retry_landing` clears one; it claims nothing about it.)
pub(super) async fn retry_landing_resets_only_refused_records<S: WriteStore>(store: &S) {
    const CASE: &str = "retry_landing_resets_only_refused_records";
    let owner = Uuid::now_v7();
    let other = Uuid::now_v7();
    let target = minted(CASE, store, "retried").await;
    let dependent = minted(CASE, store, "its dependent").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, dependent, None).await;
    propose_unleased(store, dependent, LinkKind::BlockedBy, target, step)
        .await
        .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let landed = integration_repo(CASE, store, "retry-landed").await;
    let refused = integration_repo(CASE, store, "retry-refused").await;
    let pending = integration_repo(CASE, store, "retry-pending").await;
    let run = integrated_run(
        CASE,
        store,
        target,
        &[
            (&landed, IntegrateMode::Push),
            (&refused, IntegrateMode::Push),
            (&pending, IntegrateMode::Push),
        ],
        &[landed.id, refused.id, pending.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, landed.id, owner, &landing_landed()).await;
    settle_landing(
        CASE,
        store,
        run,
        refused.id,
        owner,
        &landing_refusal("main"),
    )
    .await;
    let row_of = async |repo: RepoId| -> Integration {
        store
            .integrations(run)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.repo_id == repo)
            .unwrap_or_else(|| panic!("{CASE}: the record of {repo} exists"))
    };
    let upstream_state = async || -> Option<ItemState> {
        store
            .upstream_summaries(dependent, 1, &platform_prompt_scope())
            .await
            .expect(CASE)
            .into_iter()
            .find(|entry| entry.item_id == target)
            .map(|entry| entry.state())
    };
    let before_refused = row_of(refused.id).await;
    let before_landed = row_of(landed.id).await;
    let before_pending = row_of(pending.id).await;
    assert_eq!(
        upstream_state().await,
        Some(ItemState::LandRefused),
        "{CASE}: the upstream entry carries the refusal"
    );
    assert!(
        store
            .waiting_candidates(&platform_scope())
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.item.id == target && row.refused.len() == 1),
        "{CASE}: the refusal waits on you"
    );

    assert_eq!(
        store.retry_landing(run).await.expect(CASE),
        1,
        "{CASE}: one refused record moved"
    );
    let row = row_of(refused.id).await;
    assert_eq!(
        (
            row.state,
            row.refusal.as_deref(),
            row.landed_hash.as_deref()
        ),
        (IntegrationState::Pending, None, None),
        "{CASE}: the refused record is pending again, its refusal cleared"
    );
    assert!(
        row.updated_at >= before_refused.updated_at,
        "{CASE}: updated_at never moves back"
    );
    assert_eq!(
        row_of(landed.id).await,
        before_landed,
        "{CASE}: a landed record is left alone"
    );
    assert_eq!(
        row_of(pending.id).await,
        before_pending,
        "{CASE}: a pending record is left alone"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, other, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        vec![(run, refused.id)],
        "{CASE}: the reset record is pending and takeable again; the pending one is still under \
         the first owner's live lease"
    );
    assert_eq!(
        store.retry_landing(run).await.expect(CASE),
        0,
        "{CASE}: a second press moves nothing and is not an error"
    );
    assert_eq!(
        store.retry_landing(RunId::new()).await.expect(CASE),
        0,
        "{CASE}: an unknown run moves nothing"
    );

    let summary = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == target)
        .unwrap_or_else(|| panic!("{CASE}: the target is listed"));
    assert_eq!(
        (summary.state(), summary.latest_run_landing),
        (ItemState::Landing, Some(RunLanding::Pending)),
        "{CASE}: after the retry the item reads `landing`"
    );
    assert_eq!(
        upstream_state().await,
        Some(ItemState::Landing),
        "{CASE}: and so does its upstream entry"
    );
    assert!(
        !store
            .waiting_candidates(&platform_scope())
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.item.id == target),
        "{CASE}: nothing is refused, so it waits on no one"
    );
    assert!(
        !ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: a landing target still holds its dependent"
    );
}

// ---- MOD-133 M3: a pushed `pull_request` record (plan D5) ----------------------------------
//
// After the executing box pushes a `pull_request` run's run branch, its record stays `pending`
// with the pushed head in `landed_hash`: no sweep takes it again, it is not landed (so it holds
// its dependents and the item reads `landing`), and Unblock's retry leaves it alone. MOD-134
// widens the take to open the pull request.

/// MOD-133 M3: a pushed outcome.
pub(super) fn landing_pushed() -> LandOutcome {
    LandOutcome::Pushed {
        hash: "5555555555555555555555555555555555555555".to_owned(),
    }
}

/// MOD-133 M3: `run`'s record of `repo`.
pub(super) async fn integration_row<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
    repo: RepoId,
) -> Integration {
    store
        .integrations(run)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.repo_id == repo)
        .unwrap_or_else(|| panic!("{case}: the record of {repo} exists"))
}

/// MOD-133 M3 D5: [`LandOutcome::Pushed`] settles a `pull_request` record under its owner's lease
/// by keeping it `pending` with `landed_hash` set and no refusal, and clearing the lease (so the
/// same owner cannot settle it again); a stale owner settles nothing.
pub(super) async fn settle_pushed_keeps_a_pull_request_record_pending_with_its_hash<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "settle_pushed_keeps_a_pull_request_record_pending_with_its_hash";
    let owner = Uuid::now_v7();
    let stale = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "reviewed").await;
    let item = minted(CASE, store, "pushed run branch").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[(&repo, IntegrateMode::PullRequest)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, owner, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        vec![(run, repo.id)],
        "{CASE}: an unpushed `pull_request` record is taken"
    );
    let before = integration_row(CASE, store, run, repo.id).await;
    assert!(
        !store
            .settle_integration(run, repo.id, stale, &landing_pushed())
            .await
            .expect(CASE),
        "{CASE}: a stale owner settles nothing"
    );
    assert_eq!(
        integration_row(CASE, store, run, repo.id).await,
        before,
        "{CASE}: and writes nothing"
    );
    assert!(
        store
            .settle_integration(run, repo.id, owner, &landing_pushed())
            .await
            .expect(CASE),
        "{CASE}: the owner settles the push"
    );
    let row = integration_row(CASE, store, run, repo.id).await;
    assert_eq!(
        (
            row.mode,
            row.state,
            row.landed_hash.as_deref(),
            row.refusal.as_deref(),
            row.pr_ref.as_deref(),
            row.pr_url.as_deref(),
        ),
        (
            IntegrateMode::PullRequest,
            IntegrationState::Pending,
            Some("5555555555555555555555555555555555555555"),
            None,
            None,
            None,
        ),
        "{CASE}: still pending, with the pushed head and no pull request yet"
    );
    assert!(
        row.updated_at >= before.updated_at,
        "{CASE}: updated_at never moves back"
    );
    assert!(
        !store
            .settle_integration(run, repo.id, owner, &landing_landed())
            .await
            .expect(CASE),
        "{CASE}: the lease is cleared, so the owner settles nothing more"
    );
    assert_eq!(
        integration_row(CASE, store, run, repo.id).await,
        row,
        "{CASE}: and the second settle wrote nothing"
    );
}

/// MOD-133 M3 D5: [`LandOutcome::Pushed`] is a `pull_request` outcome only: on a `push` record it
/// answers `false` and writes nothing, and the record stays its owner's to land.
pub(super) async fn settle_pushed_answers_false_for_a_push_record<S: WriteStore>(store: &S) {
    const CASE: &str = "settle_pushed_answers_false_for_a_push_record";
    let owner = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "pushed").await;
    let item = minted(CASE, store, "pushed straight").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[(&repo, IntegrateMode::Push)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    store
        .take_integrations(ids::BOX, owner, LEASE, Some(run))
        .await
        .expect(CASE);
    let before = integration_row(CASE, store, run, repo.id).await;
    assert!(
        !store
            .settle_integration(run, repo.id, owner, &landing_pushed())
            .await
            .expect(CASE),
        "{CASE}: a `push` record is never settled as pushed"
    );
    assert_eq!(
        integration_row(CASE, store, run, repo.id).await,
        before,
        "{CASE}: and nothing is written, the lease included"
    );
    assert!(
        store
            .settle_integration(run, repo.id, owner, &landing_landed())
            .await
            .expect(CASE),
        "{CASE}: the owner still holds it, and lands it"
    );
    assert_eq!(
        integration_row(CASE, store, run, repo.id).await.state,
        IntegrationState::Landed,
        "{CASE}: landed"
    );
}

/// MOD-133 M3 D5: `take_integrations` skips a `pull_request` record with a `landed_hash` (pushed,
/// waiting for MOD-134) even when its lease is free, and still takes an unpushed one beside it.
pub(super) async fn take_integrations_skips_a_pushed_pull_request_record<S: WriteStore>(store: &S) {
    const CASE: &str = "take_integrations_skips_a_pushed_pull_request_record";
    let first = Uuid::now_v7();
    let second = Uuid::now_v7();
    let pushed = integration_repo(CASE, store, "pr-pushed").await;
    let unpushed = integration_repo(CASE, store, "pr-unpushed").await;
    let item = minted(CASE, store, "half pushed").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[
            (&pushed, IntegrateMode::PullRequest),
            (&unpushed, IntegrateMode::PullRequest),
        ],
        &[pushed.id, unpushed.id],
        &[],
        first,
        RunStatus::Done,
    )
    .await;
    let mut both = vec![(run, pushed.id), (run, unpushed.id)];
    both.sort_unstable();
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, first, TimeDelta::zero(), Some(run))
                .await
                .expect(CASE)
        ),
        both,
        "{CASE}: both unpushed records are taken, under a lease that expires at once"
    );
    assert!(
        store
            .settle_integration(run, pushed.id, first, &landing_pushed())
            .await
            .expect(CASE),
        "{CASE}: one is pushed"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, second, LEASE, None)
                .await
                .expect(CASE)
        ),
        vec![(run, unpushed.id)],
        "{CASE}: another owner takes the unpushed record's expired lease, and never the pushed one"
    );
    assert_eq!(
        taken_keys(
            &store
                .take_integrations(ids::BOX, first, LEASE, Some(run))
                .await
                .expect(CASE)
        ),
        Vec::new(),
        "{CASE}: the pushed record's free lease does not make it takeable"
    );
    assert_eq!(
        integration_row(CASE, store, run, pushed.id).await.state,
        IntegrationState::Pending,
        "{CASE}: the skipped record is still pending"
    );
}

/// MOD-133 M3 D5: a pushed `pull_request` record is not landed, so a `done` blocker holding one
/// keeps its dependent waiting; its item reads `landing` (`RunLanding::Pending`), and it makes no
/// waiting row (only a refusal does).
pub(super) async fn a_pushed_pull_request_record_holds_its_dependents<S: WriteStore>(store: &S) {
    const CASE: &str = "a_pushed_pull_request_record_holds_its_dependents";
    let owner = Uuid::now_v7();
    let target = minted(CASE, store, "pushed blocker").await;
    let dependent = minted(CASE, store, "its dependent").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, dependent, None).await;
    propose_unleased(store, dependent, LinkKind::BlockedBy, target, step)
        .await
        .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let repo = integration_repo(CASE, store, "reviewed").await;
    let run = integrated_run(
        CASE,
        store,
        target,
        &[(&repo, IntegrateMode::PullRequest)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, repo.id, owner, &landing_pushed()).await;
    assert_eq!(
        integration_states(CASE, store, run).await,
        vec![(repo.id, IntegrationState::Pending)],
        "{CASE}: the pushed record is pending"
    );
    assert!(
        !ready_ids(CASE, store).await.contains(&dependent),
        "{CASE}: a pushed but unmerged run branch holds the dependent"
    );
    let summary = store
        .items(&platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == target)
        .unwrap_or_else(|| panic!("{CASE}: the target is listed"));
    assert_eq!(
        (summary.state(), summary.latest_run_landing),
        (ItemState::Landing, Some(RunLanding::Pending)),
        "{CASE}: the item reads `landing`"
    );
    assert!(
        !store
            .waiting_candidates(&platform_scope())
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.item.id == target),
        "{CASE}: nothing is refused, so it waits on no one"
    );
}

/// MOD-133 M3 D5: `retry_landing` moves only `refused` records, so a pushed `pull_request` record
/// keeps its state, hash and timestamps, and the press answers `0`.
pub(super) async fn retry_landing_leaves_a_pushed_record_alone<S: WriteStore>(store: &S) {
    const CASE: &str = "retry_landing_leaves_a_pushed_record_alone";
    let owner = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "reviewed").await;
    let item = minted(CASE, store, "pushed, then retried").await;
    let run = integrated_run(
        CASE,
        store,
        item,
        &[(&repo, IntegrateMode::PullRequest)],
        &[repo.id],
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, run, repo.id, owner, &landing_pushed()).await;
    let before = integration_row(CASE, store, run, repo.id).await;
    assert_eq!(
        store.retry_landing(run).await.expect(CASE),
        0,
        "{CASE}: nothing of the run is refused"
    );
    assert_eq!(
        integration_row(CASE, store, run, repo.id).await,
        before,
        "{CASE}: the pushed record is left alone"
    );
}

/// Blueprint F1: a project delete takes six requirement tables, and [`DeleteReach`] counts every
/// one of them - a citation from another project's item included, which goes with the
/// requirement it cites, as a cross-project link goes with either end. MOD-149: a nested child
/// planted under `R-ENT-1` adds one `requirement_child_counter` row, which goes with its parent.
pub(super) async fn project_delete_counts_requirements<S: WriteStore>(store: &S) {
    const CASE: &str = "project_delete_counts_requirements";

    store
        .mint_requirement(
            ids::AREA_ENT,
            NewRequirement {
                refines_id: Some(ids::REQ_ENT_1),
                ..new_requirement("A nested child, so a child counter row exists.")
            },
        )
        .await
        .expect(CASE);
    store
        .cite(
            ids::AGY_FEAT_1,
            ids::REQ_STO_1,
            CitationKind::Addresses,
            None,
        )
        .await
        .expect(CASE);
    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project has a reach"));
    let report = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before the act are the counts the act took (PRD D13)"
    );
    assert_eq!(
        (
            report.requirement_specs,
            report.requirement_areas,
            report.requirement_key_counters,
            report.requirement_child_counters,
            report.requirements,
            report.requirement_revisions,
            report.item_requirements,
        ),
        (1, 2, 2, 1, 4, 5, 6),
        "{CASE}: the fixture's requirement set and the nested R-ENT-1.1, plus agy's citation of \
         R-STO-1"
    );

    assert_eq!(
        store.item_requirements(ids::AGY_FEAT_1).await.expect(CASE),
        Vec::new(),
        "{CASE}: agy's citation went with the requirement it cited"
    );
    assert_eq!(
        store.requirement(ids::REQ_STO_1).await.expect(CASE),
        None,
        "{CASE}: the requirement is gone"
    );
    assert_eq!(
        store
            .requirement_areas(ids::PROJECT_HTUI)
            .await
            .expect(CASE),
        Vec::new(),
        "{CASE}: and its areas"
    );
    assert_eq!(
        store.requirement_spec(ids::PROJECT_HTUI).await.expect(CASE),
        None,
        "{CASE}: and its header"
    );
}

/// MOD-4 milestone 2, plan D7, under MOD-144 (ANA-35 §7.1): `finish_run` ends the run and never
/// writes the item; the item's state derives from its latest graph run.
///
/// Seven legs, in the order the writer's own checks run. Leg 2 (PD10) replaces the old
/// "held while another run is live" leg: one live graph run per item is now `create_run`'s rule
/// (`startable`, `uq_run_item_live`), stopped included, so a second live run cannot be made.
///
/// The Postgres twin of leg 1's `closed_at` is `pg_criteria.rs`.
pub(super) async fn finish_run_moves_run_and_item_together<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_run_moves_run_and_item_together";
    let owner = Uuid::now_v7();
    let at = seam_clock();

    // Leg 1: `done` ends the run at the caller's instant; the item row is untouched and reads
    // `done` from it.
    let before = item_row(CASE, store, ids::HTUI_ANA_2).await;
    let first = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_ANA_2, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(first, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the run is admitted, so the item reads `running`"
    );
    store
        .finish_run(first, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    let finished = run_row(CASE, store, first).await;
    assert_eq!(finished.status, RunStatus::Done, "{CASE}: the run is done");
    assert_eq!(
        finished.finished_at,
        Some(at),
        "{CASE}: `finished_at` is the caller's clock, not the store's"
    );
    assert_eq!(
        finished.failure, None,
        "{CASE}: a `done` run has no failure"
    );
    let item = item_row(CASE, store, ids::HTUI_ANA_2).await;
    assert_eq!(
        item, before,
        "{CASE}: MOD-144: the item row is not written (status, closed_at, version, updated_at)"
    );
    assert_eq!(item.status, Status::Open, "{CASE}: the item stays `open`");
    assert_eq!(
        item.closed_at, None,
        "{CASE}: only close-out stamps closed_at"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_ANA_2).await,
        ItemState::Done,
        "{CASE}: the item reads `done` from its finished run"
    );

    // Leg 2 (PD10): a second `create_run` on an item with a live graph run is refused, a
    // `stopped` one included (MOD-125 D2), with nothing written.
    let held = ids::AGY_FEAT_1;
    let left = store
        .create_run(new_run(ids::PROJECT_AGY, held, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(left, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the first run is admitted"
    );
    let second = new_run(ids::PROJECT_AGY, held, Vec::new());
    let second_id = second.id;
    let refused = store.create_run(second).await;
    let expected = not_startable(CASE, store, held, ItemState::Running).await;
    assert!(
        matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
        "{CASE}: a running run refuses a second, got {refused:?}"
    );
    assert!(
        store
            .transition_run(left, RunStatus::Running, RunStatus::Stopped, at)
            .await
            .expect(CASE),
        "{CASE}: the run is stopped (MOD-125 D1)"
    );
    let refused = store
        .create_run(new_run(ids::PROJECT_AGY, held, Vec::new()))
        .await;
    let expected = not_startable(CASE, store, held, ItemState::Stopped).await;
    assert!(
        matches!(&refused, Err(StoreError::Constraint(sentence)) if *sentence == expected),
        "{CASE}: a stopped run is live and refuses a second too, got {refused:?}"
    );
    assert_eq!(
        store.run(second_id).await.expect(CASE),
        None,
        "{CASE}: the refusals wrote no run row"
    );
    assert!(
        store
            .transition_run(left, RunStatus::Stopped, RunStatus::Running, at)
            .await
            .expect(CASE),
        "{CASE}: stopped -> running is the resume (MOD-125 D1)"
    );
    store
        .finish_run(left, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    assert_eq!(
        state_of(CASE, store, held).await,
        ItemState::Done,
        "{CASE}: the item reads `done` from its run"
    );
    assert_eq!(
        item_row(CASE, store, held).await.status,
        Status::Open,
        "{CASE}: and its row is still `open`"
    );

    // Leg 3: `failed` carries its reason onto the run; the item reads its verdict.
    let failing = store
        .create_run(new_run(ids::PROJECT_AGY, ids::AGY_FIX_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    assert_eq!(
        store
            .claim_run(failing, ids::BOX, owner, at, LEASE)
            .await
            .expect(CASE),
        Claim::Admitted,
        "{CASE}: the box is free again"
    );
    store
        .finish_run(failing, RunStatus::Failed, Some("missing_output"), at)
        .await
        .expect(CASE);
    let failed = run_row(CASE, store, failing).await;
    assert_eq!(failed.status, RunStatus::Failed, "{CASE}: the run failed");
    assert_eq!(
        failed.failure.as_deref(),
        Some("missing_output"),
        "{CASE}: the reason is the caller's, written in the same act"
    );
    let failed_item = item_row(CASE, store, ids::AGY_FIX_1).await;
    assert_eq!(
        failed_item.status,
        Status::Open,
        "{CASE}: MOD-144: the item row stays `open`"
    );
    assert_eq!(
        state_of(CASE, store, ids::AGY_FIX_1).await,
        ItemState::Failed,
        "{CASE}: and reads `failed` from its run"
    );
    assert_eq!(
        failed_item.closed_at, None,
        "{CASE}: `closed_at` stays clear"
    );

    // Leg 4: a `cancelled` run is skipped by the latest-run rule, so the item reads what it read
    // before the run: `open` (from `queued`, with no claim in between).
    let cancelled = store
        .create_run(new_run(ids::PROJECT_VULKAN, ids::VULKAN_TOOL_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    store
        .finish_run(cancelled, RunStatus::Cancelled, None, at)
        .await
        .expect(CASE);
    assert_eq!(
        run_row(CASE, store, cancelled).await.status,
        RunStatus::Cancelled,
        "{CASE}: the run is cancelled"
    );
    assert_eq!(
        item_row(CASE, store, ids::VULKAN_TOOL_1).await.status,
        Status::Open,
        "{CASE}: the item row is untouched"
    );
    assert_eq!(
        state_of(CASE, store, ids::VULKAN_TOOL_1).await,
        ItemState::Open,
        "{CASE}: a cancelled run hands the item back to the backlog"
    );

    // Leg 5: the three refusals, each decided before any write.
    let live = store
        .create_run(new_run(ids::PROJECT_HTUI, ids::HTUI_CLEAN_1, Vec::new()))
        .await
        .expect(CASE)
        .id;
    for (to, failure, fragment) in [
        (RunStatus::Running, None, "terminal status"),
        (RunStatus::Done, Some("x"), "refused on a move to `done`"),
        (RunStatus::Failed, None, "needs a failure text"),
    ] {
        let refused = store.finish_run(live, to, failure, at).await;
        let Err(StoreError::Constraint(sentence)) = refused else {
            panic!("{CASE}: `finish_run({to}, {failure:?})` is Constraint, got {refused:?}")
        };
        assert!(
            sentence.contains(fragment),
            "{CASE}: the refusal says `{fragment}`, got `{sentence}`"
        );
    }
    assert_eq!(
        run_row(CASE, store, live).await.status,
        RunStatus::Queued,
        "{CASE}: a refused finish writes nothing to the run"
    );
    assert_eq!(
        state_of(CASE, store, ids::HTUI_CLEAN_1).await,
        ItemState::Queued,
        "{CASE}: nor to its item"
    );

    // Leg 6: plan D14's precedence — the row is looked up before the target is judged, so an
    // unknown run answers `NotFound` even when `to` is also wrong.
    let unknown = store
        .finish_run(RunId::new(), RunStatus::Running, None, at)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "run", .. })),
        "{CASE}: an unknown run is NotFound before the terminal check, got {unknown:?}"
    );

    // Leg 7: a terminal run reaches nothing, `done -> done` included.
    let again = store.finish_run(first, RunStatus::Done, None, at).await;
    let Err(StoreError::Constraint(sentence)) = again else {
        panic!("{CASE}: finishing a finished run is Constraint, got {again:?}")
    };
    assert!(
        sentence.contains(RunStatus::Done.as_str()) && sentence.contains("§4.3"),
        "{CASE}: the refusal is `illegal_move`'s sentence, got `{sentence}`"
    );
}
