//! Docker targets (MOD-44): a run's clone lives in a container on this box, reached through the
//! docker CLI.
//!
//! - [`cli::DockerCli`] runs the `docker` client under the shared target-channel supervision and
//!   tells docker's own failures from a command's answer ([`cli::classify`]).
//! - [`channel::DockerChannel`] is the [`TargetChannel`](crate::target_channel::TargetChannel)
//!   into one container: every exec runs under a wrapper that lets a deadline kill the command's
//!   whole process group inside the container.
//! - [`container::DockerHost`] creates, starts, finds and removes a run's container and its
//!   volumes on this box, and with [`container::SessionMounts`] mounts the MCP relay and the run's
//!   directory into it for the run's sessions.
//! - [`launch::DockerLauncher`] carries a session's launch into a run's container as one
//!   `docker exec`, and stops it there.
//! - [`probe::probe_target`] probes a docker target from this box: this box's `htui` runs
//!   `child-probe` inside the target's image, and [`probe::record_probe`] writes what it found.
//! - `testkit` (feature `test-support`, Unix) is a fake docker CLI for tests without a daemon.
//!
//! Every name htui gives a container or a volume is derived ([`run_name`], [`home_volume`],
//! [`probe_name`], [`install_name`]), and every one carries the labels below, so nothing is stored
//! to find them again and a sweep never touches what another box, another server, or a person,
//! made.

use htui_core::model::{RunId, TargetId};

