//! The workspace components store (MOD-117 M2, plan D3-D6): one narrow trait beside
//! [`ComponentKindStore`], as that one is beside [`WriteStore`], so the `WriteStore` implementors
//! do not each grow five methods for two online-only tables.
//!
//! `component` holds a workspace's components (each with a copy of its kind's spec, plan D2) and
//! `component_use` a member project's exceptions to a workspace component: its own instance or
//! none (no row is the workspace's instance). Implementors: `MemStore` (`mem/component.rs`),
//! `htui-store`'s `PgStore`, and the TUI's `Writer`. Every method is declared
//! `fn … -> impl Future<Output = Result<T>> + Send`, and an implementor writes `async fn`.
//!
//! Neither table is mirrored, and no `ReadStore` or `WorkerStore` read names them: offline, the
//! components sub-tab and the wizard read "unavailable". A write that can place a host port
//! ([`ComponentStore::add_component`], [`ComponentStore::set_component_use`]) takes a store-wide
//! lock first and checks it against every stored host port, in every workspace (plan D5, D10).
//!
//! The refusal texts below are shared by both stores, so a refusal reads the same on each.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`ComponentKindStore`]: crate::store::ComponentKindStore

use std::future::Future;

use crate::model::{
    Component, ComponentId, NewComponent, ProjectId, ProjectUse, WorkspaceComponents, WorkspaceId,
};
use crate::store::error::Result;

#[cfg(feature = "test-support")]
pub mod conformance;

/// `component` and `component_use` rows (MOD-117 M2 plan D3-D6).
pub trait ComponentStore: Send + Sync {
    /// A workspace's components, their uses and its member projects, in
    /// [`WorkspaceComponents`]' orders.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`workspace`) for an unknown
    /// id; whatever the backend reports.
    fn workspace_components(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<WorkspaceComponents>> + Send;

    /// Every host port stored, in every workspace: each component's and each own instance's, with
    /// its owner as [`WorkspaceComponents::host_ports`] names it; by port, then owner.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn component_host_ports(&self) -> impl Future<Output = Result<Vec<(u16, String)>>> + Send;

    /// Adds a component, copying its kind's spec and format inside the write (plan D2), stamped
    /// with the store's clock. Under the store-wide lock, checked in order (plan D6): an unknown
    /// workspace, kind or project; a project not a member of the workspace; a kind from a newer
    /// htui; [`NewComponent::refusal`] against the kind's spec; a taken name; a service name the
    /// workspace already generates; a host port stored anywhere.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`workspace`,
    /// `component_kind`, `project`); [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// with [`project_not_in_workspace`],
    /// [`component_kind_from_newer_htui`](crate::store::component_kind_from_newer_htui), the
    /// refusal, [`component_name_taken`], [`component_service_clash`] or
    /// [`component_port_taken`]; whatever the backend reports. A refusal writes nothing.
    fn add_component(&self, new: NewComponent) -> impl Future<Output = Result<Component>> + Send;

    /// Removes a component and its `component_use` rows; returns its workspace's components. No
    /// lock: a delete only frees ports.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`component`) for an unknown
    /// id; whatever the backend reports.
    fn remove_component(
        &self,
        id: ComponentId,
    ) -> impl Future<Output = Result<WorkspaceComponents>> + Send;

    /// Sets how a member project uses a workspace component (plan D3) and returns the
    /// workspace's components: [`ProjectUse::Workspace`] deletes the row, the others upsert it
    /// with the store's clock. [`ProjectUse::Own`] keeps the stored instance word when the use is
    /// already own, else stores [`WorkspaceComponents::free_instance_word`] of the project's
    /// [`compose_word`](crate::model::compose_word) (plan D7). Under the store-wide lock, checked
    /// in order (plan D6): an unknown component or project; a project not a member; a
    /// project-only component; own ports not the component's set
    /// ([`Component::own_ports_refusal`]); a service clash; a host port stored anywhere but in
    /// this use's own row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`component`, `project`);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`project_not_in_workspace`], [`component_is_project_only`], the refusal,
    /// [`component_service_clash`] or [`component_port_taken`]; whatever the backend reports. A
    /// refusal writes nothing.
    fn set_component_use(
        &self,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
    ) -> impl Future<Output = Result<WorkspaceComponents>> + Send;
}

/// Plan D6: a component of a project needs the project in its workspace.
#[must_use]
pub fn project_not_in_workspace(project: &str, workspace: &str) -> String {
    format!("`{project}` is not a project of workspace `{workspace}`")
}

/// Plan D3: a workspace's components have distinct names (one compose file).
#[must_use]
pub fn component_name_taken(name: &str) -> String {
    format!("a component `{name}` already exists in this workspace")
}

/// Plan D7: a generated compose service name is used once in a workspace.
#[must_use]
pub fn component_service_clash(service: &str) -> String {
    format!("the compose service `{service}` would be generated twice in this workspace")
}

/// Plan D10: a host port is held once across every workspace; `owner` as
/// [`WorkspaceComponents::host_ports`] names it.
#[must_use]
pub fn component_port_taken(port: u16, owner: &str) -> String {
    format!("host port {port} is already given to {owner}")
}

/// Plan D3: a project-only component has no per-project use.
#[must_use]
pub fn component_is_project_only(name: &str) -> String {
    format!("`{name}` belongs to one project only; only this project uses it")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            project_not_in_workspace("vulkan-tutorials", "platform"),
            "`vulkan-tutorials` is not a project of workspace `platform`"
        );
        assert_eq!(
            component_name_taken("db"),
            "a component `db` already exists in this workspace"
        );
        assert_eq!(
            component_service_clash("db-agy"),
            "the compose service `db-agy` would be generated twice in this workspace"
        );
        assert_eq!(
            component_port_taken(5432, "`db` (own instance of agy) of platform"),
            "host port 5432 is already given to `db` (own instance of agy) of platform"
        );
        assert_eq!(
            component_is_project_only("cache"),
            "`cache` belongs to one project only; only this project uses it"
        );
    }
}
