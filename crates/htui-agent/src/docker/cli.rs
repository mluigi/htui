//! The `docker` client on this box: located, run under the shared supervision, and its own
//! failures told apart from a command's answer (MOD-44 plan P6, P7).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::{
    container_gone, container_stopped, docker_failed, docker_unreachable, escape_controls,
    no_docker_cli, program_not_found,
};
use crate::launch::ToolProbe;
use crate::probe::ProbeEnv;
use crate::target_channel::supervise::{Sink, open_stdin, spawn_supervised, supervise};
use crate::target_channel::{ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo};

/// How the docker client says it reached no daemon, after an optional `docker: `.
const DAEMON_DOWN: [&str; 3] = [
    "Cannot connect to the Docker daemon",
    "error during connect",
    "failed to connect to the docker API",
];

/// The docker CLI at one path.
///
/// The client inherits this process's environment minus `htui_core::secret::HTUI_OWN_ENV`: it
/// reads `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG` and `HOME` for its own configuration.
/// `docker exec` passes nothing of it into a container unless `-e NAME` asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerCli {
    program: PathBuf,
}

impl DockerCli {
    /// The docker CLI at `program`: the fake in tests, or a path a caller resolved.
    #[must_use]
    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// `docker` on `env`'s `PATH`, found by the box probe's own resolver. A `docker` shim that
    /// podman installs is found and used as docker; podman alone is not.
    ///
    /// # Errors
    /// [`ChannelError::Unreachable`] with [`no_docker_cli`] when no `docker` is on the `PATH`, or
    /// the lookup could not run.
    pub async fn locate(env: &ProbeEnv) -> Result<Self, ChannelError> {
        let probe = ToolProbe::Path {
            names: vec!["docker".to_owned()],
            version: None,
        };
        match crate::probe::resolve_tool(&probe, env).await {
            Ok(Some(found)) => Ok(Self::at(found.path)),
            Ok(None) => Err(ChannelError::Unreachable(no_docker_cli(
                "no `docker` on PATH",
            ))),
            Err(err) => Err(ChannelError::Unreachable(no_docker_cli(&format!(
                "the PATH lookup failed: {err}"
            )))),
        }
    }

    /// The client's path.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// `docker <args…>` on this box, stdin empty, stdout as a tail, under `timeout`.
    ///
    /// A non-zero exit is the verb's answer unless [`classify`] calls it docker's own failure:
    /// a daemon that is down, or a container that is gone or stopped (named from docker's
    /// message).
    ///
    /// # Errors
    /// What [`classify`] answers; [`ChannelError::Unreachable`] when the client cannot start;
    /// [`ChannelError::TimedOut`] past `timeout`.
    pub async fn run(
        &self,
        verb: &'static str,
        args: &[String],
        timeout: Duration,
    ) -> Result<ExecOutput, ChannelError> {
        let spec = ExecSpec {
            verb,
            argv: args.to_vec(),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout,
        };
        let out = self.run_spec(&spec).await?;
        match classify(out.code, &out.stderr, "") {
            Some(err) => Err(err),
            None => Ok(out),
        }
    }

