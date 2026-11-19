//! `requirement_query` and `requirement_read` (MOD-112 M2 D7-D9, `R-MCP-2`): the reach's
//! requirements, filtered and paged, and one requirement whole, with its refinement tree and
//! every live citation.
//!
//! D7: a key is `R-…` or `W-…` ([`Requirement::key_is_valid`]); bare `R-` looks in the reach's
//! home, bare `W-` in the home when it is a scope row, else in every scope row of the reach, and
//! `slug:KEY` in that reach project. D8: the list is the shipped [`RequirementFilter`] per reach
//! project, its text a literal substring of the key or the body. D9: the text is cut at
//! [`REQUIREMENT_TEXT_BYTES`], a parent, refinement or citing item outside the reach shows no
//! text, and a citation's `kind` is serialised as stored, so a kind the store gains reads with
//! no change here.

use std::collections::HashMap;

use serde::Serialize;

use super::{ITEM_QUERY_LIMIT_MAX, ReadRefusal, cut, fit, offset_cursor, refuse_nul, shed_tail};
use crate::model::{
    CitationKind, CoverageRow, ItemState, Priority, ProjectId, ReadReach, Requirement,
    RequirementFilter, RequirementState, Resolution, split_qualified,
};
use crate::prompt::render::{one_line_title, stub_line};
use crate::store::WorkerStore;

/// The bytes, as JSON writes them, of a requirement's `body` and `rationale` `requirement_read`
/// returns; longer text is cut on a char boundary (D9).
pub const REQUIREMENT_TEXT_BYTES: usize = 8 * 1024;
/// The refinements one `requirement_read` answer lists at most (D9).
pub const REFINEMENTS_MAX: usize = 50;
/// The citations one `requirement_read` answer lists at most; `citations_total` counts them all
/// (D9).
pub const CITATIONS_MAX: usize = 80;

/// `requirement_query`'s arguments, decoded (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementQuery {
    /// A literal, case-insensitive substring of a key or body; blank is refused.
    pub text: Option<String>,
    /// Keep requirements in one of these states; both when `None`.
    pub states: Option<Vec<RequirementState>>,
    /// A project slug of the reach (a scope row's is `@ws`) to narrow to.
    pub project: Option<String>,
    /// The page size, 1 to [`ITEM_QUERY_LIMIT_MAX`].
    pub limit: u8,
    /// A previous page's `next_cursor`.
    pub cursor: Option<String>,
}

/// One page of `requirement_query` (D8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementPage {
    /// The page's requirements: per reach project in reach order, each in list order
    /// ([`Requirement::list_cmp`]).
    pub requirements: Vec<RequirementRow>,
    /// How many requirements match, over every page.
    pub total: usize,
    /// The cursor of the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One requirement of a [`RequirementPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementRow {
    /// The canonical key: bare in the home project, else `slug:KEY`.
    pub key: String,
    /// The requirement's project slug.
    pub project: String,
    /// `requirement.state`: a withdrawn requirement is listed, and marked here.
    pub state: RequirementState,
    /// `requirement.priority`.
    pub priority: Priority,
    /// The body on one line, cut at 100 bytes.
    pub summary: String,
}

/// One requirement whole, in D9's field order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementView {
    /// The canonical key.
    pub key: String,
    /// The requirement's project slug.
    pub project: String,
    /// `requirement.state`.
    pub state: RequirementState,
    /// `requirement.priority`.
    pub priority: Priority,
    /// `requirement.version`.
    pub version: i32,
    /// `requirement.body`, cut at [`REQUIREMENT_TEXT_BYTES`].
    pub body: String,
    /// Whether `body` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub body_truncated: bool,
    /// `requirement.rationale`, cut at [`REQUIREMENT_TEXT_BYTES`].
    pub rationale: String,
    /// Whether `rationale` was cut.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub rationale_truncated: bool,
    /// The requirement this one refines, when it refines one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refines: Option<RequirementRef>,
    /// The requirements that refine this one, nested or across owners, at most
    /// [`REFINEMENTS_MAX`].
    pub refinements: Vec<RefinementView>,
    /// Whether `refinements` stops short: past [`REFINEMENTS_MAX`], or shed from the end to stay
    /// within [`READ_BUDGET`](super::READ_BUDGET).
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub refinements_truncated: bool,
    /// The live citations in store order, at most [`CITATIONS_MAX`] and shed from the end
    /// first to stay within [`READ_BUDGET`](super::READ_BUDGET).
    pub citations: Vec<CitationView>,
    /// How many live citations the requirement has: more than `citations` holds when it was cut.
    pub citations_total: usize,
}

/// A requirement named by key and state only: a parent, in or out of reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementRef {
    /// The canonical key in reach, else `slug:KEY`.
    pub key: String,
    /// `requirement.state`.
    pub state: RequirementState,
}

