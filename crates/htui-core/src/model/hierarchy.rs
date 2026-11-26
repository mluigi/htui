//! Workspaces, projects, repositories and their per-box paths (`docs/ANA-9.md` §5.3).

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::ids::{BoxId, ProjectId, RepoId, UserId, WorkspaceId};
use crate::model::integration::IntegrateMode;
use crate::model::kind::Isolation;
use crate::secret::SecretScope;

/// A row of `workspace` (§5.3): the scope the TUI is always inside (plan D10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    /// `workspace.id`.
    pub id: WorkspaceId,
    /// `workspace.slug`, unique.
    pub slug: String,
    /// `workspace.name`.
    pub name: String,
    /// `workspace.description`.
    pub description: String,
    /// `workspace.created_by`.
    pub created_by: UserId,
    /// `workspace.created_at`.
    pub created_at: DateTime<Utc>,
    /// `workspace.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// Arguments of [`crate::store::WriteStore::create_workspace`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewWorkspace {
    /// `workspace.id`, minted client-side as a UUIDv7.
    pub id: WorkspaceId,
    /// `workspace.slug`, unique across the database.
    pub slug: String,
    /// `workspace.name`.
    pub name: String,
    /// `workspace.description`.
    pub description: String,
    /// `workspace.created_by`.
    pub created_by: UserId,
}

/// Edit passed to [`crate::store::WriteStore::update_workspace`]; `None` leaves the column.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspacePatch {
    /// `workspace.slug`.
    pub slug: Option<String>,
    /// `workspace.name`.
    pub name: Option<String>,
    /// `workspace.description`.
    pub description: Option<String>,
}

/// A row of `project` (§5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// `project.id`.
    pub id: ProjectId,
    /// `project.slug`, unique.
    pub slug: String,
    /// `project.name`.
    pub name: String,
    /// `project.description`.
    pub description: String,
    /// `project.type`: the slug of the [`ProjectType`] the project was created as (MOD-146 D2).
    /// `software` for every project until MOD-148's picker chooses one.
    pub project_type: String,
    /// `project.owner_workspace_id` (MOD-147 D9): `Some` only on a workspace's scope row, whose
    /// `project_type` is `workspace` and whose slug is `@<workspace slug>` (`chk_project_scope_row`,
    /// `chk_project_scope_slug`). A scope row joins no workspace and is in no project list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_workspace_id: Option<WorkspaceId>,
    /// `project.secret_provider`, e.g. `infisical`.
    pub secret_provider: Option<String>,
    /// `project.secret_scope`: provider-specific project/environment reference.
    pub secret_scope: Option<String>,
    /// `project.settings` (`JSONB`): token budget, retention, cached transcript steps, ...
    pub settings: Value,
    /// `project.target_id` (MOD-130 M1, D3, D5): the project's execution target, `None` to
    /// inherit. On a workspace's scope row it is the workspace level. Its one writer is
    /// [`set_project_target`](crate::store::WriteStore::set_project_target) (P6).
    #[serde(default)]
    pub target_id: Option<crate::model::TargetId>,
    /// `project.created_by`.
    pub created_by: UserId,
    /// `project.created_at`.
    pub created_at: DateTime<Utc>,
    /// `project.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// A row of `project_type` (MOD-146 D2, ANA-35 §7.4): what a project is, which seeds it once at
/// creation. Editing or adding a type never re-seeds an existing project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectType {
    /// `project_type.slug`: the key `project.type` references.
    pub slug: String,
    /// `project_type.name`.
    pub name: String,
    /// `project_type.description`.
    pub description: String,
    /// `project_type.coding`: a software-like type; ANA-39 and MOD-128 read it.
    pub coding: bool,
    /// `project_type.builtin`: one of [`crate::seed::PROJECT_TYPES`].
    pub builtin: bool,
    /// `project_type.selectable`: offered for a new project; false for `workspace`.
    pub selectable: bool,
    /// `project_type.seed`: a user type's recipe; `None` for a built-in, whose recipe code holds.
    pub seed: Option<Value>,
    /// `project_type.seed_version`.
    pub seed_version: i32,
    /// `project_type.created_by`: `None` for a built-in.
    pub created_by: Option<UserId>,
    /// `project_type.created_at`.
    pub created_at: DateTime<Utc>,
    /// `project_type.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// Arguments of [`crate::store::WriteStore::create_project`].
