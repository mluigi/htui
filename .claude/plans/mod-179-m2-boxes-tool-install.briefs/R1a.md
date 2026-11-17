# MOD-179 M2 R1a brief: review fix round, Settings UI

Fix round for the rust-reviewer findings over `97bbed40..6f76ca92`. Confirm each finding against the code
before acting; if one is wrong, say so in the report instead of changing code. Background design: the M2 plan's
shared decisions (`.claude/plans/mod-179-m2-boxes-tool-install.plan.md` §Shared decisions, M2-D1..D4) — read that
section only if a finding needs it. Every key goes through the keys catalogue; no literal chords in `src/`.

Files owned: `crates/htui/src/ui/tabs/settings/boxes.rs`, `crates/htui/src/ui/tabs/settings/agents/mod.rs`,
`crates/htui/tests/it/box_settings.rs`, the Agents section's integration test file (find it: the file under
`crates/htui/tests/it/` that tests Settings > Agents install consent, e.g. `agent_settings.rs`), and the
`crates/htui/tests/it/snapshots/it__box_settings__*.snap` files that move.

## Findings to fix

**M1. A plan that fails on the network shows nothing after the user left the tools view.**
`boxes.rs` ~1212-1221, the `InstallFrame::Failed { manual: Some(steps) }` arm: state goes `Manual`, mode stays
Browse, notice is cleared, the summary row and the hint show nothing. Scenario: `c`, `i`, Esc while the read is
slow, then the read fails. Fix: as `ToolPlan` does (~1175), switch to `Mode::Tools` when the mode is Browse or Tools;
when an editor is open, set a notice `<message>; <tools key label> shows the manual steps` (label from the keys,
not a literal). Test: beside `a_network_plan_failure_shows_the_manual_steps`, a case that presses Esc before the
frame lands and sees the steps.

**M2. `latest unknown: <reason>` never shows for a tool that is not installed or has no version.**
`boxes.rs` ~475-485 `tool_state` returns `NotInstalled`/`Installed` before looking at an `Err`. Fix: keep the
installed fact and add the reason, e.g. state words `not installed · latest unknown: <why>` and
`installed · latest unknown: <why>` (or carry the reason in the latest column — pick one, keep rows one line,
clipped). Update `a_tool_state_follows_the_probe_and_the_latest_read` (it pins `tool_state(None, Some(&Err(..))) ==
NotInstalled`) and the `tools_view` snapshot to include a not-installed row with an `Err`. The summary row counts
stay as they are.

**M3. Settings > Agents resets on a refused `install_cancel` it did not send.**
`agents/mod.rs` ~1016-1023: the arm `"install_plan" | "install_confirm" | "install_cancel"` → `InstallState::Idle`
is unguarded. A Boxes `x` whose cancel is refused closes an open Agents consent or manual pane. Fix: split
`install_cancel` out and guard it with `matches!(self.install, InstallState::Planning { .. } | InstallState::Running { .. })`.
Test (Agents tests): a refused `install_cancel` while `Pending` (consent open) changes nothing.

**L2. A plan that lands behind an open editor waits with no sign.** `boxes.rs` `open_tools` (~1013-1021) and ~1175.
Fix: in `open_tools`, put the cursor on `plan.key`'s row when the state is `Pending`; while a question waits and the
mode is not Tools, the summary row (or the hint) says a question is waiting and names the tools key (from the keys).
Test it.

**L3. The install notice can be erased by a save's reply.** `boxes.rs` ~751 (`on_boxes`): `busy.take()` clears the
notice, erasing "installed <key> <version>" set by `ToolDone`. Fix: clear only a notice the save itself owns (e.g.
the save's own in-flight notice), not one `ToolDone` set. Test: a level save in flight, `ToolDone`, then the save's
`Boxes` reply — the install notice survives.

**L4. Hints miss keys that work.** `HINT_BROWSE` (~113) lists neither the tools key nor, while a tool install runs,
the cancel key; `HINT_TOOLS_RUNNING` (~185) leaves out reload. Add them through the hint specs (same mechanism as the
others); re-pin moved snapshots after reading each diff.

**L5. Test gaps (UI side).** Add: the guarded `Failed{"install_cancel"}` arm in Boxes (resets while
`Running`/`Planning`, no effect while `Idle`/`Pending`); a `Failed{"tool_install_confirm"}` refusal returns Boxes to
`Idle` with the message; `an_agent_installs_frames_leave_the_tools_view_alone` also sends an agent
`InstallFrame::Plan` and `InstallFrame::Done` and covers the `Manual` state.

## Check
`cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(box_settings|settings|agent_settings|keys|keys_file)::/)'`
(adjust the Agents module name to the file you found) · `cargo test -p htui --all-features --lib -- ui::tabs::settings::`
· one full `cargo nextest run -p htui --all-features -E 'binary(it)'` for snapshot impact (read every moved snapshot
before accepting) · `cargo clippy -p htui --all-features --all-targets -- -D warnings` · `cargo clippy -p htui -- -D warnings`
· `cargo fmt`.
