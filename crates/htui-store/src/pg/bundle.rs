//! The tools store on Postgres (MOD-128 M1, plan D5-D8; `0056_bundle.sql`).
//!
//! `impl BundleStore for PgStore`, a child of `pg` as `component_kind.rs` is, and the seed every
//! bootstrap runs (plan D5). The only Rust that writes `bundle_entry`, `bundle_part` and
//! `bundle_switch` (`pg/write.rs`'s owned-row refusals read `bundle_part`): no table is mirrored,
//! and no `ReadStore` or `WorkerStore` read sees them.
//!
//! A seed reads the stored entries and every `mcp_server` row without a lock and computes
//! [`seed_plan`]'s plan; only a plan that writes takes the transaction-scoped advisory lock, reads
//! both again under it and writes the plan it recomputes there, in the plan's order. Two first
//! connects therefore seed once, and a reconnect over a seeded database writes nothing and waits
//! on nobody. The plan saw every server name under the lock, so a row it creates or renames
//! collides only with a person's create racing it: the transaction rolls back and a second pass
//! reports that part `blocked`.

use htui_core::model::bundle::{SeedPlan, seed_plan, validate};
use htui_core::model::{
    BundleCatalogue, BundleSeedReport, BundleSwitch, EnvValue, McpServer, McpServerId,
    McpTransport, PartServer, ProjectId, StoredBundle, StoredPart, UserId,
};
use htui_core::store::{BundleStore, Result, StoreError, bundle_part_not_switchable};
use sqlx::PgConnection;
use sqlx::types::Json;

use super::PgStore;
use super::rows::McpServerRow;
use super::write::{advisory_xact_lock, unknown_author};
use crate::error::map_sqlx;

/// The advisory lock key every seed takes before it writes.
const SEED_LOCK: &str = "htui:bundle_seed";

/// The part-switch foreign key in `0056_bundle.sql`.
const SWITCH_PART_FK: &str = "fk_bundle_switch_part";

/// `mcp_server`'s name key in `0042_mcp_server.sql`.
const SERVER_NAME_KEY: &str = "mcp_server_name_key";

/// One `bundle_entry` row left-joined to its `bundle_part` rows.
struct LinkRow {
    key: String,
    revision: i32,
    part: Option<String>,
    server: Option<McpServerId>,
}

/// One `bundle_switch` row as selected.
struct SwitchRow {
    project: ProjectId,
    entry: String,
    part: Option<String>,
    enabled: bool,
}

