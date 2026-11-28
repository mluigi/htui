//! Tests of the in-memory fakes.
#![cfg(test)]

use std::collections::BTreeMap;

use chrono::TimeDelta;
use htui_agent::conformance::epoch;
use htui_agent::driver::DriverCaps;
use htui_agent::event::StopReason;
use htui_agent::fake::FakeDriver;
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    Isolation, RepoId, ResolveScope, RunMode, RunStep, SnapshotCandidate, SnapshotPhase, StepId,
};
use htui_core::prompt::DiffBlock;
use htui_core::store::{MemStore, ReadStore as _};

use super::IsolatorCall;
use super::{FakeGraphSource, FakeIsolator, FakeOrchestrator, GraphSource, ScriptedStep};
use crate::engine::SessionKey;
use crate::graph::{ResolveError, Resolved, resolve};
use crate::isolate::{
    ChangedPaths, Clock as _, EnvFiles, FanoutSlot, IsolateError, Isolator as _, PartTip,
    ResetReport,
};

/// `graph::resolve` of `HTUI_FEAT-1`, manual, no `app_setting`, no requested scope.
async fn resolve_feat<G: GraphSource>(
    store: &MemStore,
    source: &G,
) -> Result<Resolved, ResolveError> {
    let item = store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds HTUI_FEAT-1");
    resolve(
        store,
        source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
}

/// `RUN_1`'s first step, forced to attempt 1: the fixture's own `attempt: 0` is the bug ANA-2
/// `:485-486` says MOD-4 corrects, and nothing here is a test of it.
fn prd_step() -> RunStep {
    let mut step = demo_data()
        .steps
        .into_iter()
        .find(|step| step.run_id == ids::RUN_1 && step.position == 0)
        .expect("RUN_1 has a step at position 0");
    step.attempt = 1;
    step
}

/// The `prd` phase of the resolved `feature` snapshot.
async fn prd_phase(store: &MemStore) -> SnapshotPhase {
    resolve_feat(store, &FakeGraphSource::new(store))
        .await
        .expect("the stand-in supplies rung 1")
        .snapshot
        .phases
        .remove(0)
}

fn repos() -> Vec<RepoId> {
    vec![RepoId::new(), RepoId::new()]
}

/// The fake's contract in one assertion: two repos, two trees, two distinct synthetic bases,
/// and not one path that exists.
#[tokio::test]
async fn prepare_invents_a_tree_per_repo_and_touches_no_disk() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let scope = repos();
    let prepared = isolator
        .prepare(ids::RUN_2, step, &scope, Isolation::Worktree, None)
        .await
        .expect("the fake never refuses");

    assert_eq!(prepared.trees.len(), 2);
    assert_eq!(
        prepared.cwd,
        std::path::PathBuf::from(format!("/fake/trees/{}/{step}", ids::RUN_2))
    );
    assert!(
        !prepared.cwd.exists(),
        "the fake creates no filesystem state"
    );
    assert_eq!(prepared.trees[0].before_hash, "fake:base:1");
    assert_eq!(prepared.trees[1].before_hash, "fake:base:2");
    assert_eq!(prepared.trees[0].tree.base_ref, "fake:base:1");
    assert_eq!(prepared.trees[0].tree.mode, Isolation::Worktree);
    assert!(!prepared.trees[0].tree.dirty);
    assert_eq!(
        prepared.trees[1].tree.path,
        format!("/fake/trees/{}/{step}/{}", ids::RUN_2, scope[1])
    );
    assert!(!std::path::Path::new(&prepared.trees[1].tree.path).exists());

    let empty = isolator
        .prepare(ids::RUN_2, step, &[], Isolation::Local, None)
        .await
        .expect("an empty scope is the demo fixture's own shape");
    assert!(empty.trees.is_empty());
}

/// MOD-145 P7, P13: `script_folders` makes a repo a folder: under `worktree` it is a `copy`
/// at a folder base, its capture writes no commit row, and `sync_folders` answers per folder
/// (scripted, refused or zero) and is logged only for a step that has a folder row.
#[tokio::test]
async fn script_folders_gives_a_folder_a_copy_and_a_sync() {
    use crate::isolate::FolderSync;
    use htui_core::model::{Vcs, is_folder_base};

    let isolator = FakeIsolator::new();
    let (git, folder) = (RepoId::new(), RepoId::new());
    isolator.script_folders(&[folder]);
    let step = StepId::new();
    let prepared = isolator
        .prepare(ids::RUN_2, step, &[git, folder], Isolation::Worktree, None)
        .await
        .expect("the fake prepares");
    let shape: Vec<(RepoId, Isolation, Vcs)> = prepared
        .trees
        .iter()
        .map(|tree| (tree.tree.repo_id, tree.tree.mode, tree.vcs))
        .collect();
    assert_eq!(
        shape,
        vec![
            (git, Isolation::Worktree, Vcs::Git),
            (folder, Isolation::Copy, Vcs::Folder),
        ]
    );
    assert!(is_folder_base(&prepared.trees[1].tree.base_ref));
    assert!(!is_folder_base(&prepared.trees[0].tree.base_ref));
    let rows: Vec<htui_core::model::RunStepTree> = prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect();

    let commits = isolator.capture(step, &rows).await.expect("capture");
    assert_eq!(
        commits
            .iter()
            .map(|commit| commit.repo_id)
            .collect::<Vec<_>>(),
        vec![git],
        "a folder writes no commit row"
    );

    assert_eq!(
        isolator
            .sync_folders(step, &rows)
            .await
            .expect("unscripted"),
        vec![FolderSync {
            repo: folder,
            files_changed: 0
        }]
    );
    isolator.script_folder_sync(vec![FolderSync {
        repo: folder,
        files_changed: 2,
    }]);
    assert_eq!(
        isolator.sync_folders(step, &rows).await.expect("scripted"),
        vec![FolderSync {
            repo: folder,
            files_changed: 2
        }]
    );
    isolator.refuse_folder_sync("folder_conflict: notes: a.md");
    assert_eq!(
        isolator
            .sync_folders(step, &rows)
            .await
            .expect_err("refused")
            .to_string(),
        "isolation refused: folder_conflict: notes: a.md"
    );

    let plain = StepId::new();
    let local = isolator
        .prepare(ids::RUN_2, plain, &[git], Isolation::Local, None)
        .await
        .expect("the fake prepares");
    let plain_rows: Vec<htui_core::model::RunStepTree> =
        local.trees.iter().map(|tree| tree.tree.clone()).collect();
    assert!(
        isolator
            .sync_folders(plain, &plain_rows)
            .await
            .expect("no folder")
            .is_empty()
    );
    let syncs: Vec<IsolatorCall> = isolator
        .call_log()
        .into_iter()
        .filter(|call| matches!(call, IsolatorCall::SyncFolders(_)))
        .collect();
    assert_eq!(
        syncs,
        vec![IsolatorCall::SyncFolders(step); 3],
        "never for a step without one"
    );

    let err = isolator
        .prepare(
            ids::RUN_2,
            StepId::new(),
            &[folder],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect_err("a folder cannot be serialised");
    assert!(err.to_string().contains("is a plain folder"), "{err}");
}

/// Criterion 7 needs two identical `after_hash` values on purpose, and the `missing_output`
/// path needs a step that committed nothing; both are scripted, and an unscripted capture is
/// distinguishable from either.
#[tokio::test]
async fn capture_is_scripted_first_and_synthetic_after() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let scope = repos();
    let trees: Vec<_> = isolator
        .prepare(ids::RUN_2, step, &scope, Isolation::Copy, None)
        .await
        .expect("the fake never refuses")
        .trees
        .into_iter()
        .map(|prepared| prepared.tree)
        .collect();

    isolator.script_after(Some("same"));
    isolator.script_after(Some("same"));
    isolator.script_after(None);

    let first = isolator.capture(step, &trees).await.expect("scripted");
    assert_eq!(
        first
            .iter()
            .map(|commit| commit.after_hash.clone())
            .collect::<Vec<_>>(),
        vec![Some("same".to_owned()); 2],
        "one scripted value applies to every repo of the call"
    );
    assert_eq!(first[0].before_hash, "fake:base:1");

    let second = isolator.capture(step, &trees).await.expect("scripted");
    assert_eq!(second[0].after_hash, first[0].after_hash);

    let nothing = isolator
        .capture(step, &trees)
        .await
        .expect("scripted `None`");
    assert_eq!(nothing[0].after_hash, None, "the step committed nothing");

    let synthetic = isolator.capture(step, &trees).await.expect("unscripted");
    assert_eq!(
        synthetic[0].after_hash,
        Some(format!("fake:after:{step}:3"))
    );
    assert_ne!(synthetic[0].after_hash, synthetic[1].after_hash);
}

