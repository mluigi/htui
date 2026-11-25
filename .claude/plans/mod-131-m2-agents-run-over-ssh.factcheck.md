# MOD-131 M2 — fact-check and architect findings (2026-11-25)

Input for amending `.claude/plans/mod-131-m2-agents-run-over-ssh.plan.md`. Three fact-check slices (htui-agent;
htui-orch + htui-worker; htui-core/store/htui/live) and one code-architect design review.

## Maintainer decision

**OQ-1 answered (2026-11-25): memfd, file as fallback.** The CLI `--mcp-config` text (always holds the relay token, and
a bound server's env when present) is staged by the helper into a `memfd_create` fd (rustix `fs`, already a unix dep of
the `htui` crate — verify), kept open by the helper and not inherited by the child; `there` becomes a symlink to
`/proc/<helper pid>/fd/<n>`. Argv unchanged, `.json` name kept, no bytes on disk, the fd dies with the helper even on
SIGKILL; the leftover symlink holds no secret. Fallback: the 0600 file in the run's 0700 `.htui` dir for the session's
life, used only if the live host check shows a CLI cannot open the `/proc` path (a CLI that `realpath()`s then opens).
Owed on the host: run a real CLI (claude) through the memfd path. OQ-1's text, Summary and Acceptance must say the
token is in the config for **every** CLI session, not only bound-server ones.

## Falsified claims → amendments

### htui-agent
1. **P22/T2 macros**: `wrapper_tail!`'s arm is `($pid:literal, $end:literal)` (`docker.rs:36-50`); passing
   `ssh_pid_line!()` fails (`no rules expected`). Fix without touching `docker.rs`: one `ssh_wrapper_tail!()` macro in
   `ssh/channel.rs` expanding to `crate::docker::wrapper_tail!(<pid literal>, <exit literal>)`, used by both
   `SSH_EXEC_WRAPPER` and `SSH_SESSION_WRAPPER` (the pattern of the zero-arg `wrapper_tail!()` arm).
2. **Patterns row / T3 `Placing`** (`target_docker.rs:161`, `start` `:177`): it runs `wrapped.local` with
   `tokio::process::Command` and `Stdio::null()`; `spawn_wrapped` does not exist yet. The ssh twin in `target_ssh.rs`
   must call `placement::spawn_wrapped(wrapped)` so the preamble crosses.
3. **R-SEC-2 citation**: the session client's env is stripped of `HTUI_OWN_ENV` by `spawn_supervised`
   (`launch.rs:1407`); `ssh/cli.rs:207` covers channel execs only.
4. **P28/T3**: `host.rs`'s `exec`/`call`/`resolve_home` turn every `ChannelError` into `String`; T3 must carry
   `ChannelError` inside `host.rs` so `open` can tell `Unreachable` apart. `ensure_helper`'s public signature stays
   (called from `ssh/probe.rs:130`).
5. **P24/P28**: `ensure_helper` answers a relative `HelperBinary::remote_path()`; absolute = `<home>/` + it.
6. **Ownership**: the 6 `ssh.rs` sentences of P34 (incl. `ssh_run_path_too_long`, `target_unreachable_from`, used by
   T3) are added in T2 — name them all in T2's "Add" list.
7. **P21 order** (also architect must): `spawn_wrapped` = `encode` (blocking pool) → `launch::spawn` →
   `with_remote(remote)` → `write_stdin`. A refused preamble (>1 MiB staged file, `..` path) is refused before any
   spawn; a write failure drops a `Spawned` that already carries its remote kill.

