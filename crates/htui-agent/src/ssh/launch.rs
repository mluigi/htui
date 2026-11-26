//! A session's launch carried to an ssh target (MOD-131 plan P22, P23, P25, P27): the twin of
//! [`crate::docker::launch`].
//!
//! [`SshLauncher`] is the [`LaunchDecorator`] of a run on an ssh target: this box spawns the ssh
//! client, `ssh <options> -- <host> 'sh -c <SSH_SESSION_WRAPPER> htui-session <token> <dir>
//! <cwd> <helper> target-session -- <command> <args…>'`, and the agent runs on the remote under
//! the helper htui uploaded there.
//!
//! - **Values never ride on an argument.** ssh carries no environment, so a session's variables,
//!   the names to unset, its staged CLI config and its relay link go on the client's stdin as a
//!   [`StdinPreamble`], which the helper reads before the agent's first byte. htui's own variables
//!   (`HTUI_OWN_ENV`) are never in it.
//! - **A session has a connection of its own** (`ControlMaster=no`): its relay forward,
//!   `<dir>/<token>.sock`, lives and dies with it. Commands and stops go through the shared
//!   master.
//! - **Everything a run's processes make lives in its `.htui` directory** (`<dir>`, P23):
//!   `htui-exec-<token>.pid` (and its `.killed` mark), `<token>.sock`, the sessions' relay
//!   addresses, the staged configs and the sweep's mark. Tokens are never reused.
//! - **Stops go to the remote.** Killing the local client leaves the remote process running, so
//!   [`SshRemote`] signals and kills the group the wrapper recorded with an exec of its own. A
//!   token is live while the [`Spawned`](crate::launch::Spawned) holding its remote lives
//!   ([`LiveTokens`]); every open of the run sweeps the groups of the tokens that are not
//!   ([`RUN_SWEEP_SCRIPT`]).
//! - **A run of an ssh_docker target hops into its container** (MOD-131 M3 P40, a
//!   [`ContainerHop`]): the command string runs `docker exec` there through the remote's docker
//!   CLI ([`REMOTE_DOCKER_WRAPPER`](super::remote_docker::REMOTE_DOCKER_WRAPPER)), the session wrapper inside it. The forward stays the
//!   host's, `<dir>/<token>.sock`, which the container sees under its session directory; the
//!   groups are recorded in the container's own pid directory, and stopped there.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use htui_core::model::RunId;

use super::channel::{ssh_wrapper_dirs, ssh_wrapper_tail};
use super::cli::{Forward, SshCli, classify_exec, strip_exited};
use super::remote_docker::{docker_said, remote_docker_command, transport_failure};
use super::{
    SshDest, ssh_env_name_refused, ssh_env_needs_stdin, ssh_env_value_refused, ssh_relay_not_open,
    ssh_staged_file_refused,
};
use crate::docker::container::REMOTE_SESSION_DIR;
use crate::docker::{HELPER_PATH, RUN_ROOT, escape_controls, run_name};
use crate::driver::DriverFuture;
use crate::error::{DriverError, Result};
use crate::launch::{RemoteStop, ResolvedLaunch, StopSignal};
use crate::placement::{
    LaunchDecorator, MountedDir, RelayLink, StagedFile, StdinPreamble, Wrapped,
};
use crate::shell::quote;
use crate::target_channel::{ExecSpec, KILL_TIMEOUT, StdinFrom, StdoutTo};

/// The `sh -c` script a launch runs under on the remote (plan P22): `$0` is `htui-session`, `$1`
/// the token, `$2` the run's `.htui` directory, `$3` the working directory (absolute, or relative
/// to the login directory), then the command.
///
/// It makes the directory `0700` and enters the working directory as
/// [`SSH_EXEC_WRAPPER`](super::channel::SSH_EXEC_WRAPPER) does (126 with `htui-exec: cannot
/// make <dir>` or `htui-exec: cannot enter <dir>`), then runs the same tail: 127 with
/// `htui-exec: <prog>: not found`, the group recorded in `<dir>/htui-exec-<token>.pid` (never
/// written over), 137 when a kill came first,
/// [`STARTED`](crate::target_channel::STARTED) on stderr, the command, then
/// [`EXITED`](super::cli::EXITED) with its status on stderr, and that status passed through.
/// Every M1 classification of the wrapper's lines ([`classify_exec`]) holds for it.
///
/// Beside the pid file it records the group's proof, `<pid file>.proof` holding the leader's
/// start time and the boot's id (MOD-131 M2 F1 A-M2), which [`SSH_KILL_SCRIPT`] and
/// [`SSH_SIGNAL_SCRIPT`] check before they signal the group. The pid file itself stays one
/// number, as M1's.
pub const SSH_SESSION_WRAPPER: &str = concat!(
    "t=$1; d=$2; w=$3; shift 3; p=$d/htui-exec-$t.pid\n",
    ssh_wrapper_dirs!(),
    ssh_wrapper_tail!(proof)
);

