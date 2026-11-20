//! Workspace components on Postgres (MOD-117 M2, plan D2-D7; `0054_workspace_components.sql`).
//!
//! `impl ComponentStore for PgStore`, a child of `pg` as `component_kind.rs` is, and the only
//! Rust that names `component` and `component_use`: neither table is mirrored, and no
//! `ReadStore` read sees them (plan D5).
//!
//! A write that can place a host port (an add, a use) takes the `component_ports` advisory lock
//! first and checks every stored host port under it, so two writes at once serialise and the
//! second sees the first's ports. Not a table lock: a workspace delete, a project delete or an
//! unlink cascades into both tables (`ROW EXCLUSIVE`) while an add's `INSERT` holds `FOR KEY
//! SHARE` on the rows the delete removes, and a table lock would close that cycle (`40P01`). A
//! delete takes no lock: it only frees ports. An add copies its kind's spec and format inside
//! the `INSERT` (`INSERT … SELECT … FROM component_kind`, plan D2), so a newer htui's unknown
//! fields survive in the copy.

use chrono::{DateTime, Utc};
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, Component, ComponentId, ComponentKindId, ComponentKindSpec,
    ComponentPort, ComponentProject, ComponentUseRow, NewComponent, ProjectId, ProjectUse,
    WorkspaceComponents, WorkspaceId, compose_word,
};
use htui_core::store::{
    ComponentStore, Result, StoreError, component_is_project_only, component_kind_from_newer_htui,
    component_name_taken, component_port_taken, component_service_clash, project_not_in_workspace,
};
use sqlx::PgConnection;
use sqlx::types::Json;

use super::PgStore;
use super::component_kind::kind_for_share_on;
use super::write::advisory_xact_lock;
use crate::error::map_sqlx;

/// The advisory lock every port-placing write takes first (plan D5).
const PORTS_LOCK: &str = "component_ports";

/// `component`'s name constraint in `0054_workspace_components.sql`.
const NAME_UNIQUE: &str = "uq_component_name";

/// `component`'s workspace foreign key in `0054_workspace_components.sql`.
const COMPONENT_WORKSPACE: &str = "component_workspace_id_fkey";

/// `component`'s kind foreign key in `0054_workspace_components.sql`.
const COMPONENT_KIND: &str = "component_kind_id_fkey";

/// `component`'s member foreign key: a project-only row's project is in the workspace.
const COMPONENT_MEMBER: &str = "fk_component_member";

/// `component_use`'s component foreign key in `0054_workspace_components.sql`.
const USE_COMPONENT: &str = "fk_component_use_component";

/// `component_use`'s member foreign key.
const USE_MEMBER: &str = "fk_component_use_member";

