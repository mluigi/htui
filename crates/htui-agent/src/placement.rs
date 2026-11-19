//! Where a session's agent runs when it is not this box (MOD-44 P19, ANA-42 §7.2's decorator).
//!
//! A run on a target that is not this box (a docker container) still spawns its agent **here**:
//! the process this box starts is a client (`docker exec …`) of the agent that runs there. The
//! adapters stay what they are. A [`SessionSpec`](crate::driver::SessionSpec) whose `place` is set
//! hands the launch it resolved to the place's [`LaunchDecorator`], which answers what this box
//! spawns instead ([`Wrapped::local`]) and how the process on the target is stopped
//! ([`Wrapped::remote`], attached to the [`Spawned`](crate::launch::Spawned) with
//! [`with_remote`](crate::launch::Spawned::with_remote)).
//!
//! The launch itself is the one recorded for the agent **on the target** (D58's row rules over the
//! target box's `agent_box` row): this box's disk check and `tools::resolve` say nothing about a
//! container, so a placed session never resolves here.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{DriverError, Result};
use crate::launch::{RemoteStop, ResolvedLaunch, Spawned};

/// Where a session's agent (or a command) runs when it is not this box (ANA-42 §7.2's decorator).
pub trait LaunchDecorator: Send + Sync + fmt::Debug {
    /// What it runs in, for sentences: `container htui-run-<run>`.
    fn describe(&self) -> String;

    /// `launch` (a program and paths on the target) as this box spawns it, and how to stop it
    /// there. `cwd` is the working directory on the target.
    ///
    /// `stdin`: the process reads stdin (a session) or end of file (a command).
    ///
    /// # Errors
    /// [`DriverError::Spawn`] when `launch` cannot be carried to the target (a refused name).
    fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped>;

    /// A failure of the transport itself, told from the process's own exit: `Some(sentence)` when
    /// `code` and `stderr` are the client's (a gone container), `None` when they are the process's.
    fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
        let _ = (code, stderr);
        None
    }
}

/// What a [`LaunchDecorator`] answers: the launch this box spawns, where, and the remote stop.
#[derive(Debug)]
pub struct Wrapped {
    /// What this box spawns: the client, with the launch's values in its environment.
    pub local: ResolvedLaunch,
    /// The client's working directory on this box.
    pub local_cwd: PathBuf,
    /// How the process on the target is signalled and killed.
    pub remote: Arc<dyn RemoteStop>,
}

/// A directory of this box mounted on the target: `here` on this box is `there` on the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedDir {
    /// The path on this box.
    pub here: PathBuf,
    /// The same directory as the target sees it.
    pub there: PathBuf,
}

/// How an agent on the target reaches this box's MCP relay: the helper binary it starts and the
/// address that helper dials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayView {
    /// The helper's path on the target.
    pub binary: String,
    /// The relay's address on the target.
    pub address: String,
}

/// What a target gives a run's sessions (M2's `RunHost::session`).
#[derive(Clone, Debug)]
pub struct TargetSession {
    /// How a launch is carried to the target.
    pub decorator: Arc<dyn LaunchDecorator>,
    /// The run's directory for CLI config files, when the target mounts one.
    pub mcp_dir: Option<MountedDir>,
    /// How the target reaches the relay, when it is mounted.
    pub relay: Option<RelayView>,
}

/// One session's place: the decorator, the launch recorded on the target box for this agent (D58's
/// row rules), and the CLI config directory.
///
/// `PartialEq` compares the decorator by identity (`Arc::ptr_eq`), because
/// [`SessionSpec`](crate::driver::SessionSpec) derives `Eq` and a decorator has no value to
/// compare. `Debug` names the decorator by [`LaunchDecorator::describe`]; the launch's own `Debug`
/// redacts every value.
#[derive(Clone)]
pub struct SessionPlace {
    /// How the launch is carried to the target.
    pub decorator: Arc<dyn LaunchDecorator>,
    /// The launch recorded for this agent on the target; `None` when it was never probed there.
    pub launch: Option<ResolvedLaunch>,
    /// Where a CLI session's MCP config file is written (`here`) and named (`there`) (P25).
    pub mcp_dir: Option<MountedDir>,
}

impl PartialEq for SessionPlace {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.decorator, &other.decorator)
            && self.launch == other.launch
            && self.mcp_dir == other.mcp_dir
    }
}

impl Eq for SessionPlace {}

impl fmt::Debug for SessionPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionPlace")
            .field("decorator", &self.decorator.describe())
            .field("launch", &self.launch)
            .field("mcp_dir", &self.mcp_dir)
            .finish()
    }
}

