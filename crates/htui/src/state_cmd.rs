//! `htui status`, `htui waiting`, and the document `--search-items --json` prints (MOD-92,
//! `R-TUI-11`, `R-ID-2`, `R-ID-6`, `R-STO-1`, `R-NF-2`). Read-only by construction: the session is
//! `PgStore::connect_read_only` (Postgres refuses writes), the cache is never opened, and `box.toml` is
//! read with `identity::load` under `config_root_path` (nothing is created). Every outcome is one
//! document on stdout under `--json` and an exit code: 0 answered, 3 the store (or the index) did not
//! answer, 2 refused, 1 failed. The schema is `docs/htui-cli.md`'s; [`SCHEMA_VERSION`] bumps only on a
//! breaking change.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use htui_core::model::{
    BoxId, DraftId, ItemId, KeyQualifier, ProjectId, ProjectRef, RunId, Scope, StatusRequestId,
    StepId, WaitingSubject, WorkspaceId, WorkspaceSummary, workspace_folder,
};
use htui_core::store::{DraftStore, ReadStore as _, StoreError, WriteStore as _};
use htui_store::pg::CONNECT_TIMEOUT;
use htui_store::vector::{Hit, HitAbout};
use htui_store::{HeadlessError, Identity, PgStore, identity, secret};
use htui_worker::{WaitingReason, WaitingRow, WaitingView};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::{cli, concepts};

/// The schema version every document carries (MOD-92 D4).
pub const SCHEMA_VERSION: u32 = 1;

/// Which read-only verb runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// `htui status`.
    Status,
    /// `htui waiting`.
    Waiting,
}

impl Verb {
    /// The document kind this verb answers with.
    const fn kind(self) -> Kind {
        match self {
            Self::Status => Kind::Status,
            Self::Waiting => Kind::Waiting,
        }
    }
}

/// How a state verb ends; `main` maps it to the exit code and prints it on stderr.
#[derive(Debug)]
pub enum StateExit {
    /// Exit 3: Postgres (or, for a search, Qdrant) did not answer. Never a crash report.
    Offline(String),
    /// Exit 2: refused before any answer (no DSN, keyring, schema, scope, embedder mismatch).
    /// Never a crash report.
    Refused(String),
    /// Exit 1: a read failed after the connect with something other than `Unreachable`, the model
    /// could not load, or stdout failed (not a closed pipe). Reported to Sentry.
    Failed(String),
}

impl StateExit {
    /// 3 offline, 2 refused, 1 failed.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Self::Offline(_) => 3,
            Self::Refused(_) => 2,
            Self::Failed(_) => 1,
        }
    }
}

impl core::fmt::Display for StateExit {
    /// The sentence, and nothing else.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Offline(sentence) | Self::Refused(sentence) | Self::Failed(sentence) => {
                f.write_str(sentence)
            }
        }
    }
}

impl std::error::Error for StateExit {}

/// What [`answer`] needs that [`run`] reads from the keyring, `box.toml` and the clock: the test
/// seam.
#[derive(Clone)]
pub struct Context<'a> {
    /// The Postgres DSN.
    pub dsn: &'a str,
    /// `box.toml`'s identity; `None` when there is none (then `"box": null`, and `--cwd` is
    /// refused).
    pub identity: Option<&'a Identity>,
    /// The instant ages are measured against (D-D).
    pub now: DateTime<Utc>,
    /// How long the connect may take.
    pub connect_timeout: Duration,
}

impl core::fmt::Debug for Context<'_> {
    /// Everything but the DSN, which may carry a password.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Context")
            .field("dsn", &"<redacted>")
            .field("identity", &self.identity)
            .field("now", &self.now)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

/// `htui status` / `htui waiting`: keyring DSN (`secret::get_dsn`), `identity::load` over
/// `identity::config_root_path()`, `Utc::now()`, `pg::CONNECT_TIMEOUT`; then [`answer`], then
/// [`emit`] to a locked stdout. A missing DSN or an unreadable keyring or `box.toml` is answered as
/// a refusal document without connecting.
///
/// # Errors
/// [`StateExit`]; its code is the exit status.
pub async fn run(verb: Verb, args: cli::StateArgs) -> Result<(), StateExit> {
    let now = Utc::now();
    let answer = match read_dsn().and_then(|dsn| Ok((dsn, read_identity()?))) {
        Err(failure) => Answer {
            kind: verb.kind(),
            outcome: Outcome::Failed(failure),
        },
        Ok((dsn, identity)) => {
            let ctx = Context {
                dsn: &dsn,
                identity: identity.as_ref(),
                now,
                connect_timeout: CONNECT_TIMEOUT,
            };
            answer(verb, &args, &ctx).await
        }
    };
    emit(&mut std::io::stdout().lock(), &answer, args.json)
}

/// The keyring's DSN, or the refusal a verb answers without one (`R-STO-1`: never argv or env).
pub(crate) fn read_dsn() -> Result<Zeroizing<String>, Failure> {
    match secret::get_dsn() {
        Ok(Some(dsn)) => Ok(Zeroizing::new(dsn)),
        Ok(None) => Err(Failure::refused(ErrorCode::NoDsn, concepts::NO_DSN)),
        Err(err) => Err(Failure::refused(
            ErrorCode::KeyringUnreadable,
            err.to_string(),
        )),
    }
}

/// `box.toml` read and never written (A-4): `None` when there is none, or when this platform has no
/// config directory at all.
pub(crate) fn read_identity() -> Result<Option<Identity>, Failure> {
    let Ok(root) = identity::config_root_path() else {
        return Ok(None);
    };
    identity::load(&root).map_err(|err| Failure::refused(ErrorCode::BoxIdentity, err.to_string()))
}

/// The answer to `verb` over `ctx`. Never fails: a failure is an [`Answer`] too. The pool is closed
/// before it returns, whatever the reads answered (review R1 L9).
pub async fn answer(verb: Verb, args: &cli::StateArgs, ctx: &Context<'_>) -> Answer {
    let outcome = match PgStore::connect_read_only(
        ctx.dsn,
        ctx.identity.map(|identity| identity.box_id),
        ctx.connect_timeout,
    )
    .await
    {
        Err(err) => Outcome::Failed(Failure::from_connect(err)),
        Ok(pg) => {
            let outcome = answer_online(&pg, verb, args, ctx)
                .await
                .unwrap_or_else(Outcome::Failed);
            pg.close().await;
            outcome
        }
    };
    Answer {
        kind: verb.kind(),
        outcome,
    }
}

/// [`answer`]'s reads, `serve_waiting`'s (`store_worker.rs`) on a read-only session.
async fn answer_online(
    pg: &PgStore,
    verb: Verb,
    args: &cli::StateArgs,
    ctx: &Context<'_>,
) -> Result<Outcome, Failure> {
    let read = |err: StoreError| Failure::from_read(&err);
    let workspaces = pg.workspaces().await.map_err(read)?;
    let target = state_target(pg, &workspaces, args, ctx.identity).await?;
    // MOD-147 D10, V5: the whole first workspace also reads its own items (its scope row, listed
    // first); a `--project`/`--cwd` target reads that one project. The keys print by D11.
    let (scope, keys) =
        crate::store_worker::waiting_reads(pg, &target.scope, target.whole_workspace)
            .await
            .map_err(read)?;
    let active = pg.active_runs(&scope).await.map_err(read)?;
    let mut candidates = pg.waiting_candidates(&scope).await.map_err(read)?;
    // MOD-132 M3 P5: the `collect` rows' facts, read on the same read-only session.
    htui_worker::collect_facts(pg, &mut candidates)
        .await
        .map_err(read)?;
    let permissions =
        crate::store_worker::permissions_or_unknown(pg.open_permissions(&scope).await)
            .map_err(read)?;
    // MOD-112 M5 D11 and MOD-118 M4 D11: the pending item and requirement drafts, softened as the
    // permissions are.
    let mut drafts =
        crate::store_worker::drafts_or_none(DraftStore::pending_drafts(pg, &scope).await)
            .map_err(read)?;
    drafts.extend(
        crate::store_worker::drafts_or_none(
            DraftStore::pending_requirement_drafts(pg, &scope).await,
        )
        .map_err(read)?,
    );
    let status_requests =
        crate::store_worker::drafts_or_none(DraftStore::pending_status_requests(pg, &scope).await)
            .map_err(read)?;
    let view = htui_worker::waiting(
        &scope,
        active,
        &candidates,
        permissions.as_deref(),
        &drafts,
        &status_requests,
        &keys,
    );
    Ok(match verb {
        Verb::Status => {
            let this_box = match ctx.identity {
                None => None,
                Some(identity) => Some(match pg.box_info().await.map_err(read)? {
                    Some(info) => BoxDoc {
                        id: identity.box_id,
                        hostname: info.hostname,
                        registered: true,
                    },
                    None => BoxDoc {
                        id: identity.box_id,
                        hostname: identity.hostname.clone(),
                        registered: false,
                    },
                }),
            };
            Outcome::Status(status_body(&target, &view, this_box))
        }
        Verb::Waiting => Outcome::Waiting(waiting_body(&target, &view, ctx.now, &keys)),
    })
}

/// The scope `status` / `waiting` read: `--project`, `--cwd`, or the first workspace (plan G4).
async fn state_target<'w>(
    pg: &PgStore,
    workspaces: &'w [WorkspaceSummary],
    args: &cli::StateArgs,
    identity: Option<&Identity>,
) -> Result<Target<'w>, Failure> {
    if let Some(slug) = args.project.as_deref() {
        let unknown = || {
            Failure::refused(
                ErrorCode::UnknownProject,
                format!("no project with slug `{slug}`"),
            )
        };
        let project = workspaces
            .iter()
            .flat_map(|ws| &ws.projects)
            .find(|p| p.slug == slug)
            .map(|p| p.project_id)
            .ok_or_else(unknown)?;
        return project_target(workspaces, project).ok_or_else(unknown);
    }
    if let Some(cwd) = args.cwd.as_deref() {
        let target = match cwd_target(pg, workspaces, cwd, identity).await? {
            CwdTarget::Project(project) => project_target(workspaces, project),
            CwdTarget::Workspace(ws) => workspaces
                .iter()
                .find(|summary| summary.workspace_id == ws)
                .map(workspace_target),
        };
        return target.ok_or_else(|| cwd_unmatched(cwd));
    }
    Ok(first_workspace(workspaces))
}

/// What `--cwd` names: the project of the deepest registered checkout holding it, else
/// (MOD-145 OQ-1) the workspace whose folder on this box holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CwdTarget {
    /// A checkout of this project, registered on this box, holds the path.
    Project(ProjectId),
    /// No checkout does; this workspace's folder on this box holds the path.
    Workspace(WorkspaceId),
}

/// `--cwd`: the project whose repository, registered on this box, holds `cwd` (the deepest
/// checkout). `cwd` goes through `std::fs::canonicalize` on this machine and the stored paths went
/// through it when they were written ([`checkouts`]), so symlinks, Windows' verbatim prefixes and
/// its casing compare alike, and only `cwd` is resolved on disk. Shared by `status`, `waiting` and
/// `--search-items`.
///
/// MOD-145 OQ-1: with no checkout holding `cwd`, the workspace whose folder on this box holds it
/// ([`workspace_folders`]); neither is [`cwd_unmatched`] as before.
pub(crate) async fn cwd_target(
    pg: &PgStore,
    workspaces: &[WorkspaceSummary],
    cwd: &Path,
    identity: Option<&Identity>,
) -> Result<CwdTarget, Failure> {
    let Ok(canonical) = std::fs::canonicalize(cwd) else {
        // `R-BOX-4`: the path as typed, never what it resolves to.
        return Err(Failure::refused(
            ErrorCode::CwdUnresolved,
            format!("`{}` cannot be resolved on this box", cwd.display()),
        ));
    };
    let Some(identity) = identity else {
        return Err(Failure::refused(
            ErrorCode::NoBox,
            "no box.toml on this box: start htui once so this box has an identity",
        ));
    };
    let read = |err: StoreError| Failure::from_read(&err);
    let mut repo_project = HashMap::new();
    let mut projects: Vec<ProjectId> = Vec::new();
    for project in workspaces.iter().flat_map(|ws| &ws.projects) {
        if projects.contains(&project.project_id) {
            continue;
        }
        projects.push(project.project_id);
        for repo in pg.repos(project.project_id).await.map_err(read)? {
            repo_project.insert(repo.id, project.project_id);
        }
    }
    let rows = pg
        .repo_paths(identity.box_id)
        .await
        .map_err(read)?
        .into_iter()
        .filter_map(|row| {
            repo_project
                .get(&row.repo_id)
                .map(|project| (*project, row.local_path))
        })
        .collect();
    match project_for_cwd(&canonical, &checkouts(rows)) {
        CwdMatch::None => {
            let folders = workspace_folders(pg, workspaces, identity.box_id, dirs::home_dir())
                .await
                .map_err(read)?;
            workspace_for_cwd(&canonical, &folders)
                .map(CwdTarget::Workspace)
                .ok_or_else(|| cwd_unmatched(cwd))
        }
        CwdMatch::One(project) => Ok(CwdTarget::Project(project)),
        CwdMatch::Ambiguous(projects) => {
            let slugs = projects
                .iter()
                .map(|project| {
                    workspaces
                        .iter()
                        .flat_map(|ws| &ws.projects)
                        .find(|p| p.project_id == *project)
                        .map_or_else(|| project.to_string(), |p| format!("`{}`", p.slug))
                })
                .collect::<Vec<_>>()
                .join(", ");
            Err(Failure::refused(
                ErrorCode::CwdAmbiguous,
                format!(
                    "`{}` is in a checkout registered for projects {slugs}; name one with \
                     --project",
                    cwd.display()
                ),
            ))
        }
    }
}