///
/// No `settings` and no secret columns (plan D9): the project lands with `settings = {}` and the
/// key-level writer [`crate::store::WriteStore::set_setting`] fills it one key at a time, because a
/// whole-document write would erase MOD-4's and MOD-12's keys without a word (PRD risk table).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewProject {
    /// `project.id`, minted client-side as a UUIDv7.
    pub id: ProjectId,
    /// `project.slug`, unique across the database.
    pub slug: String,
    /// `project.name`.
    pub name: String,
    /// `project.description`.
    pub description: String,
    /// `project.created_by`.
    pub created_by: UserId,
}

/// Edit passed to [`crate::store::WriteStore::update_project`]; `None` leaves the column.
///
/// `settings` is deliberately absent, for the reason [`NewProject`] gives.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectPatch {
    /// `project.slug`.
    pub slug: Option<String>,
    /// `project.name`.
    pub name: Option<String>,
    /// `project.description`.
    pub description: Option<String>,
    /// `project.secret_provider` and `project.secret_scope`, written together (MOD-10 M4 D7):
    /// `None` keeps both, `Some(None)` clears both, `Some(Some(scope))` writes provider
    /// [`INFISICAL`](crate::secret::INFISICAL) and `scope.to_column()`. A provider without a scope
    /// cannot be stored through this field. On the wire an absent key is `None` and `null` is
    /// `Some(None)` (CLEAN-8 #2).
    #[serde(
        default,
        deserialize_with = "crate::model::kind::present_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret: Option<Option<SecretScope>>,
}

/// A row of `workspace_project` (§5.3): a project's membership and order inside a workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceProject {
    /// `workspace_project.workspace_id`.
    pub workspace_id: WorkspaceId,
    /// `workspace_project.project_id`.
    pub project_id: ProjectId,
    /// `workspace_project.position`.
    pub position: i32,
}

str_enum!(
    /// `repo.vcs` (MOD-145 P2): what a repository is. A folder has no remote, no branch and no
    /// commits; it integrates locally only (`chk_repo_git_fields`). Never changes once written: a
    /// kind change is archive and register again.
    #[derive(Default)]
    Vcs {
        /// A git repository: worktrees, commits, a branch.
        #[default]
        Git => "git",
        /// A plain folder: copied or worked in place, never committed.
        Folder => "folder",
    }
);

/// Why a repository kind cannot take a phase's isolation ([`Vcs::isolation_for`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcsRefusal {
    /// A folder under `shared_serialized`, which needs git ([`folder_needs_git`]).
    SharedSerializedNeedsGit,
}

impl Vcs {
    /// Whether this is [`Vcs::Git`]; also the serde skip of [`Repo::vcs`], so a git row keeps the
    /// JSON bytes it had before MOD-145.
    #[must_use]
    pub const fn is_git(&self) -> bool {
        matches!(self, Self::Git)
    }

    /// MOD-145 P2: the isolation a repository of this kind gets under a phase's `step`
    /// isolation. Git takes `step` as it is; a folder copies for `worktree` and `copy` (it has
    /// no worktrees) and works in place for `local`.
    ///
    /// # Errors
    /// [`VcsRefusal::SharedSerializedNeedsGit`] for a folder under `shared_serialized`.
    pub const fn isolation_for(self, step: Isolation) -> Result<Isolation, VcsRefusal> {
        match (self, step) {
            (Self::Git, step) => Ok(step),
            (Self::Folder, Isolation::Worktree | Isolation::Copy) => Ok(Isolation::Copy),
            (Self::Folder, Isolation::Local) => Ok(Isolation::Local),
            (Self::Folder, Isolation::SharedSerialized) => {
                Err(VcsRefusal::SharedSerializedNeedsGit)
            }
        }
    }
}

/// MOD-145 P2: the refusal of a folder under a `shared_serialized` phase.
#[must_use]
pub fn folder_needs_git(repo: &str, phase: &str) -> String {
    format!(
        "`{repo}` is a plain folder: `shared_serialized` needs git; set `{phase}` to `copy` or `local`"
    )
}