/// The sentence of a placed session whose agent has no launch recorded on the target.
#[must_use]
pub fn not_probed_on_target(target: &str) -> String {
    format!(
        "the agent has no launch recorded in {target}: probe the agent on this target, then run \
         the step again"
    )
}

/// The sentence of a session on a target that does not mount `htui`'s MCP relay.
#[must_use]
pub fn relay_not_mounted(target: &str) -> String {
    format!(
        "htui's MCP relay is not mounted in {target}, so the agent there cannot reach htui's \
         tools: remove the run's container and run the step again"
    )
}

/// The launch a placed session starts from: the place's recorded launch, or
/// [`not_probed_on_target`] when there is none.
pub(crate) fn placed_launch(place: &SessionPlace) -> Result<ResolvedLaunch> {
    place
        .launch
        .clone()
        .ok_or_else(|| DriverError::Spawn(not_probed_on_target(&place.decorator.describe())))
}

/// Spawns a session's `launch`: here in `spec.cwd` when the spec has no place, else wrapped by the
/// place's decorator (`stdin` read), spawned here, with the remote stop attached.
///
/// # Errors
/// The decorator's `wrap` error, or [`crate::launch::spawn`]'s.
pub(crate) async fn spawn_session(
    launch: &ResolvedLaunch,
    spec: &crate::driver::SessionSpec,
) -> Result<Spawned> {
    match &spec.place {
        None => crate::launch::spawn(launch, &spec.cwd).await,
        Some(place) => {
            let wrapped = place.decorator.wrap(launch, &spec.cwd, true)?;
            let spawned = crate::launch::spawn(&wrapped.local, &wrapped.local_cwd).await?;
            Ok(spawned.with_remote(wrapped.remote))
        }
    }
}

/// A decorator for tests whose target is this box (MOD-44 P35).
#[cfg(all(feature = "test-support", unix))]
pub mod testkit {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{LaunchDecorator, Wrapped};
    use crate::driver::DriverFuture;
    use crate::error::{DriverError, Result};
    use crate::launch::{RemoteStop, ResolvedLaunch, StopSignal};

    /// The wrapper every [`Hop`] launch runs under: plan P21's session wrapper. `$0` is
    /// `htui-session`, `$1` the token, `$2` how many names follow to unset, then the command.
    ///
    /// It unsets the names, answers 127 when the program is not found, records its pid in
    /// `${TMPDIR:-/tmp}/htui-exec-<token>.pid` (the file the docker channel's `KILL_SCRIPT`
    /// reads), runs the command and passes its exit through.
    pub const WRAPPER: &str = r#"t=$1; k=$2; shift 2; while [ "$k" -gt 0 ]; do unset "$1"; shift; k=$((k-1)); done
p="${TMPDIR:-/tmp}/htui-exec-$t.pid"
command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
echo $$ >"$p"; "$@"; s=$?; rm -f "$p"; exit $s"#;

    /// One [`Hop::wrap`] call, as the decorator was handed it.
    #[derive(Debug, Clone)]
    pub struct HopWrap {
        /// The launch the adapter resolved.
        pub launch: ResolvedLaunch,
        /// The working directory on the "target".
        pub cwd: PathBuf,
        /// Whether the process reads stdin.
        pub stdin: bool,
        /// The token naming the wrapper's pid file.
        pub token: String,
    }

    #[derive(Debug, Default)]
    struct Calls {
        wraps: Vec<HopWrap>,
        signals: Vec<StopSignal>,
        kills: usize,
    }

    /// A [`LaunchDecorator`] whose target is this box: every launch runs as `setsid -w sh -c
    /// WRAPPER …`, so the command leads its own session and group exactly as a `docker exec`'d
    /// one does, and its pid is in the same file.
    ///
    /// Its remote records every `signal` and `kill`. A `signal` is **only** recorded: real signal
    /// delivery is the live docker suite's. A `kill` is a real group kill through the docker
    /// channel's `KILL_SCRIPT`.
    #[derive(Debug, Default)]
    pub struct Hop {
        calls: Arc<Mutex<Calls>>,
    }

    impl Hop {
        /// A hop with nothing recorded.
        #[must_use]
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Every wrap so far, oldest first.
        #[must_use]
        pub fn wraps(&self) -> Vec<HopWrap> {
            self.calls().wraps.clone()
        }

        /// Every remote signal so far, oldest first.
        #[must_use]
        pub fn signals(&self) -> Vec<StopSignal> {
            self.calls().signals.clone()
        }

