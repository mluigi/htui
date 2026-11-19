//! MOD-132 M2 T2: [`ChannelTargets`], the real [`TargetOps`], over the test-only
//! [`StandInChannel`] and real `git` (plan P3, P4, P7).
//!
//! Every case opens with [`skip_without_git`] and passes on a box without one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

use htui_agent::target_channel::{
    Canned, ChannelError, STAND_IN_MARKER, StandInChannel, TargetChannel,
};
use htui_core::model::{RepoId, RunId, Target, TargetBinding, TargetId, TargetKind};
use htui_orch::isolate::IsolateError;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::git::{Cli, SCRUBBED_ENV, branch_target};
use htui_orch::skip_without_git;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal, Consent};
use htui_orch::target::ops::{
    ChannelTargets, CollectRepo, PrepareRepo, TargetOps, no_checkout_here, run_branch, target_dir,
};
use htui_orch::target::seed::{
    PrepareRefusal, SeedRequest, Seeded, clear_unfinished, not_under_runs, seed,
};

const LOCAL_BRANCH: &str = "htui/item/one";

/// One test's directories: this box's checkout, the scratch, the stand-in's home and an empty
/// home the oracle `git` runs under; the run and repo the names are made of.
struct World {
    _root: tempfile::TempDir,
    host: PathBuf,
    scratch: PathBuf,
    home: PathBuf,
    oracle_home: PathBuf,
    base: String,
    run: RunId,
    repo: RepoId,
}

fn world() -> World {
    let root = tempfile::tempdir().expect("a temporary directory");
    let host = root.path().join("host");
    let scratch = root.path().join("scratch");
    let home = root.path().join("target-home");
    let oracle_home = root.path().join("oracle-home");
    for dir in [&scratch, &home, &oracle_home] {
        std::fs::create_dir_all(dir).expect("a directory");
    }
    let base = repo_with_one_commit(&host);
    World {
        host,
        scratch,
        home,
        oracle_home,
        base,
        run: RunId::new(),
        repo: RepoId::new(),
        _root: root,
    }
}

/// A `docker` target nobody bound yet: the stand-in answers for it.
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

impl World {
    /// [`ChannelTargets`] over a stand-in rooted at this world's home, with `repo`'s checkout.
    fn targets(&self, cli: &Cli) -> ChannelTargets {
        self.targets_over(cli, StandInChannel::new(&self.home))
    }

    /// [`ChannelTargets`] over `channel`, with `repo`'s checkout and the run root at its home.
    fn targets_over(&self, cli: &Cli, channel: StandInChannel) -> ChannelTargets {
        let channel: Arc<dyn TargetChannel> = Arc::new(channel);
        let home = self.home.clone();
        ChannelTargets::new(
            Box::new(move |_| Ok(Arc::clone(&channel))),
            cli.clone(),
            BTreeMap::from([(self.repo, self.host.clone())]),
            self.scratch.clone(),
            move |_| home.clone(),
        )
    }

    fn dir(&self) -> String {
        target_dir(self.run, self.repo)
    }

    fn clone_dir(&self) -> PathBuf {
        self.home.join(self.dir())
    }

    fn base_branch(&self) -> String {
        let full = self.stdout(&self.host, &["symbolic-ref", "HEAD"]);
        full.strip_prefix("refs/heads/")
            .expect("a branch")
            .to_owned()
    }

    fn prepare_request(&self) -> PrepareRepo {
        PrepareRepo {
            repo: self.repo,
            base_branch: self.base_branch(),
            remote_url: None,
            target_dir: self.dir(),
            run_branch: run_branch(self.run),
        }
    }

    fn collect_request(&self) -> CollectRepo {
        CollectRepo {
            repo: self.repo,
            target_dir: self.dir(),
            run_branch: run_branch(self.run),
            base: self.base.clone(),
            local_branch: LOCAL_BRANCH.to_owned(),
            extra_confirm_paths: Vec::new(),
            consent: None,
        }
    }

