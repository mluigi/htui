//! MOD-118 M2 D2, D4: a [`Projection`] drawn as a rataflow [`Flow`]. No key and no mouse event
//! ever reaches the flow; the cursor node is rebuilt selected on every sync.
//!
//! Each node is a [`Card`]: a kit pane titled by whose it is, its coverage glyph and key, then its
//! body's first line (an item: its status mark and key, then its title). Refines edges are solid,
//! covered-by edges dotted, both dim and unlabelled. The camera mirrors the Runs pane's
//! `ExecutionGraph`: a reset opens at zoom 1 centred, in whole cells, on the cursor's node and its
//! neighbours; a walk or a canvas of a new size keeps the cursor's card on screen; on an axis the
//! whole graph fits, each of these keeps all of it on screen instead (R1 F1); a re-read keeps the
//! viewport where it was.

use htui_core::model::{Priority, ProjectId, RequirementState};
use rataflow::{
    Edge, EdgeStyle, Flow, Handle, HandlePosition, Node, NodeContent, NodeRenderContext, StepEdge,
    Viewport,
};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Widget as _;

use super::graph::{GraphNode, Link, LinkKind, NODE_H, NODE_W, Placed, Projection, Side};
use super::tree::{self, Row};
use crate::requirements::RequirementsSnapshot;
use crate::ui::Theme;
use crate::ui::cells;
use crate::ui::kit::pane::Pane;
use crate::ui::kit::status;

/// The viewport's offset when a reset has no cursor to centre on.
const MARGIN: f64 = 1.0;

/// Line 1 of a withdrawn requirement's card, before its key (the tree's word).
const WITHDRAWN: &str = "withdrawn";

/// The title of a parent no entry of this workspace holds.
pub(crate) const ANOTHER_WORKSPACE: &str = "another workspace";

/// D2: one node's card. The border is the cursor's when rataflow draws the node selected.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Card {
    /// On the top border: whose it is (empty for the owner's own `must` requirement and items).
    title: String,
    /// The glyph and key, then the first line of the body (an item's mark and key, its title).
    lines: [(String, Style); 2],
    /// The border off the cursor.
    border: Style,
    /// The pane's styles.
    theme: Theme,
}

impl Card {
    /// A card with nothing to say: a node the snapshot no longer describes.
    fn blank(theme: &Theme) -> Self {
        Self {
            title: String::new(),
            lines: [(String::new(), theme.base), (String::new(), theme.base)],
            border: theme.base,
            theme: *theme,
        }
    }
}

impl NodeContent for Card {
    /// The kit pane, then the two lines clipped to its interior. A card with under two interior
    /// rows is a bare box, as a Runs flow node is.
    fn render(&self, ctx: &NodeRenderContext, buf: &mut Buffer) {
        let border = if ctx.selected {
            self.theme.cursor
        } else {
            self.border
        };
        let inner = Pane::new(&self.title)
            .border(border)
            .render_into(buf, ctx.area, &self.theme);
        if inner.height < 2 {
            return;
        }
        let width = usize::from(inner.width);
        for (row, (line, style)) in (0_u16..).zip(&self.lines) {
            buf.set_string(inner.x, inner.y + row, cells::clip(line, width), *style);
        }
    }
}

