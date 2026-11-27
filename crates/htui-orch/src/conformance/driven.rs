//! MOD-132 M2 T3 driven runs.

use super::*;

// -- MOD-132 M2 T3: a driven run's prepare and collect stages (plan P6, P8, P9) --------------------

/// MOD-132 M2's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
pub(super) fn driven_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_local_run_writes_no_prepare_or_collect_row" => {
            Box::pin(a_local_run_writes_no_prepare_or_collect_row(harness))
        }
        "a_driven_run_prepares_each_repo_before_its_first_step" => Box::pin(
            a_driven_run_prepares_each_repo_before_its_first_step(harness),
        ),
        "a_driven_run_parks_at_collect_and_is_not_done" => {
            Box::pin(a_driven_run_parks_at_collect_and_is_not_done(harness))
        }
        "collecting_every_repo_ends_the_driven_run_done" => {
            Box::pin(collecting_every_repo_ends_the_driven_run_done(harness))
        }
        "a_collect_needing_consent_leaves_the_run_parked" => {
            Box::pin(a_collect_needing_consent_leaves_the_run_parked(harness))
        }
        "a_second_collect_with_consent_ends_the_run" => {
            Box::pin(a_second_collect_with_consent_ends_the_run(harness))
        }
        "a_refused_collect_leaves_the_run_parked_and_a_retry_collects" => {
            Box::pin(a_refused_collect_leaves_the_run_parked_and_a_retry_collects(harness))
        }
        "one_refused_repo_of_two_keeps_the_run_parked" => {
            Box::pin(one_refused_repo_of_two_keeps_the_run_parked(harness))
        }
        "a_refused_prepare_fails_the_driven_run" => {
            Box::pin(a_refused_prepare_fails_the_driven_run(harness))
        }
        "a_stop_during_prepare_resumes_without_seeding_twice" => {
            Box::pin(a_stop_during_prepare_resumes_without_seeding_twice(harness))
        }
        "a_crashed_prepare_is_rerun_on_recovery" => {
            Box::pin(a_crashed_prepare_is_rerun_on_recovery(harness))
        }
        "a_stopped_run_at_collect_re_parks_on_resume" => {
            Box::pin(a_stopped_run_at_collect_re_parks_on_resume(harness))
        }
        "cancelling_a_parked_driven_run_cancels_its_collect_row" => Box::pin(
            cancelling_a_parked_driven_run_cancels_its_collect_row(harness),
        ),
        "collect_run_refuses_a_local_run_and_a_run_not_parked" => Box::pin(
            collect_run_refuses_a_local_run_and_a_run_not_parked(harness),
        ),
        "approving_the_collect_row_is_refused" => {
            Box::pin(approving_the_collect_row_is_refused(harness))
        }
        "capture_runs_after_collect_not_at_the_park" => {
            Box::pin(capture_runs_after_collect_not_at_the_park(harness))
        }
        "a_repo_that_collected_nothing_gets_no_integration_record" => Box::pin(
            a_repo_that_collected_nothing_gets_no_integration_record(harness),
        ),
        "a_collect_that_died_before_the_run_ended_ends_it_on_recovery" => {
            Box::pin(a_collect_that_died_before_the_run_ended_ends_it_on_recovery(harness))
        }
        "a_running_run_over_a_parked_collect_row_re_parks_on_recovery" => {
            Box::pin(a_running_run_over_a_parked_collect_row_re_parks_on_recovery(harness))
        }
        "a_collect_that_died_before_the_unpark_is_finished_by_a_request" => {
            Box::pin(a_collect_that_died_before_the_unpark_is_finished_by_a_request(harness))
        }
        "a_running_run_over_a_settled_prepare_row_ends_on_recovery" => Box::pin(
            a_running_run_over_a_settled_prepare_row_ends_on_recovery(harness),
        ),
        "a_driven_pull_request_run_makes_no_run_branches_call" => Box::pin(
            a_driven_pull_request_run_makes_no_run_branches_call(harness),
        ),
        "a_prepared_repo_without_its_checkout_path_is_registered_again" => {
            Box::pin(a_prepared_repo_without_its_checkout_path_is_registered_again(harness))
        }
        "a_driven_run_opens_its_target_before_its_first_prepare" => Box::pin(
            a_driven_run_opens_its_target_before_its_first_prepare(harness),
        ),
        "collecting_every_repo_releases_the_driven_run_once" => {
            Box::pin(collecting_every_repo_releases_the_driven_run_once(harness))
        }
        "a_refused_open_fails_the_driven_run_at_prepare" => {
            Box::pin(a_refused_open_fails_the_driven_run_at_prepare(harness))
        }
        "a_refused_prepare_releases_the_driven_run" => {
            Box::pin(a_refused_prepare_releases_the_driven_run(harness))
        }
        "cancelling_a_parked_driven_run_releases_it" => {
            Box::pin(cancelling_a_parked_driven_run_releases_it(harness))
        }
        "a_driven_run_failed_by_a_step_releases_it" => {
            Box::pin(a_driven_run_failed_by_a_step_releases_it(harness))
        }
        "a_refused_open_at_collect_keeps_the_run_parked" => {
            Box::pin(a_refused_open_at_collect_keeps_the_run_parked(harness))
        }
        "a_local_run_never_opens_or_releases" => {
            Box::pin(a_local_run_never_opens_or_releases(harness))
        }
        "the_run_host_sweep_releases_ended_and_unknown_runs" => {
            Box::pin(the_run_host_sweep_releases_ended_and_unknown_runs(harness))
        }
        "a_refused_release_leaves_the_rest_unchanged" => {
            Box::pin(a_refused_release_leaves_the_rest_unchanged(harness))
        }
        "the_run_host_sweep_ignores_another_servers_runs" => {
            Box::pin(the_run_host_sweep_ignores_another_servers_runs(harness))
        }
        _ => return None,
    })
}

/// The scripted reason a refused target answers with in these cases.
pub(super) const UNREACHABLE: &str = "target `driven docker` did not answer: connection timed out";

