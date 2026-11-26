//! The `ssh` client on this box: located, run under the shared supervision with the options
//! every call carries, and its own failures told apart from a command's answer (MOD-131 plan P2,
//! P4).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Once, OnceLock};

use super::{
    SshDest, escape_controls, no_ssh_cli, ssh_auth_refused, ssh_forwarding_refused,
    ssh_host_key_changed, ssh_host_key_unknown, ssh_link_lost, ssh_no_posix_sh,
    ssh_program_not_found, ssh_unreachable, ssh_workdir_missing,
};
use crate::launch::ToolProbe;
use crate::probe::ProbeEnv;
use crate::target_channel::supervise::{Sink, open_stdin, spawn_supervised, supervise};
use crate::target_channel::{ChannelError, ExecOutput, ExecSpec, started};

/// The options every call carries before its control, port, user and forward options (plan P2):
/// no tty, no agent or X11 forwarding, never a prompt, and a dead link noticed in about a minute.
const BASE_OPTIONS: [&str; 11] = [
    "-T",
    "-a",
    "-x",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=4",
];

/// The longest path a Unix socket binds: `sun_path`'s 108 bytes on Linux, less the closing NUL.
pub(crate) const SOCKET_PATH_MAX: usize = 107;

/// The length of `%C`, the hash ssh names a control socket by.
const CONTROL_HASH_LEN: usize = 40;

/// What a control master adds to its `ControlPath` for the socket it binds first, before it
/// renames it into place: `.` and 16 random characters (OpenSSH's `muxserver_listen`).
const CONTROL_TEMP_SUFFIX: usize = 17;

/// The longest control directory: `<dir>/`, `%C` and the master's temporary suffix within a
/// socket path, 49 bytes.
const CONTROL_DIR_MAX: usize = SOCKET_PATH_MAX - CONTROL_TEMP_SUFFIX - CONTROL_HASH_LEN - 1;

/// One stream-local forward (`-R <remote>:<local>`): a socket on the remote that connects to
/// `local` on this box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// The socket's path on the remote; a relative one is under the login directory.
    pub remote: String,
    /// The socket on this box it reaches.
    pub local: PathBuf,
}

/// The ssh client at one path.
///
/// The client inherits this process's environment minus `htui_core::secret::HTUI_OWN_ENV`: ssh
/// reads `HOME`, `SSH_AUTH_SOCK` and its configuration from it. Every call shares one control
/// master per destination (`ControlMaster=auto`, `ControlPersist=60`) through sockets in
/// `$XDG_RUNTIME_DIR/htui-ssh`, else `<temp dir>/htui-ssh-<uid>`, made `0700` (again on every
/// call, should it vanish); when that directory cannot be made, is too long for a socket path,
/// or holds whitespace, `%`, `"` or `'`, calls go without multiplexing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshCli {
    program: PathBuf,
    control: Option<PathBuf>,
}

