# Plan: MOD-118 M2 — The requirements graph

**Item**: MOD-118 — Requirements in Workspaces: nesting, splits, graph
**Source PRD**: `.claude/prds/mod-118-requirements-in-workspaces.prd.md`
**Selected Milestone**: 2 — The graph
**Routing**: routed as PRD by `/handoff-run`; PRD gate Q2 answered (maintainer, 2026-11-19: a basic rataflow graph,
refines and covered-by edges, components spread apart, zoom 1, `Enter` as in the tree, the cursor kept across `v`;
pan/zoom keys, legend, minimap and dotted background are MOD-120's). Sandbox run `hr/MOD-118`, plan written at
`16908ef9` over M1 (`aa8396a1..0dbe3be8`), drafted from source without a build (the main thread holds the gate).
**Requirements**: `R-TUI-14` (requirements per workspace and project, navigable, with a graph), `R-TUI-13` (jumps are
history places)
**Complexity**: Medium (one pure projection module, one rataflow canvas module, one new act, a view toggle inside
M1's `RequirementsView`; no store, worker or migration change; no new crate)
**Status**: IMPLEMENTED (`82644b35..a0d5e467`, review R1 applied; gate green on `a0d5e467` but for the known refresher flake). Fact-checked against `dbc5db79` (2026-11-24).
over M1); confirm step waived. Pins, line refs, key sequences and D7 amended; one open question under "Fact-check
questions".

## Summary

M1 gave the Workspaces tab a requirements sub-tab: per entry (the workspace's scope row, or one project) a tree of
requirements with `↑ from`, `⇢` split and `↳` covering rows, one `Row` cursor, `Enter` jumping with history. M2 adds
`v` (`requirements.toggle_view`): the same entry drawn as a rataflow graph. Nodes are the entry's requirements, the
other owner's requirement a `↑ from` or `⇢` row names (one hop, as the tree), and every covering item once; edges are
**refines** (parent → child, solid) and **covered by** (requirement → item, dotted), every arrow down the page. The
layout is htui's own (rataflow's Sugiyama is compiled out): ranks by longest path, a tidy left-to-right placement in
the tree's order, each connected component in its own band side by side with a gap, so clusters never overlap. The
graph opens at zoom 1 centred on the cursor's node and its neighbours; `j`/`k`/`g`/`G` walk the nodes in the tree's
order and the camera follows (`ensure_node_visible`). The cursor is M1's `Row`, shared by both views, so `v` `v`
returns to the exact row; `Enter` on a node does what the node's row does in the tree; the view is part of the
history location, so `⌫` after a jump from the graph lands back on the graph. Filter, writes and the detail under
the canvas work as in the tree.

## Shared decisions

- **D1 — The graph model (what each entry shows).** Built by a pure `graph::project(snapshot, owner, filter)` from
  M1's `tree::rows(snapshot, owner, &Fold::default(), filter)`: the same rows the unfolded tree shows, areas
  skipped, each mapped to a node and deduplicated in first-seen order. A `Row::Requirement(id)` is the owner's
  requirement node; `Row::From { parent, .. }` is the parent's node (another owner's: a `W-` in a project entry;
  an `outside` one of another workspace); `Row::Split { child, .. }` is the child's node (a member project's
  requirement in the workspace entry); `Row::Covering { item, .. }` is the item's node, **one per item** however many
  requirements it covers (OQ1). Other owners' nodes are leaves: one hop, exactly what the tree names (their own
  children and items are on their entry's graph). Edges: **refines** for a nested child (`refines_id` names a node
  of this graph), for each `From` (parent → child) and each `Split` (parent → child); **covered by** for each
  `Covering` (requirement → item), one per (requirement, item) pair whatever the citation kinds. Withdrawn
  requirements stay (dim, as in the tree). Workspace entry (Platform demo): `W-PLT-1` → `R-DRV-1` (agy), `W-PLT-1`
  → `W-PLT-1.1`. Project entry (agy): `W-PLT-1` (@platform) → `R-DRV-1` → `R-DRV-1.1` → `FIX-1`, `R-DRV-1` →
  `R-DRV-1.2`. `htui`: three components (`R-ENT-1` with `ANA-1`, `ANA-2`; `R-ENT-2` alone, its `FEAT-2` citation is
  tombstoned; `R-STO-1` with `FEAT-1`, `FIX-1`).
- **D2 — Node cards.** A card is a kit `Pane` drawn by `NodeContent::render` into the node's area, as
  `execution_graph::StepNode` does, `NODE_W = 22.0` by `NODE_H = 4.0` (a border, two lines, a border): line 1
  `<glyph> <KEY>` (the tree's coverage glyph and style, `tree::glyph`/`glyph_style`, dim offline; `withdrawn <KEY>`
  dim for a withdrawn row), line 2 the body's first line, clipped by display width; an item's line 1 is its status
  mark and key (`status::mark`, `theme.status_style`), line 2 its title. Pane title: empty for the owner's own
  requirement (`later` when not `must`), the owner label for another owner's (`agy`, `@platform`: the view's
  `label`, as a `⇢` row's slug), `another workspace` for an outside parent; border `theme.cursor` on the cursor
  node, `theme.dim` for another owner's or a withdrawn one, else `theme.base`. Never a colour alone: the glyph, the
  title and the stroke shape carry the meaning. No edge labels (V_GAP 2 is enough; the tree names citation kinds).