/// MOD-145 OQ-1: each workspace's folder on this box: its `workspace_box_path` row's
/// `folder_path`, compared as stored (canonical when written, as checkouts are), else
/// `<home>/workspaces/<slug>` ([`workspace_folder`]), canonicalised; a default folder that does
/// not resolve is left out. Not `htui::hierarchy::workspace_root`, which takes a tree this
/// command never reads.
async fn workspace_folders(
    pg: &PgStore,
    workspaces: &[WorkspaceSummary],
    this_box: BoxId,
    home: Option<PathBuf>,
) -> Result<Vec<(WorkspaceId, PathBuf)>, StoreError> {
    let mut folders = Vec::new();
    for ws in workspaces {
        let row = pg
            .workspace_box_paths(ws.workspace_id)
            .await?
            .into_iter()
            .find(|row| row.box_id == this_box);
        let folder = match (row, home.as_deref()) {
            (Some(row), _) => Some(PathBuf::from(row.folder_path)),
            (None, Some(home)) => workspace_folder(&ws.slug, None, home)
                .and_then(|folder| std::fs::canonicalize(folder).ok()),
            (None, None) => None,
        };
        if let Some(folder) = folder {
            folders.push((ws.workspace_id, folder));
        }
    }
    Ok(folders)
}

/// The workspace whose folder holds `cwd`, component-wise; the deepest folder wins, and of two
/// equally deep the first in `folders` (`workspaces()` order). Pure, as [`project_for_cwd`].
fn workspace_for_cwd(cwd: &Path, folders: &[(WorkspaceId, PathBuf)]) -> Option<WorkspaceId> {
    folders
        .iter()
        .filter(|(_, folder)| folder.components().count() > 0 && cwd.starts_with(folder))
        .fold(None::<(usize, WorkspaceId)>, |best, (ws, folder)| {
            let depth = folder.components().count();
            match best {
                Some((deepest, _)) if deepest >= depth => best,
                _ => Some((depth, *ws)),
            }
        })
        .map(|(_, ws)| ws)
}

/// `--cwd` inside no checkout and no workspace folder of this box.
fn cwd_unmatched(cwd: &Path) -> Failure {
    Failure::refused(
        ErrorCode::CwdUnmatched,
        format!(
            "`{}` is in no repository registered on this box and no workspace folder on it",
            cwd.display()
        ),
    )
}

/// Writes `answer`: under `json` one compact document and a newline, else the human text; a reader
/// that closed the pipe is not an error (`write_out`). Then the exit: `Ok` for 0, else the
/// [`StateExit`] carrying the human sentence (`main` prints it on stderr; nothing here prints to
/// stderr but the note `human_text` returns beside the text: search's "no matches" / "the index
/// is empty").
///
/// # Errors
/// [`StateExit`] for exit 1-3; [`StateExit::Failed`] when stdout fails with anything but
/// `BrokenPipe`.
pub fn emit(out: &mut dyn Write, answer: &Answer, json: bool) -> Result<(), StateExit> {
    let text = if json {
        let mut text = envelope_text(answer, false);
        text.push('\n');
        text
    } else {
        let (text, notes) = human_text(answer);
        for note in notes {
            eprintln!("{note}");
        }
        text
    };
    if !text.is_empty() {
        crate::write_out(out, text.as_bytes())
            .map_err(|err| StateExit::Failed(format!("cannot write to stdout: {err}")))?;
    }
    answer.exit()
}

/// The JSON document of `answer` (what [`emit`] writes under `--json`), for snapshots.
#[must_use]
pub fn document(answer: &Answer) -> serde_json::Value {
    // Through the text, so a score reads back as the shortest `f32` text `emit` wrote, and the
    // value equals what a reader of stdout parses.
    serde_json::from_str(&envelope_text(answer, false)).expect("a document is valid JSON")
}

/// `answer`'s document as text, fields in declaration order: `version, kind, store`, then the body.
fn envelope_text(answer: &Answer, pretty: bool) -> String {
    fn text<B: Serialize>(envelope: &Envelope<B>, pretty: bool) -> String {
        let text = if pretty {
            serde_json::to_string_pretty(envelope)
        } else {
            serde_json::to_string(envelope)
        };
        // String keys, no map, no non-finite float that is not written as `null`: cannot fail.
        text.expect("a document always serialises")
    }
    let kind = answer.kind;
    match &answer.outcome {
        Outcome::Status(body) => text(&Envelope::online(kind, body), pretty),
        Outcome::Waiting(body) => text(&Envelope::online(kind, body), pretty),
        Outcome::Search(search) => text(&Envelope::online(kind, search_doc(search)), pretty),
        Outcome::Failed(failure) => text(
            &Envelope {
                version: SCHEMA_VERSION,
                kind,
                store: failure.store,
                body: FailureBody {
                    error: &failure.error,
                },
            },
            pretty,
        ),
    }
}

/// `answer` as a person reads it: the text for stdout, and the notes for stderr, if any (review R1
/// L10: printing is [`emit`]'s). A search that could not read some workspace's collection says
/// which (MOD-159 M1 plan D9) after its other note.
fn human_text(answer: &Answer) -> (String, Vec<String>) {
    match &answer.outcome {
        Outcome::Status(body) => (format!("{}\n", human_status(body)), Vec::new()),
        Outcome::Waiting(body) => (human_waiting(body), Vec::new()),
        Outcome::Search(search) => {
            let (text, note) = match &search.index {
                IndexAnswer::Hits(hits) if hits.is_empty() => (
                    String::new(),
                    Some("no matches (run `htui --index-items` if the index is empty)"),
                ),
                IndexAnswer::Hits(hits) => (
                    hits.iter()
                        .map(|hit| format!("{}\n", concepts::format_hit(hit)))
                        .collect(),
                    None,
                ),
                IndexAnswer::Empty => (
                    String::new(),
                    Some("the index is empty; run `htui --index-items`"),
                ),
                IndexAnswer::Offline(_)
                | IndexAnswer::Refused(_)
                | IndexAnswer::AccessRefused(_)
                | IndexAnswer::Failed(_) => (String::new(), None),
            };
            let mut notes: Vec<String> = note.map(str::to_owned).into_iter().collect();
            if !search.unavailable.is_empty() {
                notes.push(unavailable_note(
                    &search.unavailable,
                    search.cause.as_deref(),
                ));
            } else if let Some(cause) = &search.cause {
                // The global collection failed while workspaces answered: its sentence alone.
                notes.push(cause.chars().filter(|c| !c.is_control()).collect());
            }
            (text, notes)
        }
        Outcome::Failed(_) => (String::new(), Vec::new()),
    }
}

/// D9's stderr note: the workspaces whose collection a search could not read, by slug, and
/// (MOD-159 M1 R2) why the first failed one failed, its sentence's own "knowledge search
/// unavailable: " left out.
fn unavailable_note(slugs: &[String], cause: Option<&str>) -> String {
    let slugs: Vec<String> = slugs
        .iter()
        .map(|slug| slug.chars().filter(|c| !c.is_control()).collect())
        .collect();
    let note = format!(
        "knowledge search unavailable for workspace(s): {}",
        slugs.join(", ")
    );
    match cause {
        Some(cause) => {
            let prefix = format!("{}: ", htui_core::qdrant::KNOWLEDGE_SEARCH_UNAVAILABLE);
            let cause: String = cause
                .strip_prefix(&prefix)
                .unwrap_or(cause)
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            format!("{note} ({cause})")
        }
        None => note,
    }
}

/// A verb's answer: the document kind and what happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// Which document this is.
    pub kind: Kind,
    /// What the verb found, or why it found nothing.
    pub outcome: Outcome,
}

/// What a verb found.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// `htui status`, answered.
    Status(StatusBody),
    /// `htui waiting`, answered.
    Waiting(WaitingBody),
    /// `--search-items`, Postgres answered; the index's state is inside.
    Search(SearchAnswer),
    /// No answer: Postgres did not answer, refused, or a read failed.
    Failed(Failure),
}

impl Answer {
    /// 0, 1, 2 or 3, by D3 and A-2.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match &self.outcome {
            Outcome::Status(_) | Outcome::Waiting(_) => 0,
            Outcome::Failed(failure) => match failure.store {
                StoreState::Offline => 3,
                StoreState::Refused => 2,
                StoreState::Online | StoreState::Error => 1,
            },
            Outcome::Search(search) => match search.index {
                IndexAnswer::Hits(_) | IndexAnswer::Empty => 0,
                IndexAnswer::Offline(_) => 3,
                IndexAnswer::Refused(_) | IndexAnswer::AccessRefused(_) => 2,
                IndexAnswer::Failed(_) => 1,
            },
        }
    }

    /// The exit as [`emit`] returns it.
    fn exit(&self) -> Result<(), StateExit> {
        let message = match &self.outcome {
            Outcome::Failed(failure) => failure.error.message.clone(),
            Outcome::Search(SearchAnswer {
                index:
                    IndexAnswer::Offline(message)
                    | IndexAnswer::Refused(message)
                    | IndexAnswer::AccessRefused(message)
                    | IndexAnswer::Failed(message),
                ..
            }) => message.clone(),
            _ => String::new(),
        };
        match self.exit_code() {
            0 => Ok(()),
            3 => Err(StateExit::Offline(message)),
            2 => Err(StateExit::Refused(message)),
            _ => Err(StateExit::Failed(message)),
        }
    }
}

/// A failure before an answer, with Postgres's state as `store` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// [`StoreState::Offline`], [`StoreState::Refused`] or [`StoreState::Error`]; never online.
    pub store: StoreState,
    /// The code and the sentence.
    pub error: ErrorDoc,
}

impl Failure {
    /// `HeadlessError` -> Failure: `Store(Unreachable)` offline/`unreachable`; `MigrationsPending`
    /// refused/`migrations_pending`; `BelowTarget` refused/`below_target`; `Store(_)` refused/
    /// `store_refused` (A-8). `message` is `format!("{:#}", concepts::headless_refusal(err))`.
    #[must_use]
    pub fn from_connect(err: HeadlessError) -> Self {
        let (store, code) = match &err {
            HeadlessError::Store(StoreError::Unreachable(_)) => {
                (StoreState::Offline, ErrorCode::Unreachable)
            }
            HeadlessError::Store(_) => (StoreState::Refused, ErrorCode::StoreRefused),
            HeadlessError::MigrationsPending(_) => {
                (StoreState::Refused, ErrorCode::MigrationsPending)
            }
            HeadlessError::BelowTarget { .. } => (StoreState::Refused, ErrorCode::BelowTarget),
        };
        Self {
            store,
            error: ErrorDoc {
                code,
                message: format!("{:#}", concepts::headless_refusal(err)),
            },
        }
    }

    /// A read after the connect: `Unreachable` offline/`unreachable`, else error/`read_failed`.
    #[must_use]
    pub fn from_read(err: &StoreError) -> Self {
        match err {
            StoreError::Unreachable(_) => Self {
                store: StoreState::Offline,
                error: ErrorDoc {
                    code: ErrorCode::Unreachable,
                    message: format!("cannot reach Postgres: {err}"),
                },
            },
            _ => Self {
                store: StoreState::Error,
                error: ErrorDoc {
                    code: ErrorCode::ReadFailed,
                    message: format!("reading the store failed: {err}"),
                },
            },
        }
    }