/// D2: the card of `placed`, with the snapshot's glyphs and keys; `label` names another owner (the
/// view's `label`).
pub(crate) fn card(
    placed: &Placed,
    snapshot: &RequirementsSnapshot,
    label: &dyn Fn(ProjectId) -> String,
    theme: &Theme,
) -> Card {
    match placed.node {
        GraphNode::Item(item) => {
            let Row::Covering { requirement, .. } = placed.row else {
                return Card::blank(theme);
            };
            let Some(citation) = snapshot
                .coverage
                .get(&requirement)
                .and_then(|rows| rows.iter().find(|row| row.item.id == item))
            else {
                return Card::blank(theme);
            };
            let state = citation.item.state();
            Card {
                title: String::new(),
                lines: [
                    (
                        format!("{} {}", status::mark(state).glyph, citation.item.key),
                        theme.status_style(state),
                    ),
                    (citation.item.title.clone(), theme.base),
                ],
                border: theme.base,
                theme: *theme,
            }
        }
        GraphNode::Requirement(id) => {
            let Some(row) = snapshot.requirement(id) else {
                return Card::blank(theme);
            };
            let withdrawn = row.state == RequirementState::Withdrawn;
            let head = if withdrawn {
                (format!("{WITHDRAWN} {}", row.key), theme.dim)
            } else {
                let state = tree::state_of(snapshot, id);
                (
                    format!("{} {}", tree::glyph(state), row.key),
                    tree::glyph_style(state, !snapshot.writable, theme),
                )
            };
            let body = row.body.lines().next().unwrap_or_default().to_owned();
            let title = match placed.side {
                Side::Own if row.priority == Priority::Must => String::new(),
                Side::Own => row.priority.as_str().to_owned(),
                Side::Other(_) => label(row.project_id),
                Side::Outside => ANOTHER_WORKSPACE.to_owned(),
            };
            let dim = withdrawn || placed.side != Side::Own;
            Card {
                title,
                lines: [head, (body, if withdrawn { theme.dim } else { theme.base })],
                border: if dim { theme.dim } else { theme.base },
                theme: *theme,
            }
        }
    }
}

/// One source on the bottom and one target on the top, both hidden (`execution_graph`'s, which
/// is private to the Runs pane). Baked into every builder, because `set_nodes` resets them.
fn handles() -> Vec<Handle> {
    vec![
        Handle::source(HandlePosition::Bottom).with_hidden(true),
        Handle::target(HandlePosition::Top).with_hidden(true),
    ]
}

/// D2: one link, dim: refines solid, covered by dotted, never labelled.
fn edge(link: &Link, theme: &Theme) -> Edge<StepEdge> {
    let style = match link.kind {
        LinkKind::Refines => EdgeStyle::default(),
        LinkKind::CoveredBy => EdgeStyle::dotted(),
    };
    let (from, to) = (link.from.id(), link.to.id());
    Edge::new(format!("{from}>{to}"), from, to)
        .with_content(StepEdge::default().with_style(style.with_stroke_style(theme.dim)))
        .with_deletable(false)
        .with_selectable(false)
}

/// Whether rataflow draws into `area` at all (`ui/canvas.rs:42`), what a reveal waits for.
const fn drawable(area: Rect) -> bool {
    area.width >= 2 && area.height >= 2
}

/// D4: what the next `render` does to the viewport before it draws.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Reveal {
    /// Nothing.
    #[default]
    None,
    /// Keep the cursor's card on screen (`ensure_node_visible`), and the graph on an axis it
    /// fits.
    Cursor,
    /// Zoom 1, centred on the cursor and its neighbours, then the cursor kept on screen (and
    /// the graph, on an axis it fits).
    Reset,
}

/// D4: the requirements graph's canvas, rebuilt from every sync.
#[derive(Debug)]
pub(crate) struct GraphCanvas {
    /// The canvas. Never fed a key or a mouse event (MOD-120's).
    flow: Flow<Card, StepEdge>,
    /// The cursor's node at the last sync.
    cursor: Option<GraphNode>,
    /// The cursor and its neighbours at the last sync: what a reset centres on.
    focus: Vec<GraphNode>,
    /// The graph's right and bottom edges at the last sync (its left and top are `0`).
    extent: (f64, f64),
    /// The pending viewport move.
    reveal: Reveal,
    /// The size of the last drawable canvas; a new one reveals the cursor.
    drawn: Option<(u16, u16)>,
}

impl Default for GraphCanvas {
    fn default() -> Self {
        Self {
            // An edge is never reconnected; a press never clears the cursor's selection.
            flow: Flow::new()
                .with_edges_reconnectable(false)
                .with_deselect_on_pane_click(false),
            cursor: None,
            focus: Vec::new(),
            extent: (0.0, 0.0),
            reveal: Reveal::None,
            drawn: None,
        }
    }
}

impl GraphCanvas {
    /// D4: the next draw re-centres (into the graph, another owner or workspace).
    pub(crate) fn reset(&mut self) {
        self.reveal = Reveal::Reset;
    }

