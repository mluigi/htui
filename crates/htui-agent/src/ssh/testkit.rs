//! A fake ssh CLI for tests without an sshd (MOD-131 plan P13).
//!
//! [`FAKE_SSH`] is a POSIX `sh` script that keeps its state in the directory it lives in:
//!
//! - `calls.log`: every call's arguments, `\x1f` between them and `\x1e` after the last, as the
//!   fake docker CLI's;
//! - `hosts/<host>/home`: the remote `$HOME`, where every command starts (the ssh wrapper's pid
//!   files land in its `.cache/htui/run`); `hosts/<host>/tmp`: its `TMPDIR`, where what a command
//!   string names under `/tmp/htui-` lands (the probe's forwarded socket, a kill script's default
//!   pid directory), so each host keeps its own; `hosts/<host>/bin`: first on its `PATH` (the
//!   `uname` shim of [`FakeSsh::platform`], the `docker` shim of [`FakeSsh::docker`]);
//! - `fail/<host>`: a one-shot failure, its exit code on the first line and its stderr after;
//! - `unreachable/<host>`: every call exits 255 with `ssh: connect to host <h> port <p>:
//!   Connection refused`;
//! - `noforward/<host>`: a call with a `-R` exits 255 with `Error: remote port forwarding failed
//!   for listen path <remote>`; so does a call whose `-R` names a remote path that already
//!   exists, as sshd's default (`StreamLocalBindUnlink no`) refuses it (MOD-131 plan P33);
//! - `lose/<host>`: a one-shot lost link on a shared connection: the command runs, and once it
//!   wrote to stdout the call says what it has so far and exits 255 without a word of its own,
//!   leaving the command running;
//! - `login/<host>`: what `host`'s login says on stderr before every command it runs, as a
//!   login rc that prints (`stty: standard input: Inappropriate ioctl for device`) does.
//!
//! It parses the options [`SshCli`] gives (`-p`, `-l`, each `-R`, the `-o`
//! pairs), then `--`, the host and the command string, which it runs as
//! `cd <home> && HOME=<home> TMPDIR=<tmp> PATH="<bin>:$PATH" setsid -w sh -c "$cmd"`: a session
//! and group of its own, as sshd gives a remote command, so killing the local client leaves it
//! running. `XDG_DATA_HOME` and `HTUI_AGENTS_ROOT` are dropped from its environment (MOD-131 M4
//! P63), so a real helper there never resolves the test runner's data directory. Each
//! `-R <remote>:<local>` is a symlink `<remote>` (relative to the home; `/tmp/htui-…` in the
//! host's `tmp`) to `<local>` while the command runs: `test -S` follows it, and a client connects
//! through it.
//!
//! [`FAKE_HELPER`] stands in for the helper a target runs sessions through: it keeps the stdin
//! preamble it reads in the home and runs the agent ([`write_fake_helper`]).
//!
//! [`Sshd`] is the other half: a real, user-level `sshd` and clients that reach it, for the
//! `ssh_live` modules (`#[ignore]`d) that pin what the fake can only assume.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::SshDest;
use super::cli::SshCli;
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
# The fixed prefix of htui's files under the remote's /tmp: the probe's forwarded socket
# (/tmp/htui-fwd-...) and the kill script's default pid files (/tmp/htui-exec-...).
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
# The remote's environment is not this box's: an install root of the test runner's never reaches it.
unset XDG_DATA_HOME HTUI_AGENTS_ROOT
cd "$base/home" || exit 255
[ -f "$root/login/$host" ] && cat "$root/login/$host" >&2

# remote P: where the remote path P of a forward is on this box.
remote() {
  case $1 in
    "$TMPS"*) printf '%s/tmp/htui-%s' "$base" "${1#"$TMPS"}" ;;
    *) printf '%s' "$1" ;;
  esac
}
# A remote path already there is refused, as sshd's default (StreamLocalBindUnlink no) does.
set -f; ifs=$IFS; IFS=$NL
for fw in $fwds; do
  r=$(remote "${fw%%:*}")
  if [ -e "$r" ] || [ -L "$r" ]; then
    printf 'Error: remote port forwarding failed for listen path %s\n' "${fw%%:*}" >&2
    exit 255
  fi
