//! `impl ComponentKindStore for MemStore` (MOD-117 M1, plan D4-D11): each method one `read` or
//! `write` closure over [`State`], with `PgStore`'s check order and refusal texts. A child module
//! of `mem.rs`, so it reaches `State`'s private fields.

use chrono::{DateTime, TimeDelta, Utc};

use super::{MemStore, State};
use crate::model::component_kind::merge;
use crate::model::{
    COMPONENT_SPEC_FORMAT, CatalogueMergeOutcome, ComponentCatalogueState,
    ComponentCatalogueUpdate, ComponentKind, ComponentKindId, ComponentKindSpec, KindOrigin,
    NewComponentKind, catalogue_url_refusal, sort_versions,
};
use crate::store::error::{Result, StoreError};
use crate::store::{
    CasOutcome, ComponentKindStore, component_catalogue_not_seeded, component_kind_from_newer_htui,
    component_kind_in_use, component_kind_is_bundled, component_kind_slug_taken,
};

impl ComponentKindStore for MemStore {
    async fn component_kinds(&self) -> Result<Vec<ComponentKind>> {
        Ok(self.read(State::listed_component_kinds))
    }

    async fn component_catalogue_state(&self) -> Result<Option<ComponentCatalogueState>> {
        Ok(self.read(|state| state.component_catalogue.clone()))
    }

    async fn apply_component_catalogue(
        &self,
        update: ComponentCatalogueUpdate,
    ) -> Result<CatalogueMergeOutcome> {
        let now = self.now();
        self.write(|state| state.apply_component_catalogue(&update, now))
    }

    async fn add_component_kind(&self, new: NewComponentKind) -> Result<ComponentKind> {
        let now = self.now();
        self.write(|state| state.add_component_kind(new, now))
    }

    async fn edit_component_kind(
        &self,
        id: ComponentKindId,
        expected: DateTime<Utc>,
        spec: ComponentKindSpec,
    ) -> Result<CasOutcome<ComponentKind>> {
        let now = self.now();
        self.write(|state| state.edit_component_kind(id, expected, spec, now))
    }

    async fn delete_component_kind(&self, id: ComponentKindId) -> Result<()> {
        self.write(|state| state.delete_component_kind(id))
    }

    async fn set_component_catalogue_url(
        &self,
        url: Option<String>,
    ) -> Result<ComponentCatalogueState> {
        self.write(|state| state.set_component_catalogue_url(url))
    }
}

impl MemStore {
    /// Plan D10: applies the bundled catalogue, as `PgStore::bootstrap` seeds a database, so the
    /// demo, the TUI harness and the conformance factory start seeded.
    #[cfg(feature = "demo")]
    pub(super) fn apply_bundled_component_catalogue(&self) {
        let update = ComponentCatalogueUpdate {
            file: crate::model::component_kind::bundled().clone(),
            source: crate::model::CatalogueSource::Bundled,
            tags: std::collections::BTreeMap::new(),
        };
        let now = self.now();
        self.write(|state| state.apply_component_catalogue(&update, now))
            .expect("the bundled catalogue's revision fits an INTEGER; a unit test pins it");
    }
}

/// The `updated_at` a write stamps on a row last stamped `previous`: the store's clock, moved
/// past `previous` when the clock has not (an injected clock that stands still), so a spent
/// compare-and-set token never matches again.
pub(super) fn stamp(previous: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    now.max(previous + TimeDelta::microseconds(1))
}

/// `NotFound { entity: "component_kind" }` for `id`.
fn not_found(id: ComponentKindId) -> StoreError {
    StoreError::NotFound {
        entity: "component_kind",
        id: id.to_string(),
    }
}

impl State {
    /// Every kind in the trait's order: type, then name (byte order), then slug.
    fn listed_component_kinds(&self) -> Vec<ComponentKind> {
        let mut rows: Vec<ComponentKind> = self.component_kinds.values().cloned().collect();
        rows.sort_by(|a, b| {
            a.spec
                .component_type
                .position()
                .cmp(&b.spec.component_type.position())
                .then_with(|| a.spec.name.cmp(&b.spec.name))
                .then_with(|| a.slug.cmp(&b.slug))
        });
        rows
    }

