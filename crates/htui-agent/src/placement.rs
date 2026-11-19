//! Where a session's agent runs when it is not this box (MOD-44 P19, ANA-42 §7.2's decorator).
//!
//! A run on a target that is not this box (a docker container) still spawns its agent **here**:
//! the process this box starts is a client (`docker exec …`) of the agent that runs there. The
//! adapters stay what they are. A [`SessionSpec`](crate::driver::SessionSpec) whose `place` is set
//! hands the launch it resolved to the place's [`LaunchDecorator`], which answers what this box
//! spawns instead ([`Wrapped::local`]) and how the process on the target is stopped
//! ([`Wrapped::remote`], attached to the [`Spawned`] with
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

    /// The wrapper every [`Hop`] launch runs under: plan P21's session wrapper itself
    /// ([`SESSION_WRAPPER`](crate::docker::launch::SESSION_WRAPPER), MOD-44 R1 A-L4). `$0` is
    /// `htui-session`, `$1` the token, `$2` how many names follow to unset, then the command.
    ///
    /// A hop runs it with its pid files in a directory of its own instead of `/tmp`, as the fake
    /// docker maps them into each container.
    pub const WRAPPER: &str = crate::docker::launch::SESSION_WRAPPER;

    /// The wrappers' fixed pid file prefix inside a container.
    const PID_PREFIX: &str = "/tmp/htui-exec-";

    /// A hop's directory for its wrappers' pid files (and the kill marks), removed with the last
    /// hop or remote holding it.
    #[derive(Debug)]
    struct PidDir(PathBuf);

    impl PidDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("htui-hop-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("create the hop's pid directory");
            Self(dir)
        }

        /// `script` with the fixed pid file prefix moved into this directory.
        fn script(&self, script: &str) -> String {
            script.replace(PID_PREFIX, &format!("{}/htui-exec-", self.0.display()))
        }

        fn pid_file(&self, token: &str) -> PathBuf {
            self.0.join(format!("htui-exec-{token}.pid"))
        }
    }

    impl Drop for PidDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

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
    #[derive(Debug)]
    pub struct Hop {
        calls: Arc<Mutex<Calls>>,
        pids: Arc<PidDir>,
    }

    impl Default for Hop {
        fn default() -> Self {
            Self {
                calls: Arc::default(),
                pids: Arc::new(PidDir::new()),
            }
        }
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
            std::fs::read_to_string(self.pids.pid_file(&token))
                .ok()?
                .trim()
                .parse()
                .ok()
        }
    }

    impl LaunchDecorator for Hop {
        fn describe(&self) -> String {
            "hop on this box".to_owned()
        }

        fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped> {
            let token = uuid::Uuid::new_v4().to_string();
            let wrapper = self.pids.script(WRAPPER);
            let script = if stdin {
                wrapper
            } else {
                format!("exec </dev/null\n{wrapper}")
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
                    pids: Arc::clone(&self.pids),
                }),
            })
        }
    }

    /// A [`Hop`] launch's remote stop.
    #[derive(Debug)]
    struct HopRemote {
        token: String,
        calls: Arc<Mutex<Calls>>,
        pids: Arc<PidDir>,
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
                    .arg("-c")
                    .arg(self.pids.script(crate::docker::channel::KILL_SCRIPT))
                    .arg("htui-kill")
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
