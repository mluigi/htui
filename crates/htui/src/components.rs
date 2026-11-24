//! A workspace's components (MOD-117 M2, plan D10-D12): the five requests the store loop serves
//! through the writer, and the files they become in the workspace's folder.
//!
//! - [`serve`] answers [`StoreRequest::WorkspaceComponents`] (the read),
//!   [`StoreRequest::ProposeComponentPorts`], [`StoreRequest::AddComponent`],
//!   [`StoreRequest::RemoveComponent`] and [`StoreRequest::SetComponentUse`]. Neither
//!   `component` nor `component_use` is mirrored (plan D5), so offline every request is
//!   `Unreachable(DATABASE_UNREACHABLE)` before any read or disk step. A store refusal is
//!   `Failed` carrying its sentence byte for byte (B-11).
//! - [`write_files`] (D11) writes `<folder>/.htui/docker-compose.yml` and one env file per member
//!   project without a secret binding that gets a variable, after every component write and on
//!   every read (boxes share one database, so a read heals a `.htui/` another box left stale).
//!   Equal bytes are not written again; a write goes through a temp file in `.htui/` and a
//!   rename. Only `docker-compose.yml` and `*.env` whose first line carries
//!   [`GENERATED_MARK`] are ever replaced or removed; any other file is left alone. A missing
//!   workspace folder is never made. All disk work runs under `spawn_blocking` (`R-NF-3`).
//! - D10: a port is "free" when no stored component or own instance holds it, anywhere, and,
//!   when the workspace's folder is on this box, when nothing on this box is bound to it (a bind
//!   on `0.0.0.0` or `127.0.0.1` is refused). The probe is advisory: the store re-checks the
//!   stored ports on every write.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Duration;

use htui_core::compose::{
    COMPOSE_FILE, GENERATED_MARK, HTUI_DIR, compose_file, env_file_names, env_file_text,
    pick_ports, project_env,
};
use htui_core::model::workspace_folder;
use htui_core::model::{
    BoxId, COMPONENT_SPEC_FORMAT, ComponentId, ComponentPort, ProjectId, ProjectUse, UseChoice,
    WorkspaceComponents, WorkspaceId,
};
use htui_core::store::{ComponentStore as _, Result, StoreError, WriteStore as _};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::hierarchy;
use crate::store_worker::{StoreReply, StoreRequest};

/// The five request names, in [`StoreRequest`] order (MOD-117 M2 D12). `StoreRequest::name`'s
/// arms spell the same five, and `store_worker`'s `name_arms_are_stable` pins them together.
pub const REQUEST_NAMES: [&str; 5] = [
    "workspace_components",
    "propose_component_ports",
    "add_component",
    "remove_component",
    "set_component_use",
];

/// A workspace's components as the components sub-tab holds them (D12, D13): the rows, this
/// box's folder for the workspace, and what the request did to its `.htui/` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentsRead {
    /// The components, their uses and the member projects.
    pub set: WorkspaceComponents,
    /// This box's folder for the workspace ([`hierarchy::workspace_root`]); `None` with no row
    /// and no home.
    pub folder: Option<PathBuf>,
    /// What the `.htui/` files became.
    pub files: FilesOutcome,
}

/// A component write applied (D12): the workspace's components re-read after it, with the
/// files outcome inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentsChange {
    /// The rows after the write, and the files.
    pub read: ComponentsRead,
    /// The new row of an add; `None` for a remove or a use.
    pub landed: Option<ComponentId>,
}

/// What [`write_files`] did to a workspace's `.htui/` (D11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesOutcome {
    /// The files are as the rows want them, apart from `kept_foreign`.
    Written {
        /// The files written, in write order (the compose file, then each project's).
        written: Vec<PathBuf>,
        /// The generated files no longer wanted, removed, by name.
        removed: Vec<PathBuf>,
        /// `docker-compose.yml` or `*.env` files htui did not write (no mark), left as they are
        /// where htui would have written or removed them, by name.
        kept_foreign: Vec<PathBuf>,
    },
    /// The workspace's folder is not on this box (`Some`), or it has none at all (`None`: no
    /// folder row and no home). Nothing is written and the folder is never made.
    NoFolder(Option<PathBuf>),
    /// This component's spec is from a newer htui: nothing is written.
    NewerHtui(String),
    /// Nothing more could be written: the sentence says why.
    Failed(String),
    /// A disk failure happened mid-way after earlier files had already been written or removed.
    Stopped {
        /// The files already written before the failure, in write order.
        written: Vec<PathBuf>,
        /// The generated files already removed before the failure.
        removed: Vec<PathBuf>,
        /// `docker-compose.yml` or `*.env` files htui did not write (no mark), left as they are
        /// before the failure, by name.
        kept_foreign: Vec<PathBuf>,
        /// Why the rest could not be written or removed.
        error: String,
    },
}

/// The `wrote`, `removed` and `left` clauses shared by [`FilesOutcome::Written`] and
/// [`FilesOutcome::Stopped`].
fn written_parts(
    written: &[PathBuf],
    removed: &[PathBuf],
    kept_foreign: &[PathBuf],
) -> Vec<String> {
    let mut parts = Vec::new();
    for (verb, paths) in [("wrote", written), ("removed", removed)] {
        if !paths.is_empty() {
            parts.push(format!("{verb} {HTUI_DIR}/{}", file_names(paths)));
        }
    }
    if !kept_foreign.is_empty() {
        let as_is = if kept_foreign.len() == 1 {
            "it is"
        } else {
            "they are"
        };
        parts.push(format!(
            "left {HTUI_DIR}/{} as {as_is}: not written by htui",
            file_names(kept_foreign)
        ));
    }
    parts
}

impl FilesOutcome {
    /// The status line (D13): "wrote .htui/docker-compose.yml, agy.env", "folder
    /// ~/workspaces/x is not on this box"; a path under `home` is written from `~`.
    #[must_use]
    pub fn told(&self, home: Option<&Path>) -> String {
        match self {
            Self::Written {
                written,
                removed,
                kept_foreign,
            } => {
                let parts = written_parts(written, removed, kept_foreign);
                if parts.is_empty() {
                    format!("{HTUI_DIR}/ is up to date")
                } else {
                    parts.join("; ")
                }
            }
            Self::Stopped {
                written,
                removed,
                kept_foreign,
                error,
            } => {
                let mut parts = written_parts(written, removed, kept_foreign);
                parts.push(format!("stopped at {error}"));
                parts.join("; ")
            }
            Self::NoFolder(Some(folder)) => {
                format!("folder {} is not on this box", shown(folder, home))
            }
            Self::NoFolder(None) => {
                "this workspace has no folder on this box: no .htui/ files written".to_owned()
            }
            Self::NewerHtui(name) => format!(
                "component `{name}` was added by a newer htui: {HTUI_DIR}/ files left as they are"
            ),
            Self::Failed(sentence) => format!("{HTUI_DIR}/ files not written: {sentence}"),
        }
    }

    /// Whether a file was written or removed: a read tells its outcome only then (D11, D13).
    #[must_use]
    pub fn changed(&self) -> bool {
        matches!(
            self,
            Self::Written { written, removed, .. } | Self::Stopped { written, removed, .. }
                if !written.is_empty() || !removed.is_empty()
        )
    }
}

/// The file names of `paths`, joined by `, `.
fn file_names(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| {
            path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `path` as a person reads it: from `~` when it lies under `home`.
fn shown(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Serves the five component requests (D12) with this user's home directory.
///
/// # Errors
/// [`StoreError::Unreachable`] offline (before any read or disk step), whatever the store
/// reports but a `Constraint` (which is `Ok(Failed)`), and [`StoreError::Backend`] for a request
/// that is not one of [`REQUEST_NAMES`].
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    serve_with_home(backend, request, dirs::home_dir().as_deref()).await
}

/// [`serve`] with the home directory a test chooses, so no test writes under the real
/// `~/workspaces`: a workspace with no folder row lives at `<home>/workspaces/<slug>`.
///
/// # Errors
/// As [`serve`].
pub async fn serve_with_home(
    backend: &Backend,
    request: &StoreRequest,
    home: Option<&Path>,
) -> Result<StoreReply> {
    serve_with(backend, request, home, &RealOps).await
}

/// Per-workspace lock shared across [`serve`] and [`write_files`] (W-M2) so a `NewProject` task
/// and the store loop's component requests never interleave read-set and `.htui/` rename for the
/// same workspace. Dead entries are pruned when a new workspace is locked.
fn workspace_lock(workspace: WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<WorkspaceId, Weak<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let mut map = LOCKS
        .get_or_init(|| StdMutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(lock) = map.get(&workspace).and_then(Weak::upgrade) {
        return lock;
    }
    map.retain(|_, weak| weak.strong_count() > 0);
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    map.insert(workspace, Arc::downgrade(&lock));
    lock
}

/// How long one workspace-folder metadata check or `.htui/` disk pass may wait before answering
/// `probed: false` or [`FilesOutcome::Failed`] (reuses [`crate::store_worker::LIST_TIMEOUT`]).
const DISK_TIMEOUT: Duration = crate::store_worker::LIST_TIMEOUT;

/// Hooks for store reads and disk calls so tests can inject post-write re-read failures (W-L1)
/// or hung mounts (W-M1).
trait Ops: Send + Sync {
    /// Reads the workspace's components, uses and member projects.
    fn workspace_components<'a>(
        &'a self,
        writer: &'a Writer,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<WorkspaceComponents>> + Send + 'a;

    /// Reads this box's folder for `workspace`.
    fn folder<'a>(
        &'a self,
        writer: &'a Writer,
        workspace: WorkspaceId,
        this_box: Option<BoxId>,
        home: Option<&'a Path>,
    ) -> impl Future<Output = Result<Option<PathBuf>>> + Send + 'a;

    /// Whether `folder` is an existing directory on this box.
    fn is_dir(&self, folder: PathBuf) -> impl Future<Output = bool> + Send;

    /// Writes and sweeps `.htui/` on disk.
    fn write_disk(
        &self,
        folder: PathBuf,
        wanted: Vec<(String, String)>,
        home: Option<PathBuf>,
    ) -> impl Future<Output = Result<FilesOutcome>> + Send;

    /// How a port on this box is probed (C-L1): a real `bind` unless a test says otherwise.
    fn probe(&self) -> PortProbe {
        PortProbe::real()
    }
}

/// Production [`Ops`]: reads from `writer`/`hierarchy` and runs disk steps via `tokio::fs` /
/// `spawn_blocking`.
struct RealOps;

impl Ops for RealOps {
    async fn workspace_components<'a>(
        &'a self,
        writer: &'a Writer,
        workspace: WorkspaceId,
    ) -> Result<WorkspaceComponents> {
        writer.workspace_components(workspace).await
    }

    async fn folder<'a>(
        &'a self,
        writer: &'a Writer,
        workspace: WorkspaceId,
        this_box: Option<BoxId>,
        home: Option<&'a Path>,
    ) -> Result<Option<PathBuf>> {
        Ok(hierarchy::snapshot(writer, workspace, this_box)
            .await?
            .and_then(|tree| hierarchy::workspace_root(&tree, home)))
    }

    async fn is_dir(&self, folder: PathBuf) -> bool {
        tokio::fs::metadata(folder)
            .await
            .is_ok_and(|meta| meta.is_dir())
    }

    async fn write_disk(
        &self,
        folder: PathBuf,
        wanted: Vec<(String, String)>,
        home: Option<PathBuf>,
    ) -> Result<FilesOutcome> {
        blocking(move || on_disk(&folder, &wanted, home.as_deref())).await
    }
}

