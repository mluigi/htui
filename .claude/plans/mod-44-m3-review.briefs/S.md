# MOD-44 M3 R1 — area S (settings / TUI)

## Shared (every fix-round brief)

Fix round R1 for MOD-44 M3 (plan `.claude/plans/mod-44-m3-a-person-can-start-one.plan.md`, reviewed range
`8891a70c..a33a8050`). Confirm each finding against the code before acting; a finding that is wrong is reported in
`rejected_findings` with the evidence, not "fixed". Each fix gets a test that fails without it where a test can
express it. Every key through `keys.toml` (the Act catalogue); no agent name or the literal `zeta` in product code.
Snapshot moves are reviewed with `cargo insta` and named in the commit body. Keep comments within 100 columns.

## Findings to apply

- **S-M1 (medium) — login command not copyable.** `crates/htui/src/ui/tabs/settings/targets.rs` `detail_rows`
  (logins rows, ~`:845-855`); module doc `:14-15` promises "wrap … never cut, so they stay copyable". The command is
  one `ReadOnly` form value in a 46-cell label indent and breaks inside words (`it__target_settings__section__login_hint.snap`
  shows `…:/home/h` / `tui --entrypoint …`). **Fix chosen:** draw each hint's command on its own full-width lines
  below a `<agent> run:` label line, with no label indent, breaking only at spaces, never inside a word (a token
  wider than the pane stays whole and is clipped by the pane, not split). Pin it in the `login_hint` snapshot (and an
  80-column case).
- **S-M2 (medium) — two processes probing one target wreck each other.** `crates/htui/src/agent_worker.rs` (~`:2157`,
  per-process slot) with `crates/htui-agent/src/docker/probe.rs` (~`:157`, `rm -f htui-probe-<id>` before create).
  **Fix chosen:** name the probe container `htui-probe-<id>-<nonce>` (a fresh random suffix per probe), stop
  removing a same-named container before create, and make sure leftovers still carry the labels the run-host sweep /
  label cleanup removes (confirm which sweep covers probe containers; if none does, have the probe remove its own
  container on every exit path and say so). Update M1/M3 tests that pin the argv (`rm -f htui-probe-<id>`).
- **S-L1 — a successful write reported as failed when the follow-up read fails.** `crates/htui/src/target_settings.rs`
  ~`:472-475` (add), `:520` (retire). Answer the write's outcome even when `snapshot` fails (e.g. the section treats
  it as applied and issues its own `Targets` read, or reply with a minimal snapshot + `added`). Test with a read that
  fails after the write.
- **S-L2 — another box's `local` target described as this machine's.** `targets.rs` `LOCAL_NOTE` ~`:791`,
  `local_not_retired` ~`:434`. When the row's host is not this box, use a sentence naming the host
  (`<host>'s own target; probe it on that machine`, or `target_elsewhere`).
- **S-L3 — path-list editor mangles a stored non-list.** `crates/htui/src/ui/tabs/settings/prompt.rs` `editor_text`
  ~`:1586`, `parse_path_list` ~`:1600`. A stored value that is not a list of strings opens empty with the
  `NOT_A_PATH_LIST` note (never as its JSON text), so `Enter` cannot store `["[\"a\"", "4]"]`.
- **S-L4 — image starting with `-` accepted.** `target_settings.rs` `check_add` ~`:361-366`: refuse a leading `-`
  with the `image_refused` sentence (it becomes a docker option in `docker pull`/`image inspect` and the login line).
- **S-L5 — probe's real reason lost when recording fails.** `agent_worker.rs` ~`:4048-4063`: when the record fails,
  keep the probe outcome's error as the reply and append the record error.
- **S-L6 — doc overstates "no docker tag".** `docs/htui-docker.md:36-37`: "every **probed** docker target"
  (`status_with` checks never-probed first).
- **S-P39 — outcome missing from the section's notice.** `targets.rs` `TargetProbed` arm ~`:919` only clears
  `probing` and re-reads; set the notice from `report.status_line()` (Info on Ok, Error on Err) as P39 says.