/// Two repos in the demo project, both in `FEAT-3`'s scope: `htui`, primary and integrated by
/// `push`, and `docs`, left `local`. Answers `(push, local)`.
pub(super) async fn driven_repos<O: Orchestrate>(orch: &O) -> (RepoId, RepoId) {
    let push = RepoId::new();
    let row = orch
        .store()
        .create_repo(NewRepo {
            id: push,
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: Some("https://forge.example/o/htui.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    let moved = orch
        .store()
        .update_repo(
            push,
            row.updated_at,
            RepoPatch {
                integrate: Some(Some(IntegrateMode::Push)),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(moved, CasOutcome::Applied(_)), "{moved:?}");
    let local = RepoId::new();
    orch.store()
        .create_repo(NewRepo {
            id: local,
            project_id: ids::PROJECT_HTUI,
            name: "docs".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: Vcs::Git,
        })
        .await
        .expect("a second repo of another name");
    // Both repos in `FEAT-3`'s scope: undeclared, an item holds its primary repo only.
    touch(orch, ids::HTUI_FEAT_3, &["htui:src/**", "docs:guide/**"]).await;
    (push, local)
}

/// `FEAT-3` ungated over [`driven_repos`], enqueued on the driven target and not yet claimed.
/// Answers `(run, push, local)`.
pub(super) async fn driven_feat_3<O: Orchestrate>(orch: &O) -> (RunId, RepoId, RepoId) {
    feat_3_gated(orch, Gate::Never, |_| {}).await;
    let (push, local) = driven_repos(orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    (run, push, local)
}

/// [`driven_feat_3`] claimed and walked to its park at `collect`.
pub(super) async fn parked_driven<O: Orchestrate>(orch: &O) -> (RunId, RepoId, RepoId) {
    let (run, push, local) = driven_feat_3(orch).await;
    let rest = claimed_rest(orch, run).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    (run, push, local)
}

/// `claim` of `run`, unwrapped to its rest.
pub(super) async fn claimed_rest<O: Orchestrate>(orch: &O, run: RunId) -> Rest {
    match orch.claim(run).await.expect("the driven run is claimed") {
        CommandOutcome::Started { rest, .. } => rest,
        other => panic!("`claim` answers `Started`, not {other:?}"),
    }
}

/// The run's `run_collect` rows, by repo.
pub(super) async fn collects_of<O: Orchestrate>(orch: &O, run: RunId) -> Vec<RunCollect> {
    orch.store()
        .run_collects(run)
        .await
        .expect("MemStore never fails a read")
}

/// The run's `run_collect` row of `repo`.
pub(super) async fn collect_of<O: Orchestrate>(orch: &O, run: RunId, repo: RepoId) -> RunCollect {
    collects_of(orch, run)
        .await
        .into_iter()
        .find(|row| row.repo_id == repo)
        .unwrap_or_else(|| panic!("repo {repo} has a run_collect row"))
}

/// The run's stage rows keyed `key`.
pub(super) fn stage_rows<'s>(steps: &'s [RunStep], key: &str) -> Vec<&'s RunStep> {
    steps
        .iter()
        .filter(|step| step.role == StepRole::Stage && step.node_key.as_deref() == Some(key))
        .collect()
}

/// The run's one stage row keyed `key`.
pub(super) fn stage_row(steps: &[RunStep], key: &str) -> RunStep {
    let rows = stage_rows(steps, key);
    let [row] = rows.as_slice() else {
        panic!("one `{key}` row: {steps:?}");
    };
    (*row).clone()
}

/// The repos `prepare` was asked to seed, in call order.
pub(super) fn prepared_repos<O: Orchestrate>(orch: &O) -> Vec<RepoId> {
    orch.targets()
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            TargetCall::Prepare { req, .. } => Some(req.repo),
            TargetCall::Collect { .. } => None,
        })
        .collect()
}

/// The collect requests made so far, in call order.
pub(super) fn collect_requests<O: Orchestrate>(orch: &O) -> Vec<crate::target::ops::CollectRepo> {
    orch.targets()
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            TargetCall::Collect { req, .. } => Some(req),
            TargetCall::Prepare { .. } => None,
        })
        .collect()
}

/// A request for every waiting repo, then the collect.
pub(super) async fn request_and_collect<O: Orchestrate>(
    orch: &O,
    run: RunId,
    consents: &[(RepoId, CollectConsent)],
) -> CollectReport {
    orch.request_collect(run, consents)
        .await
        .expect("the run waits at collect");
    orch.collect_run(run)
        .await
        .expect("the driving box collects")
}

/// `htui/item/<key>` of `FEAT-3`.
pub(super) async fn feat_3_branch<O: Orchestrate>(orch: &O) -> String {
    format!("htui/item/{}", item_of(orch, ids::HTUI_FEAT_3).await.key)
}

/// A run claimed by hand, a `prepare` row live at -2, and `push` already seeded and recorded:
/// the rows a walk leaves when it dies (or stops) between its two repos.
pub(super) async fn half_prepared<O: Orchestrate>(orch: &O) -> (RunId, RepoId, RepoId, StepId) {
    let (run, push, local) = driven_feat_3(orch).await;
    let claim = orch
        .store()
        .claim_run(
            run,
            ids::BOX,
            orch.owner(),
            orch.clock().now(),
            TimeDelta::seconds(60),
        )
        .await
        .expect("the driven run is claimable here");
    assert_eq!(claim, Claim::Admitted);
    let prepare = forge_stage(orch, run, PREPARE_POSITION, PREPARE_KEY).await;
    assert!(
        orch.store()
            .record_prepared(
                StepFence::Lease(orch.owner()),
                &htui_core::model::NewRunCollect {
                    run_id: run,
                    repo_id: push,
                    target_dir: crate::target::ops::target_dir(run, push),
                    run_branch: crate::target::ops::run_branch(run),
                    base: FakeTargets::base_of(push),
                    local_branch: feat_3_branch(orch).await,
                },
            )
            .await
            .expect("the claim's lease is this owner's"),
        "the first repo is recorded"
    );
    (run, push, local, prepare)
}

