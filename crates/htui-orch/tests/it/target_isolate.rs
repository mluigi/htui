//! MOD-44 M2 T4: [`ChannelIsolator`] and [`ChannelVerifier`] over the test-only
//! [`StandInChannel`] and real `git`, in a clone [`ChannelTargets::prepare`] seeded (plan P26,
//! P27).
//!
//! Every case opens with [`skip_without_git`] and passes on a box without one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};

use htui_agent::target_channel::{
    ChannelFuture, ExecOutput, ExecSpec, STAND_IN_MARKER, StandInChannel, TargetChannel,
};
use htui_core::model::{
    Isolation, RepoId, RunId, RunStepCommit, RunStepTree, StepId, Target, TargetBinding, TargetId,
    TargetKind,
};
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::git::{Cli, SCRUBBED_ENV};
use htui_orch::isolate::{
    FanoutSlot, GixIsolator, IsolateError, Isolator, IsolatorConfig, Prepared, RepoCheckout,
};
use htui_orch::skip_without_git;
use htui_orch::target::isolate::{ChannelIsolator, clone_missing, not_on_target, not_under_root};
use htui_orch::target::ops::{
    ChannelTargets, PlaceRepo, PrepareRepo, TargetOps, run_branch, target_dir,
};

const NAME: &str = "core";

/// A channel that records every argv it runs, then hands the spec to the stand-in.
#[derive(Debug)]
struct Recording {
    inner: StandInChannel,
    argvs: Mutex<Vec<Vec<String>>>,
}

impl TargetChannel for Recording {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        self.argvs
            .lock()
            .expect("no panic holds the lock")
            .push(spec.argv.clone());
        self.inner.exec(spec)
    }
}

/// One test's directories: this box's checkout, the stand-in's home with the run's seeded clone,
/// and an empty home the oracle `git` runs under.
struct World {
    _root: tempfile::TempDir,
    home: PathBuf,
    oracle_home: PathBuf,
    base: String,
    run: RunId,
    repo: RepoId,
    channel: Arc<Recording>,
}

fn binding() -> TargetBinding {
    TargetBinding {
        target: Target {
            id: TargetId::new(),
            name: "stand-in".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
            box_id: None,
            probed_at: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
            updated_at: chrono::DateTime::UNIX_EPOCH,
        },
        bound: None,
        host: None,
    }
}

/// A world whose run's clone is seeded on the stand-in, as a driven run's prepare leaves it.
async fn world(cli: &Cli) -> World {
    let root = tempfile::tempdir().expect("a temporary directory");
    let base_dir = std::fs::canonicalize(root.path()).expect("the directory exists");
    let host = base_dir.join("host");
    let scratch = base_dir.join("scratch");
    let home = base_dir.join("target-home");
    let oracle_home = base_dir.join("oracle-home");
    for dir in [&scratch, &home, &oracle_home] {
        std::fs::create_dir_all(dir).expect("a directory");
    }
    let base = repo_with_one_commit(&host);
    let (run, repo) = (RunId::new(), RepoId::new());
    let seeded = home.clone();
    let targets = ChannelTargets::new(
        Box::new(move |_, _| Ok(Arc::new(StandInChannel::new(&seeded)) as Arc<dyn TargetChannel>)),
        cli.clone(),
        BTreeMap::from([(repo, host.clone())]),
        scratch,
        {
            let home = home.clone();
            move |_| home.clone()
        },
    );
    let branch = World::oracle(&oracle_home, &host, &["symbolic-ref", "--short", "HEAD"]);
    targets
        .prepare(
            &binding(),
            &PrepareRepo {
                run,
                repo,
                base_branch: branch,
                remote_url: None,
                target_dir: target_dir(run, repo),
                run_branch: run_branch(run),
            },
        )
        .await
        .expect("the seed succeeds");
    World {
        channel: Arc::new(Recording {
            inner: StandInChannel::new(&home),
            argvs: Mutex::default(),
        }),
        home,
        oracle_home,
        base,
        run,
        repo,
        _root: root,
    }
}