/// The proof check of [`SSH_KILL_SCRIPT`] and [`SSH_SIGNAL_SCRIPT`], as literal shell for
/// `concat!`, once `$p` names the pid file and `$g` the group it holds.
///
/// With a `<pid file>.proof` there, the group is signalled only when its boot id is this boot's
/// and, while a process `$g` runs, that process started when the leader the wrapper recorded did.
/// A group whose leader has gone is still this boot's own: no process can take a number a live
/// group holds. Otherwise the number names someone else's group (pid files outlive a reboot, and
/// a number is reused once its group is gone): the pid file, its proof and its kill mark are
/// removed and the script answers 0, signalling nothing. With no proof (no `/proc` when the
/// wrapper ran) the group is signalled as before.
macro_rules! ssh_proof_check {
    () => {
        r#"if [ -e "$p.proof" ]; then x=; y=; z=; { read -r x y z <"$p.proof"; } 2>/dev/null; b=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null); l=$(sed 's/.*) //' "/proc/$g/stat" 2>/dev/null | cut -d' ' -f20); if [ -z "$x" ] || [ -z "$y" ] || [ -n "$z" ] || [ "$y" != "$b" ] || { [ -n "$l" ] && [ "$l" != "$x" ]; }; then rm -f "$p" "$p.proof" "$p.killed"; exit 0; fi; fi
"#
    };
}

/// The `sh -c` script of an ssh session's kill (plan P27, MOD-131 M2 F1 A-M2): `$0` is
/// `htui-kill`, `$1` the token, `$2` the run's `.htui` directory. It is
/// [`KILL_SCRIPT`](crate::target_channel::KILL_SCRIPT) with the session wrapper's proof checked
/// first, so docker's kill stays as it was: the directory made (`mkdir -p`, mode 700), a pid file
/// or proof that is a symlink or not this user's refused (exit 1), the `.killed` mark left when
/// there is no pid yet, a value that is not digits alone or is 0 or 1 refused; then, when the
/// proof does not match (`ssh_proof_check!`), the files removed and nothing killed; else the
/// group killed and its pid file, proof and mark removed.
pub const SSH_KILL_SCRIPT: &str = concat!(
    r#"p=$2/htui-exec-$1.pid; mkdir -p "$2" && chmod 700 "$2" || exit 1
r() { for f in "$p" "$p.proof"; do if [ -L "$f" ] || { [ -e "$f" ] && [ ! -O "$f" ]; }; then printf 'htui-kill: %s is not a file of this user\n' "$f" >&2; exit 1; fi; done; g=$(cat "$p" 2>/dev/null); }
r; if [ -z "$g" ]; then : >"$p.killed"; r; [ -n "$g" ] || exit 0; fi
case $g in *[!0-9]* | 0*) g=0 ;; esac
[ "$g" -gt 1 ] || { printf 'htui-kill: %s names no process group\n' "$p" >&2; exit 1; }
"#,
    ssh_proof_check!(),
    r#"kill -s KILL -- "-$g"; s=$?; rm -f "$p" "$p.proof" "$p.killed"; exit $s"#
);

/// The `sh -c` script of the signal exec (plan P27): `$0` is `htui-signal`, `$1` the token, `$2`
/// the signal's name (`INT`, `TERM`), `$3` the run's `.htui` directory. It signals the group the
/// session wrapper recorded in `<dir>/htui-exec-<token>.pid`.
///
/// It holds [`SSH_KILL_SCRIPT`]'s rules: a pid file or proof that is a symlink or not this
/// user's, and a value that is not digits alone or is 0 or 1, are refused with exit 1 and a line
/// on stderr, and signal nothing; a proof that does not match (`ssh_proof_check!`) removes the
/// files and signals nothing. With no pid (none yet, or the process gone) it answers 0.
pub const SSH_SIGNAL_SCRIPT: &str = concat!(
    r#"p=$3/htui-exec-$1.pid; for f in "$p" "$p.proof"; do if [ -L "$f" ] || { [ -e "$f" ] && [ ! -O "$f" ]; }; then printf 'htui-signal: %s is not a file of this user\n' "$f" >&2; exit 1; fi; done
g=$(cat "$p" 2>/dev/null); [ -n "$g" ] || exit 0
case $g in *[!0-9]* | 0*) g=0 ;; esac
[ "$g" -gt 1 ] || { printf 'htui-signal: %s names no process group\n' "$p" >&2; exit 1; }
case $2 in INT | TERM) ;; *) printf 'htui-signal: %s is not a stop signal\n' "$2" >&2; exit 1 ;; esac
"#,
    ssh_proof_check!(),
    r#"kill -s "$2" -- "-$g""#
);

