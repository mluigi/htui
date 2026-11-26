//! `ssh` targets (MOD-131): a run's clone lives on another Linux machine, reached through the
//! `ssh` client on this box. The docker twin of each piece is in [`crate::docker`].
//!
//! - [`SshLocator`] is a target's stored locator, `{"host", "user"?, "port"?}`, and [`SshDest`]
//!   the destination one `ssh` call names.
//! - [`cli::SshCli`] runs the `ssh` client under the shared target-channel supervision with the
//!   options every call carries, and [`cli::classify_exec`] tells ssh's own failures from a
//!   command's answer.
//! - [`channel::SshChannel`] is the [`TargetChannel`](crate::target_channel::TargetChannel) to
//!   one destination: every exec runs under a wrapper that lets a deadline kill the command's
//!   whole process group on the remote, in the login directory.
//! - [`host::SshHost`] is the ssh side of a box's ssh targets: each run's directory on the
//!   remote and the helper uploaded there.
//! - [`launch::SshLauncher`] carries a session's launch (or a command's) to the remote as one
//!   `ssh` call of its own, its environment on stdin, and stops it there.
//! - [`probe`] checks the remote's platform and probes the target through the uploaded helper.
//! - [`remote_docker`] runs an ssh_docker target's `docker` calls on the remote's CLI through
//!   the ssh client ([`DockerCli::over_ssh`](crate::docker::cli::DockerCli::over_ssh)), and
//!   tells ssh's failures and the remote daemon's from docker's answer.
//! - [`docker_probe`] probes an ssh_docker target: its remote machine as [`probe`] does, then
//!   its image on the docker there.
//! - [`docker::SshDockerHost`] is the side of a box's ssh_docker targets: each run's place on
//!   the remote machine ([`host::SshHost`]'s) and its container on the docker there, which every
//!   session hops into; [`docker::SshDockerLocator`] is such a target's locator.
//! - [`install::open`] makes the install site of an ssh or ssh_docker target (MOD-131 M4): the
//!   channel `htui target-install` runs through, in the login's directory or in an install
//!   container on the docker there.
//! - `testkit` (feature `test-support`, Unix) is a fake ssh CLI for tests without an sshd.

use std::fmt;

use htui_core::model::Target;
use serde_json::Value;

use crate::docker::escape_controls;

pub mod channel;
pub mod cli;
pub mod docker;
pub mod docker_probe;
pub mod host;
pub mod install;
pub mod launch;
pub mod probe;
pub mod remote_docker;
#[cfg(all(feature = "test-support", unix))]
pub mod testkit;

/// The longest host or user name a locator takes.
const NAME_MAX: usize = 255;

/// An `ssh` target's locator (plan P1): `{"host": "<destination>", "user": "<name>"?,
/// "port": <n>?}`, absent keys for `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshLocator {
    /// What a person types after `ssh`: a name, an address, or an alias from their own ssh
    /// configuration.
    pub host: String,
    /// The login name (`-l`); `None` leaves it to ssh's configuration.
    pub user: Option<String>,
    /// The port (`-p`); `None` leaves it to ssh's configuration.
    pub port: Option<u16>,
}

impl SshLocator {
    /// The locator of `host`, as `user`, on `port`.
    ///
    /// Both names reach the remote login shell's line through ssh (and a `ProxyCommand`'s
    /// `%h`/`%r`), so they hold no character any shell treats specially.
    ///
    /// # Errors
    /// [`ssh_host_refused`] for a host that is empty, longer than 255 characters, holds anything
    /// but ASCII letters, digits and `._:%[]-`, or starts with `-`; [`ssh_user_refused`] for a
    /// user that breaks the same rules with ASCII letters, digits and `._-`; [`ssh_port_refused`]
    /// for port 0.
    pub fn new(host: &str, user: Option<&str>, port: Option<u16>) -> Result<Self, String> {
        if !name_ok(host, "._:%[]-") {
            return Err(ssh_host_refused(host));
        }
        if let Some(user) = user
            && !name_ok(user, "._-")
        {
            return Err(ssh_user_refused(user));
        }
        if port == Some(0) {
            return Err(ssh_port_refused("0"));
        }
        Ok(Self {
            host: host.to_owned(),
            user: user.map(str::to_owned),
            port,
        })
    }