- **D3 — Layout: htui's own, components side by side.** The workspace pins `rataflow` with `default-features =
  false` (`Cargo.toml:189-195`: "`sugiyama` would pull in rust-sugiyama, petgraph…"), so `Flow::apply_layout` and
  `Sugiyama` are not compiled; positions are set per node, as `execution_graph::project` and the graph editor's
  `Layout` do. Rank (y) = longest path from a node with no incoming edge (Kahn's order, ties by first-seen order),
  `y = rank * Y_STEP`, `Y_STEP = NODE_H + V_GAP`, `V_GAP = 2.0` (never 1, findings §5.4). Components: union-find
  over every edge; components ordered by their first node in walk order. Placement (x): per component, a
  depth-first walk over the spanning tree "first edge into a node is its tree parent", roots and children in walk
  order; a leaf takes the next slot (`X_STEP = NODE_W + H_GAP`, `H_GAP = 2.0`), a parent sits at the floor of its
  first and last child's mean (whole cells, `execution_graph`'s E7); the slot cursor runs on across components
  with `COMPONENT_GAP = 4.0` (the skeleton's `spread_components` gap) added between two, so components can never
  overlap by construction (the findings' §5.4 overlap was `apply_layout`'s, here prevented rather than repaired).
  A non-tree edge (an item's second requirement) is drawn but does not move the item.
- **D4 — Camera: zoom 1, centred, then following.** Mirrors `ExecutionGraph`'s `Reveal { None, Cursor, Reset }`
  and scratch-buffer render. `Reset` (into the graph by `v`, another owner, another workspace): after the scratch
  draw, `viewport = Viewport::new(x, y, 1.0)` with `x`, `y` the floor of the canvas centre minus the centre of the
  bounds of the cursor node and its direct neighbours (D1's edges both ways); with no cursor, `(MARGIN, MARGIN)`;
  then `ensure_node_visible(cursor)`. `Cursor` (a walk, a reveal, a pane resize): `ensure_node_visible` only.
  `None` otherwise: a re-read (a write landing) keeps the viewport. **Not** `request_fit_view_with_options(…
  with_zoom_range(1.0, 1.0).with_nodes(…))` (the findings' suggestion): it is deferred to `Flow::render` and kept
  until two same-size renders (`apply_pending_fit_view`), and it centres with `center_on` in fractional cells; the
  in-tree pattern computes the viewport itself in whole cells and is tested. No pan or zoom key, no mouse, no key
  ever reaches rataflow (MOD-120).
- **D5 — One cursor, both views.** The cursor stays M1's `selected: Option<Row>`; the graph's selected node is
  derived: `GraphNode::of(row)` for a node row, and for `Row::Area(a)` (or no row) the first requirement node of
  that area (or the first node). Entering the graph **normalises** an area cursor onto that node's row (so `n`, `e`,
  `W` act on what is highlighted); a node row is kept as it is, so `v` `v` without a move lands on the exact row
  (a `↳` row under its own requirement, not the item's first citation). A walk in the graph sets `selected` to the
  node's first row in walk order (`Placed.row`). Leaving the graph puts the cursor through M1's `put_cursor`
  (`unhide`: opens folds and drops a filter that would hide the row). No new cursor state. In the graph a link
  card's detail and writes are the card's (R1 F2: another owner's card refuses `n`, `e`, `W` with a notice).
- **D6 — Moving between nodes without pan keys.** `list.down`/`list.up`/`list.top`/`list.bottom` (`j`/`k`/`g`/`G`
  and their arrows) walk the graph's nodes in walk order (= the tree's order), clamped, as the Runs pane's flow
  walks steps in list order (`RunsNextStep` then `sync_graph`). The same focus rule as the tree: with the detail
  pane focused they move the graph, with the list focused they move the workspace list (`Step::of` inside
  `on_browse_key`). Spatial arrow navigation (`select_node_in_direction`) is MOD-120's with the pan keys.
- **D7 — `Enter` in the graph** = the node's row in the tree (M1 D9/D13): an item node reveals the item
  (`RevealTarget::Item`), another owner's requirement node reveals it (`RevealTarget::Requirement`), and so does
  an outside parent (M1 R1 F6: `open` reveals a `From` row's parent whoever holds it; the tab moves the list's
  cursor to that workspace's entry, keeps the requirements sub-tab and opens nothing; there is no
  `lives_in_workspace` notice in the tree). All three go through M1's `open` on the node's row, unchanged. On the
  owner's own requirement node `Enter` (and the stack's
  `list.fold` after it) is taken and does nothing (OQ2): folding is the tree's, and the graph must not change folds
  the user cannot see.
- **D8 — The key.** New act `Act::RequirementsToggleView`, `[requirements]` row `"toggle_view"`, default `["v"]`,
  help `"tree / graph"`, appended to `Act` (after `RequirementsOpen`, today the last variant), the tests' `ALL`
  (after `Act::RequirementsOpen`, today the last entry) and `position` (`=> 273`; `RequirementsOpen` is `272`), its
  row after `RequirementsOpen`'s (before `RequirementsPriorityMust`'s) with no `.since(..)` (MOD-117's rows carry
  none either), `CATALOGUE.len()` 273 → 274. Added to `WORKSPACES_REQUIREMENTS`' view layer after
  `RequirementsFilter`. No other act of that stack binds `v` (the `"v"` defaults are other contexts': Settings
  boxes/documents, Backlog runs/docs/reqs, Logs), so no `STATE_GUARDED` pair; no new stack, so `DECLARED` (126) and
  the declared view count stay. `views::MERGED` already lists `WORKSPACES_REQUIREMENTS`; the new act is in none of
  its older stacks, so it needs no `MERGED` edit. `backlog.runs.toggle_view` is not reused: it is the
  `[backlog.runs]` row, and a user rebinding it would rebind this. Taken with either pane focused, as `/` is. Hint:
  `Hint::One(RequirementsToggleView, "graph")` in the tree, `"tree"` in the graph, **first on the hint row, before
  `HINT_WRITES`** (maintainer, fact-check Q1, 2026-11-24): every existing frame cuts the hint row at or before
  `Enter go to …` at 80, 100 and 120 columns, so anywhere later `v` would never be on screen. The word differs per
  view, so it is its own one-hint `HintSpec` per view (`HINT_TO_GRAPH`, `HINT_TO_TREE`) put ahead of the writes in
  `keys_line`; `HINT_WRITES`/`HINT_MOVE` are unchanged (writes still before the moves, R1 F12's sub-tab pair still
  last). Not shown in the filter or form hint rows.
- **D9 — The view is state of the sub-tab and part of the place.** `enum View { #[default] Tree, Graph }` in
  `RequirementsView`, kept across entry and workspace changes (`show`'s reset carries it, as it carries `labels`),
  as the sub-tab is kept across cursor moves. Location (M1 D10 grows): the row part is `<row>` in the tree,
  `graph|<row>` in the graph, `graph` alone in the graph with no row; `WorkspacesTab::location`
  (`workspaces/mod.rs:2619-2634`, appends only on `SubTab::Requirements` when `row_cursor()` is `Some`) appends it
  after `ROW_SEPARATOR` (`:377`) unchanged (`<entry>|graph|<row>`) and `restore` (`:2639-2688`) splits at the first
  `|` and hands the rest to `restore_row` (`:2684`), which sets the view first (pending as the row is before a read).
  MOD-117 left both functions' shape; `SubTab` is now `Overview, Components, Requirements` (`:288-334`, wrapping). `v` itself is not a history place (the coarse place `(tab,
  sub-tab, pane)` does not move, as the Runs pane's `v`); a jump records the full place (M1's `History::jump`), so
  `⌫` after `Enter` on a node returns to the graph with that node selected. A reveal arriving keeps the view.
- **D10 — The rest of the sub-tab in the graph view.** Same frame as the tree (M1 D7): the legend line (and the
  offline sentence), the filter band while one is typed or applied, then the canvas where the tree was and the
  selected row's detail (or an open form) under it (`Fill(3)`/`Fill(2)`; under 12 inner rows the canvas fills).
  The filter keeps exactly the tree's rows (D1); folds are ignored. Writes (`a`, `n`, `e`, `W`) act on `selected`
  as in the tree. Empty states: no entry → M1's `NO_SCOPE_ROW`; no area → M1's `NO_AREAS`; areas but no node →
  `NOTHING_TO_DRAW` "No requirements to draw yet." with `NextStep("`<v>` shows the tree")` (the key's label, or
  "the tree view shows its areas" unbound); a filter matching nothing → M1's `NOTHING_MATCHES`; no read yet / a
  refused read → M1's. Offline: the same snapshot, glyphs dim, the legend's sentence. 80 columns: the detail pane's
  inner width is 38 (the default 50 % list; `agy_project_80.snap`), one 22-cell card wide; the camera keeps the
  cursor's card whole. The pane's title is drawn first (`Pane::title_first()`, `dbc5db79`), so at 80 columns the
  strip windows around the active chip (`agy ─────‹ components  requirements`); the canvas is inside the pane and
  does not move with it.
- **D11 — Snapshots are reviewed, never blindly accepted** (M1 D16): `cargo insta test -p htui --all-features`,
  `cargo insta pending-snapshots`, read every `.snap.new` against what the task says moves.
- **D12 — Not in M2.** Pan/zoom keys, mouse on the requirements canvas, spatial arrows, legend box, minimap,
  dotted background, `M` move, `r` relayout, edge labels, the item and run graphs (MOD-120); the `N` modal (M3);
  drafts (M4).

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Pure projection, tested alone | `ui/tabs/backlog/detail/runs/execution_graph.rs` `project`/`Projection` (`:146-190`, `Projection` `:76`), tests `node_ids_are_step_ids_and_no_two_nodes_overlap` (`:1055`), `the_projection_does_not_depend_on_the_input_order` (`:1088`) | positions in whole cells, rataflow-free |
| Canvas over `Flow` | `ExecutionGraph` (`execution_graph.rs:452-745`): `Flow::new().with_edges_reconnectable(false).with_deselect_on_pane_click(false)` (`:479-481`), nodes `.with_selected(..).with_draggable(false).with_connectable(false).with_deletable(false).with_handles(handles())`, edges `.with_deletable(false).with_selectable(false)` (`edge` `:405-430`), `Reveal` (`:440-449`), scratch render (`:716-745`), `drawable` (`:434`) | the selection and hidden handles baked into every builder (`set_nodes` resets them). `handles()`, `MARGIN` are private and `drawable` is `pub(super)` to `runs`: copy them, do not import |
| Card content | `StepNode` `NodeContent::render` (`execution_graph.rs:299-327`): `Pane::new(title).border(..).render_into(buf, ctx.area, theme)` | a bare box under 2 interior rows |
| Canvas tests | `execution_graph.rs` tests `draw_at` (`:1218`, `Terminal<TestBackend>`), `a_new_run_is_centred_at_zoom_one` (`:1422`), `a_cursor_below_the_fold_is_visible_on_the_first_render` (`:1442`), `two_renders_of_the_same_state_are_identical` (`:1473`), `a_reveal_waits_for_a_canvas_big_enough_to_hold_it` (`:1550`) | |
| A view toggle | `RunsTab::toggle_view` (`backlog/detail/runs.rs:1042-1056`), `graph: RefCell<ExecutionGraph>` (`:454`), `get_mut()` off the render path | |
| Component spreading | `spikes/ui-skeleton/src/flow.rs:560-611` `spread_components` (union-find, sideways by extent + 4.0) | here the gap is built into the placement |
| Tree rows and cursor | `workspaces/requirements/tree.rs` `Row` (`:82`), `Owner` (`:186`), `rows` (`:573`), `glyph` (`:245`); `requirements/mod.rs` `go` (`:380`), `step` (`:399`, takes `delta: isize`), `reselect` (`:413`), `open` (`:448`), `put_cursor` (`:944`), `row_cursor` (`:1177`), `restore_row` (`:1183`) | moved nothing; the graph reads them |
| A `[requirements]` act | M1 T4's `RequirementsOpen` (`keys/catalogue.rs:1025`, row `:2154-2163`, `ALL` `:3347`, `position` `:3626` `=> 272`, `CATALOGUE.len()` `:3725` with its comment ladder ending `:3724`), resolve asserts in `the_backlog_and_chat_stacks_resolve_as_designed` (`views.rs:2373`; `WORKSPACES_REQUIREMENTS` lines `:2525-2566`) | append, no `.since` |

## Tasks

Order **T1 → T2 → T3**, one serial lane. **T1 is the foundation** (the model every other task reads). T1 and T2 add
modules nothing calls until T3: each declares its module in `requirements/mod.rs` with
`#[cfg_attr(not(test), expect(dead_code, reason = "MOD-118 M2 T3 wires the graph"))]`, which T3 deletes (an
unfulfilled `expect` fails `clippy -- -D warnings`; plain `cargo check` only warns). Probed on 1.98.1: the attribute
on a `mod` declaration covers its items. Two limits the lanes must respect: (a) it is off in the lib's **test**
build, so under `cargo clippy --all-targets` every fn, method and const of `graph.rs`/`canvas.rs` must be reached
from some `#[cfg(test)]` test, or it is a `dead_code` error (e.g. T1 must call `Projection::neighbours` from a test);
(b) an `expect` over a module that is only partly used is still fulfilled, so the unfulfilled-expect error fires
only when T3 wires every item; T3 deletes both lines explicitly. Every task leaves `cargo check -p htui
--all-targets --all-features` green and runs only its own checks, never the workspace gate (`gate.sh --only doc` is
its doc step alone, for private intra-doc links). Grep every test log for `SIGABRT`. File intersections: T1∩T2
`requirements/mod.rs` (module lines); T1∩T3 `requirements/mod.rs`, `requirements/graph.rs`; T2∩T3
`requirements/mod.rs` (the `expect` lines), `requirements/canvas.rs`; `tree.rs` is T2's alone (one visibility).
Serial order makes each safe.