    /// A refusal with `code` and `message` (store `refused`).
    #[must_use]
    pub fn refused(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            store: StoreState::Refused,
            error: ErrorDoc {
                code,
                message: message.into(),
            },
        }
    }
}

/// What `--search-items` found: the query echo, then the index's state.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchAnswer {
    /// The query, as typed.
    pub query: String,
    /// `--decisions`.
    pub decisions: bool,
    /// What the index answered.
    pub index: IndexAnswer,
    /// MOD-159 M1 plan D9: the slugs of the workspaces whose collection is missing or refused,
    /// when the others answered; empty otherwise.
    pub unavailable: Vec<String>,
    /// MOD-159 M1 R2: the first failed collection's sentence when the others answered, for the
    /// stderr note only (the document names the workspaces, not why).
    pub cause: Option<String>,
}

/// The index's answer to a search whose Postgres answered (A-2).
#[derive(Debug, Clone, PartialEq)]
pub enum IndexAnswer {
    /// The collection answered (`online`, exit 0).
    Hits(Vec<Hit>),
    /// There is no collection (`empty`, exit 0).
    Empty,
    /// Qdrant did not answer (`offline`, exit 3); the sentence.
    Offline(String),
    /// Qdrant holds another embedder's vectors (`refused`, exit 2); the sentence.
    Refused(String),
    /// Qdrant answered and refused the API key (`refused`, exit 2, `qdrant_refused`, review R1
    /// M2); the sentence.
    AccessRefused(String),
    /// The embedding model could not be fetched or loaded, or failed on the query (`error`, exit
    /// 1); the sentence.
    Failed(String),
}

/// The document kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// `htui status`.
    Status,
    /// `htui waiting`.
    Waiting,
    /// `htui --search-items`.
    Search,
}

/// Postgres's state, as a document reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreState {
    /// It answered.
    Online,
    /// It did not answer (exit 3).
    Offline,
    /// The verb refused before an answer (exit 2).
    Refused,
    /// A read failed after the connect (exit 1).
    Error,
}

/// The concepts index's state, on a search document (A-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    /// The collection answered.
    Online,
    /// There is no collection.
    Empty,
    /// Qdrant did not answer.
    Offline,
    /// Qdrant holds another embedder's vectors, or refused the API key.
    Refused,
    /// The embedding model could not load, or failed on the query.
    Error,
}

/// `error.code`: why a document carries no answer. Each ends in one exit code
/// (`docs/htui-cli.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Postgres did not answer (3).
    Unreachable,
    /// No DSN in the OS keyring (2).
    NoDsn,
    /// The OS keyring could not be read (2).
    KeyringUnreadable,
    /// `box.toml` exists but cannot be read (2).
    BoxIdentity,
    /// The schema has pending migrations (2).
    MigrationsPending,
    /// This build is below the database's target version (2).
    BelowTarget,
    /// Postgres answered and refused this htui (2, A-8).
    StoreRefused,
    /// `--project` names no project (2).
    UnknownProject,
    /// `--cwd` without a `box.toml` (2, A-9).
    NoBox,
    /// `--cwd` cannot be resolved (2).
    CwdUnresolved,
    /// `--cwd` is in no checkout registered on this box and no workspace folder on it (2).
    CwdUnmatched,
    /// `--cwd`'s checkout is registered for two projects or more (2, A-9).
    CwdAmbiguous,
    /// A read failed after the connect (1).
    ReadFailed,
    /// No Qdrant URL in the OS keyring (2).
    NoQdrantUrl,
    /// The stored Qdrant URL is not usable (2).
    QdrantUrlUnusable,
    /// Qdrant did not answer (3).
    QdrantUnreachable,
    /// The collection holds another embedder's vectors (2).
    EmbedderMismatch,
    /// Qdrant answered and refused the API key (2, review R1 M2).
    QdrantRefused,
    /// The embedding model could not be fetched or loaded, or failed on the query (1).
    ModelUnavailable,
}

/// A document's `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorDoc {
    /// The machine-readable reason.
    pub code: ErrorCode,
    /// The sentence `htui` prints on stderr.
    pub message: String,
}

/// A workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceDoc {
    /// `workspace.id`.
    pub id: WorkspaceId,
    /// `workspace.slug`.
    pub slug: String,
    /// `workspace.name`.
    pub name: String,
}

/// A project of the scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectDoc {
    /// `project.id`.
    pub id: ProjectId,
    /// `project.slug`.
    pub slug: String,
    /// `project.name`.
    pub name: String,
}

/// This box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoxDoc {
    /// `box.toml`'s id.
    pub id: BoxId,
    /// The `box` row's hostname when registered, else this machine's.
    pub hostname: String,
    /// Whether the store holds a `box` row with this id.
    pub registered: bool,
}

/// `htui status`'s body: the top bar's facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusBody {
    /// `null`: the store holds no workspace.
    pub workspace: Option<WorkspaceDoc>,
    /// The scope's projects, in scope order.
    pub projects: Vec<ProjectDoc>,
    /// `null`: no `box.toml` on this machine.
    #[serde(rename = "box")]
    pub this_box: Option<BoxDoc>,
    /// Active runs that own no row.
    pub working: usize,
    /// Rows waiting on a person.
    pub waiting: usize,
    /// Whether the open permission requests were listed.
    pub permissions_known: bool,
}

/// `htui waiting`'s body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingBody {
    /// `null`: the store holds no workspace.
    pub workspace: Option<WorkspaceDoc>,
    /// The scope's projects, in scope order.
    pub projects: Vec<ProjectDoc>,
    /// Active runs that own no row.
    pub working: usize,
    /// Whether the open permission requests were listed.
    pub permissions_known: bool,
    /// The item rows, in the overlay's order.
    pub rows: Vec<WaitingRowDoc>,
    /// The coordinator turns' rows (MOD-136 S9), in the overlay's order. Apart from `rows` so an
    /// item row keeps its bytes, and absent when there is none, so an answer without one keeps
    /// its bytes too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub coordinator_rows: Vec<WaitingCoordinatorRowDoc>,
}

/// Why a row waits: [`WaitingReason`], snake case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonDoc {
    /// A parked gate.
    Gate,
    /// A fan-out slot whose judge failed.
    JudgeFailed,
    /// A fan-out slot awaiting selection.
    Selection,
    /// A blocked item `u` clears.
    Unblock,
    /// A finished run whose landing was refused; `u` retries it (MOD-133 M2 E4).
    Landing,
    /// A finished, settled item awaiting its close-out (MOD-135 M1).
    CloseOut,
    /// A driven run parked at its `collect` stage: collect its branch (MOD-132 M3).
    Collect,
    /// A run parked by an interrupt.
    Interrupted,
    /// An open permission request.
    Permission,
    /// A pending draft an agent proposed (MOD-112 M5 D11), of an item or (MOD-118 M4 D11) of a
    /// requirement; the row names it in `draft`, and `draft_of` says which.
    Draft,
    /// A pending status request a run proposed (MOD-154 D7); the row names it in
    /// `status_request_id`.
    StatusRequest,
}

impl From<WaitingReason> for ReasonDoc {
    /// Exhaustive: a new reason fails to compile here rather than serialising silently.
    fn from(reason: WaitingReason) -> Self {
        match reason {
            WaitingReason::Gate => Self::Gate,
            WaitingReason::JudgeFailed => Self::JudgeFailed,
            WaitingReason::Selection => Self::Selection,
            WaitingReason::Unblock => Self::Unblock,
            WaitingReason::Landing => Self::Landing,
            WaitingReason::CloseOut => Self::CloseOut,
            WaitingReason::Collect => Self::Collect,
            WaitingReason::Interrupted => Self::Interrupted,
            WaitingReason::Permission => Self::Permission,
            WaitingReason::Draft(_) | WaitingReason::RequirementDraft(_) => Self::Draft,
            WaitingReason::StatusRequest(_) => Self::StatusRequest,
        }
    }
}

impl ReasonDoc {
    /// The overlay's reason column ([`WaitingReason::label`]).
    const fn label(self) -> &'static str {
        match self {
            Self::Gate => WaitingReason::Gate.label(),
            Self::JudgeFailed => WaitingReason::JudgeFailed.label(),
            Self::Selection => WaitingReason::Selection.label(),
            Self::Unblock => WaitingReason::Unblock.label(),
            Self::Landing => WaitingReason::Landing.label(),
            Self::CloseOut => WaitingReason::CloseOut.label(),
            Self::Collect => WaitingReason::Collect.label(),
            Self::Interrupted => WaitingReason::Interrupted.label(),
            Self::Permission => WaitingReason::Permission.label(),
            Self::Draft => "draft",
            Self::StatusRequest => "status request",
        }
    }
}

/// One waiting row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingRowDoc {
    /// Why it waits.
    pub reason: ReasonDoc,
    /// `item.key`.
    pub item_key: String,
    /// The slug of the item's project (MOD-147 D11): `@<workspace>` for a workspace's own item.
    pub project: String,
    /// `<slug>:<item_key>`, always qualified with the project's slug as the answer read it, so a
    /// row names its item across projects ([`KeyQualifier::qualified`]); bare `item_key` for a
    /// project the answer did not read.
    pub qualified_key: String,
    /// The human form's key: qualified only when another project of the answer uses its prefix.
    #[serde(skip)]
    pub display_key: String,
    /// `item.id`.
    pub item_id: ItemId,
    /// The run; `null` for a Reopen row.
    pub run_id: Option<RunId>,
    /// The step; `null` when the row focuses a run or nothing.
    pub step_id: Option<StepId>,
    /// The step as the Runs pane reads it (`prd 0.1`); `null` when there is none.
    pub step: Option<String>,
    /// A `draft` row's reference, `draft:7` (MOD-112 M5 D11); absent on every other row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// A `draft` row's draft id; absent on every other row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DraftId>,
    /// `requirement` on a requirement draft's `draft` row (MOD-118 M4 D11); absent on an item
    /// draft's and on every other row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_of: Option<&'static str>,
    /// A `status_request` row's status request id (MOD-154 D7); absent on every other row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_request_id: Option<StatusRequestId>,
    /// The reason's text.
    pub text: String,
    /// When the row began waiting, RFC 3339 UTC, whole seconds (A-11).
    pub since: String,
    /// Seconds since `since` on this process's clock, floored at 0 (D-D).
    pub age_seconds: u64,
    /// The row's place in the whole list, which the human form prints in order.
    #[serde(skip)]
    pub position: usize,
}

/// One coordinator turn's waiting row (MOD-136 S9): a permission request or a pending draft of a
/// coordinator turn (M2 S6), which has no item. Listed in `coordinator_rows`, never in `rows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingCoordinatorRowDoc {
    /// The slug of the coordinator's project: `@<workspace>` for a workspace's coordinator.
    pub project: String,
    /// The owner's slug, as `project` reads it: `api`, or `@platform` for a workspace's.
    pub coordinator: String,
    /// Why it waits.
    pub reason: ReasonDoc,
    /// The turn's run: a permission or draft row, the two kinds a coordinator row has, always
    /// carries it, but `WaitingRow::run` is an `Option` the row type cannot narrow, so the
    /// document says `null` is possible rather than drop a row.
    pub run_id: Option<RunId>,
    /// The step; `null` when the row focuses a run or nothing.
    pub step_id: Option<StepId>,
    /// The step as the Runs pane reads it (`coordinator 0.1`); `null` when there is none.
    pub step: Option<String>,
    /// A `draft` row's reference, `draft:7`, as [`WaitingRowDoc::draft`] names it; absent on a
    /// permission row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// A `draft` row's draft id; absent on a permission row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DraftId>,
    /// `requirement` on a requirement draft's `draft` row, as [`WaitingRowDoc::draft_of`]; absent
    /// on an item draft's and on a permission row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_of: Option<&'static str>,
    /// The reason's text.
    pub text: String,
    /// When the row began waiting, RFC 3339 UTC, whole seconds.
    pub since: String,
    /// Seconds since `since` on this process's clock, floored at 0.
    pub age_seconds: u64,
    /// The human form's key: `<slug> coordinator`.
    #[serde(skip)]
    pub display_key: String,
    /// The row's place in the whole list, which the human form prints in order.
    #[serde(skip)]
    pub position: usize,
}