/// Every stored entry in key byte order, its links in part key byte order.
async fn stored_on(conn: &mut PgConnection) -> Result<Vec<StoredBundle>> {
    let rows = sqlx::query_as!(
        LinkRow,
        r#"SELECT e.key,
                  e.revision,
                  p.part            AS "part?",
                  p.mcp_server_id   AS "server?: McpServerId"
             FROM bundle_entry e
             LEFT JOIN bundle_part p ON p.entry = e.key
            ORDER BY e.key COLLATE "C", p.part COLLATE "C""#,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let mut stored: Vec<StoredBundle> = Vec::new();
    for row in rows {
        if stored.last().is_none_or(|last| last.key != row.key) {
            stored.push(StoredBundle {
                revision: u32::try_from(row.revision).map_err(|_| {
                    StoreError::Backend(format!(
                        "bundle_entry `{}` has revision {}",
                        row.key, row.revision
                    ))
                })?,
                key: row.key,
                parts: Vec::new(),
            });
        }
        if let (Some(part), Some(server), Some(entry)) = (row.part, row.server, stored.last_mut()) {
            entry.parts.push(StoredPart { part, server });
        }
    }
    Ok(stored)
}

/// Every `mcp_server` row, the seed's view of the names in use.
async fn servers_on(conn: &mut PgConnection) -> Result<Vec<McpServer>> {
    let rows = sqlx::query_as!(
        McpServerRow,
        r#"SELECT id          AS "id: McpServerId",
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
             FROM mcp_server"#,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(McpServer::from).collect())
}

/// `revision` as the `INTEGER` column holds it.
fn column_revision(revision: u32) -> Result<i32> {
    i32::try_from(revision).map_err(|_| {
        StoreError::Constraint(format!(
            "a tools catalogue revision is at most {}, not {revision}",
            i32::MAX
        ))
    })
}

/// Whether `err` is `constraint`'s violation.
fn violates(err: &sqlx::Error, constraint: &str) -> bool {
    err.as_database_error()
        .and_then(|db| db.constraint())
        .is_some_and(|name| name == constraint)
}

/// Writes `plan` in its order (`drop`, `insert_entries`, `update`, `create`,
/// `raise_revisions`) on `conn`, inside the caller's transaction. `false` when a rename or a
/// create lost its name to a person's create; the caller then rolls the transaction back.
async fn write_plan(conn: &mut PgConnection, plan: &SeedPlan, actor: UserId) -> Result<bool> {
    for (entry, part, server) in &plan.drop {
        // The link first: `fk_bundle_part_server` restricts the row's delete while it stands, and
        // its delete cascades the part's switches.
        sqlx::query!(
            "DELETE FROM bundle_part WHERE entry = $1 AND part = $2",
            entry,
            part,
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'mcp_server' AND ref_id = $1",
            server.as_uuid(),
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!("DELETE FROM mcp_server WHERE id = $1", server.as_uuid())
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;
    }
    for (key, revision) in &plan.insert_entries {
        sqlx::query!(
            "INSERT INTO bundle_entry (key, revision) VALUES ($1, $2)",
            key,
            column_revision(*revision)?,
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    }
    for (id, server) in &plan.update {
        let updated = sqlx::query!(
            "UPDATE mcp_server \
                SET name = $2, description = $3, command = $4, args = $5, env = $6 \
              WHERE id = $1",
            id.as_uuid(),
            server.name,
            server.description,
            server.command,
            &server.args[..],
            Json(server.literal_env()) as _,
        )
        .execute(&mut *conn)
        .await;
        match updated {
            Ok(_) => {}
            // A person's create took the new name after the plan read it, as for a create below.
            Err(err) if violates(&err, SERVER_NAME_KEY) => return Ok(false),
            Err(err) => return Err(map_sqlx(err)),
        }
    }
    if !plan.create.is_empty() {
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            actor.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "mcp_server.created_by",
                actor,
            )));
        }
    }
    for (entry, part, server) in &plan.create {
        if !create_owned(conn, entry, part, server, actor).await? {
            return Ok(false);
        }
    }
    for (key, revision) in &plan.raise_revisions {
        sqlx::query!(
            "UPDATE bundle_entry SET revision = $2 WHERE key = $1",
            key,
            column_revision(*revision)?,
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    }
    Ok(true)
}

/// Creates the row `entry`'s `part` owns under a minted UUIDv7 (stdio, literal env, empty allow
/// and deny) and links it. `false`, writing nothing, when a person's create took the name after
/// the plan read it.
async fn create_owned(
    conn: &mut PgConnection,
    entry: &str,
    part: &str,
    server: &PartServer,
    actor: UserId,
) -> Result<bool> {
    let new = server.to_new(McpServerId::new(), actor);
    let inserted = sqlx::query!(
        "INSERT INTO mcp_server (id, name, description, transport, command, args, env, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        new.id.as_uuid(),
        new.name,
        new.description,
        new.transport.as_str(),
        new.command,
        &new.args[..],
        Json(&new.env) as _,
        new.created_by.as_uuid(),
    )
    .execute(&mut *conn)
    .await;
    match inserted {
        Ok(_) => {}
        Err(err) if violates(&err, SERVER_NAME_KEY) => return Ok(false),
        Err(err) => return Err(map_sqlx(err)),
    }
    sqlx::query!(
        "INSERT INTO bundle_part (entry, part, mcp_server_id) VALUES ($1, $2, $3)",
        entry,
        part,
        new.id.as_uuid(),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(true)
}

impl PgStore {
    /// One seed pass (plan D5): the lock-free read, and only when it owes something the lock, the
    /// re-read and the plan written in one transaction. `None` when a person's create took a
    /// name the plan saw free (the transaction rolls back; the caller runs a second pass).
    async fn seed_once(
        &self,
        catalogue: &BundleCatalogue,
        actor: UserId,
    ) -> Result<Option<BundleSeedReport>> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        let owed = seed_plan(
            catalogue,
            &stored_on(&mut conn).await?,
            &servers_on(&mut conn).await?,
        );
        drop(conn);
        if owed.is_empty() {
            return Ok(Some(owed.report));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        advisory_xact_lock(&mut tx, SEED_LOCK.to_owned()).await?;
        let plan = seed_plan(
            catalogue,
            &stored_on(&mut tx).await?,
            &servers_on(&mut tx).await?,
        );
        if !plan.is_empty() && !write_plan(&mut tx, &plan, actor).await? {
            return Ok(None);
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(plan.report))
    }

    /// Plan D5, run by every bootstrap after the component catalogue's seed: seeds the bundled
    /// tools catalogue as this store's user, and logs each part a person's row blocks.
    pub(super) async fn seed_bundled_bundles(&self) -> Result<()> {
        let report = self
            .seed_bundles(htui_core::model::bundle::bundled(), self.this_user)
            .await?;
        for blocked in &report.blocked {
            tracing::info!(
                entry = %blocked.entry,
                part = %blocked.part,
                server = %blocked.server,
                "tools catalogue: part not linked, a server it does not own holds its name"
            );
        }
        Ok(())
    }
}

impl BundleStore for PgStore {
    async fn bundle_entries(&self) -> Result<Vec<StoredBundle>> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        stored_on(&mut conn).await
    }

    async fn seed_bundles(
        &self,
        catalogue: &BundleCatalogue,
        actor: UserId,
    ) -> Result<BundleSeedReport> {
        validate(catalogue).map_err(StoreError::Constraint)?;
        column_revision(catalogue.revision)?;
        if let Some(report) = self.seed_once(catalogue, actor).await? {
            return Ok(report);
        }
        // A person's create took a name between the plan's read and its rename or insert: the
        // second pass sees the row and reports the part `blocked`.
        self.seed_once(catalogue, actor).await?.ok_or_else(|| {
            StoreError::Backend(
                "tools catalogue seed: a server name was taken twice while seeding".to_owned(),
            )
        })
    }

    async fn bundle_switches(&self, projects: &[ProjectId]) -> Result<Vec<BundleSwitch>> {
        let ids: Vec<uuid::Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query_as!(
            SwitchRow,
            r#"SELECT project_id AS "project: ProjectId",
                      entry,
                      part,
                      enabled
                 FROM bundle_switch
                WHERE project_id = ANY($1)
                ORDER BY project_id, entry COLLATE "C", part COLLATE "C" NULLS FIRST"#,
            &ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| BundleSwitch {
                project: row.project,
                entry: row.entry,
                part: row.part,
                enabled: row.enabled,
            })
            .collect())
    }

    /// `MemStore`'s order: `NotFound` for the project, then the entry; a part needs a link; then
    /// the upsert, or the delete for `None`. A link gone between the read and the write is the
    /// part foreign key's `23503`, worded as the read would have answered.
    async fn set_bundle_switch(
        &self,
        project: ProjectId,
        entry: &str,
        part: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<()> {
        let found = sqlx::query!(
            r#"SELECT EXISTS (SELECT 1 FROM project WHERE id = $1) AS "project!",
                      EXISTS (SELECT 1 FROM bundle_entry WHERE key = $2) AS "entry!",
                      EXISTS (SELECT 1 FROM bundle_part WHERE entry = $2 AND part = $3)
                          AS "linked!""#,
            project.as_uuid(),
            entry,
            part,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !found.project {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            });
        }
        if !found.entry {
            return Err(StoreError::NotFound {
                entity: "bundle_entry",
                id: entry.to_owned(),
            });
        }
        if let Some(part) = part
            && !found.linked
        {
            return Err(StoreError::Constraint(bundle_part_not_switchable(
                entry, part,
            )));
        }
        let written = match enabled {
            Some(enabled) => sqlx::query!(
                "INSERT INTO bundle_switch (project_id, entry, part, enabled) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT ON CONSTRAINT uq_bundle_switch \
                 DO UPDATE SET enabled = EXCLUDED.enabled, updated_at = now()",
                project.as_uuid(),
                entry,
                part,
                enabled,
            )
            .execute(&self.pool)
            .await
            .map(|_| ()),
            None => sqlx::query!(
                "DELETE FROM bundle_switch \
                  WHERE project_id = $1 AND entry = $2 AND part IS NOT DISTINCT FROM $3",
                project.as_uuid(),
                entry,
                part,
            )
            .execute(&self.pool)
            .await
            .map(|_| ()),
        };
        written.map_err(|err| match part {
            Some(part) if violates(&err, SWITCH_PART_FK) => {
                StoreError::Constraint(bundle_part_not_switchable(entry, part))
            }
            _ => map_sqlx(err),
        })
    }
}