/// One requirement refining the one read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefinementView {
    /// The canonical key in reach, else `slug:KEY`.
    pub key: String,
    /// `requirement.state`.
    pub state: RequirementState,
    /// The body on one line; `None` (and absent) outside the reach.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// One live citation of the requirement read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CitationView {
    /// The citing item is in reach.
    InReach {
        /// `item_requirement.kind`, as stored.
        kind: CitationKind,
        /// The citing item's canonical key.
        key: String,
        /// Its title on one line.
        title: String,
        /// Its derived display state.
        state: ItemState,
        /// Its resolution, set on a closed item.
        #[serde(skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
        /// The requirement version the citation was stamped at.
        stamped_version: i32,
        /// Whether the requirement changed since.
        suspect: bool,
    },
    /// The citing item is out of reach: the prompt's `R-PRM-2` stub line.
    Stub {
        /// `item_requirement.kind`, as stored.
        kind: CitationKind,
        /// [`stub_line`] of the citing item.
        stub: String,
        /// The requirement version the citation was stamped at.
        stamped_version: i32,
        /// Whether the requirement changed since.
        suspect: bool,
    },
}

/// The refusal of a key no requirement of the reach has: missing and out of reach read alike.
fn not_a_requirement(key: &str) -> ReadRefusal {
    ReadRefusal::OutOfScope(format!("{key} is not a requirement of this workspace"))
}

/// The requirement keyed `key` in `project`, if any: the text filter narrows, the exact key
/// decides (the filter is a substring of key or body).
async fn requirement_in<S: WorkerStore>(
    store: &S,
    project: ProjectId,
    key: &str,
) -> Result<Option<Requirement>, ReadRefusal> {
    let filter = RequirementFilter {
        text: Some(key.to_owned()),
        ..RequirementFilter::default()
    };
    Ok(store
        .requirements(project, &filter)
        .await?
        .into_iter()
        .find(|row| row.key == key))
}

/// Resolves `key` to a requirement of the reach (D7): `slug:KEY` in that reach project, bare
/// `R-` in the home, bare `W-` in the home when it is a scope row, else in every scope row of
/// the reach.
///
/// # Errors
/// [`ReadRefusal::Invalid`] for a key that is not `R-…`/`W-…`, or a bare `W-` key two scope rows
/// hold; [`ReadRefusal::OutOfScope`] when no requirement of the reach has the key;
/// [`ReadRefusal::Store`] when a read fails.
pub async fn resolve_requirement<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    key: &str,
) -> Result<Requirement, ReadRefusal> {
    let (slug, bare) = split_qualified(key);
    if !Requirement::key_is_valid(bare) {
        return Err(ReadRefusal::Invalid(format!(
            "{key} is not a requirement key"
        )));
    }
    let scope_row = |slug: &str| slug.starts_with('@');
    let projects: Vec<(ProjectId, &str)> = match slug {
        Some(slug) => reach
            .projects
            .iter()
            .filter(|known| known.slug == slug)
            .map(|known| (known.id, known.slug.as_str()))
            .collect(),
        None if bare.starts_with("W-") && !reach.slug(reach.home).is_some_and(scope_row) => reach
            .projects
            .iter()
            .filter(|known| scope_row(&known.slug))
            .map(|known| (known.id, known.slug.as_str()))
            .collect(),
        None => vec![(reach.home, reach.slug(reach.home).unwrap_or_default())],
    };
    let mut found = Vec::new();
    for (project, slug) in projects {
        if let Some(row) = requirement_in(store, project, bare).await? {
            found.push((slug, row));
        }
    }
    match found.len() {
        0 => Err(not_a_requirement(key)),
        1 => Ok(found.remove(0).1),
        _ => {
            let mut names: Vec<String> = found
                .iter()
                .map(|(slug, _)| format!("{slug}:{bare}"))
                .collect();
            names.sort_unstable();
            let last = names.pop().unwrap_or_default();
            Err(ReadRefusal::Invalid(format!(
                "{key} is in several workspaces; name it as {} or {last}",
                names.join(", ")
            )))
        }
    }
}