    /// Plan D8: writes [`merge`]'s plan in one write and moves the state.
    fn apply_component_catalogue(
        &mut self,
        update: &ComponentCatalogueUpdate,
        now: DateTime<Utc>,
    ) -> Result<CatalogueMergeOutcome> {
        if i32::try_from(update.file.revision).is_err() {
            return Err(StoreError::Constraint(format!(
                "a catalogue revision is at most {}, not {}",
                i32::MAX,
                update.file.revision
            )));
        }
        let current = self.listed_component_kinds();
        let plan = merge(
            &current,
            self.component_catalogue.as_ref(),
            update,
            ComponentKindId::new,
        );
        for new in plan.inserts {
            self.component_kinds.insert(
                new.id,
                ComponentKind {
                    id: new.id,
                    slug: new.slug,
                    origin: KindOrigin::Bundled,
                    edited: false,
                    base: Some(new.spec.clone()),
                    spec: new.spec,
                    spec_format: COMPONENT_SPEC_FORMAT,
                    created_at: now,
                    updated_at: now,
                },
            );
        }
        for rewrite in plan.updates {
            let Some(row) = self.component_kinds.get_mut(&rewrite.id) else {
                continue;
            };
            row.edited = rewrite.base != rewrite.spec;
            row.spec = rewrite.spec;
            row.base = Some(rewrite.base);
            row.spec_format = COMPONENT_SPEC_FORMAT;
            row.updated_at = stamp(row.updated_at, now);
        }
        let previous = self.component_catalogue.take();
        self.component_catalogue = Some(ComponentCatalogueState {
            revision: plan.revision,
            source: plan.source,
            updated_at: previous
                .as_ref()
                .map_or(now, |state| now.max(state.updated_at)),
            url: previous.and_then(|state| state.url),
        });
        Ok(plan.outcome)
    }

    /// Plan D11: the spec and slug, then a taken slug; a person's kind.
    fn add_component_kind(
        &mut self,
        new: NewComponentKind,
        now: DateTime<Utc>,
    ) -> Result<ComponentKind> {
        let NewComponentKind { id, slug, mut spec } = new;
        if let Some(refusal) = spec.refusal(&slug) {
            return Err(StoreError::Constraint(refusal));
        }
        if self.component_kinds.values().any(|row| row.slug == slug) {
            return Err(StoreError::Constraint(component_kind_slug_taken(&slug)));
        }
        if self.component_kinds.contains_key(&id) {
            // PgStore's primary key violation, as `map_sqlx` words it.
            return Err(StoreError::Constraint(
                "component_kind_pkey: duplicate key value violates unique constraint \
                 \"component_kind_pkey\""
                    .to_owned(),
            ));
        }
        sort_versions(&mut spec.versions);
        let row = ComponentKind {
            id,
            slug,
            origin: KindOrigin::User,
            edited: false,
            spec,
            spec_format: COMPONENT_SPEC_FORMAT,
            base: None,
            created_at: now,
            updated_at: now,
        };
        self.component_kinds.insert(id, row.clone());
        Ok(row)
    }

    /// Plan D11: `NotFound`, then `Stale(current)`, then a row from a newer htui, then the spec.
    fn edit_component_kind(
        &mut self,
        id: ComponentKindId,
        expected: DateTime<Utc>,
        mut spec: ComponentKindSpec,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<ComponentKind>> {
        let current = self
            .component_kinds
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found(id))?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if current.spec_format > COMPONENT_SPEC_FORMAT {
            return Err(StoreError::Constraint(component_kind_from_newer_htui(
                &current.slug,
                current.spec_format,
            )));
        }
        if let Some(refusal) = spec.refusal(&current.slug) {
            return Err(StoreError::Constraint(refusal));
        }
        sort_versions(&mut spec.versions);
        let row = self
            .component_kinds
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        row.edited = row.base.as_ref().is_some_and(|base| *base != spec);
        row.spec = spec;
        row.spec_format = COMPONENT_SPEC_FORMAT;
        row.updated_at = stamp(row.updated_at, now);
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// Plan D11: `NotFound`, then a bundled kind, then (MOD-117 M2 plan D6) a kind components
    /// were made from, then the delete.
    fn delete_component_kind(&mut self, id: ComponentKindId) -> Result<()> {
        let row = self.component_kinds.get(&id).ok_or_else(|| not_found(id))?;
        if row.origin == KindOrigin::Bundled {
            return Err(StoreError::Constraint(component_kind_is_bundled(&row.slug)));
        }
        let users = self.component_kind_users(id);
        if !users.is_empty() {
            return Err(StoreError::Constraint(component_kind_in_use(
                &row.slug, &users,
            )));
        }
        self.component_kinds.remove(&id);
        Ok(())
    }

    /// Plan D9: before any apply, then the URL's refusal; only the URL moves.
    fn set_component_catalogue_url(
        &mut self,
        url: Option<String>,
    ) -> Result<ComponentCatalogueState> {
        let Some(state) = self.component_catalogue.as_mut() else {
            return Err(StoreError::Constraint(component_catalogue_not_seeded()));
        };
        if let Some(refusal) = url.as_deref().and_then(catalogue_url_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        state.url = url;
        Ok(state.clone())
    }
}

#[cfg(all(test, feature = "demo"))]
mod tests {
    use super::*;
    use crate::model::component_kind::bundled;
    use crate::model::{CatalogueSource, ComponentCatalogue, EnvTemplate};

    #[tokio::test]
    async fn an_unseeded_store_refuses_the_catalogue_url() {
        let store = MemStore::new();
        assert_eq!(store.component_catalogue_state().await, Ok(None));
        assert_eq!(store.component_kinds().await, Ok(Vec::new()));
        assert_eq!(
            store
                .set_component_catalogue_url(Some("https://example.com/c.toml".to_owned()))
                .await,
            Err(StoreError::Constraint(component_catalogue_not_seeded()))
        );
    }

    #[tokio::test]
    async fn a_row_from_a_newer_htui_is_read_and_never_rewritten() {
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
        let newer = store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "postgres")
            .expect("seeded");
        assert_eq!(
            store
                .edit_component_kind(newer.id, newer.updated_at, newer.spec.clone())
                .await,
            Err(StoreError::Constraint(component_kind_from_newer_htui(
                "postgres",
                COMPONENT_SPEC_FORMAT + 1
            )))
        );
        let mut kinds = bundled().kinds.clone();
        kinds[0].1.name = "Renamed".to_owned();
        assert_eq!(kinds[0].0, "postgres");
        let outcome = store
            .apply_component_catalogue(ComponentCatalogueUpdate {
                file: ComponentCatalogue {
                    format: COMPONENT_SPEC_FORMAT,
                    revision: bundled().revision + 1,
                    kinds,
                },
                source: CatalogueSource::Published,
                tags: std::collections::BTreeMap::from([(
                    "postgres".to_owned(),
                    vec!["19".to_owned()],
                )]),
            })
            .await
            .expect("apply_component_catalogue");
        assert_eq!(outcome.newer_format, ["postgres"]);
        assert!(outcome.updated.is_empty() && outcome.versions_added.is_empty());
        let after = store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "postgres")
            .expect("kept");
        assert_eq!(after, newer);
    }