impl World {
    fn place(&self) -> PlaceRepo {
        PlaceRepo {
            repo: self.repo,
            name: NAME.to_owned(),
            clone: target_dir(self.run, self.repo),
        }
    }

    fn isolator(&self) -> ChannelIsolator {
        ChannelIsolator::new(
            Arc::clone(&self.channel) as Arc<dyn TargetChannel>,
            self.run,
            self.home.clone(),
            vec![self.place()],
        )
    }

    fn clone_dir(&self) -> PathBuf {
        self.home.join(target_dir(self.run, self.repo))
    }

    fn step_dir(&self, step: StepId) -> PathBuf {
        self.home
            .join("htui-runs")
            .join(self.run.to_string())
            .join("steps")
            .join(step.to_string())
    }

    fn argvs(&self) -> Vec<Vec<String>> {
        self.channel
            .argvs
            .lock()
            .expect("no panic holds the lock")
            .clone()
    }

    fn oracle(home: &Path, dir: &Path, args: &[&str]) -> String {
        let out = Self::oracle_git(home, dir, args);
        assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
        String::from_utf8(out.stdout)
            .expect("utf-8")
            .trim()
            .to_owned()
    }

    fn oracle_git(home: &Path, dir: &Path, args: &[&str]) -> Output {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(dir).args(args);
        for key in SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .env_remove(STAND_IN_MARKER)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("git runs")
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        Self::oracle(&self.oracle_home, dir, args)
    }

    /// Writes `files` in `dir` and commits them there as an agent would; the new `HEAD`.
    fn commit(&self, dir: &Path, files: &[(&str, &str)], message: &str) -> String {
        for (path, body) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            self.git(dir, &["add", "--", path]);
        }
        self.git(
            dir,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                message,
            ],
        );
        self.git(dir, &["rev-parse", "HEAD"])
    }

    async fn prepare(
        &self,
        isolator: &ChannelIsolator,
        step: StepId,
        isolation: Isolation,
        slot: Option<FanoutSlot<'_>>,
    ) -> Prepared {
        isolator
            .prepare(self.run, step, &[self.repo], isolation, slot)
            .await
            .expect("the tree is prepared")
    }
}

fn rows(prepared: &Prepared) -> Vec<RunStepTree> {
    prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect()
}

/// P26: a `worktree` tree is `htui-runs/<run>/steps/<step>/<name>` on `htui/<step>`, the recorded
/// paths are absolute under the root, and no argv names the root.
#[tokio::test]
async fn target_isolate_prepare_makes_a_worktree_under_the_steps_dir_on_its_branch() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let step = StepId::new();

    let prepared = world
        .prepare(&isolator, step, Isolation::Worktree, None)
        .await;

    let tree = world.step_dir(step).join(NAME);
    assert_eq!(prepared.cwd, world.step_dir(step));
    assert!(prepared.cwd.is_absolute());
    assert!(prepared.extra_dirs.is_empty());
    assert_eq!(prepared.trees.len(), 1);
    let made = &prepared.trees[0];
    assert_eq!(made.before_hash, world.base);
    assert_eq!(
        made.tree,
        RunStepTree {
            run_step_id: step,
            repo_id: world.repo,
            mode: Isolation::Worktree,
            path: tree.to_string_lossy().into_owned(),
            base_ref: world.base.clone(),
            dirty: false,
        }
    );
    assert_eq!(
        world.git(&tree, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/htui/{step}")
    );
    assert_eq!(world.git(&tree, &["rev-parse", "HEAD"]), world.base);
    assert_eq!(
        world.git(
            &world.clone_dir(),
            &["rev-parse", &format!("refs/htui-base/{step}")]
        ),
        world.base,
        "the base is recorded in the clone"
    );

    let home = world.home.to_string_lossy().into_owned();
    let argvs = world.argvs();
    assert!(!argvs.is_empty());
    for argv in &argvs {
        assert!(
            argv.iter().all(|arg| !arg.contains(&home)),
            "every argv path is run-root-relative: {argv:?}"
        );
    }
}

