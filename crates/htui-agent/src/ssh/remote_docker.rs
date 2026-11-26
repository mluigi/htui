//! The remote machine's `docker` CLI, reached through the ssh channel (MOD-131 plan P35, P38).
//!
//! An ssh_docker target's docker calls are this box's `ssh` running the remote's `docker`: each
//! is `ssh … -- <host> <command string>` through the shared master, where the command string is
//! [`remote_docker_command`], the docker argv under [`REMOTE_DOCKER_WRAPPER`]. The wrapper says
//! when the remote login has no `docker`, and says docker's exit as the ssh wrapper does
//! ([`EXITED`](super::cli::EXITED)), so a lost link is told apart from docker's own 255. It says
//! [`DOCKER_RUNS`] just before `docker` runs, so what the login said on stderr before it (a login
//! rc's `stty: …`) is told apart from docker's own lines ([`docker_said`]).
//! [`classify_transport`] reads ssh's failures and the remote daemon's off an answer before
//! docker's own classification ([`crate::docker::cli::classify`]) sees it.

use super::cli::{classify_exec, exit_said, strip_exited};
use super::{
    SshDest, ssh_docker_daemon_unreachable, ssh_docker_no_cli, ssh_docker_permission_denied,
};
use crate::docker::cli::DAEMON_DOWN;
use crate::docker::escape_controls;
use crate::shell::quote;
use crate::target_channel::{ChannelError, ExecOutput, started};

/// The `sh -c` script every remote docker call runs under: `$0` is `htui-docker`, the rest
/// docker's arguments.
///
/// Without `docker` on the login's `PATH` it says `htui-exec: docker: not found` and exits 127;
/// otherwise it says [`DOCKER_RUNS`] on stderr, runs `docker "$@"` and says `htui-exec: exit
/// <status>` on stderr before it exits with the same status.
pub const REMOTE_DOCKER_WRAPPER: &str = r#"command -v docker >/dev/null 2>&1 || { printf 'htui-exec: docker: not found\n' >&2; printf 'htui-exec: exit 127\n' >&2; exit 127; }; printf 'htui-docker: run\n' >&2; docker "$@"; s=$?; printf 'htui-exec: exit %s\n' "$s" >&2; exit $s"#;

/// The line [`REMOTE_DOCKER_WRAPPER`] says on stderr just before `docker` runs (M3 review A-M1):
/// before it, stderr is the login's; after it, docker's.
pub const DOCKER_RUNS: &str = "htui-docker: run";

/// `stderr`, a remote docker call's, after its first [`DOCKER_RUNS`] line: what docker said,
/// without what the login said before it (a login rc that prints on stderr would otherwise put
/// its line where docker's classifiers read docker's first). All of `stderr` when the line is
/// not there: the wrapper never reached `docker`, or a full tail lost its front.
///
/// The marker ends its line: a login line left open (`printf x >&2`) shares it.
#[must_use]
pub fn docker_said(stderr: &str) -> &str {
    let mut at = 0;
    for line in stderr.split_inclusive('\n') {
        at += line.len();
        if line.trim_end().ends_with(DOCKER_RUNS) {
            return &stderr[at..];
        }
    }
    stderr
}

/// What [`REMOTE_DOCKER_WRAPPER`] says when the login has no `docker`.
const NO_DOCKER: &str = "htui-exec: docker: not found";

/// The command string of one remote docker call: `sh -c <REMOTE_DOCKER_WRAPPER> htui-docker
/// <arg>…`, every word quoted by [`quote`], for the remote login shell to parse.
#[must_use]
pub fn remote_docker_command(args: &[String]) -> String {
    let mut words = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        quote(REMOTE_DOCKER_WRAPPER),
        "htui-docker".to_owned(),
    ];
    words.extend(args.iter().map(|arg| quote(arg)));
    words.join(" ")
}

/// `out`, a remote docker call's answer, as docker's own answer: the transport's failure
/// ([`transport_failure`]) is the error; else `out` with only what docker said on stderr
/// ([`docker_said`]) and the wrapper's last [`EXITED`](super::cli::EXITED) line stripped, for
/// docker's own classification.
///
/// # Errors
/// What [`transport_failure`] answers.
pub fn classify_transport(mut out: ExecOutput, dest: &SshDest) -> Result<ExecOutput, ChannelError> {
    if let Some(err) = transport_failure(out.code, &out.stderr, dest) {
        return Err(err);
    }
    out.stderr = strip_exited(docker_said(&out.stderr));
    Ok(out)
}