    #[tokio::test]
    async fn a_revision_above_an_integer_is_refused() {
        let store = MemStore::demo();
        let mut file = bundled().clone();
        file.revision = u32::try_from(i32::MAX).expect("fits") + 1;
        let refused = store
            .apply_component_catalogue(ComponentCatalogueUpdate {
                file,
                source: CatalogueSource::Published,
                tags: std::collections::BTreeMap::new(),
            })
            .await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{refused:?}"
        );
        assert_eq!(
            store
                .component_catalogue_state()
                .await
                .expect("state")
                .map(|state| state.revision),
            Some(bundled().revision)
        );
    }

    async fn seeded_postgres(store: &MemStore) -> ComponentKind {
        store
            .component_kinds()
            .await
            .expect("component_kinds")
            .into_iter()
            .find(|row| row.slug == "postgres")
            .expect("seeded")
    }

    #[tokio::test]
    async fn adding_with_an_id_in_use_is_refused() {
        let store = MemStore::demo();
        let before = store.component_kinds().await.expect("component_kinds");
        let postgres = seeded_postgres(&store).await;
        let mut spec = postgres.spec.clone();
        spec.name = "Mine".to_owned();
        let refused = store
            .add_component_kind(NewComponentKind {
                id: postgres.id,
                slug: "mine".to_owned(),
                spec,
            })
            .await;
        assert!(
            matches!(refused, Err(StoreError::Constraint(_))),
            "{refused:?}"
        );
        assert_eq!(
            store.component_kinds().await.expect("component_kinds"),
            before
        );
    }

    #[tokio::test]
    async fn a_conflicted_kind_is_left_as_it_is() {
        let store = MemStore::demo();
        let postgres = seeded_postgres(&store).await;
        let mut edited = postgres.spec.clone();
        edited
            .password
            .as_mut()
            .expect("postgres has a password")
            .project_var = Some("DB_PASS".to_owned());
        let CasOutcome::Applied(row) = store
            .edit_component_kind(postgres.id, postgres.updated_at, edited)
            .await
            .expect("edit_component_kind")
        else {
            panic!("the token is fresh");
        };
        let mut file = bundled().clone();
        file.revision += 1;
        let (slug, spec) = &mut file.kinds[0];
        assert_eq!(slug, "postgres");
        spec.description = "From the next revision.".to_owned();
        spec.containers[0].project_env.push(EnvTemplate {
            name: "DB_PASS".to_owned(),
            value: "{host}".to_owned(),
        });
        for apply in 1..=2 {
            let outcome = store
                .apply_component_catalogue(ComponentCatalogueUpdate {
                    file: file.clone(),
                    source: CatalogueSource::Published,
                    tags: std::collections::BTreeMap::new(),
                })
                .await
                .expect("apply_component_catalogue");
            assert_eq!(outcome.conflicted, ["postgres"], "apply {apply}");
            assert!(outcome.updated.is_empty(), "apply {apply}");
            assert!(outcome.kept_edited.is_empty(), "apply {apply}");
            assert_eq!(
                seeded_postgres(&store).await,
                row,
                "apply {apply}: the row is unchanged"
            );
        }
    }

    #[test]
    fn a_stamp_moves_past_a_clock_that_stands_still() {
        let at = DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant");
        assert!(stamp(at, at) > at);
        let later = at + TimeDelta::seconds(1);
        assert_eq!(stamp(at, later), later);
    }
}
