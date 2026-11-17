# MOD-179 M2: Settings > Boxes shows and installs tools

> **Status: complete (2026-11-17)**: plan `97bbed40`; T1 `f70f3ef3`, `adc9fe1e`; T2 `4428ec86`..`27b9053f`; T3
> `6f76ca92`; review fix round R1a `0e2c2245`, `b35d9161`, R1b `060b68f5`, `c3a8be1f`.
>
> Routed as PRD by /handoff-run MOD-179, M2 planned directly (no architect pass: the M1 library
> and worker are done, and this milestone is one worker request and one section).

PRD: `.claude/prds/mod-179-toolbox-tool-installer.prd.md` (milestone 2, D-B). M1 plan:
`.claude/plans/mod-179-m1-tool-installer.plan.md` (D1–D15 still hold). Contract: `R-AGT-10`
(amended), `R-AGT-5`, `R-AGT-6`, `R-NF-3`. Branch `hr/MOD-179`.

## Summary

Settings > Boxes lists this box's code-context tools, the seed entries of
`htui_agent::install::tool::seed()`, each with its installed version (from the box probe's
`box_tool` rows) beside its latest version (from a cached latest read). One key installs or
updates the highlighted tool through the M1 worker requests (`ToolInstallPlan`,
`ToolInstallConfirm`, `InstallCancel`). The consent pane shows `ToolPlan::consent_lines()`, and
progress, cancel and the outcome behave as they do for agents. The worker gains one request,
`ToolVersions`: it reads every seed entry's latest version off the loop, caches each answer for
an hour, and never fails as a whole (a failed read is "latest unknown"). Local box only.

## Shared decisions

- **M2-D1 Listing, refined.** On this box only, the detail form gains one row, `code tools`.
  It holds a one-line summary clipped to the value width, never wrapped: `1 of 4 installed ·
  1 update · c lists them`, or `reading…`, or `unavailable: <reason>`. A new act opens the
  **tools view**, which replaces the detail pane (as the spec editor replaces the body). The
  view has one `kit::list` row per seed key, in reply order: key, installed, latest and a state
  word. The state words are `not installed`, `installed` (a presence-only probe, so no version),
  `current`, `update available`, `latest unknown: <reason>` and `reading…`. Other boxes keep
  today's rendering. *Changed from the brief:* the brief put a full block in the detail pane.
  `it__box_settings__demo_80.snap` already fills all 21 body rows at 80×24, and the detail pane
  does not scroll (`boxes.rs:1088`, "the detail pane beside them does not scroll"). So four or
  more more rows would clip the probe spec line. To keep the one new row from clipping it too,
  `detail` drops the blank spacer before the spec lines when the lines exceed the pane height
  (`render_body` passes `detail.height`).
- **M2-D2 Latest read with a cache.** `StoreRequest::ToolVersions { refresh: bool }` (name
  `tool_versions`) is served by `AgentRuntime` without the install claim. It needs only the
  installer config (bases) and the runtime's seed. When every seed key has a fresh cache entry
  and `refresh` is false, it answers at once. Otherwise it spawns a `Background::reading` task
  that reads the stale keys concurrently (`futures::future::join_all` over
  `htui_agent::install::tool::latest::read`), stores the results and answers once. The reply is
  `StoreReply::ToolVersions(Vec<ToolLatest>)`, one row per seed key in seed order. A row is
  `ToolLatest { key, probe, latest: Result<String, String>, read_at }`. The rows carry `probe`,
  so the UI never reads the seed itself: a test runtime's `with_tool_seed` is honoured.
  An `Ok` is fresh for `TOOL_LATEST_TTL` (1 h). *Added:* an `Err` is fresh only for
  `TOOL_LATEST_RETRY` (5 min), so a transient outage does not stick for an hour. A rate-limited
  GitHub read still is not retried on every activation. The cache is
  `Arc<std::sync::Mutex<BTreeMap<String, ToolLatest>>>` on the runtime, shared with the tasks, and
  each lock is taken briefly with no await inside. `run_tool_plan` seeds it with a plan's
  `latest` (yes, as recommended: same read, same moment). No runtime or no installer gives
  `Failed { request: "tool_versions" }`. Boxes **absorbs** that failure (`absorbs_failure`) and
  says it in its row.
- **M2-D2b Who asks.** `wants_requests` is `[Boxes, ToolVersions { refresh: false }]`. `r` in
  Browse sends the same two: Browse `r` is how a section recovers lost replies, and it stays
  network-free inside the TTL. `r` in the tools view sends `Boxes` plus
  `ToolVersions { refresh: true }`. `ToolDone` sends `Boxes` plus `ToolVersions { refresh: false }`;
  the latter is served from the cache the plan seeded.
- **M2-D3 Selection.** The new `Mode::Tools { cursor }` is entered by `settings.boxes.tools`
  (default `c`) only when the selected box is `snapshot.this_box`. Elsewhere the notice reads
  `code tools are listed for this box only`. In the view, `list.down`/`up` move the cursor.
  `settings.boxes.install` (default `i`) sends `ToolInstallPlan { key }` for the row, and `Back`
  (Esc) returns to Browse. **One act serves install and update** (M1 D7: the plan decides
  `ToolAction`). The PRD's "install and update keys" is read as one key whose hint label says
  `install` on an absent row and `update` on a present one.