/// MOD-4 milestone 4 D54: the fake's group base is stable per repo and costs no hash ordinal
/// (blueprint H-13), and a slotted `prepare` starts from it.
#[tokio::test]
async fn the_fake_honours_the_slot_base() {
    let isolator = FakeIsolator::new();
    let scope = repos();
    let base = isolator.base(&scope).await.expect("the fake never refuses");
    assert_eq!(
        base,
        scope
            .iter()
            .map(|repo| (*repo, format!("fake:group-base:{repo}")))
            .collect::<BTreeMap<_, _>>()
    );
    assert!(
        isolator
            .base(&[])
            .await
            .expect("the fake never refuses")
            .is_empty()
    );

    let slotted = isolator
        .prepare(
            ids::RUN_2,
            StepId::new(),
            &scope,
            Isolation::Worktree,
            Some(FanoutSlot {
                index: 1,
                width: 3,
                base: &base,
            }),
        )
        .await
        .expect("the fake never refuses");
    for (prepared, repo) in slotted.trees.iter().zip(&scope) {
        assert_eq!(prepared.before_hash, base[repo]);
        assert_eq!(prepared.tree.base_ref, base[repo]);
    }
    assert_eq!(isolator.prepares(), 1, "a slotted prepare is still counted");

    // `base` and the slotted `prepare` took no ordinal: the next unslotted one is the first.
    let plain = isolator
        .prepare(
            ids::RUN_2,
            StepId::new(),
            &scope[..1],
            Isolation::Worktree,
            None,
        )
        .await
        .expect("the fake never refuses");
    assert_eq!(plain.trees[0].before_hash, "fake:base:1");

    // A repo the base does not name falls back to a synthetic hash.
    let partial = BTreeMap::from([(scope[0], "fake:group-base:only".to_owned())]);
    let mixed = isolator
        .prepare(
            ids::RUN_2,
            StepId::new(),
            &scope,
            Isolation::Worktree,
            Some(FanoutSlot {
                index: 0,
                width: 2,
                base: &partial,
            }),
        )
        .await
        .expect("the fake never refuses");
    assert_eq!(mixed.trees[0].before_hash, "fake:group-base:only");
    assert_eq!(mixed.trees[1].before_hash, "fake:base:2");
}

/// D54(c): the fake's `diff` answers what a case queued, FIFO, and `None` unscripted.
#[tokio::test]
async fn the_fake_diff_is_scripted_and_none_by_default() {
    let isolator = FakeIsolator::new();
    assert_eq!(
        isolator
            .diff(&[], &[])
            .await
            .expect("the fake never refuses"),
        None
    );
    let block = DiffBlock {
        range: "a..b".to_owned(),
        stat: " f | 1 +\n".to_owned(),
        diff: "diff --git a/f b/f\n".to_owned(),
    };
    isolator.script_diff(Some(block.clone()));
    isolator.script_diff(None);
    assert_eq!(
        isolator.diff(&[], &[]).await.expect("scripted"),
        Some(block)
    );
    assert_eq!(isolator.diff(&[], &[]).await.expect("scripted"), None);
    assert_eq!(isolator.diff(&[], &[]).await.expect("unscripted"), None);
}

/// MOD-9 D119/D135: the fake's `changed_paths` answers what a case queued, FIFO, the empty
/// set unscripted, and records each call's rows.
#[tokio::test]
async fn scripted_changed_paths_round_trip() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let scope = repos();
    let trees: Vec<_> = isolator
        .prepare(ids::RUN_2, step, &scope, Isolation::Worktree, None)
        .await
        .expect("the fake never refuses")
        .trees
        .into_iter()
        .map(|prepared| prepared.tree)
        .collect();
    let commits = isolator
        .capture(step, &trees)
        .await
        .expect("the fake never refuses");

    assert_eq!(
        isolator
            .changed_paths(&trees, &commits)
            .await
            .expect("unscripted"),
        ChangedPaths::default()
    );
    let scripted = ChangedPaths {
        paths: vec![(scope[0], "src/lib.rs".to_owned())],
        truncated: true,
    };
    isolator.script_changed_paths(scripted.clone());
    assert_eq!(
        isolator
            .changed_paths(&trees, &commits)
            .await
            .expect("scripted"),
        scripted
    );
    assert_eq!(
        isolator
            .changed_paths(&trees, &commits)
            .await
            .expect("consumed once"),
        ChangedPaths::default()
    );
    isolator.fail_changed_paths("x");
    match isolator.changed_paths(&[], &[]).await {
        Err(IsolateError::Git(reason)) => assert_eq!(reason, "x"),
        other => panic!("expected a git error, got {other:?}"),
    }

    let requests = isolator.changed_path_requests();
    assert_eq!(
        requests.len(),
        4,
        "every call is recorded, the failed one included"
    );
    for request in &requests[..3] {
        assert_eq!(request.trees, vec![step; scope.len()]);
        assert_eq!(request.commits, vec![step; scope.len()]);
    }
    assert!(requests[3].trees.is_empty() && requests[3].commits.is_empty());
}

/// MOD-89: the fake's `env_files` answers what a case queued, FIFO, the empty set unscripted,
/// a scripted failure as a `git` error, and records every call's `(cwd, extra_dirs)`.
#[tokio::test]
async fn env_files_answers_its_script_then_nothing_and_records_the_roots() {
    let isolator = FakeIsolator::new();
    let cwd = std::path::PathBuf::from("/fake/trees/run/step");
    let extra = vec![std::path::PathBuf::from("/fake/trees/docs")];
    let first = EnvFiles {
        paths: vec![".env".to_owned()],
        truncated: None,
    };
    let second = EnvFiles {
        paths: vec!["docs/.envrc".to_owned()],
        truncated: Some(crate::isolate::env_files::SCAN_CAP),
    };
    isolator.script_env_files(first.clone());
    isolator.script_env_files(second.clone());

    assert_eq!(
        isolator.env_files(&cwd, &extra).await.expect("scripted"),
        first
    );
    assert_eq!(
        isolator.env_files(&cwd, &[]).await.expect("scripted"),
        second
    );
    assert_eq!(
        isolator.env_files(&cwd, &extra).await.expect("unscripted"),
        EnvFiles::default()
    );
    isolator.fail_env_files("x");
    match isolator.env_files(&cwd, &[]).await {
        Err(IsolateError::Git(reason)) => assert_eq!(reason, "x"),
        other => panic!("expected a git error, got {other:?}"),
    }

    assert_eq!(
        isolator.env_file_requests(),
        vec![
            (cwd.clone(), extra.clone()),
            (cwd.clone(), Vec::new()),
            (cwd.clone(), extra.clone()),
            (cwd.clone(), Vec::new()),
        ],
        "every call is recorded, in order, the failed one included"
    );
}

/// D92/D99: the fake's `reset` is empty unless scripted, a scripted refusal is consumed once
/// and names the first row's repository, and every call is counted.
#[tokio::test]
async fn the_fake_reset_is_scripted_and_empty_by_default() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let scope = repos();
    let trees: Vec<_> = isolator
        .prepare(ids::RUN_2, step, &scope, Isolation::SharedSerialized, None)
        .await
        .expect("the fake never refuses")
        .trees
        .into_iter()
        .map(|prepared| prepared.tree)
        .collect();
    assert_eq!(isolator.resets(), 0);

    assert_eq!(
        isolator.reset(step, &trees).await.expect("unscripted"),
        ResetReport::default()
    );
    isolator.script_reset_refusal("dirty_tree_not_reset: /fake/trees/x");
    assert_eq!(
        isolator.reset(step, &trees).await.expect("scripted"),
        ResetReport {
            labelled: Vec::new(),
            refused: vec![(
                trees[0].repo_id,
                "dirty_tree_not_reset: /fake/trees/x".to_owned()
            )],
        }
    );
    assert_eq!(
        isolator.reset(step, &trees).await.expect("consumed"),
        ResetReport::default(),
        "a scripted refusal answers once"
    );
    assert_eq!(isolator.resets(), 3, "every call is counted");
}

/// The rows a fake `premerge` or `unmerged` call is handed: one shared tree per repo of the
/// scope, and per part key a part whose commit rows carry `after_hash` in the repos named.
fn premerge_rows(
    scope: &[RepoId],
    parts: &[(&str, &[usize])],
) -> (Vec<htui_core::model::RunStepTree>, Vec<PartTip>) {
    let integrate = StepId::new();
    let trees = scope
        .iter()
        .map(|repo| htui_core::model::RunStepTree {
            run_step_id: integrate,
            repo_id: *repo,
            mode: Isolation::Worktree,
            path: format!("/fake/trees/integrate/{repo}"),
            base_ref: format!("fake:group-base:{repo}"),
            dirty: false,
            files_changed: None,
        })
        .collect();
    let parts = parts
        .iter()
        .map(|(key, committed)| {
            let step = StepId::new();
            PartTip {
                step,
                key: (*key).to_owned(),
                trees: Vec::new(),
                commits: scope
                    .iter()
                    .enumerate()
                    .map(|(at, repo)| htui_core::model::RunStepCommit {
                        run_step_id: step,
                        repo_id: *repo,
                        before_hash: format!("fake:group-base:{repo}"),
                        after_hash: committed
                            .contains(&at)
                            .then(|| format!("fake:after:{key}:{at}")),
                    })
                    .collect(),
            }
        })
        .collect();
    (trees, parts)
}

