//! The `bindings` topic of `read`.

use super::*;

impl PgStore {
    /// `project.settings` of one project, or `None` when no such row exists (MOD-2 plan D70).
    ///
    /// Inherent beside [`PgStore::agents`] rather than a [`ReadStore`]
    /// method, for the reason that read gives: `Backend` dispatches over three stores and the
    /// projection is one column. The per-run token cap lives in this document
    /// (`docs/ANA-4.md` §7 `:1143-1150`), which is why the column needed a reader at all — it has
    /// been `JSONB NOT NULL` since `0001_init.sql:150` and nothing read it.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        sqlx::query_scalar!(
            "SELECT settings FROM project WHERE id = $1",
            project.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's five prompt reads (`docs/ANA-5.md` §8, blueprint B.13).
    //
    // Inherent for the reason `agents` is, and a stronger one: `prompt_template`, `skill`,
    // `skill_version`, `skill_binding` and `box_tool` are absent from the mirrored table list
    // (`docs/ANA-9.md` §4.4), so no offline backend could answer them and `Backend`'s `Offline`
    // arm refuses with `PROMPT_ON_SERVER_ONLY` (plan D109). Each signature is `MemStore`'s to the
    // byte, which is what lets `Backend` dispatch over both without a third trait.
    // -------------------------------------------------------------------------------------------

    /// A project's `prompt_template` rows, ordered by `(name, version)` (`docs/ANA-5.md` §4.6).
    ///
    /// Every version, not the latest per name: a phase may pin `template_version`, and picking
    /// here would hide the pin. `COLLATE "C"` rather than a bare `ORDER BY name`, so the order is
    /// the byte order `MemStore` sorts by and not the database's collation — the same argument
    /// [`UpstreamEntry::sort_canonical`] makes, applied where a re-sort in Rust would be the only
    /// other answer.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prompt_templates(&self, project: ProjectId) -> Result<Vec<PromptTemplate>> {
        sqlx::query_as!(
            PromptTemplate,
            r#"
            SELECT id         AS "id: htui_core::model::PromptTemplateId",
                   project_id AS "project_id: ProjectId",
                   name,
                   version,
                   body,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM prompt_template
             WHERE project_id = $1
             ORDER BY name COLLATE "C", version
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The skill candidates of one step (ANA-22 §6 items 2-3, MOD-127 D5): the global attachments
    /// and those of the scope's workspace, project, item kind and phase, each only when the scope
    /// names it, resolved most-specific-wins.
    ///
    /// Two `SELECT`s — every version of every candidate skill, and the candidate attachments
    /// (one `WHERE` arm per level) — then `htui_core::model::skill::resolve` in
    /// Rust, exactly as `MemStore` does. The level rule and the render order therefore have
    /// **one** definition rather than one per backend; expressing `R-SKL-2` a second time in SQL
    /// would be a copy to keep in step. Inactive winners are included — the assembler's `select`
    /// decides and records them — and a winning pin that names no version is a candidate with
    /// `version: None` (plan D39).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        // A `None` in the scope binds SQL NULL, so `b.workspace_id = $1`, `b.item_kind_id = $3`
        // and `b.phase_id = $4` are NULL and the rows of that level do not apply (MemStore's
        // `binding_applies` says the same in Rust).
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let rows = sqlx::query_as!(
            SkillBindingRow,
            r#"
            SELECT b.id           AS "id: htui_core::model::SkillBindingId",
                   b.ref_id       AS "skill_id: SkillId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.pinned_version,
                   b.position,
                   b.activation   AS "activation: Activation",
                   b.globs,
                   b.languages,
                   b.updated_at,
                   s.name
              FROM toolbox_binding b JOIN skill s ON s.id = b.ref_id
             WHERE b.kind = 'skill'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // The versions of exactly the skills those rows name, read after them (review finding 5):
        // `skill_version` is append-only, so every version an attachment read above can name is
        // already here, and a binding or re-pin committed between the two statements cannot
        // resolve to a spurious `missing_version`. `version_in_force` ignores another skill's
        // rows, so one statement answers every attachment of every level.
        let skill_ids: Vec<Uuid> = rows.iter().map(|row| row.skill_id.as_uuid()).collect();
        let versions = sqlx::query_as!(
            SkillVersion,
            r#"
            SELECT v.skill_id   AS "skill_id: SkillId",
                   v.version,
                   v.body,
                   v.source,
                   v.created_by AS "created_by: htui_core::model::UserId",
                   v.created_at
              FROM skill_version v
             WHERE v.skill_id = ANY($1)
            "#,
            &skill_ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(htui_core::model::skill::resolve(
            rows.into_iter()
                .map(SkillBindingRow::into_binding)
                .collect(),
            &versions,
        ))
    }

    /// A step's commands (MOD-127 M3 D6): the `kind = 'command'` attachments that apply in
    /// `scope` (the `WHERE` of [`bound_mcp_servers`](Self::bound_mcp_servers)), then the records
    /// they name, resolved by [`resolve_commands`], the one rule `MemStore` calls too. An `off`
    /// winner is included, inactive. An attachment whose command is gone (a read between a
    /// delete's two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            CommandBindingRow,
            r#"
            SELECT b.ref_id       AS "command_id: CommandId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'command'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings
            .iter()
            .map(|row| row.command_id.as_uuid())
            .collect();
        let commands: HashMap<CommandId, Command> = self
            .command_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|command| (command.id, command))
            .collect();
        let candidates: Vec<CommandCandidate> = bindings
            .iter()
            .filter_map(|row| {
                commands
                    .get(&row.command_id)
                    .map(|command| CommandCandidate {
                        command: command.clone(),
                        level: row.level(),
                        activation: row.activation,
                    })
            })
            .collect();
        Ok(resolve_commands(&candidates))
    }

