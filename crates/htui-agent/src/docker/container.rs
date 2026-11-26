//! A run's container on this box (MOD-44 plan P1, P3, P4, P8, P14).
//!
//! [`DockerHost`] creates a run's container from the digest the target's last probe recorded,
//! starts it again when it stopped, finds the runs this box still holds containers or volumes for
//! and removes them. Every name is derived and every container and volume carries this box's
//! labels, so nothing is stored to find them again.
//!
//! With [`SessionMounts`] (MOD-44 plan P24) a run's container also mounts this box's MCP relay
//! socket at [`RELAY_SOCKET`] and the run's own private directory at [`RUN_DIR`], and
//! [`DockerHost::session`] answers what the run's sessions need: the [`DockerLauncher`], that
//! directory, and how the relay is reached.
//!
//! With [`RemoteRuns`] (MOD-131 M3 P39) the docker CLI is a remote machine's, reached over ssh: a
//! run's container binds the run's session directory on that machine at [`REMOTE_SESSION_DIR`]
//! and is labelled [`LABEL_HELPER`] with the uploaded helper it binds; nothing is made or removed
//! on this box, and any box of the server finds the run.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId};

use super::channel::DockerChannel;
use super::cli::{DockerCli, classify};
use super::launch::DockerLauncher;
use super::{
    HELPER_PATH, HOME_DIR, LABEL_BOX, LABEL_HELPER, LABEL_RELAY, LABEL_ROLE, LABEL_RUN,
    LABEL_SERVER, LABEL_TARGET, ROLE_HOME, ROLE_RUN, RUN_ROOT, docker_failed, escape_controls,
    home_volume, image_gone, never_probed, no_helper, no_image, run_name,
};
use crate::placement::{MountedDir, RelayView, TargetSession};
use crate::probe::ProbeEnv;
use crate::shell::quote;
use crate::ssh::host::{RUNS_DIR, SESSION_DIR};
use crate::target_channel::{ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo};

/// How long one docker call of [`DockerHost`] may take. Nothing it runs pulls (`--pull never`),
/// so a call past this is a daemon that hangs.
pub const DOCKER_TIMEOUT: Duration = Duration::from_secs(120);

/// What a run container's entrypoint, `sleep`, waits: the largest a 32-bit `sleep` takes, in
/// seconds, which both coreutils and busybox read.
pub const SLEEP_FOREVER: &str = "2147483647";

/// Where this box's MCP relay socket is bound in a run container (MOD-44 P24): the **file**, not
/// its directory, so a container sees no other run's files.
pub const RELAY_SOCKET: &str = "/opt/htui/mcp.sock";

// A Unix socket path, `sun_path`, holds at most 107 bytes and a NUL.
const _: () = assert!(RELAY_SOCKET.len() < 108);

/// Where a run's own directory on this box is bound in its container (MOD-44 P24): a CLI
/// session's MCP config file is written there on this box and named there in the container.
pub const RUN_DIR: &str = "/opt/htui/run";

/// Where a remote run's session directory, `<home>/htui-runs/<run>/.htui` on the remote machine,
/// is bound read-write in its container (MOD-131 M3 P39, A1): the relay address, the relay socket
/// and the staged files of the run's sessions are under it. It ends in [`SESSION_DIR`], the only
/// directory `htui target-session` takes them from.
pub const REMOTE_SESSION_DIR: &str = "/opt/htui/.htui";

const _: () = assert!(ends_in_dir(REMOTE_SESSION_DIR, SESSION_DIR));

/// Whether `path` ends in `/` and then `dir`.
const fn ends_in_dir(path: &str, dir: &str) -> bool {
    let (path, dir) = (path.as_bytes(), dir.as_bytes());
    if dir.len() >= path.len() {
        return false;
    }
    let start = path.len() - dir.len();
    if path[start - 1] != b'/' {
        return false;
    }
    let mut at = 0;
    while at < dir.len() {
        if path[start + at] != dir[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// This box's relay socket, bound on first use: `Ok(None)` when this box has no relay.
pub type RelaySource = Arc<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

/// What a [`DockerHost`] mounts into a run's container for the run's sessions (MOD-44 P24).
#[derive(Clone)]
pub struct SessionMounts {
    /// This box's MCP relay socket; `None` for a host with no relay.
    pub relay: Option<RelaySource>,
    /// The directory on this box under which each run's own directory, `htui-run-<run>`, is
    /// made (mode `0700`) and bound at [`RUN_DIR`].
    pub run_dirs: PathBuf,
}

impl fmt::Debug for SessionMounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionMounts")
            .field("relay", &self.relay.as_ref().map(|_| "<source>"))
            .field("run_dirs", &self.run_dirs)
            .finish()
    }
}

/// What a [`DockerHost`] over a remote machine's docker binds into a run's container (MOD-131 M3
/// P39).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRuns {
    /// The remote login's `$HOME`, an absolute path on the remote machine: a run's session
    /// directory there, `<home>/htui-runs/<run>/.htui`, is bound at [`REMOTE_SESSION_DIR`].
    pub home: String,
}