done
IFS=$ifs; set +f
printf '%s' "$fwds" | while IFS= read -r fw; do
  [ -n "$fw" ] || continue
  ln -s "${fw#*:}" "$(remote "${fw%%:*}")"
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
        for sub in ["hosts", "fail", "unreachable", "noforward", "lose", "login"] {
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

    /// Every command `host` runs from now on is preceded by `stderr` on its stderr, as a login
    /// rc that prints there does.
    pub fn login_says(&self, host: &str, stderr: &str) {
        write(&self.root.join("login").join(host), stderr);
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

    /// `host`'s `docker` is `program` (MOD-131 plan P47): `hosts/<host>/bin/docker`, a script
    /// that `exec`s it with the same arguments. Not a symlink: the fake docker finds its state
    /// from its own path (`$0`).
    pub fn docker(&self, host: &str, program: &Path) {
        std::fs::create_dir_all(self.home(host)).expect("the host's home");
        std::fs::create_dir_all(self.tmp(host)).expect("the host's tmp");
        write_executable::write_executable(
            &self.host_dir(host).join("bin").join("docker"),
            format!(
                "#!/bin/sh\nexec {} \"$@\"\n",
                quote(&program.display().to_string())
            ),
        );
    }

    fn host_dir(&self, host: &str) -> PathBuf {
        self.root.join("hosts").join(host)
    }
}

/// The fake helper (MOD-131 plan P33): a POSIX `sh` script standing in for `htui` on a target.
///
/// - `--version` prints `htui 0.0.0-fake`;
/// - `target-session -- <argv…>` reads the stdin preamble's header with `read` (byte by byte on a
///   pipe) and its `<len>` bytes of JSON with `dd bs=1`, so nothing past it is read; keeps the
///   JSON in `$HOME/.htui-test-preamble-<n>.json` (`<n>` the first number free, from 0); then
///   `exec`s the argv, whose stdin is what followed the preamble. It applies nothing (no
///   variable, staged file or link): tests read the file to see what crossed. A malformed header
///   exits 125 with `htui-exec: <why>`.
pub const FAKE_HELPER: &str = r#"#!/bin/sh
# htui's fake helper (htui_agent::ssh::testkit): it keeps a session's preamble and runs the agent.
case $1 in
  --version) echo 'htui 0.0.0-fake'; exit 0 ;;
  target-session) shift ;;
  *) printf 'htui-exec: the fake helper has no verb %s\n' "$1" >&2; exit 2 ;;
esac
[ "$1" = -- ] && shift
IFS=' ' read -r magic version len || { echo 'htui-exec: no preamble header' >&2; exit 125; }
[ "$magic" = htui-preamble ] || { echo 'htui-exec: not a preamble header' >&2; exit 125; }
case $version$len in ''|*[!0-9]*) echo 'htui-exec: a malformed preamble header' >&2; exit 125 ;; esac
n=0
# A subshell: a failed redirection on `:` (a special builtin) ends the shell that runs it.
until (set -C; : >"$HOME/.htui-test-preamble-$n.json") 2>/dev/null; do
  n=$((n + 1))
  [ "$n" -lt 1000 ] || { echo 'htui-exec: cannot keep the preamble' >&2; exit 125; }
done
dd bs=1 count="$len" of="$HOME/.htui-test-preamble-$n.json" 2>/dev/null || exit 125
exec "$@"
"#;

