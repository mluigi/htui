//! The `workspaces` topic of `read`.

use super::*;

/// The reads `Backend` dispatches over that are not [`ReadStore`] methods.
///
/// ANA-9 §6.1 is quoted verbatim in `htui_core::store::traits` and has none of them, so they stay
/// inherent - the same signatures `MemStore` and (from T3) `CacheStore` carry, which is what
/// lets `Backend` dispatch over three arms without a fourth trait (MOD-1 blueprint B.7).
///
/// MOD-2's `agents` is inherent for a second reason on top of that one: `agent` and `agent_box`
/// are absent from the mirrored table list (`docs/ANA-9.md` §4.4), so `CacheStore` could not
/// answer it at all and `Backend::agents` refuses while offline (MOD-2 plan D3, D14).
impl PgStore {
    /// Every workspace with its projects, ordered by name then by `workspace_project.position`.
    ///
    /// One statement with two `LEFT JOIN`s, grouped in Rust: a workspace with no projects still
    /// gets a row, and grouping by the id rather than by adjacency keeps the result correct even
    /// if two workspaces share a name.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        let rows = sqlx::query!(
            r#"
            SELECT w.id   AS "workspace_id: htui_core::model::WorkspaceId",
                   w.slug,
                   w.name,
                   p.id    AS "project_id?: ProjectId",
                   p.slug  AS "project_slug?",
                   p.name  AS "project_name?",
                   wp.position AS "position?"
              FROM workspace w
              LEFT JOIN workspace_project wp ON wp.workspace_id = w.id
              LEFT JOIN project p            ON p.id = wp.project_id
             ORDER BY w.name, wp.position
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut summaries: Vec<WorkspaceSummary> = Vec::new();
        for row in rows {
            let index = match summaries
                .iter()
                .position(|ws| ws.workspace_id == row.workspace_id)
            {
                Some(index) => index,
                None => {
                    summaries.push(WorkspaceSummary {
                        workspace_id: row.workspace_id,
                        slug: row.slug,
                        name: row.name,
                        projects: Vec::new(),
                    });
                    summaries.len() - 1
                }
            };
            if let (Some(project_id), Some(slug), Some(name), Some(position)) = (
                row.project_id,
                row.project_slug,
                row.project_name,
                row.position,
            ) && let Some(summary) = summaries.get_mut(index)
            {
                summary.projects.push(ProjectRef {
                    project_id,
                    slug,
                    name,
                    position,
                });
            }
        }
        Ok(summaries)
    }

    /// This box's row, projected for the top bar.
    ///
    /// This box is always a machine, and `chk_box_os_family` holds a machine's `os_family` non-NULL
    /// (MOD-130 M1, D13), hence the `!` on the nullable column.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_info(&self) -> Result<Option<BoxInfo>> {
        sqlx::query_as!(
            BoxInfo,
            r#"
            -- Positional binding, so the order here is `BoxInfo`'s, not the table's. The two tag
            -- arrays are both `Vec<String>` and adjacent: transposing them type-checks and binds
            -- silently, which is why `pg_criteria.rs::the_0003_columns_reach_the_projections`
            -- seeds two *different* sets and names which is which (blueprint §3.5, T1 audit A-5).
            SELECT id            AS "box_id: htui_core::model::BoxId",
                   hostname,
                   os_family     AS "os_family!: htui_core::model::OsFamily",
                   probed_tags,
                   declared_tags,
                   settings
              FROM box WHERE id = $1
            "#,
            self.this_box.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The scope's projects, ordered by `workspace_project.position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn projects(&self, scope: &Scope) -> Result<Vec<ProjectRef>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let projects = project_uuids(scope);
        sqlx::query_as!(
            ProjectRef,
            r#"
            SELECT p.id AS "project_id: ProjectId", p.slug, p.name, wp.position
              FROM workspace_project wp JOIN project p ON p.id = wp.project_id
             WHERE wp.workspace_id = $1 AND p.id = ANY($2)
             ORDER BY wp.position
            "#,
            scope.workspace_id.as_uuid(),
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The agent registry, ordered by `agent.name`, each row carrying **this box's** `agent_box`
    /// when there is one (MOD-2 plan D3, `docs/ANA-4.md` §4.1).
    ///
    /// One statement with a `LEFT JOIN` narrowed to `this_box` in the join condition rather than
    /// in the `WHERE`, so an agent that has never been probed here still gets a row with
    /// `on_box: None` - which is what the Settings tab renders as "not probed". `user_off` is the
    /// joined row's per-box switch (MOD-23 plan D242), `false` when there is no row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn agents(&self) -> Result<Vec<AgentSummary>> {
        let rows = sqlx::query!(
            r#"
            SELECT a.id            AS "id: AgentId",
                   a.name,
                   a.transport     AS "transport: htui_core::model::Transport",
                   a.launch,
                   a.models,
                   a.default_model,
                   a.billing       AS "billing: htui_core::model::Billing",
                   a.enabled,
                   a.settings,
                   a.created_at,
                   a.updated_at,
                   ab.box_id       AS "box_id?: htui_core::model::BoxId",
                   ab.enabled      AS "box_enabled?",
                   ab.version      AS "box_version?",
                   ab.path         AS "box_path?",
                   ab.probed_at    AS "box_probed_at?",
                   ab.quota        AS "box_quota?",
                   ab.quota_at     AS "box_quota_at?",
                   ab.updated_at   AS "box_updated_at?",
                   ab.probe        AS "box_probe?",
                   ab.user_off     AS "box_user_off?"
              FROM agent a
              LEFT JOIN agent_box ab ON ab.agent_id = a.id AND ab.box_id = $1
             ORDER BY a.name
            "#,
            self.this_box.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let agent = Agent {
                    id: row.id,
                    name: row.name,
                    transport: row.transport,
                    launch: row.launch,
                    models: row.models,
                    default_model: row.default_model,
                    billing: row.billing,
                    enabled: row.enabled,
                    settings: row.settings,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                };
                let on_box = match (row.box_id, row.box_enabled, row.box_updated_at) {
                    (Some(box_id), Some(enabled), Some(updated_at)) => Some(AgentBox {
                        agent_id: agent.id,
                        box_id,
                        enabled,
                        version: row.box_version,
                        path: row.box_path,
                        probed_at: row.box_probed_at,
                        quota: row.box_quota,
                        quota_at: row.box_quota_at,
                        updated_at,
                        probe: row.box_probe,
                    }),
                    _ => None,
                };
                AgentSummary {
                    agent,
                    on_box,
                    user_off: row.box_user_off.unwrap_or(false),
                }
            })
            .collect())
    }

    /// One `item_kind` row, or `None` when no row has that id.
    ///
    /// The prompt's `{{item}}` section names the kind and `item` carries only `kind_id`; §6.1
    /// returns the kind nowhere, so the assembler's caller reads it here (blueprint E-6).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn item_kind(&self, id: ItemKindId) -> Result<Option<ItemKind>> {
        sqlx::query_as!(
            ItemKind,
            r#"
            SELECT id               AS "id: ItemKindId",
                   project_id       AS "project_id: ProjectId",
                   prefix,
                   name,
                   description,
                   default_graph_id AS "default_graph_id: htui_core::model::StepGraphId",
                   position,
                   updated_at
              FROM item_kind WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every `agent_box` row of one box, in `agent_id` byte order.
    ///
    /// Postgres compares `uuid` as its sixteen bytes, which is `Uuid`'s own `Ord`, so the bare
    /// `ORDER BY` is `MemStore`'s `sort_by_key` and needs no collation.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        sqlx::query_as!(
            AgentBox,
            r#"
            SELECT agent_id AS "agent_id: htui_core::model::AgentId",
                   box_id   AS "box_id: BoxId",
                   enabled,
                   version,
                   path,
                   probed_at,
                   quota,
                   quota_at,
                   updated_at,
                   probe
              FROM agent_box
             WHERE box_id = $1
             ORDER BY agent_id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One whole `box` row, unlike [`box_info`](PgStore::box_info)'s three-column top-bar
    /// projection: §4.7's admission reads `settings` and `R-ORCH-10`'s matching reads both tag
    /// lists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        sqlx::query_as!(
            BoxRow,
            r#"
            SELECT id             AS "id: BoxId",
                   user_id        AS "user_id: htui_core::model::UserId",
                   hostname,
                   os_family      AS "os_family: htui_core::model::OsFamily",
                   os_version,
                   arch,
                   cpu,
                   ram_mb,
                   gpu_present,
                   gpu_vendor,
                   htui_version,
                   probed_tags,
                   declared_tags,
                   quirks,
                   settings,
                   registered_at,
                   last_seen_at,
                   last_probed_at,
                   updated_at,
                   edit_version,
                   kind           AS "kind: htui_core::model::BoxKind",
                   parent_box_id  AS "parent_box_id: BoxId"
              FROM box WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every repo checkout path on one box, in `repo_id` byte order (`R-BOX-4`).
    ///
    /// The other half of `repo_box_path_rows`, which reads the same
    /// table by `repo_id` for the repo editor; the orchestrator asks the opposite question.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        sqlx::query_as!(
            RepoBoxPath,
            r#"
            SELECT repo_id AS "repo_id: RepoId",
                   box_id  AS "box_id: BoxId",
                   local_path,
                   updated_at
              FROM repo_box_path
             WHERE box_id = $1
             ORDER BY repo_id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-15 milestone 1: the nine hierarchy reads of plan D1.
    //
    // They are [`WriteStore`](htui_core::store::WriteStore) methods, not inherent ones, so the
    // conformance suite can read back what it wrote on both backends — but the trait arm lives in
    // `pg/write.rs` with the other thirty, because one trait has one `impl` block. What is here is
    // the statement each arm delegates to, named as `MemStore`'s `State` readers are
    // (`workspace_project_rows`, `repo_rows`, ...) so the two sides read alike.
    //
    // `COLLATE "C"` wherever the documented order is bytes, for the reason
    // [`prompt_templates`](PgStore::prompt_templates) gives: `MemStore` sorts `name.as_bytes()` and
    // a bare `ORDER BY name` would follow the database's collation instead. `ORDER BY box_id` and
    // `project_id` need no collation — Postgres compares `uuid` as its sixteen bytes, which is
    // `Uuid`'s own `Ord`.
    // -------------------------------------------------------------------------------------------

    /// One `workspace` row, or `None` when no row has that id.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_row(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        sqlx::query_as!(
            Workspace,
            r#"
            SELECT id         AS "id: WorkspaceId",
                   slug,
                   name,
                   description,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM workspace WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A workspace's `workspace_project` links, ordered by `position` then `project_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_project_rows(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<WorkspaceProject>> {
        sqlx::query_as!(
            WorkspaceProject,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   project_id   AS "project_id: ProjectId",
                   position
              FROM workspace_project
             WHERE workspace_id = $1
             ORDER BY position, project_id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes (`R-BOX-4`).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_box_path_rows(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<WorkspaceBoxPath>> {
        sqlx::query_as!(
            WorkspaceBoxPath,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   box_id       AS "box_id: BoxId",
                   folder_path,
                   updated_at
              FROM workspace_box_path
             WHERE workspace_id = $1
             ORDER BY box_id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One `repo` row by id: the follow-up read that tells a spent token from an absent row after
    /// a compare-and-set touched nothing (plan D3).
    ///
    /// Not on the trait — nothing reads a repo by id but the writer that just failed to write it,
    /// and [`repo_rows`](PgStore::repo_rows) is what the editor lists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_row(&self, id: RepoId) -> Result<Option<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's live repos (MOD-106), ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_rows(&self, project: ProjectId) -> Result<Vec<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo
             WHERE project_id = $1 AND archived_at IS NULL
             ORDER BY name COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's repos, live and archived (MOD-106), ordered by `name` bytes, then
    /// `archived_at` (the live row, `NULL`, last), then id.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_rows_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo
             WHERE project_id = $1
             ORDER BY name COLLATE "C", archived_at NULLS LAST, id
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every box's checkout path for a repo, ordered by `box_id` bytes (`R-BOX-4`).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_box_path_rows(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        sqlx::query_as!(
            RepoBoxPath,
            r#"
            SELECT repo_id AS "repo_id: RepoId",
                   box_id  AS "box_id: BoxId",
                   local_path,
                   updated_at
              FROM repo_box_path
             WHERE repo_id = $1
             ORDER BY box_id
            "#,
            repo.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's kinds, ordered by `position` then `prefix` bytes; `position` is not unique.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn item_kind_rows(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        sqlx::query_as!(
            ItemKind,
            r#"
            SELECT id               AS "id: ItemKindId",
                   project_id       AS "project_id: ProjectId",
                   prefix,
                   name,
                   description,
                   default_graph_id AS "default_graph_id: StepGraphId",
                   position,
                   updated_at
              FROM item_kind
             WHERE project_id = $1
             ORDER BY position, prefix COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}
