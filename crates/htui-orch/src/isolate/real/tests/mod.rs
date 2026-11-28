//! Tests of `real`.
#![cfg(test)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use htui_core::model::{BoxId, Isolation, RepoId, RunId, RunStepCommit, RunStepTree, StepId};

use crate::isolate::git::testkit::{commit_file, commit_removal, empty_repo, repo_with_one_commit};
use crate::isolate::{FanoutSlot, Isolator as _, PartTip, Prepared, ResetReport};
use htui_core::model::{PartMerge, PremergeReport};

use super::{
    GixIsolator, IsolatorConfig, RepoCheckout, already_reset, label_conflict, local_moved,
    moved_while_stopped, part_way,
};

/// A repository at `<dir>/<name>` with one commit, and the pieces a config map wants.
fn repo(dir: &Path, name: &str, is_primary: bool) -> (RepoId, RepoCheckout, String) {
    let local_path = dir.join(name);
    std::fs::create_dir_all(&local_path).expect("the repository directory is made");
    let head = repo_with_one_commit(&local_path);
    (
        RepoId::new(),
        RepoCheckout {
            name: name.to_owned(),
            local_path,
            is_primary,
            vcs: htui_core::model::Vcs::Git,
        },
        head,
    )
}

/// The `run_step_tree` rows `capture`, `reconcile` and `cleanup` are handed, in `repo_id`
/// order — what `step_trees` answers, never the `Prepared`'s own scope order (blueprint H-13).
fn rows(prepared: &Prepared) -> Vec<RunStepTree> {
    let mut rows: Vec<RunStepTree> = prepared
        .trees
        .iter()
        .map(|prepared| prepared.tree.clone())
        .collect();
    rows.sort_by_key(|row| row.repo_id);
    rows
}

/// A config over `checkouts` with a scratch root at `root` and a cap nothing reaches.
fn config(root: &Path, checkouts: &[(RepoId, RepoCheckout)]) -> IsolatorConfig {
    IsolatorConfig {
        repos: checkouts.iter().cloned().collect::<BTreeMap<_, _>>(),
        scratch_root: root.to_path_buf(),
        copy_exclude: Vec::new(),
        copy_max_total_bytes: 1 << 30,
        box_id: BoxId::new(),
    }
}

/// A `worktree` step's `prepare`, its commit and its `capture`, so that a `reconcile` test has
/// something to merge. Returns the isolator, the checkout, the base and the step's rows.
async fn stepped(
    dir: &Path,
) -> (
    GixIsolator,
    RepoId,
    PathBuf,
    String,
    String,
    StepId,
    Vec<RunStepTree>,
) {
    let (core, core_checkout, head) = repo(dir, "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[core], Isolation::Worktree, None)
        .await
        .expect("the worktree mode prepares");
    let after = commit_file(
        &PathBuf::from(&prepared.trees[0].tree.path),
        "g",
        "the step's work\n",
        "the step commits",
    );
    let rows = rows(&prepared);
    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    (isolator, core, core_path, head, after, step, rows)
}

// ---------------------------------------------------------------------------------------------
// MOD-125 M3 T3a: `reacquire` (D5a), a stopped step's guard taken back without a reset.
// ---------------------------------------------------------------------------------------------

/// Asserts some step holds `repo`'s D43 guard: a `shared_serialized` prepare of another run
/// still waits after 50 ms.
async fn assert_held(isolator: &GixIsolator, repo: RepoId, what: &str) {
    let run = RunId::new();
    let waited = tokio::time::timeout(
        Duration::from_millis(50),
        isolator.prepare(
            run,
            StepId::new(),
            &[repo],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await;
    isolator.release(run).await.expect("release answers");
    assert!(waited.is_err(), "{what}: the guard is held");
}

/// Asserts nobody holds `repo`'s D43 guard: a `shared_serialized` prepare of another run is
/// admitted, and gives the guard straight back.
async fn assert_free(isolator: &GixIsolator, repo: RepoId, what: &str) {
    let run = RunId::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(
            run,
            StepId::new(),
            &[repo],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .unwrap_or_else(|_| panic!("{what}: the guard is free"))
    .expect("the probing step prepares");
    isolator.release(run).await.expect("release answers");
}

/// Every `refs/heads/htui/*` of the repository at `path`, with its target, in name order.
fn htui_refs(path: &Path) -> Vec<(String, String)> {
    let repository = gix::open(path).expect("the repository opens");
    let platform = repository.references().expect("the ref store reads");
    let mut refs = platform
        .local_branches()
        .expect("the branches list")
        .map(|reference| {
            let mut reference = reference.expect("a branch reads");
            let name = reference.name().as_bstr().to_string();
            let target = reference
                .peel_to_id()
                .expect("a branch peels")
                .detach()
                .to_hex()
                .to_string();
            (name, target)
        })
        .filter(|(name, _)| name.starts_with("refs/heads/htui/"))
        .collect::<Vec<_>>();
    refs.sort();
    refs
}

/// An isolator that could never spawn `git`: what a git-free case runs against, so a pass
/// proves the path it took needs no binary.
fn without_git(root: &Path, checkouts: &[(RepoId, RepoCheckout)]) -> GixIsolator {
    GixIsolator::with_git(
        config(root, checkouts),
        Err("no git on this box".to_owned()),
    )
    .expect("the config validates")
}

// ---------------------------------------------------------------------------------------------
// MOD-4 milestone 4: the fan-out seam (D54, D55, D56, D57, D72, D74).
// ---------------------------------------------------------------------------------------------

/// A slot for candidate `index` of a `width`-wide group over `base`.
fn slot(index: i32, width: i32, base: &BTreeMap<RepoId, String>) -> FanoutSlot<'_> {
    FanoutSlot { index, width, base }
}

mod diff;
mod locks;
mod premerge;
mod prepare;
mod reconcile;
mod release;
mod reset;
mod slots;