/// The transport's failure in a remote docker call's exit, or `None` for docker's answer (plan
/// P38, A3). `stderr` is the raw one, the wrapper's lines in it. In order:
///
/// - an exit 255 that the last [`EXITED`](super::cli::EXITED) line does not say is ssh's own:
///   what [`classify_exec`] names (host key, login, forwarding,
///   unreachable, or the link lost when an exec inside had started), on what came after the
///   wrapper's [`DOCKER_RUNS`] line when it is there: ssh's own lines before the remote command
///   carry none, and neither the marker nor a login's line is ssh's to quote;
///
/// then, on a non-zero exit, on what docker said ([`docker_said`]: the login's lines before the
/// wrapper's [`DOCKER_RUNS`] dropped) with its `EXITED` line stripped and nothing started inside
/// a container ([`STARTED`](crate::target_channel::STARTED) absent), all
/// [`ChannelError::Unreachable`]:
///
/// - 127 with the wrapper's `htui-exec: docker: not found` last: [`ssh_docker_no_cli`];
/// - a first line that starts (after an optional `docker: `) as docker's daemon-down messages
///   do: [`ssh_docker_daemon_unreachable`] with it, escaped;
/// - a first line holding, ASCII case-insensitively, `permission denied while trying to connect
///   to the docker daemon` or `… the docker api`: [`ssh_docker_permission_denied`].
///
/// A `docker` missing **inside** a container reads as the remote's own: the wrappers share the
/// line. htui never runs `docker` in a run's container.
#[must_use]
pub fn transport_failure(code: Option<i32>, stderr: &str, dest: &SshDest) -> Option<ChannelError> {
    if code == Some(255) && exit_said(stderr) != Some("255") {
        return classify_exec(Some(255), docker_said(stderr), dest);
    }
    let code = code.filter(|code| *code != 0)?;
    let stderr = strip_exited(docker_said(stderr));
    if started(&stderr) {
        return None;
    }
    let mut said = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = said.clone().next()?;
    let last = said.next_back().unwrap_or(first);
    if code == 127 && last == NO_DOCKER {
        return Some(ChannelError::Unreachable(ssh_docker_no_cli(dest)));
    }
    let bare = first.strip_prefix("docker: ").unwrap_or(first);
    if DAEMON_DOWN.iter().any(|prefix| bare.starts_with(prefix)) {
        return Some(ChannelError::Unreachable(ssh_docker_daemon_unreachable(
            dest,
            &escape_controls(first),
        )));
    }
    let lower = first.to_ascii_lowercase();
    if [
        "permission denied while trying to connect to the docker daemon",
        "permission denied while trying to connect to the docker api",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
    {
        return Some(ChannelError::Unreachable(ssh_docker_permission_denied(
            dest,
        )));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{DOCKER_RUNS, classify_transport, docker_said, transport_failure};
    use crate::ssh::{
        SshDest, ssh_auth_refused, ssh_docker_daemon_unreachable, ssh_docker_no_cli,
        ssh_docker_permission_denied, ssh_link_lost, ssh_unreachable,
    };
    use crate::target_channel::{ChannelError, ExecOutput};

    fn dest() -> SshDest {
        SshDest {
            host: "h".to_owned(),
            user: Some("me".to_owned()),
            port: Some(2222),
        }
    }

    fn unreachable(code: i32, stderr: &str) -> String {
        match transport_failure(Some(code), stderr, &dest()) {
            Some(ChannelError::Unreachable(said)) => said,
            other => panic!("{code} {stderr:?}: expected Unreachable, got {other:?}"),
        }
    }

    #[test]
    fn ssh_s_own_255_is_its_m1_sentence() {
        assert_eq!(
            unreachable(255, "me@h: Permission denied (publickey).\n"),
            ssh_auth_refused(&dest())
        );
        assert_eq!(
            unreachable(
                255,
                "ssh: connect to host h port 2222: Connection refused\n"
            ),
            ssh_unreachable(
                &dest(),
                "ssh: connect to host h port 2222: Connection refused"
            )
        );
        // An exec inside had started, and no exit line came: the link went.
        assert_eq!(
            unreachable(255, "htui-exec: started\npartial\n"),
            ssh_link_lost(&dest())
        );
        // Without the inner marker, a dropped docker verb is the destination unreachable.
        assert!(
            unreachable(255, "").starts_with("me@h port 2222 cannot be reached over ssh"),
            "{}",
            unreachable(255, "")
        );
    }

    #[test]
    fn dockers_own_255_is_its_answer() {
        assert!(
            transport_failure(
                Some(255),
                "htui-exec: started\nsaid\nhtui-exec: exit 255\n",
                &dest()
            )
            .is_none()
        );
        assert!(transport_failure(Some(255), "boom\nhtui-exec: exit 255\n", &dest()).is_none());
    }

    #[test]
    fn the_remote_without_docker_or_a_daemon_is_its_sentence() {
        assert_eq!(
            unreachable(127, "htui-exec: docker: not found\nhtui-exec: exit 127\n"),
            ssh_docker_no_cli(&dest())
        );
        // After a login banner too.
        assert_eq!(
            unreachable(
                127,
                "Welcome\nhtui-exec: docker: not found\nhtui-exec: exit 127\n"
            ),
            ssh_docker_no_cli(&dest())
        );
        assert_eq!(
            unreachable(
                1,
                "docker: Cannot connect to the Docker daemon at unix:///x.sock.\nhtui-exec: exit 1\n"
            ),
            ssh_docker_daemon_unreachable(
                &dest(),
                "docker: Cannot connect to the Docker daemon at unix:///x.sock."
            )
        );
        assert_eq!(
            unreachable(
                1,
                "PERMISSION DENIED while trying to connect to the Docker daemon socket at x\nhtui-exec: exit 1\n"
            ),
            ssh_docker_permission_denied(&dest())
        );
        assert_eq!(
            unreachable(
                1,
                "permission denied while trying to connect to the docker API at unix:///x\nhtui-exec: exit 1\n"
            ),
            ssh_docker_permission_denied(&dest())
        );
    }

    #[test]
    fn the_logins_lines_before_the_marker_are_not_dockers() {
        assert_eq!(docker_said("said\n"), "said\n");
        assert_eq!(
            docker_said("stty: no tty\nhtui-docker: run\nError: x\n"),
            "Error: x\n"
        );
        assert_eq!(docker_said("open htui-docker: run\n"), "");
        // Only the first marker is the wrapper's: a later one is what docker ran said.
        assert_eq!(
            docker_said(&format!(
                "{DOCKER_RUNS}\nhtui-exec: started\n{DOCKER_RUNS}\n"
            )),
            format!("htui-exec: started\n{DOCKER_RUNS}\n")
        );
        let login = "stty: standard input: Inappropriate ioctl for device\nhtui-docker: run\n";
        assert_eq!(
            unreachable(
                1,
                &format!(
                    "{login}Cannot connect to the Docker daemon at unix:///x.sock.\nhtui-exec: exit 1\n"
                )
            ),
            ssh_docker_daemon_unreachable(
                &dest(),
                "Cannot connect to the Docker daemon at unix:///x.sock."
            )
        );
        assert_eq!(
            unreachable(
                1,
                &format!(
                    "{login}permission denied while trying to connect to the docker API at x\nhtui-exec: exit 1\n"
                )
            ),
            ssh_docker_permission_denied(&dest())
        );
        // Without the marker, the wrapper never ran docker: its own 127 still reads.
        assert_eq!(
            unreachable(
                127,
                "stty: no tty\nhtui-exec: docker: not found\nhtui-exec: exit 127\n"
            ),
            ssh_docker_no_cli(&dest())
        );
        let out = classify_transport(
            ExecOutput {
                code: Some(1),
                stdout: String::new(),
                stderr: format!("{login}Error: No such container: x\nhtui-exec: exit 1\n"),
                stdout_bytes: 0,
            },
            &dest(),
        )
        .expect("docker's answer");
        assert_eq!(out.stderr, "Error: No such container: x\n");
    }

    #[test]
    fn a_started_exec_or_another_line_passes_through_stripped() {
        for stderr in [
            "htui-exec: started\nCannot connect to the Docker daemon\nhtui-exec: exit 1\n",
            "htui-exec: started\nhtui-exec: docker: not found\nhtui-exec: exit 127\n",
            "Error response from daemon: No such container: x\nhtui-exec: exit 1\n",
            "sh: 1: frobnicate: not found\nhtui-exec: exit 127\n",
        ] {
            assert!(
                transport_failure(Some(1), stderr, &dest()).is_none(),
                "{stderr:?}"
            );
            assert!(
                transport_failure(Some(127), stderr, &dest()).is_none(),
                "{stderr:?}"
            );
        }
        // A zero exit is docker's, whatever it says.
        assert!(
            transport_failure(Some(0), "Cannot connect to the Docker daemon\n", &dest()).is_none()
        );
        let out = classify_transport(
            ExecOutput {
                code: Some(1),
                stdout: String::new(),
                stderr: "Error: No such container: x\nhtui-exec: exit 1\n".to_owned(),
                stdout_bytes: 0,
            },
            &dest(),
        )
        .expect("docker's answer");
        assert_eq!(out.stderr, "Error: No such container: x\n");
    }
}
