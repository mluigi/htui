//! MOD-132 M2 T2: [`ChannelTargets`], the real [`TargetOps`], over the test-only
//! [`StandInChannel`] and real `git` (plan P3, P4, P7).
//!
//! Every case opens with [`skip_without_git`] and passes on a box without one.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};

use htui_agent::placement::TargetSession;
use htui_agent::target_channel::{
    Canned, ChannelError, STAND_IN_MARKER, StandInChannel, TargetChannel,
};
use htui_core::model::{
    Isolation, RepoId, RunId, StepId, Target, TargetBinding, TargetId, TargetKind,
};
use htui_orch::fake::{FakeIsolator, FakeTargets, FakeVerifier};
use htui_orch::isolate::IsolateError;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::git::{Cli, SCRUBBED_ENV, branch_target};
use htui_orch::skip_without_git;
use htui_orch::target::collect::{CollectOutcome, CollectRefusal, Consent};
use htui_orch::target::isolate::clone_missing;
use htui_orch::target::ops::{
    ChannelTargets, CollectRepo, NoSnapshots, OpsFuture, PlaceRepo, PrepareRepo, RunHost, RunPlace,
    TargetOps, no_checkout_here, run_branch, target_dir,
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
            probed_by: None,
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
            Box::new(move |_, _| Ok(Arc::clone(&channel))),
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
            run: self.run,
            repo: self.repo,
            base_branch: self.base_branch(),
            remote_url: None,
            target_dir: self.dir(),
            run_branch: run_branch(self.run),
        }
    }

    fn collect_request(&self) -> CollectRepo {
        CollectRepo {
            run: self.run,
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
        Box::new(|binding: &TargetBinding, _| {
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

/// MOD-44 P10: one call a [`RecordingHost`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HostSaw {
    Open(TargetId, RunId),
    Release(RunId),
    Held,
    Session(RunId),
}

/// A [`RunHost`] that records every call and answers from its fields.
#[derive(Debug, Default)]
struct RecordingHost {
    saw: Mutex<Vec<HostSaw>>,
    open: Option<String>,
    held: Vec<RunId>,
    /// The sessions `session` answers, first to last; `None` once they run out.
    sessions: Mutex<VecDeque<TargetSession>>,
}

impl RecordingHost {
    fn saw(&self) -> Vec<HostSaw> {
        self.saw.lock().expect("no panic holds the lock").clone()
    }

    fn record(&self, call: HostSaw) {
        self.saw.lock().expect("no panic holds the lock").push(call);
    }
}

impl RunHost for RecordingHost {
    fn open<'a>(
        &'a self,
        binding: &'a TargetBinding,
        run: RunId,
    ) -> OpsFuture<'a, Result<(), String>> {
        self.record(HostSaw::Open(binding.target.id, run));
        let answer = self.open.clone().map_or(Ok(()), Err);
        Box::pin(std::future::ready(answer))
    }

    fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>> {
        self.record(HostSaw::Release(run));
        Box::pin(std::future::ready(Ok(())))
    }

    fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>> {
        self.record(HostSaw::Held);
        Box::pin(std::future::ready(Ok(self.held.clone())))
    }

    fn session(&self, run: RunId) -> Option<TargetSession> {
        self.record(HostSaw::Session(run));
        self.sessions
            .lock()
            .expect("no panic holds the lock")
            .pop_front()
    }
}

/// [`ChannelTargets`] whose factory never makes a channel: the lifecycle reaches no target.
fn no_channel_targets(world: &World, cli: &Cli) -> ChannelTargets {
    ChannelTargets::new(
        Box::new(|_, _| Err(ChannelError::Unreachable("no channel here".to_owned()))),
        cli.clone(),
        BTreeMap::from([(world.repo, world.host.clone())]),
        world.scratch.clone(),
        |_| PathBuf::from("/nowhere"),
    )
}

/// MOD-44 P10: with a host, `open`, `release` and `held` are forwarded with the binding and the
/// run, and the host's answers are theirs.
#[tokio::test]
async fn target_ops_with_a_host_forwards_open_release_and_held() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let other = RunId::new();
    let host = Arc::new(RecordingHost {
        held: vec![world.run, other],
        ..RecordingHost::default()
    });
    let targets = no_channel_targets(&world, &cli).with_host(Arc::clone(&host) as Arc<dyn RunHost>);
    let binding = binding();

    targets
        .open(&binding, world.run)
        .await
        .expect("the host opens");
    targets.release(other).await.expect("the host releases");
    assert_eq!(
        targets.held().await.expect("the host answers"),
        [world.run, other]
    );
    assert_eq!(
        host.saw(),
        [
            HostSaw::Open(binding.target.id, world.run),
            HostSaw::Release(other),
            HostSaw::Held,
        ]
    );

    let refusing = Arc::new(RecordingHost {
        open: Some("the container would not start".to_owned()),
        ..RecordingHost::default()
    });
    let targets = no_channel_targets(&world, &cli).with_host(refusing as Arc<dyn RunHost>);
    assert_eq!(
        targets.open(&binding, world.run).await,
        Err("the container would not start".to_owned()),
        "the host's refusal is the sentence"
    );
}

