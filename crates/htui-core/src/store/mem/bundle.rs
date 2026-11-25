//! `impl BundleStore for MemStore` (MOD-128 M1, plan D5-D8): each method one `read` or `write`
//! closure over [`State`], with `PgStore`'s check order and refusal texts. A child module of
//! `mem.rs`, so it reaches `State`'s private fields.

use chrono::{DateTime, Utc};

use super::component_kind::stamp;
use super::{MemStore, State};
use crate::model::bundle::{seed_plan, validate};
use crate::model::{
    BindingRef, BundleCatalogue, BundleSeedReport, BundleSwitch, McpServer, McpServerId, ProjectId,
    StoredBundle, StoredPart, UserId,
};
use crate::store::error::{Result, StoreError};
use crate::store::{BundleStore, bundle_part_not_switchable};

impl BundleStore for MemStore {
    async fn bundle_entries(&self) -> Result<Vec<StoredBundle>> {
        Ok(self.read(State::stored_bundles))
    }

    async fn seed_bundles(
        &self,
        catalogue: &BundleCatalogue,
        actor: UserId,
    ) -> Result<BundleSeedReport> {
        let now = self.now();
        self.write(|state| state.seed_bundles(catalogue, actor, now))
    }

    async fn bundle_switches(&self, projects: &[ProjectId]) -> Result<Vec<BundleSwitch>> {
        Ok(self.read(|state| state.bundle_switch_rows(projects)))
    }

    async fn set_bundle_switch(
        &self,
        project: ProjectId,
        entry: &str,
        part: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<()> {
        self.write(|state| state.set_bundle_switch(project, entry, part, enabled))
    }
}

impl MemStore {
    /// Plan D5: seeds the bundled tools catalogue as [`this_user`](Self::this_user), as
    /// `PgStore::bootstrap` seeds a database as this user, so the demo and the TUI harness can
    /// start seeded. `None`, writing nothing, when the store holds no user: the seed's rows need
    /// an author.
    ///
    /// # Errors
    ///
    /// [`BundleStore::seed_bundles`]'s, which a store holding its author never meets for the
    /// bundled catalogue.
    #[cfg(feature = "demo")]
    pub fn seed_bundled_bundles(&self) -> Result<Option<BundleSeedReport>> {
        let Some(actor) = self.this_user() else {
            return Ok(None);
        };
        let now = self.now();
        self.write(|state| state.seed_bundles(crate::model::bundle::bundled(), actor, now))
            .map(Some)
    }
}

impl State {
    /// The entry whose `bundle_part` owns `server`, if one does (plan D7).
    pub(super) fn bundle_owner(&self, server: McpServerId) -> Option<&str> {
        self.bundle_parts
            .iter()
            .find(|(_, owned)| **owned == server)
            .map(|((entry, _), _)| entry.as_str())
    }