/// P26: a slot's base wins; a second prepare keeps the first one's base; a tree that is gone is
/// re-added on its branch; and `copy` lands as a `worktree` row.
#[tokio::test]
async fn target_isolate_prepare_takes_the_slot_base_is_idempotent_and_re_adds_a_gone_tree() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let moved = world.commit(
        &world.clone_dir(),
        &[("g", "moved\n")],
        "move the run branch",
    );
    assert_ne!(moved, world.base);

    let step = StepId::new();
    let base = BTreeMap::from([(world.repo, world.base.clone())]);
    let slot = FanoutSlot {
        index: 0,
        width: 2,
        base: &base,
    };
    let first = world
        .prepare(&isolator, step, Isolation::Worktree, Some(slot))
        .await;
    assert_eq!(
        first.trees[0].before_hash, world.base,
        "the slot's base wins"
    );

    let again = world
        .prepare(&isolator, step, Isolation::Worktree, None)
        .await;
    assert_eq!(again, first, "a second prepare keeps the first one's base");

    let tree = world.step_dir(step).join(NAME);
    std::fs::remove_dir_all(&tree).expect("the tree is removed");
    let readded = world
        .prepare(&isolator, step, Isolation::Worktree, None)
        .await;
    assert_eq!(readded, first);
    assert_eq!(
        world.git(&tree, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/htui/{step}"),
        "the gone tree is re-added on its branch"
    );

    let copied = StepId::new();
    let copy = world
        .prepare(&isolator, copied, Isolation::Copy, None)
        .await;
    assert_eq!(copy.trees[0].tree.mode, Isolation::Worktree);
    assert_eq!(
        copy.trees[0].before_hash, moved,
        "no slot: the clone's HEAD"
    );
    assert!(world.step_dir(copied).join(NAME).join(".git").exists());
}

/// P26: `capture` answers the tip after a commit, removes a clean empty tree, keeps a dirty one,
/// and a gone tree reads its label.
#[tokio::test]
async fn target_isolate_capture_reads_the_tip_removes_litter_and_keeps_work() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();

    let worked = StepId::new();
    let prepared = world
        .prepare(&isolator, worked, Isolation::Worktree, None)
        .await;
    let tree = world.step_dir(worked).join(NAME);
    let tip = world.commit(&tree, &[("a", "work\n")], "the step's work");
    let captured = isolator
        .capture(worked, &rows(&prepared))
        .await
        .expect("capture reads the tree");
    assert_eq!(
        captured,
        [RunStepCommit {
            run_step_id: worked,
            repo_id: world.repo,
            before_hash: world.base.clone(),
            after_hash: Some(tip.clone()),
        }]
    );
    std::fs::remove_dir_all(&tree).expect("the tree is removed");
    let label = isolator
        .capture(worked, &rows(&prepared))
        .await
        .expect("a gone tree reads its label");
    assert_eq!(label, captured);

    let idle = StepId::new();
    let prepared = world
        .prepare(&isolator, idle, Isolation::Worktree, None)
        .await;
    let captured = isolator
        .capture(idle, &rows(&prepared))
        .await
        .expect("capture reads the tree");
    assert_eq!(captured[0].after_hash, None);
    assert!(
        !world.step_dir(idle).join(NAME).exists(),
        "a clean empty tree is removed (D27)"
    );

    let dirty = StepId::new();
    let prepared = world
        .prepare(&isolator, dirty, Isolation::Worktree, None)
        .await;
    let kept = world.step_dir(dirty).join(NAME);
    std::fs::write(kept.join("untracked"), "unfinished\n").expect("the file is written");
    let captured = isolator
        .capture(dirty, &rows(&prepared))
        .await
        .expect("capture reads the tree");
    assert_eq!(captured[0].after_hash, None);
    assert!(kept.join("untracked").exists(), "a dirty tree is kept");
}

