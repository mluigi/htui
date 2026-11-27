//! MOD-145 T6 folder runs.

use super::*;

// -- MOD-145 T6: folder and repo-less runs ------------------------------------------------------

/// MOD-145 T6's cases, in a frame of their own for [`hand_back_case`]'s reason.
pub(super) fn folder_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_folder_only_run_copies_back_after_each_done_step" => {
            Box::pin(a_folder_only_run_copies_back_after_each_done_step(harness))
        }
        "a_folder_conflict_parks_the_run_with_the_refusal" => {
            Box::pin(a_folder_conflict_parks_the_run_with_the_refusal(harness))
        }
        "a_repo_less_run_records_each_steps_session_folder" => {
            Box::pin(a_repo_less_run_records_each_steps_session_folder(harness))
        }
        "promoting_a_repo_less_step_opens_in_its_session_folder" => Box::pin(
            promoting_a_repo_less_step_opens_in_its_session_folder(harness),
        ),
        "a_folder_only_step_with_its_output_is_finished_on_recovery" => Box::pin(
            a_folder_only_step_with_its_output_is_finished_on_recovery(harness),
        ),
        "a_driven_run_over_a_folder_is_refused_before_its_target_opens" => {
            Box::pin(a_driven_run_over_a_folder_is_refused_before_its_target_opens(harness))
        }
        _ => return None,
    })
}

/// The demo project's one repo, the plain folder `notes` (MOD-145 P2): no remote, no branch,
/// primary as the project's first live repo, and a folder to the fake isolator too.
pub(super) async fn folder_repo<O: Orchestrate>(orch: &O) -> RepoId {
    let repo = RepoId::new();
    orch.store()
        .create_repo(NewRepo {
            id: repo,
            project_id: ids::PROJECT_HTUI,
            name: "notes".to_owned(),
            remote_url: None,
            default_branch: None,
            is_primary: true,
            vcs: Vcs::Folder,
        })
        .await
        .expect("the demo project has no repo yet");
    orch.isolator().script_folders(&[repo]);
    repo
}

/// How many `sync_folders` calls the isolator logged.
pub(super) fn folder_syncs<O: Orchestrate>(orch: &O) -> usize {
    orch.isolator()
        .call_log()
        .into_iter()
        .filter(|call| matches!(call, IsolatorCall::SyncFolders(_)))
        .count()
}

/// MOD-145 P7, P8, P13, T6: `FEAT-3` ungated over one folder under the seeded `worktree`. Every
/// step works in a `copy` of it, writes no `run_step_commit` row for it, and is copied back
/// once it is `done` (one `sync_folders` per done step); the count each sync answers is the
/// tree row's `files_changed`, and the run ends `done`.
pub(super) async fn a_folder_only_run_copies_back_after_each_done_step<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    let notes = folder_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    orch.isolator().script_folder_sync(vec![FolderSync {
        repo: notes,
        files_changed: 3,
    }]);

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    assert!(steps.len() >= 2, "{steps:?}");
    for step in &steps {
        assert_eq!(step.status, StepStatus::Done, "{step:?}");
        let trees = orch
            .store()
            .step_trees(step.id)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(
            trees
                .iter()
                .map(|tree| (tree.repo_id, tree.mode))
                .collect::<Vec<_>>(),
            [(notes, Isolation::Copy)],
            "a folder gets `copy` under `worktree`"
        );
        let expected = if step.position == 0 { 3 } else { 0 };
        assert_eq!(
            trees[0].files_changed,
            Some(expected),
            "{}",
            step.phase_name
        );
        assert!(
            orch.store()
                .step_commits(step.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty(),
            "a folder has no commit row"
        );
    }
    assert_eq!(
        folder_syncs(&orch),
        steps.len(),
        "one copy-back per done step"
    );
}

/// MOD-145 P8, T6: a copy-back refused with `folder_conflict` parks the run with the refusal as
/// the reconcile note; the step stays `done` and its tree has no count.
pub(super) async fn a_folder_conflict_parks_the_run_with_the_refusal<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    folder_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    orch.isolator()
        .refuse_folder_sync("folder_conflict: notes: a.md");

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "{rest:?}");
    assert_eq!(run_of(&orch, run).await.status, RunStatus::AwaitingApproval);
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Done);
    assert!(
        notes_of(&orch, ids::HTUI_FEAT_3).await.contains(&format!(
            "reconcile refused for step {} at position 0: folder_conflict: notes: a.md; the step \
             stays `done` and the run is parked",
            prd.id
        )),
        "{:?}",
        notes_of(&orch, ids::HTUI_FEAT_3).await
    );
    let trees = orch
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(trees.len(), 1);
    assert_eq!(trees[0].files_changed, None, "nothing was copied back");
    assert_eq!(folder_syncs(&orch), 1);
}

