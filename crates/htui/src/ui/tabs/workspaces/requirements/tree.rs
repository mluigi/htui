//! The requirements sub-tab's tree (MOD-118 M1 D8), grown from the Requirements tab's: one
//! owner's areas, each area's top-level requirements in list order, and under each requirement
//! where it comes from, what it is split into, who covers it, then its nested children.
//!
//! Pure, as the old tree is: [`rows`] and [`lines`] rebuild everything from the snapshot, the
//! owner, the folds and the filter every time they are needed, so no reply, fold or keystroke can
//! leave a stale index behind. The cursor is a [`Row`] (ids), never an index.
//!
//! The owner is the Workspaces list's entry: the workspace's scope row (`W-` requirements), or one
//! of its projects. A requirement is top-level in its owner when it refines nothing, or refines a
//! requirement another owner holds (a cross-owner split, MOD-149): then a `↑ from` row names the
//! parent. A scope-row requirement lists the member requirements refining it under `split into`,
//! one `⇢` row each. Every live citation is a `↳` row. Nested children (same owner) follow with
//! `├─ `/`└─ ` connectors and `│  ` continuations, at any depth.
//!
//! MOD-118 M4 D13: above its first area each owner's tree draws a dim `proposed by agents` note
//! and one `✎` row per pending requirement draft touching the owner (its project, or the project
//! of any of its parts), which `Enter` reviews. A draft row is never folded and never filtered
//! away.

use std::collections::{BTreeSet, HashSet};

use htui_core::model::{
    CitationKind, CoverageRow, CoverageState, DraftId, ItemId, Priority, ProjectId, Requirement,
    RequirementArea, RequirementAreaId, RequirementDraftOp, RequirementId, RequirementState,
    StoredRequirementDraft,
};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::requirements::{ProjectRequirements, RequirementsSnapshot, matches_filter};
use crate::ui::Theme;
use crate::ui::cells::{self, cell_width};
use crate::ui::kit::list::{self, RowKind};
use crate::ui::kit::status;

/// How far a top-level requirement is indented under its area header.
const TOP_INDENT: &str = "  ";

/// A nested child that has a sibling after it.
const TEE: &str = "\u{251c}\u{2500} ";

/// The last nested child.
const ELBOW: &str = "\u{2514}\u{2500} ";

/// Under a child that has a sibling after it.
const PIPE: &str = "\u{2502}  ";

/// Under the last child.
const BLANK: &str = "   ";

/// Drawn in place of the coverage glyph on a withdrawn requirement.
const WITHDRAWN: &str = "withdrawn";

/// The note over a scope-row requirement's `⇢` rows.
pub(crate) const SPLIT_INTO: &str = "split into";

/// The note under a requirement nothing covers, splits or nests under.
pub(crate) const NOBODY_COVERS: &str = "nobody covers it yet";

/// R1 F2 (R-ENT-15): the tail of a `↳` row whose citation names an older version than the
/// requirement's: the requirement changed since the item cited it.
pub(crate) const SUSPECT: &str = "! suspect";

/// Beside a `↑ from` parent that no entry of this workspace holds.
pub(crate) const ANOTHER_WORKSPACE: &str = "(another workspace)";

/// What the legend line says (D7).
pub(crate) const LEGEND: &str = "\u{25cf} covered \u{b7} \u{25d0} in progress \u{b7} \u{25cb} open";

/// D4: the legend's second sentence when the coverage is the mirror's.
pub(crate) const OFFLINE_COVERAGE: &str =
    "offline: coverage from this box's mirror, which may miss other projects' splits";

/// A cursor's kinds (D10).
const AREA: &str = "area";
/// A requirement row's cursor.
const REQUIREMENT: &str = "req";
/// A `↑ from` row's cursor.
const FROM: &str = "from";
/// A `⇢` row's cursor.
const SPLIT: &str = "split";
/// A `↳` row's cursor.
const ITEM: &str = "item";
/// A draft row's cursor (MOD-118 M4 D13).
const DRAFT: &str = "draft";

/// The note over an owner's draft rows (MOD-118 M4 D13).
pub(crate) const PROPOSED_BY_AGENTS: &str = "proposed by agents";

/// Which row of the tree the cursor is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Row {
    /// An area header: `n` mints top-level in it, `Enter` folds it.
    Area(RequirementAreaId),
    /// A requirement: the detail shows it, `n` nests under it, `e` amends and `W` withdraws it.
    Requirement(RequirementId),
    /// `↑ from`: `child` refines `parent`, another owner's.
    From {
        /// The row it hangs under.
        child: RequirementId,
        /// The requirement it refines.
        parent: RequirementId,
    },
    /// `⇢`: `child`, a member's requirement, refines `parent`, the scope row's.
    Split {
        /// The row it hangs under.
        parent: RequirementId,
        /// The member's requirement.
        child: RequirementId,
    },
    /// `↳`: `item` cites `requirement` as `kind`.
    Covering {
        /// The row it hangs under.
        requirement: RequirementId,
        /// The citing item.
        item: ItemId,
        /// How it cites.
        kind: CitationKind,
    },
    /// `✎`: a pending requirement draft touching the owner, which `Enter` reviews (MOD-118 M4
    /// D13).
    Draft(DraftId),
}

impl Row {
    /// The requirement the row hangs under (itself for a requirement row): what a write key on
    /// it acts on. `None` for an area header and for a draft row, which is no requirement's.
    pub(crate) const fn anchor(self) -> Option<RequirementId> {
        match self {
            Self::Area(_) | Self::Draft(_) => None,
            Self::Requirement(id)
            | Self::From { child: id, .. }
            | Self::Split { parent: id, .. }
            | Self::Covering {
                requirement: id, ..
            } => Some(id),
        }
    }

    /// The [`TabLoc`](crate::ui::shell::TabLoc) cursor's row part (D10): `area:<id>`,
    /// `req:<id>:<key>` (the key names a miss, as a reveal's does), `from:<id>:<parent>`,
    /// `split:<id>:<child>`, `item:<id>:<item>:<kind>` or `draft:<id>:<number>`.
    pub(crate) fn cursor(&self, snapshot: Option<&RequirementsSnapshot>) -> String {
        match *self {
            Self::Area(id) => format!("{AREA}:{id}"),
            Self::Requirement(id) => {
                let key = snapshot
                    .and_then(|snapshot| snapshot.requirement(id))
                    .map_or("", |row| row.key.as_str());
                format!("{REQUIREMENT}:{id}:{key}")
            }
            Self::From { child, parent } => format!("{FROM}:{child}:{parent}"),
            Self::Split { parent, child } => format!("{SPLIT}:{parent}:{child}"),
            Self::Covering {
                requirement,
                item,
                kind,
            } => format!("{ITEM}:{requirement}:{item}:{}", kind.as_str()),
            Self::Draft(id) => {
                let number = snapshot
                    .and_then(|snapshot| snapshot.drafts.iter().find(|draft| draft.id == id))
                    .map(|draft| draft.number.to_string())
                    .unwrap_or_default();
                format!("{DRAFT}:{id}:{number}")
            }
        }
    }

