//! The agent's workspace reads on Postgres (MOD-112 M1, plan D2-D5).
//!
//! Inherent on [`PgStore`], as `target_binding`'s reads are: `WorkerStore` is the only trait that
//! names them, and `htui_store::worker` forwards to these. Each is one `sqlx::query!` statement;
//! the reach's order is [`ReadReach::assemble`]'s, in Rust, so no collation decides it.

use htui_core::model::{ItemId, ProjectId, ReachProject, ReadReach, WorkspaceId};
use htui_core::store::{ReadStore, Result, StoreError};
use uuid::Uuid;

use super::PgStore;
use crate::error::map_sqlx;

impl PgStore {
    /// `WorkerStore::read_reach` (plan D2, D5): `home`'s row through [`ReadStore::project`], then
    /// one statement for the chosen workspaces with their scope rows and members. A chosen
    /// workspace with neither still spans (the `LEFT JOIN`); `$2` names the recorded workspace,
    /// or, when null, the set `link_reaches` measures (`home`'s `workspace_project` rows and, for
    /// a scope row, its own workspace).
    ///
    /// # Errors
    /// [`StoreError::NotFound`] (`entity: "project"`) when no project has the id `home`; the
    /// database's own failures.
    pub(crate) async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<ReadReach> {
        let home_row =
            ReadStore::project(self, home)
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: home.to_string(),
                })?;
        let rows = sqlx::query!(
            r#"
            SELECT w.id AS "workspace_id!: WorkspaceId",
                   m.project_id AS "project_id?: ProjectId",
                   m.slug AS "slug?",
                   m.position AS "position?"
              FROM workspace w
              LEFT JOIN (SELECT p.owner_workspace_id AS workspace_id, p.id AS project_id, p.slug,
                                NULL::integer AS position
                           FROM project p
                          WHERE p.owner_workspace_id IS NOT NULL
                         UNION ALL
                         SELECT wp.workspace_id, wp.project_id, p.slug, wp.position
                           FROM workspace_project wp
                           JOIN project p ON p.id = wp.project_id) m
                ON m.workspace_id = w.id
             WHERE ($2::uuid IS NOT NULL AND w.id = $2)
                OR ($2::uuid IS NULL
                    AND (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                   WHERE wp.project_id = $1)
                         OR w.id = (SELECT p.owner_workspace_id FROM project p
                                     WHERE p.id = $1)))
            "#,
            home.as_uuid(),
            workspace.map(WorkspaceId::as_uuid) as Option<Uuid>,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut workspaces = Vec::with_capacity(rows.len());
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            workspaces.push(row.workspace_id);
            let Some(id) = row.project_id else {
                continue; // A chosen workspace with no scope row and no member.
            };
            let slug = row.slug.ok_or_else(|| {
                StoreError::Backend(format!("read_reach: project {id} answered no slug"))
            })?;
            members.push((row.workspace_id, row.position, ReachProject { id, slug }));
        }
        Ok(ReadReach::assemble(
            ReachProject {
                id: home_row.id,
                slug: home_row.slug,
            },
            workspaces,
            members,
        ))
    }

    /// `WorkerStore::item_text_matches` (plan D3, D4): `position(lower(..) in lower(..))`, as
    /// `ItemFilter.text` reads, so `%` and `_` are plain characters and an empty needle matches
    /// every item. Case folds by the database's locale. A needle holding a NUL matches nothing
    /// before the query, which Postgres would fail on the parameter (`22021`), as `MemStore`
    /// answers it.
    ///
    /// # Errors
    /// The database's own failures.
    pub(crate) async fn item_text_matches(
        &self,
        projects: &[ProjectId],
        needle: &str,
    ) -> Result<Vec<ItemId>> {
        if projects.is_empty() || needle.contains('\0') {
            return Ok(Vec::new());
        }
        let asked: Vec<Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
        sqlx::query_scalar!(
            r#"
            SELECT i.id AS "id: ItemId"
              FROM item i
             WHERE i.project_id = ANY($1)
               AND (position(lower($2::text) in lower(i.key)) > 0
                 OR position(lower($2::text) in lower(i.title)) > 0
                 OR position(lower($2::text) in lower(i.body)) > 0)
            "#,
            &asked,
            needle,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}