    /// Every stored entry in key byte order, its links in part key byte order.
    fn stored_bundles(&self) -> Vec<StoredBundle> {
        self.bundle_entries
            .iter()
            .map(|(key, revision)| StoredBundle {
                key: key.clone(),
                revision: *revision,
                parts: self
                    .bundle_parts
                    .iter()
                    .filter(|((entry, _), _)| entry == key)
                    .map(|((_, part), server)| StoredPart {
                        part: part.clone(),
                        server: *server,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Plan D5: writes [`seed_plan`]'s plan in the plan's order. Everything that can refuse is
    /// judged before the first change, since a `MemStore` write has no rollback.
    fn seed_bundles(
        &mut self,
        catalogue: &BundleCatalogue,
        actor: UserId,
        now: DateTime<Utc>,
    ) -> Result<BundleSeedReport> {
        validate(catalogue).map_err(StoreError::Constraint)?;
        let servers: Vec<McpServer> = self.mcp_servers.values().cloned().collect();
        let plan = seed_plan(catalogue, &self.stored_bundles(), &servers);
        if plan.is_empty() {
            return Ok(plan.report);
        }
        if !plan.create.is_empty() {
            self.require_user(actor, "mcp_server.created_by")?;
        }

        for (entry, part, server) in &plan.drop {
            self.bundle_parts.remove(&(entry.clone(), part.clone()));
            self.mcp_servers.remove(server);
            self.skill_bindings
                .retain(|row| row.target != BindingRef::McpServer(*server));
            self.bundle_switches
                .retain(|(_, at, of), _| !(at == entry && of.as_deref() == Some(part.as_str())));
        }
        for (key, revision) in &plan.insert_entries {
            self.bundle_entries.insert(key.clone(), *revision);
        }
        for (id, server) in &plan.update {
            let row = self
                .mcp_servers
                .get_mut(id)
                .expect("the plan rewrites a row it read under the same lock");
            row.name.clone_from(&server.name);
            row.description.clone_from(&server.description);
            row.command.clone_from(&server.command);
            row.args.clone_from(&server.args);
            row.env = server.literal_env();
            row.updated_at = stamp(row.updated_at, now);
        }
        for (entry, part, server) in &plan.create {
            let row = self.create_mcp_server(server.to_new(McpServerId::new(), actor), now)?;
            self.bundle_parts
                .insert((entry.clone(), part.clone()), row.id);
        }
        for (key, revision) in &plan.raise_revisions {
            self.bundle_entries.insert(key.clone(), *revision);
        }
        Ok(plan.report)
    }

    /// The switches of `projects`, in `(project, entry, part)` order, `None` first.
    fn bundle_switch_rows(&self, projects: &[ProjectId]) -> Vec<BundleSwitch> {
        self.bundle_switches
            .iter()
            .filter(|((project, _, _), _)| projects.contains(project))
            .map(|((project, entry, part), enabled)| BundleSwitch {
                project: *project,
                entry: entry.clone(),
                part: part.clone(),
                enabled: *enabled,
            })
            .collect()
    }

    /// Plan D8: `NotFound` for the project, then the entry; a part needs a link; then the
    /// upsert, or the delete for `None`.
    fn set_bundle_switch(
        &mut self,
        project: ProjectId,
        entry: &str,
        part: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<()> {
        if !self.projects.contains_key(&project) {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            });
        }
        if !self.bundle_entries.contains_key(entry) {
            return Err(StoreError::NotFound {
                entity: "bundle_entry",
                id: entry.to_owned(),
            });
        }
        if let Some(part) = part
            && !self
                .bundle_parts
                .contains_key(&(entry.to_owned(), part.to_owned()))
        {
            return Err(StoreError::Constraint(bundle_part_not_switchable(
                entry, part,
            )));
        }
        let key = (project, entry.to_owned(), part.map(str::to_owned));
        match enabled {
            Some(enabled) => {
                self.bundle_switches.insert(key, enabled);
            }
            None => {
                self.bundle_switches.remove(&key);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "demo"))]
mod tests {
    use crate::fixtures::{demo_data, ids};
    use crate::store::MemStore;

    /// A demo without a user row (a test that drops `users`) loads and is left unseeded: the seed
    /// has no author, and `from_demo` never panics for it.
    #[test]
    fn from_demo_without_a_user_seeds_nothing() {
        let mut data = demo_data();
        data.users.clear();
        let store = MemStore::from_demo(data);
        store.read(|state| {
            assert!(state.bundle_entries.is_empty(), "no entry is stored");
            assert!(state.bundle_parts.is_empty(), "no part is linked");
        });
        assert_eq!(
            store.seed_bundled_bundles().ok(),
            Some(None),
            "nothing to seed as"
        );
    }

    /// The demo seeds as its user, the earliest row, as `PgStore::bootstrap` seeds as this user.
    #[test]
    fn from_demo_seeds_as_the_demo_user() {
        let store = MemStore::from_demo(demo_data());
        store.read(|state| {
            assert!(!state.bundle_entries.is_empty(), "the entries are stored");
            assert!(
                state
                    .bundle_parts
                    .values()
                    .all(|server| state.mcp_servers[server].created_by == ids::USER),
                "every owned row is the demo user's"
            );
        });
    }
}