/// The `sh -c` script of a run's sweep (plan P27, MOD-131 M2 F1 A-M1, M3 P41): `$0` is
/// `htui-sweep`, `$1` [`SSH_KILL_SCRIPT`]'s text, `$2` the directory of the run's pid files (its
/// `.htui` directory, or a container's pid directory), `$3` the directory of its sockets, `$4`
/// `keep` or `remove`; in `keep` mode `$5` the sweep's mark, the rest the run's live tokens
/// (arguments, never spliced into the script's text). [`sweep_command`] and
/// [`sweep_command_in`] build the call.
///
/// A directory that is not there is nothing to sweep (0). Else, for each
/// `htui-exec-<token>.pid` there, it runs [`SSH_KILL_SCRIPT`] on the token and removes
/// `<sockets>/<token>.sock`:
///
/// - in `keep` mode (every open of a run), only for a pid file strictly older than the mark
///   `<dir>/.sweep-<mark>` (`find <mark> -newer <pid file>`) whose token is not among the
///   arguments, then removes its mark. The mark was made by [`sweep_mark_command`] **before**
///   the live tokens were taken, so a sibling recorded after the mark is spared by its time, and
///   one recorded before it was live, and listed, by then. A pid file as new as the mark (a
///   coarse clock) is spared too; the next open sweeps it. With no mark there (1, on stderr)
///   nothing is killed. Each sweep has a mark of its own, so sweeps of one run at once never
///   move each other's reference.
/// - in `remove` mode (the run's release), for every one, live or not.
///
/// A pid file [`SSH_KILL_SCRIPT`] refuses (a symlink, another user's, no group in it) kills
/// nothing, and its line passes through on stderr; the sweep goes on and answers 0.
pub const RUN_SWEEP_SCRIPT: &str = r#"k=$1; d=$2; o=$3; m=$4; shift 4
[ -d "$d" ] || exit 0
r=; if [ "$m" != remove ]; then r=$d/.sweep-$1; shift; [ -f "$r" ] && [ ! -L "$r" ] || { printf 'htui-sweep: %s is not there\n' "$r" >&2; exit 1; }; fi
for f in "$d"/htui-exec-*.pid; do
  [ -e "$f" ] || [ -L "$f" ] || continue
  t=${f##*/htui-exec-}; t=${t%.pid}
  if [ -n "$r" ]; then
    [ -n "$(find "$r" -prune -newer "$f" 2>/dev/null)" ] || continue
    l=; for a do [ "$a" = "$t" ] && l=1; done
    [ -z "$l" ] || continue
  fi
  sh -c "$k" htui-kill "$t" "$d" >/dev/null
  rm -f -- "$o/$t.sock"
done
[ -z "$r" ] || rm -f -- "$r"
exit 0"#;

/// Which groups a [`RUN_SWEEP_SCRIPT`] kills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepMode<'a> {
    /// Every open of a run: the groups of tokens no longer live, recorded before the sweep's
    /// mark, `<dir>/.sweep-<mark>`, which [`sweep_mark_command`] made.
    Keep(&'a str),
    /// The run's release: every recorded group.
    Remove,
}

/// The command string that makes `dir` (a run's `.htui` directory) `0700` and a sweep's mark in
/// it, `<dir>/.sweep-<mark>` (A-M1): run before the live tokens are taken for the
/// [`sweep_command`] that follows.
#[must_use]
pub fn sweep_mark_command(dir: &str, mark: &str) -> String {
    format!(
        "mkdir -p -- {dir} && chmod 700 -- {dir} && touch -- {mark}",
        dir = quote(dir),
        mark = quote(&format!("{dir}/.sweep-{mark}"))
    )
}

/// The command string of a sweep of `dir` (a run's `.htui` directory, which holds both its pid
/// files and its sockets): [`sweep_command_in`] with `dir` twice.
#[must_use]
pub fn sweep_command(dir: &str, mode: SweepMode<'_>, live: &[String]) -> String {
    sweep_command_in(dir, dir, mode, live)
}

/// The command string of a sweep of the pid files in `dir` whose sockets are in `sockets`
/// (MOD-131 M3 P41: inside a run's container, its pid directory and
/// [`REMOTE_SESSION_DIR`]): `sh -c <RUN_SWEEP_SCRIPT> htui-sweep <SSH_KILL_SCRIPT> <dir>
/// <sockets> keep <mark> <live…>` or `… <dir> <sockets> remove`, every word quoted. The mark is
/// `<dir>/.sweep-<mark>`.
#[must_use]
pub fn sweep_command_in(dir: &str, sockets: &str, mode: SweepMode<'_>, live: &[String]) -> String {
    let mut words = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        quote(RUN_SWEEP_SCRIPT),
        "htui-sweep".to_owned(),
        quote(SSH_KILL_SCRIPT),
        quote(dir),
        quote(sockets),
    ];
    match mode {
        SweepMode::Keep(mark) => {
            words.extend(["keep".to_owned(), quote(mark)]);
            words.extend(live.iter().map(|token| quote(token)));
        }
        SweepMode::Remove => words.push("remove".to_owned()),
    }
    words.join(" ")
}

