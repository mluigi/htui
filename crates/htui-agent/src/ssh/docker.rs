//! `ssh_docker` targets (MOD-131 M3 P36, P42): a run's container on a remote machine's docker,
//! reached through this box's `ssh` client.
//!
//! [`SshDockerHost`] is the side of a box's ssh_docker targets. It joins the two halves the
//! earlier milestones built and copies neither:
//!
//! - [`SshHost`] makes the run's place on the remote machine, as for an ssh target: the login
//!   directory checked, the helper uploaded, `htui-runs/<run>` with its marker and its `.htui`
//!   ([`SESSION_DIR`](super::host::SESSION_DIR), `0700`), and the run's directory on this box;
//! - a [`DockerHost`] per target over the remote's docker CLI
//!   ([`DockerCli::over_ssh`]), in remote mode ([`DockerHost::with_remote_runs`]), makes the
//!   run's container there: the uploaded helper bound at
//!   [`HELPER_PATH`](crate::docker::HELPER_PATH), the run's `.htui` at [`REMOTE_SESSION_DIR`](crate::docker::container::REMOTE_SESSION_DIR),
//!   running as the remote login's own user and group ([`RemoteIdentity`]).
//!
//! A session hops into the container ([`ContainerHop`]); its groups are recorded in the
//! container's own pid directory, and every open sweeps there the groups of the tokens this
//! process no longer holds (plan P41).
//!
//! [`SshDockerLocator`] is such a target's locator, `{"host", "user"?, "port"?, "image"}`: the
//! ssh half is [`SshLocator`]'s, the image [`DockerLocator`]'s, and each reads the stored value
//! unchanged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use htui_core::model::{RunId, Target, TargetBinding, TargetId};
use serde_json::Value;

use super::host::{SSH_TIMEOUT, SshHost};
use super::launch::{ContainerHop, RUN_SWEEP_SCRIPT, SSH_KILL_SCRIPT, sweep_mark_command};
use super::{
    SshDest, SshLocator, escape_controls, ssh_docker_identity_unreadable, target_unreachable_from,
};
use crate::docker::channel::DockerChannel;
use crate::docker::cli::DockerCli;
use crate::docker::container::{DockerHost, DockerLocator, HostUser, RemoteRuns};
use crate::docker::{
    RUN_ROOT, container_gone, container_stopped, docker_failed, no_image, run_name,
};
use crate::placement::TargetSession;
use crate::target_channel::{
    ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel as _,
};

/// The exec that reads the remote login's identity (plan P42): its user id, its group id, each
/// on a line, then its `$HOME` with no newline after it.
const IDENTITY_SCRIPT: &str = r#"id -u; id -g; printf %s "$HOME""#;

/// An `ssh_docker` target's locator (plan P36): `{"host": "<dest>", "user": "<name>"?, "port":
/// <n>?, "image": "<reference>"}`, absent keys for `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshDockerLocator {
    /// The remote machine, as an ssh target's locator names it.
    pub ssh: SshLocator,
    /// The image reference a person gave, as a docker target's locator names it.
    pub image: String,
}

impl SshDockerLocator {
    /// The locator of a container from `image` on `host`, as `user`, on `port`.
    ///
    /// # Errors
    /// What [`SshLocator::new`] refuses, first; then [`no_image`] (naming `host`) for an image
    /// that is empty or blank, as [`DockerLocator::of`] reads one.
    pub fn new(
        host: &str,
        user: Option<&str>,
        port: Option<u16>,
        image: &str,
    ) -> Result<Self, String> {
        let ssh = SshLocator::new(host, user, port)?;
        if image.trim().is_empty() {
            return Err(no_image(host));
        }
        Ok(Self {
            ssh,
            image: DockerLocator::new(image).image,
        })
    }

