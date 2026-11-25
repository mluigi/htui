//! The [`TargetChannel`] to one ssh destination (MOD-131 plan P3, P5).
//!
//! Every exec is `ssh <options> -- <host> <command string>`, the command string being
//! `sh -c <SSH_EXEC_WRAPPER> htui-exec <token> <workdir> <argv…>` with every word quoted by
//! [`quote`]: ssh joins its arguments into one string that the remote login shell parses again.
//! The wrapper enters the working directory, records its process group under the token, so a
//! deadline or the stdout cap can kill the command's whole group on the remote with a second
//! exec, [`KILL_SCRIPT`]: killing the local `ssh` alone leaves the command running there.
//!
//! The pid file's place is `<SSH_PID_DIR>/htui-exec-<token>.pid`, a directory of the login
//! user's own that the wrapper makes `0700`, and the kill exec hands [`KILL_SCRIPT`] that
//! directory: never the remote's `TMPDIR` (MOD-44 R1 A-M4), nor its shared `/tmp`, where another
//! user who read the token in `/proc/*/cmdline` could plant the file first.

use std::path::PathBuf;

use super::SshDest;
use super::cli::{Forward, SshCli, classify_exec, strip_exited};
use crate::docker::escape_controls;
use crate::shell::quote;
use crate::target_channel::{
    ChannelError, ChannelFuture, ExecOutput, ExecSpec, KILL_SCRIPT, KILL_TIMEOUT, StdinFrom,
    StdoutTo, TargetChannel, started, strip_started,
};

/// [`SSH_PID_DIR`] as a literal, for `concat!`.
macro_rules! ssh_pid_dir {
    () => {
        "$HOME/.cache/htui/run"
    };
}

/// The remote directory of the ssh wrapper's pid files and kill marks, as shell text the remote
/// expands: a directory of the login user's own, under the login directory's `.cache` (MOD-131
/// M1 F2). [`SSH_EXEC_WRAPPER`] makes it `0700` before each use.
pub const SSH_PID_DIR: &str = ssh_pid_dir!();

/// The two lines every ssh wrapper runs once `$d` names its pid directory and `$w` its working
/// directory: `$d` made `0700` (126 with `htui-exec: cannot make <dir>`), then `$w` entered (126
/// with `htui-exec: cannot enter <dir>`, which [`classify_exec`] reads), as literal shell for
/// `concat!`. [`SSH_EXEC_WRAPPER`] and the session wrapper
/// ([`SSH_SESSION_WRAPPER`](super::launch::SSH_SESSION_WRAPPER)) both run them.
macro_rules! ssh_wrapper_dirs {
    () => {
        r#"{ mkdir -p "$d" && chmod 700 "$d"; } 2>/dev/null || { printf 'htui-exec: cannot make %s\n' "$d" >&2; exit 126; }
cd "$w" 2>/dev/null || { printf 'htui-exec: cannot enter %s\n' "$w" >&2; exit 126; }
"#
    };
}
pub(crate) use ssh_wrapper_dirs;

/// The tail of every ssh wrapper, as literal shell for `concat!`: docker's shared tail
/// (`crate::docker::wrapper_tail!`) with the ssh group line (its group read from `/proc`, the pid
/// file written under `set -C`, so one already there is never written over) and the exit line
/// ([`EXITED`](super::cli::EXITED)) a lost shared connection is told apart by.
///
/// `ssh_wrapper_tail!(proof)` is the session wrapper's (MOD-131 M2 F1 A-M2): before the pid
/// file, under the same `set -C`, it records the group's proof in `<pid file>.proof`, `<start>
/// <boot id>`: the leader's start time (field 22 of `/proc/<group>/stat`, read past the `comm`'s
/// last `) `) and `/proc/sys/kernel/random/boot_id`. Without either (no `/proc`) no proof is
/// written. The proof goes with the pid file: when the pid file is already there (126), when a
/// kill came first (137), and once the command ended.
/// [`SSH_KILL_SCRIPT`](super::launch::SSH_KILL_SCRIPT) reads it.
macro_rules! ssh_wrapper_tail {
    () => {
        $crate::docker::wrapper_tail!(
            r#"g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; set -C; { echo "$g" >"$p"; } 2>/dev/null || { printf 'htui-exec: %s is already there\n' "$p" >&2; exit 126; }; set +C"#,
            r#"printf 'htui-exec: exit %s\n' "$s" >&2; "#
        )
    };
    (proof) => {
        $crate::docker::wrapper_tail!(
            r#"g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; x=$(sed 's/.*) //' "/proc/$g/stat" 2>/dev/null | cut -d' ' -f20); y=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null); set -C; if [ -n "$x" ] && [ -n "$y" ]; then { echo "$x $y" >"$p.proof"; } 2>/dev/null || { printf 'htui-exec: %s is already there\n' "$p.proof" >&2; exit 126; }; fi; { echo "$g" >"$p"; } 2>/dev/null || { printf 'htui-exec: %s is already there\n' "$p" >&2; rm -f "$p.proof"; exit 126; }; set +C; [ ! -e "$p.killed" ] || rm -f "$p.proof""#,
            r#"rm -f "$p.proof"; printf 'htui-exec: exit %s\n' "$s" >&2; "#
        )
    };
}
pub(crate) use ssh_wrapper_tail;