/// The tail every exec wrapper shares ([`channel::EXEC_WRAPPER`],
/// [`launch::SESSION_WRAPPER`], and the ssh channel's
/// [`SSH_EXEC_WRAPPER`](crate::ssh::channel::SSH_EXEC_WRAPPER)), once `$p` names the pid file and
/// `$@` is the command: the program's lookup (127 with `htui-exec: <prog>: not found`), the group
/// recorded, a kill that came first honoured (137, the command never runs: MOD-44 R1 A-L1), then
/// [`cli::STARTED`] on stderr (MOD-44 R1 A-H1), the command, and its exit passed through.
///
/// The arguments are literal shell (MOD-131 P5): the line that records the group in `$p`, and
/// what runs once the command ended, its status in `$s`, before the wrapper exits with it.
/// Docker's process is its group's leader, so `()` records `$$` and adds nothing at the end; the
/// ssh wrapper reads its group from `/proc` and says the command's exit on stderr, since a lost
/// shared connection makes the client exit 255 without a word.
macro_rules! wrapper_tail {
    () => {
        $crate::docker::wrapper_tail!(r#"echo $$ >"$p""#, "")
    };
    ($pid:literal, $end:literal) => {
        concat!(
            r#"command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
"#,
            $pid,
            r#"; if [ -e "$p.killed" ]; then rm -f "$p" "$p.killed"; exit 137; fi
echo 'htui-exec: started' >&2; "$@"; s=$?; rm -f "$p"; "#,
            $end,
            "exit $s"
        )
    };
}
pub(crate) use wrapper_tail;

pub mod channel;
pub mod cli;
pub mod container;
pub mod launch;
pub mod probe;
#[cfg(all(feature = "test-support", unix))]
pub mod testkit;

/// Where a run's volume is mounted, and every exec's working directory: a relative
/// `htui-runs/<run>/<repo>` resolves to `/htui/htui-runs/<run>/<repo>`.
pub const RUN_ROOT: &str = "/htui";

/// `HOME` inside a container: the target's home volume, where logins live.
pub const HOME_DIR: &str = "/home/htui";

/// Where this box's `htui` is bind-mounted, read-only, in a run or probe container.
pub const HELPER_PATH: &str = "/opt/htui/bin/htui";

/// The label naming the box that made a container or volume (its `BoxId`).
pub const LABEL_BOX: &str = "htui.box";
/// The label naming the server (store instance or Postgres database) that made a run container
/// or volume (MOD-44 R1 C-H1): a sweep only releases runs carrying its own store's server id.
pub const LABEL_SERVER: &str = "htui.server";
/// The label saying what a container or volume is for: [`ROLE_RUN`], [`ROLE_PROBE`],
/// [`ROLE_INSTALL`] or [`ROLE_HOME`].
pub const LABEL_ROLE: &str = "htui.role";
/// The label naming the run a run container or volume belongs to.
pub const LABEL_RUN: &str = "htui.run";
/// The label naming the target a container or volume belongs to.
pub const LABEL_TARGET: &str = "htui.target";
/// The label naming the socket on this box a run container's MCP relay mount is bound to
/// (MOD-44 P24): a container whose label differs is made again.
pub const LABEL_RELAY: &str = "htui.relay";
/// The label naming the helper a remote run container binds at [`HELPER_PATH`] (MOD-131 M3 A5):
/// a container whose label differs, made with another upload, is made again.
pub const LABEL_HELPER: &str = "htui.helper";

/// [`LABEL_ROLE`] of a run container and its volume.
pub const ROLE_RUN: &str = "run";
/// [`LABEL_ROLE`] of a probe container.
pub const ROLE_PROBE: &str = "probe";
/// [`LABEL_ROLE`] of an install container (MOD-131 M4 P57).
pub const ROLE_INSTALL: &str = "install";
/// [`LABEL_ROLE`] of a target's home volume.
pub const ROLE_HOME: &str = "home";

/// The run container's name, which is also its volume's: `htui-run-<run>`.
#[must_use]
pub fn run_name(run: RunId) -> String {
    format!("htui-run-{run}")
}

/// The target's home volume: `htui-home-<target>`.
#[must_use]
pub fn home_volume(target: TargetId) -> String {
    format!("htui-home-{target}")
}

/// The start of the target's probe container names, `htui-probe-<target>`: each probe adds a
/// suffix of its own ([`probe::probe_container`]).
#[must_use]
pub fn probe_name(target: TargetId) -> String {
    format!("htui-probe-{target}")
}

/// The start of the target's install container names, `htui-install-<target>` (MOD-131 M4 P57):
/// each install site adds a suffix of its own ([`crate::ssh::install::open`]).
#[must_use]
pub fn install_name(target: TargetId) -> String {
    format!("htui-install-{target}")
}

/// No usable docker CLI on this box; `detail` says what was tried.
#[must_use]
pub fn no_docker_cli(detail: &str) -> String {
    format!(
        "no usable docker CLI on this box ({detail}): htui drives containers through the docker \
         CLI, and podman alone is not driven"
    )
}

/// This process's own executable, which a run's container mounts as its helper, could not be
/// found; `detail` says why.
#[must_use]
pub fn no_helper(detail: &str) -> String {
    format!(
        "htui cannot find its own executable to mount in a run's container ({detail}): docker \
         targets need it"
    )
}

/// The docker daemon did not answer; `line` is docker's own (escaped) line.
#[must_use]
pub fn docker_unreachable(line: &str) -> String {
    format!("the docker daemon cannot be reached from this box: {line}")
}

/// `container` does not exist (any more).
#[must_use]
pub fn container_gone(container: &str) -> String {
    format!("container {container} does not exist: it was removed, or never created")
}

/// `container` exists but is not running (exited, created or paused).
#[must_use]
pub fn container_stopped(container: &str) -> String {
    format!("container {container} is not running")
}

/// `program` is not on the `PATH` inside `container`.
#[must_use]
pub fn program_not_found(program: &str, container: &str) -> String {
    format!("{program} is not installed in container {container} (not found on its PATH)")
}

/// `docker <verb>` failed; `line` is the first line docker said, escaped.
#[must_use]
pub fn docker_failed(verb: &str, line: &str) -> String {
    format!("docker {verb} failed: {line}")
}

/// `name` cannot be passed into a container as `-e NAME` (MOD-44 P21): it is empty, or holds a
/// `=` or a NUL. The name is escaped.
#[must_use]
pub fn env_name_refused(name: &str) -> String {
    format!(
        "the environment variable name \"{}\" cannot be passed into a container: a name is not \
         empty and holds no `=` or NUL",
        escape_controls(name)
    )
}

/// `name` is one the `docker` client on this box reads for its own configuration (`HOME` or a
/// `DOCKER_` name), so a launch's environment would reconfigure the client (which daemon,
/// context or credentials) rather than reach the container (MOD-44 R1 A-M3). The name is
/// escaped.
#[must_use]
pub fn env_name_reserved(name: &str) -> String {
    format!(
        "the environment variable {} cannot be passed into a container: the docker client on \
         this box reads it for its own configuration (HOME and every DOCKER_ name)",
        escape_controls(name)
    )
}

/// `dir`, a run's directory on this box that its container mounts, exists but is not private
/// (MOD-44 P24): it is not a directory of this user's with mode `0700`.
#[must_use]
pub fn run_dir_not_private(dir: &std::path::Path) -> String {
    format!(
        "the run directory {} is not private: htui needs it to be a directory of its own user \
         with mode 0700, since it holds a session's MCP config; remove it and run the step again",
        escape_controls(&dir.display().to_string())
    )
}

/// This build runs docker targets on Linux only (MOD-44 D3): a container's user is this box's
/// UID and GID, which only a Linux daemon maps onto the files of a volume.
#[must_use]
pub fn not_linux() -> String {
    "docker targets run on Linux only: htui runs a container as this box's UID and GID, which \
     only a Linux docker host maps onto a volume's files"
        .to_owned()
}

/// `target`'s locator names no image: it needs `{"image": "<reference>"}`.
#[must_use]
pub fn no_image(target: &str) -> String {
    format!("target {target} names no image: its locator needs {{\"image\": \"<reference>\"}}")
}

/// `target` has no image digest yet: it was never probed.
#[must_use]
pub fn never_probed(target: &str) -> String {
    format!("target {target} has never been probed: probe it so htui knows which image a run uses")
}

/// The image `target` was probed in (`image`, id `digest`) is no longer on this box.
#[must_use]
pub fn image_gone(target: &str, image: &str, digest: &str) -> String {
    format!(
        "the image target {target} was probed in ({image}, {digest}) is no longer on this box: \
         probe target {target} again"
    )
}

/// This box's `htui`, mounted in `image`, did not run there; `line` is its last (escaped) line.
/// A helper built against another libc than the image's fails this way.
#[must_use]
pub fn helper_cannot_run(image: &str, line: &str) -> String {
    format!(
        "this box's htui cannot run inside image {image}: {line}; the image needs a libc this \
         build runs on"
    )
}

/// The probe found no `git` in `image`, which every run's prepare needs.
#[must_use]
pub fn image_lacks_git(image: &str) -> String {
    format!("image {image} has no git on its PATH: a run prepares its clone with git")
}

/// What `htui child-probe` printed could not be read as its report; `why` says how.
#[must_use]
pub fn probe_output_unreadable(why: &str) -> String {
    format!("the probe inside the container answered no readable report: {why}")
}

/// `text` with every control character (C0, DEL, C1) and the two Unicode line separators
/// written as `\u{..}`, so docker's stderr can neither move a terminal's cursor nor start a line
/// of its own in a sentence a person reads. A copy of `htui_orch`'s `target::util::escape_controls`,
/// which this crate cannot depend on.
///
/// The shared sentence escaper of the crates that depend on this one (the `htui` helper among
/// them): any text a remote, a file or a peer wrote that goes into a sentence passes through it.
#[must_use]
pub fn escape_controls(text: &str) -> String {
    use std::fmt::Write as _;

    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            let _ = write!(escaped, "\\u{{{:x}}}", u32::from(c));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_derived_from_the_ids() {
        let run = RunId::from_uuid(uuid::Uuid::from_u128(1));
        let target = TargetId::from_uuid(uuid::Uuid::from_u128(2));
        assert_eq!(
            run_name(run),
            "htui-run-00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(
            home_volume(target),
            "htui-home-00000000-0000-0000-0000-000000000002"
        );
        assert_eq!(
            probe_name(target),
            "htui-probe-00000000-0000-0000-0000-000000000002"
        );
        assert_eq!(
            install_name(target),
            "htui-install-00000000-0000-0000-0000-000000000002"
        );
    }

    /// MOD-131 P5: the pid line and the end became parameters, and docker's wrappers kept every
    /// byte.
    #[test]
    fn dockers_wrappers_are_byte_identical_after_the_pid_line_moved() {
        let tail = r#"command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
echo $$ >"$p"; if [ -e "$p.killed" ]; then rm -f "$p" "$p.killed"; exit 137; fi
echo 'htui-exec: started' >&2; "$@"; s=$?; rm -f "$p"; exit $s"#;
        assert_eq!(
            channel::EXEC_WRAPPER,
            format!("t=$1; shift; p=/tmp/htui-exec-$t.pid\n{tail}")
        );
        assert!(launch::SESSION_WRAPPER.ends_with(&format!("p=/tmp/htui-exec-$t.pid\n{tail}")));
    }

    #[test]
    fn controls_are_escaped() {
        assert_eq!(
            escape_controls("a\x1b[2Jb\nc\u{2028}"),
            "a\\u{1b}[2Jb\\u{a}c\\u{2028}"
        );
    }
}
