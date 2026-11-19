//! The [`TargetChannel`] into one container (MOD-44 plan P5, P6).
//!
//! Every exec is `docker exec [-i] -w <workdir> <ctr> sh -c "$EXEC_WRAPPER" htui-exec <token>
//! <argv…>`, with no `--` after the container (docker would run it as the command). The wrapper
//! records its pid under the token, so a deadline or the stdout cap can kill the command's whole
//! process group inside the container with a second exec, [`KILL_SCRIPT`]: killing the local
//! `docker` client alone leaves the command running in the container. A session's launch
//! (MOD-44 P21) shares the pid file, so [`KILL_SCRIPT`] and [`SIGNAL_SCRIPT`] reach it too.
//!
//! The pid file's place is fixed, `/tmp/htui-exec-<token>.pid`, never the exec's `TMPDIR`
//! (MOD-44 R1 A-M4): a session given its own `TMPDIR` would write it where the kill exec, which
//! carries no environment of the session's, never looks.

use std::time::Duration;

use super::cli::{DockerCli, classify_exec, strip_started};
use super::escape_controls;
use crate::launch::StopSignal;
use crate::target_channel::{
    ChannelError, ChannelFuture, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};

/// The `sh -c` script every exec runs under: `$0` is `htui-exec`, `$1` the token, the rest the
/// command.
///
/// It answers 127 with `htui-exec: <prog>: not found` when the program is not on the
/// container's `PATH` (a `Spawn` error, see [`classify_exec`]), records its pid in
/// `/tmp/htui-exec-<token>.pid`, answers 137 without running the command when a kill came first
/// (MOD-44 R1 A-L1), writes [`STARTED`](super::cli::STARTED) as its first line on stderr
/// (MOD-44 R1 A-H1: every later line is the command's), runs the command and passes its exit
/// through. The process `docker exec` starts leads its own session and group (runc calls `setsid`
/// for it), so that pid is the group [`KILL_SCRIPT`] kills.
pub const EXEC_WRAPPER: &str = concat!("t=$1; shift; p=/tmp/htui-exec-$t.pid\n", wrapper_tail!());

/// The `sh -c` script of the kill exec: `$0` is `htui-kill`, `$1` the token. It kills the group
/// [`EXEC_WRAPPER`] recorded and removes its pid file.
///
/// With no pid (none yet, or one that vanished or is still empty: the M1 race) it leaves a
/// `.killed` mark the wrapper honours before it runs the command (MOD-44 R1 A-L1), reads once
/// more for a wrapper that recorded meanwhile, and otherwise answers 0: the command already
/// ended, or never starts.
pub const KILL_SCRIPT: &str = r#"p=/tmp/htui-exec-$1.pid; g=$(cat "$p" 2>/dev/null)
if [ -z "$g" ]; then : >"$p.killed"; g=$(cat "$p" 2>/dev/null); [ -n "$g" ] || exit 0; fi
kill -s KILL -- "-$g"; s=$?; rm -f "$p" "$p.killed"; exit $s"#;

/// The `sh -c` script of the signal exec (MOD-44 P21): `$0` is `htui-signal`, `$1` the token,
/// `$2` the signal's name (`INT`, `TERM`). It signals the group [`EXEC_WRAPPER`] (or a session's
/// wrapper) recorded; with no pid (or an empty one) the command is not running, and it answers 0.
pub const SIGNAL_SCRIPT: &str = r#"g=$(cat "/tmp/htui-exec-$1.pid" 2>/dev/null); [ -n "$g" ] || exit 0
kill -s "$2" -- "-$g""#;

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
/// removes the [`StdoutTo::File`] it created. The wrapper's started line never reaches the
/// answer's stderr.
///
/// Every exec that does not come back with an answer (its deadline, the stdout cap, an I/O
/// failure, or its future dropped by a cancel) kills its group inside the container: killing the
/// local client alone would leave the command running there (MOD-44 R1 A-M1).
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
        let mut guard = KillGuard {
            channel: Some((self.clone(), spec.verb, token.clone())),
        };
        let answer = self.cli.run_spec(&docker).await;
        guard.channel = None;
        match answer {
            Ok(mut out) => match classify_exec(out.code, &out.stderr, &self.container) {
                None => {
                    out.stderr = strip_started(&out.stderr).1;
                    Ok(out)
                }
                Some(err) => {
                    if let StdoutTo::File { path, .. } = &spec.stdout {
                        let _ = std::fs::remove_file(path);
                    }
                    Err(err)
                }
            },
            // The client could not start, or docker refused before any exec: nothing runs there.
            Err(err @ (ChannelError::Unreachable(_) | ChannelError::Spawn(_))) => Err(err),
            Err(err) => {
                self.kill(spec.verb, &token).await;
                Err(err)
            }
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

/// Armed across one exec's client: dropped before the client came back (the exec's future was
/// dropped), it kills the command's group from a spawned task, as the probe's removal does.
struct KillGuard {
    channel: Option<(DockerChannel, &'static str, String)>,
}

impl Drop for KillGuard {
    fn drop(&mut self) {
        let Some((channel, verb, token)) = self.channel.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(crate::contained::spawn(async move {
                channel.kill(verb, &token).await;
            }));
        } else {
            tracing::warn!(
                container = %channel.container,
                verb,
                "a dropped exec outside a runtime could not kill its command; removing the \
                 container is the backstop"
            );
        }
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
