//! `State`'s catalogue: skills, MCP servers, commands, env presets, personas, settings and the box
//! probe spec.

use super::*;

impl State {
    // ---- MOD-9 milestone 3: the skill writers (plan D75-D79, blueprint §3.3) ----------------

    /// D91: name byte order.
    pub(super) fn skill_rows(&self) -> Vec<Skill> {
        let mut rows: Vec<Skill> = self.skills.values().cloned().collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// D91: one skill's versions by `version`.
    pub(super) fn skill_version_rows(&self, skill: SkillId) -> Vec<SkillVersion> {
        let mut rows: Vec<SkillVersion> = self
            .skill_versions
            .iter()
            .filter(|row| row.skill_id == skill)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.version);
        rows
    }

    /// D91, MOD-127 D6: the rows `home` lists, sorted by `(ref_id, kind, item_kind_id,
    /// phase_id)` (`None < Some`, as `NULLS FIRST`; `Uuid`'s `Ord` is byte order, as Postgres's
    /// `uuid` comparison; the kind by its column spelling's bytes, as `COLLATE "C"`). The kind
    /// breaks the tie of a command or env preset holding another kind's id (MOD-127 M3 R1).
    pub(super) fn skill_binding_rows(&self, home: BindingHome) -> Vec<Binding> {
        let mut rows: Vec<Binding> = self
            .skill_bindings
            .iter()
            .filter(|row| home.lists(row))
            .cloned()
            .collect();
        rows.sort_by_key(|row| {
            (
                row.target.as_uuid(),
                row.target.kind().as_str(),
                row.item_kind_id.map(ItemKindId::as_uuid),
                row.phase_id.map(PhaseId::as_uuid),
            )
        });
        rows
    }

    /// The row at a natural key, `UNIQUE NULLS NOT DISTINCT (kind, ref_id, workspace_id,
    /// project_id, item_kind_id, phase_id)`: the row carries its kind (MOD-127 M3 D1).
    pub(super) fn skill_binding_at(&self, key: BindingKey) -> Option<&Binding> {
        self.skill_bindings
            .iter()
            .find(|row| BindingKey::of(row) == key)
    }

