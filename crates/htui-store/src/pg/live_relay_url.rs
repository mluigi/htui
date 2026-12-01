//! The live relay URL (MOD-47 M4 D9): the `app_setting` row `live_relay_url`, a JSON string, read
//! and compare-and-set on `updated_at` exactly as the Qdrant URL (MOD-158).
//!
//! The statements are `PgStore::qdrant_url`, `set_qdrant_url` and `clear_qdrant_url` byte for byte,
//! binding `LIVE_RELAY_URL_KEY` where those bind `QDRANT_URL_KEY`, so they reuse those offline
//! entries and no `.sqlx` file is added.

use chrono::{DateTime, Utc};
use htui_core::model::{LIVE_RELAY_URL_KEY, LiveRelayUrl, StoredLiveRelayUrl};
use htui_core::store::{CasOutcome, Result};

use super::PgStore;
use crate::error::map_sqlx;

impl PgStore {
    /// The `live_relay_url` row, malformed or not; `None` when there is none.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn live_relay_url(&self) -> Result<Option<StoredLiveRelayUrl>> {
        let row = sqlx::query!(
            "SELECT value, updated_at FROM app_setting WHERE key = $1",
            LIVE_RELAY_URL_KEY,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredLiveRelayUrl::from_row(&row.value, row.updated_at)))
    }

    /// The URL's compare-and-set. `expected: None` means "I expect no row". Answers
    /// `Applied(Some(row))`, or, on a miss, `Stale(current)` re-read, where `current` is `None`
    /// when the row is gone; never `NotFound`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn set_live_relay_url(
        &self,
        url: &LiveRelayUrl,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredLiveRelayUrl>>> {
        let value = url.to_value();
        let landed = match expected {
            // "I expect no row": a conflict means somebody is there, and that is `Stale`.
            None => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                LIVE_RELAY_URL_KEY,
                &value,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(token) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                LIVE_RELAY_URL_KEY,
                &value,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(token) => Ok(CasOutcome::Applied(Some(StoredLiveRelayUrl {
                url: Ok(url.clone()),
                token,
            }))),
            None => Ok(CasOutcome::Stale(self.live_relay_url().await?)),
        }
    }

    /// Removes the URL row whose token is `expected`: `Applied(None)`, or, on a miss,
    /// `Stale(current)` re-read.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn clear_live_relay_url(
        &self,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<StoredLiveRelayUrl>>> {
        let landed = sqlx::query_scalar!(
            r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
            LIVE_RELAY_URL_KEY,
            expected,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match landed {
            Some(_) => Ok(CasOutcome::Applied(None)),
            None => Ok(CasOutcome::Stale(self.live_relay_url().await?)),
        }
    }
}