/// The tokens of the processes this process holds on its ssh targets, per run (plan P27): one
/// shared by an `SshHost` and every launcher it makes.
///
/// [`SshLauncher::wrap`] adds each token it mints; dropping the [`SshRemote`] that carries it
/// removes it. A token is thus live while the `Spawned` holding its remote lives: a dropped link,
/// a released child and a restart all leave it dead, and the run's next sweep kills its group.
#[derive(Debug, Default)]
pub struct LiveTokens(Mutex<BTreeMap<RunId, BTreeSet<String>>>);

impl LiveTokens {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<RunId, BTreeSet<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `token` is live in `run`.
    pub fn add(&self, run: RunId, token: &str) {
        self.lock().entry(run).or_default().insert(token.to_owned());
    }

    /// `token` is no longer live in `run`.
    pub fn remove(&self, run: RunId, token: &str) {
        let mut runs = self.lock();
        if let Some(tokens) = runs.get_mut(&run) {
            tokens.remove(token);
            if tokens.is_empty() {
                runs.remove(&run);
            }
        }
    }

    /// `run`'s live tokens, sorted.
    #[must_use]
    pub fn live(&self, run: RunId) -> Vec<String> {
        self.lock()
            .get(&run)
            .map(|tokens| tokens.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Forgets every token of `run` (its release).
    pub fn forget(&self, run: RunId) {
        self.lock().remove(&run);
    }
}

/// The container a launch hops into on the remote (MOD-131 M3 P40): an ssh_docker run's
/// container, reached by `docker exec` through the remote's docker CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerHop {
    /// The run's container, [`run_name`].
    pub container: String,
    /// The directory of the sessions' pid files inside the container,
    /// `/tmp/pids-<container>`. It is never visible on the host: a host-side sweep would read
    /// the container's PIDs as the host's.
    pub pid_dir: String,
    /// The directory inside the container that the host's `.htui` is bound at
    /// ([`REMOTE_SESSION_DIR`]): the sessions' sockets, relay addresses and staged files are
    /// named under it.
    pub sock_dir: String,
}

impl ContainerHop {
    /// The hop of `run`: its container, `/tmp/pids-<container>`, [`REMOTE_SESSION_DIR`].
    #[must_use]
    pub fn of(run: RunId) -> Self {
        let container = run_name(run);
        Self {
            pid_dir: format!("/tmp/pids-{container}"),
            container,
            sock_dir: REMOTE_SESSION_DIR.to_owned(),
        }
    }