    /// Rebuilds the flow from `projection`, `cursor` selected; a changed cursor queues `Cursor`.
    /// An empty projection clears it.
    ///
    /// The selection and the hidden handles are baked into every node builder, because
    /// `set_nodes` clears both. The viewport survives it: a re-read with the cursor where it was
    /// leaves the canvas still.
    pub(crate) fn sync(
        &mut self,
        projection: &Projection,
        cursor: Option<GraphNode>,
        snapshot: &RequirementsSnapshot,
        label: &dyn Fn(ProjectId) -> String,
        theme: &Theme,
    ) {
        if projection.nodes.is_empty() {
            self.clear();
            return;
        }
        let nodes = projection
            .nodes
            .iter()
            .map(|placed| {
                Node::new(
                    placed.node.id(),
                    placed.at,
                    (NODE_W, NODE_H),
                    card(placed, snapshot, label, theme),
                )
                .with_selected(Some(placed.node) == cursor)
                .with_draggable(false)
                .with_connectable(false)
                .with_deletable(false)
                .with_handles(handles())
            })
            .collect();
        let edges = projection
            .links
            .iter()
            .map(|link| edge(link, theme))
            .collect();
        // Node ids are unique and every link's ends are nodes, so neither call fails; if one
        // did, the canvas is drawn empty rather than the render path panicking.
        if self
            .flow
            .set_nodes(nodes)
            .and_then(|()| self.flow.set_edges(edges))
            .is_err()
        {
            self.clear();
            return;
        }
        let cursor = cursor.filter(|node| projection.place(*node).is_some());
        if self.cursor != cursor {
            self.reveal = self.reveal.max(Reveal::Cursor);
        }
        self.cursor = cursor;
        let bottom = projection
            .nodes
            .iter()
            .map(|placed| placed.at.1 + NODE_H)
            .fold(0.0, f64::max);
        self.extent = (projection.width, bottom);
        self.focus = cursor
            .map(|node| {
                core::iter::once(node)
                    .chain(projection.neighbours(node))
                    .collect()
            })
            .unwrap_or_default();
    }

    /// An empty canvas; the next graph synced opens centred.
    fn clear(&mut self) {
        // Neither call can fail on an empty list: nothing duplicates and nothing dangles.
        let _ = self.flow.set_edges(Vec::new());
        let _ = self.flow.set_nodes(Vec::new());
        self.cursor = None;
        self.focus.clear();
        self.extent = (0.0, 0.0);
        self.reveal = Reveal::Reset;
    }

    /// D4: zoom 1, the bounds of the cursor and its neighbours centred on the canvas in whole
    /// cells; `(MARGIN, MARGIN)` with no cursor. The canvas size is the last draw's.
    fn centred(&self) -> Viewport {
        let bounds = self
            .focus
            .iter()
            .filter_map(|node| self.flow.node_bounds(&node.id()))
            .reduce(|all, one| all.union(&one));
        let Some(bounds) = bounds else {
            return Viewport::new(MARGIN, MARGIN, 1.0);
        };
        let canvas = self.flow.canvas_size();
        let x = (canvas.width / 2.0 - (bounds.position.x + bounds.dimensions.width / 2.0)).floor();
        let y =
            (canvas.height / 2.0 - (bounds.position.y + bounds.dimensions.height / 2.0)).floor();
        Viewport::new(x, y, 1.0)
    }

    /// R1 F1: on each axis the graph fits the canvas on, the viewport keeps the whole graph on
    /// screen (no blank margin on one side while the other is cut); on an axis it does not fit,
    /// it is left where centring and the cursor put it. Whole cells.
    fn clamped(&self, viewport: Viewport) -> Viewport {
        let canvas = self.flow.canvas_size();
        let fit = |offset: f64, extent: f64, room: f64| {
            if extent <= room {
                offset.clamp(0.0, (room - extent).floor())
            } else {
                offset
            }
        };
        Viewport::new(
            fit(viewport.x, self.extent.0, canvas.width),
            fit(viewport.y, self.extent.1, canvas.height),
            viewport.zoom,
        )
    }

