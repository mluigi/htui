//! MOD-117 M3: a workspace's components on this box. The compose seam ([`ComposeCli`], with
//! [`SystemCompose`] over the docker CLI) and its verbs ([`compose_up`], [`compose_stop`],
//! [`compose_ps`], [`remove_labelled`]), and the [`ComponentOps`] a run's components come up by
//! before its first step ([`BringUp`], [`ComponentsUp`]), with the sentences both tell.
//!
//! Every docker call (plan D3) runs in the workspace's `.htui` folder when it exists, else the
//! system temp dir, so compose never loads a `compose.yaml` from htui's own working directory;
//! with every `COMPOSE_*` variable of this process removed ([`compose_strip`]), so none of them
//! redirects a verb to another file or project; and with a component's password as an env var
//! only, never in the argv, never in a file. A non-zero exit is told apart here: no compose
//! plugin ([`ComposeError::NoCompose`]), a daemon that is down ([`ComposeError::Unreachable`]),
//! else the verb's failure with stderr's last line ([`ComposeError::Failed`]).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use htui_agent::docker::cli::{DockerCli, classify};
use htui_agent::docker::docker_unreachable;
use htui_agent::probe::ProbeEnv;
use htui_agent::target_channel::{ChannelError, ExecOutput};
use htui_core::compose::compose_project;
use htui_core::instance::{Instance, InstanceState, PsRow, parse_ps};
use htui_core::model::{
    Project, RunId, TargetKind, WorkspaceBoxPath, WorkspaceComponents, WorkspaceId,
};
use zeroize::Zeroizing;

use crate::secrets::ComponentLayer;
use crate::target::ops::OpsFuture;

/// How long a `docker compose up` may run: image pulls included (plan D3).
pub const UP_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a `docker compose stop` may run (plan D3).
pub const STOP_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a `ps` (compose's or docker's) or a `docker rm` may run (plan D3).
pub const PS_TIMEOUT: Duration = Duration::from_secs(15);

/// `up --wait-timeout`: how long compose waits for the services to be running and healthy.
pub const WAIT_TIMEOUT_SECS: u32 = 120;

/// The prefix of the variables every call removes ([`compose_strip`]).
const COMPOSE_PREFIX: &str = "COMPOSE_";

/// What docker says when the compose plugin is missing.
const NOT_A_DOCKER_COMMAND: &str = "'compose' is not a docker command";

/// The longest [`ComposeError::Failed::detail`], in chars.
const DETAIL_MAX: usize = 200;

/// The compose file under a workspace's folder.
const COMPOSE_FILE: &str = ".htui/docker-compose.yml";

/// [`ComposeError::NoCompose`]'s sentence.
const NO_COMPOSE: &str = "the docker compose plugin is not installed on this box: htui starts \
                          components with `docker compose`";

/// One docker call (plan D3): the verb (`up`, `stop`, `ps`, `ps-labels`, `rm`), the argv after
/// the program, the working directory, the env it adds and its deadline.
///
/// Its `Debug` prints the env's **names** only: a value is a password.
#[derive(Clone)]
pub struct ComposeCall {
    /// The verb, for errors and the fake's script: `up`, `stop`, `ps`, `ps-labels` or `rm`.
    pub verb: &'static str,
    /// The argv after `docker`.
    pub args: Vec<String>,
    /// The working directory.
    pub cwd: PathBuf,
    /// What the call adds to the environment: the passwords of an `up`.
    pub env: Vec<(String, Zeroizing<String>)>,
    /// How long it may run.
    pub timeout: Duration,
}

