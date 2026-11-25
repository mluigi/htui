//! MOD-118 M2 D1, D3: one entry's requirements as a graph: nodes, links, whole-cell positions.
//!
//! Pure and rataflow-free, as the tree is: [`project`] rebuilds everything from the snapshot, the
//! owner and the filter. The nodes are the rows the unfolded tree shows (areas skipped), one per
//! requirement or item in first-seen order; the links are **refines** (parent → child) and
//! **covered by** (requirement → item). The layout is htui's own: ranks by longest path, a tidy
//! left-to-right placement in the tree's order, each connected component in its own band.

use std::collections::{HashMap, HashSet, VecDeque};

use htui_core::model::{ItemId, RequirementId};

use super::tree::{self, Fold, Owner, Row};
use crate::requirements::RequirementsSnapshot;
use crate::ui::kit::scroll::Step;

/// A card's width in cells.
pub(crate) const NODE_W: f64 = 22.0;

/// A card's height in cells: a border, two lines, a border.
pub(crate) const NODE_H: f64 = 4.0;

/// Between two cards side by side.
const H_GAP: f64 = 2.0;

/// Between two ranks (never 1: findings §5.4).
const V_GAP: f64 = 2.0;

/// Added between two components, beyond [`H_GAP`].
const COMPONENT_GAP: f64 = 4.0;

/// One slot across.
const X_STEP: f64 = NODE_W + H_GAP;

/// One rank down.
const Y_STEP: f64 = NODE_H + V_GAP;

/// A requirement node's id prefix.
const REQUIREMENT: &str = "r";

/// An item node's id prefix.
const ITEM: &str = "i";

/// One node of the graph: a requirement or a covering item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GraphNode {
    /// A requirement, the owner's or another owner's.
    Requirement(RequirementId),
    /// An item covering a requirement.
    Item(ItemId),
}

impl GraphNode {
    /// The rataflow node id: `r:<uuid>` or `i:<uuid>`.
    pub(crate) fn id(self) -> String {
        match self {
            Self::Requirement(id) => format!("{REQUIREMENT}:{id}"),
            Self::Item(id) => format!("{ITEM}:{id}"),
        }
    }

    /// The node an [`id`](Self::id) names; `None` for any other string (the tests read the
    /// flow's selection back through it).
    #[cfg(test)]
    pub(crate) fn parse(id: &str) -> Option<Self> {
        let (kind, rest) = id.split_once(':')?;
        match kind {
            REQUIREMENT => rest.parse().ok().map(Self::Requirement),
            ITEM => rest.parse().ok().map(Self::Item),
            _ => None,
        }
    }

    /// The node a tree row stands for: a `↑ from` row its parent, a `⇢` row its child, a `↳` row
    /// its item; `None` for an area header and for a draft row (a draft is no requirement yet,
    /// and the graph draws none).
    pub(crate) const fn of(row: Row) -> Option<Self> {
        match row {
            Row::Area(_) | Row::Draft(_) => None,
            Row::Requirement(id) | Row::From { parent: id, .. } | Row::Split { child: id, .. } => {
                Some(Self::Requirement(id))
            }
            Row::Covering { item, .. } => Some(Self::Item(item)),
        }
    }
}

/// Whose node it is, seen from the entry drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    /// The entry's own requirement, or an item.
    Own,
    /// Another owner's requirement of this workspace.
    Other(Owner),
    /// A parent of another workspace.
    Outside,
}

/// What a link says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkKind {
    /// The parent requirement → its child.
    Refines,
    /// The requirement → an item citing it.
    CoveredBy,
}

/// One node with its place.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    /// The node.
    pub(crate) node: GraphNode,
    /// The first tree row, in walk order, standing for it.
    pub(crate) row: Row,
    /// Whose it is.
    pub(crate) side: Side,
    /// Its top-left corner, in whole cells.
    pub(crate) at: (f64, f64),
}

