//! The target channel: how htui runs one command on a target box (MOD-132 M1, plan P1-P3).
//!
//! A target is the box a run's repository clone lives on. htui reaches it through a
//! [`TargetChannel`], which runs one argv there and reports how it exited. The seam is argv only:
//! no working directory and no environment travel with a command. Every `git` command names its
//! repository with `-C <dir>`, and configuration travels as `-c key=value` argv, so the same
//! [`ExecSpec`] fits `docker exec -i <ctr> argv` (MOD-44) and `ssh -T host -- argv` (MOD-131); what
//! those real channels owe is on [`TargetChannel`]. Stdin is nothing or a file on this box read
//! from an offset; stdout is a tail or a fresh private file with a byte cap; stderr is always a
//! tail; a deadline kills the command.
//!
//! Four implementations: [`LocalChannel`], which runs the argv on this box under its real `HOME`
//! (an enrolled worker's own target); [`StandInChannel`] (feature `test-support`), which runs the argv on
//! this box under a throwaway `home`; [`DockerChannel`](crate::docker::channel::DockerChannel)
//! (MOD-44), which runs it in a container through `docker exec`; and
//! [`SshChannel`](crate::ssh::channel::SshChannel) (MOD-131), which runs it on another machine
//! through `ssh`. All run their child through the same private supervision (`supervise`); the
//! two remote ones share their wrapper's started line and kill script ([`STARTED`],
//! [`KILL_SCRIPT`]).

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

/// The future a [`TargetChannel`] returns: boxed, so the trait stays dyn-compatible, as
/// `DriverFuture` and `htui_orch`'s `IsolatorFuture` are.
pub type ChannelFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ChannelError>> + Send + 'a>>;

/// Set to `1` in every command the stand-in runs (plan P4).
///
/// Hostile fixtures create their sentinel only when it is **unset**: a hook that fires on the
/// target is the target's own business, one that fires on this box is a failure.
pub const STAND_IN_MARKER: &str = "HTUI_STAND_IN_TARGET";

/// Bytes kept of a tail-captured stream: the **last** 64 KiB, since the line that says why a
/// command failed is the last one it wrote.
pub const OUTPUT_TAIL: usize = 64 * 1024;

/// Where a command's stdin comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinFrom {
    /// Nothing: the command reads end of file at once.
    Null,
    /// A file on this box, read from `offset` (a bundle's pack starts after its header).
    File {
        /// The file to read.
        path: PathBuf,
        /// The first byte handed to the command.
        offset: u64,
    },
}

/// Where a command's stdout goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdoutTo {
    /// The last [`OUTPUT_TAIL`] bytes, lossily decoded into [`ExecOutput::stdout`].
    Tail,
    /// A new file on this box: created with `create_new` (`0600` on Unix), holding at most `cap`
    /// bytes. Past the cap the command is killed, the file removed and
    /// [`ChannelError::OverCap`] returned. On any other error the file is removed too; after a
    /// non-zero exit it is kept, for the caller to judge and remove.
    File {
        /// The file to create; an existing one is refused before anything runs.
        path: PathBuf,
        /// The most bytes the file may hold.
        cap: u64,
    },
}

/// One command for a [`TargetChannel`] to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSpec {
    /// A short name for the command, used in errors (`"bundle create"`).
    pub verb: &'static str,
    /// The program and its arguments; `argv[0]` is looked up on the target's `PATH`.
    pub argv: Vec<String>,
    /// Where stdin comes from.
    pub stdin: StdinFrom,
    /// Where stdout goes.
    pub stdout: StdoutTo,
    /// How long the command may run before it is killed ([`ChannelError::TimedOut`]).
    pub timeout: Duration,
}

/// How a command exited. A non-zero exit is an answer, not a [`ChannelError`]: each caller
/// classifies its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecOutput {
    /// The exit code; `None` when a signal ended the command.
    pub code: Option<i32>,
    /// The stdout tail under [`StdoutTo::Tail`]; empty under [`StdoutTo::File`].
    pub stdout: String,
    /// The stderr tail, the last [`OUTPUT_TAIL`] bytes, lossily decoded.
    pub stderr: String,
    /// Every byte the command wrote to stdout, whichever way it went.
    pub stdout_bytes: u64,
}