    /// `docker <spec.argv…>` with the spec's stdin, stdout and deadline, through the shared
    /// supervision, **unclassified**: the caller classifies with the container it knows.
    ///
    /// A deadline or the cap kills the local client only; a channel owes the kill inside the
    /// container itself.
    pub(crate) async fn run_spec(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        let stdin = open_stdin(&spec.stdin)?;
        let sink = Sink::open(&spec.stdout)?;
        let build = || -> std::io::Result<tokio::process::Command> {
            let mut command = tokio::process::Command::new(&self.program);
            command.args(&spec.argv);
            for key in htui_core::secret::HTUI_OWN_ENV {
                command.env_remove(key);
            }
            command
                .stdin(if stdin.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            Ok(command)
        };
        let mut child = match spawn_supervised(build) {
            Ok(child) => child,
            Err(err) => {
                sink.discard();
                return Err(ChannelError::Unreachable(no_docker_cli(&format!(
                    "cannot run {}: {err}",
                    self.program.display()
                ))));
            }
        };
        supervise(spec, child.as_mut(), stdin, sink).await
    }
}

/// Docker's own failure in a client's exit, or `None` for the command's answer (plan P6).
///
/// Only the first non-empty stderr line of a non-zero exit is read, after an optional
/// `docker: ` prefix:
///
/// - `Cannot connect to the Docker daemon`, `error during connect` or `failed to connect to the
///   docker API`: [`ChannelError::Unreachable`] ([`docker_unreachable`]);
/// - `Error response from daemon: No such container: <name>` or `Error: No such container:
///   <name>` with exit 1: [`ChannelError::Unreachable`] ([`container_gone`]);
/// - a daemon error that says the container `is not running` or `is paused`:
///   [`ChannelError::Unreachable`] ([`container_stopped`]);
/// - exit 126 or 127 with `OCI runtime exec failed` (no `sh` in the image, or no working
///   directory): [`ChannelError::Spawn`] ([`docker_failed`]);
/// - exit 127 with the exec wrapper's own `htui-exec: <prog>: not found`:
///   [`ChannelError::Spawn`] ([`program_not_found`]).
///
/// `container` names the container in the sentences; when it is empty, the name docker gave is
/// used. Docker's text is escaped before it reaches a sentence.
#[must_use]
pub fn classify(code: Option<i32>, stderr: &str, container: &str) -> Option<ChannelError> {
    let code = code.filter(|code| *code != 0)?;
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let bare = line.strip_prefix("docker: ").unwrap_or(line);
    let named = |said: &str| {
        if container.is_empty() {
            escape_controls(said)
        } else {
            container.to_owned()
        }
    };

    if DAEMON_DOWN.iter().any(|prefix| bare.starts_with(prefix)) {
        return Some(ChannelError::Unreachable(docker_unreachable(
            &escape_controls(line),
        )));
    }
    let from_daemon = bare
        .strip_prefix("Error response from daemon: ")
        .or_else(|| bare.strip_prefix("Error: "));
    if let Some(said) = from_daemon {
        if let Some(name) = said.strip_prefix("No such container: ")
            && code == 1
        {
            return Some(ChannelError::Unreachable(container_gone(&named(
                name.trim(),
            ))));
        }
        if said.contains(" is not running") || said.contains(" is paused") {
            let name = said
                .split_once(' ')
                .map_or(said, |(_, rest)| rest)
                .split(" is ")
                .next()
                .unwrap_or(said);
            return Some(ChannelError::Unreachable(container_stopped(&named(name))));
        }
    }
    if matches!(code, 126 | 127) && bare.contains("OCI runtime exec failed") {
        return Some(ChannelError::Spawn(docker_failed(
            &format!("exec in container {}", named("")),
            &escape_controls(line),
        )));
    }
    if code == 127
        && let Some(program) = line
            .strip_prefix("htui-exec: ")
            .and_then(|rest| rest.strip_suffix(": not found"))
    {
        return Some(ChannelError::Spawn(program_not_found(
            &escape_controls(program),
            &named(""),
        )));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::classify;
    use crate::target_channel::ChannelError;

    const CTR: &str = "htui-run-x";

    fn unreachable(code: i32, stderr: &str) -> String {
        match classify(Some(code), stderr, CTR) {
            Some(ChannelError::Unreachable(said)) => said,
            other => panic!("{stderr:?}: expected Unreachable, got {other:?}"),
        }
    }

    fn spawn(code: i32, stderr: &str) -> String {
        match classify(Some(code), stderr, CTR) {
            Some(ChannelError::Spawn(said)) => said,
            other => panic!("{stderr:?}: expected Spawn, got {other:?}"),
        }
    }

    #[test]
    fn a_daemon_that_is_down_is_unreachable() {
        for stderr in [
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
            "docker: Cannot connect to the Docker daemon at tcp://h:2375. Is the docker daemon running?\n",
            "error during connect: Get \"http://%2F%2F.%2Fpipe%2Fdocker_engine/v1.24/containers/json\": open //./pipe/docker_engine: The system cannot find the file specified.\n",
            "failed to connect to the docker API at unix:///var/run/docker.sock; check if the path is correct and if the daemon is running: dial unix /var/run/docker.sock: connect: no such file or directory\n",
            "\n  \nCannot connect to the Docker daemon at unix:///x.sock.\nsecond line\n",
        ] {
            let said = unreachable(1, stderr);
            assert!(said.contains("docker daemon cannot be reached"), "{said}");
        }
    }

    #[test]
    fn a_missing_container_is_unreachable_and_named() {
        for stderr in [
            "Error response from daemon: No such container: htui-run-x\n",
            "Error: No such container: htui-run-x\n",
        ] {
            let said = unreachable(1, stderr);
            assert!(
                said.contains("container htui-run-x does not exist"),
                "{said}"
            );
        }
        // Without a container of its own, the sentence names the one docker named, escaped.
        match classify(
            Some(1),
            "Error response from daemon: No such container: odd\u{1b}name\n",
            "",
        ) {
            Some(ChannelError::Unreachable(said)) => {
                assert!(said.contains("container odd\\u{1b}name does"), "{said}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_stopped_or_paused_container_is_unreachable_and_named() {
        for stderr in [
            "Error response from daemon: container 3f2a9c is not running\n",
            "Error response from daemon: Container 3f2a9c is paused, unpause the container before exec\n",
        ] {
            let said = unreachable(1, stderr);
            assert_eq!(said, "container htui-run-x is not running");
        }
        match classify(
            Some(1),
            "Error response from daemon: container 3f2a9c is not running\n",
            "",
        ) {
            Some(ChannelError::Unreachable(said)) => {
                assert_eq!(said, "container 3f2a9c is not running");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_runtime_refusal_and_the_wrappers_not_found_are_spawn_errors() {
        let said = spawn(
            126,
            "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown\n",
        );
        assert!(said.contains("htui-run-x"), "{said}");
        assert!(said.contains("OCI runtime exec failed"), "{said}");
        spawn(
            127,
            "Error response from daemon: OCI runtime exec failed: exec failed: x: unknown\n",
        );

        let said = spawn(127, "htui-exec: git: not found\n");
        assert!(
            said.contains("git is not installed in container htui-run-x"),
            "{said}"
        );
    }

    #[test]
    fn lookalikes_and_zero_exits_pass_through() {
        for (code, stderr) in [
            // The command's own text, not docker's prefix.
            (1, "fatal: No such container: htui-run-x\n"),
            // Docker's text but the exit is not docker's.
            (
                128,
                "Error response from daemon: No such container: htui-run-x\n",
            ),
            (
                0,
                "Error response from daemon: No such container: htui-run-x\n",
            ),
            (
                0,
                "Cannot connect to the Docker daemon at unix:///x.sock.\n",
            ),
            // The wrapper's shape at another code, and 127 with other text.
            (1, "htui-exec: git: not found\n"),
            (127, "sh: 1: frobnicate: not found\n"),
            (127, ""),
            // A runtime line at an ordinary code.
            (1, "OCI runtime exec failed: whatever\n"),
            // Text further down never counts.
            (
                1,
                "fatal: boom\nError response from daemon: No such container: x\n",
            ),
            // `git` 128.
            (
                128,
                "fatal: not a git repository (or any of the parent directories): .git\n",
            ),
        ] {
            assert!(
                classify(Some(code), stderr, CTR).is_none(),
                "{code} {stderr:?} passes through"
            );
        }
        assert!(
            classify(None, "Cannot connect to the Docker daemon\n", CTR).is_none(),
            "a signal is the command's end, not docker's failure"
        );
    }
}