/// One edge, always down the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Link {
    /// The upper end.
    pub(crate) from: GraphNode,
    /// The lower end.
    pub(crate) to: GraphNode,
    /// What it says.
    pub(crate) kind: LinkKind,
}

/// One entry's graph: its nodes in walk order (the tree's), its links, and its width.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Projection {
    /// The nodes in walk order.
    pub(crate) nodes: Vec<Placed>,
    /// The links, one per `(from, to)`, in walk order.
    pub(crate) links: Vec<Link>,
    /// The right edge of the rightmost card; `0.0` when there is none.
    pub(crate) width: f64,
}

impl Projection {
    /// `node`'s place, when it is drawn.
    pub(crate) fn place(&self, node: GraphNode) -> Option<&Placed> {
        self.nodes.iter().find(|placed| placed.node == node)
    }

    /// D4: the nodes one link away, either direction, in walk order.
    pub(crate) fn neighbours(&self, node: GraphNode) -> Vec<GraphNode> {
        self.nodes
            .iter()
            .map(|placed| placed.node)
            .filter(|other| {
                self.links.iter().any(|link| {
                    (link.from == node && link.to == *other)
                        || (link.to == node && link.from == *other)
                })
            })
            .collect()
    }

    /// D5: the node `row` stands for; an area's (or no row's) first requirement node of that area
    /// (or the first node). A row whose node is not drawn also falls back to the first node.
    pub(crate) fn node_for(
        &self,
        row: Option<Row>,
        snapshot: &RequirementsSnapshot,
    ) -> Option<GraphNode> {
        let first = || self.nodes.first().map(|placed| placed.node);
        match row {
            Some(Row::Area(area)) => self
                .nodes
                .iter()
                .find(|placed| match placed.node {
                    GraphNode::Requirement(id) => snapshot
                        .requirement(id)
                        .is_some_and(|row| row.area_id == area),
                    GraphNode::Item(_) => false,
                })
                .map(|placed| placed.node)
                .or_else(first),
            Some(row) => GraphNode::of(row)
                .filter(|node| self.place(*node).is_some())
                .or_else(first),
            None => first(),
        }
    }

    /// D6: one walk step from `from` (none, or a node not drawn: from the first node), clamped.
    pub(crate) fn step(&self, from: Option<GraphNode>, step: Step) -> Option<&Placed> {
        let last = self.nodes.len().checked_sub(1)?;
        let current = from
            .and_then(|from| self.nodes.iter().position(|placed| placed.node == from))
            .unwrap_or(0);
        self.nodes
            .get(current.saturating_add_signed(step.delta()).min(last))
    }
}

/// Whose `node` is, seen from `owner`'s entry.
pub(crate) fn side(snapshot: &RequirementsSnapshot, owner: Owner, node: GraphNode) -> Side {
    match node {
        GraphNode::Item(_) => Side::Own,
        GraphNode::Requirement(id) => match tree::owner_of(snapshot, id) {
            Some(held) if held == owner => Side::Own,
            Some(held) => Side::Other(held),
            None => Side::Outside,
        },
    }
}

/// The link a tree row draws, if any: a nested child's refines (when its parent is a node), a
/// `↑ from`'s, a `⇢`'s, a `↳`'s covered by.
fn link_of(
    snapshot: &RequirementsSnapshot,
    index: &HashMap<GraphNode, usize>,
    row: Row,
) -> Option<Link> {
    let refines = |from, to| Link {
        from: GraphNode::Requirement(from),
        to: GraphNode::Requirement(to),
        kind: LinkKind::Refines,
    };
    match row {
        Row::Area(_) | Row::Draft(_) => None,
        Row::Requirement(id) => snapshot
            .requirement(id)
            .and_then(|row| row.refines_id)
            .filter(|parent| index.contains_key(&GraphNode::Requirement(*parent)))
            .map(|parent| refines(parent, id)),
        Row::From { child, parent } => Some(refines(parent, child)),
        Row::Split { parent, child } => Some(refines(parent, child)),
        Row::Covering {
            requirement, item, ..
        } => Some(Link {
            from: GraphNode::Requirement(requirement),
            to: GraphNode::Item(item),
            kind: LinkKind::CoveredBy,
        }),
    }
}