/// P26: `reconcile_onto(.., None)` merges into the clone's run branch with the pinned message and
/// identity and never runs a hook; a conflict is aborted and names its paths.
#[tokio::test]
async fn target_isolate_reconcile_merges_into_the_run_branch_without_hooks() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let clone = world.clone_dir();
    let fired = world.home.join("hook-fired");
    let hooks =
        PathBuf::from(world.git(&clone, &["rev-parse", "--absolute-git-dir"])).join("hooks");
    std::fs::create_dir_all(&hooks).expect("the hooks directory");
    for hook in ["post-merge", "pre-merge-commit", "commit-msg"] {
        crate::write_executable::write_executable(
            &hooks.join(hook),
            format!("#!/bin/sh\necho {hook} >> '{}'\n", fired.display()),
        );
    }

    let first = StepId::new();
    let prepared = world
        .prepare(&isolator, first, Isolation::Worktree, None)
        .await;
    let tip = world.commit(&world.step_dir(first).join(NAME), &[("f", "one\n")], "one");
    let reconciled = isolator
        .reconcile_onto(first, &rows(&prepared), &[], None)
        .await
        .expect("the winner merges");
    let merge = world.git(&clone, &["rev-parse", "HEAD"]);
    assert_eq!(
        reconciled,
        [RunStepCommit {
            run_step_id: first,
            repo_id: world.repo,
            before_hash: world.base.clone(),
            after_hash: Some(merge.clone()),
        }]
    );
    assert_eq!(
        world.git(&clone, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/{}", run_branch(world.run))
    );
    assert_eq!(
        world.git(&clone, &["log", "-1", "--format=%P|%s|%an <%ae>|%cn <%ce>"]),
        format!(
            "{} {tip}|htui: reconcile {first}|htui <htui@localhost>|htui <htui@localhost>",
            world.base
        )
    );
    assert!(!fired.exists(), "no hook fires on this box");

    let again = isolator
        .reconcile_onto(first, &rows(&prepared), &[], None)
        .await
        .expect("a landed merge is answered");
    assert_eq!(again, reconciled, "a merge the clone holds is not repeated");

    // A sibling of the same base that changed the same line conflicts.
    let second = StepId::new();
    let base = BTreeMap::from([(world.repo, world.base.clone())]);
    let slot = FanoutSlot {
        index: 1,
        width: 2,
        base: &base,
    };
    let other = world
        .prepare(&isolator, second, Isolation::Worktree, Some(slot))
        .await;
    world.commit(&world.step_dir(second).join(NAME), &[("f", "two\n")], "two");
    let refused = isolator
        .reconcile_onto(second, &rows(&other), &[], None)
        .await
        .expect_err("the merge conflicts");
    assert!(
        matches!(&refused, IsolateError::Refused(why) if why == "merge_conflict: f"),
        "{refused:?}"
    );
    let git_dir = PathBuf::from(world.git(&clone, &["rev-parse", "--absolute-git-dir"]));
    assert!(!git_dir.join("MERGE_HEAD").exists(), "the merge is aborted");
    assert_eq!(world.git(&clone, &["rev-parse", "HEAD"]), merge);
    assert_eq!(world.git(&clone, &["status", "--porcelain"]), "");

    let onto = BTreeMap::from([(world.repo, run_branch(world.run))]);
    let refused = isolator
        .reconcile_onto(
            first,
            &rows(&prepared),
            &[],
            Some(htui_orch::isolate::RunBranches {
                run: world.run,
                branches: &onto,
            }),
        )
        .await
        .expect_err("a run branch is not a target's");
    assert!(
        matches!(&refused, IsolateError::Refused(why) if *why == not_on_target("reconcile_onto")),
        "{refused:?}"
    );
}