impl ExecOutput {
    /// Whether the command exited 0.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// A command the channel could not run to an exit.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// The target cannot be reached at all; the text names it.
    #[error("{0}")]
    Unreachable(String),
    /// The command could not be started (no such program, an empty argv).
    #[error("{0}")]
    Spawn(String),
    /// The deadline passed and the command was killed.
    ///
    /// The stand-in kills the command's process group (its job object on Windows) on this box. A
    /// remote channel owes the same on the target: killing only its local client (`ssh`,
    /// `docker`) is not enough, see [`TargetChannel`].
    #[error("{verb} timed out after {} s on the target; it was killed", after.as_secs())]
    TimedOut {
        /// The command's [`ExecSpec::verb`].
        verb: &'static str,
        /// Its [`ExecSpec::timeout`].
        after: Duration,
    },
    /// Stdout passed its [`StdoutTo::File`] cap; the command was killed and the file removed.
    #[error("{verb} wrote more than {cap} bytes; it was killed and its output removed")]
    OverCap {
        /// The command's [`ExecSpec::verb`].
        verb: &'static str,
        /// The cap it passed.
        cap: u64,
    },
    /// Reading stdin, writing stdout's file or waiting for the command failed.
    #[error("target channel I/O: {0}")]
    Io(#[from] std::io::Error),
}

/// How htui runs a command on a target (plan P1, P2).
///
/// # What a real channel owes
///
/// The stand-in runs on this box, so it meets these for free; a remote channel (MOD-44's
/// `docker exec`, MOD-131's `ssh`) must meet them itself.
///
/// - **Its own failures are errors, never exit codes.** A transport failure maps to
///   [`ChannelError::Unreachable`] (the target cannot be reached) or [`ChannelError::Spawn`] (the
///   command could not be started), not to [`ExecOutput::code`]. `ssh` exits 255 for its own
///   failures, and the docker CLI exits non-zero for a missing or stopped container; passed
///   through, a caller would read `Some(1)` with empty stdout as `git`'s answer. The docker
///   channel tells docker's own lines from a command's with
///   [`docker::cli::classify`](crate::docker::cli::classify), the ssh channel ssh's with
///   [`ssh::cli::classify_exec`](crate::ssh::cli::classify_exec); anything else, `git`'s 1 and
///   128 included, is the command's answer. A classified exec removes the [`StdoutTo::File`] it
///   created, as any other error does.
/// - **A deadline kills the remote process too.** Killing the local client leaves the command
///   running on the target. A channel that cannot kill it there wraps the remote side so the
///   target ends it itself (`timeout`, `setsid` and a group kill).
/// - **A relative path resolves against the channel's working directory**, which a real channel
///   fixes: the docker channel runs every exec with `-w` at the run's volume
///   ([`docker::RUN_ROOT`](crate::docker::RUN_ROOT)), the stand-in under its home. MOD-132's
///   relative `htui-runs/<run>/<repo>` therefore lands in the same place on both. The ssh
///   channel's working directory is the login directory, the remote `$HOME` (MOD-131 P3), so
///   the same relative path resolves under it.
///
/// Notes for the implementers, not code here:
///
/// - `docker exec -i <ctr> argv` takes **no** `--` after the container name: docker stops
///   parsing its own flags there, so a `--` would become the command. The docker channel meets
///   this ([`DockerExec`](crate::docker::channel::DockerExec)).
/// - `ssh` joins its argv into one string that the remote login shell parses again, so every
///   argument needs POSIX shell quoting; the target's login shell is assumed to be POSIX.
pub trait TargetChannel: Send + Sync + fmt::Debug {
    /// The target in words, for sentences: `"stand-in at /tmp/x"`.
    fn describe(&self) -> String;

    /// Runs `spec` on the target and reports how it exited.
    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput>;
}

mod local;
mod remote;
pub(crate) mod supervise;

pub use local::LocalChannel;

pub(crate) use remote::started;
pub use remote::{KILL_SCRIPT, KILL_TIMEOUT, STARTED, strip_started};

#[cfg(feature = "test-support")]
pub use stand_in::{Canned, StandInChannel};

/// The stand-in target (plan P3): every command runs on this box, under `home`.
#[cfg(feature = "test-support")]
mod stand_in {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::Arc;

    use super::supervise::{Sink, open_stdin, spawn_supervised, supervise};
    use super::{
        ChannelError, ChannelFuture, ExecOutput, ExecSpec, STAND_IN_MARKER, TargetChannel,
    };

    /// The variables that redirect `git`'s repository discovery, removed from every command.
    ///
    /// A copy of `htui_orch::isolate::git::SCRUBBED_ENV`, since `htui-agent` cannot depend on
    /// `htui-orch`; the two lists name the same ten variables.
    const SCRUBBED_ENV: [&str; 10] = [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    ];

    /// The variables that hand `git` configuration from outside the stand-in home, removed from
    /// every command; `XDG_CONFIG_HOME` and `GIT_CONFIG_NOSYSTEM` are then set afresh.
    const CONFIG_ENV: [&str; 6] = [
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_NOSYSTEM",
        "XDG_CONFIG_HOME",
    ];

    /// The prefixes of `git`'s numbered configuration pairs (`GIT_CONFIG_KEY_0`,
    /// `GIT_CONFIG_VALUE_0`, ...): every inherited variable that starts with one is removed,
    /// whatever its index, so a stray pair cannot outlive the removed `GIT_CONFIG_COUNT`.
    const CONFIG_ENV_PREFIXES: [&str; 2] = ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"];

    /// A canned answer: the stdout bytes and exit code an argv gets instead of running.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Canned {
        /// What the command "wrote" to stdout, through the spec's [`StdoutTo`](super::StdoutTo), cap included.
        pub stdout: Vec<u8>,
        /// Its exit code.
        pub code: i32,
    }

    type Matcher = dyn Fn(&[String]) -> Option<Canned> + Send + Sync;