/// The longest path to each node from one with no incoming edge (Kahn's order, ties by
/// first-seen order). A node on a cycle, which no valid snapshot holds, keeps the rank reached.
fn ranks(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let mut incoming = vec![0_usize; count];
    let mut out = vec![Vec::new(); count];
    for &(from, to) in edges {
        incoming[to] += 1;
        out[from].push(to);
    }
    let mut rank = vec![0_usize; count];
    let mut ready: VecDeque<usize> = (0..count).filter(|at| incoming[*at] == 0).collect();
    while let Some(from) = ready.pop_front() {
        for &to in &out[from] {
            rank[to] = rank[to].max(rank[from] + 1);
            incoming[to] -= 1;
            if incoming[to] == 0 {
                ready.push_back(to);
            }
        }
    }
    rank
}

/// Each node's connected component (union-find over every edge), numbered in walk order of
/// their first node.
fn components(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    fn find(parent: &mut [usize], mut at: usize) -> usize {
        while parent[at] != at {
            parent[at] = parent[parent[at]];
            at = parent[at];
        }
        at
    }
    let mut parent: Vec<usize> = (0..count).collect();
    for &(from, to) in edges {
        let (a, b) = (find(&mut parent, from), find(&mut parent, to));
        if a != b {
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut numbers = HashMap::new();
    (0..count)
        .map(|at| {
            let root = find(&mut parent, at);
            let next = numbers.len();
            *numbers.entry(root).or_insert(next)
        })
        .collect()
}

/// The depth-first placement over the spanning tree.
struct Placement<'a> {
    /// Each node's tree children, in walk order.
    children: &'a [Vec<usize>],
    /// Whether a node is placed (or being placed).
    visited: Vec<bool>,
    /// Each node's x.
    x: Vec<f64>,
    /// The next free slot.
    cursor: f64,
}

impl Placement<'_> {
    /// Places `at` and its unplaced tree children: a leaf takes the next slot, a parent sits at
    /// the floor of its first and last child's mean. Returns its x.
    fn place(&mut self, at: usize) -> f64 {
        self.visited[at] = true;
        let (mut first, mut last) = (None, None);
        for &child in &self.children[at] {
            if !self.visited[child] {
                let x = self.place(child);
                first.get_or_insert(x);
                last = Some(x);
            }
        }
        let x = match (first, last) {
            (Some(first), Some(last)) => ((first + last) / 2.0).floor(),
            _ => {
                let slot = self.cursor;
                self.cursor += X_STEP;
                slot
            }
        };
        self.x[at] = x;
        x
    }
}

