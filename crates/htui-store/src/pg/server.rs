//! `impl ServerStore for PgStore` (MOD-47 M1, `0066_server_enrolment.sql`).
//!
//! Uses runtime `sqlx::query` / `sqlx::Row` so `.sqlx/` offline entries remain unchanged while
//! `crates/htui-store/tests/it/pg_server.rs` pins every query against real Postgres 18.

use std::str::FromStr as _;

use chrono::{DateTime, Utc};
use htui_core::model::{
    AuthenticatedWorker, BoxId, EnrolWorkerRequest, EnrolledWorker, EnrolmentTokenId,
    EnrolmentTokenRecord, Executor, LiveTicketRedeemed, NewEnrolmentToken, OsFamily, RunId, StepId,
    TargetId, UserId, WorkerCredentialId, box_target_names, enrolment_token_consumed,
    enrolment_token_expired, enrolment_token_invalid, enrolment_token_revoked, invalid_sha256_hash,
    is_sha256_hex, validate_enrol_request,
};
use htui_core::store::{Result, ServerStore, StoreError};
use sqlx::{Connection as _, Row as _};
use uuid::Uuid;

use super::PgStore;
use crate::error::map_sqlx;

impl ServerStore for PgStore {
    async fn apply_enrolled_probe(
        &self,
        box_id: BoxId,
        report: &htui_core::model::EnrolledProbeReport,
    ) -> Result<htui_core::model::Target> {
        self.apply_enrolled_probe_impl(box_id, report).await
    }
    async fn create_enrolment_token(&self, new: NewEnrolmentToken) -> Result<EnrolmentTokenRecord> {
        if !is_sha256_hex(&new.token_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let row = sqlx::query(
            r#"
            INSERT INTO enrolment_token (id, token_hash, label, expires_at, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id, label, expires_at, consumed_at, consumed_by_box_id,
                      revoked_at, created_by, created_at
            "#,
        )
        .bind(new.id.as_uuid())
        .bind(new.token_hash)
        .bind(new.label)
        .bind(new.expires_at)
        .bind(new.created_by.as_uuid())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(token_from_row(&row))
    }

    async fn list_enrolment_tokens(&self) -> Result<Vec<EnrolmentTokenRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT id, label, expires_at, consumed_at, consumed_by_box_id,
                   revoked_at, created_by, created_at
              FROM enrolment_token
             ORDER BY created_at DESC, id DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows.iter().map(token_from_row).collect())
    }