    /// The row a [`cursor`](Self::cursor) names, with a requirement row's key (empty for any
    /// other); `None` for any other string.
    pub(crate) fn parse(cursor: &str) -> Option<(Self, String)> {
        let mut parts = cursor.split(':');
        let kind = parts.next()?;
        let first = parts.next()?;
        let row = match kind {
            AREA => Self::Area(first.parse().ok()?),
            REQUIREMENT => {
                let id = first.parse().ok()?;
                let key = parts.next().unwrap_or_default().to_owned();
                return parts
                    .next()
                    .is_none()
                    .then_some((Self::Requirement(id), key));
            }
            FROM => Self::From {
                child: first.parse().ok()?,
                parent: parts.next()?.parse().ok()?,
            },
            SPLIT => Self::Split {
                parent: first.parse().ok()?,
                child: parts.next()?.parse().ok()?,
            },
            ITEM => Self::Covering {
                requirement: first.parse().ok()?,
                item: parts.next()?.parse().ok()?,
                kind: parts.next()?.parse().ok()?,
            },
            // The number after the id only names a miss; the id alone is the row.
            DRAFT => {
                let row = Self::Draft(first.parse().ok()?);
                let _ = parts.next();
                row
            }
            _ => return None,
        };
        parts.next().is_none().then_some((row, String::new()))
    }
}

/// Whose requirements the tree shows: the Workspaces list's entry (D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The workspace's scope row (`W-` requirements): a `Workspace` or `Overview` entry.
    Workspace,
    /// One of its projects.
    Project(ProjectId),
}

/// What is folded: areas, and requirements with children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Fold {
    /// Folded areas.
    areas: BTreeSet<RequirementAreaId>,
    /// Folded requirements.
    requirements: BTreeSet<RequirementId>,
}

impl Fold {
    /// Whether `area` is folded.
    pub(crate) fn area(&self, area: RequirementAreaId) -> bool {
        self.areas.contains(&area)
    }

    /// Whether `requirement` is folded.
    pub(crate) fn requirement(&self, requirement: RequirementId) -> bool {
        self.requirements.contains(&requirement)
    }

    /// Folds `area`, or unfolds it.
    pub(crate) fn toggle_area(&mut self, area: RequirementAreaId) {
        if !self.areas.remove(&area) {
            self.areas.insert(area);
        }
    }

    /// Folds `requirement`, or unfolds it.
    pub(crate) fn toggle_requirement(&mut self, requirement: RequirementId) {
        if !self.requirements.remove(&requirement) {
            self.requirements.insert(requirement);
        }
    }

    /// Unfolds `area`.
    pub(crate) fn open_area(&mut self, area: RequirementAreaId) {
        self.areas.remove(&area);
    }

    /// Unfolds `requirement`.
    pub(crate) fn open_requirement(&mut self, requirement: RequirementId) {
        self.requirements.remove(&requirement);
    }

    /// Whether nothing is folded.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.areas.is_empty() && self.requirements.is_empty()
    }
}

/// The coverage glyph (D7): `●` covered, `◐` in progress, `○` open.
pub(crate) const fn glyph(state: CoverageState) -> &'static str {
    match state {
        CoverageState::Covered => "\u{25cf}",
        CoverageState::InProgress => "\u{25d0}",
        CoverageState::Open => "\u{25cb}",
    }
}

/// The glyph's style: the coverage's own, dim when the coverage is the mirror's (D4).
pub(crate) fn glyph_style(state: CoverageState, offline: bool, theme: &Theme) -> Style {
    if offline {
        return theme.dim;
    }
    match state {
        CoverageState::Covered => theme.added,
        CoverageState::InProgress => theme.warning,
        CoverageState::Open => theme.base,
    }
}

/// The owner's entry in `snapshot`.
pub(crate) fn entry(snapshot: &RequirementsSnapshot, owner: Owner) -> Option<&ProjectRequirements> {
    match owner {
        Owner::Workspace => snapshot.workspace.as_ref(),
        Owner::Project(id) => snapshot.project(id),
    }
}

/// The owner holding requirement `id`, or `None` when no entry holds it.
pub(crate) fn owner_of(snapshot: &RequirementsSnapshot, id: RequirementId) -> Option<Owner> {
    snapshot
        .owner_of(id)
        .map(|project| project.map_or(Owner::Workspace, Owner::Project))
}

/// One area of any entry, the scope row's too.
pub(crate) fn area(
    snapshot: &RequirementsSnapshot,
    id: RequirementAreaId,
) -> Option<&RequirementArea> {
    snapshot
        .workspace
        .iter()
        .chain(&snapshot.projects)
        .flat_map(|entry| entry.areas.iter())
        .find(|row| row.id == id)
}

/// The coverage of `id` as the snapshot derived it; `Open` when it holds none.
pub(crate) fn state_of(snapshot: &RequirementsSnapshot, id: RequirementId) -> CoverageState {
    snapshot
        .states
        .get(&id)
        .copied()
        .unwrap_or(CoverageState::Open)
}

/// `entry`'s rows nested under `id` (its own owner's children), in list order.
fn children<'a>(
    entry: &'a ProjectRequirements,
    id: RequirementId,
) -> impl Iterator<Item = &'a Requirement> + 'a {
    entry
        .requirements
        .iter()
        .filter(move |row| row.refines_id == Some(id))
}

/// Whether `entry` holds `id`.
fn holds(entry: &ProjectRequirements, id: RequirementId) -> bool {
    entry.requirements.iter().any(|row| row.id == id)
}

/// Whether `row` is top-level in `entry`: it refines nothing `entry` holds.
fn top_level(entry: &ProjectRequirements, row: &Requirement) -> bool {
    row.refines_id.is_none_or(|parent| !holds(entry, parent))
}

/// The requirements a non-empty `filter` keeps: every match and its ancestors in the same owner,
/// so the tree stays connected. `None` for an empty filter: everything.
fn kept(entry: &ProjectRequirements, filter: &str) -> Option<HashSet<RequirementId>> {
    if filter.trim().is_empty() {
        return None;
    }
    let mut keep = HashSet::new();
    for row in entry
        .requirements
        .iter()
        .filter(|row| matches_filter(row, filter))
    {
        let mut at = Some(row);
        while let Some(row) = at {
            if !keep.insert(row.id) {
                break;
            }
            at = row
                .refines_id
                .and_then(|parent| entry.requirements.iter().find(|row| row.id == parent));
        }
    }
    Some(keep)
}