/// MOD-145 P15: the demo project has no repo, so every step of an ungated `FEAT-3` has no tree
/// row and records its session folder (the fake's `cwd`) as `isolation_path`.
pub(super) async fn a_repo_less_run_records_each_steps_session_folder<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;

    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!((rest.run, rest.failure), (RunStatus::Done, None));
    let steps = steps_of(&orch, run).await;
    assert!(!steps.is_empty());
    for step in &steps {
        assert!(
            orch.store()
                .step_trees(step.id)
                .await
                .expect("MemStore never fails a read")
                .is_empty(),
            "no repo, no tree"
        );
        assert_eq!(
            step.isolation_path.as_deref(),
            Some(format!("/fake/trees/{run}/{}", step.id).as_str()),
            "{}",
            step.phase_name
        );
    }
    assert_eq!(folder_syncs(&orch), 0);
}

/// MOD-145 P15: promoting a repo-less step's session opens the chat in its `isolation_path`
/// instead of refusing "the step has no tree to chat in".
pub(super) async fn promoting_a_repo_less_step_opens_in_its_session_folder<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, _) = start(&orch, ids::HTUI_FEAT_3).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    let folder = prd
        .isolation_path
        .clone()
        .expect("the walk recorded the session folder");

    let (step, _, opening) = promote(&orch, run, prd.id).await;
    assert_eq!(step, prd.id);
    assert_eq!(opening.cwd, std::path::PathBuf::from(folder));
    assert!(opening.extra_dirs.is_empty());
}

/// MOD-145 P16: a folder writes no commit row, so recovery reads the git part of the scope (none
/// here): a folder-only step whose output landed before the crash is finished, re-settled and
/// copied back, not reset.
pub(super) async fn a_folder_only_step_with_its_output_is_finished_on_recovery<H: CaseHarness>(
    harness: &H,
) {
    let orch = harness.fresh();
    folder_repo(&orch).await;
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    let stalled = orch.stall_after_done("prd", 1, None, true);
    let run = crash(&orch, ids::HTUI_FEAT_3, &stalled).await;
    let prd = step_at(&orch, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Running, "the crash left `prd` live");
    assert_eq!(prd.finished_at, None);

    let other = orch.restarted();
    let adopted = other.sweep().await.expect("the sweep adopts");
    assert_eq!(
        adopted,
        [Adopted {
            run,
            next: Next::Walk
        }]
    );
    let prd = step_at(&other, run, 0, 1).await;
    assert_eq!(prd.status, StepStatus::Done, "finished, not reset");
    assert_eq!(folder_syncs(&other), 1, "copied back once");
    let trees = other
        .store()
        .step_trees(prd.id)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(trees[0].files_changed, Some(0));
}

/// MOD-145 P19: a driven run whose scope holds a folder fails at its prepare stage with
/// `folder_not_on_target` before the target opens; nothing is seeded.
pub(super) async fn a_driven_run_over_a_folder_is_refused_before_its_target_opens<
    H: CaseHarness,
>(
    harness: &H,
) {
    let orch = harness.fresh();
    feat_3_gated(&orch, Gate::Never, |_| {}).await;
    folder_repo(&orch).await;
    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");

    let rest = claimed_rest(&orch, run).await;
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    let failure = crate::engine::target::prepare_refused(
        "driven docker",
        &crate::engine::target::folder_not_on_target("notes"),
    );
    assert_eq!(
        run_of(&orch, run).await.failure.as_deref(),
        Some(failure.as_str())
    );
    let steps = steps_of(&orch, run).await;
    assert_eq!(
        stage_row(&steps, PREPARE_KEY).gate_note.as_deref(),
        Some(failure.as_str())
    );
    assert!(
        !orch
            .targets()
            .lifecycle()
            .iter()
            .any(|call| matches!(call, HostCall::Open { .. })),
        "the target never opened: {:?}",
        orch.targets().lifecycle()
    );
    assert!(orch.targets().calls().is_empty(), "nothing was seeded");
    assert!(prepared_repos(&orch).is_empty());
}
