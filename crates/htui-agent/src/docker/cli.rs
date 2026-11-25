//! The `docker` client on this box: located, run under the shared supervision, and its own
//! failures told apart from a command's answer (MOD-44 plan P6, P7). Since MOD-131 M3 (plan P38)
//! it may be a remote machine's `docker` instead, reached through this box's `ssh`
//! ([`DockerCli::over_ssh`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use zeroize::Zeroizing;

use super::{
    container_gone, container_stopped, docker_failed, docker_unreachable, escape_controls,
    no_docker_cli, program_not_found,
};
use crate::launch::ToolProbe;
use crate::probe::ProbeEnv;
use crate::ssh::cli::SshCli;
use crate::ssh::remote_docker::{classify_transport, remote_docker_command};
use crate::ssh::{SshDest, no_ssh_cli, ssh_docker_compose_refused};
use crate::target_channel::supervise::{Sink, open_stdin, spawn_supervised, supervise};
use crate::target_channel::{ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, started};

/// Shared with the ssh channel since MOD-131 (plan P6); re-exported here, where MOD-44 put them.
pub use crate::target_channel::{STARTED, strip_started};

/// How the docker client says it reached no daemon, after an optional `docker: `.
pub(crate) const DAEMON_DOWN: [&str; 3] = [
    "Cannot connect to the Docker daemon",
    "error during connect",
    "failed to connect to the docker API",
];

/// The docker CLI at one path, on this box or (since MOD-131 M3) on a remote machine reached by
/// ssh.
///
/// The client inherits this process's environment minus `htui_core::secret::HTUI_OWN_ENV`: it
/// reads `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG` and `HOME` for its own configuration.
/// `docker exec` passes nothing of it into a container unless `-e NAME` asks.
///
/// Over ssh ([`over_ssh`](Self::over_ssh)), every call is this box's `ssh` client running the
/// remote login's `docker` under
/// [`REMOTE_DOCKER_WRAPPER`](crate::ssh::remote_docker::REMOTE_DOCKER_WRAPPER), through the
/// shared master: the ssh client inherits this process's environment minus `HTUI_OWN_ENV`, and
/// the remote `docker` the login's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerCli {
    program: PathBuf,
    via: Option<Box<(SshCli, SshDest)>>,
}

