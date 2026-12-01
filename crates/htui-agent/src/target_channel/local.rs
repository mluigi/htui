//! The production local channel (MOD-47 M3 T4): a [`TargetChannel`] that runs every argv on this
//! box, for a worker whose target is the box itself.
//!
//! Unlike the test-only stand-in it keeps the user's real `HOME`, ssh agent and `git`
//! configuration: the enrolled box's own credentials are how a clone from a repository's remote
//! works. It removes only what must not reach a target command: htui's own secrets
//! ([`htui_core::secret::HTUI_OWN_ENV`]) and the variables that redirect `git`'s repository
//! discovery, and it forbids a credential prompt (`GIT_TERMINAL_PROMPT=0`), since nobody is at the
//! terminal of a worker. Supervision (deadline, group kill, stdout caps) is the stand-in's.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::supervise::{Sink, open_stdin, spawn_supervised, supervise};
use super::{
    ChannelError, ChannelFuture, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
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

/// A [`TargetChannel`] that runs every argv on this box with `root` as its working directory.
///
/// A relative path in the argv, in [`StdinFrom::File`] or in [`StdoutTo::File`] resolves against
/// `root`, which is created (`0700` on Unix) when missing.
#[derive(Debug, Clone)]
pub struct LocalChannel {
    root: PathBuf,
}

impl LocalChannel {
    /// A channel whose working directory is `root`.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The directory every command runs in.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn ensure_root(&self) -> std::io::Result<()> {
        if self.root.is_dir() {
            return Ok(());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&self.root)
    }

    /// The spec with its file paths made absolute under the root.
    fn resolved(&self, spec: &ExecSpec) -> ExecSpec {
        let mut spec = spec.clone();
        if let StdinFrom::File { path, .. } = &mut spec.stdin {
            *path = self.root.join(&*path);
        }
        if let StdoutTo::File { path, .. } = &mut spec.stdout {
            *path = self.root.join(&*path);
        }
        spec
    }

    async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        let Some((program, args)) = spec.argv.split_first() else {
            return Err(ChannelError::Spawn(format!(
                "{}: an empty argv names no program",
                spec.verb
            )));
        };
        self.ensure_root()?;
        let spec = self.resolved(spec);
        let stdin = open_stdin(&spec.stdin)?;
        let sink = Sink::open(&spec.stdout)?;
        let build = || -> std::io::Result<tokio::process::Command> {
            let mut command = tokio::process::Command::new(program);
            command.args(args).current_dir(&self.root);
            for key in SCRUBBED_ENV {
                command.env_remove(key);
            }
            for key in htui_core::secret::HTUI_OWN_ENV {
                command.env_remove(key);
            }
            command
                .env("GIT_TERMINAL_PROMPT", "0")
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
        supervise(&spec, child.as_mut(), stdin, sink).await
    }
}

impl TargetChannel for LocalChannel {
    fn describe(&self) -> String {
        format!("this box at {}", self.root.display())
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        Box::pin(self.run(spec))
    }
}
