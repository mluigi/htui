//! MOD-44 M1 T8: a docker target end to end against **real** docker and real `git`, the twin of
//! `target_docker`, which runs the same engine over the fake docker CLI.
//!
//! `#[ignore]` by default: every case needs a docker daemon this box can drive, and pulls its
//! image when it is absent. A box where `docker version` fails **skips** each case with the reason
//! printed, as one without `git` does ([`skip_without_git`]). Run them on a host with docker:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'
//! ```
//!
//! Under nextest they share the single-thread `live-docker` group (`.config/nextest.toml`); under
//! `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE` (a glibc image with `git`, by default
//! [`DEFAULT_IMAGE`]), read and never set. The target's probe is recorded with the image's real
//! ID through `record_target_probe`, as `target_docker` records the fake's; the helper the run
//! container binds is a stand-in that is never run. The graph's steps commit nothing (decision B),
//! so a case commits in the clone itself, through the run's channel into the container. A guard
//! removes every container and volume labelled with the case's target, even when the case fails.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::{LABEL_RUN, LABEL_TARGET, home_volume, run_name};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxProbe, COLLECT_KEY, COLLECT_POSITION, CollectState, Gate, IntegrateMode, Isolation, ItemId,
    ItemPatch, NewRepo, NewStepGraph, OsFamily, PREPARE_KEY, PREPARE_POSITION, PhaseId,
    RepoBoxPath, RepoId, RunCollect, RunId, RunStatus, SnapshotCandidate, Split, StepGraphId,
    StepGraphPhase, StepId, StepRole, StepStatus, TargetEdit, TargetId, TargetProbe,
    TargetProbeOutcome,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, WriteStore as _};
use htui_orch::command::{Command, CommandOutcome};
use htui_orch::engine::target::CollectReport;
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeOrchestrator, ScriptedStep};
use htui_orch::isolate::Clock as _;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::testkit::repo_with_one_commit;
use htui_orch::isolate::{GixIsolator, IsolatorConfig, RepoCheckout};
use htui_orch::secrets::RunSecrets;
use htui_orch::skip_without_git;
use htui_orch::target::docker::docker_targets;
use htui_orch::target::ops::{ChannelTargets, run_branch, target_dir};
use htui_orch::verify::{ShellVerifier, VERIFY_CLASS};

use crate::write_executable::write_executable;

/// One case at a time under `cargo test`: the cases share the daemon and this box's id.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The variable naming the glibc image with `git` the cases run in.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: Debian's with `git` (trixie, as `htui`'s live probe
/// needs for a helper built on glibc 2.39).
const DEFAULT_IMAGE: &str = "buildpack-deps:trixie-scm";

/// The branch collect moves on this box: `htui/item/<key>` of `FEAT-3`.
const LOCAL_BRANCH: &str = "htui/item/FEAT-3";

/// The name the fixture gives its repo.
const REPO_NAME: &str = "core";

/// The deadline of the case's own execs in the container.
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

fn image() -> String {
    std::env::var(IMAGE_VAR)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_IMAGE.to_owned())
}

/// `docker` on `PATH` when `docker version` answers; `None`, with the reason printed, otherwise.
fn docker_or_skip(case: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = std::env::split_paths(&path)
        .map(|dir| dir.join("docker"))
        .find(|candidate| candidate.is_file())
    else {
        eprintln!("{case}: skipped: no `docker` on PATH");
        return None;
    };
    match Process::new(&program)
        .arg("version")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(program),
        Ok(out) => {
            eprintln!(
                "{case}: skipped: `docker version` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(err) => {
            eprintln!("{case}: skipped: `docker version` did not run: {err}");
            None
        }
    }
}

/// `docker <args>` on this box, its output whatever it is.
fn docker(program: &Path, args: &[&str]) -> Output {
    Process::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("docker {args:?} did not run: {err}"))
}