/// MOD-139 M3 T1: unscripted, the fake's pre-merge merges every committed part of every repo
/// in plan order and reads the rest `NoCommits`; `head` is the repo's last merge, else its
/// base. The call is logged first, under the integrate step, with the parts it was handed.
#[tokio::test]
async fn the_fake_premerge_merges_by_default_and_logs_first() {
    use htui_core::model::PartMerge;

    let isolator = FakeIsolator::new();
    let scope = repos();
    let (trees, parts) = premerge_rows(&scope, &[("api", &[0, 1]), ("ui", &[0])]);
    let integrate = trees[0].run_step_id;

    let report = isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("unscripted, the fake never refuses");
    assert_eq!(report.repos.len(), 2, "one entry per tree row");
    let first = &report.repos[0];
    assert_eq!(first.repo_id, scope[0]);
    assert_eq!(
        first.name,
        scope[0].to_string(),
        "the fake names a repo by its id"
    );
    let merges: Vec<_> = first
        .parts
        .iter()
        .map(|part| match &part.merge {
            PartMerge::Merged { commit } => commit.clone(),
            other => panic!("both parts committed in the first repo: {other:?}"),
        })
        .collect();
    assert_eq!(
        first.parts.iter().map(|part| part.step).collect::<Vec<_>>(),
        vec![parts[0].step, parts[1].step],
        "plan order"
    );
    assert_eq!(first.parts[0].key, "api");
    assert_eq!(first.parts[0].tip.as_deref(), Some("fake:after:api:0"));
    assert!(merges[0].starts_with(&format!("fake:merge:{}:", parts[0].step)));
    assert_eq!(first.head, merges[1], "head is the repo's last merge");

    let second = &report.repos[1];
    assert!(matches!(second.parts[0].merge, PartMerge::Merged { .. }));
    assert_eq!(second.parts[1].merge, PartMerge::NoCommits);
    assert_eq!(second.parts[1].tip, None);
    let PartMerge::Merged { commit } = &second.parts[0].merge else {
        unreachable!()
    };
    assert_eq!(&second.head, commit);

    let (none, none_parts) = premerge_rows(&scope[..1], &[("api", &[])]);
    let report = isolator
        .premerge(integrate, &none, &none_parts)
        .await
        .expect("unscripted");
    assert_eq!(
        report.repos[0].head, none[0].base_ref,
        "a repo with nothing merged keeps its base as head"
    );

    assert_eq!(
        isolator.call_log(),
        vec![
            IsolatorCall::Premerge(integrate),
            IsolatorCall::Premerge(integrate)
        ]
    );
    assert_eq!(
        isolator.premerge_requests(),
        vec![
            (integrate, vec![parts[0].step, parts[1].step]),
            (integrate, vec![none_parts[0].step]),
        ]
    );
    assert_eq!(
        isolator
            .premerge(integrate, &[], &parts)
            .await
            .expect("a repo-less run"),
        htui_core::model::PremergeReport::default(),
        "no tree, no repo entry (blueprint P-10)"
    );
}

/// MOD-139 M3 T1 (blueprint P-15): a conflict scripted by part key stops every repo at that
/// part and marks the later ones `NotAttempted`; the script is FIFO and answers once.
#[tokio::test]
async fn a_scripted_premerge_conflict_stops_the_repo() {
    use htui_core::model::PartMerge;

    let isolator = FakeIsolator::new();
    let scope = repos();
    let (trees, parts) =
        premerge_rows(&scope, &[("api", &[0, 1]), ("ui", &[0, 1]), ("docs", &[0])]);
    let integrate = trees[0].run_step_id;

    isolator.conflict_premerge("ui", &["src/ui/a.rs"]);
    let report = isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("a conflict is not an error");
    for repo in &report.repos {
        let PartMerge::Merged { commit } = &repo.parts[0].merge else {
            panic!("the part before the conflict merges: {:?}", repo.parts[0]);
        };
        assert_eq!(
            repo.parts[1].merge,
            PartMerge::Conflicted {
                paths: vec!["src/ui/a.rs".to_owned()]
            }
        );
        assert_eq!(&repo.head, commit, "head stays at the last merge");
    }
    assert_eq!(
        report.repos[0].parts[2].merge,
        PartMerge::NotAttempted,
        "a later part that committed in the stopped repo is not attempted"
    );
    assert_eq!(
        report.repos[1].parts[2].merge,
        PartMerge::NoCommits,
        "a later part with no commits in the stopped repo reads `NoCommits`, as GixIsolator \
             answers"
    );
    assert_eq!(report.repos[1].parts[2].tip, None);

    let report = isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("unscripted again");
    assert!(
        report.repos[0]
            .parts
            .iter()
            .all(|part| matches!(part.merge, PartMerge::Merged { .. })),
        "the script answered once"
    );
}

/// MOD-139 M3 T1: the fake reads a part's tip as GixIsolator's `committed_tip` does (an
/// `after_hash` equal to its `before_hash` committed nothing), so its report shapes are ones
/// the real isolator produces.
#[tokio::test]
async fn the_fake_premerge_reads_an_unmoved_tip_as_no_commits() {
    use htui_core::model::PartMerge;

    let isolator = FakeIsolator::new();
    let scope = repos();
    let (trees, mut parts) = premerge_rows(&scope[..1], &[("api", &[0]), ("ui", &[0])]);
    let integrate = trees[0].run_step_id;
    let unmoved = &mut parts[1].commits[0];
    unmoved.after_hash = Some(unmoved.before_hash.clone());

    let report = isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("unscripted");
    let repo = &report.repos[0];
    assert!(matches!(repo.parts[0].merge, PartMerge::Merged { .. }));
    assert_eq!(
        repo.parts[1].merge,
        PartMerge::NoCommits,
        "`after_hash == before_hash` committed nothing"
    );
    assert_eq!(repo.parts[1].tip, None);
}

/// MOD-139 M3 T1: a refused pre-merge is an error, and the call is still logged.
#[tokio::test]
async fn a_refused_premerge_is_an_error() {
    let isolator = FakeIsolator::new();
    let (trees, parts) = premerge_rows(&repos(), &[("api", &[0])]);
    let integrate = trees[0].run_step_id;

    isolator.refuse_premerge("x");
    let err = isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect_err("scripted");
    assert!(
        matches!(&err, IsolateError::Refused(reason) if reason == "x"),
        "{err:?}"
    );
    assert_eq!(isolator.call_log(), vec![IsolatorCall::Premerge(integrate)]);
    isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("the refusal answered once");
}

/// MOD-139 M3 T1 (blueprint P-15): `unmerged` answers nothing unscripted, and a script by part
/// key answers those parts' steps in plan order, an unknown key ignored, once.
#[tokio::test]
async fn the_fake_unmerged_is_scripted_by_key_and_empty_by_default() {
    let isolator = FakeIsolator::new();
    let (trees, parts) = premerge_rows(&repos(), &[("api", &[0]), ("ui", &[0]), ("docs", &[0])]);
    let integrate = trees[0].run_step_id;
    let heads: Vec<_> = Vec::new();

    assert_eq!(
        isolator
            .unmerged(integrate, &trees, &heads, &parts)
            .await
            .expect("unscripted"),
        Vec::<StepId>::new()
    );
    isolator.script_unmerged(&["docs", "nope", "api"]);
    assert_eq!(
        isolator
            .unmerged(integrate, &trees, &heads, &parts)
            .await
            .expect("scripted"),
        vec![parts[0].step, parts[2].step],
        "plan order, the unknown key ignored"
    );
    assert!(
        isolator
            .unmerged(integrate, &trees, &heads, &parts)
            .await
            .expect("consumed")
            .is_empty()
    );
    assert_eq!(
        isolator.call_log(),
        vec![IsolatorCall::Unmerged(integrate); 3],
        "logged under the integrate step"
    );
    let handed = vec![parts[0].step, parts[1].step, parts[2].step];
    assert_eq!(
        isolator.unmerged_requests(),
        vec![(integrate, handed.clone()); 3]
    );
}

