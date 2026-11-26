//! The probe of an `ssh_docker` target from this box (MOD-131 M3 P43): its remote machine
//! first, then its image on the docker there.
//!
//! [`probe_target`] runs two steps. The machine step is an ssh target's probe
//! ([`probe_machine`](super::probe::probe_machine)) of the machine under the target's container, with no agents: platform
//! (D3), quoting canary, the helper uploaded and run, the forwarding check (D4), and the
//! machine's tags and tools. The image step reads the login's identity, refuses a daemon that
//! maps container users to other ids, and runs MOD-44's probe
//! ([`probe_target_within`]) over the remote's docker CLI ([`DockerCli::over_ssh`]) with the
//! uploaded helper bound into the probe container. [`login_hints_for`] words how a person logs
//! an agent in inside the image on the remote (D2: printed, not run).
//!
//! The agent worker records both: the machine's report as its box probe, the image's with
//! [`record_probe`](crate::docker::probe::record_probe).

use std::path::{Path, PathBuf};

use htui_core::model::{Agent, AgentBox, BoxId, TargetId, target_not_bound};

use super::docker::{SshDockerLocator, read_identity};
use super::host::SshHost;
use super::probe::{login_command as ssh_login_command, machine_steps};
use super::{SshDest, SshLocator, ssh_docker_user_namespace};
use crate::docker::cli::DockerCli;
use crate::docker::container::{DOCKER_TIMEOUT, DockerHost};
use crate::docker::probe::{
    ChildProbe, LoginHint, PROBE_TIMEOUT, ProbeRequest, hints_for, probe_target_within,
};
use crate::docker::{HOME_DIR, docker_failed, escape_controls, home_volume};
use crate::shell::quote;

/// What `docker info` is asked (MOD-131 M3 P43): the daemon's security options, as JSON.
const INFO_FORMAT: &str = "{{json .SecurityOptions}}";

/// The security options of a daemon that maps container users to other ids.
const USER_NAMESPACES: [&str; 2] = ["name=rootless", "name=userns"];

/// A probe of an ssh_docker target that answered: each step's report.
#[derive(Debug, Clone, PartialEq)]
pub struct SshDockerProbe {
    /// The remote machine's, from the uploaded helper there: no image digest, no agent rows.
    pub machine: ChildProbe,
    /// The target's container's, from the helper inside the image, with the image's ID.
    pub container: ChildProbe,
}

/// Probes `req.binding`'s ssh_docker target from this box (MOD-131 M3 P43), its container box
/// bound and its machine's box `machine`, in order:
///
/// 1. the machine step: [`probe_machine`](super::probe::probe_machine) of `machine` with a request of no agents and no rows;
/// 2. the remote login's identity ([`read_identity`]);
/// 3. `docker info --format '{{json .SecurityOptions}}'` through the remote's docker CLI: a
///    rootless daemon or one with `userns-remap` is refused;
/// 4. the image step: MOD-44's [`probe_target_within`] over a [`DockerHost`] on the remote's
///    docker, running as the login's ids with the helper uploaded in step 1 bound: the image ID
///    (pulled there when absent), the home volume, the probe container, `--version` in the
///    image, `child-probe` of the target's container box, and the probe container removed on
///    every path.
///
/// # Errors
/// [`target_not_bound`] before any ssh call; then the sentence of the step that failed:
/// [`probe_machine`](super::probe::probe_machine)'s, [`read_identity`]'s, [`ssh_docker_user_namespace`], [`docker_failed`]
/// for an `info` that fails or does not answer a JSON array, and [`probe_target_within`]'s; a
/// remote with no docker CLI, or whose daemon is down, is the remote docker CLI's sentence.
pub async fn probe_target(
    host: &SshHost,
    req: &ProbeRequest<'_>,
    machine: BoxId,
) -> Result<SshDockerProbe, String> {
    let binding = req.binding;
    if binding.target.box_id.is_none() {
        return Err(target_not_bound(&binding.target.name));
    }
    let bare = ProbeRequest {
        agents: Vec::new(),
        existing: Vec::new(),
        ..req.clone()
    };
    let (machine_probe, helper) = machine_steps(host, &bare, machine).await?;
    let identity = read_identity(host, binding).await?;
    let dest = SshDest::from(SshLocator::of(&binding.target)?);
    let cli = DockerCli::over_ssh(host.cli().clone(), dest.clone());
    users_are_the_logins(&cli, &dest).await?;
    let helper = if helper.starts_with('/') {
        helper
    } else {
        format!("{}/{helper}", identity.home.trim_end_matches('/'))
    };
    let docker = DockerHost::new(
        cli,
        host.box_id(),
        host.server_id(),
        identity.user,
        PathBuf::from(helper),
    );
    let container = probe_target_within(&docker, req, PROBE_TIMEOUT).await?;
    Ok(SshDockerProbe {
        machine: machine_probe,
        container,
    })
}

/// Step 3: the remote daemon runs containers as the ids they are given. Also the install site's
/// check before its install container ([`super::install::open`], MOD-131 M4).
pub(crate) async fn users_are_the_logins(cli: &DockerCli, dest: &SshDest) -> Result<(), String> {
    let argv = ["info", "--format", INFO_FORMAT].map(str::to_owned);
    let out = cli
        .run("info", &argv, DOCKER_TIMEOUT)
        .await
        .map_err(|err| err.to_string())?;
    if !out.ok() {
        let line = out
            .stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(
                || match out.code {
                    Some(code) => format!("exit {code}"),
                    None => "ended by a signal".to_owned(),
                },
                escape_controls,
            );
        return Err(docker_failed("info", &line));
    }
    let options: Vec<String> = serde_json::from_str(out.stdout.trim()).map_err(|_| {
        docker_failed(
            "info",
            &format!(
                "it answered \"{}\", not a JSON array of its security options",
                escape_controls(out.stdout.trim())
            ),
        )
    })?;
    let mapped = options.iter().any(|option| {
        option
            .split(',')
            .any(|field| USER_NAMESPACES.contains(&field.trim()))
    });
    if mapped {
        Err(ssh_docker_user_namespace(dest))
    } else {
        Ok(())
    }
}

/// The command a person runs to log in to an agent inside `locator`'s image on its remote
/// (MOD-131 M3 P43): the ssh login of [`super::probe::login_command`], run by `program`, then a
/// throwaway container from the image reference as the login's own ids (the remote shell
/// expands them), with `target`'s home volume at [`HOME_DIR`], where logins persist:
/// `<program> -t [-p <port>] [-l <user>] -- <host> '<docker run …>'`.
#[must_use]
pub fn login_command(program: &Path, locator: &SshDockerLocator, target: TargetId) -> String {
    let inside = format!(
        "docker run --rm -it --user \"$(id -u):$(id -g)\" -e HOME={HOME_DIR} -v {}:{HOME_DIR} \
         --entrypoint sh {} -l",
        home_volume(target),
        quote(&locator.image)
    );
    format!(
        "{} {}",
        ssh_login_command(program, &locator.ssh),
        quote(&inside)
    )
}

/// One [`LoginHint`] per row of `rows` whose probe says `unauthenticated` and whose agent is in
/// `agents`, each with [`login_command`] for `locator` and `target`, run by `program`
/// (MOD-131 M3 P43). No agent's argv appears.
#[must_use]
pub fn login_hints_for(
    program: &Path,
    locator: &SshDockerLocator,
    target: TargetId,
    rows: &[AgentBox],
    agents: &[Agent],
) -> Vec<LoginHint> {
    hints_for(&login_command(program, locator, target), rows, agents)
}