impl RemoteRuns {
    /// `run`'s session directory on the remote machine: `<home>/htui-runs/<run>/.htui`.
    #[must_use]
    pub fn session_dir(&self, run: RunId) -> PathBuf {
        PathBuf::from(format!("{}/{RUNS_DIR}/{run}/{SESSION_DIR}", self.home))
    }
}

/// What a [`DockerHost`] binds beside the helper: nothing, this box's session mounts, or a remote
/// run's session directory. The two are exclusive.
#[derive(Debug, Clone)]
enum Mounts {
    /// The helper only (MOD-44 M1).
    Plain,
    /// [`DockerHost::with_sessions`].
    Sessions(SessionMounts),
    /// [`DockerHost::with_remote_runs`].
    Remote(RemoteRuns),
}

/// The user a container runs as: this box's own UID and GID (plan P8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostUser {
    /// The UID.
    pub uid: u32,
    /// The GID.
    pub gid: u32,
}

impl HostUser {
    /// This process's real UID and GID. A root htui gives `0:0`, which is allowed.
    ///
    /// # Errors
    /// [`not_linux`](super::not_linux) on any OS but Linux (MOD-44 D3).
    pub fn current() -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self {
                uid: rustix::process::getuid().as_raw(),
                gid: rustix::process::getgid().as_raw(),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(super::not_linux())
        }
    }

    /// `<uid>:<gid>`, as `--user` and `chown` take it.
    #[must_use]
    pub fn spec(self) -> String {
        format!("{}:{}", self.uid, self.gid)
    }
}

/// A docker target's locator: `{"image": "<reference>"}` (plan P4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerLocator {
    /// The image reference a person gave (a tag, or a reference with a digest).
    pub image: String,
}

impl DockerLocator {
    /// The locator of a docker target on `image` (MOD-44 M3, P38).
    #[must_use]
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            image: image.into(),
        }
    }

    /// This locator as a target row stores it: `{"image": "<reference>"}`, which
    /// [`of`](Self::of) reads back.
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({ "image": self.image })
    }

    /// `target`'s locator read as a docker one.
    ///
    /// # Errors
    /// [`no_image`] when `image` is absent, not a string, or blank.
    pub fn of(target: &Target) -> Result<Self, String> {
        target
            .locator
            .get("image")
            .and_then(serde_json::Value::as_str)
            .filter(|image| !image.trim().is_empty())
            .map(|image| Self {
                image: image.to_owned(),
            })
            .ok_or_else(|| no_image(&target.name))
    }
}

/// A bind mount: `source` on this box at `target` in the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    /// The path on this box.
    pub source: PathBuf,
    /// The path in the container.
    pub target: String,
    /// Mounted read-only.
    pub read_only: bool,
}

/// What [`DockerHost::create_argv`] makes a container from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSpec {
    /// `--name`.
    pub name: String,
    /// `--label key=value`, in order.
    pub labels: Vec<(String, String)>,
    /// The image: the digest a probe recorded.
    pub image: String,
    /// Named volumes: `(volume, path in the container)`.
    pub volumes: Vec<(String, String)>,
    /// Bind mounts. A run's holds the helper, and with [`SessionMounts`] the relay socket and the
    /// run's directory (plan P18, MOD-44 P24).
    pub binds: Vec<Bind>,
    /// The container's working directory.
    pub workdir: String,
}

/// What `run -d` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Started {
    /// The container was created, started and its volume roots handed to [`HostUser`].
    Made,
    /// A container of that name already exists (a racing creator); the text is docker's
    /// failure sentence.
    NameInUse(String),
}

/// Where [`DockerHost::on_this_box`] finds the docker CLI.
#[derive(Debug, Clone)]
pub enum DockerProgram {
    /// This CLI: a test's fake, or a docker that is not on the `PATH`.
    At(DockerCli),
    /// `docker` on this environment's `PATH` ([`DockerCli::locate`]).
    OnPath(ProbeEnv),
}

/// The docker side of this box's docker targets: run containers and their volumes.
#[derive(Debug, Clone)]
pub struct DockerHost {
    cli: DockerCli,
    box_id: BoxId,
    server_id: String,
    user: HostUser,
    helper: PathBuf,
    mounts: Mounts,
    /// The box a client over ssh calls from, naming its transport failures (D1).
    unreachable_from: Option<String>,
}

