//! `State`'s workspaces, projects, repos, item kinds, graphs, phases and prompt templates.

use super::*;

impl State {
    // ---- MOD-15 milestone 1: the hierarchy (plan D1-D12) -------------------------------------
    //
    // The rules live here rather than in the trait arms below, for the reason `mint` and `update`
    // do: an arm is one line that takes the lock, so nothing that can refuse a write is spelled
    // twice, and `delete_reach` and `delete_project` share the one function that counts
    // (`project_reach`) rather than two that could drift apart.

    /// One phase row by id; `step_graph_phase` is a `Vec` because nothing looks it up by anything
    /// but `graph_id` and `position`.
    pub(super) fn phase(&self, id: PhaseId) -> Option<&StepGraphPhase> {
        self.phases.iter().find(|row| row.id == id)
    }

    /// [`State::phase`] for a writer.
    pub(super) fn phase_mut(&mut self, id: PhaseId) -> Option<&mut StepGraphPhase> {
        self.phases.iter_mut().find(|row| row.id == id)
    }

    /// The `app_user` a `created_by` column must reference; the FK's half of `require_author`.
    pub(super) fn require_user(&self, id: UserId, column: &str) -> Result<()> {
        require_author(id, column)?;
        if self.users.contains_key(&id) {
            return Ok(());
        }
        Err(StoreError::Constraint(format!(
            "{column} `{id}` references no app_user"
        )))
    }

