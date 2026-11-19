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
use super::cli::{DockerCli, classify};
use super::{RUN_ROOT, env_name_refused};
use crate::driver::DriverFuture;
use crate::error::{DriverError, Result};
use crate::launch::{RemoteStop, ResolvedLaunch, StopSignal};
use crate::placement::{LaunchDecorator, Wrapped};

/// The `sh -c` script a session's launch runs under (plan P21): `$0` is `htui-session`, `$1` the
/// token, `$2` how many names follow to unset, then the command.
///
/// It unsets the names, answers 127 with `htui-exec: <prog>: not found` when the program is not
/// on the container's `PATH`, records its pid in `${TMPDIR:-/tmp}/htui-exec-<token>.pid` (the
/// file [`KILL_SCRIPT`](super::channel::KILL_SCRIPT) and
/// [`SIGNAL_SCRIPT`](super::channel::SIGNAL_SCRIPT) read), runs the command and passes its exit
/// through.
pub const SESSION_WRAPPER: &str = r#"t=$1; k=$2; shift 2; while [ "$k" -gt 0 ]; do unset "$1"; shift; k=$((k-1)); done
p="${TMPDIR:-/tmp}/htui-exec-$t.pid"
command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
echo $$ >"$p"; "$@"; s=$?; rm -f "$p"; exit $s"#;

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

impl LaunchDecorator for DockerLauncher {
    fn describe(&self) -> String {
        format!("container {}", self.container)
    }

    /// `launch` as `docker exec` into the container: `-i` only when `stdin`, `-w` the target's
    /// `cwd` (a relative one under [`RUN_ROOT`]), `-e` each launch name but htui's own, sorted.
    ///
    /// # Errors
    /// [`DriverError::Spawn`] with [`env_name_refused`] for a name that cannot be passed; with a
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
        })
    }

    /// Docker's own failure (a gone or stopped container, a daemon that is down, a program not
    /// in the image), as [`classify`] tells it.
    fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
        classify(code, stderr, &self.container).map(|err| err.to_string())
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
    use super::passable;

    #[test]
    fn a_passable_name_is_not_empty_and_holds_no_equals_or_nul() {
        assert!(passable("HTUI_SESSION"));
        assert!(passable("a.b-c"));
        assert!(!passable(""));
        assert!(!passable("A=B"));
        assert!(!passable("A\0B"));
    }
}