/// [`serve_with_home`] parameterized by [`Ops`].
async fn serve_with(
    backend: &Backend,
    request: &StoreRequest,
    home: Option<&Path>,
    ops: &impl Ops,
) -> Result<StoreReply> {
    if !REQUEST_NAMES.contains(&request.name()) {
        return Err(StoreError::Backend(format!(
            "`{}` is not a components request",
            request.name()
        )));
    }
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
    let this_box = backend.box_info().await?.map(|info| info.box_id);
    let served = Served {
        backend,
        writer: &writer,
        this_box,
        home,
        ops,
    };
    let reply = match request {
        StoreRequest::WorkspaceComponents(workspace) => served
            .read(*workspace)
            .await
            .map(|read| StoreReply::WorkspaceComponents(Box::new(read))),
        StoreRequest::ProposeComponentPorts { workspace, wanted } => {
            served.propose(*workspace, wanted).await
        }
        StoreRequest::AddComponent { new } => served.add(request, new).await,
        StoreRequest::RemoveComponent { id } => served.remove(*id).await,
        StoreRequest::SetComponentUse {
            component,
            project,
            to,
        } => served.set_use(request, *component, *project, *to).await,
        other => Err(StoreError::Backend(format!(
            "`{}` is not a components request",
            other.name()
        ))),
    };
    match reply {
        Err(StoreError::Constraint(sentence)) => Ok(refused(request, sentence)),
        other => other,
    }
}

/// A refusal as the sub-tab and the wizard show it (B-11): `Failed` carrying the sentence itself.
fn refused(request: &StoreRequest, sentence: String) -> StoreReply {
    StoreReply::Failed {
        request: request.name(),
        message: sentence,
    }
}

/// One request's context: the backend, its writer, this box and the home.
struct Served<'a, O: Ops> {
    backend: &'a Backend,
    writer: &'a Writer,
    this_box: Option<BoxId>,
    home: Option<&'a Path>,
    ops: &'a O,
}

impl<O: Ops> Served<'_, O> {
    /// This box's folder for `workspace`; `None` with no row and no home, or for a workspace
    /// that does not exist.
    async fn folder(&self, workspace: WorkspaceId) -> Result<Option<PathBuf>> {
        self.ops
            .folder(self.writer, workspace, self.this_box, self.home)
            .await
    }

    /// `workspace`'s components read, then its files written (D11), serialized per workspace
    /// (W-M2).
    async fn read(&self, workspace: WorkspaceId) -> Result<ComponentsRead> {
        let _guard = workspace_lock(workspace).lock_owned().await;
        let set = self
            .ops
            .workspace_components(self.writer, workspace)
            .await?;
        let folder = self.folder(set.workspace_id).await?;
        Ok(self.pack(set, folder).await)
    }

    /// Writes `.htui/` from `set` and packs the [`ComponentsRead`].
    async fn pack(&self, set: WorkspaceComponents, folder: Option<PathBuf>) -> ComponentsRead {
        let files = write_set_with(&set, folder.as_deref(), self.home, self.ops).await;
        ComponentsRead { set, folder, files }
    }

    /// Re-reads `workspace`'s components and writes `.htui/` under the per-workspace lock (W-M2)
    /// so `NewProject` (`write_files`) and component writes cannot interleave read-set and rename.
    ///
    /// W-L1: the write already succeeded in the store, so any failing post-write re-read becomes
    /// `FilesOutcome::Failed` inside `ComponentsChanged` with `fallback` as the rows.
    async fn reread_and_change(
        &self,
        workspace: WorkspaceId,
        landed: Option<ComponentId>,
        fallback: WorkspaceComponents,
    ) -> StoreReply {
        let _guard = workspace_lock(workspace).lock_owned().await;
        let read = match self.ops.workspace_components(self.writer, workspace).await {
            Ok(set) => match self.folder(set.workspace_id).await {
                Ok(folder) => self.pack(set, folder).await,
                Err(err) => ComponentsRead {
                    set,
                    folder: None,
                    files: FilesOutcome::Failed(err.to_string()),
                },
            },
            Err(err) => ComponentsRead {
                set: fallback,
                folder: None,
                files: FilesOutcome::Failed(err.to_string()),
            },
        };
        StoreReply::ComponentsChanged(Box::new(ComponentsChange { read, landed }))
    }

    /// D10: `wanted` moved past every stored host port and, with the folder on this box, every
    /// port bound here.
    async fn propose(
        &self,
        workspace: WorkspaceId,
        wanted: &[ComponentPort],
    ) -> Result<StoreReply> {
        let probed = here(self.folder(workspace).await?, self.ops).await;
        Ok(match self.pick(wanted, probed).await? {
            Ok(ports) => StoreReply::ComponentPortsProposed { ports, probed },
            Err(sentence) => StoreReply::Failed {
                request: REQUEST_NAMES[1],
                message: sentence,
            },
        })
    }

    /// [`pick_ports`] over every stored host port, probing this box when `probed`.
    async fn pick(
        &self,
        wanted: &[ComponentPort],
        probed: bool,
    ) -> Result<std::result::Result<Vec<ComponentPort>, String>> {
        let taken: BTreeSet<u16> = self
            .writer
            .component_host_ports()
            .await?
            .into_iter()
            .map(|(port, _)| port)
            .collect();
        let wanted = wanted.to_vec();
        let probe = self.ops.probe();
        blocking(move || pick_ports(&wanted, &taken, |port| !probed || !probe.bound(port))).await
    }

    /// D12: the ports probed on this box (when the folder is here), the store's write, then the
    /// files.
    async fn add(
        &self,
        request: &StoreRequest,
        new: &htui_core::model::NewComponent,
    ) -> Result<StoreReply> {
        if here(self.folder(new.workspace_id).await?, self.ops).await {
            let hosts: Vec<u16> = new.ports.iter().map(|port| port.host).collect();
            let probe = self.ops.probe();
            if let Some(port) =
                blocking(move || hosts.into_iter().find(|host| probe.bound(*host))).await?
            {
                return Ok(refused(
                    request,
                    format!("port {port} is in use on this box"),
                ));
            }
        }
        let row = self.writer.add_component(new.clone()).await?;
        let fallback = WorkspaceComponents {
            workspace_id: row.workspace_id,
            workspace_slug: String::new(),
            projects: Vec::new(),
            components: vec![row.clone()],
            uses: Vec::new(),
        };
        Ok(self
            .reread_and_change(row.workspace_id, Some(row.id), fallback)
            .await)
    }

    /// D12: removes `id`, then re-reads and writes `.htui/` under the per-workspace lock.
    async fn remove(&self, id: ComponentId) -> Result<StoreReply> {
        let set = self.writer.remove_component(id).await?;
        Ok(self.reread_and_change(set.workspace_id, None, set).await)
    }

    /// D12: an own instance's ports are picked here (D10) from the component's; then the store's
    /// write, then the files.
    async fn set_use(
        &self,
        request: &StoreRequest,
        component: ComponentId,
        project: ProjectId,
        to: UseChoice,
    ) -> Result<StoreReply> {
        let use_ = match to {
            UseChoice::Workspace => ProjectUse::Workspace,
            UseChoice::Unused => ProjectUse::Unused,
            UseChoice::Own => match self.find(component, project).await? {
                // Unknown, or not of a workspace the project is in: the store says which, in its
                // own words, before it reads the ports.
                None => ProjectUse::Own(Vec::new()),
                Some((workspace, ports)) => {
                    let probed = here(self.folder(workspace).await?, self.ops).await;
                    match self.pick(&ports, probed).await? {
                        Ok(ports) => ProjectUse::Own(ports),
                        Err(sentence) => return Ok(refused(request, sentence)),
                    }
                }
            },
        };
        let set = self
            .writer
            .set_component_use(component, project, use_)
            .await?;
        Ok(self.reread_and_change(set.workspace_id, None, set).await)
    }

    /// `component`'s workspace and ports, looked for in the workspaces `project` is in.
    async fn find(
        &self,
        component: ComponentId,
        project: ProjectId,
    ) -> Result<Option<(WorkspaceId, Vec<ComponentPort>)>> {
        let workspaces = self.backend.workspaces().await?;
        for summary in workspaces.iter().filter(|summary| {
            summary
                .projects
                .iter()
                .any(|each| each.project_id == project)
        }) {
            let set = self
                .writer
                .workspace_components(summary.workspace_id)
                .await?;
            if let Some(row) = set.components.iter().find(|row| row.id == component) {
                return Ok(Some((summary.workspace_id, row.ports.clone())));
            }
        }
        Ok(None)
    }
}