    /// The workspace and its scope row (MOD-147 D7): `@<slug>`, type `workspace`, owned by the
    /// workspace and seeded with [`seed::WORKSPACE_KIND`] and the ten templates. Validate, then
    /// mutate, as [`Self::create_project`] does, so a refusal writes neither row.
    pub(super) fn create_workspace(
        &mut self,
        new: NewWorkspace,
        now: DateTime<Utc>,
    ) -> Result<Workspace> {
        self.require_user(new.created_by, "workspace.created_by")?;
        if self.workspaces.contains_key(&new.id) {
            return Err(StoreError::Constraint(format!(
                "workspace `{}` already exists",
                new.id
            )));
        }
        if self.workspaces.values().any(|row| row.slug == new.slug) {
            return Err(StoreError::Constraint(format!(
                "workspace.slug `{}` is taken",
                new.slug
            )));
        }
        let scope_slug = seed::scope_row_slug(&new.slug);
        // Unreachable while workspace slugs are unique and `@` slugs are reserved for scope rows
        // (D3), kept as the mirror of Postgres's backstop: `project.slug`'s unique index answers
        // `23505` for the scope row's insert (MOD-147 M1 R1).
        if self.projects.values().any(|row| row.slug == scope_slug) {
            return Err(StoreError::Constraint(format!(
                "project.slug `{scope_slug}` is taken"
            )));
        }
        let scope = Project {
            id: ProjectId::new(),
            slug: scope_slug,
            name: new.name.clone(),
            description: String::new(),
            project_type: seed::SCOPE_ROW_TYPE.to_owned(),
            owner_workspace_id: Some(new.id),
            secret_provider: None,
            secret_scope: None,
            settings: Value::Object(serde_json::Map::new()),
            target_id: None,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        let row = Workspace {
            id: new.id,
            slug: new.slug,
            name: new.name,
            description: new.description,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.workspaces.insert(row.id, row.clone());
        let scope_id = scope.id;
        self.projects.insert(scope_id, scope);
        self.seed_project(
            scope_id,
            std::slice::from_ref(&seed::WORKSPACE_KIND),
            row.created_by,
            now,
        );
        Ok(row)
    }

    /// Compare-and-set on `workspace.updated_at` (D3).
    pub(super) fn update_workspace(
        &mut self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Workspace>> {
        let current = self
            .workspaces
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "workspace",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(slug) = &patch.slug
            && self
                .workspaces
                .values()
                .any(|row| row.id != id && row.slug == *slug)
        {
            return Err(StoreError::Constraint(format!(
                "workspace.slug `{slug}` is taken"
            )));
        }
        let renames = patch.slug.is_some() || patch.name.is_some();
        let row = self
            .workspaces
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(slug) = patch.slug {
            row.slug = slug;
        }
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        row.updated_at = now;
        let row = row.clone();
        // MOD-147 D7: a slug or name edit renames the scope row in the same write.
        if renames
            && let Some(scope) = self
                .projects
                .values_mut()
                .find(|project| project.owner_workspace_id == Some(id))
        {
            scope.slug = seed::scope_row_slug(&row.slug);
            scope.name.clone_from(&row.name);
            scope.updated_at = now;
        }
        Ok(CasOutcome::Applied(row))
    }

    /// Inserts or repositions a link; the PK is `(workspace_id, project_id)` and there is no
    /// `updated_at` to compare (D3). A scope row is refused first (MOD-147 D4), as Postgres's
    /// pre-read refuses it.
    pub(super) fn upsert_workspace_project(&mut self, link: &WorkspaceProject) -> Result<()> {
        if let Some(scope) = self
            .projects
            .get(&link.project_id)
            .filter(|row| row.owner_workspace_id.is_some())
        {
            return Err(StoreError::Constraint(scope_row_joins_no_workspace(
                &scope.slug,
            )));
        }
        if !self.workspaces.contains_key(&link.workspace_id) {
            return Err(StoreError::Constraint(format!(
                "workspace_project.workspace_id `{}` references no workspace",
                link.workspace_id
            )));
        }
        if !self.projects.contains_key(&link.project_id) {
            return Err(StoreError::Constraint(format!(
                "workspace_project.project_id `{}` references no project",
                link.project_id
            )));
        }
        match self
            .workspace_projects
            .iter_mut()
            .find(|row| row.workspace_id == link.workspace_id && row.project_id == link.project_id)
        {
            Some(row) => row.position = link.position,
            None => self.workspace_projects.push(link.clone()),
        }
        Ok(())
    }

    /// Removes one link. The project survives it (D4).
    pub(super) fn remove_workspace_project(
        &mut self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()> {
        let before = self.workspace_projects.len();
        self.workspace_projects
            .retain(|row| !(row.workspace_id == workspace && row.project_id == project));
        if self.workspace_projects.len() == before {
            return Err(StoreError::NotFound {
                entity: "workspace_project",
                id: format!("{workspace}/{project}"),
            });
        }
        // MOD-117 M2 plan D4: the link's components and uses go with it (`ON DELETE CASCADE`).
        self.drop_member_components(Some(workspace), project);
        Ok(())
    }

    /// A workspace's links, ordered by `position` then `project_id` bytes.
    pub(super) fn workspace_project_rows(&self, workspace: WorkspaceId) -> Vec<WorkspaceProject> {
        let mut rows: Vec<WorkspaceProject> = self
            .workspace_projects
            .iter()
            .filter(|row| row.workspace_id == workspace)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.position
                .cmp(&right.position)
                .then_with(|| left.project_id.cmp(&right.project_id))
        });
        rows
    }

    /// Inserts or replaces this box's root path; one writer per `(workspace_id, box_id)`, so the
    /// replace needs no token either (`R-BOX-4`).
    pub(super) fn upsert_workspace_box_path(
        &mut self,
        path: &WorkspaceBoxPath,
        now: DateTime<Utc>,
    ) -> Result<()> {
        if !self.workspaces.contains_key(&path.workspace_id) {
            return Err(StoreError::Constraint(format!(
                "workspace_box_path.workspace_id `{}` references no workspace",
                path.workspace_id
            )));
        }
        if !self.boxes.contains_key(&path.box_id) {
            return Err(StoreError::Constraint(format!(
                "workspace_box_path.box_id `{}` references no box",
                path.box_id
            )));
        }
        let mut row = path.clone();
        row.updated_at = now;
        match self
            .workspace_box_paths
            .iter_mut()
            .find(|held| held.workspace_id == path.workspace_id && held.box_id == path.box_id)
        {
            Some(held) => *held = row,
            None => self.workspace_box_paths.push(row),
        }
        Ok(())
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    pub(super) fn workspace_box_path_rows(&self, workspace: WorkspaceId) -> Vec<WorkspaceBoxPath> {
        let mut rows: Vec<WorkspaceBoxPath> = self
            .workspace_box_paths
            .iter()
            .filter(|row| row.workspace_id == workspace)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.box_id);
        rows
    }

    /// A project with `settings = {}` and no secret provider (M1 D9), plus the forty-nine rows
    /// `seed` gives every project — five graphs, fifteen phases, their fourteen default edges
    /// (MOD-137 D9), five kinds, ten templates (M2 D4).
    ///
    /// Validate, then mutate: `require_user`, the duplicate id and the duplicate slug all fire
    /// before the first insert, and nothing after it can fail — the rows come from `seed::KINDS`
    /// and `DEFAULT_TEMPLATES`, whose self-consistency is the `seed` module's unit tests' to
    /// prove, not this fn's to re-check (D5). None of `create_step_graph`, `create_phase` or
    /// `create_item_kind` is called: each validates against the maps and a refusal midway would
    /// leave a half-seeded project. `item_key_counter` is untouched; `mint` creates the row
    /// lazily. `settings` stays `{}`: `set_setting` is that column's only writer.
    pub(super) fn create_project(
        &mut self,
        new: NewProject,
        now: DateTime<Utc>,
    ) -> Result<Project> {
        // MOD-147 D3: `@` is a scope row's, judged before anything is read.
        if let Some(refusal) = project_slug_refusal(&new.slug) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "project.created_by")?;
        if self.projects.contains_key(&new.id) {
            return Err(StoreError::Constraint(format!(
                "project `{}` already exists",
                new.id
            )));
        }
        if self.projects.values().any(|row| row.slug == new.slug) {
            return Err(StoreError::Constraint(format!(
                "project.slug `{}` is taken",
                new.slug
            )));
        }

        let created_by = new.created_by;
        let row = Project {
            id: new.id,
            slug: new.slug,
            name: new.name,
            description: new.description,
            project_type: seed::DEFAULT_PROJECT_TYPE.to_owned(),
            owner_workspace_id: None,
            secret_provider: None,
            secret_scope: None,
            settings: Value::Object(serde_json::Map::new()),
            target_id: None,
            created_by,
            created_at: now,
            updated_at: now,
        };
        let project_id = row.id;
        self.projects.insert(project_id, row.clone());
        self.seed_project(project_id, &seed::KINDS, created_by, now);
        Ok(row)
    }

    /// A project's seed (MOD-147 D5 parameterises the kinds): per kind its default graph, the
    /// graph's phases and default edges (MOD-137 D9) and the kind at its index in `kinds`; then
    /// all ten `DEFAULT_TEMPLATES` whatever `kinds` is. Infallible: the rows come from `seed`'s
    /// self-consistent tables, so the callers validate before and call this last.
    pub(super) fn seed_project(
        &mut self,
        project_id: ProjectId,
        kinds: &[seed::KindSeed],
        created_by: UserId,
        now: DateTime<Utc>,
    ) {
        for (position, kind) in kinds.iter().enumerate() {
            let graph = seed::graph_row(StepGraphId::new(), project_id, kind, now);
            let graph_id = graph.id;
            self.graphs.insert(graph_id, graph);
            let rows: Vec<StepGraphPhase> = kind
                .phases
                .iter()
                .enumerate()
                .map(|(phase_position, phase)| {
                    seed::phase_row(PhaseId::new(), graph_id, phase_position as i32, phase, now)
                })
                .collect();
            // MOD-137 D9: the implied topology as edges, the rule 0020's backfill applies.
            for edge in seed::default_edges(&rows, EdgeId::new) {
                self.edges.insert(edge.id, edge);
            }
            self.phases.extend(rows);
            let kind_row = seed::kind_row(
                ItemKindId::new(),
                project_id,
                graph_id,
                position as i32,
                kind,
                now,
            );
            self.kinds.insert(kind_row.id, kind_row);
        }
        for (name, _, body) in &DEFAULT_TEMPLATES {
            self.templates.push(seed::template_row(
                PromptTemplateId::new(),
                project_id,
                name,
                body,
                created_by,
                now,
            ));
        }
    }

    /// Compare-and-set on `project.updated_at`; `settings` is not this writer's (D8).
    pub(super) fn update_project(
        &mut self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Project>> {
        // MOD-147 D3: a `@` slug is refused before anything is read, as on create.
        if let Some(refusal) = patch.slug.as_deref().and_then(project_slug_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        let current = self
            .projects
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // MOD-147 D3: a scope row's slug follows its workspace's (Postgres's
        // `chk_project_scope_slug` refuses any user-form slug on it).
        if patch.slug.is_some() && current.owner_workspace_id.is_some() {
            return Err(StoreError::Constraint(scope_row_slug_is_fixed(
                &current.slug,
            )));
        }
        if let Some(slug) = &patch.slug
            && self
                .projects
                .values()
                .any(|row| row.id != id && row.slug == *slug)
        {
            return Err(StoreError::Constraint(format!(
                "project.slug `{slug}` is taken"
            )));
        }
        let row = self
            .projects
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(slug) = patch.slug {
            row.slug = slug;
        }
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        if let Some(secret) = patch.secret {
            (row.secret_provider, row.secret_scope) = match secret {
                Some(scope) => (
                    Some(crate::secret::INFISICAL.to_owned()),
                    Some(scope.to_column()),
                ),
                None => (None, None),
            };
        }
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// Clears the project's current primary repo, `except` the row being written (D10).
    pub(super) fn demote_primary_repos(
        &mut self,
        project: ProjectId,
        except: RepoId,
        now: DateTime<Utc>,
    ) {
        for row in self
            .repos
            .values_mut()
            .filter(|row| row.id != except && row.project_id == project && row.is_primary)
        {
            row.is_primary = false;
            row.updated_at = now;
        }
    }

    /// MOD-106 P4: `trg_repo_one_primary`'s rule for `project`, in its words: no live repos, or
    /// exactly one live primary. Checked at the end of every repo write; a correct write path
    /// never trips it.
    pub(super) fn check_one_primary(&self, project: ProjectId) -> Result<()> {
        let live = self
            .repos
            .values()
            .filter(|row| row.project_id == project && row.is_live());
        let (count, primaries) = live.fold((0_u64, 0_u64), |(count, primaries), row| {
            (count + 1, primaries + u64::from(row.is_primary))
        });
        if count > 0 && primaries != 1 {
            return Err(StoreError::Constraint(format!(
                "trg_repo_one_primary: project {project} has {count} live repos and {primaries} \
                 primaries"
            )));
        }
        Ok(())
    }

    /// Runs a repo write of `project` and then [`State::check_one_primary`], putting the repo
    /// map back when the check refuses: `PgStore`'s deferred trigger rolls the transaction back.
    pub(super) fn checked_repo_write<T>(
        &mut self,
        project: ProjectId,
        write: impl FnOnce(&mut Self) -> T,
    ) -> Result<T> {
        let saved = self.repos.clone();
        let out = write(self);
        if let Err(refusal) = self.check_one_primary(project) {
            self.repos = saved;
            return Err(refusal);
        }
        Ok(out)
    }

    /// Whether `project` has a live repo named `name` other than `except`.
    pub(super) fn live_repo_name_taken(
        &self,
        project: ProjectId,
        name: &str,
        except: Option<RepoId>,
    ) -> bool {
        self.repos.values().any(|row| {
            Some(row.id) != except && row.project_id == project && row.is_live() && row.name == name
        })
    }

    pub(super) fn create_repo(&mut self, new: NewRepo, now: DateTime<Utc>) -> Result<Repo> {
        if let Some(refusal) = crate::store::traits::new_repo_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::Constraint(format!(
                "repo.project_id `{}` references no project",
                new.project_id
            )));
        }
        if self.repos.contains_key(&new.id) {
            return Err(StoreError::Constraint(format!(
                "repo `{}` already exists",
                new.id
            )));
        }
        if self.live_repo_name_taken(new.project_id, &new.name, None) {
            return Err(StoreError::Constraint(format!(
                "repo.name `{}` is taken in project `{}`",
                new.name, new.project_id
            )));
        }
        // MOD-106 P4: the project's first live repo is primary whatever the flag says.
        let first = !self
            .repos
            .values()
            .any(|row| row.project_id == new.project_id && row.is_live());
        let is_primary = new.is_primary || first;
        let project = new.project_id;
        self.checked_repo_write(project, |state| {
            if is_primary {
                state.demote_primary_repos(new.project_id, new.id, now);
            }
            let row = Repo {
                id: new.id,
                project_id: new.project_id,
                name: new.name,
                vcs: new.vcs,
                remote_url: new.remote_url,
                default_branch: new.default_branch,
                is_primary,
                archived_at: None,
                // MOD-133 D2: a repo is created on its project's default.
                integrate: None,
                created_at: now,
                updated_at: now,
            };
            state.repos.insert(row.id, row.clone());
            row
        })
    }

    /// Compare-and-set on `repo.updated_at`; promoting this row demotes the other primary in the
    /// same lock, so `uq_repo_primary` is never momentarily violated (D10).
    pub(super) fn update_repo(
        &mut self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Repo>> {
        let current = self
            .repos
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "repo",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = crate::store::traits::repo_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(name) = &patch.name
            && self.live_repo_name_taken(current.project_id, name, Some(id))
        {
            return Err(StoreError::Constraint(format!(
                "repo.name `{name}` is taken in project `{}`",
                current.project_id
            )));
        }
        self.checked_repo_write(current.project_id, |state| {
            if patch.is_primary == Some(true) {
                state.demote_primary_repos(current.project_id, id, now);
            }
            let row = state
                .repos
                .get_mut(&id)
                .expect("the row was read a statement ago under the same lock");
            if let Some(name) = patch.name {
                row.name = name;
            }
            if let Some(remote_url) = patch.remote_url {
                row.remote_url = remote_url;
            }
            if let Some(default_branch) = patch.default_branch {
                row.default_branch = Some(default_branch);
            }
            if let Some(is_primary) = patch.is_primary {
                row.is_primary = is_primary;
            }
            if let Some(integrate) = patch.integrate {
                row.integrate = integrate;
            }
            row.updated_at = now;
            CasOutcome::Applied(row.clone())
        })
    }

    /// [`WriteStore::archive_repo`] (MOD-106 P4): the checks in the contract's order, then the
    /// archive and, for the primary, the successor's promotion, under one lock.
    pub(super) fn archive_repo(
        &mut self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Repo>> {
        use crate::store::traits::{repo_archived, repo_in_use, successor_not_live};

        let current = self
            .repos
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "repo",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if !current.is_live() {
            return Err(StoreError::Constraint(repo_archived(&current.name)));
        }
        if let Some(next) = successor
            && (next == id
                || !self
                    .repos
                    .get(&next)
                    .is_some_and(|row| row.project_id == current.project_id && row.is_live()))
        {
            return Err(StoreError::Constraint(successor_not_live(next)));
        }
        let holders = self
            .runs
            .values()
            .filter(|run| {
                run.project_id == current.project_id
                    && run.status.is_active()
                    && run.repo_scope.contains(&id)
            })
            .count();
        if holders > 0 {
            return Err(StoreError::Constraint(repo_in_use(
                &current.name,
                holders as u64,
            )));
        }
        let heir = if current.is_primary {
            successor.or_else(|| {
                self.repos
                    .values()
                    .filter(|row| {
                        row.id != id && row.project_id == current.project_id && row.is_live()
                    })
                    .min_by_key(|row| (row.created_at, row.id))
                    .map(|row| row.id)
            })
        } else {
            None
        };
        self.checked_repo_write(current.project_id, |state| {
            let row = state
                .repos
                .get_mut(&id)
                .expect("the row was read a statement ago under the same lock");
            row.is_primary = false;
            row.archived_at = Some(now);
            row.updated_at = now;
            let archived = row.clone();
            if let Some(heir) = heir
                && let Some(next) = state.repos.get_mut(&heir)
            {
                next.is_primary = true;
                next.updated_at = now;
            }
            CasOutcome::Applied(archived)
        })
    }

    /// A project's live repos (MOD-106), ordered by `name` bytes.
    pub(super) fn repo_rows(&self, project: ProjectId) -> Vec<Repo> {
        let mut rows: Vec<Repo> = self
            .repos
            .values()
            .filter(|row| row.project_id == project && row.is_live())
            .cloned()
            .collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// A project's repos, live and archived (MOD-106), ordered by `name` bytes, then
    /// `archived_at` with the live row last (Postgres' `NULLS LAST`), then id.
    pub(super) fn repo_rows_with_archived(&self, project: ProjectId) -> Vec<Repo> {
        let mut rows: Vec<Repo> = self
            .repos
            .values()
            .filter(|row| row.project_id == project)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.name
                .as_bytes()
                .cmp(right.name.as_bytes())
                .then_with(|| left.archived_at.is_none().cmp(&right.archived_at.is_none()))
                .then_with(|| left.archived_at.cmp(&right.archived_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        rows
    }

    /// The two foreign keys of `repo_box_path`, repo first, then box: the checks both writers
    /// share, so their sentences cannot drift.
    pub(super) fn check_repo_box_path_ids(&self, path: &RepoBoxPath) -> Result<()> {
        if !self.repos.contains_key(&path.repo_id) {
            return Err(StoreError::Constraint(format!(
                "repo_box_path.repo_id `{}` references no repo",
                path.repo_id
            )));
        }
        if !self.boxes.contains_key(&path.box_id) {
            return Err(StoreError::Constraint(format!(
                "repo_box_path.box_id `{}` references no box",
                path.box_id
            )));
        }
        Ok(())
    }

    /// Inserts or replaces this box's checkout path (`R-BOX-4`).
    pub(super) fn upsert_repo_box_path(
        &mut self,
        path: &RepoBoxPath,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.check_repo_box_path_ids(path)?;
        let mut row = path.clone();
        row.updated_at = now;
        match self
            .repo_box_paths
            .iter_mut()
            .find(|held| held.repo_id == path.repo_id && held.box_id == path.box_id)
        {
            Some(held) => *held = row,
            None => self.repo_box_paths.push(row),
        }
        Ok(())
    }

    /// `WriteStore::infer_repo_box_path`'s twin (MOD-7 milestone 4, D104): the same two existence
    /// checks as `upsert_repo_box_path`, in the same order and with the same sentences, then a push
    /// only when no row holds `(repo_id, box_id)`. Answers whether it pushed.
    pub(super) fn infer_repo_box_path(
        &mut self,
        path: &RepoBoxPath,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.check_repo_box_path_ids(path)?;
        if self
            .repo_box_paths
            .iter()
            .any(|held| held.repo_id == path.repo_id && held.box_id == path.box_id)
        {
            return Ok(false);
        }
        let mut row = path.clone();
        row.updated_at = now;
        self.repo_box_paths.push(row);
        Ok(true)
    }

    /// Every box's checkout path for a repo, ordered by `box_id` bytes.
    pub(super) fn repo_box_path_rows(&self, repo: RepoId) -> Vec<RepoBoxPath> {
        let mut rows: Vec<RepoBoxPath> = self
            .repo_box_paths
            .iter()
            .filter(|row| row.repo_id == repo)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.box_id);
        rows
    }

    /// The three `item_kind` rules the schema cannot express on its own (D11): the prefix CHECK in
    /// words, `(project, prefix)` and `(project, name)` uniqueness, and a `default_graph_id` the
    /// kind's project may use (MOD-138 D12, [`graph_usable_by`]): its own, a workspace's that
    /// holds it, or the library's. `graph` is `None` when an update leaves the graph as it is: an
    /// unchanged graph is not re-checked, so a kind keeps a workspace graph its project has left
    /// (A7), as an item does. MOD-147 D5: when `prefix_moved` (a create, or an update changing the
    /// prefix), a scope row's kind may not take a prefix a current member's kind uses, checked
    /// before the graph ([`workspace_prefix_taken`]).
    pub(super) fn check_item_kind(
        &self,
        project: ProjectId,
        prefix: &str,
        name: &str,
        graph: Option<StepGraphId>,
        except: Option<ItemKindId>,
        prefix_moved: bool,
    ) -> Result<()> {
        if !ItemKind::prefix_is_valid(prefix) {
            return Err(StoreError::Constraint(invalid_prefix(prefix)));
        }
        if !self.projects.contains_key(&project) {
            return Err(StoreError::Constraint(format!(
                "item_kind.project_id `{project}` references no project"
            )));
        }
        if prefix_moved && let Some(member) = self.workspace_prefix_holder(project, prefix) {
            return Err(StoreError::Constraint(workspace_prefix_taken(
                prefix, &member,
            )));
        }
        if let Some(graph) = graph {
            let workspaces = self.workspaces_of(project);
            if self
                .graphs
                .get(&graph)
                .is_none_or(|row| !graph_usable_by(row.scope, project, &workspaces))
            {
                return Err(StoreError::Constraint(graph_not_usable(graph, project)));
            }
        }
        let clashes = |taken: &dyn Fn(&ItemKind) -> bool| {
            self.kinds
                .values()
                .any(|row| row.project_id == project && Some(row.id) != except && taken(row))
        };
        if clashes(&|row| row.prefix == prefix) {
            return Err(StoreError::Constraint(format!(
                "item_kind.prefix `{prefix}` is taken in project `{project}`"
            )));
        }
        if clashes(&|row| row.name == name) {
            return Err(StoreError::Constraint(format!(
                "item_kind.name `{name}` is taken in project `{project}`"
            )));
        }
        Ok(())
    }

    pub(super) fn create_item_kind(
        &mut self,
        new: NewItemKind,
        now: DateTime<Utc>,
    ) -> Result<ItemKind> {
        self.check_item_kind(
            new.project_id,
            &new.prefix,
            &new.name,
            Some(new.default_graph_id),
            None,
            true,
        )?;
        if self.kinds.contains_key(&new.id) {
            return Err(StoreError::Constraint(format!(
                "item_kind `{}` already exists",
                new.id
            )));
        }
        let row = ItemKind {
            id: new.id,
            project_id: new.project_id,
            prefix: new.prefix,
            name: new.name,
            description: new.description,
            default_graph_id: new.default_graph_id,
            position: new.position,
            updated_at: now,
        };
        self.kinds.insert(row.id, row.clone());
        Ok(row)
    }

    /// Compare-and-set on `item_kind.updated_at`. A prefix rename touches no `item` and no
    /// `item_key_counter`: the counter is keyed by `(project, prefix)`, so the next mint under the
    /// kind starts the new prefix at 1 and the old keys keep their text (PRD D12).
    pub(super) fn update_item_kind(
        &mut self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<ItemKind>> {
        let current = self
            .kinds
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_kind",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        self.check_item_kind(
            current.project_id,
            patch.prefix.as_deref().unwrap_or(&current.prefix),
            patch.name.as_deref().unwrap_or(&current.name),
            patch
                .default_graph_id
                .filter(|graph| *graph != current.default_graph_id),
            Some(id),
            patch
                .prefix
                .as_deref()
                .is_some_and(|prefix| prefix != current.prefix),
        )?;
        let row = self
            .kinds
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(prefix) = patch.prefix {
            row.prefix = prefix;
        }
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        if let Some(graph) = patch.default_graph_id {
            row.default_graph_id = graph;
        }
        if let Some(position) = patch.position {
            row.position = position;
        }
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// A project's kinds, ordered by `position` then `prefix` bytes; `position` is not unique.
    pub(super) fn item_kind_rows(&self, project: ProjectId) -> Vec<ItemKind> {
        let mut rows: Vec<ItemKind> = self
            .kinds
            .values()
            .filter(|row| row.project_id == project)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.position
                .cmp(&right.position)
                .then_with(|| left.prefix.as_bytes().cmp(right.prefix.as_bytes()))
        });
        rows
    }

    /// Deletes a kind nothing references, and names the count when something does (D6).
    pub(super) fn delete_item_kind(&mut self, id: ItemKindId) -> Result<()> {
        let kind = self.kinds.get(&id).ok_or_else(|| StoreError::NotFound {
            entity: "item_kind",
            id: id.to_string(),
        })?;
        let held = rows(self.items.values().filter(|row| row.kind_id == id).count());
        if held > 0 {
            return Err(StoreError::Constraint(item_kind_is_held(
                &kind.prefix,
                held,
            )));
        }
        self.kinds.remove(&id);
        // MOD-112 M5 D1: `item_draft.kind_id ... ON DELETE SET NULL`.
        for draft in self.drafts.iter_mut().filter(|row| row.kind_id == Some(id)) {
            draft.kind_id = None;
        }
        // MOD-127: `toolbox_binding.item_kind_id ... ON DELETE CASCADE`.
        self.skill_bindings
            .retain(|row| row.item_kind_id != Some(id));
        Ok(())
    }

    pub(super) fn create_step_graph(
        &mut self,
        new: NewStepGraph,
        now: DateTime<Utc>,
    ) -> Result<StepGraph> {
        match new.scope {
            GraphScope::Project(project) if !self.projects.contains_key(&project) => {
                return Err(StoreError::Constraint(references_no_row(
                    "step_graph.project_id",
                    project,
                    "project",
                )));
            }
            GraphScope::Workspace(workspace) if !self.workspaces.contains_key(&workspace) => {
                return Err(StoreError::Constraint(references_no_row(
                    "step_graph.workspace_id",
                    workspace,
                    "workspace",
                )));
            }
            _ => {}
        }
        if new.is_override && !matches!(new.scope, GraphScope::Project(_)) {
            return Err(StoreError::Constraint(override_outside_project(new.scope)));
        }
        if self.graphs.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("step_graph", new.id)));
        }
        if self
            .graphs
            .values()
            .any(|row| row.scope == new.scope && row.name == new.name)
        {
            return Err(StoreError::Constraint(graph_name_is_taken(
                &new.name, new.scope,
            )));
        }
        let row = StepGraph {
            id: new.id,
            scope: new.scope,
            name: new.name,
            description: new.description,
            is_override: new.is_override,
            revision: 0,
            target_id: None,
            created_at: now,
            updated_at: now,
        };
        self.graphs.insert(row.id, row.clone());
        Ok(row)
    }

    /// MOD-137 D5: one write to `graph`'s content: `revision + 1`, and `updated_at` moves as the
    /// Postgres trigger moves it. Called after the writer's last refusal.
    pub(super) fn bump_graph(&mut self, graph: StepGraphId, now: DateTime<Utc>) {
        if let Some(row) = self.graphs.get_mut(&graph) {
            row.revision += 1;
            row.updated_at = now;
        }
    }

    /// Compare-and-set on `step_graph.updated_at`.
    pub(super) fn update_step_graph(
        &mut self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<StepGraph>> {
        let current = self
            .graphs
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "step_graph",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(name) = &patch.name
            && self
                .graphs
                .values()
                .any(|row| row.id != id && row.scope == current.scope && row.name == *name)
        {
            return Err(StoreError::Constraint(graph_name_is_taken(
                name,
                current.scope,
            )));
        }
        let row = self
            .graphs
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        row.revision += 1;
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// A project's graphs, ordered by `name` bytes.
    pub(super) fn step_graph_rows(&self, project: ProjectId) -> Vec<StepGraph> {
        let mut rows: Vec<StepGraph> = self
            .graphs
            .values()
            .filter(|row| row.scope == GraphScope::Project(project))
            .cloned()
            .collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// MOD-138 D12: the `workspace_id` of every `workspace_project` row of `project`. MOD-147 D7:
    /// and a scope row's own workspace (a scope row joins no workspace, so the two never overlap).
    pub(super) fn workspaces_of(&self, project: ProjectId) -> Vec<WorkspaceId> {
        self.workspace_projects
            .iter()
            .filter(|row| row.project_id == project)
            .map(|row| row.workspace_id)
            .chain(
                self.projects
                    .get(&project)
                    .and_then(|row| row.owner_workspace_id),
            )
            .collect()
    }

    /// MOD-147 D8: the `workspace_id` a run or queue entry of `project` stores
    /// ([`run_workspace_for`] over its `owner_workspace_id`); another workspace on a scope row is
    /// `Constraint(scope_row_run_workspace(..))`. An unknown project keeps `asked` (its foreign key
    /// answers later).
    pub(super) fn run_workspace(
        &self,
        project: ProjectId,
        asked: Option<WorkspaceId>,
    ) -> Result<Option<WorkspaceId>> {
        let row = self.projects.get(&project);
        run_workspace_for(row.and_then(|row| row.owner_workspace_id), asked).map_err(|asked| {
            let slug = row.map_or_else(|| project.to_string(), |row| row.slug.clone());
            StoreError::Constraint(scope_row_run_workspace(&slug, asked))
        })
    }

    /// MOD-147 D3: whether a step of `from` may link to an item of `to`: the same project, or
    /// `to` is the scope row or a member of a workspace in `workspaces_of(from)`.
    pub(super) fn link_reaches(&self, from: ProjectId, to: ProjectId) -> bool {
        from == to
            || self.workspaces_of(from).iter().any(|ws| {
                self.scope_row_of(*ws) == Some(to)
                    || self
                        .workspace_projects
                        .iter()
                        .any(|m| m.workspace_id == *ws && m.project_id == to)
            })
    }

    /// MOD-150 D4: the `to` of `from`'s live `kind` link other than `to`, if any.
    pub(super) fn live_other(&self, from: ItemId, kind: LinkKind, to: ItemId) -> Option<ItemId> {
        self.links
            .iter()
            .find(|row| {
                row.deleted_at.is_none()
                    && row.kind == kind
                    && row.from_item_id == from
                    && row.to_item_id != to
            })
            .map(|row| row.to_item_id)
    }

    /// MOD-150 D2: walks live `parent` links level by level from `start` (level 1), upward
    /// (`from` -> `to`) or downward (`to` -> `from`), at most `MAX_PARENT_DEPTH + 1` levels.
    /// Answers the levels reached and whether `seek` was among the items reached. This mirrors
    /// PgStore's recursive CTEs row for row (a level is every item one more hop out), so both
    /// stores count the same depth even on data a backstop-skipping writer left inconsistent.
    pub(super) fn parent_walk(
        &self,
        start: ItemId,
        upward: bool,
        seek: Option<ItemId>,
    ) -> (usize, bool) {
        let cap = usize::from(MAX_PARENT_DEPTH) + 1;
        let mut level = vec![start];
        let mut levels = 1;
        let mut found = seek == Some(start);
        while levels < cap {
            let next: Vec<ItemId> = self
                .links
                .iter()
                .filter(|row| row.deleted_at.is_none() && row.kind == LinkKind::Parent)
                .filter_map(|row| {
                    let (near, far) = if upward {
                        (row.from_item_id, row.to_item_id)
                    } else {
                        (row.to_item_id, row.from_item_id)
                    };
                    level.contains(&near).then_some(far)
                })
                .collect();
            if next.is_empty() {
                break;
            }
            found |= seek.is_some_and(|item| next.contains(&item));
            level = next;
            levels += 1;
        }
        (levels, found)
    }

    /// MOD-147 D5: the slug of the first member (by `position`, then slug bytes) of the workspace
    /// whose scope row is `project` that has a kind with `prefix`; `None` for a user project.
    pub(super) fn workspace_prefix_holder(
        &self,
        project: ProjectId,
        prefix: &str,
    ) -> Option<String> {
        let workspace = self.projects.get(&project)?.owner_workspace_id?;
        self.workspace_projects
            .iter()
            .filter(|link| link.workspace_id == workspace)
            .filter(|link| {
                self.kinds
                    .values()
                    .any(|kind| kind.project_id == link.project_id && kind.prefix == prefix)
            })
            .filter_map(|link| {
                self.projects
                    .get(&link.project_id)
                    .map(|row| (link.position, row.slug.as_str()))
            })
            .min_by(|left, right| {
                left.0
                    .cmp(&right.0)
                    .then_with(|| left.1.as_bytes().cmp(right.1.as_bytes()))
            })
            .map(|(_, slug)| slug.to_owned())
    }

    /// MOD-138 D12 (A4): every graph `project` may use ([`graph_usable_by`]), ordered by scope
    /// (project, workspace, library), then `name` bytes, then id: `PgStore`'s `ORDER BY`.
    pub(super) fn usable_graph_rows(&self, project: ProjectId) -> Vec<StepGraph> {
        let workspaces = self.workspaces_of(project);
        let rank = |scope: GraphScope| match scope {
            GraphScope::Project(_) => 0_u8,
            GraphScope::Workspace(_) => 1,
            GraphScope::Library => 2,
        };
        let mut rows: Vec<StepGraph> = self
            .graphs
            .values()
            .filter(|row| graph_usable_by(row.scope, project, &workspaces))
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            rank(left.scope)
                .cmp(&rank(right.scope))
                .then_with(|| left.name.as_bytes().cmp(right.name.as_bytes()))
                .then_with(|| left.id.cmp(&right.id))
        });
        rows
    }

    /// The graph reference and the two uniqueness rules of `step_graph_phase` (D11); each caller
    /// checks the reserved-name rule first, where its own order puts it.
    pub(super) fn check_phase(
        &self,
        graph: StepGraphId,
        position: i32,
        name: &str,
        except: Option<PhaseId>,
    ) -> Result<()> {
        if !self.graphs.contains_key(&graph) {
            return Err(StoreError::Constraint(references_no_row(
                "step_graph_phase.graph_id",
                graph,
                "step_graph",
            )));
        }
        let clashes = |taken: &dyn Fn(&StepGraphPhase) -> bool| {
            self.phases
                .iter()
                .any(|row| row.graph_id == graph && Some(row.id) != except && taken(row))
        };
        if clashes(&|row| row.position == position) {
            return Err(StoreError::Constraint(phase_position_is_taken(
                position, graph,
            )));
        }
        if clashes(&|row| row.name == name) {
            return Err(StoreError::Constraint(phase_name_is_taken(name, graph)));
        }
        Ok(())
    }

    /// Inserts a whole phase row; the caller's `updated_at` is discarded for the store's clock.
    pub(super) fn create_phase(
        &mut self,
        phase: &StepGraphPhase,
        now: DateTime<Utc>,
    ) -> Result<StepGraphPhase> {
        // MOD-137 blueprint §T2.2's order: the reserved name, the node CHECKs, the graph, the
        // clashes, then the persona and agent references.
        if let Some(refusal) = phase_name_refusal(&phase.name) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = phase_row_refusal(phase) {
            return Err(StoreError::Constraint(refusal));
        }
        self.check_phase(phase.graph_id, phase.position, &phase.name, None)?;
        if self.phase(phase.id).is_some() {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_phase",
                phase.id,
            )));
        }
        // MOD-26 D5, MOD-137 §T2.2 steps 5-6: the three personas, then the three agents (MOD-141
        // M2 D2 adds the judge), after the clashes. `PgStore` decides both with pre-reads in this
        // order; its foreign-key triggers alone would fire planner_agent before integrate_persona.
        for (column, persona) in [
            ("step_graph_phase.persona_id", phase.persona_id),
            (
                "step_graph_phase.planner_persona_id",
                phase.planner_persona_id,
            ),
            (
                "step_graph_phase.integrate_persona_id",
                phase.integrate_persona_id,
            ),
        ] {
            if let Some(persona) = persona
                && !self.personas.contains_key(&persona)
            {
                return Err(StoreError::Constraint(references_no_row(
                    column, persona, "persona",
                )));
            }
        }
        for (column, agent) in [
            ("step_graph_phase.planner_agent_id", phase.planner_agent_id),
            (
                "step_graph_phase.integrate_agent_id",
                phase.integrate_agent_id,
            ),
            ("step_graph_phase.judge_agent_id", phase.judge_agent_id),
        ] {
            if let Some(agent) = agent
                && !self.agents.contains_key(&agent)
            {
                return Err(StoreError::Constraint(references_no_row(
                    column, agent, "agent",
                )));
            }
        }
        // MOD-143 R1 F3: `replace_graph`'s subgraph-reference rule, after the agents as there.
        if phase.subgraph_graph_id.is_some()
            && let Some(graph) = self.graphs.get(&phase.graph_id)
        {
            let body = GraphBody {
                graph: graph.clone(),
                nodes: vec![NodeBody {
                    phase: phase.clone(),
                    agents: Vec::new(),
                    parts: Vec::new(),
                }],
                edges: Vec::new(),
            };
            if let Some(refusal) = self.subgraph_ref_refusal(graph.scope, &body) {
                return Err(StoreError::Constraint(refusal));
            }
        }
        let before = self.phase_rows(phase.graph_id);
        let before_edges = self.graph_edge_rows(phase.graph_id);
        let mut row = phase.clone();
        row.updated_at = now;
        self.phases.push(row.clone());
        self.bump_graph(row.graph_id, now);
        let mut after = before.clone();
        after.push(row.clone());
        after.sort_by_key(|phase| phase.position);
        self.follow_default_edges(row.graph_id, &before, &before_edges, &after);
        Ok(row)
    }