/// MOD-139 M3 T1: the `n`-th `premerge` and the `n`-th `reset` each log, signal and never
/// return; the calls before them answer as usual.
#[tokio::test]
async fn premerge_and_reset_stalls_never_return() {
    let isolator = FakeIsolator::new();
    let (trees, parts) = premerge_rows(&repos(), &[("api", &[0])]);
    let integrate = trees[0].run_step_id;
    let wait = std::time::Duration::from_millis(50);

    let premerge = isolator.stall_nth_premerge(1);
    let reset = isolator.stall_nth_reset(2);

    let stalled = tokio::time::timeout(wait, isolator.premerge(integrate, &trees, &parts));
    let (elapsed, ()) = tokio::join!(stalled, premerge.notified());
    assert!(elapsed.is_err(), "the first premerge never answers");
    isolator
        .premerge(integrate, &trees, &parts)
        .await
        .expect("the stall was one-shot");

    isolator
        .reset(integrate, &trees)
        .await
        .expect("the first reset answers");
    let stalled = tokio::time::timeout(wait, isolator.reset(integrate, &trees));
    let (elapsed, ()) = tokio::join!(stalled, reset.notified());
    assert!(elapsed.is_err(), "the second reset never answers");
    assert_eq!(isolator.resets(), 2, "the stalled reset was counted");
    assert_eq!(
        isolator.call_log(),
        vec![
            IsolatorCall::Premerge(integrate),
            IsolatorCall::Premerge(integrate),
            IsolatorCall::Reset(integrate),
            IsolatorCall::Reset(integrate),
        ],
        "each stalled call was logged first"
    );
}

/// Whether a `shared_serialized` prepare of `run` is admitted within `wait` (and its guard
/// then given back).
async fn fake_isolator_admits(
    isolator: &FakeIsolator,
    run: htui_core::model::RunId,
    wait_ms: u64,
) -> bool {
    let admitted = tokio::time::timeout(
        std::time::Duration::from_millis(wait_ms),
        isolator.prepare(
            run,
            StepId::new(),
            &repos(),
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .is_ok();
    isolator.release(run).await.expect("release answers");
    admitted
}

/// MOD-125 M3 D5a: the fake's `reacquire` logs and counts itself, retakes the serial lock for
/// a `shared_serialized` row (without waiting on a guard the step still holds) and keeps it to
/// the step's `capture`; rows in no shared mode take nothing.
#[tokio::test]
async fn fake_isolate_reacquire_retakes_a_shared_guard_until_capture() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(
            ids::RUN_1,
            step,
            &repos(),
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("the step prepares");
    let rows = prepared
        .trees
        .iter()
        .map(|prepared| prepared.tree.clone())
        .collect::<Vec<_>>();
    isolator.release(ids::RUN_1).await.expect("release answers");
    assert!(fake_isolator_admits(&isolator, ids::RUN_2, 5_000).await);

    isolator
        .reacquire(ids::RUN_1, step, &rows)
        .await
        .expect("the fake reacquires");
    isolator
        .reacquire(ids::RUN_1, step, &rows)
        .await
        .expect("a second reacquire does not wait on its own guard");
    assert_eq!(isolator.reacquires(), 2);
    assert!(
        !fake_isolator_admits(&isolator, ids::RUN_2, 50).await,
        "the reacquired guard is held"
    );
    let log = isolator.call_log();
    let reacquires = log
        .iter()
        .filter(|call| matches!(call, IsolatorCall::Reacquire(_)))
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(reacquires, vec![IsolatorCall::Reacquire(step); 2]);
    let released = log
        .iter()
        .position(|call| *call == IsolatorCall::Release(ids::RUN_1))
        .expect("the stop's release is logged");
    let reacquired = log
        .iter()
        .position(|call| *call == IsolatorCall::Reacquire(step))
        .expect("the reacquire is logged");
    assert!(released < reacquired, "{log:?}");

    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    assert!(
        fake_isolator_admits(&isolator, ids::RUN_2, 5_000).await,
        "capture released the reacquired guard"
    );

    let local = StepId::new();
    let local_rows = rows
        .iter()
        .map(|row| htui_core::model::RunStepTree {
            run_step_id: local,
            mode: Isolation::Local,
            ..row.clone()
        })
        .collect::<Vec<_>>();
    isolator
        .reacquire(ids::RUN_1, local, &local_rows)
        .await
        .expect("a local row reacquires");
    assert!(
        fake_isolator_admits(&isolator, ids::RUN_2, 5_000).await,
        "a local row takes no guard"
    );
}

/// MOD-125 M3 D5a: `refuse_reacquire` queues the next `reacquire`'s refusal, which is
/// answered verbatim with no guard held afterwards.
#[tokio::test]
async fn fake_isolate_refuse_reacquire_answers_the_reason_and_holds_nothing() {
    let isolator = FakeIsolator::new();
    let step = StepId::new();
    let prepared = isolator
        .prepare(
            ids::RUN_1,
            step,
            &repos(),
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("the step prepares");
    let rows = prepared
        .trees
        .iter()
        .map(|prepared| prepared.tree.clone())
        .collect::<Vec<_>>();
    let reason = "moved_while_stopped: /x at a, base_ref b";
    isolator.refuse_reacquire(reason);

    let err = isolator
        .reacquire(ids::RUN_1, step, &rows)
        .await
        .expect_err("the scripted refusal answers");
    assert!(
        matches!(&err, IsolateError::Refused(refused) if refused == reason),
        "{err}"
    );
    assert_eq!(isolator.reacquires(), 1);
    assert!(
        fake_isolator_admits(&isolator, ids::RUN_2, 5_000).await,
        "a refused reacquire holds nothing, the prepare's guard included"
    );
    isolator
        .reacquire(ids::RUN_1, step, &rows)
        .await
        .expect("the queue held one refusal");
}

/// D99 over F-I's re-key: `release(run)` drops the guard a step of that run holds, and only
/// that run's, so a second run's shared `prepare` is admitted.
#[tokio::test]
async fn the_fake_release_frees_its_serial_lock() {
    let isolator = std::sync::Arc::new(FakeIsolator::new());
    let scope = repos();
    isolator
        .prepare(
            ids::RUN_1,
            StepId::new(),
            &scope,
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("the first run's step prepares");

    let mut waiting = {
        let isolator = std::sync::Arc::clone(&isolator);
        let scope = scope.clone();
        tokio::spawn(async move {
            isolator
                .prepare(
                    ids::RUN_2,
                    StepId::new(),
                    &scope,
                    Isolation::SharedSerialized,
                    None,
                )
                .await
                .map(|prepared| prepared.trees.len())
        })
    };
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut waiting)
            .await
            .is_err(),
        "the second run waits on the serial lock"
    );
    assert_eq!(isolator.releases(), 0);

    isolator
        .release(ids::RUN_2)
        .await
        .expect("releasing a run that holds nothing answers");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut waiting)
            .await
            .is_err(),
        "another run's release frees nothing"
    );

    isolator.release(ids::RUN_1).await.expect("release answers");
    let admitted = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the released lock admits the second run")
        .expect("the task did not panic")
        .expect("the second run prepares");
    assert_eq!(admitted, 2);
    assert_eq!(isolator.releases(), 2, "every call is counted");
}

/// MOD-127 M2 D5: the eighth read delegates the same way, so a server attached at the
/// project level reaches the source's answer, and a global server the project switches `off`
/// is returned inactive instead of recursing or vanishing.
#[tokio::test]
async fn the_store_answers_bound_mcp_servers_without_recursing() {
    use htui_core::model::{
        Activation, Attachment, BindingChange, BindingKey, McpServerId, McpTransport, NewMcpServer,
    };
    use htui_core::store::WriteStore as _;

    let store = MemStore::demo();
    let scope = ResolveScope::project(ids::PROJECT_HTUI, None);
    assert!(
        GraphSource::bound_mcp_servers(&store, scope)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "the demo fixture binds no server"
    );
    let server = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "docs".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-docs".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("create a server");
    store
        .set_skill_binding(
            BindingKey::project(server.id, ids::PROJECT_HTUI),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 0,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("attach it to the project");
    let bound = GraphSource::bound_mcp_servers(&store, scope)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(
        bound
            .iter()
            .map(|row| (row.server.id, row.active))
            .collect::<Vec<_>>(),
        [(server.id, true)],
        "the project's attachment resolves through the source"
    );

    // A server attached globally and switched `off` by the project is returned inactive: not
    // dropped, and not answered by recursing into the source again.
    let web = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "web".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "mcp-web".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("create a second server");
    for (key, activation) in [
        (BindingKey::global(web.id), Activation::Always),
        (
            BindingKey::project(web.id, ids::PROJECT_HTUI),
            Activation::Off,
        ),
    ] {
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(Attachment {
                    pinned_version: None,
                    position: 0,
                    activation,
                    globs: Vec::new(),
                    languages: Vec::new(),
                }),
            )
            .await
            .expect("the attachment is legal");
    }
    let mut bound: Vec<_> = GraphSource::bound_mcp_servers(&store, scope)
        .await
        .expect("MemStore never fails a read")
        .iter()
        .map(|row| (row.server.id, row.active))
        .collect();
    bound.sort_by_key(|(id, _)| id.to_string());
    let mut expected = vec![(server.id, true), (web.id, false)];
    expected.sort_by_key(|(id, _)| id.to_string());
    assert_eq!(bound, expected, "the `off` attachment is listed, inactive");
}