impl SshCli {
    /// The ssh client at `program`: the fake in tests, or a path a caller resolved.
    #[must_use]
    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            control: None,
        }
    }

    /// This client with its control sockets in `dir` instead of the default directory (a test's
    /// own); the same rules apply to it.
    #[must_use]
    pub fn with_control_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.control = Some(dir.into());
        self
    }

    /// `ssh` on `env`'s `PATH`, found by the box probe's own resolver.
    ///
    /// # Errors
    /// [`ChannelError::Unreachable`] with [`no_ssh_cli`] when no `ssh` is on the `PATH`, or the
    /// lookup could not run.
    pub async fn locate(env: &ProbeEnv) -> Result<Self, ChannelError> {
        let probe = ToolProbe::Path {
            names: vec!["ssh".to_owned()],
            version: None,
        };
        match crate::probe::resolve_tool(&probe, env).await {
            Ok(Some(found)) => Ok(Self::at(found.path)),
            Ok(None) => Err(ChannelError::Unreachable(no_ssh_cli("no `ssh` on PATH"))),
            Err(err) => Err(ChannelError::Unreachable(no_ssh_cli(&format!(
                "the PATH lookup failed: {err}"
            )))),
        }
    }

    /// The client's path.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The arguments of one call to `dest` that runs `command` there, without the program:
    /// the base options, the control options, `-p <port>` and `-l <user>` when set, then
    /// `-o ExitOnForwardFailure=yes` and `-R <remote>:<local>` for each forward, then `--`, the
    /// host and `command`, which the remote login shell parses.
    #[must_use]
    pub fn exec_argv(&self, dest: &SshDest, forwards: &[Forward], command: &str) -> Vec<String> {
        let mut argv: Vec<String> = BASE_OPTIONS.map(str::to_owned).into();
        argv.extend(self.control_options());
        Self::finish_argv(argv, dest, forwards, command)
    }

    /// The arguments of one launch to `dest` (MOD-131 plan P22), without the program: the base
    /// options, then `-o ControlMaster=no -o ControlPath=none` for a session (`stdin`), whose
    /// forward then lives and dies with a connection of its own, or the control options and `-n`
    /// for a command, then what [`exec_argv`](Self::exec_argv) adds after its control options.
    #[must_use]
    pub fn session_argv(
        &self,
        dest: &SshDest,
        forwards: &[Forward],
        command: &str,
        stdin: bool,
    ) -> Vec<String> {
        let mut argv: Vec<String> = BASE_OPTIONS.map(str::to_owned).into();
        if stdin {
            argv.extend(["-o", "ControlMaster=no", "-o", "ControlPath=none"].map(str::to_owned));
        } else {
            argv.extend(self.control_options());
            argv.push("-n".to_owned());
        }
        Self::finish_argv(argv, dest, forwards, command)
    }

    /// `argv` with the port, user and forward options, `--`, the host and `command`.
    fn finish_argv(
        mut argv: Vec<String>,
        dest: &SshDest,
        forwards: &[Forward],
        command: &str,
    ) -> Vec<String> {
        if let Some(port) = dest.port {
            argv.extend(["-p".to_owned(), port.to_string()]);
        }
        if let Some(user) = &dest.user {
            argv.extend(["-l".to_owned(), user.clone()]);
        }
        if !forwards.is_empty() {
            argv.extend(["-o".to_owned(), "ExitOnForwardFailure=yes".to_owned()]);
            for forward in forwards {
                argv.extend([
                    "-R".to_owned(),
                    format!("{}:{}", forward.remote, forward.local.display()),
                ]);
            }
        }
        argv.extend(["--".to_owned(), dest.host.clone(), command.to_owned()]);
        argv
    }

    /// `-o ControlMaster=auto -o ControlPath=<dir>/%C -o ControlPersist=60`, or
    /// `-o ControlMaster=no` when the directory cannot be used ([`usable_control_dir`]). The
    /// directory is made again on each call: a long-running process outlives a `/run/user`
    /// removed at logout, or a temp directory aged out.
    fn control_options(&self) -> Vec<String> {
        let dir = match &self.control {
            Some(dir) => usable_control_dir(dir),
            None => usable_control_dir(default_control_dir()),
        };
        match dir {
            Some(dir) => [
                "-o".to_owned(),
                "ControlMaster=auto".to_owned(),
                "-o".to_owned(),
                format!("ControlPath={}/%C", dir.display()),
                "-o".to_owned(),
                "ControlPersist=60".to_owned(),
            ]
            .into(),
            None => ["-o".to_owned(), "ControlMaster=no".to_owned()].into(),
        }
    }

    /// `ssh <spec.argv…>` with the spec's stdin, stdout and deadline, through the shared
    /// supervision, **unclassified**: the channel classifies with the destination it knows.
    ///
    /// A deadline or the cap kills the local client only; the channel owes the kill on the
    /// remote itself.
    pub(crate) async fn run_spec(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        self.run_spec_spawned(spec).await.map_err(|(err, _)| err)
    }

    /// [`run_spec`](Self::run_spec), its failure paired with whether the client was spawned:
    /// one that never was (its stdin or stdout could not be opened, or the program not run) ran
    /// nothing on the remote.
    pub(crate) async fn run_spec_spawned(
        &self,
        spec: &ExecSpec,
    ) -> Result<ExecOutput, (ChannelError, bool)> {
        let stdin = open_stdin(&spec.stdin).map_err(|err| (err, false))?;
        let sink = Sink::open(&spec.stdout).map_err(|err| (err, false))?;
        let piped = stdin.is_some();
        let build =
            || -> std::io::Result<tokio::process::Command> { Ok(self.command(&spec.argv, piped)) };
        let mut child = match spawn_supervised(build) {
            Ok(child) => child,
            Err(err) => {
                sink.discard();
                return Err((
                    ChannelError::Unreachable(no_ssh_cli(&format!(
                        "cannot run {}: {err}",
                        self.program.display()
                    ))),
                    false,
                ));
            }
        };
        supervise(spec, child.as_mut(), stdin, sink)
            .await
            .map_err(|err| (err, true))
    }

    /// The client's command: `args`, `htui_core::secret::HTUI_OWN_ENV` removed; stdout and
    /// stderr piped, stdin piped when `stdin_piped`, else null.
    pub(crate) fn command(&self, args: &[String], stdin_piped: bool) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.program);
        command.args(args);
        for key in htui_core::secret::HTUI_OWN_ENV {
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

/// The default control directory, chosen once per process (made on each use):
/// `$XDG_RUNTIME_DIR/htui-ssh`, else `<temp dir>/htui-ssh-<uid>`.
fn default_control_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(
        || match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
            Some(runtime) => PathBuf::from(runtime).join("htui-ssh"),
            None => std::env::temp_dir().join(format!("htui-ssh-{}", user_id())),
        },
    )
}