/// A `stage` row `key` at `position`, created and moved `running` by hand.
pub(super) async fn forge_stage<O: Orchestrate>(
    orch: &O,
    run: RunId,
    position: i32,
    key: &str,
) -> StepId {
    let step = orch
        .store()
        .create_step(htui_core::model::NewRunStep {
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
        .expect("a stage row of the run");
    assert!(
        orch.store()
            .transition_step(
                step.id,
                StepStatus::Pending,
                StepStatus::Running,
                orch.clock().now()
            )
            .await
            .expect("the row is there")
    );
    step.id
}

/// MOD-132 M2 P1: a local run writes no `prepare` or `collect` row and no `run_collect` row, and
/// asks no target anything.
pub(super) async fn a_local_run_writes_no_prepare_or_collect_row<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    driven_repos(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert!(!run_of(&orch, run).await.is_driven());
    let steps = steps_of(&orch, run).await;
    assert!(
        stage_rows(&steps, PREPARE_KEY).is_empty() && stage_rows(&steps, COLLECT_KEY).is_empty(),
        "{steps:?}"
    );
    assert!(collects_of(&orch, run).await.is_empty());
    assert!(orch.targets().calls().is_empty());
}

/// MOD-132 M2 P6: a driven run's `prepare` row is `done` at -2 before position 0's first step;
/// each repo of its scope is seeded once at its own directory and branch, recorded in its
/// `run_collect` row, and registered as the target box's checkout (D3).
pub(super) async fn a_driven_run_prepares_each_repo_before_its_first_step<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    let (child, target) = orch.driven().await;
    let mut scope = run_of(&orch, run).await.repo_scope;
    scope.sort_unstable();
    let mut both = vec![push, local];
    both.sort_unstable();
    assert_eq!(scope, both, "the item's default scope is both repos");

    let steps = steps_of(&orch, run).await;
    let prepare = stage_row(&steps, PREPARE_KEY);
    assert_eq!(
        (
            prepare.position,
            prepare.attempt,
            prepare.phase_name.as_str(),
            prepare.status
        ),
        (PREPARE_POSITION, 1, PREPARE_KEY, StepStatus::Done)
    );
    let first = at(&steps, 0, 1);
    assert!(
        prepare.finished_at.is_some() && prepare.finished_at <= first.started_at,
        "prepare ended before the first step started: {prepare:?} {first:?}"
    );

    let mut seeded = prepared_repos(&orch);
    seeded.sort_unstable();
    assert_eq!(seeded, both, "each repo seeded once");
    let branch = feat_3_branch(&orch).await;
    for (repo, remote) in [
        (push, Some("https://forge.example/o/htui.git")),
        (local, None),
    ] {
        let request = orch
            .targets()
            .calls()
            .into_iter()
            .find_map(|call| match call {
                TargetCall::Prepare { target: on, req } if req.repo == repo => Some((on, req)),
                _ => None,
            })
            .expect("the repo was prepared");
        assert_eq!(
            request,
            (
                target,
                crate::target::ops::PrepareRepo {
                    run,
                    repo,
                    base_branch: "main".to_owned(),
                    remote_url: remote.map(str::to_owned),
                    target_dir: format!("htui-runs/{run}/{repo}"),
                    run_branch: format!("htui/run/{run}"),
                }
            )
        );
        let row = collect_of(&orch, run, repo).await;
        assert_eq!(
            (
                row.target_dir.as_str(),
                row.run_branch.as_str(),
                row.base.as_str(),
                row.local_branch.as_str(),
            ),
            (
                format!("htui-runs/{run}/{repo}").as_str(),
                format!("htui/run/{run}").as_str(),
                FakeTargets::base_of(repo).as_str(),
                branch.as_str(),
            )
        );
        let paths = orch
            .store()
            .repo_box_paths(repo)
            .await
            .expect("MemStore never fails a read");
        assert!(
            paths.iter().any(|path| path.box_id == child
                && path.local_path == format!("/fake/targets/{target}/htui-runs/{run}/{repo}")),
            "the clone is the target box's checkout: {paths:?}"
        );
    }
}

/// MOD-132 M2 P8: after its last node a driven run parks at its `collect` row (-1), its repos
/// waiting and the item noted; it is not `done`, and no integration is written yet.
pub(super) async fn a_driven_run_parks_at_collect_and_is_not_done<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let row = run_of(&orch, run).await;
    assert_eq!(
        (row.status, row.finished_at, row.failure),
        (RunStatus::AwaitingApproval, None, None)
    );
    let steps = steps_of(&orch, run).await;
    let collect = stage_row(&steps, COLLECT_KEY);
    assert_eq!(
        (collect.position, collect.attempt, collect.status),
        (COLLECT_POSITION, 1, StepStatus::AwaitingApproval)
    );
    assert!(
        steps
            .iter()
            .filter(|step| step.position >= 0)
            .all(|step| step.status == StepStatus::Done),
        "every node walked: {steps:?}"
    );
    assert!(
        collects_of(&orch, run)
            .await
            .iter()
            .all(|row| row.state == CollectState::Waiting)
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("waiting to collect")
                && note.contains("`htui`")
                && note.contains("`docs`")
                && note.contains("`driven docker`")),
        "{notes:?}"
    );
    assert!(
        orch.store()
            .integrations(run)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "nothing lands before the collect"
    );
}

/// MOD-132 M2 P9: a collect of every repo ends the run `done`, the collect row `done` and
/// carrying each collected tip; integration is written from those commits (a record for the
/// `push` repo, none for the `local` one), and the `local` repo's note says to merge it.
pub(super) async fn collecting_every_repo_ends_the_driven_run_done<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    assert_eq!(
        orch.request_collect(run, &[])
            .await
            .expect("the run waits at collect"),
        2
    );
    let report = orch
        .collect_run(run)
        .await
        .expect("the driving box collects");
    assert_eq!(report.rest.run, RunStatus::Done);
    assert!(
        report
            .repos
            .iter()
            .all(|row| row.state == CollectState::Collected)
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Done);

    let branch = feat_3_branch(&orch).await;
    let requests = collect_requests(&orch);
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in &requests {
        assert_eq!(
            (
                request.base.as_str(),
                request.local_branch.as_str(),
                request.consent.as_ref(),
                request.extra_confirm_paths.len()
            ),
            (
                FakeTargets::base_of(request.repo).as_str(),
                branch.as_str(),
                None,
                0
            )
        );
    }

    let collect = stage_row(&steps_of(&orch, run).await, COLLECT_KEY);
    assert_eq!(collect.status, StepStatus::Done);
    let mut commits = orch
        .store()
        .step_commits(collect.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|commit| (commit.repo_id, commit.before_hash, commit.after_hash))
        .collect::<Vec<_>>();
    commits.sort_unstable();
    let mut expected = [push, local]
        .map(|repo| {
            (
                repo,
                FakeTargets::base_of(repo),
                Some(FakeTargets::tip_of(repo)),
            )
        })
        .to_vec();
    expected.sort_unstable();
    assert_eq!(commits, expected);

    let records = orch
        .store()
        .integrations(run)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        records
            .iter()
            .map(|record| (record.repo_id, record.mode))
            .collect::<Vec<_>>(),
        [(push, IntegrateMode::Push)],
        "a record for the push repo, none for the local one"
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.contains(&format!(
            "collected `docs` onto {branch}; merge it when you are ready"
        )),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("collected `htui` from target `driven docker`")),
        "{notes:?}"
    );
}

/// A rewrite the person must consent to, with one host-executing path.
pub(super) fn needs_consent() -> CollectOutcome {
    CollectOutcome::NeedsConsent {
        tip: "ab".repeat(20),
        rewritten_from: Some("cd".repeat(20)),
        local_tip: Some("cd".repeat(20)),
        config_paths: vec![".claude/settings.json".to_owned()],
    }
}

/// MOD-132 M2 P9: a collect that needs consent leaves the run parked, its row `needs_consent`
/// with the tip, the rewritten-from and the paths; the other repo is collected.
pub(super) async fn a_collect_needing_consent_leaves_the_run_parked<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    orch.targets().script_collect(push, needs_consent());
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        stage_row(&steps_of(&orch, run).await, COLLECT_KEY).status,
        StepStatus::AwaitingApproval
    );
    let row = collect_of(&orch, run, push).await;
    assert_eq!(
        (
            row.state,
            row.tip,
            row.rewritten_from,
            row.local_tip,
            row.config_paths,
            row.consent
        ),
        (
            CollectState::NeedsConsent,
            Some("ab".repeat(20)),
            Some("cd".repeat(20)),
            Some("cd".repeat(20)),
            vec![".claude/settings.json".to_owned()],
            None
        )
    );
    assert_eq!(
        collect_of(&orch, run, local).await.state,
        CollectState::Collected
    );
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.iter().any(|note| note.starts_with(
            "collecting `htui` from target `driven docker` needs your consent to tip abababa"
        ) && note.contains(".claude/settings.json")),
        "{notes:?}"
    );
}