    /// This locator as a target row stores it, which [`of`](Self::of) reads back.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = serde_json::Map::new();
        value.insert("host".to_owned(), Value::from(self.host.clone()));
        if let Some(user) = &self.user {
            value.insert("user".to_owned(), Value::from(user.clone()));
        }
        if let Some(port) = self.port {
            value.insert("port".to_owned(), Value::from(port));
        }
        Value::Object(value)
    }

    /// `target`'s locator read as an ssh one, validated as [`new`](Self::new) validates. A
    /// `null` reads as an absent key.
    ///
    /// # Errors
    /// What [`new`](Self::new) refuses; a `host` or `user` that is not a string, and a `port`
    /// that is not an integer from 1 to 65535, are refused with the value as stored.
    pub fn of(target: &Target) -> Result<Self, String> {
        let field = |key: &str| target.locator.get(key).filter(|value| !value.is_null());
        let host = match field("host") {
            None => String::new(),
            Some(Value::String(host)) => host.clone(),
            Some(other) => return Err(ssh_host_refused(&other.to_string())),
        };
        let user = match field("user") {
            None => None,
            Some(Value::String(user)) => Some(user.as_str()),
            Some(other) => return Err(ssh_user_refused(&other.to_string())),
        };
        let port = match field("port") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|port| u16::try_from(port).ok())
                    .ok_or_else(|| ssh_port_refused(&value.to_string()))?,
            ),
        };
        Self::new(&host, user, port)
    }
}

/// Whether `name` is a host or a user as plan P1 takes it: 1 to [`NAME_MAX`] of ASCII letters,
/// digits and the characters of `also`, not starting with `-`.
fn name_ok(name: &str, also: &str) -> bool {
    (1..=NAME_MAX).contains(&name.len())
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || also.contains(c))
}

/// Where one `ssh` call goes: `host`, as `user` (`-l`), on `port` (`-p`). Built from an
/// [`SshLocator`]; its [`Display`](fmt::Display) names it in sentences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshDest {
    /// The destination after `--`.
    pub host: String,
    /// `-l <user>`, when set.
    pub user: Option<String>,
    /// `-p <port>`, when set.
    pub port: Option<u16>,
}

impl SshDest {
    /// The command a person runs once by hand to reach this destination (and answer its host
    /// key): `ssh [-p <port>] [-l <user>] <host>`, each word shell-quoted.
    #[must_use]
    pub fn login_command(&self) -> String {
        let mut words = vec!["ssh".to_owned()];
        if let Some(port) = self.port {
            words.extend(["-p".to_owned(), port.to_string()]);
        }
        if let Some(user) = &self.user {
            words.extend(["-l".to_owned(), crate::shell::quote(user)]);
        }
        words.push(crate::shell::quote(&self.host));
        words.join(" ")
    }
}

impl From<&SshLocator> for SshDest {
    fn from(locator: &SshLocator) -> Self {
        Self {
            host: locator.host.clone(),
            user: locator.user.clone(),
            port: locator.port,
        }
    }
}

impl From<SshLocator> for SshDest {
    fn from(locator: SshLocator) -> Self {
        Self {
            host: locator.host,
            user: locator.user,
            port: locator.port,
        }
    }
}

/// `[user@]host`, then ` port <n>` when a port is set; escaped.
impl fmt::Display for SshDest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{}@", escape_controls(user))?;
        }
        f.write_str(&escape_controls(&self.host))?;
        if let Some(port) = self.port {
            write!(f, " port {port}")?;
        }
        Ok(())
    }
}