/// `--search-items`' body.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchDoc {
    /// The index's state.
    pub index: IndexState,
    /// The query, as typed.
    pub query: String,
    /// `--decisions`.
    pub decisions: bool,
    /// `Some` for `online` and `empty` only (A-2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hits: Option<Vec<HitDoc>>,
    /// `Some` for `offline`, `refused` and `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDoc>,
    /// MOD-159 M1 plan D9: the workspaces whose collection is missing or refused, by slug, when
    /// the others answered; absent when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<String>,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HitDoc {
    /// The item's or requirement's key.
    pub key: String,
    /// `item`, `document`, `requirement`, `note`, `transcript` or `memory`.
    pub place: &'static str,
    /// The document's kind, on document hits.
    pub document_kind: Option<String>,
    /// A closed item's resolution.
    pub resolution: Option<&'static str>,
    /// A requirement's state.
    pub requirement_state: Option<&'static str>,
    /// Who wrote it (MOD-112 M3 D12): a note's author, `person` or `agent`; a transcript event's
    /// role, `user`, `agent` or `htui`.
    pub by: Option<&'static str>,
    /// A transcript event's step phase.
    pub phase: Option<String>,
    /// A transcript event's kind: `prompt`, `follow_up`, `assistant_text` or `plan`.
    pub event_kind: Option<&'static str>,
    /// Fused rank score, comparable within one search.
    pub score: f32,
    /// The start of the indexed text.
    pub snippet: String,
}

impl From<&Hit> for HitDoc {
    fn from(hit: &Hit) -> Self {
        let (by, phase, event_kind) = match &hit.about {
            Some(HitAbout::Note { by_step, .. }) => {
                (Some(concepts::note_author(*by_step)), None, None)
            }
            Some(HitAbout::Transcript {
                phase, kind, role, ..
            }) => (
                Some(role.as_str()),
                Some(phase.clone()),
                Some(kind.as_str()),
            ),
            // MOD-167 M1 S11: a memory hit adds no key; `place` says `memory`.
            Some(HitAbout::Memory { .. }) | None => (None, None, None),
        };
        Self {
            key: hit.key.clone(),
            place: hit.point_type.as_str(),
            document_kind: hit.document.as_ref().map(|(_, kind)| kind.clone()),
            resolution: hit.resolution.map(|resolution| resolution.as_str()),
            requirement_state: hit.state.map(|state| state.as_str()),
            by,
            phase,
            event_kind,
            score: hit.score,
            snippet: hit.snippet.clone(),
        }
    }
}

/// `version, kind, store`, then the body's fields (D4).
#[derive(Debug, Serialize)]
struct Envelope<B> {
    version: u32,
    kind: Kind,
    store: StoreState,
    #[serde(flatten)]
    body: B,
}

impl<B> Envelope<B> {
    const fn online(kind: Kind, body: B) -> Self {
        Self {
            version: SCHEMA_VERSION,
            kind,
            store: StoreState::Online,
            body,
        }
    }
}

/// A failure document's body.
#[derive(Debug, Serialize)]
struct FailureBody<'a> {
    error: &'a ErrorDoc,
}

/// The search document's body for `search`.
fn search_doc(search: &SearchAnswer) -> SearchDoc {
    let failed = |code, message: &String| {
        Some(ErrorDoc {
            code,
            message: message.clone(),
        })
    };
    let (index, hits, error) = match &search.index {
        IndexAnswer::Hits(hits) => (
            IndexState::Online,
            Some(hits.iter().map(HitDoc::from).collect()),
            None,
        ),
        IndexAnswer::Empty => (IndexState::Empty, Some(Vec::new()), None),
        IndexAnswer::Offline(message) => (
            IndexState::Offline,
            None,
            failed(ErrorCode::QdrantUnreachable, message),
        ),
        IndexAnswer::Refused(message) => (
            IndexState::Refused,
            None,
            failed(ErrorCode::EmbedderMismatch, message),
        ),
        IndexAnswer::AccessRefused(message) => (
            IndexState::Refused,
            None,
            failed(ErrorCode::QdrantRefused, message),
        ),
        IndexAnswer::Failed(message) => (
            IndexState::Error,
            None,
            failed(ErrorCode::ModelUnavailable, message),
        ),
    };
    SearchDoc {
        index,
        query: search.query.clone(),
        decisions: search.decisions,
        hits,
        error,
        unavailable: search.unavailable.clone(),
    }
}

/// RFC 3339 UTC, whole seconds, always `Z` (A-11).
fn rfc3339(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// `now - since` in whole seconds, floored at 0 (D-D).
fn age_seconds(now: DateTime<Utc>, since: DateTime<Utc>) -> u64 {
    u64::try_from((now - since).num_seconds()).unwrap_or(0)
}

/// An age as the human list prints it: `42s`, `5m`, `3h`, `2d`.
fn age_text(seconds: u64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3_600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3_600),
        s => format!("{}d", s / 86_400),
    }
}

/// What a verb reads: the workspace it reports, its projects, and the scope of the reads.
#[derive(Debug)]
struct Target<'a> {
    workspace: Option<&'a WorkspaceSummary>,
    projects: Vec<&'a ProjectRef>,
    scope: Scope,
    /// MOD-147 V5: the whole workspace is read, so the waiting reads add its own items; `false`
    /// for one project (`--project`, `--cwd`) and for no workspace.
    whole_workspace: bool,
}

/// The first workspace, as the TUI scopes at start (plan G4); an empty scope when there is none.
fn first_workspace(workspaces: &[WorkspaceSummary]) -> Target<'_> {
    let Some(ws) = workspaces.first() else {
        return Target {
            workspace: None,
            projects: Vec::new(),
            scope: Scope {
                workspace_id: WorkspaceId::default(),
                project_ids: Vec::new(),
            },
            whole_workspace: false,
        };
    };
    workspace_target(ws)
}

/// One whole workspace: its projects in position order and its own items (MOD-147 V5); the first
/// workspace's target, and `--cwd` inside a workspace folder's (MOD-145 OQ-1).
fn workspace_target(ws: &WorkspaceSummary) -> Target<'_> {
    let scope = Scope::from_workspace(ws);
    let projects = scope
        .project_ids
        .iter()
        .filter_map(|id| ws.projects.iter().find(|p| p.project_id == *id))
        .collect();
    Target {
        workspace: Some(ws),
        projects,
        scope,
        whole_workspace: true,
    }
}

/// `project` in the first workspace, in `workspaces()` order, that lists it (plan G7).
fn project_target(workspaces: &[WorkspaceSummary], project: ProjectId) -> Option<Target<'_>> {
    workspaces.iter().find_map(|ws| {
        ws.projects
            .iter()
            .find(|p| p.project_id == project)
            .map(|p| Target {
                workspace: Some(ws),
                projects: vec![p],
                scope: Scope {
                    workspace_id: ws.workspace_id,
                    project_ids: vec![project],
                },
                whole_workspace: false,
            })
    })
}

/// Which project `--cwd` names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CwdMatch {
    /// No checkout holds it.
    None,
    /// The deepest checkout holding it belongs to this project.
    One(ProjectId),
    /// The deepest checkout holding it is registered for these projects (A-9).
    Ambiguous(Vec<ProjectId>),
}

/// The deepest checkout holding `cwd`, component-wise (`/src/htui2` is not inside `/src/htui`).
/// Pure: `cwd` canonical, the checkouts as stored (canonical when written, [`checkouts`]).
fn project_for_cwd(cwd: &Path, checkouts: &[(ProjectId, PathBuf)]) -> CwdMatch {
    let mut deepest = 0;
    let mut found: Vec<ProjectId> = Vec::new();
    for (project, checkout) in checkouts {
        let depth = checkout.components().count();
        if depth == 0 || !cwd.starts_with(checkout) {
            continue;
        }
        match depth.cmp(&deepest) {
            core::cmp::Ordering::Less => continue,
            core::cmp::Ordering::Greater => {
                deepest = depth;
                found.clear();
            }
            core::cmp::Ordering::Equal => {}
        }
        if !found.contains(project) {
            found.push(*project);
        }
    }
    match found.as_slice() {
        [] => CwdMatch::None,
        [one] => CwdMatch::One(*one),
        _ => CwdMatch::Ambiguous(found),
    }
}

/// The stored checkout paths as written (review R1 L8). Every writer of
/// `repo_box_path.local_path` (`SetRepoPath`, the checkout inference) stores what
/// `std::fs::canonicalize` answered on this box, so they compare with the canonical `cwd` as they
/// are, Windows' verbatim prefix and casing included. None is touched on disk: a registered
/// checkout on a dead network mount cannot stall `--cwd`, and one that is gone simply holds no
/// existing `cwd`.
fn checkouts(rows: Vec<(ProjectId, String)>) -> Vec<(ProjectId, PathBuf)> {
    rows.into_iter()
        .map(|(project, path)| (project, PathBuf::from(path)))
        .collect()
}

fn workspace_doc(ws: &WorkspaceSummary) -> WorkspaceDoc {
    WorkspaceDoc {
        id: ws.workspace_id,
        slug: ws.slug.clone(),
        name: ws.name.clone(),
    }
}

fn project_docs(target: &Target<'_>) -> Vec<ProjectDoc> {
    target
        .projects
        .iter()
        .map(|p| ProjectDoc {
            id: p.project_id,
            slug: p.slug.clone(),
            name: p.name.clone(),
        })
        .collect()
}

fn status_body(target: &Target<'_>, view: &WaitingView, this_box: Option<BoxDoc>) -> StatusBody {
    StatusBody {
        workspace: target.workspace.map(workspace_doc),
        projects: project_docs(target),
        this_box,
        working: view.working,
        waiting: view.waiting(),
        permissions_known: view.permissions_known,
    }
}

fn waiting_body(
    target: &Target<'_>,
    view: &WaitingView,
    now: DateTime<Utc>,
    keys: &KeyQualifier,
) -> WaitingBody {
    WaitingBody {
        workspace: target.workspace.map(workspace_doc),
        projects: project_docs(target),
        working: view.working,
        permissions_known: view.permissions_known,
        rows: view
            .rows
            .iter()
            .enumerate()
            .filter_map(|(position, row)| {
                row_doc(row, now, keys).map(|doc| WaitingRowDoc { position, ..doc })
            })
            .collect(),
        coordinator_rows: view
            .rows
            .iter()
            .enumerate()
            .filter_map(|(position, row)| {
                coordinator_row_doc(row, now, keys)
                    .map(|doc| WaitingCoordinatorRowDoc { position, ..doc })
            })
            .collect(),
    }
}

/// A coordinator row's document (MOD-136 S9); `None` for an item row, which [`row_doc`] answers.
fn coordinator_row_doc(
    row: &WaitingRow,
    now: DateTime<Utc>,
    keys: &KeyQualifier,
) -> Option<WaitingCoordinatorRowDoc> {
    let WaitingSubject::Coordinator(owner) = &row.subject else {
        return None;
    };
    let (draft, draft_id, draft_of) = draft_fields(row.reason);
    Some(WaitingCoordinatorRowDoc {
        project: keys.slug(row.project).unwrap_or_default().to_owned(),
        coordinator: keys.slug(owner.project()).unwrap_or_default().to_owned(),
        reason: row.reason.into(),
        run_id: row.run,
        step_id: row.step,
        step: (!row.step_label.is_empty()).then(|| row.step_label.clone()),
        draft,
        draft_id,
        draft_of,
        text: row.text.clone(),
        since: rfc3339(row.since),
        age_seconds: age_seconds(now, row.since),
        display_key: row.display_key.clone(),
        position: 0,
    })
}

/// A draft row's reference, draft id and what it is a draft of (`requirement` for a requirement
/// draft's, none for an item draft's), as an item row and a coordinator row both name them; all
/// three are `None` on any other row.
fn draft_fields(reason: WaitingReason) -> (Option<String>, Option<DraftId>, Option<&'static str>) {
    match reason {
        WaitingReason::Draft(draft) => (Some(draft.to_string()), Some(draft.id), None),
        WaitingReason::RequirementDraft(draft) => {
            (Some(draft.to_string()), Some(draft.id), Some("requirement"))
        }
        _ => (None, None, None),
    }
}

