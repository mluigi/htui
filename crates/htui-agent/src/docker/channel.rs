//! The [`TargetChannel`] into one container (MOD-44 plan P5, P6).
//!
//! Every exec is `docker exec [-i] -w <workdir> <ctr> sh -c "$EXEC_WRAPPER" htui-exec <token>
//! <argv…>`, with no `--` after the container (docker would run it as the command). The wrapper
//! records its pid under the token, so a deadline or the stdout cap can kill the command's whole
//! process group inside the container with a second exec, [`KILL_SCRIPT`]: killing the local
//! `docker` client alone leaves the command running in the container. A session's launch
//! (MOD-44 P21) shares the pid file, so [`KILL_SCRIPT`] and [`SIGNAL_SCRIPT`] reach it too.

use std::time::Duration;

use super::cli::{DockerCli, classify};
use super::escape_controls;
use crate::launch::StopSignal;
use crate::target_channel::{
    ChannelError, ChannelFuture, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};

/// The `sh -c` script every exec runs under: `$0` is `htui-exec`, `$1` the token, the rest the
/// command.
///
/// It answers 127 with `htui-exec: <prog>: not found` when the program is not on the
/// container's `PATH` (a `Spawn` error, see [`classify`]), records its pid in
/// `${TMPDIR:-/tmp}/htui-exec-<token>.pid`, runs the command and passes its exit through. The
/// process `docker exec` starts leads its own session and group (runc calls `setsid` for it), so
/// that pid is the group [`KILL_SCRIPT`] kills.
pub const EXEC_WRAPPER: &str = r#"t=$1; shift; p="${TMPDIR:-/tmp}/htui-exec-$t.pid"
command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
echo $$ >"$p"; "$@"; s=$?; rm -f "$p"; exit $s"#;

/// The `sh -c` script of the kill exec: `$0` is `htui-kill`, `$1` the token. It kills the group
/// [`EXEC_WRAPPER`] recorded and removes its pid file; with no pid file the command already
/// ended, and it answers 0.
pub const KILL_SCRIPT: &str = r#"p="${TMPDIR:-/tmp}/htui-exec-$1.pid"
[ -f "$p" ] || exit 0
kill -s KILL -- -"$(cat "$p")"; s=$?; rm -f "$p"; exit $s"#;

/// The `sh -c` script of the signal exec (MOD-44 P21): `$0` is `htui-signal`, `$1` the token,
/// `$2` the signal's name (`INT`, `TERM`). It signals the group [`EXEC_WRAPPER`] (or a session's
/// wrapper) recorded; with no pid file the command already ended, and it answers 0.
pub const SIGNAL_SCRIPT: &str = r#"p="${TMPDIR:-/tmp}/htui-exec-$1.pid"
[ -f "$p" ] || exit 0
kill -s "$2" -- -"$(cat "$p")""#;

/// `exec <container> sh -c <KILL_SCRIPT> htui-kill <token>`: docker's arguments for the kill of
/// the group recorded under `token`.
#[must_use]
pub fn kill_argv(container: &str, token: &str) -> Vec<String> {
    [
        "exec",
        container,
        "sh",
        "-c",
        KILL_SCRIPT,
        "htui-kill",
        token,
    ]
    .map(str::to_owned)
    .into()
}

/// `exec <container> sh -c <SIGNAL_SCRIPT> htui-signal <token> <INT|TERM>`: docker's arguments
/// for sending `signal` to the group recorded under `token`.
#[must_use]
pub fn signal_argv(container: &str, token: &str, signal: StopSignal) -> Vec<String> {
    let name = match signal {
        StopSignal::Interrupt => "INT",
        StopSignal::Terminate => "TERM",
    };
    [
        "exec",
        container,
        "sh",
        "-c",
        SIGNAL_SCRIPT,
        "htui-signal",
        token,
        name,
    ]
    .map(str::to_owned)
    .into()
}

/// How long the kill exec may take; past it the kill is abandoned with a warning, and removing
/// the container at the run's end is the backstop.
pub const KILL_TIMEOUT: Duration = Duration::from_secs(10);

/// The parts of one `docker exec` argv, from one builder, so every exec (the channel's, the
/// root `chown`, a session's launch with `-e NAME`) is shaped alike.
#[derive(Debug, Clone, Copy)]
pub struct DockerExec<'a> {
    /// The container's name.
    pub container: &'a str,
    /// The working directory inside it (`-w`).
    pub workdir: &'a str,
    /// `-u <user>`, when the exec is not the container's own user.
    pub user: Option<&'a str>,
    /// `-e NAME` for each: docker copies the value from the client's environment.
    pub env_names: &'a [String],
    /// `-i`: the command reads stdin. Given only for a [`StdinFrom::File`]; without it the
    /// command reads end of file at once.
    pub stdin: bool,
    /// The `sh -c` script the command runs under: [`EXEC_WRAPPER`] for the channel, the session
    /// wrapper for a launch (MOD-44 P21).
    pub wrapper: &'a str,
    /// The wrapper's `$0`: `htui-exec` for the channel, `htui-session` for a launch.
    pub name: &'a str,
}

