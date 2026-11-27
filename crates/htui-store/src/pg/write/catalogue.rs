//! The catalogue: prompt templates, skills, personas, MCP servers, commands and env presets: `impl
//! WriteStore for PgStore` bodies and helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // prompt_template (MOD-9 milestone 1)

    /// D3 amended by blueprint D16: one `INSERT … SELECT … WHERE head IS NOT DISTINCT FROM $6 ON
    /// CONFLICT DO NOTHING`. Two saves at one head: the second blocks on the unique index and then
    /// inserts nothing (probed on 16.13). Zero rows is split by one head read, `cas_miss`'s
    /// shape. Bad input pays the head read first so a spent token still answers `Stale` (D18,
    /// review M2). A project or `created_by` that names no row is the FK's `23503`, which
    /// [`map_sqlx`] turns into [`StoreError::Constraint`].
    pub(super) async fn append_prompt_template_impl(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>> {
        let key = prompt_template_key(new.project_id, &new.name);
        if let Some(refusal) = prompt_template_refusal(&new.name, &new.body) {
            // No row can be named with a NUL, and binding one is `22021`, not an empty read.
            let head = if new.name.contains('\0') {
                None
            } else {
                self.prompt_template(new.project_id, &new.name, None)
                    .await?
            };
            return match (head, expected) {
                (Some(head), _) if Some(head.version) != expected => Ok(CasOutcome::Stale(head)),
                (None, Some(_)) => Err(StoreError::NotFound {
                    entity: "prompt_template",
                    id: key,
                }),
                _ => Err(StoreError::Constraint(refusal)),
            };
        }

        let inserted = sqlx::query_as!(
            PromptTemplate,
            r#"
            INSERT INTO prompt_template (id, project_id, name, version, body, created_by)
            SELECT $1, $2, $3, COALESCE($6::int, 0) + 1, $4, $5
             WHERE (SELECT max(version) FROM prompt_template
                     WHERE project_id = $2 AND name = $3) IS NOT DISTINCT FROM $6::int
            ON CONFLICT (project_id, name, version) DO NOTHING
            RETURNING id         AS "id: PromptTemplateId",
                      project_id AS "project_id: ProjectId",
                      name,
                      version,
                      body,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.name,
            new.body,
            new.created_by.as_uuid(),
            expected,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if let Some(row) = inserted {
            return Ok(CasOutcome::Applied(row));
        }
        cas_miss(
            self.prompt_template(new.project_id, &new.name, None)
                .await?,
            "prompt_template",
            key,
        )
    }

    // skill, skill_version, skill_binding (MOD-9 milestone 3, plan D75-D79, blueprint D92)

    /// Every skill, ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn skills_impl(&self) -> Result<Vec<Skill>> {
        self.skill_rows().await
    }

    /// One skill's versions, ascending.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn skill_versions_impl(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        self.skill_version_rows(skill).await
    }

    /// The global rows, one workspace's, or one project's project, item-kind and phase rows.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn skill_bindings_impl(&self, home: BindingHome) -> Result<Vec<Binding>> {
        self.skill_binding_rows(home).await
    }

    /// D92: one explicit transaction of two `INSERT`s, so no skill exists without its version 1.
    /// `MemStore`'s order: the input rules first ([`new_skill_refusal`]); then an unknown
    /// `created_by`, read before the insert because the foreign key is checked only after the
    /// unique indexes (it would lose to a taken name); then a taken id (`skill_pkey`) and a taken
    /// name (`skill_name_key`), both `23505`s worded as `MemStore` words them. The foreign key
    /// stays the backstop. A failed statement drops the transaction, which rolls back.
    pub(super) async fn create_skill_impl(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        if let Some(refusal) = new_skill_refusal(&new.name, &new.description, &new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "skill.created_by",
                new.created_by,
            )));
        }
        lock_shared_id(&mut tx, new.id.as_uuid()).await?;
        let server_holds_id = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mcp_server WHERE id = $1) AS "held!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if server_holds_id {
            return Err(StoreError::Constraint(already_exists("mcp_server", new.id)));
        }
        let skill = sqlx::query_as!(
            Skill,
            r#"
            INSERT INTO skill (id, name, description, created_by)
            VALUES ($1, $2, $3, $4)
            RETURNING id         AS "id: SkillId",
                      name,
                      description,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| skill_insert_refused(err, &new))?;
        let version = sqlx::query_as!(
            SkillVersion,
            r#"
            INSERT INTO skill_version (skill_id, version, body, source, created_by)
            VALUES ($1, 1, $2, $3, $4)
            RETURNING skill_id   AS "skill_id: SkillId",
                      version,
                      body,
                      source,
                      created_by AS "created_by: UserId",
                      created_at
            "#,
            new.id.as_uuid(),
            new.body,
            new.source,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok((skill, version))
    }

    /// D76: the compare-and-set of `update_workspace` with `COALESCE` patch semantics. Bad input
    /// pays one read so the order is `MemStore`'s (`NotFound`, then `Stale`, then `Constraint`); a
    /// spent token matches no row and never reaches the unique index, so a stale rename into a
    /// taken name is `Stale`.
    pub(super) async fn update_skill_impl(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>> {
        if let Some(refusal) = skill_patch_refusal(&patch) {
            return match self.skill_row(id).await? {
                None => Err(StoreError::NotFound {
                    entity: "skill",
                    id: id.to_string(),
                }),
                Some(row) if row.updated_at != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(refusal)),
            };
        }
        let updated = sqlx::query_as!(
            Skill,
            r#"
            UPDATE skill SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description)
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: SkillId",
                      name,
                      description,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name.as_deref(),
            patch.description.as_deref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| match &patch.name {
            Some(name) => skill_name_taken(err, name),
            None => map_sqlx(err),
        })?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.skill_row(id).await?, "skill", id),
        }
    }

    /// D77, D89: one `INSERT … SELECT … WHERE the head is $expected ON CONFLICT DO NOTHING`, the
    /// `append_prompt_template` shape. Two appends at one head: the second blocks on the primary
    /// key, then inserts nothing (probed, blueprint §0.3). Zero rows, and bad input before any
    /// write, are classified by `skill_version_miss`'s reads in D89's order. An unknown
    /// `created_by` is the FK's `23503`, which [`map_sqlx`] turns into `Constraint`.
    pub(super) async fn add_skill_version_impl(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>> {
        if let Some(refusal) = skill_body_refusal(&new.body) {
            return skill_version_miss(self, skill, expected, Some(refusal)).await;
        }
        let inserted = sqlx::query_as!(
            SkillVersion,
            r#"
            INSERT INTO skill_version (skill_id, version, body, source, created_by)
            SELECT $1, $2::int + 1, $3, $4, $5
             WHERE EXISTS (SELECT 1 FROM skill WHERE id = $1)
               AND (SELECT COALESCE(max(version), 0) FROM skill_version WHERE skill_id = $1)
                   = $2::int
            ON CONFLICT (skill_id, version) DO NOTHING
            RETURNING skill_id   AS "skill_id: SkillId",
                      version,
                      body,
                      source,
                      created_by AS "created_by: UserId",
                      created_at
            "#,
            skill.as_uuid(),
            expected,
            new.body,
            new.source,
            new.created_by.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match inserted {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => skill_version_miss(self, skill, expected, None).await,
        }
    }

    /// D90, D92: the row at `key` and the facts [`check_attachment`] needs are read first, then
    /// one statement writes: an attach under `None` is `INSERT … ON CONFLICT (kind, ref_id,
    /// workspace_id, project_id, item_kind_id, phase_id) DO NOTHING` (it infers the `NULLS NOT
    /// DISTINCT` key, probed), a change is `UPDATE … WHERE id AND updated_at`, a detach
    /// `DELETE … WHERE id AND updated_at`. The reads are advisory: the write's own `WHERE` or
    /// `ON CONFLICT` decides, and zero rows re-read the key for `Stale`, as `update_workspace`. A
    /// workspace, project, item kind or phase deleted between the reads and the write is the FK's
    /// `23503`, a `Constraint`.
    pub(super) async fn set_skill_binding_impl(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>> {
        let current = self.skill_binding_row(key).await?;
        if current.as_ref().map(|row| row.updated_at) != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // The target's own facts; an `mcp_server` attachment has no name to quote and no versions
        // (MOD-127 M2 D4).
        let skill_name = match key.target {
            BindingRef::Skill(skill_id) => {
                self.skill_row(skill_id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "skill",
                        id: skill_id.to_string(),
                    })?
                    .name
            }
            BindingRef::McpServer(server) => {
                if self.mcp_server_row(server).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "mcp_server",
                        id: server.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::Command(command) => {
                if self.command_row(command).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "command",
                        id: command.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::EnvPreset(preset) => {
                if self.env_preset_row(preset).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "env_preset",
                        id: preset.to_string(),
                    });
                }
                String::new()
            }
        };
        let project_slug = match key.project {
            Some(id) => {
                self.project(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "project",
                        id: id.to_string(),
                    })?
                    .slug
            }
            None => String::new(),
        };
        let phase_project = match key.phase {
            Some(id) => {
                let phase = self
                    .phase_row(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "step_graph_phase",
                        id: id.to_string(),
                    })?;
                // MOD-137 F9: a phase of a workspace or library graph has no project, so rule 2
                // refuses its binding (plan D4: no use of a non-project graph yet).
                self.step_graph_row(phase.graph_id)
                    .await?
                    .and_then(|graph| graph.scope.project_id())
            }
            None => None,
        };
        // MOD-127 D2: an unknown workspace or item kind is `NotFound`, as an unknown project or
        // phase is; `check_attachment` then judges the shape and the kind's project.
        let workspace_exists = match key.workspace {
            Some(id) => {
                self.workspace_row(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "workspace",
                        id: id.to_string(),
                    })?;
                true
            }
            None => true,
        };
        let kind_project = match key.item_kind {
            Some(id) => Some(
                self.item_kind(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "item_kind",
                        id: id.to_string(),
                    })?
                    .project_id,
            ),
            None => None,
        };

        let attachment = match change {
            BindingChange::Detach => {
                let Some(row) = current else {
                    return Ok(CasOutcome::Applied(None));
                };
                let deleted = sqlx::query!(
                    "DELETE FROM toolbox_binding WHERE id = $1 AND updated_at = $2",
                    row.id.as_uuid(),
                    row.updated_at,
                )
                .execute(&self.pool)
                .await
                .map_err(map_sqlx)?
                .rows_affected();
                return if deleted == 0 {
                    Ok(CasOutcome::Stale(self.skill_binding_row(key).await?))
                } else {
                    Ok(CasOutcome::Applied(None))
                };
            }
            BindingChange::Attach(attachment) => attachment,
        };
        // MOD-128 M1 plan D7: an owned row reaches a run through its switch, never a generic
        // attachment; refused before the facts are built.
        if let BindingRef::McpServer(server) = key.target
            && let Some((_, name)) = bundle_owner(&self.pool, server).await?
        {
            return Err(StoreError::Constraint(bundle_part_never_attaches(&name)));
        }
        let versions: Vec<i32> = match key.target {
            BindingRef::Skill(skill_id) => self
                .skill_version_rows(skill_id)
                .await?
                .iter()
                .map(|row| row.version)
                .collect(),
            BindingRef::McpServer(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => {
                Vec::new()
            }
        };
        let repos: Vec<String> = match key.project {
            Some(id) => self
                .repo_rows(id)
                .await?
                .into_iter()
                .map(|repo| repo.name)
                .collect(),
            None => Vec::new(),
        };
        let stored = check_attachment(
            &BindingFacts {
                key,
                phase_project,
                workspace_exists,
                kind_project,
                skill_name: &skill_name,
                versions: &versions,
                repos: &repos,
                project_slug: &project_slug,
                target_exists: true,
            },
            &attachment,
        )
        .map_err(StoreError::Constraint)?;

        let written = match &current {
            None => {
                // MOD-127 M2 R1: an `mcp_server` binding row has no foreign key, so the check
                // that its server exists and the INSERT are one transaction under a key-share
                // lock on the server row. `delete_mcp_server` deletes the server first and the
                // bindings second, so a delete in flight makes this wait, then refuse; one that
                // commits after this commit removes the row this wrote. A `command` row is held
                // the same way against `delete_command`, an `env_preset` row against
                // `delete_env_preset` (M3 D5).
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                match key.target {
                    BindingRef::McpServer(server) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM mcp_server WHERE id = $1 FOR KEY SHARE",
                            server.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "mcp_server",
                                id: server.to_string(),
                            });
                        }
                    }
                    BindingRef::Command(command) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM command WHERE id = $1 FOR KEY SHARE",
                            command.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "command",
                                id: command.to_string(),
                            });
                        }
                    }
                    BindingRef::EnvPreset(preset) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM env_preset WHERE id = $1 FOR KEY SHARE",
                            preset.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "env_preset",
                                id: preset.to_string(),
                            });
                        }
                    }
                    BindingRef::Skill(_) => {}
                }
                let inserted = sqlx::query_as!(
                    KeyedBindingRow,
                    r#"
                INSERT INTO toolbox_binding
                       (id, kind, ref_id, workspace_id, project_id, item_kind_id, phase_id,
                        pinned_version, position, activation, globs, languages)
                VALUES ($1, $12, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                ON CONFLICT (kind, ref_id, workspace_id, project_id, item_kind_id, phase_id)
                DO NOTHING
                RETURNING id             AS "id: SkillBindingId",
                          ref_id         AS "skill_id: SkillId",
                          workspace_id   AS "workspace_id?: WorkspaceId",
                          project_id     AS "project_id?: ProjectId",
                          item_kind_id   AS "item_kind_id?: ItemKindId",
                          phase_id       AS "phase_id?: PhaseId",
                          pinned_version,
                          position,
                          activation     AS "activation: Activation",
                          globs,
                          languages,
                          updated_at
                "#,
                    SkillBindingId::new().as_uuid(),
                    key.target.as_uuid(),
                    key.workspace.map(WorkspaceId::as_uuid),
                    key.project.map(ProjectId::as_uuid),
                    key.item_kind.map(ItemKindId::as_uuid),
                    key.phase.map(PhaseId::as_uuid),
                    attachment.pinned_version,
                    attachment.position,
                    attachment.activation.as_str(),
                    &stored.globs[..],
                    &stored.languages[..],
                    key.target.kind().as_str(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                tx.commit().await.map_err(map_sqlx)?;
                inserted
            }
            Some(row) => sqlx::query_as!(
                KeyedBindingRow,
                r#"
                UPDATE toolbox_binding SET
                    pinned_version = $3,
                    position       = $4,
                    activation     = $5,
                    globs          = $6,
                    languages      = $7
                 WHERE id = $1 AND updated_at = $2
                RETURNING id             AS "id: SkillBindingId",
                          ref_id         AS "skill_id: SkillId",
                          workspace_id   AS "workspace_id?: WorkspaceId",
                          project_id     AS "project_id?: ProjectId",
                          item_kind_id   AS "item_kind_id?: ItemKindId",
                          phase_id       AS "phase_id?: PhaseId",
                          pinned_version,
                          position,
                          activation     AS "activation: Activation",
                          globs,
                          languages,
                          updated_at
                "#,
                row.id.as_uuid(),
                row.updated_at,
                attachment.pinned_version,
                attachment.position,
                attachment.activation.as_str(),
                &stored.globs[..],
                &stored.languages[..],
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match written {
            Some(row) => Ok(CasOutcome::Applied(Some(row.with_kind(key.target.kind())))),
            None => Ok(CasOutcome::Stale(self.skill_binding_row(key).await?)),
        }
    }

    // persona (MOD-26 milestone 1, plan D4)

    /// Every persona in `name` byte order (`COLLATE "C"`).
    pub(super) async fn personas_impl(&self) -> Result<Vec<Persona>> {
        self.persona_rows().await
    }

    /// D3 before the statement, then one `INSERT … RETURNING`: `persona_pkey` is the id,
    /// `uq_persona_name` the name (`persona_insert_refused`, `MemStore`'s order). Both stamps
    /// are the columns' `now()` defaults.
    pub(super) async fn create_persona_impl(&self, new: NewPersona) -> Result<Persona> {
        if let Some(refusal) = new_persona_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let tools = persona_json("persona.tools", &new.tools)?;
        let permission = persona_json("persona.permission", &new.permission)?;
        sqlx::query_as!(
            PersonaRow,
            r#"
            INSERT INTO persona (id, name, description, body, tools, permission)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id          AS "id: PersonaId",
                      name,
                      description,
                      body,
                      tools       AS "tools: Json<PersonaTools>",
                      permission  AS "permission: Json<PersonaPermission>",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.body,
            tools,
            permission,
        )
        .fetch_one(&self.pool)
        .await
        .map(Persona::from)
        .map_err(|err| persona_insert_refused(err, &new))
    }

    // mcp_server (MOD-127 M2 D2)

    /// Every server in `name` byte order.
    pub(super) async fn mcp_servers_impl(&self) -> Result<Vec<McpServer>> {
        self.mcp_server_rows().await
    }

    /// `create_skill`'s order: `new_mcp_server_refusal`, then `created_by` read before the insert
    /// (the foreign key is checked only after the unique indexes and would lose to a taken name),
    /// then `mcp_server_pkey` and `mcp_server_name_key`, both `23505`s worded as `MemStore`
    /// words them. Both stamps are the columns' `now()` defaults.
    pub(super) async fn create_mcp_server_impl(&self, new: NewMcpServer) -> Result<McpServer> {
        if let Some(refusal) = new_mcp_server_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "mcp_server.created_by",
                new.created_by,
            )));
        }
        let headers = persona_json("mcp_server.headers", &new.headers)?;
        let env = persona_json("mcp_server.env", &new.env)?;
        lock_shared_id(&mut tx, new.id.as_uuid()).await?;
        let skill_holds_id = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM skill WHERE id = $1) AS "held!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if skill_holds_id {
            return Err(StoreError::Constraint(already_exists("skill", new.id)));
        }
        let server = sqlx::query_as!(
            McpServerRow,
            r#"
            INSERT INTO mcp_server
                   (id, name, description, transport, command, args, url, headers, env,
                    allow, deny, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id          AS "id: McpServerId",
                      name,
                      description,
                      transport   AS "transport: McpTransport",
                      command,
                      args,
                      url,
                      headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                      env         AS "env: Json<Vec<(String, EnvValue)>>",
                      allow,
                      deny,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.transport.as_str(),
            new.command,
            &new.args[..],
            new.url,
            headers,
            env,
            &new.allow[..],
            &new.deny[..],
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map(McpServer::from)
        .map_err(|err| mcp_insert_refused(err, &new))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(server)
    }

    /// `update_skill`'s order, which `MemStore` keeps: the row is read first (`NotFound`, then an
    /// owned row's refusal, then `Stale` for a spent token, then the patch's refusal over the row
    /// with the patch applied),
    /// then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write that loses
    /// to a concurrent edit matches no row and is re-read as `Stale`; a rename into a taken name
    /// is `mcp_server_name_key`'s `23505`. `trg_mcp_server_updated_at` stamps `updated_at`, an
    /// all-`None` patch included.
    pub(super) async fn update_mcp_server_impl(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> Result<CasOutcome<McpServer>> {
        let Some(current) = self.mcp_server_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            });
        };
        // MOD-128 M1 plan D7: an owned row's definition is the catalogue's, never editable, so
        // judged before the stamp.
        if bundle_owner(&self.pool, id).await?.is_some() {
            return Err(StoreError::Constraint(bundle_part_never_edits(
                &current.name,
            )));
        }
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = mcp_server_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let headers = persona_json("mcp_server.headers", &next.headers)?;
        let env = persona_json("mcp_server.env", &next.env)?;
        let updated = sqlx::query_as!(
            McpServerRow,
            r#"
            UPDATE mcp_server SET
                name        = $3,
                description = $4,
                transport   = $5,
                command     = $6,
                args        = $7,
                url         = $8,
                headers     = $9,
                env         = $10,
                allow       = $11,
                deny        = $12
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: McpServerId",
                      name,
                      description,
                      transport   AS "transport: McpTransport",
                      command,
                      args,
                      url,
                      headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                      env         AS "env: Json<Vec<(String, EnvValue)>>",
                      allow,
                      deny,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            next.transport.as_str(),
            next.command,
            &next.args[..],
            next.url,
            headers,
            env,
            &next.allow[..],
            &next.deny[..],
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| mcp_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row.into())),
            None => cas_miss(self.mcp_server_row(id).await?, "mcp_server", id),
        }
    }

    /// One transaction: the server row, then every `toolbox_binding` row that names it
    /// (`ref_id` has no foreign key, M1 D3). The count is the second statement's. A row a tools
    /// entry owns is refused first (MOD-128 M1 plan D7), its link read `FOR SHARE`;
    /// `fk_bundle_part_server`'s `23001` is the backstop, worded the same.
    pub(super) async fn delete_mcp_server_impl(&self, id: McpServerId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let owner = sqlx::query!(
            "SELECT p.entry, s.name FROM bundle_part p \
               JOIN mcp_server s ON s.id = p.mcp_server_id \
              WHERE p.mcp_server_id = $1 FOR SHARE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(owner) = owner {
            return Err(StoreError::Constraint(bundle_part_never_deletes(
                &owner.entry,
                &owner.name,
            )));
        }
        let removed = sqlx::query_scalar!(
            "DELETE FROM mcp_server WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await;
        let removed = match removed {
            Ok(removed) => removed,
            Err(err) if is_owned_restrict(&err) => {
                drop(tx);
                let (entry, name) = bundle_owner(&self.pool, id)
                    .await?
                    .ok_or_else(|| map_sqlx(err))?;
                return Err(StoreError::Constraint(bundle_part_never_deletes(
                    &entry, &name,
                )));
            }
            Err(err) => return Err(map_sqlx(err)),
        };
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'mcp_server' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    // command (MOD-127 M3 D3)

    /// Every command in `name` byte order.
    pub(super) async fn commands_impl(&self) -> Result<Vec<Command>> {
        self.command_rows().await
    }

    /// `create_mcp_server`'s order: `new_command_refusal`, then `created_by` read before the
    /// insert (the foreign key is checked only after the unique indexes and would lose to a taken
    /// name), then `command_pkey` and `command_name_key`, both `23505`s worded as `MemStore` words
    /// them. Both stamps are the columns' `now()` defaults. An id another kind holds is no
    /// refusal: the binding key carries the kind (MOD-127 M3 D1).
    pub(super) async fn create_command_impl(&self, new: NewCommand) -> Result<Command> {
        if let Some(refusal) = new_command_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "command.created_by",
                new.created_by,
            )));
        }
        sqlx::query_as!(
            Command,
            r#"
            INSERT INTO command (id, name, description, body, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id          AS "id: CommandId",
                      name,
                      description,
                      body,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.body,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| command_insert_refused(err, &new))
    }

    /// `update_mcp_server`'s order, which `MemStore` keeps: the row is read first (`NotFound`,
    /// then `Stale` for a spent token, then the patch's refusal over the row with the patch
    /// applied), then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write
    /// that loses to a concurrent edit matches no row and is re-read as `Stale`; a rename into a
    /// taken name is `command_name_key`'s `23505`. `trg_command_updated_at` stamps `updated_at`,
    /// an all-`None` patch included.
    pub(super) async fn update_command_impl(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> Result<CasOutcome<Command>> {
        let Some(current) = self.command_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = command_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let updated = sqlx::query_as!(
            Command,
            r#"
            UPDATE command SET
                name        = $3,
                description = $4,
                body        = $5
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: CommandId",
                      name,
                      description,
                      body,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            next.body,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| command_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.command_row(id).await?, "command", id),
        }
    }

    /// One transaction: the command row, then every `kind = 'command'` `toolbox_binding` row
    /// that names it (`ref_id` has no foreign key, M1 D3). The count is the second statement's.
    pub(super) async fn delete_command_impl(&self, id: CommandId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let removed = sqlx::query_scalar!(
            "DELETE FROM command WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'command' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    // env_preset (MOD-127 M3 D4)

    /// Every env preset in `name` byte order.
    pub(super) async fn env_presets_impl(&self) -> Result<Vec<EnvPreset>> {
        self.env_preset_rows().await
    }

    /// `create_command`'s order: `new_env_preset_refusal`, then `created_by` read before the
    /// insert (the foreign key is checked only after the unique indexes and would lose to a taken
    /// name), then `env_preset_pkey` and `env_preset_name_key`, both `23505`s worded as
    /// `MemStore` words them. `entries` is written as ordered pairs, `mcp_server.env`'s encoding.
    /// Both stamps are the columns' `now()` defaults.
    pub(super) async fn create_env_preset_impl(&self, new: NewEnvPreset) -> Result<EnvPreset> {
        if let Some(refusal) = new_env_preset_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "env_preset.created_by",
                new.created_by,
            )));
        }
        let entries = persona_json("env_preset.entries", &new.entries)?;
        sqlx::query_as!(
            EnvPresetRow,
            r#"
            INSERT INTO env_preset (id, name, description, entries, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id          AS "id: EnvPresetId",
                      name,
                      description,
                      entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            entries,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map(EnvPreset::from)
        .map_err(|err| env_preset_insert_refused(err, &new))
    }

    /// `update_command`'s order, which `MemStore` keeps: the row is read first (`NotFound`, then
    /// `Stale` for a spent token, then the patch's refusal over the row with the patch applied),
    /// then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write that loses
    /// to a concurrent edit matches no row and is re-read as `Stale`; a rename into a taken name
    /// is `env_preset_name_key`'s `23505`. `trg_env_preset_updated_at` stamps `updated_at`, an
    /// all-`None` patch included.
    pub(super) async fn update_env_preset_impl(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> Result<CasOutcome<EnvPreset>> {
        let Some(current) = self.env_preset_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = env_preset_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let entries = persona_json("env_preset.entries", &next.entries)?;
        let updated = sqlx::query_as!(
            EnvPresetRow,
            r#"
            UPDATE env_preset SET
                name        = $3,
                description = $4,
                entries     = $5
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: EnvPresetId",
                      name,
                      description,
                      entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            entries,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| env_preset_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(EnvPreset::from(row))),
            None => cas_miss(self.env_preset_row(id).await?, "env_preset", id),
        }
    }

    /// One transaction: the env preset row, then every `kind = 'env_preset'` `toolbox_binding`
    /// row that names it (`ref_id` has no foreign key, M1 D3). The count is the second
    /// statement's.
    pub(super) async fn delete_env_preset_impl(&self, id: EnvPresetId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let removed = sqlx::query_scalar!(
            "DELETE FROM env_preset WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'env_preset' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    /// `update_skill`'s shape: bad input pays one read for `NotFound` → `Stale` → `Constraint`;
    /// a spent token matches no row and never reaches the unique index. `trg_persona_updated_at`
    /// stamps `updated_at`, an all-`None` patch included.
    pub(super) async fn update_persona_impl(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>> {
        if let Some(refusal) = persona_patch_refusal(&patch) {
            return match self.persona_row(id).await? {
                None => Err(StoreError::NotFound {
                    entity: "persona",
                    id: id.to_string(),
                }),
                Some(row) if row.updated_at != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(refusal)),
            };
        }
        let tools = patch
            .tools
            .as_ref()
            .map(|tools| persona_json("persona.tools", tools))
            .transpose()?;
        let permission = patch
            .permission
            .as_ref()
            .map(|permission| persona_json("persona.permission", permission))
            .transpose()?;
        let updated = sqlx::query_as!(
            PersonaRow,
            r#"
            UPDATE persona SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description),
                body        = COALESCE($5, body),
                tools       = COALESCE($6, tools),
                permission  = COALESCE($7, permission)
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: PersonaId",
                      name,
                      description,
                      body,
                      tools       AS "tools: Json<PersonaTools>",
                      permission  AS "permission: Json<PersonaPermission>",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name.as_deref(),
            patch.description.as_deref(),
            patch.body.as_deref(),
            tools,
            permission,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| match &patch.name {
            Some(name) => persona_name_taken(err, name),
            None => map_sqlx(err),
        })?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row.into())),
            None => cas_miss(self.persona_row(id).await?, "persona", id),
        }
    }

    /// Locks the persona, then deletes it under a guard the lock makes authoritative (MOD-26 M2
    /// D14), `delete_item_kind`'s shape (review L2's reasoning, above).
    ///
    /// A bind (`create_phase`/`update_phase` naming the persona) takes `FOR KEY SHARE` on the
    /// persona row through `fk_step_graph_phase_persona`, which `FOR UPDATE` conflicts with: a bind
    /// in flight is waited for and then **seen** by the guarded `DELETE`'s snapshot (zero rows, the
    /// sentence); a bind that arrives after the lock waits behind it and gets `23503`, which
    /// `phase_fk_refused` words as `references_no_row`. Without the lock the deleter itself
    /// would see a raw `23503` (probed, plan "Verified claims"). A guard that fired over holders an
    /// unbind removed before they were read runs again, so the sentence never names zero phases.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] with
    /// [`persona_is_bound`]'s sentence while a phase binds it; [`StoreError::Backend`] when
    /// `DELETE_PERSONA_PASSES` passes find the guard fired over no holder they can name.
    pub(super) async fn delete_persona_impl(&self, id: PersonaId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(name) = sqlx::query_scalar!(
            "SELECT name FROM persona WHERE id = $1 FOR UPDATE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "persona",
                id: id.to_string(),
            });
        };

        // Each pass is two READ COMMITTED statements, two snapshots: an unbind, phase delete or
        // graph delete that commits between the guard and the holders read leaves the guard
        // fired over holders that are gone. Nothing can become a holder while the row is locked
        // (a bind's `FOR KEY SHARE` waits on it), so the holders only shrink and an empty read
        // means the guarded `DELETE` is simply run again.
        //
        // That rests on `fk_step_graph_phase_persona` being NOT DEFERRABLE: a bind checks it at
        // its own statement and so waits on the `FOR UPDATE` lock above, rather than at a commit
        // that could land between two passes; MOD-137's four new persona FKs (the two divide
        // columns, `phase_part.persona_id`) are NOT DEFERRABLE too. The holders read left-joins
        // the graph's owner (MOD-137 D3, F8: a project, a workspace or the library), so the
        // join names every holder whose parent rows exist; should a holder ever be one the guard
        // sees and the join cannot name (a missing parent only), the passes are capped (R1 L-3)
        // so the loop ends in an error rather than spinning, and the transaction rolls back with
        // nothing deleted.
        for _ in 0..DELETE_PERSONA_PASSES {
            let removed = sqlx::query_scalar!(
                r#"
            DELETE FROM persona
             WHERE id = $1
               AND NOT EXISTS (SELECT 1 FROM step_graph_phase
                                WHERE persona_id = $1 OR planner_persona_id = $1
                                   OR integrate_persona_id = $1)
               AND NOT EXISTS (SELECT 1 FROM phase_part WHERE persona_id = $1)
            RETURNING id
            "#,
                id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if removed.is_some() {
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(());
            }

            // The row is there - it was just locked - so zero rows means the guard fired; the
            // holders are read only to name them in the sentence.
            let holders = sqlx::query!(
                r#"
                SELECT CASE WHEN g.project_id   IS NOT NULL THEN pr.slug
                            WHEN g.workspace_id IS NOT NULL THEN 'workspace:' || w.slug
                            ELSE 'library'
                       END AS "owner!",
                       g.name AS "graph!",
                       p.name AS "phase!"
                  FROM step_graph_phase p
                  JOIN step_graph g ON g.id = p.graph_id
                  LEFT JOIN project pr ON pr.id = g.project_id
                  LEFT JOIN workspace w ON w.id = g.workspace_id
                 WHERE (p.persona_id = $1 OR p.planner_persona_id = $1
                        OR p.integrate_persona_id = $1
                        OR EXISTS (SELECT 1 FROM phase_part pp
                                    WHERE pp.phase_id = p.id AND pp.persona_id = $1))
                   -- A holder whose owner row is gone cannot be named (R1 L-3's capped loop).
                   AND (g.project_id   IS NULL OR pr.id IS NOT NULL)
                   AND (g.workspace_id IS NULL OR w.id  IS NOT NULL)
                "#,
                id.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|row| (row.owner, row.graph, row.phase))
            .collect::<Vec<_>>();
            if !holders.is_empty() {
                return Err(StoreError::Constraint(persona_is_bound(&name, &holders)));
            }
        }

        Err(StoreError::Backend(
            "delete_persona: holders kept changing".to_owned(),
        ))
    }

    // project_type (MOD-146, plan D5)

    /// Every project type in `slug` byte order (`COLLATE "C"`).
    pub(super) async fn project_types_impl(&self) -> Result<Vec<ProjectType>> {
        sqlx::query_as!(
            ProjectType,
            r#"
            SELECT slug,
                   name,
                   description,
                   coding,
                   builtin,
                   selectable,
                   seed,
                   seed_version,
                   created_by      AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM project_type
             ORDER BY slug COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}

/// MOD-127 M2 D2: `mcp_server_name_key`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
pub(super) fn mcp_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("mcp_server_name_key") => {
            StoreError::Constraint(already_exists("mcp_server", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_mcp_server`'s refusals in `MemStore`'s order: `mcp_server_pkey` is the id, then the
/// name.
pub(super) fn mcp_insert_refused(err: sqlx::Error, new: &NewMcpServer) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("mcp_server_pkey") => {
            StoreError::Constraint(already_exists("mcp_server", new.id))
        }
        _ => mcp_name_taken(err, &new.name),
    }
}

/// MOD-127 M3 D3: `command_name_key`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
pub(super) fn command_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("command_name_key") => {
            StoreError::Constraint(already_exists("command", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_command`'s refusals in `MemStore`'s order: `command_pkey` is the id, then the name.
pub(super) fn command_insert_refused(err: sqlx::Error, new: &NewCommand) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("command_pkey") => {
            StoreError::Constraint(already_exists("command", new.id))
        }
        _ => command_name_taken(err, &new.name),
    }
}

/// MOD-127 M3 D4: `env_preset_name_key`'s `23505` in `MemStore`'s sentence; anything else
/// through [`map_sqlx`].
pub(super) fn env_preset_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("env_preset_name_key") => {
            StoreError::Constraint(already_exists("env_preset", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_env_preset`'s refusals in `MemStore`'s order: `env_preset_pkey` is the id, then the
/// name.
pub(super) fn env_preset_insert_refused(err: sqlx::Error, new: &NewEnvPreset) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("env_preset_pkey") => {
            StoreError::Constraint(already_exists("env_preset", new.id))
        }
        _ => env_preset_name_taken(err, &new.name),
    }
}

/// MOD-26 D4: `uq_persona_name`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
pub(super) fn persona_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("uq_persona_name") => {
            StoreError::Constraint(already_exists("persona", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_persona`'s refusals in `MemStore`'s order: `persona_pkey` is the id, then the name.
pub(super) fn persona_insert_refused(err: sqlx::Error, new: &NewPersona) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("persona_pkey") => {
            StoreError::Constraint(already_exists("persona", new.id))
        }
        _ => persona_name_taken(err, &new.name),
    }
}

/// A persona blob as `JSONB`, `create_run`'s shape.
pub(super) fn persona_json<T: serde::Serialize>(column: &str, value: &T) -> Result<Value> {
    serde_json::to_value(value)
        .map_err(|error| StoreError::Constraint(format!("{column} does not serialise: {error}")))
}

/// D92 (F-P): `skill_name_key`'s `23505` in the sentence `MemStore` gives a taken name; anything
/// else through [`map_sqlx`].
pub(super) fn skill_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("skill_name_key") => {
            StoreError::Constraint(already_exists("skill", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_skill`'s `INSERT INTO skill` refusals in `MemStore`'s sentences: `skill_pkey`'s `23505`
/// is [`already_exists`] on the id, then [`skill_name_taken`].
pub(super) fn skill_insert_refused(err: sqlx::Error, new: &NewSkill) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("skill_pkey") => {
            StoreError::Constraint(already_exists("skill", new.id))
        }
        _ => skill_name_taken(err, &new.name),
    }
}

/// MOD-127 M2 R1: a skill and an `mcp_server` never share an id: `create_skill` and
/// `create_mcp_server` refuse an id the other kind holds. The rule dates from M2, when a binding
/// read told the two kinds apart by lookup; since M3 D1 every `toolbox_binding` row carries its
/// `kind`, so reads no longer need it, but the refusal stands (commands and env presets take no
/// part in it). No constraint spans the two tables, so each create takes this transaction-scoped
/// lock on the id (the same key on both sides) and then reads the other table: two creates of one
/// id in two kinds serialise, and the second sees the first.
pub(super) async fn lock_shared_id(conn: &mut PgConnection, id: Uuid) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "locked!" FROM (SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))) AS l"#,
        id.to_string(),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// `MemStore`'s refusal of a `created_by` that names no `app_user`, the nil UUID worded apart.
pub(in crate::pg) fn unknown_author(column: &str, id: UserId) -> String {
    if id.as_uuid().is_nil() {
        format!("{column} must reference an app_user; the nil UUID does not")
    } else {
        format!("{column} `{id}` references no app_user")
    }
}

/// D89's classification of an append that wrote nothing, or of bad input before any write
/// (`refusal`), from two reads: a head other than `expected` is `Stale(head)`; then an unknown
/// skill is `NotFound`; then no version at all under a token other than `0` is `NotFound` on the
/// version; then the refusal, if any, is `Constraint`.
///
/// With none of those, the append lost to nothing: a concurrent append leaves a head above
/// `expected`, and `skill_version` rows are only ever removed with their skill, so this arm is
/// answered as a [`StoreError::Backend`] naming what was seen rather than guessed at.
pub(super) async fn skill_version_miss(
    store: &PgStore,
    skill: SkillId,
    expected: i32,
    refusal: Option<String>,
) -> Result<CasOutcome<SkillVersion>> {
    let head = store.skill_version_rows(skill).await?.pop();
    if let Some(head) = head.as_ref()
        && head.version != expected
    {
        return Ok(CasOutcome::Stale(head.clone()));
    }
    if store.skill_row(skill).await?.is_none() {
        return Err(StoreError::NotFound {
            entity: "skill",
            id: skill.to_string(),
        });
    }
    if head.is_none() && expected != 0 {
        return Err(StoreError::NotFound {
            entity: "skill_version",
            id: skill_version_key(skill, expected),
        });
    }
    match refusal {
        Some(refusal) => Err(StoreError::Constraint(refusal)),
        None => Err(StoreError::Backend(format!(
            "skill {skill}: the append at head {expected} wrote nothing, and the head is still \
             {expected}"
        ))),
    }
}