### T1: The graph model and its layout (**foundation**)

- **Files**: CREATE `crates/htui/src/ui/tabs/workspaces/requirements/graph.rs`;
  `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`mod graph;` beside `mod tree;`, with the `expect`).
- **Types and signatures** (all `pub(crate)`, rataflow-free):
  ```rust
  //! MOD-118 M2 D1, D3: one entry's requirements as a graph: nodes, links, whole-cell positions.
  pub(crate) const NODE_W: f64 = 22.0;  pub(crate) const NODE_H: f64 = 4.0;
  const H_GAP: f64 = 2.0;  const V_GAP: f64 = 2.0;  const COMPONENT_GAP: f64 = 4.0;
  const X_STEP: f64 = NODE_W + H_GAP;  const Y_STEP: f64 = NODE_H + V_GAP;
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
  pub(crate) enum GraphNode { Requirement(RequirementId), Item(ItemId) }
  impl GraphNode {
      pub(crate) fn id(self) -> String;                 // "r:<uuid>" | "i:<uuid>", the rataflow node id
      pub(crate) fn parse(id: &str) -> Option<Self>;
      pub(crate) const fn of(row: Row) -> Option<Self>; // Area → None; From → parent; Split → child; Covering → item
  }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum Side { Own, Other(Owner), Outside }   // whose node it is, seen from the entry drawn
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum LinkKind { Refines, CoveredBy }
  #[derive(Debug, Clone, PartialEq)]
  pub(crate) struct Placed { pub(crate) node: GraphNode, pub(crate) row: Row, pub(crate) side: Side,
                             pub(crate) component: usize, pub(crate) at: (f64, f64) }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) struct Link { pub(crate) from: GraphNode, pub(crate) to: GraphNode, pub(crate) kind: LinkKind }
  #[derive(Debug, Clone, Default, PartialEq)]
  pub(crate) struct Projection { pub(crate) nodes: Vec<Placed>, pub(crate) links: Vec<Link>, pub(crate) width: f64 }
  impl Projection {
      pub(crate) fn place(&self, node: GraphNode) -> Option<&Placed>;
      /// D4: the nodes one link away, either direction, in walk order.
      pub(crate) fn neighbours(&self, node: GraphNode) -> Vec<GraphNode>;
      /// D5: the node `row` stands for; an area's (or no row's) first requirement node of that area (or the first).
      pub(crate) fn node_for(&self, row: Option<Row>, snapshot: &RequirementsSnapshot) -> Option<GraphNode>;
      /// D6: one walk step from `from` (none: the first node), clamped.
      pub(crate) fn step(&self, from: Option<GraphNode>, step: Step) -> Option<&Placed>;
  }
  /// D1, D3: `owner`'s graph under `filter`; empty when the snapshot has no entry for `owner`.
  pub(crate) fn project(snapshot: &RequirementsSnapshot, owner: Owner, filter: &str) -> Projection;
  ```
  `Side`: `Own` when `tree::owner_of(snapshot, id) == Some(owner)` (items are `Own`), `Outside` when
  `snapshot.outside` holds it, else `Other(that owner)`. `Placed.row` is the first row in walk order mapping to the
  node. The algorithm is D1 then D3, in that order: walk → nodes/links (dedup by `GraphNode`, by `(from, to)`) →
  ranks (Kahn) → components (union-find, ordered by first node) → placement (DFS, slot cursor, gap) → `width` =
  the right edge of the last slot (`0.0` empty). Positions are whole cells (`floor`).
- **Tests first** (`graph.rs` `mod tests`, over `requirements::tests::platform()` as `tree.rs`'s tests are):
  - `the_agy_graph_holds_its_requirements_the_parent_it_comes_from_and_its_item` (nodes in order `R-DRV-1`,
    `W-PLT-1` `Other(Workspace)`, `R-DRV-1.1`, `FIX-1`, `R-DRV-1.2`; links per D1; `W-PLT-1` rank 0, `FIX-1` rank 3).
  - `the_workspace_graph_holds_its_split_one_hop` (`W-PLT-1`, `R-DRV-1` `Other(Project(agy))`, `W-PLT-1.1`; no
    `R-DRV-1.1`, no `FIX-1`).
  - `every_link_points_down_the_page` (every owner of Platform: `to.at.1 > from.at.1`).
  - `disconnected_components_sit_side_by_side` (htui: three components in walk order `R-ENT-1`, `R-ENT-2`,
    `R-STO-1`; each component's x-range `[min x, max x + NODE_W]` ends at least `COMPONENT_GAP` before the next
    starts; no two nodes overlap anywhere).
  - `a_parent_sits_centred_over_its_children_in_whole_cells` (`R-ENT-1` over `ANA-1`/`ANA-2`; every coordinate
    `fract() == 0.0`).
  - `an_item_cited_twice_is_one_node_with_two_links` (synthetic: a second `CoverageRow` of `FIX-1` under
    `R-DRV-1.2` in `snapshot.coverage`; also two kinds under one requirement give one link).
  - `the_filter_keeps_the_tree_s_rows_and_folds_do_not_count` (`"halt request"`: `R-DRV-1`, `W-PLT-1`,
    `R-DRV-1.1`, `FIX-1`; no `R-DRV-1.2`; `project` takes no `Fold`).
  - `an_outside_parent_is_its_own_side` (synthetic: `W-PLT-1` moved from `snapshot.workspace` to `outside`).
  - `node_ids_parse_back`; `node_for_maps_rows_and_areas` (`Area(AREA_DRV)` → `R-DRV-1`; `From` → `W-PLT-1`;
    `Covering` → `FIX-1`; `None` → the first node); `step_walks_the_nodes_in_tree_order_and_clamps`;
    `neighbours_go_both_ways_in_walk_order` (agy `R-DRV-1`: `W-PLT-1`, `R-DRV-1.1`, `R-DRV-1.2`; also keeps
    `neighbours` reached in the test build, see the Tasks note);
    `an_entry_the_snapshot_lacks_projects_nothing`; `the_projection_is_the_same_twice` (determinism).
  - Every `pub(crate)` fn/method/const of `graph.rs` is called from one of these tests (the Tasks note's limit (a)).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces::requirements::
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T2: The canvas: cards, edges, camera (after T1)

- **Files**: CREATE `crates/htui/src/ui/tabs/workspaces/requirements/canvas.rs`;
  `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`mod canvas;` with the `expect`);
  `crates/htui/src/ui/tabs/workspaces/requirements/tree.rs` (`glyph_style` → `pub(crate)`).
