# MOD-166 M3 fix round R1b: htui crate (area B)

Fix round after the `rust-reviewer` review of `abcbd4df..6ba8e907`, on top of R1a (which changed
`MemoryFacts.pin` to `MemoryPinChange { Keep, Clear, Set(NewMemoryPin) }` and mapped the existing caller mechanically).
Confirm each finding against the code before acting; if one is wrong, say so and skip it. Background:
`.claude/plans/mod-166-m3-visibility.plan.md` (D5, D9, D10, A2, A9, A10) — read only those sections.

## M2 (Medium). A key-only edit must not move the pin.
`crates/htui/src/memory.rs` `SetMemoryFacts` arm (~:455) and `person_pin` (~:609): any save with non-empty paths re-reads
the head and re-pins, so adding a requirement key to a pinned entry silently moves its pin (missed change since the old
commit), and off-checkout the key edit is refused. Fix: when the cleaned paths equal the stored pin's paths (same set,
order-insensitive) send `MemoryPinChange::Keep` and read no git; empty paths send `Clear`; otherwise resolve and `Set`
as today. Tests: key-only edit on a pinned entry keeps commit and box (also on a box with no checkout); changed paths
still re-pin; clearing paths clears.

## M1 (Medium). A detail opened behind the facts form never gets its answer.
`crates/htui/src/ui/tabs/settings/memory.rs` reply arms (~:1501, ~:1516), `FactsForm::leave` (~:421), `on_facts_key` /
`save_facts` exits (~:1297): `MemoryDetail` and `Failed{memory_detail}` replies only land in `Mode::Detail`, so one
arriving while the form sits over the detail is dropped and the detail stays "reading..." forever. Fix: route those
replies into `Mode::Facts(form)` when `form.back` is the detail of that id (update the held detail), and also re-request
the detail when the form leaves for a detail whose answer is not `Read`, and on `MemoryStale` while the form is open.
Test: `enter`, `p`, the detail reply arrives while the form is open, `esc` shows the read detail; and `enter`, `p`, `esc`
with no reply sends a new `MemoryDetail` request.

## Lows (apply)
- L1 pane ~:1516: `Failed{memory_detail}` is not tied to an entry; apply it only to a detail still `Reading` (comment why).
- L2 pane ~:1559: `MemoryWrite::FactsSet` notice must read `saved pin and keys of `x`` (plan T4 text); fix the test
  at `tests/it/settings_memory.rs` ~:1982.
- L3 `tests/it/settings_memory.rs` ~:1682: the test doc says "three" sections read "reading..."; it is two (shown in,
  revisions); fix the doc.
- L4 `crates/htui/src/keys/views.rs`: remove the empty `AHEAD` constant (~:1502) and its two test branches (~:2788,
  ~:2841).
- L5 tests to add: detail scroll (`j`/`k` move and clamp after a shorter re-read); `MemoryStale` while the detail is
  open; a `MemoryDetail` reply for another id ignored; re-confirm outcomes `PIN_REPO_GONE`, `PIN_NOT_CHECKED_OUT`,
  `PIN_NO_HEAD`; the D5 tie rule (primary wins a tie); `Enter` saving in the facts form.
- L6 `crates/htui/src/memory.rs` ~:656 `person_pin`: when refusing "not at A <branch> head: x", also name the repos that
  could not be read or have no head (they might hold the paths).
- L7 ~:589: when the head equals the stored commit, re-confirm reports the pin as unchanged (e.g. `Kept { why: "the pin
  is already at the head" }` or a `PinMove::Unchanged`), not "moved to <same hash>"; update the pane's notice.
- L9 the facts form help (`FACTS_HELP`): say paths are separated by spaces or commas, so a path holding either cannot be
  pinned.
- Skip: the by-id read refactor (reviewer Low 8) and control-character escaping (Low 10, no action needed).

## Check
`cargo test -p htui --features testkit --no-fail-fast --lib -- memory:: store_worker:: keys::`,
`cargo test -p htui --features testkit --no-fail-fast --test it -- settings_memory:: keys_file::`,
clippy on htui with `--features testkit --all-targets` and featureless, rustfmt. Commit subjects carry `MOD-166 M3 R1b`.
