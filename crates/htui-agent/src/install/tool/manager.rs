//! The manager routes (plan MOD-179 D3, D10): the planned argv, re-checked against the seed and run
//! one step at a time, then the box probe.
//!
//! Nothing here can run a command the seed's [`ToolSource`] would not build: the plan's argv is
//! rebuilt with [`steps`] and compared before the first spawn, and the manager's executable is
//! resolved again and must be the file the plan showed (hazard H-16). A manager writes outside
//! htui's root, so the layout, staging and rollback of the archive route have nothing to do here
//! (plan D2); the box probe alone says whether the tool is there (`R-AGT-6`).

use std::collections::VecDeque;
use std::path::Path;
use std::process::{ExitStatus, Stdio};

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::latest::plain_version;
use super::{
    Manager, ToolInstallRecord, ToolJob, ToolManifest, ToolOutcome, ToolRoute, ToolSource,
    manifest_path, recheck_probe, reprobe, steps,
};
use crate::install::{Consent, InstallError, InstallPhase, InstallProgress, Installer};
use crate::probe::{INSTALL_ROOT_VAR, ProbeEnv, install_root, resolve_tool};

/// How many lines of a manager's output an error carries.
const TAIL_LINES: usize = 20;

/// A longer line is cut here: the tail is for a pane, and a manager's progress bar is one line of
/// carriage returns.
const LINE_MAX_BYTES: usize = 1024;

/// Runs the plan's manager route.
///
/// 1. The re-check (plan D10): the plan's probe key is the seed entry's; a version, when the plan
///    pins one, is a plain version word, and a source that takes a pin (uv, mise) pins exactly the
///    plan's latest; the seed entry still lists a source of this manager whose argv, rebuilt from
///    the plan's program, action and version, is the plan's argv; and the manager's spec probe
///    resolves, on this box now, to the file the plan named.
/// 2. Each step in order, in the box's environment minus htui's own secret variables, from the
///    box's home (never a repository: mise reads project configuration), bounded by
///    `command_timeout` and by `cancel`.
/// 3. The box probe. A tool it finds is recorded in the tool manifest with the route and the
///    version the probe reports, and a manifest that will not write is logged, not returned: the
///    tool is installed and the caller must still record the probe. A tool it does not find is
///    [`ToolOutcome::Failed`] and the manifest is left as it was.
///
/// # Errors
///
/// [`InstallError::PlanChanged`] when the re-check fails, before anything runs;
/// [`InstallError::Command`] when a step exits non-zero or outlives the timeout;
/// [`InstallError::Cancelled`]; [`InstallError::Io`] when there is no install root or a step
/// cannot be started.
pub(crate) async fn install(
    installer: &Installer,
    job: ToolJob<'_>,
    progress: &mut (dyn FnMut(InstallProgress) + Send),
    cancel: &CancellationToken,
) -> Result<ToolOutcome, InstallError> {
    let ToolRoute::Manager {
        manager,
        program,
        steps: planned,
        version,
        ..
    } = &job.plan.route
    else {
        return Err(InstallError::PlanChanged {
            what: "the plan is not a manager route".to_owned(),
        });
    };
    let manager = *manager;

    // 1. The re-check, before anything runs.
    recheck_probe(&job)?;
    recheck_version(&job, manager, version.as_deref())?;
    let source = recheck_source(&job, manager, program, planned, version.as_deref())?;
    recheck_program(&job, manager, program).await?;
    let root = install_root(job.env).ok_or_else(|| InstallError::Io {
        what: "tool manifest".to_owned(),
        message: format!("{INSTALL_ROOT_VAR} does not name an install root"),
    })?;
    let cwd = job.env.home.clone().unwrap_or_else(std::env::temp_dir);

    // 2. The steps.
    let total = planned.len() as u64;
    for (done, argv) in planned.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(InstallError::Cancelled);
        }
        progress(InstallProgress {
            phase: InstallPhase::Running,
            done: done as u64,
            total: Some(total),
        });
        run_step(
            argv,
            job.env,
            &cwd,
            installer.config().command_timeout,
            cancel,
        )
        .await?;
    }
    progress(InstallProgress {
        phase: InstallPhase::Running,
        done: total,
        total: Some(total),
    });

    // 3. The box probe.
    progress(InstallProgress {
        phase: InstallPhase::Probing,
        done: 0,
        total: None,
    });
    let (probe, found) = reprobe(&job).await;
    let plan = job.plan;
    let Some(tool) = found else {
        return Ok(ToolOutcome::Failed {
            key: plan.key.clone(),
            action: plan.action,
            reason: format!(
                "{manager} finished but the box probe does not find {} on PATH",
                plan.probe
            ),
            probe,
            restored: None,
            record: None,
        });
    };
    let version = if tool.version.is_empty() {
        plan.latest.clone()
    } else {
        tool.version.clone()
    };

    let path = manifest_path(&root, &plan.key);
    let mut manifest = ToolManifest::load(&path).await;
    if plan.consent.is_none() {
        manifest.consent = Some(Consent {
            license: plan.license.clone(),
            license_url: plan.license_url.clone(),
            accepted_at: job.now,
            version: plan.latest.clone(),
        });
    }
    manifest.installed = Some(ToolInstallRecord {
        route: source.route_name().to_owned(),
        version: version.clone(),
        record: None,
        installed_at: job.now,
    });
    if let Err(error) = manifest.store(&path).await {
        warn!(
            manifest = %path.display(),
            %error,
            "the tool manifest could not be written; consent will be asked again"
        );
    }

    Ok(ToolOutcome::Installed {
        key: plan.key.clone(),
        action: plan.action,
        version,
        tool,
        probe,
        record: None,
        removed_versions: Vec::new(),
        shadowed_by: None,
    })
}

