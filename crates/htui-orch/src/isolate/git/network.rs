//! The `network` topic of `git`.

use super::*;

/// MOD-133 D8 (PRD Q2), F2 L4: the `GIT_SSH_COMMAND` both network verbs run under, `None` for
/// none. Git ranks `GIT_SSH_COMMAND` over `core.sshCommand` over `GIT_SSH` over `ssh`
/// (`connect.c`), and setting `GIT_SSH_COMMAND` would replace the other two, so the command is
/// git's own choice with [`SSH_OPTIONS`] appended: the inherited `GIT_SSH_COMMAND`, else
/// `core.sshCommand`, else `ssh`. A `GIT_SSH` with neither above it is left to git and no command
/// is set: plink takes no `-o`. An ssh remote then authenticates with the box's own agent and
/// keys and fails rather than prompting; `GIT_TERMINAL_PROMPT=0` does the same for https.
///
/// ssh keeps the **first** value it is given for an option, so a command that already carries
/// `-o BatchMode=no` (or its own `ConnectTimeout`) keeps it: the box's owner asked for it.
#[must_use]
pub fn ssh_command(sources: SshSources<'_>) -> Option<String> {
    let set = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_owned)
    };
    let base = match (set(sources.inherited), set(sources.configured)) {
        (Some(command), _) | (None, Some(command)) => command,
        (None, None) if set(sources.git_ssh).is_some() => return None,
        (None, None) => "ssh".to_owned(),
    };
    Some(format!("{base} {SSH_OPTIONS}"))
}

/// MOD-133 F2 M1: the environment of a network verb: [`NETWORK_ENV`], and `GIT_SSH_COMMAND` when
/// [`ssh_command`] answered one.
#[must_use]
pub fn network_env(ssh: Option<&str>) -> Vec<(&'static str, &str)> {
    let mut env = NETWORK_ENV.to_vec();
    if let Some(ssh) = ssh {
        env.push(("GIT_SSH_COMMAND", ssh));
    }
    env
}

/// This process's environment variable `key`, when it is valid UTF-8.
pub(super) fn inherited_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// MOD-133 D8: `git push`'s argv: `push --porcelain -- <remote> <tip>:refs/heads/<target>`.
/// **Never** `--force` and never a `+` refspec: a remote that moved refuses the push, and landing
/// reads that as `non_fast_forward`. `--` keeps a remote spelled like an option a remote.
#[must_use]
pub fn push_args(remote: &str, tip: &str, target: &str) -> Vec<String> {
    vec![
        "push".to_owned(),
        "--porcelain".to_owned(),
        "--".to_owned(),
        remote.to_owned(),
        format!("{tip}:refs/heads/{target}"),
    ]
}

/// MOD-116 M3 D8: `git clone`'s argv: `-c protocol.ext.allow=never clone --quiet -- <url>
/// <dest>`. The `ext::` transport runs a command, so it is refused whatever the configuration
/// says; `--` keeps a URL spelled like an option a URL.
#[must_use]
pub fn clone_args(url: &str, dest: &Path) -> Vec<OsString> {
    vec![
        "-c".into(),
        "protocol.ext.allow=never".into(),
        "clone".into(),
        "--quiet".into(),
        "--".into(),
        url.into(),
        dest.as_os_str().to_owned(),
    ]
}

/// MOD-116 M3 D8: `git init`'s argv for a new repository whose unborn `HEAD` names `branch`.
#[must_use]
pub fn init_args(branch: &str) -> Vec<OsString> {
    vec![
        "init".into(),
        "--quiet".into(),
        format!("--initial-branch={branch}").into(),
    ]
}