/// `impl GraphSource for MemStore` delegates to the seven inherent reads of the same names.
///
/// Method resolution prefers an inherent candidate over a trait one, so the bodies are
/// delegation — but "prefers" is the kind of rule that is worth a test rather than a comment,
/// because getting it wrong is an infinite recursion and not a compile error. MOD-7 milestone
/// 3 D75: the seventh read.
#[tokio::test]
async fn the_store_answers_the_source_without_recursing() {
    let store = MemStore::demo();
    let resolved = GraphSource::resolve_graph(&store, ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .expect("FEAT-1 resolves to the `feature` graph");
    assert_eq!(resolved.phases.len(), 4);

    assert!(
        GraphSource::phase_agents(&store, resolved.phases[0].phase.id)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "the fixture seeds no `phase_agent` row (blueprint H-3)"
    );
    assert!(
        GraphSource::prompt_template(&store, ids::PROJECT_HTUI, "prd", None)
            .await
            .expect("MemStore never fails a read")
            .is_some()
    );
    let agent = GraphSource::agent(&store, ids::AGENT_CLAUDE)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture seeds `claude`");
    assert_eq!(agent.name, "claude");
    assert_eq!(
        (agent.default_model, agent.models),
        (None, Vec::new()),
        "which is exactly why the fake has to name a model itself"
    );
    assert!(
        GraphSource::agent_boxes(&store, ids::BOX)
            .await
            .expect("MemStore never fails a read")
            .is_empty(),
        "the demo fixture seeds no `agent_box` row, so rung 3 finds nothing on it (plan D62)"
    );
    // MOD-9 D44, D66: the sixth read.
    let skills = GraphSource::bound_skills(
        &store,
        ResolveScope::project(ids::PROJECT_HTUI, Some(ids::PHASE_HTUI_IMPLEMENT)),
    )
    .await
    .expect("MemStore never fails a read");
    assert_eq!(
        skills,
        store
            .bound_skills(ResolveScope::project(
                ids::PROJECT_HTUI,
                Some(ids::PHASE_HTUI_IMPLEMENT)
            ))
            .await
            .expect("MemStore never fails a read"),
        "the trait answers what the inherent read answers"
    );
    assert_eq!(
        skills.len(),
        2,
        "`tests` from the project and `rust-style` from the phase, each once"
    );

    // MOD-7 milestone 3 D75: the seventh read.
    use htui_core::model::{ItemId, NewItem};
    use htui_core::store::WriteStore as _;
    let needs_cuda = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "needs a GPU toolchain".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    let missing = GraphSource::missing_tags(&store, needs_cuda, ids::BOX)
        .await
        .expect("MemStore never fails a read of a known item and box");
    assert_eq!(missing, vec!["cuda".to_owned()]);
    assert_eq!(
        missing,
        store
            .missing_tags(needs_cuda, ids::BOX)
            .await
            .expect("MemStore never fails a read of a known item and box"),
        "the trait answers what the inherent read answers"
    );
    assert!(
        GraphSource::missing_tags(&store, ids::HTUI_FEAT_3, ids::BOX)
            .await
            .expect("MemStore never fails a read of a known item and box")
            .is_empty(),
        "FEAT-3 requires `rust`, which the demo box probed"
    );
}

/// Plan D20's whole content: with the stand-in, the seeded `feature` graph resolves; the
/// project's `token_budget` reaches the snapshot; and every phase names a model, which
/// `SnapshotCandidate` requires and the `claude` row cannot supply.
#[tokio::test]
async fn the_stand_in_is_what_makes_the_demo_graph_resolve() {
    let store = MemStore::demo();
    let resolved = resolve_feat(&store, &FakeGraphSource::new(&store))
        .await
        .expect("the stand-in supplies rung 1");

    assert_eq!(
        resolved
            .snapshot
            .phases
            .iter()
            .map(|phase| phase.name.as_str())
            .collect::<Vec<_>>(),
        ["prd", "plan", "implement", "review"]
    );
    for phase in &resolved.snapshot.phases {
        assert_eq!(
            phase.candidates,
            vec![SnapshotCandidate {
                agent_id: ids::AGENT_CLAUDE,
                agent_name: "claude".to_owned(),
                model: "sonnet".to_owned(),
            }],
            "`{}` resolves to the stand-in",
            phase.name
        );
        assert_eq!(
            phase.token_budget,
            Some(120_000),
            "the demo project's settings carry it"
        );
    }
    assert!(resolved.snapshot.topology.starts_with("sha256:"));
}

/// The map is keyed by phase *name*, and the `PhaseId -> name` index it needs is built by
/// `resolve_graph` on the way past: registering `prd` must move `prd` and nothing else.
#[tokio::test]
async fn candidates_are_registered_by_phase_name() {
    let store = MemStore::demo();
    let source =
        FakeGraphSource::new(&store).with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "x")]);
    let resolved = resolve_feat(&store, &source)
        .await
        .expect("every other phase keeps the stand-in");

    assert_eq!(
        resolved.snapshot.phases[0].candidates[0].agent_id,
        ids::AGENT_CLAUDE_CLI
    );
    assert_eq!(
        resolved.snapshot.phases[0].candidates[0].agent_name,
        "claude-cli"
    );
    assert_eq!(resolved.snapshot.phases[0].candidates[0].model, "x");
    for phase in &resolved.snapshot.phases[1..] {
        assert_eq!(phase.candidates[0].agent_id, ids::AGENT_CLAUDE);
    }
}

/// ANA-2 §4.1 rung 4 (`docs/ANA-2.md:288`): no `phase_agent`, no project default, no guess.
/// A named refusal, never a silent empty walk.
#[tokio::test]
async fn a_phase_with_no_candidate_is_refused_by_name() {
    let store = MemStore::demo();
    let source = FakeGraphSource::new(&store).without_candidates("implement");
    let refused = resolve_feat(&store, &source)
        .await
        .expect_err("rung 4 is a refusal");
    assert!(
        matches!(&refused, ResolveError::NoCandidate { phase } if phase == "implement"),
        "{refused}"
    );
}

/// ANA-5's grammar is three lines at the very start of the body, no other keys
/// (`docs/ANA-5.md:1327-1331`), and it is this constructor that has to produce them.
#[test]
fn a_scripted_review_opens_with_ana5s_front_matter() {
    let step = ScriptedStep::review("request-changes", "no tests");
    let body = step.output.expect("a review always writes a document");
    assert_eq!(body, "---\nverdict: request-changes\n---\nno tests");
    assert_eq!(
        body.lines().take(3).collect::<Vec<_>>(),
        ["---", "verdict: request-changes", "---"]
    );

    assert!(ScriptedStep::done_without_output().output.is_none());
    assert_eq!(
        ScriptedStep::done_with_output("prd v1").output.as_deref(),
        Some("prd v1")
    );
    assert_eq!(
        ScriptedStep::failing(StopReason::Refusal)
            .script
            .turns
            .len(),
        1
    );
    assert_eq!(
        ScriptedStep::erroring("boom", "nope").script.turns[0]
            .events
            .len(),
        1,
        "an error and no `done`: the pull past the end is the driver error settle wants"
    );
}

/// One driver per session is `FakeDriver`'s rule, and the script is chosen by
/// `(phase, attempt)` so the review loop's second attempt can differ from its first.
#[test]
fn the_orchestrator_scripts_by_phase_and_attempt() {
    let orch = FakeOrchestrator::demo();
    orch.script("implement", 2, ScriptedStep::done_without_output());

    assert_eq!(
        orch.script_for("implement", 1).output.as_deref(),
        Some("scripted output"),
        "an unscripted attempt plays the default"
    );
    assert!(orch.script_for("implement", 2).output.is_none());

    assert_eq!(orch.driver_for("implement", 1).name(), "fake");
    assert!(orch.caps().permission_requests);
    let cli = FakeOrchestrator::demo().with_caps(DriverCaps {
        permission_requests: false,
        edit_proposals: false,
        ..FakeDriver::full_caps()
    });
    assert!(!cli.driver_for("prd", 1).caps().edit_proposals);
}

/// Plan D68: one session is scripted by its whole key, and every key without a script of its
/// own falls back to its `(phase, attempt)`'s, then to the default.
#[test]
fn the_orchestrator_scripts_by_session_key_with_the_attempt_fallback() {
    let orch = FakeOrchestrator::demo();
    orch.script("research", 1, ScriptedStep::done_with_output("group"));
    orch.script_candidate(
        "research",
        1,
        2,
        0,
        ScriptedStep::done_with_output("candidate 2"),
    );
    orch.script_candidate(
        "research:judge",
        1,
        -1,
        1,
        ScriptedStep::done_with_output("reversed"),
    );
    let key = |phase, fanout_index, call| SessionKey {
        phase,
        attempt: 1,
        fanout_index,
        call,
    };

    let output = |key: SessionKey<'_>| orch.script_for_key(&key).output;
    assert_eq!(
        output(key("research", 2, 0)).as_deref(),
        Some("candidate 2")
    );
    assert_eq!(
        output(key("research", 1, 0)).as_deref(),
        Some("group"),
        "an unscripted candidate plays its attempt's script"
    );
    assert_eq!(
        orch.script_for("research", 1).output.as_deref(),
        Some("group"),
        "`script_for` is index 0's key"
    );
    assert_eq!(
        output(key("research:judge", -1, 1)).as_deref(),
        Some("reversed")
    );
    assert_eq!(
        output(key("research:judge", -1, 0)).as_deref(),
        Some("scripted output"),
        "the forward call is a different session and plays the default"
    );
    assert_eq!(orch.driver_for_key(&key("research", 2, 0)).name(), "fake");
}

