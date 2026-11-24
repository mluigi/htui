//! A fake ssh CLI for tests without an sshd (MOD-131 plan P13).
//!
//! [`FAKE_SSH`] is a POSIX `sh` script that keeps its state in the directory it lives in:
//!
//! - `calls.log`: every call's arguments, `\x1f` between them and `\x1e` after the last, as the
//!   fake docker CLI's;
//! - `hosts/<host>/home`: the remote `$HOME`, where every command starts; `hosts/<host>/tmp`:
//!   its `TMPDIR`, where what a command string names under `/tmp/htui-` lands (the wrappers'
//!   pid files, the probe's forwarded socket), so each host keeps its own; `hosts/<host>/bin`: first on its `PATH` (the
//!   `uname` shim of [`FakeSsh::platform`]);
//! - `fail/<host>`: a one-shot failure, its exit code on the first line and its stderr after;
//! - `unreachable/<host>`: every call exits 255 with `ssh: connect to host <h> port <p>:
//!   Connection refused`;
//! - `noforward/<host>`: a call with a `-R` exits 255 with `Error: remote port forwarding failed
//!   for listen path <remote>`;
//! - `lose/<host>`: a one-shot lost link on a shared connection: the command runs, and once it
//!   wrote to stdout the call says what it has so far and exits 255 without a word of its own,
//!   leaving the command running.
//!
//! It parses the options [`SshCli`](super::cli::SshCli) gives (`-p`, `-l`, each `-R`, the `-o`
//! pairs), then `--`, the host and the command string, which it runs as
//! `cd <home> && HOME=<home> TMPDIR=<tmp> PATH="<bin>:$PATH" setsid -w sh -c "$cmd"`: a session
//! and group of its own, as sshd gives a remote command, so killing the local client leaves it
//! running. Each `-R <remote>:<local>` is a symlink `<remote>` (relative to the home; `/tmp/…` in
//! the host's `tmp`) to `<local>` while the command runs: `test -S` follows it, and a client
//! connects through it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::shell::quote;

// The same source as docker's testkit includes: one helper, no library API (TOOL-16).
#[allow(clippy::duplicate_mod)]
#[path = "../../../../tests/rust/write_executable.rs"]
mod write_executable;

/// The fake ssh CLI: a POSIX `sh` script, written by [`FakeSsh::new`].
pub const FAKE_SSH: &str = r#"#!/bin/sh
# htui's fake ssh CLI (htui_agent::ssh::testkit): its state lives beside it.
root=$(cd "$(dirname "$0")" && pwd -P) || exit 255
US=$(printf '\037')
RS=$(printf '\036')
NL='
'
# The fixed prefix of htui's files under the remote's /tmp: the wrappers' pid files
# (/tmp/htui-exec-...) and the probe's forwarded socket (/tmp/htui-fwd-...).
TMPS=/tmp/htui-

rec=
first=1
for a do
  if [ "$first" = 1 ]; then rec=$a; first=0; else rec=$rec$US$a; fi
done
printf '%s%s' "$rec" "$RS" >>"$root/calls.log"

port=; user=; fwds=; opts=
while [ $# -gt 0 ]; do
  case $1 in
    --) shift; break ;;
    -p) port=$2; shift 2 ;;
    -l) user=$2; shift 2 ;;
    -R) fwds=$fwds$2$NL; shift 2 ;;
    -o) opts=$opts$2$NL; shift 2 ;;
    -F|-i|-L|-D|-J|-E|-b|-c|-m|-O|-S|-W|-w|-B|-e|-I|-Q) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
