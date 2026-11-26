//! A fake docker CLI for tests without a daemon (MOD-44 plan P16).
//!
//! [`FAKE_DOCKER`] is a POSIX `sh` script that keeps its state in the directory it lives in:
//!
//! - `containers/<name>`: `status <status>`, `image <image>`, `label <key>=<value>` and
//!   `volume <volume> <path>` lines;
//! - `volumes/<name>`: `label <key>=<value>` lines;
//! - `vdata/<name>`: the contents of a volume no container mounts (see `rm` below);
//! - `images/<ref>` and `pullable/<ref>`: the image ID (`/` in a ref written `%2F`, `%` `%25`);
//! - `fail/<subcommand>`: a one-shot failure, its exit code on the first line and its stderr
//!   after; `<subcommand>` is the first argument (`exec`) or the first two (`container inspect`);
//! - `helper`: an optional executable that stands in for [`HELPER_PATH`](super::HELPER_PATH);
//! - `calls.log`: every call's arguments, `\x1f` between them and `\x1e` after the last;
//! - `<name>/`: a container's filesystem. `exec -w <dir>` runs in `<root>/<name><dir>`, with
//!   `HOME` at `<root>/<name>/home/htui` and `TMPDIR` at `<root>/<name>/tmp`; the wrappers' pid
//!   files (`/tmp/htui-exec-…`, written in any argument at a word's start: its start, or after
//!   `=`, a space or a quote) are `<root>/<name>/tmp/htui-exec-…`, so each container keeps its
//!   own whatever `TMPDIR` an exec is given. A path the fake ssh already moved into its host's
//!   `tmp` (`<host>/tmp/htui-exec-…`, MOD-131 plan P47) is left there, so a wrapper and its kill
//!   exec over ssh meet in it. An argument starting `/opt/htui/.htui` (a remote run's session
//!   directory) is `<root>/<name>/opt/htui/.htui…`, where `run -d` put its bind. Its volumes'
//!   contents live there too. `rm` removes the directory with the container, after moving out
//!   each volume no other container mounts to `vdata/<volume>`; `run -d` moves it back in and
//!   `volume rm` deletes it, so a container made again over a kept volume finds its contents
//!   (MOD-44 P24), and a removed run leaves nothing behind.
//! - `run -d --mount type=bind,src=S,dst=D` makes `<root>/<name>D` a symlink to `S`.
//! - `userns`: an optional `rootless` or `userns` ([`FakeDocker::user_namespace`]), which
//!   `info --format …` adds as `name=<it>` to the daemon's security options,
//!   `["name=seccomp,profile=builtin"]` (a JSON array when the format says `json`, else
//!   `[name=seccomp,profile=builtin]` as a Go template prints it).
//! - `exec -e NAME` (MOD-44 P35): an exec given any `-e` runs under `env -i` with `HOME`,
//!   `TMPDIR`, `PATH` and the named variables read from the fake's own environment (a name `sh`
//!   cannot read is not passed; a named `HOME` or `TMPDIR` is the client's, as docker's is);
//!   `-e NAME=VALUE` sets the value. Without `-e` the exec inherits the fake's environment, less
//!   `XDG_DATA_HOME` and `HTUI_AGENTS_ROOT` (MOD-131 M4 P63), so a real helper in a container
//!   never resolves the test runner's data directory.
//!
//! It implements `run -d`, `start`, `rm`, `container inspect`, `image inspect`, `pull`,
//! `volume create|rm|ls`, `ps`, `info` and `exec`, answering docker's own messages for a missing
//! or stopped container, a missing image and a name conflict. `exec` answers `chown` with 0 and runs
//! anything else under `setsid -w` (util-linux), as runc gives the command a session and group of
//! its own; stdin reaches the command only with `-i`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../../../tests/rust/write_executable.rs"]
mod write_executable;

/// The fake docker CLI: a POSIX `sh` script, written by [`FakeDocker::new`].
pub const FAKE_DOCKER: &str = r#"#!/bin/sh
# htui's fake docker CLI (htui_agent::docker::testkit): its state lives beside it.
root=$(cd "$(dirname "$0")" && pwd -P) || exit 125
US=$(printf '\037')
RS=$(printf '\036')
NL='
'
# The wrappers' fixed pid directory and name prefix inside a container (see `exec`).
PIDS=/tmp/htui-exec-
# A remote run's session directory inside a container (MOD-131 plan A1).
SESSION=/opt/htui/.htui