impl fmt::Debug for ComposeCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComposeCall")
            .field("verb", &self.verb)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field(
                "env",
                &self.env.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            )
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Why a docker call gave no answer (plan D3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ComposeError {
    /// No docker CLI on this box, or it cannot start ([`no_docker_cli`](htui_agent::docker::no_docker_cli)'s sentence).
    #[error("{0}")]
    NoDocker(String),
    /// The docker CLI has no compose plugin.
    #[error("{NO_COMPOSE}")]
    NoCompose,
    /// The docker daemon cannot be reached ([`docker_unreachable`]'s sentence).
    #[error("{0}")]
    Unreachable(String),
    /// The call passed its deadline and was killed.
    #[error("{0}")]
    TimedOut(String),
    /// The call could not be made.
    #[error("{0}")]
    Spawn(String),
    /// The verb exited non-zero: its exit code and stderr's last line (at most 200 chars).
    #[error("{} failed{}: {detail}", command_words(verb), exit_words(*code))]
    Failed {
        /// The verb.
        verb: &'static str,
        /// Its exit code; `None` when a signal ended it.
        code: Option<i32>,
        /// Stderr's last non-empty line, cut, or what was wrong with its output.
        detail: String,
    },
}

/// A verb as the command a person would type.
fn command_words(verb: &str) -> String {
    match verb {
        "ps-labels" => "`docker ps`".to_owned(),
        "rm" => "`docker rm`".to_owned(),
        verb => format!("`docker compose {verb}`"),
    }
}

/// ` (exit 1)`, or nothing for a signal.
fn exit_words(code: Option<i32>) -> String {
    code.map_or_else(String::new, |code| format!(" (exit {code})"))
}

/// The docker client compose runs through (plan D3): [`SystemCompose`] on this box, the fake
/// compose in tests. A non-zero exit is an answer, not an error: the verbs read it.
pub trait ComposeCli: Send + Sync + fmt::Debug {
    /// Runs `call` and reports how it exited.
    fn run<'a>(&'a self, call: &'a ComposeCall) -> OpsFuture<'a, Result<ExecOutput, ComposeError>>;
}

/// The docker CLI on this box (plan D3), located lazily with [`DockerCli::locate`] and kept once
/// found: a podman `docker` shim is used as docker, podman alone is not.
#[derive(Debug)]
pub struct SystemCompose {
    /// The located CLI. A failed locate is not kept (B-L3): docker installed after the first
    /// call is found by the next.
    cli: tokio::sync::OnceCell<DockerCli>,
}

impl SystemCompose {
    /// `docker` on this process's `PATH`, looked for at the first call and again at each call
    /// until it is found.
    #[must_use]
    pub fn detect() -> Self {
        Self {
            cli: tokio::sync::OnceCell::new(),
        }
    }

    /// The docker CLI at `cli`'s path: a test's fake, with no `PATH` edit.
    #[must_use]
    pub fn at(cli: DockerCli) -> Self {
        Self {
            cli: tokio::sync::OnceCell::new_with(Some(cli)),
        }
    }

    /// The CLI, located on `PATH` by the first call that finds it.
    async fn cli(&self) -> Result<&DockerCli, ComposeError> {
        self.cli_by(|| async {
            let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
            DockerCli::locate(&ProbeEnv::host(cwd).without_versions())
                .await
                .map_err(|err| err.to_string())
        })
        .await
    }

    /// The kept CLI, else `locate`'s: kept when found, an `Err` ([`ComposeError::NoDocker`] with
    /// its sentence) located again by the next call.
    async fn cli_by<F, Fut>(&self, locate: F) -> Result<&DockerCli, ComposeError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<DockerCli, String>>,
    {
        self.cli
            .get_or_try_init(locate)
            .await
            .map_err(ComposeError::NoDocker)
    }
}

impl ComposeCli for SystemCompose {
    fn run<'a>(&'a self, call: &'a ComposeCall) -> OpsFuture<'a, Result<ExecOutput, ComposeError>> {
        Box::pin(async move {
            let cli = self.cli().await?;
            cli.run_in(
                call.verb,
                &call.args,
                &call.cwd,
                &call.env,
                &compose_strip(),
                call.timeout,
            )
            .await
            .map_err(channel_error)
        })
    }
}

/// A [`ChannelError`] of [`DockerCli::run_in`] as a [`ComposeError`] (plan D3): a client that
/// cannot start is [`ComposeError::NoDocker`].
fn channel_error(err: ChannelError) -> ComposeError {
    match err {
        ChannelError::Unreachable(said) => ComposeError::NoDocker(said),
        ChannelError::TimedOut { .. } => ComposeError::TimedOut(err.to_string()),
        ChannelError::Spawn(said) => ComposeError::Spawn(said),
        ChannelError::OverCap { .. } | ChannelError::Io(_) => ComposeError::Spawn(err.to_string()),
    }
}

/// The names in this process's environment that start with `COMPOSE_` (`COMPOSE_FILE`,
/// `COMPOSE_PROJECT_NAME`, `COMPOSE_PROFILES`, `COMPOSE_ENV_FILES`, …), read now: every docker
/// call removes them (plan D3).
#[must_use]
pub fn compose_strip() -> Vec<String> {
    compose_prefixed(std::env::vars_os().map(|(name, _)| name))
}

/// The names among `names` that start with `COMPOSE_`, in order. A name that is not UTF-8 is
/// skipped: no compose variable is.
fn compose_prefixed(names: impl IntoIterator<Item = OsString>) -> Vec<String> {
    names
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter(|name| name.starts_with(COMPOSE_PREFIX))
        .collect()
}

/// Where a workspace's compose verbs act (plan D3): its compose project, its compose file and the
/// directory every call runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeTarget {
    /// `-p`: [`compose_project`] of the workspace.
    pub project: String,
    /// `-f`: `<folder>/.htui/docker-compose.yml`; `None` when the workspace has no folder here.
    /// `up` and `stop` need it; `ps` passes it only when the file exists.
    pub file: Option<PathBuf>,
    /// The working directory: a call runs in it when it is a directory at the call, else in the
    /// system temp dir ([`ComposeTarget::of`]: the `.htui` folder).
    pub dir: PathBuf,
}