/// One page of the reach's requirements (D8): by state, project and literal text in a key or
/// body, per reach project in reach order and each in list order, paged by count with a
/// `q:<offset>` cursor. Withdrawn requirements are listed unless `states` drops them.
///
/// # Errors
/// [`ReadRefusal::Invalid`] for blank text or text holding a NUL, a limit outside 1 to
/// [`ITEM_QUERY_LIMIT_MAX`] or a cursor that is not `q:<offset>`; [`ReadRefusal::OutOfScope`] for
/// a project slug outside the reach; [`ReadRefusal::Store`] when a read fails.
pub async fn requirement_query<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    query: &RequirementQuery,
) -> Result<RequirementPage, ReadRefusal> {
    let text = match query.text.as_deref().map(str::trim) {
        Some("") => return Err(ReadRefusal::Invalid("text is empty".to_owned())),
        other => other,
    };
    refuse_nul(text)?;
    if !(1..=ITEM_QUERY_LIMIT_MAX).contains(&query.limit) {
        return Err(ReadRefusal::Invalid(format!(
            "limit is 1 to {ITEM_QUERY_LIMIT_MAX}"
        )));
    }
    let offset = offset_cursor(query.cursor.as_deref())?;
    let projects: Vec<_> = match query.project.as_deref() {
        None => reach.projects.iter().collect(),
        Some(slug) => match reach.projects.iter().find(|known| known.slug == slug) {
            Some(known) => vec![known],
            None => {
                return Err(ReadRefusal::OutOfScope(format!(
                    "project {slug} is not in this workspace"
                )));
            }
        },
    };
    let filter = RequirementFilter {
        states: query.states.clone(),
        text: text.map(str::to_owned),
        ..RequirementFilter::default()
    };
    let mut rows = Vec::new();
    for known in projects {
        let mut listed = store.requirements(known.id, &filter).await?;
        listed.sort_by(Requirement::list_cmp);
        rows.extend(listed.into_iter().map(|row| (known, row)));
    }
    let total = rows.len();
    let limit = usize::from(query.limit);
    let requirements = rows
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(known, row)| RequirementRow {
            key: reach.canonical_key(row.project_id, &known.slug, &row.key),
            project: known.slug.clone(),
            state: row.state,
            priority: row.priority,
            summary: one_line_title(&row.body),
        })
        .collect();
    let end = offset.saturating_add(limit);
    Ok(RequirementPage {
        requirements,
        total,
        next_cursor: (end < total).then(|| format!("q:{end}")),
    })
}

/// The slugs of projects outside the reach, read once each from the store.
struct ForeignSlugs<'a, S> {
    store: &'a S,
    reach: &'a ReadReach,
    known: HashMap<ProjectId, String>,
}

impl<'a, S: WorkerStore> ForeignSlugs<'a, S> {
    fn new(store: &'a S, reach: &'a ReadReach) -> Self {
        Self {
            store,
            reach,
            known: HashMap::new(),
        }
    }

    /// `project`'s slug: the reach's, else the store's, else its id (a project gone since).
    async fn slug(&mut self, project: ProjectId) -> Result<String, ReadRefusal> {
        if let Some(slug) = self.reach.slug(project) {
            return Ok(slug.to_owned());
        }
        if let Some(slug) = self.known.get(&project) {
            return Ok(slug.clone());
        }
        let slug = self
            .store
            .project(project)
            .await?
            .map_or_else(|| project.to_string(), |row| row.slug);
        self.known.insert(project, slug.clone());
        Ok(slug)
    }

    /// `key` of `project` as an answer prints it: canonical in reach, else `slug:KEY`.
    async fn key(&mut self, project: ProjectId, key: &str) -> Result<String, ReadRefusal> {
        let slug = self.slug(project).await?;
        Ok(self.reach.canonical_key(project, &slug, key))
    }
}

/// The requirement keyed `key` whole (D9): its text cut at [`REQUIREMENT_TEXT_BYTES`], the
/// requirement it refines, those refining it and its live citations in store order, within
/// [`READ_BUDGET`](super::READ_BUDGET). Anything
/// outside the reach shows its qualified key and state, or a citing item's stub line, never its
/// text.
///
/// # Errors
/// As [`resolve_requirement`].
pub async fn requirement_read<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    key: &str,
) -> Result<RequirementView, ReadRefusal> {
    let row = resolve_requirement(store, reach, key).await?;
    let mut slugs = ForeignSlugs::new(store, reach);
    let project = slugs.slug(row.project_id).await?;
    let (body, body_truncated) = cut(&row.body, REQUIREMENT_TEXT_BYTES);
    let (rationale, rationale_truncated) = cut(&row.rationale, REQUIREMENT_TEXT_BYTES);
    let refines = match row.refines_id {
        None => None,
        Some(parent) => match store.requirement(parent).await? {
            None => None,
            Some(parent) => Some(RequirementRef {
                key: slugs.key(parent.project_id, &parent.key).await?,
                state: parent.state,
            }),
        },
    };
    let children = store.requirement_refinements(row.id).await?;
    let refinements_truncated = children.len() > REFINEMENTS_MAX;
    let mut refinements = Vec::new();
    for child in children.into_iter().take(REFINEMENTS_MAX) {
        refinements.push(RefinementView {
            key: slugs.key(child.project_id, &child.key).await?,
            state: child.state,
            summary: reach
                .contains(child.project_id)
                .then(|| one_line_title(&child.body)),
        });
    }
    let coverage = store.requirement_coverage(row.id).await?;
    let mut citations = Vec::new();
    for citation in coverage.iter().take(CITATIONS_MAX) {
        citations.push(citation_view(&mut slugs, citation).await?);
    }
    let mut view = RequirementView {
        key: reach.canonical_key(row.project_id, &project, &row.key),
        project,
        state: row.state,
        priority: row.priority,
        version: row.version,
        body,
        body_truncated,
        rationale,
        rationale_truncated,
        refines,
        refinements,
        refinements_truncated,
        citations,
        citations_total: coverage.len(),
    };
    fit(&mut view, |view, over| {
        if shed_tail(&mut view.citations, 0, over) {
            return true;
        }
        let shed = shed_tail(&mut view.refinements, 0, over);
        view.refinements_truncated |= shed;
        shed
    });
    Ok(view)
}