/// Plan D13: the harness is the document producer, the clock moves only here, and a step that
/// scripted no output writes nothing at all — which is the `missing_output` path.
#[tokio::test]
async fn after_done_writes_the_scripted_document_and_elapses_time() {
    let orch = FakeOrchestrator::demo();
    orch.script("prd", 1, ScriptedStep::done_with_output("prd v1"));
    orch.advance_after_done(TimeDelta::seconds(3));

    let step = prd_step();
    let phase = prd_phase(&orch.store).await;
    let document = orch
        .after_done(ids::HTUI_FEAT_1, &step, &phase, &SessionKey::of(&step))
        .await
        .expect("the store accepts the write")
        .expect("the step scripted an output");

    assert_eq!(document.kind, "prd");
    assert_eq!(document.body, "prd v1");
    assert_eq!(document.title, "prd (attempt 1)");
    assert_eq!(document.produced_by_step_id, Some(step.id));
    assert_eq!(document.created_by, orch.user());
    assert_eq!(orch.clock.now(), epoch() + TimeDelta::seconds(3));
    assert_eq!(document.created_at, orch.clock.now());

    let quiet = FakeOrchestrator::demo();
    quiet.script("prd", 1, ScriptedStep::done_without_output());
    assert!(
        quiet
            .after_done(ids::HTUI_FEAT_1, &step, &phase, &SessionKey::of(&step))
            .await
            .expect("the store is not asked")
            .is_none(),
        "no scripted body, no document (ANA-2 `:429-430`)"
    );
}

/// Blueprint A-2, F-O: a stalled session writes its document when asked, signals, and never
/// returns; the stall is one-shot and keyed like a script, and a restart does not carry it.
#[tokio::test]
async fn a_stalled_after_done_signals_and_never_returns() {
    use futures::FutureExt as _;

    let orch = FakeOrchestrator::demo();
    orch.script("prd", 1, ScriptedStep::done_with_output("prd v1"));
    let step = prd_step();
    let phase = prd_phase(&orch.store).await;
    let key = SessionKey::of(&step);

    let stalled = orch.stall_after_done("prd", 1, None, true);
    let restarted = orch.restarted();
    let mut call = Box::pin(orch.after_done(ids::HTUI_FEAT_1, &step, &phase, &key));
    assert!(
        call.as_mut().now_or_never().is_none(),
        "the call never answers"
    );
    stalled
        .notified()
        .now_or_never()
        .expect("the stall signalled first");
    drop(call);
    let written = orch
        .store
        .documents(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|head| head.produced_by_step_id == Some(step.id))
        .count();
    assert_eq!(
        written, 1,
        "`write_output` wrote the document before stalling"
    );

    let again = orch
        .after_done(ids::HTUI_FEAT_1, &step, &phase, &key)
        .now_or_never()
        .expect("a stall is one-shot")
        .expect("the store accepts the write");
    assert!(again.is_some());
    assert!(
        restarted
            .after_done(ids::HTUI_FEAT_1, &step, &phase, &key)
            .now_or_never()
            .is_some(),
        "a restart carries no stall (plan D118)"
    );

    let quiet = FakeOrchestrator::demo();
    let other = quiet.stall_after_done("prd", 1, Some((1, 0)), false);
    assert!(
        quiet
            .after_done(ids::HTUI_FEAT_1, &step, &phase, &key)
            .now_or_never()
            .is_some(),
        "index 0 is not the stalled `(1, 0)` session"
    );
    let candidate = SessionKey {
        fanout_index: 1,
        ..key
    };
    let mut call = Box::pin(quiet.after_done(ids::HTUI_FEAT_1, &step, &phase, &candidate));
    assert!(call.as_mut().now_or_never().is_none());
    other
        .notified()
        .now_or_never()
        .expect("the exact key stalled");
}

/// Blueprint F-A: the n-th reconcile records itself, signals, and never returns; the others
/// answer as before.
#[tokio::test]
async fn the_nth_reconcile_stalls_after_recording_itself() {
    use futures::FutureExt as _;

    let isolator = FakeIsolator::new();
    let stalled = isolator.stall_nth_reconcile(2);
    let (first, second, third) = (StepId::new(), StepId::new(), StepId::new());
    assert!(isolator.reconcile(first, &[], &[]).now_or_never().is_some());
    let siblings = [third];
    let mut call = isolator.reconcile(second, &[], &siblings);
    assert!(
        call.as_mut().now_or_never().is_none(),
        "the second never answers"
    );
    stalled
        .notified()
        .now_or_never()
        .expect("and signalled first");
    drop(call);
    assert!(isolator.reconcile(third, &[], &[]).now_or_never().is_some());
    assert_eq!(
        isolator.reconciles(),
        [
            (first, Vec::new()),
            (second, vec![third]),
            (third, Vec::new())
        ]
    );
}

/// MOD-138 M3 T4: two stalls are pending at once, each on its own call, and the call
/// between them answers.
#[tokio::test]
async fn two_reconcile_stalls_stall_their_own_calls() {
    use futures::FutureExt as _;

    let isolator = FakeIsolator::new();
    let (two, four) = (
        isolator.stall_nth_reconcile(2),
        isolator.stall_nth_reconcile(4),
    );
    let steps = [StepId::new(), StepId::new(), StepId::new(), StepId::new()];
    assert!(
        isolator
            .reconcile(steps[0], &[], &[])
            .now_or_never()
            .is_some()
    );
    let mut second = isolator.reconcile(steps[1], &[], &[]);
    assert!(
        second.as_mut().now_or_never().is_none(),
        "the second stalls"
    );
    assert!(
        isolator
            .reconcile(steps[2], &[], &[])
            .now_or_never()
            .is_some()
    );
    let mut fourth = isolator.reconcile(steps[3], &[], &[]);
    assert!(
        fourth.as_mut().now_or_never().is_none(),
        "the fourth stalls"
    );
    two.notified().now_or_never().expect("the second signalled");
    four.notified()
        .now_or_never()
        .expect("the fourth signalled");
    drop((second, fourth));
    assert_eq!(isolator.reconciles().len(), 4);
}

/// MOD-138 M3 T3 (F14): with `interleave_reconciles` two landings are in progress at once
/// and the high-water mark says so; without it each answers at its first poll. The call log
/// records both, and a stalled call dropped still closes its count.
#[tokio::test]
async fn interleaved_reconciles_overlap_and_are_counted() {
    use futures::FutureExt as _;

    let isolator = FakeIsolator::new();
    let (first, second) = (StepId::new(), StepId::new());
    assert!(isolator.reconcile(first, &[], &[]).now_or_never().is_some());
    assert_eq!(isolator.reconcile_high_water(), 1);
    isolator.interleave_reconciles();
    let mut one = isolator.reconcile(first, &[], &[]);
    let mut two = isolator.reconcile(second, &[], &[]);
    assert!(one.as_mut().now_or_never().is_none(), "it yields once");
    assert!(two.as_mut().now_or_never().is_none());
    assert_eq!(isolator.reconcile_high_water(), 2);
    drop((one, two));
    assert_eq!(
        isolator.call_log(),
        [
            IsolatorCall::Reconcile(first),
            IsolatorCall::Reconcile(first),
            IsolatorCall::Reconcile(second),
        ]
    );
    assert_eq!(isolator.in_place_overlaps(), 0, "no tree is in place");
}

/// MOD-138 M3 T3: an in-place step's window opening beside another step's open window is an
/// overlap, in either order; two `worktree` windows are not.
#[tokio::test]
async fn an_in_place_window_beside_another_is_an_overlap() {
    let isolator = FakeIsolator::new();
    let run = htui_core::model::RunId::new();
    let (a, b, c) = (StepId::new(), StepId::new(), StepId::new());
    for step in [a, b] {
        isolator
            .prepare(run, step, &[], Isolation::Worktree, None)
            .await
            .expect("the fake prepares");
    }
    assert_eq!(isolator.in_place_overlaps(), 0, "two worktree trees");
    isolator
        .prepare(run, c, &[], Isolation::Local, None)
        .await
        .expect("the fake prepares");
    assert_eq!(
        isolator.in_place_overlaps(),
        1,
        "an in-place tree beside them"
    );
    for step in [a, b, c] {
        isolator
            .capture(step, &[])
            .await
            .expect("the fake captures");
    }
    isolator
        .prepare(run, a, &[], Isolation::Local, None)
        .await
        .expect("the fake prepares");
    assert_eq!(isolator.in_place_overlaps(), 1, "alone, no overlap");
}