/// The plan's pin (plan D10): a plain version word when there is one, and for a source that takes
/// a pin, exactly the plan's latest, the version `y` read.
fn recheck_version(
    job: &ToolJob<'_>,
    manager: Manager,
    version: Option<&str>,
) -> Result<(), InstallError> {
    let plan = job.plan;
    let changed = |what: String| Err(InstallError::PlanChanged { what });
    for word in version.into_iter().chain([plan.latest.as_str()]) {
        if let Err(what) = plain_version("the plan", word) {
            return changed(what);
        }
    }
    // Every uv and mise source takes a pin ([`steps`]); brew and scoop install what their own
    // index serves.
    let pinned = matches!(manager, Manager::Uv | Manager::Mise);
    if pinned && version != Some(plan.latest.as_str()) {
        return changed(format!(
            "the plan pins {} and its latest is {}",
            version.unwrap_or("no version"),
            plan.latest
        ));
    }
    Ok(())
}

/// The seed entry's source of `manager` whose argv is the plan's (plan D10): the seed decides what
/// may run, the plan only which of those things `y` saw.
fn recheck_source<'a>(
    job: &ToolJob<'a>,
    manager: Manager,
    program: &Path,
    planned: &[Vec<String>],
    version: Option<&str>,
) -> Result<&'a ToolSource, InstallError> {
    let mut listed = false;
    for source in &job.entry.sources {
        if source.manager() != Some(manager) {
            continue;
        }
        listed = true;
        if steps(program, source, job.plan.action, version).as_deref() == Some(planned) {
            return Ok(source);
        }
    }
    let what = if listed {
        format!("the seed would not build the planned {manager} commands")
    } else {
        format!(
            "the seed no longer lists a {manager} source for `{}`",
            job.plan.key
        )
    };
    Err(InstallError::PlanChanged { what })
}

/// The manager's spec probe resolves, on the box now, to the file the plan named (plan D10).
async fn recheck_program(
    job: &ToolJob<'_>,
    manager: Manager,
    program: &Path,
) -> Result<(), InstallError> {
    let moved = |now: &str| InstallError::PlanChanged {
        what: format!("{manager} was {} at consent and {now}", program.display()),
    };
    let Some(probe) = job.spec.spec.tools.get(manager.probe_key()) else {
        return Err(moved("the box probe spec no longer looks for it"));
    };
    let env = ProbeEnv {
        versions: false,
        ..job.env.clone()
    };
    let resolved = match resolve_tool(probe, &env).await {
        Ok(Some(found)) => found.path,
        Ok(None) => return Err(moved("is not on PATH now")),
        Err(error) => return Err(moved(&format!("cannot be looked for now: {error}"))),
    };
    let same = match (
        tokio::fs::canonicalize(&resolved).await,
        tokio::fs::canonicalize(program).await,
    ) {
        (Ok(now), Ok(then)) => now == then,
        _ => false,
    };
    if same {
        Ok(())
    } else {
        Err(moved(&format!("resolves to {} now", resolved.display())))
    }
}

/// How one step ended, when it did not exit by itself.
enum Stop {
    Exited(std::io::Result<ExitStatus>),
    TimedOut,
    Cancelled,
}