/// P26: `diff` and `changed_paths` read what `GixIsolator`'s read over the same commits: a step's
/// own range, and a reconcile merge from its first parent.
#[tokio::test]
async fn target_isolate_diff_and_changed_paths_match_the_gix_isolator() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let clone = world.clone_dir();
    let gix = GixIsolator::with_git(
        IsolatorConfig {
            repos: BTreeMap::from([(
                world.repo,
                RepoCheckout {
                    name: NAME.to_owned(),
                    local_path: clone.clone(),
                    is_primary: true,
                },
            )]),
            scratch_root: world.home.join("gix-trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: htui_core::model::BoxId::new(),
        },
        Ok(cli.clone()),
    )
    .expect("the scratch root is outside the clone");

    // Two siblings of one base: the second reconcile merges onto the first's merge, so its row's
    // `base..merge` holds the first's work too (D141).
    let base = BTreeMap::from([(world.repo, world.base.clone())]);
    let mut prepared = Vec::new();
    for (index, (file, body)) in [("a", "a\n"), ("dir/b", "b\n")].into_iter().enumerate() {
        let step = StepId::new();
        let slot = FanoutSlot {
            index: i32::try_from(index).expect("small"),
            width: 2,
            base: &base,
        };
        let made = world
            .prepare(&isolator, step, Isolation::Worktree, Some(slot))
            .await;
        world.commit(
            &world.step_dir(step).join(NAME),
            &[
                (file, body),
                ("f", if index == 0 { "first\nx\n" } else { "first\n" }),
            ],
            "work",
        );
        prepared.push((step, rows(&made)));
    }
    let mut rows_of = Vec::new();
    for (step, trees) in &prepared {
        let captured = isolator.capture(*step, trees).await.expect("captured");
        let merged = isolator
            .reconcile_onto(*step, trees, &[], None)
            .await
            .expect("merged");
        rows_of.push((trees.clone(), captured, merged));
    }

    for (trees, captured, merged) in &rows_of {
        for commits in [captured, merged] {
            assert_eq!(
                isolator.diff(trees, commits).await.expect("a diff"),
                gix.diff(trees, commits).await.expect("a diff"),
                "{commits:?}"
            );
            assert_eq!(
                isolator
                    .changed_paths(trees, commits)
                    .await
                    .expect("the paths"),
                gix.changed_paths(trees, commits).await.expect("the paths"),
                "{commits:?}"
            );
        }
    }
    let (trees, _, merged) = &rows_of[1];
    let paths = isolator
        .changed_paths(trees, merged)
        .await
        .expect("the paths");
    assert_eq!(
        paths.paths,
        [(world.repo, "dir/b".to_owned())],
        "the second merge reads from its first parent"
    );

    let nothing = [RunStepCommit {
        run_step_id: StepId::new(),
        repo_id: world.repo,
        before_hash: world.base.clone(),
        after_hash: Some("0".repeat(40)),
    }];
    assert_eq!(isolator.diff(&[], &nothing).await.expect("degrades"), None);
    assert_eq!(
        isolator
            .changed_paths(&[], &nothing)
            .await
            .expect("degrades"),
        htui_orch::isolate::ChangedPaths::default()
    );
}

/// P26, P29c: `env_files` names `.env` and `.env.local`, skips templates and `.git/`, prefixes an
/// extra root, and a gone root answers nothing.
#[tokio::test]
async fn target_isolate_env_files_names_what_a_session_could_read() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let step = StepId::new();
    let prepared = world
        .prepare(&isolator, step, Isolation::Worktree, None)
        .await;
    let tree = world.step_dir(step).join(NAME);
    for (path, body) in [
        (tree.join(".env"), "A=1\n"),
        (tree.join("sub/.env.local"), "B=2\n"),
        (tree.join(".env.example"), "A=\n"),
        (tree.join("nested/.git/.env"), "C=3\n"),
        (tree.join("node_modules/pkg/.env"), "D=4\n"),
    ] {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, body).expect("the file is written");
    }
    let extra = world.home.join("htui-runs").join("extra");
    std::fs::create_dir_all(&extra).expect("a directory");
    std::fs::write(extra.join(".envrc"), "export E=5\n").expect("the file is written");

    let found = isolator
        .env_files(&prepared.cwd, std::slice::from_ref(&extra))
        .await
        .expect("the scan fails open");
    assert_eq!(
        found.paths,
        [
            "core/.env".to_owned(),
            "core/sub/.env.local".to_owned(),
            "extra/.envrc".to_owned(),
        ]
    );
    assert_eq!(found.truncated, None);

    let gone = world.home.join("htui-runs").join("gone");
    let none = isolator
        .env_files(&gone, &[])
        .await
        .expect("the scan fails open");
    assert!(none.is_empty(), "{none:?}");
}