/// An item row's document; `None` for a coordinator row, which has no item
/// ([`coordinator_row_doc`] answers it).
fn row_doc(row: &WaitingRow, now: DateTime<Utc>, keys: &KeyQualifier) -> Option<WaitingRowDoc> {
    let item = row.item()?;
    let (draft, draft_id, draft_of) = draft_fields(row.reason);
    let status_request_id = match row.reason {
        WaitingReason::StatusRequest(id) => Some(id),
        _ => None,
    };
    Some(WaitingRowDoc {
        reason: row.reason.into(),
        item_key: row.item_key().to_owned(),
        project: keys.slug(row.project).unwrap_or_default().to_owned(),
        qualified_key: keys.qualified(row.project, row.item_key()),
        display_key: row.display_key.clone(),
        item_id: item,
        run_id: row.run,
        step_id: row.step,
        step: (!row.step_label.is_empty()).then(|| row.step_label.clone()),
        draft,
        draft_id,
        draft_of,
        status_request_id,
        text: row.text.clone(),
        since: rfc3339(row.since),
        age_seconds: age_seconds(now, row.since),
        position: 0,
    })
}

/// Stored text stripped of control characters (`format_hit`'s rule): a gate note must not drive the
/// terminal it is printed on.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// The top bar's line (`ui/top_bar.rs`): `workspace · box · online · N working · M waiting`.
fn human_status(body: &StatusBody) -> String {
    let workspace = body
        .workspace
        .as_ref()
        .map_or_else(|| "no workspace".to_owned(), |ws| clean(&ws.name));
    let this_box = body
        .this_box
        .as_ref()
        .map_or_else(|| "no box".to_owned(), |b| clean(&b.hostname));
    format!(
        "{workspace} · {this_box} · online · {} working · {} waiting",
        body.working, body.waiting
    )
}