/// Runs one argv to its exit, keeping the last [`TAIL_LINES`] lines of its output.
///
/// The environment is the box's variables and nothing inherited from htui, less htui's own secret
/// variables (`R-SEC-2`): the box's copy of the process environment carries them, and a manager is
/// third-party code. A timeout or a cancel ends whatever the manager started too (a build backend,
/// a download helper): on unix it leads its own process group, on Windows it runs in a job object
/// (and without one, only the manager itself is killed, when the system refuses the job).
async fn run_step(
    argv: &[String],
    env: &ProbeEnv,
    cwd: &Path,
    timeout: std::time::Duration,
    cancel: &CancellationToken,
) -> Result<(), InstallError> {
    let Some((program, args)) = argv.split_first() else {
        return Ok(());
    };
    let build = || {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .env_clear()
            .envs(&env.vars)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // After `.envs`, so the box's variables cannot re-add one.
        for key in htui_core::secret::HTUI_OWN_ENV {
            command.env_remove(key);
        }
        CommandWrap::from(command)
    };
    let mut child: Box<dyn ChildWrapper> = spawn(build).map_err(|error| InstallError::Io {
        what: format!("run `{}`", argv.join(" ")),
        message: error.to_string(),
    })?;
    let stdout = child.stdout().take();
    let stderr = child.stderr().take();

    let mut out_tail = Tail::default();
    let mut err_tail = Tail::default();
    let stop = {
        let finished = async {
            let ((), (), status) =
                tokio::join!(out_tail.read(stdout), err_tail.read(stderr), child.wait());
            status
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Stop::Cancelled,
            status = finished => Stop::Exited(status),
            () = tokio::time::sleep(timeout) => Stop::TimedOut,
        }
    };

    let mut timed_out = false;
    let status = match stop {
        Stop::Exited(Ok(status)) if status.success() => return Ok(()),
        Stop::Exited(Ok(status)) => status.code(),
        Stop::Exited(Err(error)) => {
            return Err(InstallError::Io {
                what: format!("wait for `{}`", argv.join(" ")),
                message: error.to_string(),
            });
        }
        Stop::Cancelled => {
            let _ = Box::into_pin(child.kill()).await;
            return Err(InstallError::Cancelled);
        }
        Stop::TimedOut => {
            let _ = Box::into_pin(child.kill()).await;
            err_tail.push(format!(
                "htui timed out after {} s and killed it",
                timeout.as_secs()
            ));
            timed_out = true;
            None
        }
    };
    // A manager that reports its failure on stdout is still heard.
    let tail = if err_tail.lines.is_empty() {
        out_tail.lines
    } else {
        err_tail.lines
    };
    Err(InstallError::Command {
        argv: argv.to_vec(),
        status,
        stderr_tail: tail.into(),
        timed_out,
    })
}

/// Spawns a manager under the supervision a session gets: its own process group on unix.
#[cfg(unix)]
fn spawn(build: impl Fn() -> CommandWrap) -> std::io::Result<Box<dyn ChildWrapper>> {
    let mut wrapped = build();
    wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());
    wrapped.wrap(KillOnDrop);
    wrapped.spawn()
}

/// Spawns a manager under the supervision a session gets: `CREATE_NO_WINDOW` and a job object on
/// Windows, so a kill ends its children too. A refused job object degrades to the manager alone,
/// as a session's spawn does (`launch.rs`).
#[cfg(windows)]
fn spawn(build: impl Fn() -> CommandWrap) -> std::io::Result<Box<dyn ChildWrapper>> {
    use process_wrap::tokio::{CreationFlags, JobObject};
    use windows::Win32::System::Threading::PROCESS_CREATION_FLAGS;

    let flags = || CreationFlags(PROCESS_CREATION_FLAGS(crate::launch::CREATE_NO_WINDOW));
    let mut wrapped = build();
    wrapped.wrap(flags());
    wrapped.wrap(JobObject);
    wrapped.wrap(KillOnDrop);
    match wrapped.spawn() {
        Ok(child) => Ok(child),
        Err(error) => {
            warn!(%error, "job object assignment refused; running the manager without it");
            let mut wrapped = build();
            wrapped.wrap(flags());
            wrapped.wrap(KillOnDrop);
            wrapped.spawn()
        }
    }
}

/// The last [`TAIL_LINES`] lines of one stream, lossily decoded.
#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    partial: Vec<u8>,
}

impl Tail {
    /// Reads `stream` to its end. A read error ends it as the end would.
    async fn read(&mut self, stream: Option<impl AsyncRead + Unpin>) {
        let Some(mut stream) = stream else {
            return;
        };
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => self.feed(&chunk[..read]),
            }
        }
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.finish(&rest);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\n' {
                let line = std::mem::take(&mut self.partial);
                self.finish(&line);
            } else if self.partial.len() < LINE_MAX_BYTES {
                self.partial.push(byte);
            }
        }
    }

    fn finish(&mut self, line: &[u8]) {
        let line = String::from_utf8_lossy(line);
        self.push(line.trim_end_matches('\r').to_owned());
    }

    fn push(&mut self, line: String) {
        if self.lines.len() == TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
}