/// The `sh -c` script every exec runs under: `$0` is `htui-exec`, `$1` the token, `$2` the
/// working directory, the rest the command.
///
/// It makes [`SSH_PID_DIR`] (`mkdir -p`, then `chmod 700`), or exits 126 with
/// `htui-exec: cannot make <dir>`; enters the working directory, or exits 126 with
/// `htui-exec: cannot enter <dir>`; then goes on as docker's wrapper does: 127 with
/// `htui-exec: <prog>: not found` when the program is not on the remote's `PATH`, its process
/// **group** recorded in `<SSH_PID_DIR>/htui-exec-<token>.pid` (read from `/proc`, so the kill
/// stays right when a login shell forks rather than execs; `$$` without `/proc`) under `set -C`,
/// so a file already there is never written over (126 with
/// `htui-exec: <file> is already there`, the command never run), 137 without running the
/// command when a kill came first, [`STARTED`](crate::target_channel::STARTED) on stderr, the
/// command, then [`EXITED`](super::cli::EXITED) with its status on stderr, and that status
/// passed through. sshd makes the remote command a session and group leader.
///
/// The exit line is how a started exit 255 is told apart: the command's when the line says 255,
/// else ssh's, the link lost (a client on a shared connection says nothing then). It follows the
/// command's last stderr byte, so it ends that line when the command left it open.
pub const SSH_EXEC_WRAPPER: &str = concat!(
    r#"t=$1; w=$2; shift 2; d=""#,
    ssh_pid_dir!(),
    r#""; p=$d/htui-exec-$t.pid
"#,
    ssh_wrapper_dirs!(),
    ssh_wrapper_tail!()
);

/// The command string of one exec: `sh -c <SSH_EXEC_WRAPPER> htui-exec <token> <workdir>
/// <argv…>`, every word quoted by [`quote`].
#[must_use]
pub fn command_string(token: &str, workdir: &str, argv: &[String]) -> String {
    let mut words = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        quote(SSH_EXEC_WRAPPER),
        "htui-exec".to_owned(),
        quote(token),
        quote(workdir),
    ];
    words.extend(argv.iter().map(|arg| quote(arg)));
    words.join(" ")
}

/// The command string of the kill exec for `token`: `sh -c <KILL_SCRIPT> htui-kill <token>
/// "<SSH_PID_DIR>"`, the last word double-quoted so the remote login shell expands its `$HOME`.
#[must_use]
pub fn kill_command(token: &str) -> String {
    format!(
        "sh -c {} htui-kill {} \"{SSH_PID_DIR}\"",
        quote(KILL_SCRIPT),
        quote(token)
    )
}

/// A [`TargetChannel`] to one ssh destination, through the ssh client on this box.
///
/// Every exec runs in `workdir` on the remote, relative to the login directory (the remote
/// `$HOME`); M1's is `.`, so MOD-132's relative `htui-runs/<run>/<repo>` resolves under it.
/// ssh's own failures (an unknown or changed host key, a refused login or forward, a host that
/// cannot be reached, a lost link) and the wrapper's (a program or directory that is not there,
/// no `sh`) are [`ChannelError`]s, never exit codes ([`classify_exec`]); a classified exec
/// removes the [`StdoutTo::File`] it created. The wrapper's started and exit lines never reach
/// the answer's stderr.
///
/// Every exec that does not come back with an answer (its deadline, the stdout cap, an I/O
/// failure, a link lost once it started, or its future dropped by a cancel) kills its group on
/// the remote with a second exec, best effort: killing the local client, or losing its link,
/// leaves the command running there.
#[derive(Debug, Clone)]
pub struct SshChannel {
    cli: SshCli,
    dest: SshDest,
    workdir: String,
    forwards: Vec<Forward>,
}