/// `docker <args>`, which must succeed: its stdout, trimmed.
fn docker_ok(program: &Path, args: &[&str]) -> String {
    let out = docker(program, args);
    assert!(
        out.status.success(),
        "docker {args:?} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `image`'s ID, pulled first when it is absent from this box.
fn image_id(program: &Path, image: &str) -> String {
    let inspect = ["image", "inspect", "--format", "{{.Id}}", image];
    let out = docker(program, &inspect);
    if out.status.success() {
        return String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    docker_ok(program, &["pull", "--quiet", image]);
    docker_ok(program, &inspect)
}

/// An `Engine` over `$fix`'s store, graphs and driver, the production isolator and verifier,
/// and the docker [`ChannelTargets`], bound to `$engine` while `$body` is evaluated
/// (`target_docker`'s `with_engine`).
macro_rules! with_engine {
    ($fix:expr, |$engine:ident| $body:expr) => {{
        let fix: &Fixture = $fix;
        let graphs = fix.orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| fix.orch.driver_for_key(key);
        let scrubber = MinimalScrubber::new([]);
        let secrets = RunSecrets::none();
        let dead_walks = DeadWalks::new();
        let app = fix
            .orch
            .store
            .app_settings()
            .await
            .expect("MemStore never fails a read");
        let box_profile = fix
            .orch
            .store
            .box_profile(fix.orch.box_id())
            .await
            .expect("MemStore never fails a read")
            .expect("the demo fixture seeds this box");
        let $engine = Engine::new(EngineParts {
            store: &fix.orch.store,
            graphs: &graphs,
            isolator: &fix.isolator,
            verifier: &fix.verifier,
            clock: &fix.orch.clock,
            selector: &FirstCandidate,
            sink: &fix.orch,
            driver: &driver,
            policy: &htui_orch::ask_policy,
            control: &htui_orch::never_cancelled,
            scrubber: &scrubber,
            secrets: &secrets,
            app,
            box_profile,
            box_id: fix.orch.box_id(),
            owner: fix.orch.owner(),
            dead_walks: &dead_walks,
            user: fix.orch.user(),
            tails: htui_orch::Tails::Walk,
            tools: None,
            targets: Some(&fix.targets),
        });
        $body
    }};
}

/// One repository `core` (a `local` repo with a bare remote), this box's checkout of it,
/// `FEAT-3` ungated in `worktree` isolation, and the driven docker target over real docker,
/// probed into the live image.
struct Fixture {
    orch: FakeOrchestrator,
    /// Held for the case's lifetime: dropping it removes every directory below.
    _dir: tempfile::TempDir,
    core: RepoId,
    /// This box's checkout of `core`.
    path: PathBuf,
    /// `core`'s `main` when the fixture was built: every clone's base.
    head: String,
    /// The driven docker target.
    target: TargetId,
    program: PathBuf,
    host: Arc<DockerHost>,
    isolator: GixIsolator,
    verifier: ShellVerifier,
    targets: ChannelTargets,
    git: Cli,
}

impl Fixture {
    async fn new(git: &Cli, program: PathBuf) -> Self {
        let orch = FakeOrchestrator::demo();
        orch.store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
            .await
            .expect("the seeded run is queued and cancellable");
        orch.script("review", 1, ScriptedStep::review("approve", "fine"));

        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = std::fs::canonicalize(dir.path()).expect("the directory exists");
        let path = root.join(REPO_NAME);
        std::fs::create_dir_all(&path).expect("the repository directory is made");
        let head = repo_with_one_commit(&path);
        let remote = root.join("core.git");
        git_out(
            git,
            &root,
            &["init", "--quiet", "--bare", &remote.to_string_lossy()],
        )
        .await;
        git_out(
            git,
            &path,
            &[
                "push",
                "--quiet",
                "--",
                &remote.to_string_lossy(),
                "HEAD:refs/heads/main",
            ],
        )
        .await;
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).expect("a directory");
        // The run container binds a helper at `/opt/htui/bin/htui`; these cases never run it.
        let helper = root.join("bin").join("htui");
        write_executable(&helper, "#!/bin/sh\necho 'htui stand-in'\n");

        let core = RepoId::new();
        orch.store
            .create_repo(NewRepo {
                id: core,
                project_id: ids::PROJECT_HTUI,
                name: REPO_NAME.to_owned(),
                remote_url: Some(remote.to_string_lossy().into_owned()),
                default_branch: "main".to_owned(),
                is_primary: true,
            })
            .await
            .expect("the demo project has no repo yet");
        set_mode(&orch.store, core, IntegrateMode::Local).await;
        orch.store
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: core,
                box_id: ids::BOX,
                local_path: path.to_string_lossy().into_owned(),
                updated_at: htui_orch::engine::truncated(chrono::Utc::now()),
            })
            .await
            .expect("both ids name rows");
        repoint(&orch.store, ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(Isolation::Worktree);
            phase.gate = Gate::Never;
        })
        .await;

        let image = image();
        let digest = image_id(&program, &image);
        let (child, target) = orch.driven().await;
        let row = orch
            .store
            .target(target)
            .await
            .expect("MemStore never fails a read");
        let edited = orch
            .store
            .edit_target(
                target,
                row.updated_at,
                TargetEdit {
                    name: None,
                    locator: Some(serde_json::json!({ "image": image })),
                },
            )
            .await
            .expect("the target takes an image");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
        let at = orch.clock.now();
        orch.store
            .record_target_probe(&TargetProbe {
                target,
                at,
                outcome: TargetProbeOutcome::Probed {
                    child: BoxProbe {
                        box_id: child,
                        os_version: "live linux".to_owned(),
                        cpu: "live cpu".to_owned(),
                        ram_mb: None,
                        gpu_present: false,
                        gpu_vendor: None,
                        tools: Vec::new(),
                        probed_tags: Vec::new(),
                        htui_version: env!("CARGO_PKG_VERSION").to_owned(),
                        spec_digest: "0".repeat(64),
                        probed_at: at,
                    },
                    os_family: OsFamily::Linux,
                    arch: std::env::consts::ARCH.to_owned(),
                    image_digest: digest,
                },
            })
            .await
            .expect("the bound child takes the probe");

        let isolator = GixIsolator::new(IsolatorConfig {
            repos: BTreeMap::from([(
                core,
                RepoCheckout {
                    name: REPO_NAME.to_owned(),
                    local_path: path.clone(),
                    is_primary: true,
                },
            )]),
            scratch_root: root.join("trees"),
            copy_exclude: Vec::new(),
            copy_max_total_bytes: 1 << 30,
            box_id: orch.box_id(),
        })
        .expect("the scratch root is outside the checkout");
        let verifier = ShellVerifier::new(
            &BTreeMap::from([(VERIFY_CLASS.to_owned(), 1)]),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(htui_orch::isolate::SystemClock),
        );
        let host = Arc::new(DockerHost::new(
            DockerCli::at(&program),
            orch.box_id(),
            HostUser::current().expect("linux"),
            helper,
        ));
        let targets = docker_targets(
            Arc::clone(&host),
            git.clone(),
            BTreeMap::from([(core, path.clone())]),
            scratch,
        );
        Self {
            orch,
            _dir: dir,
            core,
            path,
            head,
            target,
            program,
            host,
            isolator,
            verifier,
            targets,
            git: git.clone(),
        }
    }

    /// `FEAT-3` enqueued on the driven target and claimed, parked at collect: prepare made the
    /// container and seeded the clone.
    async fn start(&self) -> RunId {
        let run = self
            .orch
            .enqueue_driven(ids::HTUI_FEAT_3)
            .await
            .expect("the driven target is runnable in tests");
        let outcome = with_engine!(self, |engine| engine.claim(run).await)
            .expect("the driven run is claimed");
        let CommandOutcome::Started { rest, .. } = outcome else {
            panic!("`claim` answers `Started`, not {outcome:?}");
        };
        assert_eq!(
            rest.run,
            RunStatus::AwaitingApproval,
            "parked at collect: {:?}",
            self.orch.run(run).await
        );
        run
    }

    /// `Command::Collect`, then the driving box's collect (this box drives).
    async fn collect(&self, run: RunId) -> CollectReport {
        let outcome = with_engine!(self, |engine| engine
            .dispatch(Command::Collect {
                run,
                consents: Vec::new()
            })
            .await)
        .expect("the run waits at collect");
        assert!(
            matches!(outcome, CommandOutcome::CollectRequested { run: requested } if requested == run),
            "{outcome:?}"
        );
        with_engine!(self, |engine| Box::pin(engine.collect_run(run)).await)
            .expect("the driving box collects")
    }

    /// `sh -c <script> sh <args…>` in the run's container, at `/htui`, which must exit 0:
    /// its stdout, trimmed.
    async fn sh_in(&self, run: RunId, script: &str, args: &[&str]) -> String {
        let mut argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
        ];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        let spec = ExecSpec {
            verb: "live",
            argv,
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: EXEC_TIMEOUT,
        };
        let out = self
            .host
            .channel(run)
            .exec(&spec)
            .await
            .expect("the exec runs");
        assert!(out.ok(), "{script}: {out:?}");
        out.stdout.trim().to_owned()
    }

    /// Commits `feature.txt` on the clone's run branch inside the container, where a
    /// transport's step would (decision B), and returns the new tip.
    async fn commit_in_clone(&self, run: RunId) -> String {
        self.sh_in(
            run,
            "cd \"$1\" && echo 'the work' > feature.txt && git add -- feature.txt && \
             git -c user.name=Agent -c user.email=agent@localhost commit --quiet -m 'the work' && \
             git rev-parse HEAD",
            &[&target_dir(run, self.core)],
        )
        .await
    }

    /// The run's only `run_collect` row, `core`'s.
    async fn collect_row(&self, run: RunId) -> RunCollect {
        let rows = self
            .orch
            .store
            .run_collects(run)
            .await
            .expect("MemStore never fails a read");
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.into_iter().next().expect("one row")
    }

    /// The branch `name` of this box's checkout, if it exists.
    async fn local(&self, name: &str) -> Option<String> {
        let argv = [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ];
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        let exited = self
            .git
            .run("oracle", &self.path, &argv, &[])
            .await
            .expect("git runs");
        exited.ok().then(|| exited.stdout.trim().to_owned())
    }

    /// This box's checkout as "nothing changed here" compares it: every ref but the walk's own
    /// step branches (`htui/<step>`, the isolator's, decision B), and its status with ignored
    /// files.
    async fn checkout_state(&self) -> (Vec<String>, String) {
        let refs = git_out(
            &self.git,
            &self.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
        .await;
        let refs = refs
            .lines()
            .filter(|line| {
                line.strip_prefix("refs/heads/htui/")
                    .and_then(|rest| rest.split_once(' '))
                    .is_none_or(|(name, _)| name.parse::<StepId>().is_err())
            })
            .map(str::to_owned)
            .collect();
        let status = git_out(
            &self.git,
            &self.path,
            &["status", "--porcelain", "--ignored"],
        )
        .await;
        (refs, status)
    }

    /// The status of the run's stage row `key`, and its position.
    async fn stage(&self, run: RunId, key: &str) -> Option<(i32, StepStatus)> {
        self.orch
            .steps(run)
            .await
            .into_iter()
            .find(|step| step.role == StepRole::Stage && step.node_key.as_deref() == Some(key))
            .map(|step| (step.position, step.status))
    }

    /// The run container's state, or `None` when docker has no such container.
    fn status(&self, run: RunId) -> Option<String> {
        let out = docker(
            &self.program,
            &[
                "container",
                "inspect",
                "--format",
                "{{.State.Status}}",
                &run_name(run),
            ],
        );
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Whether docker has the volume `name`.
    fn has_volume(&self, name: &str) -> bool {
        docker(&self.program, &["volume", "inspect", name])
            .status
            .success()
    }
}

impl Drop for Fixture {
    /// Removes every container, then every volume, labelled with the case's target.
    fn drop(&mut self) {
        let filter = format!("label={LABEL_TARGET}={}", self.target);
        for (list, remove) in [
            (&["ps", "-aq", "--filter"][..], &["rm", "-f"][..]),
            (&["volume", "ls", "-q", "--filter"], &["volume", "rm", "-f"]),
        ] {
            let mut args: Vec<&str> = list.to_vec();
            args.push(&filter);
            let Ok(out) = Process::new(&self.program)
                .args(&args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            else {
                continue;
            };
            let listed = String::from_utf8_lossy(&out.stdout).into_owned();
            for name in listed.split_whitespace() {
                let _ = Process::new(&self.program)
                    .args(remove)
                    .arg(name)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

/// `repo.integrate` written through the store's own writer.
async fn set_mode(store: &MemStore, repo: RepoId, mode: IntegrateMode) {
    let row = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == repo)
        .expect("the fixture made the repo");
    let outcome = store
        .update_repo(
            repo,
            row.updated_at,
            htui_core::model::RepoPatch {
                integrate: Some(Some(mode)),
                ..htui_core::model::RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// Repoints `item` at a clone of its graph whose phases `mutate` has edited (`target_docker`'s
/// helper, copied: that module's is private to it).
async fn repoint(store: &MemStore, item: ItemId, mutate: impl Fn(&mut StepGraphPhase)) {
    let row = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    let graph = store
        .resolve_graph(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the item resolves to a graph");
    let id = StepGraphId::new();
    let clone = store
        .create_step_graph(NewStepGraph {
            id,
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-docker-live-{id}", row.key),
            description: "a docker_live case's edit of the live graph".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        mutate(&mut edited);
        if edited.split != Split::Divide {
            edited.split = Split::for_fan_out(edited.fan_out);
        }
        store
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    store
        .update_item(
            item,
            row.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a docker_live case's edit of the live graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// `git <args>` in `repo` on this box, its stdout trimmed; a non-zero exit fails the case.
async fn git_out(git: &Cli, repo: &Path, args: &[&str]) -> String {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let exited = git.run("oracle", repo, &argv, &[]).await.expect("git runs");
    assert!(exited.ok(), "git {args:?} failed: {}", exited.stderr);
    exited.stdout.trim().to_owned()
}

/// The whole run in a real container: prepare makes `htui-run-<run>` and seeds the clone in its
/// run volume on the run branch at this box's `main`; this box's checkout is unchanged before
/// collect; a commit made through the channel comes home with collect; the run is `done`; and
/// its end removes the container and its volume, keeping the target's home volume.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_run_is_prepared_in_its_container_collected_and_removed() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("a_run_is_prepared_in_its_container_collected_and_removed")
    else {
        return;
    };
    let fix = Fixture::new(&git, program).await;
    let before = fix.checkout_state().await;

    let run = fix.start().await;
    let name = run_name(run);
    assert_eq!(fix.status(run).as_deref(), Some("running"));
    assert!(fix.has_volume(&name));
    assert_eq!(
        fix.stage(run, PREPARE_KEY).await,
        Some((PREPARE_POSITION, StepStatus::Done))
    );
    let dir = target_dir(run, fix.core);
    assert_eq!(
        fix.sh_in(run, "git -C \"$1\" symbolic-ref HEAD", &[&dir])
            .await,
        format!("refs/heads/{}", run_branch(run))
    );
    assert_eq!(
        fix.sh_in(run, "git -C \"$1\" rev-parse HEAD", &[&dir])
            .await,
        fix.head
    );
    let row = fix.collect_row(run).await;
    assert_eq!(
        (row.state, row.target_dir.as_str()),
        (CollectState::Waiting, dir.as_str())
    );

    // Nothing in this box's checkout changed before collect.
    assert_eq!(fix.checkout_state().await, before);
    assert_eq!(
        fix.stage(run, COLLECT_KEY).await,
        Some((COLLECT_POSITION, StepStatus::AwaitingApproval))
    );

    let tip = fix.commit_in_clone(run).await;
    let report = fix.collect(run).await;
    assert_eq!(report.rest.run, RunStatus::Done, "{report:?}");
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Done);
    assert_eq!(fix.collect_row(run).await.state, CollectState::Collected);
    assert_eq!(fix.local(LOCAL_BRANCH).await, Some(tip));

    // The run's end: no container, no run volume; the home volume stays for logins.
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert!(fix.has_volume(&home_volume(fix.target)));
    assert_eq!(fix.host.held_runs().await.expect("held"), Vec::new());
}

/// Cancelling a run parked at collect removes its real container and its volume.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn cancelling_a_parked_run_leaves_no_container() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(git) = skip_without_git!() else {
        return;
    };
    let Some(program) = docker_or_skip("cancelling_a_parked_run_leaves_no_container") else {
        return;
    };
    let fix = Fixture::new(&git, program).await;
    let before = fix.checkout_state().await;
    let run = fix.start().await;
    let name = run_name(run);
    assert_eq!(fix.status(run).as_deref(), Some("running"));

    let outcome = with_engine!(&fix, |engine| engine
        .dispatch(Command::CancelRun { run })
        .await)
    .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { .. }),
        "{outcome:?}"
    );
    assert_eq!(fix.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(fix.status(run), None, "the container is gone");
    assert!(!fix.has_volume(&name), "the run volume is gone");
    assert_eq!(fix.checkout_state().await, before);
    // The guard's listing is the oracle too: nothing of the run is labelled any more.
    let left = docker_ok(
        &fix.program,
        &["ps", "-aq", "--filter", &format!("label={LABEL_RUN}={run}")],
    );
    assert_eq!(left, "", "no container of the run is left");
}