/// Whether `folder` is a directory on this box (D10: only then do the components run here).
/// Bounded by [`DISK_TIMEOUT`] so a hung mount answers `false` (`probed: false`).
async fn here(folder: Option<PathBuf>, ops: &impl Ops) -> bool {
    let Some(folder) = folder else {
        return false;
    };
    tokio::time::timeout(DISK_TIMEOUT, ops.is_dir(folder))
        .await
        .unwrap_or(false)
}

/// `work` under `spawn_blocking` (`R-NF-3`); a panic or a cancel is a `Backend` error.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| StoreError::Backend(format!("the components' disk task failed: {err}")))
}

/// Probes `127.0.0.1:port` with `bind` alone (no `listen`: no firewall prompt on Windows, and a
/// bind on `0.0.0.0:port` still conflicts on loopback).
fn bind_probe(port: u16) -> io::Result<()> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    socket.bind(&addr.into())
}

/// D10: whether something on this box holds `port`: only `AddrInUse` counts as bound; another
/// error (such as `PermissionDenied` on a privileged port) means "could not check", never "in
/// use".
fn bound_with(port: u16, probe: impl FnOnce(u16) -> io::Result<()>) -> bool {
    matches!(probe(port), Err(err) if err.kind() == io::ErrorKind::AddrInUse)
}

/// How a port on this box is probed (D10, MOD-117 M3 C-L1): [`bind_probe`] in production, a fake
/// in tests, so a unit test never depends on what else holds a port on the box it runs on. Only
/// `AddrInUse` counts as bound ([`bound_with`]): a loopback `bind` (without `listen`) hits it for
/// binds on `0.0.0.0:port` or `127.0.0.1:port`.
#[derive(Clone)]
pub(crate) struct PortProbe(Arc<dyn Fn(u16) -> io::Result<()> + Send + Sync>);

impl PortProbe {
    /// A loopback `bind` per port.
    pub(crate) fn real() -> Self {
        Self(Arc::new(bind_probe))
    }

    /// A probe answering `probe` for each port, for tests.
    #[cfg(test)]
    pub(crate) fn fake(probe: impl Fn(u16) -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self(Arc::new(probe))
    }

    /// A fake under which exactly `held` are bound.
    #[cfg(test)]
    pub(crate) fn holding(held: impl IntoIterator<Item = u16>) -> Self {
        let held: BTreeSet<u16> = held.into_iter().collect();
        Self::fake(move |port| {
            if held.contains(&port) {
                Err(io::ErrorKind::AddrInUse.into())
            } else {
                Ok(())
            }
        })
    }

    /// Whether something on this box holds `port`. Blocking: call it under `spawn_blocking`.
    pub(crate) fn bound(&self, port: u16) -> bool {
        bound_with(port, |port| (self.0)(port))
    }
}

impl std::fmt::Debug for PortProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PortProbe")
    }
}

/// Writes `workspace`'s `.htui/` files from the rows as they are now (D11), in this box's folder
/// for it: the compose file, and one env file per member project without a secret binding that
/// gets a variable. Callers pass `backend.box_info()`'s id, as the overview does.
///
/// # Errors
/// [`StoreError::NotFound`] (`workspace`) for an unknown workspace, and whatever the store
/// reports. A disk failure is not an error: it is [`FilesOutcome::Failed`].
pub async fn write_files(
    writer: &Writer,
    workspace: WorkspaceId,
    this_box: Option<BoxId>,
    home: Option<&Path>,
) -> Result<FilesOutcome> {
    write_files_with(writer, workspace, this_box, home, &RealOps).await
}

/// [`write_files`] parameterized by [`Ops`], serialized per workspace (W-M2).
async fn write_files_with(
    writer: &Writer,
    workspace: WorkspaceId,
    this_box: Option<BoxId>,
    home: Option<&Path>,
    ops: &impl Ops,
) -> Result<FilesOutcome> {
    let _guard = workspace_lock(workspace).lock_owned().await;
    let set = ops.workspace_components(writer, workspace).await?;
    let folder = ops.folder(writer, workspace, this_box, home).await?;
    Ok(write_set_with(&set, folder.as_deref(), home, ops).await)
}

/// MOD-117 M3 (plan D10, D11): `set`'s `.htui/` files written in `folder`, under the
/// per-workspace files lock and nothing else: the lock is released before the caller runs a
/// compose verb, so M2's inline requests never wait on a docker call. The component host's
/// start and bring-up write through here.
pub(crate) async fn write_set_files(
    set: &WorkspaceComponents,
    folder: Option<&Path>,
    home: Option<&Path>,
) -> FilesOutcome {
    let _guard = workspace_lock(set.workspace_id).lock_owned().await;
    write_set_with(set, folder, home, &RealOps).await
}

/// MOD-117 M3: this box's folder for `workspace`, as [`hierarchy::workspace_root`] answers it
/// without reading the whole tree: this box's `workspace_box_path` row, else
/// `<home>/workspaces/<slug>`. `None` for a workspace that does not exist, or with no row and no
/// home.
///
/// # Errors
/// Whatever the store reports.
pub(crate) async fn folder_of(
    writer: &Writer,
    workspace: WorkspaceId,
    this_box: Option<BoxId>,
    home: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let Some(row) = writer.workspace(workspace).await? else {
        return Ok(None);
    };
    let path = match this_box {
        Some(this_box) => writer
            .workspace_box_paths(workspace)
            .await?
            .into_iter()
            .find(|path| path.box_id == this_box),
        None => None,
    };
    Ok(match (path.as_ref(), home) {
        (_, Some(home)) => workspace_folder(&row.slug, path.as_ref(), home),
        (Some(path), None) => Some(PathBuf::from(&path.folder_path)),
        (None, None) => None,
    })
}

/// D11 over rows already read: nothing is written for a component from a newer htui or a
/// compose file the rows cannot make; else the files are generated and written under
/// `spawn_blocking`.
#[cfg(test)]
async fn write_set(
    set: &WorkspaceComponents,
    folder: Option<&Path>,
    home: Option<&Path>,
) -> FilesOutcome {
    write_set_with(set, folder, home, &RealOps).await
}

/// [`write_set`] parameterized by [`Ops`], bounded by [`DISK_TIMEOUT`].
async fn write_set_with(
    set: &WorkspaceComponents,
    folder: Option<&Path>,
    home: Option<&Path>,
    ops: &impl Ops,
) -> FilesOutcome {
    write_set_within(set, folder, home, DISK_TIMEOUT, ops).await
}

/// [`write_set_with`] over a chosen timeout bound, so a test can bound a stuck blocking thread
/// without waiting [`DISK_TIMEOUT`] (W-M1).
async fn write_set_within(
    set: &WorkspaceComponents,
    folder: Option<&Path>,
    home: Option<&Path>,
    timeout: Duration,
    ops: &impl Ops,
) -> FilesOutcome {
    let Some(folder) = folder else {
        return FilesOutcome::NoFolder(None);
    };
    if let Some(newer) = set
        .components
        .iter()
        .find(|component| component.spec_format > COMPONENT_SPEC_FORMAT)
    {
        return FilesOutcome::NewerHtui(newer.name.clone());
    }
    let compose = match compose_file(set) {
        Ok(compose) => compose,
        Err(sentence) => return FilesOutcome::Failed(sentence),
    };
    let mut wanted: Vec<(String, String)> = compose
        .map(|text| (COMPOSE_FILE.to_owned(), text))
        .into_iter()
        .collect();
    let names = env_file_names(set);
    for project in set.projects.iter().filter(|project| !project.bound) {
        let env = project_env(set, project.id);
        if env.vars.is_empty() {
            continue;
        }
        if let Some(name) = names.get(&project.id) {
            wanted.push((name.clone(), env_file_text(&set.workspace_slug, &env)));
        }
    }
    let folder_buf = folder.to_path_buf();
    let home_buf = home.map(Path::to_path_buf);
    match tokio::time::timeout(timeout, ops.write_disk(folder_buf, wanted, home_buf)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(err)) => FilesOutcome::Failed(err.to_string()),
        Err(_) => FilesOutcome::Failed(format!("folder {} did not answer", shown(folder, home))),
    }
}

/// Whether `name` is one htui may write or remove in `.htui/` (D11).
fn generated_name(name: &str) -> bool {
    name == COMPOSE_FILE || name.ends_with(".env")
}

/// Whether the file at `path` starts with [`GENERATED_MARK`].
fn marked(path: &Path) -> io::Result<bool> {
    let mut head = Vec::with_capacity(GENERATED_MARK.len());
    std::fs::File::open(path)?
        .take(GENERATED_MARK.len() as u64)
        .read_to_end(&mut head)?;
    Ok(head == GENERATED_MARK.as_bytes())
}

/// D11's disk steps, blocking: `wanted` (name, bytes) written into `<folder>/.htui`, generated
/// files no longer wanted removed.
fn on_disk(folder: &Path, wanted: &[(String, String)], home: Option<&Path>) -> FilesOutcome {
    let stop = |what: &str,
                path: &Path,
                err: &io::Error,
                written: Vec<PathBuf>,
                removed: Vec<PathBuf>,
                mut kept_foreign: Vec<PathBuf>| {
        let error = format!("{what} {}: {err}", shown(path, home));
        if written.is_empty() && removed.is_empty() {
            FilesOutcome::Failed(error)
        } else {
            kept_foreign.sort();
            FilesOutcome::Stopped {
                written,
                removed,
                kept_foreign,
                error,
            }
        }
    };
    let failed = |what: &str, path: &Path, err: &io::Error| {
        stop(what, path, err, Vec::new(), Vec::new(), Vec::new())
    };
    match std::fs::metadata(folder) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return FilesOutcome::NoFolder(Some(folder.to_path_buf())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return FilesOutcome::NoFolder(Some(folder.to_path_buf()));
        }
        Err(err) => return failed("cannot read", folder, &err),
    }
    let dir = folder.join(HTUI_DIR);
    match std::fs::metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return FilesOutcome::Failed(format!("{} is not a directory", shown(&dir, home)));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if wanted.is_empty() {
                return FilesOutcome::Written {
                    written: Vec::new(),
                    removed: Vec::new(),
                    kept_foreign: Vec::new(),
                };
            }
            if let Err(err) = std::fs::create_dir(&dir) {
                return failed("cannot make", &dir, &err);
            }
        }
        Err(err) => return failed("cannot read", &dir, &err),
    }

    let mut written = Vec::new();
    let mut kept_foreign = Vec::new();
    for (name, text) in wanted {
        let path = dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) if bytes == text.as_bytes() => continue,
            Ok(bytes) if !bytes.starts_with(GENERATED_MARK.as_bytes()) => {
                kept_foreign.push(path);
                continue;
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return stop(
                    "cannot read",
                    &path,
                    &err,
                    written,
                    Vec::new(),
                    kept_foreign,
                );
            }
        }
        if let Err(err) = replace(&dir, &path, text) {
            return stop(
                "cannot write",
                &path,
                &err,
                written,
                Vec::new(),
                kept_foreign,
            );
        }
        written.push(path);
    }

    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) => return stop("cannot list", &dir, &err, written, Vec::new(), kept_foreign),
    };
    let mut stale = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => return stop("cannot list", &dir, &err, written, Vec::new(), kept_foreign),
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".tmp")
            || !generated_name(&name)
            || wanted.iter().any(|(each, _)| *each == name)
        {
            continue;
        }
        stale.push((name, entry.file_type().is_ok_and(|kind| kind.is_file())));
    }
    stale.sort();
    let mut removed = Vec::new();
    for (name, is_file) in stale {
        let path = dir.join(&name);
        if !is_file || !marked(&path).unwrap_or(false) {
            kept_foreign.push(path);
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return stop("cannot remove", &path, &err, written, removed, kept_foreign),
        }
    }
    kept_foreign.sort();
    FilesOutcome::Written {
        written,
        removed,
        kept_foreign,
    }
}

