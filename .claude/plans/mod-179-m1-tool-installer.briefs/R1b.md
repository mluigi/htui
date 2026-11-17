# MOD-179 M1 R1b — review fix round, `htui` worker

Source: rust-reviewer over `fd5b007b..49328b2d -- crates/htui` (2026-11-17). Plan:
`.claude/plans/mod-179-m1-tool-installer.plan.md` (D4, D11, T5). Confirm each finding against the code before
acting; if one is wrong, say so in `rejected_findings` with evidence. R1a ran before you and may have changed
`htui-agent` error types (e.g. `InstallError::Command` gained a `timed_out` field): build on HEAD.

## Medium

1. **The Agents section reacts to tool install frames.** `SettingsTab::on_reply` (`settings/mod.rs:460-464`)
   fans every reply to every section; `agents/mod.rs:1003` sends every `StoreReply::Install(frame)` to
   `on_install_frame` (`agents/flows.rs`), which applies `Failed`/`Cancelled`/`Cancelling`/`Progress`
   whatever its own state. Once M2's Settings > Boxes sends tool requests, a tool download failure would
   close an open agent consent pane or open the agent manual-steps pane. Fix: `on_install_frame` applies
   `Progress`, `Cancelling`, `Cancelled` and `Failed` only while `self.install` is `Planning` or `Running`
   (the states that own a stream; check the real state names), and the no-op arm's comment states the real
   routing. Test (in-module, beside the existing flows tests): with the pane in its consent/pending state, a
   `Failed { manual: Some(..) }` and a `Cancelled` frame leave the state unchanged.

## Low

2. **A tool install skips the registration probe for good.** `on_online` (`agent_worker.rs:750-759`) skips
   the registration probe while the claim is held and documents "nothing was recorded, so the next launch
   retries"; but `run_tool_install` calls `record_box_probe`, which stamps `htui_version`, `last_probed_at`
   and the spec digest, so `BoxRecord::needs_probe` (`box_.rs:157`) is false next launch and the agent
   probe pass (`probe_agents_on`, `installable`) never runs. Fix: remember the skipped registration probe in
   the runtime and run it once the claim is released (where `sweep_finished`/`finish_background` frees it).
   Test: a registration while a tool install holds the claim runs the registration probe after the install
   ends. Update `on_online`'s doc.
3. `install_cancel_stops_a_tool_install` (`agent_worker.rs:~12841`) cancels before the task is polled, so
   "mid-stream" is never reached. Wait for a `Progress` frame with `done > 0` before serving `InstallCancel`.
4. Coverage: add (a) a tool confirm whose overlay omits the probe key → `ToolOutcome::Failed`, and assert the
   `box_tool` set was replaced before `ToolDone`; (b) a `record_box_probe` failure (remove the box row before
   the confirm, or a failing writer) → `InstallFrame::Failed { manual: None }`; (c) an agent `InstallPlan`
   refused with the full "tool `<key>`" sentence while a `ToolInstallPlan` holds the claim.

Files: `crates/htui/src/agent_worker.rs`, `crates/htui/src/ui/tabs/settings/agents/{flows.rs,mod.rs}`.
Check: `cargo test -p htui --all-features --lib -- agent_worker:: ui::tabs::settings::agents::` ·
`cargo test -p htui --all-features --test it -- install:: settings::` · clippy with and without
`--all-features` (`-D warnings`) · `RUSTDOCFLAGS="-D warnings" cargo doc -p htui --all-features --no-deps`.