    /// The oracle: `git` in `dir`, scrubbed, with an empty home and the marker unset.
    fn git(&self, dir: &Path, args: &[&str]) -> Output {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(dir).args(args);
        for key in SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .env_remove(STAND_IN_MARKER)
            .env("HOME", &self.oracle_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("git runs")
    }

    fn stdout(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git(dir, args);
        assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
        String::from_utf8(out.stdout)
            .expect("utf-8")
            .trim()
            .to_owned()
    }

    /// Commits `files` on the clone's run branch, as a transport's step would, and returns the
    /// new tip.
    fn commit_in_clone(&self, files: &[(&str, &str)], message: &str) -> String {
        let clone = self.clone_dir();
        for (path, body) in files {
            let file = clone.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            self.stdout(&clone, &["add", "--", path]);
        }
        self.stdout(
            &clone,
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
        self.stdout(&clone, &["rev-parse", "HEAD"])
    }

    fn local(&self) -> Option<String> {
        branch_target(&self.host, LOCAL_BRANCH).expect("the branch reads")
    }

    fn marker(&self, dir: &Path) -> String {
        self.stdout(dir, &["config", "--local", "--get", "htui.seededBase"])
    }
}

#[tokio::test]
async fn target_ops_prepare_seeds_under_the_runs_dir_of_the_stand_in_home() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = world.targets(&cli);
    let binding = binding();
    assert_eq!(
        world.dir(),
        format!("htui-runs/{}/{}", world.run, world.repo),
        "P4: the target dir is named by the run and the repo"
    );
    assert_eq!(run_branch(world.run), format!("htui/run/{}", world.run));

    let seeded = targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the seed succeeds");
    assert_eq!(
        seeded,
        Seeded {
            base: world.base.clone(),
            reused: false,
        }
    );

    let clone = world.clone_dir();
    assert_eq!(
        targets.clone_path(&binding, &world.dir()),
        clone,
        "the checkout path is the clone's absolute path"
    );
    assert!(targets.clone_path(&binding, &world.dir()).is_absolute());
    assert_eq!(
        world.stdout(&clone, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/{}", run_branch(world.run))
    );
    assert_eq!(world.marker(&clone), world.base);

    let again = targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("a second prepare reuses the clone");
    assert!(again.reused, "{again:?}");
}

#[tokio::test]
async fn target_ops_a_repo_with_no_checkout_here_is_refused() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = world.targets(&cli);
    let binding = binding();
    let stranger = RepoId::new();

    let mut prepare = world.prepare_request();
    prepare.repo = stranger;
    let refusal = targets
        .prepare(&binding, &prepare)
        .await
        .expect_err("no checkout to seed from");
    assert!(
        matches!(&refusal, PrepareRefusal::Git(IsolateError::Refused(why)) if *why == no_checkout_here(stranger)),
        "{refusal:?}"
    );
    assert!(
        refusal.to_string().contains(&stranger.to_string()),
        "the sentence names the repo: {refusal}"
    );
    assert!(!world.clone_dir().exists(), "nothing was seeded");

    let mut collect = world.collect_request();
    collect.repo = stranger;
    let refusal = targets
        .collect(&binding, &collect)
        .await
        .expect_err("no checkout to collect into");
    assert!(
        matches!(&refusal, CollectRefusal::Git(IsolateError::Refused(why)) if *why == no_checkout_here(stranger)),
        "{refusal:?}"
    );
}

#[tokio::test]
async fn target_ops_a_channel_the_factory_cannot_make_is_the_refusal() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = ChannelTargets::new(
        Box::new(|binding: &TargetBinding| {
            Err(ChannelError::Unreachable(format!(
                "{} is gone",
                binding.target.name
            )))
        }),
        cli.clone(),
        BTreeMap::from([(world.repo, world.host.clone())]),
        world.scratch.clone(),
        |_| PathBuf::from("/nowhere"),
    );
    let refusal = targets
        .prepare(&binding(), &world.prepare_request())
        .await
        .expect_err("no channel");
    assert!(
        matches!(
            &refusal,
            PrepareRefusal::Channel(ChannelError::Unreachable(_))
        ),
        "{refusal:?}"
    );
    assert_eq!(refusal.to_string(), "stand-in is gone");

    let refusal = targets
        .collect(&binding(), &world.collect_request())
        .await
        .expect_err("no channel");
    assert_eq!(refusal.to_string(), "stand-in is gone");
}

#[tokio::test]
async fn target_ops_an_unfinished_seed_is_cleared_and_seeded_again_once() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let binding = binding();
    // A seed killed after `git init`: a repository without the marker, and a stray file.
    let clone = world.clone_dir();
    std::fs::create_dir_all(&clone).expect("the clone dir");
    world.stdout(&clone, &["init", "--quiet"]);
    std::fs::write(clone.join("half"), "written\n").expect("a stray file");

    let seeded = world
        .targets(&cli)
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the unfinished seed is cleared and seeded again");
    assert_eq!(
        seeded,
        Seeded {
            base: world.base.clone(),
            reused: false,
        }
    );
    assert_eq!(world.marker(&clone), world.base);
    assert!(!clone.join("half").exists(), "the stray file went with it");

    // A target whose `rm` reports success and removes nothing: the second `Occupied` is the
    // refusal, and the seed is not tried a third time.
    let other = World {
        run: RunId::new(),
        ..world
    };
    let stuck = other.clone_dir();
    std::fs::create_dir_all(&stuck).expect("the clone dir");
    std::fs::write(stuck.join("half"), "written\n").expect("a stray file");
    let removes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&removes);
    let channel = StandInChannel::new(&other.home).canned(move |argv| {
        (argv.first().map(String::as_str) == Some("rm")).then(|| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Canned {
                stdout: Vec::new(),
                code: 0,
            }
        })
    });
    let refusal = other
        .targets_over(&cli, channel)
        .prepare(&binding, &other.prepare_request())
        .await
        .expect_err("still occupied after one clear");
    assert!(
        matches!(&refusal, PrepareRefusal::Occupied { dir } if *dir == other.dir()),
        "{refusal:?}"
    );
    assert_eq!(
        removes.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "cleared once"
    );
}

