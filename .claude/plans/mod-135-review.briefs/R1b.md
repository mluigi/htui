# MOD-135 review fix round R1b — Runs-pane reveal reset, snapshot metadata, test text, requirement wrap

Source: rust-reviewer over `f481d081..HEAD` (MOD-135 M1+M2). Confirm each finding against the code before acting;
reject one with evidence if it does not hold. Context: M2 added a close-out checklist stage to the Runs pane
(`crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `runs/checklist.rs`) and made `Enter` on a `close-out` waiting row
reveal the item and open that checklist (`DetailTab::close_out` hook, `PendingReveal.close_out`). Every key is a
named, rebindable act; no hardcoded keys.

## F2 (low) — revealing an already-selected item in a non-Browse mode opens nothing

`crates/htui/src/ui/tabs/backlog/detail/runs.rs` around :2421 `RunsTab::close_out`: the hook acts only in
`Mode::Browse`. Scenario: htui `ANA-1`'s step artifact (or the run-on picker, or the cancel question) is open in the
Runs pane; open the waiting list and press `Enter` on `htui:ANA-1`'s close-out row: the Runs sub-tab shows, no
checklist opens, and the status line says nothing.

Fix: when the close-out hook arrives, leave whatever transient Runs mode is open (artifact view, run-on picker, cancel
question, any other non-Browse mode that is safe to abandon) and open the checklist, as a fresh reveal would. If some
mode must not be abandoned (e.g. a typed confirmation already in progress for another action), keep it and put a
status-line sentence naming why the checklist did not open, instead of silence. Choose per mode and say which in the
report.

Test first: a unit test in `runs.rs`'s test module (or `runs/checklist.rs`'s) per mode you change: the pane in that
mode, the hook fires, the checklist stage is open (or the status sentence is set). Optionally one end-to-end case in
`crates/htui/tests/it/waiting.rs` mirroring `close_out_row_opens_its_checklist` with the artifact open first (no new
snapshot unless needed; assert on state/text).

## F3 (low, process) — snapshot header metadata moved outside the plan's rules

Restore the insta header metadata that M1 T4 / M2 changed without a frame change:
- `source:` paths rewritten (`tests/backlog.rs` -> `tests/it/backlog.rs`) in the snapshots `it__backlog__item_divergence`,
  `it__backlog_forms__divergence_80`, `it__state_cli_pg__waiting_project_htui` (under `crates/htui/tests/it/snapshots/`).
- `assertion_line: 238` dropped from `it__backlog_runs__closeout_typed_80`.
First check `git log -p f481d081..HEAD -- <snap>` for each: if the header change came from `cargo insta accept`
rewriting stale metadata that the current test layout really has (e.g. the file really moved to `tests/it/` before this
item, and insta now writes that path on every accept), say so and leave it; otherwise restore the header lines from
`f481d081` (`git show f481d081:<path>`), keeping any frame content that the plans meant to move. Then
`cargo insta test -p htui --all-features --test-runner nextest` must report no pending snapshot.

## F6 (nit) — test row text

`crates/htui/src/ui/overlay/waiting_list.rs` around :955: a test row's text is "work finished: close it out", not
`CLOSE_OUT_TEXT` ("finished: close it out"). Use the constant.

## F4a (low, docs) — unwrapped requirement sentence

`docs/REQUIREMENTS.md` around :364: the sentence added to `R-ENT-15` sits on one ~144-column line. Re-wrap the
paragraph to the file's width (match its neighbours, ~100 columns). Text unchanged.

## Files owned
`crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`,
`crates/htui/tests/it/waiting.rs`, `crates/htui/src/ui/overlay/waiting_list.rs`, the four `.snap` files named above,
`docs/REQUIREMENTS.md`.

## Check
```bash
cargo nextest run -p htui --all-features -E 'not binary(it) and (test(/detail::runs::/) or test(/waiting_list::/))'
cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^waiting::/) or test(/^backlog_runs::/) or test(/^backlog::/) or test(/^backlog_forms::/) or test(/^state_cli_pg::/))'
cargo insta test -p htui --all-features --test-runner nextest   # no pending snapshot
cargo clippy -p htui --all-features --all-targets -- -D warnings && cargo clippy -p htui -- -D warnings
cargo fmt --check
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```