    /// MOD-138 D7: [`default_edges_follow`] applied in place. `write()` has no rollback, so the
    /// writers call it after their last refusal; it cannot fail.
    pub(super) fn follow_default_edges(
        &mut self,
        graph: StepGraphId,
        before_phases: &[StepGraphPhase],
        before_edges: &[StepGraphEdge],
        after_phases: &[StepGraphPhase],
    ) {
        if let Some(edges) =
            default_edges_follow(before_phases, before_edges, after_phases, EdgeId::new)
        {
            self.edges.retain(|_, edge| edge.graph_id != graph);
            self.edges
                .extend(edges.into_iter().map(|edge| (edge.id, edge)));
        }
    }

    /// Inserts a phase's candidate rows, all or nothing (MOD-37 R-6): every refusal is decided
    /// before the first insert, and is a `Constraint` as `PgStore`'s is. An empty slice checks
    /// nothing.
    pub(super) fn create_phase_agents(
        &mut self,
        phase: PhaseId,
        agents: &[PhaseAgent],
        now: DateTime<Utc>,
    ) -> Result<()> {
        if agents.is_empty() {
            return Ok(());
        }
        if let Some(row) = agents.iter().find(|row| row.phase_id != phase) {
            return Err(StoreError::Constraint(row_names_another_phase(
                "phase_agent",
                row.phase_id,
                phase,
            )));
        }
        if self.phase(phase).is_none() {
            return Err(StoreError::Constraint(references_no_row(
                "phase_agent.phase_id",
                phase,
                "step_graph_phase",
            )));
        }
        let mut batch = HashSet::new();
        for row in agents {
            if !self.agents.contains_key(&row.agent_id) {
                return Err(StoreError::Constraint(references_no_row(
                    "phase_agent.agent_id",
                    row.agent_id,
                    "agent",
                )));
            }
            if self.phase_agents.contains_key(&(phase, row.position)) || !batch.insert(row.position)
            {
                return Err(StoreError::Constraint(already_exists(
                    "phase_agent",
                    format!("({phase}, {})", row.position),
                )));
            }
        }
        self.phase_agents.extend(
            agents
                .iter()
                .map(|row| ((row.phase_id, row.position), row.clone())),
        );
        if let Some(graph) = self.phase(phase).map(|row| row.graph_id) {
            self.bump_graph(graph, now);
        }
        Ok(())
    }

