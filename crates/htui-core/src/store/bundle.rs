//! The tools store (MOD-128 M1, plan D5-D10): one narrow trait beside [`WriteStore`], as
//! [`ComponentKindStore`] is, so the `WriteStore` implementors do not each grow methods for three
//! online-only tables.
//!
//! `bundle_entry` holds the revision each catalogue entry was last seeded at, `bundle_part` the
//! `mcp_server` row each `mcp_server` part owns, and `bundle_switch` a project's deviations from
//! an entry's or a part's default. Definitions stay compiled ([`bundled`]); the store holds
//! desired state only. A seed writes [`seed_plan`]'s plan in one write, so both stores apply the
//! same rule. Implementors: `MemStore` (`mem/bundle.rs`), `htui-store`'s `PgStore`, and the TUI's
//! `Writer`. Every method is declared `fn … -> impl Future<Output = Result<T>> + Send`, and an
//! implementor writes `async fn`.
//!
//! No table is mirrored, and no `ReadStore` or `WorkerStore` read names them: offline, the Tools
//! view reads "unavailable", and no run reads a switch yet.
//!
//! An owned row refuses delete, edit and generic attachment on both stores (plan D7); the
//! sentences below are shared, so a refusal reads the same on each.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`ComponentKindStore`]: crate::store::ComponentKindStore
//! [`bundled`]: crate::model::bundle::bundled
//! [`seed_plan`]: crate::model::bundle::seed_plan

use std::future::Future;

use crate::model::{
    BundleCatalogue, BundleSeedReport, BundleSwitch, ProjectId, StoredBundle, UserId,
};
use crate::store::error::Result;

#[cfg(feature = "test-support")]
pub mod conformance;

/// `bundle_entry`, `bundle_part` and `bundle_switch` rows (MOD-128 M1 plan D5, D8, D13).
pub trait BundleStore: Send + Sync {
    /// Every stored entry in key byte order (`COLLATE "C"` on Postgres), each with its links in
    /// part key byte order.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn bundle_entries(&self) -> impl Future<Output = Result<Vec<StoredBundle>>> + Send;

    /// Seeds `catalogue` in one write (plan D5): [`seed_plan`]'s plan over the stored entries
    /// and every `mcp_server` row, each row it creates stamped `created_by = actor` with a UUIDv7
    /// the store mints. Returns the plan's report; a seed that owes nothing writes nothing and
    /// reports nothing (no `blocked` part aside).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`validate`]'s sentence for a catalogue it refuses, or for an `actor` that names no user;
    /// whatever the backend reports. A refusal writes nothing.
    ///
    /// [`seed_plan`]: crate::model::bundle::seed_plan
    /// [`validate`]: crate::model::bundle::validate
    fn seed_bundles(
        &self,
        catalogue: &BundleCatalogue,
        actor: UserId,
    ) -> impl Future<Output = Result<BundleSeedReport>> + Send;

    /// The switches of `projects`, by project id, then entry key in byte order, then part key
    /// with the entry's own switch (`part: None`) first. A project with no row, or an unknown
    /// one, lists nothing.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn bundle_switches(
        &self,
        projects: &[ProjectId],
    ) -> impl Future<Output = Result<Vec<BundleSwitch>>> + Send;

    /// Stores (`Some`) or clears (`None`) `project`'s switch of `entry` (`part: None`) or of one
    /// of its parts (plan D8). The caller stores a deviation only
    /// ([`stored_switch`](crate::model::bundle::stored_switch)); the store writes what it is
    /// given. Clearing an absent switch is no error.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`project`) for an unknown
    /// project, then (`bundle_entry`) for an entry no seed stored; then
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`bundle_part_not_switchable`] for a part with no `bundle_part` link (an observed part, a
    /// blocked one, or none); whatever the backend reports.
    fn set_bundle_switch(
        &self,
        project: ProjectId,
        entry: &str,
        part: Option<&str>,
        enabled: Option<bool>,
    ) -> impl Future<Output = Result<()>> + Send;
}

/// Plan D7: an owned row goes only with its entry.
#[must_use]
pub fn bundle_part_never_deletes(entry: &str, server: &str) -> String {
    format!(
        "mcp_server `{server}` is part of the `{entry}` tools entry and is deleted only with it"
    )
}

/// Plan D7: an owned row's definition is the catalogue's.
#[must_use]
pub fn bundle_part_never_edits(server: &str) -> String {
    format!("mcp_server `{server}` comes from the tools catalogue and is not edited")
}

/// Plan D7: an owned row reaches a run through its switch, never a generic attachment.
#[must_use]
pub fn bundle_part_never_attaches(server: &str) -> String {
    format!("mcp_server `{server}` is switched in the Tools view, not attached")
}

/// Plan D8: only a linked `mcp_server` part takes a switch of its own.
#[must_use]
pub fn bundle_part_not_switchable(entry: &str, part: &str) -> String {
    format!("`{entry}` has no switchable part `{part}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            bundle_part_never_deletes("reader", "reader-mcp"),
            "mcp_server `reader-mcp` is part of the `reader` tools entry and is deleted only with it"
        );
        assert_eq!(
            bundle_part_never_edits("reader-mcp"),
            "mcp_server `reader-mcp` comes from the tools catalogue and is not edited"
        );
        assert_eq!(
            bundle_part_never_attaches("reader-mcp"),
            "mcp_server `reader-mcp` is switched in the Tools view, not attached"
        );
        assert_eq!(
            bundle_part_not_switchable("reader", "daemon"),
            "`reader` has no switchable part `daemon`"
        );
    }
}