/// `text` into `path` through a temp file in `dir` (named `.tmp…`, which the sweep skips) and a
/// rename: a reader never sees half a file.
fn replace(dir: &Path, path: &Path, text: &str) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use htui_core::compose::{
        COMPOSE_FILE, HTUI_DIR, compose_file, default_ports, env_file_text, project_env,
        shift_ports,
    };
    use htui_core::fixtures::ids;
    use htui_core::model::{
        COMPONENT_SPEC_FORMAT, ComponentId, ComponentKind, ComponentPort, NewComponent, NewProject,
        NewWorkspace, ProjectId, ProjectUse, UseChoice, WorkspaceId,
    };
    use htui_core::secret::SecretScope;
    use htui_core::store::{
        ComponentKindStore as _, ComponentStore as _, MemStore, ReadStore as _, StoreError,
        WriteStore as _, component_name_taken,
    };
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

    use super::{
        ComponentsChange, ComponentsRead, DISK_TIMEOUT, FilesOutcome, Ops, PortProbe,
        REQUEST_NAMES, RealOps, blocking, bound_with, serve_with, serve_with_home,
        write_files_with, write_set, write_set_within,
    };
    use crate::store_worker::{self, StoreReply, StoreRequest};

    /// The demo store and a throwaway home holding `workspaces/platform`, Platform's folder on
    /// this box (it has no folder row, so the slug's default).
    struct Bench {
        backend: Backend,
        home: tempfile::TempDir,
    }

    impl Bench {
        fn new() -> Self {
            let home = tempfile::tempdir().expect("a throwaway home");
            std::fs::create_dir_all(home.path().join("workspaces").join("platform"))
                .expect("Platform's folder");
            Self {
                backend: Backend::memory(MemStore::demo()),
                home,
            }
        }

        fn folder(&self) -> PathBuf {
            self.home.path().join("workspaces").join("platform")
        }

        fn htui(&self) -> PathBuf {
            self.folder().join(HTUI_DIR)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.htui().join(name)
        }

        async fn serve(&self, request: StoreRequest) -> Result<StoreReply, StoreError> {
            serve_with_home(&self.backend, &request, Some(self.home.path())).await
        }

        async fn kind(&self, slug: &str) -> ComponentKind {
            self.backend
                .writer()
                .expect("a memory backend writes")
                .component_kinds()
                .await
                .expect("a memory read")
                .into_iter()
                .find(|kind| kind.slug == slug)
                .unwrap_or_else(|| panic!("`{slug}` is in the demo catalogue"))
        }

        /// `name`, a `slug` component of `workspace`, on its kind's ports moved past every port
        /// stored or bound here (the worker's own proposal).
        async fn new_in(&self, workspace: WorkspaceId, slug: &str, name: &str) -> NewComponent {
            let kind = self.kind(slug).await;
            let containers = vec![kind.spec.containers[0].key.clone()];
            // From a port the kernel just handed out, not the kind's: parallel cases (and
            // nextest's processes) each probe their own ports, so one case's probe bind never
            // reads as another's port in use.
            let wanted = shift_ports(&default_ports(&kind.spec, &containers), ephemeral())
                .expect("an ephemeral port leaves room");
            let ports = match self
                .serve(StoreRequest::ProposeComponentPorts { workspace, wanted })
                .await
            {
                Ok(StoreReply::ComponentPortsProposed { ports, .. }) => ports,
                other => panic!("the proposal answered {other:?}"),
            };
            NewComponent {
                id: ComponentId::new(),
                workspace_id: workspace,
                project_id: None,
                name: name.to_owned(),
                kind_id: kind.id,
                version: kind.spec.default_version.clone(),
                containers,
                services: Vec::new(),
                ports,
            }
        }

        async fn component(&self, slug: &str, name: &str) -> NewComponent {
            self.new_in(ids::WORKSPACE_PLATFORM, slug, name).await
        }

        async fn add(&self, new: NewComponent) -> ComponentsChange {
            changed(
                self.serve(StoreRequest::AddComponent { new: Box::new(new) })
                    .await,
            )
        }

        async fn read(&self) -> ComponentsRead {
            match self
                .serve(StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM))
                .await
            {
                Ok(StoreReply::WorkspaceComponents(read)) => *read,
                other => panic!("the read answered {other:?}"),
            }
        }

        async fn propose(&self, host: u16) -> (Vec<ComponentPort>, bool) {
            self.propose_over(host, &RealOps).await
        }

        /// [`Self::propose`] with this box's ports probed by `ops` (C-L1).
        async fn propose_over(&self, host: u16, ops: &impl Ops) -> (Vec<ComponentPort>, bool) {
            let wanted = vec![port(host)];
            match serve_with(
                &self.backend,
                &StoreRequest::ProposeComponentPorts {
                    workspace: ids::WORKSPACE_PLATFORM,
                    wanted,
                },
                Some(self.home.path()),
                ops,
            )
            .await
            {
                Ok(StoreReply::ComponentPortsProposed { ports, probed }) => (ports, probed),
                other => panic!("the proposal answered {other:?}"),
            }
        }
    }

    /// [`RealOps`] with a fake port probe (C-L1): the box's own ports never decide a case.
    struct Probed(PortProbe);

    impl Ops for Probed {
        async fn workspace_components<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
        ) -> Result<htui_core::model::WorkspaceComponents, StoreError> {
            RealOps.workspace_components(writer, workspace).await
        }

        async fn folder<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
            this_box: Option<htui_core::model::BoxId>,
            home: Option<&'a Path>,
        ) -> Result<Option<PathBuf>, StoreError> {
            RealOps.folder(writer, workspace, this_box, home).await
        }

        async fn is_dir(&self, folder: PathBuf) -> bool {
            RealOps.is_dir(folder).await
        }

        async fn write_disk(
            &self,
            folder: PathBuf,
            wanted: Vec<(String, String)>,
            home: Option<PathBuf>,
        ) -> Result<FilesOutcome, StoreError> {
            RealOps.write_disk(folder, wanted, home).await
        }

        fn probe(&self) -> PortProbe {
            self.0.clone()
        }
    }

    /// A port no case binds: the fake probes below say whether it is held.
    const HELD: u16 = 40_100;

    /// A port nothing on this box held a moment ago.
    fn ephemeral() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("the kernel hands out a port")
            .port()
    }

    fn port(host: u16) -> ComponentPort {
        ComponentPort {
            container: "main".to_owned(),
            port: "db".to_owned(),
            host,
        }
    }

    #[track_caller]
    fn changed(reply: Result<StoreReply, StoreError>) -> ComponentsChange {
        match reply {
            Ok(StoreReply::ComponentsChanged(change)) => *change,
            other => panic!("expected `ComponentsChanged`, not {other:?}"),
        }
    }

    #[track_caller]
    fn failed(reply: Result<StoreReply, StoreError>, name: &str) -> String {
        match reply {
            Ok(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert!(!message.contains("constraint violated"), "{message}");
                message
            }
            other => panic!("expected `Failed` for {name}, not {other:?}"),
        }
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("{} reads: {err}", path.display()))
    }

    #[track_caller]
    fn written(outcome: &FilesOutcome) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
        match outcome {
            FilesOutcome::Written {
                written,
                removed,
                kept_foreign,
            } => (written.clone(), removed.clone(), kept_foreign.clone()),
            other => panic!("expected the files written, not {other:?}"),
        }
    }

    #[test]
    fn the_names_are_the_five_requests() {
        assert_eq!(
            REQUEST_NAMES,
            [
                "workspace_components",
                "propose_component_ports",
                "add_component",
                "remove_component",
                "set_component_use",
            ]
        );
    }

    /// D11: the compose file and one env file per unbound member project, the bytes the
    /// generators give; the status line names them.
    #[tokio::test]
    async fn add_writes_the_compose_and_each_unbound_projects_env() {
        let bench = Bench::new();
        let new = bench.component("postgres", "db").await;
        let id = new.id;
        let change = bench.add(new).await;

        assert_eq!(change.landed, Some(id));
        let set = &change.read.set;
        assert_eq!(set.components.len(), 1);
        assert_eq!(change.read.folder, Some(bench.folder()));
        assert_eq!(
            text(&bench.file(COMPOSE_FILE)),
            compose_file(set).expect("no clash").expect("a component")
        );
        for (project, name) in [
            (ids::PROJECT_HTUI, "htui.env"),
            (ids::PROJECT_AGY, "agy.env"),
        ] {
            let env = project_env(set, project);
            assert!(!env.vars.is_empty(), "{env:?}");
            assert_eq!(
                text(&bench.file(name)),
                env_file_text(&set.workspace_slug, &env)
            );
        }
        let (files, removed, foreign) = written(&change.read.files);
        assert_eq!(
            files,
            [
                bench.file(COMPOSE_FILE),
                bench.file("htui.env"),
                bench.file("agy.env")
            ]
        );
        assert!(removed.is_empty() && foreign.is_empty());
        assert!(change.read.files.changed());
        assert_eq!(
            change.read.files.told(Some(bench.home.path())),
            "wrote .htui/docker-compose.yml, htui.env, agy.env"
        );
        let names: Vec<String> = std::fs::read_dir(bench.htui())
            .expect("`.htui` reads")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with(".tmp")),
            "no temp file is left: {names:?}"
        );
    }

    /// D11: a project with a secret binding gets its env through the secret layer, never a file;
    /// one it had before the binding is removed by the next read.
    #[tokio::test]
    async fn a_bound_project_gets_no_env_file() {
        let bench = Bench::new();
        bench.add(bench.component("postgres", "db").await).await;
        assert!(bench.file("agy.env").exists());

        let writer = bench.backend.writer().expect("a memory backend writes");
        let token = writer
            .project(ids::PROJECT_AGY)
            .await
            .expect("a memory read")
            .expect("the demo has agy")
            .updated_at;
        let reply = store_worker::serve(
            &bench.backend,
            &StoreRequest::SetProjectSecretScope {
                id: ids::PROJECT_AGY,
                expected: token,
                scope: Some(SecretScope::new("p-agy", "dev", "/app").expect("a valid scope")),
            },
        )
        .await;
        assert!(
            !matches!(reply, StoreReply::Failed { .. }),
            "the binding is written: {reply:?}"
        );

        let read = bench.read().await;
        assert!(
            read.set
                .projects
                .iter()
                .any(|p| p.id == ids::PROJECT_AGY && p.bound)
        );
        let (_, removed, _) = written(&read.files);
        assert_eq!(removed, [bench.file("agy.env")]);
        assert!(!bench.file("agy.env").exists());
        assert!(bench.file("htui.env").exists());
        assert_eq!(
            read.files.told(Some(bench.home.path())),
            "removed .htui/agy.env"
        );

        // A second component writes no env file for agy either.
        let change = bench.add(bench.component("redis", "cache").await).await;
        assert!(!bench.file("agy.env").exists());
        let (files, ..) = written(&change.read.files);
        assert!(!files.contains(&bench.file("agy.env")), "{files:?}");
    }

    /// D11: equal bytes are not written again: the file keeps its mtime and the read tells
    /// nothing.
    #[tokio::test]
    async fn an_unchanged_file_is_not_rewritten() {
        let bench = Bench::new();
        bench.add(bench.component("postgres", "db").await).await;
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let names = [COMPOSE_FILE, "htui.env", "agy.env"];
        let before: Vec<String> = names.iter().map(|name| text(&bench.file(name))).collect();
        for name in names {
            std::fs::File::options()
                .write(true)
                .open(bench.file(name))
                .expect("the file opens")
                .set_modified(old)
                .expect("the mtime is set");
        }

        let read = bench.read().await;

        assert_eq!(written(&read.files), (Vec::new(), Vec::new(), Vec::new()));
        assert!(!read.files.changed());
        for (name, bytes) in names.iter().zip(before) {
            let path = bench.file(name);
            assert_eq!(text(&path), bytes);
            assert_eq!(
                std::fs::metadata(&path)
                    .expect("the file stats")
                    .modified()
                    .expect("an mtime"),
                old,
                "{name}"
            );
        }
    }

    /// D11: with no component left, the generated files go; `.htui` itself stays.
    #[tokio::test]
    async fn removing_the_last_component_removes_the_generated_files() {
        let bench = Bench::new();
        let new = bench.component("postgres", "db").await;
        let id = new.id;
        bench.add(new).await;

        let change = changed(bench.serve(StoreRequest::RemoveComponent { id }).await);

        assert_eq!(change.landed, None);
        assert!(change.read.set.components.is_empty());
        let (files, mut removed, foreign) = written(&change.read.files);
        removed.sort();
        let mut expected = vec![
            bench.file(COMPOSE_FILE),
            bench.file("htui.env"),
            bench.file("agy.env"),
        ];
        expected.sort();
        assert_eq!(
            (files, removed, foreign),
            (Vec::new(), expected, Vec::new())
        );
        for name in [COMPOSE_FILE, "htui.env", "agy.env"] {
            assert!(!bench.file(name).exists(), "{name}");
        }
        assert!(bench.htui().is_dir());
    }

    /// D11: only `docker-compose.yml` and `*.env` carrying the mark are removed; a person's file
    /// of those names is told and kept (never overwritten); a marked file of another name and a
    /// temp file are never touched.
    #[tokio::test]
    async fn a_file_without_the_mark_is_never_removed() {
        let bench = Bench::new();
        std::fs::create_dir_all(bench.htui()).expect("`.htui`");
        let mine = "services: {}\n";
        std::fs::write(bench.file(COMPOSE_FILE), mine).expect("a person's compose file");
        std::fs::write(bench.file("notes.env"), "A=1\n").expect("a person's env file");
        std::fs::write(bench.file("notes.txt"), "# Generated by htui: no\n").expect("a note");
        std::fs::write(bench.file(".tmp1234.env"), "# Generated by htui: half\n").expect("a temp");
        std::fs::write(bench.file("old.env"), "# Generated by htui: old\nA=1\n").expect("old");

        let new = bench.component("postgres", "db").await;
        let id = new.id;
        let change = bench.add(new).await;
        let (files, removed, mut foreign) = written(&change.read.files);
        foreign.sort();
        assert_eq!(files, [bench.file("htui.env"), bench.file("agy.env")]);
        assert_eq!(removed, [bench.file("old.env")]);
        assert_eq!(foreign, [bench.file(COMPOSE_FILE), bench.file("notes.env")]);
        assert!(bench.file(".tmp1234.env").exists(), ".tmp1234.env is kept");
        assert_eq!(text(&bench.file(COMPOSE_FILE)), mine, "never overwritten");
        assert_eq!(
            change.read.files.told(Some(bench.home.path())),
            "wrote .htui/htui.env, agy.env; removed .htui/old.env; left \
             .htui/docker-compose.yml, notes.env as they are: not written by htui"
        );

        let change = changed(bench.serve(StoreRequest::RemoveComponent { id }).await);
        let (_, mut removed, mut foreign) = written(&change.read.files);
        removed.sort();
        foreign.sort();
        assert_eq!(removed, [bench.file("agy.env"), bench.file("htui.env")]);
        assert_eq!(foreign, [bench.file(COMPOSE_FILE), bench.file("notes.env")]);
        for name in [COMPOSE_FILE, "notes.env", "notes.txt", ".tmp1234.env"] {
            assert!(bench.file(name).exists(), "{name} is kept");
        }
        assert_eq!(text(&bench.file(COMPOSE_FILE)), mine);
    }

    /// D11: boxes share one database, so a read heals the files another box left stale.
    #[tokio::test]
    async fn a_read_rewrites_files_another_box_left_stale() {
        let bench = Bench::new();
        let change = bench.add(bench.component("postgres", "db").await).await;
        let compose = compose_file(&change.read.set)
            .expect("no clash")
            .expect("a component");
        std::fs::write(bench.file(COMPOSE_FILE), "# Generated by htui: stale\n").expect("stale");
        std::fs::remove_file(bench.file("htui.env")).expect("gone");

        let read = bench.read().await;

        assert!(read.files.changed());
        let (files, removed, _) = written(&read.files);
        assert_eq!(files, [bench.file(COMPOSE_FILE), bench.file("htui.env")]);
        assert!(removed.is_empty());
        assert_eq!(text(&bench.file(COMPOSE_FILE)), compose);
        assert!(bench.file("htui.env").exists());
    }

    /// D11: a component whose spec this build cannot read is never rendered: nothing is written.
    #[tokio::test]
    async fn a_component_from_a_newer_htui_writes_nothing() {
        let bench = Bench::new();
        let change = bench.add(bench.component("postgres", "db").await).await;
        let before = text(&bench.file(COMPOSE_FILE));
        std::fs::remove_file(bench.file("htui.env")).expect("gone");

        let mut set = change.read.set;
        set.components[0].spec_format = COMPONENT_SPEC_FORMAT + 1;
        set.components[0].version = "17".to_owned();
        let outcome = write_set(&set, Some(&bench.folder()), Some(bench.home.path())).await;

        assert_eq!(outcome, FilesOutcome::NewerHtui("db".to_owned()));
        assert!(!outcome.changed());
        assert_eq!(text(&bench.file(COMPOSE_FILE)), before);
        assert!(!bench.file("htui.env").exists());
        let told = outcome.told(Some(bench.home.path()));
        assert!(
            told.contains("`db`") && told.contains("newer htui"),
            "{told}"
        );
    }

    /// D11: a workspace folder that is not on this box is never made; the store write stands.
    #[tokio::test]
    async fn a_missing_folder_is_told_and_the_store_write_stands() {
        let bench = Bench::new();
        let new = bench.component("postgres", "db").await;
        std::fs::remove_dir(bench.folder()).expect("the folder goes");

        let change = bench.add(new).await;

        assert_eq!(
            change.read.files,
            FilesOutcome::NoFolder(Some(bench.folder()))
        );
        assert_eq!(change.read.set.components.len(), 1, "the write stands");
        assert!(!bench.folder().exists(), "never made");
        assert_eq!(
            change.read.files.told(Some(bench.home.path())),
            "folder ~/workspaces/platform is not on this box"
        );

        // Without a home there is no default folder at all.
        let outcome = write_set(&change.read.set, None, None).await;
        assert_eq!(outcome, FilesOutcome::NoFolder(None));
        assert!(!outcome.told(None).is_empty());
    }

    /// D11: `.htui` that is a file is told and left alone; the store write stands.
    #[tokio::test]
    async fn a_dotfile_htui_that_is_a_file_is_told() {
        let bench = Bench::new();
        std::fs::write(bench.htui(), "mine\n").expect("a file named .htui");

        let change = bench.add(bench.component("postgres", "db").await).await;

        let FilesOutcome::Failed(sentence) = &change.read.files else {
            panic!("expected a failure, got {:?}", change.read.files);
        };
        assert!(
            sentence.contains("~/workspaces/platform/.htui is not a directory"),
            "{sentence}"
        );
        assert_eq!(change.read.set.components.len(), 1, "the write stands");
        assert_eq!(text(&bench.htui()), "mine\n");
    }

    /// W-L2: a failure after earlier files already changed carries those partial changes and words
    /// the status line "stopped at …" instead of claiming nothing was written.
    #[tokio::test]
    async fn a_midway_disk_failure_carries_what_already_changed() {
        let bench = Bench::new();
        std::fs::create_dir_all(bench.file("htui.env")).expect("a directory where htui.env goes");

        let change = bench.add(bench.component("postgres", "db").await).await;

        assert!(bench.file(COMPOSE_FILE).is_file(), "compose was written");
        let FilesOutcome::Stopped {
            written,
            removed,
            kept_foreign,
            error,
        } = &change.read.files
        else {
            panic!(
                "expected a partial stop outcome, got {:?}",
                change.read.files
            );
        };
        assert_eq!(written, &[bench.file(COMPOSE_FILE)]);
        assert!(removed.is_empty());
        assert!(kept_foreign.is_empty());
        assert!(error.contains("cannot read"), "{error}");
        assert!(error.contains("htui.env"), "{error}");
        assert!(change.read.files.changed());
        let told = change.read.files.told(Some(bench.home.path()));
        assert!(
            told.starts_with("wrote .htui/docker-compose.yml; stopped at cannot read "),
            "{told}"
        );
        assert!(told.contains("htui.env"), "{told}");

        let partial_remove = FilesOutcome::Stopped {
            written: Vec::new(),
            removed: vec![PathBuf::from("/srv/.htui/old.env")],
            kept_foreign: vec![PathBuf::from("/srv/.htui/docker-compose.yml")],
            error: "cannot remove /srv/.htui/stale.env: permission denied".to_owned(),
        };
        assert!(partial_remove.changed());
        assert_eq!(
            partial_remove.told(None),
            "removed .htui/old.env; left .htui/docker-compose.yml as it is: not written by htui; \
             stopped at cannot remove /srv/.htui/stale.env: permission denied"
        );
    }

    /// D10, C-L1: a port the probe finds bound is skipped, over a fake probe.
    #[tokio::test]
    async fn propose_skips_a_port_bound_on_this_box() {
        let bench = Bench::new();
        let ops = Probed(PortProbe::holding([HELD, HELD + 1]));

        let (ports, probed) = bench.propose_over(HELD, &ops).await;

        assert!(probed);
        assert_eq!(ports.len(), 1);
        assert!(
            ports[0].host > HELD + 1,
            "{ports:?} moves past {HELD}, {}",
            HELD + 1
        );

        // Nothing held: the wanted port stands.
        let (ports, _) = bench
            .propose_over(HELD, &Probed(PortProbe::holding([])))
            .await;
        assert_eq!(ports, [port(HELD)]);
    }

    #[tokio::test]
    async fn a_wildcard_listener_counts_as_bound() {
        let bench = Bench::new();
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("a wildcard listener");
        let taken = listener.local_addr().expect("its address").port();
        assert!(PortProbe::real().bound(taken));

        let socket = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )
        .expect("a tcp socket");
        socket
            .bind(&std::net::SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())
            .expect("binds 0.0.0.0 without listening");
        let bound_only = socket
            .local_addr()
            .expect("its address")
            .as_socket_ipv4()
            .expect("ipv4")
            .port();
        assert!(PortProbe::real().bound(bound_only));

        let (ports, _) = bench.propose(taken).await;

        assert!(ports[0].host > taken, "{ports:?} moves past {taken}");
    }

    /// W-L3: only `AddrInUse` counts as bound; `PermissionDenied` (e.g. port 80) or another bind
    /// error is "could not check", never "in use".
    #[test]
    fn only_addr_in_use_counts_as_bound() {
        assert!(!bound_with(80, |_| Ok(())));
        assert!(bound_with(80, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "address in use",
            ))
        }));
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::AddrNotAvailable,
            std::io::ErrorKind::Other,
        ] {
            assert!(
                !bound_with(80, |_| Err(std::io::Error::new(kind, "not checked"))),
                "{kind:?} is not `in use`"
            );
        }
    }

    /// D10: without the folder on this box the components do not run here: only the stored
    /// ports count.
    #[tokio::test]
    async fn propose_ignores_local_binds_without_a_folder() {
        let bench = Bench::new();
        std::fs::remove_dir(bench.folder()).expect("the folder goes");

        let (ports, probed) = bench
            .propose_over(HELD, &Probed(PortProbe::holding([HELD])))
            .await;

        assert!(!probed);
        assert_eq!(ports, [port(HELD)]);
    }

    /// D10: a port stored in any workspace is taken, whichever box runs it.
    #[tokio::test]
    async fn propose_skips_ports_of_other_workspaces() {
        let bench = Bench::new();
        let new = bench
            .new_in(ids::WORKSPACE_GRAPHICS, "postgres", "db")
            .await;
        let stored = new.ports[0].host;
        bench.add(new).await;

        let (ports, _) = bench.propose(stored).await;

        assert!(ports[0].host > stored, "{ports:?} moves past {stored}");
    }

    /// D10: an own instance gets the component's ports moved past every stored one, and the
    /// project's env file follows it.
    #[tokio::test]
    async fn own_use_gets_free_ports_and_rewrites_the_env() {
        let bench = Bench::new();
        let new = bench.component("postgres", "db").await;
        let (id, first) = (new.id, new.ports[0].host);
        bench.add(new).await;

        let change = changed(
            bench
                .serve(StoreRequest::SetComponentUse {
                    component: id,
                    project: ids::PROJECT_AGY,
                    to: UseChoice::Own,
                })
                .await,
        );

        let set = &change.read.set;
        let ProjectUse::Own(ports) = set.use_of(id, ids::PROJECT_AGY) else {
            panic!("agy's use is own: {:?}", set.uses);
        };
        assert!(ports[0].host > first, "{ports:?} moves past {first}");
        let env = text(&bench.file("agy.env"));
        assert!(
            env.contains(&format!("127.0.0.1:{}/", ports[0].host)),
            "{env}"
        );
        assert!(text(&bench.file(COMPOSE_FILE)).contains("db-agy:"));
        let (files, ..) = written(&change.read.files);
        assert_eq!(files, [bench.file(COMPOSE_FILE), bench.file("agy.env")]);

        // Back to the workspace's instance: the env follows again.
        let change = changed(
            bench
                .serve(StoreRequest::SetComponentUse {
                    component: id,
                    project: ids::PROJECT_AGY,
                    to: UseChoice::Workspace,
                })
                .await,
        );
        assert_eq!(
            change.read.set.use_of(id, ids::PROJECT_AGY),
            ProjectUse::Workspace
        );
        assert!(text(&bench.file("agy.env")).contains(&format!("127.0.0.1:{first}/")));
    }

    /// D10: the add probes its ports on this box first, and refuses in a sentence.
    #[tokio::test]
    async fn adding_on_a_bound_port_is_refused_in_a_sentence() {
        let bench = Bench::new();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a local listener");
        let taken = listener.local_addr().expect("its address").port();
        let mut new = bench.component("postgres", "db").await;
        new.ports[0].host = taken;

        let message = failed(
            bench
                .serve(StoreRequest::AddComponent { new: Box::new(new) })
                .await,
            "add_component",
        );

        assert_eq!(message, format!("port {taken} is in use on this box"));
        assert!(bench.read().await.set.components.is_empty());
        assert!(!bench.file(COMPOSE_FILE).exists());
    }

    /// The store's refusal is the sentence, byte for byte (B-11).
    #[tokio::test]
    async fn a_constraint_answers_failed_with_its_sentence() {
        let bench = Bench::new();
        bench.add(bench.component("postgres", "db").await).await;
        let again = bench.component("redis", "db").await;

        let message = failed(
            bench
                .serve(StoreRequest::AddComponent {
                    new: Box::new(again),
                })
                .await,
            "add_component",
        );

        assert_eq!(message, component_name_taken("db"));
    }

    /// D5, D12: offline there is no writer; every request is refused before any read or disk
    /// step.
    #[tokio::test]
    async fn offline_every_request_is_unreachable_before_any_disk_step() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "components-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline { cache, since: None };
        let home = tempfile::tempdir().expect("a throwaway home");
        let folder = home.path().join("workspaces").join("platform");
        std::fs::create_dir_all(&folder).expect("Platform's folder");
        let id = ComponentId::new();
        let requests = [
            StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM),
            StoreRequest::ProposeComponentPorts {
                workspace: ids::WORKSPACE_PLATFORM,
                wanted: vec![port(5432)],
            },
            StoreRequest::AddComponent {
                new: Box::new(NewComponent {
                    id,
                    workspace_id: ids::WORKSPACE_PLATFORM,
                    project_id: None,
                    name: "db".to_owned(),
                    kind_id: htui_core::model::ComponentKindId::new(),
                    version: "18".to_owned(),
                    containers: vec!["main".to_owned()],
                    services: Vec::new(),
                    ports: vec![port(5432)],
                }),
            },
            StoreRequest::RemoveComponent { id },
            StoreRequest::SetComponentUse {
                component: id,
                project: ids::PROJECT_AGY,
                to: UseChoice::Own,
            },
        ];
        assert_eq!(
            requests.iter().map(StoreRequest::name).collect::<Vec<_>>(),
            REQUEST_NAMES
        );
        for request in &requests {
            match serve_with_home(&backend, request, Some(home.path())).await {
                Err(StoreError::Unreachable(message)) => {
                    assert_eq!(message, DATABASE_UNREACHABLE, "{}", request.name());
                }
                other => panic!("{} answered {other:?}", request.name()),
            }
        }
        assert!(!folder.join(HTUI_DIR).exists(), "no disk step");
    }

    /// Another request is refused by name.
    #[tokio::test]
    async fn another_request_is_refused_by_name() {
        let bench = Bench::new();
        match bench.serve(StoreRequest::ProjectTypes).await {
            Err(StoreError::Backend(message)) => assert!(message.contains("project_types")),
            other => panic!("answered {other:?}"),
        }
    }

    /// Test `Ops` that fails `workspace_components` and/or `folder` after `skip_folders` calls.
    struct FailingReread {
        fail_reread: bool,
        skip_folders: std::sync::atomic::AtomicUsize,
        fail_folder: bool,
    }

    impl FailingReread {
        fn on_reread() -> Self {
            Self {
                fail_reread: true,
                skip_folders: std::sync::atomic::AtomicUsize::new(0),
                fail_folder: false,
            }
        }

        fn on_folder_after(skip_folders: usize) -> Self {
            Self {
                fail_reread: false,
                skip_folders: std::sync::atomic::AtomicUsize::new(skip_folders),
                fail_folder: true,
            }
        }
    }

    impl Ops for FailingReread {
        async fn workspace_components<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
        ) -> Result<htui_core::model::WorkspaceComponents, StoreError> {
            if self.fail_reread {
                return Err(StoreError::Unreachable("blip".to_owned()));
            }
            RealOps.workspace_components(writer, workspace).await
        }

        async fn folder<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
            this_box: Option<htui_core::model::BoxId>,
            home: Option<&'a Path>,
        ) -> Result<Option<PathBuf>, StoreError> {
            if self.fail_folder {
                let left = self.skip_folders.load(std::sync::atomic::Ordering::SeqCst);
                if left == 0 {
                    return Err(StoreError::Unreachable("folder blip".to_owned()));
                }
                self.skip_folders
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
            RealOps.folder(writer, workspace, this_box, home).await
        }

        async fn is_dir(&self, folder: PathBuf) -> bool {
            RealOps.is_dir(folder).await
        }

        async fn write_disk(
            &self,
            folder: PathBuf,
            wanted: Vec<(String, String)>,
            home: Option<PathBuf>,
        ) -> Result<FilesOutcome, StoreError> {
            RealOps.write_disk(folder, wanted, home).await
        }
    }

    /// W-L1: after `add_component`, `remove_component` or `set_component_use` commits `Ok`, a
    /// failing post-write re-read answers `ComponentsChanged` with `landed` and
    /// `FilesOutcome::Failed` instead of failing the write.
    #[tokio::test]
    async fn a_failing_reread_after_a_committed_write_still_answers_changed() {
        let bench = Bench::new();
        let db = bench.component("postgres", "db").await;
        let db_id = db.id;

        // 1. AddComponent whose post-write `workspace_components` re-read fails.
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::AddComponent {
                new: Box::new(db.clone()),
            },
            Some(bench.home.path()),
            &FailingReread::on_reread(),
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.landed, Some(db_id));
        assert_eq!(change.read.folder, None);
        assert_eq!(
            change.read.files,
            FilesOutcome::Failed("store unreachable: blip".to_owned())
        );
        assert!(
            bench
                .read()
                .await
                .set
                .components
                .iter()
                .any(|row| row.id == db_id),
            "the add stood in the store"
        );

        // 2. AddComponent whose post-write `folder` re-read fails (first `folder` for `here()`
        //    succeeds, post-write `folder` fails).
        let cache = bench.component("redis", "cache").await;
        let cache_id = cache.id;
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::AddComponent {
                new: Box::new(cache),
            },
            Some(bench.home.path()),
            &FailingReread::on_folder_after(1),
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.landed, Some(cache_id));
        assert_eq!(change.read.set.components.len(), 2);
        assert_eq!(change.read.folder, None);
        assert_eq!(
            change.read.files,
            FilesOutcome::Failed("store unreachable: folder blip".to_owned())
        );

        // 3. SetComponentUse whose post-write `folder` re-read fails.
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::SetComponentUse {
                component: db_id,
                project: ids::PROJECT_AGY,
                to: UseChoice::Unused,
            },
            Some(bench.home.path()),
            &FailingReread::on_folder_after(0),
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.landed, None);
        assert_eq!(
            change.read.set.use_of(db_id, ids::PROJECT_AGY),
            ProjectUse::Unused
        );
        assert_eq!(
            change.read.files,
            FilesOutcome::Failed("store unreachable: folder blip".to_owned())
        );

        // 4. RemoveComponent whose post-write `folder` re-read fails.
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::RemoveComponent { id: cache_id },
            Some(bench.home.path()),
            &FailingReread::on_folder_after(0),
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.landed, None);
        assert_eq!(change.read.set.components.len(), 1);
        assert_eq!(
            change.read.files,
            FilesOutcome::Failed("store unreachable: folder blip".to_owned())
        );

        // 5. A plain read with a failing `folder` still propagates the store error.
        let read_reply = serve_with(
            &bench.backend,
            &StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM),
            Some(bench.home.path()),
            &FailingReread::on_folder_after(0),
        )
        .await;
        assert!(
            matches!(read_reply, Err(StoreError::Unreachable(_))),
            "{read_reply:?}"
        );
    }

    /// Fake [`Ops`] whose disk calls (`is_dir` and `write_disk`) never return.
    struct HungDisk;

    impl Ops for HungDisk {
        async fn workspace_components<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
        ) -> Result<htui_core::model::WorkspaceComponents, StoreError> {
            RealOps.workspace_components(writer, workspace).await
        }

        async fn folder<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
            this_box: Option<htui_core::model::BoxId>,
            home: Option<&'a Path>,
        ) -> Result<Option<PathBuf>, StoreError> {
            RealOps.folder(writer, workspace, this_box, home).await
        }

        async fn is_dir(&self, _folder: PathBuf) -> bool {
            std::future::pending().await
        }

        async fn write_disk(
            &self,
            _folder: PathBuf,
            _wanted: Vec<(String, String)>,
            _home: Option<PathBuf>,
        ) -> Result<FilesOutcome, StoreError> {
            std::future::pending().await
        }
    }

    /// W-M1: a hung `here()` metadata check times out at `DISK_TIMEOUT` and answers `probed: false`
    /// without stalling the store worker loop.
    #[tokio::test(start_paused = true)]
    async fn hung_folder_metadata_times_out_as_unprobed() {
        let bench = Bench::new();
        let backend = bench.backend.clone();
        let home = bench.home.path().to_path_buf();
        let request = StoreRequest::ProposeComponentPorts {
            workspace: ids::WORKSPACE_PLATFORM,
            wanted: vec![port(5432)],
        };
        let call =
            tokio::spawn(
                async move { serve_with(&backend, &request, Some(&home), &HungDisk).await },
            );

        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(DISK_TIMEOUT - Duration::from_secs(1)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(
            !call.is_finished(),
            "still waiting one second before DISK_TIMEOUT"
        );

        tokio::time::advance(Duration::from_secs(2)).await;
        let reply = call.await.expect("task joins").expect("proposal answers");
        let StoreReply::ComponentPortsProposed { ports, probed } = reply else {
            panic!("expected `ComponentPortsProposed`, got {reply:?}");
        };
        assert!(!probed);
        assert_eq!(ports, [port(5432)]);

        // `SetComponentUse(Own)` also probes `here()`, times out to `probed: false`, writes the
        // use in the store, and then times out on `write_disk`.
        let new = bench.component("postgres", "db").await;
        let id = new.id;
        bench.add(new).await;
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::SetComponentUse {
                component: id,
                project: ids::PROJECT_AGY,
                to: UseChoice::Own,
            },
            Some(bench.home.path()),
            &HungDisk,
        )
        .await;
        let change = changed(reply);
        assert!(matches!(
            change.read.set.use_of(id, ids::PROJECT_AGY),
            ProjectUse::Own(_)
        ));
        assert_eq!(
            change.read.files,
            FilesOutcome::Failed("folder ~/workspaces/platform did not answer".to_owned())
        );
    }

    /// W-M1: a hung `.htui/` disk pass times out at `DISK_TIMEOUT` and answers
    /// `FilesOutcome::Failed("folder ... did not answer")` while keeping store reads and writes
    /// inline.
    #[tokio::test(start_paused = true)]
    async fn hung_folder_disk_write_times_out_with_failed_outcome() {
        let bench = Bench::new();
        let expected_failed =
            FilesOutcome::Failed("folder ~/workspaces/platform did not answer".to_owned());

        let reply = serve_with(
            &bench.backend,
            &StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM),
            Some(bench.home.path()),
            &HungDisk,
        )
        .await
        .expect("read answers");
        let StoreReply::WorkspaceComponents(read) = reply else {
            panic!("expected `WorkspaceComponents`, got {reply:?}");
        };
        assert_eq!(read.files, expected_failed);
        assert_eq!(
            read.files.told(Some(bench.home.path())),
            ".htui/ files not written: folder ~/workspaces/platform did not answer"
        );

        let new = bench.component("postgres", "db").await;
        let id = new.id;
        let reply = serve_with(
            &bench.backend,
            &StoreRequest::AddComponent { new: Box::new(new) },
            Some(bench.home.path()),
            &HungDisk,
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.landed, Some(id));
        assert_eq!(change.read.files, expected_failed);
        assert_eq!(bench.read().await.set.components.len(), 1);

        let writer = bench.backend.writer().expect("memory writer");
        let outcome = write_files_with(
            &writer,
            ids::WORKSPACE_PLATFORM,
            None,
            Some(bench.home.path()),
            &HungDisk,
        )
        .await
        .expect("write_files_with answers");
        assert_eq!(outcome, expected_failed);

        let reply = serve_with(
            &bench.backend,
            &StoreRequest::RemoveComponent { id },
            Some(bench.home.path()),
            &HungDisk,
        )
        .await;
        let change = changed(reply);
        assert_eq!(change.read.files, expected_failed);
        assert!(bench.read().await.set.components.is_empty());
    }

    /// W-M1: a stuck `spawn_blocking` `.htui/` disk pass times out and answers
    /// `FilesOutcome::Failed("folder ... did not answer")` without waiting on the blocked thread
    /// (runs with real time because active `spawn_blocking` work inhibits Tokio's paused-time
    /// auto-advance).
    #[tokio::test]
    async fn hung_blocking_disk_write_times_out_with_failed_outcome() {
        struct HungBlocking(std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>);
        impl Ops for HungBlocking {
            async fn workspace_components<'a>(
                &'a self,
                writer: &'a htui_store::Writer,
                workspace: WorkspaceId,
            ) -> Result<htui_core::model::WorkspaceComponents, StoreError> {
                RealOps.workspace_components(writer, workspace).await
            }
            async fn folder<'a>(
                &'a self,
                writer: &'a htui_store::Writer,
                workspace: WorkspaceId,
                this_box: Option<htui_core::model::BoxId>,
                home: Option<&'a Path>,
            ) -> Result<Option<PathBuf>, StoreError> {
                RealOps.folder(writer, workspace, this_box, home).await
            }
            async fn is_dir(&self, folder: PathBuf) -> bool {
                RealOps.is_dir(folder).await
            }
            async fn write_disk(
                &self,
                _folder: PathBuf,
                _wanted: Vec<(String, String)>,
                _home: Option<PathBuf>,
            ) -> Result<FilesOutcome, StoreError> {
                let held = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .expect("called once");
                blocking(move || {
                    let _ = held.recv();
                    FilesOutcome::NoFolder(None)
                })
                .await
            }
        }

        let bench = Bench::new();
        let expected_failed =
            FilesOutcome::Failed("folder ~/workspaces/platform did not answer".to_owned());
        let (release, held) = std::sync::mpsc::channel::<()>();
        let set = bench.read().await.set;
        let outcome = write_set_within(
            &set,
            Some(&bench.folder()),
            Some(bench.home.path()),
            Duration::from_millis(50),
            &HungBlocking(std::sync::Mutex::new(Some(held))),
        )
        .await;
        let _ = release.send(());
        assert_eq!(outcome, expected_failed);
    }

    /// `Ops` that pauses inside `write_disk` (after reading `WorkspaceComponents`) until released,
    /// so a test can interleave concurrent requests between read-set and rename (W-M2).
    struct GateOnDisk {
        entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl GateOnDisk {
        fn new() -> (
            Self,
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            (
                Self {
                    entered: std::sync::Mutex::new(Some(entered_tx)),
                    release: tokio::sync::Mutex::new(Some(release_rx)),
                },
                entered_rx,
                release_tx,
            )
        }
    }

    impl Ops for GateOnDisk {
        async fn workspace_components<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
        ) -> Result<htui_core::model::WorkspaceComponents, StoreError> {
            RealOps.workspace_components(writer, workspace).await
        }

        async fn folder<'a>(
            &'a self,
            writer: &'a htui_store::Writer,
            workspace: WorkspaceId,
            this_box: Option<htui_core::model::BoxId>,
            home: Option<&'a Path>,
        ) -> Result<Option<PathBuf>, StoreError> {
            RealOps.folder(writer, workspace, this_box, home).await
        }

        async fn is_dir(&self, folder: PathBuf) -> bool {
            RealOps.is_dir(folder).await
        }

        async fn write_disk(
            &self,
            folder: PathBuf,
            wanted: Vec<(String, String)>,
            home: Option<PathBuf>,
        ) -> Result<FilesOutcome, StoreError> {
            if let Some(entered) = self
                .entered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = entered.send(());
            }
            let release = self.release.lock().await.take().expect("gate called once");
            let _ = release.await;
            RealOps.write_disk(folder, wanted, home).await
        }
    }

    async fn create_workspace_with_project(
        bench: &Bench,
        ws_slug: &str,
        project_slug: &str,
    ) -> (WorkspaceId, PathBuf) {
        let writer = bench.backend.writer().expect("memory writer");
        let user = bench.backend.this_user().await.expect("this user");
        let ws = writer
            .create_workspace(NewWorkspace {
                id: WorkspaceId::new(),
                slug: ws_slug.to_owned(),
                name: ws_slug.to_owned(),
                description: String::new(),
                created_by: user,
            })
            .await
            .expect("workspace created");
        crate::hierarchy::create_linked_project(
            &writer,
            ws.id,
            NewProject {
                id: ProjectId::new(),
                slug: project_slug.to_owned(),
                name: project_slug.to_owned(),
                description: String::new(),
                created_by: user,
            },
        )
        .await
        .expect("project linked");
        let folder = bench.home.path().join("workspaces").join(ws_slug);
        std::fs::create_dir_all(&folder).expect("workspace folder");
        (ws.id, folder)
    }

    /// W-M2: `write_files` (as `NewProject` calls it) and component requests serialize per
    /// workspace across read-set -> rename so a stale `set` cannot overwrite a newer component's
    /// `.htui/docker-compose.yml`, while a different workspace is never blocked.
    #[tokio::test]
    async fn write_files_and_component_writes_serialize_per_workspace() {
        let bench = Bench::new();
        let (ws_a, folder_a) = create_workspace_with_project(&bench, "race-a", "app-a").await;
        let (ws_b, folder_b) = create_workspace_with_project(&bench, "race-b", "app-b").await;
        let db = bench.new_in(ws_a, "postgres", "db").await;
        bench.add(db).await;

        let writer = bench.backend.writer().expect("memory writer");
        let user = bench.backend.this_user().await.expect("this user");
        crate::hierarchy::create_linked_project(
            &writer,
            ws_a,
            NewProject {
                id: ProjectId::new(),
                slug: "api-a".to_owned(),
                name: "API".to_owned(),
                description: String::new(),
                created_by: user,
            },
        )
        .await
        .expect("api linked");

        let (gate, entered, release) = GateOnDisk::new();
        let home_a = bench.home.path().to_path_buf();
        let writer_a = writer.clone();
        let task_write_files = tokio::spawn(async move {
            write_files_with(&writer_a, ws_a, None, Some(&home_a), &gate).await
        });

        entered
            .await
            .expect("write_files_with pauses before rename");

        let cache = bench.new_in(ws_a, "redis", "cache").await;
        let backend_a = bench.backend.clone();
        let home_add = bench.home.path().to_path_buf();
        let task_add = tokio::spawn(async move {
            serve_with(
                &backend_a,
                &StoreRequest::AddComponent {
                    new: Box::new(cache),
                },
                Some(&home_add),
                &RealOps,
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !task_add.is_finished(),
            "same-workspace component write must wait while write_files holds the workspace lock"
        );

        // A different workspace is never blocked while `ws_a` holds its lock.
        let other = bench.new_in(ws_b, "postgres", "db-b").await;
        let other_reply = tokio::time::timeout(
            Duration::from_secs(2),
            serve_with(
                &bench.backend,
                &StoreRequest::AddComponent {
                    new: Box::new(other),
                },
                Some(bench.home.path()),
                &RealOps,
            ),
        )
        .await
        .expect("different workspace completes without waiting");
        let _ = changed(other_reply);
        assert!(folder_b.join(HTUI_DIR).join(COMPOSE_FILE).is_file());

        release.send(()).expect("release write_files_with");
        let write_outcome = task_write_files
            .await
            .expect("write_files joins")
            .expect("write_files ok");
        assert!(matches!(write_outcome, FilesOutcome::Written { .. }));

        let change = changed(task_add.await.expect("add joins"));
        let expected_compose = compose_file(&change.read.set)
            .expect("no clash")
            .expect("compose present");
        let on_disk_compose = text(&folder_a.join(HTUI_DIR).join(COMPOSE_FILE));
        assert!(on_disk_compose.contains("db:"), "{on_disk_compose}");
        assert!(on_disk_compose.contains("cache:"), "{on_disk_compose}");
        assert_eq!(on_disk_compose, expected_compose);
        assert!(folder_a.join(HTUI_DIR).join("api-a.env").is_file());
    }

    /// W-M2: `RemoveComponent` re-reads `WorkspaceComponents` under the per-workspace lock before
    /// writing `.htui/`, so a project linked between `remove_component` committing and the lock
    /// being acquired is never missing from `.htui/`.
    #[tokio::test]
    async fn remove_component_rereads_under_workspace_lock_against_concurrent_project_link() {
        let bench = Bench::new();
        let (ws, folder) = create_workspace_with_project(&bench, "race-rm", "app").await;
        let db = bench.new_in(ws, "postgres", "db").await;
        let db_id = db.id;
        bench.add(db).await;
        let cache = bench.new_in(ws, "redis", "cache").await;
        bench.add(cache).await;

        let (gate, entered, release) = GateOnDisk::new();
        let backend_read = bench.backend.clone();
        let home_read = bench.home.path().to_path_buf();
        let task_read = tokio::spawn(async move {
            serve_with(
                &backend_read,
                &StoreRequest::WorkspaceComponents(ws),
                Some(&home_read),
                &gate,
            )
            .await
        });
        entered.await.expect("read pauses before write_disk");

        let backend_rm = bench.backend.clone();
        let home_rm = bench.home.path().to_path_buf();
        let task_rm = tokio::spawn(async move {
            serve_with(
                &backend_rm,
                &StoreRequest::RemoveComponent { id: db_id },
                Some(&home_rm),
                &RealOps,
            )
            .await
        });

        let writer = bench.backend.writer().expect("memory writer");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if writer
                .workspace_components(ws)
                .await
                .expect("read")
                .components
                .len()
                == 1
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "remove_component did not commit in time"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !task_rm.is_finished(),
            "remove_component waits for the workspace lock before writing .htui/"
        );

        let user = bench.backend.this_user().await.expect("this user");
        crate::hierarchy::create_linked_project(
            &writer,
            ws,
            NewProject {
                id: ProjectId::new(),
                slug: "api".to_owned(),
                name: "API".to_owned(),
                description: String::new(),
                created_by: user,
            },
        )
        .await
        .expect("api linked while remove waits for lock");

        release.send(()).expect("release read");
        task_read.await.expect("read joins").expect("read ok");
        let change = changed(task_rm.await.expect("remove joins"));
        assert!(
            change
                .read
                .set
                .projects
                .iter()
                .any(|project| project.slug == "api"),
            "re-read under the lock saw the concurrent project: {:?}",
            change.read.set.projects
        );
        assert!(folder.join(HTUI_DIR).join("api.env").is_file());
        let compose = text(&folder.join(HTUI_DIR).join(COMPOSE_FILE));
        assert!(compose.contains("cache:"), "{compose}");
        assert!(!compose.contains("db:"), "{compose}");
    }
}