/// MOD-132 M2 P9: the second collect carries the person's consent to the target and, its repo
/// moved, the run ends `done` with the forced tip among the collect row's commits.
pub(super) async fn a_second_collect_with_consent_ends_the_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, push, _) = parked_driven(&orch).await;
    orch.targets().script_collect(push, needs_consent());
    request_and_collect(&orch, run, &[]).await;

    let consent = CollectConsent {
        tip: "ab".repeat(20),
        from: Some("cd".repeat(20)),
        force: true,
        config_paths: vec![".claude/settings.json".to_owned()],
    };
    orch.targets().script_collect(
        push,
        CollectOutcome::Forced {
            from: "cd".repeat(20),
            tip: "ab".repeat(20),
        },
    );
    assert_eq!(
        orch.request_collect(run, &[(push, consent)])
            .await
            .expect("the run still waits"),
        1,
        "only the repo that needs consent is asked again"
    );
    let report = orch
        .collect_run(run)
        .await
        .expect("the driving box collects");
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Done);
    let last = collect_requests(&orch)
        .into_iter()
        .rev()
        .find(|request| request.repo == push)
        .expect("push was collected");
    assert_eq!(
        last.consent,
        Some(crate::target::collect::Consent {
            tip: "ab".repeat(20),
            from: Some("cd".repeat(20)),
            force: true,
            config_paths: vec![".claude/settings.json".to_owned()],
        })
    );
    let collect = stage_row(&steps_of(&orch, run).await, COLLECT_KEY);
    let commits = orch
        .store()
        .step_commits(collect.id)
        .await
        .expect("MemStore never fails a read");
    assert!(
        commits
            .iter()
            .any(|commit| commit.repo_id == push && commit.after_hash == Some("ab".repeat(20))),
        "{commits:?}"
    );
}

/// MOD-132 M2 P9 (D5): an unreachable target refuses the collect: the run stays parked, each row
/// `refused` with the channel's sentence; a retry collects and ends the run `done`.
pub(super) async fn a_refused_collect_leaves_the_run_parked_and_a_retry_collects<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    orch.targets().refuse_collect(push, UNREACHABLE);
    orch.targets().refuse_collect(local, UNREACHABLE);
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval);
    for repo in [push, local] {
        let row = collect_of(&orch, run, repo).await;
        assert_eq!(
            (row.state, row.refusal.as_deref()),
            (CollectState::Refused, Some(UNREACHABLE))
        );
    }
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await;
    assert!(
        notes.contains(&format!(
            "collecting `htui` from target `driven docker` was refused: {UNREACHABLE}"
        )),
        "{notes:?}"
    );

    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Done);
}

/// MOD-132 M2 P9: one repo of two refused keeps the run parked; the refusal names that repo
/// alone, and the other repo is home.
pub(super) async fn one_refused_repo_of_two_keeps_the_run_parked<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    orch.targets().refuse_collect(local, UNREACHABLE);
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let states: Vec<(RepoId, CollectState)> = report
        .repos
        .iter()
        .map(|row| (row.repo_id, row.state))
        .collect();
    assert!(
        states.contains(&(push, CollectState::Collected)),
        "{states:?}"
    );
    assert!(
        states.contains(&(local, CollectState::Refused)),
        "{states:?}"
    );
    let refused: Vec<String> = notes_of(&orch, ids::HTUI_FEAT_3)
        .await
        .into_iter()
        .filter(|note| note.contains("was refused"))
        .collect();
    assert_eq!(
        refused,
        [format!(
            "collecting `docs` from target `driven docker` was refused: {UNREACHABLE}"
        )]
    );
    assert!(
        orch.store()
            .integrations(run)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "nothing lands while a repo is away"
    );
}

/// MOD-132 M2 P6 step 4: a refused seed fails the prepare row and the run, naming the repo, the
/// target and the reason; no node runs.
pub(super) async fn a_refused_prepare_fails_the_driven_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, local) = driven_feat_3(&orch).await;
    orch.targets()
        .refuse_prepare(local, "no space left on the target");
    let rest = claimed_rest(&orch, run).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let row = run_of(&orch, run).await;
    let failure = row.failure.expect("a failed run says why");
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(
        failure,
        crate::engine::target::prepare_failed(
            "docs",
            "driven docker",
            "no space left on the target"
        )
    );
    let steps = steps_of(&orch, run).await;
    let prepare = stage_row(&steps, PREPARE_KEY);
    assert_eq!(
        (prepare.status, prepare.gate_note.as_deref()),
        (StepStatus::Failed, Some(failure.as_str()))
    );
    assert!(
        steps.iter().all(|step| step.position < 0),
        "no node ran: {steps:?}"
    );
    assert!(
        collects_of(&orch, run)
            .await
            .iter()
            .all(|row| row.repo_id != local),
        "the refused repo has no row"
    );
}

/// MOD-132 M2 P6: a stop between two repos leaves the prepare row `stopped`; the resume moves
/// it back to `running` on the same row and seeds only the repo that has no row yet.
pub(super) async fn a_stop_during_prepare_resumes_without_seeding_twice<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local, prepare) = half_prepared(&orch).await;
    assert!(
        orch.store()
            .stop_run(run, orch.owner())
            .await
            .expect("the run is this owner's"),
        "stopped"
    );
    assert_eq!(
        stage_row(&steps_of(&orch, run).await, PREPARE_KEY).status,
        StepStatus::Stopped
    );

    let rest = orch
        .resume_stopped(run)
        .await
        .expect("the resume walks")
        .expect("the stopped run resumes");
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let row = stage_row(&steps_of(&orch, run).await, PREPARE_KEY);
    assert_eq!((row.id, row.status), (prepare, StepStatus::Done));
    assert_eq!(prepared_repos(&orch), [local], "push is not seeded twice");
    assert_eq!(collects_of(&orch, run).await.len(), 2);
    assert_eq!(
        collect_of(&orch, run, push).await.base,
        FakeTargets::base_of(push)
    );
}

/// MOD-132 M2 P6: a crash during prepare leaves its row `running`; the adopter's walk carries it
/// on, on the same row, seeding only the repo without a row.
pub(super) async fn a_crashed_prepare_is_rerun_on_recovery<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, local, prepare) = half_prepared(&orch).await;

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted
            .iter()
            .map(|adopted| adopted.run)
            .collect::<Vec<_>>(),
        [run],
        "{adopted:?}"
    );
    let resumed = other.resume(run).await.expect("the adopter walks it");
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "{resumed:?}"
    );
    let row = stage_row(&steps_of(&other, run).await, PREPARE_KEY);
    assert_eq!((row.id, row.status), (prepare, StepStatus::Done));
    assert_eq!(prepared_repos(&other), [local]);
    assert_eq!(collects_of(&other, run).await.len(), 2);
}