/// MOD-44 P10: without a host, `open` and `release` are `Ok` and `held` is empty (the stand-in's
/// behaviour).
#[tokio::test]
async fn target_ops_without_a_host_open_and_release_are_no_ops() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = no_channel_targets(&world, &cli);
    assert_eq!(targets.open(&binding(), world.run).await, Ok(()));
    assert_eq!(targets.release(world.run).await, Ok(()));
    assert_eq!(targets.held().await, Ok(Vec::new()));
}

/// MOD-44 P10: the factory is handed the request's run, at prepare and at collect.
#[tokio::test]
async fn target_ops_the_factory_receives_the_requests_run() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let seen: Arc<Mutex<Vec<RunId>>> = Arc::default();
    let record = Arc::clone(&seen);
    let targets = ChannelTargets::new(
        Box::new(move |_, run| {
            record.lock().expect("no panic holds the lock").push(run);
            Err(ChannelError::Unreachable("no channel here".to_owned()))
        }),
        cli.clone(),
        BTreeMap::from([(world.repo, world.host.clone())]),
        world.scratch.clone(),
        |_| PathBuf::from("/nowhere"),
    );
    let mut prepare = world.prepare_request();
    let other = RunId::new();
    prepare.run = other;
    targets
        .prepare(&binding(), &prepare)
        .await
        .expect_err("no channel");
    targets
        .collect(&binding(), &world.collect_request())
        .await
        .expect_err("no channel");
    assert_eq!(
        *seen.lock().expect("no panic holds the lock"),
        [other, world.run]
    );
}

/// MOD-44 P28: `ChannelTargets::place` answers one place per run, the same until `release`
/// drops it, the stand-in's included; a host's `session` rides along.
#[tokio::test]
async fn target_ops_place_is_cached_per_run_and_dropped_at_release() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let host = Arc::new(RecordingHost::default());
    let targets = world
        .targets(&cli)
        .with_host(Arc::clone(&host) as Arc<dyn RunHost>);
    let binding = binding();
    let repos = [PlaceRepo {
        repo: world.repo,
        name: "core".to_owned(),
        clone: world.dir(),
    }];

    let first = targets
        .place(&binding, world.run, &repos)
        .await
        .expect("a place")
        .expect("a channel target is never on this box");
    let again = targets
        .place(&binding, world.run, &repos)
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        Arc::ptr_eq(&first.isolator, &again.isolator),
        "cached per run"
    );
    assert!(Arc::ptr_eq(&first.verifier, &again.verifier));
    assert!(first.session.is_none(), "the recording host has no session");

    let other = targets
        .place(&binding, RunId::new(), &repos)
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        !Arc::ptr_eq(&first.isolator, &other.isolator),
        "one per run"
    );

    targets.release(world.run).await.expect("released");
    let after = targets
        .place(&binding, world.run, &repos)
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        !Arc::ptr_eq(&first.isolator, &after.isolator),
        "release drops the run's place"
    );
    assert!(
        first.snapshots.snapshot("htui-runs").await.is_err(),
        "no snapshots before T6"
    );
}

