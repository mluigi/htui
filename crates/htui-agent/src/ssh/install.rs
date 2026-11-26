//! The install site of an ssh or ssh_docker target (MOD-131 M4 P57, P53): where
//! `htui target-install` runs, and the channel every exec of an install goes through.
//!
//! [`open`] makes one by the target's kind:
//!
//! - **ssh**: the remote's platform ([`platform`], D3), the helper uploaded once per version
//!   ([`SshHost::ensure_helper`]) and run (`--version`); the site is the login's channel, in its
//!   login directory with its environment, so the verb resolves the same install root as
//!   `child-probe` does there.
//! - **ssh_docker**: the same on the remote machine, then the login's identity
//!   ([`read_identity`]), M3's refusal of a daemon that maps container users to other ids
//!   ([`ssh_docker_user_namespace`](super::ssh_docker_user_namespace)), a [`DockerHost`] over the remote's docker CLI running as
//!   the login's ids with the uploaded helper bound, the image's ID, and an **install container**
//!   `<install_name(target)>-<12 hex>` labelled [`ROLE_INSTALL`], made as the probe container is
//!   (`docker::probe::start_helper_container`): the target's home volume at
//!   [`HOME_DIR`](crate::docker::HOME_DIR), where every probe and run container finds the tree.
//!   The helper must run in the image.
//!
//! Either way the site then asks the verb its [`RootFacts`] for the registry entry once
//! ([`facts_through`]) and keeps them ([`InstallSite::facts`]), so the caller plans from them
//! without asking again. On ssh_docker a root outside the home the verb reports is refused
//! ([`target_install_root_not_kept`]): a tree there would go with the container (P53, A11).
//!
//! [`InstallSite::close`] removes an install container; a site dropped without it removes the
//! container from a spawned task, as a cancelled probe does.

use std::fmt;
use std::path::{Path, PathBuf};

use htui_core::model::{TargetBinding, TargetKind, target_not_bound};

use super::docker::{SshDockerLocator, read_identity};
use super::docker_probe::users_are_the_logins;
use super::host::{SSH_TIMEOUT, SshHost};
use super::probe::platform;
use super::{SshDest, SshLocator, ssh_helper_cannot_run};
use crate::docker::channel::DockerChannel;
use crate::docker::cli::DockerCli;
use crate::docker::container::{DOCKER_TIMEOUT, DockerHost};
use crate::docker::probe::{Removal, helper_runs, image_id, start_helper_container};
use crate::docker::{HELPER_PATH, ROLE_INSTALL, helper_cannot_run, install_name};
use crate::install::RootFacts;
use crate::install::target::{
    SiteRef, facts_through, target_install_kind_refused, target_install_root_not_kept,
};
use crate::ssh::channel::SshChannel;
use crate::target_channel::TargetChannel;

/// Where an install on a target runs (plan P57): the channel, the helper's path there, the
/// target in words, the root's facts as the verb answered them, and the install container an
/// ssh_docker site made.
pub struct InstallSite {
    channel: Box<dyn TargetChannel>,
    helper: String,
    place: String,
    facts: RootFacts,
    /// The install container's removal; `None` on ssh. Dropped armed, it removes the container
    /// from a spawned task.
    container: Option<Removal>,
}

impl fmt::Debug for InstallSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstallSite")
            .field("channel", &self.channel.describe())
            .field("helper", &self.helper)
            .field("place", &self.place)
            .field("facts", &self.facts)
            .field("container", &self.container())
            .finish()
    }
}

impl InstallSite {
    /// The channel every exec of the install goes through: the login's, or the install
    /// container's.
    #[must_use]
    pub fn channel(&self) -> &dyn TargetChannel {
        self.channel.as_ref()
    }

    /// The helper's path where the channel runs: relative to the login directory on ssh,
    /// [`HELPER_PATH`] in an install container.
    #[must_use]
    pub fn helper(&self) -> &str {
        &self.helper
    }

    /// The target in words: the ssh destination, or `image <ref> on <dest>`.
    #[must_use]
    pub fn place(&self) -> &str {
        &self.place
    }

    /// The install root's facts for the registry entry [`open`] was given, as the verb at this
    /// site answered them.
    #[must_use]
    pub fn facts(&self) -> &RootFacts {
        &self.facts
    }

    /// The install container's name; `None` on ssh.
    #[must_use]
    pub fn container(&self) -> Option<&str> {
        self.container.as_ref().map(Removal::name)
    }

    /// The site as [`install_through`](crate::install::target::install_through) takes it: an
    /// install container's roots are compared relative to the homes (A11), an ssh login's as
    /// they are (A12).
    #[must_use]
    pub fn site(&self) -> SiteRef<'_> {
        SiteRef {
            channel: self.channel(),
            helper: &self.helper,
            place: &self.place,
            relative_root: self.container.is_some(),
        }
    }

    /// Ends the site: removes the install container, if any, now (a failure is a warning).
    pub async fn close(self) {
        if let Some(removal) = self.container {
            removal.remove().await;
        }
    }
}

