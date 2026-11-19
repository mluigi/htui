//! A run's container on this box (MOD-44 plan P1, P3, P4, P8, P14).
//!
//! [`DockerHost`] creates a run's container from the digest the target's last probe recorded,
//! starts it again when it stopped, finds the runs this box still holds containers or volumes for
//! and removes them. Every name is derived and every container and volume carries this box's
//! labels, so nothing is stored to find them again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId};

use super::channel::DockerChannel;
use super::cli::{DockerCli, classify};
use super::{
    HELPER_PATH, HOME_DIR, LABEL_BOX, LABEL_ROLE, LABEL_RUN, LABEL_TARGET, ROLE_HOME, ROLE_RUN,
    RUN_ROOT, docker_failed, escape_controls, home_volume, image_gone, never_probed, no_image,
    run_name,
};
use crate::target_channel::{ExecOutput, ExecSpec, StdinFrom, StdoutTo};

/// How long one docker call of [`DockerHost`] may take. Nothing it runs pulls (`--pull never`),
/// so a call past this is a daemon that hangs.
pub const DOCKER_TIMEOUT: Duration = Duration::from_secs(120);

/// What a run container's entrypoint, `sleep`, waits: the largest a 32-bit `sleep` takes, in
/// seconds, which both coreutils and busybox read.
pub const SLEEP_FOREVER: &str = "2147483647";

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
    /// Bind mounts. A run's holds the helper only; M2 adds its relay directory (plan P18).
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

/// The docker side of this box's docker targets: run containers and their volumes.
#[derive(Debug, Clone)]
pub struct DockerHost {
    cli: DockerCli,
    box_id: BoxId,
    user: HostUser,
    helper: PathBuf,
}

impl DockerHost {
    /// The host driving `cli` for box `box_id`, running containers as `user` with `helper` (this
    /// box's `htui`) bound read-only at [`HELPER_PATH`].
    #[must_use]
    pub fn new(cli: DockerCli, box_id: BoxId, user: HostUser, helper: PathBuf) -> Self {
        Self {
            cli,
            box_id,
            user,
            helper,
        }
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
    /// target's home volume at [`HOME_DIR`], the helper, from the probed digest.
    ///
    /// # Errors
    /// [`no_image`] when the locator names no image; [`never_probed`] when the target has no
    /// digest.
    pub fn run_spec(&self, binding: &TargetBinding, run: RunId) -> Result<ContainerSpec, String> {
        let target = &binding.target;
        DockerLocator::of(target)?;
        let digest = target
            .image_digest
            .clone()
            .ok_or_else(|| never_probed(&target.name))?;
        let name = run_name(run);
        Ok(ContainerSpec {
            labels: self.run_labels(target.id, run),
            image: digest,
            volumes: vec![
                (name.clone(), RUN_ROOT.to_owned()),
                (home_volume(target.id), HOME_DIR.to_owned()),
            ],
            binds: vec![Bind {
                source: self.helper.clone(),
                target: HELPER_PATH.to_owned(),
                read_only: true,
            }],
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
    /// # Errors
    /// What [`run_spec`](Self::run_spec) refuses; [`image_gone`] when the digest is no longer on
    /// this box; docker's failure, as a sentence.
    pub async fn ensure_run(&self, binding: &TargetBinding, run: RunId) -> Result<(), String> {
        let spec = self.run_spec(binding, run)?;
        if let Some(status) = self.status(&spec.name).await? {
            return self.use_existing(&spec.name, &status).await;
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

    /// Removes `run`'s container (`rm -f`), then its volume. Either already gone counts as done.
    ///
    /// # Errors
    /// Docker's failure, as a sentence.
    pub async fn remove_run(&self, run: RunId) -> Result<(), String> {
        let name = run_name(run);
        let out = self
            .call("rm", vec!["rm".to_owned(), "-f".to_owned(), name.clone()])
            .await?;
        if !out.ok() && !says_no_such(&out.stderr, "container") {
            return Err(failure("rm", &out, &name));
        }
        let out = self
            .call(
                "volume rm",
                vec!["volume".to_owned(), "rm".to_owned(), name.clone()],
            )
            .await?;
        if !out.ok() && !says_no_such(&out.stderr, "volume") {
            return Err(failure("volume rm", &out, ""));
        }
        Ok(())
    }

    /// The runs this box holds a run container or run volume for, sorted: the union of the
    /// [`LABEL_RUN`] labels on `ps -a` and `volume ls` filtered on this box and the run role. A
    /// label that is no run id is skipped with a warning.
    ///
    /// # Errors
    /// Docker's failure, as a sentence.
    pub async fn held_runs(&self) -> Result<Vec<RunId>, String> {
        let filters = [
            "--filter".to_owned(),
            format!("label={LABEL_BOX}={}", self.box_id),
            "--filter".to_owned(),
            format!("label={LABEL_ROLE}={ROLE_RUN}"),
            "--format".to_owned(),
            format!("{{{{.Label \"{LABEL_RUN}\"}}}}"),
        ];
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
        let out = self.call("exec chown", argv).await?;
        if !out.ok() {
            return Err(failure("exec chown", &out, &spec.name));
        }
        Ok(Started::Made)
    }

    fn run_labels(&self, target: TargetId, run: RunId) -> Vec<(String, String)> {
        vec![
            (LABEL_BOX.to_owned(), self.box_id.to_string()),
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

    /// `docker <argv…>` under [`DOCKER_TIMEOUT`], unclassified.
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
            .map_err(|err| err.to_string())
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
        shell_word(&program.display().to_string()),
        user.spec(),
        home_volume(target),
        shell_word(image)
    )
}

/// `word` as one shell word: as it is when it holds only characters no shell treats specially,
/// else single-quoted.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._:@=+-,%".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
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
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(shell_word("/usr/bin/docker"), "/usr/bin/docker");
        assert_eq!(shell_word("a b"), "'a b'");
        assert_eq!(shell_word("it's"), r"'it'\''s'");
        assert_eq!(shell_word(""), "''");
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
