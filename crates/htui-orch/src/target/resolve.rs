//! MOD-44 M3 P46: the target cascade, shared by `enqueue_with` and the pre-enqueue tag filters.
//!
//! [`cascade`] is the cascade `Engine::enqueue` resolves for an unpicked start (MOD-130 M2 P11);
//! the engine calls it, so the filters and the enqueue never disagree. [`target_boxes`] answers,
//! per item, the box its work runs on (`runs_on` of the target the cascade names), and
//! [`ready_on_targets`] is the ready set the queue runner and the queue overlay judge: each item
//! on its own target box, not on this one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};

use htui_core::model::{
    BoxId, Item, ItemId, ItemSummary, Project, ProjectId, ResolvedTarget, Scope, TargetBinding,
    TargetId, TargetLevels, WorkspaceId, default_target_in, resolve_target, runs_on,
};
use htui_core::store::{Result as StoreResult, StoreError, WorkerHost, WorkerStore};
use serde_json::Value;

use crate::command::EngineError;
use crate::graph::GraphSource;

/// The four reads the cascade makes. Every [`WorkerStore`] is one; a test may count them.
pub trait TargetReads: Sync {
    /// [`WorkerStore::item`].
    fn item(&self, id: ItemId) -> impl Future<Output = StoreResult<Option<Item>>> + Send;
    /// [`WorkerStore::project`].
    fn project(&self, id: ProjectId) -> impl Future<Output = StoreResult<Option<Project>>> + Send;
    /// [`WorkerStore::scope_project`].
    fn scope_project(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = StoreResult<Option<ProjectId>>> + Send;
    /// [`WorkerStore::target_binding`].
    fn target_binding(
        &self,
        id: TargetId,
    ) -> impl Future<Output = StoreResult<Option<TargetBinding>>> + Send;
}

impl<S: WorkerStore + ?Sized> TargetReads for S {
    fn item(&self, id: ItemId) -> impl Future<Output = StoreResult<Option<Item>>> + Send {
        WorkerStore::item(self, id)
    }

    fn project(&self, id: ProjectId) -> impl Future<Output = StoreResult<Option<Project>>> + Send {
        WorkerStore::project(self, id)
    }

    fn scope_project(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = StoreResult<Option<ProjectId>>> + Send {
        WorkerStore::scope_project(self, workspace)
    }

    fn target_binding(
        &self,
        id: TargetId,
    ) -> impl Future<Output = StoreResult<Option<TargetBinding>>> + Send {
        WorkerStore::target_binding(self, id)
    }
}

/// The cascade `enqueue_with` resolves for an unpicked start of `item` (filed on `project`) from
/// `workspace` (MOD-130 M2 P11), `workflow` being the target of the graph it runs. An item filed
/// on a scope row answers its project row as the workspace level and has no project level (D5);
/// any other item's workspace level is the scope row of `workspace`, skipped when it is `None`
/// (D6). Settings is `app_setting.default_target` in `app` (P5).
///
/// # Errors
/// `NotFound` for a scope row gone since `scope_project` read it, the store's own, and
/// `default_target_in`'s for a malformed Settings value.
pub async fn cascade<S: TargetReads + ?Sized>(
    store: &S,
    app: &BTreeMap<String, Value>,
    item: &Item,
    project: &Project,
    workspace: Option<WorkspaceId>,
    workflow: Option<TargetId>,
) -> Result<ResolvedTarget, EngineError> {
    let (project_level, workspace_level) = if project.owner_workspace_id.is_some() {
        (None, project.target_id)
    } else {
        (project.target_id, workspace_level(store, workspace).await?)
    };
    Ok(resolve_target(&TargetLevels {
        item: item.target_id,
        workflow,
        project: project_level,
        workspace: workspace_level,
        settings: default_target_in(app)?,
    }))
}

/// The workspace level of a start from `workspace` of an item not filed on a scope row: the
/// scope row's `target_id`, `None` without a workspace or a scope row.
async fn workspace_level<S: TargetReads + ?Sized>(
    store: &S,
    workspace: Option<WorkspaceId>,
) -> Result<Option<TargetId>, EngineError> {
    let Some(workspace) = workspace else {
        return Ok(None);
    };
    let Some(row) = store.scope_project(workspace).await? else {
        return Ok(None);
    };
    let project = store
        .project(row)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: row.to_string(),
        })?;
    Ok(project.target_id)
}