impl ComposeTarget {
    /// Workspace `workspace`'s target with its folder at `folder` (plan D3). Reads nothing: the
    /// folder and the file are looked at by each call (B-L5), off the runtime's threads.
    #[must_use]
    pub fn of(workspace: WorkspaceId, folder: &Path) -> Self {
        Self {
            project: compose_project(workspace),
            file: Some(folder.join(COMPOSE_FILE)),
            dir: folder.join(".htui"),
        }
    }

    /// Where a call runs now: `dir` when it is a directory, else the system temp dir.
    async fn cwd(&self) -> PathBuf {
        if tokio::fs::metadata(&self.dir)
            .await
            .is_ok_and(|meta| meta.is_dir())
        {
            self.dir.clone()
        } else {
            std::env::temp_dir()
        }
    }

    /// `file` when it is a file now.
    async fn existing_file(&self) -> Option<&Path> {
        let file = self.file.as_deref()?;
        tokio::fs::metadata(file)
            .await
            .is_ok_and(|meta| meta.is_file())
            .then_some(file)
    }

    /// `compose -p <project>`, then `-f <file>` when `with_file`.
    fn compose_args(&self, with_file: Option<&Path>) -> Vec<String> {
        let mut args = vec!["compose".to_owned(), "-p".to_owned(), self.project.clone()];
        if let Some(file) = with_file {
            args.push("-f".to_owned());
            args.push(file.display().to_string());
        }
        args
    }

    /// The compose file an `up` or a `stop` needs.
    fn needed_file(&self, verb: &'static str) -> Result<&Path, ComposeError> {
        self.file.as_deref().ok_or_else(|| ComposeError::Failed {
            verb,
            code: None,
            detail: "the workspace has no folder on this box to hold its compose file".to_owned(),
        })
    }
}

/// `up -d --wait --wait-timeout 120 <services…>` with `env` added.
async fn up_call(
    target: &ComposeTarget,
    services: &[String],
    env: &[(String, Zeroizing<String>)],
) -> Result<ComposeCall, ComposeError> {
    let mut args = target.compose_args(Some(target.needed_file("up")?));
    args.extend(
        ["up", "-d", "--wait", "--wait-timeout"]
            .into_iter()
            .map(str::to_owned),
    );
    args.push(WAIT_TIMEOUT_SECS.to_string());
    args.extend(services.iter().cloned());
    Ok(ComposeCall {
        verb: "up",
        args,
        cwd: target.cwd().await,
        env: env.to_vec(),
        timeout: UP_TIMEOUT,
    })
}

/// `stop <services…>`.
async fn stop_call(
    target: &ComposeTarget,
    services: &[String],
) -> Result<ComposeCall, ComposeError> {
    let mut args = target.compose_args(Some(target.needed_file("stop")?));
    args.push("stop".to_owned());
    args.extend(services.iter().cloned());
    Ok(ComposeCall {
        verb: "stop",
        args,
        cwd: target.cwd().await,
        env: Vec::new(),
        timeout: STOP_TIMEOUT,
    })
}

/// `ps --all --format json`, with `-f` only when the file exists.
async fn ps_call(target: &ComposeTarget) -> ComposeCall {
    let mut args = target.compose_args(target.existing_file().await);
    args.extend(
        ["ps", "--all", "--format", "json"]
            .into_iter()
            .map(str::to_owned),
    );
    ComposeCall {
        verb: "ps",
        args,
        cwd: target.cwd().await,
        env: Vec::new(),
        timeout: PS_TIMEOUT,
    }
}

/// `ps -a --filter label=<k>=<v>… --format json`, outside any workspace folder.
fn labels_call(filters: &[(&str, String)]) -> ComposeCall {
    let mut args = vec!["ps".to_owned(), "-a".to_owned()];
    for (key, value) in filters {
        args.push("--filter".to_owned());
        args.push(format!("label={key}={value}"));
    }
    args.extend(["--format", "json"].into_iter().map(str::to_owned));
    ComposeCall {
        verb: "ps-labels",
        args,
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        timeout: PS_TIMEOUT,
    }
}

/// `rm -f <ids…>`: no `-v`, so named volumes stay.
fn rm_call(ids: &[String]) -> ComposeCall {
    let mut args = vec!["rm".to_owned(), "-f".to_owned()];
    args.extend(ids.iter().cloned());
    ComposeCall {
        verb: "rm",
        args,
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        timeout: PS_TIMEOUT,
    }
}

/// `out` when it exited 0, else what its exit says (plan D3).
fn checked(verb: &'static str, out: ExecOutput) -> Result<ExecOutput, ComposeError> {
    if out.ok() {
        Ok(out)
    } else {
        Err(exit_error(verb, &out))
    }
}

