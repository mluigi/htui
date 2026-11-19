# Plan: MOD-118 M1 — The requirements sub-tab and the tree

**Item**: MOD-118 — Requirements in Workspaces: nesting, splits, graph
**Source PRD**: `.claude/prds/mod-118-requirements-in-workspaces.prd.md`
**Selected Milestone**: 1 — The sub-tab and the tree
**Routing**: routed as PRD by `/handoff-run` (C2, C3, C4); PRD gate answered (Q1-Q2, 2026-11-19). Sandbox run
`hr/MOD-118`, plan written at `a5ce3f86`. Survey: `/tmp/mod-118-survey.md` (sandbox-local).
**Requirements**: `R-TUI-14`, `R-ENT-14`, `R-ENT-15` (coverage through splits), `R-TUI-13` (jumps are history)
**Complexity**: Large (one `ReadStore` read on every implementor, one read conformance case, two `.sqlx` entries, a
pure coverage derivation, the first nested demo fixture; the requirements snapshot widened; a shell change so a jump
inside one place is a history entry; the Requirements tab moved into a Workspaces sub-tab and removed, so every tab
digit after it moves down by one: about 41 snapshot files move and 10 go)
**Status**: DRAFT (not fact-checked; see "Verified claims")

## Summary

Requirements live in their own tab as a flat project → area → requirement list that ignores `refines_id`, never shows
a `W-` requirement, draws citing items as text nobody can select and shows no coverage. M1 gives the Workspaces tab's
detail pane working sub-tabs (`h`/`l`, the Backlog's keys) and a **requirements** sub-tab. On a workspace row it shows
the workspace's own `W-` requirements (its scope-row project), each with "split into ⇢" rows naming the project
requirements that refine it; on a project row it shows that project's `R-` requirements, with "↑ from W-…" on those
that refine a workspace one. Each is a tree with `├─ └─ │` connectors, a coverage glyph (`●` covered, `◐` in
progress, `○` open) equal to the store's derivation, and one selectable `↳` row per citing item. `Enter` on a `↳`,
`⇢` or `↑` row jumps (to the Backlog item, or to the other requirement) and `⌫` comes back to the row. The old tab's
actions (area `a`, the field form `n`, amend `e`, withdraw `W`, filter `/`, fold) move with its code; the
Requirements tab is removed and a requirement reveal (the concepts search) lands on the sub-tab with the cursor on
it. A nested demo fixture (`W-PLT-1` split into `agy`'s `R-DRV-1`, nested children, a citation) makes the snapshots
show all of it. The graph (`v`) is M2, the modal and splits-as-one-transaction M3, drafts M4.

## Shared decisions

- **D1 — What the TUI receives: the requirements snapshot, widened.** `StoreRequest::Requirements(Scope)` stays the
  one read, now sent with the selected workspace's `Scope::from_workspace` (any listed workspace, not only the open
  one). `RequirementsSnapshot` (`crates/htui/src/requirements.rs`) gains:
  `workspace_id: WorkspaceId` (`is_for` compares it too: two workspaces with equal project lists, e.g. both empty,
  must not take each other's reply); `workspace: Option<ProjectRequirements>` (the scope row's entry, from
  `Backend::scope_project`; `None` without a scope row; kept **beside** `projects` so the old tab, alive until T5,
  never sees it); `coverage: HashMap<RequirementId, Vec<CoverageRow>>` (every live citation of every requirement
  held); `states: HashMap<RequirementId, CoverageState>` (D3); `outside: Vec<Requirement>` (parents named by a held
  row's `refines_id` that no held entry has: another workspace's `W-`, read one `requirement(id)` each). `writable`
  keeps its meaning and is the "authoritative" flag (D4). Reads per snapshot: `this_user`, `scope_project`, then per
  project (scope row + members) `requirement_spec`, `requirement_areas`, `requirements`, and D2's batch read; plus
  one per outside parent (normally none). **Never one per requirement.**
- **D2 — One batch coverage read per project.** `ReadStore::project_requirement_coverage(project) ->
  Result<Vec<(RequirementId, CoverageRow)>>`: every live citation of every requirement of the project, per
  requirement exactly the rows and order `requirement_coverage(id)` answers, requirements in `requirements`' list
  order; empty for an unknown project. A required trait method on every `ReadStore` implementor (no default body:
  a default looping `requirement_coverage` would hide an N+1 on `Backend`). Postgres: one `query!` (the
  `requirement_coverage` query with `r.project_id = $1` for `ir.requirement_id = $1`, the requirement's id
  selected, ordered by the requirement list order then the per-requirement order). Mirror: the same dynamic SQL
  shape as its `requirement_coverage`, sorted in Rust as its `item_requirements` sorts (`list_cmp`).
  `WorkerStore` is not extended (the TUI reads through `Backend`).
- **D3 — Coverage is derived in Rust over the held set.** New pure
  `CoverageState::of_set<'a>(rows: impl IntoIterator<Item = &'a Requirement>, citations: &HashMap<RequirementId,
  Vec<CoverageRow>>) -> HashMap<RequirementId, CoverageState>` in `htui_core::model::requirement`: the walk of
  `requirement_coverage_state` (`traits.rs:5352`) over rows already read (refinements = the **active** rows whose
  `refines_id` names it; else `of_citations`; iterative post-order). It equals the store walk for every row whose
  refinements are all in the set, and a workspace snapshot (scope row + every member) is closed under refinement by
  MOD-149's reach rules (a project requirement refines only its own project's or one of its workspaces'). The worker
  computes `states` in `requirements::snapshot`; the TUI never calls the store walk. Pinned against the walk by the
  read case (T2) and a worker test (T3).
- **D4 — Offline coverage is shown and marked (PRD open question 2, settled).** With `writable == false` the glyphs
  are still drawn, dimmed, and the sub-tab's legend line reads `offline: coverage from this box's mirror, which may
  miss other projects' splits`. Reason: hiding loses what the mirror does know, and MOD-149's doc on
  `requirement_coverage_state` only asks that an offline answer not pass as authoritative; one line of words says it
  (status never by colour alone).
- **D5 — Sub-tab keys: the Backlog's (PRD open question 1, settled).** `pane.next_subtab` (`l`, `]`, `shift-right`)
  and `pane.prev_subtab` (`h`, `[`, `shift-left`), already in `[pane]` (`catalogue.rs:1261-1278`). Reason: one
  meaning per key across tabs, no new act, nothing for MOD-117 to collide with (its components sub-tab rides the same
  keys). `views::WORKSPACES_BROWSE` swaps `PANE_SCROLL` for `PANE` (every `pane` act). Cycling wraps.
- **D6 — Sub-tab state.** `enum SubTab { Overview, Requirements }` in `ui/tabs/workspaces/mod.rs`, ids
  `"overview"`/`"requirements"` (the chip words), one per tab (kept across cursor moves, as the spike's `t.subtab`).
  `location` always reports `subtab: Some(id)`, `subtab_title: Some(id.to_owned())`, so a switch is a history place
  (coarse place changes) and the header's back chip reads `Workspaces › overview`. `restore` takes the sub-tab back.
  MOD-117 adds `Components` between the two at collect.
- **D7 — What the requirements sub-tab shows.** A `Workspace` or `Overview` entry: the workspace's scope-row tree
  (`snapshot.workspace`); a `Project` entry: that project's tree. Inside the detail pane: a legend line (`● covered ·
  ◐ in progress · ○ open`, plus D4's offline sentence), the tree above, and the selected requirement's detail (the
  old `detail.rs`: body, rationale, priority/state/version, revisions; its coverage section goes, the `↳` rows replace
  it) or an open form below, `Layout::vertical([Fill(3), Fill(2)])`; under 12 inner rows the lower part goes and the
  tree fills the pane. Pane title as the overview's (`title_of`).
- **D8 — Tree rows** (pure, `ui/tabs/workspaces/requirements/tree.rs`, grown from the old `tree.rs`). Per area in
  `(position, code)` order an area header row; under it the top-level requirements (`refines_id` `None` or naming a
  requirement of another owner) in list order, each followed by: `↑ from <KEY> <first body line>` when it refines
  another owner's requirement (`  (another workspace)` for an `outside` one); for a scope-row requirement, a dim
  `split into` line and one `⇢ <glyph> <KEY> <project slug> <first body line>` row per member requirement refining
  it; one `↳ <item status glyph> <ITEM-KEY> <title>[ · <kind>]` row per live citation (the kind word unless
  `addresses`); `nobody covers it yet` (dim, not selectable) when it has no citation, no split and no child; then
  its nested children with `├─ `/`└─ ` and `│  ` continuation. A requirement row: connector, glyph (or `withdrawn`
  for a withdrawn row, dimmed), key, the body's first line, `later` when not `must`. Folding works per area and per
  requirement with children. The filter (`/`, old semantics: key or body substring) keeps a match's ancestors so the
  tree stays connected.
- **D9 — `Enter` and jumps.** New act `requirements.open` (`Act::RequirementsOpen`, `[requirements]`, default
  `enter`, "go to"). On a `↳` row → `Action::Reveal(RevealTarget::Item { id, key })`; on a `⇢` or `↑` row →
  `Action::Reveal(RevealTarget::Requirement { id, key })` of the other requirement; on a requirement with children or
  an area → fold; else not taken (the stack's `list.fold` follows, folding the workspace group when the list pane
  is focused). **The shell records a reveal that moves the location at all** (R-TUI-13: "every jump"): `App::reveal`
  sets a `jumped` flag that `App::recorded` reads, and then calls a new `History::jump(before, &after)` that pushes
  `before` when the full place differs (tab, pane or `TabLoc`), not only the coarse one. Back from the jumped-to row
  therefore lands on the `⇢`/`↑` row. (The Backlog graph's `Enter` re-root, already an `Action::Reveal`, becomes a
  history place too, as R-TUI-13 asks.)
- **D10 — Cursor strings.** `TabLoc.cursor` = `<entry>` (today's `workspace:`/`overview:`/`project:`) or, on the
  requirements sub-tab with a row selected, `<entry>|<row>`: `area:<id>`, `req:<id>:<key>`, `from:<id>:<parent>`,
  `split:<id>:<child>`, `item:<id>:<item>:<kind>`. `restore` selects the entry, the sub-tab, then the row; a
  requirement the snapshot no longer holds goes through the reveal path with its key (the old tab's
  `restore`, `requirements/mod.rs:1550-1571`).
- **D11 — Keys on the sub-tab** (every key a catalogue row). New stack `views::WORKSPACES_REQUIREMENTS`:
  `Layer::view(Context::Requirements, [RequirementsOpen, RequirementsNewArea, RequirementsAmend,
  RequirementsWithdraw, RequirementsFilter])`, `Layer::only(Context::Workspaces, [WorkspacesOpen, WorkspacesStop,
  WorkspacesResume, WorkspacesNew, WorkspacesTarget])`, `Layer::only(Context::Common, [New, Reload, Back])`,
  `LIST_ALL`, `PANE`, `LAYOUT`, `HISTORY`, `GLOBAL`. So on this sub-tab `e` amends and `d` is unbound (the
  workspace's edit and delete stay on the overview sub-tab, OQ1); forms keep `REQUIREMENTS_FORM`, `AREA_FORM`,
  `REQUIREMENTS_WITHDRAW`. The `[requirements]` table keeps its name and rows, so a user `keys.toml` naming it keeps
  loading. `j`/`k` move the workspace list with the list focused and the tree cursor with the detail focused
  (`Step::by_focus`'s split). Slot plan as MOD-116 M1 D10: T4 appends the act, its row and a `DECLARED` entry ("in
  Workspaces › requirements"); T5 deletes `REQUIREMENTS_BROWSE` and its `DECLARED` entry ("in Requirements",
  `stack.rs:298`) and moves the new entry into that slot.
- **D12 — The field form stays (M3 replaces it) and nests cheaply.** `n` on an area row mints top-level in it; `n` on
  a requirement row mints a nested child (`refines` = that row, area = its area, the form title names the parent).
  `StoreRequest::MintRequirement` gains `refines: Option<RequirementId>`, passed to `NewRequirement.refines_id`
  (`requirements.rs:574`); the store's MOD-149 refusals (reach, area, withdrawn parent) reach the form's notice as
  any refusal does. Cross-owner splits are created by M3's modal, not here. The deciding item of a `W-` amend or
  withdraw is an item of the scope row, as for any requirement its own project's (`deciding_item` `requirements.rs:795`, unchanged).
- **D13 — Reveal routing.** `app.reveal_tabs` maps `RevealKind::Requirement` to `WorkspacesTab::ID` (T4). The tab's
  `reveal`: switch to the requirements sub-tab; a requirement the held snapshot holds → its entry (scope row →
  `Entry::Workspace`, member → `Entry::Project`), its ancestors unfolded, the cursor on it, its detail read; else
  remember it, select the open workspace's row and read its snapshot, then decide on arrival; not there → the old
  tab's miss sentence on the sub-tab (`tests/it/reveal.rs` `revealing_an_unknown_requirement_says_so_on_the_tab`).
  An open form keeps its text and says `CLOSE_THE_FIELD_FIRST`, as the old tab does.
- **D14 — Removing the tab moves the digits.** Requirements is tab 4 today (`app/mod.rs:77`): after T5 Settings is
  `4`, Chat `5`, Logs `6`. `Act::tab_index` follows registration order; every test pressing `5`-`7` over
  `register_all` presses one less.
- **D15 — The nested fixture (MOD-149 L8).** In the Platform scope row (`ids::PROJECT_SCOPE_PLATFORM`): area `PLT`
  ("Platform"), `W-PLT-1` ("A run can be stopped and resumed from any screen.") and its nested child `W-PLT-1.1`. In
  `agy`: area `DRV` ("Driver"), `R-DRV-1` refining `W-PLT-1` across owners (the split), nested `R-DRV-1.1` and
  `R-DRV-1.2`; `agy` `FIX-1` (`ids::AGY_FIX_1`, open) `addresses` `R-DRV-1.1` at v1. Revision 1 for each new row.
  `htui` and `vulkan-tutorials` are untouched (their snapshots, delete counts and Reqs pickers do not move).
  Expected coverage: `R-DRV-1.1` in progress, `R-DRV-1.2` open, `R-DRV-1` in progress, `W-PLT-1.1` open, `W-PLT-1`
  in progress. `DemoData.requirement_child_counter: HashMap<RequirementId, i32>` = `{W-PLT-1: 1, R-DRV-1: 2}`; the
  Postgres loader inserts requirements parents first and the child counters after them.
- **D16 — Snapshots are reviewed, never blindly accepted** (MOD-116 M1 D13). A task that moves snapshots runs
  `cargo insta test -p htui --all-features` then `cargo insta pending-snapshots` and reads every `.snap.new` against
  what the task says should move; the tab-removal task also runs the whole suite with `INSTA_UPDATE=no cargo test
  -p htui --all-features --test it`. Memory: grepping `.snap` undercounts; the full run is the authority.
- **D17 — Not in M1.** `v` graph (M2); `N` modal, rewrite, batch mint of a split (M3); requirement drafts (M4); the
  components sub-tab (MOD-117); re-parenting (out of scope).

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Backlog sub-tab cycling | `ui/tabs/backlog/mod.rs:463` (`Act::PaneNextSubtab => self.detail.cycle_next()`), `backlog/hints.rs:19`, `tests/it/backlog.rs:445` `h_and_l_cycle_the_sub_tabs_both_ways` | the `[pane]` acts, a hint pair, a both-ways test |
| Chip strip | `kit/pane.rs:110` `Pane::sub_tabs(titles, active)`; `workspaces/mod.rs:1077` | active index from state |
| A `ReadStore` read on every implementor | `requirement_coverage`: trait `traits.rs:325`, Mem `mem.rs:14155`, Pg `pg/read.rs:1565`, mirror `cache/read.rs:1695`, `Backend` `backend.rs:1518`, `Writer` `writer.rs:327`, `UsageSpy` `htui-agent/src/conformance.rs:749`, `SpyStore` `htui-agent/tests/it/recorder.rs:438`, `Unlisted` `vector_sync.rs:2229` | forwards are one line |
| Read conformance case over the fixture | `READ_CASES` `conformance.rs:2258`, `run_read_case`; pin `mem_store.rs:171` (17) | reads only; MemStore, PgStore and the mirror |
| Store walk to mirror in Rust | `requirement_coverage_state` `traits.rs:5352` | iterative post-order, active refinements only |
| Fixture rows + ids | `fixtures.rs:367-376` (`demo_ids!` requirement block), `:2116-2207` (areas, counters, rows), `:2297-2333` (citations) | `demo_uuid` classes, `top_level_key`/`child_key` |
| Demo loader order | `pg/demo.rs:567-680` | foreign-key order, sorted counters |
| Worker-assembled snapshot | `requirements.rs:333-363` (`snapshot`), `:871-881` (`answer`) | one read per event; writes re-read |
| Requirement tab machinery to move | `ui/tabs/requirements/mod.rs` (`write_key` :429-506, `on_browse_key` :516-564, `save` :659-781, `location`/`restore`/`reveal` :1527-1599), `forms.rs`, `detail.rs`, `tree.rs` | moved, not rewritten |
| Scope row lookup | `store_worker.rs:3750` `scope_row_ref`, `Scope::with_scope_row` (`model/scope.rs`) | `backend.scope_project(ws)` |
| History | `ui/shell/history.rs:51` `record`, `app/state.rs:748-763` `recorded` | the shell records around a dispatch |
| Snapshot churn of a tab move | MOD-116 M1 T4 (`.claude/plans/mod-116-m1-workspaces-tab.plan.md`) | strip-only diffs, listed files |

## Tasks

Order **T1 → T2 → T3 → T4 → T5**, one serial lane. **T2 is the foundation** (store read, derivation, fixture);
T3-T5 build on it. T1 is independent of T2 and small on purpose, so it can be cherry-picked ahead of MOD-117. Every
task leaves `cargo check --workspace --all-targets --all-features` green and runs only its own checks (never the
workspace gate). Integration tests are modules of each crate's `it` binary: run with `--all-features`. Grep every test
log for `SIGABRT`. File sets intersect only where listed: T1/T4/T5 share `workspaces/mod.rs` and `keys/views.rs`;
T3/T4/T5 share `requirements.rs`/`app/*`; serial order makes that safe.

### T1: Sub-tab switching in the Workspaces tab (small, separate)

- **Files**: `crates/htui/src/ui/tabs/workspaces/mod.rs`; `crates/htui/src/keys/views.rs` (`WORKSPACES_BROWSE`
  `:1395`, its resolve tests `:2320-2343`); `crates/htui/tests/it/workspaces_tab.rs`;
  `crates/htui/tests/it/snapshots/it__workspaces_tab__sub_tab_requirements_100.snap` (CREATE); snapshots whose hint
  row or back chip moves (D16).
- **Types and signatures** (in `workspaces/mod.rs`):
  ```rust
  /// MOD-118 M1 D6: the detail pane's sub-tab, one per tab, kept across cursor moves.
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
  enum SubTab { #[default] Overview, Requirements }
  impl SubTab {
      const ALL: [Self; 2] = [Self::Overview, Self::Requirements];
      const fn id(self) -> &'static str;            // "overview" | "requirements"
      fn parse(id: &str) -> Option<Self>;
      const fn index(self) -> usize;                 // position in ALL, for `Pane::sub_tabs`
      fn next(self) -> Self; fn prev(self) -> Self;  // wrap
  }
  const SUB_TABS: &[&str] = &["overview", "requirements"];   // replaces `["overview"]` (:252)
  // WorkspacesTab gains `subtab: SubTab`.
  ```
- **Behaviour**: `on_key` (browse) takes `Act::PaneNextSubtab`/`PanePrevSubtab` (reset the detail scroll);
  `render_detail` draws `.sub_tabs(SUB_TABS, self.subtab.index())` and, on `Requirements`, the kit empty state
  `no requirements read yet` / `NextStep("they appear once the store answers")` (T4 keeps exactly these words as its
  reading state, so this snapshot does not move then); `location` per D6 (cursor unchanged); `restore` sets the
  sub-tab from `loc.subtab` (unknown id → refuse, as an unknown cursor does). Every browse hint spec
  (`HINT_IDLE`, `HINT_STOP`, `HINT_FORCE`, `HINT_RESUME`) gains `Hint::Pair(Act::PanePrevSubtab,
  Act::PaneNextSubtab, "sub-tab")` last (first to go when the pane is narrow). `WORKSPACES_BROWSE`: `PANE_SCROLL` →
  `PANE`; update its doc.
- **Tests first**:
  - `workspaces/mod.rs` unit: `a_sub_tab_s_id_parses_back_and_cycles_both_ways`; `location_names_the_sub_tab_and_
    restore_takes_it_back` (Requirements + a project entry round-trip; an unknown sub-tab id is refused).
  - `views.rs`: `resolve(WORKSPACES_BROWSE, "l") == [PaneNextSubtab]`, `"h"` → `[PanePrevSubtab]`, `"]"`, `"["`;
    `"J"` still `[PaneScrollDown]`.
  - `tests/it/workspaces_tab.rs`: `l_and_h_switch_the_detail_sub_tab_both_ways` (snapshot `sub_tab_requirements_100`
    after `l`; `h` back to overview; `h` from overview wraps to requirements);
    `the_sub_tab_stays_when_the_cursor_moves_to_another_workspace`; `a_sub_tab_switch_is_a_history_place` (over
    `register_all` as `tests/it/integration.rs` builds it: `1`, `l`, `backspace` lands on overview; the header's back
    chip named `Workspaces › overview` before the `backspace`).
- **Snapshots**: new `sub_tab_requirements_100`; existing `it__workspaces_*` files may change in the hint row only
  (the `h/l sub-tab` pair where it fits) and any back chip naming Workspaces gains `› overview`; nothing else.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: keys::views::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^shell::/) or test(/^integration::/) or test(/^keys/) or test(/^no_hardcoded_keys::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D16: hint rows and back chips only
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T2: Batch coverage read, the coverage derivation and the nested fixture (**foundation**)

- **Files**:
  - `crates/htui-core/src/model/requirement.rs` (`CoverageState::of_set`, unit tests)
  - `crates/htui-core/src/store/traits.rs` (trait method beside `requirement_coverage` `:325`)
  - `crates/htui-core/src/store/mem.rs` (impl beside `:14155`; `from_demo` `:702` loads the child counters)
  - `crates/htui-core/src/store/conformance.rs` (read case, `READ_CASES` `:2258`, `run_read_case` arm)
  - `crates/htui-core/src/fixtures.rs` (ids, `DemoData` field, rows, counters, revisions, citation, unit tests)
  - `crates/htui-core/tests/it/mem_store.rs` (`READ_CASES.len()` 17 → 18 and its message, `:171`)
  - `crates/htui-store/src/pg/read.rs` (beside `:1565`), `crates/htui-store/src/cache/read.rs` (beside `:1695`),
    `crates/htui-store/src/backend.rs` (beside `:1518`), `crates/htui-store/src/writer.rs` (beside `:327`),
    `crates/htui-store/src/vector_sync.rs` (`Unlisted`, beside `:2229`), `crates/htui-store/src/pg/demo.rs`
    (`:567-680`: parents first, child counters), `crates/htui-store/.sqlx/query-<hash>.json` (CREATE, two: the
    batch read and the child-counter insert)
  - `crates/htui-store/tests/it/migrations.rs` (`load_demo_round_trips_a_count_per_table` `:5877-5935` counts
    `requirement_child_counter`), and any other htui-store pin the fixture moves (D16-style: read each failure)
  - `crates/htui-agent/src/conformance.rs` (`UsageSpy` beside `:749`), `crates/htui-agent/tests/it/recorder.rs`
    (`SpyStore` beside `:438`)
  - `crates/htui/tests/it/workspaces_create.rs` (`no_workspace` `:77`) and `workspaces_manage.rs` (`only_workspace`
    `:535`): they clear the requirement rows of a fixture without workspaces; clear the child counters too
  - htui snapshots and pins the fixture moves (expected: the old tab's `it__requirements__requirements_{tree,tree_80,
    filter,filter_typing}` gain `agy`'s `DRV` rows; Settings › Hierarchy / Workspaces delete reports of `agy` and of
    Platform's scope row count the new rows; `crates/htui/src/hierarchy.rs` tests near `:1168`/`:1271` if they read
    the demo); MCP `requirement_query`/`requirement_read` tests over the demo (`crates/htui-mcp/tests/it/`) if they
    count requirements
- **Types and signatures**:
  ```rust
  // htui_core::model::requirement
  impl CoverageState {
      /// MOD-118 M1 D3: every row of `rows` decided at once by `requirement_coverage_state`'s rule over the rows
      /// given: a row's refinements are the active rows naming it in `refines_id`; a row with none reads
      /// `of_citations(citations[id])` (absent = no citation). Equal to the store walk for every row whose
      /// refinements are all in `rows`.
      #[must_use]
      pub fn of_set<'a>(rows: impl IntoIterator<Item = &'a Requirement>,
                        citations: &HashMap<RequirementId, Vec<CoverageRow>>) -> HashMap<RequirementId, Self>;
  }
  // ReadStore, after `requirement_coverage`
  /// MOD-118 M1 D2: every live citation of every requirement of `project`, with the requirement's id: per
  /// requirement exactly `requirement_coverage`'s rows and order, requirements in `requirements`' list order;
  /// empty for an unknown project. One statement on Postgres.
  async fn project_requirement_coverage(&self, project: ProjectId) -> Result<Vec<(RequirementId, CoverageRow)>>;
  // DemoData, after `requirement_key_counter`
  /// `requirement_child_counter` rows (MOD-149 D5), keyed by parent: the highest `child_number` minted.
  pub requirement_child_counter: HashMap<RequirementId, i32>,
  ```
  New ids (`demo_ids!` requirement block): `AREA_PLT` (`REQUIREMENT_AREA`, 2), `AREA_DRV` (3); `REQ_PLT_1`
  (`REQUIREMENT`, 3), `REQ_PLT_1_1` (4), `REQ_DRV_1` (5), `REQ_DRV_1_1` (6), `REQ_DRV_1_2` (7). Rows per D15,
  keys through `Requirement::top_level_key(true, "PLT", 1)` / `child_key`; `number: None` and `child_number: Some(n)`
  on a nested row; key counters `AREA_PLT: 1`, `AREA_DRV: 1`.
  Postgres (`pg/read.rs`), mirroring `requirement_coverage`'s select list plus `r.id AS "requirement_id!:
  RequirementId"`: `WHERE r.project_id = $1 AND ir.deleted_at IS NULL ORDER BY r.area_code COLLATE "C",
  string_to_array(split_part(r.key, '-', 3), '.')::int[], r.key COLLATE "C", r.id, i.key_prefix COLLATE "C",
  i.key_number, i.id, ir.kind COLLATE "C"` (the refinements query's list order, `:1641-1665`).
  Loader (`pg/demo.rs`): requirements in depth order (a row after the row its `refines_id` names; stable within a
  depth), then `INSERT INTO requirement_child_counter (parent_id, last_value) VALUES ($1, $2)` sorted by parent id.
- **Tests first**:
  - `model/requirement.rs`: `of_set_reads_a_leaf_by_its_citations`; `of_set_decides_a_split_by_its_active_children`
    (all covered → covered, any started → in progress, a withdrawn child ignored); `of_set_walks_nested_depth_three`;
    `of_set_reads_a_row_without_citations_as_open`.
  - `fixtures.rs`: `child_counters_sit_at_every_parent_s_highest_child`; `the_nested_rows_obey_mint_s_reach_rules`
    (a child shares its parent's project and area; `R-DRV-1` is top-level in a member project of the workspace whose
    scope row holds `W-PLT-1`); `requirement_counters_sit_above_every_minted_number` still passes (nested rows have
    no `number`).
  - Read case `project_coverage_agrees_with_the_walk_over_the_fixture` (`READ_CASES` last): for every project the
    store answers (htui, agy, vulkan-tutorials, both scope rows), the batch grouped by requirement equals
    `requirement_coverage(id)` for each of `requirements(project, default)`; `CoverageState::of_set` over all of
    their rows and the batch equals `requirement_coverage_state(store, id)` for every row; on a store that holds the
    Platform scope row, D15's five expected states. Runs on MemStore, PgStore and the mirror through the existing
    `run_all_reads` bindings.
  - `pg/demo.rs`'s round trip: `load_demo_round_trips_a_count_per_table` counts `requirement_child_counter` (2).
- **`.sqlx`**: the scratch-DB recipe of MOD-116 M1 T1 (`docs/hr-sandbox.md:227-236`): `DATABASE_URL=
  postgres://postgres@localhost:5439/htui_sqlx`, `cargo sqlx migrate run --source migrations`, `cargo sqlx prepare
  -- --all-targets --all-features` from `crates/htui-store`; commit only the two new `query-*.json`. Run `EXPLAIN` of
  the batch query on the scratch DB and put its shape in the commit message.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- model::requirement:: fixtures::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-core --all-features -E 'binary(it)'
  cargo nextest run -p htui-store --all-features -E 'binary(it)'
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-mcp --all-features -E 'binary(it)'
  cargo test -p htui --all-features --lib
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D16: agy/Platform requirement rows only
  cargo clippy -p htui-core -p htui-store -p htui-agent -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui-store -p htui-agent -- -D warnings
  cargo fmt -p htui-core -p htui-store -p htui-agent -p htui --check
  (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
  ```

### T3: The widened snapshot, a nesting mint, and jumps in history (after T2)

- **Files**: `crates/htui/src/requirements.rs` (snapshot fields, `snapshot`, `MintRequirement` arm, unit tests);
  `crates/htui/src/store_worker.rs` (`MintRequirement` gains `refines`, `:1374`); `crates/htui/src/ui/tabs/
  requirements/mod.rs` (its `MintRequirement` literal: `refines: None`); every other `MintRequirement { .. }`
  literal (tests in `tests/it/requirements.rs`, `requirements_pg.rs`, `store_worker.rs`: compile-driven);
  `crates/htui/src/ui/shell/history.rs` (`History::jump`, tests); `crates/htui/src/app/state.rs` (`jumped` flag,
  `recorded`); `crates/htui/src/app/update.rs` (`reveal` sets it; tests).
- **Types and signatures**:
  ```rust
  // requirements.rs, RequirementsSnapshot (D1); `projects` and `writable` unchanged
  pub workspace_id: WorkspaceId,
  pub workspace: Option<ProjectRequirements>,
  pub coverage: HashMap<RequirementId, Vec<CoverageRow>>,
  pub states: HashMap<RequirementId, CoverageState>,
  pub outside: Vec<Requirement>,
  impl RequirementsSnapshot {
      pub fn is_for(&self, scope: &Scope) -> bool;              // + workspace_id
      pub fn requirement(&self, id: RequirementId) -> Option<&Requirement>;   // + workspace and outside
      /// The entry holding `id`: `None` for the scope row's, `Some(project)` for a member's.
      pub fn owner_of(&self, id: RequirementId) -> Option<Option<ProjectId>>;
      /// Rows refining `id` held here, in list order (children and cross-owner splits).
      pub fn refinements(&self, id: RequirementId) -> impl Iterator<Item = &Requirement>;
  }
  // store_worker.rs
  StoreRequest::MintRequirement { scope, project, area, body, rationale, priority, refines: Option<RequirementId> }
  // history.rs
  /// MOD-118 M1 D9: a jump (a reveal) from `before` to `after`: `before` is pushed when the place differs at all
  /// (tab, pane or the tab's location), the forward stack dropped; the same place records nothing.
  pub fn jump(&mut self, before: Loc, after: &Loc);
  // app/state.rs, App
  /// MOD-118 M1 D9: set by `reveal`, taken by `recorded`, which then records with `History::jump`.
  pub(super) jumped: bool,
  ```
  `snapshot`: `scope_project(scope.workspace_id)` (nil workspace → none, as `scope_row_ref`); the scope row's entry as
  each member's; `coverage` from `project_requirement_coverage` per entry, grouped; `states =
  CoverageState::of_set(all held rows ∪ outside, &coverage)`; `outside` = one `requirement(id)` per distinct
  `refines_id` not held. The `MintRequirement` arm sends `refines_id: *refines`.
- **Tests first**:
  - `requirements.rs` unit (over `Backend::memory(MemStore::demo())`, Platform's scope):
    `the_snapshot_holds_the_workspace_requirements_beside_its_projects` (`workspace` holds `W-PLT-1`, `W-PLT-1.1`;
    `projects` still `[htui, agy]`); `the_snapshot_s_states_are_the_store_walk_s` (every held id: `states[id] ==
    requirement_coverage_state(&backend, id)`, `coverage[id] == requirement_coverage(id)`);
    `a_parent_of_another_workspace_is_held_outside` (a second workspace with its own scope row and `W-` requirement,
    `agy` joined to it, an `agy` requirement minted refining that `W-`: Platform's snapshot holds it in `outside`);
    `is_for_tells_two_empty_workspaces_apart`; `a_mint_with_refines_nests_under_it` (`refines: Some(REQ_DRV_1)` →
    `RequirementWrite::Minted { key: "R-DRV-1.3", .. }`); `a_mint_out_of_reach_is_the_store_s_refusal` (an `htui`
    mint refining `R-DRV-1` → `Failed` with `requirement_refines_outside_reach`'s sentence).
  - `history.rs`: `a_jump_within_one_place_pushes_the_place_left`; `a_jump_to_the_same_place_pushes_nothing`.
  - `update.rs`/`state.rs` unit (the `app::pane` test doubles): `a_reveal_that_moves_the_cursor_is_a_history_place`
    (a tab whose `reveal` moves its cursor; back restores the old cursor); `a_reveal_that_lands_where_it_was_records_
    nothing`. Run the Backlog graph tests: a re-root by `Enter` is now a place; fix any test that pinned otherwise.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- requirements:: store_worker:: ui::shell::history:: app::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^requirements/) or test(/^reveal::/) or test(/^backlog/) or test(/^shell::/))'
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T4: The requirements sub-tab (after T3)

- **Files**:
  - CREATE `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`RequirementsView`), `.../requirements/tree.rs`
    (from `ui/tabs/requirements/tree.rs`, extended per D8)
  - MOVE (`git mv`) `crates/htui/src/ui/tabs/requirements/forms.rs` and `detail.rs` to
    `crates/htui/src/ui/tabs/workspaces/requirements/`; `detail.rs` drops its coverage section (D7);
    `crates/htui/src/ui/tabs/requirements/mod.rs` imports them from there (`pub(crate) mod forms; pub(crate) mod
    detail;` in the new module) until T5
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (`mod requirements;`, routing, `key_stack`, `absorbs_failure`
    `"requirements"`/`"requirement_detail"`/the four writes, `location`/`restore` per D10, `reveal` per D13, reads on
    switch/activation/entry change)
  - `crates/htui/src/keys/catalogue.rs` (`Act::RequirementsOpen` appended to `Act`, the tests' `ALL`, `position`
    (one more than the highest), its row after `RequirementsFilter`'s (`:2087`) with the `since` of the other
    appended rows), `crates/htui/src/keys/views.rs` (`WORKSPACES_REQUIREMENTS`, its stack-list entry, resolve tests),
    `crates/htui/src/keys/stack.rs` (`DECLARED` appended, `DECLARED.len()` 119 → 120 `:519`), `docs/htui-keys.md`
    (regenerated: `cargo run -q -p htui -- --default-keys --print-keys`)
  - `crates/htui/src/app/mod.rs` (`reveal_tabs`: `Requirement` → `WorkspacesTab::ID`, `:157`), `crates/htui/src/app/
    action.rs` (`RevealKind::Requirement` doc)
  - `crates/htui/tests/it/workspaces_requirements.rs` (CREATE), `crates/htui/tests/it/main.rs` (`mod
    workspaces_requirements;`), `crates/htui/tests/it/reveal.rs` (requirement reveals land on Workspaces),
    `crates/htui/tests/it/snapshots/it__workspaces_requirements__*.snap` (CREATE), `it__reveal__*` that move
- **Types and signatures**:
  ```rust
  // ui/tabs/workspaces/requirements/tree.rs (pure; no Ctx)
  pub(crate) enum Row { Area(RequirementAreaId), Requirement(RequirementId),
                        From { child: RequirementId, parent: RequirementId },
                        Split { parent: RequirementId, child: RequirementId },
                        Covering { requirement: RequirementId, item: ItemId, kind: CitationKind } }
  pub(crate) enum Owner { Workspace, Project(ProjectId) }
  pub(crate) struct Fold { /* areas and requirements folded */ }
  /// The selectable rows in draw order, and their lines (connectors, glyphs, D8).
  pub(crate) fn rows(snapshot: &RequirementsSnapshot, owner: Owner, fold: &Fold, filter: &str,
                     slugs: &dyn Fn(ProjectId) -> String) -> Vec<Row>;
  pub(crate) fn lines(...same..., cursor: Option<Row>, offline: bool, theme: &Theme) -> (Vec<Line<'static>>, Vec<(usize, Row)>);
  pub(crate) const fn glyph(state: CoverageState) -> &'static str;   // "●" "◐" "○"
  impl Row { fn cursor(&self, snapshot: &RequirementsSnapshot) -> String; fn parse(s: &str) -> Option<(Row, String)>; }
  // ui/tabs/workspaces/requirements/mod.rs: the old tab's state machine, not a `Tab`
  pub(crate) struct RequirementsView { snapshot: Option<Box<RequirementsSnapshot>>, selected: Option<Row>,
      fold: Fold, mode: Mode /* Browse | Filter | NewArea | Requirement | Withdraw, moved */, notice: Option<Notice>,
      busy: Option<&'static str>, detail: Option<..>, pending_reveal: Option<(RequirementId, String)>, .. }
  impl RequirementsView {
      pub(crate) fn wants(&self, scope: &Scope) -> Option<StoreRequest>;   // a read when none is held for it
      pub(crate) fn on_key(&mut self, key: KeyEvent, owner: Owner, ctx: &mut Ctx<'_>) -> Handled;
      pub(crate) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>);
      pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, owner: Owner, focus: Focus, ctx: &Ctx<'_>);
      pub(crate) fn key_stack(&self) -> Stack<'static>;     // WORKSPACES_REQUIREMENTS or the form's
      pub(crate) fn row_cursor(&self) -> Option<String>;   pub(crate) fn restore_row(&mut self, s: &str, ctx: &mut Ctx<'_>) -> bool;
      /// D13: `Some(entry owner)` when the held snapshot holds `id`; else asks and remembers it.
      pub(crate) fn reveal(&mut self, id: RequirementId, key: &str, ctx: &mut Ctx<'_>) -> Option<Owner>;
  }
  ```
  The machinery is **moved** from `ui/tabs/requirements/mod.rs` (writes, `save`, gate words, busy, notice,
  stale/hedge handling, filter mode, detail read on cursor move), the tree pane swapped for `tree::lines` and the
  list/detail split for D7's vertical split. `n` per D12 (`refines` from the row). Write keys answer as before
  (gate from `ProjectRequirements.maintainer` of the owner's entry, `writable`). `WorkspacesTab` holds
  `requirements: RequirementsView`; with `SubTab::Requirements` it routes `on_key` (after its own question/mode
  handling), the detail render, `key_stack`, and reads the snapshot for the cursor's workspace when it changes,
  on activation and on `Reload`.
- **Tests first**:
  - `tree.rs` unit (snapshot from `requirements::snapshot` over `MemStore::demo()`, Platform):
    `the_workspace_view_nests_children_and_lists_its_splits` (area `PLT`; `W-PLT-1` `◐`, `split into`, `⇢ ◐ R-DRV-1
    agy …`, `└─ ○ W-PLT-1.1`); `a_project_view_says_where_a_split_comes_from` (agy: `◐ R-DRV-1`, `↑ from W-PLT-1`,
    `├─ ◐ R-DRV-1.1` with `│  ↳ … FIX-1`, `└─ ○ R-DRV-1.2` with `nobody covers it yet`);
    `connectors_follow_the_last_child_at_depth_three` (a synthetic snapshot); `the_glyph_is_the_store_s_answer`
    (every requirement row's glyph is `glyph(requirement_coverage_state(&backend, id))`, the PRD's unit test);
    `withdrawn_rows_say_so_instead_of_a_glyph`; `a_filter_keeps_a_match_s_ancestors`;
    `a_folded_requirement_hides_its_subtree_and_links`; `every_row_cursor_parses_back`; `offline_dims_the_glyphs`.
  - `requirements/mod.rs` unit: the old tab's unit tests whose subject is writes, notices, the gate, the filter,
    fold, `restore`, `reveal` or hints (`requirements/mod.rs:1602-3230`) **moved and pointed at
    `RequirementsView`**; dropped: layout-only ones (`the_tree_and_the_detail_are_claimed_at_today_s_split`). New:
    `n_on_a_requirement_row_opens_a_nested_form`, `enter_on_each_link_row_emits_its_reveal`,
    `enter_on_a_requirement_with_children_folds_it`.
  - `views.rs`: `resolve(WORKSPACES_REQUIREMENTS, "enter") == [RequirementsOpen, ListFold]`, `"e"` → `[Amend]`,
    `"W"`, `"a"`, `"/"`, `"n"` → `[New]`, `"l"` → `[PaneNextSubtab]`, `"o"` → `[WorkspacesOpen]`, `"d"` → `[]`.
  - `tests/it/workspaces_requirements.rs` (harness over `register_all`, as `tests/it/reveal.rs` builds it; `1`,
    `l`, focus the detail): `the_workspace_s_requirements_show_nesting_splits_and_coverage` (snapshot
    `platform_workspace_120`); `a_project_s_requirements_show_where_they_come_from` (snapshot `agy_project_120`,
    `agy_project_80`); `enter_on_a_split_row_lands_on_the_project_requirement_and_back_returns`;
    `enter_on_a_from_row_lands_on_the_workspace_requirement`; `enter_on_a_covering_item_opens_it_in_the_backlog_and_
    back_returns`; `a_revealed_requirement_puts_the_cursor_on_it` (`Action::Reveal` of `R-DRV-1.2`: sub-tab
    requirements, `agy` entry, cursor on it); `a_requirement_of_no_workspace_here_says_so`;
    `offline_the_coverage_is_marked_from_the_mirror` (snapshot `offline_80`, `Backend` offline as the old
    `requirements_read_only` test makes it); `area_new_nested_amend_and_withdraw_work_from_the_sub_tab` (`a` in agy
    → area `TST`; `n` on it → `R-TST-1`; `n` on `R-DRV-1` → `R-DRV-1.3`; `e` amend with deciding `FIX-1`; `W` with
    the key typed back); `the_filter_narrows_the_tree` (snapshot `filter_80`).
  - `tests/it/reveal.rs`: its requirement cases assert the Workspaces tab is active on the requirements sub-tab.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: ui::tabs::requirements:: keys::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^reveal::/) or test(/^requirements/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^concepts_search::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # new it__workspaces_requirements__*, moved reveal ones only
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T5: The Requirements tab removed (after T4)

- **Files**:
  - DELETE `crates/htui/src/ui/tabs/requirements/mod.rs`, `tree.rs` (the directory goes); `crates/htui/src/ui/tabs/
    mod.rs` (its `pub mod`/`pub use`); `crates/htui/src/app/mod.rs` (`register_all` `:77`, its doc list, digit
    comments: Logs is `6`)
  - `crates/htui/src/ui/about.rs` (`REQUIREMENTS` and the `"requirements"` arm `:119`, the about test's list)
  - `crates/htui/src/keys/views.rs` (delete `REQUIREMENTS_BROWSE` `:1038` and its list entry and resolve lines
    `:2155-2157`, `:2176`), `crates/htui/src/keys/stack.rs` (D11's slot move: `DECLARED` back to 119),
    `crates/htui/src/keys/catalogue.rs` (comments naming the tab's file lines), `docs/htui-keys.md` if
    `keys_file::reference_page` says so
  - tests: `crates/htui/tests/it/requirements.rs` and `requirements_pg.rs` (DELETE, after porting each case that is
    not already in `workspaces_requirements.rs`: the gate and read-only words, mint/amend/withdraw landing, stale
    amend, the mint hedge, the area form; the Postgres ones into a new `workspaces_requirements_pg.rs`),
    `crates/htui/tests/it/main.rs`; every test pressing a digit over `register_all` (`.key("5")` → `"4"`, `"6"` →
    `"5"`, `"7"` → `"6"`; a hand-registered harness keeps its digits; list from a search of `.key("<digit>")` and
    `tab_index`, confirmed per harness), the `integration.rs` strip asserts (`tabs.len()` 7 → 6)
  - snapshots: the 10 `it__requirements__requirements_*` deleted (their ported equivalents created as
    `it__workspaces_requirements__{amended,minted,new_area,read_only,withdrawn}`); about 41 full-strip files moved
  - docs naming the tab: `README.md` tab table and digits, `docs/htui-editor.md` digit range (as MOD-116 M1 T4)
- **Behaviour**: nothing new; the tab, its stack and about text go; `RevealKind::Requirement`'s doc names the
  Workspaces sub-tab. The `requirements` theme accent stays (a theme file naming it keeps loading).
- **Tests first**: `integration.rs` `the_tab_strip_has_no_requirements_tab_and_settings_is_four` (strip
  `¹Workspaces ²Backlog ³Skills ⁴Settings ⁵Chat ⁶Logs`); `about.rs`'s test without `requirements`; the ported cases
  red against T4's tree until their snapshots are reviewed.
- **Snapshots (D16, the user's rule)**: run the **whole** htui insta suite, `INSTA_UPDATE=no cargo test -p htui
  --all-features --test it` and `cargo insta test -p htui --all-features; cargo insta pending-snapshots`; review
  **every** changed snapshot: each moved file differs only in the tab strip (`⁴Requirements` gone, later digits down
  by one, a far chip back where the row now fits) unless this task names it; `cargo insta test --unreferenced=delete`
  only after checking the unreferenced list is exactly the 10 deleted files.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  INSTA_UPDATE=no cargo test -p htui --all-features --test it
  cargo insta test -p htui --all-features; cargo insta pending-snapshots
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

## Validation (after T5, the merged tree)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace -- -D warnings
bash scripts/gate.sh                        # grep the log for SIGABRT
(cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

Manual run in the sandbox: `cargo run -p htui -- --demo`, `1`, Platform's row, `l`: `W-PLT-1 ◐` with `split into` /
`⇢ R-DRV-1 agy` and `└─ W-PLT-1.1`; `tab` to the detail, onto `⇢`, `Enter` lands on `agy`'s `R-DRV-1`, `⌫` returns
to the `⇢` row; on `↳ FIX-1`, `Enter` opens it in the Backlog; `ctrl-f` for `DRV` and `Enter` lands on the sub-tab.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| MOD-117 edits the same `SUB_TABS`, `on_key` and `render_detail` | High | T1 small and first; `SubTab` an enum MOD-117 extends by one variant; requirements code in its own module |
| The fixture moves pins across four crates | High | D15 leaves `htui` untouched; T2 runs every crate's `it` binary and reads each failure; snapshot review per D16 |
| Tab removal's churn hides a regression | High | T5's full insta run, strip-only diffs, named exceptions (D16) |
| Recording every reveal changes Backlog graph history | Medium | R-TUI-13 asks for it; T3 runs the Backlog tests and records the change in the commit |
| The mirror lacks the scope row's or another member's rows offline | Medium | D4's sentence; the read case compares each store with itself |
| Moving 1600 lines of old unit tests loses one | Medium | T4 lists the kept subjects; T5 deletes only after a port list is checked against the old file's test names |
| The batch query plans badly on a large `item_requirement` | Low | `EXPLAIN` in T2's commit; host check owed |
| A user `keys.toml` with `[requirements]` breaks | Low | the context and rows stay (D11) |

## Acceptance

- [ ] T1-T5 complete; `READ_CASES` 18 green on MemStore, PgStore and the mirror; two new `.sqlx` entries
- [ ] `h`/`l` switch the Workspaces detail between `overview` and `requirements`; the switch is a history place
- [ ] A workspace row shows its `W-` tree with "split into ⇢" rows; a project row its `R-` tree with "↑ from" rows;
  `├─ └─ │` nesting; glyphs equal `requirement_coverage_state`; offline marked
- [ ] Every citing item is a selectable `↳` row; `Enter` on `↳`/`⇢`/`↑` jumps and `⌫` returns to the row
- [ ] `a`, `n` (nested from a requirement row), `e`, `W`, `/` and fold work on the sub-tab; the Requirements tab,
  its stack and about text are gone; a requirement reveal lands on the sub-tab with the cursor on it
- [ ] The demo holds `W-PLT-1` split into `R-DRV-1` with nested children; `docs/htui-keys.md` matches
- [ ] Validation passes; patterns mirrored, not reinvented

## Owed on the host

- **Real use** (PRD: an assumption): the sub-tab on the maintainer's own workspaces; check a split workspace
  requirement's glyph against what its project requirements' items say.
- **`EXPLAIN (ANALYZE)` of the batch coverage query** on the real database.
- **Postgres gate on the merged tree** and the live-Qdrant suites (sandbox limits).

## Open questions

- **OQ1 — `e` and `d` on the requirements sub-tab.** D11 makes `e` amend the requirement under the cursor there
  (the old tab's key) and leaves `d` unbound, so editing or deleting the workspace itself needs the overview
  sub-tab. **Recommendation: as D11** (the key acts on what the pane shows; the old tab's muscle memory survives).
  The alternative keeps `e`/`d` workspace-wide and gives amend another key.

## Verified claims

Not yet fact-checked: every verdict is `unverified`.

| Claim | Verdict | Evidence |
|---|---|---|
| `SUB_TABS = &["overview"]` at `workspaces/mod.rs:252`; drawn `.sub_tabs(SUB_TABS, 0)` at `:1077`; no sub-tab state | unverified | |
| `Entry` cursor strings `workspace:`/`overview:`/`project:<ws>:<id>` (`workspaces/mod.rs:288-336`); `location` reports `subtab` none today (`:2131-2137`) | unverified | |
| `WorkspacesTab::on_key` loops `ctx.keys().actions(views::WORKSPACES_BROWSE, chord)` and `continue`s on acts it does not take (`:1759-1795`) | unverified | |
| `Pane::sub_tabs(&'a [&'a str], usize)` at `kit/pane.rs:110` | unverified | |
| `TabLoc { subtab: Option<&'static str>, subtab_title: Option<String>, cursor: Option<String> }` (`ui/shell/mod.rs:161`) | unverified | |
| `History::record` pushes only on a coarse change (`history.rs:51-57`); `App::recorded` wraps a dispatch (`state.rs:748-763`); `App::reveal` records nothing itself (`update.rs:519-537`) | unverified | |
| `pane.next_subtab` `["l", "]", "shift-right"]`, `pane.prev_subtab` `["h", "[", "shift-left"]` (`catalogue.rs:1261-1278`); Backlog cycles with them (`backlog/mod.rs:463`) | unverified | |
| `WORKSPACES_BROWSE` (`views.rs:1395`) = Workspaces view layer, `Common` edit/delete, `LIST_ALL`, `PANE_SCROLL`, `LAYOUT`, `HISTORY`, `GLOBAL`; `PANE = Layer::all(Context::Pane)` | unverified | |
| No act of `WORKSPACES_BROWSE` binds `h`, `l`, `[`, `]` or the shift arrows | unverified | |
| `[requirements]` rows `a`, `e`, `W`, `/`, `m`, `l` (`catalogue.rs:2060-2109`); `REQUIREMENTS_BROWSE`/`_FORM`/`AREA_FORM`/`_WITHDRAW` at `views.rs:1038-1096` | unverified | |
| `DECLARED` holds `("in Requirements", REQUIREMENTS_BROWSE)` at `stack.rs:298`; `DECLARED.len()` pinned 119 at `:519` | unverified | |
| `Act::WorkspacesTarget => 256` is the highest `position` | unverified | |
| `RevealTarget::Requirement { id, key }` (`action.rs:167-196`); `RevealKind::Requirement` routed to `RequirementsTab::ID` in `register_all` (`app/mod.rs:154-157`) | unverified | |
| `register_all` registers Workspaces, Backlog, Skills, Requirements, Settings, Chat, Logs in that order (`app/mod.rs:72-103`) | unverified | |
| `RequirementsSnapshot { projects, writable }`, `ProjectRequirements { project_id, spec, areas, requirements, maintainer }`, `is_for` compares project ids only (`requirements.rs:98-153`, struct at `:100`) | unverified | |
| `snapshot` reads spec, areas, requirements per `scope.project_ids` (`requirements.rs:333-363`); `MintRequirement` sends `refines_id: None` (`:574`) | unverified | |
| `deciding_item` looks the key up in the requirement's own project (`requirements.rs:795`); the store's `amend_requirement` does not require it to be the same project (`traits.rs:2761-2776`) | unverified | |
| `Backend::scope_project(ws)` answers `Option<ProjectId>`; `scope_row_ref` uses it (`store_worker.rs:3750-3766`) | unverified | |
| Scope rows may hold items (MOD-147: `serve_items` lists the scope row first) | unverified | |
| `requirement_coverage` is implemented by MemStore, PgStore, CacheStore, Backend, Writer, UsageSpy, SpyStore, `Unlisted` (8 `ReadStore` impls); `worker.rs`'s are `WorkerStore`'s | unverified | |
| Pg `requirement_coverage` uses `query!` with `ir.deleted_at IS NULL` (`pg/read.rs:1565-1636`); the mirror's is dynamic SQL (`cache/read.rs:1695`) | unverified | |
| `requirement_refinements`' Pg ordering `area_code COLLATE "C", string_to_array(split_part(key,'-',3),'.')::int[], key, id` (`pg/read.rs:1641-1667`) | unverified | |
| `requirement_coverage_state` walks active refinements iteratively (`traits.rs:5352-5388`); only conformance tests call it | unverified | |
| `CoverageState::of_citations`/`of_splits` (`model/requirement.rs:247`, `:271`) | unverified | |
| `READ_CASES` has 17 entries (`conformance.rs:2258`), pinned at `mem_store.rs:171`; `CASES` is 453 (`mem_store.rs:76`) and does not move | unverified | |
| `READ_CASES` run on MemStore, PgStore and the mirror through existing bindings | unverified | |
| Demo: Platform holds `htui`, `agy`; Graphics `vulkan-tutorials`; scope rows `PROJECT_SCOPE_PLATFORM`/`_GRAPHICS` (`workspace_projects` and `SCOPE_SPECS`, `fixtures.rs:732-785`) | unverified | |
| Demo requirements: `htui` only, `R-ENT-1`, `R-ENT-2`, `R-STO-1`, areas `ENT`/`STO`, every `refines_id: None` (`fixtures.rs:2116-2207`); `demo_ids!` classes `REQUIREMENT_AREA` 0-1, `REQUIREMENT` 0-2 (`:367-376`) | unverified | |
| `ids::AGY_FIX_1` is `agy` `FIX-1`, open (`fixtures.rs:271-272`, item spec `n: 10`) | unverified | |
| `DemoData` has `requirement_key_counter` and no child counter (`fixtures.rs:441-442`); `MemStore::from_demo` sets `requirement_child_counter: HashMap::new()` (`mem.rs:702`) | unverified | |
| The Pg demo loader inserts requirements in plain order and only key counters (`pg/demo.rs:604-638`) | unverified | |
| `load_demo_round_trips_a_count_per_table` (`migrations.rs:5877-5935`) counts per table | unverified | |
| `workspaces_create.rs:77` and `workspaces_manage.rs:535` clear `requirement_key_counter` on a hand-built fixture | unverified | |
| The old tab: `ui/tabs/requirements/{mod.rs (3230), tree.rs, detail.rs, forms.rs}`; `location`/`restore`/`reveal` at `:1527-1599`; unit tests `:1602-3230` | unverified | |
| 10 `it__requirements__requirements_*` snapshots; 51 snapshot files draw a strip naming Requirements | unverified | |
| `tests/it/reveal.rs` reveals `R-STO-1` and pins the unknown-requirement sentence (`:67`, `:219`) | unverified | |
| `about_for` has a `"requirements"` arm (`about.rs:119`); the theme keys an accent by `"requirements"` (`theme.rs:248`) | unverified | |
| A stack may resolve one chord to several acts, tried in order by the view | unverified | |
| Scratch-DB recipe at `docs/hr-sandbox.md:227-236` | unverified | |