#[tokio::test]
async fn target_ops_a_dir_seeded_at_another_base_is_not_cleared() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let binding = binding();
    // Another repository seeded into the same dir: its marker names another base.
    let elsewhere = world._root.path().join("elsewhere");
    let first = repo_with_one_commit(&elsewhere);
    std::fs::write(elsewhere.join("g"), "other\n").expect("a file");
    world.stdout(&elsewhere, &["add", "g"]);
    world.stdout(
        &elsewhere,
        &[
            "-c",
            "user.name=Other",
            "-c",
            "user.email=other@localhost",
            "commit",
            "--quiet",
            "-m",
            "other",
        ],
    );
    let other_base = world.stdout(&elsewhere, &["rev-parse", "HEAD"]);
    assert_ne!(other_base, first);
    let full = world.stdout(&elsewhere, &["symbolic-ref", "HEAD"]);
    // Another run's branch: a clone without this run's branch is never adopted (R1 F6).
    seed(
        &cli,
        &StandInChannel::new(&world.home),
        &SeedRequest {
            repo: elsewhere.clone(),
            base_ref: full,
            target_dir: world.dir(),
            run_branch: run_branch(RunId::new()),
            remote_url: None,
            scratch: world.scratch.clone(),
        },
    )
    .await
    .expect("the other seed");
    assert_ne!(other_base, world.base);

    let refusal = world
        .targets(&cli)
        .prepare(&binding, &world.prepare_request())
        .await
        .expect_err("another base is refused");
    assert!(
        matches!(&refusal, PrepareRefusal::SeededOther { dir, base } if *dir == world.dir() && *base == other_base),
        "{refusal:?}"
    );
    assert_eq!(
        world.marker(&world.clone_dir()),
        other_base,
        "the other clone is left as it was"
    );

    let refusal = clear_unfinished(&StandInChannel::new(&world.home), &world.dir())
        .await
        .expect_err("a seeded clone is never cleared");
    assert!(
        refusal.to_string().contains(&world.dir()),
        "the sentence names the dir: {refusal}"
    );
    assert_eq!(world.marker(&world.clone_dir()), other_base);
}

/// MOD-132 M2 R1 F6: a crash between the seed and `record_prepared`, then this box's branch
/// moving on, leaves this run's own clone at an older base. Its directory is
/// `htui-runs/<this run>/<repo>`, so prepare adopts it: the marker's base comes back, `reused`.
/// A clone at another base outside `htui-runs/` is never adopted.
#[tokio::test]
async fn target_ops_this_runs_own_seed_at_an_older_base_is_adopted() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = world.targets(&cli);
    let binding = binding();
    let first = targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the seed succeeds");
    assert_eq!(first.base, world.base);

    let move_host = |message: &str| {
        world.stdout(
            &world.host,
            &[
                "-c",
                "user.name=Host",
                "-c",
                "user.email=host@localhost",
                "commit",
                "--quiet",
                "--allow-empty",
                "--no-verify",
                "-m",
                message,
            ],
        );
        world.stdout(&world.host, &["rev-parse", "HEAD"])
    };
    let moved = move_host("the host moves on");
    assert_ne!(moved, world.base);

    let again = targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("this run's own clone is adopted");
    assert_eq!(
        again,
        Seeded {
            base: world.base.clone(),
            reused: true,
        }
    );
    assert_eq!(
        world.marker(&world.clone_dir()),
        world.base,
        "the clone is left as it was"
    );

    // Outside `htui-runs/`: a clone at another base stays refused.
    let mut outside = world.prepare_request();
    outside.target_dir = "kept/clone".to_owned();
    let kept = targets
        .prepare(&binding, &outside)
        .await
        .expect("the seed outside the runs dir succeeds");
    assert_eq!(kept.base, moved);
    move_host("the host moves on again");
    let refusal = targets
        .prepare(&binding, &outside)
        .await
        .expect_err("a clone outside htui-runs/ is never adopted");
    assert!(
        matches!(&refusal, PrepareRefusal::SeededOther { dir, base } if dir == "kept/clone" && *base == moved),
        "{refusal:?}"
    );
}