    /// The command string of `docker exec <container> sh -c <script> <name> <args…>` through
    /// [`REMOTE_DOCKER_WRAPPER`](super::remote_docker::REMOTE_DOCKER_WRAPPER): a stop's exec in the container.
    fn exec_script(&self, script: &str, name: &str, args: &[&str]) -> String {
        let mut words = vec![
            "exec".to_owned(),
            self.container.clone(),
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            name.to_owned(),
        ];
        words.extend(args.iter().map(|arg| (*arg).to_owned()));
        remote_docker_command(&words)
    }
}

/// The [`LaunchDecorator`] of one run on an ssh target: every launch is one `ssh` call to it.
#[derive(Debug)]
pub struct SshLauncher {
    cli: SshCli,
    dest: SshDest,
    run: RunId,
    /// The run's `.htui` directory on the remote, absolute.
    dir: String,
    /// The helper on the remote, absolute.
    helper: String,
    /// This box's relay listener a session's forward reaches.
    relay: Option<PathBuf>,
    /// The session's relay address on the remote, linked to its process's forward.
    address: Option<String>,
    mcp_dir: Option<MountedDir>,
    local_dir: PathBuf,
    tokens: Arc<LiveTokens>,
    /// Every token this launcher minted that may still have a group on the remote.
    minted: Mutex<Vec<String>>,
    /// The container every launch runs in, for a run of an ssh_docker target.
    hop: Option<ContainerHop>,
}

impl SshLauncher {
    /// The launcher of `run` on `dest` through `cli`: `dir` is the run's `.htui` directory there
    /// and `helper` the uploaded helper, both absolute; the client runs in `local_dir` on this
    /// box; `tokens` is the host's [`LiveTokens`]. Without a relay, an address or a CLI
    /// directory (the `with_` methods), a session gets no forward, no link and no staged file.
    #[must_use]
    pub fn new(
        cli: SshCli,
        dest: SshDest,
        run: RunId,
        dir: String,
        helper: String,
        local_dir: PathBuf,
        tokens: Arc<LiveTokens>,
    ) -> Self {
        Self {
            cli,
            dest,
            run,
            dir,
            helper,
            relay: None,
            address: None,
            mcp_dir: None,
            local_dir,
            tokens,
            minted: Mutex::new(Vec::new()),
            hop: None,
        }
    }

    /// This launcher with every launch run in `hop`'s container (MOD-131 M3 P40); `None` is
    /// M2's launch, byte for byte.
    ///
    /// `dir` stays the host's `.htui` (the forward's remote path, `<dir>/<token>.sock`, and its
    /// removal), bound in the container at the hop's `sock_dir`: the preamble's link names
    /// `<sock_dir>/<token>.sock`, and the address and CLI directory the `with_` methods give are
    /// the container's paths.
    #[must_use]
    pub fn with_hop(mut self, hop: Option<ContainerHop>) -> Self {
        self.hop = hop;
        self
    }

    /// This launcher with each session's forward reaching `relay`, this box's relay listener.
    #[must_use]
    pub fn with_relay(mut self, relay: Option<PathBuf>) -> Self {
        self.relay = relay;
        self
    }

    /// This launcher with each session's relay address, `<dir>/<sid>.addr`, linked to its
    /// process's forward (with a relay set).
    #[must_use]
    pub fn with_address(mut self, address: String) -> Self {
        self.address = Some(address);
        self
    }

    /// This launcher with a CLI session's config directory: an argument naming a file under its
    /// `there` is staged from `here` (plan P25).
    #[must_use]
    pub fn with_mcp_dir(mut self, mcp_dir: Option<MountedDir>) -> Self {
        self.mcp_dir = mcp_dir;
        self
    }

    /// `<dir>/<token>.sock`: a process's forward on the remote.
    fn socket(&self, token: &str) -> String {
        format!("{}/{token}.sock", self.dir)
    }

    /// Where the process sees its forward: [`socket`](Self::socket), or with a hop
    /// `<sock_dir>/<token>.sock` in the container.
    fn linked_socket(&self, token: &str) -> String {
        match &self.hop {
            Some(hop) => format!("{}/{token}.sock", hop.sock_dir),
            None => self.socket(token),
        }
    }

    /// The files under the CLI config directory that `args` name (`<there>/…`, or `…=<there>/…`),
    /// each once, to be read into the preamble.
    ///
    /// The paths are checked as text alone, nothing read on this box (`wrap` runs on an async
    /// task): the part past `<there>/` must be one or more plain names (no root, no `.` or `..`),
    /// so `here` stays under the config directory. Whether each is a file, and their size
    /// together, is [`StdinPreamble::encode`]'s to check, on the blocking pool, before the spawn.
    fn staged(&self, args: &[String]) -> Result<Vec<StagedFile>> {
        let Some(mcp) = &self.mcp_dir else {
            return Ok(Vec::new());
        };
        let Some(there) = mcp.there.to_str() else {
            return Ok(Vec::new());
        };
        let prefix = format!("{}/", there.trim_end_matches('/'));
        let marker = format!("={prefix}");
        let mut files: Vec<StagedFile> = Vec::new();
        for arg in args {
            let path = if arg.starts_with(&prefix) {
                arg.as_str()
            } else if let Some(at) = arg.find(&marker) {
                &arg[at + 1..]
            } else {
                continue;
            };
            if files.iter().any(|file| file.there == path) {
                continue;
            }
            let rest = &path[prefix.len()..];
            let here = mcp.here.join(rest);
            let refuse = |why: &str| {
                DriverError::Spawn(ssh_staged_file_refused(&here.to_string_lossy(), why))
            };
            if rest.split('/').any(|part| part == "..") {
                return Err(refuse(
                    "its path climbs out of the session's config directory with `..`",
                ));
            }
            let plain = !rest.is_empty()
                && Path::new(rest)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                && here.starts_with(&mcp.here);
            if !plain {
                return Err(refuse(
                    "its path is not one or more plain names under the session's config \
                     directory",
                ));
            }
            files.push(StagedFile {
                here,
                there: path.to_owned(),
                text: String::new(),
            });
        }
        Ok(files)
    }