/// MOD-116 M3 D8: the argv of a new repository's one empty commit. `core.hooksPath=/dev/null`
/// runs no hook at all (`--no-verify` alone still runs `prepare-commit-msg` and `post-commit`
/// from a global hooks path or a template), and `commit.gpgsign=false` never asks to sign.
#[must_use]
pub fn commit_args() -> Vec<OsString> {
    [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "--no-verify",
        "--quiet",
        "-m",
        "Initial commit",
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

/// What one [`Cli::push`] answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// Exit 0: the remote's target branch is at the pushed tip.
    Done,
    /// A `[rejected]` line for `non-fast-forward` or `fetch first`: the remote moved.
    NonFastForward,
    /// Any other non-zero exit, with the line a human should read (not yet redacted).
    Failed(String),
    /// MOD-133 F2 L1: the remote could not be reached (`transport_failure`): retried, never a
    /// refusal. The line a human should read (not yet redacted).
    Unreachable(String),
}

/// The line of a failed network verb a human should read (F2 L2: a server's own reason first):
/// the reason of its first porcelain `!` line (`[remote rejected] (<reason>)`), else its first
/// `remote: error:` line, else its first `fatal:` line, else its first `error:` line, else
/// [`Exited::message`]'s, else the exit status.
pub(super) fn network_failure(exited: &Exited) -> String {
    let lines = || exited.stderr.lines().map(str::trim_end);
    let rejected = exited.stdout.lines().find_map(|line| {
        let mut fields = line.trim_end().splitn(3, '\t');
        (fields.next() == Some("!"))
            .then(|| fields.nth(1))
            .flatten()
            .filter(|summary| !summary.is_empty())
    });
    rejected
        .or_else(|| lines().find(|line| line.starts_with("remote: error:")))
        .or_else(|| lines().find(|line| line.starts_with("fatal:")))
        .or_else(|| lines().find(|line| line.starts_with("error:")))
        .or_else(|| exited.message())
        .map_or_else(
            || match exited.code {
                Some(code) => format!("exit status {code} with no stderr"),
                None => "killed by signal".to_owned(),
            },
            str::to_owned,
        )
}

/// MOD-133 F2 L1: the markers of a `fatal:` line that could not reach the remote at all.
pub(super) const TRANSPORT_MARKERS: [&str; 6] = [
    "Could not resolve host",
    "Connection refused",
    "Connection timed out",
    "Operation timed out",
    "Failed to connect to",
    "Couldn't connect to server",
];

/// MOD-133 F2 L1: the markers of an authentication failure (or an ssh refusal that will not fix
/// itself, such as an unknown host key), which stays a refusal.
pub(super) const AUTH_MARKERS: [&str; 8] = [
    "Permission denied",
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "Access denied",
    "Too many authentication failures",
    "No supported authentication methods",
    "Host key verification failed",
];

/// MOD-133 F2 L1: whether a failed network verb's stderr says the remote could not be reached (a
/// DNS failure, a refused or timed-out connection, an HTTP 5xx), so landing retries it rather than
/// refusing for good. A `fatal:` line with a [`TRANSPORT_MARKERS`] marker or `The requested URL
/// returned error: 5NN` is one; so is git's bare `Could not read from remote repository` (what
/// ssh's own connect failure leaves) when nothing before it is the remote's answer: no `remote:`
/// or `ERROR:` line, no `does not appear to be a git repository`. An authentication failure
/// ([`AUTH_MARKERS`], HTTP 401 or 403) never is.
pub(super) fn transport_failure(stderr: &str) -> bool {
    let lines: Vec<&str> = stderr.lines().map(str::trim).collect();
    let auth = lines.iter().any(|line| {
        AUTH_MARKERS.iter().any(|marker| line.contains(marker))
            || line.contains("The requested URL returned error: 401")
            || line.contains("The requested URL returned error: 403")
    });
    if auth {
        return false;
    }
    let fatal = |line: &str| line.starts_with("fatal:");
    let server_error = |line: &str| {
        line.split("The requested URL returned error: ")
            .nth(1)
            .is_some_and(|code| code.starts_with('5'))
    };
    if lines.iter().any(|line| {
        fatal(line)
            && (TRANSPORT_MARKERS.iter().any(|marker| line.contains(marker)) || server_error(line))
    }) {
        return true;
    }
    let Some(unread) = lines
        .iter()
        .position(|line| fatal(line) && line.contains("Could not read from remote repository"))
    else {
        return false;
    };
    !lines[..unread].iter().any(|line| {
        line.starts_with("remote:")
            || line.starts_with("ERROR:")
            || line.contains("does not appear to be a git repository")
    })
}

/// Whether a `git push` exit carries a rejection for a moved remote: `[rejected]` with
/// `non-fast-forward` or `fetch first`, in the porcelain stdout or in stderr.
pub(super) fn rejected_as_moved(exited: &Exited) -> bool {
    exited
        .stdout
        .lines()
        .chain(exited.stderr.lines())
        .any(|line| {
            line.contains("[rejected]")
                && (line.contains("non-fast-forward") || line.contains("fetch first"))
        })
}

/// The hash `git ls-remote` printed for exactly `reference`, if any.
pub(super) fn parse_ls_remote(stdout: &str, reference: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let (hash, name) = line.split_once('\t')?;
        (name.trim_end() == reference).then(|| hash.trim().to_owned())
    })
}