### htui-orch / htui-worker
8. **P22 relative cwd after a restart**: a run past prepare re-places without opening (`prepare_stage` returns early
   on `Done`, `engine/target.rs:243`; `place_read` `:1198-1218` calls `targets.place` before `targets.open`;
   `ChannelTargets::make_place` caches the root once; `ssh_targets` answers an empty root until `home_of` is cached), so
   `ChannelIsolator` hands `htui-runs/<run>/steps/<step>` (relative). **Decision: fix (b)** — `SshLauncher::wrap`
   accepts a relative cwd and resolves it against the login directory (the wrapper's `cd` already runs from `$HOME`);
   P22 reads "absolute, or relative to the login directory". Add a T3 `target_ssh` case: a fresh `SshHost` meets a run
   whose prepare is `Done` and its session starts.
9. **T3 docker missing-relay pin**: no test pins `relay_not_mounted`'s text. T3 adds a `target_docker` case pinning
   `relay_not_mounted("container htui-run-<run>")` for a docker place whose relay source fails, written and green
   **before** the `relay_missing` swap. Add `crates/htui-orch/tests/it/target_docker.rs` to T3's files.
10. **P29 `KindTargets::held`**: answering `Ok` when one side fails breaks MOD-44 R1 C-M2's warn-once streak in
    `run_host_sweep` (`runtime.rs:2667`, pinned by `run_hosts::a_failing_held_warns_once_then_debugs` `:644`).
    **Decision**: `KindTargets` keeps a per-side warn-once streak (warn on the first failure of a streak, debug after,
    reset on success) and answers the union of the healthy sides; a `target_kinds` case: a failing docker side answers
    `Ok(ssh's runs)` and logs no WARN on its second call.
11. **P29 defaulted methods**: `KindTargets` overrides `place_held` and `session` explicitly (default `place_held` calls
    `self.place` → keeps a place with a session, breaks R1 O-M1; default `session` answers the stale `place.session`).
    No recorded kind → `session` answers `place.session.clone()`. Record the run's kind from every verb carrying a
    binding (incl. `place`, `place_held`, `clone_path`); `held()` dedups the union.
12. **P24 wording**: `ChannelTargets::place_of` also mints a session id, unused, when it first makes a run's place — a
    test counting minted ids / `.addr` paths must expect it.
13. **P28 wording**: an open refused before a session is a spawn failure, **or** `IsolateError::Refused` when the walk
    reads an uncached place (`place_read` `:1214-1216`).

### htui-core / htui / live
14. **T5 missing pin**: `crates/htui/tests/it/target_settings.rs` `ssh_probe_error_and_an_unknown_prober` (`:1804`,
    assert `:1822-1825`) checks the `probe error` row, which `ssh_rows` (`src/ui/tabs/settings/targets.rs:1292-1294`)
    shows only while `Planned`. Decide: keep the `probe error` row for ssh when status is `Unreachable` from a probe
    error (change the condition), or move the assertion; say how the `ssh_probe_error` snapshot changes.
15. **T5 owned files**: add `crates/htui/src/ui/tabs/settings/targets.rs` (doc `:1267-1269`, condition `:1292-1294`)
    and `crates/htui/src/target_settings.rs` (`check_add_ssh` doc `:488-492`; `why` `:150-178` answers
    `no container box yet · <p> probes it` for an unbound ssh target — give ssh its own sentence, e.g.
    `no box yet · <p> probes it`, and update the doc `:150-160`). Add both to Files to change.
16. **T5 stale docs**: `crates/htui-core/src/store/conformance.rs:51739-51743` (test doc), `crates/htui/tests/it/ssh_live.rs:52`.
17. **T5 check**: replace the insta line with `cargo insta test -p htui --all-features --test it -- target_settings::`
    then `cargo insta pending-snapshots -p htui` (no `--unreferenced reject` on a filtered run). Add the Pg conformance
    run when `HTUI_TEST_DATABASE_URL` is set: `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`.
    Note: the list rows `devbox  ssh  planned` in the four ssh snapshots change too (status widths).
18. **T4**: own `main.rs`'s `only_mcp_skips_the_teardown_grace` (`:284`) — rename, assert
    `grace(&["htui","target-session","--","true"]) == Duration::ZERO`; update `main`'s exit-code doc (`:9-16`).
19. **P26 step 4**: `editor.rs:561` `Interrupts` is private and holds SIGINT/SIGQUIT (not SIGTERM). The helper holds
    SIGINT and SIGTERM with its own `tokio::signal::unix::signal` listeners, mirroring `Interrupts`, not reusing it.
20. **T6 recipe**: run the fetch in a subshell so cargo runs from the repo:
    `(mkdir -p /tmp/sshdeb && cd /tmp/sshdeb && for u in …; do curl -fsSO "http://archive.ubuntu.com/ubuntu/$u"; done && for d in *.deb; do dpkg-deb -x "$d" root; done)`.
    Fetch verified reachable 2026-11-25 (client 908,792 B, server 511,546 B, libwrap0 47,874 B; `OpenSSH_9.6p1 Ubuntu-3ubuntu13.20`).
    Filter `-E 'binary(it) and test(/^ssh_live::/)'`; `spike.sh:4` not `:3-4`.

### Stale lines (symbols right)
`target.rs` owner doc `:397-409`, `every_kind_…` `:839`; `editor.rs` `Interrupts` `:561`; `verify.rs` `PlacedShell`
struct `:746` (`spawn` `:758`); `engine.rs` relayed `:11751-11760`; `htui-mcp/src/host.rs` `relayed` `:534`;
`runtime.rs` `singletons` `:605`; `run_hosts.rs` `:206-244`; `target_docker.rs` `Placing` `:161`;
`.config/nextest.toml` `live-ssh` `:50-52`; `box_.rs` `hostname` `:399`; `conformance.rs` (htui-core, not htui-store)
`fn` `:51744`.

## Architect deltas (code-architect review)

- **MUST — P27 orphan rule → live-token set.** "Orphans = tokens whose kill failed" misses a dropped link (`ChildGuard::release`
  drops the child without `RemoteStop::kill`, nothing recorded), a kill racing the pid file, and must not kill live
  fan-out siblings. Replace `Orphans` with `Tokens = Mutex<BTreeMap<RunId, BTreeSet<String>>>` shared by `SshHost`
  and its launchers: `SshLauncher::wrap` adds the token (sessions, `command_run`, `is_dir`); `impl Drop for SshRemote`
  removes it. Rule: every `open` of a run kills each group recorded in `.htui` whose token is not live in this process
  (live tokens passed to `RUN_SWEEP_SCRIPT` as arguments, never spliced into script text). This replaces P27's three
  rules (next open, release, after restart). T2 tests: a dropped `SshRemote` leaves the live set; the session wrapper
  records into `.htui`. T3 tests over the fake ssh: SIGKILL a session's fake client without `kill()`, drop the
  `Spawned`, `open` again → remote group gone; a second session live at that `open` survives; a `kill()` before the pid
  file exists followed by the next `open` leaves nothing running.
- **SHOULD — CLI turns in one session**: `SshLauncher` keeps the tokens it minted; each `wrap` passes earlier
  no-longer-live ones to `SSH_SESSION_WRAPPER`, which runs `KILL_SCRIPT` on each before starting the helper (T2).
- **SHOULD — sockets of killed groups**: `RUN_SWEEP_SCRIPT` also `rm -f <dir>/<tok>.sock` for each token it kills (T2,
  T3; T6 checks no socket file left after a killed local ssh).
- **SHOULD — P26 step 6**: the helper never removes `<sid>.addr` (sids never reused; release removes the dir); drop the
  check-then-unlink and its Risk row.
- **SHOULD — P21 write deadline**: time out the preamble write at about `ConnectTimeout` + margin, then kill the client
  and fail `DriverError::Spawn` with the client's stderr tail. T1 test: child that never reads stdin + large preamble
  fails within the deadline.
- **SHOULD — P22 cost note**: one connection per session means a handshake per session and per CLI turn (a FIDO/confirm
  key asks once per turn). Document in `docs/htui-ssh.md` (T5); T6 records one session connect time beside one exec
  through the master.
- **SHOULD — P28 D1 sentence**: every refusal at `open` that depends on this box (unknown host key, auth refused,
  unreachable) answers `target_unreachable_from(driver, why)`; check M1's `classify_exec` maps those to
  `ChannelError::Unreachable` (it does per M1 P4); T3's second-box test uses an auth refusal.
- **COULD (take)** — P20: refuse a NUL in an env value at `wrap`. P21: `debug_assert!` in `PlacedShell` that a `Wrapped`
  carries no preamble. P23: the home check also refuses a home containing `:` or whitespace.
- **Accepted unchanged**: P22 one connection per session (a `-R` asked through a mux client stays on the master until
  `-O cancel` or master exit), P24, P26 (but step 6), P29 seam, P30–P34, `relay_missing`.