#[cfg(unix)]
fn user_id() -> u32 {
    rustix::process::getuid().as_raw()
}

#[cfg(not(unix))]
fn user_id() -> u32 {
    0
}

/// `dir` when its control sockets fit a socket path ([`CONTROL_DIR_MAX`]), its path is UTF-8
/// without whitespace, `%` (ssh's token escape), `"` or `'` (`ControlPath`'s own quoting), and it
/// is (or is made) a private directory of this user's; else `None`, logged once per process.
fn usable_control_dir(dir: &Path) -> Option<PathBuf> {
    let plain = dir.to_str().is_some_and(|dir| {
        !dir.chars()
            .any(|c| c.is_whitespace() || matches!(c, '%' | '"' | '\''))
    });
    let why = if dir.as_os_str().len() > CONTROL_DIR_MAX {
        "it is too long for a control socket's path".to_owned()
    } else if !plain {
        "its path holds whitespace, `%`, a quote, or is not UTF-8".to_owned()
    } else {
        match make_private(dir) {
            Ok(()) => return Some(dir.to_path_buf()),
            Err(err) => err,
        }
    };
    static WARNED: Once = Once::new();
    WARNED.call_once(|| {
        tracing::warn!(
            dir = %escape_controls(&dir.display().to_string()),
            why = %why,
            "ssh calls go without connection sharing: the control directory cannot be used"
        );
    });
    None
}

/// Makes `dir` with mode `0700`, or accepts it when it already is a directory of this user's
/// that no one else can enter.
#[cfg(unix)]
fn make_private(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(format!("it cannot be made: {err}")),
    }
    let meta = std::fs::symlink_metadata(dir).map_err(|err| format!("it cannot be read: {err}"))?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.permissions().mode() & 0o077 != 0
    {
        return Err("it is not a private directory of this user's".to_owned());
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_private(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|err| format!("it cannot be made: {err}"))
}

/// What the ssh wrapper says on stderr once the command ended, before it exits with the same
/// status: `htui-exec: exit <status>`
/// ([`SSH_EXEC_WRAPPER`](super::channel::SSH_EXEC_WRAPPER)).
pub const EXITED: &str = "htui-exec: exit";

/// The text before the wrapper's [`EXITED`] line at the end of `line`, and the status it says.
///
/// The wrapper prints the line straight after the command's last stderr byte, so a command that
/// left its last line open (`printf x >&2`) shares it: the marker ends the line, it need not
/// start it.
fn exit_line(line: &str) -> Option<(&str, &str)> {
    let (before, rest) = line.trim_end().rsplit_once(EXITED)?;
    let status = rest
        .strip_prefix(' ')
        .filter(|status| !status.is_empty() && status.bytes().all(|byte| byte.is_ascii_digit()))?;
    Some((before, status))
}

/// The status the last [`EXITED`] line of `stderr` says, if it holds one.
pub(crate) fn exit_said(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .rev()
        .find_map(|line| exit_line(line).map(|(_, status)| status))
}

/// `stderr`, a started exec's, without its last [`EXITED`] line: the wrapper's, which never
/// reaches the command's answer. Text of the command's before it on the same line is kept, as
/// the command left it (without a newline).
#[must_use]
pub fn strip_exited(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.split_inclusive('\n').collect();
    let at = lines.iter().rposition(|line| exit_line(line).is_some());
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| match exit_line(line) {
            Some((before, _)) if Some(index) == at => before,
            _ => line,
        })
        .collect()
}

