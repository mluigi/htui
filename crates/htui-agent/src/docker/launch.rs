//! A session's launch carried into a run's container (MOD-44 plan P20, P21, P22).
//!
//! [`DockerLauncher`] is the [`LaunchDecorator`] of a run on a docker target: this box spawns the
//! docker client, `docker exec [-i] -w <cwd> [-e NAME]… <ctr> sh -c "$SESSION_WRAPPER"
//! htui-session <token> <k> <unset…> <command> <args…>`, and the agent runs in the container.
//!
//! - **Values never ride on an argument.** Each launch variable is passed by name (`-e NAME`):
//!   its value is in the client's environment, which docker copies into the exec. htui's own
//!   variables (`HTUI_OWN_ENV`) are never named, and the client never holds them.
//! - **The unset names** (MOD-97's billing strip) are unset by the wrapper, since an image `ENV`
//!   could set them.
//! - **Stops go into the container.** `docker exec` does not proxy a signal to the exec'd process,
//!   so [`DockerRemote`] signals and kills the group the wrapper recorded with an exec of its own
//!   ([`SIGNAL_SCRIPT`](super::channel::SIGNAL_SCRIPT), [`KILL_SCRIPT`](super::channel::KILL_SCRIPT)).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::channel::{DockerExec, kill_argv, signal_argv, stop_exec};
use super::cli::{DockerCli, classify_exec};
use super::{RUN_ROOT, env_name_refused, env_name_reserved};
use crate::driver::DriverFuture;
use crate::error::{DriverError, Result};
use crate::launch::{RemoteStop, ResolvedLaunch, StopSignal};
use crate::placement::{LaunchDecorator, Wrapped};

/// The `sh -c` script a session's launch runs under (plan P21): `$0` is `htui-session`, `$1` the
/// token, `$2` how many names follow to unset, then the command.
///
/// It unsets the names (skipping one that is no shell identifier, which `unset` would end the
/// wrapper on: MOD-44 R1 A-L2), then goes on as
/// [`EXEC_WRAPPER`](super::channel::EXEC_WRAPPER) does: 127 with `htui-exec: <prog>: not found`
/// when the program is not on the container's `PATH`, its pid in the fixed
/// `/tmp/htui-exec-<token>.pid` whatever `TMPDIR` the launch passes (the file
/// [`KILL_SCRIPT`](super::channel::KILL_SCRIPT) and
/// [`SIGNAL_SCRIPT`](super::channel::SIGNAL_SCRIPT) read: MOD-44 R1 A-M4), 137 when a kill came
/// first, [`STARTED`](super::cli::STARTED) on stderr, the command, and its exit passed through.
pub const SESSION_WRAPPER: &str = concat!(
    r#"t=$1; k=$2; shift 2; while [ "$k" -gt 0 ]; do case $1 in ''|[0-9]*|*[!A-Za-z0-9_]*) ;; *) unset "$1" ;; esac; shift; k=$((k-1)); done
p=/tmp/htui-exec-$t.pid
"#,
    wrapper_tail!()
);

/// The [`LaunchDecorator`] of one run's container: every launch is one `docker exec` into it.
#[derive(Debug, Clone)]
pub struct DockerLauncher {
    cli: DockerCli,
    container: String,
    local_dir: Option<PathBuf>,
}

impl DockerLauncher {
    /// The launcher into `container` through `cli`. The client runs in `local_dir` on this box
    /// (the run's mounted directory), or the temporary directory when there is none.
    #[must_use]
    pub fn new(cli: DockerCli, container: String, local_dir: Option<PathBuf>) -> Self {
        Self {
            cli,
            container,
            local_dir,
        }
    }
}