    /// Every server, by `name` bytes (`COLLATE "C"`).
    pub(super) fn mcp_server_rows(&self) -> Vec<McpServer> {
        let mut rows: Vec<McpServer> = self.mcp_servers.values().cloned().collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// Order: [`new_mcp_server_refusal`]; `require_user(created_by, "mcp_server.created_by")`; a
    /// taken id → `already_exists("mcp_server", id)`; an id a skill holds →
    /// `already_exists("skill", id)`; a taken name → `already_exists("mcp_server",
    /// name)`. Both stamps are `now`.
    pub(super) fn create_mcp_server(
        &mut self,
        new: NewMcpServer,
        now: DateTime<Utc>,
    ) -> Result<McpServer> {
        if let Some(refusal) = new_mcp_server_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "mcp_server.created_by")?;
        if self.mcp_servers.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("mcp_server", new.id)));
        }
        if self
            .skills
            .contains_key(&SkillId::from_uuid(new.id.as_uuid()))
        {
            return Err(StoreError::Constraint(already_exists("skill", new.id)));
        }
        if self.mcp_servers.values().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(already_exists(
                "mcp_server",
                &new.name,
            )));
        }
        let server = McpServer {
            id: new.id,
            name: new.name,
            description: new.description,
            transport: new.transport,
            command: new.command,
            args: new.args,
            url: new.url,
            headers: new.headers,
            env: new.env,
            allow: new.allow,
            deny: new.deny,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.mcp_servers.insert(server.id, server.clone());
        Ok(server)
    }

    /// `update_skill`'s shape: `NotFound("mcp_server")` → an owned row's refusal (MOD-128 M1
    /// plan D7: never editable, so judged before the stamp) → `Stale(current)` →
    /// [`mcp_server_patch_refusal`] → a name another row holds → apply and stamp `now` (an
    /// all-`None` patch still stamps, as the Postgres trigger does).
    pub(super) fn update_mcp_server(
        &mut self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<McpServer>> {
        let current = self
            .mcp_servers
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            })?;
        // MOD-128 M1 plan D7: an owned row's definition is the catalogue's.
        if self.bundle_owner(id).is_some() {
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
        if let Some(name) = &patch.name
            && self
                .mcp_servers
                .values()
                .any(|row| row.id != id && row.name == *name)
        {
            return Err(StoreError::Constraint(already_exists("mcp_server", name)));
        }
        let row = self
            .mcp_servers
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        patch.apply(row);
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// Removes the server and every attachment that names it (`toolbox_binding.ref_id` has no
    /// foreign key, M1 D3), returning how many attachments went.
    pub(super) fn delete_mcp_server(&mut self, id: McpServerId) -> Result<u64> {
        // MOD-128 M1 plan D7: an owned row goes only with its entry.
        if let (Some(entry), Some(row)) = (self.bundle_owner(id), self.mcp_servers.get(&id)) {
            return Err(StoreError::Constraint(bundle_part_never_deletes(
                entry, &row.name,
            )));
        }
        if self.mcp_servers.remove(&id).is_none() {
            return Err(StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            });
        }
        let before = self.skill_bindings.len();
        self.skill_bindings
            .retain(|row| row.target != BindingRef::McpServer(id));
        Ok(u64::try_from(before - self.skill_bindings.len()).unwrap_or(u64::MAX))
    }

    /// Every command, by `name` bytes (`COLLATE "C"`).
    pub(super) fn command_rows(&self) -> Vec<Command> {
        let mut rows: Vec<Command> = self.commands.values().cloned().collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// Order: [`new_command_refusal`]; `require_user(created_by, "command.created_by")`; a taken
    /// id → `already_exists("command", id)`; a taken name → `already_exists("command", name)`.
    /// Both stamps are `now`. An id another kind holds is no refusal: the binding key carries the
    /// kind (MOD-127 M3 D1).
    pub(super) fn create_command(
        &mut self,
        new: NewCommand,
        now: DateTime<Utc>,
    ) -> Result<Command> {
        if let Some(refusal) = new_command_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "command.created_by")?;
        if self.commands.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("command", new.id)));
        }
        if self.commands.values().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(already_exists("command", &new.name)));
        }
        let command = Command {
            id: new.id,
            name: new.name,
            description: new.description,
            body: new.body,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.commands.insert(command.id, command.clone());
        Ok(command)
    }

    /// `update_mcp_server`'s shape: `NotFound("command")` → `Stale(current)` →
    /// [`command_patch_refusal`] → a name another row holds → apply and stamp `now` (an all-`None`
    /// patch still stamps, as the Postgres trigger does).
    pub(super) fn update_command(
        &mut self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Command>> {
        let current = self
            .commands
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = command_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(name) = &patch.name
            && self
                .commands
                .values()
                .any(|row| row.id != id && row.name == *name)
        {
            return Err(StoreError::Constraint(already_exists("command", name)));
        }
        let row = self
            .commands
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        patch.apply(row);
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// Removes the command and every attachment that names it (`toolbox_binding.ref_id` has no
    /// foreign key, M1 D3), returning how many attachments went.
    pub(super) fn delete_command(&mut self, id: CommandId) -> Result<u64> {
        if self.commands.remove(&id).is_none() {
            return Err(StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            });
        }
        let before = self.skill_bindings.len();
        self.skill_bindings
            .retain(|row| row.target != BindingRef::Command(id));
        Ok(u64::try_from(before - self.skill_bindings.len()).unwrap_or(u64::MAX))
    }

    /// Every env preset, by `name` bytes (`COLLATE "C"`).
    pub(super) fn env_preset_rows(&self) -> Vec<EnvPreset> {
        let mut rows: Vec<EnvPreset> = self.env_presets.values().cloned().collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// `create_command`'s order: [`new_env_preset_refusal`];
    /// `require_user(created_by, "env_preset.created_by")`; a taken id →
    /// `already_exists("env_preset", id)`; a taken name → `already_exists("env_preset", name)`.
    /// Both stamps are `now`. The entries are kept in the order given.
    pub(super) fn create_env_preset(
        &mut self,
        new: NewEnvPreset,
        now: DateTime<Utc>,
    ) -> Result<EnvPreset> {
        if let Some(refusal) = new_env_preset_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "env_preset.created_by")?;
        if self.env_presets.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("env_preset", new.id)));
        }
        if self.env_presets.values().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(already_exists(
                "env_preset",
                &new.name,
            )));
        }
        let preset = EnvPreset {
            id: new.id,
            name: new.name,
            description: new.description,
            entries: new.entries,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.env_presets.insert(preset.id, preset.clone());
        Ok(preset)
    }

    /// `update_command`'s shape: `NotFound("env_preset")` → `Stale(current)` →
    /// [`env_preset_patch_refusal`] → a name another row holds → apply and stamp `now` (an
    /// all-`None` patch still stamps, as the Postgres trigger does).
    pub(super) fn update_env_preset(
        &mut self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<EnvPreset>> {
        let current = self
            .env_presets
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = env_preset_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(name) = &patch.name
            && self
                .env_presets
                .values()
                .any(|row| row.id != id && row.name == *name)
        {
            return Err(StoreError::Constraint(already_exists("env_preset", name)));
        }
        let row = self
            .env_presets
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        patch.apply(row);
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// Removes the env preset and every attachment that names it (`toolbox_binding.ref_id` has no
    /// foreign key, M1 D3), returning how many attachments went.
    pub(super) fn delete_env_preset(&mut self, id: EnvPresetId) -> Result<u64> {
        if self.env_presets.remove(&id).is_none() {
            return Err(StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            });
        }
        let before = self.skill_bindings.len();
        self.skill_bindings
            .retain(|row| row.target != BindingRef::EnvPreset(id));
        Ok(u64::try_from(before - self.skill_bindings.len()).unwrap_or(u64::MAX))
    }

    /// Order: `new_skill_refusal`; `require_user(created_by, "skill.created_by")`; a taken id →
    /// `already_exists("skill", id)`; an id an MCP server holds → `already_exists("mcp_server",
    /// id)`; a taken name → `already_exists("skill", name)`. Writes the
    /// row and its version 1, both stamped `now`.
    pub(super) fn create_skill(
        &mut self,
        new: NewSkill,
        now: DateTime<Utc>,
    ) -> Result<(Skill, SkillVersion)> {
        if let Some(refusal) = new_skill_refusal(&new.name, &new.description, &new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "skill.created_by")?;
        if self.skills.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("skill", new.id)));
        }
        if self
            .mcp_servers
            .contains_key(&McpServerId::from_uuid(new.id.as_uuid()))
        {
            return Err(StoreError::Constraint(already_exists("mcp_server", new.id)));
        }
        if self.skills.values().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(already_exists("skill", &new.name)));
        }
        let skill = Skill {
            id: new.id,
            name: new.name,
            description: new.description,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        let version = SkillVersion {
            skill_id: new.id,
            version: 1,
            body: new.body,
            source: new.source,
            created_by: new.created_by,
            created_at: now,
        };
        self.skills.insert(skill.id, skill.clone());
        self.skill_versions.push(version.clone());
        Ok((skill, version))
    }

    /// `update_workspace`'s shape: `NotFound("skill")` → `Stale(current)` →
    /// `skill_patch_refusal` → a name another row holds → apply both `Some` fields and stamp
    /// `now` (an all-`None` patch still stamps, as the Postgres trigger does).
    pub(super) fn update_skill(
        &mut self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Skill>> {
        let current = self
            .skills
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "skill",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = skill_patch_refusal(&patch) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(name) = &patch.name
            && self
                .skills
                .values()
                .any(|row| row.id != id && row.name == *name)
        {
            return Err(StoreError::Constraint(already_exists("skill", name)));
        }
        let row = self
            .skills
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    // ---- MOD-26 milestone 1: the persona registry (plan D3-D5, blueprint §2.9) -------------

    /// Plan D4: name byte order (`COLLATE "C"`).
    pub(super) fn persona_rows(&self) -> Vec<Persona> {
        let mut rows: Vec<Persona> = self.personas.values().cloned().collect();
        rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        rows
    }

    /// Order: `new_persona_refusal`; a taken id → `already_exists("persona", id)`; a taken name
    /// → `already_exists("persona", name)`. Both stamps are `now`.
    pub(super) fn create_persona(
        &mut self,
        new: NewPersona,
        now: DateTime<Utc>,
    ) -> Result<Persona> {
        if let Some(refusal) = new_persona_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        if self.personas.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("persona", new.id)));
        }
        if self.personas.values().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(already_exists("persona", &new.name)));
        }
        let persona = Persona {
            id: new.id,
            name: new.name,
            description: new.description,
            body: new.body,
            tools: new.tools,
            permission: new.permission,
            created_at: now,
            updated_at: now,
        };
        self.personas.insert(persona.id, persona.clone());
        Ok(persona)
    }

    /// `update_skill`'s shape: `NotFound("persona")` → `Stale(current)` →
    /// `persona_patch_refusal` → a name another row holds → apply every `Some` field and stamp
    /// `now` (an all-`None` patch still stamps, as the Postgres trigger does).
    pub(super) fn update_persona(
        &mut self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Persona>> {
        let current = self
            .personas
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "persona",
                id: id.to_string(),
            })?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = persona_patch_refusal(&patch) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(name) = &patch.name
            && self
                .personas
                .values()
                .any(|row| row.id != id && row.name == *name)
        {
            return Err(StoreError::Constraint(already_exists("persona", name)));
        }
        let row = self
            .personas
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(name) = patch.name {
            row.name = name;
        }
        if let Some(description) = patch.description {
            row.description = description;
        }
        if let Some(body) = patch.body {
            row.body = body;
        }
        if let Some(tools) = patch.tools {
            row.tools = tools;
        }
        if let Some(permission) = patch.permission {
            row.permission = permission;
        }
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// MOD-26 M2 D14: `NotFound("persona")` → [`persona_is_bound`] naming every phase that binds
    /// it (graph → owner; a missing parent is named `?`, unreachable, B-5) → remove. MOD-137 D7,
    /// F8: a phase also holds it through `planner_persona_id`, `integrate_persona_id` and its
    /// `phase_part` rows, and the owner is the project slug, `workspace:<slug>` or `library`.
    pub(super) fn delete_persona(&mut self, id: PersonaId) -> Result<()> {
        let persona = self.personas.get(&id).ok_or_else(|| StoreError::NotFound {
            entity: "persona",
            id: id.to_string(),
        })?;
        let holds = |phase: &StepGraphPhase| {
            [
                phase.persona_id,
                phase.planner_persona_id,
                phase.integrate_persona_id,
            ]
            .contains(&Some(id))
                || self
                    .phase_parts
                    .range((phase.id, i32::MIN)..=(phase.id, i32::MAX))
                    .any(|(_, part)| part.persona_id == Some(id))
        };
        if self.phases.iter().any(holds) {
            let holders: Vec<(String, String, String)> = self
                .phases
                .iter()
                .filter(|phase| holds(phase))
                .map(|phase| {
                    let graph = self.graphs.get(&phase.graph_id);
                    let owner = graph.and_then(|graph| match graph.scope {
                        GraphScope::Project(project) => {
                            self.projects.get(&project).map(|row| row.slug.clone())
                        }
                        GraphScope::Workspace(workspace) => self
                            .workspaces
                            .get(&workspace)
                            .map(|row| format!("workspace:{}", row.slug)),
                        GraphScope::Library => Some("library".to_owned()),
                    });
                    (
                        owner.unwrap_or_else(|| "?".to_owned()),
                        graph.map_or_else(|| "?".to_owned(), |row| row.name.clone()),
                        phase.name.clone(),
                    )
                })
                .collect();
            return Err(StoreError::Constraint(persona_is_bound(
                &persona.name,
                &holders,
            )));
        }
        self.personas.remove(&id);
        Ok(())
    }

    /// MOD-26 D5: `fk_step_graph_phase_persona` in `references_no_row`'s words.
    pub(super) fn require_persona(&self, id: PersonaId) -> Result<()> {
        if self.personas.contains_key(&id) {
            Ok(())
        } else {
            Err(StoreError::Constraint(references_no_row(
                "step_graph_phase.persona_id",
                id,
                "persona",
            )))
        }
    }

    /// D89's order; pushes version `expected + 1` stamped `now`.
    pub(super) fn add_skill_version(
        &mut self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<SkillVersion>> {
        let head = self
            .skill_versions
            .iter()
            .filter(|row| row.skill_id == skill)
            .max_by_key(|row| row.version)
            .cloned();
        if let Some(head) = &head
            && head.version != expected
        {
            return Ok(CasOutcome::Stale(head.clone()));
        }
        if !self.skills.contains_key(&skill) {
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
        if let Some(refusal) = skill_body_refusal(&new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(new.created_by, "skill_version.created_by")?;
        let row = SkillVersion {
            skill_id: skill,
            version: expected + 1,
            body: new.body,
            source: new.source,
            created_by: new.created_by,
            created_at: now,
        };
        self.skill_versions.push(row.clone());
        Ok(CasOutcome::Applied(row))
    }

    /// D90's order. An attach with no row pushes a fresh id; with a row it replaces the five
    /// editable columns in place and stamps `now` (the id is kept); a detach removes the row.
    pub(super) fn set_skill_binding(
        &mut self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<Binding>>> {
        let current = self.skill_binding_at(key).cloned();
        if current.as_ref().map(|row| row.updated_at) != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // The target's own facts; an `mcp_server` attachment has no name to quote and no versions
        // (MOD-127 M2 D4).
        let skill_name = match key.target {
            BindingRef::Skill(skill) => self
                .skills
                .get(&skill)
                .map(|row| row.name.clone())
                .ok_or_else(|| StoreError::NotFound {
                    entity: "skill",
                    id: skill.to_string(),
                })?,
            BindingRef::McpServer(server) => {
                if !self.mcp_servers.contains_key(&server) {
                    return Err(StoreError::NotFound {
                        entity: "mcp_server",
                        id: server.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::Command(command) => {
                if !self.commands.contains_key(&command) {
                    return Err(StoreError::NotFound {
                        entity: "command",
                        id: command.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::EnvPreset(preset) => {
                if !self.env_presets.contains_key(&preset) {
                    return Err(StoreError::NotFound {
                        entity: "env_preset",
                        id: preset.to_string(),
                    });
                }
                String::new()
            }
        };
        let project_slug = match key.project {
            Some(id) => self
                .projects
                .get(&id)
                .map(|row| row.slug.clone())
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: id.to_string(),
                })?,
            None => String::new(),
        };
        let phase_project = match key.phase {
            Some(id) => {
                let phase = self.phase(id).ok_or_else(|| StoreError::NotFound {
                    entity: "step_graph_phase",
                    id: id.to_string(),
                })?;
                // MOD-137 F9: a phase of a workspace or library graph has no project, so rule 2
                // refuses its binding (plan D4: no use of a non-project graph yet).
                self.graphs
                    .get(&phase.graph_id)
                    .and_then(|graph| graph.scope.project_id())
            }
            None => None,
        };

        // MOD-127 D2: an unknown workspace or item kind is `NotFound`, as an unknown project or
        // phase is; `check_attachment` then judges the shape and the kind's project.
        let workspace_exists = match key.workspace {
            Some(id) if !self.workspaces.contains_key(&id) => {
                return Err(StoreError::NotFound {
                    entity: "workspace",
                    id: id.to_string(),
                });
            }
            _ => true,
        };
        let kind_project =
            match key.item_kind {
                Some(id) => Some(self.kinds.get(&id).map(|kind| kind.project_id).ok_or_else(
                    || StoreError::NotFound {
                        entity: "item_kind",
                        id: id.to_string(),
                    },
                )?),
                None => None,
            };

        let attachment = match change {
            BindingChange::Detach => {
                if let Some(row) = current {
                    self.skill_bindings.retain(|other| other.id != row.id);
                }
                return Ok(CasOutcome::Applied(None));
            }
            BindingChange::Attach(attachment) => attachment,
        };
        // MOD-128 M1 plan D7: an owned row reaches a run through its switch, never a generic
        // attachment; refused before the facts are built.
        if let BindingRef::McpServer(server) = key.target
            && self.bundle_owner(server).is_some()
            && let Some(row) = self.mcp_servers.get(&server)
        {
            return Err(StoreError::Constraint(bundle_part_never_attaches(
                &row.name,
            )));
        }
        let versions: Vec<i32> = match key.target {
            BindingRef::Skill(skill) => self
                .skill_version_rows(skill)
                .iter()
                .map(|row| row.version)
                .collect(),
            BindingRef::McpServer(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => {
                Vec::new()
            }
        };
        let repos: Vec<String> = key
            .project
            .map(|id| self.repo_rows(id))
            .unwrap_or_default()
            .into_iter()
            .map(|repo| repo.name)
            .collect();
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

        let row = Binding {
            id: current.map_or_else(SkillBindingId::new, |row| row.id),
            target: key.target,
            workspace_id: key.workspace,
            project_id: key.project,
            item_kind_id: key.item_kind,
            phase_id: key.phase,
            pinned_version: attachment.pinned_version,
            position: attachment.position,
            activation: attachment.activation,
            globs: stored.globs,
            languages: stored.languages,
            updated_at: now,
        };
        match self
            .skill_bindings
            .iter_mut()
            .find(|other| other.id == row.id)
        {
            Some(slot) => *slot = row.clone(),
            None => self.skill_bindings.push(row.clone()),
        }
        Ok(CasOutcome::Applied(Some(row)))
    }

    /// The value one rung currently holds for a key, for [`validate`]'s `not_above` peer.
    pub(super) fn setting_value(&self, rung: SettingRung, key: SettingKey) -> Option<Value> {
        self.stored_setting(rung, key).and_then(|row| row.value)
    }

    /// One setting with the rung row's token, or `None` when the rung's row is absent (D8).
    pub(super) fn stored_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> Option<StoredSetting> {
        match rung {
            SettingRung::App => {
                self.app_settings
                    .get(key.key())
                    .map(|(value, updated_at)| StoredSetting {
                        value: Some(value.clone()),
                        updated_at: *updated_at,
                    })
            }
            SettingRung::Project(id) => self.projects.get(&id).map(|project| StoredSetting {
                value: key
                    .spec()
                    .project_key
                    .and_then(|name| project.settings.get(name).cloned()),
                updated_at: project.updated_at,
            }),
            SettingRung::Phase(id) => self.phase(id).map(|phase| StoredSetting {
                value: phase.token_budget.map(Value::from),
                updated_at: phase.updated_at,
            }),
        }
    }

    /// Writes one setting on one rung, after the whole of [`validate`] (D7, D8).
    ///
    /// Validation runs before the compare-and-set on purpose: a value the reader would clamp is
    /// refused whether or not the caller's token was current, so "your edit was stale" never
    /// stands in for "that number does not mean what you think".
    pub(super) fn set_setting(
        &mut self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        let peer = key
            .spec()
            .not_above
            .and_then(|other| self.setting_value(rung, other));
        validate(key, rung.flag(), &value, peer.as_ref()).map_err(StoreError::Constraint)?;

        match rung {
            SettingRung::App => {
                let stored = self
                    .app_settings
                    .get(key.key())
                    .map(|(value, token)| (value.clone(), *token));
                // `expected: None` is "I expect no row" — the insert after a clear — so the two
                // that match are no row and no expectation, or a row whose token is the one held.
                let current = match (&stored, expected) {
                    (None, None) => true,
                    (Some((_, token)), Some(want)) => *token == want,
                    (None, Some(_)) | (Some(_), None) => false,
                };
                if current {
                    self.app_settings
                        .insert(key.key().to_owned(), (value.clone(), now));
                    return Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at: now,
                    }));
                }
                match stored {
                    Some((held, token)) => Ok(CasOutcome::Stale(StoredSetting {
                        value: Some(held),
                        updated_at: token,
                    })),
                    // A token for a row that is not there is a missing edit, not a stale one:
                    // there is nothing to hand back for the caller to reload from.
                    None => Err(StoreError::NotFound {
                        entity: "app_setting",
                        id: key.key().to_owned(),
                    }),
                }
            }
            SettingRung::Project(id) => {
                let token = expected
                    .ok_or_else(|| StoreError::Constraint(expected_on_row(key, "project")))?;
                let stored =
                    self.stored_setting(rung, key)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "project",
                            id: id.to_string(),
                        })?;
                if stored.updated_at != token {
                    return Ok(CasOutcome::Stale(stored));
                }
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let project = self
                    .projects
                    .get_mut(&id)
                    .expect("the row was read a statement ago under the same lock");
                let Some(map) = project.settings.as_object_mut() else {
                    return Err(StoreError::Constraint(project_settings_not_an_object(
                        id, key,
                    )));
                };
                map.insert(name.to_owned(), value.clone());
                project.updated_at = now;
                Ok(CasOutcome::Applied(StoredSetting {
                    value: Some(value),
                    updated_at: now,
                }))
            }
            SettingRung::Phase(id) => {
                let token = expected.ok_or_else(|| {
                    StoreError::Constraint(expected_on_row(key, "step_graph_phase"))
                })?;
                let stored =
                    self.stored_setting(rung, key)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "step_graph_phase",
                            id: id.to_string(),
                        })?;
                if stored.updated_at != token {
                    return Ok(CasOutcome::Stale(stored));
                }
                // `validate` has already narrowed this rung to `i32::MAX` (flag C), so the `None`
                // arm is unreachable — and it is still an error rather than an `expect`, because
                // "unreachable" here depends on a guard two modules away and a panic is a poor way
                // to find out it moved (review L6).
                let budget = value
                    .as_i64()
                    .and_then(|number| i32::try_from(number).ok())
                    .ok_or_else(|| {
                        StoreError::Constraint(format!(
                            "`{key}` = {value} does not fit `step_graph_phase.token_budget`, \
                             which is INTEGER"
                        ))
                    })?;
                let phase = self
                    .phase_mut(id)
                    .expect("the row was read a statement ago under the same lock");
                phase.token_budget = Some(budget);
                phase.updated_at = now;
                let graph = phase.graph_id;
                self.bump_graph(graph, now);
                Ok(CasOutcome::Applied(StoredSetting {
                    value: Some(value),
                    updated_at: now,
                }))
            }
        }
    }

    /// Removes one setting from one rung under CAS; `Applied` always carries `value: None` (D8).
    pub(super) fn clear_setting(
        &mut self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        match rung {
            SettingRung::App => {
                let Some((held, token)) = self
                    .app_settings
                    .get(key.key())
                    .map(|(value, token)| (value.clone(), *token))
                else {
                    return Err(StoreError::NotFound {
                        entity: "app_setting",
                        id: key.key().to_owned(),
                    });
                };
                if token != expected {
                    return Ok(CasOutcome::Stale(StoredSetting {
                        value: Some(held),
                        updated_at: token,
                    }));
                }
                self.app_settings.remove(key.key());
                // Flag D: a cleared App setting has no row left to carry a token, so the deleted
                // row's is what comes back and the next `set_setting` passes `expected: None`.
                Ok(CasOutcome::Applied(StoredSetting {
                    value: None,
                    updated_at: token,
                }))
            }
            SettingRung::Project(id) => {
                let stored =
                    self.stored_setting(rung, key)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "project",
                            id: id.to_string(),
                        })?;
                if stored.updated_at != expected {
                    return Ok(CasOutcome::Stale(stored));
                }
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let project = self
                    .projects
                    .get_mut(&id)
                    .expect("the row was read a statement ago under the same lock");
                let Some(map) = project.settings.as_object_mut() else {
                    return Err(StoreError::Constraint(project_settings_not_an_object(
                        id, key,
                    )));
                };
                map.remove(name);
                project.updated_at = now;
                Ok(CasOutcome::Applied(StoredSetting {
                    value: None,
                    updated_at: now,
                }))
            }
            SettingRung::Phase(id) => {
                let stored =
                    self.stored_setting(rung, key)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "step_graph_phase",
                            id: id.to_string(),
                        })?;
                if stored.updated_at != expected {
                    return Ok(CasOutcome::Stale(stored));
                }
                let phase = self
                    .phase_mut(id)
                    .expect("the row was read a statement ago under the same lock");
                phase.token_budget = None;
                phase.updated_at = now;
                let graph = phase.graph_id;
                self.bump_graph(graph, now);
                Ok(CasOutcome::Applied(StoredSetting {
                    value: None,
                    updated_at: now,
                }))
            }
        }
    }

    /// One queue key with its token (MOD-12 M2 D9), or `None` when the target's row is absent:
    /// no `app_setting` row, no such project, or no box of `user` by that id.
    pub(super) fn queue_setting(
        &self,
        user: Option<UserId>,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Option<QueueStored> {
        let name = key.as_str();
        match target {
            QueueTarget::App => self.app_settings.get(name).map(|(value, at)| QueueStored {
                value: Some(value.clone()),
                token: QueueToken::Stamp(Some(*at)),
            }),
            QueueTarget::Project(id) => self.projects.get(&id).map(|project| QueueStored {
                value: project.settings.get(name).cloned(),
                token: QueueToken::Stamp(Some(project.updated_at)),
            }),
            QueueTarget::Box(id) => self
                .boxes
                .get(&id)
                .filter(|row| Some(row.user_id) == user)
                .map(|row| QueueStored {
                    value: row.settings.get(name).cloned(),
                    token: QueueToken::EditVersion(row.edit_version),
                }),
        }
    }

    /// MOD-158 D1: the `qdrant_url` row as [`StoredQdrantUrl`] reads it.
    pub(super) fn qdrant_url(&self) -> Option<StoredQdrantUrl> {
        self.app_settings
            .get(QDRANT_URL_KEY)
            .map(|(value, token)| StoredQdrantUrl::from_row(value, *token))
    }

    /// Writes (`Some`) or clears (`None`) one queue key (MOD-12 M2 D9): the target and token
    /// refusals, the validator on a set, then the row as `set_setting`'s `App` and `Project` rungs
    /// and `edit_box`'s lookup and guards do. `now` stands in for Postgres's trigger.
    pub(super) fn write_queue_setting(
        &mut self,
        user: Option<UserId>,
        target: QueueTarget,
        key: QueueSetting,
        value: Option<Value>,
        expected: QueueToken,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = queue_token_refusal(key, target, expected, value.is_none()) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(value) = &value {
            key.validate(value).map_err(StoreError::Constraint)?;
        }
        let name = key.as_str();
        match (target, expected) {
            (QueueTarget::App, QueueToken::Stamp(want)) => {
                let stored = self.queue_setting(user, target, key);
                // `Stamp(None)` is "I expect no row": no row and no expectation match, or a row
                // whose token is the one held.
                let current = match (&stored, want) {
                    (None, None) => true,
                    (Some(row), Some(_)) => row.token == expected,
                    (None, Some(_)) | (Some(_), None) => false,
                };
                if !current {
                    return match stored {
                        Some(row) => Ok(CasOutcome::Stale(row)),
                        None => Err(StoreError::NotFound {
                            entity: "app_setting",
                            id: name.to_owned(),
                        }),
                    };
                }
                Ok(CasOutcome::Applied(match value {
                    Some(value) => {
                        self.app_settings
                            .insert(name.to_owned(), (value.clone(), now));
                        QueueStored {
                            value: Some(value),
                            token: QueueToken::Stamp(Some(now)),
                        }
                    }
                    None => {
                        self.app_settings.remove(name);
                        QueueStored {
                            value: None,
                            token: QueueToken::Stamp(None),
                        }
                    }
                }))
            }
            (QueueTarget::Project(id), QueueToken::Stamp(Some(_))) => {
                let stored =
                    self.queue_setting(user, target, key)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "project",
                            id: id.to_string(),
                        })?;
                if stored.token != expected {
                    return Ok(CasOutcome::Stale(stored));
                }
                let project = self
                    .projects
                    .get_mut(&id)
                    .expect("the row was read a statement ago under the same lock");
                let Some(map) = project.settings.as_object_mut() else {
                    return Err(StoreError::Constraint(project_settings_not_an_object(
                        id, key,
                    )));
                };
                match &value {
                    Some(value) => map.insert(name.to_owned(), value.clone()),
                    None => map.remove(name),
                };
                project.updated_at = now;
                Ok(CasOutcome::Applied(QueueStored {
                    value,
                    token: QueueToken::Stamp(Some(now)),
                }))
            }
            (QueueTarget::Box(id), QueueToken::EditVersion(want)) => {
                let Some(row) = self
                    .boxes
                    .get_mut(&id)
                    .filter(|row| Some(row.user_id) == user)
                else {
                    return Err(StoreError::NotFound {
                        entity: "box",
                        id: id.to_string(),
                    });
                };
                if row.edit_version != want {
                    return Ok(CasOutcome::Stale(QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    }));
                }
                let Some(map) = row.settings.as_object_mut() else {
                    return Err(StoreError::Constraint(
                        BOX_SETTINGS_NOT_AN_OBJECT.to_owned(),
                    ));
                };
                match &value {
                    Some(value) => map.insert(name.to_owned(), value.clone()),
                    None => map.remove(name),
                };
                row.edit_version += 1;
                row.updated_at = now;
                Ok(CasOutcome::Applied(QueueStored {
                    value,
                    token: QueueToken::EditVersion(row.edit_version),
                }))
            }
            // `queue_token_refusal` has refused every other pair; one it let through by mistake is a
            // refusal here too, not a panic in the store (review R1).
            _ => Err(StoreError::Constraint(format!(
                "`{key}` on {target:?} does not take {expected:?}"
            ))),
        }
    }

    /// The `box_probe_spec` row with its token (MOD-51 D2): `app_settings` holds it beside the
    /// ten `SettingKey` rows, under a key no `SettingKey` spells.
    pub(super) fn box_probe_spec(&self) -> Option<StoredSetting> {
        self.app_settings
            .get(BOX_PROBE_SPEC_KEY)
            .map(|(value, updated_at)| StoredSetting {
                value: Some(value.clone()),
                updated_at: *updated_at,
            })
    }

    /// The overlay's compare-and-set (MOD-51 D2): both refusals first, then the `App` rung's
    /// `(stored, expected)` rule of [`set_setting`](State::set_setting), except that a miss over
    /// no row is `Stale(None)` rather than `NotFound`. `now` stands in for Postgres's
    /// `DEFAULT now()` / `set_updated_at`.
    pub(super) fn set_box_probe_spec(
        &mut self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<StoredSetting>>> {
        if overlay.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(StoreError::Constraint(
                BOX_PROBE_SPEC_NOT_AN_OBJECT.to_owned(),
            ));
        }
        if overlay.is_none() && expected.is_none() {
            return Err(StoreError::Constraint(
                BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN.to_owned(),
            ));
        }
        let stored = self.box_probe_spec();
        // `expected: None` is "I expect no row", as on the `App` rung.
        let current = match (&stored, expected) {
            (None, None) => true,
            (Some(row), Some(want)) => row.updated_at == want,
            (None, Some(_)) | (Some(_), None) => false,
        };
        if !current {
            return Ok(CasOutcome::Stale(stored));
        }
        Ok(CasOutcome::Applied(match overlay {
            Some(value) => {
                self.app_settings
                    .insert(BOX_PROBE_SPEC_KEY.to_owned(), (value.clone(), now));
                Some(StoredSetting {
                    value: Some(value),
                    updated_at: now,
                })
            }
            None => {
                self.app_settings.remove(BOX_PROBE_SPEC_KEY);
                None
            }
        }))
    }
}