[ $# -ge 1 ] || { echo 'usage: ssh [options] destination [command]' >&2; exit 255; }
host=$1
shift
cmd=$*
base=$root/hosts/$host
mkdir -p "$base/home" "$base/tmp" "$base/bin" || exit 255

f="$root/fail/$host"
if [ -f "$f" ] && mv "$f" "$f.$$" 2>/dev/null; then
  code=$(sed -n 1p "$f.$$")
  sed 1d "$f.$$" >&2
  rm -f "$f.$$"
  exit "$code"
fi
if [ -f "$root/unreachable/$host" ]; then
  printf 'ssh: connect to host %s port %s: Connection refused\n' "$host" "${port:-22}" >&2
  exit 255
fi
if [ -n "$fwds" ] && [ -f "$root/noforward/$host" ]; then
  r=$(printf '%s' "$fwds" | sed -n 1p)
  printf 'Error: remote port forwarding failed for listen path %s\n' "${r%%:*}" >&2
  exit 255
fi
[ -n "$cmd" ] || { echo 'fake ssh: a call names no command' >&2; exit 255; }
lose=
l="$root/lose/$host"
if [ -f "$l" ] && mv "$l" "$l.$$" 2>/dev/null; then
  rm -f "$l.$$"
  lose=$root/lose/.$$
fi
cmd=$(printf '%s\n' "$cmd" | sed "s|$TMPS|$base/tmp/htui-|g")
cd "$base/home" || exit 255

# remote P: where the remote path P of a forward is on this box.
remote() {
  case $1 in
    /tmp/*) printf '%s/tmp/%s' "$base" "${1#/tmp/}" ;;
    *) printf '%s' "$1" ;;
  esac
}
printf '%s' "$fwds" | while IFS= read -r fw; do
  [ -n "$fw" ] || continue
  r=$(remote "${fw%%:*}")
  rm -f "$r"
  ln -s "${fw#*:}" "$r"
done

if [ -n "$lose" ]; then
  # The link goes once the command said something: what came so far, then 255 and no word,
  # as a client sharing a master connection does. The command runs on.
  HOME=$base/home TMPDIR=$base/tmp PATH="$base/bin:$PATH" \
    setsid sh -c "$cmd" >"$lose.out" 2>"$lose.err" </dev/null &
  n=0
  while [ ! -s "$lose.out" ] && [ "$n" -lt 400 ]; do sleep 0.05; n=$((n + 1)); done
  cat "$lose.out"
  cat "$lose.err" >&2
  rm -f "$lose.out" "$lose.err"
  s=255
else
  HOME=$base/home TMPDIR=$base/tmp PATH="$base/bin:$PATH" setsid -w sh -c "$cmd"
  s=$?
fi
printf '%s' "$fwds" | while IFS= read -r fw; do
  [ -n "$fw" ] || continue
  rm -f "$(remote "${fw%%:*}")"
done
exit $s
"#;

/// The fake ssh CLI in a directory of its own; see the module docs for what it keeps there.
#[derive(Debug, Clone)]
pub struct FakeSsh {
    root: PathBuf,
}

impl FakeSsh {
    /// Writes [`FAKE_SSH`] as `<dir>/ssh`, creating `dir` and its state directories.
    ///
    /// # Panics
    /// When a directory or the script cannot be written.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let root: PathBuf = dir.into();
        for sub in ["hosts", "fail", "unreachable", "noforward", "lose"] {
            std::fs::create_dir_all(root.join(sub)).expect("create the fake ssh's state");
        }
        write_executable::write_executable(&root.join("ssh"), FAKE_SSH);
        Self { root }
    }

    /// The directory the fake keeps its state in.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The fake `ssh` executable.
    #[must_use]
    pub fn program(&self) -> PathBuf {
        self.root.join("ssh")
    }

    /// Every call's arguments so far, oldest first, without the program.
    ///
    /// # Panics
    /// When the call log exists but cannot be read.
    #[must_use]
    pub fn calls(&self) -> Vec<Vec<String>> {
        let log = match std::fs::read(self.root.join("calls.log")) {
            Ok(log) => log,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(err) => panic!("read the fake ssh's call log: {err}"),
        };
        String::from_utf8_lossy(&log)
            .split_terminator('\u{1e}')
            .map(|call| {
                if call.is_empty() {
                    Vec::new()
                } else {
                    call.split('\u{1f}').map(str::to_owned).collect()
                }
            })
            .collect()
    }

    /// `host`'s remote `$HOME`, where its commands start. It exists once a call reached `host`
    /// (or [`platform`](Self::platform) named it).
    #[must_use]
    pub fn home(&self, host: &str) -> PathBuf {
        self.host_dir(host).join("home")
    }

    /// `host`'s `TMPDIR`, which also holds what a command names under `/tmp/htui-`.
    #[must_use]
    pub fn tmp(&self, host: &str) -> PathBuf {
        self.host_dir(host).join("tmp")
    }

    /// The next call to `host` exits `code` with `stderr`, and does nothing else. One-shot.
    pub fn fail_next(&self, host: &str, code: i32, stderr: &str) {
        write(
            &self.root.join("fail").join(host),
            &format!("{code}\n{stderr}"),
        );
    }

    /// Every call to `host` from now on exits 255 with ssh's `Connection refused`.
    pub fn unreachable(&self, host: &str) {
        write(&self.root.join("unreachable").join(host), "");
    }

    /// Every call to `host` with a `-R` from now on exits 255 with ssh's `remote port
    /// forwarding failed`.
    pub fn refuse_forwarding(&self, host: &str) {
        write(&self.root.join("noforward").join(host), "");
    }

    /// The next call to `host` loses its link as a client on a shared connection does: once the
    /// command wrote to stdout, the call passes on what the command said so far and exits 255
    /// with no word of its own, and the command runs on. One-shot.
    pub fn lose_link_next(&self, host: &str) {
        write(&self.root.join("lose").join(host), "");
    }

    /// `host`'s `uname` answers `os` (`-s`), `arch` (`-m`, `-p`, `-i`) and `hostname` (`-n`).
    pub fn platform(&self, host: &str, os: &str, arch: &str, hostname: &str) {
        let script = format!(
            r#"#!/bin/sh
# htui's fake ssh: {host}'s uname.
words=
add() {{ words="${{words:+$words }}$1"; }}
[ $# -gt 0 ] || set -- -s
for a do
  case $a in
    --kernel-name) a=-s ;; --nodename) a=-n ;; --machine) a=-m ;; --all) a=-a ;;
    --kernel-release) a=-r ;; --operating-system) a=-o ;;
  esac
  f=${{a#-}}
  while [ -n "$f" ]; do
    c=${{f%"${{f#?}}"}}
    f=${{f#?}}
    case $c in
      s) add {os} ;;
      n) add {hostname} ;;
      r) add 6.0.0-fake ;;
      v) add '#1 fake' ;;
      m|p|i) add {arch} ;;
      o) add GNU/Linux ;;
      a) add {os}; add {hostname}; add 6.0.0-fake; add '#1 fake'; add {arch}; add GNU/Linux ;;
    esac
  done
done
printf '%s\n' "$words"
"#,
            host = host.replace('\n', " "),
            os = quote(os),
            arch = quote(arch),
            hostname = quote(hostname),
        );
        std::fs::create_dir_all(self.home(host)).expect("the host's home");
        std::fs::create_dir_all(self.tmp(host)).expect("the host's tmp");
        write_executable::write_executable(&self.host_dir(host).join("bin").join("uname"), script);
    }

    fn host_dir(&self, host: &str) -> PathBuf {
        self.root.join("hosts").join(host)
    }
}

/// Writes `path` whole through a rename, so the script never reads half of it.
fn write(path: &Path, text: &str) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .expect("a state file has a name")
        .to_string_lossy();
    let tmp = path.with_file_name(format!(
        ".{name}.tmp.{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, text).expect("write the fake ssh's state");
    std::fs::rename(&tmp, path).expect("move the fake ssh's state into place");
}
