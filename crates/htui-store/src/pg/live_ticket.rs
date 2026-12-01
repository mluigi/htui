//! The live relay ticket verbs on `PgStore` (MOD-47 M4 D7, `0068_live_relay_ticket.sql`): the TUI's
//! mint and the server's one-statement redeem.
//!
//! Runtime `sqlx::query(...)`/`.bind` only, as `server.rs` and `collect_bundle.rs` do, so no
//! `.sqlx` offline entry is added.

use htui_core::model::{
    BoxId, LIVE_TICKET_MAX_TTL_SECONDS, LiveTicketId, LiveTicketRecord, LiveTicketRedeemed,
    NewLiveTicket, invalid_sha256_hash, is_sha256_hex, live_ticket_ttl_out_of_range,
    unknown_ticket_box,
};
use htui_core::store::{LiveTicketStore, Result, StoreError};
use sqlx::Row as _;

use super::PgStore;
use crate::error::map_sqlx;

impl LiveTicketStore for PgStore {
    async fn mint_live_ticket(&self, new: NewLiveTicket) -> Result<LiveTicketRecord> {
        if !is_sha256_hex(&new.ticket_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        if new.ttl_seconds > LIVE_TICKET_MAX_TTL_SECONDS {
            return Err(StoreError::Constraint(live_ticket_ttl_out_of_range(
                new.ttl_seconds,
            )));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query("DELETE FROM live_relay_ticket WHERE expires_at < now() - interval '1 hour'")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let inserted = sqlx::query(
            r#"
            INSERT INTO live_relay_ticket (id, ticket_hash, box_id, expires_at)
            VALUES ($1, $2, $3, now() + make_interval(secs => $4))
            RETURNING id, box_id, expires_at, created_at
            "#,
        )
        .bind(new.id.as_uuid())
        .bind(&new.ticket_hash)
        .bind(new.box_id.as_uuid())
        .bind(f64::from(new.ttl_seconds))
        .fetch_one(&mut *tx)
        .await;
        let row = match inserted {
            Ok(row) => row,
            Err(sqlx::Error::Database(db)) => {
                return Err(match db.constraint() {
                    Some("fk_live_relay_ticket_box") => {
                        StoreError::Constraint(unknown_ticket_box(new.box_id))
                    }
                    Some("uq_live_relay_ticket_hash" | "live_relay_ticket_pkey") => {
                        StoreError::Constraint(
                            "live_relay_ticket id or ticket_hash already exists".to_owned(),
                        )
                    }
                    _ => map_sqlx(sqlx::Error::Database(db)),
                });
            }
            Err(other) => return Err(map_sqlx(other)),
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(LiveTicketRecord {
            id: LiveTicketId::from_uuid(row.get("id")),
            box_id: BoxId::from_uuid(row.get("box_id")),
            expires_at: row.get("expires_at"),
            created_at: row.get("created_at"),
        })
    }
}

impl PgStore {
    /// The redeem behind `ServerStore::redeem_live_ticket`: one atomic `UPDATE ... RETURNING`, so
    /// two concurrent redeems of one ticket give one `Some`. An unknown, consumed or expired ticket
    /// answers `Ok(None)`; a malformed hash is refused before any SQL.
    pub(crate) async fn redeem_live_ticket_impl(
        &self,
        ticket_hash: &str,
    ) -> Result<Option<LiveTicketRedeemed>> {
        if !is_sha256_hex(ticket_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        let row = sqlx::query(
            r#"
            UPDATE live_relay_ticket
               SET consumed_at = now()
             WHERE ticket_hash = $1
               AND consumed_at IS NULL
               AND expires_at > now()
            RETURNING id, box_id
            "#,
        )
        .bind(ticket_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| LiveTicketRedeemed {
            id: LiveTicketId::from_uuid(row.get("id")),
            box_id: BoxId::from_uuid(row.get("box_id")),
        }))
    }
}