    /// A fresh token, live and minted; the minted tokens no longer live are answered (and
    /// forgotten), for this launch to kill first.
    ///
    /// The live snapshot is taken under the `minted` lock, the section that also makes a token
    /// minted and live: a launch racing on this launcher never finds a sibling's fresh token
    /// minted but not yet in its snapshot. Lock order `minted`, then `tokens` (an [`SshRemote`]'s
    /// drop takes `tokens` alone).
    fn mint(&self) -> (String, Vec<String>) {
        let token = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
        let mut minted = self.minted.lock().unwrap_or_else(PoisonError::into_inner);
        let live = self.tokens.live(self.run);
        let (kept, dead): (Vec<String>, Vec<String>) =
            minted.drain(..).partition(|old| live.contains(old));
        *minted = kept;
        minted.push(token.clone());
        self.tokens.add(self.run, &token);
        (token, dead)
    }
}

/// Whether `name` can be a variable's name: not empty, no `=` and no NUL.
fn passable(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

impl LaunchDecorator for SshLauncher {
    fn describe(&self) -> String {
        match &self.hop {
            Some(hop) => format!("container {} on {} over ssh", hop.container, self.dest),
            None => format!("{} over ssh", self.dest),
        }
    }

    /// `launch` as one `ssh` call to the remote (plan P22).
    ///
    /// With `stdin` (a session): a connection of its own, one forward `<dir>/<token>.sock` to the
    /// relay when one is set, the helper's `target-session` running the command, and a
    /// [`StdinPreamble`] carrying the launch's variables but htui's own, the names to unset, the
    /// staged CLI config and the relay link. Without (a command): the shared master, `-n`, the
    /// command itself, no preamble.
    ///
    /// Each launch mints a token; before it, the command string kills the groups of this
    /// launcher's earlier tokens that are no longer live (a turn whose client died).
    ///
    /// With a [`ContainerHop`] (MOD-131 M3 P40) the command string is `sh -c
    /// <REMOTE_DOCKER_WRAPPER> htui-docker exec [-i] -w <RUN_ROOT/cwd> <container> sh -c
    /// <SSH_SESSION_WRAPPER> htui-session <token> <pid_dir> . [<HELPER_PATH> target-session --]
    /// <command> <args…>`: docker's `-w` is the working directory, the wrapper's `.`; `-i`, the
    /// helper and `target-session` only for a session. An earlier dead token's group is killed
    /// in the container and its host socket removed first. The preamble's link names the
    /// container's socket.
    ///
    /// # Errors
    /// [`DriverError::Spawn`], before anything is minted or spawned: [`ssh_env_name_refused`] or
    /// [`ssh_env_value_refused`] for a variable no environment carries, [`ssh_env_needs_stdin`]
    /// for a command given variables, [`ssh_staged_file_refused`] for a config that cannot be
    /// staged, a sentence for a `cwd` or ssh program that is not UTF-8.
    fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped> {
        let env: BTreeMap<String, String> = launch
            .env
            .iter()
            .filter(|(name, _)| !htui_core::secret::HTUI_OWN_ENV.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        if !stdin && !env.is_empty() {
            return Err(DriverError::Spawn(ssh_env_needs_stdin(&self.dest)));
        }
        if let Some(name) = env.keys().find(|name| !passable(name)) {
            return Err(DriverError::Spawn(ssh_env_name_refused(name)));
        }
        if let Some((name, _)) = env.iter().find(|(_, value)| value.contains('\0')) {
            return Err(DriverError::Spawn(ssh_env_value_refused(name)));
        }
        let workdir = cwd.to_str().ok_or_else(|| {
            DriverError::Spawn(format!(
                "the working directory {} on {} is not a UTF-8 path",
                escape_controls(&cwd.to_string_lossy()),
                self.describe()
            ))
        })?;
        let program = self.cli.program().to_str().ok_or_else(|| {
            DriverError::Spawn(format!(
                "the ssh program {} is not a UTF-8 path",
                escape_controls(&self.cli.program().to_string_lossy())
            ))
        })?;
        let files = if stdin {
            self.staged(&launch.args)?
        } else {
            Vec::new()
        };

        let hop_workdir = match &self.hop {
            Some(_) => Some(
                Path::new(RUN_ROOT)
                    .join(workdir)
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        DriverError::Spawn(format!(
                            "the working directory {} in {} is not a UTF-8 path",
                            escape_controls(workdir),
                            self.describe()
                        ))
                    })?,
            ),
            None => None,
        };

        let (token, dead) = self.mint();
        let mut command = String::new();
        for old in &dead {
            match &self.hop {
                Some(hop) => command.push_str(&format!(
                    "{} >/dev/null 2>&1; rm -f -- {}; ",
                    hop.exec_script(SSH_KILL_SCRIPT, "htui-kill", &[old, &hop.pid_dir]),
                    quote(&self.socket(old))
                )),
                None => command.push_str(&format!(
                    "sh -c {} htui-kill {} {} >/dev/null 2>&1; ",
                    quote(SSH_KILL_SCRIPT),
                    quote(old),
                    quote(&self.dir)
                )),
            }
        }
        match (&self.hop, hop_workdir) {
            (Some(hop), Some(workdir)) => {
                let mut words = vec!["exec".to_owned()];
                if stdin {
                    words.push("-i".to_owned());
                }
                words.extend([
                    "-w".to_owned(),
                    workdir,
                    hop.container.clone(),
                    "sh".to_owned(),
                    "-c".to_owned(),
                    SSH_SESSION_WRAPPER.to_owned(),
                    "htui-session".to_owned(),
                    token.clone(),
                    hop.pid_dir.clone(),
                    ".".to_owned(),
                ]);
                if stdin {
                    words.extend([
                        HELPER_PATH.to_owned(),
                        "target-session".to_owned(),
                        "--".to_owned(),
                    ]);
                }
                words.push(launch.command.clone());
                words.extend(launch.args.iter().cloned());
                command.push_str(&remote_docker_command(&words));
            }
            _ => {
                let mut words = vec![
                    "sh".to_owned(),
                    "-c".to_owned(),
                    quote(SSH_SESSION_WRAPPER),
                    "htui-session".to_owned(),
                    quote(&token),
                    quote(&self.dir),
                    quote(workdir),
                ];
                if stdin {
                    words.extend([
                        quote(&self.helper),
                        "target-session".to_owned(),
                        "--".to_owned(),
                    ]);
                }
                words.push(quote(&launch.command));
                words.extend(launch.args.iter().map(|arg| quote(arg)));
                command.push_str(&words.join(" "));
            }
        }

        let forwards: Vec<Forward> = match (&self.relay, stdin) {
            (Some(relay), true) => vec![Forward {
                remote: self.socket(&token),
                local: relay.clone(),
            }],
            _ => Vec::new(),
        };
        let preamble = stdin.then(|| StdinPreamble {
            env,
            unset: launch.env_remove.clone(),
            files,
            link: match (&self.relay, &self.address) {
                (Some(_), Some(address)) => Some(RelayLink {
                    address: address.clone(),
                    socket: self.linked_socket(&token),
                }),
                _ => None,
            },
        });
        let args = self
            .cli
            .session_argv(&self.dest, &forwards, &command, stdin);
        Ok(Wrapped {
            local: ResolvedLaunch {
                command: program.to_owned(),
                args,
                env: BTreeMap::new(),
                env_remove: Vec::new(),
            },
            local_cwd: self.local_dir.clone(),
            remote: Arc::new(SshRemote {
                cli: self.cli.clone(),
                dest: self.dest.clone(),
                run: self.run,
                socket: (!forwards.is_empty()).then(|| self.socket(&token)),
                token,
                dir: self.dir.clone(),
                tokens: Arc::clone(&self.tokens),
                hop: self.hop.clone(),
            }),
            preamble,
        })
    }

    /// ssh's own failure (an unknown or changed host key, a refused login or forward, a host
    /// that cannot be reached, a lost link) or the wrapper's (a working directory or program not
    /// there), as [`classify_exec`] tells it.
    ///
    /// With a [`ContainerHop`] (MOD-131 M3 P40): first the transport's rows on the raw stderr
    /// ([`transport_failure`]: ssh's own, the link lost once the session had started, no docker
    /// CLI, a daemon down or out of the login's reach), then docker's own on what docker said
    /// ([`docker_said`]) without the docker wrapper's exit line
    /// ([`crate::docker::cli::classify_exec`]: the container gone or stopped, a program not in
    /// it, any other exec that never started).
    fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
        match &self.hop {
            Some(hop) => transport_failure(code, stderr, &self.dest)
                .or_else(|| {
                    crate::docker::cli::classify_exec(
                        code,
                        &strip_exited(docker_said(stderr)),
                        &hop.container,
                    )
                })
                .map(|err| err.to_string()),
            None => classify_exec(code, stderr, &self.dest).map(|err| err.to_string()),
        }
    }

