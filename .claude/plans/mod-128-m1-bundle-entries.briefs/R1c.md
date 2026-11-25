# Brief: MOD-128 M1 fix round R1c — TUI (htui)

Context: plan `.claude/plans/mod-128-m1-bundle-entries.plan.md` (D8, D11 if needed). R1a added
`htui_core::model::bundle::entry_default(&BundleEntry, coding) -> bool`. This is a fix round: **confirm each finding
against the code before acting**; reject wrong ones in `rejected_findings`.

Owned files: `crates/htui/src/skills.rs`, `crates/htui/src/ui/tabs/skills/tools.rs`, `crates/htui/src/store_worker.rs`
(only if the reply type changes), `crates/htui/tests/it/skills.rs`, `crates/htui/tests/it/snapshots/it__skills__tools*.snap`.

## Findings

- **H1 (low)** `skills.rs` ~:1023-1029: if the switch re-read fails after the write succeeded, the whole request is
  reported failed. Follow the other write paths' `written(reread, outcome)` shape: the write's outcome stands, the
  re-read failure is separate (e.g. `switches: Result<Vec<_>, String>`), and the view keeps its rows and says the
  refresh failed. Test it.
- **H2 (low)** `tools.rs` ~:341-342 `switched()` appends the project's new switches at the end, breaking the order
  documented on `BundleSnapshot::switches` (`skills.rs:72`, "by project, entry, then part"). Insert at the project's
  position (scope order) so the documented order holds; unit-test with two projects.
- **H3 (low)** `tools.rs` ~:85 `LIST_HINT` holds the full browse hint; the 32-cell list pane never fits `p project`.
  Drop `ListDown`/`ListUp` from `LIST_HINT` (keep the toggle and project acts) so both fit; moved snapshots
  `it__skills__tools`, `tools_80`, `tools_part_off` may move only in that hint line (and H4's wrap) — read each diff.
- **H4 (low)** `tools.rs` ~:731-736 `field`: long values wrap to column 0. Pre-wrap the value to the pane width minus
  the label column and indent continuation lines under the value column.
- **H5 (low)** `tools.rs` ~:391 re-derives the entry default; use `bundle::entry_default` instead.
- (No code) The refusal "its entry is off: switch the entry on first" for a part toggle under an off entry is kept: it
  protects D8's "a part's off survives an entry cycle". Make sure a test pins it.

## Check
```bash
cargo test -p htui --features testkit --lib -- skills:: ui::tabs::skills::
cargo test -p htui --features testkit --test it skills::
# clippy featured + featureless on htui; rustfmt
bash scripts/gate.sh --only doc
```
Commit subject: `fix(ui): MOD-128 M1 R1c ...`.