#[tokio::test]
async fn target_ops_clear_unfinished_refuses_a_dir_outside_the_runs_dir() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = StandInChannel::new(&world.home);
    let outside = world.home.join("work/clone");
    std::fs::create_dir_all(&outside).expect("a directory");
    std::fs::write(outside.join("keep"), "kept\n").expect("a file");
    let runs = world.home.join("htui-runs");
    std::fs::create_dir_all(runs.join("x")).expect("a directory");

    for dir in [
        "work/clone",
        "htui-runs",
        "htui-runs/",
        "htui-runs/../work/clone",
        "htui-runs/./x",
        "htui-runs//x",
        "./htui-runs/x",
        "/htui-runs/x",
        "",
    ] {
        let refusal = clear_unfinished(&channel, dir)
            .await
            .expect_err("outside the runs dir");
        assert!(
            matches!(&refusal, PrepareRefusal::Git(IsolateError::Refused(why)) if *why == not_under_runs(dir)),
            "{dir:?}: {refusal:?}"
        );
    }
    assert!(outside.join("keep").exists(), "nothing was removed");
    assert!(runs.join("x").exists(), "nothing was removed");

    clear_unfinished(&channel, "htui-runs/x")
        .await
        .expect("an unmarked dir under the runs dir is cleared");
    assert!(!runs.join("x").exists());
    assert!(runs.exists(), "only the dir itself went");
    clear_unfinished(&channel, "htui-runs/x")
        .await
        .expect("an absent dir is nothing to clear");
}

#[tokio::test]
async fn target_ops_collect_over_a_clone_the_test_commits_into() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = world.targets(&cli);
    let binding = binding();
    targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the seed");

    assert_eq!(
        targets
            .collect(&binding, &world.collect_request())
            .await
            .expect("collect"),
        CollectOutcome::Nothing
    );
    assert_eq!(world.local(), None);

    let first = world.commit_in_clone(&[("a.txt", "a\n")], "a");
    assert_eq!(
        targets
            .collect(&binding, &world.collect_request())
            .await
            .expect("collect"),
        CollectOutcome::Created { tip: first.clone() }
    );
    assert_eq!(world.local(), Some(first.clone()));

    let second = world.commit_in_clone(&[("b.txt", "b\n")], "b");
    assert_eq!(
        targets
            .collect(&binding, &world.collect_request())
            .await
            .expect("collect"),
        CollectOutcome::Moved {
            from: first,
            tip: second.clone(),
        }
    );
    assert_eq!(world.local(), Some(second));
    assert!(
        std::fs::read_dir(&world.scratch)
            .expect("the scratch reads")
            .next()
            .is_none(),
        "the scratch is left empty"
    );
}

#[tokio::test]
async fn target_ops_collect_passes_the_consent_and_the_extra_paths_through() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = world.targets(&cli);
    let binding = binding();
    targets
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the seed");
    let tip = world.commit_in_clone(&[("deploy/run.sh", "echo\n")], "deploy");

    // Without the extra path the commit is plain.
    let mut req = world.collect_request();
    req.local_branch = "htui/item/plain".to_owned();
    assert_eq!(
        targets.collect(&binding, &req).await.expect("collect"),
        CollectOutcome::Created { tip: tip.clone() }
    );

    let mut req = world.collect_request();
    req.extra_confirm_paths = vec!["deploy/".to_owned()];
    let needs = CollectOutcome::NeedsConsent {
        tip: tip.clone(),
        rewritten_from: None,
        local_tip: None,
        config_paths: vec!["deploy/run.sh".to_owned()],
    };
    assert_eq!(
        targets.collect(&binding, &req).await.expect("collect"),
        needs
    );
    assert_eq!(world.local(), None, "nothing moved");

    req.consent = Some(Consent {
        tip: tip.clone(),
        from: None,
        force: false,
        config_paths: vec!["deploy/run.sh".to_owned()],
    });
    assert_eq!(
        targets.collect(&binding, &req).await.expect("collect"),
        CollectOutcome::Created { tip: tip.clone() }
    );
    assert_eq!(world.local(), Some(tip));
}

#[tokio::test]
async fn target_ops_with_cap_bounds_the_collect_bundle() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let binding = binding();
    world
        .targets(&cli)
        .prepare(&binding, &world.prepare_request())
        .await
        .expect("the seed");
    world.commit_in_clone(&[("a.txt", "a\n")], "a");

    let refusal = world
        .targets(&cli)
        .with_cap(1)
        .collect(&binding, &world.collect_request())
        .await
        .expect_err("past the cap");
    assert!(
        matches!(
            &refusal,
            CollectRefusal::Channel(ChannelError::OverCap { cap: 1, .. })
        ),
        "{refusal:?}"
    );
    assert_eq!(world.local(), None);
}