        /// How many remote kills have started.
        #[must_use]
        pub fn kills(&self) -> usize {
            self.calls().kills
        }

        /// The pid the last wrap's wrapper recorded, while its pid file exists.
        #[must_use]
        pub fn inner_pid(&self) -> Option<u32> {
            let token = self.calls().wraps.last()?.token.clone();
            std::fs::read_to_string(pid_file(&token))
                .ok()?
                .trim()
                .parse()
                .ok()
        }
    }

    /// `${TMPDIR:-/tmp}/htui-exec-<token>.pid`, as the wrapper names it.
    fn pid_file(token: &str) -> PathBuf {
        let dir = std::env::var_os("TMPDIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        dir.join(format!("htui-exec-{token}.pid"))
    }

    impl LaunchDecorator for Hop {
        fn describe(&self) -> String {
            "hop on this box".to_owned()
        }

        fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped> {
            let token = uuid::Uuid::new_v4().to_string();
            let script = if stdin {
                WRAPPER.to_owned()
            } else {
                format!("exec </dev/null\n{WRAPPER}")
            };
            let mut args: Vec<String> = ["-w", "sh", "-c", &script, "htui-session", &token]
                .map(str::to_owned)
                .into();
            args.push(launch.env_remove.len().to_string());
            args.extend(launch.env_remove.iter().cloned());
            args.push(launch.command.clone());
            args.extend(launch.args.iter().cloned());
            self.calls().wraps.push(HopWrap {
                launch: launch.clone(),
                cwd: cwd.to_path_buf(),
                stdin,
                token: token.clone(),
            });
            Ok(Wrapped {
                local: ResolvedLaunch {
                    command: "setsid".to_owned(),
                    args,
                    env: launch.env.clone(),
                    env_remove: Vec::new(),
                },
                local_cwd: cwd.to_path_buf(),
                remote: Arc::new(HopRemote {
                    token,
                    calls: Arc::clone(&self.calls),
                }),
            })
        }
    }

    /// A [`Hop`] launch's remote stop.
    #[derive(Debug)]
    struct HopRemote {
        token: String,
        calls: Arc<Mutex<Calls>>,
    }

    impl RemoteStop for HopRemote {
        fn signal(&self, signal: StopSignal) -> DriverFuture<'_, ()> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .signals
                .push(signal);
            Box::pin(async { Ok(()) })
        }

        fn kill(&self) -> DriverFuture<'_, ()> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kills += 1;
            Box::pin(async move {
                let mut command = tokio::process::Command::new("sh");
                command
                    .args(["-c", crate::docker::channel::KILL_SCRIPT, "htui-kill"])
                    .arg(&self.token)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true);
                let output =
                    tokio::time::timeout(crate::docker::channel::KILL_TIMEOUT, command.output())
                        .await
                        .map_err(|_| DriverError::Transport("the hop kill timed out".to_owned()))?
                        .map_err(|error| {
                            DriverError::Transport(format!("the hop kill: {error}"))
                        })?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(DriverError::Transport(format!(
                        "the hop kill exited {}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    )))
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Nowhere;

    impl LaunchDecorator for Nowhere {
        fn describe(&self) -> String {
            "nowhere".to_owned()
        }

        fn wrap(&self, _launch: &ResolvedLaunch, _cwd: &Path, _stdin: bool) -> Result<Wrapped> {
            Err(DriverError::Spawn("nowhere".to_owned()))
        }
    }

    fn place(decorator: &Arc<dyn LaunchDecorator>) -> SessionPlace {
        SessionPlace {
            decorator: Arc::clone(decorator),
            launch: None,
            mcp_dir: None,
        }
    }

    #[test]
    fn places_are_equal_by_the_decorators_identity() {
        let one: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        let two: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        assert_eq!(place(&one), place(&one));
        assert_ne!(place(&one), place(&two));
    }

    #[test]
    fn a_place_without_a_launch_is_not_probed_on_its_target() {
        let one: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        match placed_launch(&place(&one)) {
            Err(DriverError::Spawn(message)) => {
                assert_eq!(message, not_probed_on_target("nowhere"));
                assert!(message.contains("nowhere"), "{message}");
            }
            other => panic!("expected a spawn error, got {other:?}"),
        }
    }

    #[test]
    fn the_default_classify_claims_nothing() {
        assert_eq!(
            Nowhere.classify(Some(125), "Error: No such container"),
            None
        );
    }

    #[test]
    fn the_sentences_name_the_target() {
        assert!(relay_not_mounted("container c").contains("container c"));
        assert!(not_probed_on_target("container c").contains("container c"));
    }
}
