//! The component catalogue store (MOD-117 M1, plan D5): one narrow trait beside [`WriteStore`],
//! as [`DraftStore`] is, so the `WriteStore` implementors do not each grow seven methods for two
//! online-only tables.
//!
//! `component_kind` holds the kinds (bundled from a catalogue file, or a person's), and the
//! singleton `component_catalogue` the revision last applied, its source and the published URL.
//! A catalogue file is applied by [`ComponentKindStore::apply_component_catalogue`], which writes
//! [`merge`]'s plan in one write; a person adds, edits and deletes kinds in Settings › Catalogue.
//! Implementors: `MemStore` (`mem/component_kind.rs`), `htui-store`'s `PgStore`, and the TUI's
//! `Writer`. Every method is declared `fn … -> impl Future<Output = Result<T>> + Send`, and an
//! implementor writes `async fn`.
//!
//! Neither table is mirrored, and no `ReadStore` or `WorkerStore` read names them: offline,
//! Settings › Catalogue reads "unavailable", and M2's components snapshot the spec they were
//! made from, so the engine never reads a kind.
//!
//! The refusal texts below are shared by both stores, so a refusal reads the same on each.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`DraftStore`]: crate::store::DraftStore
//! [`merge`]: crate::model::component_kind::merge

use std::future::Future;

use chrono::{DateTime, Utc};

use crate::model::{
    CatalogueMergeOutcome, ComponentCatalogueState, ComponentCatalogueUpdate, ComponentKind,
    ComponentKindId, ComponentKindSpec, NewComponentKind,
};
use crate::store::CasOutcome;
use crate::store::error::Result;

#[cfg(feature = "test-support")]
pub mod conformance;

/// `component_kind` and `component_catalogue` rows (MOD-117 M1 plan D4-D11).
pub trait ComponentKindStore: Send + Sync {
    /// Every kind, by [`ComponentType`](crate::model::ComponentType) order, then name in byte
    /// order (`COLLATE "C"` on Postgres), then slug.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn component_kinds(&self) -> impl Future<Output = Result<Vec<ComponentKind>>> + Send;

    /// The catalogue state; `None` before any catalogue was applied.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn component_catalogue_state(
        &self,
    ) -> impl Future<Output = Result<Option<ComponentCatalogueState>>> + Send;

    /// Applies a catalogue file in one write (plan D8): [`merge`]'s plan over the stored kinds
    /// and state, its inserts `bundled` with `base = spec`, every row it writes stamped with
    /// [`COMPONENT_SPEC_FORMAT`] and the store's clock, the state's `updated_at` moved on every
    /// apply (tags only included), and the URL kept. Returns the merge's report.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a file revision above
    /// `i32::MAX`; whatever the backend reports. A refusal writes nothing.
    ///
    /// [`merge`]: crate::model::component_kind::merge
    /// [`COMPONENT_SPEC_FORMAT`]: crate::model::COMPONENT_SPEC_FORMAT
    fn apply_component_catalogue(
        &self,
        update: ComponentCatalogueUpdate,
    ) -> impl Future<Output = Result<CatalogueMergeOutcome>> + Send;

    /// Adds a person's kind (plan D11): `user`, no `base`, its versions in
    /// [`version_order`](crate::model::version_order). Checked in order: the spec and slug
    /// ([`ComponentKindSpec::refusal`]), then a taken slug.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with the refusal or
    /// [`component_kind_slug_taken`]; whatever the backend reports.
    fn add_component_kind(
        &self,
        new: NewComponentKind,
    ) -> impl Future<Output = Result<ComponentKind>> + Send;

    /// Replaces a kind's spec under compare-and-set on `updated_at` (plan D11,
    /// `update_persona`'s order); never its slug. A bundled kind reads `edited` while its spec
    /// differs from its `base`. Versions are stored in
    /// [`version_order`](crate::model::version_order).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`component_kind`) for an
    /// unknown id; then `Ok(Stale(current))` for a spent token, even with a bad spec; then
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`component_kind_from_newer_htui`] for a row a newer htui wrote, or the spec's
    /// [`ComponentKindSpec::refusal`]; whatever the backend reports.
    fn edit_component_kind(
        &self,
        id: ComponentKindId,
        expected: DateTime<Utc>,
        spec: ComponentKindSpec,
    ) -> impl Future<Output = Result<CasOutcome<ComponentKind>>> + Send;

    /// Deletes a person's kind (plan D11); no compare-and-set token, as `delete_persona`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`component_kind`) for an
    /// unknown id; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`component_kind_is_bundled`] for a bundled kind (a seed would bring it back), then with
    /// [`component_kind_in_use`] while a component was made from it, naming them by workspace
    /// slug, then component name (MOD-117 M2 plan D6; `component.kind_id` is
    /// `ON DELETE RESTRICT`); whatever the backend reports.
    fn delete_component_kind(&self, id: ComponentKindId)
    -> impl Future<Output = Result<()>> + Send;

    /// Sets (`Some`) or clears (`None`) the published catalogue URL (plan D9) and returns the
    /// state. Only the URL moves.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`component_catalogue_not_seeded`] before any catalogue was applied, or
    /// [`catalogue_url_refusal`](crate::model::catalogue_url_refusal)'s sentence; whatever the
    /// backend reports.
    fn set_component_catalogue_url(
        &self,
        url: Option<String>,
    ) -> impl Future<Output = Result<ComponentCatalogueState>> + Send;
}