/// Each item's box the work runs on (`runs_on` of the target [`cascade`] names), started from
/// `workspace` on `here`, reading each project, the workspace's scope row and each binding once.
/// Every item of `items` has an answer.
///
/// An item that needs no tag answers `here` from its row alone (M3 review R1 E-M2): the only
/// clause of `ready_items` that depends on the box is the capability filter, so every box judges
/// it alike, and its run's box is `enqueue_with`'s to resolve.
///
/// An item whose cascade fails to read (the item, its graph, its project or its target gone, a
/// failed read, a malformed Settings value) is answered as `here`, today's judgement, logged at
/// `debug`: `enqueue_with` refuses it properly later.
///
/// # Errors
/// None today: every failure is an item's, answered as `here`.
pub async fn target_boxes<S: TargetReads + ?Sized, G: GraphSource + ?Sized>(
    store: &S,
    graphs: &G,
    app: &BTreeMap<String, Value>,
    here: BoxId,
    workspace: Option<WorkspaceId>,
    items: &[ItemId],
) -> Result<BTreeMap<ItemId, BoxId>, EngineError> {
    Ok(place_all(store, graphs, app, here, workspace, items)
        .await
        .into_iter()
        .map(|(id, (on, _))| (id, on))
        .collect())
}

/// [`target_boxes`] with each item's row, when it read: a row whose cascade then failed is kept
/// beside its `here` (M3 review R1 E-L2), so [`ready_on_targets`] still orders it by its row.
async fn place_all<S: TargetReads + ?Sized, G: GraphSource + ?Sized>(
    store: &S,
    graphs: &G,
    app: &BTreeMap<String, Value>,
    here: BoxId,
    workspace: Option<WorkspaceId>,
    items: &[ItemId],
) -> BTreeMap<ItemId, (BoxId, Option<Item>)> {
    let reads = Reads {
        cached: Cached::new(store),
        app,
        here,
        workspace,
    };
    let mut placed = BTreeMap::new();
    for &id in items {
        if placed.contains_key(&id) {
            continue;
        }
        let answer = match read_item(store, id).await {
            Ok(item) => match reads.place(graphs, &item).await {
                Ok(on) => (on, Some(item)),
                Err(err) => {
                    tracing::debug!(item = %id, %err, "the item's target did not resolve; judged on this box");
                    (here, Some(item))
                }
            },
            Err(err) => {
                tracing::debug!(item = %id, %err, "the item did not read; judged on this box");
                (here, None)
            }
        };
        placed.insert(id, answer);
    }
    placed
}

/// Item `id`'s row, `NotFound` when no row has it.
async fn read_item<S: TargetReads + ?Sized>(store: &S, id: ItemId) -> Result<Item, EngineError> {
    Ok(store.item(id).await?.ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: id.to_string(),
    })?)
}

/// What [`place_all`] places each item with.
struct Reads<'a, S: ?Sized> {
    cached: Cached<'a, S>,
    app: &'a BTreeMap<String, Value>,
    here: BoxId,
    workspace: Option<WorkspaceId>,
}

impl<S: TargetReads + ?Sized> Reads<'_, S> {
    /// `item`'s box: `here` for an item that needs no tag (E-M2), else `runs_on` of the target
    /// [`cascade`] names, read through the per-call caches (M3 review R1 E-M1).
    async fn place<G: GraphSource + ?Sized>(
        &self,
        graphs: &G,
        item: &Item,
    ) -> Result<BoxId, EngineError> {
        if item.required_tags.is_empty() {
            return Ok(self.here);
        }
        // Boxed, as `graph::read_graph` boxes it: a backend's read may hold a transaction.
        let workflow = Box::pin(graphs.resolve_graph(item.id))
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "graph",
                id: item.id.to_string(),
            })?
            .graph
            .target_id;
        let project =
            self.cached
                .project(item.project_id)
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: item.project_id.to_string(),
                })?;
        let chosen = cascade(
            &self.cached,
            self.app,
            item,
            &project,
            self.workspace,
            workflow,
        )
        .await?;
        let binding = self
            .cached
            .target_binding(chosen.target)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "target",
                id: chosen.target.to_string(),
            })?;
        Ok(runs_on(&binding, self.here))
    }
}

/// [`TargetReads`] over `store` that reads each project, each workspace's scope row and each
/// binding once per [`place_all`] call (M3 review R1 E-M1): [`cascade`] reads through it, so the
/// filters build their `TargetLevels` where `enqueue_with` does. An item is read through.
struct Cached<'a, S: ?Sized> {
    store: &'a S,
    projects: Mutex<HashMap<ProjectId, Option<Project>>>,
    scope_rows: Mutex<HashMap<WorkspaceId, Option<ProjectId>>>,
    bindings: Mutex<HashMap<TargetId, Option<TargetBinding>>>,
}

impl<'a, S: ?Sized> Cached<'a, S> {
    fn new(store: &'a S) -> Self {
        Self {
            store,
            projects: Mutex::default(),
            scope_rows: Mutex::default(),
            bindings: Mutex::default(),
        }
    }
}