impl DockerCli {
    /// The docker CLI at `program`: the fake in tests, or a path a caller resolved.
    #[must_use]
    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            via: None,
        }
    }

    /// The `docker` on `dest`'s login `PATH`, reached through `ssh` (MOD-131 plan P35, P38): its
    /// [`program`](Self::program) is `docker`, the remote's.
    #[must_use]
    pub fn over_ssh(ssh: SshCli, dest: SshDest) -> Self {
        Self {
            program: PathBuf::from("docker"),
            via: Some(Box::new((ssh, dest))),
        }
    }

    /// The destination a client [`over_ssh`](Self::over_ssh) reaches; `None` on this box.
    #[must_use]
    pub fn remote(&self) -> Option<&SshDest> {
        self.via.as_deref().map(|(_, dest)| dest)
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

    /// `docker <args…>` on this box in `cwd`, with `env` added to this process's environment,
    /// stdin empty, stdout as a tail, under `timeout`, through the shared supervision and
    /// **unclassified** (MOD-117 M3 D3): the compose verbs read the exit themselves.
    ///
    /// After `env`, `htui_core::secret::HTUI_OWN_ENV` and every name in `strip` are removed, so
    /// neither the call nor the inherited environment can hand them on. A value in `env` (a
    /// component's password) never reaches the argv.
    ///
    /// Over ssh it is refused before anything spawns: a run's components start only on this box.
    ///
    /// # Errors
    /// [`ChannelError::Unreachable`] with [`no_docker_cli`] when the client cannot start, or
    /// with [`ssh_docker_compose_refused`] over ssh;
    /// [`ChannelError::TimedOut`] past `timeout` (the client's process group is killed).
    pub async fn run_in(
        &self,
        verb: &'static str,
        args: &[String],
        cwd: &Path,
        env: &[(String, Zeroizing<String>)],
        strip: &[String],
        timeout: Duration,
    ) -> Result<ExecOutput, ChannelError> {
        if let Some(dest) = self.remote() {
            return Err(ChannelError::Unreachable(ssh_docker_compose_refused(dest)));
        }
        let spec = ExecSpec {
            verb,
            argv: args.to_vec(),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout,
        };
        self.supervised(&spec, Some(cwd), env, strip).await
    }

    /// `docker <spec.argv…>` with the spec's stdin, stdout and deadline, through the shared
    /// supervision, **unclassified**: the caller classifies with the container it knows.
    ///
    /// A deadline or the cap kills the local client only; a channel owes the kill inside the
    /// container itself.
    ///
    /// Over ssh the transport's own failures are classified here
    /// ([`classify_transport`]), and docker's answer comes without the remote wrapper's exit
    /// line; a [`StdoutTo::File`] is removed when the transport failed.
    pub(crate) async fn run_spec(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        let out = self.supervised(spec, None, &[], &[]).await?;
        let Some((_, dest)) = self.via.as_deref() else {
            return Ok(out);
        };
        classify_transport(out, dest).inspect_err(|_| {
            if let StdoutTo::File { path, .. } = &spec.stdout {
                let _ = std::fs::remove_file(path);
            }
        })
    }

    /// [`run_spec`](Self::run_spec) and [`run_in`](Self::run_in): the client spawned under the
    /// shared supervision from [`command_in`](Self::command_in).
    async fn supervised(
        &self,
        spec: &ExecSpec,
        cwd: Option<&Path>,
        env: &[(String, Zeroizing<String>)],
        strip: &[String],
    ) -> Result<ExecOutput, ChannelError> {
        let stdin = open_stdin(&spec.stdin)?;
        let sink = Sink::open(&spec.stdout)?;
        let piped = stdin.is_some();
        let build = || -> std::io::Result<tokio::process::Command> {
            Ok(self.command_in(&spec.argv, piped, cwd, env, strip))
        };
        let mut child = match spawn_supervised(build) {
            Ok(child) => child,
            Err(err) => {
                sink.discard();
                return Err(ChannelError::Unreachable(match self.via.as_deref() {
                    // MOD-131 plan A4: over ssh the client that did not start is ssh.
                    Some((ssh, _)) => {
                        no_ssh_cli(&format!("cannot run {}: {err}", ssh.program().display()))
                    }
                    None => no_docker_cli(&format!("cannot run {}: {err}", self.program.display())),
                }));
            }
        };
        supervise(spec, child.as_mut(), stdin, sink).await
    }

    /// The client's command: `args`, in `cwd` when given, `env` added, then
    /// `htui_core::secret::HTUI_OWN_ENV` and `strip` removed; stdout and stderr piped, stdin
    /// piped when `stdin_piped`, else null.
    ///
    /// Over ssh it is the ssh client's command ([`SshCli::exec_argv`], the shared master) whose
    /// command string is [`remote_docker_command`] of `args`, `HTUI_OWN_ENV` removed as
    /// [`SshCli`] removes it; `cwd`, `env` and `strip` are never used there.
    fn command_in(
        &self,
        args: &[String],
        stdin_piped: bool,
        cwd: Option<&Path>,
        env: &[(String, Zeroizing<String>)],
        strip: &[String],
    ) -> tokio::process::Command {
        if let Some((ssh, dest)) = self.via.as_deref() {
            let argv = ssh.exec_argv(dest, &[], &remote_docker_command(args));
            return ssh.command(&argv, stdin_piped);
        }
        let mut command = tokio::process::Command::new(&self.program);
        command.args(args);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        command.envs(env.iter().map(|(name, value)| (name, value.as_str())));
        for key in htui_core::secret::HTUI_OWN_ENV {
            command.env_remove(key);
        }
        for key in strip {
            command.env_remove(key);
        }
        command
            .stdin(if stdin_piped {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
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
/// - a daemon error that says the container `is not running`, `is paused` or `is restarting`:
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
        if said.contains(" is not running")
            || said.contains(" is paused")
            || said.contains(" is restarting")
        {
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

/// Docker's own failure in the exit of an exec through a wrapper ([`EXEC_WRAPPER`] or a session's),
/// or `None` for the command's answer (MOD-44 R1 A-H1).
///
/// The wrapper says [`STARTED`] before the command runs, so:
///
/// - with it (or a full tail), every line is the command's, however much it reads like docker's
///   (a `docker ps` inside the container with no daemon there, a script's `Error: postgres is not
///   running`): `None`;
/// - without it the exec never started, so a non-zero exit with something said is docker's: what
///   [`classify`] names, else [`ChannelError::Spawn`] with [`docker_failed`] and docker's first
///   line. Nothing said at all leaves the exit as it is (a kill that came first is 137).
///
/// [`EXEC_WRAPPER`]: super::channel::EXEC_WRAPPER
#[must_use]
pub fn classify_exec(code: Option<i32>, stderr: &str, container: &str) -> Option<ChannelError> {
    let code = code.filter(|code| *code != 0)?;
    if started(stderr) {
        return None;
    }
    if let Some(err) = classify(Some(code), stderr, container) {
        return Some(err);
    }
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(ChannelError::Spawn(docker_failed(
        &format!("exec in container {container}"),
        &escape_controls(line),
    )))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    use zeroize::Zeroizing;

    use super::{DockerCli, classify, classify_exec, strip_started};
    use crate::target_channel::{ChannelError, OUTPUT_TAIL};

    /// MOD-117 M3 D3: the command `run_in` spawns, as `command_in` builds it, its env as
    /// `(name, value)` with `None` for a removed name.
    fn built(
        cwd: &Path,
        env: &[(&str, &str)],
        strip: &[&str],
    ) -> (tokio::process::Command, Vec<(String, Option<String>)>) {
        let env: Vec<(String, Zeroizing<String>)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), Zeroizing::new((*value).to_owned())))
            .collect();
        let strip: Vec<String> = strip.iter().map(|name| (*name).to_owned()).collect();
        let args = ["compose".to_owned(), "up".to_owned()];
        let command = DockerCli::at("/no/docker").command_in(&args, false, Some(cwd), &env, &strip);
        let envs = command
            .as_std()
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        (command, envs)
    }

    #[test]
    fn run_in_sets_cwd_and_env_and_strips_compose_vars() {
        let cwd = Path::new("/srv/ws/.htui");
        let (command, envs) = built(
            cwd,
            &[("DB_PASSWORD", "hunter2"), ("COMPOSE_FILE", "x.yml")],
            &["COMPOSE_FILE", "COMPOSE_PROJECT_NAME"],
        );
        assert_eq!(command.as_std().get_current_dir(), Some(cwd));
        assert!(envs.contains(&("DB_PASSWORD".to_owned(), Some("hunter2".to_owned()))));
        // A stripped name is removed, even when the call's own env named it.
        assert!(
            envs.contains(&("COMPOSE_FILE".to_owned(), None)),
            "{envs:?}"
        );
        assert!(
            envs.contains(&("COMPOSE_PROJECT_NAME".to_owned(), None)),
            "{envs:?}"
        );
        let args: Vec<&OsStr> = command.as_std().get_args().collect();
        assert_eq!(args, ["compose", "up"]);
    }

    #[test]
    fn run_in_never_passes_a_value_in_argv() {
        let (command, _) = built(Path::new("/tmp"), &[("DB_PASSWORD", "hunter2")], &[]);
        assert_eq!(command.as_std().get_program(), "/no/docker");
        for arg in command.as_std().get_args() {
            assert!(!arg.to_string_lossy().contains("hunter2"), "{arg:?}");
        }
    }

    /// MOD-131 plan P38: over ssh the command is the ssh client's, through the master, its
    /// command string the remote wrapper's, and this process's own secrets stripped from it.
    #[test]
    fn over_ssh_the_command_is_the_ssh_clients_and_strips_own_secrets() {
        let dest = crate::ssh::SshDest {
            host: "h".to_owned(),
            user: None,
            port: None,
        };
        let ssh = crate::ssh::cli::SshCli::at("/no/ssh").with_control_dir("/no/ctl");
        let cli = DockerCli::over_ssh(ssh.clone(), dest.clone());
        assert_eq!(cli.remote(), Some(&dest));
        assert_eq!(cli.program(), Path::new("docker"));
        let args = ["ps".to_owned(), "-a".to_owned()];
        let command = cli.command_in(&args, true, Some(Path::new("/srv")), &[], &[]);
        let std = command.as_std();
        assert_eq!(std.get_program(), "/no/ssh");
        assert_eq!(std.get_current_dir(), None, "no cwd over ssh");
        let argv: Vec<String> = std
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let want = ssh.exec_argv(
            &dest,
            &[],
            &crate::ssh::remote_docker::remote_docker_command(&args),
        );
        assert_eq!(argv, want);
        let removed: Vec<String> = std
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        for key in htui_core::secret::HTUI_OWN_ENV {
            assert!(removed.iter().any(|name| name == key), "{key}: {removed:?}");
        }
    }

    #[test]
    fn run_in_strips_own_secret_variables() {
        let (_, envs) = built(Path::new("/tmp"), &[("HTUI_QDRANT_API_KEY", "leak")], &[]);
        assert!(
            envs.contains(&("HTUI_QDRANT_API_KEY".to_owned(), None)),
            "{envs:?}"
        );
        assert!(
            !envs
                .iter()
                .any(|(_, value)| value.as_deref() == Some("leak"))
        );
    }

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
            "Error response from daemon: Container 3f2a9c is restarting, wait until the container is running\n",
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

    fn exec_unreachable(code: i32, stderr: &str) -> String {
        match classify_exec(Some(code), stderr, CTR) {
            Some(ChannelError::Unreachable(said)) => said,
            other => panic!("{stderr:?}: expected Unreachable, got {other:?}"),
        }
    }

    /// MOD-44 R1 A-H1: once the wrapper said it started, every line is the command's, however
    /// much it looks like docker's.
    #[test]
    fn a_started_exec_is_the_commands_answer_whatever_it_says() {
        for stderr in [
            "htui-exec: started\nCannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
            "htui-exec: started\nError: postgres is not running\n",
            "htui-exec: started\nError response from daemon: No such container: htui-run-x\n",
            "htui-exec: started\nhtui-exec: git: not found\n",
            // A docker client warning before the marker does not hide it.
            "WARNING: Error loading config file\nhtui-exec: started\nError: x is paused\n",
        ] {
            assert!(
                classify_exec(Some(1), stderr, CTR).is_none(),
                "{stderr:?} is the command's"
            );
            assert!(
                classify_exec(Some(127), stderr, CTR).is_none(),
                "{stderr:?} is the command's"
            );
        }
        // A full tail lost the marker off its front: the command wrote it.
        let flood = format!(
            "{}\nCannot connect to the Docker daemon\n",
            "x".repeat(OUTPUT_TAIL)
        );
        let tail = &flood[flood.len() - OUTPUT_TAIL..];
        assert!(classify_exec(Some(1), tail, CTR).is_none());
    }

    /// MOD-44 R1 A-H1: without the marker the exec never started, so the stderr is docker's,
    /// a message `classify` has no pattern for included.
    #[test]
    fn an_exec_that_never_started_is_dockers_failure() {
        let said = exec_unreachable(
            1,
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
        );
        assert!(said.contains("docker daemon cannot be reached"), "{said}");
        assert_eq!(
            exec_unreachable(
                1,
                "Error response from daemon: Container 3f2a9c is restarting, wait until the container is running\n"
            ),
            "container htui-run-x is not running"
        );
        match classify_exec(
            Some(1),
            "Error response from daemon: something docker never said before\n",
            CTR,
        ) {
            Some(ChannelError::Spawn(said)) => {
                assert!(said.contains("htui-run-x"), "{said}");
                assert!(said.contains("something docker never said"), "{said}");
            }
            other => panic!("expected Spawn, got {other:?}"),
        }
        match classify_exec(Some(127), "htui-exec: git: not found\n", CTR) {
            Some(ChannelError::Spawn(said)) => assert!(said.contains("git"), "{said}"),
            other => panic!("expected Spawn, got {other:?}"),
        }
        // Nothing said and nothing started: the exit is all there is.
        assert!(classify_exec(Some(137), "", CTR).is_none());
        assert!(classify_exec(Some(0), "Error: x\n", CTR).is_none());
        assert!(classify_exec(None, "Error: x\n", CTR).is_none());
    }

    #[test]
    fn the_started_line_is_stripped_once() {
        assert_eq!(
            strip_started("htui-exec: started\nsaid\n"),
            (true, "said\n".to_owned())
        );
        assert_eq!(
            strip_started("warn\nhtui-exec: started\nhtui-exec: started\n"),
            (true, "warn\nhtui-exec: started\n".to_owned())
        );
        assert_eq!(strip_started("htui-exec: started"), (true, String::new()));
        assert_eq!(strip_started("said\n"), (false, "said\n".to_owned()));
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
