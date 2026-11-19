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
**Status**: DRAFT — confirm step waived; every claim below is `unverified` until the fact-check.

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
  false` (`Cargo.toml:186-192`: "`sugiyama` would pull in rust-sugiyama, petgraph…"), so `Flow::apply_layout` and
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
  (`unhide`: opens folds and drops a filter that would hide the row). No new cursor state.
- **D6 — Moving between nodes without pan keys.** `list.down`/`list.up`/`list.top`/`list.bottom` (`j`/`k`/`g`/`G`
  and their arrows) walk the graph's nodes in walk order (= the tree's order), clamped, as the Runs pane's flow
  walks steps in list order (`RunsNextStep` then `sync_graph`). The same focus rule as the tree: with the detail
  pane focused they move the graph, with the list focused they move the workspace list (`Step::of` inside
  `on_browse_key`). Spatial arrow navigation (`select_node_in_direction`) is MOD-120's with the pan keys.
- **D7 — `Enter` in the graph** = the node's row in the tree (M1 D9/D13): an item node reveals the item
  (`RevealTarget::Item`), another owner's requirement node reveals it (`RevealTarget::Requirement`), an outside
  parent shows M1's `lives_in_workspace` notice. On the owner's own requirement node `Enter` (and the stack's
  `list.fold` after it) is taken and does nothing (OQ2): folding is the tree's, and the graph must not change folds
  the user cannot see.
- **D8 — The key.** New act `Act::RequirementsToggleView`, `[requirements]` row `"toggle_view"`, default `["v"]`,
  help `"tree / graph"`, appended to `Act`, the tests' `ALL` and `position` (`=> 268`), its row after
  `RequirementsOpen`'s with no `.since(..)`, `CATALOGUE.len()` 268 → 269. Added to `WORKSPACES_REQUIREMENTS`'
  view layer after `RequirementsFilter`. No other act of that stack binds `v` (the `"v"` defaults are other
  contexts': Settings boxes/documents, Backlog runs/docs/reqs, Logs), so no `STATE_GUARDED` pair; no new stack, so
  `DECLARED` (119) and the declared view count stay. `backlog.runs.toggle_view` is not reused: it is the
  `[backlog.runs]` row, and a user rebinding it would rebind this. Taken with either pane focused, as `/` is. Hint:
  `Hint::One(RequirementsToggleView, "graph")` in the tree, `"tree"` in the graph, last in the move hints (first to
  go when narrow).
- **D9 — The view is state of the sub-tab and part of the place.** `enum View { #[default] Tree, Graph }` in
  `RequirementsView`, kept across entry and workspace changes (`show`'s reset carries it, as it carries `labels`),
  as the sub-tab is kept across cursor moves. Location (M1 D10 grows): the row part is `<row>` in the tree,
  `graph|<row>` in the graph, `graph` alone in the graph with no row; `WorkspacesTab::location` appends it after
  `ROW_SEPARATOR` unchanged (`<entry>|graph|<row>`) and `restore` hands the part to `restore_row`, which sets the
  view first (pending as the row is before a read). `v` itself is not a history place (the coarse place `(tab,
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
  inner width is about 38 (the default 50 % list), one 22-cell card wide; the camera keeps the cursor's card whole.
- **D11 — Snapshots are reviewed, never blindly accepted** (M1 D16): `cargo insta test -p htui --all-features`,
  `cargo insta pending-snapshots`, read every `.snap.new` against what the task says moves.
- **D12 — Not in M2.** Pan/zoom keys, mouse on the requirements canvas, spatial arrows, legend box, minimap,
  dotted background, `M` move, `r` relayout, edge labels, the item and run graphs (MOD-120); the `N` modal (M3);
  drafts (M4).

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Pure projection, tested alone | `ui/tabs/backlog/detail/runs/execution_graph.rs` `project`/`Projection` (~`:140-190`), tests `node_ids_are_step_ids_and_no_two_nodes_overlap`, `the_projection_does_not_depend_on_the_input_order` | positions in whole cells, rataflow-free |
| Canvas over `Flow` | `ExecutionGraph` (`execution_graph.rs:447-760`): `Flow::new().with_edges_reconnectable(false).with_deselect_on_pane_click(false)`, nodes `.with_selected(..).with_draggable(false).with_connectable(false).with_deletable(false).with_handles(handles())`, edges `.with_deletable(false).with_selectable(false)`, `Reveal`, scratch render, `drawable` | the selection and hidden handles baked into every builder (`set_nodes` resets them) |
| Card content | `StepNode` `NodeContent::render` (`execution_graph.rs:300-330`): `Pane::new(title).border(..).render_into(buf, ctx.area, theme)` | a bare box under 2 interior rows |
| Canvas tests | `execution_graph.rs` tests `draw_at` (`Terminal<TestBackend>`), `a_new_run_is_centred_at_zoom_one`, `a_cursor_below_the_fold_is_visible_on_the_first_render`, `two_renders_of_the_same_state_are_identical`, `a_reveal_waits_for_a_canvas_big_enough_to_hold_it` | |
| A view toggle | `RunsTab::toggle_view` (`backlog/detail/runs.rs:1040-1056`), `graph: RefCell<ExecutionGraph>` (`:454`), `get_mut()` off the render path | |
| Component spreading | `spikes/ui-skeleton/src/flow.rs:557-612` `spread_components` (union-find, sideways by extent + 4.0) | here the gap is built into the placement |
| Tree rows and cursor | `workspaces/requirements/tree.rs` `Row`, `Owner`, `rows`, `glyph`; `requirements/mod.rs` `go`, `step`, `reselect`, `open`, `put_cursor`, `row_cursor`, `restore_row` | moved nothing; the graph reads them |
| A `[requirements]` act | M1 T4's `RequirementsOpen` (`keys/catalogue.rs:1004`, row `:2098-2108`, `ALL` `:3284`, `position` `:3558`, `CATALOGUE.len()` `:3607`), resolve test `views.rs:2346` | append, no `.since` |

## Tasks

Order **T1 → T2 → T3**, one serial lane. **T1 is the foundation** (the model every other task reads). T1 and T2 add
modules nothing calls until T3: each declares its module in `requirements/mod.rs` with
`#[cfg_attr(not(test), expect(dead_code, reason = "MOD-118 M2 T3 wires the graph"))]`, which T3 deletes (an
unfulfilled `expect` fails clippy, so T3 cannot forget). Every task leaves `cargo check -p htui --all-targets
--all-features` green and runs only its own checks, never the workspace gate (`gate.sh --only doc` is its doc step
alone, for private intra-doc links). Grep every test log for `SIGABRT`. File intersections: T1∩T2 and T1∩T3
`requirements/mod.rs` (module lines); T2∩T3 `requirements/mod.rs`, `requirements/canvas.rs` (the `expect` line);
T2 `tree.rs` (one visibility). Serial order makes each safe.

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
    `an_entry_the_snapshot_lacks_projects_nothing`; `the_projection_is_the_same_twice` (determinism).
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
  for `Refines`, `EdgeStyle::dotted().with_stroke_style(theme.dim)` for `CoveredBy`; hidden handles bottom
  (source) and top (target) as `execution_graph::handles()`. `set_nodes`/`set_edges` failing (they cannot: ids are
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
- **Check**: as T1, plus `bash scripts/gate.sh --only doc`.

### T3: `v`, the view in the sub-tab, the place, docs and snapshots (after T2)

- **Files**:
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`View`, `graph: RefCell<GraphCanvas>`, the toggle,
    motion, `Enter`, render, hints, `row_cursor`/`restore_row`, both `expect` lines removed; module doc)
  - `crates/htui/src/ui/tabs/workspaces/requirements/{graph,canvas}.rs` (nothing but what wiring needs)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (doc of `location`/`restore`: `<entry>|graph|<row>`; the unit test
    `location_names_the_sub_tab_and_restore_takes_it_back` gains the graph case)
  - `crates/htui/src/keys/catalogue.rs` (D8: `Act` variant and doc, row, `ALL`, `position` `=> 268`,
    `CATALOGUE.len()` 269 and its comment line); `crates/htui/src/keys/views.rs` (`WORKSPACES_REQUIREMENTS`' view
    layer and doc; resolve line in `the_backlog_and_chat_stacks_resolve_as_designed`)
  - `docs/htui-keys.md` (toml block from `cargo run -q -p htui -- --default-keys --print-keys`); `README.md`
    (`### Workspaces › requirements`: a sentence on the graph and a `v` row in its key table)
  - `crates/htui/tests/it/workspaces_requirements.rs`; CREATE
    `crates/htui/tests/it/snapshots/it__workspaces_requirements__{agy_graph_120,agy_graph_80,platform_graph_120}.snap`;
    moved: every `it__workspaces_requirements__*` and `it__workspaces_tab__sub_tab_requirements_100` frame whose
    hint row has room for `v graph` (D11), and any about-panel frame listing this stack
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
  first node's row. `show` keeps `view` across its reset and calls `graph.get_mut().reset()` when the workspace or
  the owner changes in the graph. `render` draws `render_graph` where `render_tree` was (D10). `keys_line`: D8's
  last hint. `row_cursor`: D9's string; `restore_row`: strips `graph|`/`graph` into `view` (and `reset`) before the
  row (a bare `graph` restores the view and keeps the cursor); the `pending_row` path keeps the view already set.
- **Tests first**:
  - `requirements/mod.rs` unit (over `Bench`): `v_toggles_and_keeps_the_cursor_both_ways` (a `↳` row survives
    `v` `v`); `an_area_cursor_lands_on_its_first_requirement_in_the_graph`; `j_and_k_walk_the_nodes_in_tree_order`
    (agy: `R-DRV-1`, `W-PLT-1`, `R-DRV-1.1`, `FIX-1`, `R-DRV-1.2`; detail asked once per new anchor);
    `enter_on_a_graph_node_goes_where_its_row_does` (item → `Reveal(Item)`, `W-PLT-1` →
    `Reveal(Requirement)`, own requirement → nothing and the folds unchanged); `a_node_hidden_by_a_fold_is_unfolded_
    back_in_the_tree`; `the_view_survives_another_workspace`; `the_row_cursor_names_the_view_and_restores_it`
    (`graph|item:…`, bare `graph`, a tree cursor puts the tree back); `the_hint_names_the_other_view`;
    `v_in_the_filter_is_typed` (the filter field takes it).
  - `views.rs`: `resolve(WORKSPACES_REQUIREMENTS, "v") == [Act::RequirementsToggleView]`;
    `the_compiled_defaults_validate` and `every_act_is_offered_by_a_stack_and_handled_by_a_view` stay green.
  - `catalogue.rs`: `every_act_is_listed_and_has_a_row`, `every_act_has_exactly_one_row` (269).
  - `tests/it/workspaces_requirements.rs` (its `requirements_of`/`agy_tree`/`workspace_tree` helpers, then `v`):
    `v_shows_the_graph_and_v_again_keeps_the_tree_cursor` (agy 120: on `↳ FIX-1`, `v`, snapshot `agy_graph_120`,
    `v`, `tree_cursor` holds `FIX-1`); `the_workspace_graph_draws_its_split` (snapshot `platform_graph_120`:
    `W-PLT-1`, `R-DRV-1` titled `agy`, `W-PLT-1.1`); `enter_on_a_split_node_lands_on_the_project_requirement_and_
    back_returns_to_the_graph` (`j` to `R-DRV-1`, `Enter`: list cursor `agy`, still the graph, detail `R-DRV-1`;
    `backspace`: Platform, still the graph, `v` shows the tree cursor on the `⇢` row);
    `enter_on_an_item_node_opens_it_and_back_returns_to_the_graph`; `the_graph_follows_the_cursor_at_80_columns`
    (agy 80, walk to `FIX-1`: its card whole; snapshot `agy_graph_80`); `a_graph_with_no_requirements_says_so`
    (Graphics' group row, `g` in the list then `l`, `tab`, `v`: `NO_AREAS`); `offline_the_graph_keeps_the_mirror_
    sentence` (the mirror harness of `offline_the_coverage_is_marked_from_the_mirror`); `the_filter_narrows_the_graph`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: keys::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^shell::/) or test(/^reveal::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D11: 3 new, hint rows only elsewhere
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

Manual run in the sandbox: `cargo run -p htui -- --demo`, `1`, Platform, `l`, `tab`, `v`: `W-PLT-1` over `R-DRV-1
agy` and `W-PLT-1.1`; `j` onto `R-DRV-1`, `Enter` lands on agy's graph with `W-PLT-1` above, `R-DRV-1.1` → `FIX-1`
dotted; `⌫` back to Platform's graph; `v` shows the tree with the cursor on the `⇢` row. Then htui's entry: three
clusters side by side, `j`/`k` walking across them with the camera following; and at 80 columns.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The M1 review (running now) moves the code this plan names | Medium | T3 re-reads `requirements/mod.rs` first; the plan names functions, not lines, for M1 code |
| rataflow draws an arrow badly at a whole-cell offset or a crossing edge hides a card | Medium | V_GAP 2 (findings §5.4), canvas tests on the agy and htui shapes; MOD-120 polishes routing |
| The camera hides the cursor at 80 columns | Medium | D4's `ensure_node_visible` after every reset; `a_cursor_far_below_is_visible_after_a_walk`, the 80-column it-test |
| A render-time sync rebuilds the flow every frame | Low | graphs are tens of nodes; `set_nodes` keeps the viewport (`execution_graph`'s fact-check R2) |
| The `expect(dead_code)` gate trips a lane | Low | T3 deletes both lines; `cargo clippy -p htui -- -D warnings` in each task |
| Hint-row snapshot churn hides a change | Medium | D11's review; T3 lists what moves |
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

Every claim is `unverified` (drafted from source, no build); the fact-check fills the verdicts.

| Claim | Verdict | Evidence |
|---|---|---|
| The workspace pins `rataflow = { version = "0.1", default-features = false, features = ["crossterm"] }`, comment: sugiyama excluded; `Cargo.lock` has no `rust-sugiyama` | unverified | `Cargo.toml:186-192`; lock search |
| rataflow 0.1.0's source is `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rataflow-0.1.0`; `Sugiyama`/`apply_layout` sit behind `#[cfg(feature = "sugiyama")]` (default on) | unverified | `src/layout.rs:60-202`; its `Cargo.toml` `[features] default = ["sugiyama", "crossterm"]` |
| `FitViewOptions::with_zoom_range`, `with_nodes`; `Flow::request_fit_view_with_options`; `apply_pending_fit_view` re-fits until two same-size renders; `fit_bounds` centres with `center_on` (fractional) | unverified | `src/types/viewport.rs:142-239`; `src/state/viewport.rs:171-200` |
| `Flow::ensure_node_visible` pans minimally with a 1-cell margin and does nothing before a render; `Flow::canvas_size` is public | unverified | `src/state/viewport.rs:210`, `:287-318` |
| `Flow` as a widget sets the canvas area, applies a pending fit, and draws nothing under 2×2 | unverified | `src/ui/canvas.rs:21-44` |
| `EdgeStyle::dotted()` draws `·` strokes; `EdgeStyle::with_stroke_style` exists | unverified | `src/ui/edge_render.rs:221-230`, `:267` |
| `Node` builders `with_selected/draggable/connectable/deletable/handles` exist | unverified | `src/types/node.rs:186-263` |
| `ExecutionGraph` lays out itself, keeps `Reveal { None, Cursor, Reset }`, renders a scratch buffer then sets `Viewport::new(x, MARGIN, 1.0)` and `ensure_node_visible`; builds `Flow::new().with_edges_reconnectable(false).with_deselect_on_pane_click(false)`; hidden handles bottom/top | unverified | `execution_graph.rs:140-190`, `:390-470`, `:705-745` |
| `execution_graph.rs` tests draw through `ratatui::Terminal<TestBackend>` (`draw_at`) | unverified | `execution_graph.rs:1213-1225` |
| `RunsTab` holds `graph: RefCell<ExecutionGraph>`; `toggle_view` flips `View` and syncs; `RunsNextStep`/`RunsPrevStep` move the cursor then `sync_graph`; the Runs view is not in a location | unverified | `runs.rs:454`, `:1040-1056`, `:2525-2532`; `View` usages (no `location`) |
| `backlog.runs.toggle_view` is `[backlog.runs]` `"v"` `"list / flow"` | unverified | `catalogue.rs:2280-2286` |
| No act in `WORKSPACES_REQUIREMENTS`' layers defaults to `v` (the `"v"` rows are `BoxesLogLevel`, `DocumentsNewVersion`, `RunsToggleView`, `DocsNewVersion`, `ReqsReserves`, `LogsLevel`) | unverified | `catalogue.rs:1589`, `:1705`, `:2284`, `:2365`, `:2432`, `:2502`; stack `views.rs:1386-1415` |
| `RequirementsOpen` is `Act` `:1004`, row `:2098-2108`, `ALL` `:3284`, `position => 267` (the highest) `:3558`; `CATALOGUE.len()` pinned 268 `:3607`; `(RequirementsOpen, ListFold)` in `STATE_GUARDED` `:2878` | unverified | `keys/catalogue.rs` as cited |
| `WORKSPACES_REQUIREMENTS` = view layer `[RequirementsOpen, NewArea, Amend, Withdraw, Filter]`, Workspaces acts, `Common` `[New, Back]`, `LIST_ALL`, `PANE`, `LAYOUT`, `HISTORY`, `GLOBAL`; its resolve test at `views.rs:2346` | unverified | `views.rs:1386-1415`, `:2346` |
| No new stack means `DECLARED` (119) and the declared view count do not move | unverified | M1 plan D11 pins; T3 adds no stack |
| `tree.rs`: `Row` (`Area`, `Requirement`, `From`, `Split`, `Covering`), `Owner`, `rows`, `owner_of`, `state_of`, `glyph` are `pub(crate)`; `glyph_style` is private | unverified | `requirements/tree.rs` |
| `tree::rows` walks areas in order, each top-level row then its `From`, `Split`s, `Covering`s, then children | unverified | `Walk::requirement` in `tree.rs` |
| `RequirementsView`: `selected: Option<Row>`, `show` resets with `*self = Self { labels, ..Default }` keeping pending reveal/row; `on_browse_key` routes `Step::of` with the detail focused; `open` folds on area/requirement rows; `put_cursor` unhides | unverified | `requirements/mod.rs` `show`, `on_browse_key`, `open`, `fold`, `put_cursor`, `unhide` |
| `RequirementsView::render` takes `&self` (so the canvas needs a `RefCell`), splits `Fill(3)`/`Fill(2)` under a legend, the whole body under `SPLIT_ROWS = 12` | unverified | `requirements/mod.rs` `render`, `SPLIT_ROWS` |
| `WorkspacesTab::location` appends `row_cursor()` after `ROW_SEPARATOR = '|'`; `restore` splits at the first `'|'` and hands the rest to `restore_row` | unverified | `workspaces/mod.rs:357`, `:2330-2395` |
| `History::record` pushes only on a coarse `(tab, subtab, pane)` change; `History::jump` on any full-place change | unverified | `ui/shell/history.rs:34-68` |
| `RequirementsSnapshot` holds `workspace`, `projects`, `coverage`, `states`, `outside`, `outside_owners`, `writable`; `refinements`, `owner_of`, `requirement` | unverified | `crates/htui/src/requirements.rs:104-215` |
| Demo citations: `R-ENT-1` ← `ANA-1` (addresses), `ANA-2` (amends); `R-STO-1` ← `FEAT-1`, `FIX-1`; `R-ENT-2` ← `FEAT-2` tombstoned; agy `FIX-1` → `R-DRV-1.1`: htui has three components | unverified | `htui-core/src/fixtures.rs:2453-2485` |
| Platform's trees: workspace `Area(PLT)`, `W-PLT-1`, `Split(W-PLT-1, R-DRV-1)`, `W-PLT-1.1`; agy `R-DRV-1`, `↑ from W-PLT-1`, `R-DRV-1.1`, `↳ FIX-1`, `R-DRV-1.2` | unverified | `tree.rs` tests `the_workspace_view_nests_children_and_lists_its_splits`, `a_project_view_says_where_a_split_comes_from` |
| `tests/it/workspaces_requirements.rs` has `on_platform`, `requirements_of`, `workspace_tree`, `agy_tree`, `tree_cursor`, `detail_of`, the mirror harness | unverified | `:40-150`, `:313-405` |
| The Workspaces tab's default layout is `TabLayout::DEFAULT` (list 50 %), so at 80 columns the detail's inner width is about 38 | unverified | `workspaces/mod.rs:108`; `ui/shell/mod.rs:105-112` (activity pane placement not checked) |
| Workspace lints do not restrict `expect`/`allow` attributes; no `expect(dead_code` precedent in `crates/htui/src` | unverified | `Cargo.toml` `[workspace.lints.*]`; text search |
| A `cfg_attr(not(test), expect(dead_code))` on a `mod` covers its items and fails clippy when unfulfilled | unverified | rustc lint-expectation semantics |
| The skeleton spreads components by union-find and a sideways shift of extent + 4.0 | unverified | `spikes/ui-skeleton/src/flow.rs:557-612` |
| README's `### Workspaces › requirements` section has the sub-tab's key table | unverified | `README.md:305-330` |

### Task independence and brief size

Touched files: **T1** `requirements/graph.rs` (new), `requirements/mod.rs` (one line). **T2**
`requirements/canvas.rs` (new), `requirements/mod.rs` (one line), `requirements/tree.rs` (one visibility). **T3**
`requirements/{mod,graph,canvas}.rs`, `workspaces/mod.rs`, `keys/{catalogue,views}.rs`, `docs/htui-keys.md`,
`README.md`, `tests/it/workspaces_requirements.rs`, snapshots. Brief size (task + D1-D12, about 120 lines): T1 ≈ 200,
T2 ≈ 185, T3 ≈ 215; each under ~300.