/// MOD-145 P19: the refusal of cloning a folder onto another box (MOD-108 calls it).
#[must_use]
pub fn folder_not_cloneable(repo: &str) -> String {
    format!("`{repo}` is a plain folder: it runs on the box that holds it and cannot be cloned")
}

/// MOD-145 P2: the `run_step_tree.base_ref` of a folder worked in place (P10: the column stays
/// `NOT NULL`, so a folder row carries a sentinel).
pub const FOLDER_LOCAL_BASE: &str = "folder:local";

/// The prefix every folder base-ref sentinel starts with.
const FOLDER_BASE_PREFIX: &str = "folder:";

/// MOD-145 P2: the `run_step_tree.base_ref` of a folder copy: the sha256 hex of its manifest.
#[must_use]
pub fn folder_copy_base(hex: &str) -> String {
    format!("{FOLDER_BASE_PREFIX}sha256:{hex}")
}

/// MOD-145 P2: whether `base` is a folder sentinel ([`FOLDER_LOCAL_BASE`], [`folder_copy_base`])
/// rather than a git commit.
#[must_use]
pub fn is_folder_base(base: &str) -> bool {
    base.starts_with(FOLDER_BASE_PREFIX)
}

/// A row of `repo` (§5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    /// `repo.id`.
    pub id: RepoId,
    /// `repo.project_id`.
    pub project_id: ProjectId,
    /// `repo.name`, unique among the project's live repos (`uq_repo_live_name`).
    pub name: String,
    /// `repo.vcs` (MOD-145 P3): absent from the JSON for git, so a git row keeps its bytes.
    #[serde(default, skip_serializing_if = "Vcs::is_git")]
    pub vcs: Vcs,
    /// `repo.remote_url`; always `None` on a folder.
    pub remote_url: Option<String>,
    /// `repo.default_branch`: `Some` on every git row, `None` on every folder
    /// (`chk_repo_git_fields`).
    pub default_branch: Option<String>,
    /// `repo.is_primary`: at most one primary repository per project.
    pub is_primary: bool,
    /// `repo.archived_at` (MOD-106): when the repo was archived; `None` is live. Absent from the
    /// JSON when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// MOD-133 D2: `repo.integrate`, how a finished run's work reaches the remote; `None` is the
    /// project's default ([`IntegrateMode::project_default`]). Absent from the JSON when `None`,
    /// so a repo row serialised before MOD-133 keeps its bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrate: Option<IntegrateMode>,
    /// `repo.created_at`.
    pub created_at: DateTime<Utc>,
    /// `repo.updated_at`.
    pub updated_at: DateTime<Utc>,
}

impl Repo {
    /// Whether the repo is live: not archived (MOD-106).
    #[must_use]
    pub const fn is_live(&self) -> bool {
        self.archived_at.is_none()
    }
}

/// Arguments of [`crate::store::WriteStore::create_repo`].
///
/// `is_primary: true` is honoured rather than refused: the store clears the project's current
/// primary in the same transaction, so `uq_repo_primary` (`0001_init.sql:185-200`) is never tripped
/// by a create (plan D10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewRepo {
    /// `repo.id`, minted client-side as a UUIDv7.
    pub id: RepoId,
    /// `repo.project_id`.
    pub project_id: ProjectId,
    /// `repo.name`, unique among the project's live repos.
    pub name: String,
    /// `repo.vcs` (MOD-145 P3); never changed afterwards.
    #[serde(default)]
    pub vcs: Vcs,
    /// `repo.remote_url`; `None` for a folder.
    pub remote_url: Option<String>,
    /// `repo.default_branch`: `Some` for git, `None` for a folder.
    pub default_branch: Option<String>,
    /// `repo.is_primary`.
    pub is_primary: bool,
}