/// `cache`'s answer for `key`, else `read`'s, kept. The lock is never held across the read.
async fn cached<K, V, F>(
    cache: &Mutex<HashMap<K, V>>,
    key: K,
    read: impl FnOnce() -> F,
) -> StoreResult<V>
where
    K: Eq + Hash,
    V: Clone,
    F: Future<Output = StoreResult<V>>,
{
    let hit = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned();
    if let Some(value) = hit {
        return Ok(value);
    }
    let value = read().await?;
    cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, value.clone());
    Ok(value)
}

impl<S: TargetReads + ?Sized> TargetReads for Cached<'_, S> {
    fn item(&self, id: ItemId) -> impl Future<Output = StoreResult<Option<Item>>> + Send {
        self.store.item(id)
    }

    fn project(&self, id: ProjectId) -> impl Future<Output = StoreResult<Option<Project>>> + Send {
        cached(&self.projects, id, move || self.store.project(id))
    }

    fn scope_project(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = StoreResult<Option<ProjectId>>> + Send {
        cached(&self.scope_rows, workspace, move || {
            self.store.scope_project(workspace)
        })
    }

    fn target_binding(
        &self,
        id: TargetId,
    ) -> impl Future<Output = StoreResult<Option<TargetBinding>>> + Send {
        cached(&self.bindings, id, move || self.store.target_binding(id))
    }
}

/// What [`ready_on_targets`] answers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadyOnTargets {
    /// The entries that are ready, each on its own target box, in `ready_items`' order.
    pub ready: Vec<ItemSummary>,
    /// The box each entry is judged on: its target box for an entry that needs a tag, and `here`
    /// for one that needs none (its answer is the same on every box). Every entry has an answer.
    pub boxes: BTreeMap<ItemId, BoxId>,
}

/// The ready set the queue runner admits from and the queue overlay shows (P46): the entries
/// of `⋃_b { i ∈ ready_items(scope, b) | box(i) = b }` over the distinct target boxes `b` of
/// `entries` (each item with the workspace its start is made from), `ready_items` read once per
/// box. In `ready_items`' order (`priority DESC, created_at, id`). An entry that needs no tag is
/// on `here` ([`target_boxes`]), its cascade unread.
///
/// With no writer (offline), every entry is judged on `here`, as before P46.
///
/// # Errors
/// The `ready_items` reads' own.
pub async fn ready_on_targets<H: WorkerHost, G: GraphSource + ?Sized>(
    host: &H,
    graphs: &G,
    app: &BTreeMap<String, Value>,
    here: BoxId,
    scope: &Scope,
    entries: &[(ItemId, Option<WorkspaceId>)],
) -> StoreResult<ReadyOnTargets> {
    let mut placed: BTreeMap<ItemId, (BoxId, Option<Item>)> = BTreeMap::new();
    if let Some(writer) = host.writer() {
        let mut workspaces: Vec<Option<WorkspaceId>> = Vec::new();
        for (_, workspace) in entries {
            if !workspaces.contains(workspace) {
                workspaces.push(*workspace);
            }
        }
        for workspace in workspaces {
            let items: Vec<ItemId> = entries
                .iter()
                .filter(|(_, of)| *of == workspace)
                .map(|(item, _)| *item)
                .collect();
            placed.extend(place_all(&writer, graphs, app, here, workspace, &items).await);
        }
    }
    let box_of = |item: ItemId| placed.get(&item).map_or(here, |(on, _)| *on);
    let mut distinct: Vec<BoxId> = Vec::new();
    for (item, _) in entries {
        let on = box_of(*item);
        if !distinct.contains(&on) {
            distinct.push(on);
        }
    }
    // M3 review R1 E-L6: membership by set, not by a scan of `entries` per row.
    let queued: HashSet<ItemId> = entries.iter().map(|(item, _)| *item).collect();
    let mut ready: Vec<ItemSummary> = Vec::new();
    for &on in &distinct {
        ready.extend(
            host.ready_items(scope, on)
                .await?
                .into_iter()
                .filter(|row| queued.contains(&row.id) && box_of(row.id) == on),
        );
    }
    if distinct.len() > 1 {
        // Each box's list is in the store's order; their union is put back in it. A row whose
        // item did not read sorts after its priority's other rows (M3 review R1 E-L2).
        ready.sort_by_cached_key(|row| {
            let item = placed.get(&row.id).and_then(|(_, item)| item.as_ref());
            (
                core::cmp::Reverse(item.map_or(row.priority, |item| item.priority)),
                item.is_none(),
                item.map(|item| item.created_at),
                row.id,
            )
        });
    }
    let boxes = entries
        .iter()
        .map(|(item, _)| (*item, box_of(*item)))
        .collect();
    Ok(ReadyOnTargets { ready, boxes })
}