/// A non-zero exit of `verb` (plan D3): no compose plugin, a daemon that is down, else the
/// verb's failure with stderr's last line, cut to 200 chars.
fn exit_error(verb: &'static str, out: &ExecOutput) -> ComposeError {
    if out.stderr.contains(NOT_A_DOCKER_COMMAND) {
        return ComposeError::NoCompose;
    }
    if let Some(ChannelError::Unreachable(said)) = classify(out.code, &out.stderr, "")
        && said.starts_with(&docker_unreachable(""))
    {
        return ComposeError::Unreachable(said);
    }
    ComposeError::Failed {
        verb,
        code: out.code,
        detail: last_line(&out.stderr),
    }
}

/// `text`'s last non-empty line, trimmed, its control characters blanked, cut to 200 chars.
fn last_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("it said nothing")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(DETAIL_MAX)
        .collect()
}

/// `docker compose up -d --wait` of `services`, with `env` (the passwords) in its environment
/// (plan D3): returns once every service runs and is healthy, or compose gave up.
///
/// # Errors
/// [`ComposeError`] per plan D3; a `Failed` without a compose file.
pub async fn compose_up(
    cli: &dyn ComposeCli,
    target: &ComposeTarget,
    services: &[String],
    env: &[(String, Zeroizing<String>)],
) -> Result<(), ComposeError> {
    let call = up_call(target, services, env).await?;
    checked(call.verb, cli.run(&call).await?).map(drop)
}

/// `docker compose stop` of `services`: their containers and volumes stay.
///
/// # Errors
/// [`ComposeError`] per plan D3; a `Failed` without a compose file.
pub async fn compose_stop(
    cli: &dyn ComposeCli,
    target: &ComposeTarget,
    services: &[String],
) -> Result<(), ComposeError> {
    let call = stop_call(target, services).await?;
    checked(call.verb, cli.run(&call).await?).map(drop)
}

/// The rows of `docker compose ps --all --format json` of the workspace's project.
///
/// # Errors
/// [`ComposeError`] per plan D3; a `Failed` naming the line when the output is no rows.
pub async fn compose_ps(
    cli: &dyn ComposeCli,
    target: &ComposeTarget,
) -> Result<Vec<PsRow>, ComposeError> {
    let call = ps_call(target).await;
    let out = checked(call.verb, cli.run(&call).await?)?;
    parse_ps(&out.stdout).map_err(|detail| ComposeError::Failed {
        verb: call.verb,
        code: out.code,
        detail,
    })
}

/// Removes every container whose labels match all of `filters` (`docker ps -a --filter
/// label=<k>=<v>…`, then `docker rm -f`), and answers their names (plan D12). Named volumes stay.
/// Nothing listed removes nothing.
///
/// # Errors
/// [`ComposeError`] per plan D3; a `Spawn` for no filter at all (it would match every
/// container on the box); a `Failed` when `ps` printed something that is not a row.
pub async fn remove_labelled(
    cli: &dyn ComposeCli,
    filters: &[(&str, String)],
) -> Result<Vec<String>, ComposeError> {
    if filters.is_empty() {
        return Err(ComposeError::Spawn(
            "no label to find the containers by: nothing was removed".to_owned(),
        ));
    }
    let call = labels_call(filters);
    let out = checked(call.verb, cli.run(&call).await?)?;
    let listed = listed_containers(&out.stdout).map_err(|detail| ComposeError::Failed {
        verb: call.verb,
        code: out.code,
        detail,
    })?;
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = listed.iter().map(|(id, _)| id.clone()).collect();
    let call = rm_call(&ids);
    checked(call.verb, cli.run(&call).await?)?;
    Ok(listed.into_iter().map(|(_, name)| name).collect())
}

/// `(id, name)` of each line of `docker ps --format json`; the name stands for a missing id.
fn listed_containers(stdout: &str) -> Result<Vec<(String, String)>, String> {
    stdout
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let value: serde_json::Value = serde_json::from_str(line).map_err(|err| {
                format!(
                    "`docker ps` printed line {} that is not JSON: {err}",
                    index + 1
                )
            })?;
            let text = |key: &str| {
                value
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            let name = text("Names").or_else(|| text("ID"));
            let id = text("ID").or_else(|| text("Names"));
            id.zip(name).ok_or_else(|| {
                format!(
                    "`docker ps` printed line {} that names no container",
                    index + 1
                )
            })
        })
        .collect()
}

/// What [`ComponentOps::bring_up`] started: the layer a run's steps get and the labels of the
/// instances it started ([`Instance::label`]), empty when all were up.
#[derive(Debug)]
pub struct ComponentsUp {
    /// The vars and passwords of the run's components (plan D8).
    pub layer: ComponentLayer,
    /// The instances it started, by label.
    pub started: Vec<String>,
}