impl DockerHost {
    /// The host driving `cli` for box `box_id` and server `server_id`, running containers as
    /// `user` with `helper` (this box's `htui`) bound read-only at [`HELPER_PATH`].
    #[must_use]
    pub fn new(
        cli: DockerCli,
        box_id: BoxId,
        server_id: impl Into<String>,
        user: HostUser,
        helper: PathBuf,
    ) -> Self {
        Self {
            cli,
            box_id,
            server_id: server_id.into(),
            user,
            helper,
            mounts: Mounts::Plain,
            unreachable_from: None,
        }
    }

    /// The host for box `box_id` and server `server_id` as this process finds it (MOD-44 M3,
    /// P39 step 4): its user [`HostUser::current`], its CLI from `docker`, and its helper this
    /// process's own executable, canonical. The one place a worker's targets and a target's
    /// probe find all three.
    ///
    /// # Errors
    /// The sentence: [`not_linux`](super::not_linux) on any OS but Linux,
    /// [`no_docker_cli`](super::no_docker_cli) when `docker` is [`DockerProgram::OnPath`] and
    /// none is found there, or [`no_helper`] when this process's executable cannot be resolved.
    pub async fn on_this_box(
        box_id: BoxId,
        server_id: impl Into<String>,
        docker: DockerProgram,
    ) -> Result<Self, String> {
        let user = HostUser::current()?;
        let cli = match docker {
            DockerProgram::At(cli) => cli,
            DockerProgram::OnPath(env) => DockerCli::locate(&env)
                .await
                .map_err(|err| err.to_string())?,
        };
        // A daemon answers `/proc/<pid>/exe` as a `(deleted)` path once its binary is replaced,
        // so the helper is resolved now, while it is the binary this process runs.
        // Off the async task (M3 review R1 E-L4): `canonicalize` walks the filesystem.
        let helper = crate::contained::spawn_blocking(|| {
            std::env::current_exe().and_then(std::fs::canonicalize)
        })
        .await
        .map_err(|err| no_helper(&err.to_string()))?
        .map_err(|err| no_helper(&err.to_string()))?;
        Ok(Self::new(cli, box_id, server_id, user, helper))
    }

    /// This host, mounting `mounts` into every run container it makes (MOD-44 P24): the relay
    /// socket at [`RELAY_SOCKET`] and the run's directory at [`RUN_DIR`], with the
    /// [`LABEL_RELAY`] label. Without it, every argv and call sequence is M1's. It replaces
    /// [`with_remote_runs`](Self::with_remote_runs).
    #[must_use]
    pub fn with_sessions(mut self, mounts: SessionMounts) -> Self {
        self.mounts = Mounts::Sessions(mounts);
        self
    }

    /// This host over a remote machine's docker (MOD-131 M3 P39): every run container binds the
    /// run's session directory there ([`RemoteRuns::session_dir`]) read-write at
    /// [`REMOTE_SESSION_DIR`] and is labelled [`LABEL_HELPER`]; no directory on this box is made
    /// or removed, [`session`](Self::session) answers `None`, and
    /// [`held_runs`](Self::held_runs) finds the runs of every box of this server. It replaces
    /// [`with_sessions`](Self::with_sessions).
    #[must_use]
    pub fn with_remote_runs(mut self, runs: RemoteRuns) -> Self {
        self.mounts = Mounts::Remote(runs);
        self
    }

    /// This host, its CLI one over ssh ([`DockerCli::over_ssh`]), naming each transport failure
    /// of a docker call as the target unreachable from `driver`, this box
    /// ([`target_unreachable_from`](crate::ssh::target_unreachable_from), D1; MOD-131 M3 review
    /// A-L1). Over ssh a call's [`ChannelError::Unreachable`] is only ever the transport's (ssh
    /// itself, or the remote's docker CLI or daemon out of the login's reach): docker's own
    /// answers come back as exits, which each verb reads itself.
    #[must_use]
    pub fn with_unreachable_from(mut self, driver: impl Into<String>) -> Self {
        self.unreachable_from = Some(driver.into());
        self
    }

    /// The session mounts, with [`with_sessions`](Self::with_sessions).
    fn sessions(&self) -> Option<&SessionMounts> {
        match &self.mounts {
            Mounts::Sessions(mounts) => Some(mounts),
            Mounts::Plain | Mounts::Remote(_) => None,
        }
    }

    /// The remote runs, with [`with_remote_runs`](Self::with_remote_runs).
    fn remote_runs(&self) -> Option<&RemoteRuns> {
        match &self.mounts {
            Mounts::Remote(runs) => Some(runs),
            Mounts::Plain | Mounts::Sessions(_) => None,
        }
    }

