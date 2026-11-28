//! The `env_files` topic of `gix_isolator`.

use super::*;

/// MOD-145 P15: a repo-less run under `worktree` or `copy` needs no `git`: no tree is made, so
/// no `git` child is ever spawned, and the session still gets its directory. A git scope keeps
/// D40's refusal (`worktree_prepare_is_refused_without_git`).
#[tokio::test]
async fn an_empty_scope_prepares_its_session_dir_under_worktree_and_copy_without_git() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let isolator = GixIsolator::with_git(
        IsolatorConfig {
            repos: BTreeMap::new(),
            scratch_root: dir.path().join("trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: htui_core::model::BoxId::new(),
        },
        Err(htui_orch::isolate::git::not_on_path()),
    )
    .expect("the config validates");
    for isolation in [Isolation::Worktree, Isolation::Copy] {
        let (run, step) = (RunId::new(), StepId::new());
        let prepared = isolator
            .prepare(run, step, &[], isolation, None)
            .await
            .unwrap_or_else(|err| panic!("{isolation}: a repo-less step prepares: {err}"));
        assert!(prepared.trees.is_empty(), "{isolation}");
        assert!(prepared.extra_dirs.is_empty(), "{isolation}");
        assert!(
            prepared.cwd.is_dir(),
            "{isolation}: the session directory exists"
        );
        assert!(
            prepared.cwd.ends_with(format!("{run}/{step}")),
            "{isolation}: {}",
            prepared.cwd.display()
        );
    }
}

/// MOD-89 D2: a `local` step runs in the primary checkout itself, so a gitignored `.env` there is
/// in its trees, named root-relative because the checkout is the session's `cwd`. No `git`
/// needed: `local` reads the checkout and creates nothing.
#[tokio::test]
async fn a_local_step_s_trees_hold_a_gitignored_env_file() {
    let fix = Fixture::new(Isolation::Local, None).await;
    ignore_env(&fix);

    let prepared = prepared_step(&fix, &[fix.core.id, fix.docs.id], Isolation::Local).await;

    assert_eq!(env_files_of(&fix, &prepared).await, [".env"]);
}

/// MOD-89 D7: the second repo of a `local` step is an `extra_dirs` root (plan D28), so its env
/// file is named by that root's last component.
#[tokio::test]
async fn a_local_step_names_the_second_repo_s_env_file_by_its_name() {
    let fix = Fixture::new(Isolation::Local, None).await;
    std::fs::write(fix.docs.path.join(".env"), "A=1\n").expect("the env file is written");

    let prepared = prepared_step(&fix, &[fix.core.id, fix.docs.id], Isolation::Local).await;

    assert_eq!(env_files_of(&fix, &prepared).await, ["docs/.env"]);
}

/// MOD-89: `copy` copies the checkout byte for byte and `.env` is in no exclude list, so the
/// gitignored file rides along; the session's `cwd` is the step's directory and the copy is
/// `core/` under it.
#[tokio::test]
async fn a_copy_step_carries_a_gitignored_env_file() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Copy, None).await;
    ignore_env(&fix);

    let prepared = prepared_step(&fix, &[fix.core.id], Isolation::Copy).await;

    assert_eq!(env_files_of(&fix, &prepared).await, ["core/.env"]);
}

/// MOD-89: `worktree` checks out tracked files only, so a gitignored `.env` never reaches it.
#[tokio::test]
async fn a_worktree_step_omits_a_gitignored_env_file() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    ignore_env(&fix);

    let prepared = prepared_step(&fix, &[fix.core.id], Isolation::Worktree).await;

    assert_eq!(env_files_of(&fix, &prepared).await, Vec::<String>::new());
}

/// MOD-89: a committed `.env` is a tracked file, so `worktree` checks it out like any other.
#[tokio::test]
async fn a_worktree_step_holds_a_committed_env_file() {
    let Some(_git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    commit_file(&fix.core.path, ".env", "A=1\n", "commit env");

    let prepared = prepared_step(&fix, &[fix.core.id], Isolation::Worktree).await;

    assert_eq!(env_files_of(&fix, &prepared).await, ["core/.env"]);
}

/// MOD-89 T3, the real wiring end to end: a provider-less project's `local` run over a checkout
/// holding a gitignored `.env` walks to its gate, and the item carries D7's warning once. No `git`
/// needed under `local` (as [`criterion_12_a_local_step_on_a_dirty_tree`]).
#[tokio::test]
async fn a_local_run_over_a_gitignored_env_file_writes_the_warning() {
    let fix = Fixture::new(Isolation::Local, None).await;
    ignore_env(&fix);

    let run = fix.start(&fix.orch).await;
    fix.parked(run).await;

    let warning = "env files in the session's trees: `.env`; the agent can read them";
    let notes = fix.feat_notes().await;
    assert_eq!(
        notes.iter().filter(|body| *body == warning).count(),
        1,
        "{notes:?}"
    );
}