/// ssh's own failure in the exit of an exec through the channel's wrapper, or `None` for the
/// command's answer (plan P4). `dest` names the destination in the sentences, and ssh's text is
/// escaped before it reaches one.
///
/// A zero exit or a signal is always the command's. When the wrapper's
/// [`STARTED`](crate::target_channel::STARTED) line is there (or the tail is full), everything is
/// the command's answer, 255 included, except an exit 255 that the wrapper's last [`EXITED`]
/// line does not say: ssh's own, the link lost ([`ChannelError::Unreachable`] with
/// [`ssh_link_lost`]). A client sharing a master connection says nothing when the link goes,
/// so no line of ssh's can tell it; one with a connection of its own says `Connection to …
/// closed`, `client_loop:`, `Timeout, server … not responding` or `Broken pipe` after the
/// command's words.
///
/// Without it the command never ran, and the stderr is ssh's, the login shell's or the
/// wrapper's. Read in this order, on every line, since a login banner or a warning may come
/// first:
///
/// - `REMOTE HOST IDENTIFICATION HAS CHANGED`: [`ssh_host_key_changed`] (its message also ends
///   with the next row's line, so it is read first);
/// - `Host key verification failed` or `No … host key is known`: [`ssh_host_key_unknown`];
/// - `Permission denied (`: [`ssh_auth_refused`];
/// - `remote port forwarding failed`: [`ssh_forwarding_refused`];
/// - any other exit 255: [`ssh_unreachable`] with the last line said;
///
/// all [`ChannelError::Unreachable`]; then, on the last line said, [`ChannelError::Spawn`]:
///
/// - exit 127 with the wrapper's `htui-exec: <prog>: not found`: [`ssh_program_not_found`];
/// - exit 126 with the wrapper's `htui-exec: cannot enter <dir>`: [`ssh_workdir_missing`];
/// - any other exit 127 (no `sh` on the remote): [`ssh_no_posix_sh`].
///
/// Any other exit is the command's (a kill that came first is 137).
#[must_use]
pub fn classify_exec(code: Option<i32>, stderr: &str, dest: &SshDest) -> Option<ChannelError> {
    let code = code.filter(|code| *code != 0)?;
    let said = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let last = said.clone().next_back().unwrap_or("");
    if started(stderr) {
        return (code == 255 && exit_said(stderr) != Some("255"))
            .then(|| ChannelError::Unreachable(ssh_link_lost(dest)));
    }
    let any = |test: &dyn Fn(&str) -> bool| said.clone().any(test);
    if any(&|line| line.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")) {
        return Some(ChannelError::Unreachable(ssh_host_key_changed(dest)));
    }
    if any(&|line| {
        line.contains("Host key verification failed")
            || line
                .find("No ")
                .is_some_and(|at| line[at..].contains(" host key is known"))
    }) {
        return Some(ChannelError::Unreachable(ssh_host_key_unknown(dest)));
    }
    if any(&|line| line.contains("Permission denied (")) {
        return Some(ChannelError::Unreachable(ssh_auth_refused(dest)));
    }
    if any(&|line| line.contains("remote port forwarding failed")) {
        return Some(ChannelError::Unreachable(ssh_forwarding_refused(dest)));
    }
    if code == 255 {
        return Some(ChannelError::Unreachable(ssh_unreachable(
            dest,
            &escape_controls(last),
        )));
    }
    let wrapper = last.strip_prefix("htui-exec: ");
    if code == 127 {
        if let Some(program) = wrapper.and_then(|rest| rest.strip_suffix(": not found")) {
            return Some(ChannelError::Spawn(ssh_program_not_found(program, dest)));
        }
        return Some(ChannelError::Spawn(ssh_no_posix_sh(dest)));
    }
    if code == 126
        && let Some(dir) = wrapper.and_then(|rest| rest.strip_prefix("cannot enter "))
    {
        return Some(ChannelError::Spawn(ssh_workdir_missing(dest, dir)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::SshCli;

    #[test]
    fn the_client_strips_this_processs_own_secrets() {
        let command = SshCli::at("/no/ssh").command(&["-T".to_owned()], false);
        let removed: Vec<String> = command
            .as_std()
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        for key in htui_core::secret::HTUI_OWN_ENV {
            assert!(removed.iter().any(|name| name == key), "{key}: {removed:?}");
        }
        assert_eq!(command.as_std().get_program(), "/no/ssh");
    }
}