    /// What `run`'s sessions are given (MOD-44 P24): the [`DockerLauncher`] into its container,
    /// its directory, and the relay view when this box has a relay. `None` without
    /// [`with_sessions`](Self::with_sessions), and in remote mode.
    #[must_use]
    pub fn session(&self, run: RunId) -> Option<TargetSession> {
        let sessions = self.sessions()?;
        let here = sessions.run_dirs.join(run_name(run));
        let relay = match self.relay_socket() {
            Ok(Some(_)) => Some(RelayView {
                binary: HELPER_PATH.to_owned(),
                address: RELAY_SOCKET.to_owned(),
            }),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(
                    %error,
                    %run,
                    "the MCP relay is not open; the run's sessions have none"
                );
                None
            }
        };
        Some(TargetSession {
            decorator: Arc::new(DockerLauncher::new(
                self.cli.clone(),
                run_name(run),
                Some(here.clone()),
            )),
            mcp_dir: Some(MountedDir {
                here,
                there: PathBuf::from(RUN_DIR),
            }),
            relay,
        })
    }

    /// The relay socket on this box, from [`SessionMounts::relay`]; `None` without one.
    fn relay_socket(&self) -> Result<Option<String>, String> {
        match self.sessions().and_then(|s| s.relay.as_ref()) {
            Some(source) => source(),
            None => Ok(None),
        }
    }

    /// `run`'s directory on this box, with [`with_sessions`](Self::with_sessions).
    fn run_dir(&self, run: RunId) -> Option<PathBuf> {
        self.sessions()
            .map(|sessions| sessions.run_dirs.join(run_name(run)))
    }

    /// The docker CLI.
    #[must_use]
    pub fn cli(&self) -> &DockerCli {
        &self.cli
    }

    /// The user containers run as.
    #[must_use]
    pub fn user(&self) -> HostUser {
        self.user
    }

    /// The box whose containers and volumes this host makes and finds ([`LABEL_BOX`]).
    #[must_use]
    pub fn box_id(&self) -> BoxId {
        self.box_id
    }

    /// The server whose run containers and volumes this host makes and finds ([`LABEL_SERVER`]).
    #[must_use]
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// This box's `htui`, bound read-only at [`HELPER_PATH`] in every container.
    #[must_use]
    pub fn helper(&self) -> &Path {
        &self.helper
    }

    /// The channel into `run`'s container, every exec at [`RUN_ROOT`].
    #[must_use]
    pub fn channel(&self, run: RunId) -> DockerChannel {
        DockerChannel::new(self.cli.clone(), run_name(run), RUN_ROOT.to_owned())
    }

    /// `run`'s container on `binding`'s target (plan P3): the run volume at [`RUN_ROOT`], the
    /// target's home volume at [`HOME_DIR`], the helper, from the probed digest. With
    /// [`SessionMounts`] (MOD-44 P24) also the relay socket at [`RELAY_SOCKET`] (labelled
    /// [`LABEL_RELAY`]) when this box has one, and the run's directory at [`RUN_DIR`], read-only.
    /// With [`RemoteRuns`] (MOD-131 M3 P39) instead the run's session directory on the remote at
    /// [`REMOTE_SESSION_DIR`], read-write, and the helper's path in [`LABEL_HELPER`].
    ///
    /// # Errors
    /// [`no_image`] when the locator names no image; [`never_probed`] when the target has no
    /// digest; the relay source's failure.
    pub fn run_spec(&self, binding: &TargetBinding, run: RunId) -> Result<ContainerSpec, String> {
        let target = &binding.target;
        DockerLocator::of(target)?;
        let digest = target
            .image_digest
            .clone()
            .ok_or_else(|| never_probed(&target.name))?;
        let name = run_name(run);
        let mut labels = self.run_labels(target.id, run);
        let mut binds = vec![Bind {
            source: self.helper.clone(),
            target: HELPER_PATH.to_owned(),
            read_only: true,
        }];
        if let Some(socket) = self.relay_socket()? {
            binds.push(Bind {
                source: PathBuf::from(&socket),
                target: RELAY_SOCKET.to_owned(),
                read_only: false,
            });
            labels.push((LABEL_RELAY.to_owned(), socket));
        }
        if let Some(dir) = self.run_dir(run) {
            binds.push(Bind {
                source: dir,
                target: RUN_DIR.to_owned(),
                read_only: true,
            });
        }
        if let Some(remote) = self.remote_runs() {
            binds.push(Bind {
                source: remote.session_dir(run),
                target: REMOTE_SESSION_DIR.to_owned(),
                read_only: false,
            });
            labels.push((LABEL_HELPER.to_owned(), self.helper.display().to_string()));
        }
        Ok(ContainerSpec {
            labels,
            image: digest,
            volumes: vec![
                (name.clone(), RUN_ROOT.to_owned()),
                (home_volume(target.id), HOME_DIR.to_owned()),
            ],
            binds,
            workdir: RUN_ROOT.to_owned(),
            name,
        })
    }

    /// `run -d …` for `spec`, without the program (plan P3): the labels, `--init`, `--pull
    /// never`, this box's user, `HOME`, the mounts, and `sleep` as the entrypoint so the image's
    /// own never runs.
    #[must_use]
    pub fn create_argv(&self, spec: &ContainerSpec) -> Vec<String> {
        let mut argv = vec![
            "run".to_owned(),
            "-d".to_owned(),
            "--name".to_owned(),
            spec.name.clone(),
        ];
        for (key, value) in &spec.labels {
            argv.extend(["--label".to_owned(), format!("{key}={value}")]);
        }
        argv.extend(
            [
                "--init",
                "--pull",
                "never",
                "--user",
                &self.user.spec(),
                "-e",
                &format!("HOME={HOME_DIR}"),
                "--workdir",
                &spec.workdir,
            ]
            .map(str::to_owned),
        );
        for (volume, at) in &spec.volumes {
            argv.extend([
                "--mount".to_owned(),
                mount_fields(&[
                    "type=volume",
                    &format!("src={volume}"),
                    &format!("dst={at}"),
                ]),
            ]);
        }
        for bind in &spec.binds {
            let src = format!("src={}", bind.source.display());
            let dst = format!("dst={}", bind.target);
            let mut fields = vec!["type=bind", &src, &dst];
            if bind.read_only {
                fields.push("readonly");
            }
            argv.extend(["--mount".to_owned(), mount_fields(&fields)]);
        }
        argv.extend(["--entrypoint", "sleep", &spec.image, SLEEP_FOREVER].map(str::to_owned));
        argv
    }

    /// Creates `target`'s home volume, labelled, when it is absent.
    ///
    /// # Errors
    /// Docker's failure, as a sentence.
    pub async fn ensure_home(&self, target: TargetId) -> Result<(), String> {
        let labels = vec![
            (LABEL_BOX.to_owned(), self.box_id.to_string()),
            (LABEL_ROLE.to_owned(), ROLE_HOME.to_owned()),
            (LABEL_TARGET.to_owned(), target.to_string()),
        ];
        self.volume_create(&home_volume(target), &labels).await
    }

    /// `run`'s container running on `binding`'s target (plans P3, P4), idempotent: a running
    /// container is used as it is, an exited or created one is started, and an absent one is
    /// created after its image, its run volume and the target's home volume are checked. A name
    /// conflict on create, from a racing creator, is inspected once more.
    ///
    /// With [`SessionMounts`] (MOD-44 P24) the run's directory is made first (mode `0700`), and
    /// with a relay source an existing container is inspected once more: one whose
    /// [`LABEL_RELAY`] is not this box's socket is removed (the container only; its volume keeps
    /// the clone) and made again. With [`RemoteRuns`] (MOD-131 M3 A5) nothing is made on this box
    /// and the existing container's [`LABEL_HELPER`] is compared the same way: a container made
    /// with another upload of the helper is made again.
    ///
    /// # Errors
    /// What [`run_spec`](Self::run_spec) refuses;
    /// [`run_dir_not_private`](super::run_dir_not_private) when the run's directory exists and is
    /// not private; [`image_gone`] when the digest is no longer on this box; docker's failure, as
    /// a sentence.
    pub async fn ensure_run(&self, binding: &TargetBinding, run: RunId) -> Result<(), String> {
        let spec = self.run_spec(binding, run)?;
        if let Some(dir) = self.run_dir(run) {
            make_private_dir(&dir)?;
        }
        if let Some(status) = self.status(&spec.name).await? {
            let matches = match self.checked_label() {
                Some(key) => self.label_matches(&spec, key).await?,
                None => true,
            };
            if matches {
                return self.use_existing(&spec.name, &status).await;
            }
            self.remove_container(&spec.name).await?;
        }
        let target = &binding.target;
        self.check_image(target, &spec.image).await?;
        self.volume_create(&spec.name, &spec.labels).await?;
        self.ensure_home(target.id).await?;
        match self.start_container(&spec).await? {
            Started::Made => Ok(()),
            Started::NameInUse(err) => match self.status(&spec.name).await? {
                Some(status) => self.use_existing(&spec.name, &status).await,
                None => Err(err),
            },
        }
    }

    /// Removes `run`'s container (`rm -f`), then its volume, then (with [`SessionMounts`]) its
    /// directory on this box; with [`RemoteRuns`] nothing on this box. Any already gone counts as
    /// done.
    ///
    /// # Errors
    /// Docker's failure, as a sentence; the directory's removal failure.
    pub async fn remove_run(&self, run: RunId) -> Result<(), String> {
        let name = run_name(run);
        self.remove_container(&name).await?;
        let out = self
            .call(
                "volume rm",
                vec!["volume".to_owned(), "rm".to_owned(), name.clone()],
            )
            .await?;
        if !out.ok() && !says_no_such(&out.stderr, "volume") {
            return Err(failure("volume rm", &out, ""));
        }
        if let Some(dir) = self.run_dir(run) {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(format!(
                        "the run directory {} could not be removed: {err}",
                        escape_controls(&dir.display().to_string())
                    ));
                }
            }
        }
        Ok(())
    }

    /// `rm -f <name>`; a container already gone counts as done.
    async fn remove_container(&self, name: &str) -> Result<(), String> {
        let out = self
            .call(
                "rm",
                vec!["rm".to_owned(), "-f".to_owned(), name.to_owned()],
            )
            .await?;
        if !out.ok() && !says_no_such(&out.stderr, "container") {
            return Err(failure("rm", &out, name));
        }
        Ok(())
    }

    /// The label an existing run container must carry as `run_spec` would make it, if any:
    /// [`LABEL_RELAY`] with a relay source (MOD-44 P24), [`LABEL_HELPER`] in remote mode (MOD-131
    /// M3 A5), else none and nothing is inspected.
    fn checked_label(&self) -> Option<&'static str> {
        match &self.mounts {
            Mounts::Sessions(sessions) if sessions.relay.is_some() => Some(LABEL_RELAY),
            Mounts::Remote(_) => Some(LABEL_HELPER),
            Mounts::Plain | Mounts::Sessions(_) => None,
        }
    }

    /// Whether the existing container `spec.name` carries `spec`'s label `key`, both absent
    /// counting as equal. A container gone meanwhile does not match.
    async fn label_matches(&self, spec: &ContainerSpec, key: &str) -> Result<bool, String> {
        let want = spec
            .labels
            .iter()
            .find(|(label, _)| label == key)
            .map_or("", |(_, value)| value.as_str());
        let format = format!("{{{{index .Config.Labels \"{key}\"}}}}");
        let argv = ["container", "inspect", "-f", &format, &spec.name].map(str::to_owned);
        let out = self.call("inspect", argv.into()).await?;
        if out.ok() {
            let have = out.stdout.trim();
            let have = if have == "<no value>" { "" } else { have };
            return Ok(have == want);
        }
        if says_no_such(&out.stderr, "container") {
            return Ok(false);
        }
        Err(failure("container inspect", &out, &spec.name))
    }

    /// The runs this box and server hold a run container or run volume for, sorted: the union of
    /// the [`LABEL_RUN`] labels on `ps -a` and `volume ls` filtered on this box, this server and
    /// the run role. With [`RemoteRuns`] (MOD-131 M3 P39, D1) not on this box: any box of the
    /// server may release a run once the store says it ended. A label that is no run id is
    /// skipped with a warning.
    ///
    /// # Errors
    /// Docker's failure, as a sentence.
    pub async fn held_runs(&self) -> Result<Vec<RunId>, String> {
        let mut filters = Vec::new();
        if self.remote_runs().is_none() {
            filters.extend([
                "--filter".to_owned(),
                format!("label={LABEL_BOX}={}", self.box_id),
            ]);
        }
        filters.extend([
            "--filter".to_owned(),
            format!("label={LABEL_SERVER}={}", self.server_id),
            "--filter".to_owned(),
            format!("label={LABEL_ROLE}={ROLE_RUN}"),
            "--format".to_owned(),
            format!("{{{{.Label \"{LABEL_RUN}\"}}}}"),
        ]);
        let mut held = BTreeSet::new();
        for (verb, head) in [("ps", &["ps", "-a"]), ("volume ls", &["volume", "ls"])] {
            let mut argv: Vec<String> = head.map(str::to_owned).into();
            argv.extend(filters.iter().cloned());
            let out = self.call(verb, argv).await?;
            if !out.ok() {
                return Err(failure(verb, &out, ""));
            }
            for label in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
                match label.parse::<RunId>() {
                    Ok(run) => {
                        held.insert(run);
                    }
                    Err(_) => tracing::warn!(
                        label = %escape_controls(label),
                        verb,
                        "a run container or volume of this box has a run label that is no run \
                         id; it is skipped"
                    ),
                }
            }
        }
        Ok(held.into_iter().collect())
    }

    /// `run -d` for `spec`, then the one root exec that hands the volume roots to this box's
    /// user (a new named volume is mounted root-owned). A name already in use is
    /// [`Started::NameInUse`], for the caller to inspect.
    ///
    /// A `chown` that fails (or cannot run) removes the container again (`rm -f`; its volumes
    /// stay): left running, the next [`ensure_run`](Self::ensure_run) would use it with volumes
    /// that stay root's for good (MOD-44 R1 A-M2).
    pub(crate) async fn start_container(&self, spec: &ContainerSpec) -> Result<Started, String> {
        let out = self.call("run", self.create_argv(spec)).await?;
        if !out.ok() {
            let err = failure("run", &out, &spec.name);
            let line = first_line(&out.stderr);
            if out.code == Some(125) && line.contains("is already in use") {
                return Ok(Started::NameInUse(err));
            }
            return Err(err);
        }
        let mut argv = ["exec", "-u", "0:0", &spec.name, "chown", &self.user.spec()]
            .map(str::to_owned)
            .to_vec();
        argv.extend(spec.volumes.iter().map(|(_, at)| at.clone()));
        let failed = match self.call("exec chown", argv).await {
            Ok(out) if out.ok() => return Ok(Started::Made),
            Ok(out) => failure("exec chown", &out, &spec.name),
            Err(err) => err,
        };
        if let Err(error) = self.remove_container(&spec.name).await {
            tracing::warn!(
                container = %spec.name,
                %error,
                "a container whose volumes could not be handed to this box's user was not \
                 removed; the next ensure of its run may use it"
            );
        }
        Err(failed)
    }

    fn run_labels(&self, target: TargetId, run: RunId) -> Vec<(String, String)> {
        vec![
            (LABEL_BOX.to_owned(), self.box_id.to_string()),
            (LABEL_SERVER.to_owned(), self.server_id.clone()),
            (LABEL_ROLE.to_owned(), ROLE_RUN.to_owned()),
            (LABEL_RUN.to_owned(), run.to_string()),
            (LABEL_TARGET.to_owned(), target.to_string()),
        ]
    }

    /// A container that exists: running is used, exited or created is started, any other state
    /// (paused, restarting, dead) is refused.
    async fn use_existing(&self, name: &str, status: &str) -> Result<(), String> {
        match status {
            "running" => Ok(()),
            "exited" | "created" => {
                let out = self
                    .call("start", vec!["start".to_owned(), name.to_owned()])
                    .await?;
                if out.ok() {
                    Ok(())
                } else {
                    Err(failure("start", &out, name))
                }
            }
            other => Err(format!(
                "{}: its state is {}",
                super::container_stopped(name),
                escape_controls(other)
            )),
        }
    }

    /// `name`'s status, `None` when no such container exists.
    async fn status(&self, name: &str) -> Result<Option<String>, String> {
        let argv = ["container", "inspect", "-f", "{{.State.Status}}", name].map(str::to_owned);
        let out = self.call("inspect", argv.into()).await?;
        if out.ok() {
            return Ok(Some(out.stdout.trim().to_owned()));
        }
        if says_no_such(&out.stderr, "container") {
            return Ok(None);
        }
        Err(failure("container inspect", &out, name))
    }

    /// The probed digest is still an image on this box.
    async fn check_image(&self, target: &Target, digest: &str) -> Result<(), String> {
        let argv = ["image", "inspect", "--format", "{{.Id}}", digest].map(str::to_owned);
        let out = self.call("image inspect", argv.into()).await?;
        if out.ok() {
            return Ok(());
        }
        if says_no_such(&out.stderr, "image") {
            let image = DockerLocator::of(target)?.image;
            return Err(image_gone(&target.name, &image, digest));
        }
        Err(failure("image inspect", &out, ""))
    }

    async fn volume_create(&self, name: &str, labels: &[(String, String)]) -> Result<(), String> {
        let mut argv = vec!["volume".to_owned(), "create".to_owned()];
        for (key, value) in labels {
            argv.extend(["--label".to_owned(), format!("{key}={value}")]);
        }
        argv.push(name.to_owned());
        let out = self.call("volume create", argv).await?;
        if out.ok() {
            Ok(())
        } else {
            Err(failure("volume create", &out, ""))
        }
    }

    /// `docker <argv…>` under [`DOCKER_TIMEOUT`], unclassified; with
    /// [`with_unreachable_from`](Self::with_unreachable_from) a transport failure names the
    /// target unreachable from that box.
    async fn call(&self, verb: &'static str, argv: Vec<String>) -> Result<ExecOutput, String> {
        let spec = ExecSpec {
            verb,
            argv,
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: DOCKER_TIMEOUT,
        };
        self.cli
            .run_spec(&spec)
            .await
            .map_err(|err| match (err, &self.unreachable_from) {
                (ChannelError::Unreachable(why), Some(driver)) => {
                    crate::ssh::target_unreachable_from(driver, &why)
                }
                (err, _) => err.to_string(),
            })
    }
}