impl SshChannel {
    /// The channel to `dest`, running every exec in `workdir` on the remote.
    #[must_use]
    pub fn new(cli: SshCli, dest: SshDest, workdir: String) -> Self {
        Self {
            cli,
            dest,
            workdir,
            forwards: Vec::new(),
        }
    }

    /// This channel with one more forward on every exec: the socket `remote` on the remote
    /// (relative to the login directory) connects to `local` on this box while the exec runs.
    /// A remote sshd that refuses it answers [`ssh_forwarding_refused`](super::ssh_forwarding_refused).
    #[must_use]
    pub fn with_forward(mut self, remote: String, local: PathBuf) -> Self {
        self.forwards.push(Forward { remote, local });
        self
    }

    /// The destination this channel reaches.
    #[must_use]
    pub fn dest(&self) -> &SshDest {
        &self.dest
    }

    async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        if spec.argv.is_empty() {
            return Err(ChannelError::Spawn(format!(
                "{}: an empty argv names no program",
                spec.verb
            )));
        }
        let token = uuid::Uuid::new_v4().to_string();
        let command = command_string(&token, &self.workdir, &spec.argv);
        let ssh = ExecSpec {
            verb: spec.verb,
            argv: self.cli.exec_argv(&self.dest, &self.forwards, &command),
            stdin: spec.stdin.clone(),
            stdout: spec.stdout.clone(),
            timeout: spec.timeout,
        };
        let mut guard = KillGuard {
            channel: Some((self.clone(), spec.verb, token.clone())),
        };
        let answer = self.cli.run_spec_spawned(&ssh).await;
        guard.channel = None;
        match answer {
            Ok(mut out) => match classify_exec(out.code, &out.stderr, &self.dest) {
                None => {
                    out.stderr = strip_exited(&strip_started(&out.stderr).1);
                    Ok(out)
                }
                Some(err) => {
                    if let StdoutTo::File { path, .. } = &spec.stdout {
                        let _ = std::fs::remove_file(path);
                    }
                    // Once started, only a lost link is ssh's, and the command may run on.
                    if started(&out.stderr) {
                        self.kill(spec.verb, &token).await;
                    }
                    Err(err)
                }
            },
            // A client that never started (its stdin or stdout could not be opened, or the
            // program not run) ran nothing on the remote: no kill, so no kill mark left there.
            Err((err, spawned)) => {
                if spawned && !matches!(err, ChannelError::Unreachable(_) | ChannelError::Spawn(_))
                {
                    self.kill(spec.verb, &token).await;
                }
                Err(err)
            }
        }
    }

    /// The kill exec of plan P5 (the base options, no forwards) under [`KILL_TIMEOUT`], best
    /// effort: a failure is a warning.
    async fn kill(&self, verb: &'static str, token: &str) {
        let spec = ExecSpec {
            verb: "kill",
            argv: self.cli.exec_argv(&self.dest, &[], &kill_command(token)),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: KILL_TIMEOUT,
        };
        match self.cli.run_spec(&spec).await {
            Ok(out) if out.ok() => {}
            Ok(out) => tracing::warn!(
                dest = %self.dest,
                verb,
                code = ?out.code,
                stderr = %escape_controls(out.stderr.trim()),
                "the kill on the ssh target failed; the command may still be running there"
            ),
            Err(error) => tracing::warn!(
                dest = %self.dest,
                verb,
                %error,
                "the kill on the ssh target did not run; the command may still be running there"
            ),
        }
    }
}

/// Armed across one exec's client: dropped before the client came back (the exec's future was
/// dropped), it kills the command's group from a spawned task, as docker's does.
struct KillGuard {
    channel: Option<(SshChannel, &'static str, String)>,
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
                dest = %channel.dest,
                verb,
                "a dropped exec outside a runtime could not kill its command on the ssh target"
            );
        }
    }
}

impl TargetChannel for SshChannel {
    fn describe(&self) -> String {
        format!("{} over ssh", self.dest)
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        Box::pin(self.run(spec))
    }
}