/// MOD-132 M2 P8: a stopped run whose `collect` row a stop left `running` re-parks on that row
/// when it is resumed.
pub(super) async fn a_stopped_run_at_collect_re_parks_on_resume<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = driven_feat_3(&orch).await;
    let claim = orch
        .store()
        .claim_run(
            run,
            ids::BOX,
            orch.owner(),
            orch.clock().now(),
            TimeDelta::seconds(60),
        )
        .await
        .expect("the driven run is claimable here");
    assert_eq!(claim, Claim::Admitted);
    let collect = forge_stage(&orch, run, COLLECT_POSITION, COLLECT_KEY).await;
    assert!(
        orch.store()
            .transition_run(
                run,
                RunStatus::Running,
                RunStatus::Stopped,
                orch.clock().now()
            )
            .await
            .expect("the run is running")
    );

    let rest = orch
        .resume_stopped(run)
        .await
        .expect("the resume walks")
        .expect("the stopped run resumes");
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let steps = steps_of(&orch, run).await;
    let row = stage_row(&steps, COLLECT_KEY);
    assert_eq!(
        (row.id, row.status),
        (collect, StepStatus::AwaitingApproval),
        "the same row, re-parked"
    );
    assert!(
        collects_of(&orch, run)
            .await
            .iter()
            .all(|row| row.state == CollectState::Waiting)
    );
}

/// MOD-132 M2 P9: the collect row's commits are the integration records' source. A `push` repo
/// whose collect brought nothing gets no record, though the walk committed to it.
pub(super) async fn a_repo_that_collected_nothing_gets_no_integration_record<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    orch.targets().script_collect(push, CollectOutcome::Nothing);
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(
        collect_of(&orch, run, push).await.state,
        CollectState::Nothing
    );

    let collect = stage_row(&steps_of(&orch, run).await, COLLECT_KEY);
    let commits = orch
        .store()
        .step_commits(collect.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|commit| commit.repo_id)
        .collect::<Vec<_>>();
    assert_eq!(
        commits,
        [local],
        "the collect row commits the collected repo only"
    );
    assert_eq!(
        orch.store()
            .integrations(run)
            .await
            .expect("MemStore never fails a read"),
        Vec::new(),
        "the walk's commits to `htui` are not what lands: collect brought nothing home"
    );
}

/// A parked driven run whose every repo `collect_run` settled `collected`, with the collect
/// row's commits recorded and the run unparked: the rows a collect leaves when it dies before
/// the run ends. With `row_done`, it died after the collect row was `done` too. Answers
/// `(run, push)`.
pub(super) async fn collected_then_died<O: Orchestrate>(
    orch: &O,
    row_done: bool,
) -> (RunId, RepoId) {
    let (run, push, local) = parked_driven(orch).await;
    orch.request_collect(run, &[])
        .await
        .expect("the run waits at collect");
    let collect = stage_row(&steps_of(orch, run).await, COLLECT_KEY);
    let now = orch.clock().now();
    for repo in [push, local] {
        assert!(
            orch.store()
                .settle_collect(
                    StepFence::Unleased,
                    run,
                    repo,
                    &htui_core::model::CollectSettle::Collected {
                        tip: FakeTargets::tip_of(repo),
                    },
                    now,
                )
                .await
                .expect("the parked run holds no lease"),
            "the requested row settles"
        );
    }
    let commits = [push, local].map(|repo| htui_core::model::RunStepCommit {
        run_step_id: collect.id,
        repo_id: repo,
        before_hash: FakeTargets::base_of(repo),
        after_hash: Some(FakeTargets::tip_of(repo)),
    });
    orch.store()
        .record_commits(StepFence::Unleased, collect.id, &commits)
        .await
        .expect("the parked run holds no lease");
    assert!(
        orch.store()
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("the run is parked"),
        "the collect's unpark"
    );
    if row_done {
        assert!(
            orch.store()
                .transition_step(
                    collect.id,
                    StepStatus::AwaitingApproval,
                    StepStatus::Done,
                    now
                )
                .await
                .expect("the collect row is parked"),
            "the collect row's done"
        );
    }
    (run, push)
}

/// The sweep of a restarted process adopts `run`, and its walk answers.
pub(super) async fn recovered<O: Orchestrate>(orch: &O, run: RunId) -> (O, Resume) {
    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted
            .iter()
            .map(|adopted| adopted.run)
            .collect::<Vec<_>>(),
        [run],
        "{adopted:?}"
    );
    let resumed = other.resume(run).await.expect("the adopter walks it");
    (other, resumed)
}

/// MOD-132 M2 P9: a collect that died after it unparked the run, before the run ended, is
/// finished by recovery: every repo is home, so the collect row is `done`, the run ends `done`
/// and the collected repo gets its record. So is one that died after the row was `done`.
pub(super) async fn a_collect_that_died_before_the_run_ended_ends_it_on_recovery<H: CaseHarness>(
    harness: &H,
) {
    for row_done in [false, true] {
        let orch = harness.fresh();
        let (run, push) = collected_then_died(&orch, row_done).await;
        let (other, resumed) = recovered(&orch, run).await;
        assert!(
            matches!(
                resumed,
                Resume::Walked(Rest {
                    run: RunStatus::Done,
                    ..
                })
            ),
            "row_done {row_done}: {resumed:?}"
        );
        assert_eq!(run_of(&other, run).await.status, RunStatus::Done);
        let collect = stage_row(&steps_of(&other, run).await, COLLECT_KEY);
        assert_eq!(collect.status, StepStatus::Done, "row_done {row_done}");
        assert_eq!(
            other
                .store()
                .integrations(run)
                .await
                .expect("MemStore never fails a read")
                .iter()
                .map(|record| (record.repo_id, record.mode))
                .collect::<Vec<_>>(),
            [(push, IntegrateMode::Push)],
            "row_done {row_done}"
        );
    }
}

/// MOD-132 M2 P8: a run left `running` over its parked `collect` row with repos still to
/// collect (a collect that died after it unparked the run) is parked again by recovery, and
/// its requested repos are collected after.
pub(super) async fn a_running_run_over_a_parked_collect_row_re_parks_on_recovery<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    orch.request_collect(run, &[])
        .await
        .expect("the run waits at collect");
    assert!(
        orch.store()
            .transition_run(
                run,
                RunStatus::AwaitingApproval,
                RunStatus::Running,
                orch.clock().now()
            )
            .await
            .expect("the run is parked"),
        "the collect's unpark"
    );
    let parked = stage_row(&steps_of(&orch, run).await, COLLECT_KEY);

    let (other, resumed) = recovered(&orch, run).await;
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "{resumed:?}"
    );
    let row = stage_row(&steps_of(&other, run).await, COLLECT_KEY);
    assert_eq!(
        (row.id, row.status),
        (parked.id, StepStatus::AwaitingApproval),
        "the same row, still parked"
    );
    assert_eq!(
        run_of(&other, run).await.status,
        RunStatus::AwaitingApproval
    );
    let report = other
        .collect_run(run)
        .await
        .expect("the requested repos are still to collect");
    assert_eq!(report.rest.run, RunStatus::Done);
}

