//! The read reach of an agent session (MOD-112 M1, plan D1-D2).
//!
//! D1: a session's `ToolScope` carries its project and, for an engine run, its workspace; the
//! host resolves the two into a [`ReadReach`] with one store read
//! ([`WorkerStore::read_reach`](crate::store::WorkerStore::read_reach)) at each read call. D2:
//! the reach is the session's own project first, then every project of the workspaces it spans,
//! each once, in a fixed order both stores answer alike.

use serde::{Deserialize, Serialize};

use crate::model::ids::{ProjectId, WorkspaceId};
use crate::model::scope::Scope;

/// One project a [`ReadReach`] spans, with the slug a qualified key names it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachProject {
    /// `project.id`.
    pub id: ProjectId,
    /// `project.slug`; a workspace's scope row's is `@<workspace slug>`.
    pub slug: String,
}

/// The projects an agent session may read (MOD-112 M1 D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadReach {
    /// The session's project: bare keys resolve here; always `projects[0]`.
    pub home: ProjectId,
    /// The workspaces the reach spans, in `WorkspaceId` order; empty for a project in none.
    pub workspaces: Vec<WorkspaceId>,
    /// `home`, then per workspace its scope row and its members by `workspace_project.position`,
    /// each project once (first place kept).
    pub projects: Vec<ReachProject>,
}

impl ReadReach {
    /// Builds a reach from a store's unordered answer, so every store orders it alike (D2).
    ///
    /// `workspaces` are the workspaces the reach spans (sorted and deduplicated here); each of
    /// `rows` is `(workspace, position, project)`, where a `None` position is the workspace's
    /// scope row, which lists before its members. Members order by position, then by id bytes;
    /// a row of a workspace not in `workspaces` is ignored, and a project already listed keeps
    /// its first place.
    #[must_use]
    pub fn assemble(
        home: ReachProject,
        mut workspaces: Vec<WorkspaceId>,
        mut rows: Vec<(WorkspaceId, Option<i32>, ReachProject)>,
    ) -> Self {
        workspaces.sort_unstable();
        workspaces.dedup();
        rows.sort_by(|left, right| {
            (left.0, left.1, left.2.id).cmp(&(right.0, right.1, right.2.id))
        });
        let mut projects = vec![home.clone()];
        for workspace in &workspaces {
            for (_, _, project) in rows.iter().filter(|row| row.0 == *workspace) {
                if !projects.iter().any(|known| known.id == project.id) {
                    projects.push(project.clone());
                }
            }
        }
        Self {
            home: home.id,
            workspaces,
            projects,
        }
    }

    /// Whether `project` is one of the reach's projects.
    #[must_use]
    pub fn contains(&self, project: ProjectId) -> bool {
        self.projects.iter().any(|known| known.id == project)
    }

    /// The slug of `project`, `None` when the reach does not span it.
    #[must_use]
    pub fn slug(&self, project: ProjectId) -> Option<&str> {
        self.projects
            .iter()
            .find(|known| known.id == project)
            .map(|known| known.slug.as_str())
    }

    /// The reach's project ids, in reach order.
    #[must_use]
    pub fn project_ids(&self) -> Vec<ProjectId> {
        self.projects.iter().map(|known| known.id).collect()
    }

    /// `Scope { workspace_id: workspaces[0] or the nil id, project_ids() }` for
    /// [`ReadStore::items`](crate::store::ReadStore::items), which reads only `project_ids`; the
    /// nil id is the "nil startup workspace" precedent of the TUI's vector sync.
    #[must_use]
    pub fn scope(&self) -> Scope {
        Scope {
            workspace_id: self
                .workspaces
                .first()
                .copied()
                .unwrap_or_else(|| WorkspaceId::from_uuid(uuid::Uuid::nil())),
            project_ids: self.project_ids(),
        }
    }

    /// `KEY` when `project == home`, else `<slug>:KEY` (a scope row's slug is `@ws`, so
    /// `@ws:KEY`).
    #[must_use]
    pub fn canonical_key(&self, project: ProjectId, slug: &str, key: &str) -> String {
        if project == self.home {
            key.to_owned()
        } else {
            format!("{slug}:{key}")
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{ReachProject, ReadReach};
    use crate::model::ids::{ProjectId, WorkspaceId};

    fn project(n: u128, slug: &str) -> ReachProject {
        ReachProject {
            id: ProjectId::from_uuid(Uuid::from_u128(n)),
            slug: slug.to_owned(),
        }
    }

    fn workspace(n: u128) -> WorkspaceId {
        WorkspaceId::from_uuid(Uuid::from_u128(n))
    }

    /// htui at home, in workspace 1 (scope row `@platform`, members htui and agy).
    fn platform() -> ReadReach {
        ReadReach::assemble(
            project(1, "htui"),
            vec![workspace(1)],
            vec![
                (workspace(1), Some(1), project(2, "agy")),
                (workspace(1), Some(0), project(1, "htui")),
                (workspace(1), None, project(9, "@platform")),
            ],
        )
    }

    #[test]
    fn assemble_lists_home_then_scope_rows_then_members_each_once() {
        let reach = ReadReach::assemble(
            project(3, "vulkan"),
            vec![workspace(2), workspace(1), workspace(2)],
            vec![
                (workspace(2), Some(0), project(3, "vulkan")),
                (workspace(2), None, project(8, "@graphics")),
                (workspace(1), Some(5), project(3, "vulkan")),
                (workspace(1), Some(0), project(1, "htui")),
                (workspace(1), Some(0), project(2, "agy")),
                (workspace(1), None, project(9, "@platform")),
                (workspace(7), None, project(70, "@elsewhere")),
            ],
        );
        assert_eq!(reach.workspaces, vec![workspace(1), workspace(2)]);
        let slugs: Vec<&str> = reach.projects.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, ["vulkan", "@platform", "htui", "agy", "@graphics"]);
    }

    #[test]
    fn contains_and_slug_answer_only_the_reach() {
        let reach = platform();
        assert!(reach.contains(project(2, "agy").id));
        assert!(reach.contains(project(9, "").id));
        assert!(!reach.contains(project(3, "").id));
        assert_eq!(reach.slug(project(9, "").id), Some("@platform"));
        assert_eq!(reach.slug(project(3, "").id), None);
        assert_eq!(
            reach.project_ids(),
            vec![project(1, "").id, project(9, "").id, project(2, "").id]
        );
    }

    #[test]
    fn canonical_key_is_bare_at_home_and_qualified_elsewhere() {
        let reach = platform();
        assert_eq!(
            reach.canonical_key(project(1, "").id, "htui", "FEAT-1"),
            "FEAT-1"
        );
        assert_eq!(
            reach.canonical_key(project(2, "").id, "agy", "FEAT-1"),
            "agy:FEAT-1"
        );
        assert_eq!(
            reach.canonical_key(project(9, "").id, "@platform", "REQ-1"),
            "@platform:REQ-1"
        );
    }

    #[test]
    fn scope_takes_the_first_workspace_or_the_nil_id() {
        let reach = platform();
        let scope = reach.scope();
        assert_eq!(scope.workspace_id, workspace(1));
        assert_eq!(scope.project_ids, reach.project_ids());

        let alone = ReadReach::assemble(project(3, "vulkan"), Vec::new(), Vec::new());
        assert_eq!(alone.projects, vec![project(3, "vulkan")]);
        let scope = alone.scope();
        assert_eq!(scope.workspace_id, WorkspaceId::from_uuid(Uuid::nil()));
        assert_eq!(scope.project_ids, vec![project(3, "").id]);
    }
}