/// What one drawn row is.
#[derive(Debug)]
enum What<'a> {
    /// An area header with its requirement count.
    Area {
        /// The area.
        area: &'a RequirementArea,
        /// Whether it is folded.
        folded: bool,
        /// How many of its requirements the filter keeps, folded ones included.
        count: usize,
    },
    /// A requirement; `folded` is `Some` when it has children.
    Requirement {
        /// The requirement.
        row: &'a Requirement,
        /// Whether its children are folded, when it has any.
        folded: Option<bool>,
    },
    /// `↑ from`.
    From {
        /// The parent.
        parent: &'a Requirement,
        /// Whether no entry of this workspace holds it.
        outside: bool,
    },
    /// The `split into` note.
    SplitInto,
    /// A `⇢` row.
    Split(&'a Requirement),
    /// A `↳` row.
    Covering(&'a CoverageRow),
    /// The `nobody covers it yet` note.
    Nobody,
    /// The `proposed by agents` note over an owner's draft rows.
    Proposed,
    /// A `✎` row.
    Draft(&'a StoredRequirementDraft),
}

/// One drawn row: its cursor row (`None` for a note), its indent and connector, and what it is.
#[derive(Debug)]
struct Node<'a> {
    /// The cursor row; `None` for a note.
    row: Option<Row>,
    /// The connectors and indent before it.
    prefix: String,
    /// What it says.
    what: What<'a>,
}

/// The walk over one owner's entry.
struct Walk<'a, 'f> {
    /// The read.
    snapshot: &'a RequirementsSnapshot,
    /// The owner's entry.
    entry: &'a ProjectRequirements,
    /// The folds.
    fold: &'f Fold,
    /// What the filter keeps; `None` keeps everything.
    keep: Option<HashSet<RequirementId>>,
    /// The rows so far.
    out: Vec<Node<'a>>,
}

impl<'a> Walk<'a, '_> {
    /// Whether the filter keeps `row`.
    fn keeps(&self, row: &Requirement) -> bool {
        self.keep.as_ref().is_none_or(|keep| keep.contains(&row.id))
    }

    /// How many requirements of `area` the filter keeps.
    fn count(&self, area: RequirementAreaId) -> usize {
        self.entry
            .in_area(area)
            .filter(|row| self.keeps(row))
            .count()
    }

    /// MOD-118 M4 D13: the `proposed by agents` note and a row per pending draft touching the
    /// owner, in number order; nothing when none does. Neither folded nor filtered.
    fn drafts(&mut self) {
        let project = self.entry.project_id;
        let touching: Vec<&'a StoredRequirementDraft> = self
            .snapshot
            .drafts
            .iter()
            .filter(|draft| {
                draft.project_id == project
                    || draft.parts.iter().any(|part| part.project_id == project)
            })
            .collect();
        if touching.is_empty() {
            return;
        }
        self.out.push(Node {
            row: None,
            prefix: String::new(),
            what: What::Proposed,
        });
        for draft in touching {
            self.out.push(Node {
                row: Some(Row::Draft(draft.id)),
                prefix: TOP_INDENT.to_owned(),
                what: What::Draft(draft),
            });
        }
    }

    /// The draft rows, then every area, then under an unfolded one its top-level requirements.
    fn areas(&mut self) {
        self.drafts();
        let entry = self.entry;
        for area in &entry.areas {
            let tops: Vec<&'a Requirement> = entry
                .in_area(area.id)
                .filter(|row| top_level(entry, row) && self.keeps(row))
                .collect();
            if self.keep.is_some() && tops.is_empty() {
                continue;
            }
            let folded = self.fold.area(area.id);
            self.out.push(Node {
                row: Some(Row::Area(area.id)),
                prefix: String::new(),
                what: What::Area {
                    area,
                    folded,
                    count: self.count(area.id),
                },
            });
            if folded {
                continue;
            }
            for row in tops {
                self.requirement(row, TOP_INDENT, None);
            }
        }
    }

    /// `row` with its links and, unless it is folded, its children. `connector` is `None` for a
    /// top-level row, else whether it is its parent's last child.
    fn requirement(&mut self, row: &'a Requirement, base: &str, connector: Option<bool>) {
        let (snapshot, entry) = (self.snapshot, self.entry);
        let all: Vec<&'a Requirement> = children(entry, row.id).collect();
        let kids: Vec<&'a Requirement> =
            all.iter().copied().filter(|kid| self.keeps(kid)).collect();
        let folded = !all.is_empty() && self.fold.requirement(row.id);
        let lead = match connector {
            None => "",
            Some(true) => ELBOW,
            Some(false) => TEE,
        };
        self.out.push(Node {
            row: Some(Row::Requirement(row.id)),
            prefix: format!("{base}{lead}"),
            what: What::Requirement {
                row,
                folded: (!all.is_empty()).then_some(folded),
            },
        });
        let under = format!(
            "{base}{}",
            match connector {
                None => "",
                Some(true) => BLANK,
                Some(false) => PIPE,
            }
        );
        if folded {
            return;
        }
        if let Some(parent) = row.refines_id.filter(|parent| !holds(entry, *parent))
            && let Some(found) = snapshot.requirement(parent)
        {
            let outside = snapshot.outside.iter().any(|row| row.id == parent);
            self.out.push(Node {
                row: Some(Row::From {
                    child: row.id,
                    parent,
                }),
                prefix: under.clone(),
                what: What::From {
                    parent: found,
                    outside,
                },
            });
        }
        let splits: Vec<&'a Requirement> = snapshot
            .refinements(row.id)
            .filter(|child| child.project_id != entry.project_id)
            .collect();
        if !splits.is_empty() {
            self.out.push(Node {
                row: None,
                prefix: under.clone(),
                what: What::SplitInto,
            });
            for child in &splits {
                self.out.push(Node {
                    row: Some(Row::Split {
                        parent: row.id,
                        child: child.id,
                    }),
                    prefix: under.clone(),
                    what: What::Split(child),
                });
            }
        }
        let citations = snapshot
            .coverage
            .get(&row.id)
            .map_or(&[][..], Vec::as_slice);
        for citation in citations {
            self.out.push(Node {
                row: Some(Row::Covering {
                    requirement: row.id,
                    item: citation.item.id,
                    kind: citation.kind,
                }),
                prefix: under.clone(),
                what: What::Covering(citation),
            });
        }
        if citations.is_empty() && splits.is_empty() && all.is_empty() {
            self.out.push(Node {
                row: None,
                prefix: under.clone(),
                what: What::Nobody,
            });
        }
        let last = kids.len().saturating_sub(1);
        for (at, kid) in kids.into_iter().enumerate() {
            self.requirement(kid, &under, Some(at == last));
        }
    }
}

/// The walk's rows for `owner`, or none when the snapshot has no entry for it.
fn walk<'a>(
    snapshot: &'a RequirementsSnapshot,
    owner: Owner,
    fold: &Fold,
    filter: &str,
) -> Vec<Node<'a>> {
    let Some(entry) = entry(snapshot, owner) else {
        return Vec::new();
    };
    let mut walk = Walk {
        snapshot,
        entry,
        fold,
        keep: kept(entry, filter),
        out: Vec::new(),
    };
    walk.areas();
    walk.out
}

