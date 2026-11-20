//! `impl ComponentStore for MemStore` (MOD-117 M2, plan D2-D7): each method one `read` or
//! `write` closure over [`State`], with `PgStore`'s check order and refusal texts. The write lock
//! is plan D5's store-wide lock: an add or a use checks every stored host port under it. A child
//! module of `mem.rs`, so it reaches `State`'s private fields.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};

use super::{MemStore, State};
use crate::model::{
    COMPONENT_SPEC_FORMAT, Component, ComponentId, ComponentPort, ComponentProject,
    ComponentUseRow, NewComponent, ProjectId, ProjectUse, WorkspaceComponents, WorkspaceId,
    compose_word,
};
use crate::store::error::{Result, StoreError};
use crate::store::{
    ComponentStore, component_is_project_only, component_kind_from_newer_htui,
    component_name_taken, component_port_taken, component_service_clash, project_not_in_workspace,
};

impl ComponentStore for MemStore {
    async fn workspace_components(&self, workspace: WorkspaceId) -> Result<WorkspaceComponents> {
        self.read(|state| state.workspace_components(workspace))
    }

    async fn component_host_ports(&self) -> Result<Vec<(u16, String)>> {
        Ok(self.read(|state| state.stored_host_ports(None)))
    }

    async fn add_component(&self, new: NewComponent) -> Result<Component> {
        let now = self.now();
        self.write(|state| state.add_component(new, now))
    }

    async fn remove_component(&self, id: ComponentId) -> Result<WorkspaceComponents> {
        self.write(|state| state.remove_component(id))
    }

    async fn set_component_use(
        &self,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
    ) -> Result<WorkspaceComponents> {
        let now = self.now();
        self.write(|state| state.set_component_use(component, project, use_, now))
    }
}

fn not_found(entity: &'static str, id: impl ToString) -> StoreError {
    StoreError::NotFound {
        entity,
        id: id.to_string(),
    }
}