/// Makes `dir` with mode `0700`, its parents as needed; an existing `dir` must be a directory
/// (not a link) of this process's user that no one else may enter (MOD-44 P24).
pub(crate) fn make_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};

        let shown = |path: &Path| escape_controls(&path.display().to_string());
        if let Some(parent) = dir.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|err| {
                    format!(
                        "the run directories {} could not be made: {err}",
                        shown(parent)
                    )
                })?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(format!(
                    "the run directory {} could not be made: {err}",
                    shown(dir)
                ));
            }
        }
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|err| format!("the run directory {} cannot be read: {err}", shown(dir)))?;
        let private = meta.file_type().is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o077 == 0;
        if private {
            Ok(())
        } else {
            Err(super::run_dir_not_private(dir))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err(super::not_linux())
    }
}

/// The text a person runs to log in to an agent inside `target`'s image (plan P14): a throwaway
/// container as `user`, with the target's home volume at [`HOME_DIR`], where logins persist.
/// The image **reference** is used, not the digest: it reads better and the volume is what
/// persists.
#[must_use]
pub fn login_command(program: &Path, user: HostUser, target: TargetId, image: &str) -> String {
    format!(
        "{} run --rm -it --user {} -e HOME={HOME_DIR} -v {}:{HOME_DIR} --entrypoint sh {} -l",
        quote(&program.display().to_string()),
        user.spec(),
        home_volume(target),
        quote(image)
    )
}