    async fn revoke_enrolment_token(&self, id: EnrolmentTokenId) -> Result<bool> {
        let updated = sqlx::query(
            r#"
            UPDATE enrolment_token
               SET revoked_at = clock_timestamp()
             WHERE id = $1
               AND consumed_at IS NULL
               AND revoked_at IS NULL
            "#,
        )
        .bind(id.as_uuid())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if updated.rows_affected() > 0 {
            return Ok(true);
        }

        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM enrolment_token WHERE id = $1)")
                .bind(id.as_uuid())
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx)?;
        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "enrolment_token",
                id: id.to_string(),
            })
        }
    }

    async fn redeem_enrolment_token(&self, req: EnrolWorkerRequest) -> Result<EnrolledWorker> {
        let hostname =
            validate_enrol_request(&req).map_err(|msg| StoreError::Constraint(msg.to_owned()))?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let token = sqlx::query(
            r#"
            SELECT id, expires_at, consumed_at, revoked_at, created_by,
                   clock_timestamp() AS now
              FROM enrolment_token
             WHERE token_hash = $1
             FOR UPDATE
            "#,
        )
        .bind(&req.token_hash)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(token) = token else {
            return Err(StoreError::Constraint(enrolment_token_invalid().to_owned()));
        };
        let token_id: Uuid = token.get("id");
        let expires_at: DateTime<Utc> = token.get("expires_at");
        let consumed_at: Option<DateTime<Utc>> = token.get("consumed_at");
        let revoked_at: Option<DateTime<Utc>> = token.get("revoked_at");
        let created_by: Uuid = token.get("created_by");
        let now: DateTime<Utc> = token.get("now");

        if revoked_at.is_some() {
            return Err(StoreError::Constraint(enrolment_token_revoked().to_owned()));
        }
        if consumed_at.is_some() {
            return Err(StoreError::Constraint(
                enrolment_token_consumed().to_owned(),
            ));
        }
        if expires_at <= now {
            return Err(StoreError::Constraint(enrolment_token_expired().to_owned()));
        }

        let box_id = BoxId::new();
        sqlx::query(
            r#"
            INSERT INTO box (
                id, user_id, hostname, os_family, os_version, arch, cpu, ram_mb,
                gpu_present, gpu_vendor, htui_version, settings, machine_fingerprint,
                kind, registered_at, last_seen_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, '{"executor":"worker"}'::jsonb, $12,
                'machine', $13, $13, $13
            )
            "#,
        )
        .bind(box_id.as_uuid())
        .bind(created_by)
        .bind(&hostname)
        .bind(req.os_family.as_str())
        .bind(&req.os_version)
        .bind(&req.arch)
        .bind(&req.cpu)
        .bind(req.ram_mb)
        .bind(req.gpu_present)
        .bind(req.gpu_vendor.as_deref())
        .bind(&req.htui_version)
        .bind(req.machine_fingerprint.as_deref())
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let base = req
            .target_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&hostname);
        let [plain, suffixed] = box_target_names(base, box_id);
        let held: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM target WHERE name = $1)")
            .bind(&plain)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let mut target_name = if held { suffixed.clone() } else { plain };
        let target_id = TargetId::new();

        loop {
            let mut attempt = tx.begin().await.map_err(map_sqlx)?;
            let inserted = sqlx::query(
                r#"
                INSERT INTO target (id, name, kind, locator, box_id, created_at, updated_at)
                VALUES ($1, $2, 'enrolled', '{}'::jsonb, $3, $4, $4)
                "#,
            )
            .bind(target_id.as_uuid())
            .bind(&target_name)
            .bind(box_id.as_uuid())
            .bind(now)
            .execute(&mut *attempt)
            .await;

            match inserted {
                Ok(_) => {
                    attempt.commit().await.map_err(map_sqlx)?;
                    break;
                }
                Err(sqlx::Error::Database(db))
                    if db.constraint() == Some("uq_target_name") && target_name != suffixed =>
                {
                    attempt.rollback().await.map_err(map_sqlx)?;
                    target_name.clone_from(&suffixed);
                }
                Err(err) => return Err(map_sqlx(err)),
            }
        }

        let credential_id = WorkerCredentialId::new();
        sqlx::query(
            r#"
            INSERT INTO worker_credential (id, box_id, target_id, key_hash, created_at)
            VALUES ($1, $2, $3, $4, $5)
            "#,
        )
        .bind(credential_id.as_uuid())
        .bind(box_id.as_uuid())
        .bind(target_id.as_uuid())
        .bind(&req.worker_key_hash)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query(
            r#"
            UPDATE enrolment_token
               SET consumed_at = $2,
                   consumed_by_box_id = $3
             WHERE id = $1
            "#,
        )
        .bind(token_id)
        .bind(now)
        .bind(box_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;

        Ok(EnrolledWorker {
            box_id,
            target_id,
            target_name,
            credential_id,
            hostname,
            os_family: req.os_family,
            htui_version: req.htui_version,
            enrolled_at: now,
            last_used_at: None,
            revoked_at: None,
        })
    }

    async fn redeem_live_ticket(&self, ticket_hash: &str) -> Result<Option<LiveTicketRedeemed>> {
        self.redeem_live_ticket_impl(ticket_hash).await
    }

    async fn authenticate_worker(
        &self,
        worker_key_hash: &str,
    ) -> Result<Option<AuthenticatedWorker>> {
        if !is_sha256_hex(worker_key_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let row = sqlx::query(
            r#"
            WITH cred AS (
                UPDATE worker_credential
                   SET last_used_at = clock_timestamp()
                 WHERE key_hash = $1
                   AND revoked_at IS NULL
                RETURNING id, box_id
            ),
            touched_box AS (
                UPDATE box
                   SET last_seen_at = clock_timestamp()
                  FROM cred
                 WHERE box.id = cred.box_id
                RETURNING box.id, box.user_id, box.hostname
            )
            SELECT cred.id AS credential_id,
                   touched_box.id AS box_id,
                   touched_box.user_id,
                   touched_box.hostname
              FROM cred
              JOIN touched_box ON touched_box.id = cred.box_id
            "#,
        )
        .bind(worker_key_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(row.map(|r| AuthenticatedWorker {
            credential_id: WorkerCredentialId::from_uuid(r.get("credential_id")),
            box_id: BoxId::from_uuid(r.get("box_id")),
            user_id: UserId::from_uuid(r.get("user_id")),
            hostname: r.get("hostname"),
        }))
    }

    async fn list_enrolled_workers(&self) -> Result<Vec<EnrolledWorker>> {
        let rows = sqlx::query(
            r#"
            SELECT wc.id AS credential_id,
                   wc.box_id,
                   wc.target_id,
                   t.name AS target_name,
                   b.hostname,
                   b.os_family,
                   b.htui_version,
                   wc.created_at AS enrolled_at,
                   wc.last_used_at,
                   wc.revoked_at
              FROM worker_credential wc
              JOIN box b ON b.id = wc.box_id
              JOIN target t ON t.id = wc.target_id
             ORDER BY wc.created_at DESC, wc.id DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|r| {
                let os_raw: Option<String> = r.get("os_family");
                let os_family = match os_raw {
                    Some(raw) => OsFamily::from_str(&raw)?,
                    None => OsFamily::Linux,
                };
                Ok(EnrolledWorker {
                    box_id: BoxId::from_uuid(r.get("box_id")),
                    target_id: TargetId::from_uuid(r.get("target_id")),
                    target_name: r.get("target_name"),
                    credential_id: WorkerCredentialId::from_uuid(r.get("credential_id")),
                    hostname: r.get("hostname"),
                    os_family,
                    htui_version: r.get("htui_version"),
                    enrolled_at: r.get("enrolled_at"),
                    last_used_at: r.get("last_used_at"),
                    revoked_at: r.get("revoked_at"),
                })
            })
            .collect()
    }

    async fn revoke_worker_credential(&self, id: WorkerCredentialId) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let revoked = sqlx::query_scalar::<_, Uuid>(
            r#"
            UPDATE worker_credential
               SET revoked_at = clock_timestamp()
             WHERE id = $1
               AND revoked_at IS NULL
            RETURNING target_id
            "#,
        )
        .bind(id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        if let Some(target) = revoked {
            mark_worker_revoked(&mut tx, &[target]).await?;
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(true);
        }
        drop(tx);

        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM worker_credential WHERE id = $1)")
                .bind(id.as_uuid())
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx)?;
        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "worker_credential",
                id: id.to_string(),
            })
        }
    }

    async fn revoke_box_credentials(&self, box_id: BoxId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let targets = sqlx::query_scalar::<_, Uuid>(
            r#"
            UPDATE worker_credential
               SET revoked_at = clock_timestamp()
             WHERE box_id = $1
               AND revoked_at IS NULL
            RETURNING target_id
            "#,
        )
        .bind(box_id.as_uuid())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        mark_worker_revoked(&mut tx, &targets).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(targets.len() as u64)
    }

    async fn is_credential_active(&self, id: WorkerCredentialId) -> Result<bool> {
        let active: Option<bool> =
            sqlx::query_scalar("SELECT revoked_at IS NULL FROM worker_credential WHERE id = $1")
                .bind(id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
        Ok(active.unwrap_or(false))
    }

    async fn touch_enrolled_box(&self, box_id: BoxId, role: &Executor) -> Result<bool> {
        Self::touch_box(self, box_id, role).await
    }

    async fn step_run(&self, step: StepId) -> Result<Option<RunId>> {
        let run_id: Option<Uuid> = sqlx::query_scalar("SELECT run_id FROM run_step WHERE id = $1")
            .bind(step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(run_id.map(Into::into))
    }
}

fn token_from_row(row: &sqlx::postgres::PgRow) -> EnrolmentTokenRecord {
    let consumed_by_box_id: Option<Uuid> = row.get("consumed_by_box_id");
    EnrolmentTokenRecord {
        id: EnrolmentTokenId::from_uuid(row.get("id")),
        label: row.get("label"),
        expires_at: row.get("expires_at"),
        consumed_at: row.get("consumed_at"),
        consumed_by_box_id: consumed_by_box_id.map(BoxId::from_uuid),
        revoked_at: row.get("revoked_at"),
        created_by: UserId::from_uuid(row.get("created_by")),
        created_at: row.get("created_at"),
    }
}

/// MOD-47 M3 (D5): a revoked worker leaves its enrolled target unreachable. Written in the revoke's
/// own transaction, so a credential is never revoked with its target still reading `ready`; the
/// target's `updated_at` moves through its `BEFORE UPDATE` trigger.
async fn mark_worker_revoked(conn: &mut sqlx::PgConnection, targets: &[Uuid]) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE target SET probe_error = $2 WHERE id = ANY($1)")
        .bind(targets)
        .bind(htui_core::store::worker_revoked_probe_error())
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    Ok(())
}