impl State {
    /// The trait's read: members by position then slug (never the scope row), components by
    /// name, uses by `(component, project)` id.
    fn workspace_components(&self, workspace: WorkspaceId) -> Result<WorkspaceComponents> {
        let row = self
            .workspaces
            .get(&workspace)
            .ok_or_else(|| not_found("workspace", workspace))?;
        let mut members: Vec<(i32, ComponentProject)> = self
            .workspace_project_rows(workspace)
            .into_iter()
            .filter_map(|link| {
                self.projects
                    .get(&link.project_id)
                    .filter(|project| project.owner_workspace_id.is_none())
                    .map(|project| {
                        (
                            link.position,
                            ComponentProject {
                                id: project.id,
                                slug: project.slug.clone(),
                                name: project.name.clone(),
                                bound: project.secret_provider.is_some(),
                            },
                        )
                    })
            })
            .collect();
        members.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.slug.cmp(&b.1.slug)));
        let mut components: Vec<Component> = self
            .components
            .values()
            .filter(|component| component.workspace_id == workspace)
            .cloned()
            .collect();
        components.sort_by(|a, b| a.name.cmp(&b.name));
        let uses = self
            .component_uses
            .values()
            .filter(|row| {
                self.components
                    .get(&row.component_id)
                    .is_some_and(|component| component.workspace_id == workspace)
            })
            .cloned()
            .collect();
        Ok(WorkspaceComponents {
            workspace_id: workspace,
            workspace_slug: row.slug.clone(),
            projects: members.into_iter().map(|(_, project)| project).collect(),
            components,
            uses,
        })
    }

    /// Every stored host port with its owner, by port then owner; `except`'s own instance left
    /// out (the row a use rewrites).
    fn stored_host_ports(&self, except: Option<(ComponentId, ProjectId)>) -> Vec<(u16, String)> {
        let workspaces: BTreeSet<WorkspaceId> = self
            .components
            .values()
            .map(|component| component.workspace_id)
            .collect();
        let mut ports = Vec::new();
        for workspace in workspaces {
            let Ok(mut rows) = self.workspace_components(workspace) else {
                continue;
            };
            if let Some((component, project)) = except {
                rows.uses
                    .retain(|row| !(row.component_id == component && row.project_id == project));
            }
            ports.extend(rows.host_ports());
        }
        ports.sort();
        ports
    }

    /// Plan D6, D10: the first of `ports` a stored row holds.
    fn port_refusal(
        &self,
        ports: &[ComponentPort],
        except: Option<(ComponentId, ProjectId)>,
    ) -> Result<()> {
        let stored = self.stored_host_ports(except);
        for port in ports {
            if let Some((_, owner)) = stored.iter().find(|(host, _)| *host == port.host) {
                return Err(StoreError::Constraint(component_port_taken(
                    port.host, owner,
                )));
            }
        }
        Ok(())
    }

    fn is_member(&self, workspace: WorkspaceId, project: ProjectId) -> bool {
        self.workspace_projects
            .iter()
            .any(|row| row.workspace_id == workspace && row.project_id == project)
    }

    /// Plan D6's order: unknown rows, membership, a newer kind, the row's rules, the name, a
    /// service clash, a stored port. The kind's spec and format are copied (plan D2).
    fn add_component(&mut self, new: NewComponent, now: DateTime<Utc>) -> Result<Component> {
        let workspace = self
            .workspaces
            .get(&new.workspace_id)
            .ok_or_else(|| not_found("workspace", new.workspace_id))?;
        let kind = self
            .component_kinds
            .get(&new.kind_id)
            .ok_or_else(|| not_found("component_kind", new.kind_id))?;
        if let Some(project) = new.project_id {
            let row = self
                .projects
                .get(&project)
                .ok_or_else(|| not_found("project", project))?;
            if !self.is_member(new.workspace_id, project) {
                return Err(StoreError::Constraint(project_not_in_workspace(
                    &row.slug,
                    &workspace.slug,
                )));
            }
        }
        if kind.spec_format > COMPONENT_SPEC_FORMAT {
            return Err(StoreError::Constraint(component_kind_from_newer_htui(
                &kind.slug,
                kind.spec_format,
            )));
        }
        if let Some(refusal) = new.refusal(&kind.spec) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut rows = self.workspace_components(new.workspace_id)?;
        if rows.components.iter().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(component_name_taken(&new.name)));
        }
        let component = new.preview(kind, now);
        rows.components.push(component.clone());
        rows.components.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(service) = rows.service_clash() {
            return Err(StoreError::Constraint(component_service_clash(&service)));
        }
        self.port_refusal(&component.ports, None)?;
        if self.components.contains_key(&component.id) {
            // PgStore's primary key violation, as `map_sqlx` words it.
            return Err(StoreError::Constraint(
                "component_pkey: duplicate key value violates unique constraint \
                 \"component_pkey\""
                    .to_owned(),
            ));
        }
        self.components.insert(component.id, component.clone());
        Ok(component)
    }

    /// The component and its uses go; no lock is needed for a delete (plan D5).
    fn remove_component(&mut self, id: ComponentId) -> Result<WorkspaceComponents> {
        let component = self
            .components
            .remove(&id)
            .ok_or_else(|| not_found("component", id))?;
        self.component_uses
            .retain(|(component, _), _| *component != id);
        self.workspace_components(component.workspace_id)
    }

    /// Plan D6's order: unknown rows, membership, a project-only component, then for an own
    /// instance its ports, a service clash and a stored port (its own row's left out).
    fn set_component_use(
        &mut self,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
        now: DateTime<Utc>,
    ) -> Result<WorkspaceComponents> {
        let row = self
            .components
            .get(&component)
            .ok_or_else(|| not_found("component", component))?;
        let member = self
            .projects
            .get(&project)
            .ok_or_else(|| not_found("project", project))?;
        let workspace = self
            .workspaces
            .get(&row.workspace_id)
            .ok_or_else(|| not_found("workspace", row.workspace_id))?;
        if !self.is_member(row.workspace_id, project) {
            return Err(StoreError::Constraint(project_not_in_workspace(
                &member.slug,
                &workspace.slug,
            )));
        }
        if row.project_id.is_some() {
            return Err(StoreError::Constraint(component_is_project_only(&row.name)));
        }
        let workspace = row.workspace_id;
        let key = (component, project);
        match use_ {
            ProjectUse::Workspace => {
                self.component_uses.remove(&key);
            }
            ProjectUse::Unused => {
                let updated_at = self
                    .component_uses
                    .get(&key)
                    .map_or(now, |row| super::component_kind::stamp(row.updated_at, now));
                self.component_uses.insert(
                    key,
                    ComponentUseRow {
                        component_id: component,
                        project_id: project,
                        use_: ProjectUse::Unused,
                        instance: None,
                        updated_at,
                    },
                );
            }
            ProjectUse::Own(ports) => {
                if let Some(refusal) = row.own_ports_refusal(&ports) {
                    return Err(StoreError::Constraint(refusal));
                }
                let word = compose_word(&member.slug);
                let mut rows = self.workspace_components(workspace)?;
                let previous = rows
                    .uses
                    .iter()
                    .position(|row| row.component_id == component && row.project_id == project)
                    .map(|at| rows.uses.remove(at));
                let updated_at = previous
                    .as_ref()
                    .map_or(now, |row| super::component_kind::stamp(row.updated_at, now));
                let instance = match previous {
                    Some(ComponentUseRow {
                        use_: ProjectUse::Own(_),
                        instance: Some(instance),
                        ..
                    }) => instance,
                    _ => rows.free_instance_word(component, &word),
                };
                let written = ComponentUseRow {
                    component_id: component,
                    project_id: project,
                    use_: ProjectUse::Own(ports),
                    instance: Some(instance),
                    updated_at,
                };
                rows.uses.push(written.clone());
                rows.uses
                    .sort_by_key(|row| (row.component_id, row.project_id));
                if let Some(service) = rows.service_clash() {
                    return Err(StoreError::Constraint(component_service_clash(&service)));
                }
                let ProjectUse::Own(ports) = &written.use_ else {
                    unreachable!("written as own a statement ago");
                };
                self.port_refusal(ports, Some(key))?;
                self.component_uses.insert(key, written);
            }
        }
        self.workspace_components(workspace)
    }

    /// Plan D4: `component.workspace_id ... ON DELETE CASCADE`, and `component_use` with it.
    pub(super) fn drop_workspace_components(&mut self, workspace: WorkspaceId) {
        self.components
            .retain(|_, component| component.workspace_id != workspace);
        let components = &self.components;
        self.component_uses
            .retain(|(component, _), _| components.contains_key(component));
    }

    /// Plan D4: `fk_component_member` and `fk_component_use_member ... ON DELETE CASCADE`: the
    /// link of `project` to `workspace` went (`None`: every link, a project delete), and with it
    /// the project's own components and its uses there.
    pub(super) fn drop_member_components(
        &mut self,
        workspace: Option<WorkspaceId>,
        project: ProjectId,
    ) {
        let in_scope = |of: WorkspaceId| workspace.is_none_or(|workspace| workspace == of);
        self.components.retain(|_, component| {
            !(component.project_id == Some(project) && in_scope(component.workspace_id))
        });
        let components = &self.components;
        self.component_uses.retain(|(component, member), _| {
            components
                .get(component)
                .is_some_and(|component| !(*member == project && in_scope(component.workspace_id)))
        });
    }

    /// MOD-117 M2 plan D6: the `(component name, workspace slug)` pairs made from `kind`, by
    /// workspace slug, then name.
    pub(super) fn component_kind_users(
        &self,
        kind: crate::model::ComponentKindId,
    ) -> Vec<(String, String)> {
        let mut users: Vec<(String, String)> = self
            .components
            .values()
            .filter(|component| component.kind_id == kind)
            .map(|component| {
                let workspace = self.workspaces.get(&component.workspace_id).map_or_else(
                    || component.workspace_id.to_string(),
                    |workspace| workspace.slug.clone(),
                );
                (workspace, component.name.clone())
            })
            .collect();
        users.sort();
        users
            .into_iter()
            .map(|(workspace, name)| (name, workspace))
            .collect()
    }
}