    fn relay_missing(&self) -> String {
        ssh_relay_not_open(&self.dest)
    }
}

/// How an [`SshLauncher`] launch is stopped on its remote (plan P27): an exec through the shared
/// master of [`SSH_SIGNAL_SCRIPT`] or [`SSH_KILL_SCRIPT`] on the group its wrapper recorded under the
/// token, under [`KILL_TIMEOUT`]. With a [`ContainerHop`] the script runs in the container,
/// `docker exec <container> sh -c <script> … <pid_dir>` through [`REMOTE_DOCKER_WRAPPER`](super::remote_docker::REMOTE_DOCKER_WRAPPER), and the
/// kill then removes the host's socket. A failure is a warning, never an error, and nothing is
/// recorded: the run's next sweep kills what a failed kill left.
///
/// Dropping it removes its token from the [`LiveTokens`].
#[derive(Debug)]
pub struct SshRemote {
    cli: SshCli,
    dest: SshDest,
    run: RunId,
    token: String,
    dir: String,
    /// The process's forward, removed by the kill.
    socket: Option<String>,
    tokens: Arc<LiveTokens>,
    /// The container the process runs in.
    hop: Option<ContainerHop>,
}

impl SshRemote {
    /// The token naming the launch's pid file.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// One stop exec, `command`, best effort.
    async fn stop(&self, what: &'static str, command: &str) {
        let spec = ExecSpec {
            verb: what,
            argv: self.cli.exec_argv(&self.dest, &[], command),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: KILL_TIMEOUT,
        };
        match self.cli.run_spec(&spec).await {
            Ok(out) if out.ok() => {}
            Ok(out) => tracing::warn!(
                dest = %self.dest,
                what,
                code = ?out.code,
                stderr = %escape_controls(out.stderr.trim()),
                "the stop on the ssh target failed; the run's next open sweeps what it left"
            ),
            Err(error) => tracing::warn!(
                dest = %self.dest,
                what,
                %error,
                "the stop on the ssh target did not run; the run's next open sweeps what it left"
            ),
        }
    }
}

