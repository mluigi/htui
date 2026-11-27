//! Settings, the queue setting and the Qdrant URL, and the queue itself: `impl WriteStore for
//! PgStore` bodies and the inherent members behind them (CLEAN-13 M3).

use super::*;

impl PgStore {
    // settings (D7, D8)

    /// [`validate`] first, then the rung's own statement (D7, D8).
    ///
    /// Validation runs **before** the compare-and-set on purpose, which is also `MemStore`'s order:
    /// a value the reader would clamp is refused whether or not the caller's token was current, so
    /// "your edit was stale" never stands in for "that number does not mean what you think". The
    /// peer for a `not_above` rule is read from the same rung, so the number the rule compares
    /// against is the one the resolver would itself have resolved.
    ///
    /// Three rungs, three statements: `app_setting` takes an `INSERT ... ON CONFLICT DO NOTHING`
    /// when `expected` is `None` — a conflict is `Stale`, never an overwrite — and a plain
    /// compare-and-set `UPDATE` otherwise; `project.settings` takes
    /// `settings || jsonb_build_object(key, value)`, which is the key-level merge that leaves every
    /// other key alone, guarded by `jsonb_typeof(settings) = 'object'` because `||` would turn a
    /// scalar or an array into an array (review R1 L2); `step_graph_phase.token_budget` takes the
    /// `INTEGER` [`validate`] has already narrowed to `i32::MAX` for this rung (flag C).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for every validation refusal, for `expected: None` on
    /// `Project` / `Phase`, and for a current token over a `project.settings` that is not an
    /// object ([`project_settings_not_an_object`], `MemStore`'s sentence); [`StoreError::NotFound`] for an unknown project, phase or — under a
    /// token — `app_setting` row.
    pub(super) async fn set_setting_impl(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        let peer = match key.spec().not_above {
            Some(other) => self
                .stored_setting(rung, other)
                .await?
                .and_then(|row| row.value),
            None => None,
        };
        validate(key, rung.flag(), &value, peer.as_ref()).map_err(StoreError::Constraint)?;

        match rung {
            SettingRung::App => {
                let name = key.key();
                let landed = match expected {
                    // "I expect no row": the insert after a clear. A conflict means somebody is
                    // there, and that is `Stale` rather than a silent overwrite.
                    None => sqlx::query_scalar!(
                        r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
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
                        name,
                        &value,
                        token,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                };

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    None => cas_miss(self.stored_setting(rung, key).await?, "app_setting", name),
                }
            }
            SettingRung::Project(id) => {
                let token = expected
                    .ok_or_else(|| StoreError::Constraint(expected_on_row(key, "project")))?;
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings || jsonb_build_object($2::text, $3::jsonb)
                     WHERE id = $1 AND updated_at = $4
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    &value,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    // The token was current, so what missed is the blob guard (review R1 L2).
                    None => match self.stored_setting(rung, key).await? {
                        Some(stored) if stored.updated_at == token => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            SettingRung::Phase(id) => {
                let token = expected.ok_or_else(|| {
                    StoreError::Constraint(expected_on_row(key, "step_graph_phase"))
                })?;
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
                // MOD-137 D5, F7: `token_budget` is a node field, so the graph's revision moves;
                // the bump goes first and a miss rolls it back.
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                let landed = if bump_graph_of_phase(&mut tx, id).await?.is_some() {
                    sqlx::query_scalar!(
                        r#"
                        UPDATE step_graph_phase SET token_budget = $2
                         WHERE id = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        id.as_uuid(),
                        budget,
                        token,
                    )
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                } else {
                    None
                };
                if landed.is_some() {
                    tx.commit().await.map_err(map_sqlx)?;
                } else {
                    tx.rollback().await.map_err(map_sqlx)?;
                }

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    None => cas_miss(
                        self.stored_setting(rung, key).await?,
                        "step_graph_phase",
                        id,
                    ),
                }
            }
        }
    }

    /// The `DELETE` / `settings - key` / `NULL` half of D8, under the same compare-and-set.
    ///
    /// On the `App` rung there is no row left afterwards to carry a token, so the **deleted** row's
    /// comes back and the next [`set_setting`](WriteStore::set_setting) passes `expected: None`
    /// (flag D). `DELETE ... RETURNING` reads the stored stamp rather than a trigger's: the
    /// `BEFORE UPDATE` trigger does not fire on a delete.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the key is not accepted on the rung;
    /// [`StoreError::NotFound`] when the row — or, on `App`, the setting — does not exist.
    pub(super) async fn clear_setting_impl(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }

        let (landed, entity, id) = match rung {
            SettingRung::App => {
                let name = key.key();
                let landed = sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    expected,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                (landed, "app_setting", name.to_owned())
            }
            SettingRung::Project(id) => {
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings - $2::text
                     WHERE id = $1 AND updated_at = $3
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    expected,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                if landed.is_none() {
                    // Stale first, then refuse, as `MemStore` orders it: a current token on a
                    // miss means the blob guard fired.
                    return match self.stored_setting(rung, key).await? {
                        Some(stored) if stored.updated_at == expected => Err(
                            StoreError::Constraint(project_settings_not_an_object(id, key)),
                        ),
                        current => cas_miss(current, "project", id),
                    };
                }
                (landed, "project", id.to_string())
            }
            SettingRung::Phase(id) => {
                // MOD-137 F1: the clear writes a node field too, so it bumps as `set_setting`.
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                let landed = if bump_graph_of_phase(&mut tx, id).await?.is_some() {
                    sqlx::query_scalar!(
                        r#"
                        UPDATE step_graph_phase SET token_budget = NULL
                         WHERE id = $1 AND updated_at = $2
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        id.as_uuid(),
                        expected,
                    )
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                } else {
                    None
                };
                if landed.is_some() {
                    tx.commit().await.map_err(map_sqlx)?;
                } else {
                    tx.rollback().await.map_err(map_sqlx)?;
                }
                (landed, "step_graph_phase", id.to_string())
            }
        };

        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                value: None,
                updated_at,
            })),
            None => cas_miss(self.stored_setting(rung, key).await?, entity, id),
        }
    }

    /// One setting on one rung with its CAS token; the statement is `PgStore::stored_setting` in
    /// `pg/read.rs`, named rather than linked because it is `pub(crate)` and this doc comment is
    /// public (`rustdoc::private_intra_doc_links`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the key is not accepted on the rung.
    pub(super) async fn setting_impl(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> Result<Option<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        self.stored_setting(rung, key).await
    }

    // queue settings (MOD-12 M2 D8, D9)

    /// One queue key with its token: `App` with `stored_setting`'s `App` literal, `Project` with
    /// its project literal, `Box` through [`PgStore::box_row`] filtered by this user. No new
    /// offline entry.
    pub(super) async fn queue_setting_impl(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        self.stored_queue_setting(target, key).await
    }

    /// One queue key's compare-and-set (MOD-12 M2 D9). The `App` and `Project` statements are
    /// `set_setting`'s byte for byte, indentation included, so they reuse its offline entries
    /// (MOD-51 F-9: the cache keys a statement by the SHA-256 of its text): they look mis-indented
    /// here on purpose. The `Box` statement is `edit_box`'s guard over one merged key.
    pub(super) async fn set_queue_setting_impl(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = queue_token_refusal(key, target, expected, false) {
            return Err(StoreError::Constraint(refusal));
        }
        key.validate(&value).map_err(StoreError::Constraint)?;
        let name = key.as_str();
        match (target, expected) {
            (QueueTarget::App, QueueToken::Stamp(want)) => {
                let landed = match want {
                    // "I expect no row": a conflict means somebody is there, and that is `Stale`.
                    None => sqlx::query_scalar!(
                        r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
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
                        name,
                        &value,
                        token,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                };
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: Some(value),
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    None => cas_miss(
                        self.stored_queue_setting(target, key).await?,
                        "app_setting",
                        name,
                    ),
                }
            }
            (QueueTarget::Project(id), QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings || jsonb_build_object($2::text, $3::jsonb)
                     WHERE id = $1 AND updated_at = $4
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    &value,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: Some(value),
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    // The token was current, so what missed is the blob guard (review R1 L2).
                    None => match self.stored_queue_setting(target, key).await? {
                        Some(stored) if stored.token == expected => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            (QueueTarget::Box(id), QueueToken::EditVersion(want)) => {
                let me = self.this_user();
                let written = sqlx::query!(
                    r#"
                    UPDATE box
                       SET settings     = settings || jsonb_build_object($3::text, $4::jsonb),
                           edit_version = edit_version + 1
                     WHERE id = $1 AND user_id = $5 AND edit_version = $2
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING settings, edit_version
                    "#,
                    id.as_uuid(),
                    want,
                    name,
                    &value,
                    me.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match written {
                    Some(row) => Ok(CasOutcome::Applied(QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    })),
                    None => self.box_queue_miss(id, want, key).await,
                }
            }
            // `queue_token_refusal` has refused every other pair; one it let through by mistake is a
            // refusal here too, not a panic in the store (review R1).
            _ => Err(StoreError::Constraint(format!(
                "`{key}` on {target:?} does not take {expected:?}"
            ))),
        }
    }

    /// One queue key's removal (MOD-12 M2 D9): `clear_setting`'s `App` and `Project` statements
    /// byte for byte (mis-indented on purpose, as above), and the `Box` guard of
    /// [`set_queue_setting`](WriteStore::set_queue_setting) over `settings - key`.
    pub(super) async fn clear_queue_setting_impl(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = queue_token_refusal(key, target, expected, true) {
            return Err(StoreError::Constraint(refusal));
        }
        let name = key.as_str();
        match (target, expected) {
            (QueueTarget::App, QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    // No row is left to carry a token: the next set presents `Stamp(None)`.
                    Some(_) => Ok(CasOutcome::Applied(QueueStored {
                        value: None,
                        token: QueueToken::Stamp(None),
                    })),
                    None => cas_miss(
                        self.stored_queue_setting(target, key).await?,
                        "app_setting",
                        name,
                    ),
                }
            }
            (QueueTarget::Project(id), QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings - $2::text
                     WHERE id = $1 AND updated_at = $3
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: None,
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    // The token was current, so what missed is the blob guard.
                    None => match self.stored_queue_setting(target, key).await? {
                        Some(stored) if stored.token == expected => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            (QueueTarget::Box(id), QueueToken::EditVersion(want)) => {
                let me = self.this_user();
                let written = sqlx::query!(
                    r#"
                    UPDATE box
                       SET settings     = settings - $3::text,
                           edit_version = edit_version + 1
                     WHERE id = $1 AND user_id = $4 AND edit_version = $2
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING settings, edit_version
                    "#,
                    id.as_uuid(),
                    want,
                    name,
                    me.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match written {
                    Some(row) => Ok(CasOutcome::Applied(QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    })),
                    None => self.box_queue_miss(id, want, key).await,
                }
            }
            // `queue_token_refusal` has refused every other pair; one it let through by mistake is a
            // refusal here too, not a panic in the store (review R1).
            _ => Err(StoreError::Constraint(format!(
                "`{key}` on {target:?} does not take {expected:?}"
            ))),
        }
    }
}

/// MOD-158 D1: the database-wide Qdrant URL's writes, inherent like [`PgStore::app_settings`] and
/// not trait verbs. The three statements are `set_queue_setting`'s and `clear_queue_setting`'s `App`
/// arm byte for byte, indentation included, so they reuse those offline entries (MOD-51 F-9: the
/// cache keys a statement by the SHA-256 of its text): they look mis-indented here on purpose.
impl PgStore {
    /// The URL's compare-and-set. `expected: None` means "I expect no row". Answers
    /// `Applied(Some(row))`, or, on a miss, `Stale(current)` re-read, where `current` is `None`
    /// when the row is gone (blueprint P-4); never `NotFound`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn set_qdrant_url(
        &self,
        url: &QdrantUrl,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        let value = url.to_value();
        let landed = match expected {
            // "I expect no row": a conflict means somebody is there, and that is `Stale`.
            None => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                QDRANT_URL_KEY,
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
                QDRANT_URL_KEY,
                &value,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(token) => Ok(CasOutcome::Applied(Some(StoredQdrantUrl {
                url: Ok(url.clone()),
                token,
            }))),
            None => Ok(CasOutcome::Stale(self.qdrant_url().await?)),
        }
    }

    /// Removes the URL row whose token is `expected`: `Applied(None)`, or, on a miss,
    /// `Stale(current)` re-read (blueprint P-4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn clear_qdrant_url(
        &self,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        let landed = sqlx::query_scalar!(
            r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
            QDRANT_URL_KEY,
            expected,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match landed {
            Some(_) => Ok(CasOutcome::Applied(None)),
            None => Ok(CasOutcome::Stale(self.qdrant_url().await?)),
        }
    }
}

/// MOD-12 M2 D9: the reads behind [`WriteStore::queue_setting`] and the queue writes' misses.
impl PgStore {
    /// One queue key with its token, the target check already made. `App` and `Project` are
    /// `stored_setting`'s statements byte for byte, so they reuse its offline entries.
    pub(super) async fn stored_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        let name = key.as_str();
        match target {
            QueueTarget::App => {
                let row = sqlx::query!(
                    "SELECT value, updated_at FROM app_setting WHERE key = $1",
                    name,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| QueueStored {
                    value: Some(row.value),
                    token: QueueToken::Stamp(Some(row.updated_at)),
                }))
            }
            QueueTarget::Project(id) => {
                let row = sqlx::query!(
                    "SELECT settings, updated_at FROM project WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| QueueStored {
                    value: row.settings.get(name).cloned(),
                    token: QueueToken::Stamp(Some(row.updated_at)),
                }))
            }
            QueueTarget::Box(id) => {
                let me = self.this_user();
                Ok(self
                    .box_row(id)
                    .await?
                    .filter(|row| row.user_id == me)
                    .map(|row| QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    }))
            }
        }
    }

    /// A box queue write that touched no row, decided as `edit_box`'s miss is: no box of this
    /// user is `NotFound`; the current token over a non-object blob is
    /// [`BOX_SETTINGS_NOT_AN_OBJECT`]; anything else is `Stale` with the key as stored now.
    pub(super) async fn box_queue_miss(
        &self,
        id: BoxId,
        expected: i32,
        key: QueueSetting,
    ) -> Result<CasOutcome<QueueStored>> {
        let me = self.this_user();
        match self.box_row(id).await?.filter(|row| row.user_id == me) {
            None => Err(StoreError::NotFound {
                entity: "box",
                id: id.to_string(),
            }),
            Some(row) if row.edit_version == expected && !row.settings.is_object() => Err(
                StoreError::Constraint(BOX_SETTINGS_NOT_AN_OBJECT.to_owned()),
            ),
            Some(row) => Ok(CasOutcome::Stale(QueueStored {
                value: row.settings.get(key.as_str()).cloned(),
                token: QueueToken::EditVersion(row.edit_version),
            })),
        }
    }
}