impl DockerExec<'_> {
    /// `exec [-i] -w <workdir> [-u <user>] [-e NAME…] <container> sh -c <wrapper> <name> <token>
    /// <command…>`: docker's arguments, without the program.
    #[must_use]
    pub fn argv(&self, token: &str, command: &[String]) -> Vec<String> {
        let mut argv = vec!["exec".to_owned()];
        if self.stdin {
            argv.push("-i".to_owned());
        }
        argv.extend(["-w".to_owned(), self.workdir.to_owned()]);
        if let Some(user) = self.user {
            argv.extend(["-u".to_owned(), user.to_owned()]);
        }
        for name in self.env_names {
            argv.extend(["-e".to_owned(), name.clone()]);
        }
        argv.extend(
            [self.container, "sh", "-c", self.wrapper, self.name, token].map(str::to_owned),
        );
        argv.extend(command.iter().cloned());
        argv
    }
}

/// A [`TargetChannel`] into one running container, through the docker CLI.
///
/// Every exec runs in `workdir` (a run's is [`RUN_ROOT`](super::RUN_ROOT)), so a relative path
/// resolves against it. Docker's own failures (a missing or stopped container, a daemon that is
/// down, a program not in the image) are [`ChannelError`]s, never exit codes; a classified exec
/// removes the [`StdoutTo::File`] it created.
#[derive(Debug, Clone)]
pub struct DockerChannel {
    cli: DockerCli,
    container: String,
    workdir: String,
}

impl DockerChannel {
    /// The channel into `container`, running every exec in `workdir`.
    #[must_use]
    pub fn new(cli: DockerCli, container: String, workdir: String) -> Self {
        Self {
            cli,
            container,
            workdir,
        }
    }

    async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        if spec.argv.is_empty() {
            return Err(ChannelError::Spawn(format!(
                "{}: an empty argv names no program",
                spec.verb
            )));
        }
        let token = uuid::Uuid::new_v4().to_string();
        let exec = DockerExec {
            container: &self.container,
            workdir: &self.workdir,
            user: None,
            env_names: &[],
            stdin: matches!(spec.stdin, StdinFrom::File { .. }),
            wrapper: EXEC_WRAPPER,
            name: "htui-exec",
        };
        let docker = ExecSpec {
            verb: spec.verb,
            argv: exec.argv(&token, &spec.argv),
            stdin: spec.stdin.clone(),
            stdout: spec.stdout.clone(),
            timeout: spec.timeout,
        };
        match self.cli.run_spec(&docker).await {
            Ok(out) => match classify(out.code, &out.stderr, &self.container) {
                None => Ok(out),
                Some(err) => {
                    if let StdoutTo::File { path, .. } = &spec.stdout {
                        let _ = std::fs::remove_file(path);
                    }
                    Err(err)
                }
            },
            Err(err @ (ChannelError::TimedOut { .. } | ChannelError::OverCap { .. })) => {
                self.kill(spec.verb, &token).await;
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// The kill exec of plan P5, best effort: a failure is a warning.
    async fn kill(&self, verb: &'static str, token: &str) {
        stop_exec(
            &self.cli,
            &self.container,
            verb,
            "kill",
            kill_argv(&self.container, token),
        )
        .await;
    }
}

/// One stop exec (a kill or a signal) into `container` under [`KILL_TIMEOUT`], best effort: a
/// failure is a warning naming `verb` (what was stopped) and `what` (`kill`, `signal`), because
/// removing the container at the run's end is the backstop.
pub(super) async fn stop_exec(
    cli: &DockerCli,
    container: &str,
    verb: &str,
    what: &'static str,
    argv: Vec<String>,
) {
    let spec = ExecSpec {
        verb: what,
        argv,
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: KILL_TIMEOUT,
    };
    match cli.run_spec(&spec).await {
        Ok(out) if out.ok() => {}
        Ok(out) => tracing::warn!(
            container = %container,
            verb,
            what,
            code = ?out.code,
            stderr = %escape_controls(out.stderr.trim()),
            "the stop inside the container failed; removing the container is the backstop"
        ),
        Err(error) => tracing::warn!(
            container = %container,
            verb,
            what,
            %error,
            "the stop inside the container did not run; removing the container is the backstop"
        ),
    }
}

impl TargetChannel for DockerChannel {
    fn describe(&self) -> String {
        format!("container {}", self.container)
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        Box::pin(self.run(spec))
    }
}