#[cfg(all(test, feature = "demo"))]
mod tests {
    use super::*;
    use crate::fixtures::ids;
    use crate::store::ComponentKindStore;

    #[tokio::test]
    async fn adding_refuses_a_kind_from_a_newer_htui() {
        let store = MemStore::demo();
        let postgres = store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "postgres")
            .expect("seeded");
        store.write(|state| {
            state
                .component_kinds
                .get_mut(&postgres.id)
                .expect("seeded")
                .spec_format = COMPONENT_SPEC_FORMAT + 1;
        });
        let new = NewComponent {
            id: ComponentId::new(),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: None,
            name: "db".to_owned(),
            kind_id: postgres.id,
            version: "18".to_owned(),
            containers: vec!["main".to_owned()],
            services: Vec::new(),
            ports: vec![ComponentPort {
                container: "main".to_owned(),
                port: "db".to_owned(),
                host: 5432,
            }],
        };
        assert_eq!(new.refusal(&postgres.spec), None, "otherwise a good row");
        assert_eq!(
            store.add_component(new).await,
            Err(StoreError::Constraint(component_kind_from_newer_htui(
                "postgres",
                COMPONENT_SPEC_FORMAT + 1
            )))
        );
        assert_eq!(
            store
                .workspace_components(ids::WORKSPACE_PLATFORM)
                .await
                .map(|rows| rows.components),
            Ok(Vec::new())
        );
    }

    #[tokio::test]
    async fn adding_with_an_id_in_use_is_refused() {
        let store = MemStore::demo();
        let redis = store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "redis")
            .expect("seeded");
        let new = |name: &str, host: u16| NewComponent {
            id: ComponentId(uuid::Uuid::nil()),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: None,
            name: name.to_owned(),
            kind_id: redis.id,
            version: "8".to_owned(),
            containers: vec!["main".to_owned()],
            services: Vec::new(),
            ports: vec![ComponentPort {
                container: "main".to_owned(),
                port: "redis".to_owned(),
                host,
            }],
        };
        store
            .add_component(new("cache", 6379))
            .await
            .expect("add_component");
        let refused = store.add_component(new("other", 6380)).await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{refused:?}"
        );
    }

    struct FrozenClock(DateTime<Utc>);

    impl crate::clock::Clock for FrozenClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    #[tokio::test]
    async fn set_component_use_moves_updated_at_under_a_frozen_clock() {
        let t0 = DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant");
        let store = MemStore::demo().with_clock(std::sync::Arc::new(FrozenClock(t0)));
        let postgres = store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "postgres")
            .expect("seeded");
        let db = store
            .add_component(NewComponent {
                id: ComponentId::new(),
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_id: None,
                name: "db".to_owned(),
                kind_id: postgres.id,
                version: "18".to_owned(),
                containers: vec!["main".to_owned()],
                services: Vec::new(),
                ports: vec![ComponentPort {
                    container: "main".to_owned(),
                    port: "db".to_owned(),
                    host: 5432,
                }],
            })
            .await
            .expect("add_component");
        let own = |host: u16| {
            ProjectUse::Own(vec![ComponentPort {
                container: "main".to_owned(),
                port: "db".to_owned(),
                host,
            }])
        };
        let t1 = store
            .set_component_use(db.id, ids::PROJECT_AGY, own(5433))
            .await
            .expect("Own")
            .uses[0]
            .updated_at;
        let t2 = store
            .set_component_use(db.id, ids::PROJECT_AGY, own(5434))
            .await
            .expect("Own -> Own")
            .uses[0]
            .updated_at;
        assert!(t2 > t1, "Own -> Own under frozen clock: {t1} -> {t2}");
        let t3 = store
            .set_component_use(db.id, ids::PROJECT_AGY, ProjectUse::Unused)
            .await
            .expect("Own -> Unused")
            .uses[0]
            .updated_at;
        assert!(t3 > t2, "Own -> Unused under frozen clock: {t2} -> {t3}");
        let t4 = store
            .set_component_use(db.id, ids::PROJECT_AGY, ProjectUse::Unused)
            .await
            .expect("Unused -> Unused")
            .uses[0]
            .updated_at;
        assert!(t4 > t3, "Unused -> Unused under frozen clock: {t3} -> {t4}");
        let t5 = store
            .set_component_use(db.id, ids::PROJECT_AGY, own(5435))
            .await
            .expect("Unused -> Own")
            .uses[0]
            .updated_at;
        assert!(t5 > t4, "Unused -> Own under frozen clock: {t4} -> {t5}");
    }
}