/// No usable `ssh` client on this box; `detail` says what was tried.
#[must_use]
pub fn no_ssh_cli(detail: &str) -> String {
    format!("no usable ssh client on this box ({detail}): htui reaches ssh targets through it")
}

/// `dest`'s host key is not known on this box, and htui never answers a host-key prompt.
#[must_use]
pub fn ssh_host_key_unknown(dest: &SshDest) -> String {
    format!(
        "the host key of {dest} is not known on this box: run `{}` once by hand to check and \
         accept it",
        dest.login_command()
    )
}

/// `dest`'s host key differs from the one this box knows.
#[must_use]
pub fn ssh_host_key_changed(dest: &SshDest) -> String {
    format!(
        "the host key of {dest} has changed since this box last saw it: someone may be \
         intercepting the connection, or the machine was reinstalled; check it, then fix \
         known_hosts by hand"
    )
}

/// `dest` refused every way this box offered to log in.
#[must_use]
pub fn ssh_auth_refused(dest: &SshDest) -> String {
    format!(
        "{dest} refused the login: htui logs in without a prompt, so this box needs a key (or an \
         agent) {dest} accepts; check with `{}`",
        dest.login_command()
    )
}

/// `dest`'s sshd refused the socket forward a run's sessions need (D4).
#[must_use]
pub fn ssh_forwarding_refused(dest: &SshDest) -> String {
    format!(
        "{dest} refused to forward a socket: its sshd needs AllowStreamLocalForwarding yes (or \
         all) and DisableForwarding no"
    )
}

/// `dest` cannot be reached; `line` is ssh's own (escaped) line.
#[must_use]
pub fn ssh_unreachable(dest: &SshDest, line: &str) -> String {
    if line.is_empty() {
        format!("{dest} cannot be reached over ssh (ssh exited 255 and said nothing)")
    } else {
        format!("{dest} cannot be reached over ssh: {line}")
    }
}

/// The connection to `dest` was lost while a command ran there.
#[must_use]
pub fn ssh_link_lost(dest: &SshDest) -> String {
    format!(
        "the ssh connection to {dest} was lost while a command ran there; it may still be \
         running on {dest}"
    )
}

/// The working directory `dir` does not exist on `dest` (or cannot be entered). `dir` is
/// escaped.
#[must_use]
pub fn ssh_workdir_missing(dest: &SshDest, dir: &str) -> String {
    format!(
        "the directory {} does not exist on {dest}, or cannot be entered",
        escape_controls(dir)
    )
}

/// `dest`'s login shell found no `sh`, which every command htui sends runs under.
#[must_use]
pub fn ssh_no_posix_sh(dest: &SshDest) -> String {
    format!("{dest} has no sh on its PATH: htui runs every command there under a POSIX sh")
}

/// `program` is not on `dest`'s `PATH`. `program` is escaped.
#[must_use]
pub fn ssh_program_not_found(program: &str, dest: &SshDest) -> String {
    format!(
        "{} is not installed on {dest} (not found on its PATH)",
        escape_controls(program)
    )
}

/// `host` cannot be an ssh target's host. It is escaped.
#[must_use]
pub fn ssh_host_refused(host: &str) -> String {
    format!(
        "\"{}\" cannot be an ssh host: a host is what follows `ssh`, 1 to 255 of ASCII letters, \
         digits and `._:%[]-`, not starting with `-`",
        escape_controls(host)
    )
}

/// `user` cannot be an ssh target's user. It is escaped.
#[must_use]
pub fn ssh_user_refused(user: &str) -> String {
    format!(
        "\"{}\" cannot be an ssh user: a user is 1 to 255 of ASCII letters, digits and `._-`, \
         not starting with `-`",
        escape_controls(user)
    )
}

