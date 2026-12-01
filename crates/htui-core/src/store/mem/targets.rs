//! `State`'s targets, child boxes, remote binds and liveness.

use super::*;

/// MOD-130 M1 T2: the target writers (P4-P6, P9, blueprint B2-B4, B10). The built-in `local`
/// row is not in `targets` (blueprint B8), so each writer names it by id or name itself.
impl State {
    /// A stored target, the built-in one included, or `NotFound`.
    pub(super) fn target_row(&self, id: TargetId) -> Result<Target> {
        if id == seed::LOCAL_TARGET_ID {
            return Ok(seed::local_target(DateTime::UNIX_EPOCH));
        }
        self.targets
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "target",
                id: id.to_string(),
            })
    }

    /// Whether a target other than `except` holds `name`, the local target's name included.
    pub(super) fn target_name_held(&self, name: &str, except: Option<TargetId>) -> bool {
        name == seed::LOCAL_TARGET_NAME
            || self
                .targets
                .values()
                .any(|row| Some(row.id) != except && row.name == name)
    }

    /// [`WriteStore::create_target`]'s order: local kind, name, locator, taken id, taken name.
    pub(super) fn create_target(&mut self, new: NewTarget, now: DateTime<Utc>) -> Result<Target> {
        if new.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) =
            target_name_refusal(&new.name).or_else(|| locator_refusal(&new.locator))
        {
            return Err(StoreError::Constraint(refusal));
        }
        if new.id == seed::LOCAL_TARGET_ID || self.targets.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("target", new.id)));
        }
        if self.target_name_held(&new.name, None) {
            return Err(StoreError::Constraint(target_name_taken(&new.name)));
        }
        let row = Target {
            id: new.id,
            name: new.name,
            kind: new.kind,
            locator: new.locator,
            box_id: None,
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now,
            updated_at: now,
        };
        self.targets.insert(row.id, row.clone());
        Ok(row)
    }

    /// [`WriteStore::edit_target`]'s order: unknown, local, name and locator, `Stale`, taken name.
    pub(super) fn edit_target(
        &mut self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Target>> {
        let current = self.target_row(id)?;
        if current.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) = edit
            .name
            .as_deref()
            .and_then(target_name_refusal)
            .or_else(|| edit.locator.as_ref().and_then(locator_refusal))
        {
            return Err(StoreError::Constraint(refusal));
        }
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(name) = &edit.name
            && self.target_name_held(name, Some(id))
        {
            return Err(StoreError::Constraint(target_name_taken(name)));
        }
        let row = self
            .targets
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(name) = edit.name {
            row.name = name;
        }
        if let Some(locator) = edit.locator {
            if locator != row.locator {
                row.probed_at = None;
                row.probed_by = None;
                row.probe_error = None;
                row.image_digest = None;
            }
            row.locator = locator;
        }
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// [`WriteStore::attach_child_box`]'s order, then the insert and the binding, each only when
    /// it is not already so: a repeat writes nothing.
    pub(super) fn attach_child_box(
        &mut self,
        new: NewChildBox,
        now: DateTime<Utc>,
    ) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let target = self.target_row(new.target)?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Docker {
            return Err(StoreError::Constraint(target_takes_no_container(
                &target.name,
                target.kind,
            )));
        }
        let Some(parent) = self.boxes.get(&new.parent) else {
            return Err(StoreError::Constraint(references_no_row(
                "box.parent_box_id",
                new.parent,
                "box",
            )));
        };
        if parent.kind == BoxKind::Container {
            return Err(StoreError::Constraint(child_box_needs_a_machine(
                new.parent,
            )));
        }
        let user_id = parent.user_id;
        if let Some(child) = self.boxes.get(&new.id)
            && (child.kind != BoxKind::Container || child.parent_box_id != Some(new.parent))
        {
            return Err(StoreError::Constraint(box_not_a_child_of(
                new.id, new.parent,
            )));
        }
        if let Some(other) = self
            .targets
            .values()
            .find(|row| row.id != target.id && row.box_id == Some(new.id))
        {
            return Err(StoreError::Constraint(box_bound_to_other_target(
                new.id,
                &other.name,
            )));
        }
        if let Some(other) = target.box_id.filter(|other| *other != new.id) {
            return Err(StoreError::Constraint(target_bound_elsewhere(
                &target.name,
                other,
            )));
        }
        let child = self
            .boxes
            .entry(new.id)
            .or_insert_with(|| BoxRow {
                id: new.id,
                user_id,
                hostname: new.hostname,
                os_family: None,
                os_version: String::new(),
                arch: String::new(),
                cpu: String::new(),
                ram_mb: None,
                gpu_present: false,
                gpu_vendor: None,
                htui_version: String::new(),
                probed_tags: Vec::new(),
                declared_tags: Vec::new(),
                quirks: String::new(),
                settings: Value::Object(serde_json::Map::new()),
                registered_at: now,
                last_seen_at: now,
                last_probed_at: None,
                updated_at: now,
                edit_version: 0,
                kind: BoxKind::Container,
                parent_box_id: Some(new.parent),
            })
            .clone();
        let target = if target.box_id == Some(new.id) {
            target
        } else {
            let row = self
                .targets
                .get_mut(&target.id)
                .expect("a docker target is a stored one, read under the same lock");
            row.box_id = Some(new.id);
            row.updated_at = now;
            row.clone()
        };
        Ok(AttachedBox { child, target })
    }

    /// [`WriteStore::bind_remote_box`]'s order (MOD-131 M1, P9), then the insert and the
    /// binding: a repeat on the target's own box writes nothing.
    pub(super) fn bind_remote_box(
        &mut self,
        new: NewRemoteBox,
        now: DateTime<Utc>,
    ) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let target = self.target_row(new.target)?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Ssh {
            return Err(StoreError::Constraint(target_takes_no_machine(
                &target.name,
                target.kind,
            )));
        }
        let Some(owner) = self.boxes.get(&new.owner) else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        let user_id = owner.user_id;
        match target.box_id {
            Some(bound) if bound == new.id => {
                let child = self
                    .boxes
                    .get(&bound)
                    .cloned()
                    .expect("a bound box is a stored one: target.box_id is a foreign key");
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        if self.boxes.contains_key(&new.id) {
            return Err(StoreError::Constraint(box_not_a_remote(new.id)));
        }
        let child = BoxRow {
            id: new.id,
            user_id,
            hostname: new.hostname,
            os_family: Some(new.os_family),
            os_version: String::new(),
            arch: String::new(),
            cpu: String::new(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            htui_version: String::new(),
            probed_tags: Vec::new(),
            declared_tags: Vec::new(),
            quirks: String::new(),
            settings: Value::Object(serde_json::Map::new()),
            registered_at: now,
            last_seen_at: now,
            last_probed_at: None,
            updated_at: now,
            edit_version: 0,
            kind: BoxKind::Machine,
            parent_box_id: None,
        };
        self.boxes.insert(child.id, child.clone());
        let row = self
            .targets
            .get_mut(&target.id)
            .expect("an ssh target is a stored one, read under the same lock");
        row.box_id = Some(new.id);
        row.updated_at = now;
        Ok(AttachedBox {
            child,
            target: row.clone(),
        })
    }

    /// [`WriteStore::bind_remote_container`]'s order (MOD-131 M3, P37), then the two inserts and
    /// the binding: a repeat on the target's own container writes nothing.
    pub(super) fn bind_remote_container(
        &mut self,
        new: NewRemoteContainer,
        now: DateTime<Utc>,
    ) -> Result<AttachedBox> {
        for hostname in [&new.hostname, &new.container_hostname] {
            if hostname.trim().is_empty() {
                return Err(StoreError::Constraint(box_hostname_is_blank()));
            }
            if hostname.contains('\0') {
                return Err(StoreError::Constraint(has_nul("box.hostname")));
            }
        }
        if new.arch.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.arch")));
        }
        let target = self.target_row(new.target)?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::SshDocker {
            return Err(StoreError::Constraint(target_takes_no_remote_container(
                &target.name,
                target.kind,
            )));
        }
        let Some(owner) = self.boxes.get(&new.owner) else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        let user_id = owner.user_id;
        match target.box_id {
            Some(bound) if bound == new.container => {
                let child = self
                    .boxes
                    .get(&bound)
                    .cloned()
                    .expect("a bound box is a stored one: target.box_id is a foreign key");
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        for id in [new.machine, new.container] {
            if self.boxes.contains_key(&id) {
                return Err(StoreError::Constraint(box_not_a_remote(id)));
            }
        }
        if new.machine == new.container {
            // One id for both: `PgStore` refuses it before its inserts, as here.
            return Err(StoreError::Constraint(box_not_a_remote(new.container)));
        }
        let row = |id, hostname, os_family, kind, parent_box_id| BoxRow {
            id,
            user_id,
            hostname,
            os_family,
            os_version: String::new(),
            arch: String::new(),
            cpu: String::new(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            htui_version: String::new(),
            probed_tags: Vec::new(),
            declared_tags: Vec::new(),
            quirks: String::new(),
            settings: Value::Object(serde_json::Map::new()),
            registered_at: now,
            last_seen_at: now,
            last_probed_at: None,
            updated_at: now,
            edit_version: 0,
            kind,
            parent_box_id,
        };
        let machine = BoxRow {
            arch: new.arch,
            ..row(
                new.machine,
                new.hostname,
                Some(new.os_family),
                BoxKind::Machine,
                None,
            )
        };
        let child = row(
            new.container,
            new.container_hostname,
            None,
            BoxKind::Container,
            Some(new.machine),
        );
        self.boxes.insert(machine.id, machine);
        self.boxes.insert(child.id, child.clone());
        let row = self
            .targets
            .get_mut(&target.id)
            .expect("an ssh_docker target is a stored one, read under the same lock");
        row.box_id = Some(new.container);
        row.updated_at = now;
        Ok(AttachedBox {
            child,
            target: row.clone(),
        })
    }

    /// The live `enrolled` target bound to `box_id` (MOD-47 M3, D6): the target a worker box's
    /// pick runs on. Of several, the first by name bytes, as `PgStore` orders them.
    pub(super) fn enrolled_target_of(&self, box_id: BoxId) -> Option<&Target> {
        self.targets
            .values()
            .filter(|target| {
                target.kind == TargetKind::Enrolled
                    && target.box_id == Some(box_id)
                    && target.retired_at.is_none()
            })
            .min_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()))
    }

    /// The target that makes `box_id` a remote box, when one does: an `ssh` target bound to it
    /// (MOD-131 M1, P9) or an `ssh_docker` target bound to one of its containers (M3, P37). Of
    /// several, the first by name bytes, as `PgStore` orders them.
    pub(super) fn remote_target_of(&self, box_id: BoxId) -> Option<&Target> {
        self.targets
            .values()
            .filter(|target| match (target.kind, target.box_id) {
                (TargetKind::Ssh, Some(bound)) => bound == box_id,
                (TargetKind::SshDocker, Some(bound)) => self
                    .boxes
                    .get(&bound)
                    .is_some_and(|child| child.parent_box_id == Some(box_id)),
                _ => false,
            })
            .min_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()))
    }

    /// [`WriteStore::record_target_probe`]'s order (MOD-44 M1, P12), then the writes. Every
    /// refusal is decided before any write ([`State::box_probe_refusal`] stands in for
    /// [`State::record_box_probe`]'s own), so a refusal leaves the store as it stood.
    pub(super) fn record_target_probe(
        &mut self,
        probe: &TargetProbe,
        now: DateTime<Utc>,
    ) -> Result<Target> {
        let target = self.target_row(probe.target)?;
        if target.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_takes_no_probe(&target.name)));
        }
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        let Some(bound) = target.box_id else {
            return Err(StoreError::Constraint(target_not_bound(&target.name)));
        };
        match &probe.outcome {
            TargetProbeOutcome::Probed {
                child,
                os_family,
                arch,
                image_digest,
            } => {
                if child.box_id != bound {
                    return Err(StoreError::Constraint(probe_of_another_box(
                        &target.name,
                        child.box_id,
                        bound,
                    )));
                }
                if let Some(refusal) = probe_digest_refusal(&target, image_digest.as_deref()) {
                    return Err(StoreError::Constraint(refusal));
                }
                if arch.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("box.arch")));
                }
                self.box_probe_refusal(child)?;
                self.prober_refusal(probe.by)?;
                self.record_box_probe(child, now)?;
                let row = self
                    .boxes
                    .get_mut(&bound)
                    .expect("record_box_probe found the bound box under the same lock");
                row.os_family = Some(*os_family);
                row.arch.clone_from(arch);
                let row = self
                    .targets
                    .get_mut(&target.id)
                    .expect("a bound target is a stored one, read under the same lock");
                row.probed_at = Some(probe.at);
                row.probed_by = Some(probe.by);
                row.probe_error = None;
                row.image_digest.clone_from(image_digest);
                row.updated_at = now;
                Ok(row.clone())
            }
            TargetProbeOutcome::Failed { error } => {
                if error.trim().is_empty() {
                    return Err(StoreError::Constraint(probe_error_is_blank(&target.name)));
                }
                if error.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("target.probe_error")));
                }
                self.prober_refusal(probe.by)?;
                let row = self
                    .targets
                    .get_mut(&target.id)
                    .expect("a bound target is a stored one, read under the same lock");
                row.probed_at = Some(probe.at);
                row.probed_by = Some(probe.by);
                row.probe_error = Some(error.clone());
                row.updated_at = now;
                Ok(row.clone())
            }
        }
    }

    /// MOD-130 M1 T4 (D14, blueprint B3): a target named as a level's value is the local one,
    /// or a stored one that is not retired; one naming no row is `references_no_row(column)`.
    pub(super) fn level_target_refusal(
        &self,
        column: &str,
        target: Option<TargetId>,
    ) -> Result<()> {
        let Some(id) = target else {
            return Ok(());
        };
        if id == seed::LOCAL_TARGET_ID {
            return Ok(());
        }
        match self.targets.get(&id) {
            None => Err(StoreError::Constraint(references_no_row(
                column, id, "target",
            ))),
            Some(row) if row.retired_at.is_some() => {
                Err(StoreError::Constraint(target_retired(&row.name)))
            }
            Some(_) => Ok(()),
        }
    }

    /// [`WriteStore::set_project_target`]'s order: unknown project, the target, `Stale`.
    pub(super) fn set_project_target(
        &mut self,
        id: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Project>> {
        let current = self
            .projects
            .get(&id)
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: id.to_string(),
            })?;
        self.level_target_refusal("project.target_id", target)?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        let row = self
            .projects
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        row.target_id = target;
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// [`WriteStore::set_graph_target`]'s order, then the write and one bump (D11).
    pub(super) fn set_graph_target(
        &mut self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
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
        self.level_target_refusal("step_graph.target_id", target)?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        self.graphs
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock")
            .target_id = target;
        self.bump_graph(id, now);
        Ok(CasOutcome::Applied(self.graphs[&id].clone()))
    }

    /// The Settings default row, parsed (blueprint B11).
    pub(super) fn default_target(&self) -> Result<Option<DefaultTarget>> {
        self.app_settings
            .get(DEFAULT_TARGET_KEY)
            .map(|(value, updated_at)| DefaultTarget::parse(value, *updated_at))
            .transpose()
    }

    /// [`WriteStore::set_default_target`]: the clear refusal, the target, then
    /// [`set_box_probe_spec`](State::set_box_probe_spec)'s token rule.
    pub(super) fn set_default_target(
        &mut self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<DefaultTarget>>> {
        if target.is_none() && expected.is_none() {
            return Err(StoreError::Constraint(
                DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN.to_owned(),
            ));
        }
        self.level_target_refusal("app_setting.default_target", target)?;
        let stored = self.default_target()?;
        let current = match (&stored, expected) {
            (None, None) => true,
            (Some(row), Some(want)) => row.updated_at == want,
            (None, Some(_)) | (Some(_), None) => false,
        };
        if !current {
            return Ok(CasOutcome::Stale(stored));
        }
        Ok(CasOutcome::Applied(match target {
            Some(target) => {
                self.app_settings.insert(
                    DEFAULT_TARGET_KEY.to_owned(),
                    (DefaultTarget::value(target), now),
                );
                Some(DefaultTarget {
                    target,
                    updated_at: now,
                })
            }
            None => {
                self.app_settings.remove(DEFAULT_TARGET_KEY);
                None
            }
        }))
    }

    /// The P9 labels (blueprint B5) of every level and the Settings default naming `id`.
    pub(super) fn target_users(&self, id: TargetId) -> Result<Vec<String>> {
        let slug = |project: ProjectId| {
            self.projects
                .get(&project)
                .map_or_else(|| project.to_string(), |row| row.slug.clone())
        };
        let mut users: Vec<String> = self
            .projects
            .values()
            .filter(|row| row.target_id == Some(id))
            .map(|row| target_user_project(&row.slug))
            .collect();
        users.extend(
            self.graphs
                .values()
                .filter(|row| row.target_id == Some(id))
                .map(|row| match row.scope {
                    GraphScope::Project(project) => {
                        target_user_graph(&row.name, Some(&slug(project)), None)
                    }
                    GraphScope::Workspace(workspace) => {
                        let owner = self
                            .workspaces
                            .get(&workspace)
                            .map_or_else(|| workspace.to_string(), |row| row.slug.clone());
                        target_user_graph(&row.name, None, Some(&owner))
                    }
                    GraphScope::Library => target_user_graph(&row.name, None, None),
                }),
        );
        users.extend(
            self.items
                .values()
                .filter(|row| row.target_id == Some(id))
                .map(|row| target_user_item(&row.key, &slug(row.project_id))),
        );
        if self
            .default_target()?
            .is_some_and(|default| default.target == id)
        {
            users.push(TARGET_USER_DEFAULT.to_owned());
        }
        Ok(users)
    }

    /// The refusals [`WriteStore::retire_target`] and [`WriteStore::delete_target`] share:
    /// unknown, local, in use.
    pub(super) fn target_free(&self, id: TargetId) -> Result<Target> {
        let current = self.target_row(id)?;
        if current.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        let users = self.target_users(id)?;
        if !users.is_empty() {
            return Err(StoreError::Constraint(target_in_use(&current.name, &users)));
        }
        Ok(current)
    }

    /// [`WriteStore::retire_target`]: the shared refusals, `Stale`, then `retired_at` unless it
    /// is set already.
    pub(super) fn retire_target(
        &mut self,
        id: TargetId,
        expected: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Target>> {
        let current = self.target_free(id)?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if current.retired_at.is_some() {
            return Ok(CasOutcome::Applied(current));
        }
        let row = self
            .targets
            .get_mut(&id)
            .expect("a target that is not local is a stored one, read under the same lock");
        row.retired_at = Some(now);
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// [`WriteStore::delete_target`]: the shared refusals, then run history (MOD-130 M2 P9:
    /// `target_has_runs`, as `PgStore` answers it), then a bound `ssh` target's remote box
    /// or a bound `ssh_docker` target's container (MOD-131 M1, M3 P37: `target_has_remote_box`),
    /// then the delete.
    pub(super) fn delete_target(&mut self, id: TargetId) -> Result<()> {
        let current = self.target_free(id)?;
        let runs = self
            .runs
            .values()
            .filter(|run| run.target_id == Some(id))
            .count();
        if runs > 0 {
            return Err(StoreError::Constraint(target_has_runs(
                &current.name,
                u64::try_from(runs).unwrap_or_default(),
            )));
        }
        if matches!(current.kind, TargetKind::Ssh | TargetKind::SshDocker)
            && current.box_id.is_some()
        {
            return Err(StoreError::Constraint(target_has_remote_box(&current.name)));
        }
        self.targets.remove(&id);
        Ok(())
    }

    /// [`WriteStore::box_target`] (MOD-43 M1, P2): another user's or an unknown box, then a
    /// container, then the box's live `enrolled` target (MOD-47 M3, D6; nothing is created for a
    /// worker box), then the stored row, else a new one under the first free
    /// [`box_target_names`] name. The write lock serialises two first asks.
    pub(super) fn box_target(
        &mut self,
        user: Option<UserId>,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Target> {
        let Some(row) = self
            .boxes
            .get(&box_id)
            .filter(|row| Some(row.user_id) == user)
        else {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        };
        if row.kind == BoxKind::Container {
            return Err(StoreError::Constraint(box_target_refused(&row.hostname)));
        }
        if let Some(ssh) = self.remote_target_of(box_id) {
            return Err(StoreError::Constraint(box_target_is_remote(
                &row.hostname,
                &ssh.name,
            )));
        }
        if let Some(enrolled) = self.enrolled_target_of(box_id) {
            return Ok(enrolled.clone());
        }
        if let Some(bound) = self
            .targets
            .values()
            .find(|target| target.kind == TargetKind::Local && target.box_id == Some(box_id))
        {
            return Ok(bound.clone());
        }
        let [plain, suffixed] = box_target_names(&row.hostname, box_id);
        let name = if self.target_name_held(&plain, None) {
            suffixed
        } else {
            plain
        };
        if self.target_name_held(&name, None) {
            return Err(StoreError::Constraint(target_name_taken(&name)));
        }
        let created = Target {
            id: TargetId::new(),
            name,
            kind: TargetKind::Local,
            locator: Value::Object(serde_json::Map::new()),
            box_id: Some(box_id),
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now,
            updated_at: now,
        };
        self.targets.insert(created.id, created.clone());
        Ok(created)
    }

    /// [`WriteStore::box_choices`] (MOD-43 M1, P4): the item first, then this user's machines by
    /// hostname bytes and id, each with [`State::missing_for`]'s set and the repos of the item's
    /// default scope it has no checkout of ([`no_checkout_of`]; none for this box, P7, nor for an
    /// enrolled box, whose worker clones the repo itself, MOD-47 M3 D4).
    pub(super) fn box_choices(
        &self,
        user: Option<UserId>,
        item: ItemId,
        at: DateTime<Utc>,
    ) -> Result<BoxChoices> {
        let head = self.require_item(item)?;
        let required = head.required_tags.clone();
        let repos: Vec<ScopeRepo<'_>> = self
            .repos
            .values()
            .filter(|repo| repo.project_id == head.project_id && repo.is_live())
            .map(|repo| (repo.id, repo.name.as_str(), repo.is_primary))
            .collect();
        let no_checkout = |box_id: BoxId| {
            if self.this_box == Some(box_id) || self.enrolled_target_of(box_id).is_some() {
                return Vec::new();
            }
            no_checkout_of(&head.touched_paths, &repos, |repo| {
                self.repo_box_paths
                    .iter()
                    .any(|path| path.repo_id == repo && path.box_id == box_id)
            })
        };
        let mut machines: Vec<&BoxRow> = self
            .boxes
            .values()
            .filter(|row| {
                Some(row.user_id) == user
                    && row.kind == BoxKind::Machine
                    && self.remote_target_of(row.id).is_none()
            })
            .collect();
        machines.sort_by(|left, right| {
            left.hostname
                .as_bytes()
                .cmp(right.hostname.as_bytes())
                .then_with(|| left.id.cmp(&right.id))
        });
        let boxes = machines
            .into_iter()
            .map(|row| BoxChoice {
                box_id: row.id,
                hostname: row.hostname.clone(),
                executor: Executor::of(&row.settings),
                last_seen_at: row.last_seen_at,
                missing: self.missing_for(&required, row.id),
                no_checkout: no_checkout(row.id),
            })
            .collect();
        Ok(BoxChoices { at, boxes })
    }

    /// [`WriteStore::liveness`] (MOD-43 M3, P4), Postgres's three statements over one lock: the
    /// item's `queued` and `running` runs by `(queued_at, id)`, each joined to the box it waits
    /// for or runs on (a run whose box is gone is left out, as the inner join leaves it), a
    /// `running` run's `running` steps by `(position, attempt, fanout_index)` with their
    /// [`event_stored`](State::event_stored) stamp and [`deadline_of`] their run's snapshot, then
    /// the two windows. `at` is this handle's clock, read before the lock.
    pub(super) fn liveness(&self, item: ItemId, at: DateTime<Utc>) -> LivenessRead {
        let stored =
            |key: QueueSetting| self.app_settings.get(key.as_str()).map(|(value, _)| value);
        let windows = LivenessWindows::from_app(
            stored(QueueSetting::LivenessQuietSeconds),
            stored(QueueSetting::LivenessNoWorkerSeconds),
        );
        let mut runs: Vec<&Run> = self
            .runs
            .values()
            .filter(|run| {
                run.item_id == Some(item)
                    && matches!(run.status, RunStatus::Queued | RunStatus::Running)
            })
            .collect();
        runs.sort_by_key(|run| (run.queued_at, run.id));
        let runs = runs
            .into_iter()
            .filter_map(|run| {
                let row = self
                    .boxes
                    .get(&run.executing_box_id.unwrap_or(run.target_box_id))?;
                Some(RunEvidence {
                    run: run.id,
                    kind: run.kind,
                    status: run.status,
                    lease_held: self.lease_owners.contains_key(&run.id),
                    lease_expires_at: run.lease_expires_at,
                    waits_on: WaitBox {
                        box_id: row.id,
                        hostname: row.hostname.clone(),
                        executor: Executor::of(&row.settings),
                        executor_seen_at: self.executor_seen.get(&row.id).copied(),
                    },
                    steps: self.running_step_evidence(run),
                })
            })
            .collect();
        LivenessRead { at, windows, runs }
    }

    /// The `running` steps of `run` when it is `running` (none otherwise), by
    /// `(position, attempt, fanout_index)`, as [`State::liveness`] reads them.
    pub(super) fn running_step_evidence(&self, run: &Run) -> Vec<StepEvidence> {
        if run.status != RunStatus::Running {
            return Vec::new();
        }
        let mut steps: Vec<&RunStep> = self
            .steps
            .values()
            .filter(|step| step.run_id == run.id && step.status == StepStatus::Running)
            .collect();
        steps.sort_by_key(|step| (step.position, step.attempt, step.fanout_index));
        steps
            .into_iter()
            .map(|step| StepEvidence {
                step: step.id,
                started_at: step.started_at,
                last_stored_at: self.event_stored.get(&step.id).copied(),
                deadline_seconds: deadline_of(run.graph_snapshot.as_ref(), step.position),
                promoted: step.promoted_at.is_some(),
            })
            .collect()
    }
}