    /// A step's env presets (MOD-127 M3 D6): the `kind = 'env_preset'` attachments that apply
    /// in `scope` (the `WHERE` of [`bound_commands`](Self::bound_commands)), then the records they
    /// name, resolved per preset by [`resolve_env_presets`], the one rule `MemStore` calls too. An
    /// `off` winner is included, inactive. An attachment whose preset is gone (a read between a
    /// delete's two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            EnvPresetBindingRow,
            r#"
            SELECT b.ref_id       AS "preset_id: EnvPresetId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'env_preset'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings.iter().map(|row| row.preset_id.as_uuid()).collect();
        let presets: HashMap<EnvPresetId, EnvPreset> = self
            .env_preset_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|preset| (preset.id, preset))
            .collect();
        let candidates: Vec<EnvPresetCandidate> = bindings
            .iter()
            .filter_map(|row| {
                presets
                    .get(&row.preset_id)
                    .map(|preset| EnvPresetCandidate {
                        preset: preset.clone(),
                        level: row.level(),
                        activation: row.activation,
                    })
            })
            .collect();
        Ok(resolve_env_presets(&candidates))
    }

    /// A step's MCP servers (MOD-127 M2 D5): the `kind = 'mcp_server'` attachments that apply in
    /// `scope` (the `WHERE` of [`bound_skills`](Self::bound_skills), over the same five levels),
    /// then the records they name, resolved by [`resolve_mcp`],
    /// the one rule `MemStore` calls too. An `off` winner is included, inactive. An attachment
    /// whose server is gone (`ref_id` has no foreign key; a delete takes its attachments, but a
    /// read can land between the two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; a blob that does not decode included.
    pub async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            McpBindingRow,
            r#"
            SELECT b.ref_id       AS "server_id: McpServerId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'mcp_server'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings.iter().map(|row| row.server_id.as_uuid()).collect();
        let servers: HashMap<McpServerId, McpServer> = self
            .mcp_server_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|server| (server.id, server))
            .collect();
        let candidates: Vec<McpCandidate> = bindings
            .iter()
            .filter_map(|row| {
                servers.get(&row.server_id).map(|server| McpCandidate {
                    server: server.clone(),
                    level: row.level(),
                    activation: row.activation,
                })
            })
            .collect();
        Ok(resolve_mcp(&candidates))
    }

    /// One box projected for the prompt's `box` section, or `None` when no row has that id.
    ///
    /// The `box_tool` join is [`BoxProfile::project`]'s: name byte order, capped at
    /// [`BoxProfile::MAX_TOOLS`], `path` dropped because §4.2 rule 5 forbids an absolute
    /// filesystem path anywhere in a prompt. The statement's `ORDER BY name` is readability only —
    /// the projection re-sorts by bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        let Some(row) = sqlx::query_as!(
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
        .map_err(map_sqlx)?
        else {
            return Ok(None);
        };

        let tools = sqlx::query_as!(
            BoxTool,
            r#"
            SELECT box_id AS "box_id: BoxId", name, version, path, probed_at
              FROM box_tool WHERE box_id = $1 ORDER BY name
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(Some(BoxProfile::project(&row, tools)))
    }

    /// Every `app_setting` row, keyed by name: the last rung of the prompt's settings chain
    /// (`docs/ANA-5.md` §4.4).
    ///
    /// A [`BTreeMap`] and not a [`HashMap`]: the assembler records
    /// which rung answered, and a map iterated in hash order would make that record depend on the
    /// process's random state.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        let rows = sqlx::query!(r#"SELECT key, value FROM app_setting ORDER BY key"#)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    /// MOD-158 D1: the `qdrant_url` row, malformed or not (blueprint P-3); `None` when there is
    /// none.
    ///
    /// The statement is `stored_queue_setting`'s `App` read byte for byte, so it reuses that
    /// offline entry (no `.sqlx` file of its own).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn qdrant_url(&self) -> Result<Option<StoredQdrantUrl>> {
        let row = sqlx::query!(
            "SELECT value, updated_at FROM app_setting WHERE key = $1",
            QDRANT_URL_KEY,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredQdrantUrl::from_row(&row.value, row.updated_at)))
    }

    /// One `prompt_template` by `(project, name)`: the pinned `version` when `version` is `Some`,
    /// else the highest (`docs/ANA-5.md` §4.6).
    ///
    /// A pin that names no row is `None` rather than the highest version - the same rule
    /// [`Binding::version_in_force`](htui_core::model::Binding::version_in_force) applies
    /// to the same shape of question - which is why the pin is a `WHERE` conjunct and not an
    /// `ORDER BY` preference.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        sqlx::query_as!(
            PromptTemplate,
            r#"
            SELECT id         AS "id: htui_core::model::PromptTemplateId",
                   project_id AS "project_id: ProjectId",
                   name,
                   version,
                   body,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM prompt_template
             WHERE project_id = $1 AND name = $2 AND ($3::int IS NULL OR version = $3)
             ORDER BY version DESC
             LIMIT 1
            "#,
            project.as_uuid(),
            name,
            version,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // ---- MOD-26 milestone 1: the persona readers (plan D4, D6; blueprint B-15) --------------
    //
    // One select list, three predicates. The two `JSONB` columns decode through [`PersonaRow`],
    // because the model's blob types have no `sqlx::Type`.

    /// Every persona, ordered by `name` bytes (plan D4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; a blob that does not decode included.
    pub(crate) async fn persona_rows(&self) -> Result<Vec<Persona>> {
        let rows = sqlx::query_as!(
            PersonaRow,
            r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(Persona::from).collect())
    }

    /// One persona by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn persona_row(&self, id: PersonaId) -> Result<Option<Persona>> {
        let row = sqlx::query_as!(
            PersonaRow,
            r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(Persona::from))
    }

    // ---- MOD-9 milestone 3: the skill readers (plan D75, blueprint D91, D92) -----------------
    //
    // `query_as!` builds the model rows directly: `Skill`, `SkillVersion` and `Binding` carry
    // exactly their table's columns, in field order (`rows.rs` needs no struct for them).

    /// Every skill, ordered by `name` bytes (D91).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_rows(&self) -> Result<Vec<Skill>> {
        sqlx::query_as!(
            Skill,
            r#"
            SELECT id         AS "id: SkillId",
                   name,
                   description,
                   created_by AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM skill
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One skill by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_row(&self, id: SkillId) -> Result<Option<Skill>> {
        sqlx::query_as!(
            Skill,
            r#"
            SELECT id         AS "id: SkillId",
                   name,
                   description,
                   created_by AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM skill
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One skill's versions, ascending (D91); the head is the last.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_version_rows(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        sqlx::query_as!(
            SkillVersion,
            r#"
            SELECT skill_id   AS "skill_id: SkillId",
                   version,
                   body,
                   source,
                   created_by AS "created_by: UserId",
                   created_at
              FROM skill_version
             WHERE skill_id = $1
             ORDER BY version
            "#,
            skill.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every MCP server, ordered by `name` bytes (MOD-127 M2 D2).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn mcp_server_rows(&self) -> Result<Vec<McpServer>> {
        let rows = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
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
              FROM mcp_server
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(McpServer::from).collect())
    }

    /// The servers whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn mcp_server_rows_of(&self, ids: &[Uuid]) -> Result<Vec<McpServer>> {
        let rows = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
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
              FROM mcp_server
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(McpServer::from).collect())
    }

    /// One MCP server by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn mcp_server_row(&self, id: McpServerId) -> Result<Option<McpServer>> {
        let row = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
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
              FROM mcp_server
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(McpServer::from))
    }

    /// Every command, ordered by `name` bytes (MOD-127 M3 D3).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn command_rows(&self) -> Result<Vec<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The commands whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn command_rows_of(&self, ids: &[Uuid]) -> Result<Vec<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One command by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn command_row(&self, id: CommandId) -> Result<Option<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every env preset, ordered by `name` bytes (MOD-127 M3 D4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn env_preset_rows(&self) -> Result<Vec<EnvPreset>> {
        let rows = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(EnvPreset::from).collect())
    }

    /// The env presets whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn env_preset_rows_of(&self, ids: &[Uuid]) -> Result<Vec<EnvPreset>> {
        let rows = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(EnvPreset::from).collect())
    }

    /// One env preset by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn env_preset_row(&self, id: EnvPresetId) -> Result<Option<EnvPreset>> {
        let row = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(EnvPreset::from))
    }

    /// The attachments at one [`BindingHome`], of every kind: the global rows, a workspace's, or a
    /// project's project, item-kind and phase rows. Ordered by `(ref_id, kind COLLATE "C",
    /// item_kind_id NULLS FIRST, phase_id NULLS FIRST)` (D91, MOD-127 D6): the kind breaks the tie
    /// of a command or env preset holding another kind's id (MOD-127 M3 R1). Each row's `kind`
    /// and `ref_id` become its [`Binding::target`] (MOD-127 M3 D1).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; [`StoreError::ParseEnum`] for a `kind`
    /// this build does not know.
    pub(crate) async fn skill_binding_rows(&self, home: BindingHome) -> Result<Vec<Binding>> {
        let (workspace, project) = match home {
            BindingHome::Global => (None, None),
            BindingHome::Workspace(id) => (Some(id.as_uuid()), None),
            BindingHome::Project(id) => (None, Some(id.as_uuid())),
        };
        let rows = sqlx::query_as!(
            ListedBindingRow,
            r#"
            SELECT id             AS "id: SkillBindingId",
                   kind,
                   ref_id,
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
              FROM toolbox_binding
             WHERE (   ($1::uuid IS NOT NULL AND workspace_id = $1)
                    OR ($2::uuid IS NOT NULL AND project_id = $2)
                    OR ($1::uuid IS NULL AND $2::uuid IS NULL
                        AND workspace_id IS NULL AND project_id IS NULL))
             ORDER BY ref_id, kind COLLATE "C", item_kind_id NULLS FIRST, phase_id NULLS FIRST
            "#,
            workspace,
            project,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.into_iter()
            .map(|row| Binding::try_from(row).map_err(StoreError::from))
            .collect()
    }

    /// The row at one natural key (`UNIQUE NULLS NOT DISTINCT (kind, ref_id, workspace_id,
    /// project_id, item_kind_id, phase_id)`), `None` when there is none.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_binding_row(&self, key: BindingKey) -> Result<Option<Binding>> {
        let ref_id = key.target.as_uuid();
        let row = sqlx::query_as!(
            KeyedBindingRow,
            r#"
            SELECT id             AS "id: SkillBindingId",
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
              FROM toolbox_binding
             WHERE kind = $1
               AND ref_id = $2
               AND workspace_id IS NOT DISTINCT FROM $3
               AND project_id IS NOT DISTINCT FROM $4
               AND item_kind_id IS NOT DISTINCT FROM $5
               AND phase_id IS NOT DISTINCT FROM $6
            "#,
            key.target.kind().as_str(),
            ref_id,
            key.workspace.map(WorkspaceId::as_uuid),
            key.project.map(ProjectId::as_uuid),
            key.item_kind.map(ItemKindId::as_uuid),
            key.phase.map(PhaseId::as_uuid),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| row.with_kind(key.target.kind())))
    }

    /// One setting on one rung with the rung row's CAS token, or `None` when that row is absent
    /// (plan D8).
    ///
    /// The three rungs are three tables: an `app_setting` row keyed by
    /// [`SettingKey::key`](htui_core::prompt::settings::SettingKey::key), one key of
    /// `project.settings` named by
    /// [`SettingSpec::project_key`](htui_core::prompt::settings::SettingSpec::project_key) (flag
    /// A), and `step_graph_phase.token_budget`. A project or phase row that exists without a value
    /// answers `Some` with `value: None`, which is a different fact from the row not existing:
    /// the first means the rung below answers, the second that there is no rung here at all.
    ///
    /// The rung check is **not** here — [`WriteStore::setting`](htui_core::store::WriteStore::setting)
    /// makes it, so a writer that has already made it does not pay for it twice.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn stored_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> Result<Option<StoredSetting>> {
        match rung {
            SettingRung::App => {
                let row = sqlx::query!(
                    "SELECT value, updated_at FROM app_setting WHERE key = $1",
                    key.key(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: Some(row.value),
                    updated_at: row.updated_at,
                }))
            }
            SettingRung::Project(id) => {
                let row = sqlx::query!(
                    "SELECT settings, updated_at FROM project WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: key
                        .spec()
                        .project_key
                        .and_then(|name| row.settings.get(name).cloned()),
                    updated_at: row.updated_at,
                }))
            }
            SettingRung::Phase(id) => {
                let row = sqlx::query!(
                    "SELECT token_budget, updated_at FROM step_graph_phase WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: row.token_budget.map(Value::from),
                    updated_at: row.updated_at,
                }))
            }
        }
    }
}