/// One run's components to bring up before its first step (plan D9): what
/// [`ComponentOps::bring_up`] needs without a store.
#[derive(Debug, Clone, Copy)]
pub struct BringUp<'a> {
    /// The run.
    pub run: RunId,
    /// Its project.
    pub project: &'a Project,
    /// Its workspace's components.
    pub set: &'a WorkspaceComponents,
    /// The project's instances (`htui_core::instance::project_instances`), never empty.
    pub instances: &'a [Instance],
    /// The bound member projects using any of them: where password copies live (plan D5).
    pub members: &'a [Project],
    /// This box's folder row of the workspace, if any.
    pub folder_row: Option<&'a WorkspaceBoxPath>,
}

/// Why [`ComponentOps::bring_up`] started nothing (MOD-117 M3 R-D2). Its `Display` is the
/// sentence alone, never a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BringUpError {
    /// The components cannot start as they are (a port in use, an instance that did not come up,
    /// no docker or no compose installed, a write refused, no folder): the run fails with it.
    #[error("{0}")]
    Refused(String),
    /// Something the bring-up needs is out of reach for now (the docker daemon, a docker or
    /// compose timeout, the keyring, Infisical): the run stays `running` and a later resume
    /// tries again.
    #[error("{0}")]
    Unavailable(String),
}

impl BringUpError {
    /// The sentence, whichever the kind.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::Refused(reason) | Self::Unavailable(reason) => reason,
        }
    }
}

/// How a run's components come up on this box (plan D9): `htui`'s `LocalComponents` over the
/// keyring and Infisical, the fake in tests.
pub trait ComponentOps: Send + Sync + fmt::Debug {
    /// Starts every instance of `req` that is not up, in one `up`, and answers the run's layer.
    ///
    /// # Errors
    /// [`BringUpError::Refused`]: the sentence the run is refused with;
    /// [`BringUpError::Unavailable`]: the sentence a later walk tries again past.
    fn bring_up<'a>(
        &'a self,
        req: &'a BringUp<'a>,
    ) -> OpsFuture<'a, Result<ComponentsUp, BringUpError>>;
}

/// A run refused because its components could not start.
#[must_use]
pub fn components_failed(reason: &str) -> String {
    format!("the run's components could not start: {reason}")
}

/// Status, start, stop and the secrets sync refused offline.
#[must_use]
pub fn components_need_database() -> String {
    "components need the database: start, stop and their status are off while htui is offline"
        .to_owned()
}

/// A run with components refused on a target that is not this box (plan D9).
#[must_use]
pub fn components_not_on_target(kind: TargetKind) -> String {
    format!(
        "the project uses components, which start on this box only: a {} target cannot run \
         them; run it on the local target",
        kind.as_str()
    )
}

/// A run with components refused where nothing can start them (`--demo`, a harness).
#[must_use]
pub fn no_component_ops() -> String {
    "the project uses components, and nothing in this process can start them (start and stop \
     are off under --demo)"
        .to_owned()
}

/// A start refused because a host port is taken: `port 5432 of db is in use on this box`.
#[must_use]
pub fn port_in_use(port: u16, label: &str) -> String {
    format!("port {port} of {label} is in use on this box")
}

/// An instance that did not come up: `db did not come up: unhealthy`.
#[must_use]
pub fn did_not_come_up(label: &str, state: InstanceState) -> String {
    format!("{label} did not come up: {}", state.word())
}