rec=
first=1
for a do
  if [ "$first" = 1 ]; then rec=$a; first=0; else rec=$rec$US$a; fi
done
printf '%s%s' "$rec" "$RS" >>"$root/calls.log"

enc() { printf '%s' "$1" | sed 's/%/%25/g; s#/#%2F#g'; }
cfile() { printf '%s/containers/%s' "$root" "$1"; }
cid() { printf '%s' "$1" | sha256sum | cut -c1-12; }
status_of() { sed -n 's/^status //p' "$(cfile "$1")"; }
set_status() {
  f=$(cfile "$1")
  sed "s/^status .*/status $2/" "$f" >"$f.tmp.$$" && mv "$f.tmp.$$" "$f"
}
label_of() { awk -v p="label $2=" 'index($0, p) == 1 { print substr($0, length(p) + 1); exit }' "$1"; }
msrc() { printf '%s' "$1" | tr ',' '\n' | sed -n 's/^src=//p; s/^source=//p'; }
mdst() { printf '%s' "$1" | tr ',' '\n' | sed -n 's/^dst=//p; s/^destination=//p; s/^target=//p'; }
# keep_volumes NAME FILE: moves each volume of container NAME that no other container mounts out
# of its filesystem, to vdata/<volume>, before the container is removed.
keep_volumes() {
  sed -n 's/^volume //p' "$2" | while IFS=' ' read -r vol dst; do
    [ -d "$root/$1$dst" ] || continue
    shared=
    for g in "$root/containers"/*; do
      [ -f "$g" ] && [ "$g" != "$2" ] || continue
      case $g in *.tmp.*) continue ;; esac
      grep -q "^volume $vol " "$g" && shared=1
    done
    [ -z "$shared" ] || continue
    mkdir -p "$root/vdata"
    rm -rf "${root:?}/vdata/$vol"
    mv "$root/$1$dst" "$root/vdata/$vol"
  done
}
no_such_container() {
  printf 'Error response from daemon: No such container: %s\n' "$1" >&2
  exit 1
}

take_fail() {
  f="$root/fail/$1"
  [ -f "$f" ] || return 0
  mv "$f" "$f.$$" 2>/dev/null || return 0
  code=$(sed -n 1p "$f.$$")
  sed 1d "$f.$$" >&2
  rm -f "$f.$$"
  exit "$code"
}
[ $# -ge 2 ] && take_fail "$1 $2"
[ $# -ge 1 ] && take_fail "$1"

# matches FILE NAME STATUS: whether FILE passes every --filter in $filters.
matches() {
  printf '%s' "$filters" | while IFS= read -r want; do
    [ -n "$want" ] || continue
    case $want in
      label=*=*)
        kv=${want#label=}
        grep -qxF "label $kv" "$1" || exit 1 ;;
      label=*)
        k=${want#label=}
        awk -v p="label $k=" 'index($0, p) == 1 { f = 1 } END { exit !f }' "$1" || exit 1 ;;
      name=*)
        case $2 in *"${want#name=}"*) ;; *) exit 1 ;; esac ;;
      status=*)
        [ "$3" = "${want#status=}" ] || exit 1 ;;
    esac
  done
}

# show FILE NAME STATUS: one line in $format.
show() {
  case $format in
    '{{.Label "'*'"}}')
      k=${format#'{{.Label "'}
      k=${k%'"}}'}
      label_of "$1" "$k" ;;
    *) printf '%s\n' "$2" ;;
  esac
}

# list DIR ALL: the entries of DIR that pass $filters, in $format.
list() {
  for f in "$root/$1"/*; do
    [ -f "$f" ] || continue
    case $f in *.tmp.*) continue ;; esac
    n=${f##*/}
    s=$(sed -n 's/^status //p' "$f")
    if [ "$1" = containers ] && [ "$2" != 1 ] && [ "$s" != running ]; then continue; fi
    matches "$f" "$n" "$s" || continue
    show "$f" "$n" "$s"
  done
  exit 0
}