/// Writes [`FAKE_HELPER`] as `<dir>/htui` (making `dir`) and answers its path.
///
/// # Panics
/// When the directory or the script cannot be written.
#[must_use]
pub fn write_fake_helper(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("the fake helper's directory");
    let path = dir.join("htui");
    write_executable::write_executable(&path, FAKE_HELPER);
    path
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

/// The variable naming the `sshd` the live tests start; read, never set.
pub const SSHD_VAR: &str = "HTUI_TEST_SSHD";

/// The `HostKeyAlias` every client of an [`Sshd`] checks its host key under, whatever name or
/// address it dials.
pub const HOST_KEY_ALIAS: &str = "htui-test-sshd";

/// A user-level `sshd` for the live tests (MOD-131 plan P13): `sshd -D -e -f <config>` on a free
/// `127.0.0.1` port, run as this user, with fresh ed25519 host and user keys, and the clients
/// that reach it, each an [`SshCli`] over a wrapper script that adds `-F <client config>`.
///
/// Every file lives in the directory given to [`start`](Self::start):
///
/// - `sshd_config`, `host_ed25519` and `authorized_keys` (the user key's), `sshd.log` (its
///   stderr: [`log`](Self::log));
/// - `user_ed25519`, the key the clients offer, and `known_hosts`, which names the host key
///   under [`HOST_KEY_ALIAS`];
/// - `client-<name>/{config,ssh}` and `ctl/<name>`, each client's config, wrapper and control
///   sockets, kept apart so a shared connection of one never serves another.
///
/// The client configs send every host to `127.0.0.1` on the daemon's port, so a test reaches it
/// as [`dest`](Self::dest) (`localhost`, no port and no user: the config's port, this user).
/// The remote is this box and this user: commands start in this user's real home, so a case
/// works under a directory of its own and removes what it made there. The ssh wrapper's private
/// pid directory, `~/.cache/htui/run`, and `~/.cache/htui` above it are removed on drop when
/// they were not there at start and are empty by then.
///
/// The binaries are `HTUI_TEST_SSHD` ([`SSHD_VAR`]; by default `sshd` on `PATH`, else
/// `/usr/sbin/sshd`), and `ssh` and `ssh-keygen` on `PATH`. Dropping it ends every client's
/// shared connection and stops the daemon.
#[derive(Debug)]
pub struct Sshd {
    dir: PathBuf,
    port: u16,
    ssh: PathBuf,
    daemon: std::process::Child,
    /// The directories under this user's home the wrapper may make that were not there at
    /// start, innermost first.
    home_debris: Vec<PathBuf>,
}

impl Sshd {
    /// The daemon with the default settings.
    ///
    /// # Errors
    /// Why it cannot start when a binary is missing: the caller skips the case and says so.
    ///
    /// # Panics
    /// When a binary is there but the daemon cannot be set up or does not start.
    pub fn start(dir: impl Into<PathBuf>) -> Result<Self, String> {
        Self::start_with(dir, &[])
    }

    /// The daemon with `settings` (`sshd_config` lines, e.g. `AllowStreamLocalForwarding no`)
    /// before its defaults: sshd keeps the first value it reads.
    ///
    /// # Errors
    /// As [`start`](Self::start).
    ///
    /// # Panics
    /// As [`start`](Self::start).
    pub fn start_with(dir: impl Into<PathBuf>, settings: &[&str]) -> Result<Self, String> {
        let sshd = sshd_binary()?;
        let ssh = on_path("ssh").ok_or("no `ssh` on PATH")?;
        let keygen = on_path("ssh-keygen").ok_or("no `ssh-keygen` on PATH")?;
        let dir: PathBuf = dir.into();
        std::fs::create_dir_all(dir.join("ctl")).expect("the sshd's directory");
        for key in ["host_ed25519", "user_ed25519"] {
            keygen_into(&keygen, &dir.join(key));
        }
        std::fs::copy(dir.join("user_ed25519.pub"), dir.join("authorized_keys"))
            .expect("authorized_keys");
        std::fs::write(
            dir.join("known_hosts"),
            known_hosts_line(&dir.join("host_ed25519.pub")),
        )
        .expect("known_hosts");

        let port = free_port();
        let mut config: String = settings.iter().map(|line| format!("{line}\n")).collect();
        config.push_str(&format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {host}\nPidFile {pid}\n\
             AuthorizedKeysFile {keys}\nStrictModes no\nUsePAM no\nPubkeyAuthentication yes\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             AllowAgentForwarding no\nX11Forwarding no\nPrintMotd no\nPrintLastLog no\n\
             MaxSessions 64\nMaxStartups 64\n",
            host = dir.join("host_ed25519").display(),
            pid = dir.join("sshd.pid").display(),
            keys = dir.join("authorized_keys").display(),
        ));
        std::fs::write(dir.join("sshd_config"), config).expect("sshd_config");

        let log = std::fs::File::create(dir.join("sshd.log")).expect("sshd.log");
        let daemon = std::process::Command::new(&sshd)
            .arg("-D")
            .arg("-e")
            .arg("-f")
            .arg(dir.join("sshd_config"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap_or_else(|err| panic!("{} did not start: {err}", sshd.display()));
        let home_debris = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| {
                [".cache/htui/run", ".cache/htui"]
                    .into_iter()
                    .map(|dir| home.join(dir))
                    .filter(|dir| !dir.exists())
                    .collect()
            })
            .unwrap_or_default();
        let mut sshd_up = Self {
            dir,
            port,
            ssh,
            daemon,
            home_debris,
        };
        sshd_up.await_listening();
        Ok(sshd_up)
    }

    /// The port it listens on, on `127.0.0.1`.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The destination every client reaches it as: `localhost`, the config's port, this user.
    #[must_use]
    pub fn dest(&self) -> SshDest {
        SshDest {
            host: "localhost".to_owned(),
            user: None,
            port: None,
        }
    }

    /// The client that logs in: the user key, the host key known.
    #[must_use]
    pub fn cli(&self) -> SshCli {
        self.client(
            "ok",
            &self.dir.join("user_ed25519"),
            &self.dir.join("known_hosts"),
        )
    }

    /// A client that knows no host key: ssh refuses the host under `StrictHostKeyChecking`.
    #[must_use]
    pub fn cli_with_unknown_host_key(&self) -> SshCli {
        let empty = self.dir.join("known_hosts.empty");
        std::fs::write(&empty, "").expect("an empty known_hosts");
        self.client("unknown-host-key", &self.dir.join("user_ed25519"), &empty)
    }

    /// A client that knows another key for the host: ssh says the identification changed.
    #[must_use]
    pub fn cli_with_changed_host_key(&self) -> SshCli {
        let other = self.dir.join("other_host_ed25519");
        if !other.exists() {
            keygen_into(&self.ssh_keygen(), &other);
        }
        let known = self.dir.join("known_hosts.changed");
        std::fs::write(&known, known_hosts_line(&other.with_extension("pub")))
            .expect("a known_hosts with another key");
        self.client("changed-host-key", &self.dir.join("user_ed25519"), &known)
    }

    /// A client whose key the daemon does not authorize.
    #[must_use]
    pub fn cli_with_refused_key(&self) -> SshCli {
        let stranger = self.dir.join("stranger_ed25519");
        if !stranger.exists() {
            keygen_into(&self.ssh_keygen(), &stranger);
        }
        self.client("refused-key", &stranger, &self.dir.join("known_hosts"))
    }

    /// What the daemon wrote to its stderr so far.
    #[must_use]
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("sshd.log")).unwrap_or_default()
    }

    /// The client `name`: its config, its wrapper, and a control directory of its own.
    fn client(&self, name: &str, identity: &Path, known_hosts: &Path) -> SshCli {
        let home = self.dir.join(format!("client-{name}"));
        std::fs::create_dir_all(&home).expect("the client's directory");
        let config = home.join("config");
        std::fs::write(
            &config,
            format!(
                "Host *\n  HostName 127.0.0.1\n  Port {port}\n  HostKeyAlias {HOST_KEY_ALIAS}\n  \
                 IdentityFile {identity}\n  IdentitiesOnly yes\n  IdentityAgent none\n  \
                 UserKnownHostsFile {known}\n  GlobalKnownHostsFile /dev/null\n  \
                 StrictHostKeyChecking yes\n  UpdateHostKeys no\n  CheckHostIP no\n  \
                 PasswordAuthentication no\n  KbdInteractiveAuthentication no\n",
                port = self.port,
                identity = identity.display(),
                known = known_hosts.display(),
            ),
        )
        .expect("the client's config");
        let wrapper = home.join("ssh");
        write_executable::write_executable(
            &wrapper,
            format!(
                "#!/bin/sh\nexec {} -F {} \"$@\"\n",
                quote(&self.ssh.display().to_string()),
                quote(&config.display().to_string())
            ),
        );
        SshCli::at(wrapper).with_control_dir(self.dir.join("ctl").join(name))
    }

    fn ssh_keygen(&self) -> PathBuf {
        on_path("ssh-keygen").expect("ssh-keygen was on PATH at start")
    }

    /// Waits until the daemon accepts a connection; panics with its log when it exits first or
    /// takes longer than 20 s.
    fn await_listening(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if std::net::TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            if let Ok(Some(status)) = self.daemon.try_wait() {
                panic!("sshd exited ({status}) before listening:\n{}", self.log());
            }
            assert!(
                std::time::Instant::now() < deadline,
                "sshd did not listen on port {} in 20 s:\n{}",
                self.port,
                self.log()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        // Each client's shared connection, then the daemon: a master outlives the daemon's
        // listener through its own connection.
        let sockets = std::fs::read_dir(self.dir.join("ctl"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .flat_map(|dir| std::fs::read_dir(dir.path()).into_iter().flatten())
            .filter_map(Result::ok);
        for socket in sockets {
            let _ = std::process::Command::new(&self.ssh)
                .arg("-F")
                .arg("/dev/null")
                .arg("-o")
                .arg(format!("ControlPath={}", socket.path().display()))
                .args(["-O", "exit", HOST_KEY_ALIAS])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        // Only an empty directory goes: a case's own files there are its to remove.
        for dir in &self.home_debris {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// `HTUI_TEST_SSHD`, else `sshd` on `PATH`, else `/usr/sbin/sshd`: absolute, as sshd needs to
/// re-execute itself.
fn sshd_binary() -> Result<PathBuf, String> {
    if let Some(named) = std::env::var_os(SSHD_VAR).filter(|value| !value.is_empty()) {
        let named = PathBuf::from(named);
        return if named.is_file() {
            std::fs::canonicalize(&named).map_err(|err| format!("{SSHD_VAR}: {err}"))
        } else {
            Err(format!("{SSHD_VAR}={} is not a file", named.display()))
        };
    }
    on_path("sshd")
        .or_else(|| {
            let system = PathBuf::from("/usr/sbin/sshd");
            system.is_file().then_some(system)
        })
        .ok_or_else(|| format!("no `sshd` on PATH or at /usr/sbin/sshd, and {SSHD_VAR} unset"))
}

/// `name` in a directory of `PATH`, absolute.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .and_then(|found| std::fs::canonicalize(found).ok())
}

/// A fresh ed25519 key pair at `key` and `key.pub`, without a passphrase.
fn keygen_into(keygen: &Path, key: &Path) {
    let out = std::process::Command::new(keygen)
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "htui-test", "-f"])
        .arg(key)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("{} did not run: {err}", keygen.display()));
    assert!(
        out.status.success(),
        "ssh-keygen {} failed: {}",
        key.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The `known_hosts` line naming the public key in `public` under [`HOST_KEY_ALIAS`].
fn known_hosts_line(public: &Path) -> String {
    let key = std::fs::read_to_string(public).expect("the public key");
    let mut words = key.split_whitespace();
    let kind = words.next().expect("the key's type");
    let body = words.next().expect("the key");
    format!("{HOST_KEY_ALIAS} {kind} {body}\n")
}

/// A port nothing listens on now, on `127.0.0.1`.
fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
}