/// MOD-132 M2 R1 F2: a collect that settled every repo home and died before it unparked the
/// run leaves it parked with no `requested` row. A person's request answers as one of no repo
/// (`Requested(0)`), and the driving box's collect then finishes the run through its all-home
/// end: the collect row's commits, `done`, and the integration record.
pub(super) async fn a_collect_that_died_before_the_unpark_is_finished_by_a_request<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    orch.request_collect(run, &[])
        .await
        .expect("the run waits at collect");
    let now = orch.clock().now();
    for (repo, settle) in [
        (
            push,
            htui_core::model::CollectSettle::Collected {
                tip: FakeTargets::tip_of(push),
            },
        ),
        (local, htui_core::model::CollectSettle::Nothing),
    ] {
        assert!(
            orch.store()
                .settle_collect(StepFence::Unleased, run, repo, &settle, now)
                .await
                .expect("the parked run holds no lease"),
            "the requested row settles"
        );
    }
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);

    let outcome = orch
        .dispatch(Command::Collect {
            run,
            consents: Vec::new(),
        })
        .await
        .expect("a parked run whose every repo is home is still the collect's to finish");
    assert!(
        matches!(outcome, CommandOutcome::CollectRequested { run: requested } if requested == run),
        "{outcome:?}"
    );
    let report = orch
        .collect_run(run)
        .await
        .expect("the driving box finishes the run");
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Done);
    assert_eq!(
        stage_row(&steps_of(&orch, run).await, COLLECT_KEY).status,
        StepStatus::Done
    );
    assert!(
        collect_requests(&orch).is_empty(),
        "nothing is collected again: {:?}",
        collect_requests(&orch)
    );
    assert_eq!(
        orch.store()
            .integrations(run)
            .await
            .expect("MemStore never fails a read")
            .iter()
            .map(|record| (record.repo_id, record.mode))
            .collect::<Vec<_>>(),
        [(push, IntegrateMode::Push)]
    );
}

/// MOD-132 M2 R1 F3: prepare's refusal writes the row's failure, then the run's. A crash between
/// the two leaves a `running` run over a `failed` prepare row, and recovery ends the run
/// `failed` with the row's note. A `cancelled` prepare row under a `running` run is a cancel
/// that died before the run's own write: recovery ends the run `cancelled`, as the cancel would
/// have.
pub(super) async fn a_running_run_over_a_settled_prepare_row_ends_on_recovery<H: CaseHarness>(
    harness: &H,
) {
    for cancelled in [false, true] {
        let orch = harness.fresh();
        let (run, _, _, prepare) = half_prepared(&orch).await;
        let note = "prepare could not seed repo `docs` on target `driven docker`: the disk is full";
        let now = orch.clock().now();
        if cancelled {
            assert!(
                orch.store()
                    .transition_step(prepare, StepStatus::Running, StepStatus::Cancelled, now)
                    .await
                    .expect("the row is there"),
                "the cancel's row write"
            );
        } else {
            assert!(
                orch.store()
                    .interrupt_step(prepare, note, now)
                    .await
                    .expect("the row is there"),
                "the refusal's row write"
            );
        }
        assert_eq!(run_of(&orch, run).await.status, RunStatus::Running);

        let (other, resumed) = recovered(&orch, run).await;
        let (status, failure) = if cancelled {
            (RunStatus::Cancelled, None)
        } else {
            (RunStatus::Failed, Some(note.to_owned()))
        };
        assert!(
            matches!(&resumed, Resume::Walked(Rest { run: ended, .. }) if *ended == status),
            "cancelled {cancelled}: {resumed:?}"
        );
        let row = run_of(&other, run).await;
        assert_eq!(
            (row.status, row.failure),
            (status, failure),
            "cancelled {cancelled}"
        );
        assert!(
            steps_of(&other, run)
                .await
                .iter()
                .all(|step| step.position < 0),
            "cancelled {cancelled}: no node ran"
        );
        assert!(
            prepared_repos(&other).is_empty(),
            "cancelled {cancelled}: nothing more was seeded"
        );
        // MOD-44 R1 (lane M1 T6): the run that ends here releases its place, as a refusal does.
        assert_eq!(
            other.targets().released(),
            [run],
            "cancelled {cancelled}: the place is released"
        );
    }
}

/// MOD-132 M2 R1 F4: a driven `pull_request` run's walk makes no `run_branches` call and
/// reconciles onto no run branch: `htui/item/<key>` on this box is the branch its collect moves
/// (P4), so the walk works on this box's checkout as a `push` run's does (decision B). Its
/// landing still pushes that branch.
pub(super) async fn a_driven_pull_request_run_makes_no_run_branches_call<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let (pr, _) = driven_repos(&orch).await;
    let row = orch
        .store()
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == pr)
        .expect("the repo is there");
    let moved = orch
        .store()
        .update_repo(
            pr,
            row.updated_at,
            RepoPatch {
                integrate: Some(Some(IntegrateMode::PullRequest)),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(moved, CasOutcome::Applied(_)), "{moved:?}");
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    let rest = claimed_rest(&orch, run).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");

    let log = call_log_of(&orch, run).await;
    assert!(
        log.iter().any(|call| call.starts_with("reconcile ")),
        "the walk reconciled its steps: {log:?}"
    );
    assert!(
        !log.iter().any(|call| call == "run_branches"),
        "no run branch is made on this box: {log:?}"
    );
    assert!(
        orch.isolator()
            .reconcile_onto_log()
            .iter()
            .all(|landing| landing.onto.is_none()),
        "the walk reconciles into the checkout"
    );

    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert!(
        !call_log_of(&orch, run)
            .await
            .iter()
            .any(|call| call == "run_branches")
    );
    let branch = feat_3_branch(&orch).await;
    assert_eq!(
        orch.isolator()
            .land_requests()
            .iter()
            .map(|request| (
                request.repo,
                request.run_branch.clone(),
                request.commits.clone()
            ))
            .collect::<Vec<_>>(),
        [(pr, Some(branch), vec![FakeTargets::tip_of(pr)])],
        "the landing pushes the branch collect moved"
    );
}

/// MOD-132 M2 R1 F5: a crash between `record_prepared` and the checkout path's upsert leaves a
/// prepared repo the target box has no checkout of. The next walk registers it again, without
/// seeding it again.
pub(super) async fn a_prepared_repo_without_its_checkout_path_is_registered_again<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, push, local, _) = half_prepared(&orch).await;
    let (child, target) = orch.driven().await;
    let registered = |paths: Vec<htui_core::model::RepoBoxPath>, repo: RepoId| {
        paths.iter().any(|path| {
            path.box_id == child
                && path.local_path == format!("/fake/targets/{target}/htui-runs/{run}/{repo}")
        })
    };
    assert!(
        !registered(
            orch.store()
                .repo_box_paths(push)
                .await
                .expect("MemStore never fails a read"),
            push
        ),
        "the crash left no checkout path"
    );

    let (other, resumed) = recovered(&orch, run).await;
    assert!(
        matches!(
            resumed,
            Resume::Walked(Rest {
                run: RunStatus::AwaitingApproval,
                ..
            })
        ),
        "{resumed:?}"
    );
    assert_eq!(prepared_repos(&other), [local], "push is not seeded again");
    for repo in [push, local] {
        assert!(
            registered(
                other
                    .store()
                    .repo_box_paths(repo)
                    .await
                    .expect("MemStore never fails a read"),
                repo
            ),
            "repo {repo} is the target box's checkout"
        );
    }
}