/// Edit passed to [`crate::store::WriteStore::update_repo`]; `None` leaves the column.
///
/// `remote_url` is doubly wrapped as [`crate::model::ItemPatch::step_graph_id`] is: `None` leaves
/// the stored URL, `Some(None)` clears it, `Some(Some(url))` replaces it. A single `Option` could
/// not express "clear" at all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RepoPatch {
    /// `repo.name`.
    pub name: Option<String>,
    /// `repo.remote_url`; `Some(None)` clears it.
    pub remote_url: Option<Option<String>>,
    /// `repo.default_branch`.
    pub default_branch: Option<String>,
    /// `repo.is_primary`; `Some(true)` demotes the project's current primary in the same
    /// transaction, `Some(false)` only unsets this row.
    pub is_primary: Option<bool>,
    /// MOD-133 D2: `repo.integrate`, doubly wrapped as `remote_url` is: `Some(None)` clears it
    /// back to the project's default. On the wire an absent key is `None` and `null` is
    /// `Some(None)`, as [`ProjectPatch::secret`] reads.
    #[serde(
        default,
        deserialize_with = "crate::model::kind::present_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub integrate: Option<Option<IntegrateMode>>,
}

/// A row of `repo_box_path` (§5.3): where a repository lives on one box (`R-BOX-4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoBoxPath {
    /// `repo_box_path.repo_id`.
    pub repo_id: RepoId,
    /// `repo_box_path.box_id`.
    pub box_id: BoxId,
    /// `repo_box_path.local_path`.
    pub local_path: String,
    /// `repo_box_path.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// A row of `workspace_box_path` (§5.3): where a workspace is rooted on one box (`R-BOX-4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceBoxPath {
    /// `workspace_box_path.workspace_id`.
    pub workspace_id: WorkspaceId,
    /// `workspace_box_path.box_id`.
    pub box_id: BoxId,
    /// `workspace_box_path.folder_path` (MOD-147 D8): the workspace's folder on this box.
    pub folder_path: String,
    /// `workspace_box_path.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// The directory under the home directory that holds the default workspace folders (ANA-35 §7.5).
pub const WORKSPACES_DIR: &str = "workspaces";

/// MOD-147 D8: workspace `slug`'s folder on one box — `row.folder_path` when the box has a
/// `workspace_box_path` row, else `<home>/workspaces/<slug>`. Pure: no I/O, no canonicalisation;
/// the caller resolves `home` (htui reads `dirs::home_dir()`) and canonicalises the answer.
///
/// `None` when there is no row and `slug` is not exactly one plain name (MOD-147 M1 R1): slugs
/// are free text, and under `Path::join` an absolute slug (`/`, `/srv`) replaces the base, `..`
/// climbs out of it and a separator nests below it, so none of them may name a folder to walk.
#[must_use]
pub fn workspace_folder(
    slug: &str,
    row: Option<&WorkspaceBoxPath>,
    home: &Path,
) -> Option<PathBuf> {
    match row {
        Some(row) => Some(PathBuf::from(&row.folder_path)),
        None => one_name(slug).then(|| home.join(WORKSPACES_DIR).join(slug)),
    }
}

/// MOD-147 M1 R1: whether `slug` is exactly one plain name, so that `Path::join` nests it one
/// level below its base: not absolute, not `.` or `..`, no separator, not empty.
fn one_name(slug: &str) -> bool {
    let mut parts = Path::new(slug).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(name)), None) if name == slug
    )
}

/// MOD-116 M3 D2: the directory under a workspace folder that holds projects cloned or started there.
pub const PROJECTS_DIR: &str = "projects";

/// The longest slug [`slug_of`] suggests, in bytes.
const SLUG_MAX: usize = 40;

/// MOD-116 M3 D2: the slug a name suggests: ASCII letters lowercased and digits kept, every other
/// run one `-`, trimmed of `-`, at most 40 bytes; `""` when nothing is left.
#[must_use]
pub fn slug_of(name: &str) -> String {
    let mut slug = String::with_capacity(name.len().min(SLUG_MAX));
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // Every byte is ASCII, so any cut is on a char boundary.
    slug.truncate(SLUG_MAX);
    slug.trim_end_matches('-').to_owned()
}

/// MOD-116 M3 D2: `<workspace_folder>/projects/<slug>`; `None` when `slug` is not one plain name.
#[must_use]
pub fn project_folder(workspace_folder: &Path, slug: &str) -> Option<PathBuf> {
    one_name(slug).then(|| workspace_folder.join(PROJECTS_DIR).join(slug))
}