/// MOD-166 D7 on the target: `paths_at` answers the held paths in request order, and none for a
/// commit the clone lacks or a repo with no clone.
#[tokio::test]
async fn target_isolate_paths_at_answers_held_paths_in_request_order() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    let commit = world.commit(
        &world.clone_dir(),
        &[("a.txt", "a\n"), ("dir/b.txt", "b\n")],
        "two paths",
    );
    let asked = [
        "dir/b.txt".to_owned(),
        "missing".to_owned(),
        "a.txt".to_owned(),
        "dir".to_owned(),
        "a.txt/below".to_owned(),
    ];
    assert_eq!(
        isolator
            .paths_at(world.repo, &commit, &asked)
            .await
            .expect("a read"),
        ["dir/b.txt", "a.txt", "dir"]
    );
    assert!(
        isolator
            .paths_at(world.repo, &"0".repeat(40), &asked)
            .await
            .expect("a read")
            .is_empty()
    );
    assert!(
        isolator
            .paths_at(RepoId::new(), &commit, &asked)
            .await
            .expect("a read")
            .is_empty()
    );
}

/// P26: `base` reads each clone's `HEAD`; a repo with no clone and a tree outside the root are
/// refused, and the in-place modes are not the target's.
#[tokio::test]
async fn target_isolate_base_and_the_refusals() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world(&cli).await;
    let isolator = world.isolator();
    assert_eq!(
        isolator.base(&[world.repo]).await.expect("the base reads"),
        BTreeMap::from([(world.repo, world.base.clone())])
    );

    let stranger = RepoId::new();
    let refused = isolator
        .base(&[stranger])
        .await
        .expect_err("no clone for the repo");
    assert!(
        matches!(&refused, IsolateError::Refused(why) if *why == clone_missing(stranger)),
        "{refused:?}"
    );
    let refused = isolator
        .prepare(
            world.run,
            StepId::new(),
            &[stranger],
            Isolation::Worktree,
            None,
        )
        .await
        .expect_err("no clone for the repo");
    assert!(
        matches!(&refused, IsolateError::Refused(why) if *why == clone_missing(stranger)),
        "{refused:?}"
    );

    let outside = RunStepTree {
        run_step_id: StepId::new(),
        repo_id: world.repo,
        mode: Isolation::Worktree,
        path: "/elsewhere/core".to_owned(),
        base_ref: world.base.clone(),
        dirty: false,
    };
    let refused = isolator
        .capture(outside.run_step_id, std::slice::from_ref(&outside))
        .await
        .expect_err("a tree outside the root");
    assert!(
        matches!(&refused, IsolateError::Refused(why)
            if *why == not_under_root(Path::new("/elsewhere/core"))),
        "{refused:?}"
    );

    let refused = isolator
        .prepare(
            world.run,
            StepId::new(),
            &[world.repo],
            Isolation::Local,
            None,
        )
        .await
        .expect_err("in place is not the target's yet");
    assert!(matches!(refused, IsolateError::Refused(_)), "{refused:?}");

    let empty = isolator
        .prepare(world.run, StepId::new(), &[], Isolation::Worktree, None)
        .await
        .expect("an empty scope is a cwd");
    assert!(empty.trees.is_empty());
    assert!(empty.cwd.is_dir(), "the session's cwd exists");
}

/// P27: `ChannelVerifier`'s answers.
mod target_verify {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use htui_agent::target_channel::{OUTPUT_TAIL, StandInChannel, TargetChannel};
    use htui_core::model::{StepId, VerifyOutcome};
    use htui_core::scrub::MinimalScrubber;
    use htui_orch::target::verify::{ChannelVerifier, tree_gone};
    use htui_orch::verify::{Verifier, VerifyRequest, deadline_elapsed};