- **M2-D4 Stream ownership.** `tool_install: ToolInstall { Idle, Planning{key},
  Pending{plan}, Running{key, phase, done, total, cancelling}, Manual{steps, message} }` lives on
  the section, so an install outlives leaving the view (the Browse summary row then shows
  the phase cell).
  - **Frames.** A `ToolPlan` is accepted only in `Planning` with a matching key, and it forces
    `Mode::Tools`. `ToolDone` is accepted only in `Running`. `Progress`, `Cancelling`,
    `Cancelled` and `Failed` are accepted only while `Planning` or `Running`. This is M1 R1b in
    reverse: an agent install's frames never touch Boxes. `Plan`/`Done` (agent frames) are always
    ignored. *Fact-check:* `Failed { manual: None }` also reaches `Planning`: `run_tool_plan`
    sends it when `Installer::new` fails (`agent_worker.rs:4150-4162`), and a panicked plan or
    install task's last word is the same frame (`install_failed`, `agent_worker.rs:4986-4991`).
    It returns to `Idle` with the message as the notice, as Agents does (`flows.rs:961-964`).
  - **Consent.** It is answered through a **new `views::BOXES_CONSENT`**, not `AGENTS_CONSENT`.
    That stack's view layer is `Context::SettingsAgents` (`views.rs:239-245`), so a
    `[settings.agents] yes` override would leak into Boxes, and a `[settings.boxes]` one would not
    apply. Its swallow list, `BOXES_CONSENT_SWALLOWS`, is resolved through `BOXES_TOOLS`.
    *Fact-check:* Agents' `swallows` (`agents/mod.rs:816-826`) is private to `agents` and resolves
    through `AGENTS_BROWSE` only, so Boxes writes its own few-line resolver over `BOXES_TOOLS`
    rather than reusing it.
  - **Cancel.** `settings.boxes.cancel` (default `x`, in `BOXES_TOOLS` and `BOXES_BROWSE`) sends
    `InstallCancel` while `Planning`/`Running`.
  - **Done.** The notice reads `installed|updated <key> <version>`, plus
    `; another copy comes first on PATH: <path>` when `shadowed_by` is set. A failure reads
    `install|update of <key> failed: <reason>`, plus `; <v> restored`. Then Boxes and the
    versions are re-read.
  - **Refusals.** Refused locally, with no request: while `probing` ("a probe is running; install
    afterwards"), while `busy` (`in_flight`) and while its own stream runs ("an install is already
    running"). `p` is refused while a tool install runs ("an install is running; probe
    afterwards"), as Agents' `r` is.
  - **Runtime refusals.** These include the claim held by an agent install. They arrive as
    **`StoreReply::Failed { request: "tool_install_plan" | "tool_install_confirm" }`**, not as
    `InstallFrame::Failed` (`agent_worker.rs:4198-4202`, `1529-1545`). The shell puts them on the
    status line and Boxes returns to `Idle`, as Agents does (`agents/mod.rs:1010-1019`). A network
    plan failure is `InstallFrame::Failed { manual: Some }`, which goes to `Manual` (Agents'
    pane). `Failed { request: "install_cancel" }` resets only while owning a stream.
- **M2-D5 Library.** `latest::read` is already `pub` (`install/tool/latest.rs:51`, `pub mod
  latest` at `tool/mod.rs:21`), so nothing is needed there. *Added:* `plan::older` becomes `pub`
  and is re-exported beside `plan`, so `update available` uses the plan's own comparison. Without
  it, the row could say "update" where the plan refuses `Current`. No vendor or tool name appears
  in `src/` (the extensibility sweeps). The htui UI shows keys only as reply data.

## Patterns to mirror

| Pattern | path:line |
|---|---|
| Runtime arm that spawns and answers itself (`Deferred`) | crates/htui/src/agent_worker.rs:1529-1546, 2209-2260 (`serve`'s `other =>` fallback at 1583) |
| Non-claiming background task (`Background::reading`) | crates/htui/src/agent_worker.rs:610-690 (`Background`), 1967-2003 (`check_provider`, with `Answer::at` for the panic last word) |
| Seed lookup honouring `with_tool_seed` | crates/htui/src/agent_worker.rs:915-919, 2462-2476 |
| Plan task, where the cache gets seeded | crates/htui/src/agent_worker.rs:4139-4205 (`run_tool_plan`) |
| Tool fixture: release JSON, checksums, archive, runtime | crates/htui/src/agent_worker.rs:12507-12575 (`tool_release`, `tool_runtime`) |
| Runtime-served request lists | crates/htui/src/store_worker.rs:2964-2993, 4200-4227; crates/htui/src/testkit.rs:333-354 |
| Install state machine, consent, frames, cells, notice | crates/htui/src/ui/tabs/settings/agents/flows.rs:127-171, 819-950, 972-1060, 1089-1130 |
| Consent swallow list, `swallows` (private to `agents`, `AGENTS_BROWSE`-bound: copy the shape) | flows.rs:68-74; agents/mod.rs:816-826 |
| Section's `Failed` arms for install requests | crates/htui/src/ui/tabs/settings/agents/mod.rs:1001-1019 |
| A body view replacing the detail (spec editor) | crates/htui/src/ui/tabs/settings/boxes.rs:980-988, 1395-1418 |
| Browse keys, probe guard, reply arms | boxes.rs:636-660, 853-890, 900-930 |
| Mode → stack → hint | boxes.rs:1288-1320 |
| Key rows, `ALL`, `position` (both test-only), row count | crates/htui/src/keys/catalogue.rs:589, 1555-1565, 2907-3168, 3171-3432, 3463-3474 |
| Stack defs, registry, delegates, resolve test | crates/htui/src/keys/views.rs:239-245, 568-600, 1561-1675, 1677-1692, 1764-1840 |
| Validator's stack list | crates/htui/src/keys/stack.rs:225-409 (`DECLARED`; Boxes entries 254-259) |
| Section bench and harness helpers | crates/htui/tests/it/box_settings.rs:595-660, 2360-2380 |
| Harness + install runtime + fixture server | crates/htui/tests/it/install.rs:54-200, 262-335 (`stored_zip`), 341-420 |
| Harness + injected probe env (private fns: copy them) | crates/htui/tests/it/box_probe.rs:25-88 |

## Files to change

| File | Change | Task |
|---|---|---|
| crates/htui-agent/src/install/tool/plan.rs | `older` → `pub` | T1 |
| crates/htui-agent/src/install/tool/mod.rs | re-export `older` | T1 |
| crates/htui/src/store_worker.rs | `ToolLatest`, `ToolVersions` request + reply, `name()`, both runtime lists, test | T1 |
| crates/htui/src/agent_worker.rs | cache, `tool_versions`, `run_tool_versions`, plan seeding, tests | T1 |
| crates/htui/src/testkit.rs | `ToolVersions` in `drive`'s runtime list | T1 |
| crates/htui/src/ui/tabs/settings/boxes.rs | row, tools view, install state, keys, replies, unit tests | T2 |
| crates/htui/src/ui/tabs/settings/agents/flows.rs | `phase_cell`, `CANCELLING` → `pub(crate)`; the M2 arm comment | T2 |
| crates/htui/src/ui/tabs/settings/agents/mod.rs | `pub(crate) use flows::{CANCELLING, phase_cell};` (`mod flows` is private, `agents/mod.rs:65`) | T2 |
| crates/htui/src/keys/catalogue.rs | `BoxesTools`, `BoxesInstall`, `BoxesCancel` | T2 |
| crates/htui/src/keys/views.rs | `BOXES_BROWSE` +2 acts, `BOXES_TOOLS`, `BOXES_CONSENT`, registry, delegates, tests | T2 |
| crates/htui/src/keys/stack.rs | two `DECLARED` entries | T2 |
| crates/htui/src/keys/load.rs | `a_view_table_refuses_what_none_of_its_modes_offer` list; `esc_is_never_configurable`'s `[settings.boxes] dismiss = ["x"]`; the `[global] quit = "x"` error list (~1240-1258) | T2 |
| crates/htui/src/keys/validate.rs | `a_global_rebind_onto_a_view_verb_is_refused` (`x`); `the_chat_replays_own_acts_may_take_its_swallowed_keys` (`[common] back = ["i"]`) | T2 |
| docs/htui-keys.md | regenerated toml block | T2 |
| crates/htui/tests/it/box_settings.rs | new cases; `activation_asks_for_boxes` and `a_boxes_reload_override_moves_boxes_alone` updated | T2 |
| crates/htui/tests/it/keys_file.rs | `bad_fixtures`' `[global] quit = "x"` lines (~263) | T2 |
| crates/htui/tests/it/snapshots/it__box_settings__*.snap | new `tools_view`, `tool_consent`, `tool_running`; moved ones re-pinned | T2 |
| crates/htui/tests/it/install.rs | end-to-end Boxes tool install over a fixture release | T3 |

T1 ∩ T2 ∩ T3 = ∅ by file (re-checked after the fact-check added `agents/mod.rs`, `keys/validate.rs`
and `tests/it/keys_file.rs` to T2); the order is a compile dependency only.

## Tasks

### T1: `ToolVersions` request, latest cache, reply (worker)

**Files owned:** `crates/htui/src/store_worker.rs`, `crates/htui/src/agent_worker.rs`,
`crates/htui/src/testkit.rs`, `crates/htui-agent/src/install/tool/plan.rs`,
`crates/htui-agent/src/install/tool/mod.rs`.

**Types and signatures:**
- `store_worker.rs`:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct ToolLatest { pub key: String, pub probe:
    String, pub latest: Result<String, String>, pub read_at: DateTime<Utc> }`, documented as
    "one seed tool's latest version as the runtime last read it (MOD-179 M2-D2)".
  - `StoreRequest::ToolVersions { refresh: bool }`, with `name()` → `"tool_versions"`.
  - `StoreReply::ToolVersions(Vec<ToolLatest>)`, rows in seed order.
- **Every match to extend:**
  - `StoreRequest::name` (`store_worker.rs:1626`);
  - the no-runtime arm in `try_serve` (`store_worker.rs:2971-2993`; update its count comment);
  - the loop's runtime arm (`store_worker.rs:4200-4227`);
  - `Harness::drive` (`testkit.rs:333-354`);
  - `AgentRuntime::serve`'s `match &envelope.request` (`agent_worker.rs:1408`, before the
    `other =>` fallback at 1583).

  No other match lists the runtime requests (no `wants_runtime`-style helper; `failed_for` and
  `try_serve`'s other matches are wildcarded or list store requests only).

  `StoreReply` has no exhaustive match outside wildcards (`app/update.rs:689`, every section's
  `on_reply`).
- `agent_worker.rs`:
  - `pub const TOOL_LATEST_TTL: Duration = Duration::from_secs(3600);`
  - `pub const TOOL_LATEST_RETRY: Duration = Duration::from_secs(300);`
  - field `tool_latest: Arc<std::sync::Mutex<BTreeMap<String, ToolLatest>>>`, defaulted in every
    constructor;
  - `fn tool_seed(&self) -> &ToolSeed`, factored out of `tool_entry` and used by both;
  - `fn tool_versions(&mut self, replies, addr, refresh: bool) -> Result<Served, StoreError>`:
    `install_config()?`; if not `refresh` and every key is fresh, `Served::Reply(rows)`; else
    spawn `run_tool_versions` through `answering(..)`, push `Background::reading(task)` and return
    `Served::Deferred`. It takes no claim and does not call `claim_is_free`. *Fact-check:* the
    panic last word is `Answer::at(replies, addr, tool_versions_failed)` with a new
    `fn tool_versions_failed(message) -> Vec<StoreReply>` answering
    `Failed { request: "tool_versions" }` (as `check_provider` uses `provider_check_failed`), so a
    panicked read leaves Boxes `Unavailable`, never `reading…` forever;
  - `async fn run_tool_versions(args: ToolVersionsArgs)`. `ToolVersionsArgs { config, entries:
    Vec<(String, ToolEntry)>, stale: BTreeSet<String>, cache, frames }` has a hand-written `Debug`.
    `Installer::new` failing marks every stale row `Err(message)`. Each read error is an `Err`
    row, never `StoreReply::Failed`;
  - `fn fresh(row: &ToolLatest, now) -> bool` (Ok: TTL, Err: RETRY);
  - `ToolPlanArgs` gains `cache`, and `run_tool_plan` inserts `Ok(plan.latest)` on success;
  - `#[cfg(test)] fn backdate_tool_latest(&self, by: chrono::Duration)`.
- `htui-agent`: `pub fn older(installed: &str, latest: &str) -> bool` (doc unchanged), and
  `pub use plan::{ToolPlanRequest, older, plan};`.

**Tests first.** In-module `agent_worker.rs` tests, beside `tool_plan_through`, reusing
`tool_runtime`/`tool_release`/`Fixture`; every name starts `tool_versions_`:
- `tool_versions_reads_every_seed_key_and_answers_once`: `Deferred`, then one reply at its seq.
  The row is `Ok(TOOL_VERSION)` with `probe == TOOL_KEY`, and the fixture logged exactly one
  release `GET`.
- `tool_versions_answers_from_the_cache_inside_the_ttl`: the second request is `Served::Reply`
  and the fixture saw no second `GET`.
- `tool_versions_with_refresh_reads_again`.
- `tool_versions_reads_a_stale_entry_again` (`backdate_tool_latest` past the TTL).
- `tool_versions_an_unreachable_release_is_latest_unknown_not_a_failed_request`: a 404/500 route
  gives an `Err(..)` row and a `ToolVersions` reply.
- `tool_versions_retries_a_failed_read_after_the_short_ttl`.
- `tool_versions_a_tool_plan_seeds_the_cache`: plan through, then `Served::Reply` and no further
  `GET`.
- `tool_versions_takes_no_install_claim`: with a `chunk_delay` release route holding the read,
  `install_running()` is false and a `ToolInstallPlan` is not refused by the claim. Conversely,
  `ToolVersions` is served while a tool plan holds the claim.
- `tool_versions_without_an_installer_is_refused_by_name`: `Failed { request: "tool_versions" }`.
- `store_worker.rs`: add `(StoreRequest::ToolVersions { refresh: false }, "tool_versions")` to
  `the_install_requests_are_named_and_refused_without_a_runtime`.

**Check:**
`cargo test -p htui --all-features --lib -- agent_worker::tests::tool_versions_ agent_worker::tests::a_tool agent_worker::tests::install store_worker::tests::the_install_requests testkit::`
· `cargo test -p htui-agent --all-features --lib install::tool`
· `cargo test -p htui-agent --all-features --test it tool_plan::`
· `cargo test -p htui-agent --all-features --test extensibility`
· `cargo clippy -p htui-agent -p htui --all-features --all-targets -- -D warnings`
· `cargo clippy -p htui-agent -p htui -- -D warnings` · `cargo doc -p htui --all-features --no-deps`
· `cargo fmt`.

### T2: Settings > Boxes listing, tools view, install flow and keys (after T1)

**Files owned:**
- `crates/htui/src/ui/tabs/settings/boxes.rs`, `crates/htui/src/ui/tabs/settings/agents/flows.rs`,
  `crates/htui/src/ui/tabs/settings/agents/mod.rs`;
- `crates/htui/src/keys/{catalogue.rs,views.rs,stack.rs,load.rs,validate.rs}`, `docs/htui-keys.md`;
- `crates/htui/tests/it/box_settings.rs`, `crates/htui/tests/it/keys_file.rs` and
  `crates/htui/tests/it/snapshots/it__box_settings__*.snap`.

**Keys** (every chord comes from the catalogue; no literal key in `boxes.rs`):
- `catalogue.rs`: three `Act` variants, each in the enum (doc line, beside `BoxesLogLevel` at
  :589), in the test module's `ALL` and `position` (appended: 258, 259, 260, after
  `RunsCollect => 257`) and as a `[settings.boxes]` row (with the `// boxes.rs:<line>` comment the
  other rows carry). `every_act_has_exactly_one_row` pins `CATALOGUE.len()` at 258
  (`catalogue.rs:3474`): it becomes 261, with a comment line naming MOD-179 M2:
  - `BoxesTools` → `tools`, `["c"]`, "code tools";
  - `BoxesInstall` → `install`, `["i"]`, "install or update";
  - `BoxesCancel` → `cancel`, `["x"]`, "cancel install".

  If the validator reports a clash, take another free chord and say so in the commit.
- `views.rs`:
  - `BOXES_BROWSE`'s view layer gains `BoxesTools` and `BoxesCancel`.
  - `pub const BOXES_TOOLS = Stack::new(&[Layer::view(SettingsBoxes, &[BoxesInstall,
    BoxesCancel]), SETTINGS, Layer::only(Common, &[Reload, Back]), LIST, HISTORY, GLOBAL])`.
  - `pub const BOXES_CONSENT = Stack::new(&[Layer::view(SettingsBoxes, &[]), SETTINGS, CONFIRM,
    HISTORY, GLOBAL])`.
  - Both go in `VIEW_STACKS`, and both get `DELEGATES` entries `&[SETTINGS_TAB_RS]` (as
    `AGENTS_CONSENT`). Extend `the_view_stacks_resolve_as_designed` with
    `resolve(BOXES_BROWSE, "c") == [BoxesTools]`, `resolve(BOXES_TOOLS, "i") == [BoxesInstall]`,
    `resolve(BOXES_TOOLS, "esc") == [Back]` and `resolve(BOXES_CONSENT, "y") == [ConfirmYes]`.
- `stack.rs` `DECLARED`: add `("in the Boxes code tools list", views::BOXES_TOOLS)` and
  `("in the Boxes install question", views::BOXES_CONSENT)`.
- `load.rs`: the `[settings.boxes]` "has …" list gains `tools, install, cancel` (and `back`
  among the overridable verbs if the loader lists it).
- *Fact-check: pinned collision lists move.* `x` (`cancel`) and `i` (`install`) join stacks other
  tests rebind onto. Expected to move (confirm by running the `keys::` unit tests and
  `keys_file::`):
  - `load.rs` `esc_is_never_configurable` loads `[settings.boxes] dismiss = ["x"]` and expects
    it to load; `x` is now `settings.boxes.cancel` in `BOXES_BROWSE`, so take another chord
    there (one no Boxes stack binds, e.g. `"z"`);
  - the `[global] quit = "x"` error lists gain `settings.boxes.cancel` line(s) ("in Settings >
    Boxes", and "in the Boxes code tools list" if the validator reports per stack): `load.rs`
    ~1240-1258, `validate.rs` `a_global_rebind_onto_a_view_verb_is_refused` (~1466-1490) and
    `tests/it/keys_file.rs` `bad_fixtures` (~263);
  - `validate.rs` `the_chat_replays_own_acts_may_take_its_swallowed_keys` asserts
    `[common] back = ["i"]` is clean (~1613). `BOXES_TOOLS` puts `common.back` beside
    `settings.boxes.install = i`, which is new: no Agents stack has both `back` and `i`. Keep
    the test's intent (Chat replay may take `i`) and assert the one Boxes clash, or move the
    case to `[chat] back`-only wording. Say which in the commit.
- Regenerate `docs/htui-keys.md`'s block with `cargo run -q -p htui -- --default-keys --print-keys`.

**Section (`boxes.rs`):**
- New state:
  - `Mode::Tools { cursor: usize }`;
  - `enum Versions { NotRead, Read(Vec<ToolLatest>), Unavailable(String) }` as field `versions`;
  - `enum ToolInstall` (M2-D4) as field `tool_install`;
  - `const BOXES_CONSENT_SWALLOWS: &[Act] = &[ListDown, ListUp, BoxesInstall, BoxesCancel,
    BoxesTools, Reload]`.
- Pure helpers, all unit-tested in `boxes.rs`:
  - `enum ToolState { Reading, NotInstalled, Installed, Current, UpdateAvailable,
    LatestUnknown(String) }`;
  - `fn tool_state(installed: Option<&BoxTool>, latest: Option<&Result<String, String>>) ->
    ToolState`. It matches `record.tools` by `name == row.probe`; an empty version is
    `Installed`; Ok + `htui_agent::install::tool::older(v, l)` is `UpdateAvailable`;
  - `fn tool_summary(rows, record, tools_key: Option<&str>) -> String`;
  - `fn tool_notice(outcome: &ToolOutcome) -> String`.
- Reuse `phase_cell` and `CANCELLING` (no copy). Both are `pub(super)` in `flows.rs` (:33,
  :1089), and `mod flows;` is private in `agents/mod.rs:65`, so `pub(crate)` alone does not reach
  `boxes.rs`: make both `pub(crate)` **and** add `pub(crate) use flows::{CANCELLING, phase_cell};`
  to `agents/mod.rs`; `boxes.rs` imports `super::agents::{CANCELLING, phase_cell}`. Update the
  `ToolPlan | ToolDone` arm comment in `flows.rs` (:965-967) to name Boxes as the owner (no
  behaviour change).
- **Every exhaustive `Mode` match** gains the `Tools` arm (fact-checked: these seven are all of
  them):
  - `editor_box` (:400; None);
  - `on_stale`'s `(now, &mut self.mode)` tuple match (:489-510; with `Browse | Spec`);
  - `on_editor_key` (:668): `Tools` → a new `on_tools_key`, which answers the consent
    (`answer_tool_consent`) when `Pending`;
  - `submit` (:732; return);
  - `on_paste` (:842; Pass);
  - `stack` (:1289): `Tools` → `BOXES_CONSENT` when `Pending`, else `BOXES_TOOLS`;
  - `hint_text` (:1302): `HINT_TOOLS`, whose install label is `install`/`update` by row (two
    specs); `HINT_TOOL_CONSENT` (`y install · n cancel` style).
- **`matches!` tests the compiler will not flag**, each edited by hand:
  - `captures_input` (:836, `!matches!(.., Mode::Browse)`): must also be false for `Tools`, or
    the tab stops offering `h`/`l` and paste goes to it (`takes_paste` defaults to it);
  - `on_key` (:854): the same test routes every non-Browse mode to `on_editor_key`;
  - `render` (:989): the refused-read arm keeps a non-Browse body under the refusal line;
    decide whether the tools view stays there too;
  - `detail`'s `cycle` (:1238, Browse only): unaffected while the tools view replaces the
    detail.
- Render: there is no `Mode` match in `render` (an `if let Mode::Spec` at :980 and the
  `matches!` above). `render_body` (:1041-1057) branches: `Tools` draws `render_tools` in the
  detail rect, beside the list.
- `on_reply`:
  - `ToolVersions(rows)` → `Read`;
  - `Failed{"tool_versions"}` → `Unavailable`, and `absorbs_failure("tool_versions")` is true;
  - `Install(frame)` → `on_tool_frame` (M2-D4 guards);
  - `Failed{"tool_install_plan" | "tool_install_confirm"}` → `Idle`;
  - `Failed{"install_cancel"}` → `Idle` only while owning a stream.
- `render_tools`:
  - a dim header `code tools on <host> (this box)`;
  - rows `key  installed  latest  state` through `kit::list` with the cursor band; an absent
    version shows `—`, and a `Running` row's state is its `phase_cell`;
  - a blank line, then `plan.consent_lines()` (Pending), or the manual steps (Manual).

**Tests first** (`tests/it/box_settings.rs`; build `ToolLatest` rows and `ToolPlan`s by hand with
made-up keys such as `faketool`/`othertool`; give the demo box `BoxTool` rows for them):
- `activation_asks_for_boxes`: now `[Boxes, ToolVersions { refresh: false }]`.
- `a_boxes_reload_override_moves_boxes_alone` (:1253-1290): `F5` (Browse reload) now queues 2
  requests, not 1 (`harness.queued()`, :1276). Every app-level test whose Settings tab holds
  `BoxesSection` (`app/mod.rs:88`) now also sends `ToolVersions` on activation; with no runtime
  it is refused and absorbed, but a test that counts queued requests moves (the full `it` run
  below finds them).
- `the_code_tools_row_shows_on_this_box_only` (`two_boxes`).
- `the_code_tools_summary_counts_installed_and_updates`.
- `a_refused_versions_read_is_absorbed_and_shown_in_the_row`.
- `c_opens_the_tools_view_on_this_box_and_says_why_elsewhere`.
- `the_tools_view_lists_every_row_with_its_state`, with snapshot `tools_view` at 100 columns
  (all six states, `DIGEST_FILTER`).
- `i_sends_one_tool_install_plan_for_the_highlighted_key` (after `j`).
- `i_while_probing_saving_or_installing_sends_nothing_and_says_why`.
- `a_tool_plan_opens_the_consent_with_the_plans_own_lines`, with snapshot `tool_consent`.
- `y_confirms_exactly_the_plan_and_n_declines` (`ToolInstallConfirm { plan }` equals the fed
  plan; `n` gives `install declined`).
- `progress_moves_the_row_and_x_sends_install_cancel`, with snapshot `tool_running`.
- `an_agent_installs_frames_leave_the_tools_view_alone`: in `Idle` and in `Pending`, `Progress`,
  `Failed`, `Cancelled` and an agent `Plan` change nothing, and the consent stays open.
- `tool_done_says_installed_and_rereads_boxes_and_versions`; `…_updated_…`;
  `a_failed_tool_install_says_what_was_restored`; `a_shadowed_install_names_the_other_copy`.
- `a_refused_tool_plan_returns_to_idle`.
- `r_in_the_tools_view_asks_for_a_fresh_read` (`refresh: true`); `r_in_browse_reads_from_the_cache`.
- `p_while_a_tool_install_runs_is_refused`; `esc_leaves_the_tools_view`.
- `the_tools_hint_says_install_or_update_by_row`; `a_rebound_tools_key_opens_the_view`
  (`rebound()`).
- Re-pin every `it__box_settings__*` snapshot that draws this box's detail (expect `demo`,
  `demo_80`, `executor_confirm`, `quirks_editor`, `tag_editor`, `stale`, `two_boxes`,
  `parent_and_container`). In `demo_80` the `probe spec:` line must still show.

**Check:**
`cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(box_settings|settings|keys|keys_file|no_hardcoded_keys)::/)'`
· `cargo test -p htui --all-features --lib -- keys:: ui::tabs::settings::`
· `cargo nextest run -p htui --all-features --run-ignored only -E 'test(/::slow_sweep::/)'`
(`crates/htui/src/keys/` is in `SLOW_SWEEP_PATHS`)
· one full `cargo nextest run -p htui --all-features -E 'binary(it)'` for snapshot impact
(grepping `.snap` undercounts)
· `cargo clippy -p htui --all-features --all-targets -- -D warnings` · `cargo clippy -p htui -- -D warnings`
· `cargo doc -p htui --all-features --no-deps` · `cargo fmt`.

### T3: End to end, Boxes installs a seeded tool (after T2)

**Files owned:** `crates/htui/tests/it/install.rs`.

**Rig.**
- Add `ToolRig` beside `Rig`, reusing `Fixture`/`Route`. The fixture serves
  `/repos/owner/faketool/releases/latest` (tag `v1.2.3`, assets `faketool.zip` and
  `checksums.txt`), the checksums file and the zip. The zip has one `faketool` entry, a shell
  text that is never executed.
- The seed comes from `serde_json::from_value::<ToolSeed>`: key `faketool`, probe `faketool`,
  `github_release owner/faketool`, one archive source keyed by `platform_key()`.
- The store is `MemStore::demo()` with a `box_probe::spec::SETTING_KEY` overlay that adds
  `faketool` as a presence-only `kind: path` tool. Every agent row resolves nowhere (as
  `box_probe.rs::unresolvable_registry`).
- The runtime is `AgentRuntime::new(DriverFactory::new()).with_installer(InstallConfig {
  github_api_base, pypi_base: fixture, disk_override, ..new(fixture, Some(root)) })
  .with_probe_env(fake_env(tmp), FixedHardware).with_tool_seed(seed)`.
- The harness registers only `BoxesSection`.
- *Fact-check, what `install.rs` does not have yet* (all added inside `install.rs`, so T3's file
  set stays one file):
  - `stored_zip(body)` (:262) names its one entry `TOOL` (`"demo_server"`): factor it into
    `stored_zip_named(name, body)` with `stored_zip` calling it, as `agent_worker.rs`'s tests do;
  - `Fixture::fetched_the_archive` (:130) hard-codes `GET /archive.zip`: the tool cases check
    `fixture.lines()` for their own asset path (or a second helper taking the path);
  - `fake_env` and `unresolvable_registry` are private fns of `box_probe.rs` (:25-63), a sibling
    module of the same `it` binary: copy them (a few lines each) rather than widen
    `box_probe.rs`;
  - `with_probe_env` takes `Arc<dyn HardwareSource>`: pass
    `Arc::new(FixedHardware(Hardware { .. }))` as `box_probe.rs:67-75` does;
  - `drive_to_end` is `Harness::drive_to_end`, used as `rig.harness.drive_to_end()`;
  - the checksums file needs a SHA-256: `sha2` is a normal dependency of `htui`
    (`Cargo.toml:86`), so the test may use it as `agent_worker.rs`'s `sha256_hex` does.

**Tests first:**
- `boxes_lists_the_seeded_tool_with_its_latest_and_c_opens_it`: the row reads
  `not installed … 1.2.3`. One release `GET`.
- `boxes_tool_consent_then_n_fetches_no_archive`: `c`, `i`, then the consent shows
  `ToolPlan::consent_lines()` (the archive URL and the digest). `n` gives `install declined`, and
  the archive was never fetched.
- `boxes_tool_install_y_streams_to_installed_and_the_probe_lists_it`: `c`, `i`, `y`, then
  `drive_to_end` within `PATIENCE`. The notice reads `installed faketool 1.2.3`, the row reads
  `installed` (presence-only), and the box re-read lists `faketool` (`R-AGT-6`).

**Check:**
`cargo nextest run -p htui --all-features -E 'binary(it) and test(/^install::/)'`
· `cargo clippy -p htui --all-features --all-targets -- -D warnings` · `cargo fmt`.

## Risks

| Risk | Mitigation |
|---|---|
| A frame of the other section's stream lands while Boxes is `Planning` (the claim refusal and an agent install's last frame can interleave) | Boxes accepts `ToolPlan` only for its own key and `ToolDone` only while `Running`; a stray `Failed`/`Cancelled` drops it to `Idle` with a notice, and the next `i` recovers (same residual as M1 R1b, mirrored) |
| Agents' `Failed{"install_cancel"}` arm is unguarded (`agents/mod.rs:1010-1019`): a refused Boxes cancel closes an open Agents consent | Only reachable when Boxes' install ended between `x` and the serve; not changed here, noted for review |
| Moved snapshots beyond `box_settings` | T2 runs the whole htui `it` binary once |
| GitHub's unauthenticated limit (60/h) | One `GET` per hour per GitHub-hosted seed key; failures retried every 5 min at most; `r` in the tools view is the only forced read |
| 80×24 detail overflow | One clipped row, plus the spacer-drop rule; `demo_80` pins that `probe spec:` stays |
| `c` collides with a chord in a stack the validator walks | The validator test names the clash; pick another free chord |
| Presence-only probes (serena, headroom: M1 risk rows) show `installed`, never `current` | Expected; the plan decides via the manifest record (Current/Update) |

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| `latest::read` is `pub async fn` in `pub mod latest`, reachable as `htui_agent::install::tool::latest::read` | true | install/tool/latest.rs:51 `pub async fn read(installer: &Installer, read: &LatestRead) -> Result<Latest, String>`; tool/mod.rs:21 `pub mod latest;` |
| `plan::older` is private and is the comparison `decide` uses | true | install/tool/plan.rs:329 `fn older(installed: &str, latest: &str) -> bool`; used by `decide` at :298, :311; re-export line is tool/mod.rs:42 `pub use plan::{ToolPlanRequest, plan};` |
| Non-network tool-plan refusals reply `StoreReply::Failed { request: "tool_install_plan" }`; network ones `InstallFrame::Failed { manual: Some }` | amended | agent_worker.rs:4167-4172, 4196-4204 hold; but `Installer::new` failing sends `InstallFrame::Failed { manual: None }` (:4150-4162), and so does a panicked task (`install_failed`, :4986-4991). M2-D4 Frames now says `manual: None` in `Planning` → `Idle` + notice |
| Loop-side refusals (claim, no installer, unknown key) reply `Failed` named after the request | true | agent_worker.rs:1529-1537 `Err(err) => Served::Reply(failed("tool_install_plan", &err))`; refusal order :2226-2232 (`install_config()?`, `claim_is_free()?`, `tool_entry(&key)?`) |
| `Background::reading` holds no claim; `check_provider` is the spawn-and-answer shape to copy | true | agent_worker.rs:654-659 `writes: Writes::Nothing`; :691-693 `writes_agent_box` is what `claim_is_free` asks; `check_provider` :1967-2003 pushes `Background::reading(task)` with `Answer::at(..)` |
| The runtime's seed honours `with_tool_seed` via `tool_entry` | true | agent_worker.rs:915-918 `with_tool_seed`; :2462-2466 `self.tool_seed.as_deref().unwrap_or_else(\|\| htui_agent::install::tool::seed())`; only constructor `new` :706-717 (`tool_seed: None`) |
| The runtime-served request lists are exactly the four named in T1 | true | store_worker.rs:2971-2993 (no-runtime arm), 4200-4227 (loop arm), testkit.rs:333-354, agent_worker.rs:1408 `match &envelope.request` (fallback `other =>` :1583); plus `name()` :1626. `ToolInstallConfirm` appears nowhere else in src |
| No exhaustive `match` on `StoreReply` outside wildcard arms | true | no `impl StoreReply`; app/update.rs:689 `_ => {}`; rare variants (`WorkerLogs`, `ToolCalls`, `Activity`) are matched only in their own views or `let`-else |
| Every Settings section sees every reply (fan-out) | true | ui/tabs/settings/mod.rs:460-464 `for section in &mut self.sections.sections { section.on_reply(reply, ctx) }` |
| `absorbs_failure` keeps a refused request off the status line | true | settings/mod.rs:189-194 (default false), :476-481 (any section); app/update.rs:596-601 `absorbed` asks the origin tab. Boxes overrides it in `boxes.rs`, so `settings/mod.rs` needs no edit |
| `AGENTS_CONSENT`'s view layer is `Context::SettingsAgents`, so it cannot serve Boxes overrides | true | keys/views.rs:239-245 `Layer::view(Context::SettingsAgents, &[])`; per-context override shown by load.rs:1456-1474 |
| New stacks must join `VIEW_STACKS`, `DELEGATES` and `DECLARED` | true | views.rs:1561-1675 (`VIEW_STACKS`), 1677-1692 (`DELEGATES`, "every entry must carry an act its stack's naming files do not name": both new stacks hold `SETTINGS`, so both need `SETTINGS_TAB_RS`), stack.rs:225-409 (`DECLARED`); views.rs:2711 asserts every `DELEGATES` name is declared |
| `c`, `i`, `x` are free in `BOXES_BROWSE`/`BOXES_TOOLS` | true | docs/htui-keys.md: `common.clear = c` is not in `BOXES_BROWSE`'s `Layer::only(Common, [Reload, Dismiss])` (views.rs:581) nor in `BOXES_TOOLS`' `[Reload, Back]`; `[global]`, `[list]` (`LIST` = down/up only), `[settings]`, `[history]`, `[settings.boxes]` bind none. Pinned tests that rebind onto `x`/`i` move: see the added row below |
| `docs/htui-keys.md` is pinned byte for byte by `keys_file::reference_page` | true | tests/it/keys_file.rs:815-836 `block == htui::keys::print(&Keys::defaults())`; message names `cargo run -q -p htui -- --default-keys --print-keys` |
| `demo_80` fills the 21 body rows and the detail pane does not scroll | true (citation corrected) | it__box_settings__demo_80.snap:7-27 = 21 rows, :26 the blank spacer, :27 `probe spec:`; the comment is boxes.rs:1088 (not :1063) |
| `box_tool.name` is the probe key, and an unversioned tool has an empty `version` | true | htui-core model/box_.rs:105-113 `ProbedTool { name: "the key of the probe spec's tools map", version: "empty for a presence-only tool" }`; `BoxTool` :88-102; boxes.rs:1252-1262 renders it so |
| `ToolOutcome::{Installed, Failed}` carry `key`, `action`, `version`/`reason`, `shadowed_by`, `restored` | true | install/tool/mod.rs:204-241: `Installed { key, action, version, tool, probe, record, removed_versions, shadowed_by }`, `Failed { key, action, reason, probe, restored, record }` |
| `ToolSeed` deserialises from JSON with public fields, and `InstallConfig` fields are public for struct update | true | install/tool/seed.rs:23-48 (`pub tools`, `pub probe`, `pub latest`, `pub sources`, `deny_unknown_fields`); install/mod.rs:101-130 all `pub`, `new(registry_base, root_override)` :155; agent_worker.rs:12464-12486, 12555-12567 do both |
| `futures` is a dependency of `htui` | true | crates/htui/Cargo.toml:52 |
| `crates/htui/src/keys/` is a slow-sweep path | true | scripts/gate.sh:57 `SLOW_SWEEP_PATHS=(crates/htui/src/keys/)` |
| T1, T2, T3 file sets are disjoint | amended | still disjoint after adding `agents/mod.rs`, `keys/validate.rs`, `tests/it/keys_file.rs` to T2 (T1: store_worker, agent_worker, testkit, htui-agent plan.rs + tool/mod.rs; T3: tests/it/install.rs only) |
| *Added:* every exhaustive `Mode` match in boxes.rs is listed in T2 | amended | seven exhaustive: `editor_box` :400, `on_stale` tuple :489-510, `on_editor_key` :668, `submit` :732, `on_paste` :842, `stack` :1289, `hint_text` :1302. `captures_input` :836, `on_key` :854, render :989 and `detail`'s `cycle` :1238 are `matches!` (not compiler-enforced); render has no `Mode` match. T2 now lists both groups |
| *Added:* every exhaustive `match` on `StoreRequest` is listed in T1 | true | the five in T1 plus the pinned name test `the_install_requests_are_named_and_refused_without_a_runtime` (store_worker.rs:7137); no `wants_runtime`/`is_install` helper (`is_qdrant` :1610 and `changes_qdrant_url` :1617 are name/`matches!` based); `failed_for` :3641 wildcards; `try_serve`'s write match :3371 lists store writes only |
| *Added:* the only exhaustive `InstallFrame` match is Agents' `on_install_frame` | true | `InstallFrame::ToolDone` appears in src only at flows.rs:967 and agent_worker.rs (producer + tests); no new frame variant, so nothing breaks |
| *Added:* `phase_cell` and `CANCELLING` are `pub(super)` | amended | flows.rs:33 `pub(super) const CANCELLING`, :1089 `pub(super) fn phase_cell`; `mod flows;` is private (agents/mod.rs:65), so `pub(crate)` alone is not enough: T2 adds a `pub(crate) use` in `agents/mod.rs` |
| *Added:* `Act` enum, `ALL`, `position` and the count test | amended | enum catalogue.rs:451 (`BoxesLogLevel` :589); `ALL` :2907 and `position` :3171 are in the test module, appended (247 for `BoxesLogLevel` despite its enum place); `every_act_has_exactly_one_row` pins `CATALOGUE.len() == 258` (:3474) → 261; `every_act_is_listed_and_has_a_row` (:3435) checks `ALL.len() == CATALOGUE.len()`; `every_m2_row_is_since_2` unaffected (`row()` defaults `since: 1`, :1060-1074) |
| *Added:* `kit::list` exists and Boxes' `render_list` uses it | true | boxes.rs:48 `use crate::ui::kit::list::{self, RowKind}`; :1061-1091 builds `list::Row { line, kind: RowKind::Item }`, `list::scroll_into_view`, `list::render(frame, area, &rows, at, offset, ctx.accent(), ctx.theme)` |
| *Added:* `ToolSeed`/`ToolEntry`/`BoxTool` field names used in T1/T3 | true | `ToolSeed.tools`, `ToolEntry { probe, license, license_url, latest: LatestRead, sources }` (seed.rs:25-48), `LatestRead::GithubRelease { repo }` tag `kind: github_release` (:51-64), `ArchiveAsset { asset, cmd }` (:119-126); `BoxRecord.tools: Vec<BoxTool>` (box_.rs:148), `BoxTool { name, version, path, .. }` |
| *Added:* `with_tool_seed`, `with_installer`, `with_probe_env`, `MemStore::demo()`, `box_probe::spec::SETTING_KEY` | true | agent_worker.rs:905 `with_installer(self, InstallConfig)`, :915 `with_tool_seed(self, ToolSeed)`, :762 `with_probe_env(self, ProbeEnv, Arc<dyn HardwareSource>)`; htui-agent box_probe/spec.rs:52 `pub const SETTING_KEY`; `MemStore::set_app_setting` mem.rs:980 (pub, "tests only" doc) |
| *Added:* `tests/it/install.rs` has `Fixture`/`Route`/`Rig`/`PATIENCE`/`drive_to_end` | amended | `Route` :54 (Default), `Fixture` :69 (`lines()` :119), `PATIENCE` :46, `Rig` :341; `drive_to_end` is `Harness`'s; but `stored_zip` names its entry `demo_server` (:262), `fetched_the_archive` hard-codes `/archive.zip` (:130), and `fake_env`/`unresolvable_registry` live privately in box_probe.rs. T3's rig notes now cover each |
| *Added:* T1/T2/T3 check commands are well-formed | true | `--lib -- a:: b::` form; module names `agent_worker::tests` (agent_worker.rs:6045), `store_worker::tests` (:4679), `testkit::tests` (testkit.rs:927); `tests/it/{box_settings,settings,keys,keys_file,no_hardcoded_keys,install}.rs` exist; htui-agent `tests/it/tool_plan.rs` and `tests/extensibility.rs` exist |
| *Added:* only the `load.rs` "has …" list moves among the key tests | false → amended | `x`/`i` defaults move pinned lists: load.rs:835 (`[settings.boxes] dismiss = ["x"]` must load), load.rs ~1240-1258 and validate.rs ~1466-1490 and keys_file.rs ~263 (`[global] quit = "x"` lists), validate.rs:1613 (`[common] back = ["i"]` clean; `BOXES_TOOLS` pairs `back` with `install = i`). T2 owns `validate.rs` and `keys_file.rs` now |
| *Added:* Boxes' existing tests outside the new cases do not move except `activation_asks_for_boxes` | false → amended | box_settings.rs:1276 `a_boxes_reload_override_moves_boxes_alone` asserts `F5` queues 1; Browse reload now queues 2 (M2-D2b). Listed under T2's tests |
| *Added:* Agents' `swallows` can serve Boxes' consent | false → amended | agents/mod.rs:816-826 private `fn swallows` resolves through `views::AGENTS_BROWSE` only; M2-D4 Consent now has Boxes write its own over `BOXES_TOOLS` |

## Acceptance

- On this box, Settings > Boxes shows `code tools` with an installed/update count. Another box
  shows no such row.
- `c` lists every seed key with its installed version, its latest version and a state word. A
  failed latest read shows `latest unknown: <reason>`, and the section never fails as a whole.
- `i` opens the consent pane with `ToolPlan::consent_lines()`. `y` runs the install, the row
  shows progress, and `x` cancels. When it finishes, the notice reads `installed|updated <key>
  <version>` and the row reflects the box probe's re-read. `n`/Esc declines with nothing fetched.
- An agent install's frames never move the tools view, and a tool install's frames never move
  the Agents section.
- A second `ToolVersions` inside the hour costs no network. `r` in the tools view reads again.
- Every new key is in `keys.toml`'s catalogue and the regenerated `docs/htui-keys.md`, and no key
  literal appears in `boxes.rs`.
- Each task's checks pass, then the workspace gate (`bash scripts/gate.sh`) at close-out.