    /// D4: draws `area`, revealing first when one is pending; a change of `area`'s size (a
    /// resize, or the filter band taking a row, R1 L4) reveals the cursor.
    ///
    /// A canvas under 2x2 draws nothing (`rataflow` `ui/canvas.rs:42`), so a reveal measured
    /// against it would be wrong: it stays pending, as it does while the canvas holds no node.
    /// The canvas size is known only after a draw, so a reveal's first pass goes to a throwaway
    /// buffer.
    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if !drawable(area) {
            return;
        }
        let size = (area.width, area.height);
        if self.drawn != Some(size) {
            self.drawn = Some(size);
            self.reveal = self.reveal.max(Reveal::Cursor);
        }
        if self.reveal != Reveal::None && self.flow.nodes().next().is_some() {
            let reveal = core::mem::take(&mut self.reveal);
            let mut scratch = Buffer::empty(area);
            (&mut self.flow).render(area, &mut scratch);
            if reveal == Reveal::Reset {
                self.flow.viewport = self.centred();
            }
            if let Some(cursor) = self.cursor {
                self.flow.ensure_node_visible(&cursor.id());
            }
            self.flow.viewport = self.clamped(self.flow.viewport);
        }
        frame.render_widget(&mut self.flow, area);
    }

    /// The id of the node the flow has selected, for the tests.
    #[cfg(test)]
    pub(crate) fn selected(&self) -> Option<String> {
        self.flow.first_selected_node_id()
    }

    /// The canvas's pan and zoom, for the tests.
    #[cfg(test)]
    pub(crate) const fn viewport(&self) -> Viewport {
        self.flow.viewport
    }
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::ids;
    use htui_core::model::{CoverageState, ProjectId, RequirementState};
    use ratatui::buffer::{Buffer, Cell};
    use ratatui::layout::Rect;
    use ratatui::style::{Modifier, Style};

    use super::{GraphCanvas, card};
    use crate::requirements::RequirementsSnapshot;
    use crate::ui::Theme;
    use crate::ui::tabs::workspaces::requirements::graph::{self, GraphNode};
    use crate::ui::tabs::workspaces::requirements::tests::platform;
    use crate::ui::tabs::workspaces::requirements::tree::{Owner, glyph};

    const AGY: Owner = Owner::Project(ids::PROJECT_AGY);
    const HTUI: Owner = Owner::Project(ids::PROJECT_HTUI);

    const fn req(id: htui_core::model::RequirementId) -> GraphNode {
        GraphNode::Requirement(id)
    }

    /// The view's `label`: `@platform` for the scope row, else the project's slug.
    fn labeller(snapshot: &RequirementsSnapshot) -> impl Fn(ProjectId) -> String + use<> {
        let scope_row = snapshot.workspace.as_ref().map(|entry| entry.project_id);
        move |project| {
            if Some(project) == scope_row {
                "@platform".to_owned()
            } else if project == ids::PROJECT_AGY {
                "agy".to_owned()
            } else {
                "htui".to_owned()
            }
        }
    }

    /// `owner`'s whole graph synced into `canvas`, `cursor` selected.
    fn sync(
        canvas: &mut GraphCanvas,
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        cursor: Option<GraphNode>,
    ) {
        canvas.sync(
            &graph::project(snapshot, owner, ""),
            cursor,
            snapshot,
            &labeller(snapshot),
            &Theme::default(),
        );
    }

    /// A canvas opened on `owner`'s graph (a reset, then a sync), `cursor` selected.
    fn opened(
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        cursor: Option<GraphNode>,
    ) -> GraphCanvas {
        let mut canvas = GraphCanvas::default();
        canvas.reset();
        sync(&mut canvas, snapshot, owner, cursor);
        canvas
    }

    /// One frame of `canvas` at `width` x `height`, the pane the canvas itself.
    fn draw_at(canvas: &mut GraphCanvas, width: u16, height: u16) -> Buffer {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
            .expect("the test backend is constructible");
        term.draw(|frame| canvas.render(frame, frame.area()))
            .expect("the canvas draws");
        term.backend().buffer().clone()
    }

    /// Each row as a `String`, trailing blanks trimmed.
    fn rows(buf: &Buffer) -> Vec<String> {
        (buf.area.top()..buf.area.bottom())
            .map(|y| {
                let row: String = (buf.area.left()..buf.area.right())
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect();
                row.trim_end().to_owned()
            })
            .collect()
    }

    /// The cell `text` starts at, the first time it is drawn.
    fn find(buf: &Buffer, text: &str) -> Option<(u16, u16)> {
        rows(buf).iter().zip(0_u16..).find_map(|(row, y)| {
            let at = row.find(text)?;
            let x = u16::try_from(row[..at].chars().count()).expect("narrow");
            Some((x, y))
        })
    }

    /// Whether `cell` is drawn in `style`: its colour, and its modifiers.
    fn painted(cell: &Cell, style: Style) -> bool {
        style.fg.is_none_or(|fg| cell.fg == fg) && cell.modifier.contains(style.add_modifier)
    }

    /// `node`'s card on the terminal: left, top, right, bottom, the last two exclusive.
    fn card_rect(canvas: &GraphCanvas, node: GraphNode) -> (u16, u16, u16, u16) {
        let (left, top, right, bottom) = canvas
            .flow
            .node_terminal_rect(&node.id())
            .unwrap_or_else(|| panic!("{node:?} is on the canvas"));
        let cell = |at: i32| u16::try_from(at).unwrap_or_else(|_| panic!("{node:?} is off screen"));
        (cell(left), cell(top), cell(right), cell(bottom))
    }

    /// `node`'s card lies inside `buf` with its four rounded corners drawn.
    fn assert_whole(buf: &Buffer, canvas: &GraphCanvas, node: GraphNode) {
        let (left, top, right, bottom) = card_rect(canvas, node);
        assert!(
            right <= buf.area.right() && bottom <= buf.area.bottom(),
            "{node:?} is cut: {:#?}",
            rows(buf)
        );
        for (at, corner) in [
            ((left, top), "\u{256d}"),
            ((right - 1, top), "\u{256e}"),
            ((left, bottom - 1), "\u{2570}"),
            ((right - 1, bottom - 1), "\u{256f}"),
        ] {
            assert_eq!(
                buf[at].symbol(),
                corner,
                "{node:?} at {at:?}: {:#?}",
                rows(buf)
            );
        }
    }

    /// D2: a card says its glyph and key, then its body's first line; another owner's is titled
    /// by its label; an item card says its mark and key; a withdrawn row says so.
    #[tokio::test]
    async fn cards_say_glyph_key_and_first_line() {
        let (mut snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1)));
        let buf = draw_at(&mut canvas, 60, 20);
        let drawn = rows(&buf).join("\n");
        assert!(drawn.contains("\u{25d0} R-DRV-1 "), "{drawn}");
        assert!(drawn.contains("\u{25cb} R-DRV-1.2"), "{drawn}");
        let (title_x, title_y) = find(&buf, "@platform").expect("W-PLT-1's owner");
        let (key_x, key_y) = find(&buf, "W-PLT-1").expect("W-PLT-1");
        assert_eq!(key_y, title_y + 1, "the title is over the key: {drawn}");
        assert!(title_x <= key_x + 2, "{drawn}");
        let body = snapshot
            .requirement(ids::REQ_DRV_1)
            .and_then(|row| row.body.lines().next())
            .expect("R-DRV-1's body")
            .to_owned();
        let shown: String = body.chars().take(10).collect();
        let (_, body_y) = find(&buf, &shown).expect("R-DRV-1's first line");
        let (_, drv_y) = find(&buf, "\u{25d0} R-DRV-1 ").expect("R-DRV-1");
        assert_eq!(body_y, drv_y + 1, "{drawn}");

        sync(
            &mut canvas,
            &snapshot,
            AGY,
            Some(GraphNode::Item(ids::AGY_FIX_1)),
        );
        let drawn = rows(&draw_at(&mut canvas, 60, 20)).join("\n");
        assert!(drawn.contains(" FIX-1"), "{drawn}");

        for entry in &mut snapshot.projects {
            for row in &mut entry.requirements {
                if row.id == ids::REQ_DRV_1_2 {
                    row.state = RequirementState::Withdrawn;
                }
            }
        }
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1_2)));
        let drawn = rows(&draw_at(&mut canvas, 60, 20)).join("\n");
        assert!(drawn.contains("withdrawn R-DRV-1.2"), "{drawn}");
    }

    /// D3: htui's three components sit side by side on one row, no card over another.
    #[tokio::test]
    async fn the_three_htui_components_draw_side_by_side() {
        let (snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, HTUI, Some(req(ids::REQ_ENT_2)));
        let buf = draw_at(&mut canvas, 140, 24);
        let at = |key: &str| find(&buf, key).unwrap_or_else(|| panic!("{key}: {:#?}", rows(&buf)));
        let (ent_1, ent_2, sto_1) = (at("R-ENT-1"), at("R-ENT-2"), at("R-STO-1"));
        assert_eq!(ent_1.1, ent_2.1, "{:#?}", rows(&buf));
        assert_eq!(ent_2.1, sto_1.1, "{:#?}", rows(&buf));
        assert!(ent_1.0 < ent_2.0 && ent_2.0 < sto_1.0, "{:#?}", rows(&buf));
        let projection = graph::project(&snapshot, HTUI, "");
        let rects: Vec<_> = projection
            .nodes
            .iter()
            .map(|placed| {
                assert_whole(&buf, &canvas, placed.node);
                card_rect(&canvas, placed.node)
            })
            .collect();
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let apart = a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
    }

    /// D4: opened at zoom 1, in whole cells, the cursor and its neighbours drawn whole.
    #[tokio::test]
    async fn the_graph_opens_at_zoom_one_centred_on_the_cursor_and_its_neighbours() {
        let (snapshot, ..) = platform().await;
        let cursor = req(ids::REQ_DRV_1);
        let mut canvas = opened(&snapshot, AGY, Some(cursor));
        let buf = draw_at(&mut canvas, 60, 20);
        let viewport = canvas.viewport();
        assert!((viewport.zoom - 1.0).abs() < f64::EPSILON, "{viewport:?}");
        assert!(viewport.x.fract().abs() < f64::EPSILON, "{viewport:?}");
        assert!(viewport.y.fract().abs() < f64::EPSILON, "{viewport:?}");
        let projection = graph::project(&snapshot, AGY, "");
        let focus: Vec<GraphNode> = core::iter::once(cursor)
            .chain(projection.neighbours(cursor))
            .collect();
        assert_eq!(focus.len(), 4, "W-PLT-1, R-DRV-1.1 and R-DRV-1.2 around it");
        for node in &focus {
            assert_whole(&buf, &canvas, *node);
        }
        // Centred: the focus's bounds leave as much room left as right, to a cell.
        let left = focus.iter().map(|node| card_rect(&canvas, *node).0).min();
        let right = focus.iter().map(|node| card_rect(&canvas, *node).2).max();
        let (left, right) = (left.expect("focus"), right.expect("focus"));
        assert!(
            left.abs_diff(60 - right) <= 1,
            "{left}..{right}: {:#?}",
            rows(&buf)
        );
    }

    /// D4: a cursor walked far below the first frame is drawn whole on the next.
    #[tokio::test]
    async fn a_cursor_far_below_is_visible_after_a_walk() {
        let (snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_PLT_1)));
        draw_at(&mut canvas, 38, 16);
        let fix = GraphNode::Item(ids::AGY_FIX_1);
        sync(&mut canvas, &snapshot, AGY, Some(fix));
        let buf = draw_at(&mut canvas, 38, 16);
        assert_whole(&buf, &canvas, fix);
    }

    /// D4: a re-read with the cursor where it was leaves the viewport alone.
    #[tokio::test]
    async fn a_resync_with_the_same_cursor_keeps_the_viewport() {
        let (snapshot, ..) = platform().await;
        let cursor = Some(req(ids::REQ_DRV_1_1));
        let mut canvas = opened(&snapshot, AGY, cursor);
        draw_at(&mut canvas, 60, 20);
        let mut moved = canvas.viewport();
        moved.x -= 3.0;
        canvas.flow.viewport = moved;
        sync(&mut canvas, &snapshot, AGY, cursor);
        draw_at(&mut canvas, 60, 20);
        assert_eq!(canvas.viewport(), moved);
    }

    /// R1 F1: a graph that fits the canvas is drawn whole whatever the cursor, opened on it or
    /// walked onto it; one that does not fit still keeps the cursor's card whole.
    #[tokio::test]
    async fn a_graph_that_fits_is_drawn_whole_whatever_the_cursor() {
        let (snapshot, ..) = platform().await;
        let projection = graph::project(&snapshot, AGY, "");
        let mut walked = opened(&snapshot, AGY, projection.nodes.first().map(|p| p.node));
        draw_at(&mut walked, 58, 22);
        for cursor in projection.nodes.iter().map(|placed| placed.node) {
            let mut canvas = opened(&snapshot, AGY, Some(cursor));
            let buf = draw_at(&mut canvas, 58, 22);
            for placed in &projection.nodes {
                assert_whole(&buf, &canvas, placed.node);
            }
            sync(&mut walked, &snapshot, AGY, Some(cursor));
            let buf = draw_at(&mut walked, 58, 22);
            for placed in &projection.nodes {
                assert_whole(&buf, &walked, placed.node);
            }
        }
        for cursor in projection.nodes.iter().map(|placed| placed.node) {
            let mut canvas = opened(&snapshot, AGY, Some(cursor));
            let buf = draw_at(&mut canvas, 30, 12);
            assert_whole(&buf, &canvas, cursor);
        }
    }

    /// R1 L4: the filter band shrinking the canvas inside the same pane keeps the cursor's card
    /// whole (here flush with the canvas's foot before the band).
    #[tokio::test]
    async fn the_band_appearing_keeps_the_cursor_card_whole() {
        let (snapshot, ..) = platform().await;
        let fix = GraphNode::Item(ids::AGY_FIX_1);
        let mut canvas = opened(&snapshot, AGY, Some(fix));
        let buf = draw_at(&mut canvas, 58, 22);
        assert_eq!(card_rect(&canvas, fix).3, 22, "flush: {:#?}", rows(&buf));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(58, 22))
            .expect("the test backend is constructible");
        term.draw(|frame| {
            let band = Rect {
                y: 1,
                height: 21,
                ..frame.area()
            };
            canvas.render(frame, band);
        })
        .expect("the canvas draws");
        assert_whole(term.backend().buffer(), &canvas, fix);
    }

    /// D2: the cursor's node is the flow's selection, its border the cursor's.
    #[tokio::test]
    async fn the_cursor_node_is_drawn_selected() {
        let (snapshot, ..) = platform().await;
        let fix = GraphNode::Item(ids::AGY_FIX_1);
        let mut canvas = opened(&snapshot, AGY, Some(fix));
        let buf = draw_at(&mut canvas, 60, 20);
        assert_eq!(canvas.selected(), Some(format!("i:{}", ids::AGY_FIX_1)));
        let (left, top, ..) = card_rect(&canvas, fix);
        assert!(
            buf[(left, top)].modifier.contains(Modifier::REVERSED),
            "{:#?}",
            rows(&buf)
        );
        let (left, top, ..) = card_rect(&canvas, req(ids::REQ_DRV_1_1));
        assert!(!buf[(left, top)].modifier.contains(Modifier::REVERSED));
    }

    /// D2: another owner's card has a dim border; the owner's own a plain one.
    #[tokio::test]
    async fn another_owner_s_card_is_dim() {
        let (snapshot, ..) = platform().await;
        let theme = Theme::default();
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1)));
        let buf = draw_at(&mut canvas, 60, 20);
        let (left, top, ..) = card_rect(&canvas, req(ids::REQ_PLT_1));
        assert!(
            painted(&buf[(left, top)], theme.dim),
            "{:?}",
            buf[(left, top)]
        );
        let (left, top, ..) = card_rect(&canvas, req(ids::REQ_DRV_1));
        assert!(
            !painted(&buf[(left, top)], theme.dim),
            "{:?}",
            buf[(left, top)]
        );
        let projection = graph::project(&snapshot, AGY, "");
        let plt = projection.place(req(ids::REQ_PLT_1)).expect("W-PLT-1");
        let label = labeller(&snapshot);
        let card = card(plt, &snapshot, &label, &theme);
        assert_eq!(card.border, theme.dim);
        assert_eq!(card.title, "@platform");
    }

    /// D2: covered by is a dotted stroke, refines a solid one.
    #[tokio::test]
    async fn covered_by_is_dotted_and_refines_is_solid() {
        let (snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1_1)));
        let buf = draw_at(&mut canvas, 60, 24);
        let between = |upper: GraphNode, lower: GraphNode| -> Vec<String> {
            let (left, _, right, bottom) = card_rect(&canvas, upper);
            let (l2, top, r2, _) = card_rect(&canvas, lower);
            (bottom..top)
                .flat_map(|y| (left.min(l2)..right.max(r2)).map(move |x| (x, y)))
                .map(|at| buf[at].symbol().to_owned())
                .collect()
        };
        let dotted = between(req(ids::REQ_DRV_1_1), GraphNode::Item(ids::AGY_FIX_1));
        assert!(
            dotted.iter().any(|cell| cell == "\u{b7}"),
            "{:#?}",
            rows(&buf)
        );
        assert!(
            !dotted.iter().any(|cell| cell == "\u{2502}"),
            "{:#?}",
            rows(&buf)
        );
        let solid = between(req(ids::REQ_DRV_1), req(ids::REQ_DRV_1_2));
        assert!(
            solid.iter().any(|cell| cell == "\u{2502}"),
            "{:#?}",
            rows(&buf)
        );
        assert!(
            !solid.iter().any(|cell| cell == "\u{b7}"),
            "{:#?}",
            rows(&buf)
        );
    }

    /// D2: offline the coverage glyph is dim; online it is the coverage's own style.
    #[tokio::test]
    async fn offline_dims_the_glyph() {
        let (mut snapshot, ..) = platform().await;
        let theme = Theme::default();
        let glyph_cell = |snapshot: &RequirementsSnapshot| {
            let mut canvas = opened(snapshot, AGY, Some(req(ids::REQ_DRV_1)));
            let buf = draw_at(&mut canvas, 60, 20);
            let at = find(&buf, glyph(CoverageState::InProgress)).expect("R-DRV-1's glyph");
            buf[at].clone()
        };
        let online = glyph_cell(&snapshot);
        assert!(painted(&online, theme.warning), "{online:?}");
        snapshot.writable = false;
        let offline = glyph_cell(&snapshot);
        assert!(painted(&offline, theme.dim), "{offline:?}");
    }

    /// D4: a canvas too small to draw in keeps the reveal for the next frame.
    #[tokio::test]
    async fn a_reveal_waits_for_a_canvas_big_enough_to_hold_it() {
        let (snapshot, ..) = platform().await;
        let fix = GraphNode::Item(ids::AGY_FIX_1);
        let mut canvas = opened(&snapshot, AGY, Some(fix));
        draw_at(&mut canvas, 1, 1);
        let buf = draw_at(&mut canvas, 38, 16);
        assert_whole(&buf, &canvas, fix);
    }

    /// Two frames of one state are the same frame.
    #[tokio::test]
    async fn two_renders_of_the_same_state_are_identical() {
        let (snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, HTUI, Some(req(ids::REQ_STO_1)));
        assert_eq!(draw_at(&mut canvas, 80, 20), draw_at(&mut canvas, 80, 20));
    }

    /// An empty projection empties the canvas; nothing is drawn.
    #[tokio::test]
    async fn an_empty_projection_draws_nothing() {
        let (snapshot, ..) = platform().await;
        let mut canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1)));
        draw_at(&mut canvas, 60, 20);
        canvas.sync(
            &graph::project(&snapshot, AGY, "no requirement says this"),
            None,
            &snapshot,
            &labeller(&snapshot),
            &Theme::default(),
        );
        let buf = draw_at(&mut canvas, 60, 20);
        assert!(rows(&buf).iter().all(String::is_empty), "{:#?}", rows(&buf));
        assert_eq!(canvas.selected(), None);
    }

    /// D4: the canvas is a view; nothing on it moves, connects or deletes.
    #[tokio::test]
    async fn no_node_is_draggable_connectable_or_deletable() {
        let (snapshot, ..) = platform().await;
        let canvas = opened(&snapshot, AGY, Some(req(ids::REQ_DRV_1)));
        assert_eq!(canvas.flow.nodes().count(), 5);
        assert!(
            canvas
                .flow
                .nodes()
                .all(|node| !node.draggable && !node.connectable && !node.deletable)
        );
        assert_eq!(canvas.flow.edges().len(), 4);
        assert!(
            canvas
                .flow
                .edges()
                .iter()
                .all(|edge| !edge.deletable && !edge.selectable)
        );
        assert!(!canvas.flow.edges_reconnectable);
    }
}