/// `port`, as given, cannot be an ssh target's port. It is escaped.
#[must_use]
pub fn ssh_port_refused(port: &str) -> String {
    format!(
        "{} cannot be an ssh port: a port is a number from 1 to 65535",
        escape_controls(port)
    )
}

/// This build drives ssh targets from Linux only (MOD-131 D3): the helper it uploads is its own
/// executable, which runs on a Linux remote of this box's architecture.
#[must_use]
pub fn ssh_not_linux() -> String {
    "ssh targets are driven from Linux only: htui uploads its own executable to the remote, \
     which must be a Linux machine of this box's architecture"
        .to_owned()
}

/// The helper uploaded to `dest` does not hash to this box's executable: the upload was
/// removed.
#[must_use]
pub fn helper_upload_corrupt(dest: &SshDest) -> String {
    format!(
        "the htui executable uploaded to {dest} does not match this box's (its sha256 differs), \
         so it was removed; check the remote's disk space and try again"
    )
}

/// `verb` failed on `dest`; `line` is the last line it said, escaped.
#[must_use]
pub fn ssh_failed(dest: &SshDest, verb: &str, line: &str) -> String {
    format!("{verb} failed on {dest}: {line}")
}

/// The machine behind `target` is `remote` (its `uname -s` and `uname -m`), and this build
/// drives only `here`, Linux on this box's architecture (MOD-131 D3). `remote` is escaped.
#[must_use]
pub fn remote_platform_mismatch(target: &str, remote: &str, here: &str) -> String {
    format!(
        "target {target} is a {} machine, and this box drives only {here} ones over ssh: htui \
         runs its own executable there",
        escape_controls(remote)
    )
}

/// `dest`'s login shell did not hand a quoted argument through unchanged: htui quotes every
/// command for a POSIX shell.
#[must_use]
pub fn login_shell_not_posix(dest: &SshDest) -> String {
    format!(
        "the login shell on {dest} does not read POSIX shell quoting (a quoted argument came \
         back changed): htui needs a POSIX login shell there, such as sh, bash or zsh"
    )
}

/// This box's `htui`, uploaded to `dest`, did not run there; `line` is its last (escaped) line.
/// A helper built against another libc than the remote's fails this way.
#[must_use]
pub fn ssh_helper_cannot_run(dest: &SshDest, line: &str) -> String {
    format!(
        "this box's htui cannot run on {dest}: {line}; the remote needs a libc this build runs on"
    )
}

/// What `htui child-probe` printed on `dest` could not be read as its report; `why` says how.
#[must_use]
pub fn ssh_probe_output_unreadable(dest: &SshDest, why: &str) -> String {
    format!("the probe on {dest} answered no readable report: {why}")
}

/// The variable `name` cannot be passed to an agent on an ssh target: a name is not empty and
/// holds no `=` or NUL. `name` is escaped.
#[must_use]
pub fn ssh_env_name_refused(name: &str) -> String {
    format!(
        "the variable name \"{}\" cannot be passed to an ssh target: a name is not empty and \
         holds no `=` or NUL",
        escape_controls(name)
    )
}

/// The value of the variable `name` holds a NUL byte, which no environment carries. The value is
/// never named; `name` is escaped.
#[must_use]
pub fn ssh_env_value_refused(name: &str) -> String {
    format!(
        "the value of the variable {} holds a NUL byte, which no process environment carries, so \
         it cannot be passed to an ssh target",
        escape_controls(name)
    )
}

/// A command on `dest` was given variables: htui passes them to an ssh target on a session's
/// stdin only (MOD-131 plan P22).
#[must_use]
pub fn ssh_env_needs_stdin(dest: &SshDest) -> String {
    format!(
        "a command on {dest} cannot be given variables: htui passes them to an ssh target on a \
         session's stdin only, never as an argument"
    )
}