/// MOD-12 M1: the queue's writes (plan D1-D3, D9). Neither `queue_entry` nor `queue_batch` is
/// mirrored, so these are inherent and `Backend` dispatches them; `MemStore` carries the same.
impl PgStore {
    /// MOD-12 D1: queue `item` on `box_id`. Idempotent: an item already queued (on any box)
    /// answers its stored entry unchanged (`ON CONFLICT (item_id) DO NOTHING`, then the read).
    /// `at` is microsecond-truncated by the driver. `workspace` (MOD-125 D3) is recorded on a new
    /// entry. An entry already stored comes back unchanged, its workspace included. MOD-147 D8: a
    /// scope row's item carries its own workspace (`None` is filled), and another workspace is
    /// refused, checked before the stored entry is answered.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item;
    /// [`StoreError::Constraint`] with [`scope_row_run_workspace`] for a scope row's item named
    /// with another workspace, or for an unknown box, workspace or user (23503, through
    /// [`map_sqlx`]); an unknown workspace is [`workspace_gone`]'s sentence (MOD-125 M2 D10).
    pub async fn queue_item(
        &self,
        item: ItemId,
        box_id: BoxId,
        workspace: Option<WorkspaceId>,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueEntry> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let project = sqlx::query!(
            r#"
            SELECT p.slug, p.owner_workspace_id AS "owner_workspace_id: WorkspaceId"
              FROM item i JOIN project p ON p.id = i.project_id
             WHERE i.id = $1
            "#,
            item.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: item.to_string(),
        })?;
        // MOD-147 D8: checked before `ON CONFLICT DO NOTHING`, so a re-queue naming another
        // workspace is refused too.
        let workspace =
            run_workspace_for(project.owner_workspace_id, workspace).map_err(|asked| {
                StoreError::Constraint(scope_row_run_workspace(&project.slug, asked))
            })?;
        sqlx::query!(
            r#"
            INSERT INTO queue_entry (item_id, box_id, position, queued_at, queued_by, workspace_id)
            VALUES ($1, $2, NULL, $3, $4, $5)
            ON CONFLICT (item_id) DO NOTHING
            "#,
            item.as_uuid(),
            box_id.as_uuid(),
            at,
            by.as_uuid(),
            workspace.map(WorkspaceId::as_uuid),
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| workspace_fk_refused(err, "fk_queue_entry_workspace"))?;
        let entry = sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(entry)
    }

    /// MOD-12 D9: `item` leaves whatever queue holds it; `false` when none did. Never touches a
    /// run.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn dequeue_item(&self, item: ItemId) -> Result<bool> {
        let gone = sqlx::query!("DELETE FROM queue_entry WHERE item_id = $1", item.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?
            .rows_affected();
        Ok(gone == 1)
    }

    /// MOD-12 M3 D3: moves `item` one place `to` in `box_id`'s queue, atomically. The first move
    /// of a queue writes `position = 1..n` over every entry in the current D2 order, so an entry
    /// queued later (`NULL`) goes after them. `false`, writing nothing, when `item` is not in
    /// `box_id`'s queue or is already at that end. Never touches `item.priority`.
    ///
    /// One transaction, three statements (blueprint §B.3.3, §F-12):
    /// 1. lock the box's entries in `item_id` order (review R1 L1), the order
    ///    [`prune_finished_entries`](PgStore::prune_finished_entries) locks in too, so a move and
    ///    a prune never wait on each other in a cycle. The rows it answers are only the locked
    ///    set: under `READ COMMITTED` a locking select that waited on a concurrent move may
    ///    answer pre-wait values, so the order is not read here;
    /// 2. re-read them in D2 order with [`queue_entries`](PgStore::queue_entries)' literal, byte
    ///    for byte; a later statement, its snapshot sees every commit the lock waited for. An
    ///    entry the lock did not take (queued since) is left out, so the write below never waits
    ///    on a row lock out of order;
    /// 3. write the moved order as `position = 1..n` in one `UNNEST` update.
    ///
    /// A concurrent `queue_item` inserts `NULL`, which sorts after the written positions; a
    /// concurrent `dequeue_item` waits on the row lock.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn move_queue_entry(
        &self,
        box_id: BoxId,
        item: ItemId,
        to: QueueMove,
    ) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let locked: BTreeSet<Uuid> = sqlx::query_scalar!(
            "SELECT item_id FROM queue_entry WHERE box_id = $1 ORDER BY item_id FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .collect();
        let entries = sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let order: Vec<ItemId> = entries
            .iter()
            .map(|entry| entry.item_id)
            .filter(|id| locked.contains(&id.as_uuid()))
            .collect();
        let Some(moved) = moved_order(&order, item, to) else {
            return Ok(false); // the dropped `tx` rolls back: nothing was written
        };
        let items: Vec<Uuid> = moved.iter().map(|id| id.as_uuid()).collect();
        let positions: Vec<i32> = (1..).take(items.len()).collect();
        sqlx::query!(
            r#"
            UPDATE queue_entry e
               SET position = v.position
              FROM UNNEST($2::uuid[], $3::int4[]) AS v(item_id, position)
             WHERE e.box_id = $1 AND e.item_id = v.item_id
            "#,
            box_id.as_uuid(),
            &items[..],
            &positions[..],
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-12 D2: resume — the open batch of `box_id`, opened now under a fresh [`BatchId`]
    /// unless one is already open. Idempotent: `uq_queue_batch_open` turns the second of two
    /// racing inserts into a no-op, and both answer the row that won. A close that slips between
    /// the insert and the read is retried once.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for an unknown box or user (23503, through [`map_sqlx`]);
    /// [`StoreError::Backend`] when no batch is open after the retry.
    pub async fn open_batch(
        &self,
        box_id: BoxId,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueBatch> {
        for _ in 0..2 {
            sqlx::query!(
                r#"
                INSERT INTO queue_batch (id, box_id, opened_at, opened_by)
                VALUES ($1, $2, $3, $4)
                ON CONFLICT (box_id) WHERE closed_at IS NULL DO NOTHING
                "#,
                BatchId::new().as_uuid(),
                box_id.as_uuid(),
                at,
                by.as_uuid(),
            )
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
            if let Some(open) = self.open_batch_of(box_id).await? {
                return Ok(open);
            }
        }
        Err(StoreError::Backend(
            "queue_batch: no open batch after open".to_owned(),
        ))
    }

    /// MOD-12 D2, D3: close `box_id`'s open batch with `reason`; `None` when none was open. The
    /// UPDATE conflicts with `create_run`'s `FOR SHARE` on the row, so a pause and an admission
    /// serialise (H-6).
    ///
    /// In the same transaction, every run of the batch still `queued` is cancelled through
    /// `finish_run_on`; its item is not written (a cancelled run is skipped by the latest-run
    /// rule, MOD-144, so the item reads as it did before the run) and its queue entry stays
    /// (review H2): a pause stops the runs no process has claimed yet, not only the admissions.
    /// The lock order is batch row, then run rows, so a racing `claim_run`
    /// (which locks the run row first) either claims the run before this reads it - the run is
    /// `running` and left alone - or finds it `cancelled` and answers `NotClaimable`. A `drained`
    /// close finds no such run: the drain closes only a batch whose runs are all terminal.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn close_batch(
        &self,
        box_id: BoxId,
        reason: BatchClose,
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let closed = sqlx::query_as!(
            QueueBatch,
            r#"
            UPDATE queue_batch
               SET closed_at = $3, closed_reason = $2
             WHERE box_id = $1 AND closed_at IS NULL
            RETURNING id AS "id: BatchId", box_id AS "box_id: BoxId", opened_at,
                      opened_by AS "opened_by: UserId", closed_at,
                      closed_reason AS "closed_reason: BatchClose"
            "#,
            box_id.as_uuid(),
            reason.as_str(),
            at,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(batch) = &closed {
            let waiting = sqlx::query_scalar!(
                r#"
                SELECT id AS "id: RunId"
                  FROM run
                 WHERE batch_id = $1 AND status = 'queued'
                 ORDER BY queued_at, id
                   FOR UPDATE
                "#,
                batch.id.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            for run in waiting {
                finish_run_on(&mut tx, run, RunStatus::Cancelled, None, at).await?;
            }
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(closed)
    }

    /// MOD-12 D3 (review M1), M3 D4 (L4): the runner's close of exactly `batch`, only while it is
    /// open and no run of its own is live (`queued`, `running`, `awaiting_approval` or, MOD-125
    /// D2, `stopped`). The entries the runner read do not keep it open: it calls this when
    /// nothing is admissible (an empty queue, or a stalled one). An entry it did not read does
    /// (review R1 L2): `seen` is the items of the entries it read (empty when it read none),
    /// and an entry of the box for any other item
    /// means an item may be ready that the runner never judged. The check is by item, not by
    /// `queued_at`: that is the queuing client's clock, not commit order, so a skewed clock or a
    /// queuer that stamped first and committed last could date an unread entry before every
    /// entry read. The re-check is the UPDATE's own `WHERE`, so a resume that opened a new batch
    /// after the runner's reads is never closed by it, and a run or an entry that committed before
    /// the statement keeps the batch open. `None` when the batch did not close.
    ///
    /// An admission in flight (`create_run` past its `FOR SHARE` on the batch, not yet committed)
    /// is waited for first, by a `FOR UPDATE` on the batch row in a statement of its own. Without
    /// it the UPDATE would wait on the share lock and then, the row being only locked and not
    /// updated, go ahead on its statement-start snapshot, which never sees the admitted run; with
    /// no entry clause left to cover that window (L4) the batch would close over a `queued` run.
    /// Under `READ COMMITTED` the UPDATE, a later statement, sees every admission that held the
    /// share lock, and none can take it again until this transaction ends.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        let seen: Vec<Uuid> = seen.iter().map(|item| item.as_uuid()).collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let open = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM queue_batch WHERE id = $1 AND closed_at IS NULL FOR UPDATE"#,
            batch.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if open.is_none() {
            return Ok(None);
        }
        let closed = sqlx::query_as!(
            QueueBatch,
            r#"
            UPDATE queue_batch b
               SET closed_at = $2, closed_reason = 'drained'
             WHERE b.id = $1 AND b.closed_at IS NULL
               AND NOT EXISTS (
                       SELECT 1 FROM run r
                        WHERE r.batch_id = b.id
                          AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting'))
               AND NOT EXISTS (
                       SELECT 1 FROM queue_entry e
                        WHERE e.box_id = b.box_id
                          AND e.item_id <> ALL($3::uuid[]))
            RETURNING b.id AS "id: BatchId", b.box_id AS "box_id: BoxId", b.opened_at,
                      b.opened_by AS "opened_by: UserId", b.closed_at,
                      b.closed_reason AS "closed_reason: BatchClose"
            "#,
            batch.as_uuid(),
            at,
            &seen,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(closed)
    }

    /// MOD-12 D3: drop `box_id`'s entries whose item is `closed` or finished (MOD-144: its latest
    /// graph run, `cancelled` skipped, is `done`); how many went.
    ///
    /// The rows are locked in `item_id` order first (review R1 L1), the order
    /// [`move_queue_entry`](PgStore::move_queue_entry) locks in, so the runner's prune and a
    /// user's move never deadlock. A bare `DELETE … USING item` would lock in whatever order its
    /// plan visits the rows.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        Ok(sqlx::query!(
            r#"
            WITH doomed AS (
                SELECT e.item_id
                  FROM queue_entry e JOIN item i ON i.id = e.item_id
                 WHERE e.box_id = $1
                   AND (i.status = 'closed'
                        OR (SELECT r.status FROM run r
                             WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                             ORDER BY r.queued_at DESC, r.id DESC
                             LIMIT 1) = 'done')
                 ORDER BY e.item_id
                   FOR UPDATE OF e)
            DELETE FROM queue_entry e
             USING doomed d
             WHERE e.item_id = d.item_id
            "#,
            box_id.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected())
    }
}