/// The selectable rows in draw order: draft rows, area headers, requirements and their link rows
/// (D8).
pub(crate) fn rows(
    snapshot: &RequirementsSnapshot,
    owner: Owner,
    fold: &Fold,
    filter: &str,
) -> Vec<Row> {
    walk(snapshot, owner, fold, filter)
        .into_iter()
        .filter_map(|node| node.row)
        .collect()
}

/// How many of the owner's requirements the filter keeps, folded ones included.
pub(crate) fn count(snapshot: &RequirementsSnapshot, owner: Owner, filter: &str) -> usize {
    entry(snapshot, owner).map_or(0, |entry| match kept(entry, filter) {
        Some(keep) => keep.len(),
        None => entry.requirements.len(),
    })
}

/// What a draft does and where, as the waiting list words it (`DraftSubject::Requirement`'s
/// `place`): `new in <place>`, `amend <key>`, `withdraw <key>`, `split <key>`; the place is the
/// target's key, or for an unrefined `new` its part's area code.
pub(crate) fn draft_words(
    draft: &StoredRequirementDraft,
    snapshot: &RequirementsSnapshot,
) -> String {
    let place = draft
        .target_id
        .and_then(|id| snapshot.requirement(id))
        .map(|row| row.key.clone())
        .or_else(|| draft.parts.first().map(|part| part.area_code.clone()))
        .unwrap_or_else(|| "?".to_owned());
    op_words(draft.op, &place)
}

/// `new in <place>`, `amend <place>`, `withdraw <place>`, `split <place>`.
pub(crate) fn op_words(op: RequirementDraftOp, place: &str) -> String {
    match op {
        RequirementDraftOp::New => format!("new in {place}"),
        RequirementDraftOp::Amend => format!("amend {place}"),
        RequirementDraftOp::Withdraw => format!("withdraw {place}"),
        RequirementDraftOp::Split => format!("split {place}"),
    }
}

/// The first line of `text`.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// What [`lines`] draws besides the snapshot.
pub(crate) struct Look<'a> {
    /// The owner's tree.
    pub(crate) owner: Owner,
    /// The folds.
    pub(crate) fold: &'a Fold,
    /// The filter, as applied or as typed.
    pub(crate) filter: &'a str,
    /// The cursor.
    pub(crate) cursor: Option<Row>,
    /// A project's slug, for a `⇢` row.
    pub(crate) slugs: &'a dyn Fn(ProjectId) -> String,
    /// The list's width in cells, the gutter not counted.
    pub(crate) width: usize,
}

/// One `kit::list` row per drawn row, at most `width` cells, and the index of the cursor's row.
/// Offline (`!snapshot.writable`) every glyph is dim (D4).
pub(crate) fn lines(
    snapshot: &RequirementsSnapshot,
    look: &Look<'_>,
    theme: &Theme,
) -> (Vec<list::Row<'static>>, Option<usize>) {
    let offline = !snapshot.writable;
    let mut out = Vec::new();
    let mut cursor = None;
    for node in walk(snapshot, look.owner, look.fold, look.filter) {
        if node.row.is_some() && node.row == look.cursor {
            cursor = Some(out.len());
        }
        let (spans, kind) = draw(&node, snapshot, look, offline, theme);
        let line = list::ellipsize(
            Line::from(spans),
            u16::try_from(look.width).unwrap_or(u16::MAX),
        );
        out.push(list::Row { line, kind });
    }
    (out, cursor)
}

