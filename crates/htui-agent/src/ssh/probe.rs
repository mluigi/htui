//! The probe of an ssh target from this box (MOD-131 plan P8, P11). The docker twin is
//! [`crate::docker::probe`], whose request, answer, login hint and
//! [`record_probe`](crate::docker::probe::record_probe) serve both kinds.
//!
//! [`platform`] asks the remote what it is (`uname`) and refuses one this build cannot run on
//! (D3); the agent worker asks it before binding the remote box. [`probe_target`] checks the
//! platform again, that the login shell reads POSIX quoting, that the uploaded helper runs, and
//! that the remote's sshd forwards a socket (D4), then runs `htui child-probe` there and reads
//! its [`ChildProbeReport`](crate::box_probe::child::ChildProbeReport). [`login_hints_for`]
//! words how a person logs an agent in on the remote (D2: printed, not run).

use std::path::Path;

use htui_core::model::{Agent, AgentBox, BoxId, TargetBinding, target_not_bound};

use super::channel::SshChannel;
use super::host::{SSH_TIMEOUT, SshHost};
use super::{
    SshLocator, escape_controls, login_shell_not_posix, remote_platform_mismatch, ssh_failed,
    ssh_helper_cannot_run, ssh_not_linux, ssh_probe_output_unreadable,
};
use crate::box_probe::child::check_report;
use crate::docker::probe::{
    ChildProbe, LoginHint, PROBE_TIMEOUT, ProbeRequest, child_probe, helper_runs, hints_for,
    last_line,
};
use crate::shell::quote;
use crate::target_channel::{ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};

/// The quoting canary of plan P8 step 2: a POSIX login shell hands it to `printf` unchanged.
/// `\\` and `\'` catch fish, whose single quotes read them as escapes.
pub const CANARY: &str = r#"a'b "c" $d `e` \f \\ \'"#;

/// Prints the remote's kernel name, machine and node name, one per line.
const UNAME_SCRIPT: &str = "uname -s && uname -m && uname -n";

/// Exits 0 when the forwarded socket `$1` is there, removing it either way (plan P8 step 5).
const FORWARD_SCRIPT: &str = r#"test -S "$1"; s=$?; rm -f "$1"; exit $s"#;

/// What a remote machine is, as its `uname` answers (plan P8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePlatform {
    /// `uname -s`: `Linux` on a remote this build drives.
    pub os: String,
    /// `uname -m`, with `arm64` read as `aarch64`, as [`std::env::consts::ARCH`] names it.
    pub arch: String,
    /// `uname -n`: the remote box's hostname.
    pub hostname: String,
}

/// `binding`'s remote as its `uname -s`, `uname -m` and `uname -n` answer, in one exec, refused
/// unless it is Linux on this box's architecture (D3).
///
/// # Errors
/// The channel's sentence; [`ssh_failed`] when `uname` fails or answers fewer than three lines;
/// [`remote_platform_mismatch`] for another OS or architecture.
pub async fn platform(host: &SshHost, binding: &TargetBinding) -> Result<RemotePlatform, String> {
    let channel = host.channel_for(binding).map_err(|err| err.to_string())?;
    let out = call(&channel, "uname", &["sh", "-c", UNAME_SCRIPT]).await?;
    if !out.ok() {
        return Err(ssh_failed(channel.dest(), "uname", &last_line(&out)));
    }
    let mut lines = out.stdout.lines().map(str::trim);
    let (Some(os), Some(arch), Some(hostname)) = (lines.next(), lines.next(), lines.next()) else {
        return Err(ssh_failed(
            channel.dest(),
            "uname",
            &format!(
                "it answered \"{}\", not three lines",
                escape_controls(out.stdout.trim())
            ),
        ));
    };
    let here = std::env::consts::ARCH;
    let remote = RemotePlatform {
        os: os.to_owned(),
        arch: arch_name(arch).to_owned(),
        hostname: hostname.to_owned(),
    };
    if remote.os != "Linux" || remote.arch != here {
        return Err(remote_platform_mismatch(
            &binding.target.name,
            &format!("{os} {arch}"),
            &format!("Linux {here}"),
        ));
    }
    Ok(remote)
}