/// MOD-44 P11: the runs the targets were asked to hold, now (`TargetOps::held`).
pub(super) async fn held_runs<O: Orchestrate>(orch: &O) -> Vec<RunId> {
    crate::target::ops::TargetOps::held(orch.targets())
        .await
        .expect("an unscripted `held` answers")
}

/// MOD-44 P11: a driven run opens its target once per walk, before its first prepare, and its
/// place is kept while it is parked at collect.
pub(super) async fn a_driven_run_opens_its_target_before_its_first_prepare<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let (_, target) = orch.driven().await;
    assert_eq!(
        orch.targets().lifecycle(),
        [HostCall::Open {
            target,
            run,
            after_calls: 0,
        }],
        "one open before the first prepare, no release while parked"
    );
    assert_eq!(prepared_repos(&orch).len(), 2);
    assert_eq!(held_runs(&orch).await, [run]);
}

/// MOD-44 P11: collect opens again before its first collect call, and the run ending `done`
/// releases its place exactly once.
pub(super) async fn collecting_every_repo_releases_the_driven_run_once<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let (_, target) = orch.driven().await;
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(
        orch.targets().lifecycle(),
        [
            HostCall::Open {
                target,
                run,
                after_calls: 0,
            },
            HostCall::Open {
                target,
                run,
                after_calls: 2,
            },
            HostCall::Release { run },
        ]
    );
    assert!(held_runs(&orch).await.is_empty());
}

/// MOD-44 P11: a refused open fails the run at prepare with `prepare_refused(target, why)`; no
/// repo is seeded, and the run's place is released.
pub(super) async fn a_refused_open_fails_the_driven_run_at_prepare<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = driven_feat_3(&orch).await;
    let (_, target) = orch.driven().await;
    orch.targets().refuse_open(UNREACHABLE);
    let rest = claimed_rest(&orch, run).await;
    assert_eq!(rest.run, RunStatus::Failed);
    let row = run_of(&orch, run).await;
    let failure = crate::engine::target::prepare_refused("driven docker", UNREACHABLE);
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some(failure.as_str()))
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        stage_row(&steps, PREPARE_KEY).gate_note.as_deref(),
        Some(failure.as_str())
    );
    assert!(prepared_repos(&orch).is_empty(), "no prepare call was made");
    assert!(collects_of(&orch, run).await.is_empty());
    assert_eq!(
        orch.targets().lifecycle(),
        [
            HostCall::Open {
                target,
                run,
                after_calls: 0,
            },
            HostCall::Release { run },
        ]
    );
}

/// MOD-44 P11: a refused prepare fails the run and releases its place once.
pub(super) async fn a_refused_prepare_releases_the_driven_run<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, local) = driven_feat_3(&orch).await;
    orch.targets()
        .refuse_prepare(local, "no space left on the target");
    assert_eq!(claimed_rest(&orch, run).await.run, RunStatus::Failed);
    assert_eq!(orch.targets().released(), [run]);
    assert!(held_runs(&orch).await.is_empty());
}

/// MOD-44 P11: cancelling a parked driven run releases its place once.
pub(super) async fn cancelling_a_parked_driven_run_releases_it<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let outcome = orch
        .dispatch(Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    assert_eq!(orch.targets().released(), [run]);
    assert!(held_runs(&orch).await.is_empty());
}

/// MOD-44 P11: a driven run a step's failure ends releases its place once (D2: an uncollected
/// clone goes with it).
pub(super) async fn a_driven_run_failed_by_a_step_releases_it<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    driven_repos(&orch).await;
    set_input_kinds(&orch, ids::HTUI_FEAT_3, 0, &["spec"]).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    let rest = claimed_rest(&orch, run).await;
    assert_eq!(
        (rest.run, rest.failure),
        (
            RunStatus::Failed,
            Some(RunFailure::MissingInput("spec".to_owned()))
        )
    );
    assert_eq!(prepared_repos(&orch).len(), 2, "prepare ran first");
    assert_eq!(orch.targets().released(), [run]);
    assert!(held_runs(&orch).await.is_empty());
}

/// MOD-44 P11: collect opens before its first collect call; a refused open settles every
/// requested repo `refused` with its sentence and collects nothing, the run stays parked and its
/// place held, and a retry with the open answering collects.
pub(super) async fn a_refused_open_at_collect_keeps_the_run_parked<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, push, local) = parked_driven(&orch).await;
    let (_, target) = orch.driven().await;
    orch.targets().refuse_open(UNREACHABLE);
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::AwaitingApproval);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    for repo in [push, local] {
        let row = collect_of(&orch, run, repo).await;
        assert_eq!(
            (row.state, row.refusal.as_deref()),
            (CollectState::Refused, Some(UNREACHABLE))
        );
    }
    assert!(
        collect_requests(&orch).is_empty(),
        "no collect call was made"
    );
    assert_eq!(
        orch.targets().lifecycle(),
        [
            HostCall::Open {
                target,
                run,
                after_calls: 0,
            },
            HostCall::Open {
                target,
                run,
                after_calls: 2,
            },
        ],
        "nothing is released while the run is parked"
    );
    assert_eq!(held_runs(&orch).await, [run]);

    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(collect_requests(&orch).len(), 2);
    assert_eq!(orch.targets().released(), [run]);
}

/// MOD-44 P11: a local run never opens or releases a target.
pub(super) async fn a_local_run_never_opens_or_releases<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    driven_repos(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Done);
    assert!(!run_of(&orch, run).await.is_driven());
    assert!(orch.targets().lifecycle().is_empty());
}

/// MOD-44 P11: the sweep releases every held place whose run ended (`RUN_1` is `done`) or is
/// unknown, answers those runs, and keeps a parked driven run's; a `held` error releases nothing
/// and answers empty.
pub(super) async fn the_run_host_sweep_releases_ended_and_unknown_runs<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (parked, _, _) = parked_driven(&orch).await;
    let unknown = RunId::new();
    assert_eq!(run_of(&orch, ids::RUN_1).await.status, RunStatus::Done);
    orch.targets().hold(ids::RUN_1);
    orch.targets().hold(unknown);
    assert_eq!(held_runs(&orch).await, [parked, ids::RUN_1, unknown]);

    orch.targets().refuse_held(UNREACHABLE);
    assert_eq!(
        orch.sweep_run_hosts()
            .await
            .expect("a `held` error is logged"),
        Vec::<RunId>::new()
    );
    assert!(orch.targets().released().is_empty(), "nothing released");

    assert_eq!(
        orch.sweep_run_hosts().await.expect("the sweep answers"),
        [ids::RUN_1, unknown]
    );
    assert_eq!(orch.targets().released(), [ids::RUN_1, unknown]);
    assert_eq!(
        held_runs(&orch).await,
        [parked],
        "a live run keeps its place"
    );
    assert_eq!(
        run_of(&orch, parked).await.status,
        RunStatus::AwaitingApproval
    );
}