    /// A [`TargetChannel`] that runs every argv on this box, with `current_dir` and `HOME` both
    /// `home` (so a relative target path lands under it), [`STAND_IN_MARKER`] set, and
    /// `htui_core::secret::HTUI_OWN_ENV` and the `git` location variables removed.
    ///
    /// Its `git` reads configuration from `home` alone: the variables that point it at other
    /// configuration are removed (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_COUNT`,
    /// `GIT_CONFIG_PARAMETERS`, every `GIT_CONFIG_KEY_*` and `GIT_CONFIG_VALUE_*`),
    /// `XDG_CONFIG_HOME` is `<home>/.config` and `GIT_CONFIG_NOSYSTEM` is `1`.
    ///
    /// Test knobs: [`unreachable`](Self::unreachable) and [`canned`](Self::canned).
    #[derive(Clone)]
    pub struct StandInChannel {
        home: PathBuf,
        unreachable: bool,
        canned: Vec<Arc<Matcher>>,
    }

    impl std::fmt::Debug for StandInChannel {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("StandInChannel")
                .field("home", &self.home)
                .field("unreachable", &self.unreachable)
                .field("canned", &self.canned.len())
                .finish()
        }
    }

    impl StandInChannel {
        /// A reachable stand-in rooted at `home`, with no canned answers.
        #[must_use]
        pub fn new(home: impl Into<PathBuf>) -> Self {
            Self {
                home: home.into(),
                unreachable: false,
                canned: Vec::new(),
            }
        }

        /// The directory every command runs in, and its `HOME`.
        #[must_use]
        pub fn home(&self) -> &Path {
            &self.home
        }

        /// Every exec fails with [`ChannelError::Unreachable`], and nothing runs.
        #[must_use]
        pub fn unreachable(mut self) -> Self {
            self.unreachable = true;
            self
        }

        /// An argv `matcher` accepts is answered with its [`Canned`] instead of running. Matchers
        /// are asked in the order they were added; the first answer wins.
        #[must_use]
        pub fn canned(
            mut self,
            matcher: impl Fn(&[String]) -> Option<Canned> + Send + Sync + 'static,
        ) -> Self {
            self.canned.push(Arc::new(matcher));
            self
        }

        async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
            if self.unreachable {
                return Err(ChannelError::Unreachable(format!(
                    "{} is unreachable: {} was not run",
                    self.describe(),
                    spec.verb
                )));
            }
            if let Some(answer) = self.canned.iter().find_map(|matcher| matcher(&spec.argv)) {
                return answer_canned(spec, answer);
            }
            let Some((program, args)) = spec.argv.split_first() else {
                return Err(ChannelError::Spawn(format!(
                    "{}: an empty argv names no program",
                    spec.verb
                )));
            };
            let stdin = open_stdin(&spec.stdin)?;
            let sink = Sink::open(&spec.stdout)?;
            let build = || -> std::io::Result<tokio::process::Command> {
                let mut command = tokio::process::Command::new(program);
                command.args(args).current_dir(&self.home);
                for key in SCRUBBED_ENV {
                    command.env_remove(key);
                }
                for key in htui_core::secret::HTUI_OWN_ENV {
                    command.env_remove(key);
                }
                for key in CONFIG_ENV {
                    command.env_remove(key);
                }
                for (key, _) in std::env::vars_os() {
                    let numbered = key.to_str().is_some_and(|key| {
                        CONFIG_ENV_PREFIXES
                            .iter()
                            .any(|prefix| key.starts_with(prefix))
                    });
                    if numbered {
                        command.env_remove(&key);
                    }
                }
                command
                    .env("HOME", &self.home)
                    .env("XDG_CONFIG_HOME", self.home.join(".config"))
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env(STAND_IN_MARKER, "1")
                    .stdin(if stdin.is_some() {
                        Stdio::piped()
                    } else {
                        Stdio::null()
                    })
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                Ok(command)
            };
            let mut child = match spawn_supervised(build) {
                Ok(child) => child,
                Err(err) => {
                    sink.discard();
                    return Err(ChannelError::Spawn(format!(
                        "{}: cannot run {program} on {}: {err}",
                        spec.verb,
                        self.describe()
                    )));
                }
            };
            supervise(spec, child.as_mut(), stdin, sink).await
        }
    }

    impl TargetChannel for StandInChannel {
        fn describe(&self) -> String {
            format!("stand-in at {}", self.home.display())
        }

        fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
            Box::pin(self.run(spec))
        }
    }

    /// A canned answer's bytes through the spec's [`StdoutTo`](super::StdoutTo), cap included.
    fn answer_canned(spec: &ExecSpec, answer: Canned) -> Result<ExecOutput, ChannelError> {
        let mut sink = Sink::open(&spec.stdout)?;
        if let Err(stop) = sink.push(&answer.stdout) {
            sink.discard();
            return Err(stop.into_error(spec.verb));
        }
        let (stdout, stdout_bytes) = sink.finish(spec.verb)?;
        Ok(ExecOutput {
            code: Some(answer.code),
            stdout,
            stderr: String::new(),
            stdout_bytes,
        })
    }
}