image_id() {
  f="$root/images/$(enc "$1")"
  if [ -f "$f" ]; then printf '%s\n' "$(cat "$f")"; return 0; fi
  for f in "$root/images"/*; do
    [ -f "$f" ] || continue
    [ "$(cat "$f")" = "$1" ] && { printf '%s\n' "$1"; return 0; }
  done
  return 1
}

cmd_run() {
  name=; labels=; image=; pull=missing; mounts=
  while [ $# -gt 0 ]; do
    case $1 in
      --name) name=$2; shift 2 ;;
      --label|-l) labels=$labels$2$NL; shift 2 ;;
      --pull) pull=$2; shift 2 ;;
      --mount) mounts=$mounts$2$NL; shift 2 ;;
      --user|-u|-e|--env|--entrypoint|-w|--workdir|-v|--volume|--network|--hostname) shift 2 ;;
      -*) shift ;;
      *) image=$1; shift; break ;;
    esac
  done
  [ -n "$image" ] || { echo 'docker: "run" requires at least 1 argument.' >&2; exit 125; }
  if ! image_id "$image" >/dev/null; then
    p="$root/pullable/$(enc "$image")"
    if [ "$pull" != never ] && [ -f "$p" ]; then
      cp "$p" "$root/images/$(enc "$image")"
    else
      printf 'docker: Error response from daemon: No such image: %s.\n' "$image" >&2
      exit 125
    fi
  fi
  [ -n "$name" ] || name=fake-$(cid "$image$$")
  f=$(cfile "$name")
  if [ -f "$f" ]; then
    printf 'docker: Error response from daemon: Conflict. The container name "/%s" is already in use by container "%s". You have to remove (or rename) that container to be able to reuse that name.\n' "$name" "$(cid "$name")" >&2
    exit 125
  fi
  {
    echo "status running"
    echo "image $image"
    printf '%s' "$labels" | while IFS= read -r l; do [ -n "$l" ] && echo "label $l"; done
    printf '%s' "$mounts" | while IFS= read -r m; do
      case $m in type=volume,*) echo "volume $(msrc "$m") $(mdst "$m")" ;; esac
    done
  } >"$f.tmp.$$" && mv "$f.tmp.$$" "$f"
  mkdir -p "$root/$name"
  printf '%s' "$mounts" | while IFS= read -r m; do
    src=$(msrc "$m")
    dst=$(mdst "$m")
    case $m in
      type=volume,*)
        [ -f "$root/volumes/$src" ] || : >"$root/volumes/$src"
        if [ -d "$root/vdata/$src" ] && [ ! -e "$root/$name$dst" ]; then
          mkdir -p "$(dirname "$root/$name$dst")"
          mv "$root/vdata/$src" "$root/$name$dst"
        else
          mkdir -p "$root/$name$dst"
        fi ;;
      type=bind,*)
        mkdir -p "$(dirname "$root/$name$dst")"
        ln -sfn "$src" "$root/$name$dst" ;;
    esac
  done
  cid "$name"
  echo
}

cmd_start() {
  for n do
    [ -f "$(cfile "$n")" ] || {
      printf 'Error response from daemon: No such container: %s\nError: failed to start containers: %s\n' "$n" "$n" >&2
      exit 1
    }
    set_status "$n" running
    printf '%s\n' "$n"
  done
}

cmd_rm() {
  force=
  while [ $# -gt 0 ]; do
    case $1 in -f|--force) force=1; shift ;; -*) shift ;; *) break ;; esac
  done
  for n do
    f=$(cfile "$n")
    if [ -f "$f" ]; then
      keep_volumes "$n" "$f"
      rm -f "$f"
      rm -rf "${root:?}/$n"
      printf '%s\n' "$n"
    elif [ -z "$force" ]; then
      no_such_container "$n"
    fi
  done
}

cmd_container_inspect() {
  format='{{.State.Status}}'
  while [ $# -gt 0 ]; do
    case $1 in -f|--format) format=$2; shift 2 ;; -*) shift ;; *) break ;; esac
  done
  for n do
    f=$(cfile "$n")
    [ -f "$f" ] || no_such_container "$n"
    case $format in
      '{{.State.Status}}') status_of "$n" ;;
      '{{.Config.Image}}'|'{{.Image}}') sed -n 's/^image //p' "$f" ;;
      '{{index .Config.Labels "'*'"}}')
        k=${format#'{{index .Config.Labels "'}
        label_of "$f" "${k%'"}}'}" ;;
      *) printf '%s\n' "$n" ;;
    esac
  done
}

cmd_image_inspect() {
  while [ $# -gt 0 ]; do
    case $1 in -f|--format) shift 2 ;; -*) shift ;; *) break ;; esac
  done
  image_id "$1" && exit 0
  printf 'Error response from daemon: No such image: %s\n' "$1" >&2
  exit 1
}

cmd_pull() {
  p="$root/pullable/$(enc "$1")"
  [ -f "$p" ] || {
    printf "Error response from daemon: pull access denied for %s, repository does not exist or may require 'docker login'\n" "$1" >&2
    exit 1
  }
  cp "$p" "$root/images/$(enc "$1")"
  printf 'Status: Downloaded newer image for %s\n%s\n' "$1" "$1"
}

cmd_volume() {
  sub=$1; shift
  case $sub in
    create)
      labels=
      while [ $# -gt 0 ]; do
        case $1 in
          --label|-l) labels=$labels$2$NL; shift 2 ;;
          -d|--driver|-o|--opt) shift 2 ;;
          -*) shift ;;
          *) break ;;
        esac
      done
      f="$root/volumes/$1"
      [ -f "$f" ] || {
        printf '%s' "$labels" | while IFS= read -r l; do [ -n "$l" ] && echo "label $l"; done >"$f.tmp.$$"
        mv "$f.tmp.$$" "$f"
      }
      printf '%s\n' "$1" ;;
    rm)
      force=
      while [ $# -gt 0 ]; do
        case $1 in -f|--force) force=1; shift ;; -*) shift ;; *) break ;; esac
      done
      for n do
        if [ -f "$root/volumes/$n" ]; then
          rm -f "$root/volumes/$n"
          rm -rf "${root:?}/vdata/$n"
          printf '%s\n' "$n"
        elif [ -z "$force" ]; then
          printf 'Error response from daemon: get %s: no such volume\n' "$n" >&2
          exit 1
        fi
      done ;;
    ls)
      filters=; format=
      while [ $# -gt 0 ]; do
        case $1 in
          --filter|-f) filters=$filters$2$NL; shift 2 ;;
          --format) format=$2; shift 2 ;;
          *) shift ;;
        esac
      done
      list volumes 1 ;;
    *) printf 'docker: unknown volume command: %s\n' "$sub" >&2; exit 1 ;;
  esac
}

cmd_ps() {
  filters=; format=; all=
  while [ $# -gt 0 ]; do
    case $1 in
      -a|--all) all=1; shift ;;
      --filter|-f) filters=$filters$2$NL; shift 2 ;;
      --format) format=$2; shift 2 ;;
      *) shift ;;
    esac
  done
  list containers "$all"
}

cmd_info() {
  format=
  while [ $# -gt 0 ]; do
    case $1 in -f|--format) format=$2; shift 2 ;; *) shift ;; esac
  done
  ns=
  [ -f "$root/userns" ] && ns=$(cat "$root/userns")
  case $format in
    *json*)
      if [ -n "$ns" ]; then
        printf '["name=seccomp,profile=builtin","name=%s"]\n' "$ns"
      else
        printf '["name=seccomp,profile=builtin"]\n'
      fi ;;
    *)
      if [ -n "$ns" ]; then
        printf '[name=seccomp,profile=builtin name=%s]\n' "$ns"
      else
        printf '[name=seccomp,profile=builtin]\n'
      fi ;;
  esac
}

cmd_exec() {
  stdin=; dir=; envs=
  while [ $# -gt 0 ]; do
    case $1 in
      -i|--interactive|-it|-ti) stdin=1; shift ;;
      -t|--tty|-d|--detach|--privileged) shift ;;
      -w|--workdir) dir=$2; shift 2 ;;
      -e|--env) envs=$envs$2$NL; shift 2 ;;
      -u|--user|--env-file) shift 2 ;;
      -*) printf 'unknown flag: %s\n' "$1" >&2; exit 125 ;;
      *) break ;;
    esac
  done
  ctr=$1
  shift
  [ -f "$(cfile "$ctr")" ] || no_such_container "$ctr"
  case $(status_of "$ctr") in
    running) ;;
    paused)
      printf 'Error response from daemon: Container %s is paused, unpause the container before exec\n' "$(cid "$ctr")" >&2
      exit 1 ;;
    *)
      printf 'Error response from daemon: container %s is not running\n' "$(cid "$ctr")" >&2
      exit 1 ;;
  esac
  [ $# -gt 0 ] || { echo 'docker: "exec" requires at least 2 arguments.' >&2; exit 1; }
  [ "$1" = chown ] && exit 0
  base=$root/$ctr
  mkdir -p "$base/tmp" "$base/home/htui" "$base$dir"
  cd "$base$dir" || exit 126
  for a do
    shift
    [ "$a" = /opt/htui/bin/htui ] && a=$root/helper
    case $a in
      "$SESSION"|"$SESSION"/*) a=$base$a ;;
    esac
    # Only at a word's start: a path the fake ssh moved into its host's tmp stays there.
    case $a in
      *"$PIDS"*) a=$(printf '%s\n' "$a" | sed -E "s#(^|[= '\"])$PIDS#\\1$base$PIDS#g") ;;
    esac
    set -- "$@" "$a"
  done
  set -- setsid -w "$@"
  # The named values are the client's own, read before HOME and TMPDIR are the container's.
  if [ -n "$envs" ]; then
    while IFS= read -r e; do
      case $e in
        *=*) set -- "$e" "$@" ;;
        ''|[0-9]*|*[!A-Za-z0-9_]*) ;;
        *) if eval "[ \"\${$e+set}\" = set ]"; then eval "set -- \"$e=\${$e}\" \"\$@\""; fi ;;
      esac
    done <<EOF
$envs
EOF
  fi
  # The container's environment is not this box's: an install root of the test runner's never
  # reaches it (a named -e value was read above).
  unset XDG_DATA_HOME HTUI_AGENTS_ROOT
  HOME=$base/home/htui
  TMPDIR=$base/tmp
  export HOME TMPDIR
  if [ -n "$envs" ]; then
    set -- env -i "HOME=$HOME" "TMPDIR=$TMPDIR" "PATH=$PATH" "$@"
  fi
  if [ -n "$stdin" ]; then
    exec "$@"
  fi
  exec "$@" </dev/null
}

[ $# -gt 0 ] || { echo 'usage: docker COMMAND' >&2; exit 1; }
sub=$1
shift
case $sub in
  run) cmd_run "$@" ;;
  start) cmd_start "$@" ;;
  rm) cmd_rm "$@" ;;
  container)
    s=$1; shift
    case $s in
      inspect) cmd_container_inspect "$@" ;;
      *) printf 'docker: unknown container command: %s\n' "$s" >&2; exit 1 ;;
    esac ;;
  inspect) cmd_container_inspect "$@" ;;
  image)
    s=$1; shift
    case $s in
      inspect) cmd_image_inspect "$@" ;;
      *) printf 'docker: unknown image command: %s\n' "$s" >&2; exit 1 ;;
    esac ;;
  pull) cmd_pull "$@" ;;
  volume) cmd_volume "$@" ;;
  ps) cmd_ps "$@" ;;
  info) cmd_info "$@" ;;
  exec) cmd_exec "$@" ;;
  *) printf 'docker: unknown command: docker %s\n' "$sub" >&2; exit 1 ;;
esac
"#;

/// The fake docker CLI in a directory of its own; see the module docs for what it keeps there.
#[derive(Debug, Clone)]
pub struct FakeDocker {
    root: PathBuf,
}

impl FakeDocker {
    /// Writes [`FAKE_DOCKER`] as `<dir>/docker`, creating `dir` and its state directories.
    ///
    /// # Panics
    /// When a directory or the script cannot be written.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let root: PathBuf = dir.into();
        for sub in [
            "containers",
            "volumes",
            "vdata",
            "images",
            "pullable",
            "fail",
        ] {
            std::fs::create_dir_all(root.join(sub)).expect("create the fake docker's state");
        }
        write_executable::write_executable(&root.join("docker"), FAKE_DOCKER);
        Self { root }
    }

    /// The directory the fake keeps its state in.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The fake `docker` executable.
    #[must_use]
    pub fn program(&self) -> PathBuf {
        self.root.join("docker")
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
            Err(err) => panic!("read the fake docker's call log: {err}"),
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

    /// An image present on this box: `reference` resolves to `id`.
    pub fn add_image(&self, reference: &str, id: &str) {
        self.write(&self.root.join("images").join(encode(reference)), id);
    }

    /// An image `pull` can fetch: `reference` then resolves to `id`.
    pub fn pullable(&self, reference: &str, id: &str) {
        self.write(&self.root.join("pullable").join(encode(reference)), id);
    }

    /// Sets `container`'s status (`running`, `exited`, `created`, `paused`), creating it with no
    /// labels when it is absent.
    ///
    /// # Panics
    /// When its state cannot be read or written.
    pub fn set_status(&self, container: &str, status: &str) {
        let path = self.container_file(container);
        let kept: Vec<String> = match std::fs::read_to_string(&path) {
            Ok(text) => text
                .lines()
                .filter(|line| !line.starts_with("status "))
                .map(str::to_owned)
                .collect(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                vec!["image fake".to_owned()]
            }
            Err(err) => panic!("read the fake container {container}: {err}"),
        };
        let mut text = format!("status {status}\n");
        for line in kept {
            text.push_str(&line);
            text.push('\n');
        }
        std::fs::create_dir_all(self.container_dir(container)).expect("the container's directory");
        self.write(&path, &text);
    }

    /// `container`'s status, `None` when it does not exist.
    #[must_use]
    pub fn status(&self, container: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.container_file(container)).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("status "))
            .map(str::to_owned)
    }

    /// `container`'s labels, in the order they were given; empty when it does not exist.
    #[must_use]
    pub fn labels(&self, container: &str) -> Vec<(String, String)> {
        labels_in(&self.container_file(container))
    }

    /// The volumes that exist, by name, sorted.
    #[must_use]
    pub fn volumes(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join("volumes"))
            .map(|dir| {
                dir.filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .filter(|name| !name.contains(".tmp."))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// `volume`'s labels; empty when it does not exist.
    #[must_use]
    pub fn volume_labels(&self, volume: &str) -> Vec<(String, String)> {
        labels_in(&self.root.join("volumes").join(volume))
    }

    /// The next call whose subcommand is `sub` (`exec`, or two words: `container inspect`)
    /// exits `code` with `stderr`, and does nothing else. One-shot.
    pub fn fail_next(&self, sub: &str, code: i32, stderr: &str) {
        self.write(
            &self.root.join("fail").join(sub),
            &format!("{code}\n{stderr}"),
        );
    }

    /// The daemon maps container users to other ids: `kind` (`rootless` or `userns`) joins what
    /// `info` says of its security options as `name=<kind>`.
    pub fn user_namespace(&self, kind: &str) {
        self.write(&self.root.join("userns"), kind);
    }

    /// The executable an exec of [`HELPER_PATH`](super::HELPER_PATH) runs instead.
    pub fn helper(&self, script: &str) {
        write_executable::write_executable(&self.root.join("helper"), script);
    }

    /// `container`'s filesystem on this box: `exec -w /htui` runs in `<this>/htui`.
    #[must_use]
    pub fn container_dir(&self, container: &str) -> PathBuf {
        self.root.join(container)
    }

    fn container_file(&self, container: &str) -> PathBuf {
        self.root.join("containers").join(container)
    }

    /// Writes `path` whole through a rename, so the script never reads half of it.
    fn write(&self, path: &Path, text: &str) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = path
            .file_name()
            .expect("a state file has a name")
            .to_string_lossy();
        let tmp = path.with_file_name(format!(
            "{name}.tmp.{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&tmp, text).expect("write the fake docker's state");
        std::fs::rename(&tmp, path).expect("move the fake docker's state into place");
    }
}

fn labels_in(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix("label "))
        .filter_map(|label| label.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// A reference as a file name: `%` as `%25`, `/` as `%2F` (the script's `enc`).
fn encode(reference: &str) -> String {
    reference.replace('%', "%25").replace('/', "%2F")
}