/// The file `path` a CLI session names cannot be staged on the ssh target; `why` says why.
/// `path` is escaped.
#[must_use]
pub fn ssh_staged_file_refused(path: &str, why: &str) -> String {
    format!(
        "the file {} cannot be staged on the ssh target: {why}",
        escape_controls(path)
    )
}

/// This box's MCP relay is not open, so the agent on `dest` cannot reach htui's tools.
#[must_use]
pub fn ssh_relay_not_open(dest: &SshDest) -> String {
    format!(
        "htui's MCP relay is not open on this box, so the agent on {dest} cannot reach htui's \
         tools: check this box's log for why the relay did not start, then run the step again"
    )
}

/// The login directory `home` on `dest` is too long for a run's sockets there: a home of at most
/// `max` bytes leaves room for them (MOD-131 plan P23). `home` is escaped.
#[must_use]
pub fn ssh_run_path_too_long(dest: &SshDest, home: &str, max: usize) -> String {
    format!(
        "the login directory {} on {dest} is too long: a run's sockets live under it, and a \
         socket's path leaves room for a login directory of {max} bytes at most",
        escape_controls(home)
    )
}

/// The login directory `home` on `dest` holds `:` or whitespace, which a socket forward cannot
/// name (MOD-131 plan P23). `home` is escaped.
#[must_use]
pub fn ssh_home_refused(dest: &SshDest, home: &str) -> String {
    format!(
        "the login directory {} on {dest} holds `:` or whitespace, which a socket forward cannot \
         name: htui needs a login directory without them there",
        escape_controls(home)
    )
}

/// The login on `dest` has no `docker` on its `PATH` (MOD-131 plan P38).
#[must_use]
pub fn ssh_docker_no_cli(dest: &SshDest) -> String {
    format!(
        "no `docker` on the PATH of {dest}'s login: an ssh_docker target runs its containers \
         through the docker CLI there"
    )
}

/// The docker daemon on `dest` did not answer its CLI there; `line` is docker's own (escaped)
/// line.
#[must_use]
pub fn ssh_docker_daemon_unreachable(dest: &SshDest, line: &str) -> String {
    format!("the docker daemon on {dest} cannot be reached by its login's docker CLI: {line}")
}

/// The login on `dest` may not use the docker daemon there (MOD-131 plan A3): it is not in the
/// `docker` group.
#[must_use]
pub fn ssh_docker_permission_denied(dest: &SshDest) -> String {
    format!(
        "the login on {dest} may not use its docker daemon: add it to the `docker` group, or use \
         a login that is in it"
    )
}

/// `docker compose` is not run on `dest` over ssh (MOD-131 plan P38): a run with components
/// does not run on an ssh_docker target.
#[must_use]
pub fn ssh_docker_compose_refused(dest: &SshDest) -> String {
    format!(
        "docker compose is not run on {dest} over ssh: a run's components start only on this \
         box's own docker, so a run with components cannot use an ssh_docker target"
    )
}

/// The docker daemon on `dest` maps container users to other ids (MOD-131 plan P43): rootless
/// docker, or a daemon with `userns-remap`.
#[must_use]
pub fn ssh_docker_user_namespace(dest: &SshDest) -> String {
    format!(
        "the docker daemon on {dest} runs rootless or with userns-remap: an ssh_docker target \
         runs its containers as the login's own user and group ids, which such a daemon maps to \
         others, so the run's files there would not be the login's"
    )
}

/// The user and group ids and the home of the login on `dest` could not be read (MOD-131 plan
/// P42); `why` says how.
#[must_use]
pub fn ssh_docker_identity_unreadable(dest: &SshDest, why: &str) -> String {
    format!("the user, group and home of the login on {dest} could not be read: {why}")
}

/// The target cannot be reached from the box `driver` (MOD-131 D1); `why` is the channel's
/// sentence. `driver` is escaped.
#[must_use]
pub fn target_unreachable_from(driver: &str, why: &str) -> String {
    format!("unreachable from {}: {why}", escape_controls(driver))
}