    /// This locator as a target row stores it, which [`of`](Self::of),
    /// [`SshLocator::of`] and [`DockerLocator::of`] read back.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = self.ssh.to_value();
        if let Value::Object(map) = &mut value {
            map.insert("image".to_owned(), Value::from(self.image.clone()));
        }
        value
    }

    /// `target`'s locator read as an ssh_docker one.
    ///
    /// # Errors
    /// What [`SshLocator::of`] refuses, first; then what [`DockerLocator::of`] refuses.
    pub fn of(target: &Target) -> Result<Self, String> {
        let ssh = SshLocator::of(target)?;
        let image = DockerLocator::of(target)?.image;
        Ok(Self { ssh, image })
    }

    /// Where its `ssh` calls go.
    #[must_use]
    pub fn dest(&self) -> SshDest {
        SshDest::from(&self.ssh)
    }
}

/// Who a target's remote login is (plan P42): its ids, which a run's container runs as, and its
/// `$HOME`, under which the run's `.htui` is bound into the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteIdentity {
    /// The login's user and group ids, as `id -u` and `id -g` answer them there.
    pub user: HostUser,
    /// The login's `$HOME`, an absolute path.
    pub home: String,
}

/// Reads the identity of `binding`'s remote login with one exec (plan P42), through `ssh`'s
/// channel to it, in the login directory.
///
/// # Errors
/// The channel's sentence (with [`SshSessions`](super::host::SshSessions), an unreachable
/// remote as [`target_unreachable_from`] this box); [`ssh_docker_identity_unreadable`] when the
/// exec fails, or does not answer two numbers and an absolute path.
pub async fn read_identity(
    ssh: &SshHost,
    binding: &TargetBinding,
) -> Result<RemoteIdentity, String> {
    let channel = ssh.channel_for(binding).map_err(|err| err.to_string())?;
    let spec = ExecSpec {
        verb: "identity",
        argv: ["sh", "-c", IDENTITY_SCRIPT].map(str::to_owned).into(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SSH_TIMEOUT,
    };
    let out = channel
        .exec(&spec)
        .await
        .map_err(|err| channel_sentence(driver_of(ssh), err, None))?;
    if !out.ok() {
        return Err(ssh_docker_identity_unreadable(channel.dest(), &said(&out)));
    }
    parse_identity(&out.stdout).map_err(|why| ssh_docker_identity_unreadable(channel.dest(), &why))
}

/// `uid`, `gid` and the home, one line each, the home last with no newline.
fn parse_identity(stdout: &str) -> Result<RemoteIdentity, String> {
    let mut lines = stdout.splitn(3, '\n');
    let uid = lines.next().and_then(|line| line.parse::<u32>().ok());
    let gid = lines.next().and_then(|line| line.parse::<u32>().ok());
    let home = lines.next().unwrap_or_default();
    match (uid, gid) {
        (Some(uid), Some(gid)) if home.starts_with('/') && !home.contains('\n') => {
            Ok(RemoteIdentity {
                user: HostUser { uid, gid },
                home: home.to_owned(),
            })
        }
        _ => Err(format!(
            "it answered \"{}\", not a user id, a group id and an absolute path",
            escape_controls(stdout)
        )),
    }
}

/// The side of this box's ssh_docker targets (plan P42): each run's place on its remote machine
/// ([`SshHost`]'s), its container on the docker there, and each session's hop into it.
///
/// It remembers each target's [`RemoteIdentity`] and its [`DockerHost`] once made, and the
/// target of each run it opened or found, so a release reaches the run's container after the
/// target is gone.
#[derive(Debug)]
pub struct SshDockerHost {
    ssh: SshHost,
    /// Each target's docker over ssh, in remote mode: made once, at the target's first open.
    dockers: Mutex<HashMap<TargetId, Arc<DockerHost>>>,
    /// The target of each run opened here, or found on a target's docker by [`held`](Self::held).
    found: Mutex<HashMap<RunId, TargetId>>,
    /// Each target's remote login, read once.
    identities: Mutex<HashMap<TargetId, RemoteIdentity>>,
}

impl SshDockerHost {
    /// The host over `ssh`, which must have been made
    /// [`with_sessions`](SshHost::with_sessions): an ssh_docker run's sessions always run in
    /// its container, never on this box.
    #[must_use]
    pub fn new(ssh: SshHost) -> Self {
        Self {
            ssh,
            dockers: Mutex::default(),
            found: Mutex::default(),
            identities: Mutex::default(),
        }
    }

    /// The ssh side: the runs' places on their remote machines and the live tokens.
    #[must_use]
    pub fn ssh(&self) -> &SshHost {
        &self.ssh
    }

    /// `target`'s docker, once a first open made it.
    #[must_use]
    pub fn docker_of(&self, target: TargetId) -> Option<Arc<DockerHost>> {
        lock(&self.dockers).get(&target).cloned()
    }

    /// `target`'s remote login, once an open read it.
    #[must_use]
    pub fn identity_of(&self, target: TargetId) -> Option<RemoteIdentity> {
        lock(&self.identities).get(&target).cloned()
    }

    /// Makes `run`'s place on `binding`'s remote machine and its container there (plan P42),
    /// idempotent:
    ///
    /// 1. [`SshHost::open`]: the login directory checked (before anything is made), the helper
    ///    ensured, the run's directory, `.htui` and marker, this server's other runs found on the
    ///    target, the run's directory on this box; a later open sweeps the host's `.htui` again;
    /// 2. the login's [`RemoteIdentity`], read once per target ([`read_identity`]);
    /// 3. the target's [`DockerHost`] over ssh in remote mode, made once per target, then
    ///    [`DockerHost::ensure_run`]: the container made (or started, or used), bound to the
    ///    helper and the run's `.htui`, running as the login's ids; once it exists a later open
    ///    only inspects it;
    /// 4. the sweep in the container (plan P41), two execs through the run's
    ///    [`channel`](Self::channel): a mark made in its pid directory, then, with this run's
    ///    live tokens taken only once the mark is there, the groups of the others recorded before
    ///    the mark killed and their sockets removed under [`REMOTE_SESSION_DIR`](crate::docker::container::REMOTE_SESSION_DIR).
    ///
    /// # Errors
    /// What [`SshHost::open`] refuses (an unreachable remote is [`target_unreachable_from`] this
    /// box); what [`read_identity`] refuses; [`DockerHost::ensure_run`]'s sentence; the sweep's
    /// channel failure, or [`docker_failed`] when it exits non-zero.
    pub async fn open(&self, binding: &TargetBinding, run: RunId) -> Result<(), String> {
        let Some(driver) = driver_of(&self.ssh).map(str::to_owned) else {
            return Err(
                "an ssh_docker host needs an ssh host made with sessions: its runs' sessions \
                 run in their containers"
                    .to_owned(),
            );
        };
        self.ssh.open(binding, run).await?;
        let identity = self.identity(binding).await?;
        let docker = self.docker_for(binding, &identity)?;
        lock(&self.found).insert(run, binding.target.id);
        docker.ensure_run(binding, run).await?;
        self.sweep(binding, run, &driver).await
    }

    /// `binding`'s target's identity: read once, then kept.
    async fn identity(&self, binding: &TargetBinding) -> Result<RemoteIdentity, String> {
        let target = binding.target.id;
        if let Some(identity) = self.identity_of(target) {
            return Ok(identity);
        }
        let identity = read_identity(&self.ssh, binding).await?;
        lock(&self.identities).insert(target, identity.clone());
        Ok(identity)
    }

    /// `binding`'s target's [`DockerHost`]: made once, over the remote's docker CLI, running
    /// containers as `identity`'s ids with the helper [`SshHost`] ensured there; its transport
    /// failures name the target unreachable from this box (D1).
    fn docker_for(
        &self,
        binding: &TargetBinding,
        identity: &RemoteIdentity,
    ) -> Result<Arc<DockerHost>, String> {
        let target = binding.target.id;
        if let Some(docker) = self.docker_of(target) {
            return Ok(docker);
        }
        let dest = SshDest::from(SshLocator::of(&binding.target)?);
        let Some(helper) = self.ssh.helper_of(target) else {
            return Err(format!(
                "the helper on {dest} is not known: the run's first open did not ensure it"
            ));
        };
        let mut docker = DockerHost::new(
            DockerCli::over_ssh(self.ssh.cli().clone(), dest),
            self.ssh.box_id(),
            self.ssh.server_id(),
            identity.user,
            PathBuf::from(helper),
        )
        .with_remote_runs(RemoteRuns {
            home: identity.home.clone(),
        });
        if let Some(driver) = driver_of(&self.ssh) {
            docker = docker.with_unreachable_from(driver);
        }
        Ok(Arc::clone(
            lock(&self.dockers)
                .entry(target)
                .or_insert_with(|| Arc::new(docker)),
        ))
    }

    /// The sweep of `run`'s container (plan P41): the mark, then the sweep sparing this run's
    /// live tokens.
    ///
    /// The sweep's words are [`sweep_command_in`](super::launch::sweep_command_in)'s (the pid
    /// directory, [`REMOTE_SESSION_DIR`](crate::docker::container::REMOTE_SESSION_DIR) as the socket directory, `keep`, the mark, the live
    /// tokens), handed to the channel as an argv: each is its own argument of `docker exec`,
    /// with no second shell to parse them.
    async fn sweep(&self, binding: &TargetBinding, run: RunId, driver: &str) -> Result<(), String> {
        let channel = self
            .channel(binding, run)
            .map_err(|err| channel_sentence(Some(driver), err, None))?;
        let hop = ContainerHop::of(run);
        let mark = uuid::Uuid::new_v4().simple().to_string();
        let script = sweep_mark_command(&hop.pid_dir, &mark);
        let argv = ["sh", "-c", &script].map(str::to_owned).into();
        exec_in(&channel, &hop, "mark sweep", argv, driver).await?;
        let mut argv: Vec<String> = [
            "sh",
            "-c",
            RUN_SWEEP_SCRIPT,
            "htui-sweep",
            SSH_KILL_SCRIPT,
            &hop.pid_dir,
            &hop.sock_dir,
            "keep",
            &mark,
        ]
        .map(str::to_owned)
        .into();
        argv.extend(self.ssh.tokens().live(run));
        exec_in(&channel, &hop, "sweep run", argv, driver).await
    }

    /// Removes `run`'s container and its volume through the docker of the target it was opened
    /// or found on ([`DockerHost::remove_run`]), then its place on the remote machine and on
    /// this box ([`SshHost::release`]), and forgets it. Removing the container ends every
    /// process in it, so no sweep is needed. A run this host never opened or found is left to
    /// [`SshHost::release`] alone.
    ///
    /// # Errors
    /// Either removal's sentence; the run stays known, so a later release tries again.
    pub async fn release(&self, run: RunId) -> Result<(), String> {
        let target = lock(&self.found).get(&run).copied();
        if let Some(docker) = target.and_then(|target| self.docker_of(target)) {
            docker.remove_run(run).await?;
        }
        self.ssh.release(run).await?;
        lock(&self.found).remove(&run);
        Ok(())
    }

    /// The runs this host holds, sorted: every run container or volume of this server on the
    /// docker of each target opened in this process ([`DockerHost::held_runs`], of any box of
    /// the server, each remembered as found there), and [`SshHost::held`]'s. As for an ssh
    /// target, a crashed process's run is found once a run opens on the same target in a later
    /// process.
    ///
    /// A target whose docker fails is warned about and skipped (MOD-131 M3 review A-M2), as the
    /// worker's `KindTargets` skips a failing side: one remote out of reach never hides the runs
    /// the others hold.
    ///
    /// # Errors
    /// When every target's docker failed and no run is known at all: their sentences, `; `
    /// between them.
    pub async fn held(&self) -> Result<Vec<RunId>, String> {
        let dockers: Vec<(TargetId, Arc<DockerHost>)> = lock(&self.dockers)
            .iter()
            .map(|(target, docker)| (*target, Arc::clone(docker)))
            .collect();
        let tried = dockers.len();
        let mut failed = Vec::new();
        let mut runs = self.ssh.held();
        for (target, docker) in dockers {
            let held = match docker.held_runs().await {
                Ok(held) => held,
                Err(error) => {
                    tracing::warn!(
                        %target,
                        %error,
                        "the runs on an ssh_docker target's docker could not be listed; they \
                         are found once it answers again"
                    );
                    failed.push(error);
                    continue;
                }
            };
            let mut found = lock(&self.found);
            for run in held {
                found.entry(run).or_insert(target);
                runs.push(run);
            }
        }
        if tried > 0 && failed.len() == tried && runs.is_empty() {
            return Err(failed.join("; "));
        }
        runs.sort_unstable();
        runs.dedup();
        Ok(runs)
    }

    /// What one of `run`'s sessions is given (plan P42): [`SshHost::session_in`] with the run's
    /// [`ContainerHop`], so every launch runs in its container and every path the session
    /// names is the container's. `None` for a run this host has not opened.
    #[must_use]
    pub fn session(&self, run: RunId) -> Option<TargetSession> {
        self.ssh.session_in(run, Some(&ContainerHop::of(run)))
    }

    /// The channel into `run`'s container on `binding`'s remote machine, every exec at
    /// [`RUN_ROOT`], through the remote's docker CLI. It needs no open: a release after a
    /// restart reaches the container with it.
    ///
    /// # Errors
    /// [`ChannelError::Unreachable`] with [`SshLocator::of`]'s refusal when the locator is not
    /// an ssh one.
    pub fn channel(
        &self,
        binding: &TargetBinding,
        run: RunId,
    ) -> Result<DockerChannel, ChannelError> {
        let locator = SshLocator::of(&binding.target).map_err(ChannelError::Unreachable)?;
        Ok(DockerChannel::new(
            DockerCli::over_ssh(self.ssh.cli().clone(), SshDest::from(locator)),
            run_name(run),
            RUN_ROOT.to_owned(),
        ))
    }
}

/// `argv` in `hop`'s container through `channel` under [`SSH_TIMEOUT`]: a channel failure as
/// [`channel_sentence`], a non-zero exit as [`docker_failed`].
async fn exec_in(
    channel: &DockerChannel,
    hop: &ContainerHop,
    verb: &'static str,
    argv: Vec<String>,
    driver: &str,
) -> Result<(), String> {
    let spec = ExecSpec {
        verb,
        argv,
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SSH_TIMEOUT,
    };
    let out = channel
        .exec(&spec)
        .await
        .map_err(|err| channel_sentence(Some(driver), err, Some(&hop.container)))?;
    if out.ok() {
        return Ok(());
    }
    Err(docker_failed(
        &format!("{verb} in container {}", hop.container),
        &said(&out),
    ))
}

/// This box's name, with sessions.
fn driver_of(ssh: &SshHost) -> Option<&str> {
    ssh.sessions().map(|sessions| sessions.driver.as_str())
}

/// A channel's failure as a sentence: an unreachable target as seen from `driver` when there is
/// one (D1). A channel into `container` answers its own rows, the container gone or stopped, as
/// [`ChannelError::Unreachable`] too: they are the container's, not the target out of reach, and
/// stay as they are (MOD-131 M3 review A-L1).
fn channel_sentence(driver: Option<&str>, err: ChannelError, container: Option<&str>) -> String {
    match (err, driver) {
        (ChannelError::Unreachable(why), Some(driver))
            if !container.is_some_and(|container| {
                why == container_gone(container) || why == container_stopped(container)
            }) =>
        {
            target_unreachable_from(driver, &why)
        }
        (err, _) => err.to_string(),
    }
}

/// The last line `out` said on stderr, escaped, else its exit.
fn said(out: &ExecOutput) -> String {
    out.stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map_or_else(
            || match out.code {
                Some(code) => format!("exit {code}"),
                None => "killed by a signal".to_owned(),
            },
            escape_controls,
        )
}

/// The lock's map, poison or not: an insert or a remove is never half done.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_is_two_numbers_and_an_absolute_home() {
        assert_eq!(
            parse_identity("1000\n1001\n/home/dev"),
            Ok(RemoteIdentity {
                user: HostUser {
                    uid: 1000,
                    gid: 1001
                },
                home: "/home/dev".to_owned(),
            })
        );
        for bad in [
            "",
            "1000\n1001\n",
            "1000\n1001\nhome",
            "x\n1001\n/home",
            "1000\n\n/home",
            "1000\n1001\n/a\nb",
            "-1\n0\n/",
        ] {
            assert!(parse_identity(bad).is_err(), "{bad:?}");
        }
        let err = parse_identity("1\n\u{1b}\n").expect_err("a control");
        assert!(!err.contains('\u{1b}'), "{err}");
    }
}