/// `--mount`'s value: docker reads it as one CSV record, so a field holding a comma or a quote
/// is quoted.
fn mount_fields(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|field| {
            if field.contains([',', '"']) {
                format!("\"{}\"", field.replace('"', "\"\""))
            } else {
                (*field).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The first non-empty stderr line, trimmed.
fn first_line(stderr: &str) -> &str {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

/// Whether docker's first line says no such `what` exists (`No such container: x`, `No such
/// image: x`, `get x: no such volume`).
pub(super) fn says_no_such(stderr: &str, what: &str) -> bool {
    first_line(stderr)
        .to_ascii_lowercase()
        .contains(&format!("no such {what}"))
}

/// A failed docker call as a sentence: docker's own failure when [`classify`] names one,
/// else [`docker_failed`] with its first line (or its exit), escaped.
pub(super) fn failure(verb: &str, out: &ExecOutput, container: &str) -> String {
    if let Some(err) = classify(out.code, &out.stderr, container) {
        return err.to_string();
    }
    let line = first_line(&out.stderr);
    let line = if line.is_empty() {
        match out.code {
            Some(code) => format!("exit {code}"),
            None => "ended by a signal".to_owned(),
        }
    } else {
        escape_controls(line)
    };
    docker_failed(verb, &line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_host_user_is_this_process() {
        let user = HostUser::current().expect("linux");
        assert_eq!(user.uid, rustix::process::getuid().as_raw());
        assert_eq!(user.gid, rustix::process::getgid().as_raw());
    }

    #[test]
    fn the_relay_socket_fits_a_unix_socket_path() {
        assert!(RELAY_SOCKET.len() < 108);
        assert!(RELAY_SOCKET.starts_with('/') && RUN_DIR.starts_with('/'));
    }

    #[test]
    fn a_dir_ending_is_a_whole_component() {
        assert!(ends_in_dir("/opt/htui/.htui", ".htui"));
        assert!(!ends_in_dir("/opt/htui/x.htui", ".htui"));
        assert!(!ends_in_dir(".htui", ".htui"));
        assert!(!ends_in_dir("/opt/htui/.htuix", ".htui"));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_dir_is_made_and_a_link_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("runs").join("htui-run-x");
        make_private_dir(&dir).expect("made");
        make_private_dir(&dir).expect("again");
        let mode = std::fs::metadata(&dir).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        let link = tmp.path().join("runs").join("htui-run-y");
        std::os::unix::fs::symlink(&dir, &link).expect("link");
        assert_eq!(
            make_private_dir(&link),
            Err(crate::docker::run_dir_not_private(&link))
        );
    }

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(quote("/usr/bin/docker"), "/usr/bin/docker");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn a_failure_without_stderr_names_its_exit() {
        let out = ExecOutput {
            code: Some(3),
            ..ExecOutput::default()
        };
        assert_eq!(failure("ps", &out, ""), "docker ps failed: exit 3");
    }
}