/// MOD-44 R1 O-M1, O-L2: `place_held` (a release path's) answers the run's place when it holds
/// one, else one made for the call and kept by nobody, with no session: a later `place` over the
/// run's whole scope is made afresh and knows every repo, and no release asks the host for a
/// session (which binds the relay).
#[tokio::test]
async fn target_ops_place_held_is_kept_by_nobody_and_asks_for_no_session() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let host = Arc::new(RecordingHost::default());
    let targets = world
        .targets(&cli)
        .with_host(Arc::clone(&host) as Arc<dyn RunHost>);
    let binding = binding();
    let other = RepoId::new();
    let one = [PlaceRepo {
        repo: world.repo,
        name: "core".to_owned(),
        clone: world.dir(),
    }];
    let both = [
        one[0].clone(),
        PlaceRepo {
            repo: other,
            name: "docs".to_owned(),
            clone: target_dir(world.run, other),
        },
    ];

    let held = targets
        .place_held(&binding, world.run, &one)
        .await
        .expect("a place")
        .expect("a channel target is never on this box");
    assert!(held.session.is_none(), "a release spawns nothing");
    assert_eq!(host.saw(), [], "no session was asked for");
    let step = StepId::new();
    let refused = held
        .isolator
        .prepare(world.run, step, &[other], Isolation::Worktree, None)
        .await
        .expect_err("the held place knows one repo");
    assert!(
        matches!(&refused, IsolateError::Refused(why) if *why == clone_missing(other)),
        "{refused:?}"
    );

    let placed = targets
        .place(&binding, world.run, &both)
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        !Arc::ptr_eq(&held.isolator, &placed.isolator),
        "the held place was kept by nobody"
    );
    let answer = placed
        .isolator
        .prepare(world.run, step, &[other], Isolation::Worktree, None)
        .await;
    assert!(
        !matches!(&answer, Err(IsolateError::Refused(why)) if *why == clone_missing(other)),
        "the run's place knows both repos: {answer:?}"
    );
    let again = targets
        .place_held(&binding, world.run, &one)
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        Arc::ptr_eq(&placed.isolator, &again.isolator),
        "a held place is the run's"
    );
    assert_eq!(
        host.saw(),
        [HostSaw::Session(world.run)],
        "only `place` asked for a session"
    );
}

/// MOD-44 R1 O-M2: a run's session is read again before each of its sessions, so a relay the
/// host could not bind when the place was made is there for a later session.
#[cfg(unix)]
#[tokio::test]
async fn target_ops_session_is_read_again_before_each_session() {
    use htui_agent::placement::RelayView;
    use htui_agent::placement::testkit::Hop;

    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let session = |relay: bool| TargetSession {
        decorator: Hop::new(),
        mcp_dir: None,
        relay: relay.then(|| RelayView {
            binary: "/htui/helper".to_owned(),
            address: "/htui/relay.sock".to_owned(),
        }),
    };
    let host = Arc::new(RecordingHost {
        sessions: Mutex::new(VecDeque::from([session(false), session(true)])),
        ..RecordingHost::default()
    });
    let targets = world
        .targets(&cli)
        .with_host(Arc::clone(&host) as Arc<dyn RunHost>);
    let place = targets
        .place(&binding(), world.run, &[])
        .await
        .expect("a place")
        .expect("a place");
    assert!(
        place
            .session
            .as_ref()
            .expect("the host gives one")
            .relay
            .is_none(),
        "the relay was not open when the place was made"
    );
    let next = targets
        .session(world.run, &place)
        .expect("the host gives one");
    assert!(next.relay.is_some(), "read again, the relay is there");
    assert_eq!(
        host.saw(),
        [HostSaw::Session(world.run), HostSaw::Session(world.run)]
    );

    // `FakeTargets` answers the place's own.
    let fake = FakeTargets::new();
    assert!(
        fake.session(world.run, &place)
            .expect("the place's")
            .relay
            .is_none()
    );
}

/// MOD-44 P28: a channel the factory cannot make is the place's sentence.
#[tokio::test]
async fn target_ops_place_without_a_channel_is_the_sentence() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let targets = no_channel_targets(&world, &cli);
    assert_eq!(
        targets
            .place(&binding(), world.run, &[])
            .await
            .expect_err("no channel"),
        "no channel here"
    );
}

/// MOD-44 P28: `FakeTargets` is on this box unless a case gives it a place.
#[tokio::test]
async fn target_ops_fake_targets_place_is_none_unless_given_one() {
    let targets = FakeTargets::new();
    let run = RunId::new();
    assert!(
        targets
            .place(&binding(), run, &[])
            .await
            .expect("the fake answers")
            .is_none()
    );
    let place = RunPlace {
        isolator: Arc::new(FakeIsolator::new()),
        verifier: Arc::new(FakeVerifier::new()),
        snapshots: Arc::new(NoSnapshots),
        session: None,
    };
    let targets = targets.with_place(place.clone());
    let given = targets
        .place(&binding(), run, &[])
        .await
        .expect("the fake answers")
        .expect("the given place");
    assert!(Arc::ptr_eq(&given.isolator, &place.isolator));
}