- **Types and signatures**:
  ```rust
  //! MOD-118 M2 D2, D4: a `graph::Projection` drawn as a rataflow `Flow`. No key and no mouse event ever
  //! reaches the flow; the cursor node is rebuilt selected on every sync.
  const MARGIN: f64 = 1.0;
  #[derive(Debug, Clone, PartialEq)]
  pub(crate) struct Card { title: String, lines: [(String, Style); 2], border: Style, theme: Theme }
  impl NodeContent for Card { fn render(&self, ctx: &NodeRenderContext, buf: &mut Buffer); } // border by ctx.selected
  /// D2: the card of `placed`, with the snapshot's glyphs and keys; `label` names another owner (the view's `label`).
  pub(crate) fn card(placed: &Placed, snapshot: &RequirementsSnapshot, label: &dyn Fn(ProjectId) -> String,
                     theme: &Theme) -> Card;
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
  enum Reveal { #[default] None, Cursor, Reset }
  #[derive(Debug)]
  pub(crate) struct GraphCanvas { flow: Flow<Card, StepEdge>, cursor: Option<GraphNode>,
      focus: Vec<GraphNode> /* the cursor and its neighbours at the last sync */, reveal: Reveal,
      drawn: Option<(u16, u16)> }
  impl Default for GraphCanvas { /* as ExecutionGraph's */ }
  impl GraphCanvas {
      /// D4: the next draw re-centres (into the graph, another owner or workspace).
      pub(crate) fn reset(&mut self);
      /// Rebuilds the flow from `projection`, `cursor` selected; a changed cursor queues `Cursor`. An empty
      /// projection clears it.
      pub(crate) fn sync(&mut self, projection: &Projection, cursor: Option<GraphNode>,
                         snapshot: &RequirementsSnapshot, label: &dyn Fn(ProjectId) -> String, theme: &Theme);
      /// D4: draws `area`, revealing first when one is pending; `pane`'s size change reveals the cursor.
      pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, pane: Rect);
      #[cfg(test)] pub(crate) fn selected(&self) -> Option<String>;
      #[cfg(test)] pub(crate) fn viewport(&self) -> Viewport;
  }
  ```
  Edges: id `"<from id>><to id>"`, `StepEdge::default().with_style(EdgeStyle::default().with_stroke_style(theme.dim))`
  for `Refines`, `EdgeStyle::dotted().with_stroke_style(theme.dim)` for `CoveredBy` (`StepEdge`, `EdgeStyle`,
  `Viewport` are rataflow's); hidden handles bottom (source) and top (target) as `execution_graph::handles()`. That
  function, its `MARGIN` (private) and `drawable` (`pub(super)` to `runs`) are not reachable from `workspaces`:
  `canvas.rs` keeps its own copies (three small items; `execution_graph.rs` is in no task's file list). `set_nodes`/`set_edges` failing (they cannot: ids are
  unique and every link's ends are nodes) draws an empty canvas, never a panic. `render`: `drawable` (≥ 2×2) or
  nothing (the reveal stays pending); a scratch render to `Buffer::empty(area)` when a reveal is pending; `Reset`
  sets the viewport per D4 from `self.flow.canvas_size()` and the `focus` nodes' bounds, then
  `ensure_node_visible(cursor)`; `Cursor` only the latter; then `frame.render_widget(&mut self.flow, area)`.
- **Tests first** (`canvas.rs`, drawn through `ratatui::Terminal<TestBackend>` as `execution_graph.rs`'s `draw_at`):
  - `cards_say_glyph_key_and_first_line` (agy at 60×20: `◐ R-DRV-1`, `○ R-DRV-1.2`, the item card's `FIX-1`, the
    `@platform` title over `W-PLT-1`; a withdrawn row reads `withdrawn`).
  - `the_three_htui_components_draw_side_by_side` (140×24, cursor on `R-ENT-2`: `R-ENT-1`, `R-ENT-2`, `R-STO-1`
    on one row, left to right, no card cell overwritten by another).
  - `the_graph_opens_at_zoom_one_centred_on_the_cursor_and_its_neighbours` (zoom `1.0`, whole-cell viewport, the
    cursor card and its neighbours' cards drawn whole).
  - `a_cursor_far_below_is_visible_after_a_walk` (38×16, sync with `FIX-1` then render: its card is whole).
  - `a_resync_with_the_same_cursor_keeps_the_viewport`; `the_cursor_node_is_drawn_selected` (border style
    `theme.cursor`, `selected() == Some("i:…")` for an item cursor); `another_owner_s_card_is_dim`;
    `covered_by_is_dotted_and_refines_is_solid` (a `·` cell between `R-DRV-1.1` and `FIX-1`, a `│` between
    `R-DRV-1` and `R-DRV-1.2`); `offline_dims_the_glyph`; `a_reveal_waits_for_a_canvas_big_enough_to_hold_it`;
    `two_renders_of_the_same_state_are_identical`; `an_empty_projection_draws_nothing`;
    `no_node_is_draggable_connectable_or_deletable`.
  - Every fn/method of `canvas.rs` (`card`, `GraphCanvas::reset`/`sync`/`render`, the test accessors) is called from
    one of these tests (the Tasks note's limit (a)).
- **Check**: as T1, plus `bash scripts/gate.sh --only doc`.

### T3: `v`, the view in the sub-tab, the place, docs and snapshots (after T2)

- **Files**:
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`View`, `graph: RefCell<GraphCanvas>`, the toggle,
    motion, `Enter`, render, hints, `row_cursor`/`restore_row`, both `expect` lines removed; module doc)
  - `crates/htui/src/ui/tabs/workspaces/requirements/{graph,canvas}.rs` (nothing but what wiring needs)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (doc of `location` `:2615-2617`/`restore` `:2635-2638`:
    `<entry>|graph|<row>`; the unit test `location_names_the_sub_tab_and_restore_takes_it_back` (`:2928`) gains the
    graph case: `RequirementsView`'s fields are private to `requirements`, so the case round-trips a
    `<entry>|graph` place through `restore` and asserts `location()` gives it back)
  - `crates/htui/src/keys/catalogue.rs` (D8: `Act` variant and doc after `RequirementsOpen` `:1025`, row after
    `:2154-2163`, `ALL` after `:3347`, `position` `Act::RequirementsToggleView => 273` after `:3626`,
    `CATALOGUE.len()` 274 at `:3725` and a ladder line "MOD-118 M2 D8: `requirements.toggle_view`, 274." after
    `:3724`); `crates/htui/src/keys/views.rs` (`WORKSPACES_REQUIREMENTS`' view layer `:1417-1446` and its doc; a
    `resolve(WORKSPACES_REQUIREMENTS, "v")` line among `:2525-2566` in
    `the_backlog_and_chat_stacks_resolve_as_designed`)
  - `docs/htui-keys.md` (toml block from `cargo run -q -p htui -- --default-keys --print-keys`; the new
    `toggle_view` line lands after `open` in `[requirements]`, `:280-289`); `README.md` (`### Workspaces ›
    requirements`, `:306-335`: a sentence on the graph and a `v` row in its key table `:318-328`; its first sentence
    still says `l` / `h` switch between two sub-tabs, stale since MOD-117's **components**: fix it in passing)
  - `crates/htui/tests/it/workspaces_requirements.rs`; CREATE
    `crates/htui/tests/it/snapshots/it__workspaces_requirements__{agy_graph_120,agy_graph_80,platform_graph_120}.snap`.
    Expected to move (D8, hint first): every existing requirements frame whose browse hint row is drawn, by its
    hint row alone, gaining `v graph` at its start and losing its last hint(s) at the cut
    (`it__workspaces_requirements__*` browse frames such as `agy_project_120`, `platform_workspace_120`,
    `agy_project_80`, `it__workspaces_tab__sub_tab_requirements_100`, and any about/keys frame listing this stack);
    frames on the filter or a form do not move. Any `.snap.new` that differs in more than the hint row is a finding
    (D11)
- **Types and signatures** (`requirements/mod.rs`):
  ```rust
  /// MOD-118 M2 D9: what the sub-tab draws; kept across entries and workspaces.
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
  enum View { #[default] Tree, Graph }
  const GRAPH: &str = "graph";                       // D9's location prefix
  const NOTHING_TO_DRAW: &str = "No requirements to draw yet.";
  // RequirementsView gains: `view: View`, `graph: RefCell<GraphCanvas>`.
  fn toggle_view(&mut self, ctx: &Ctx<'_>);          // D5 normalise / put_cursor; GraphCanvas::reset on the way in
  fn projection(&self) -> Projection;                // graph::project over snapshot, owner, filter (empty without)
  fn step_node(&mut self, step: Step, ctx: &Ctx<'_>); // D6, through `go` (reads the detail)
  fn render_graph(&self, frame: &mut Frame<'_>, area: Rect, snapshot: &RequirementsSnapshot, owner: Owner,
                  ctx: &Ctx<'_>);                    // band, empty states, `graph.borrow_mut()` sync + render
  ```
  `on_browse_key`: `Act::RequirementsToggleView => self.toggle_view(ctx)` (any focus); in `View::Graph` a list
  motion with the detail focused goes to `step_node`; `RequirementsOpen` on a node row goes through `open` as
  today, on an own requirement or area it is `Consumed` with nothing done, and `ListFold` (detail focused) is
  `Consumed` with nothing done (D7). `reselect` in the graph keeps a row whose node the projection holds, else the
  first node's row. `show` keeps `view` across its reset (`*self = Self { labels, ..Default }` today; carry `view`
  and the `graph` canvas beside `labels`) and calls `graph.get_mut().reset()` when the workspace or the owner
  changes in the graph. `render` draws `render_graph` where `render_tree` was (D10); `render` gets the pane's inner
  `area` only, which is what `GraphCanvas::render`'s `pane` argument should be. `keys_line`: D8's hint first, before
  `HINT_WRITES`. `row_cursor`: D9's string; `restore_row`: strips `graph|`/`graph` into `view` (and `reset`) before the
  row (a bare `graph` restores the view and keeps the cursor); the `pending_row` path keeps the view already set.
- **Tests first**:
  - `requirements/mod.rs` unit (over `Bench`): `v_toggles_and_keeps_the_cursor_both_ways` (a `↳` row survives
    `v` `v`); `an_area_cursor_lands_on_its_first_requirement_in_the_graph`; `j_and_k_walk_the_nodes_in_tree_order`
    (agy: `R-DRV-1`, `W-PLT-1`, `R-DRV-1.1`, `FIX-1`, `R-DRV-1.2`; detail asked once per new anchor);
    `enter_on_a_graph_node_goes_where_its_row_does` (item → `Reveal(Item)`, `W-PLT-1` →
    `Reveal(Requirement)`, an outside parent → `Reveal(Requirement)` too (R1 F6, as
    `enter_on_an_outside_parent_emits_its_reveal` `:2576`), own requirement → nothing and the folds unchanged); `a_node_hidden_by_a_fold_is_unfolded_
    back_in_the_tree`; `the_view_survives_another_workspace`; `the_row_cursor_names_the_view_and_restores_it`
    (`graph|item:…`, bare `graph`, a tree cursor puts the tree back); `the_hint_names_the_other_view`;
    `v_in_the_filter_is_typed` (the filter field takes it).
  - `views.rs`: `resolve(WORKSPACES_REQUIREMENTS, "v") == [Act::RequirementsToggleView]`;
    `the_compiled_defaults_validate` and `every_act_is_offered_by_a_stack_and_handled_by_a_view` stay green.
  - `catalogue.rs`: `every_act_is_listed_and_has_a_row`, `every_act_has_exactly_one_row` (274).
  - `tests/it/workspaces_requirements.rs` (its `requirements_of` `:61`/`agy_tree` `:82`/`workspace_tree` `:77`
    helpers, which already step `l`, `l` past MOD-117's components sub-tab and `tab` into the detail, then `v`):
    `v_shows_the_graph_and_v_again_keeps_the_tree_cursor` (agy 120: on `↳ FIX-1`, `v`, snapshot `agy_graph_120`,
    `v`, `tree_cursor` holds `FIX-1`); `the_workspace_graph_draws_its_split` (snapshot `platform_graph_120`:
    `W-PLT-1`, `R-DRV-1` titled `agy`, `W-PLT-1.1`); `enter_on_a_split_node_lands_on_the_project_requirement_and_
    back_returns_to_the_graph` (`j` to `R-DRV-1`, `Enter`: list cursor `agy`, still the graph, detail `R-DRV-1`;
    `backspace`: Platform, still the graph, `v` shows the tree cursor on the `⇢` row);
    `enter_on_an_item_node_opens_it_and_back_returns_to_the_graph`; `the_graph_follows_the_cursor_at_80_columns`
    (agy 80, walk to `FIX-1`: its card whole; snapshot `agy_graph_80`); `a_graph_with_no_requirements_says_so`
    (from `on_platform`: `g` in the list (Graphics' group row), then `l`, `l` (overview → components →
    requirements; or one `h`, which wraps), `tab`, `v`: `NO_AREAS`, since Graphics' scope row
    `PROJECT_SCOPE_GRAPHICS` holds no area); `offline_the_graph_keeps_the_mirror_sentence` (the mirror harness of
    `offline_the_coverage_is_marked_from_the_mirror` `:492`: three `j`, `l`, `l`, then `v` with the list focused);
    `the_filter_narrows_the_graph`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: keys::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^shell::/) or test(/^reveal::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D11: the 3 new ones, plus browse frames moved by their hint row alone (Q1)
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
  ```

## Validation (after T3)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace -- -D warnings
bash scripts/gate.sh                        # the main thread's; grep the log for SIGABRT
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

Manual run in the sandbox: `cargo run -p htui -- --demo`, `1`, Platform (three `j`), `l`, `l` (past
**components**; or one `h`), `tab`, `v`: `W-PLT-1` over `R-DRV-1
agy` and `W-PLT-1.1`; `j` onto `R-DRV-1`, `Enter` lands on agy's graph with `W-PLT-1` above, `R-DRV-1.1` → `FIX-1`
dotted; `⌫` back to Platform's graph; `v` shows the tree with the cursor on the `⇢` row. Then htui's entry: three
clusters side by side, `j`/`k` walking across them with the camera following; and at 80 columns.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A T1/T2 item no test reaches fails `clippy --all-targets` (`dead_code` in the lib's test build, where the `expect` is off) | Medium | the Tasks note's limit (a); each task's test list calls every item |
| Another main merge moves the pins again before the lane | Low | T3 reads `position`'s last arm and the `CATALOGUE.len()` pin before writing them; the plan names functions first, lines second |
| rataflow draws an arrow badly at a whole-cell offset or a crossing edge hides a card | Medium | V_GAP 2 (findings §5.4), canvas tests on the agy and htui shapes; MOD-120 polishes routing |
| The camera hides the cursor at 80 columns | Medium | D4's `ensure_node_visible` after every reset; `a_cursor_far_below_is_visible_after_a_walk`, the 80-column it-test |
| A render-time sync rebuilds the flow every frame | Low | graphs are tens of nodes; `set_nodes` keeps the viewport (`execution_graph`'s fact-check R2) |
| The `expect(dead_code)` gate trips a lane | Low | T3 deletes both lines; `cargo clippy -p htui -- -D warnings` in each task |
| Hint-row snapshot churn hides a change | Medium | D8 puts `v` first, so every browse frame's hint row moves; D11's review accepts a `.snap.new` only when its sole difference is the hint row |
| An item shared by two requirements draws a crossing edge | Low | accepted for M2 (OQ1); the tree stays exact |

## Acceptance

- [ ] T1-T3 complete; `v` toggles the requirements sub-tab between the tree and the graph, either pane focused
- [ ] Refines (solid) and covered-by (dotted) edges point down; each workspace/project entry shows D1's nodes
- [ ] Disconnected components side by side, never overlapping; zoom 1, centred on the cursor's neighbourhood
- [ ] `j`/`k`/`g`/`G` walk nodes in the tree's order with the camera following; `Enter` as the tree's row; `⌫`
  after a jump returns to the graph; `v` `v` keeps the cursor row
- [ ] Empty, offline, filtered and 80-column states drawn; `docs/htui-keys.md` and README match
- [ ] Validation passes; patterns mirrored, not reinvented

## Owed on the host

- **Real use** (PRD assumption): the graph on the maintainer's own workspaces, at the terminal sizes used.
- **A real terminal at 80 columns** (the sandbox only has the test backend): readability of the dotted edges and the
  cursor border in the maintainer's theme.
- **The merged-tree gate** (Postgres, live Qdrant) as for M1.

## Open questions

**Maintainer decisions (2026-11-19):** OQ1 as recommended (one node per item); OQ2 as recommended (Enter on the entry's own
requirement node does nothing).

- **OQ1 — An item covering two requirements: one node or one per citation?** D1 draws one node with two edges
  (the graph shows the sharing the tree cannot; the cursor round-trip stays exact through D5). The alternative,
  one node per citation, keeps every component a tree with no crossing but repeats the item.
  **Recommendation: one node per item.**
- **OQ2 — `Enter` on the entry's own requirement node.** D7 does nothing (the detail under the canvas already shows
  it; folding is the tree's). Alternatives: switch to the tree with the cursor on it (a second `v`), or fold its
  subtree in the graph (MOD-120-sized). **Recommendation: nothing, as D7.**

## Verified claims

Fact-checked 2026-11-24 against `dbc5db79` (no build; rataflow read from the locked `rataflow-0.1.0.crate`,
extracted to `/tmp`; one compile probe on 1.98.1). Verdicts: `true`; `moved → amended` (true, line refs or pins
changed and the plan now cites today's); `false → amended` (the claim was wrong and the plan was changed).

| Claim | Verdict | Evidence |
|---|---|---|
| The workspace pins `rataflow = { version = "0.1", default-features = false, features = ["crossterm"] }`, comment: sugiyama excluded; `Cargo.lock` has no `rust-sugiyama` | moved → amended | `Cargo.toml:189-195` (comment `:189-194`, dep `:195`); `Cargo.lock:5130-5131` `rataflow 0.1.0`, 0 `sugiyama` matches; D3 cites `:189-195` |
| rataflow 0.1.0's source is `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rataflow-0.1.0`; `Sugiyama`/`apply_layout` sit behind `#[cfg(feature = "sugiyama")]` (default on) | false → amended (the path) | the sandbox's `~/.cargo/registry/src/` is empty; the crate is `~/.cargo/registry/cache/*/rataflow-0.1.0.crate` (extract to read it). Gate true: `src/layout.rs:61` `#[cfg(feature = "sugiyama")] mod sugiyama`, `Sugiyama` `:125`, `apply_layout` `:202`; crate `Cargo.toml` `default = ["sugiyama", "crossterm"]` |
| `FitViewOptions::with_zoom_range`, `with_nodes`; `Flow::request_fit_view_with_options`; `apply_pending_fit_view` re-fits until two same-size renders; `fit_bounds` centres with `center_on` (fractional) | true | `src/types/viewport.rs:142-145` (`center_on`), `:148-177` (`fit_bounds` → `center_on` `:175`), `:230`, `:237`; `src/state/viewport.rs:179-182`, `:189-201` |
| `Flow::ensure_node_visible` pans minimally with a 1-cell margin and does nothing before a render; `Flow::canvas_size` is public | true | `src/state/viewport.rs:287-318` (zero canvas returns `:289-291`, `margin = 1.0` `:299`); `pub fn canvas_size` `:210` |
| `Flow` as a widget sets the canvas area, applies a pending fit, and draws nothing under 2×2 | true | `src/ui/canvas.rs:20-44` (`set_canvas_area` `:38`, `apply_pending_fit_view` `:41`, `< 2` return `:42`) |
| `EdgeStyle::dotted()` draws `·` strokes; `EdgeStyle::with_stroke_style` exists | true | `src/ui/edge_render.rs:221-230`, `:267` |
| `Node` builders `with_selected/draggable/connectable/deletable/handles` exist | true | `src/types/node.rs:186`, `:204`, `:221`, `:198`, `:257`; edges `with_deletable`/`with_selectable` `src/types/edge.rs:199`, `:205` |
| `ExecutionGraph` lays out itself, keeps `Reveal { None, Cursor, Reset }`, renders a scratch buffer then sets `Viewport::new(x, MARGIN, 1.0)` and `ensure_node_visible`; builds `Flow::new().with_edges_reconnectable(false).with_deselect_on_pane_click(false)`; hidden handles bottom/top | moved → amended | `execution_graph.rs:146-190` (`project`), `:397-402` (`handles`), `:440-449` (`Reveal`), `:452` (struct), `:476-488` (`Default`, `Flow::new()…` `:479-481`), `:716-745` (`render`; scratch `:729-730`, `Viewport::new` `:739`, `ensure_node_visible` `:742`). Added: `handles`/`MARGIN` private, `drawable` `pub(super)` (`:434`) → T2 copies them |
| `execution_graph.rs` tests draw through `ratatui::Terminal<TestBackend>` (`draw_at`) | true | `execution_graph.rs:1218-1224` |
| `RunsTab` holds `graph: RefCell<ExecutionGraph>`; `toggle_view` flips `View` and syncs; `RunsNextStep`/`RunsPrevStep` move the cursor then `sync_graph`; the Runs view is not in a location | true | `runs.rs:454`, `:1042-1056`, `:2526-2533`; no `fn location` in `runs.rs`, `View::Flow` only in sync/render/keys/mouse |
| `backlog.runs.toggle_view` is `[backlog.runs]` `"v"` `"list / flow"` | moved → amended | `catalogue.rs:2336-2342` |
| No act in `WORKSPACES_REQUIREMENTS`' layers defaults to `v` (the `"v"` rows are `BoxesLogLevel`, `DocumentsNewVersion`, `RunsToggleView`, `DocsNewVersion`, `ReqsReserves`, `LogsLevel`) | moved → amended | `catalogue.rs:1607`, `:1732`, `:2337`, `:2418`, `:2485`, `:2558` (no other `"v"` anywhere in the file); stack `views.rs:1417-1446` |
| `RequirementsOpen` is `Act` `:1004`, row `:2098-2108`, `ALL` `:3284`, `position => 267` (the highest) `:3558`; `CATALOGUE.len()` pinned 268 `:3607`; `(RequirementsOpen, ListFold)` in `STATE_GUARDED` `:2878` | moved → amended | `Act` `:1025` (last variant), row `:2154-2163`, `ALL` `:3347` (last), `position => 272` `:3626` (highest; MOD-117 took 267-271), `CATALOGUE.len()` **273** `:3725` (test `every_act_has_exactly_one_row` `:3706`, ladder ends `:3724`), `STATE_GUARDED` `:2934`. New act: `=> 273`, len 274 (D8, T3) |
| `WORKSPACES_REQUIREMENTS` = view layer `[RequirementsOpen, NewArea, Amend, Withdraw, Filter]`, Workspaces acts, `Common` `[New, Back]`, `LIST_ALL`, `PANE`, `LAYOUT`, `HISTORY`, `GLOBAL`; its resolve test at `views.rs:2346` | moved → amended | composition true (`Common` before the Workspaces layer) at `views.rs:1417-1446`; resolve asserts in `the_backlog_and_chat_stacks_resolve_as_designed` `:2373`, `WORKSPACES_REQUIREMENTS` lines `:2525-2566` |
| No new stack means `DECLARED` (119) and the declared view count do not move | moved → amended | `DECLARED.len() == 126` at `keys/stack.rs:551` (`WORKSPACES_REQUIREMENTS` is `DECLARED[54]`); T3 adds no stack, so it stays 126 |
| `tree.rs`: `Row` (`Area`, `Requirement`, `From`, `Split`, `Covering`), `Owner`, `rows`, `owner_of`, `state_of`, `glyph` are `pub(crate)`; `glyph_style` is private | true | `tree.rs:82`, `:186`, `:573`, `:274`, `:294`, `:245`; `fn glyph_style` `:254`. `tree` is `mod tree;` (private, `requirements/mod.rs:26`): siblings reach it as `super::tree` |
| `tree::rows` walks areas in order, each top-level row then its `From`, `Split`s, `Covering`s, then children | true | `Walk::areas` `tree.rs:424-451`, `Walk::requirement` `:455-548`: the row, `From` (when the parent is found), the `split into` note + `Split`s, `Covering`s (or the `nobody` note), then children; notes are not rows |
| `RequirementsView`: `selected: Option<Row>`, `show` resets with `*self = Self { labels, ..Default }` keeping pending reveal/row; `on_browse_key` routes `Step::of` with the detail focused; `open` folds on area/requirement rows; `put_cursor` unhides | true | `requirements/mod.rs:240-277` (`selected` `:254`), `show` `:283-303`, `on_browse_key` `:602-650`, `open` `:448-484` (→ `fold` `:426`), `put_cursor` `:944`, `unhide` `:956-988`; `Step` is `ui::kit::scroll::Step` (`:54`) |
| `RequirementsView::render` takes `&self` (so the canvas needs a `RefCell`), splits `Fill(3)`/`Fill(2)` under a legend, the whole body under `SPLIT_ROWS = 12` | true | `requirements/mod.rs:1332` (`&self`), `:1389`, `SPLIT_ROWS` `:68` (compared with the pane's inner height) |
| `WorkspacesTab::location` appends `row_cursor()` after `ROW_SEPARATOR = '|'`; `restore` splits at the first `'|'` and hands the rest to `restore_row` | moved → amended | `workspaces/mod.rs:377`, `location` `:2619-2634`, `restore` `:2639-2688` (`split_once` `:2643`, `restore_row` `:2684`) |
| `History::record` pushes only on a coarse `(tab, subtab, pane)` change; `History::jump` on any full-place change | true | `ui/shell/history.rs:34-36` (`coarse`), `:52-58`, `:64-70` |
| `RequirementsSnapshot` holds `workspace`, `projects`, `coverage`, `states`, `outside`, `outside_owners`, `writable`; `refinements`, `owner_of`, `requirement` | true | `crates/htui/src/requirements.rs:105-130`, `owner_of` `:171`, `refinements` `:184`, `requirement` `:199` (searches `outside` too) |
| Demo citations: `R-ENT-1` ← `ANA-1` (addresses), `ANA-2` (amends); `R-STO-1` ← `FEAT-1`, `FIX-1`; `R-ENT-2` ← `FEAT-2` tombstoned; agy `FIX-1` → `R-DRV-1.1`: htui has three components | true | `htui-core/src/fixtures.rs:2453-2462` (specs), `:2467` (`FEAT-2` `deleted_at`); `it__workspaces_requirements__read_only.snap` shows `R-ENT-1` (`ANA-1`, `ANA-2`), `R-ENT-2` (nobody), `R-STO-1` (`FEAT-1`, `FIX-1`) |
| Platform's trees: workspace `Area(PLT)`, `W-PLT-1`, `Split(W-PLT-1, R-DRV-1)`, `W-PLT-1.1`; agy `R-DRV-1`, `↑ from W-PLT-1`, `R-DRV-1.1`, `↳ FIX-1`, `R-DRV-1.2` | true | `tree.rs:850` (`the_workspace_view_nests_children_and_lists_its_splits`), `:889` (`a_project_view_says_where_a_split_comes_from`) |
| `tests/it/workspaces_requirements.rs` has `on_platform`, `requirements_of`, `workspace_tree`, `agy_tree`, `tree_cursor`, `detail_of`, the mirror harness | moved → amended | `:40`, `:61` (`l`, `l` since MOD-117), `:77`, `:82`, `list_cursor` `:87`, `:96`, `:112`, `select` `:128`, `seed_mirror_requirements` `:404`, `offline_the_coverage_is_marked_from_the_mirror` `:492-544` |
| The Workspaces tab's default layout is `TabLayout::DEFAULT` (list 50 %), so at 80 columns the detail's inner width is about 38 | moved → amended | `workspaces/mod.rs:123`; `ui/shell/mod.rs:105-112`; `it__workspaces_requirements__agy_project_80.snap`: detail inner width 38, no activity column beside it |
| Workspace lints do not restrict `expect`/`allow` attributes; no `expect(dead_code` precedent in `crates/htui/src` | true | `Cargo.toml:200-214`; `git grep 'expect(dead_code'`: only `crates/htui-agent/tests/it/recorder.rs:272` |
| A `cfg_attr(not(test), expect(dead_code))` on a `mod` covers its items and fails clippy when unfulfilled | true, with limits → amended | probe on 1.98.1 (`/tmp` crate, `clippy::all` warn): unused items, non-test → clean; every item used, `expect` left → `error: this lint expectation is unfulfilled` under `-D warnings` (plain `check`: a warning); partly used → clean (still fulfilled); `--all-targets` (lib test build, attribute off) → `error: function ... is never used` for an item no test reaches. Tasks note limits (a), (b) |
| The skeleton spreads components by union-find and a sideways shift of extent + 4.0 | moved → amended | `spikes/ui-skeleton/src/flow.rs:560-611` (`+ 4.0` `:609`) |
| README's `### Workspaces › requirements` section has the sub-tab's key table | moved → amended | `README.md:306-335`, table `:318-328`; its first sentence names only overview and requirements (stale since MOD-117) |
| **Added:** D7's outside parent shows M1's `lives_in_workspace` notice | false → amended | `requirements/mod.rs:448-484`: `Row::From { parent, .. } => reveal(parent)` (R1 F6); no `lives_in_workspace` in the tree; it-test `enter_on_an_outside_parent_lands_on_it_in_its_workspace` asserts no "lives in workspace" notice |
| **Added:** the move hints end where D8 can append | false → amended | `HINT_MOVE` `requirements/mod.rs:119-124` ends with the sub-tab pair (R1 F12 "the sub-tab cycle last"); D8 puts `v` before it |
| **Added:** the requirements sub-tab is one `l` from the overview | false → amended | `SubTab` `workspaces/mod.rs:288-334` (`Overview, Components, Requirements`, `next`/`prev` wrap); `SUB_TABS` `:284`; T3's Graphics test and the manual run use `l`, `l` |
| **Added:** existing hint rows have room for `v graph` | false → amended | every frame cuts at or before `Enter go to …` (`agy_project_120.snap`, `platform_workspace_120.snap`, write frames; `sub_tab_requirements_100.snap` `W withdraw …`; `agy_project_80.snap` `e amend …`): T3 expects no existing snapshot to move; question Q1 |
| **Added:** the detail pane draws its title first | true | `workspaces/mod.rs:1303-1304` `Pane::new(&title).title_first()` (`dbc5db79`); the requirements sub-tab renders into `Pane::inner(area)` (`:1207`, `:1246-1248`) |
| **Added:** Graphics' group row has a scope row with no area (`NO_AREAS`, not `NO_SCOPE_ROW`) | true | `fixtures.rs:209` `PROJECT_SCOPE_GRAPHICS`, `:798-799`; `requirement_areas` `:2151-2175` gives only Platform's scope row an area; `requirements.rs:420-427` reads the scope row's entry when one exists; `render_tree` `requirements/mod.rs:1410` (`NO_SCOPE_ROW` only without an entry), `:1463` (`NO_AREAS`) |
| **Added:** a new `[requirements]` row needs no `.since(..)` and no `MERGED` edit | true | MOD-117's rows (`CatalogueUpdate`, `Workspaces*`) carry no `.since`; `.since` doc `catalogue.rs:1088-1091`; `MERGED` `views.rs:1525-1534` already holds `WORKSPACES_REQUIREMENTS` |
| **Added:** `every_act_is_offered_by_a_stack_and_handled_by_a_view` reads `requirements/mod.rs` | true | `views.rs:1730` (`VIEWS` lists `ui/tabs/workspaces/requirements/mod.rs`), test `:3096` |
| **Added:** `location_names_the_sub_tab_and_restore_takes_it_back` exists and holds no snapshot | true | `workspaces/mod.rs:2928-2952`; `RequirementsView` fields are private to `requirements` → T3's graph case goes through `restore` |
| **Added:** T3's nextest filter names real `it` modules | true | `tests/it/{keys,keys_file,no_hardcoded_keys,shell,reveal,workspaces_*}.rs`; `test(/^workspaces_/)` also runs `workspaces_requirements_pg` (needs the repo `.env` DSN or it skips) |
| **Added:** `docs/htui-keys.md` has one toml block and the `[requirements]` table | true | ```` ```toml ```` `:28`; `[requirements]` `:280-289`, `open` `:285` |

### Task independence and brief size

Touched files: **T1** `requirements/graph.rs` (new), `requirements/mod.rs` (one line). **T2**
`requirements/canvas.rs` (new), `requirements/mod.rs` (one line), `requirements/tree.rs` (one visibility). **T3**
`requirements/{mod,graph,canvas}.rs`, `workspaces/mod.rs`, `keys/{catalogue,views}.rs`, `docs/htui-keys.md`,
`README.md`, `tests/it/workspaces_requirements.rs`, three new snapshots. Intersections (checked 2026-11-24): T1∩T2
= `requirements/mod.rs`; T1∩T3 = `requirements/mod.rs`, `requirements/graph.rs`; T2∩T3 = `requirements/mod.rs`,
`requirements/canvas.rs`; `tree.rs` is T2's alone. No task touches `execution_graph.rs`, `keys/stack.rs` (`DECLARED`
stays 126) (`tests/it/workspaces_tab.rs` only by its `sub_tab_requirements_100` snapshot's hint row, Q1). Serial lane, so the overlaps are safe. Brief size (task +
D1-D12, about 130 lines after the fact-check): T1 ≈ 210, T2 ≈ 195, T3 ≈ 235; each under ~300.

## Fact-check questions

- **Q1 — `v`'s hint is never on screen at 80-120 columns** (D8 put it in `HINT_MOVE`, after the cut). **Answered
  (maintainer, 2026-11-24): before the write keys**, first on the hint row; D8, T3's files and the hint-churn risk are
  amended; existing browse frames move by their hint row only.