impl RemoteStop for SshRemote {
    fn signal(&self, signal: StopSignal) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            let name = match signal {
                StopSignal::Interrupt => "INT",
                StopSignal::Terminate => "TERM",
            };
            let command = match &self.hop {
                Some(hop) => hop.exec_script(
                    SSH_SIGNAL_SCRIPT,
                    "htui-signal",
                    &[&self.token, name, &hop.pid_dir],
                ),
                None => format!(
                    "sh -c {} htui-signal {} {name} {}",
                    quote(SSH_SIGNAL_SCRIPT),
                    quote(&self.token),
                    quote(&self.dir)
                ),
            };
            self.stop("signal", &command).await;
            Ok(())
        })
    }

    fn kill(&self) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            let mut command = match &self.hop {
                Some(hop) => {
                    hop.exec_script(SSH_KILL_SCRIPT, "htui-kill", &[&self.token, &hop.pid_dir])
                }
                None => format!(
                    "sh -c {} htui-kill {} {}",
                    quote(SSH_KILL_SCRIPT),
                    quote(&self.token),
                    quote(&self.dir)
                ),
            };
            if let Some(socket) = &self.socket {
                command.push_str(&format!("; s=$?; rm -f -- {}; exit $s", quote(socket)));
            }
            self.stop("kill", &command).await;
            Ok(())
        })
    }
}

impl Drop for SshRemote {
    fn drop(&mut self) {
        self.tokens.remove(self.run, &self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::passable;

    #[test]
    fn a_passable_name_is_not_empty_and_holds_no_equals_or_nul() {
        assert!(passable("HTUI_SESSION"));
        assert!(passable("a.b-c"));
        assert!(!passable(""));
        assert!(!passable("A=B"));
        assert!(!passable("A\0B"));
    }
}