/// `uname -m`'s name in [`std::env::consts::ARCH`]'s words: `arm64` (macOS and some BSDs) is
/// `aarch64`.
fn arch_name(machine: &str) -> &str {
    match machine {
        "arm64" => "aarch64",
        other => other,
    }
}

/// Probes `req.binding`'s ssh target from this box (plan P8), in order:
///
/// 1. [`platform`] again, a cheap re-check;
/// 2. the quoting canary: `printf %s <canary>` must answer the canary byte for byte;
/// 3. the helper on the remote ([`SshHost::ensure_helper`]), uploaded when it is not there;
/// 4. `<helper> --version`, which shows a helper that cannot run there (another libc);
/// 5. the forwarding check (D4): one exec carrying a forward of a fresh `/tmp/htui-fwd-<token>.sock`
///    on the remote to a listening socket in a private directory under `req.scratch`, which
///    tests the socket is there; the directory is removed after, on every path;
/// 6. `<helper> child-probe` under [`PROBE_TIMEOUT`], its input from a scratch file and its
///    report to another;
/// 7. the report's protocol, OS, box and `git`, refused as a docker probe's are.
///
/// It is [`probe_machine`] of the target's own box. The answer carries no image digest.
///
/// # Errors
/// [`target_not_bound`] before any ssh call; then [`probe_machine`]'s.
pub async fn probe_target(host: &SshHost, req: &ProbeRequest<'_>) -> Result<ChildProbe, String> {
    let binding = req.binding;
    let child = binding
        .target
        .box_id
        .ok_or_else(|| target_not_bound(&binding.target.name))?;
    probe_machine(host, req, child).await
}

/// The steps of [`probe_target`] for the remote machine of `req.binding`'s target, whose box is
/// `machine` (MOD-131 M3 P43): an ssh target's own box, or the machine under an ssh_docker
/// target's container. The child probes `machine`, and its report must name it. The answer
/// carries no image digest.
///
/// # Errors
/// The sentence of the step that failed: [`remote_platform_mismatch`],
/// [`login_shell_not_posix`], the upload's, [`ssh_helper_cannot_run`],
/// [`ssh_forwarding_refused`](super::ssh_forwarding_refused), [`ssh_probe_output_unreadable`],
/// [`ssh_not_linux`] for a report of another OS,
/// [`lacks_git`](crate::box_probe::child::lacks_git), and the channel's own.
pub async fn probe_machine(
    host: &SshHost,
    req: &ProbeRequest<'_>,
    machine: BoxId,
) -> Result<ChildProbe, String> {
    machine_steps(host, req, machine)
        .await
        .map(|(probe, _helper)| probe)
}

/// [`probe_machine`], also answering the helper's path on the remote, relative to the login
/// directory, as [`SshHost::ensure_helper`] answers it.
pub(crate) async fn machine_steps(
    host: &SshHost,
    req: &ProbeRequest<'_>,
    child: BoxId,
) -> Result<(ChildProbe, String), String> {
    let binding = req.binding;
    platform(host, binding).await?;
    let channel = host.channel_for(binding).map_err(|err| err.to_string())?;
    let dest = channel.dest().clone();
    canary(&channel).await?;
    let helper = host.ensure_helper(binding).await?;
    helper_runs(&channel, &helper, SSH_TIMEOUT, &|line| {
        ssh_helper_cannot_run(&dest, line)
    })
    .await?;
    forwarding_works(&channel, &req.scratch).await?;
    let unreadable = |why: &str| ssh_probe_output_unreadable(&dest, why);
    let report = child_probe(&channel, &helper, req, child, PROBE_TIMEOUT, &unreadable).await?;
    check_report(
        &report,
        child,
        &dest.to_string(),
        &ssh_not_linux(),
        &unreadable,
    )?;
    Ok((
        ChildProbe {
            image_digest: None,
            report,
        },
        helper,
    ))
}