/// MOD-133 M3 D1, D3: `run_branches` is logged and answers its own synthetic tips; a plain
/// `reconcile` and a `reconcile_onto` both log `Reconcile`, and only the onto log tells them
/// apart.
#[tokio::test]
async fn run_branches_and_reconcile_onto_are_recorded() {
    use crate::isolate::{Isolator as _, RunBranches};

    let isolator = FakeIsolator::new();
    let (repo, run, step) = (RepoId::new(), htui_core::model::RunId::new(), StepId::new());
    let branches = BTreeMap::from([(repo, "htui/item/FEAT-3".to_owned())]);
    assert_eq!(
        isolator
            .run_branches(&branches)
            .await
            .expect("the fake ensures"),
        BTreeMap::from([(repo, format!("fake:run-branch:{repo}"))])
    );
    isolator
        .reconcile(step, &[], &[])
        .await
        .expect("the fake reconciles");
    isolator
        .reconcile_onto(
            step,
            &[],
            &[],
            Some(RunBranches {
                run,
                branches: &branches,
            }),
        )
        .await
        .expect("the fake reconciles onto the run branch");
    assert_eq!(
        isolator.call_log(),
        [
            IsolatorCall::RunBranches,
            IsolatorCall::Reconcile(step),
            IsolatorCall::Reconcile(step)
        ]
    );
    assert_eq!(
        isolator.reconcile_onto_log(),
        [
            super::ReconcileOnto {
                winner: step,
                onto: None
            },
            super::ReconcileOnto {
                winner: step,
                onto: Some((run, branches.clone()))
            },
        ]
    );
}

/// A binding for `target`, as `target_binding` would read it, with no box.
fn binding_for(target: htui_core::model::TargetId) -> htui_core::model::TargetBinding {
    htui_core::model::TargetBinding {
        target: htui_core::model::Target {
            id: target,
            name: "fake".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: serde_json::json!({}),
            box_id: None,
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: epoch(),
            updated_at: epoch(),
        },
        bound: None,
        host: None,
    }
}

/// The run every request of these unit tests is for.
fn req_run() -> htui_core::model::RunId {
    htui_core::model::RunId::from_uuid(uuid::Uuid::from_u128(0x44))
}

fn prepare_req(repo: RepoId) -> crate::target::ops::PrepareRepo {
    crate::target::ops::PrepareRepo {
        run: req_run(),
        repo,
        base_branch: "main".to_owned(),
        remote_url: None,
        target_dir: format!("htui-runs/run/{repo}"),
        run_branch: "htui/run/run".to_owned(),
    }
}

fn collect_req(repo: RepoId) -> crate::target::ops::CollectRepo {
    crate::target::ops::CollectRepo {
        run: req_run(),
        repo,
        target_dir: format!("htui-runs/run/{repo}"),
        run_branch: "htui/run/run".to_owned(),
        base: super::FakeTargets::base_of(repo),
        local_branch: "htui/item/one".to_owned(),
        extra_confirm_paths: Vec::new(),
        consent: None,
    }
}

/// MOD-44 P28: the fake is on this box unless a case gives it a place.
#[tokio::test]
async fn fake_targets_place_is_none_unless_given_one() {
    use std::sync::Arc;

    use crate::target::ops::{NoSnapshots, TargetOps as _};

    let binding = binding_for(htui_core::model::TargetId::new());
    let run = htui_core::model::RunId::new();
    let targets = super::FakeTargets::new();
    assert!(matches!(targets.place(&binding, run, &[]).await, Ok(None)));
    let place = super::RunPlace {
        isolator: Arc::new(FakeIsolator::new()),
        verifier: Arc::new(super::FakeVerifier::new()),
        snapshots: Arc::new(NoSnapshots),
        session: None,
    };
    let targets = targets.with_place(place.clone());
    let given = targets
        .place(&binding, run, &[])
        .await
        .expect("the fake answers")
        .expect("the given place");
    assert!(Arc::ptr_eq(&given.isolator, &place.isolator));
    assert!(targets.calls().is_empty(), "a place is no target call");
}

/// MOD-132 M2 P3: unscripted, a prepare seeds at the repo's fixed base and a collect creates
/// the local branch at its fixed tip; every call is logged with its target and request.
#[tokio::test]
async fn fake_targets_unscripted_answer_the_happy_path_and_log_every_call() {
    use crate::target::collect::CollectOutcome;
    use crate::target::ops::TargetOps as _;
    use crate::target::seed::Seeded;

    let targets = super::FakeTargets::new();
    let target = htui_core::model::TargetId::new();
    let binding = binding_for(target);
    let repo = RepoId::new();
    let base = super::FakeTargets::base_of(repo);
    let tip = super::FakeTargets::tip_of(repo);
    for hash in [&base, &tip] {
        assert_eq!(hash.len(), 40, "{hash}");
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{hash}");
    }
    assert_ne!(base, tip);
    assert_ne!(base, super::FakeTargets::base_of(RepoId::new()));

    assert_eq!(
        targets
            .prepare(&binding, &prepare_req(repo))
            .await
            .expect("an unscripted prepare seeds"),
        Seeded {
            base: base.clone(),
            reused: false,
        }
    );
    assert_eq!(
        targets
            .collect(&binding, &collect_req(repo))
            .await
            .expect("an unscripted collect creates"),
        CollectOutcome::Created { tip: tip.clone() }
    );
    assert_eq!(
        targets.calls(),
        [
            super::TargetCall::Prepare {
                target,
                req: prepare_req(repo),
            },
            super::TargetCall::Collect {
                target,
                req: collect_req(repo),
            },
        ]
    );
    assert_eq!(
        targets.clone_path(&binding, "htui-runs/a/b"),
        std::path::PathBuf::from(format!("/fake/targets/{target}/htui-runs/a/b"))
    );
}

/// MOD-44 P10: lifecycle calls are logged apart from `calls`, an open with the number of
/// calls before it; an opened or held run is held until released.
#[tokio::test]
async fn fake_targets_log_the_lifecycle_apart_and_hold_opened_runs() {
    use crate::target::ops::TargetOps as _;

    let targets = super::FakeTargets::new();
    let target = htui_core::model::TargetId::new();
    let binding = binding_for(target);
    let repo = RepoId::new();
    let run = req_run();
    let left = htui_core::model::RunId::new();

    targets
        .open(&binding, run)
        .await
        .expect("an unscripted open answers");
    targets
        .prepare(&binding, &prepare_req(repo))
        .await
        .expect("an unscripted prepare seeds");
    targets
        .open(&binding, run)
        .await
        .expect("open is idempotent");
    targets.hold(left);
    assert_eq!(targets.held().await, Ok(vec![run, left]));
    targets
        .release(run)
        .await
        .expect("an unscripted release answers");
    assert_eq!(targets.held().await, Ok(vec![left]));
    assert_eq!(
        targets.lifecycle(),
        [
            super::HostCall::Open {
                target,
                run,
                after_calls: 0,
            },
            super::HostCall::Open {
                target,
                run,
                after_calls: 1,
            },
            super::HostCall::Release { run },
        ]
    );
    assert_eq!(targets.released(), [run]);
    assert_eq!(
        targets.calls(),
        [super::TargetCall::Prepare {
            target,
            req: prepare_req(repo),
        }],
        "the lifecycle never reaches `calls`"
    );
}

/// MOD-44 P10: each scripted refusal answers the next call of its verb once; a refused
/// release keeps the run held, a refused open does not hold it.
#[tokio::test]
async fn fake_targets_lifecycle_refusals_are_one_shot() {
    use crate::target::ops::TargetOps as _;

    let targets = super::FakeTargets::new();
    let binding = binding_for(htui_core::model::TargetId::new());
    let run = req_run();

    targets.refuse_open("the container would not start");
    assert_eq!(
        targets.open(&binding, run).await,
        Err("the container would not start".to_owned())
    );
    assert_eq!(
        targets.held().await,
        Ok(Vec::new()),
        "a refused open holds nothing"
    );
    assert_eq!(targets.open(&binding, run).await, Ok(()));

    targets.refuse_release("docker is unreachable");
    assert_eq!(
        targets.release(run).await,
        Err("docker is unreachable".to_owned())
    );
    assert_eq!(
        targets.held().await,
        Ok(vec![run]),
        "a refused release keeps it"
    );

    targets.refuse_held("docker is unreachable");
    assert_eq!(
        targets.held().await,
        Err("docker is unreachable".to_owned())
    );
    assert_eq!(targets.release(run).await, Ok(()));
    assert_eq!(targets.held().await, Ok(Vec::new()));
    assert_eq!(targets.released(), [run, run]);
}