    /// A phase's `phase_agent` rows in `position` order, the map's own order.
    pub(super) fn phase_agents_of(&self, phase: PhaseId) -> Vec<PhaseAgent> {
        self.phase_agents
            .range((phase, i32::MIN)..=(phase, i32::MAX))
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// Compare-and-set on the phase's `updated_at` over [`PhasePatch`]'s six columns;
    /// `token_budget` is the `Phase` rung's and is not here (D8).
    pub(super) fn update_phase(
        &mut self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<StepGraphPhase>> {
        let current = self
            .phase(id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "step_graph_phase",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = patch.name.as_deref().and_then(phase_name_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        self.check_phase(
            current.graph_id,
            patch.position.unwrap_or(current.position),
            patch.name.as_deref().unwrap_or(&current.name),
            Some(id),
        )?;
        if let Some(Some(persona)) = patch.persona {
            self.require_persona(persona)?;
        }
        // MOD-138 D7: only `name` and `position` are columns of `default_edges` a patch can set
        // (`retry_limit` is `replace_graph`'s alone, blueprint F12).
        let shape = (patch.name.is_some() || patch.position.is_some()).then(|| {
            (
                self.phase_rows(current.graph_id),
                self.graph_edge_rows(current.graph_id),
            )
        });
        let row = self
            .phase_mut(id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(position) = patch.position {
            row.position = position;
        }
        if let Some(template_name) = patch.template_name {
            row.template_name = template_name;
        }
        if let Some(gate_hard) = patch.gate_hard {
            row.gate_hard = gate_hard;
        }
        if let Some(input_kinds) = patch.input_kinds {
            row.input_kinds = input_kinds;
        }
        if let Some(persona) = patch.persona {
            row.persona_id = persona;
        }
        row.updated_at = now;
        let row = row.clone();
        self.bump_graph(row.graph_id, now);
        if let Some((before, before_edges)) = shape {
            let mut after: Vec<StepGraphPhase> = before
                .iter()
                .map(|phase| {
                    if phase.id == id {
                        row.clone()
                    } else {
                        phase.clone()
                    }
                })
                .collect();
            after.sort_by_key(|phase| phase.position);
            self.follow_default_edges(row.graph_id, &before, &before_edges, &after);
        }
        Ok(CasOutcome::Applied(row))
    }

    /// A graph's phases, ordered by `position`, which is unique per graph.
    pub(super) fn phase_rows(&self, graph: StepGraphId) -> Vec<StepGraphPhase> {
        let mut rows: Vec<StepGraphPhase> = self
            .phases
            .iter()
            .filter(|row| row.graph_id == graph)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.position);
        rows
    }

    /// A phase's `phase_part` rows in `position` order, the map's own order (MOD-137 D8).
    pub(super) fn phase_parts_of(&self, phase: PhaseId) -> Vec<PhasePart> {
        self.phase_parts
            .range((phase, i32::MIN)..=(phase, i32::MAX))
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// A graph's edges by (from position, to position, kind bytes), blueprint §1.3.
    pub(super) fn graph_edge_rows(&self, graph: StepGraphId) -> Vec<StepGraphEdge> {
        let position = |phase: PhaseId| self.phase(phase).map_or(i32::MAX, |row| row.position);
        let mut rows: Vec<StepGraphEdge> = self
            .edges
            .values()
            .filter(|edge| edge.graph_id == graph)
            .cloned()
            .collect();
        rows.sort_by_cached_key(|edge| {
            (
                position(edge.from),
                position(edge.to),
                edge.kind.as_str().as_bytes(),
            )
        });
        rows
    }

    /// MOD-137 D10 (blueprint F10): the whole body `replace_graph` writes, as stored; `None` for
    /// an unknown graph.
    pub(super) fn graph_body(&self, graph: StepGraphId) -> Option<GraphBody> {
        let row = self.graphs.get(&graph)?.clone();
        let nodes = self
            .phase_rows(graph)
            .into_iter()
            .map(|phase| NodeBody {
                agents: self.phase_agents_of(phase.id),
                parts: self.phase_parts_of(phase.id),
                phase,
            })
            .collect();
        Some(GraphBody {
            graph: row,
            nodes,
            edges: self.graph_edge_rows(graph),
        })
    }

    /// MOD-143 S6: the first subgraph reference of `body` (a graph scoped `scope`) that names no
    /// graph, an override graph, or a graph `scope` cannot reach ([`subgraph_scope_reaches`]), in
    /// [`graph_body_graph_refs`] order; `None` when every one passes.
    pub(super) fn subgraph_ref_refusal(
        &self,
        scope: GraphScope,
        body: &GraphBody,
    ) -> Option<String> {
        let workspaces = match scope {
            GraphScope::Project(project) => self.workspaces_of(project),
            GraphScope::Workspace(_) | GraphScope::Library => Vec::new(),
        };
        graph_body_graph_refs(body)
            .into_iter()
            .find_map(|(column, child)| {
                let node = body
                    .nodes
                    .iter()
                    .find(|node| node.phase.subgraph_graph_id == Some(child))
                    .map_or("", |node| node.phase.name.as_str());
                let Some(row) = self.graphs.get(&child) else {
                    return Some(references_no_row(column, child, "step_graph"));
                };
                if row.is_override {
                    return Some(subgraph_graph_is_override(node, child));
                }
                (!subgraph_scope_reaches(scope, row.scope, &workspaces))
                    .then(|| subgraph_graph_out_of_scope(node, child))
            })
    }

    /// MOD-137 D10 (blueprint §T3.3): decide every refusal on the body and the state, in the
    /// trait's order, then mutate; `write()` has no rollback, so nothing below the last refusal
    /// can fail.
    pub(super) fn replace_graph(
        &mut self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<GraphBody>> {
        let (scope, revision) = self
            .graphs
            .get(&graph)
            .map(|row| (row.scope, row.revision))
            .ok_or_else(|| StoreError::NotFound {
                entity: "step_graph",
                id: graph.to_string(),
            })?;
        if revision != expected_revision {
            return Ok(CasOutcome::Stale(
                self.graph_body(graph)
                    .expect("the graph was read a statement ago under the same lock"),
            ));
        }
        if let Some(refusal) = graph_body_shape_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }
        if self
            .graphs
            .values()
            .any(|row| row.id != graph && row.scope == scope && row.name == body.graph.name)
        {
            return Err(StoreError::Constraint(graph_name_is_taken(
                &body.graph.name,
                scope,
            )));
        }
        if let Some(node) = body.nodes.iter().find(|node| {
            self.phase(node.phase.id)
                .is_some_and(|row| row.graph_id != graph)
        }) {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_phase",
                node.phase.id,
            )));
        }
        if let Some(edge) = body.edges.iter().find(|edge| {
            self.edges
                .get(&edge.id)
                .is_some_and(|row| row.graph_id != graph)
        }) {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_edge",
                edge.id,
            )));
        }
        if let Some((column, persona)) = body_persona_refs(&body)
            .into_iter()
            .find(|(_, persona)| !self.personas.contains_key(persona))
        {
            return Err(StoreError::Constraint(references_no_row(
                column, persona, "persona",
            )));
        }
        if let Some((column, agent)) = body_agent_refs(&body)
            .into_iter()
            .find(|(_, agent)| !self.agents.contains_key(agent))
        {
            return Err(StoreError::Constraint(references_no_row(
                column, agent, "agent",
            )));
        }
        if let Some(refusal) = self.subgraph_ref_refusal(scope, &body) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = graph_body_topology_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-138 D9: the shared walk validator, straight after the topology rules.
        if let Some(refusal) = graph_body_walk_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }

        // Mutate: nothing below can fail.
        let kept: HashSet<PhaseId> = body.nodes.iter().map(|node| node.phase.id).collect();
        let stored: HashSet<PhaseId> = self
            .phases
            .iter()
            .filter(|row| row.graph_id == graph)
            .map(|row| row.id)
            .collect();
        let removed: HashSet<PhaseId> = stored.difference(&kept).copied().collect();
        self.phase_agents
            .retain(|(phase, _), _| !stored.contains(phase));
        self.phase_parts
            .retain(|(phase, _), _| !stored.contains(phase));
        self.edges.retain(|_, edge| edge.graph_id != graph);
        self.skill_bindings
            .retain(|row| row.phase_id.is_none_or(|phase| !removed.contains(&phase)));
        self.phases.retain(|row| !removed.contains(&row.id));
        for node in body.nodes {
            let mut row = node.phase;
            row.updated_at = now;
            match self.phase_mut(row.id) {
                Some(slot) => *slot = row,
                None => self.phases.push(row),
            }
            self.phase_agents.extend(
                node.agents
                    .into_iter()
                    .map(|agent| ((agent.phase_id, agent.position), agent)),
            );
            self.phase_parts.extend(
                node.parts
                    .into_iter()
                    .map(|part| ((part.phase_id, part.position), part)),
            );
        }
        // Review R1 B-L1: a JSON `null` predicate is stored as none, as `PgStore` writes it.
        self.edges.extend(body.edges.into_iter().map(|edge| {
            let predicate = edge_predicate(&edge).cloned();
            (edge.id, StepGraphEdge { predicate, ..edge })
        }));
        let row = self
            .graphs
            .get_mut(&graph)
            .expect("the graph was read a statement ago under the same lock");
        row.name = body.graph.name;
        row.description = body.graph.description;
        self.bump_graph(graph, now);
        Ok(CasOutcome::Applied(
            self.graph_body(graph).expect("written under the same lock"),
        ))
    }

    /// MOD-137 D11: a phase with its candidates, parts, edges in and out and phase bindings.
    pub(super) fn delete_phase(&mut self, id: PhaseId, now: DateTime<Utc>) -> Result<()> {
        let graph = self
            .phase(id)
            .map(|row| row.graph_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "step_graph_phase",
                id: id.to_string(),
            })?;
        let before = self.phase_rows(graph);
        let before_edges = self.graph_edge_rows(graph);
        self.phases.retain(|row| row.id != id);
        self.phase_agents.retain(|(phase, _), _| *phase != id);
        self.phase_parts.retain(|(phase, _), _| *phase != id);
        self.edges
            .retain(|_, edge| edge.from != id && edge.to != id);
        self.skill_bindings.retain(|row| row.phase_id != Some(id));
        self.bump_graph(graph, now);
        let after: Vec<StepGraphPhase> = before
            .iter()
            .filter(|phase| phase.id != id)
            .cloned()
            .collect();
        self.follow_default_edges(graph, &before, &before_edges, &after);
        Ok(())
    }

    /// MOD-137 D11: one edge.
    pub(super) fn delete_edge(&mut self, id: EdgeId, now: DateTime<Utc>) -> Result<()> {
        let edge = self.edges.remove(&id).ok_or_else(|| StoreError::NotFound {
            entity: "step_graph_edge",
            id: id.to_string(),
        })?;
        self.bump_graph(edge.graph_id, now);
        Ok(())
    }

    /// MOD-137 D11: every candidate of `phase`; bumps also when there were none.
    pub(super) fn delete_phase_agents(&mut self, phase: PhaseId, now: DateTime<Utc>) -> Result<()> {
        let graph =
            self.phase(phase)
                .map(|row| row.graph_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "step_graph_phase",
                    id: phase.to_string(),
                })?;
        self.phase_agents.retain(|(row, _), _| *row != phase);
        self.bump_graph(graph, now);
        Ok(())
    }

    /// MOD-9 D1/D4/D18: the head of `(project, name)` is the token; token, then input, then keys.
    pub(super) fn append_prompt_template(
        &mut self,
        new: NewPromptTemplate,
        expected: Option<i32>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<PromptTemplate>> {
        let head = self
            .templates
            .iter()
            .filter(|row| row.project_id == new.project_id && row.name == new.name)
            .max_by_key(|row| row.version)
            .cloned();
        match (head, expected) {
            (Some(head), _) if Some(head.version) != expected => {
                return Ok(CasOutcome::Stale(head));
            }
            (None, Some(_)) => {
                return Err(StoreError::NotFound {
                    entity: "prompt_template",
                    id: prompt_template_key(new.project_id, &new.name),
                });
            }
            _ => {}
        }
        if let Some(refusal) = prompt_template_refusal(&new.name, &new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "prompt_template.created_by")?;
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::Constraint(references_no_row(
                "prompt_template.project_id",
                new.project_id,
                "project",
            )));
        }
        if self.templates.iter().any(|row| row.id == new.id) {
            return Err(StoreError::Constraint(already_exists(
                "prompt_template",
                new.id,
            )));
        }
        let row = PromptTemplate {
            id: new.id,
            project_id: new.project_id,
            name: new.name,
            version: expected.unwrap_or(0) + 1,
            body: new.body,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.templates.push(row.clone());
        Ok(CasOutcome::Applied(row))
    }
}