/// Plan D11: a kind already holds the slug.
#[must_use]
pub fn component_kind_slug_taken(slug: &str) -> String {
    format!("a component kind `{slug}` already exists")
}

/// Plan D11: a bundled kind is not deleted; the next seed would bring it back.
#[must_use]
pub fn component_kind_is_bundled(slug: &str) -> String {
    format!("`{slug}` comes with the catalogue and cannot be deleted; edit it instead")
}

/// MOD-117 M2 plan D6: components made from the kind hold it; `users` are their
/// `(component name, workspace slug)` pairs, in the order given.
#[must_use]
pub fn component_kind_in_use(slug: &str, users: &[(String, String)]) -> String {
    let names: Vec<String> = users
        .iter()
        .map(|(component, workspace)| format!("{component} ({workspace})"))
        .collect();
    format!(
        "`{slug}` is used by {}; remove those components first",
        names.join(", ")
    )
}

/// Plan D4, D11: a newer htui wrote the row, so this build may not rewrite it.
#[must_use]
pub fn component_kind_from_newer_htui(slug: &str, format: u32) -> String {
    format!(
        "`{slug}` was written by a newer htui (format {format}, this build writes {}); edit it \
         there",
        crate::model::COMPONENT_SPEC_FORMAT
    )
}

/// Plan D9: the URL lives on the catalogue state, which the first apply writes.
#[must_use]
pub fn component_catalogue_not_seeded() -> String {
    "the component catalogue has not been seeded yet".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_kind_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            component_kind_slug_taken("postgres"),
            "a component kind `postgres` already exists"
        );
        assert_eq!(
            component_kind_is_bundled("redis"),
            "`redis` comes with the catalogue and cannot be deleted; edit it instead"
        );
        assert_eq!(
            component_kind_from_newer_htui("floci", 2),
            "`floci` was written by a newer htui (format 2, this build writes 1); edit it there"
        );
        assert_eq!(
            component_kind_in_use(
                "kafka",
                &[
                    ("bus".to_owned(), "graphics".to_owned()),
                    ("queue".to_owned(), "platform".to_owned())
                ]
            ),
            "`kafka` is used by bus (graphics), queue (platform); remove those components first"
        );
        assert_eq!(
            component_catalogue_not_seeded(),
            "the component catalogue has not been seeded yet"
        );
    }
}
