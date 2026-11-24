//! MOD-117 M3 T3b: the compose seam over a real child. [`SystemCompose`] runs a fake `docker`
//! script, written with `write_executable`, that logs its working directory, its argv and the
//! names of the env it saw, and answers by verb; nothing reaches a real docker.
//!
//! Real time throughout: a paused clock never meets these children.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use htui_agent::docker::cli::DockerCli;
use htui_core::model::WorkspaceId;
use htui_orch::components::{
    ComposeCall, ComposeCli as _, ComposeError, ComposeTarget, SystemCompose, compose_ps,
    compose_up,
};
use zeroize::Zeroizing;

use crate::write_executable::write_executable;

/// The password the cases hand to `up`.
const PASSWORD: &str = "f00dfeed0123456789abcdef";

/// The prelude every fake `docker` runs: one record per call in `<dir>/log`, its `cwd=`, each
/// `arg=` and each env `name=`, then `env-ok` when the password arrived in the env, then `---`.
const PRELUDE: &str = r#"#!/bin/sh
here=$(dirname "$0")
{
  echo "cwd=$(pwd)"
  for a in "$@"; do echo "arg=$a"; done
  env | sed -n 's/^\([A-Za-z_][A-Za-z0-9_]*\)=.*/name=\1/p'
  if [ "$HTUI_PW_DB" = "f00dfeed0123456789abcdef" ]; then echo "env-ok"; fi
  echo "---"
} >> "$here/log"
verb=""
for a in "$@"; do
  case "$a" in up|stop|ps|rm) verb="$a"; break ;; esac
done
"#;

/// A workspace folder with its `.htui/docker-compose.yml`, and a fake `docker` beside it whose
/// answer is `body` (after [`PRELUDE`]).
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(body: &str) -> Self {
        let dir = tempfile::tempdir().expect("a temp dir");
        std::fs::create_dir_all(dir.path().join("ws/.htui")).expect("make .htui");
        std::fs::write(
            dir.path().join("ws/.htui/docker-compose.yml"),
            "services: {}\n",
        )
        .expect("write the compose file");
        write_executable(&dir.path().join("bin/docker"), format!("{PRELUDE}{body}\n"));
        Self { dir }
    }

    fn compose(&self) -> SystemCompose {
        SystemCompose::at(DockerCli::at(self.dir.path().join("bin/docker")))
    }

    fn target(&self) -> ComposeTarget {
        ComposeTarget::of(WorkspaceId::new(), &self.dir.path().join("ws"))
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("bin/log")).unwrap_or_default()
    }
}

fn args_of(log: &str) -> Vec<&str> {
    log.lines()
        .filter_map(|line| line.strip_prefix("arg="))
        .collect()
}

fn password() -> Vec<(String, Zeroizing<String>)> {
    vec![("HTUI_PW_DB".to_owned(), Zeroizing::new(PASSWORD.to_owned()))]
}

#[tokio::test]
async fn a_missing_binary_is_no_docker() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let compose = SystemCompose::at(DockerCli::at(dir.path().join("no-docker")));
    let target = ComposeTarget::of(WorkspaceId::new(), dir.path());
    match compose_ps(&compose, &target).await {
        Err(ComposeError::NoDocker(said)) => {
            assert!(said.contains("no usable docker CLI"), "{said}");
        }
        other => panic!("expected NoDocker, got {other:?}"),
    }
}

#[tokio::test]
async fn an_up_reaches_the_binary_with_its_args() {
    let fake = Fixture::new("exit 0");
    let target = fake.target();
    compose_up(
        &fake.compose(),
        &target,
        &["db".to_owned(), "db-agy".to_owned()],
        &password(),
    )
    .await
    .expect("up exits 0");
    let log = fake.log();
    let file = fake.folder().join(".htui/docker-compose.yml");
    let file = file.display().to_string();
    assert_eq!(
        args_of(&log),
        [
            "compose",
            "-p",
            target.project.as_str(),
            "-f",
            file.as_str(),
            "up",
            "-d",
            "--wait",
            "--wait-timeout",
            "120",
            "db",
            "db-agy",
        ]
    );
    let cwd = std::fs::canonicalize(fake.folder().join(".htui")).expect("canonical .htui");
    let seen = log
        .lines()
        .find_map(|line| line.strip_prefix("cwd="))
        .map(|cwd| std::fs::canonicalize(Path::new(cwd)).expect("canonical cwd"));
    assert_eq!(seen, Some(cwd), "{log}");
    assert!(
        !log.lines().any(|line| line == "name=HTUI_QDRANT_API_KEY"),
        "{log}"
    );
}

#[tokio::test]
async fn the_password_is_in_the_env_never_the_argv() {
    let fake = Fixture::new("exit 0");
    compose_up(
        &fake.compose(),
        &fake.target(),
        &["db".to_owned()],
        &password(),
    )
    .await
    .expect("up exits 0");
    let log = fake.log();
    assert!(log.lines().any(|line| line == "name=HTUI_PW_DB"), "{log}");
    assert!(log.lines().any(|line| line == "env-ok"), "{log}");
    assert!(!log.contains(PASSWORD), "the value is in no argv: {log}");
}

#[tokio::test]
async fn ps_stdout_parses_rows() {
    let fake = Fixture::new(
        r#"if [ "$verb" = ps ]; then
  echo '{"Name":"htui-x-db-1","Service":"db","State":"running","Health":"healthy","Labels":"htui.component=c1,htui.workspace=w1"}'
  echo '{"Name":"htui-x-db-agy-1","Service":"db-agy","State":"exited","Health":""}'
fi
exit 0"#,
    );
    let rows = compose_ps(&fake.compose(), &fake.target())
        .await
        .expect("rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].service, "db");
    assert_eq!(rows[0].state, "running");
    assert_eq!(rows[0].health, "healthy");
    assert_eq!(rows[0].labels["htui.component"], "c1");
    assert_eq!(rows[1].state, "exited");
    let args = args_of(&fake.log()).join(" ");
    assert!(args.ends_with("ps --all --format json"), "{args}");
    assert!(
        args.contains(" -f "),
        "the file exists, so ps names it: {args}"
    );
}

#[tokio::test]
async fn a_slow_docker_is_killed_at_its_timeout() {
    let fake = Fixture::new("sleep 30\nexit 0");
    let call = ComposeCall {
        verb: "up",
        args: vec!["compose".to_owned(), "up".to_owned()],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        timeout: Duration::from_secs(1),
    };
    let started = Instant::now();
    let answer = fake.compose().run(&call).await;
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "killed at its deadline, not after the sleep: {:?}",
        started.elapsed()
    );
    match answer {
        Err(ComposeError::TimedOut(said)) => assert!(said.contains("up timed out"), "{said}"),
        other => panic!("expected TimedOut, got {other:?}"),
    }
}

#[tokio::test]
async fn a_nonzero_exit_is_failed() {
    let fake = Fixture::new("echo 'pulling db' >&2\necho 'service db failed to build' >&2\nexit 3");
    match compose_up(&fake.compose(), &fake.target(), &["db".to_owned()], &[]).await {
        Err(ComposeError::Failed { verb, code, detail }) => {
            assert_eq!((verb, code), ("up", Some(3)));
            assert_eq!(detail, "service db failed to build");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[tokio::test]
async fn a_down_daemon_is_unreachable() {
    let fake = Fixture::new(
        "echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?' >&2\nexit 1",
    );
    match compose_ps(&fake.compose(), &fake.target()).await {
        Err(ComposeError::Unreachable(said)) => {
            assert!(said.contains("docker daemon cannot be reached"), "{said}");
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
}