/// MOD-132 M2 P3: a prepare script holds for every call of its repo and no other; collects
/// answer their queue in order, then the default; a refusal's sentence is the reason.
#[tokio::test]
async fn fake_targets_answer_each_repo_from_its_script() {
    use crate::target::collect::CollectOutcome;
    use crate::target::ops::TargetOps as _;
    use crate::target::seed::Seeded;

    let targets = super::FakeTargets::new();
    let binding = binding_for(htui_core::model::TargetId::new());
    let (refused, reused, plain) = (RepoId::new(), RepoId::new(), RepoId::new());
    targets.refuse_prepare(refused, "the target is gone");
    let seeded = Seeded {
        base: "a".repeat(40),
        reused: true,
    };
    targets.script_prepare(reused, seeded.clone());

    for _ in 0..2 {
        let refusal = targets
            .prepare(&binding, &prepare_req(refused))
            .await
            .expect_err("scripted to refuse");
        assert_eq!(refusal.to_string(), "the target is gone");
        assert_eq!(
            targets
                .prepare(&binding, &prepare_req(reused))
                .await
                .expect("scripted"),
            seeded
        );
    }
    assert_eq!(
        targets
            .prepare(&binding, &prepare_req(plain))
            .await
            .expect("unscripted")
            .base,
        super::FakeTargets::base_of(plain)
    );

    let needs = CollectOutcome::NeedsConsent {
        tip: "b".repeat(40),
        rewritten_from: None,
        local_tip: None,
        config_paths: vec![".claude/settings.json".to_owned()],
    };
    targets.script_collect(plain, needs.clone());
    targets.refuse_collect(plain, "unreachable now");
    targets.script_collect(plain, CollectOutcome::Nothing);
    assert_eq!(
        targets
            .collect(&binding, &collect_req(plain))
            .await
            .expect("first"),
        needs
    );
    assert_eq!(
        targets
            .collect(&binding, &collect_req(plain))
            .await
            .expect_err("second")
            .to_string(),
        "unreachable now"
    );
    assert_eq!(
        targets
            .collect(&binding, &collect_req(plain))
            .await
            .expect("third"),
        CollectOutcome::Nothing
    );
    assert_eq!(
        targets
            .collect(&binding, &collect_req(plain))
            .await
            .expect("the queue is spent"),
        CollectOutcome::Created {
            tip: super::FakeTargets::tip_of(plain)
        }
    );
    assert_eq!(
        targets
            .collect(&binding, &collect_req(reused))
            .await
            .expect("no queue for this repo"),
        CollectOutcome::Created {
            tip: super::FakeTargets::tip_of(reused)
        }
    );
    assert_eq!(targets.calls().len(), 10);
}

/// MOD-132 M2 P2: `fake_parts` lends no target operations until `driven` seeds a target; the
/// pair is seeded once, and a restarted process keeps it and the same targets.
#[tokio::test]
async fn fake_driven_seeds_a_child_box_target_once_and_lends_the_fake_targets() {
    let orch = FakeOrchestrator::demo();
    assert!(orch.target_ops().is_none(), "production's value");

    let (child, target) = orch.driven().await;
    assert!(orch.target_ops().is_some());
    assert_eq!(orch.driven().await, (child, target), "seeded once");

    let binding = htui_core::store::WorkerStore::target_binding(&orch.store, target)
        .await
        .expect("MemStore never fails a read")
        .expect("the target is there");
    assert_eq!(binding.target.kind, htui_core::model::TargetKind::Docker);
    assert_eq!(binding.target.box_id, Some(child));
    assert_eq!(
        binding.host.as_ref().map(|host| host.id),
        Some(ids::BOX),
        "the child runs on this box"
    );
    assert_eq!(
        htui_core::model::run_start_refusal(&binding, ids::BOX, htui_core::model::TargetKind::ALL),
        None,
        "the target is ready to drive from here"
    );
    assert_eq!(
        htui_core::model::run_start_refusal(&binding, ids::BOX, htui_core::model::RUNNABLE_KINDS)
            .is_none(),
        cfg!(target_os = "linux"),
        "MOD-44 P34: a Linux build runs it, no other build does"
    );

    let restarted = orch.restarted();
    assert!(restarted.target_ops().is_some());
    assert_eq!(restarted.driven().await, (child, target));
    assert!(std::sync::Arc::ptr_eq(&orch.targets, &restarted.targets));
}

/// MOD-132 M2 P2: `enqueue_driven` starts a run this box drives on the child box.
#[tokio::test]
async fn fake_enqueue_driven_starts_a_run_this_box_drives() {
    use htui_core::store::WriteStore as _;

    let orch = FakeOrchestrator::demo();
    // FEAT-3 is seeded with a live queued run; cancelling it frees the item.
    orch.store
        .finish_run(
            ids::RUN_2,
            htui_core::model::RunStatus::Cancelled,
            None,
            orch.clock.now(),
        )
        .await
        .expect("the seeded run is queued and cancellable");

    let run = orch
        .enqueue_driven(ids::HTUI_FEAT_3)
        .await
        .expect("the driven target is runnable in tests");
    let (child, target) = orch.driven().await;
    let row = orch
        .store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run");
    assert_eq!(row.target_box_id, child, "the work runs on the child");
    assert_eq!(row.executing_box_id, Some(ids::BOX), "this box drives it");
    assert_eq!(row.target_id, Some(target));
    assert!(row.is_driven(), "{row:?}");
}

/// MOD-44 M2 P24: the fake tool host answers no relay address until one is scripted, and
/// records every `relayed` while rewriting the spec as `McpHost` does.
#[test]
fn the_fake_tool_host_records_relayed_and_rewrites_the_spec() {
    use crate::tools::ToolHost as _;

    use super::{FAKE_ADDR_ENV, FAKE_TOKEN_ENV, FakeToolHost, RelayedCall};

    assert_eq!(FakeToolHost::default().relay_address(), Ok(None));
    let host = FakeToolHost::default().with_relay_address("/fake/htui-mcp/s");
    assert_eq!(
        host.relay_address(),
        Ok(Some("/fake/htui-mcp/s".to_owned()))
    );

    let lease = host
        .open(crate::tools::ToolScope {
            run_id: htui_core::model::RunId::new(),
            step_id: StepId::new(),
            project_id: ids::PROJECT_HTUI,
            workspace_id: None,
            item_id: None,
            box_id: ids::BOX,
            work_box_id: ids::BOX,
            user: ids::USER,
            fence: htui_core::store::StepFence::Unleased,
            output_kind: None,
            hostname: htui_core::prompt::render::HostnameLine::Omitted,
            command_queue: false,
            cwd: std::env::temp_dir(),
            extra_dirs: Vec::new(),
            transport: htui_core::model::Transport::Acp,
            toolbox_writes: false,
            coordinator: None,
        })
        .expect("a lease");
    let relayed = host.relayed(&lease.spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock");

    assert_eq!(relayed.command, "/opt/htui/bin/htui");
    assert_eq!(relayed.env[FAKE_ADDR_ENV], "/opt/htui/mcp.sock");
    assert_eq!(relayed.env[FAKE_TOKEN_ENV], lease.spec.env[FAKE_TOKEN_ENV]);
    assert_eq!(relayed.name, lease.spec.name);
    assert_eq!(
        host.relayed_calls(),
        [RelayedCall {
            server: "htui".to_owned(),
            binary: "/opt/htui/bin/htui".to_owned(),
            address: "/opt/htui/mcp.sock".to_owned(),
        }]
    );
}

/// MOD-44 P29a: the fake tool host records, per placed lease, whether a shell was given.
#[test]
fn the_fake_tool_host_records_whether_a_lease_was_placed() {
    use std::sync::Arc;

    use htui_agent::error::DriverError;

    use super::FakeToolHost;
    use crate::tools::ToolHost as _;
    use crate::verify::PlacedShell;

    #[derive(Debug)]
    struct Nowhere;

    impl htui_agent::placement::LaunchDecorator for Nowhere {
        fn describe(&self) -> String {
            "nowhere".to_owned()
        }

        fn wrap(
            &self,
            _: &htui_agent::launch::ResolvedLaunch,
            _: &std::path::Path,
            _: bool,
        ) -> htui_agent::Result<htui_agent::placement::Wrapped> {
            Err(DriverError::Spawn("nowhere".to_owned()))
        }
    }

    let scope = crate::tools::ToolScope {
        run_id: htui_core::model::RunId::new(),
        step_id: StepId::new(),
        project_id: ids::PROJECT_HTUI,
        workspace_id: None,
        item_id: None,
        box_id: ids::BOX,
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: htui_core::store::StepFence::Unleased,
        output_kind: None,
        hostname: htui_core::prompt::render::HostnameLine::Omitted,
        command_queue: true,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: htui_core::model::Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
    };
    let host = FakeToolHost::default();
    let _local = host.open_placed(scope.clone(), None).expect("a lease");
    let _placed = host
        .open_placed(
            scope.clone(),
            Some(Arc::new(PlacedShell::new(Arc::new(Nowhere)))),
        )
        .expect("a lease");
    let _plain = host.open(scope).expect("a lease");
    assert_eq!(host.placed_shells(), [false, true]);
    assert_eq!(host.opened().len(), 3);
}