/// Join of `workspace_project` and `project`, ordered by position. Not a table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectRef {
    /// `project.id`.
    pub project_id: ProjectId,
    /// `project.slug`.
    pub slug: String,
    /// `project.name`.
    pub name: String,
    /// `workspace_project.position`.
    pub position: i32,
}

/// Switcher row: a workspace with its projects. `projects` is ordered by position and is what a
/// [`crate::model::Scope`] is built from (plan D10). Not a table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    /// `workspace.id`.
    pub workspace_id: WorkspaceId,
    /// `workspace.slug`.
    pub slug: String,
    /// `workspace.name`.
    pub name: String,
    /// The workspace's projects, ordered by `workspace_project.position`.
    pub projects: Vec<ProjectRef>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MOD-147 D8: with no `workspace_box_path` row a workspace's folder is
    /// `<home>/workspaces/<slug>`; a row's `folder_path` wins, verbatim.
    #[test]
    fn workspace_folder_defaults_under_home() {
        let home = Path::new("/home/someone");
        assert_eq!(
            workspace_folder("graphics", None, home),
            Some(PathBuf::from("/home/someone/workspaces/graphics"))
        );
        let row = WorkspaceBoxPath {
            workspace_id: WorkspaceId::new(),
            box_id: BoxId::new(),
            folder_path: "/srv/graphics".to_owned(),
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        assert_eq!(
            workspace_folder("graphics", Some(&row), home),
            Some(PathBuf::from("/srv/graphics"))
        );
    }

    /// MOD-147 M1 R1: a workspace slug is free text, but only one plain name becomes a default
    /// folder. An absolute slug would replace `<home>/workspaces` under `Path::join`, `..` would
    /// climb out of it and a separator would nest; each answers `None` (infer walks nothing). A
    /// row's `folder_path` still wins whatever the slug.
    #[test]
    fn workspace_folder_refuses_a_slug_that_is_not_one_name() {
        let home = Path::new("/home/someone");
        for slug in ["/", "/srv", "../x", "..", ".", "a/b", "a/", "./a", ""] {
            assert_eq!(workspace_folder(slug, None, home), None, "slug {slug:?}");
        }
        let row = WorkspaceBoxPath {
            workspace_id: WorkspaceId::new(),
            box_id: BoxId::new(),
            folder_path: "/srv/graphics".to_owned(),
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        assert_eq!(
            workspace_folder("../x", Some(&row), home),
            Some(PathBuf::from("/srv/graphics"))
        );
    }

    /// MOD-116 M3 D2: a name's slug keeps ASCII letters (lowercased) and digits; every other
    /// run of characters, a non-ASCII letter included, is one `-`; the ends are trimmed of `-`
    /// and the slug is cut to at most 40 bytes, still ending in a letter or digit.
    #[test]
    fn slug_of_keeps_letters_and_digits_and_joins_the_rest() {
        assert_eq!(slug_of("Mobile App 2"), "mobile-app-2");
        assert_eq!(slug_of("  --Ünïcode__x "), "n-code-x");
        assert_eq!(slug_of("!!!"), "");
        assert_eq!(slug_of(""), "");
        let long = "ab ".repeat(20);
        assert_eq!(long.len(), 60);
        let slug = slug_of(&long);
        assert!(slug.len() <= 40, "{slug:?} is {} bytes", slug.len());
        assert!(
            slug.ends_with(|c: char| c.is_ascii_alphanumeric()),
            "{slug:?} ends in a letter or digit"
        );
        assert_eq!(slug, format!("{}a", "ab-".repeat(13)));
        let cut = slug_of(&format!("{} tail", "x".repeat(39)));
        assert_eq!(cut, "x".repeat(39), "a cut that ends on a `-` drops it");
    }

    /// MOD-116 M3 D2: a project's folder is `<workspace folder>/projects/<slug>`, under the
    /// same one-plain-name rule as a workspace's default folder.
    #[test]
    fn project_folder_is_under_projects_and_refuses_a_path_slug() {
        assert_eq!(
            project_folder(Path::new("/w"), "api"),
            Some(PathBuf::from("/w/projects/api"))
        );
        for slug in ["../x", "a/b", "/", "", "..", ".", "/srv"] {
            assert_eq!(project_folder(Path::new("/w"), slug), None, "slug {slug:?}");
        }
    }

    /// CLEAN-8 #2: `ProjectPatch.secret`'s three states survive a JSON round trip, as
    /// `PhasePatch.persona`'s do. An absent key keeps the scope (`None`), `null` clears it
    /// (`Some(None)`) and a scope writes it (`Some(Some(scope))`); a plain `Option<Option<_>>`
    /// reads `null` back as `None` and loses the clear.
    #[test]
    fn project_patch_secret_round_trips_all_three_states() {
        let scope = SecretScope::new("p1", "dev", "/").expect("a valid scope");
        for (secret, json) in [
            (None, "{}"),
            (Some(None), r#"{"secret":null}"#),
            (
                Some(Some(scope)),
                r#"{"secret":{"project_id":"p1","environment":"dev","path":"/"}}"#,
            ),
        ] {
            let patch = ProjectPatch {
                secret: secret.clone(),
                ..ProjectPatch::default()
            };
            let text = serde_json::to_string(&patch).expect("a patch serialises");
            let back: ProjectPatch = serde_json::from_str(&text).expect("a patch deserialises");
            assert_eq!(back, patch, "`{text}` round-trips");
            let read: ProjectPatch = serde_json::from_str(json).expect("the literal deserialises");
            assert_eq!(read.secret, secret, "`{json}` reads as {secret:?}");
        }
    }

    /// MOD-133 D2: `RepoPatch.integrate`'s three states survive a JSON round trip, `null`
    /// meaning "clear it back to the project default", as `ProjectPatch.secret`'s do.
    #[test]
    fn repo_patch_integrate_round_trips_all_three_states() {
        for (integrate, json) in [
            (None, "{}"),
            (Some(None), r#"{"integrate":null}"#),
            (Some(Some(IntegrateMode::Push)), r#"{"integrate":"push"}"#),
        ] {
            let patch = RepoPatch {
                integrate,
                ..RepoPatch::default()
            };
            let text = serde_json::to_string(&patch).expect("a patch serialises");
            let back: RepoPatch = serde_json::from_str(&text).expect("a patch deserialises");
            assert_eq!(back, patch, "`{text}` round-trips");
            let read: RepoPatch = serde_json::from_str(json).expect("the literal deserialises");
            assert_eq!(read.integrate, integrate, "`{json}` reads as {integrate:?}");
        }
    }

    /// MOD-145 P3: a git repo serialises byte for byte as it did before `vcs`, `archived_at` and
    /// the optional `default_branch` (golden string).
    #[test]
    fn git_repo_json_keeps_its_bytes() {
        let repo = Repo {
            id: RepoId::default(),
            project_id: ProjectId::default(),
            name: "core".to_owned(),
            vcs: Vcs::Git,
            remote_url: Some("git@example.com:core.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: true,
            archived_at: None,
            integrate: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        let text = serde_json::to_string(&repo).expect("a repo serialises");
        assert_eq!(
            text,
            "{\"id\":\"00000000-0000-0000-0000-000000000000\",\"project_id\":\"00000000-0000-0000-0000-000000000000\",\"name\":\"core\",\"remote_url\":\"git@example.com:core.git\",\"default_branch\":\"main\",\"is_primary\":true,\"created_at\":\"1970-01-01T00:00:00Z\",\"updated_at\":\"1970-01-01T00:00:00Z\"}"
        );
        assert_eq!(
            serde_json::from_str::<Repo>(&text).expect("it decodes"),
            repo
        );
    }

    /// MOD-145 P3: a folder carries `"vcs":"folder"` and a null `default_branch`, and decodes back;
    /// an archived row carries its `archived_at` and is not live.
    #[test]
    fn folder_repo_json_names_its_kind() {
        let mut repo = Repo {
            id: RepoId::default(),
            project_id: ProjectId::default(),
            name: "notes".to_owned(),
            vcs: Vcs::Folder,
            remote_url: None,
            default_branch: None,
            is_primary: false,
            archived_at: None,
            integrate: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        assert!(repo.is_live());
        let text = serde_json::to_string(&repo).expect("a repo serialises");
        assert!(text.contains(r#""vcs":"folder""#), "{text}");
        assert!(text.contains(r#""default_branch":null"#), "{text}");
        assert!(!text.contains("archived_at"), "{text}");
        assert_eq!(
            serde_json::from_str::<Repo>(&text).expect("it decodes"),
            repo
        );
        repo.archived_at = Some(DateTime::<Utc>::UNIX_EPOCH);
        assert!(!repo.is_live());
        let text = serde_json::to_string(&repo).expect("a repo serialises");
        assert!(
            text.contains(r#""archived_at":"1970-01-01T00:00:00Z""#),
            "{text}"
        );
        assert_eq!(
            serde_json::from_str::<Repo>(&text).expect("it decodes"),
            repo
        );
    }

    /// MOD-145 P2: `Vcs`'s wire strings and default.
    #[test]
    fn vcs_wire_strings() {
        assert_eq!(Vcs::ALL, &[Vcs::Git, Vcs::Folder]);
        assert_eq!(Vcs::Git.as_str(), "git");
        assert_eq!(Vcs::Folder.as_str(), "folder");
        assert_eq!("folder".parse::<Vcs>(), Ok(Vcs::Folder));
        assert!("svn".parse::<Vcs>().is_err());
        assert_eq!(Vcs::default(), Vcs::Git);
        assert!(Vcs::Git.is_git());
        assert!(!Vcs::Folder.is_git());
        assert_eq!(
            serde_json::to_string(&Vcs::Folder).expect("serialises"),
            r#""folder""#
        );
    }

    /// MOD-145 P2: git takes the phase's isolation as it is; a folder copies for `worktree` and
    /// `copy`, works in place for `local` and refuses `shared_serialized`.
    #[test]
    fn vcs_isolation_for_each_row() {
        for step in Isolation::ALL.iter().copied() {
            assert_eq!(Vcs::Git.isolation_for(step), Ok(step), "git {step}");
        }
        assert_eq!(
            Vcs::Folder.isolation_for(Isolation::Worktree),
            Ok(Isolation::Copy)
        );
        assert_eq!(
            Vcs::Folder.isolation_for(Isolation::Copy),
            Ok(Isolation::Copy)
        );
        assert_eq!(
            Vcs::Folder.isolation_for(Isolation::Local),
            Ok(Isolation::Local)
        );
        assert_eq!(
            Vcs::Folder.isolation_for(Isolation::SharedSerialized),
            Err(VcsRefusal::SharedSerializedNeedsGit)
        );
    }

    /// MOD-145 P2: the folder base-ref sentinels, and the sentences beside `Vcs`.
    #[test]
    fn folder_bases_and_sentences() {
        assert!(is_folder_base(FOLDER_LOCAL_BASE));
        let copy = folder_copy_base("ab12");
        assert_eq!(copy, "folder:sha256:ab12");
        assert!(is_folder_base(&copy));
        assert!(!is_folder_base("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_folder_base(""));
        assert_eq!(
            folder_needs_git("notes", "implement"),
            "`notes` is a plain folder: `shared_serialized` needs git; set `implement` to `copy` or `local`"
        );
        assert_eq!(
            folder_not_cloneable("notes"),
            "`notes` is a plain folder: it runs on the box that holds it and cannot be cloned"
        );
    }

    /// MOD-133 D2: a repo on its project's default serialises without the key, so JSON written
    /// before MOD-133 keeps its bytes and still decodes.
    #[test]
    fn repo_without_integrate_keeps_its_json() {
        let mut repo = Repo {
            id: RepoId::default(),
            project_id: ProjectId::default(),
            name: "core".to_owned(),
            vcs: Vcs::Git,
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            archived_at: None,
            integrate: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        let text = serde_json::to_string(&repo).expect("a repo serialises");
        assert!(!text.contains("integrate"), "{text}");
        assert_eq!(
            serde_json::from_str::<Repo>(&text).expect("it decodes"),
            repo
        );
        repo.integrate = Some(IntegrateMode::PullRequest);
        let text = serde_json::to_string(&repo).expect("a repo serialises");
        assert!(text.contains(r#""integrate":"pull_request""#), "{text}");
        assert_eq!(
            serde_json::from_str::<Repo>(&text).expect("it decodes"),
            repo
        );
    }
}