/// One citation as D9 prints it: the citing item whole in reach, else its stub line.
async fn citation_view<S: WorkerStore>(
    slugs: &mut ForeignSlugs<'_, S>,
    row: &CoverageRow,
) -> Result<CitationView, ReadRefusal> {
    let item = &row.item;
    let slug = slugs.slug(item.project_id).await?;
    Ok(if slugs.reach.contains(item.project_id) {
        CitationView::InReach {
            kind: row.kind,
            key: slugs.reach.canonical_key(item.project_id, &slug, &item.key),
            title: one_line_title(&item.title),
            state: item.state(),
            resolution: row.resolution,
            stamped_version: row.requirement_version,
            suspect: row.suspect,
        }
    } else {
        CitationView::Stub {
            kind: row.kind,
            stub: stub_line(&format!("{slug}:{}", item.key), &item.title, item.state()),
            stamped_version: row.requirement_version,
            suspect: row.suspect,
        }
    })
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{Value, json};

    use super::*;
    use crate::fixtures::ids;
    use crate::model::{
        ItemId, ItemKindId, NewItem, NewRequirement, NewRequirementArea, Priority,
        RequirementAreaId, RequirementId, WorkspaceId, WorkspaceProject,
    };
    use crate::prompt::render::stub_line;
    use crate::reads::{ITEM_QUERY_LIMIT_DEFAULT, READ_BUDGET, json_text_len};
    use crate::store::{MemStore, WriteStore};

    const W_ORCH_1_BODY: &str = "The orchestrator runs every item through its graph.";
    const R_ENT_3_BODY: &str = "An item key resolves across the workspace.";

    async fn reach(store: &MemStore, home: ProjectId, ws: Option<WorkspaceId>) -> ReadReach {
        WorkerStore::read_reach(store, home, ws)
            .await
            .expect("a fixture project")
    }

    async fn platform(store: &MemStore) -> ReadReach {
        reach(store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await
    }

    fn query(limit: u8) -> RequirementQuery {
        RequirementQuery {
            text: None,
            states: None,
            project: None,
            limit,
            cursor: None,
        }
    }

    fn new_requirement(body: &str, refines_id: Option<RequirementId>) -> NewRequirement {
        NewRequirement {
            id: RequirementId::new(),
            body: body.to_owned(),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: None,
            refines_id,
        }
    }

    /// Creates area `ORCH` in `scope_row` and mints its `W-ORCH-1`.
    async fn mint_workspace_requirement(store: &MemStore, scope_row: ProjectId) -> Requirement {
        let area = store
            .create_requirement_area(NewRequirementArea {
                id: RequirementAreaId::new(),
                project_id: scope_row,
                code: "ORCH".to_owned(),
                title: "Orchestration".to_owned(),
                description: String::new(),
                position: 0,
            })
            .await
            .expect("the ORCH area");
        let row = store
            .mint_requirement(area.id, new_requirement(W_ORCH_1_BODY, None))
            .await
            .expect("W-ORCH-1");
        assert_eq!(row.key, "W-ORCH-1");
        row
    }

    /// `@platform`'s `W-ORCH-1` and htui's `R-ENT-3` refining it.
    async fn tree(store: &MemStore) -> (Requirement, Requirement) {
        let parent = mint_workspace_requirement(store, ids::PROJECT_SCOPE_PLATFORM).await;
        let child = store
            .mint_requirement(
                ids::AREA_ENT,
                new_requirement(R_ENT_3_BODY, Some(parent.id)),
            )
            .await
            .expect("R-ENT-3");
        assert_eq!(child.key, "R-ENT-3");
        (parent, child)
    }

    fn new_item(kind_id: ItemKindId, title: &str) -> NewItem {
        NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        }
    }

    fn refused_text(result: Result<impl core::fmt::Debug, ReadRefusal>) -> String {
        match result {
            Err(refusal) => refusal.to_string(),
            Ok(answer) => panic!("expected a refusal, got {answer:?}"),
        }
    }

    async fn read_json(store: &MemStore, reach: &ReadReach, key: &str) -> Value {
        let view = requirement_read(store, reach, key)
            .await
            .unwrap_or_else(|refusal| panic!("`{key}`: {refusal}"));
        serde_json::to_value(&view).expect("a view serialises")
    }

    fn keys(page: &RequirementPage) -> Vec<&str> {
        page.requirements
            .iter()
            .map(|row| row.key.as_str())
            .collect()
    }

    #[tokio::test]
    async fn resolve_requirement_reads_bare_qualified_and_workspace_keys() {
        let store = MemStore::demo();
        let (orch, _) = tree(&store).await;
        let htui = platform(&store).await;
        let agy = reach(&store, ids::PROJECT_AGY, None).await;
        for (reach, key, expected) in [
            (&htui, "R-ENT-1", ids::REQ_ENT_1),
            (&htui, "htui:R-STO-1", ids::REQ_STO_1),
            (&agy, "htui:R-ENT-1", ids::REQ_ENT_1),
            (&htui, "W-ORCH-1", orch.id),
            (&agy, "W-ORCH-1", orch.id),
            (&htui, "@platform:W-ORCH-1", orch.id),
        ] {
            let row = resolve_requirement(&store, reach, key)
                .await
                .unwrap_or_else(|refusal| panic!("`{key}`: {refusal}"));
            assert_eq!(row.id, expected, "`{key}`");
        }
        let scope = reach(&store, ids::PROJECT_SCOPE_PLATFORM, None).await;
        let row = resolve_requirement(&store, &scope, "W-ORCH-1")
            .await
            .expect("a bare W- key from the scope row itself");
        assert_eq!(row.id, orch.id);
    }

    #[tokio::test]
    async fn resolve_requirement_refuses_bad_shapes_missing_and_out_of_reach_keys_alike() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        for key in ["r-ent-1", "ENT-1", "htui:FEAT-1", "R-ENT-01", ""] {
            assert_eq!(
                refused_text(resolve_requirement(&store, &reach, key).await),
                format!("invalid arguments: {key} is not a requirement key"),
                "`{key}`"
            );
        }
        for key in [
            "R-ENT-9",
            "vulkan-tutorials:R-ENT-1",
            "agy:R-ENT-1",
            "W-ORCH-1",
        ] {
            assert_eq!(
                refused_text(resolve_requirement(&store, &reach, key).await),
                format!("out of scope: {key} is not a requirement of this workspace"),
                "`{key}`"
            );
        }
    }

    #[tokio::test]
    async fn resolve_requirement_refuses_an_ambiguous_bare_workspace_key() {
        let store = MemStore::demo();
        let (platform_orch, _) = tree(&store).await;
        let graphics_orch = mint_workspace_requirement(&store, ids::PROJECT_SCOPE_GRAPHICS).await;
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_HTUI,
                position: 5,
            })
            .await
            .expect("htui joins Graphics");
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        assert_eq!(
            refused_text(resolve_requirement(&store, &reach, "W-ORCH-1").await),
            "invalid arguments: W-ORCH-1 is in several workspaces; name it as \
             @graphics:W-ORCH-1 or @platform:W-ORCH-1"
        );
        for (key, expected) in [
            ("@graphics:W-ORCH-1", graphics_orch.id),
            ("@platform:W-ORCH-1", platform_orch.id),
        ] {
            let row = resolve_requirement(&store, &reach, key)
                .await
                .unwrap_or_else(|refusal| panic!("`{key}`: {refusal}"));
            assert_eq!(row.id, expected, "`{key}`");
        }
    }

    #[tokio::test]
    async fn requirement_query_lists_the_reach_in_list_order_and_pages() {
        let store = MemStore::demo();
        tree(&store).await;
        let reach = platform(&store).await;
        let all = requirement_query(&store, &reach, &query(ITEM_QUERY_LIMIT_MAX))
            .await
            .expect("every requirement");
        assert_eq!(
            keys(&all),
            [
                "R-ENT-1",
                "R-ENT-2",
                "R-ENT-3",
                "R-STO-1",
                "@platform:W-ORCH-1",
                "@platform:W-PLT-1",
                "@platform:W-PLT-1.1",
                "agy:R-DRV-1",
                "agy:R-DRV-1.1",
                "agy:R-DRV-1.2",
            ],
            "htui in list order, then the platform scope row, then agy; a child after its parent"
        );
        assert_eq!(all.total, 10);
        assert_eq!(all.next_cursor, None);
        assert_eq!(
            serde_json::to_value(&all.requirements[2]).expect("a row serialises"),
            json!({
                "key": "R-ENT-3",
                "project": "htui",
                "state": "active",
                "priority": "must",
                "summary": R_ENT_3_BODY,
            })
        );
        assert_eq!(all.requirements[4].project, "@platform");

        let first = requirement_query(&store, &reach, &query(2))
            .await
            .expect("page 1");
        assert_eq!(first.requirements, all.requirements[..2]);
        assert_eq!(first.total, 10);
        assert_eq!(first.next_cursor.as_deref(), Some("q:2"));
        let second = requirement_query(
            &store,
            &reach,
            &RequirementQuery {
                cursor: first.next_cursor,
                ..query(2)
            },
        )
        .await
        .expect("page 2");
        assert_eq!(second.requirements, all.requirements[2..4]);
        assert_eq!(second.next_cursor.as_deref(), Some("q:4"));
        let last = requirement_query(
            &store,
            &reach,
            &RequirementQuery {
                cursor: Some("q:8".to_owned()),
                ..query(2)
            },
        )
        .await
        .expect("the last page");
        assert_eq!(last.requirements, all.requirements[8..]);
        assert_eq!(last.next_cursor, None);
    }

    #[tokio::test]
    async fn requirement_query_filters_key_and_body_text() {
        let store = MemStore::demo();
        tree(&store).await;
        let reach = platform(&store).await;
        for (text, expected) in [
            ("postgres", vec!["R-STO-1"]),
            ("  ent-2 ", vec!["R-ENT-2"]),
            ("ORCHESTRATOR", vec!["@platform:W-ORCH-1"]),
            ("people", vec![]),
        ] {
            let page = requirement_query(
                &store,
                &reach,
                &RequirementQuery {
                    text: Some(text.to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
            )
            .await
            .unwrap_or_else(|refusal| panic!("`{text}`: {refusal}"));
            assert_eq!(keys(&page), expected, "`{text}`");
            assert_eq!(page.total, expected.len(), "`{text}`");
        }
    }

    #[tokio::test]
    async fn requirement_query_lists_withdrawn_marked_and_filters_by_state() {
        let store = MemStore::demo();
        store
            .withdraw_requirement(ids::REQ_ENT_2, 1, ids::HTUI_FEAT_3, ids::USER, None)
            .await
            .expect("R-ENT-2 withdrawn");
        let reach = platform(&store).await;
        let all = requirement_query(&store, &reach, &query(ITEM_QUERY_LIMIT_DEFAULT))
            .await
            .expect("every requirement");
        assert_eq!(
            keys(&all),
            [
                "R-ENT-1",
                "R-ENT-2",
                "R-STO-1",
                "@platform:W-PLT-1",
                "@platform:W-PLT-1.1",
                "agy:R-DRV-1",
                "agy:R-DRV-1.1",
                "agy:R-DRV-1.2",
            ]
        );
        let withdrawn = serde_json::to_value(&all.requirements[1]).expect("a row serialises");
        assert_eq!(withdrawn["state"], "withdrawn");
        for (states, expected) in [
            (
                vec![RequirementState::Active],
                vec![
                    "R-ENT-1",
                    "R-STO-1",
                    "@platform:W-PLT-1",
                    "@platform:W-PLT-1.1",
                    "agy:R-DRV-1",
                    "agy:R-DRV-1.1",
                    "agy:R-DRV-1.2",
                ],
            ),
            (vec![RequirementState::Withdrawn], vec!["R-ENT-2"]),
        ] {
            let page = requirement_query(
                &store,
                &reach,
                &RequirementQuery {
                    states: Some(states.clone()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
            )
            .await
            .expect("a state filter");
            assert_eq!(keys(&page), expected, "{states:?}");
        }
    }

    #[tokio::test]
    async fn requirement_query_narrows_to_a_project_slug() {
        let store = MemStore::demo();
        tree(&store).await;
        let reach = platform(&store).await;
        for (slug, expected) in [
            (
                "@platform",
                vec![
                    "@platform:W-ORCH-1",
                    "@platform:W-PLT-1",
                    "@platform:W-PLT-1.1",
                ],
            ),
            ("htui", vec!["R-ENT-1", "R-ENT-2", "R-ENT-3", "R-STO-1"]),
            ("agy", vec!["agy:R-DRV-1", "agy:R-DRV-1.1", "agy:R-DRV-1.2"]),
        ] {
            let page = requirement_query(
                &store,
                &reach,
                &RequirementQuery {
                    project: Some(slug.to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
            )
            .await
            .unwrap_or_else(|refusal| panic!("`{slug}`: {refusal}"));
            assert_eq!(keys(&page), expected, "`{slug}`");
        }
        assert_eq!(
            refused_text(
                requirement_query(
                    &store,
                    &reach,
                    &RequirementQuery {
                        project: Some("vulkan-tutorials".to_owned()),
                        ..query(ITEM_QUERY_LIMIT_DEFAULT)
                    },
                )
                .await
            ),
            "out of scope: project vulkan-tutorials is not in this workspace"
        );
    }

    #[tokio::test]
    async fn requirement_query_refuses_blank_text_bad_limit_and_a_foreign_cursor() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        for (bad, expected) in [
            (
                RequirementQuery {
                    text: Some("  ".to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
                "invalid arguments: text is empty",
            ),
            (
                RequirementQuery {
                    text: Some("a\0b".to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
                "invalid arguments: text may not contain NUL",
            ),
            (query(0), "invalid arguments: limit is 1 to 50"),
            (
                query(ITEM_QUERY_LIMIT_MAX + 1),
                "invalid arguments: limit is 1 to 50",
            ),
            (
                RequirementQuery {
                    cursor: Some("notes:1".to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
                "invalid arguments: unknown cursor",
            ),
            (
                RequirementQuery {
                    cursor: Some("q:".to_owned()),
                    ..query(ITEM_QUERY_LIMIT_DEFAULT)
                },
                "invalid arguments: unknown cursor",
            ),
        ] {
            assert_eq!(
                refused_text(requirement_query(&store, &reach, &bad).await),
                expected,
                "{bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn requirement_read_returns_every_stored_citation_kind() {
        let store = MemStore::demo();
        store
            .withdraw_requirement(ids::REQ_ENT_2, 1, ids::HTUI_FEAT_3, ids::USER, None)
            .await
            .expect("R-ENT-2 withdrawn");
        store
            .cite(
                ids::HTUI_FEAT_3,
                ids::REQ_STO_1,
                CitationKind::Reserves,
                None,
            )
            .await
            .expect("FEAT-3 reserves R-STO-1");
        let reach = platform(&store).await;
        let mut kinds = BTreeSet::new();
        for key in ["R-ENT-1", "R-STO-1", "R-ENT-2"] {
            let view = read_json(&store, &reach, key).await;
            let citations = view["citations"].as_array().expect("citations");
            assert_eq!(view["citations_total"], citations.len(), "`{key}`");
            for citation in citations {
                kinds.insert(citation["kind"].as_str().expect("a kind").to_owned());
            }
        }
        assert_eq!(
            kinds,
            ["addresses", "amends", "reserves", "withdraws"]
                .map(str::to_owned)
                .into(),
            "every kind the store holds today"
        );

        let ent_1 = read_json(&store, &reach, "R-ENT-1").await;
        assert_eq!(ent_1["key"], "R-ENT-1");
        assert_eq!(ent_1["project"], "htui");
        assert_eq!(ent_1["version"], 2);
        assert_eq!(ent_1["rationale"], "Keys are what people type.");
        assert!(ent_1.get("body_truncated").is_none());
        assert!(ent_1.get("refines").is_none());
        assert_eq!(ent_1["refinements"], json!([]));
        let ana_1 = &ent_1["citations"][0];
        assert_eq!(ana_1["kind"], "addresses");
        assert_eq!(ana_1["key"], "ANA-1");
        assert_eq!(ana_1["stamped_version"], 1);
        assert_eq!(ana_1["suspect"], true);
        assert_eq!(ent_1["citations"][1]["kind"], "amends");
        assert_eq!(ent_1["citations"][1]["key"], "ANA-2");
        assert_eq!(ent_1["citations"][1]["suspect"], false);

        let ent_2 = read_json(&store, &reach, "R-ENT-2").await;
        assert_eq!(ent_2["state"], "withdrawn");
        assert_eq!(
            ent_2["citations"]
                .as_array()
                .expect("citations")
                .iter()
                .map(|citation| (citation["kind"].clone(), citation["key"].clone()))
                .collect::<Vec<_>>(),
            [(json!("withdraws"), json!("FEAT-3"))],
            "the tombstoned FEAT-2 reserves is not listed"
        );
    }

    #[tokio::test]
    async fn requirement_read_shows_the_tree_and_hides_out_of_reach_text() {
        let store = MemStore::demo();
        tree(&store).await;
        store
            .cite(
                ids::VULKAN_FEAT_1,
                ids::REQ_STO_1,
                CitationKind::Addresses,
                None,
            )
            .await
            .expect("vulkan's FEAT-1 addresses R-STO-1");
        let reach = platform(&store).await;

        let orch = read_json(&store, &reach, "@platform:W-ORCH-1").await;
        assert_eq!(orch["key"], "@platform:W-ORCH-1");
        assert_eq!(orch["project"], "@platform");
        assert_eq!(
            orch["refinements"],
            json!([{"key": "R-ENT-3", "state": "active", "summary": R_ENT_3_BODY}])
        );
        let ent_3 = read_json(&store, &reach, "R-ENT-3").await;
        assert_eq!(
            ent_3["refines"],
            json!({"key": "@platform:W-ORCH-1", "state": "active"})
        );

        let vulkan = WorkerStore::requirement_coverage(&store, ids::REQ_STO_1)
            .await
            .expect("R-STO-1's coverage")
            .into_iter()
            .find(|row| row.item.id == ids::VULKAN_FEAT_1)
            .expect("the vulkan citation");
        let sto_1 = read_json(&store, &reach, "R-STO-1").await;
        let stub = sto_1["citations"]
            .as_array()
            .expect("citations")
            .iter()
            .find(|citation| citation.get("stub").is_some())
            .expect("the out-of-reach citation is a stub");
        assert_eq!(
            stub,
            &json!({
                "kind": "addresses",
                "stub": stub_line("vulkan-tutorials:FEAT-1", &vulkan.item.title, vulkan.item.state()),
                "stamped_version": 1,
                "suspect": false,
            })
        );
    }

    #[tokio::test]
    async fn requirement_read_caps_text_and_citations_within_the_read_budget() {
        let store = MemStore::demo();
        let long = "requirement text ".repeat(20 * 1024 / 17 + 1);
        let row = store
            .mint_requirement(
                ids::AREA_STO,
                NewRequirement {
                    rationale: long.clone(),
                    ..new_requirement(&long, None)
                },
            )
            .await
            .expect("a long requirement");
        for n in 0..60 {
            store
                .mint_requirement(
                    ids::AREA_STO,
                    new_requirement(&format!("{n} {}", "child text ".repeat(20)), Some(row.id)),
                )
                .await
                .expect("a child");
        }
        let title = "a citing item with a title as long as one line allows ".repeat(3);
        for _ in 0..120 {
            let item = store
                .mint_item(new_item(ids::KIND_HTUI_FEAT, &title))
                .await
                .expect("a citing item");
            store
                .cite(item.id, row.id, CitationKind::Addresses, None)
                .await
                .expect("a citation");
        }
        let reach = platform(&store).await;
        let view = requirement_read(&store, &reach, &row.key)
            .await
            .expect("the long requirement");
        assert!(view.body_truncated && view.rationale_truncated);
        // 8192 bytes land inside a `text`: the cut backs out of it (R1 M-1).
        assert_eq!(view.body.len(), REQUIREMENT_TEXT_BYTES - 3);
        assert!(long.starts_with(&view.body) && view.body.ends_with("requirement "));
        assert_eq!(view.rationale, view.body);
        assert_eq!(view.refinements.len(), REFINEMENTS_MAX);
        assert_eq!(view.citations.len(), CITATIONS_MAX);
        assert_eq!(view.citations_total, 120);
        let bytes = serde_json::to_vec(&view).expect("a view serialises").len();
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");
    }

    #[tokio::test]
    async fn requirement_read_trims_to_the_read_budget_however_the_text_escapes() {
        let store = MemStore::demo();
        // 8 JSON bytes for every 2 of text: a newline and a control char.
        let escaping = "\n\u{1}".repeat(10 * 1024);
        let row = store
            .mint_requirement(
                ids::AREA_STO,
                NewRequirement {
                    rationale: escaping.clone(),
                    ..new_requirement(&escaping, None)
                },
            )
            .await
            .expect("an escaping requirement");
        let line = "\u{1}".repeat(200);
        for _ in 0..60 {
            store
                .mint_requirement(ids::AREA_STO, new_requirement(&line, Some(row.id)))
                .await
                .expect("a child");
        }
        for _ in 0..120 {
            let item = store
                .mint_item(new_item(ids::KIND_HTUI_FEAT, &line))
                .await
                .expect("a citing item");
            store
                .cite(item.id, row.id, CitationKind::Addresses, None)
                .await
                .expect("a citation");
        }
        let reach = platform(&store).await;
        let view = requirement_read(&store, &reach, &row.key)
            .await
            .expect("the escaping requirement");
        let bytes = serde_json::to_vec(&view).expect("a view serialises").len();
        assert!(bytes <= READ_BUDGET, "{bytes} bytes");
        assert!(view.body_truncated && view.rationale_truncated);
        assert!(json_text_len(&view.body) <= REQUIREMENT_TEXT_BYTES);
        assert!(json_text_len(&view.rationale) <= REQUIREMENT_TEXT_BYTES);
        assert!(escaping.starts_with(&view.body));
        assert_eq!(view.citations_total, 120);
        assert!(
            view.citations.len() < CITATIONS_MAX,
            "{}",
            view.citations.len()
        );
        assert!(view.refinements_truncated);
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(json["refinements_truncated"], true);
    }
}