/// MOD-44 P11: a refused release is logged and the run's rest is unchanged; its place stays
/// held, so the sweep releases it.
pub(super) async fn a_refused_release_leaves_the_rest_unchanged<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    orch.targets().refuse_release(UNREACHABLE);
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Done);
    assert_eq!(orch.targets().released(), [run]);
    assert_eq!(held_runs(&orch).await, [run], "the refused release kept it");

    assert_eq!(
        orch.sweep_run_hosts().await.expect("the sweep answers"),
        [run]
    );
    assert!(held_runs(&orch).await.is_empty());
}

/// MOD-44 R1 C-H1: two independent stores sharing one box id and run host ignore each other's
/// held runs during `sweep_run_hosts`, while each still releases its own ended and missing runs.
pub(super) async fn the_run_host_sweep_ignores_another_servers_runs<H: CaseHarness>(harness: &H) {
    let a = harness.fresh();
    let b = a.other_server();
    assert_ne!(a.store().server_id(), b.store().server_id());

    let (parked_a, _, _) = parked_driven(&a).await;
    let (parked_b, _, _) = parked_driven(&b).await;

    let unknown_a = RunId::new();
    let unknown_b = RunId::new();
    assert_eq!(run_of(&a, ids::RUN_1).await.status, RunStatus::Done);
    assert_eq!(run_of(&b, ids::RUN_3).await.status, RunStatus::Done);
    a.targets().hold(ids::RUN_1);
    a.targets().hold(unknown_a);
    b.targets().hold(ids::RUN_3);
    b.targets().hold(unknown_b);

    assert_eq!(held_runs(&a).await, [parked_a, ids::RUN_1, unknown_a]);
    assert_eq!(held_runs(&b).await, [parked_b, ids::RUN_3, unknown_b]);

    assert_eq!(
        a.sweep_run_hosts().await.expect("server A's sweep answers"),
        [ids::RUN_1, unknown_a]
    );
    assert_eq!(a.targets().released(), [ids::RUN_1, unknown_a]);
    assert!(
        b.targets().released().is_empty(),
        "server B touched nothing"
    );
    assert_eq!(
        held_runs(&a).await,
        [parked_a],
        "server A keeps its live run"
    );
    assert_eq!(
        held_runs(&b).await,
        [parked_b, ids::RUN_3, unknown_b],
        "server A's sweep leaves every server B run untouched"
    );

    assert_eq!(
        b.sweep_run_hosts().await.expect("server B's sweep answers"),
        [ids::RUN_3, unknown_b]
    );
    assert_eq!(b.targets().released(), [ids::RUN_3, unknown_b]);
    assert_eq!(
        held_runs(&b).await,
        [parked_b],
        "server B keeps its live run"
    );
    assert_eq!(
        held_runs(&a).await,
        [parked_a],
        "server B's sweep leaves server A's live run untouched"
    );
}

/// MOD-132 M2 P9: a cancel of a parked driven run cancels its `collect` row; its `run_collect`
/// rows stay as they were.
pub(super) async fn cancelling_a_parked_driven_run_cancels_its_collect_row<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let outcome = orch
        .dispatch(Command::CancelRun { run })
        .await
        .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Cancelled);
    assert_eq!(
        stage_row(&steps_of(&orch, run).await, COLLECT_KEY).status,
        StepStatus::Cancelled
    );
    assert!(
        collects_of(&orch, run)
            .await
            .iter()
            .all(|row| row.state == CollectState::Waiting)
    );
}

/// MOD-132 M2 P9 step 1, P10: the collect verb refuses a local run, a driven run not yet waiting
/// at collect, and a driven run already collected; a request on a run not waiting is refused too.
pub(super) async fn collect_run_refuses_a_local_run_and_a_run_not_parked<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let (driven, _, _) = driven_feat_3(&orch).await;
    let queued = orch
        .collect_run(driven)
        .await
        .expect_err("a queued run is not waiting");
    assert!(
        matches!(&queued, EngineError::NotCollecting { run, why } if *run == driven
            && *why == crate::command::not_waiting_to_collect(RunStatus::Queued)),
        "{queued}"
    );
    let request = orch
        .request_collect(driven, &[])
        .await
        .expect_err("a queued run takes no request");
    assert!(
        matches!(&request, EngineError::NotCollecting { run, why } if *run == driven
            && *why == crate::command::not_waiting_to_collect(RunStatus::Queued)),
        "{request}"
    );
    assert_eq!(
        claimed_rest(&orch, driven).await.run,
        RunStatus::AwaitingApproval
    );
    request_and_collect(&orch, driven, &[]).await;
    let done = orch
        .collect_run(driven)
        .await
        .expect_err("a done run is not waiting");
    assert!(
        matches!(&done, EngineError::NotCollecting { why, .. }
            if *why == crate::command::not_waiting_to_collect(RunStatus::Done)),
        "{done}"
    );

    let other = harness.fresh();
    feat_3_gated(&other, Gate::Always, |_| {}).await;
    driven_repos(&other).await;
    let (local, rest) = start(&other, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "parked at a gate");
    let refused = other
        .collect_run(local)
        .await
        .expect_err("a local run has nothing to collect");
    assert!(
        matches!(&refused, EngineError::NotCollecting { run, why } if *run == local
            && *why == crate::command::not_driven()),
        "{refused}"
    );
    let nothing = other
        .request_collect(local, &[])
        .await
        .expect_err("a local run has no row to request");
    assert!(
        matches!(&nothing, EngineError::NotCollecting { why, .. }
            if *why == crate::command::nothing_to_collect()),
        "{nothing}"
    );
}

/// MOD-132 M2 P10: a parked `collect` row is a stage row, so a gate answer naming it is refused
/// (`RoleRow`) and nothing moves.
pub(super) async fn approving_the_collect_row_is_refused<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let (run, _, _) = parked_driven(&orch).await;
    let collect = stage_row(&steps_of(&orch, run).await, COLLECT_KEY);
    let refused = orch
        .dispatch(Command::AnswerGate {
            run,
            step: collect.id,
            answer: GateAnswer::Approved,
        })
        .await
        .expect_err("a stage row takes no gate answer");
    assert!(
        matches!(&refused, EngineError::RoleRow { step, role: StepRole::Stage } if *step == collect.id),
        "{refused}"
    );
    assert_eq!(
        stage_row(&steps_of(&orch, run).await, COLLECT_KEY).status,
        StepStatus::AwaitingApproval
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
}

/// MOD-132 M2 P9 step 5: the run-end capture runs when the collect ends the run, not at the
/// park: a run that owes one has no capture row while it waits.
pub(super) async fn capture_runs_after_collect_not_at_the_park<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_retried(&orch, 1, |_| {}).await;
    driven_repos(&orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    assert_eq!(
        claimed_rest(&orch, run).await.run,
        RunStatus::AwaitingApproval
    );
    assert!(
        capture_rows(&steps_of(&orch, run).await).is_empty(),
        "no capture at the park"
    );
    let report = request_and_collect(&orch, run, &[]).await;
    assert_eq!(report.rest.run, RunStatus::Done);
    let capture = capture_row(&steps_of(&orch, run).await);
    assert_eq!(
        (capture.status, capture.gate_note.as_deref()),
        (StepStatus::Done, Some("skipped: no light model configured"))
    );
}