/// Step 2: `printf %s <CANARY>` through the login shell, which must answer it unchanged.
async fn canary(channel: &SshChannel) -> Result<(), String> {
    let out = call(channel, "quoting canary", &["printf", "%s", CANARY]).await?;
    if out.ok() && out.stdout == CANARY {
        Ok(())
    } else {
        Err(login_shell_not_posix(channel.dest()))
    }
}

/// Step 5 (D4): whether `channel`'s remote forwards a socket to this box. A refused forward is
/// the channel's [`ssh_forwarding_refused`](super::ssh_forwarding_refused); a forward that
/// was not there when the command looked is too.
#[cfg(unix)]
async fn forwarding_works(channel: &SshChannel, scratch: &Path) -> Result<(), String> {
    let refused = || super::ssh_forwarding_refused(channel.dest());
    let local_error = |err: std::io::Error| {
        format!(
            "the forwarding check's directory under {} on this box: {err}",
            escape_controls(&scratch.display().to_string())
        )
    };
    std::fs::create_dir_all(scratch).map_err(local_error)?;
    let dir = LocalDir(crate::private_dir::create_in(scratch, "htui-fwd").map_err(local_error)?);
    let local = dir.0.join("l.sock");
    let listener = std::os::unix::net::UnixListener::bind(&local).map_err(local_error)?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let remote = format!("/tmp/htui-fwd-{token}.sock");
    let forwarding = channel.clone().with_forward(remote.clone(), local);
    let answer = call(
        &forwarding,
        "forwarding check",
        &["sh", "-c", FORWARD_SCRIPT, "htui-fwd", &remote],
    )
    .await;
    drop(listener);
    drop(dir);
    if answer?.ok() { Ok(()) } else { Err(refused()) }
}

/// Off Unix there is no socket to forward to, and no ssh target is driven (D3).
#[cfg(not(unix))]
async fn forwarding_works(_channel: &SshChannel, _scratch: &Path) -> Result<(), String> {
    Err(ssh_not_linux())
}

/// A directory on this box removed, with what it holds, when dropped.
#[cfg(unix)]
struct LocalDir(std::path::PathBuf);

#[cfg(unix)]
impl Drop for LocalDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The command a person runs to log in on `locator`'s remote (P11):
/// `<program> -t [-p <port>] [-l <user>] -- <host>`, each word quoted by [`quote`]. After it,
/// they log the agent in there as its vendor documents.
#[must_use]
pub fn login_command(program: &Path, locator: &SshLocator) -> String {
    let mut words = vec![quote(&program.display().to_string()), "-t".to_owned()];
    if let Some(port) = locator.port {
        words.extend(["-p".to_owned(), port.to_string()]);
    }
    if let Some(user) = &locator.user {
        words.extend(["-l".to_owned(), quote(user)]);
    }
    words.extend(["--".to_owned(), quote(&locator.host)]);
    words.join(" ")
}

/// One [`LoginHint`] per row of `rows` whose probe says `unauthenticated` and whose agent is in
/// `agents`, each with [`login_command`] for `locator`, run by `program` (P11). No agent's argv
/// appears: the person logs in as the agent's vendor documents.
#[must_use]
pub fn login_hints_for(
    program: &Path,
    locator: &SshLocator,
    rows: &[AgentBox],
    agents: &[Agent],
) -> Vec<LoginHint> {
    hints_for(&login_command(program, locator), rows, agents)
}

/// `argv` through `channel` under [`SSH_TIMEOUT`], no stdin, the stdout tail kept; its failure
/// as a sentence.
async fn call(
    channel: &SshChannel,
    verb: &'static str,
    argv: &[&str],
) -> Result<ExecOutput, String> {
    let spec = ExecSpec {
        verb,
        argv: argv.iter().map(|word| (*word).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SSH_TIMEOUT,
    };
    channel.exec(&spec).await.map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm64_reads_as_aarch64() {
        assert_eq!(arch_name("arm64"), "aarch64");
        assert_eq!(arch_name("aarch64"), "aarch64");
        assert_eq!(arch_name("x86_64"), "x86_64");
    }
}