/// One line per row: key, reason, step, age, text. No rows, no text. The key is the display key
/// (MOD-147 D11), its column as wide as the longest (ten at least). A coordinator turn's row
/// (MOD-136 S9) is in the same table, in the overlay's order, its key `<slug> coordinator`.
fn human_waiting(body: &WaitingBody) -> String {
    /// A line's parts: position, key, reason, step, age, text.
    type Line<'a> = (usize, &'a str, ReasonDoc, &'a str, u64, &'a str);
    let mut lines: Vec<Line<'_>> = body
        .rows
        .iter()
        .map(|row| {
            (
                row.position,
                row.display_key.as_str(),
                row.reason,
                row.step.as_deref().unwrap_or_default(),
                row.age_seconds,
                row.text.as_str(),
            )
        })
        .chain(body.coordinator_rows.iter().map(|row| {
            (
                row.position,
                row.display_key.as_str(),
                row.reason,
                row.step.as_deref().unwrap_or_default(),
                row.age_seconds,
                row.text.as_str(),
            )
        }))
        .collect();
    lines.sort_by_key(|line| line.0);
    let width = lines
        .iter()
        .map(|line| clean(line.1).chars().count())
        .max()
        .unwrap_or(0)
        .max(10);
    lines
        .into_iter()
        .map(|(_, key, reason, step, age, text)| {
            format!(
                "{:<width$} {:<12} {:<16} {:>4}  {}\n",
                clean(key),
                reason.label(),
                clean(step),
                age_text(age),
                clean(text)
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::fixtures::demo_at;
    use htui_core::model::{CoordinatorOwner, DocumentId, DraftRef, Resolution};
    use htui_store::vector::{EMBEDDER_MISMATCH, Owner, PointType, QDRANT_REFUSED};
    use uuid::Uuid;

    /// A writer whose every write fails with `kind` (`lib.rs`' `Failing`).
    struct Failing(std::io::ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(self.0.into())
        }
    }

    /// `draft:1`, the draft row's reference.
    const DRAFT_1: DraftRef = DraftRef {
        number: 1,
        id: DraftId::from_uuid(Uuid::nil()),
    };

    const STATUS_REQUEST_1: StatusRequestId = StatusRequestId::from_uuid(Uuid::nil());

    const EVERY_REASON: [WaitingReason; 12] = [
        WaitingReason::Gate,
        WaitingReason::JudgeFailed,
        WaitingReason::Selection,
        WaitingReason::Unblock,
        WaitingReason::Landing,
        WaitingReason::CloseOut,
        WaitingReason::Collect,
        WaitingReason::Interrupted,
        WaitingReason::Permission,
        WaitingReason::Draft(DRAFT_1),
        WaitingReason::RequirementDraft(DRAFT_1),
        WaitingReason::StatusRequest(STATUS_REQUEST_1),
    ];

    fn now() -> DateTime<Utc> {
        demo_at(3, 0)
    }

    fn project(n: u128) -> ProjectId {
        ProjectId::from_uuid(Uuid::from_u128(n))
    }

    /// [`workspace`]'s qualifier: `htui` holds `MOD`, `agy` nothing, so every row prints bare and
    /// qualifies as `htui:…`.
    fn keys() -> KeyQualifier {
        KeyQualifier::new([
            (project(0x10), "htui".to_owned(), vec!["MOD".to_owned()]),
            (project(0x11), "agy".to_owned(), Vec::new()),
        ])
    }

    /// Platform, with `agy` before `htui` in the summary but after it by position.
    fn workspace() -> WorkspaceSummary {
        WorkspaceSummary {
            workspace_id: WorkspaceId::from_uuid(Uuid::from_u128(0x1)),
            slug: "platform".into(),
            name: "Platform".into(),
            projects: vec![
                ProjectRef {
                    project_id: project(0x11),
                    slug: "agy".into(),
                    name: "Antigravity".into(),
                    position: 1,
                },
                ProjectRef {
                    project_id: project(0x10),
                    slug: "htui".into(),
                    name: "htui".into(),
                    position: 0,
                },
            ],
        }
    }

    fn row(
        n: u128,
        key: &str,
        reason: WaitingReason,
        with_run: bool,
        step_label: &str,
        text: &str,
        since: DateTime<Utc>,
    ) -> WaitingRow {
        let (prefix, number) = key.rsplit_once('-').unwrap_or((key, "0"));
        WaitingRow {
            subject: WaitingSubject::Item {
                item: ItemId::from_uuid(Uuid::from_u128(0x100 + n)),
                item_key: key.into(),
                key_prefix: prefix.into(),
                key_number: number.parse().unwrap_or_default(),
            },
            project: project(0x10),
            display_key: key.into(),
            run: with_run.then(|| RunId::from_uuid(Uuid::from_u128(0x200 + n))),
            step: (!step_label.is_empty()).then(|| StepId::from_uuid(Uuid::from_u128(0x300 + n))),
            step_label: step_label.into(),
            reason,
            text: text.into(),
            since,
        }
    }

    /// One row per reason, a Reopen row among them; the `collect` row third, so `status_answer`'s
    /// first two rows stay the gate and the failed judge.
    fn nine_rows() -> Vec<WaitingRow> {
        vec![
            row(
                1,
                "MOD-4",
                WaitingReason::Gate,
                true,
                "prd 0.1",
                "approve the PRD",
                demo_at(2, 6),
            ),
            row(
                2,
                "MOD-5",
                WaitingReason::JudgeFailed,
                true,
                "research 0.1/j",
                "no candidate passes - pick a candidate",
                demo_at(2, 7),
            ),
            row(
                8,
                "MOD-11",
                WaitingReason::Collect,
                true,
                "collect branch",
                "`htui` needs your confirmation, rewrites htui/item/MOD-11 at 0a1b2c3: .envrc; \
                 `web` ready to collect",
                demo_at(2, 3),
            ),
            row(
                3,
                "MOD-6",
                WaitingReason::Selection,
                true,
                "research 0.1/1",
                "awaits selection",
                demo_at(2, 5),
            ),
            row(
                4,
                "MOD-7",
                WaitingReason::Unblock,
                false,
                "",
                "blocked, no active run: u reopens it",
                demo_at(1, 0),
            ),
            row(
                7,
                "MOD-10",
                WaitingReason::Landing,
                true,
                "",
                "`htui` (push to main): non_fast_forward: main moved - u retries the landing",
                demo_at(2, 4),
            ),
            row(
                9,
                "MOD-12",
                WaitingReason::CloseOut,
                true,
                "",
                "finished: close it out",
                demo_at(2, 2),
            ),
            row(
                5,
                "MOD-8",
                WaitingReason::Interrupted,
                true,
                "build 0.2",
                "interrupted",
                demo_at(2, 5),
            ),
            row(
                6,
                "MOD-9",
                WaitingReason::Permission,
                true,
                "prd 0.1",
                "Bash: cargo test",
                demo_at(2, 23) + chrono::Duration::seconds(3_507),
            ),
            row(
                9,
                "MOD-12",
                WaitingReason::Draft(DRAFT_1),
                true,
                "implement 0.1",
                "draft:1 · agy · FEAT · Split the parser",
                demo_at(2, 8),
            ),
        ]
    }

    fn view(rows: Vec<WaitingRow>) -> WaitingView {
        WaitingView {
            working: 1,
            rows,
            permissions_known: true,
            offline: false,
        }
    }

    fn status_answer() -> Answer {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let rows = nine_rows().into_iter().take(2).collect();
        let this_box = BoxDoc {
            id: BoxId::from_uuid(Uuid::from_u128(0xb0)),
            hostname: "desk".into(),
            registered: true,
        };
        Answer {
            kind: Kind::Status,
            outcome: Outcome::Status(status_body(&target, &view(rows), Some(this_box))),
        }
    }

    fn failed(kind: Kind, failure: Failure) -> Answer {
        Answer {
            kind,
            outcome: Outcome::Failed(failure),
        }
    }

    fn search(index: IndexAnswer) -> Answer {
        Answer {
            kind: Kind::Search,
            outcome: Outcome::Search(SearchAnswer {
                query: "closed items".into(),
                decisions: false,
                index,
                unavailable: Vec::new(),
                cause: None,
            }),
        }
    }

    /// As `concepts.rs`' `tests::hit`.
    fn hit(point_type: PointType, document: Option<&str>) -> Hit {
        Hit {
            point_type,
            owner: Owner::Item(ItemId(Uuid::nil())),
            project_id: ProjectId::default(),
            key: "ANA-11".into(),
            document: document.map(|kind| (DocumentId(Uuid::nil()), kind.to_owned())),
            resolution: None,
            state: None,
            score: 0.5,
            snippet: "a decision is a closed item".into(),
            about: None,
        }
    }

    fn two_hits() -> Vec<Hit> {
        vec![
            Hit {
                score: 0.731,
                ..hit(PointType::Item, None)
            },
            Hit {
                key: "MOD-34".into(),
                resolution: Some(Resolution::Done),
                snippet: "the concepts index".into(),
                ..hit(PointType::Document, Some("prd"))
            },
        ]
    }

    fn pretty(answer: &Answer) -> String {
        envelope_text(answer, true)
    }

    fn unreachable() -> HeadlessError {
        HeadlessError::Store(StoreError::Unreachable("connection refused".into()))
    }

    #[test]
    fn status_document_pins_every_field() {
        insta::assert_snapshot!("status_online", pretty(&status_answer()));
    }

    #[test]
    fn status_document_without_workspace_or_box() {
        let target = first_workspace(&[]);
        let body = status_body(&target, &WaitingView::default(), None);
        let answer = Answer {
            kind: Kind::Status,
            outcome: Outcome::Status(body),
        };
        insta::assert_snapshot!("status_no_workspace_no_box", pretty(&answer));
    }

    #[test]
    fn waiting_document_has_one_row_per_reason() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let answer = Answer {
            kind: Kind::Waiting,
            outcome: Outcome::Waiting(waiting_body(&target, &view(nine_rows()), now(), &keys())),
        };
        let json: serde_json::Value =
            serde_json::from_str(&pretty(&answer)).expect("the answer is JSON");
        let close_out = json["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["item_key"] == "MOD-12")
            .expect("the close-out row");
        assert_eq!(close_out["reason"], "close_out");
        assert_eq!(close_out["text"], "finished: close it out");
        insta::assert_snapshot!("waiting_online", pretty(&answer));
    }

    #[test]
    fn reason_doc_covers_every_reason() {
        for reason in EVERY_REASON {
            assert_eq!(
                serde_json::to_value(ReasonDoc::from(reason)).expect("serialises"),
                serde_json::Value::String(reason.label().replace([' ', '-'], "_")),
                "{reason:?}"
            );
            assert_eq!(ReasonDoc::from(reason).label(), reason.label());
        }
    }

    /// MOD-112 M5 D11: a draft row names its draft by reference and row id; every other row
    /// carries neither key.
    #[test]
    fn waiting_json_names_the_draft() {
        let rows = nine_rows();
        let draft = rows
            .iter()
            .find(|row| matches!(row.reason, WaitingReason::Draft(_)))
            .expect("a draft row");
        let doc = serde_json::to_value(row_doc(draft, now(), &keys())).expect("serialises");
        assert_eq!(doc["reason"], "draft");
        assert_eq!(doc["draft"], "draft:1");
        assert_eq!(doc["draft_id"], Uuid::nil().to_string());

        let gate = serde_json::to_value(row_doc(&rows[0], now(), &keys())).expect("serialises");
        assert!(gate.get("draft").is_none(), "{gate}");
        assert!(gate.get("draft_id").is_none(), "{gate}");
    }

    /// MOD-118 M4 D11: a requirement draft row is a `draft` row, named by its reference and row id,
    /// and says it is `draft_of` a requirement; the item draft's bytes carry no such key.
    #[test]
    fn a_requirement_draft_row_says_draft_of_requirement() {
        let mut rows = nine_rows();
        let mut proposed = rows.pop().expect("the draft row last");
        proposed.reason = WaitingReason::RequirementDraft(DRAFT_1);
        proposed.text = "draft:1 · @platform · amend W-PLT-1 · Tighten the wording".into();

        let doc = serde_json::to_value(row_doc(&proposed, now(), &keys())).expect("serialises");
        assert_eq!(doc["reason"], "draft");
        assert_eq!(doc["draft"], "draft:1");
        assert_eq!(doc["draft_id"], Uuid::nil().to_string());
        assert_eq!(doc["draft_of"], "requirement");
        assert_eq!(
            doc["text"],
            "draft:1 · @platform · amend W-PLT-1 · Tighten the wording"
        );
    }

    /// MOD-118 M4 D11: an item draft row's JSON is the bytes it was before requirement drafts, and
    /// no other row carries `draft_of` either.
    #[test]
    fn an_item_draft_row_s_json_is_unchanged() {
        let rows = nine_rows();
        let draft = rows.last().expect("the draft row last");
        assert!(matches!(draft.reason, WaitingReason::Draft(_)));
        let doc = serde_json::to_value(row_doc(draft, now(), &keys())).expect("serialises");
        assert_eq!(
            doc,
            serde_json::json!({
                "reason": "draft",
                "item_key": "MOD-12",
                "project": "htui",
                "qualified_key": "htui:MOD-12",
                "item_id": ItemId::from_uuid(Uuid::from_u128(0x109)),
                "run_id": RunId::from_uuid(Uuid::from_u128(0x209)),
                "step_id": StepId::from_uuid(Uuid::from_u128(0x309)),
                "step": "implement 0.1",
                "draft": "draft:1",
                "draft_id": Uuid::nil().to_string(),
                "text": "draft:1 · agy · FEAT · Split the parser",
                "since": "2026-09-03T08:00:00Z",
                "age_seconds": 3_600 * 16,
            })
        );
        for other in &rows[..rows.len() - 1] {
            let doc = serde_json::to_value(row_doc(other, now(), &keys())).expect("serialises");
            assert!(doc.get("draft_of").is_none(), "{doc}");
        }
    }

    /// MOD-154 D7: a `status_request` row serialises `reason = "status_request"` and
    /// `status_request_id`; every other row omits `status_request_id`.
    #[test]
    fn waiting_json_names_the_status_request() {
        let rows = nine_rows();
        let sr = row(
            10,
            "MOD-13",
            WaitingReason::StatusRequest(STATUS_REQUEST_1),
            true,
            "plan 0.1",
            "request closed (done): all checks pass",
            demo_at(2, 9),
        );
        let doc = serde_json::to_value(row_doc(&sr, now(), &keys())).expect("serialises");
        assert_eq!(doc["reason"], "status_request");
        assert_eq!(doc["status_request_id"], Uuid::nil().to_string());
        assert_eq!(doc["step"], "plan 0.1");
        assert_eq!(doc["text"], "request closed (done): all checks pass");

        for other in &rows {
            let doc = serde_json::to_value(row_doc(other, now(), &keys())).expect("serialises");
            assert!(doc.get("status_request_id").is_none(), "{doc}");
        }
    }

    #[test]
    fn age_is_floored_at_zero() {
        let since = demo_at(2, 0);
        assert_eq!(age_seconds(since, since + chrono::Duration::seconds(5)), 0);
        assert_eq!(
            age_seconds(since + chrono::Duration::seconds(93), since),
            93
        );
        assert_eq!(
            rfc3339(since + chrono::Duration::milliseconds(1_500)).len(),
            20
        );
        assert!(rfc3339(since).ends_with('Z'), "{}", rfc3339(since));
    }

    #[test]
    fn age_text_names_the_largest_unit() {
        assert_eq!(age_text(42), "42s");
        assert_eq!(age_text(5 * 60 + 59), "5m");
        assert_eq!(age_text(3 * 3_600), "3h");
        assert_eq!(age_text(2 * 86_400 + 1), "2d");
    }

    #[test]
    fn failure_documents_carry_store_and_code() {
        let offline = failed(Kind::Status, Failure::from_connect(unreachable()));
        insta::assert_snapshot!("offline_unreachable", pretty(&offline));
        let no_dsn = failed(
            Kind::Waiting,
            Failure::refused(ErrorCode::NoDsn, concepts::NO_DSN),
        );
        insta::assert_snapshot!("refused_no_dsn", pretty(&no_dsn));
        let read = failed(
            Kind::Status,
            Failure::from_read(&StoreError::Backend("XX000: planted".into())),
        );
        insta::assert_snapshot!("error_read_failed", pretty(&read));
    }

    #[test]
    fn search_documents_by_index_state() {
        insta::assert_snapshot!(
            "search_online",
            pretty(&search(IndexAnswer::Hits(two_hits())))
        );
        insta::assert_snapshot!("search_index_empty", pretty(&search(IndexAnswer::Empty)));
        insta::assert_snapshot!(
            "search_index_offline",
            pretty(&search(IndexAnswer::Offline(
                "cannot reach Qdrant: qdrant: collection exists: transport error".into()
            )))
        );
        insta::assert_snapshot!(
            "search_index_refused",
            pretty(&search(IndexAnswer::Refused(format!(
                "{EMBEDDER_MISMATCH}: collection `htui_concepts` holds vectors from hash/384"
            ))))
        );
        insta::assert_snapshot!(
            "search_index_qdrant_refused",
            pretty(&search(IndexAnswer::AccessRefused(format!(
                "{QDRANT_REFUSED}: collection exists: Error in the response: The request does not \
                 have valid authentication credentials Invalid api-key; check the Qdrant API key \
                 in Settings > Qdrant"
            ))))
        );
    }

    /// MOD-112 M3 D12: a note hit names its author in `by`; a transcript hit the event's role,
    /// its step's phase and its kind. Each is `null` on the other hits.
    #[test]
    fn search_json_carries_by_phase_and_event_kind() {
        use htui_core::model::{EventKind, EventRole, NoteId};
        use htui_store::vector::HitAbout;
        use serde_json::{Value::Null, json};

        let note = |by_step: Option<StepId>| Hit {
            owner: Owner::Note(NoteId(Uuid::nil())),
            about: Some(HitAbout::Note {
                item: ItemId(Uuid::nil()),
                by_step,
            }),
            ..hit(PointType::Note, None)
        };
        let transcript = Hit {
            owner: Owner::Step(StepId(Uuid::nil())),
            about: Some(HitAbout::Transcript {
                item: ItemId(Uuid::nil()),
                run: RunId(Uuid::nil()),
                step: StepId(Uuid::nil()),
                phase: "implement".into(),
                seq: 4,
                kind: EventKind::AssistantText,
                role: EventRole::Agent,
            }),
            ..hit(PointType::Transcript, None)
        };
        let doc = |hit: &Hit| serde_json::to_value(HitDoc::from(hit)).expect("serialises");
        let fields = |value: &serde_json::Value| {
            ["place", "by", "phase", "event_kind"].map(|field| value[field].clone())
        };
        assert_eq!(
            fields(&doc(&note(None))),
            [json!("note"), json!("person"), Null, Null]
        );
        assert_eq!(
            fields(&doc(&note(Some(StepId(Uuid::nil()))))),
            [json!("note"), json!("agent"), Null, Null]
        );
        assert_eq!(
            fields(&doc(&transcript)),
            [
                json!("transcript"),
                json!("agent"),
                json!("implement"),
                json!("assistant_text")
            ]
        );
        let item = doc(&hit(PointType::Item, None));
        assert_eq!(fields(&item), [json!("item"), Null, Null, Null]);
        for field in ["by", "phase", "event_kind"] {
            assert!(item.get(field).is_some(), "`{field}` prints as null");
        }
    }

    /// MOD-167 M1 S11: `--search-items --json` keeps `HitDoc`'s fields for a memory hit: `place`
    /// is `memory`, and `by`, `phase` and `event_kind` print as null. No new key.
    #[test]
    fn search_json_of_a_memory_hit_keeps_the_fields() {
        use htui_core::model::{MemoryEntryId, MemoryKind, MemoryScope, MemorySource};
        use htui_store::vector::HitAbout;
        use serde_json::{Value::Null, json};

        let memory = Hit {
            owner: Owner::Memory(MemoryEntryId(Uuid::nil())),
            key: "htui".into(),
            about: Some(HitAbout::Memory {
                kind: MemoryKind::Gotcha,
                scope: MemoryScope::Project,
                source: MemorySource::Person,
                trust: "person-written".into(),
                subject: "Qdrant create flakes".into(),
                body: "Retry the create once under load.".into(),
            }),
            ..hit(PointType::Memory, None)
        };
        let value = serde_json::to_value(HitDoc::from(&memory)).expect("serialises");
        assert_eq!(
            ["key", "place", "by", "phase", "event_kind", "document_kind"]
                .map(|field| value[field].clone()),
            [json!("htui"), json!("memory"), Null, Null, Null, Null]
        );
        let item =
            serde_json::to_value(HitDoc::from(&hit(PointType::Item, None))).expect("serialises");
        let keys = |value: &serde_json::Value| {
            value
                .as_object()
                .expect("an object")
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&value), keys(&item), "no new key");
    }

    #[test]
    fn exit_codes_follow_d3() {
        assert_eq!(status_answer().exit_code(), 0);
        assert_eq!(
            failed(Kind::Status, Failure::from_connect(unreachable())).exit_code(),
            3
        );
        let refused = Failure::refused(ErrorCode::UnknownProject, "no project");
        assert_eq!(failed(Kind::Waiting, refused).exit_code(), 2);
        let error = Failure::from_read(&StoreError::Backend("boom".into()));
        assert_eq!(failed(Kind::Status, error).exit_code(), 1);
        assert_eq!(search(IndexAnswer::Hits(two_hits())).exit_code(), 0);
        assert_eq!(search(IndexAnswer::Empty).exit_code(), 0);
        assert_eq!(search(IndexAnswer::Offline("o".into())).exit_code(), 3);
        assert_eq!(search(IndexAnswer::Refused("r".into())).exit_code(), 2);
        assert_eq!(
            search(IndexAnswer::AccessRefused("a".into())).exit_code(),
            2
        );
        assert_eq!(search(IndexAnswer::Failed("f".into())).exit_code(), 1);
        assert_eq!(StateExit::Offline(String::new()).code(), 3);
        assert_eq!(StateExit::Refused(String::new()).code(), 2);
        assert_eq!(StateExit::Failed(String::new()).code(), 1);
    }

    /// A-8: only an unreachable server is offline; every other connect refusal is refused/2, with
    /// `headless_refusal`'s sentence.
    #[test]
    fn connect_failures_map_to_codes() {
        type Case = (fn() -> HeadlessError, StoreState, ErrorCode);
        let cases: [Case; 5] = [
            (unreachable, StoreState::Offline, ErrorCode::Unreachable),
            (
                || HeadlessError::Store(StoreError::Backend("28P01: password failed".into())),
                StoreState::Refused,
                ErrorCode::StoreRefused,
            ),
            (
                || HeadlessError::Store(StoreError::Backend("the schema is newer".into())),
                StoreState::Refused,
                ErrorCode::StoreRefused,
            ),
            (
                || HeadlessError::MigrationsPending(3),
                StoreState::Refused,
                ErrorCode::MigrationsPending,
            ),
            (
                || HeadlessError::BelowTarget {
                    ours: "0.1.0".into(),
                    target: "999.0.0".into(),
                },
                StoreState::Refused,
                ErrorCode::BelowTarget,
            ),
        ];
        for (err, store, code) in cases {
            let failure = Failure::from_connect(err());
            assert_eq!(failure.store, store, "{failure:?}");
            assert_eq!(failure.error.code, code, "{failure:?}");
            assert_eq!(
                failure.error.message,
                format!("{:#}", concepts::headless_refusal(err()))
            );
        }
        assert!(
            Failure::from_connect(unreachable())
                .error
                .message
                .starts_with("cannot reach Postgres")
        );
    }

    #[test]
    fn emit_writes_one_parsable_line_and_survives_a_closed_pipe() {
        for answer in [status_answer(), search(IndexAnswer::Hits(two_hits()))] {
            let mut out = Vec::new();
            emit(&mut out, &answer, true).expect("exit 0");
            let text = String::from_utf8(out).expect("UTF-8");
            assert!(text.ends_with('\n'), "{text}");
            assert_eq!(text.matches('\n').count(), 1, "{text}");
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            assert_eq!(parsed, document(&answer));
        }
        let broken = || Failing(std::io::ErrorKind::BrokenPipe);
        emit(&mut broken(), &status_answer(), true).expect("a closed pipe is not an error");
        emit(&mut broken(), &status_answer(), false).expect("nor in human mode");
        let offline = failed(Kind::Status, Failure::from_connect(unreachable()));
        assert!(matches!(
            emit(&mut broken(), &offline, true),
            Err(StateExit::Offline(_))
        ));
        assert!(matches!(
            emit(
                &mut Failing(std::io::ErrorKind::Other),
                &status_answer(),
                true
            ),
            Err(StateExit::Failed(_))
        ));
        // Human mode, a failure: nothing on stdout, the sentence in the exit.
        let mut out = Vec::new();
        let Err(StateExit::Offline(sentence)) = emit(&mut out, &offline, false) else {
            panic!("offline is exit 3");
        };
        assert!(out.is_empty(), "{out:?}");
        assert!(sentence.starts_with("cannot reach Postgres"), "{sentence}");
    }

    /// Review R1 L10: the text is pure; the notes come back beside it for the caller's stderr.
    #[test]
    fn human_text_returns_its_notes_and_prints_nothing() {
        let (text, note) = human_text(&search(IndexAnswer::Hits(Vec::new())));
        assert_eq!(text, "");
        assert_eq!(
            note,
            ["no matches (run `htui --index-items` if the index is empty)"]
        );
        let (text, note) = human_text(&search(IndexAnswer::Empty));
        assert_eq!(text, "");
        assert_eq!(note, ["the index is empty; run `htui --index-items`"]);
        let (text, note) = human_text(&search(IndexAnswer::Hits(two_hits())));
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(note.is_empty(), "{note:?}");
        assert!(human_text(&status_answer()).1.is_empty());
    }

    /// `search(index)` with `unavailable` naming workspaces whose collection was not read.
    fn search_missing(index: IndexAnswer, unavailable: &[&str]) -> Answer {
        let mut answer = search(index);
        if let Outcome::Search(search) = &mut answer.outcome {
            search.unavailable = unavailable.iter().map(|&slug| slug.to_owned()).collect();
        }
        answer
    }

    /// MOD-159 M1 plan D9: a search that read some workspaces' collections and not others names
    /// the others in `unavailable`; with none to name the field is absent, so a document is what
    /// it was before.
    #[test]
    fn a_search_document_names_unavailable_workspaces_and_omits_an_empty_list() {
        let partial = document(&search_missing(
            IndexAnswer::Hits(two_hits()),
            &["platform", "lone"],
        ));
        assert_eq!(partial["index"], "online");
        assert_eq!(
            partial["unavailable"],
            serde_json::json!(["platform", "lone"])
        );
        assert_eq!(
            search_missing(IndexAnswer::Hits(two_hits()), &["platform"]).exit_code(),
            0,
            "a workspace not read is no failure"
        );
        let whole = document(&search(IndexAnswer::Hits(two_hits())));
        assert!(whole.get("unavailable").is_none(), "{whole}");
        let empty = document(&search(IndexAnswer::Empty));
        assert!(empty.get("unavailable").is_none(), "{empty}");
    }

    /// D9: the human output says the same on stderr, after the search's own note, the slugs
    /// stripped of control characters like every stored text printed.
    #[test]
    fn human_text_names_unavailable_workspaces_on_stderr() {
        let (text, notes) = human_text(&search_missing(
            IndexAnswer::Hits(two_hits()),
            &["platform", "lo\u{1b}ne"],
        ));
        assert_eq!(text.lines().count(), 2, "{text}");
        assert_eq!(
            notes,
            ["knowledge search unavailable for workspace(s): platform, lone"]
        );
        let (_, notes) = human_text(&search_missing(
            IndexAnswer::Hits(Vec::new()),
            &["platform"],
        ));
        assert_eq!(
            notes,
            [
                "no matches (run `htui --index-items` if the index is empty)",
                "knowledge search unavailable for workspace(s): platform",
            ]
        );
    }

    /// MOD-159 M1 R2: a workspace that failed while others answered is named with why, its
    /// sentence's lead-in left out; the document keeps the slugs alone.
    #[test]
    fn the_unavailable_note_says_why_the_first_failure_failed() {
        let mut answer = search_missing(IndexAnswer::Hits(two_hits()), &["lone"]);
        if let Outcome::Search(search) = &mut answer.outcome {
            search.cause = Some(htui_core::qdrant::unavailable(
                "embedder mismatch: collection `htui_ws_1` holds vectors from hash/384",
            ));
        }
        let (_, notes) = human_text(&answer);
        assert_eq!(
            notes,
            [
                "knowledge search unavailable for workspace(s): lone (embedder mismatch: collection \
              `htui_ws_1` holds vectors from hash/384)"
            ]
        );
        let doc = document(&answer);
        assert_eq!(doc["unavailable"], serde_json::json!(["lone"]));
        assert!(
            !doc.to_string().contains("embedder mismatch"),
            "the document keeps the slugs alone: {doc}"
        );
        assert_eq!(answer.exit_code(), 0);
    }

    #[test]
    fn human_status_is_the_top_bar_line() {
        let Outcome::Status(body) = status_answer().outcome else {
            unreachable!("a status answer");
        };
        insta::assert_snapshot!("status_line", human_status(&body));
        let empty = status_body(&first_workspace(&[]), &WaitingView::default(), None);
        assert_eq!(
            human_status(&empty),
            "no workspace · no box · online · 0 working · 0 waiting"
        );
    }

    #[test]
    fn human_waiting_strips_control_characters() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let rows = vec![row(
            1,
            "MOD-\u{7}4",
            WaitingReason::Gate,
            true,
            "prd 0.1",
            "approve\u{1b}[2J the PRD",
            demo_at(2, 6),
        )];
        let text = human_waiting(&waiting_body(&target, &view(rows), now(), &keys()));
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{text:?}"
        );
        assert!(text.starts_with("MOD-4"), "{text}");
        assert!(text.contains("approve[2J the PRD"), "{text}");
        assert!(text.contains(" 18h "), "{text}");
        assert_eq!(
            human_waiting(&waiting_body(&target, &view(Vec::new()), now(), &keys())),
            "",
            "no rows, no text"
        );
    }

    /// MOD-147 D11: the key column is each row's display key, padded to the longest one (ten at
    /// least, as before).
    #[test]
    fn human_waiting_widens_the_key_column_to_the_longest_key() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let long = WaitingRow {
            display_key: "vulkan-tutorials:FEAT-2".into(),
            ..row(
                1,
                "FEAT-2",
                WaitingReason::Gate,
                true,
                "prd 0.1",
                "approve",
                demo_at(2, 6),
            )
        };
        let short = row(
            2,
            "WS-1",
            WaitingReason::Unblock,
            false,
            "",
            "blocked",
            demo_at(2, 6),
        );
        let text = human_waiting(&waiting_body(
            &target,
            &view(vec![long, short]),
            now(),
            &keys(),
        ));
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("vulkan-tutorials:FEAT-2 gate "),
            "{text}"
        );
        assert!(
            lines[1].starts_with(&format!("{:<23} unblock ", "WS-1")),
            "{text}"
        );
    }

    /// A coordinator turn's permission row (MOD-136 S9) over `owner`, whose slug `keys` names.
    fn coordinator_row(
        n: u128,
        owner: CoordinatorOwner,
        display_key: &str,
        since: DateTime<Utc>,
    ) -> WaitingRow {
        WaitingRow {
            subject: WaitingSubject::Coordinator(owner),
            project: owner.project(),
            display_key: display_key.into(),
            run: Some(RunId::from_uuid(Uuid::from_u128(0x200 + n))),
            step: Some(StepId::from_uuid(Uuid::from_u128(0x300 + n))),
            step_label: "coordinator 0.1".into(),
            reason: WaitingReason::Permission,
            text: "Bash: git status".into(),
            since,
        }
    }

    /// [`keys`] with the `htui` project called `api` and the workspace's scope row `@platform`.
    fn coordinator_keys() -> KeyQualifier {
        KeyQualifier::new([
            (project(0x10), "api".to_owned(), vec!["MOD".to_owned()]),
            (project(0x11), "agy".to_owned(), Vec::new()),
            (project(0x12), "@platform".to_owned(), Vec::new()),
        ])
    }

    /// MOD-136 S9: a coordinator row is in `coordinator_rows`, not in `rows`, so every item row
    /// keeps its bytes (it names an item, a coordinator row names its owner); an answer without
    /// one has no `coordinator_rows` key and `version` stays 1.
    #[test]
    fn a_coordinator_row_is_listed_apart_from_the_item_rows() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let keys = coordinator_keys();
        let project_owner = CoordinatorOwner::Project(project(0x10));
        let workspace_owner = CoordinatorOwner::Workspace {
            workspace: WorkspaceId::from_uuid(Uuid::from_u128(0x1)),
            scope_row: project(0x12),
        };
        let mut rows = vec![
            coordinator_row(10, workspace_owner, "@platform coordinator", demo_at(2, 22)),
            coordinator_row(11, project_owner, "api coordinator", demo_at(2, 23)),
        ];
        rows.extend(nine_rows());
        let answer = Answer {
            kind: Kind::Waiting,
            outcome: Outcome::Waiting(waiting_body(&target, &view(rows), now(), &keys)),
        };
        let json: serde_json::Value =
            serde_json::from_str(&pretty(&answer)).expect("the answer is JSON");

        assert_eq!(json["version"], 1);
        assert_eq!(
            json["coordinator_rows"],
            serde_json::json!([
                {
                    "project": "@platform",
                    "coordinator": "@platform",
                    "reason": "permission",
                    "run_id": RunId::from_uuid(Uuid::from_u128(0x20a)),
                    "step_id": StepId::from_uuid(Uuid::from_u128(0x30a)),
                    "step": "coordinator 0.1",
                    "text": "Bash: git status",
                    "since": "2026-09-03T22:00:00Z",
                    "age_seconds": 3_600 * 2,
                },
                {
                    "project": "api",
                    "coordinator": "api",
                    "reason": "permission",
                    "run_id": RunId::from_uuid(Uuid::from_u128(0x20b)),
                    "step_id": StepId::from_uuid(Uuid::from_u128(0x30b)),
                    "step": "coordinator 0.1",
                    "text": "Bash: git status",
                    "since": "2026-09-03T23:00:00Z",
                    "age_seconds": 3_600,
                },
            ])
        );
        let item_rows = json["rows"].as_array().expect("rows");
        assert_eq!(item_rows.len(), nine_rows().len(), "item rows only");
        for item in item_rows {
            assert!(item.get("coordinator").is_none(), "{item}");
            assert!(item.get("item_id").is_some(), "{item}");
        }

        let plain = serde_json::to_value(waiting_body(&target, &view(nine_rows()), now(), &keys))
            .expect("serialises");
        assert!(plain.get("coordinator_rows").is_none(), "{plain}");
    }

    /// MOD-136 S9: the human form prints a coordinator row in the same table, in the list's
    /// order, its key column the display key.
    #[test]
    fn human_waiting_prints_a_coordinator_row_in_list_order() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let owner = CoordinatorOwner::Project(project(0x10));
        let coordinator = coordinator_row(10, owner, "api coordinator", demo_at(2, 23));
        let gate = nine_rows().remove(0);

        for coordinator_first in [true, false] {
            let rows = if coordinator_first {
                vec![coordinator.clone(), gate.clone()]
            } else {
                vec![gate.clone(), coordinator.clone()]
            };
            let text = human_waiting(&waiting_body(
                &target,
                &view(rows),
                now(),
                &coordinator_keys(),
            ));
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), 2, "{text}");
            let (first, second) = if coordinator_first { (0, 1) } else { (1, 0) };
            assert!(
                lines[first].starts_with("api coordinator permission "),
                "{text}"
            );
            assert!(lines[first].contains("coordinator 0.1"), "{text}");
            assert!(
                lines[second].starts_with(&format!("{:<15} gate ", "MOD-4")),
                "the key column is as wide as the longest: {text}"
            );
        }
    }

    /// A coordinator turn's draft row (MOD-136 M2 S6): `coordinator_row`, waiting on `reason`.
    fn coordinator_draft_row(n: u128, reason: WaitingReason, text: &str) -> WaitingRow {
        WaitingRow {
            reason,
            text: text.into(),
            ..coordinator_row(
                n,
                CoordinatorOwner::Project(project(0x10)),
                "api coordinator",
                demo_at(2, 23),
            )
        }
    }

    /// MOD-136 M2 S6, F2: a coordinator turn's draft rows (an item draft's and a requirement
    /// draft's) are in `coordinator_rows` with reason `draft`, the turn's run and step, and the
    /// draft fields an item row carries (`draft`, `draft_id`, and `draft_of` on a requirement
    /// draft's alone), and in no item row; the human form prints their display key in the list's
    /// order. A permission row has none of the three, as before.
    #[test]
    fn a_coordinator_draft_row_is_listed_in_coordinator_rows() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let keys = coordinator_keys();
        let item_draft = coordinator_draft_row(
            12,
            WaitingReason::Draft(DRAFT_1),
            "draft:1 \u{b7} agy \u{b7} MOD \u{b7} Title",
        );
        let requirement_draft = coordinator_draft_row(
            13,
            WaitingReason::RequirementDraft(DRAFT_1),
            "draft:1 \u{b7} api \u{b7} new in ENT \u{b7} Why",
        );
        let mut rows = vec![item_draft, requirement_draft];
        rows.extend(nine_rows());
        let body = waiting_body(&target, &view(rows), now(), &keys);
        let answer = Answer {
            kind: Kind::Waiting,
            outcome: Outcome::Waiting(body.clone()),
        };
        let json: serde_json::Value =
            serde_json::from_str(&pretty(&answer)).expect("the answer is JSON");

        assert_eq!(json["version"], 1);
        assert_eq!(
            json["coordinator_rows"],
            serde_json::json!([
                {
                    "project": "api",
                    "coordinator": "api",
                    "reason": "draft",
                    "run_id": RunId::from_uuid(Uuid::from_u128(0x20c)),
                    "step_id": StepId::from_uuid(Uuid::from_u128(0x30c)),
                    "step": "coordinator 0.1",
                    "draft": "draft:1",
                    "draft_id": Uuid::nil().to_string(),
                    "text": "draft:1 \u{b7} agy \u{b7} MOD \u{b7} Title",
                    "since": "2026-09-03T23:00:00Z",
                    "age_seconds": 3_600,
                },
                {
                    "project": "api",
                    "coordinator": "api",
                    "reason": "draft",
                    "run_id": RunId::from_uuid(Uuid::from_u128(0x20d)),
                    "step_id": StepId::from_uuid(Uuid::from_u128(0x30d)),
                    "step": "coordinator 0.1",
                    "draft": "draft:1",
                    "draft_id": Uuid::nil().to_string(),
                    "draft_of": "requirement",
                    "text": "draft:1 \u{b7} api \u{b7} new in ENT \u{b7} Why",
                    "since": "2026-09-03T23:00:00Z",
                    "age_seconds": 3_600,
                },
            ])
        );
        let item_rows = json["rows"].as_array().expect("rows");
        assert_eq!(item_rows.len(), nine_rows().len(), "item rows only");
        for item in item_rows {
            assert!(item.get("item_id").is_some(), "{item}");
        }

        let text = human_waiting(&body);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2 + nine_rows().len(), "{text}");
        for line in &lines[..2] {
            let words: Vec<&str> = line.split_whitespace().take(3).collect();
            assert_eq!(words, ["api", "coordinator", "draft"], "{text}");
            assert!(line.contains("coordinator 0.1"), "{text}");
        }
    }

    /// MOD-147 D11: a `--json` row names its project's slug and its always-qualified key; the
    /// display key is the human form's alone.
    #[test]
    fn row_doc_carries_project_and_qualified_key() {
        let keys = KeyQualifier::new([
            (
                project(0x10),
                "htui".to_owned(),
                vec!["FEAT".to_owned(), "TOOL".to_owned()],
            ),
            (project(0x11), "agy".to_owned(), vec!["FEAT".to_owned()]),
        ]);
        let shared = WaitingRow {
            display_key: keys.display(project(0x10), "FEAT-2"),
            ..row(
                1,
                "FEAT-2",
                WaitingReason::Gate,
                true,
                "prd 0.1",
                "approve",
                demo_at(2, 6),
            )
        };
        let doc = row_doc(&shared, now(), &keys).expect("an item row");
        assert_eq!(
            (
                doc.item_key.as_str(),
                doc.project.as_str(),
                doc.qualified_key.as_str(),
                doc.display_key.as_str()
            ),
            ("FEAT-2", "htui", "htui:FEAT-2", "htui:FEAT-2")
        );
        let lone = WaitingRow {
            display_key: keys.display(project(0x10), "TOOL-1"),
            ..row(
                2,
                "TOOL-1",
                WaitingReason::Unblock,
                false,
                "",
                "blocked",
                demo_at(2, 6),
            )
        };
        let doc = row_doc(&lone, now(), &keys).expect("an item row");
        assert_eq!(doc.display_key, "TOOL-1", "a lone prefix prints bare");
        assert_eq!(doc.qualified_key, "htui:TOOL-1", "and still qualifies");
        let json = serde_json::to_value(&doc).expect("a row serialises");
        assert_eq!(json["project"], "htui");
        assert_eq!(json["qualified_key"], "htui:TOOL-1");
        assert!(json.get("display_key").is_none(), "{json}");
    }

    /// MOD-147 V5: only the whole first workspace widens to the workspace's own items; a
    /// `--project` (or `--cwd`) target names one project and lists only it.
    #[test]
    fn a_project_target_is_not_a_whole_workspace() {
        let workspaces = [workspace()];
        assert!(first_workspace(&workspaces).whole_workspace);
        assert!(
            !first_workspace(&[]).whole_workspace,
            "no workspace, no scope row"
        );
        let narrowed = project_target(&workspaces, project(0x11)).expect("listed");
        assert!(!narrowed.whole_workspace);
    }

    #[test]
    fn cwd_picks_the_deepest_checkout() {
        let (a, b) = (project(0xa), project(0xb));
        let checkouts = [
            (a, PathBuf::from("/src/mono")),
            (b, PathBuf::from("/src/mono/sub")),
        ];
        let at = |cwd: &str| project_for_cwd(Path::new(cwd), &checkouts);
        assert_eq!(at("/src/mono/sub/deep"), CwdMatch::One(b));
        assert_eq!(at("/src/mono/sub"), CwdMatch::One(b));
        assert_eq!(at("/src/mono/other"), CwdMatch::One(a));
        assert_eq!(at("/src/mono2"), CwdMatch::None);
        assert_eq!(at("/elsewhere"), CwdMatch::None);
    }

    /// MOD-145 OQ-1: the deepest workspace folder holding the path, component-wise; of two equally
    /// deep, the first listed.
    #[test]
    fn cwd_picks_the_deepest_workspace_folder() {
        let ws = |n: u128| WorkspaceId::from_uuid(Uuid::from_u128(n));
        let folders = [
            (ws(1), PathBuf::from("/home/u/workspaces/platform")),
            (ws(2), PathBuf::from("/home/u/workspaces/platform/inner")),
            (ws(3), PathBuf::from("/home/u/workspaces/platform/inner")),
        ];
        let at = |cwd: &str| workspace_for_cwd(Path::new(cwd), &folders);
        assert_eq!(at("/home/u/workspaces/platform/notes"), Some(ws(1)));
        assert_eq!(at("/home/u/workspaces/platform/inner/x"), Some(ws(2)));
        assert_eq!(at("/home/u/workspaces/platform2"), None);
        assert_eq!(at("/elsewhere"), None);
    }

    #[test]
    fn cwd_tie_between_projects_is_ambiguous() {
        let (a, b) = (project(0xa), project(0xb));
        let shared = PathBuf::from("/src/shared");
        let both = [(a, shared.clone()), (b, shared.clone())];
        assert_eq!(
            project_for_cwd(Path::new("/src/shared/x"), &both),
            CwdMatch::Ambiguous(vec![a, b])
        );
        let twice = [(a, shared.clone()), (a, shared)];
        assert_eq!(
            project_for_cwd(Path::new("/src/shared/x"), &twice),
            CwdMatch::One(a)
        );
    }

    #[cfg(unix)]
    #[test]
    fn cwd_through_a_symlink_matches_its_target() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let checkout = dir.path().join("checkout");
        std::fs::create_dir_all(checkout.join("sub")).expect("mkdir");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&checkout, &link).expect("symlink");
        let a = project(0xa);
        // As `SetRepoPath` stores it: canonical.
        let stored = std::fs::canonicalize(&checkout).expect("resolves");
        let checkouts = checkouts(vec![(a, stored.display().to_string())]);
        let cwd = std::fs::canonicalize(link.join("sub")).expect("resolves");
        assert_eq!(project_for_cwd(&cwd, &checkouts), CwdMatch::One(a));
    }

    /// Review R1 L8: stored checkouts are compared as written, never resolved on disk, so a path
    /// that is gone, or on a mount that would block, costs nothing and holds no `cwd`.
    #[test]
    fn cwd_compares_stored_paths_as_written() {
        let (a, b) = (project(0xa), project(0xb));
        let rows = vec![
            (a, "/net/dead-mount/checkout".to_owned()),
            (b, "/src/live".to_owned()),
        ];
        let checkouts = checkouts(rows);
        assert_eq!(
            checkouts,
            [
                (a, PathBuf::from("/net/dead-mount/checkout")),
                (b, PathBuf::from("/src/live")),
            ],
            "kept as written, nothing resolved"
        );
        assert_eq!(
            project_for_cwd(Path::new("/src/live/sub"), &checkouts),
            CwdMatch::One(b)
        );
        assert_eq!(
            project_for_cwd(Path::new("/net/dead-mount2"), &checkouts),
            CwdMatch::None
        );
    }

    #[cfg(windows)]
    #[test]
    fn cwd_windows_verbatim_paths_compare() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let checkout = dir.path().join("Checkout");
        std::fs::create_dir_all(checkout.join("Sub")).expect("mkdir");
        let stored = std::fs::canonicalize(&checkout).expect("resolves");
        assert!(
            stored.display().to_string().starts_with(r"\\?\"),
            "{}",
            stored.display()
        );
        let a = project(0xa);
        let checkouts = checkouts(vec![(a, stored.display().to_string())]);
        let typed = checkout.join("Sub").display().to_string().to_uppercase();
        let cwd = std::fs::canonicalize(typed).expect("resolves case-insensitively");
        assert_eq!(project_for_cwd(&cwd, &checkouts), CwdMatch::One(a));
    }

    #[test]
    fn first_workspace_orders_projects_by_position_and_project_target_narrows() {
        let workspaces = [workspace()];
        let target = first_workspace(&workspaces);
        let slugs: Vec<_> = target.projects.iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, ["htui", "agy"]);
        assert_eq!(target.scope.project_ids, [project(0x10), project(0x11)]);
        let narrowed = project_target(&workspaces, project(0x11)).expect("listed");
        assert_eq!(narrowed.scope.project_ids, [project(0x11)]);
        assert_eq!(narrowed.scope.workspace_id, workspaces[0].workspace_id);
        assert!(project_target(&workspaces, project(0x99)).is_none());
    }

    #[test]
    fn context_debug_never_prints_the_dsn() {
        let ctx = Context {
            dsn: "postgres://u:SENTINEL@db/htui",
            identity: None,
            now: now(),
            connect_timeout: Duration::from_secs(1),
        };
        assert!(!format!("{ctx:?}").contains("SENTINEL"));
    }
}