/// The install site of `binding`'s target (plan P57) for the registry entry `id`, by kind (see
/// the module docs). `scratch` is a directory on this box for the facts request's files.
///
/// # Errors
/// Before any call: [`target_install_kind_refused`] for a kind other than ssh and ssh_docker,
/// [`target_not_bound`] for an unbound target, the locator's refusal. Then the sentence of the
/// step that failed: [`platform`]'s ([`remote_platform_mismatch`](super::remote_platform_mismatch)
/// for another OS or architecture), [`SshHost::ensure_helper`]'s, [`ssh_helper_cannot_run`],
/// [`read_identity`]'s, [`ssh_docker_user_namespace`](super::ssh_docker_user_namespace), docker's, [`helper_cannot_run`] in the
/// image, [`facts_through`]'s, and on ssh_docker [`target_install_root_not_kept`]. An install container made before a failure
/// is removed.
pub async fn open(
    host: &SshHost,
    binding: &TargetBinding,
    id: &str,
    scratch: &Path,
) -> Result<InstallSite, String> {
    let target = &binding.target;
    if !matches!(target.kind, TargetKind::Ssh | TargetKind::SshDocker) {
        return Err(target_install_kind_refused(&target.name, target.kind));
    }
    if target.box_id.is_none() {
        return Err(target_not_bound(&target.name));
    }
    let docker = match target.kind {
        TargetKind::SshDocker => Some(SshDockerLocator::of(target)?),
        _ => {
            SshLocator::of(target)?;
            None
        }
    };

    platform(host, binding).await?;
    let channel = host.channel_for(binding).map_err(|err| err.to_string())?;
    let dest = channel.dest().clone();
    let helper = host.ensure_helper(binding).await?;
    helper_runs(&channel, &helper, SSH_TIMEOUT, &|line| {
        ssh_helper_cannot_run(&dest, line)
    })
    .await?;

    match docker {
        None => ssh_site(channel, helper, id, scratch).await,
        Some(locator) => {
            container_site(host, binding, &locator.image, dest, &helper, id, scratch).await
        }
    }
}

/// An ssh target's site: the login's channel, the helper uploaded there.
async fn ssh_site(
    channel: SshChannel,
    helper: String,
    id: &str,
    scratch: &Path,
) -> Result<InstallSite, String> {
    let place = channel.dest().to_string();
    let facts = facts_through(&channel, &helper, id, &place, scratch).await?;
    Ok(InstallSite {
        channel: Box::new(channel),
        helper,
        place,
        facts,
        container: None,
    })
}

/// An ssh_docker target's site: an install container from `image` on `dest`'s docker, the
/// helper uploaded to the machine (`helper`, relative to the login directory) bound in it.
async fn container_site(
    host: &SshHost,
    binding: &TargetBinding,
    image: &str,
    dest: SshDest,
    helper: &str,
    id: &str,
    scratch: &Path,
) -> Result<InstallSite, String> {
    let target = &binding.target;
    let identity = read_identity(host, binding).await?;
    let helper = if helper.starts_with('/') {
        helper.to_owned()
    } else {
        format!("{}/{helper}", identity.home.trim_end_matches('/'))
    };
    let place = format!("image {image} on {dest}");
    let cli = DockerCli::over_ssh(host.cli().clone(), dest.clone());
    users_are_the_logins(&cli, &dest).await?;
    let docker = DockerHost::new(
        cli,
        host.box_id(),
        host.server_id(),
        identity.user,
        PathBuf::from(helper),
    );
    let digest = image_id(docker.cli(), image).await?;
    let removal = Removal::new(docker.cli().clone(), install_container(binding));
    match in_container(
        &docker,
        binding,
        image,
        &digest,
        removal.name(),
        id,
        &place,
        scratch,
    )
    .await
    {
        Ok((channel, facts)) => Ok(InstallSite {
            channel: Box::new(channel),
            helper: HELPER_PATH.to_owned(),
            place,
            facts,
            container: Some(removal),
        }),
        Err(error) => {
            removal.remove().await;
            tracing::debug!(target = %target.name, %error, "the install site did not open");
            Err(error)
        }
    }
}

/// The install container started, its helper run, and its facts read and checked (P53, A11).
#[expect(
    clippy::too_many_arguments,
    reason = "one private step of container_site, every argument a value it already holds"
)]
async fn in_container(
    docker: &DockerHost,
    binding: &TargetBinding,
    image: &str,
    digest: &str,
    name: &str,
    id: &str,
    place: &str,
    scratch: &Path,
) -> Result<(DockerChannel, RootFacts), String> {
    let channel =
        start_helper_container(docker, binding.target.id, digest, name, ROLE_INSTALL).await?;
    helper_runs(&channel, HELPER_PATH, DOCKER_TIMEOUT, &|line| {
        helper_cannot_run(image, line)
    })
    .await?;
    let facts = facts_through(&channel, HELPER_PATH, id, place, scratch).await?;
    if !facts.root.starts_with(&facts.home) {
        return Err(target_install_root_not_kept(image, &facts.root));
    }
    Ok((channel, facts))
}

/// One install container's name (as [`probe_container`](crate::docker::probe::probe_container)
/// names a probe's): [`install_name`], `-`, and 12 random hex digits of its own, so two sites
/// on one target never remove each other's container.
fn install_container(binding: &TargetBinding) -> String {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    format!("{}-{}", install_name(binding.target.id), &nonce[..12])
}
