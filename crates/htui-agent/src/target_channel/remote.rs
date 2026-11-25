//! What every remote channel's exec wrapper shares (MOD-131 M1, plan P6): the started line, the
//! kill script and its bound. The docker channel (MOD-44) and the ssh channel (MOD-131) both
//! run each command under a `sh -c` wrapper that records its process group in
//! `<dir>/htui-exec-<token>.pid` (docker's `/tmp` inside the container, ssh's a private directory
//! under the remote home) and says [`STARTED`] on stderr before the command runs.

use std::time::Duration;

use super::OUTPUT_TAIL;

/// The line every exec wrapper writes on stderr once the exec has started and just before the
/// command runs (MOD-44 R1 A-H1): before it, stderr is the transport's (docker's, ssh's, or the
/// wrapper's own `not found`); after it, the command's.
pub const STARTED: &str = "htui-exec: started";

/// Whether `stderr`, a wrapped exec's, says the command started: it holds [`STARTED`], or it is
/// a full tail (`OUTPUT_TAIL` bytes), whose front a command's own output pushed out.
pub(crate) fn started(stderr: &str) -> bool {
    stderr.len() >= OUTPUT_TAIL || stderr.lines().any(|line| line.trim_end() == STARTED)
}

/// `stderr`, a wrapped exec's, without its first [`STARTED`] line, and whether it held one.
#[must_use]
pub fn strip_started(stderr: &str) -> (bool, String) {
    let mut found = false;
    let kept = stderr
        .split_inclusive('\n')
        .filter(|line| {
            let marker = !found && line.trim_end() == STARTED;
            found |= marker;
            !marker
        })
        .collect();
    (found, kept)
}

/// The `sh -c` script of the kill exec: `$0` is `htui-kill`, `$1` the token, `$2` the directory
/// of the pid files, `/tmp` when absent or empty (docker's, inside its container; the ssh channel
/// passes its private [`SSH_PID_DIR`](crate::ssh::channel::SSH_PID_DIR)). It kills the group an
/// exec wrapper recorded in `<dir>/htui-exec-<token>.pid` and removes the pid file.
///
/// It acts only on a pid file that is a regular file of this user's (`-O`, not a symlink) naming
/// a group past 1 in digits alone: anything else (a file planted by another user, `1`, which
/// would be every process, `0`, a sign) is refused with exit 1 and a line on stderr, and kills
/// nothing.
///
/// With no pid (none yet, or one that vanished or is still empty: the M1 race) it leaves a
/// `.killed` mark the wrapper honours before it runs the command (MOD-44 R1 A-L1), reads once
/// more for a wrapper that recorded meanwhile, and otherwise answers 0: the command already
/// ended, or never starts.
///
/// A given `$2` is made (`mkdir -p`, mode 700) first, as the wrapper makes it: a kill that
/// reaches a remote before its first wrapper still leaves the mark.
pub const KILL_SCRIPT: &str = r#"p=/tmp/htui-exec-$1.pid; if [ -n "$2" ]; then mkdir -p "$2" && chmod 700 "$2" || exit 1; p=$2/htui-exec-$1.pid; fi
r() { if [ -L "$p" ] || { [ -e "$p" ] && [ ! -O "$p" ]; }; then printf 'htui-kill: %s is not a file of this user\n' "$p" >&2; exit 1; fi; g=$(cat "$p" 2>/dev/null); }
r; if [ -z "$g" ]; then : >"$p.killed"; r; [ -n "$g" ] || exit 0; fi
case $g in *[!0-9]* | 0*) g=0 ;; esac
[ "$g" -gt 1 ] || { printf 'htui-kill: %s names no process group\n' "$p" >&2; exit 1; }
kill -s KILL -- "-$g"; s=$?; rm -f "$p" "$p.killed"; exit $s"#;

/// How long the kill exec may take; past it the kill is abandoned with a warning. Removing a
/// docker run's container is that channel's backstop.
pub const KILL_TIMEOUT: Duration = Duration::from_secs(10);