/// One node's spans, its body or title cut so the row fits `look.width`.
fn draw(
    node: &Node<'_>,
    snapshot: &RequirementsSnapshot,
    look: &Look<'_>,
    offline: bool,
    theme: &Theme,
) -> (Vec<Span<'static>>, RowKind) {
    let mut spans = vec![Span::styled(node.prefix.clone(), theme.dim)];
    // The text that gives way to the row's width, and the tail drawn after it.
    let (text, style, tail): (String, Style, Vec<Span<'static>>) = match &node.what {
        What::Area {
            area,
            folded,
            count,
        } => {
            let marker = if *folded { '\u{25b8}' } else { '\u{25be}' };
            spans.push(Span::styled(
                format!("{marker} {} {} ({count})", area.code, area.title),
                theme.title,
            ));
            return (spans, RowKind::Group { folded: *folded });
        }
        What::Requirement { row, folded } => {
            let withdrawn = row.state == RequirementState::Withdrawn;
            let style = if withdrawn { theme.dim } else { theme.base };
            if withdrawn {
                spans.push(Span::styled(WITHDRAWN, theme.dim));
            } else {
                let state = state_of(snapshot, row.id);
                spans.push(Span::styled(
                    glyph(state),
                    glyph_style(state, offline, theme),
                ));
            }
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                row.key.clone(),
                if withdrawn { theme.dim } else { theme.key },
            ));
            spans.push(Span::raw("  "));
            let mut tail = Vec::new();
            if row.priority != Priority::Must {
                tail.push(Span::styled(
                    format!("  {}", row.priority.as_str()),
                    theme.dim,
                ));
            }
            if *folded == Some(true) {
                let hidden = snapshot
                    .refinements(row.id)
                    .filter(|kid| kid.project_id == row.project_id)
                    .count();
                tail.push(Span::styled(
                    format!("  \u{25b8} {hidden} folded"),
                    theme.dim,
                ));
            }
            (first_line(&row.body).to_owned(), style, tail)
        }
        What::From { parent, outside } => {
            spans.push(Span::styled("\u{2191} from ", theme.dim));
            spans.push(Span::styled(parent.key.clone(), theme.key));
            spans.push(Span::raw("  "));
            let tail = if *outside {
                vec![Span::styled(format!("  {ANOTHER_WORKSPACE}"), theme.dim)]
            } else {
                Vec::new()
            };
            (first_line(&parent.body).to_owned(), theme.dim, tail)
        }
        What::SplitInto => {
            spans.push(Span::styled(SPLIT_INTO, theme.dim));
            return (spans, RowKind::Note);
        }
        What::Split(child) => {
            spans.push(Span::styled("\u{21e2} ", theme.dim));
            if child.state == RequirementState::Withdrawn {
                spans.push(Span::styled(WITHDRAWN, theme.dim));
            } else {
                let state = state_of(snapshot, child.id);
                spans.push(Span::styled(
                    glyph(state),
                    glyph_style(state, offline, theme),
                ));
            }
            spans.push(Span::raw(" "));
            spans.push(Span::styled(child.key.clone(), theme.key));
            spans.push(Span::raw(" "));
            spans.push(Span::styled((look.slugs)(child.project_id), theme.dim));
            spans.push(Span::raw("  "));
            (first_line(&child.body).to_owned(), theme.base, Vec::new())
        }
        What::Covering(citation) => {
            let state = citation.item.state();
            let mark = status::mark(state);
            spans.push(Span::styled("\u{21b3} ", theme.dim));
            spans.push(Span::styled(mark.glyph, theme.status_style(state)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(citation.item.key.clone(), theme.key));
            spans.push(Span::raw("  "));
            let mut tail = Vec::new();
            if citation.kind != CitationKind::Addresses {
                tail.push(Span::styled(
                    format!(" \u{b7} {}", citation.kind.as_str()),
                    theme.dim,
                ));
            }
            // R1 F2: after the kind, so the title gives way before it.
            if citation.suspect {
                tail.push(Span::raw("  "));
                tail.push(Span::styled(SUSPECT, theme.error));
            }
            (citation.item.title.clone(), theme.base, tail)
        }
        What::Nobody => {
            spans.push(Span::styled(NOBODY_COVERS, theme.dim));
            return (spans, RowKind::Note);
        }
        What::Proposed => {
            spans.push(Span::styled(PROPOSED_BY_AGENTS, theme.dim));
            return (spans, RowKind::Note);
        }
        What::Draft(draft) => {
            spans.push(Span::styled("\u{270e} ", theme.warning));
            spans.push(Span::styled(draft.reference().to_string(), theme.key));
            spans.push(Span::styled(
                format!(" {}", draft_words(draft, snapshot)),
                theme.base,
            ));
            if let Some(who) = snapshot.proposers.get(&draft.id) {
                spans.push(Span::styled(format!(" \u{b7} {who}"), theme.dim));
            }
            spans.push(Span::styled(" \u{b7} ", theme.dim));
            (first_line(&draft.why).to_owned(), theme.base, Vec::new())
        }
    };
    let fixed: usize = spans
        .iter()
        .chain(&tail)
        .map(|span| cell_width(&span.content))
        .sum();
    let room = look.width.saturating_sub(fixed).max(1);
    spans.push(Span::styled(cells::clip(&text, room), style));
    spans.extend(tail);
    (spans, RowKind::Item)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use htui_core::fixtures::ids;
    use htui_core::model::{CoverageState, Priority, RequirementState};
    use htui_core::store::{MemStore, requirement_coverage_state};
    use htui_store::Backend;
    use ratatui::text::Line;

    use super::{Fold, Look, Owner, Row, SUSPECT, count, glyph, lines, rows};
    use crate::requirements::RequirementsSnapshot;
    use crate::ui::Theme;
    use crate::ui::cells::cell_width;
    use crate::ui::tabs::workspaces::requirements::tests::{
        draft_id, pending, platform, with_drafts,
    };
    use htui_core::model::RequirementAreaId;
    use htui_core::model::{ProjectId, RequirementDraftOp};
    use uuid::Uuid;

    /// `agy` for every project: the slug a `⇢` row names.
    fn slug(project: ProjectId) -> String {
        if project == ids::PROJECT_AGY {
            "agy".to_owned()
        } else {
            "htui".to_owned()
        }
    }

    /// The tree's lines for `owner` at 100 cells, nothing folded, `filter` applied.
    fn drawn(
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        fold: &Fold,
        filter: &str,
    ) -> Vec<Line<'static>> {
        let look = Look {
            owner,
            fold,
            filter,
            cursor: None,
            slugs: &slug,
            width: 100,
        };
        lines(snapshot, &look, &Theme::default())
            .0
            .into_iter()
            .map(|row| row.line)
            .collect()
    }

    /// A line's text.
    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// Every line's text.
    fn texts(
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        fold: &Fold,
        filter: &str,
    ) -> Vec<String> {
        drawn(snapshot, owner, fold, filter)
            .iter()
            .map(text)
            .collect()
    }

    /// The first line containing `needle`.
    fn find<'a>(texts: &'a [String], needle: &str) -> &'a str {
        texts
            .iter()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no line holds `{needle}`: {texts:#?}"))
    }

    /// D8: the scope row's tree: its area, `W-PLT-1` in progress with its split into agy's
    /// `R-DRV-1`, then its nested `W-PLT-1.1`, open and covered by nobody.
    #[tokio::test]
    async fn the_workspace_view_nests_children_and_lists_its_splits() {
        let (snapshot, ..) = platform().await;
        let texts = texts(&snapshot, Owner::Workspace, &Fold::default(), "");
        assert_eq!(texts[0], "\u{25be} PLT Platform (2)", "{texts:#?}");
        assert!(find(&texts, "W-PLT-1 ").starts_with("  \u{25d0} W-PLT-1  A run can be stopped"));
        assert_eq!(texts[2].trim_end(), "  split into", "{texts:#?}");
        assert!(
            texts[3].starts_with("  \u{21e2} \u{25d0} R-DRV-1 agy  The driver halts"),
            "{texts:#?}"
        );
        assert!(
            texts[4].starts_with("  \u{2514}\u{2500} \u{25cb} W-PLT-1.1  An interrupted run"),
            "{texts:#?}"
        );
        assert_eq!(
            texts[5].trim_end(),
            "     nobody covers it yet",
            "{texts:#?}"
        );
        assert_eq!(texts.len(), 6, "{texts:#?}");
        let rows = rows(&snapshot, Owner::Workspace, &Fold::default(), "");
        assert_eq!(
            rows,
            [
                Row::Area(ids::AREA_PLT),
                Row::Requirement(ids::REQ_PLT_1),
                Row::Split {
                    parent: ids::REQ_PLT_1,
                    child: ids::REQ_DRV_1
                },
                Row::Requirement(ids::REQ_PLT_1_1),
            ],
            "the notes are not rows"
        );
    }

    /// D8: a project's tree says where a split comes from (`↑ from`), lists who covers each
    /// requirement (`↳`) and nests the children with their connectors.
    #[tokio::test]
    async fn a_project_view_says_where_a_split_comes_from() {
        let (snapshot, ..) = platform().await;
        let texts = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        assert_eq!(texts[0], "\u{25be} DRV Driver (3)", "{texts:#?}");
        assert!(
            texts[1].starts_with("  \u{25d0} R-DRV-1  The driver halts"),
            "{texts:#?}"
        );
        assert!(
            texts[2].starts_with("  \u{2191} from W-PLT-1  A run can be stopped"),
            "{texts:#?}"
        );
        assert!(!texts[2].contains("another workspace"), "{texts:#?}");
        assert!(
            texts[3].starts_with("  \u{251c}\u{2500} \u{25d0} R-DRV-1.1  A halt request"),
            "{texts:#?}"
        );
        assert!(texts[4].starts_with("  \u{2502}  \u{21b3} "), "{texts:#?}");
        assert!(texts[4].contains("FIX-1"), "{texts:#?}");
        assert!(
            !texts[4].contains("addresses"),
            "the default kind is not said: {texts:#?}"
        );
        assert!(
            texts[5].starts_with("  \u{2514}\u{2500} \u{25cb} R-DRV-1.2  A resumed session"),
            "{texts:#?}"
        );
        assert_eq!(
            texts[6].trim_end(),
            "     nobody covers it yet",
            "{texts:#?}"
        );
        assert_eq!(texts.len(), 7, "{texts:#?}");
    }

    /// D8: at depth three the connectors follow the last child: a `│  ` continues under a child
    /// with a sibling after it, three spaces under the last one.
    #[tokio::test]
    async fn connectors_follow_the_last_child_at_depth_three() {
        let (mut snapshot, ..) = platform().await;
        let agy = snapshot
            .projects
            .iter_mut()
            .find(|entry| entry.project_id == ids::PROJECT_AGY)
            .expect("agy");
        let base = agy
            .requirements
            .iter()
            .find(|row| row.id == ids::REQ_DRV_1_1)
            .expect("R-DRV-1.1")
            .clone();
        let deep = |key: &str, parent| {
            let mut row = base.clone();
            row.id = htui_core::model::RequirementId::new();
            row.refines_id = Some(parent);
            key.clone_into(&mut row.key);
            row
        };
        let one = deep("R-DRV-1.1.1", ids::REQ_DRV_1_1);
        let two = deep("R-DRV-1.1.2", ids::REQ_DRV_1_1);
        let three = deep("R-DRV-1.2.1", ids::REQ_DRV_1_2);
        let under_two = deep("R-DRV-1.1.2.1", two.id);
        agy.requirements.extend([one, two, three, under_two]);
        let texts = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        let line = |key: &str| find(&texts, &format!(" {key}  ")).to_owned();
        assert!(
            line("R-DRV-1.1.1").starts_with("  \u{2502}  \u{251c}\u{2500} "),
            "{texts:#?}"
        );
        assert!(
            line("R-DRV-1.1.2").starts_with("  \u{2502}  \u{2514}\u{2500} "),
            "{texts:#?}"
        );
        assert!(
            line("R-DRV-1.1.2.1").starts_with("  \u{2502}     \u{2514}\u{2500} "),
            "{texts:#?}"
        );
        assert!(
            line("R-DRV-1.2.1").starts_with("     \u{2514}\u{2500} "),
            "{texts:#?}"
        );
    }

    /// The PRD's unit test: every requirement row's glyph is the store walk's answer.
    #[tokio::test]
    async fn the_glyph_is_the_store_s_answer() {
        let (snapshot, ..) = platform().await;
        let backend = Backend::memory(MemStore::demo());
        let mut seen = 0;
        for owner in [
            Owner::Workspace,
            Owner::Project(ids::PROJECT_HTUI),
            Owner::Project(ids::PROJECT_AGY),
        ] {
            let all = rows(&snapshot, owner, &Fold::default(), "");
            let drawn = drawn(&snapshot, owner, &Fold::default(), "");
            let selectable: Vec<&Line<'_>> = drawn
                .iter()
                .filter(|line| !matches!(text(line).trim(), "split into" | "nobody covers it yet"))
                .collect();
            for (row, line) in all.iter().zip(selectable) {
                let Row::Requirement(id) = row else { continue };
                let walked = requirement_coverage_state(&backend, *id)
                    .await
                    .expect("the walk");
                let key = &snapshot.requirement(*id).expect("held").key;
                assert!(
                    text(line).contains(&format!("{} {key}  ", glyph(walked))),
                    "{key}: {}",
                    text(line)
                );
                seen += 1;
            }
        }
        assert_eq!(seen, 8, "every requirement of Platform");
    }

    /// D8: a withdrawn requirement says `withdrawn` where the glyph goes, every span dim.
    #[tokio::test]
    async fn withdrawn_rows_say_so_instead_of_a_glyph() {
        let (mut snapshot, ..) = platform().await;
        for entry in &mut snapshot.projects {
            for row in &mut entry.requirements {
                if row.id == ids::REQ_DRV_1_2 {
                    row.state = RequirementState::Withdrawn;
                    row.priority = Priority::Later;
                }
            }
        }
        let theme = Theme::default();
        let drawn = drawn(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        let line = drawn
            .iter()
            .find(|line| text(line).contains("R-DRV-1.2 "))
            .expect("R-DRV-1.2");
        assert!(
            text(line).contains("withdrawn R-DRV-1.2  A resumed"),
            "{}",
            text(line)
        );
        assert!(text(line).trim_end().ends_with("later"), "{}", text(line));
        for span in line.spans.iter().skip(1) {
            if !span.content.trim().is_empty() {
                assert_eq!(span.style, theme.dim, "`{}`", span.content);
            }
        }
    }

    /// D8: the filter keeps a match's ancestors, so the tree stays connected.
    #[tokio::test]
    async fn a_filter_keeps_a_match_s_ancestors() {
        let (snapshot, ..) = platform().await;
        let owner = Owner::Project(ids::PROJECT_AGY);
        let rows = rows(&snapshot, owner, &Fold::default(), "halt request");
        assert!(rows.contains(&Row::Requirement(ids::REQ_DRV_1)), "{rows:?}");
        assert!(
            rows.contains(&Row::Requirement(ids::REQ_DRV_1_1)),
            "{rows:?}"
        );
        assert!(
            !rows.contains(&Row::Requirement(ids::REQ_DRV_1_2)),
            "{rows:?}"
        );
        let texts = texts(&snapshot, owner, &Fold::default(), "halt request");
        assert!(
            find(&texts, "R-DRV-1.1").starts_with("  \u{2514}\u{2500} "),
            "the kept child is the last one drawn: {texts:#?}"
        );
        assert!(super::rows(&snapshot, owner, &Fold::default(), "nothing like it").is_empty());
    }

    /// D8: a folded requirement hides its children and its link rows; a folded area hides its
    /// requirements.
    #[tokio::test]
    async fn a_folded_requirement_hides_its_subtree_and_links() {
        let (snapshot, ..) = platform().await;
        let owner = Owner::Project(ids::PROJECT_AGY);
        let mut fold = Fold::default();
        fold.toggle_requirement(ids::REQ_DRV_1);
        assert_eq!(
            rows(&snapshot, owner, &fold, ""),
            [Row::Area(ids::AREA_DRV), Row::Requirement(ids::REQ_DRV_1)]
        );
        assert!(texts(&snapshot, owner, &fold, "")[1].contains("\u{25b8} 2 folded"));
        // A leaf has nothing to fold: its fold changes nothing.
        let mut leaf = Fold::default();
        leaf.toggle_requirement(ids::REQ_DRV_1_2);
        assert_eq!(
            rows(&snapshot, owner, &leaf, ""),
            rows(&snapshot, owner, &Fold::default(), "")
        );
        let mut area = Fold::default();
        area.toggle_area(ids::AREA_DRV);
        assert_eq!(
            rows(&snapshot, owner, &area, ""),
            [Row::Area(ids::AREA_DRV)]
        );
    }

    /// D10: every row's cursor parses back to the row, a requirement's with its key.
    #[tokio::test]
    async fn every_row_cursor_parses_back() {
        let (snapshot, ..) = platform().await;
        let mut seen = HashMap::new();
        for owner in [
            Owner::Workspace,
            Owner::Project(ids::PROJECT_HTUI),
            Owner::Project(ids::PROJECT_AGY),
        ] {
            for row in rows(&snapshot, owner, &Fold::default(), "") {
                let cursor = row.cursor(Some(&snapshot));
                let (parsed, key) = Row::parse(&cursor).expect(&cursor);
                assert_eq!(parsed, row, "{cursor}");
                if let Row::Requirement(id) = row {
                    assert_eq!(key, snapshot.requirement(id).expect("held").key);
                }
                *seen
                    .entry(cursor.split(':').next().unwrap_or_default().to_owned())
                    .or_insert(0) += 1;
            }
        }
        for kind in ["area", "req", "from", "split", "item"] {
            assert!(seen.contains_key(kind), "{kind}: {seen:?}");
        }
        assert_eq!(Row::parse("req:not-an-id:R-1"), None);
        assert_eq!(Row::parse("nothing"), None);
        assert_eq!(Row::parse("area"), None);
    }

    /// D4: offline the glyphs are drawn, dim.
    #[tokio::test]
    async fn offline_dims_the_glyphs() {
        let (mut snapshot, ..) = platform().await;
        let theme = Theme::default();
        let glyph_style = |snapshot: &RequirementsSnapshot| {
            drawn(
                snapshot,
                Owner::Project(ids::PROJECT_AGY),
                &Fold::default(),
                "",
            )[1]
            .spans
            .iter()
            .find(|span| span.content == glyph(CoverageState::InProgress))
            .expect("R-DRV-1's glyph")
            .style
        };
        assert_ne!(
            glyph_style(&snapshot),
            theme.dim,
            "online, the coverage's own style"
        );
        snapshot.writable = false;
        assert_eq!(glyph_style(&snapshot), theme.dim);
    }

    /// The tree's lines for `owner` at `width` cells, nothing folded, `slugs` naming `⇢` rows.
    fn drawn_at(
        snapshot: &RequirementsSnapshot,
        owner: Owner,
        width: usize,
        slugs: &dyn Fn(ProjectId) -> String,
    ) -> Vec<Line<'static>> {
        let look = Look {
            owner,
            fold: &Fold::default(),
            filter: "",
            cursor: None,
            slugs,
            width,
        };
        lines(snapshot, &look, &Theme::default())
            .0
            .into_iter()
            .map(|row| row.line)
            .collect()
    }

    /// A line's width in cells, as the terminal draws it.
    fn line_width(line: &Line<'_>) -> usize {
        line.spans
            .iter()
            .map(|span| cell_width(&span.content))
            .sum()
    }

    /// R1 F2 (R-ENT-15): a `↳` row whose citation an amend has since moved past says so, in the
    /// error colour, after the kind: `ANA-1` cites R-ENT-1 at v1 and R-ENT-1 is at v2. The title
    /// gives way first, so the marker survives a narrow pane.
    #[tokio::test]
    async fn a_suspect_citation_says_so_after_its_title() {
        let (snapshot, ..) = platform().await;
        let theme = Theme::default();
        let htui = Owner::Project(ids::PROJECT_HTUI);
        let wide = texts(&snapshot, htui, &Fold::default(), "");
        assert!(find(&wide, "ANA-1").ends_with(SUSPECT), "{wide:#?}");
        assert!(
            !find(&wide, "ANA-2").contains(SUSPECT),
            "a current citation is not suspect: {wide:#?}"
        );
        for width in [40, 30] {
            let narrow = drawn_at(&snapshot, htui, width, &slug);
            let line = narrow
                .iter()
                .find(|line| text(line).contains("ANA-1"))
                .expect("ANA-1's row");
            assert!(text(line).ends_with(SUSPECT), "{:?} at {width}", text(line));
            assert!(line_width(line) <= width, "{:?} at {width}", text(line));
            let marker = line
                .spans
                .iter()
                .find(|span| span.content.contains("suspect"))
                .expect("the marker's span");
            assert_eq!(marker.style, theme.error);
        }
    }

    /// The Requirements tab's, on the sub-tab's `⇢` rows: a wide project slug is clipped by
    /// cells, never by chars, and the row keeps its key.
    #[tokio::test]
    async fn a_wide_project_name_is_clipped_by_cells() {
        let (snapshot, ..) = platform().await;
        let wide = |_: ProjectId| "\u{6f22}\u{5b57}".repeat(6);
        let lines = drawn_at(&snapshot, Owner::Workspace, 24, &wide);
        let split = lines
            .iter()
            .find(|line| text(line).contains("\u{21e2}"))
            .expect("the split row");
        assert!(line_width(split) <= 24, "{:?}", text(split));
        assert!(text(split).contains("R-DRV-1"), "{:?}", text(split));
        assert!(text(split).contains('\u{2026}'), "{:?}", text(split));
    }

    /// Every row kind (an area header, an empty area, a requirement with a wide body, `↑ from`,
    /// `split into`, `⇢` with a wide slug, `↳` with its kind and suspect marker, `nobody covers`,
    /// a withdrawn row) at every width a pane can be, in every owner's tree.
    #[tokio::test]
    async fn no_tree_line_is_wider_than_the_pane_at_any_width() {
        let (mut snapshot, ..) = platform().await;
        for entry in snapshot
            .projects
            .iter_mut()
            .filter(|entry| entry.project_id == ids::PROJECT_HTUI)
        {
            let mut empty = entry.areas[0].clone();
            empty.id = RequirementAreaId::from_uuid(Uuid::from_u128(0x60));
            empty.code = "EMPTY".to_owned();
            empty.title = "\u{7a7a}".repeat(10);
            entry.areas.push(empty);
            for row in &mut entry.requirements {
                if row.id == ids::REQ_ENT_1 {
                    row.body = "\u{6587}".repeat(30);
                }
                if row.id == ids::REQ_ENT_2 {
                    row.state = RequirementState::Withdrawn;
                }
            }
        }
        let wide = |_: ProjectId| "\u{6f22}\u{5b57}".repeat(6);
        let owners = [
            Owner::Workspace,
            Owner::Project(ids::PROJECT_HTUI),
            Owner::Project(ids::PROJECT_AGY),
        ];
        let all: Vec<String> = owners
            .iter()
            .flat_map(|&owner| drawn_at(&snapshot, owner, 200, &wide))
            .map(|line| text(&line))
            .collect();
        for needle in [
            "EMPTY",
            "\u{6587}",
            "\u{2191} from",
            "split into",
            "\u{21e2}",
            "amends",
            SUSPECT,
            "nobody covers",
            "withdrawn",
        ] {
            assert!(
                all.iter().any(|text| text.contains(needle)),
                "the fixture draws {needle:?}: {all:#?}"
            );
        }
        for owner in owners {
            for width in 1..=60 {
                for line in &drawn_at(&snapshot, owner, width, &wide) {
                    assert!(
                        line_width(line) <= width,
                        "{:?} at {width} in {owner:?}",
                        text(line)
                    );
                }
            }
        }
    }

    /// MOD-118 M4 D13: each view draws, above its first area, a dim `proposed by agents` header
    /// and one row per draft touching its owner: a split shows in the workspace view (its
    /// parent's owner) and in every project holding one of its parts.
    #[tokio::test]
    async fn draft_rows_lead_the_view_they_touch() {
        let (snapshot, ..) = platform().await;
        let snapshot = with_drafts(snapshot);

        let workspace = rows(&snapshot, Owner::Workspace, &Fold::default(), "");
        assert_eq!(
            workspace[..2],
            [Row::Draft(draft_id(7)), Row::Area(ids::AREA_PLT)],
            "{workspace:?}"
        );
        let lines = texts(&snapshot, Owner::Workspace, &Fold::default(), "");
        assert_eq!(lines[0].trim_end(), "proposed by agents", "{lines:#?}");
        assert_eq!(
            lines[1].trim_end(),
            "  \u{270e} draft:7 split W-PLT-1 \u{b7} agy:FIX-1 \u{b7} Why one.",
            "{lines:#?}"
        );
        assert_eq!(lines[2], "\u{25be} PLT Platform (2)", "{lines:#?}");

        let agy = rows(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        assert_eq!(
            agy[..3],
            [
                Row::Draft(draft_id(7)),
                Row::Draft(draft_id(9)),
                Row::Area(ids::AREA_DRV)
            ],
            "{agy:?}"
        );
        let lines = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        assert_eq!(lines[0].trim_end(), "proposed by agents", "{lines:#?}");
        assert!(lines[1].contains("draft:7 split W-PLT-1"), "{lines:#?}");
        assert!(
            lines[2].contains("draft:9 new in DRV"),
            "an unrefined new says its area: {lines:#?}"
        );

        let htui = rows(
            &snapshot,
            Owner::Project(ids::PROJECT_HTUI),
            &Fold::default(),
            "",
        );
        assert_eq!(
            htui[..3],
            [
                Row::Draft(draft_id(7)),
                Row::Draft(draft_id(8)),
                Row::Area(ids::AREA_ENT)
            ],
            "{htui:?}"
        );
        let lines = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_HTUI),
            &Fold::default(),
            "",
        );
        assert!(lines[2].contains("draft:8 amend R-ENT-1"), "{lines:#?}");
        // The draft rows are the only ones of the group: the notes are no rows.
        assert_eq!(
            htui.iter()
                .filter(|row| matches!(row, Row::Draft(_)))
                .count(),
            2
        );
    }

    /// A view no draft touches draws no header; a withdraw says its target; an agent unknown to
    /// the snapshot (its run gone) is left out of the row.
    #[tokio::test]
    async fn a_view_no_draft_touches_has_no_group() {
        let (mut snapshot, ..) = platform().await;
        snapshot.drafts = vec![pending(
            4,
            RequirementDraftOp::Withdraw,
            ids::PROJECT_HTUI,
            Some(ids::REQ_STO_1),
            &[],
        )];
        let agy = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_AGY),
            &Fold::default(),
            "",
        );
        assert_eq!(agy[0], "\u{25be} DRV Driver (3)", "{agy:#?}");
        let htui = texts(
            &snapshot,
            Owner::Project(ids::PROJECT_HTUI),
            &Fold::default(),
            "",
        );
        assert_eq!(
            htui[1].trim_end(),
            "  \u{270e} draft:4 withdraw R-STO-1 \u{b7} Why one.",
            "no proposer is named when the snapshot holds none: {htui:#?}"
        );
    }

    /// D13: a draft row is not folded and not filtered away.
    #[tokio::test]
    async fn a_filter_and_a_fold_keep_every_draft_row() {
        let (snapshot, ..) = platform().await;
        let snapshot = with_drafts(snapshot);
        let htui = Owner::Project(ids::PROJECT_HTUI);
        let drafts = [Row::Draft(draft_id(7)), Row::Draft(draft_id(8))];

        assert_eq!(
            rows(
                &snapshot,
                htui,
                &Fold::default(),
                "no requirement says this"
            ),
            drafts
        );
        let mut folded = Fold::default();
        folded.toggle_area(ids::AREA_ENT);
        folded.toggle_area(ids::AREA_STO);
        assert_eq!(
            rows(&snapshot, htui, &folded, "")[..2],
            drafts,
            "a folded tree still lists them"
        );
        // The count the filter band shows is the requirements', not the drafts'.
        assert_eq!(count(&snapshot, htui, ""), 3);
    }

    /// D10: a draft row's cursor is `draft:<id>:<number>`, and parses back with no key; the row
    /// anchors no requirement.
    #[tokio::test]
    async fn a_draft_row_cursor_parses_back() {
        let (snapshot, ..) = platform().await;
        let snapshot = with_drafts(snapshot);
        let row = Row::Draft(draft_id(7));

        let cursor = row.cursor(Some(&snapshot));

        assert_eq!(cursor, format!("draft:{}:7", draft_id(7)));
        assert_eq!(Row::parse(&cursor), Some((row, String::new())));
        // The number names a miss and is never needed: an id alone parses too.
        assert_eq!(
            Row::parse(&format!("draft:{}", draft_id(7))),
            Some((row, String::new()))
        );
        assert_eq!(
            row.cursor(None),
            format!("draft:{}:", draft_id(7)),
            "before a read the number is not known"
        );
        assert_eq!(Row::parse(&row.cursor(None)), Some((row, String::new())));
        assert_eq!(Row::parse("draft:not-an-id:7"), None);
        assert_eq!(Row::parse(&format!("draft:{}:7:extra", draft_id(7))), None);
        assert_eq!(row.anchor(), None, "a write key on it has no requirement");
        // And the whole tree's cursors still parse back with the group in it.
        for owner in [
            Owner::Workspace,
            Owner::Project(ids::PROJECT_HTUI),
            Owner::Project(ids::PROJECT_AGY),
        ] {
            for row in rows(&snapshot, owner, &Fold::default(), "") {
                let cursor = row.cursor(Some(&snapshot));
                assert_eq!(Row::parse(&cursor).map(|(parsed, _)| parsed), Some(row));
            }
        }
    }

    /// The draft rows give way to the pane's width at every width, like every other row.
    #[tokio::test]
    async fn no_draft_row_is_wider_than_the_pane() {
        let (snapshot, ..) = platform().await;
        let mut snapshot = with_drafts(snapshot);
        snapshot.drafts[0].why = "\u{6587}".repeat(40);
        let wide = |_: ProjectId| "\u{6f22}\u{5b57}".repeat(6);
        for owner in [
            Owner::Workspace,
            Owner::Project(ids::PROJECT_HTUI),
            Owner::Project(ids::PROJECT_AGY),
        ] {
            for width in 1..=80 {
                for line in &drawn_at(&snapshot, owner, width, &wide) {
                    assert!(
                        line_width(line) <= width,
                        "{:?} at {width} in {owner:?}",
                        text(line)
                    );
                }
            }
        }
    }
}