/// A start or stop for a project that does not use the component: `agy does not use db`.
#[must_use]
pub fn not_used_by(project: &str, component: &str) -> String {
    format!("{project} does not use {component}")
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use htui_agent::target_channel::ExecOutput;
    use htui_core::instance::InstanceState;
    use zeroize::Zeroizing;

    use htui_agent::docker::cli::DockerCli;

    use super::{
        ComposeCall, ComposeError, ComposeTarget, SystemCompose, WAIT_TIMEOUT_SECS,
        compose_prefixed, compose_strip, did_not_come_up, exit_error, labels_call, ps_call,
        rm_call, stop_call, up_call,
    };

    fn target(file: Option<&str>) -> ComposeTarget {
        ComposeTarget {
            project: "htui-0a1b2c3d".to_owned(),
            file: file.map(PathBuf::from),
            dir: PathBuf::from("/srv/ws/.htui"),
        }
    }

    fn exit(code: i32, stderr: &str) -> ExecOutput {
        ExecOutput {
            code: Some(code),
            stderr: stderr.to_owned(),
            ..ExecOutput::default()
        }
    }

    fn password() -> Vec<(String, Zeroizing<String>)> {
        vec![(
            "HTUI_PW_DB".to_owned(),
            Zeroizing::new("f00dfeed".to_owned()),
        )]
    }

    #[tokio::test]
    async fn up_args_name_project_file_wait_and_services() {
        let services = ["db".to_owned(), "db-agy".to_owned()];
        let call = up_call(
            &target(Some("/srv/ws/.htui/docker-compose.yml")),
            &services,
            &password(),
        )
        .await
        .expect("a file");
        assert_eq!(call.verb, "up");
        let wait = WAIT_TIMEOUT_SECS.to_string();
        assert_eq!(
            call.args,
            [
                "compose",
                "-p",
                "htui-0a1b2c3d",
                "-f",
                "/srv/ws/.htui/docker-compose.yml",
                "up",
                "-d",
                "--wait",
                "--wait-timeout",
                wait.as_str(),
                "db",
                "db-agy",
            ]
        );
        // `/srv/ws/.htui` is not there: the call runs in the temp dir.
        assert_eq!(call.cwd, std::env::temp_dir());
        assert_eq!(call.timeout, super::UP_TIMEOUT);
        assert_eq!(call.env.len(), 1);
        assert!(!call.args.iter().any(|arg| arg.contains("f00dfeed")));

        let stop = stop_call(&target(Some("/x.yml")), &services)
            .await
            .expect("a file");
        assert_eq!(
            stop.args,
            [
                "compose",
                "-p",
                "htui-0a1b2c3d",
                "-f",
                "/x.yml",
                "stop",
                "db",
                "db-agy"
            ]
        );
        assert_eq!(stop.timeout, super::STOP_TIMEOUT);
        assert!(stop.env.is_empty());

        // Without a compose file, `up` and `stop` refuse before any call.
        assert!(matches!(
            up_call(&target(None), &services, &[]).await,
            Err(ComposeError::Failed { verb: "up", .. })
        ));
        assert!(matches!(
            stop_call(&target(None), &services).await,
            Err(ComposeError::Failed { verb: "stop", .. })
        ));
    }

    #[tokio::test]
    async fn ps_without_a_file_omits_f() {
        let expected = [
            "compose",
            "-p",
            "htui-0a1b2c3d",
            "ps",
            "--all",
            "--format",
            "json",
        ];
        assert_eq!(ps_call(&target(None)).await.args, expected);
        // A file that is not there yet is not passed either.
        assert_eq!(
            ps_call(&target(Some("/no/such/.htui/docker-compose.yml")))
                .await
                .args,
            expected
        );
    }

    /// B-L5: `of` reads nothing; the folder and the file are looked at by each call, so a
    /// target made before `.htui` was written runs there once it is.
    #[tokio::test]
    async fn the_folder_and_the_file_are_read_at_the_call() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let ws = ComposeTarget::of(htui_core::model::WorkspaceId::new(), dir.path());
        assert_eq!(ws.dir, dir.path().join(".htui"));
        let call = ps_call(&ws).await;
        assert_eq!(call.cwd, std::env::temp_dir(), "no .htui: the temp dir");
        assert!(!call.args.contains(&"-f".to_owned()), "{:?}", call.args);

        std::fs::create_dir(dir.path().join(".htui")).expect("make .htui");
        let file = dir.path().join(".htui/docker-compose.yml");
        std::fs::write(&file, "services: {}\n").expect("write the compose file");
        let call = ps_call(&ws).await;
        assert_eq!(call.cwd, dir.path().join(".htui"));
        assert_eq!(
            call.args[3..5],
            ["-f".to_owned(), file.display().to_string()]
        );
        let up = up_call(&ws, &["db".to_owned()], &[]).await.expect("a file");
        assert_eq!(up.cwd, dir.path().join(".htui"));
    }

    /// B-L3: a locate that fails is not kept: the next call locates again, and the CLI it
    /// finds is kept, so no later call locates.
    #[tokio::test]
    async fn a_failed_docker_locate_is_located_again() {
        let compose = SystemCompose::detect();
        let locates = std::sync::atomic::AtomicU32::new(0);
        let locate = |found: bool| {
            locates.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                if found {
                    Ok(DockerCli::at("/opt/docker/bin/docker"))
                } else {
                    Err("no docker on this box".to_owned())
                }
            }
        };

        assert!(matches!(
            compose.cli_by(|| locate(false)).await,
            Err(ComposeError::NoDocker(said)) if said == "no docker on this box"
        ));
        compose
            .cli_by(|| locate(true))
            .await
            .expect("docker installed since is found");
        compose
            .cli_by(|| locate(false))
            .await
            .expect("the found CLI is kept");
        assert_eq!(
            locates.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "a failed locate is tried again, a found one never"
        );
    }

    #[test]
    fn compose_strip_takes_every_compose_prefixed_name() {
        let names = [
            "COMPOSE_FILE",
            "PATH",
            "COMPOSE_PROJECT_NAME",
            "DOCKER_HOST",
            "compose_file",
            "COMPOSE_PROFILES",
            "MY_COMPOSE_FILE",
            "COMPOSE_ENV_FILES",
        ];
        assert_eq!(
            compose_prefixed(names.into_iter().map(OsString::from)),
            [
                "COMPOSE_FILE",
                "COMPOSE_PROJECT_NAME",
                "COMPOSE_PROFILES",
                "COMPOSE_ENV_FILES"
            ]
        );
        // The process's own: whatever it holds, only `COMPOSE_` names.
        assert!(
            compose_strip()
                .iter()
                .all(|name| name.starts_with("COMPOSE_"))
        );
    }

    #[test]
    fn call_debug_prints_no_value() {
        let call = ComposeCall {
            verb: "up",
            args: vec!["compose".to_owned()],
            cwd: PathBuf::from("/tmp"),
            env: password(),
            timeout: super::UP_TIMEOUT,
        };
        let printed = format!("{call:?}");
        assert!(printed.contains("HTUI_PW_DB"), "{printed}");
        assert!(!printed.contains("f00dfeed"), "{printed}");
    }

    #[test]
    fn stderr_compose_not_a_command_is_no_compose() {
        let err = exit_error(
            "up",
            &exit(
                1,
                "docker: 'compose' is not a docker command.\nSee 'docker --help'\n",
            ),
        );
        assert_eq!(err, ComposeError::NoCompose);
        assert!(err.to_string().contains("docker compose"), "{err}");
    }

    #[test]
    fn a_down_daemon_is_unreachable() {
        let err = exit_error(
            "ps",
            &exit(
                1,
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
            ),
        );
        match err {
            ComposeError::Unreachable(said) => {
                assert!(said.contains("docker daemon cannot be reached"), "{said}");
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
        // A missing container is not a down daemon: the verb failed.
        assert!(matches!(
            exit_error(
                "rm",
                &exit(1, "Error response from daemon: No such container: x\n")
            ),
            ComposeError::Failed { verb: "rm", .. }
        ));
    }

    #[test]
    fn failed_detail_is_the_last_line_cut() {
        let long = "y".repeat(300);
        let err = exit_error("up", &exit(17, &format!("first line\n {long} \n\n  \n")));
        let ComposeError::Failed { verb, code, detail } = &err else {
            panic!("expected Failed, got {err:?}");
        };
        assert_eq!((*verb, *code), ("up", Some(17)));
        assert_eq!(detail, &"y".repeat(200));
        let shown = err.to_string();
        assert!(
            shown.starts_with("`docker compose up` failed (exit 17): yyy"),
            "{shown}"
        );

        let err = exit_error("up", &exit(1, "service \"db\" is \u{1b}[31munhealthy\n"));
        let ComposeError::Failed { detail, .. } = err else {
            panic!("expected Failed");
        };
        assert!(!detail.contains('\u{1b}'), "{detail}");
        assert!(matches!(
            exit_error("up", &ExecOutput::default()),
            ComposeError::Failed { code: None, .. }
        ));
    }

    #[test]
    fn label_and_rm_calls_never_name_a_volume() {
        let call = labels_call(&[
            ("htui.workspace", "w1".to_owned()),
            ("htui.component", "c1".to_owned()),
        ]);
        assert_eq!(
            call.args,
            [
                "ps",
                "-a",
                "--filter",
                "label=htui.workspace=w1",
                "--filter",
                "label=htui.component=c1",
                "--format",
                "json"
            ]
        );
        assert_eq!(rm_call(&["a1".to_owned()]).args, ["rm", "-f", "a1"]);
    }

    #[test]
    fn sentences_name_what_they_are_about() {
        assert_eq!(
            did_not_come_up("db", InstanceState::Unhealthy),
            "db did not come up: unhealthy"
        );
        assert_eq!(
            super::port_in_use(5432, "db"),
            "port 5432 of db is in use on this box"
        );
        assert_eq!(super::not_used_by("agy", "db"), "agy does not use db");
        assert!(
            super::components_not_on_target(htui_core::model::TargetKind::Docker)
                .contains("a docker target")
        );
    }
}

/// The verbs over the fakes (`test-support`).
#[cfg(all(test, feature = "test-support"))]
mod fake_tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use htui_agent::target_channel::ExecOutput;
    use htui_core::instance::{Instance, InstanceOf};
    use htui_core::model::{ComponentId, RunId, WorkspaceComponents, WorkspaceId};
    use zeroize::Zeroizing;

    use super::{
        BringUp, BringUpError, ComponentOps, ComposeError, ComposeTarget, compose_ps, compose_up,
        remove_labelled,
    };
    use crate::fake::{FakeComponentOps, FakeCompose};

    fn ok(stdout: &str) -> Result<ExecOutput, ComposeError> {
        Ok(ExecOutput {
            code: Some(0),
            stdout: stdout.to_owned(),
            ..ExecOutput::default()
        })
    }

    #[tokio::test]
    async fn remove_labelled_removes_only_what_ps_listed() {
        let fake = FakeCompose::new();
        fake.answer(
            "ps-labels",
            ok(concat!(
                r#"{"ID":"a1","Names":"htui-0a1b2c3d-db-1","Labels":"htui.component=c1"}"#,
                "\n",
                r#"{"ID":"b2","Names":"htui-0a1b2c3d-db-agy-1","Labels":"htui.component=c1"}"#,
                "\n"
            )),
        );
        let removed = remove_labelled(&fake, &[("htui.component", "c1".to_owned())])
            .await
            .expect("removed");
        assert_eq!(removed, ["htui-0a1b2c3d-db-1", "htui-0a1b2c3d-db-agy-1"]);
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].verb, "rm");
        assert_eq!(calls[1].args, ["rm", "-f", "a1", "b2"]);

        // Nothing listed: no `rm` at all.
        let fake = FakeCompose::new();
        fake.answer("ps-labels", ok(""));
        let removed = remove_labelled(&fake, &[("htui.component", "c1".to_owned())])
            .await
            .expect("nothing to remove");
        assert!(removed.is_empty());
        assert_eq!(fake.calls().len(), 1);

        // No filter at all removes nothing and calls nothing.
        let fake = FakeCompose::new();
        assert!(remove_labelled(&fake, &[]).await.is_err());
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn the_fake_records_env_names_and_values() {
        let fake = FakeCompose::new();
        let target = ComposeTarget {
            project: "htui-0a1b2c3d".to_owned(),
            file: Some(PathBuf::from("/srv/ws/.htui/docker-compose.yml")),
            dir: PathBuf::from("/srv/ws/.htui"),
        };
        let env = vec![(
            "HTUI_PW_DB".to_owned(),
            Zeroizing::new("f00dfeed".to_owned()),
        )];
        compose_up(&fake, &target, &["db".to_owned()], &env)
            .await
            .expect("an unscripted verb exits 0");
        assert_eq!(fake.env_of(0, "HTUI_PW_DB").as_deref(), Some("f00dfeed"));
        assert_eq!(fake.env_of(0, "OTHER"), None);
        assert_eq!(fake.env_of(1, "HTUI_PW_DB"), None);

        // A scripted answer is read by the verb; the last one stays.
        fake.answer(
            "ps",
            ok(r#"{"Name":"c","Service":"db","State":"running","Health":"healthy"}"#),
        );
        for _ in 0..2 {
            let rows = compose_ps(&fake, &target).await.expect("rows");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].service, "db");
        }
        fake.answer(
            "up",
            Ok(ExecOutput {
                code: Some(1),
                stderr: "boom\n".to_owned(),
                ..ExecOutput::default()
            }),
        );
        assert!(matches!(
            compose_up(&fake, &target, &[], &[]).await,
            Err(ComposeError::Failed {
                verb: "up",
                code: Some(1),
                ..
            })
        ));

        let missing = FakeCompose::missing();
        assert!(matches!(
            compose_ps(&missing, &target).await,
            Err(ComposeError::NoDocker(_))
        ));
        assert_eq!(missing.calls().len(), 1);
    }

    #[tokio::test]
    async fn fake_component_ops_answers_twice() {
        let data = htui_core::fixtures::demo_data();
        let project = data.projects[0].clone();
        let set = WorkspaceComponents {
            workspace_id: WorkspaceId::new(),
            workspace_slug: "platform".to_owned(),
            projects: Vec::new(),
            components: Vec::new(),
            uses: Vec::new(),
        };
        let instances = [Instance {
            component: ComponentId::new(),
            component_name: "db".to_owned(),
            of: InstanceOf::Workspace,
            services: vec!["db".to_owned()],
            ports: Vec::new(),
            password: None,
        }];
        let ops = FakeComponentOps::answering(
            BTreeMap::from([("PGHOST".to_owned(), "127.0.0.1".to_owned())]),
            BTreeMap::from([("PGPASSWORD".to_owned(), "f00dfeed".to_owned())]),
        );
        let run = RunId::new();
        let req = BringUp {
            run,
            project: &project,
            set: &set,
            instances: &instances,
            members: &[],
            folder_row: None,
        };
        for _ in 0..2 {
            let up = ops.bring_up(&req).await.expect("scripted up");
            assert_eq!(up.layer.vars["PGHOST"], "127.0.0.1");
            assert_eq!(up.started, ["db"]);
            let printed = format!("{:?}", up.layer);
            assert!(!printed.contains("f00dfeed"), "{printed}");
        }
        assert_eq!(
            ops.calls(),
            [
                (run, project.id, vec!["db".to_owned()]),
                (run, project.id, vec!["db".to_owned()])
            ]
        );

        let refusing = FakeComponentOps::refusing("db did not come up: unhealthy");
        for _ in 0..2 {
            assert_eq!(
                refusing.bring_up(&req).await.expect_err("scripted refusal"),
                BringUpError::Refused("db did not come up: unhealthy".to_owned())
            );
        }
        let unavailable = FakeComponentOps::unavailable("the docker daemon is not running");
        let err = unavailable
            .bring_up(&req)
            .await
            .expect_err("scripted unavailable");
        assert_eq!(
            err,
            BringUpError::Unavailable("the docker daemon is not running".to_owned())
        );
        assert_eq!(err.to_string(), "the docker daemon is not running");
        assert_eq!(err.reason(), "the docker daemon is not running");
    }
}