    struct Here {
        _root: tempfile::TempDir,
        home: PathBuf,
        verifier: ChannelVerifier,
    }

    fn here() -> Here {
        let root = tempfile::tempdir().expect("a temporary directory");
        let home = std::fs::canonicalize(root.path()).expect("the directory exists");
        std::fs::create_dir_all(home.join("tree")).expect("a directory");
        let verifier = ChannelVerifier::new(
            Arc::new(StandInChannel::new(&home)) as Arc<dyn TargetChannel>,
            home.clone(),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );
        Here {
            _root: root,
            home,
            verifier,
        }
    }

    fn request(here: &Here, command: &str, remaining: Option<Duration>) -> VerifyRequest {
        VerifyRequest {
            command: Some(command.to_owned()),
            cwd: Some(here.home.join("tree")),
            remaining,
            step: StepId::new(),
        }
    }

    #[tokio::test]
    async fn a_zero_exit_passes_in_the_tree_with_both_streams() {
        let here = here();
        std::fs::write(here.home.join("tree/marker"), "").expect("a file");
        let report = here
            .verifier
            .run(request(
                &here,
                "ls; echo oops >&2",
                Some(Duration::from_secs(30)),
            ))
            .await
            .expect("a command was named");
        assert_eq!(report.outcome, VerifyOutcome::Pass);
        assert_eq!(report.exit_code, Some(0));
        assert_eq!(report.output, "marker\noops\n");
        assert!(!report.truncated);

        let none = here
            .verifier
            .run(VerifyRequest {
                command: None,
                ..request(&here, "", None)
            })
            .await;
        assert_eq!(none, None, "no command is no report");
    }

    #[tokio::test]
    async fn a_non_zero_exit_fails() {
        let here = here();
        let report = here
            .verifier
            .run(request(&here, "echo broken; exit 3", None))
            .await
            .expect("a command was named");
        assert_eq!(report.outcome, VerifyOutcome::Fail);
        assert_eq!(report.exit_code, Some(3));
        assert_eq!(report.output, "broken\n");
    }

    #[tokio::test]
    async fn a_gone_tree_is_unavailable() {
        let here = here();
        std::fs::remove_dir(here.home.join("tree")).expect("the tree is removed");
        let report = here
            .verifier
            .run(request(&here, "true", None))
            .await
            .expect("a command was named");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert_eq!(report.exit_code, None);
        assert_eq!(report.output, tree_gone(&here.home.join("tree")));

        let failed = here
            .verifier
            .run(request(&here, "exit 125", None))
            .await
            .expect("a command was named");
        assert_eq!(
            failed.outcome,
            VerifyOutcome::Unavailable,
            "125 with no output from a gone tree"
        );
    }

    #[tokio::test]
    async fn a_timeout_and_a_spent_deadline_are_unavailable() {
        let here = here();
        let report = here
            .verifier
            .run(request(
                &here,
                "echo started; sleep 30",
                Some(Duration::from_millis(500)),
            ))
            .await
            .expect("a command was named");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert!(
            report.output.starts_with(&deadline_elapsed()),
            "{}",
            report.output
        );

        let spent = here
            .verifier
            .run(request(&here, "true", Some(Duration::ZERO)))
            .await
            .expect("a command was named");
        assert_eq!(spent.outcome, VerifyOutcome::Unavailable);
        assert_eq!(spent.output, deadline_elapsed());
    }

    #[tokio::test]
    async fn a_long_output_is_a_truncated_tail() {
        let here = here();
        let lines = OUTPUT_TAIL / 10 + 100;
        let report = here
            .verifier
            .run(request(
                &here,
                &format!("i=0; while [ $i -lt {lines} ]; do echo 123456789; i=$((i+1)); done"),
                None,
            ))
            .await
            .expect("a command was named");
        assert_eq!(report.outcome, VerifyOutcome::Pass);
        assert!(report.truncated);
        assert!(report.output.len() <= OUTPUT_TAIL);
        assert!(report.output.ends_with("123456789\n"));
    }
}