/// A `component` row as selected, with its kind's slug.
struct ComponentRow {
    id: ComponentId,
    workspace_id: WorkspaceId,
    project_id: Option<ProjectId>,
    name: String,
    kind_id: ComponentKindId,
    kind_slug: String,
    spec: Json<ComponentKindSpec>,
    spec_format: i16,
    version: String,
    containers: Vec<String>,
    services: Vec<String>,
    ports: Json<Vec<ComponentPort>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ComponentRow {
    fn into_component(self) -> Result<Component> {
        Ok(Component {
            spec_format: u32::try_from(self.spec_format).map_err(|_| {
                StoreError::Backend(format!(
                    "component `{}` has spec_format {}",
                    self.name, self.spec_format
                ))
            })?,
            id: self.id,
            workspace_id: self.workspace_id,
            project_id: self.project_id,
            name: self.name,
            kind_id: self.kind_id,
            kind_slug: self.kind_slug,
            spec: self.spec.0,
            version: self.version,
            containers: self.containers,
            services: self.services,
            ports: self.ports.0,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// A `component_use` row as selected.
struct UseRow {
    component_id: ComponentId,
    project_id: ProjectId,
    mode: String,
    ports: Option<Json<Vec<ComponentPort>>>,
    instance: Option<String>,
    updated_at: DateTime<Utc>,
}

impl UseRow {
    fn into_use(self) -> Result<ComponentUseRow> {
        let use_ = match (self.mode.as_str(), self.ports) {
            ("own", Some(ports)) => ProjectUse::Own(ports.0),
            ("none", None) => ProjectUse::Unused,
            (mode, _) => {
                return Err(StoreError::Backend(format!(
                    "component_use ({}, {}) has mode `{mode}` against its ports",
                    self.component_id, self.project_id
                )));
            }
        };
        Ok(ComponentUseRow {
            component_id: self.component_id,
            project_id: self.project_id,
            use_,
            instance: self.instance,
            updated_at: self.updated_at,
        })
    }
}

fn not_found(entity: &'static str, id: impl ToString) -> StoreError {
    StoreError::NotFound {
        entity,
        id: id.to_string(),
    }
}

/// Whether `err` is a `code` violation of `constraint`.
fn violates(err: &sqlx::Error, code: &str, constraint: &str) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db)
            if db.code().as_deref() == Some(code) && db.constraint() == Some(constraint)
    )
}

/// `workspace.slug` of `workspace`, or `None`.
async fn workspace_slug_on(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
) -> Result<Option<String>> {
    sqlx::query_scalar!(
        "SELECT slug FROM workspace WHERE id = $1",
        workspace.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// `project.slug` of `project`, or `None`.
async fn project_slug_on(conn: &mut PgConnection, project: ProjectId) -> Result<Option<String>> {
    sqlx::query_scalar!("SELECT slug FROM project WHERE id = $1", project.as_uuid())
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)
}

/// Whether `project` is a member of `workspace` (`workspace_project`).
async fn is_member_on(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
    project: ProjectId,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workspace_project
                           WHERE workspace_id = $1 AND project_id = $2) AS "member!""#,
        workspace.as_uuid(),
        project.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// The trait's read on `conn`: members by position then slug (never the scope row), components
/// by name in byte order, uses by `(component, project)` id.
async fn workspace_components_on(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
) -> Result<WorkspaceComponents> {
    let workspace_slug = workspace_slug_on(conn, workspace)
        .await?
        .ok_or_else(|| not_found("workspace", workspace))?;
    let projects = sqlx::query_as!(
        ComponentProject,
        r#"SELECT p.id                          AS "id: ProjectId",
                  p.slug,
                  p.name,
                  p.secret_provider IS NOT NULL AS "bound!"
             FROM workspace_project wp
             JOIN project p ON p.id = wp.project_id
            WHERE wp.workspace_id = $1 AND p.owner_workspace_id IS NULL
            ORDER BY wp.position, p.slug COLLATE "C""#,
        workspace.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let components = sqlx::query_as!(
        ComponentRow,
        r#"SELECT c.id           AS "id: ComponentId",
                  c.workspace_id AS "workspace_id: WorkspaceId",
                  c.project_id   AS "project_id: ProjectId",
                  c.name,
                  c.kind_id      AS "kind_id: ComponentKindId",
                  k.slug         AS kind_slug,
                  c.spec         AS "spec: Json<ComponentKindSpec>",
                  c.spec_format,
                  c.version,
                  c.containers,
                  c.services,
                  c.ports        AS "ports: Json<Vec<ComponentPort>>",
                  c.created_at,
                  c.updated_at
             FROM component c
             JOIN component_kind k ON k.id = c.kind_id
            WHERE c.workspace_id = $1
            ORDER BY c.name COLLATE "C""#,
        workspace.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .into_iter()
    .map(ComponentRow::into_component)
    .collect::<Result<Vec<_>>>()?;
    let uses = sqlx::query_as!(
        UseRow,
        r#"SELECT component_id AS "component_id: ComponentId",
                  project_id   AS "project_id: ProjectId",
                  mode,
                  ports        AS "ports: Json<Vec<ComponentPort>>",
                  instance,
                  updated_at
             FROM component_use
            WHERE workspace_id = $1
            ORDER BY component_id, project_id"#,
        workspace.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .into_iter()
    .map(UseRow::into_use)
    .collect::<Result<Vec<_>>>()?;
    Ok(WorkspaceComponents {
        workspace_id: workspace,
        workspace_slug,
        projects,
        components,
        uses,
    })
}

/// Every stored host port with its owner as [`WorkspaceComponents::host_ports`] names it, by
/// port then owner; `except`'s own instance left out (the row a use rewrites).
async fn stored_host_ports_on(
    conn: &mut PgConnection,
    except: Option<(ComponentId, ProjectId)>,
) -> Result<Vec<(u16, String)>> {
    let components = sqlx::query!(
        r#"SELECT c.name,
                  w.slug  AS workspace_slug,
                  c.ports AS "ports: Json<Vec<ComponentPort>>"
             FROM component c
             JOIN workspace w ON w.id = c.workspace_id"#,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let own = sqlx::query!(
        r#"SELECT u.component_id AS "component_id: ComponentId",
                  u.project_id   AS "project_id: ProjectId",
                  c.name,
                  p.slug         AS project_slug,
                  w.slug         AS workspace_slug,
                  u.ports        AS "ports!: Json<Vec<ComponentPort>>"
             FROM component_use u
             JOIN component c ON c.id = u.component_id
             JOIN project p ON p.id = u.project_id
             JOIN workspace w ON w.id = u.workspace_id
            WHERE u.mode = 'own'"#,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let mut ports = Vec::new();
    for row in components {
        let owner = format!("`{}` of {}", row.name, row.workspace_slug);
        ports.extend(row.ports.0.iter().map(|port| (port.host, owner.clone())));
    }
    for row in own {
        if except == Some((row.component_id, row.project_id)) {
            continue;
        }
        let owner = format!(
            "`{}` (own instance of {}) of {}",
            row.name, row.project_slug, row.workspace_slug
        );
        ports.extend(row.ports.0.iter().map(|port| (port.host, owner.clone())));
    }
    ports.sort();
    Ok(ports)
}

/// Plan D6, D10: the first of `ports` a stored row holds.
async fn port_refusal_on(
    conn: &mut PgConnection,
    ports: &[ComponentPort],
    except: Option<(ComponentId, ProjectId)>,
) -> Result<()> {
    let stored = stored_host_ports_on(conn, except).await?;
    for port in ports {
        if let Some((_, owner)) = stored.iter().find(|(host, _)| *host == port.host) {
            return Err(StoreError::Constraint(component_port_taken(
                port.host, owner,
            )));
        }
    }
    Ok(())
}

/// MOD-117 M2 plan D6: the `(component name, workspace slug)` pairs made from `kind`, by
/// workspace slug, then name, in byte order.
pub(super) async fn component_kind_users_on(
    conn: &mut PgConnection,
    kind: ComponentKindId,
) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query!(
        r#"SELECT c.name, w.slug AS workspace_slug
             FROM component c
             JOIN workspace w ON w.id = c.workspace_id
            WHERE c.kind_id = $1
            ORDER BY w.slug COLLATE "C", c.name COLLATE "C""#,
        kind.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .into_iter()
    .map(|row| (row.name, row.workspace_slug))
    .collect())
}

impl PgStore {
    /// Plan D6's order under the lock: unknown rows, membership, a newer kind, the row's rules,
    /// the name, a service clash, a stored port; then the insert that copies the kind.
    async fn add_component_on(conn: &mut PgConnection, new: NewComponent) -> Result<Component> {
        advisory_xact_lock(conn, PORTS_LOCK.to_owned()).await?;
        let workspace_slug = workspace_slug_on(conn, new.workspace_id)
            .await?
            .ok_or_else(|| not_found("workspace", new.workspace_id))?;
        let kind = kind_for_share_on(conn, new.kind_id)
            .await?
            .ok_or_else(|| not_found("component_kind", new.kind_id))?;
        let project_slug = match new.project_id {
            Some(project) => Some(
                project_slug_on(conn, project)
                    .await?
                    .ok_or_else(|| not_found("project", project))?,
            ),
            None => None,
        };
        if let (Some(project), Some(slug)) = (new.project_id, project_slug.as_deref())
            && !is_member_on(conn, new.workspace_id, project).await?
        {
            return Err(StoreError::Constraint(project_not_in_workspace(
                slug,
                &workspace_slug,
            )));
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
        let mut rows = workspace_components_on(conn, new.workspace_id).await?;
        if rows.components.iter().any(|row| row.name == new.name) {
            return Err(StoreError::Constraint(component_name_taken(&new.name)));
        }
        let candidate = new.preview(&kind, Utc::now());
        rows.components.push(candidate);
        rows.components.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(service) = rows.service_clash() {
            return Err(StoreError::Constraint(component_service_clash(&service)));
        }
        port_refusal_on(conn, &new.ports, None).await?;
        let row = sqlx::query_as!(
            ComponentRow,
            r#"WITH c AS (
                   INSERT INTO component
                       (id, workspace_id, project_id, name, kind_id, spec, spec_format, version,
                        containers, services, ports)
                   SELECT $1, $2, $3, $4, k.id, k.spec, k.spec_format, $6, $7, $8, $9
                     FROM component_kind k
                    WHERE k.id = $5
                   RETURNING *
               )
               SELECT c.id           AS "id!: ComponentId",
                      c.workspace_id AS "workspace_id!: WorkspaceId",
                      c.project_id   AS "project_id: ProjectId",
                      c.name         AS "name!",
                      c.kind_id      AS "kind_id!: ComponentKindId",
                      k.slug         AS "kind_slug!",
                      c.spec         AS "spec!: Json<ComponentKindSpec>",
                      c.spec_format  AS "spec_format!",
                      c.version      AS "version!",
                      c.containers   AS "containers!",
                      c.services     AS "services!",
                      c.ports        AS "ports!: Json<Vec<ComponentPort>>",
                      c.created_at   AS "created_at!",
                      c.updated_at   AS "updated_at!"
                 FROM c
                 JOIN component_kind k ON k.id = c.kind_id"#,
            new.id.as_uuid(),
            new.workspace_id.as_uuid(),
            new.project_id.map(|project| project.as_uuid()),
            new.name,
            new.kind_id.as_uuid(),
            new.version,
            &new.containers,
            &new.services,
            Json(&new.ports) as _,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|err| {
            if violates(&err, "23505", NAME_UNIQUE) {
                StoreError::Constraint(component_name_taken(&new.name))
            } else if violates(&err, "23503", COMPONENT_WORKSPACE) {
                not_found("workspace", new.workspace_id)
            } else if violates(&err, "23503", COMPONENT_KIND) {
                not_found("component_kind", new.kind_id)
            } else if violates(&err, "23503", COMPONENT_MEMBER) {
                StoreError::Constraint(project_not_in_workspace(
                    project_slug.as_deref().unwrap_or_default(),
                    &workspace_slug,
                ))
            } else {
                map_sqlx(err)
            }
        })?
        .ok_or_else(|| not_found("component_kind", new.kind_id))?;
        row.into_component()
    }

    /// Plan D6's order under the lock: unknown rows, membership, a project-only component, then
    /// for an own instance its ports, a service clash and a stored port (its own row's left
    /// out); then the write.
    async fn set_component_use_on(
        conn: &mut PgConnection,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
    ) -> Result<WorkspaceId> {
        advisory_xact_lock(conn, PORTS_LOCK.to_owned()).await?;
        let row = sqlx::query!(
            r#"SELECT workspace_id AS "workspace_id: WorkspaceId",
                      project_id   AS "project_id: ProjectId",
                      name
                 FROM component
                WHERE id = $1"#,
            component.as_uuid(),
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| not_found("component", component))?;
        let project_slug = project_slug_on(conn, project)
            .await?
            .ok_or_else(|| not_found("project", project))?;
        let workspace = row.workspace_id;
        let workspace_slug = workspace_slug_on(conn, workspace)
            .await?
            .ok_or_else(|| not_found("workspace", workspace))?;
        let refused_member =
            || StoreError::Constraint(project_not_in_workspace(&project_slug, &workspace_slug));
        if !is_member_on(conn, workspace, project).await? {
            return Err(refused_member());
        }
        if row.project_id.is_some() {
            return Err(StoreError::Constraint(component_is_project_only(&row.name)));
        }
        let written = match use_ {
            ProjectUse::Workspace => {
                sqlx::query!(
                    "DELETE FROM component_use WHERE component_id = $1 AND project_id = $2",
                    component.as_uuid(),
                    project.as_uuid(),
                )
                .execute(&mut *conn)
                .await
                .map_err(map_sqlx)?;
                return Ok(workspace);
            }
            ProjectUse::Unused => ("none", None, None),
            ProjectUse::Own(ports) => {
                let mut rows = workspace_components_on(conn, workspace).await?;
                let current = rows
                    .components
                    .iter()
                    .find(|row| row.id == component)
                    .ok_or_else(|| not_found("component", component))?;
                if let Some(refusal) = current.own_ports_refusal(&ports) {
                    return Err(StoreError::Constraint(refusal));
                }
                let previous = rows
                    .uses
                    .iter()
                    .position(|row| row.component_id == component && row.project_id == project)
                    .map(|at| rows.uses.remove(at));
                let instance = match previous {
                    Some(ComponentUseRow {
                        use_: ProjectUse::Own(_),
                        instance: Some(instance),
                        ..
                    }) => instance,
                    _ => rows.free_instance_word(component, &compose_word(&project_slug)),
                };
                rows.uses.push(ComponentUseRow {
                    component_id: component,
                    project_id: project,
                    use_: ProjectUse::Own(ports.clone()),
                    instance: Some(instance.clone()),
                    updated_at: Utc::now(),
                });
                if let Some(service) = rows.service_clash() {
                    return Err(StoreError::Constraint(component_service_clash(&service)));
                }
                port_refusal_on(conn, &ports, Some((component, project))).await?;
                ("own", Some(ports), Some(instance))
            }
        };
        let (mode, ports, instance) = written;
        sqlx::query!(
            "INSERT INTO component_use \
                 (component_id, workspace_id, project_id, mode, ports, instance) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (component_id, project_id) DO UPDATE \
                SET mode = EXCLUDED.mode, \
                    ports = EXCLUDED.ports, \
                    instance = EXCLUDED.instance, \
                    updated_at = greatest(now(), component_use.updated_at + interval '1 microsecond')",
            component.as_uuid(),
            workspace.as_uuid(),
            project.as_uuid(),
            mode,
            ports.map(Json) as _,
            instance,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| {
            if violates(&err, "23503", USE_COMPONENT) {
                not_found("component", component)
            } else if violates(&err, "23503", USE_MEMBER) {
                refused_member()
            } else {
                map_sqlx(err)
            }
        })?;
        Ok(workspace)
    }
}

impl ComponentStore for PgStore {
    async fn workspace_components(&self, workspace: WorkspaceId) -> Result<WorkspaceComponents> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let rows = workspace_components_on(&mut tx, workspace).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(rows)
    }

    async fn component_host_ports(&self) -> Result<Vec<(u16, String)>> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        stored_host_ports_on(&mut conn, None).await
    }

    async fn add_component(&self, new: NewComponent) -> Result<Component> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = Self::add_component_on(&mut tx, new).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    async fn remove_component(&self, id: ComponentId) -> Result<WorkspaceComponents> {
        let workspace = sqlx::query_scalar!(
            r#"DELETE FROM component WHERE id = $1
               RETURNING workspace_id AS "workspace_id: WorkspaceId""#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| not_found("component", id))?;
        self.workspace_components(workspace).await
    }

    async fn set_component_use(
        &self,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
    ) -> Result<WorkspaceComponents> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let workspace = Self::set_component_use_on(&mut tx, component, project, use_).await?;
        let rows = workspace_components_on(&mut tx, workspace).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(rows)
    }
}