/// D1, D3: `owner`'s graph under `filter`; empty when the snapshot has no entry for `owner`.
pub(crate) fn project(snapshot: &RequirementsSnapshot, owner: Owner, filter: &str) -> Projection {
    let rows = tree::rows(snapshot, owner, &Fold::default(), filter);
    let mut nodes: Vec<(GraphNode, Row)> = Vec::new();
    let mut index: HashMap<GraphNode, usize> = HashMap::new();
    for row in &rows {
        if let Some(node) = GraphNode::of(*row) {
            index.entry(node).or_insert_with(|| {
                nodes.push((node, *row));
                nodes.len() - 1
            });
        }
    }
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for row in &rows {
        if let Some(link) = link_of(snapshot, &index, *row)
            && seen.insert((link.from, link.to))
        {
            links.push(link);
        }
    }
    let edges: Vec<(usize, usize)> = links
        .iter()
        .map(|link| (index[&link.from], index[&link.to]))
        .collect();
    let count = nodes.len();
    let rank = ranks(count, &edges);
    let component = components(count, &edges);
    let mut tree_parent: Vec<Option<usize>> = vec![None; count];
    for &(from, to) in &edges {
        tree_parent[to].get_or_insert(from);
    }
    let mut children = vec![Vec::new(); count];
    for (at, parent) in tree_parent.iter().enumerate() {
        if let Some(parent) = parent {
            children[*parent].push(at);
        }
    }
    let mut placement = Placement {
        children: &children,
        visited: vec![false; count],
        x: vec![0.0; count],
        cursor: 0.0,
    };
    let bands = component.iter().max().map_or(0, |last| last + 1);
    for band in 0..bands {
        if band > 0 {
            placement.cursor += COMPONENT_GAP;
        }
        let members = (0..count).filter(|at| component[*at] == band);
        let roots: Vec<usize> = members
            .clone()
            .filter(|at| tree_parent[*at].is_none())
            .collect();
        for at in roots.into_iter().chain(members) {
            if !placement.visited[at] {
                placement.place(at);
            }
        }
    }
    let x = placement.x;
    let width = x
        .iter()
        .copied()
        .reduce(f64::max)
        .map_or(0.0, |right| right + NODE_W);
    let nodes = nodes
        .into_iter()
        .enumerate()
        .map(|(at, (node, row))| Placed {
            node,
            row,
            side: side(snapshot, owner, node),
            at: (x[at], rank[at] as f64 * Y_STEP),
        })
        .collect();
    Projection {
        nodes,
        links,
        width,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use htui_core::fixtures::ids;
    use htui_core::model::{CitationKind, ItemId, RequirementId};

    use super::{
        COMPONENT_GAP, GraphNode, Link, LinkKind, NODE_H, NODE_W, Projection, Side, Y_STEP,
        components, project,
    };
    use crate::requirements::RequirementsSnapshot;
    use crate::ui::kit::scroll::Step;
    use crate::ui::tabs::workspaces::requirements::tests::{draft_id, platform, with_drafts};
    use crate::ui::tabs::workspaces::requirements::tree::{Owner, Row};

    const AGY: Owner = Owner::Project(ids::PROJECT_AGY);
    const HTUI: Owner = Owner::Project(ids::PROJECT_HTUI);
    const OWNERS: [Owner; 3] = [Owner::Workspace, HTUI, AGY];

    const fn req(id: RequirementId) -> GraphNode {
        GraphNode::Requirement(id)
    }

    const fn item(id: ItemId) -> GraphNode {
        GraphNode::Item(id)
    }

    /// The nodes in walk order.
    fn nodes(graph: &Projection) -> Vec<GraphNode> {
        graph.nodes.iter().map(|placed| placed.node).collect()
    }

    /// `node`'s top-left corner.
    fn at(graph: &Projection, node: GraphNode) -> (f64, f64) {
        graph
            .place(node)
            .unwrap_or_else(|| panic!("{node:?} is not drawn: {graph:#?}"))
            .at
    }

    /// Each node's connected component, numbered as `project` bands them, from its links.
    fn components_of(graph: &Projection) -> Vec<usize> {
        let index: HashMap<GraphNode, usize> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(at, placed)| (placed.node, at))
            .collect();
        let edges: Vec<(usize, usize)> = graph
            .links
            .iter()
            .map(|link| (index[&link.from], index[&link.to]))
            .collect();
        components(graph.nodes.len(), &edges)
    }

    /// `R-DRV-1.1`'s `FIX-1` citation.
    fn fix_citation(snapshot: &RequirementsSnapshot) -> htui_core::model::CoverageRow {
        snapshot.coverage[&ids::REQ_DRV_1_1]
            .iter()
            .find(|row| row.item.id == ids::AGY_FIX_1)
            .expect("FIX-1 cites R-DRV-1.1")
            .clone()
    }

    /// D1: agy's graph is its requirements, `W-PLT-1` it comes from and `FIX-1` covering one.
    #[tokio::test]
    async fn the_agy_graph_holds_its_requirements_the_parent_it_comes_from_and_its_item() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, AGY, "");
        assert_eq!(
            nodes(&graph),
            [
                req(ids::REQ_DRV_1),
                req(ids::REQ_PLT_1),
                req(ids::REQ_DRV_1_1),
                item(ids::AGY_FIX_1),
                req(ids::REQ_DRV_1_2),
            ],
            "{graph:#?}"
        );
        let sides: Vec<Side> = graph.nodes.iter().map(|placed| placed.side).collect();
        assert_eq!(
            sides,
            [
                Side::Own,
                Side::Other(Owner::Workspace),
                Side::Own,
                Side::Own,
                Side::Own
            ]
        );
        let refines = |from, to| Link {
            from: req(from),
            to: req(to),
            kind: LinkKind::Refines,
        };
        assert_eq!(
            graph.links,
            [
                refines(ids::REQ_PLT_1, ids::REQ_DRV_1),
                refines(ids::REQ_DRV_1, ids::REQ_DRV_1_1),
                Link {
                    from: req(ids::REQ_DRV_1_1),
                    to: item(ids::AGY_FIX_1),
                    kind: LinkKind::CoveredBy,
                },
                refines(ids::REQ_DRV_1, ids::REQ_DRV_1_2),
            ]
        );
        assert_eq!(at(&graph, req(ids::REQ_PLT_1)).1, 0.0, "rank 0");
        assert_eq!(at(&graph, item(ids::AGY_FIX_1)).1, 3.0 * Y_STEP, "rank 3");
        assert_eq!(
            graph.place(req(ids::REQ_PLT_1)).map(|placed| placed.row),
            Some(Row::From {
                child: ids::REQ_DRV_1,
                parent: ids::REQ_PLT_1
            }),
            "the first row naming it"
        );
        assert!(components_of(&graph).iter().all(|band| *band == 0));
    }

    /// D1: the scope row's graph holds its split, one hop: not the child's own children.
    #[tokio::test]
    async fn the_workspace_graph_holds_its_split_one_hop() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, Owner::Workspace, "");
        assert_eq!(
            nodes(&graph),
            [
                req(ids::REQ_PLT_1),
                req(ids::REQ_DRV_1),
                req(ids::REQ_PLT_1_1)
            ],
            "{graph:#?}"
        );
        assert_eq!(
            graph.place(req(ids::REQ_DRV_1)).map(|placed| placed.side),
            Some(Side::Other(AGY))
        );
        assert!(graph.place(req(ids::REQ_DRV_1_1)).is_none());
        assert!(graph.place(item(ids::AGY_FIX_1)).is_none());
        assert!(
            graph
                .links
                .iter()
                .all(|link| link.from == req(ids::REQ_PLT_1) && link.kind == LinkKind::Refines),
            "{:#?}",
            graph.links
        );
        assert_eq!(graph.links.len(), 2);
    }

    /// D3: every arrow goes down the page, in every owner's graph.
    #[tokio::test]
    async fn every_link_points_down_the_page() {
        let (snapshot, ..) = platform().await;
        let mut seen = 0;
        for owner in OWNERS {
            let graph = project(&snapshot, owner, "");
            for link in &graph.links {
                assert!(
                    at(&graph, link.to).1 > at(&graph, link.from).1,
                    "{owner:?}: {link:?}"
                );
                seen += 1;
            }
        }
        assert!(seen > 0, "the demo has links");
    }

    /// D3: htui's three components sit side by side, each `COMPONENT_GAP` clear of the next, and
    /// no two cards overlap.
    #[tokio::test]
    async fn disconnected_components_sit_side_by_side() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, HTUI, "");
        let component = components_of(&graph);
        let in_band = |band: usize| {
            graph
                .nodes
                .iter()
                .zip(&component)
                .filter(move |(_, of)| **of == band)
                .map(|(placed, _)| placed)
        };
        let firsts: Vec<GraphNode> = (0..3)
            .filter_map(|band| in_band(band).next().map(|placed| placed.node))
            .collect();
        assert_eq!(
            firsts,
            [
                req(ids::REQ_ENT_1),
                req(ids::REQ_ENT_2),
                req(ids::REQ_STO_1)
            ],
            "{graph:#?}"
        );
        assert!(component.iter().all(|band| *band < 3));
        let range = |band: usize| {
            let xs = in_band(band).map(|placed| placed.at.0);
            (
                xs.clone().fold(f64::INFINITY, f64::min),
                xs.fold(f64::NEG_INFINITY, f64::max) + NODE_W,
            )
        };
        for band in 0..2 {
            assert!(
                range(band).1 + COMPONENT_GAP <= range(band + 1).0,
                "{band}: {:?} {:?}",
                range(band),
                range(band + 1)
            );
        }
        for (at, one) in graph.nodes.iter().enumerate() {
            for other in &graph.nodes[at + 1..] {
                let apart = (one.at.0 - other.at.0).abs() >= NODE_W
                    || (one.at.1 - other.at.1).abs() >= NODE_H;
                assert!(apart, "{one:?} overlaps {other:?}");
            }
        }
        assert_eq!(graph.width, range(2).1);
    }

    /// D3: `R-ENT-1` sits at the floor of its two items' mean; every coordinate is a whole cell.
    #[tokio::test]
    async fn a_parent_sits_centred_over_its_children_in_whole_cells() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, HTUI, "");
        let (first, second) = (
            at(&graph, item(ids::HTUI_ANA_1)),
            at(&graph, item(ids::HTUI_ANA_2)),
        );
        let parent = at(&graph, req(ids::REQ_ENT_1));
        assert!(first.0 < second.0, "{graph:#?}");
        assert_eq!(parent.0, ((first.0 + second.0) / 2.0).floor());
        assert_eq!(first.1, second.1);
        assert!(parent.1 < first.1);
        for owner in OWNERS {
            let graph = project(&snapshot, owner, "");
            for placed in &graph.nodes {
                assert_eq!(placed.at.0.fract(), 0.0, "{placed:?}");
                assert_eq!(placed.at.1.fract(), 0.0, "{placed:?}");
            }
            assert_eq!(graph.width.fract(), 0.0);
        }
    }

    /// OQ1: an item citing two requirements is one node with two links; two citation kinds under
    /// one requirement are one link. The second link does not move the item.
    #[tokio::test]
    async fn an_item_cited_twice_is_one_node_with_two_links() {
        let (mut snapshot, ..) = platform().await;
        let citation = fix_citation(&snapshot);
        let mut again = citation.clone();
        again.kind = if citation.kind == CitationKind::Addresses {
            CitationKind::Amends
        } else {
            CitationKind::Addresses
        };
        snapshot
            .coverage
            .entry(ids::REQ_DRV_1_1)
            .or_default()
            .push(again);
        snapshot
            .coverage
            .entry(ids::REQ_DRV_1_2)
            .or_default()
            .push(citation.clone());
        let graph = project(&snapshot, AGY, "");
        let fix = item(ids::AGY_FIX_1);
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|placed| placed.node == fix)
                .count(),
            1
        );
        let into: Vec<Link> = graph
            .links
            .iter()
            .filter(|link| link.to == fix)
            .copied()
            .collect();
        assert_eq!(
            into,
            [
                Link {
                    from: req(ids::REQ_DRV_1_1),
                    to: fix,
                    kind: LinkKind::CoveredBy
                },
                Link {
                    from: req(ids::REQ_DRV_1_2),
                    to: fix,
                    kind: LinkKind::CoveredBy
                },
            ]
        );
        assert_eq!(
            graph.place(fix).map(|placed| placed.row),
            Some(Row::Covering {
                requirement: ids::REQ_DRV_1_1,
                item: ids::AGY_FIX_1,
                kind: citation.kind
            })
        );
        assert_eq!(at(&graph, fix).0, at(&graph, req(ids::REQ_DRV_1_1)).0);
    }

    /// D10: the filter keeps the tree's rows; `project` takes no fold.
    #[tokio::test]
    async fn the_filter_keeps_the_tree_s_rows_and_folds_do_not_count() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, AGY, "halt request");
        assert_eq!(
            nodes(&graph),
            [
                req(ids::REQ_DRV_1),
                req(ids::REQ_PLT_1),
                req(ids::REQ_DRV_1_1),
                item(ids::AGY_FIX_1),
            ],
            "{graph:#?}"
        );
        assert!(
            project(&snapshot, AGY, "nothing matches this")
                .nodes
                .is_empty()
        );
    }

    /// D1: a parent no entry of this workspace holds is `Outside`.
    #[tokio::test]
    async fn an_outside_parent_is_its_own_side() {
        let (mut snapshot, ..) = platform().await;
        let workspace = snapshot.workspace.as_mut().expect("Platform's scope row");
        let at = workspace
            .requirements
            .iter()
            .position(|row| row.id == ids::REQ_PLT_1)
            .expect("W-PLT-1");
        let parent = workspace.requirements.remove(at);
        snapshot.outside.push(parent);
        let graph = project(&snapshot, AGY, "");
        assert_eq!(
            graph.place(req(ids::REQ_PLT_1)).map(|placed| placed.side),
            Some(Side::Outside),
            "{graph:#?}"
        );
        assert_eq!(
            graph.place(req(ids::REQ_DRV_1)).map(|placed| placed.side),
            Some(Side::Own)
        );
    }

    /// A node's id parses back to it; nothing else parses.
    #[tokio::test]
    async fn node_ids_parse_back() {
        let (snapshot, ..) = platform().await;
        for owner in OWNERS {
            for placed in &project(&snapshot, owner, "").nodes {
                let id = placed.node.id();
                assert_eq!(GraphNode::parse(&id), Some(placed.node), "{id}");
                let prefix = match placed.node {
                    GraphNode::Requirement(_) => "r:",
                    GraphNode::Item(_) => "i:",
                };
                assert!(id.starts_with(prefix), "{id}");
            }
        }
        let uuid = ids::REQ_DRV_1.to_string();
        for bad in ["", "r", "r:", "r:nope", &format!("x:{uuid}"), &uuid] {
            assert_eq!(GraphNode::parse(bad), None, "{bad}");
        }
    }

    /// D5: a row maps to its node, an area to its first requirement node, no row to the first.
    #[tokio::test]
    async fn node_for_maps_rows_and_areas() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, AGY, "");
        let kind = fix_citation(&snapshot).kind;
        let cases = [
            (Some(Row::Area(ids::AREA_DRV)), req(ids::REQ_DRV_1)),
            (Some(Row::Area(ids::AREA_ENT)), req(ids::REQ_DRV_1)),
            (
                Some(Row::From {
                    child: ids::REQ_DRV_1,
                    parent: ids::REQ_PLT_1,
                }),
                req(ids::REQ_PLT_1),
            ),
            (
                Some(Row::Covering {
                    requirement: ids::REQ_DRV_1_1,
                    item: ids::AGY_FIX_1,
                    kind,
                }),
                item(ids::AGY_FIX_1),
            ),
            (
                Some(Row::Requirement(ids::REQ_DRV_1_2)),
                req(ids::REQ_DRV_1_2),
            ),
            (Some(Row::Requirement(ids::REQ_ENT_1)), req(ids::REQ_DRV_1)),
            (None, req(ids::REQ_DRV_1)),
        ];
        for (row, node) in cases {
            assert_eq!(graph.node_for(row, &snapshot), Some(node), "{row:?}");
        }
        let workspace = project(&snapshot, Owner::Workspace, "");
        let split = Row::Split {
            parent: ids::REQ_PLT_1,
            child: ids::REQ_DRV_1,
        };
        assert_eq!(
            workspace.node_for(Some(split), &snapshot),
            Some(req(ids::REQ_DRV_1))
        );
        assert_eq!(GraphNode::of(Row::Area(ids::AREA_DRV)), None);
        assert_eq!(Projection::default().node_for(None, &snapshot), None);
    }

    /// D6: `j`/`k`/`g`/`G` walk the nodes in the tree's order, clamped at both ends.
    #[tokio::test]
    async fn step_walks_the_nodes_in_tree_order_and_clamps() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, AGY, "");
        let step = |from: Option<GraphNode>, step| graph.step(from, step).map(|placed| placed.node);
        let first = Some(req(ids::REQ_DRV_1));
        let last = Some(req(ids::REQ_DRV_1_2));
        assert_eq!(step(first, Step::Down), Some(req(ids::REQ_PLT_1)));
        assert_eq!(
            step(Some(req(ids::REQ_PLT_1)), Step::Down),
            Some(req(ids::REQ_DRV_1_1))
        );
        assert_eq!(
            step(Some(item(ids::AGY_FIX_1)), Step::Up),
            Some(req(ids::REQ_DRV_1_1))
        );
        assert_eq!(step(first, Step::Up), first, "clamped at the top");
        assert_eq!(step(last, Step::Down), last, "clamped at the bottom");
        assert_eq!(step(last, Step::Top), first);
        assert_eq!(step(first, Step::Bottom), last);
        assert_eq!(step(None, Step::Down), Some(req(ids::REQ_PLT_1)));
        assert_eq!(
            graph
                .step(Some(req(ids::REQ_PLT_1)), Step::Down)
                .map(|placed| placed.row),
            Some(Row::Requirement(ids::REQ_DRV_1_1))
        );
        assert!(Projection::default().step(None, Step::Down).is_none());
    }

    /// D4: the nodes one link away, either direction, in walk order.
    #[tokio::test]
    async fn neighbours_go_both_ways_in_walk_order() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, AGY, "");
        assert_eq!(
            graph.neighbours(req(ids::REQ_DRV_1)),
            [
                req(ids::REQ_PLT_1),
                req(ids::REQ_DRV_1_1),
                req(ids::REQ_DRV_1_2)
            ]
        );
        assert_eq!(
            graph.neighbours(req(ids::REQ_DRV_1_1)),
            [req(ids::REQ_DRV_1), item(ids::AGY_FIX_1)]
        );
        assert_eq!(
            graph.neighbours(item(ids::AGY_FIX_1)),
            [req(ids::REQ_DRV_1_1)]
        );
    }

    /// An owner the snapshot holds no entry for draws nothing.
    #[tokio::test]
    async fn an_entry_the_snapshot_lacks_projects_nothing() {
        let (snapshot, ..) = platform().await;
        let graph = project(&snapshot, Owner::Project(ids::PROJECT_VULKAN), "");
        assert_eq!(graph, Projection::default());
        assert_eq!(graph.width, 0.0);
    }

    /// MOD-118 M4 D13: a draft is no requirement yet, so its row stands for no node: the graph of
    /// a snapshot holding drafts is the graph of one without, and a cursor left on a draft row
    /// (the tree's) falls back to the first node, as an area's with nothing in it does.
    #[tokio::test]
    async fn a_draft_row_stands_for_no_node() {
        let (plain, ..) = platform().await;
        let drafted = with_drafts(plain.clone());
        assert_eq!(GraphNode::of(Row::Draft(draft_id(7))), None);
        for owner in OWNERS {
            let graph = project(&drafted, owner, "");
            assert_eq!(graph, project(&plain, owner, ""), "{owner:?}");
            assert_eq!(
                graph.node_for(Some(Row::Draft(draft_id(7))), &drafted),
                graph.nodes.first().map(|placed| placed.node),
                "{owner:?}"
            );
        }
    }

    /// The projection is a function of its inputs.
    #[tokio::test]
    async fn the_projection_is_the_same_twice() {
        let (snapshot, ..) = platform().await;
        for owner in OWNERS {
            assert_eq!(
                project(&snapshot, owner, ""),
                project(&snapshot, owner, ""),
                "{owner:?}"
            );
        }
    }
}