/// Whether `name` can be passed as `-e NAME`: not empty, no `=` and no NUL.
fn passable(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

/// Whether the `docker` client on this box reads `name` for its own configuration (which daemon,
/// context, TLS material or config directory), so a launch's value for it would reconfigure the
/// client rather than reach the container: `HOME` and every `DOCKER_` name (MOD-44 R1 A-M3).
fn reserved(name: &str) -> bool {
    name == "HOME" || name.starts_with("DOCKER_")
}

impl LaunchDecorator for DockerLauncher {
    fn describe(&self) -> String {
        format!("container {}", self.container)
    }

    /// `launch` as `docker exec` into the container: `-i` only when `stdin`, `-w` the target's
    /// `cwd` (a relative one under [`RUN_ROOT`]), `-e` each launch name but htui's own, sorted.
    ///
    /// # Errors
    /// [`DriverError::Spawn`] with [`env_name_refused`] for a name that cannot be passed, with
    /// [`env_name_reserved`] for one the docker client reads itself (`HOME`, `DOCKER_…`); with a
    /// sentence when the docker program or `cwd` is not UTF-8.
    fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped> {
        let env: std::collections::BTreeMap<String, String> = launch
            .env
            .iter()
            .filter(|(name, _)| !htui_core::secret::HTUI_OWN_ENV.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        if let Some(name) = env.keys().find(|name| !passable(name)) {
            return Err(DriverError::Spawn(env_name_refused(name)));
        }
        if let Some(name) = env.keys().find(|name| reserved(name)) {
            return Err(DriverError::Spawn(env_name_reserved(name)));
        }
        let names: Vec<String> = env.keys().cloned().collect();
        let program = self.cli.program().to_str().ok_or_else(|| {
            DriverError::Spawn(format!(
                "the docker program {} is not a UTF-8 path",
                self.cli.program().display()
            ))
        })?;
        let workdir = Path::new(RUN_ROOT).join(cwd);
        let workdir = workdir.to_str().ok_or_else(|| {
            DriverError::Spawn(format!(
                "the working directory {} in {} is not a UTF-8 path",
                workdir.display(),
                self.describe()
            ))
        })?;
        let token = uuid::Uuid::new_v4().to_string();
        let mut command = vec![launch.env_remove.len().to_string()];
        command.extend(launch.env_remove.iter().cloned());
        command.push(launch.command.clone());
        command.extend(launch.args.iter().cloned());
        let args = DockerExec {
            container: &self.container,
            workdir,
            user: None,
            env_names: &names,
            stdin,
            wrapper: SESSION_WRAPPER,
            name: "htui-session",
        }
        .argv(&token, &command);
        Ok(Wrapped {
            local: ResolvedLaunch {
                command: program.to_owned(),
                args,
                env,
                env_remove: Vec::new(),
            },
            local_cwd: self.local_dir.clone().unwrap_or_else(std::env::temp_dir),
            remote: Arc::new(DockerRemote {
                cli: self.cli.clone(),
                container: self.container.clone(),
                token,
            }),
            preamble: None,
        })
    }

    /// Docker's own failure (a gone or stopped container, a daemon that is down, a program not
    /// in the image), as [`classify_exec`] tells it: a stderr past the wrapper's started line is
    /// the process's own, whatever it says.
    fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
        classify_exec(code, stderr, &self.container).map(|err| err.to_string())
    }
}

/// How a [`DockerLauncher`] launch is stopped inside its container: an exec of
/// [`SIGNAL_SCRIPT`](super::channel::SIGNAL_SCRIPT) or [`KILL_SCRIPT`](super::channel::KILL_SCRIPT)
/// on the group its wrapper recorded under the token. Both run under
/// [`KILL_TIMEOUT`](super::channel::KILL_TIMEOUT), and a failure is a warning, never an error.
#[derive(Debug)]
pub struct DockerRemote {
    cli: DockerCli,
    container: String,
    token: String,
}

impl DockerRemote {
    /// The token naming the launch's pid file.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl RemoteStop for DockerRemote {
    fn signal(&self, signal: StopSignal) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            stop_exec(
                &self.cli,
                &self.container,
                "session",
                "signal",
                signal_argv(&self.container, &self.token, signal),
            )
            .await;
            Ok(())
        })
    }

    fn kill(&self) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            stop_exec(
                &self.cli,
                &self.container,
                "session",
                "kill",
                kill_argv(&self.container, &self.token),
            )
            .await;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{passable, reserved};

    #[test]
    fn the_docker_clients_own_names_are_reserved() {
        for name in [
            "HOME",
            "DOCKER_HOST",
            "DOCKER_CONTEXT",
            "DOCKER_CONFIG",
            "DOCKER_API_VERSION",
        ] {
            assert!(reserved(name), "{name}");
        }
        for name in ["HOMEDIR", "HTUI_SESSION", "MY_DOCKER_HOST", "docker_host"] {
            assert!(!reserved(name), "{name}");
        }
    }

    #[test]
    fn a_passable_name_is_not_empty_and_holds_no_equals_or_nul() {
        assert!(passable("HTUI_SESSION"));
        assert!(passable("a.b-c"));
        assert!(!passable(""));
        assert!(!passable("A=B"));
        assert!(!passable("A\0B"));
    }
}
