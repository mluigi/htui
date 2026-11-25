//! What `requirement_propose` checks before it writes a requirement draft (MOD-118 M4 D6, ANA-36
//! §5 #15, `R-AGT-8`): four kinds of change an agent proposes and a person decides, each checked
//! here in one fixed order, each refusal one sentence.
//!
//! The checks live in htui-core, free of MCP types, so MOD-136's coordinator shares them. The
//! order, which a test pins by name:
//!
//! 1. the arguments: the kind, the fields the kind takes, the ones it needs, the priorities;
//! 2. text that is blank;
//! 3. the caps (the caller scrubs every text first, [`Proposal::texts_mut`]);
//! 4. the reach: a scope or part project, a key, `refines`;
//! 5. the area;
//! 6. the refines rules, in the order both stores' mint runs them: outside reach, the child's
//!    area, then (split only, before them) what a split may refine;
//! 7. a withdrawn target, refined requirement or split parent;
//! 8. a version that is not the head's.
//!
//! The store's own checks come last (D5): the cap on drafts, the fence. The proposal never
//! re-derives what the accept's mint decides: a project that is in the reach but, with the reach
//! spanning several workspaces, perhaps not in the parent's workspace is left to that mint.

use uuid::Uuid;

use super::ReadRefusal;
use super::requirement::resolve_requirement;
use crate::model::{
    DraftId, NewRequirementDraft, NewRequirementDraftPart, Priority, ProjectId,
    REQUIREMENT_DRAFT_PARTS_MAX, REQUIREMENT_DRAFT_TEXT_MAX, REQUIREMENT_DRAFT_WHY_MAX,
    ReachProject, ReadReach, Requirement, RequirementArea, RequirementDraftOp, RequirementState,
    StepId, WorkspaceId,
};
use crate::prompt::render::one_line_title;
use crate::store::{
    StoreError, WorkerStore, requirement_child_area, requirement_refines_outside_reach,
    requirement_withdrawn,
};

/// Why a proposal is not written. The tool maps each to its refusal prefix.
#[derive(Debug, thiserror::Error)]
pub enum ProposeRefusal {
    /// An argument the proposal cannot take.
    #[error("invalid arguments: {0}")]
    Invalid(String),
    /// A project, key or requirement outside the reach, or missing: the three read alike.
    #[error("out of scope: {0}")]
    OutOfScope(String),
    /// A well-formed proposal the requirements refuse: too long, a stale version, a withdrawn
    /// target, a refinement the model does not allow.
    #[error("refused: {0}")]
    Refused(String),
    /// The store failed.
    #[error("store unavailable: {0}")]
    Store(#[from] StoreError),
}

impl From<ReadRefusal> for ProposeRefusal {
    fn from(refusal: ReadRefusal) -> Self {
        match refusal {
            ReadRefusal::OutOfScope(what) => Self::OutOfScope(what),
            ReadRefusal::Invalid(what) => Self::Invalid(what),
            ReadRefusal::Store(err) => Self::Store(err),
        }
    }
}

/// One part of a `split`, as the agent wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalPart {
    /// The project the requirement lives in, by reach slug.
    pub project: String,
    /// The area code, in that project.
    pub area: String,
    /// The proposed body.
    pub body: String,
    /// The proposed rationale; empty when omitted.
    pub rationale: Option<String>,
    /// `must` or `later`; `must` when omitted.
    pub priority: Option<String>,
}

/// `requirement_propose`'s arguments, decoded: the slug and key strings the agent wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proposal {
    /// `new`, `amend`, `withdraw` or `split`.
    pub kind: String,
    /// Why the agent proposes it.
    pub why: String,
    /// The requirement an `amend` or `withdraw` changes, or a `split` splits.
    pub key: Option<String>,
    /// The version of `key` the agent read.
    pub version: Option<i32>,
    /// A `new`'s scope: a reach slug, `@ws` for the workspace; the reach's home when omitted.
    pub scope: Option<String>,
    /// A `new`'s area code in its scope.
    pub area: Option<String>,
    /// The requirement a `new` refines.
    pub refines: Option<String>,
    /// A `new`'s body, or an `amend`'s.
    pub body: Option<String>,
    /// A `new`'s rationale, or an `amend`'s.
    pub rationale: Option<String>,
    /// A `new`'s priority, or an `amend`'s: `must` or `later`.
    pub priority: Option<String>,
    /// A `split`'s parts.
    pub parts: Option<Vec<ProposalPart>>,
}

/// `text` as a refusal echoes it: its first line, cut at 100 bytes.
fn shown(text: &str) -> String {
    one_line_title(text)
}

fn invalid(what: impl Into<String>) -> ProposeRefusal {
    ProposeRefusal::Invalid(what.into())
}

fn refused(what: impl Into<String>) -> ProposeRefusal {
    ProposeRefusal::Refused(what.into())
}

/// The priority `text` names, `Must` when the agent named none. A text that is neither `must`
/// nor `later` was refused in [`Proposal::check_arguments`].
fn priority_of(text: Option<&str>) -> Priority {
    text.and_then(|text| text.parse().ok())
        .unwrap_or(Priority::Must)
}

impl Proposal {
    /// Rules 1 and 2: the kind, what it takes, what it needs, the priorities and the blank
    /// texts. The kind it names, when the arguments are sound.
    ///
    /// # Errors
    /// [`ProposeRefusal::Invalid`] in the order above.
    pub fn check_arguments(&self) -> Result<RequirementDraftOp, ProposeRefusal> {
        let op: RequirementDraftOp = self.kind.parse().map_err(|_| {
            invalid(format!(
                "kind is new, amend, withdraw or split, not {}",
                shown(&self.kind)
            ))
        })?;
        let takes: &[&str] = match op {
            RequirementDraftOp::New => {
                &["scope", "area", "refines", "body", "rationale", "priority"]
            }
            RequirementDraftOp::Amend => &["key", "version", "body", "rationale", "priority"],
            RequirementDraftOp::Withdraw => &["key", "version"],
            RequirementDraftOp::Split => &["key", "parts"],
        };
        let given = [
            ("key", self.key.is_some()),
            ("version", self.version.is_some()),
            ("scope", self.scope.is_some()),
            ("area", self.area.is_some()),
            ("refines", self.refines.is_some()),
            ("body", self.body.is_some()),
            ("rationale", self.rationale.is_some()),
            ("priority", self.priority.is_some()),
            ("parts", self.parts.is_some()),
        ];
        if let Some((name, _)) = given
            .iter()
            .find(|(name, present)| *present && !takes.contains(name))
        {
            return Err(invalid(format!("{op} does not take {name}")));
        }
        let needs = match op {
            RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => {
                (self.key.is_none() || self.version.is_none()).then_some("key and version")
            }
            RequirementDraftOp::Split => {
                (self.key.is_none() || self.parts.is_none()).then_some("key and parts")
            }
            RequirementDraftOp::New => self.body.is_none().then_some("body"),
        };
        if let Some(needs) = needs {
            return Err(invalid(format!("{op} needs {needs}")));
        }
        if let Some(version) = self.version.filter(|version| *version < 1) {
            return Err(invalid(format!("version is 1 or more, not {version}")));
        }
        if op == RequirementDraftOp::Amend
            && self.body.is_none()
            && self.rationale.is_none()
            && self.priority.is_none()
        {
            return Err(invalid(
                "amend needs a body, a rationale or a priority to change",
            ));
        }
        let parts = self.parts.as_deref().unwrap_or_default();
        if op == RequirementDraftOp::Split
            && !(1..=REQUIREMENT_DRAFT_PARTS_MAX).contains(&parts.len())
        {
            return Err(invalid(format!(
                "split needs 1 to {REQUIREMENT_DRAFT_PARTS_MAX} parts, not {}",
                parts.len()
            )));
        }
        let priorities = std::iter::once(("priority".to_owned(), self.priority.as_deref())).chain(
            parts
                .iter()
                .enumerate()
                .map(|(at, part)| (format!("parts[{at}].priority"), part.priority.as_deref())),
        );
        for (field, text) in priorities {
            if let Some(text) = text.filter(|text| text.parse::<Priority>().is_err()) {
                return Err(invalid(format!(
                    "{field} is must or later, not {}",
                    shown(text)
                )));
            }
        }
        let blanks = std::iter::once(("why".to_owned(), Some(self.why.as_str())))
            .chain(std::iter::once(("body".to_owned(), self.body.as_deref())))
            .chain(
                parts
                    .iter()
                    .enumerate()
                    .map(|(at, part)| (format!("parts[{at}].body"), Some(part.body.as_str()))),
            );
        for (field, text) in blanks {
            if text.is_some_and(|text| text.trim().is_empty()) {
                return Err(invalid(format!("{field} is empty")));
            }
        }
        Ok(op)
    }

    /// Every text the proposal writes, to scrub before [`proposal`] reads it (I-5): the why, the
    /// body and rationale, each part's body and rationale.
    pub fn texts_mut(&mut self) -> impl Iterator<Item = &mut String> {
        std::iter::once(&mut self.why)
            .chain(self.body.as_mut())
            .chain(self.rationale.as_mut())
            .chain(
                self.parts.iter_mut().flatten().flat_map(|part| {
                    std::iter::once(&mut part.body).chain(part.rationale.as_mut())
                }),
            )
    }

    /// Rule 3: no text is past its cap.
    fn check_caps(&self) -> Result<(), ProposeRefusal> {
        let texts = [
            ("why".to_owned(), Some(&self.why), REQUIREMENT_DRAFT_WHY_MAX),
            (
                "body".to_owned(),
                self.body.as_ref(),
                REQUIREMENT_DRAFT_TEXT_MAX,
            ),
            (
                "rationale".to_owned(),
                self.rationale.as_ref(),
                REQUIREMENT_DRAFT_TEXT_MAX,
            ),
        ]
        .into_iter()
        .chain(
            self.parts
                .iter()
                .flatten()
                .enumerate()
                .flat_map(|(at, part)| {
                    [
                        (
                            format!("parts[{at}].body"),
                            Some(&part.body),
                            REQUIREMENT_DRAFT_TEXT_MAX,
                        ),
                        (
                            format!("parts[{at}].rationale"),
                            part.rationale.as_ref(),
                            REQUIREMENT_DRAFT_TEXT_MAX,
                        ),
                    ]
                }),
        );
        for (field, text, max) in texts {
            if let Some(text) = text.filter(|text| text.len() > max) {
                return Err(refused(format!(
                    "{field} is {} bytes, the limit is {max}",
                    text.len()
                )));
            }
        }
        Ok(())
    }
}

/// The reach project `slug` names, or the out-of-scope refusal in `item_create`'s words.
fn project_in<'a>(reach: &'a ReadReach, slug: &str) -> Result<&'a ReachProject, ProposeRefusal> {
    reach
        .projects
        .iter()
        .find(|known| known.slug == slug)
        .ok_or_else(|| {
            ProposeRefusal::OutOfScope(format!("project {} is not in this workspace", shown(slug)))
        })
}

/// What `project`'s areas are, as a refusal lists them.
fn areas_listing(areas: &[RequirementArea]) -> String {
    if areas.is_empty() {
        return "it has no areas yet".to_owned();
    }
    let codes: Vec<&str> = areas.iter().map(|area| area.code.as_str()).collect();
    format!("its areas: {}", codes.join(", "))
}

/// The area of `project` named `code`, in any case (rule 5).
async fn area_in<S: WorkerStore>(
    store: &S,
    project: &ReachProject,
    code: &str,
) -> Result<RequirementArea, ProposeRefusal> {
    let areas = store.requirement_areas(project.id).await?;
    match areas
        .iter()
        .find(|area| area.code.eq_ignore_ascii_case(code))
    {
        Some(area) => Ok(area.clone()),
        None => Err(invalid(format!(
            "{} has no area {}; {}",
            project.slug,
            shown(code),
            areas_listing(&areas)
        ))),
    }
}

/// The workspace `project` is the scope row of; `None` for a project.
async fn owner_workspace<S: WorkerStore>(
    store: &S,
    project: ProjectId,
) -> Result<Option<WorkspaceId>, ProposeRefusal> {
    Ok(WorkerStore::project(store, project)
        .await?
        .and_then(|row| row.owner_workspace_id))
}

/// Whether `project` is a member of `workspace`, as far as the proposal tells: a reach that spans
/// several workspaces leaves it to the accept's mint (MOD-149 D4's own refusal, shown to the
/// person), so it answers yes there.
async fn in_workspace<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    project: ProjectId,
    workspace: WorkspaceId,
) -> Result<bool, ProposeRefusal> {
    if reach.workspaces.len() > 1 {
        return Ok(true);
    }
    Ok(WorkerStore::read_reach(store, project, None)
        .await?
        .workspaces
        .contains(&workspace))
}

/// Rule 7: `row` is not withdrawn.
fn not_withdrawn(row: &Requirement) -> Result<(), ProposeRefusal> {
    if row.state == RequirementState::Withdrawn {
        return Err(refused(requirement_withdrawn(&row.key)));
    }
    Ok(())
}

/// What a proposal writes before the caller names the draft and the step: a placeholder id and
/// the nil step, which the caller replaces.
fn draft_of(op: RequirementDraftOp, project_id: ProjectId, why: String) -> NewRequirementDraft {
    NewRequirementDraft {
        id: DraftId::new(),
        op,
        project_id,
        target_id: None,
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why,
        parts: Vec::new(),
        step: StepId::from_uuid(Uuid::nil()),
    }
}

/// Checks `ask` (see the module doc for the order) and builds the draft it proposes. `id` and
/// `step` are placeholders: the caller sets both before it proposes the draft.
///
/// # Errors
/// [`ProposeRefusal`], one sentence each: invalid arguments, out of scope, refused, or the
/// store's.
pub async fn proposal<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    ask: Proposal,
) -> Result<NewRequirementDraft, ProposeRefusal> {
    let op = ask.check_arguments()?;
    ask.check_caps()?;
    match op {
        RequirementDraftOp::New => propose_new(store, reach, ask).await,
        RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => {
            propose_change(store, reach, ask, op).await
        }
        RequirementDraftOp::Split => propose_split(store, reach, ask).await,
    }
}

/// A `new`: a scope, optionally the requirement it refines, one part.
async fn propose_new<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    ask: Proposal,
) -> Result<NewRequirementDraft, ProposeRefusal> {
    let scope = match ask.scope.as_deref() {
        Some(slug) => project_in(reach, slug)?,
        None => reach
            .projects
            .first()
            .ok_or_else(|| ProposeRefusal::OutOfScope("this run has no project".to_owned()))?,
    };
    let parent = match ask.refines.as_deref() {
        Some(key) => Some(resolve_requirement(store, reach, key).await?),
        None => None,
    };
    let nested = parent
        .as_ref()
        .filter(|parent| parent.project_id == scope.id);
    let area_id = match (ask.area.as_deref(), nested) {
        (Some(code), _) => area_in(store, scope, code).await?.id,
        (None, Some(parent)) => parent.area_id,
        (None, None) => {
            let areas = store.requirement_areas(scope.id).await?;
            return Err(invalid(format!(
                "new needs an area of {}; {}",
                scope.slug,
                areas_listing(&areas)
            )));
        }
    };
    if let Some(parent) = &parent {
        match nested {
            Some(_) if parent.area_id != area_id => {
                return Err(refused(requirement_child_area(
                    &parent.key,
                    &parent.area_code,
                )));
            }
            Some(_) => {}
            None => {
                let reaches = match owner_workspace(store, parent.project_id).await? {
                    Some(workspace) => {
                        owner_workspace(store, scope.id).await?.is_none()
                            && in_workspace(store, reach, scope.id, workspace).await?
                    }
                    None => false,
                };
                if !reaches {
                    return Err(refused(requirement_refines_outside_reach(&parent.key)));
                }
            }
        }
        not_withdrawn(parent)?;
    }
    let mut draft = draft_of(RequirementDraftOp::New, scope.id, ask.why);
    draft.target_id = parent.map(|parent| parent.id);
    draft.parts = vec![NewRequirementDraftPart {
        area_id,
        body: ask.body.unwrap_or_default(),
        rationale: ask.rationale.unwrap_or_default(),
        priority: priority_of(ask.priority.as_deref()),
    }];
    Ok(draft)
}

/// An `amend` or a `withdraw`: a requirement and the version the agent read.
async fn propose_change<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    ask: Proposal,
    op: RequirementDraftOp,
) -> Result<NewRequirementDraft, ProposeRefusal> {
    let key = ask.key.as_deref().unwrap_or_default();
    let version = ask.version.unwrap_or_default();
    let target = resolve_requirement(store, reach, key).await?;
    not_withdrawn(&target)?;
    if target.version != version {
        return Err(refused(format!(
            "{} is at version {}, not {version}: read it again",
            target.key, target.version
        )));
    }
    let mut draft = draft_of(op, target.project_id, ask.why);
    draft.target_id = Some(target.id);
    draft.base_version = Some(version);
    if op == RequirementDraftOp::Amend {
        draft.body = ask.body;
        draft.rationale = ask.rationale;
        draft.priority = ask.priority.as_deref().and_then(|text| text.parse().ok());
    }
    Ok(draft)
}

/// A `split`: new project requirements refining one workspace requirement.
async fn propose_split<S: WorkerStore>(
    store: &S,
    reach: &ReadReach,
    ask: Proposal,
) -> Result<NewRequirementDraft, ProposeRefusal> {
    let key = ask.key.as_deref().unwrap_or_default();
    let parent = resolve_requirement(store, reach, key).await?;
    let asked = ask.parts.unwrap_or_default();
    let mut homes = Vec::with_capacity(asked.len());
    for part in &asked {
        homes.push(project_in(reach, &part.project)?);
    }
    let mut areas = Vec::with_capacity(asked.len());
    for (part, home) in asked.iter().zip(&homes) {
        areas.push(area_in(store, home, &part.area).await?);
    }
    let Some(workspace) = owner_workspace(store, parent.project_id).await? else {
        return Err(invalid(format!(
            "split refines a workspace requirement; {} is a project's",
            parent.key
        )));
    };
    for home in &homes {
        if owner_workspace(store, home.id).await?.is_some() {
            return Err(invalid(format!(
                "a split part is a project requirement; {} is the workspace",
                home.slug
            )));
        }
        if !in_workspace(store, reach, home.id, workspace).await? {
            return Err(refused(requirement_refines_outside_reach(&parent.key)));
        }
    }
    not_withdrawn(&parent)?;
    let mut draft = draft_of(RequirementDraftOp::Split, parent.project_id, ask.why);
    draft.target_id = Some(parent.id);
    draft.parts = asked
        .into_iter()
        .zip(areas)
        .map(|(part, area)| NewRequirementDraftPart {
            area_id: area.id,
            body: part.body,
            rationale: part.rationale.unwrap_or_default(),
            priority: priority_of(part.priority.as_deref()),
        })
        .collect();
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::ids;
    use crate::model::{
        NewRequirement, NewRequirementArea, RequirementAreaId, RequirementId, WorkspaceProject,
    };
    use crate::store::{MemStore, WriteStore};

    async fn reach(store: &MemStore, home: ProjectId, ws: Option<WorkspaceId>) -> ReadReach {
        WorkerStore::read_reach(store, home, ws)
            .await
            .expect("a fixture project")
    }

    /// `htui` recording Platform: its reach is `htui`, `@platform` and `agy`.
    async fn platform(store: &MemStore) -> ReadReach {
        reach(store, ids::PROJECT_HTUI, Some(ids::WORKSPACE_PLATFORM)).await
    }

    /// `vulkan-tutorials` recording Platform, a workspace it is no member of: its reach is
    /// itself, `@platform`, `htui` and `agy`.
    async fn vulkan_in_platform(store: &MemStore) -> ReadReach {
        reach(store, ids::PROJECT_VULKAN, Some(ids::WORKSPACE_PLATFORM)).await
    }

    fn ask(kind: &str) -> Proposal {
        Proposal {
            kind: kind.to_owned(),
            why: "the spec drifted".to_owned(),
            ..Proposal::default()
        }
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// A `new` of `body` in `scope`'s `area`.
    fn new_in(scope: &str, area: &str, body: &str) -> Proposal {
        Proposal {
            scope: some(scope),
            area: some(area),
            body: some(body),
            ..ask("new")
        }
    }

    /// An `amend` of `key` at `version`, its body replaced.
    fn amend(key: &str, version: i32) -> Proposal {
        Proposal {
            key: some(key),
            version: Some(version),
            body: some("A better body."),
            ..ask("amend")
        }
    }

    fn withdraw(key: &str, version: i32) -> Proposal {
        Proposal {
            key: some(key),
            version: Some(version),
            ..ask("withdraw")
        }
    }

    fn part(project: &str, area: &str, body: &str) -> ProposalPart {
        ProposalPart {
            project: project.to_owned(),
            area: area.to_owned(),
            body: body.to_owned(),
            rationale: None,
            priority: None,
        }
    }

    /// A `split` of `key` into `parts`.
    fn split(key: &str, parts: Vec<ProposalPart>) -> Proposal {
        Proposal {
            key: some(key),
            parts: Some(parts),
            ..ask("split")
        }
    }

    async fn refusal(store: &MemStore, reach: &ReadReach, ask: Proposal) -> String {
        match proposal(store, reach, ask).await {
            Err(refusal) => refusal.to_string(),
            Ok(draft) => panic!("expected a refusal, got {draft:?}"),
        }
    }

    async fn built(store: &MemStore, reach: &ReadReach, ask: Proposal) -> NewRequirementDraft {
        proposal(store, reach, ask)
            .await
            .unwrap_or_else(|refusal| panic!("expected a draft, got: {refusal}"))
    }

    fn new_requirement(body: &str) -> NewRequirement {
        NewRequirement {
            id: RequirementId::new(),
            body: body.to_owned(),
            rationale: String::new(),
            priority: Priority::Must,
            created_by: ids::USER,
            box_id: None,
            refines_id: None,
        }
    }

    /// Creates area `code` in `project`.
    async fn area(store: &MemStore, project: ProjectId, code: &str) -> RequirementArea {
        store
            .create_requirement_area(NewRequirementArea {
                id: RequirementAreaId::new(),
                project_id: project,
                code: code.to_owned(),
                title: code.to_owned(),
                description: String::new(),
                position: 9,
            })
            .await
            .expect("an area")
    }

    #[tokio::test]
    async fn unknown_kind_and_foreign_fields_are_invalid_arguments() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        for kind in ["delete", "", "New"] {
            assert_eq!(
                refusal(&store, &reach, ask(kind)).await,
                format!("invalid arguments: kind is new, amend, withdraw or split, not {kind}"),
                "`{kind}`"
            );
        }
        let with = |kind: &str, set: fn(&mut Proposal)| {
            let mut proposal = ask(kind);
            set(&mut proposal);
            proposal
        };
        for (proposal, expected) in [
            (
                with("withdraw", |p| {
                    p.key = some("R-ENT-1");
                    p.version = Some(2);
                    p.body = some("text");
                }),
                "withdraw does not take body",
            ),
            (
                with("withdraw", |p| p.priority = some("must")),
                "withdraw does not take priority",
            ),
            (
                with("new", |p| p.key = some("R-ENT-1")),
                "new does not take key",
            ),
            (
                with("new", |p| p.version = Some(1)),
                "new does not take version",
            ),
            (
                with("new", |p| p.parts = Some(Vec::new())),
                "new does not take parts",
            ),
            (
                with("amend", |p| p.scope = some("htui")),
                "amend does not take scope",
            ),
            (
                with("amend", |p| p.area = some("ENT")),
                "amend does not take area",
            ),
            (
                with("amend", |p| p.refines = some("R-ENT-1")),
                "amend does not take refines",
            ),
            (
                with("amend", |p| p.parts = Some(Vec::new())),
                "amend does not take parts",
            ),
            (
                with("split", |p| p.version = Some(1)),
                "split does not take version",
            ),
            (
                with("split", |p| p.body = some("text")),
                "split does not take body",
            ),
            (
                with("split", |p| p.rationale = some("")),
                "split does not take rationale",
            ),
        ] {
            // A blank why, an unknown key and a scope outside the reach are all later rules.
            let blank_why = Proposal {
                why: String::new(),
                ..proposal
            };
            assert_eq!(
                refusal(&store, &reach, blank_why).await,
                format!("invalid arguments: {expected}"),
                "{expected}"
            );
        }
    }

    #[tokio::test]
    async fn amend_needs_key_version_and_a_change() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let key_only = Proposal {
            key: some("R-ENT-1"),
            ..ask("amend")
        };
        let version_only = Proposal {
            version: Some(2),
            ..ask("withdraw")
        };
        let split_key = Proposal {
            key: some("W-PLT-1"),
            ..ask("split")
        };
        for (proposal, expected) in [
            (key_only.clone(), "amend needs key and version"),
            (version_only, "withdraw needs key and version"),
            (ask("amend"), "amend needs key and version"),
            (split_key, "split needs key and parts"),
            (ask("new"), "new needs body"),
            (
                Proposal {
                    version: Some(2),
                    ..key_only.clone()
                },
                "amend needs a body, a rationale or a priority to change",
            ),
            (
                Proposal {
                    version: Some(0),
                    ..key_only
                },
                "version is 1 or more, not 0",
            ),
            (
                split("W-PLT-1", Vec::new()),
                "split needs 1 to 8 parts, not 0",
            ),
            (
                split("W-PLT-1", vec![part("agy", "DRV", "text"); 9]),
                "split needs 1 to 8 parts, not 9",
            ),
            (
                Proposal {
                    priority: some("high"),
                    ..amend("not-a-key", 2)
                },
                "priority is must or later, not high",
            ),
            (
                split(
                    "W-PLT-1",
                    vec![
                        part("agy", "DRV", "text"),
                        ProposalPart {
                            priority: some("urgent"),
                            ..part("agy", "DRV", "text")
                        },
                    ],
                ),
                "parts[1].priority is must or later, not urgent",
            ),
        ] {
            assert_eq!(
                refusal(&store, &reach, proposal).await,
                format!("invalid arguments: {expected}"),
                "{expected}"
            );
        }
    }

    #[tokio::test]
    async fn blank_why_and_body_are_empty() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let blank_why = Proposal {
            why: " \n ".to_owned(),
            ..new_in("nowhere", "NONE", "A body.")
        };
        assert_eq!(
            refusal(&store, &reach, blank_why).await,
            "invalid arguments: why is empty",
            "before the scope, which is outside the reach"
        );
        assert_eq!(
            refusal(&store, &reach, new_in("nowhere", "NONE", "\n")).await,
            "invalid arguments: body is empty"
        );
        assert_eq!(
            refusal(
                &store,
                &reach,
                Proposal {
                    body: some(" "),
                    ..amend("R-ENT-9", 1)
                }
            )
            .await,
            "invalid arguments: body is empty",
            "an amend's blank body, before its unknown key"
        );
        assert_eq!(
            refusal(
                &store,
                &reach,
                split(
                    "R-ENT-9",
                    vec![part("agy", "DRV", "text"), part("agy", "DRV", "  ")]
                )
            )
            .await,
            "invalid arguments: parts[1].body is empty"
        );
        let blank_rationale = Proposal {
            rationale: some(""),
            ..amend("R-ENT-1", 2)
        };
        let draft = built(&store, &reach, blank_rationale).await;
        assert_eq!(
            draft.rationale.as_deref(),
            Some(""),
            "a rationale may be cleared"
        );
    }

    #[tokio::test]
    async fn a_text_over_its_cap_is_refused_before_the_reach() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let long = |bytes: usize| "x".repeat(bytes);
        let nowhere = |p: Proposal| Proposal {
            scope: some("nowhere"),
            ..p
        };
        let why = Proposal {
            why: long(2049),
            ..nowhere(new_in("", "NONE", "A body."))
        };
        assert_eq!(
            refusal(&store, &reach, why).await,
            "refused: why is 2049 bytes, the limit is 2048"
        );
        assert_eq!(
            refusal(
                &store,
                &reach,
                nowhere(new_in("", "NONE", &long(16 * 1024 + 1)))
            )
            .await,
            "refused: body is 16385 bytes, the limit is 16384"
        );
        let rationale = Proposal {
            rationale: Some(long(16 * 1024 + 1)),
            ..amend("R-ENT-9", 1)
        };
        assert_eq!(
            refusal(&store, &reach, rationale).await,
            "refused: rationale is 16385 bytes, the limit is 16384"
        );
        let parts = split(
            "R-ENT-9",
            vec![
                part("agy", "DRV", "text"),
                ProposalPart {
                    rationale: Some(long(16 * 1024 + 1)),
                    ..part("agy", "DRV", "text")
                },
            ],
        );
        assert_eq!(
            refusal(&store, &reach, parts).await,
            "refused: parts[1].rationale is 16385 bytes, the limit is 16384"
        );
        assert_eq!(
            refusal(
                &store,
                &reach,
                nowhere(new_in("", "NONE", &long(16 * 1024)))
            )
            .await,
            "out of scope: project nowhere is not in this workspace",
            "a body at the cap passes it"
        );
    }

    #[tokio::test]
    async fn a_scope_outside_the_reach_is_out_of_scope() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let outside = "out of scope: project vulkan-tutorials is not in this workspace";
        assert_eq!(
            refusal(
                &store,
                &reach,
                new_in("vulkan-tutorials", "NONE", "A body.")
            )
            .await,
            outside,
            "before the area"
        );
        let parts = split(
            "W-PLT-1",
            vec![
                part("agy", "DRV", "text"),
                part("vulkan-tutorials", "NONE", "text"),
            ],
        );
        assert_eq!(refusal(&store, &reach, parts).await, outside);
    }

    #[tokio::test]
    async fn an_unknown_key_reads_as_out_of_scope() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        for proposal in [
            amend("R-ENT-9", 1),
            withdraw("vulkan-tutorials:R-ENT-1", 1),
            split("R-ENT-9", vec![part("agy", "DRV", "text")]),
            Proposal {
                refines: some("W-NOPE-1"),
                ..new_in("htui", "ENT", "A body.")
            },
        ] {
            let key = proposal
                .key
                .clone()
                .or_else(|| proposal.refines.clone())
                .unwrap_or_default();
            assert_eq!(
                refusal(&store, &reach, proposal).await,
                format!("out of scope: {key} is not a requirement of this workspace")
            );
        }
        assert_eq!(
            refusal(&store, &reach, amend("ENT-1", 1)).await,
            "invalid arguments: ENT-1 is not a requirement key"
        );
    }

    #[tokio::test]
    async fn an_ambiguous_workspace_key_is_invalid() {
        let store = MemStore::demo();
        for scope_row in [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS] {
            let orch = area(&store, scope_row, "ORCH").await;
            store
                .mint_requirement(orch.id, new_requirement("The orchestrator runs items."))
                .await
                .expect("W-ORCH-1");
        }
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_HTUI,
                position: 5,
            })
            .await
            .expect("htui joins Graphics");
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        assert_eq!(
            refusal(&store, &reach, withdraw("W-ORCH-1", 1)).await,
            "invalid arguments: W-ORCH-1 is in several workspaces; name it as \
             @graphics:W-ORCH-1 or @platform:W-ORCH-1"
        );
        let draft = built(&store, &reach, withdraw("@platform:W-ORCH-1", 1)).await;
        assert_eq!(draft.project_id, ids::PROJECT_SCOPE_PLATFORM);
    }

    #[tokio::test]
    async fn an_unknown_area_lists_the_areas() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        for (scope, listing) in [("htui", "ENT, STO"), ("agy", "DRV"), ("@platform", "PLT")] {
            assert_eq!(
                refusal(&store, &reach, new_in(scope, "XYZ", "A body.")).await,
                format!("invalid arguments: {scope} has no area XYZ; its areas: {listing}")
            );
        }
        let no_area = Proposal {
            area: None,
            ..new_in("htui", "", "A body.")
        };
        assert_eq!(
            refusal(&store, &reach, no_area).await,
            "invalid arguments: new needs an area of htui; its areas: ENT, STO"
        );
        let parts = split("W-PLT-1", vec![part("agy", "ZZZ", "text")]);
        assert_eq!(
            refusal(&store, &reach, parts).await,
            "invalid arguments: agy has no area ZZZ; its areas: DRV",
            "before the refines rules"
        );
        let vulkan = reach_of_vulkan(&store).await;
        assert_eq!(
            refusal(
                &store,
                &vulkan,
                new_in("vulkan-tutorials", "DRV", "A body.")
            )
            .await,
            "invalid arguments: vulkan-tutorials has no area DRV; it has no areas yet"
        );
        let lower = built(&store, &reach, new_in("agy", "drv", "A body.")).await;
        assert_eq!(
            lower.parts[0].area_id,
            ids::AREA_DRV,
            "an area code in any case"
        );
    }

    /// `vulkan-tutorials` in its own workspace, Graphics.
    async fn reach_of_vulkan(store: &MemStore) -> ReadReach {
        reach(store, ids::PROJECT_VULKAN, Some(ids::WORKSPACE_GRAPHICS)).await
    }

    #[tokio::test]
    async fn a_withdrawn_target_is_refused() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        // R-ENT-2 and W-PLT-1.1 are both at version 1; withdrawn, each is at version 2.
        store
            .withdraw_requirement(ids::REQ_ENT_2, 1, ids::HTUI_FEAT_3, ids::USER, None)
            .await
            .expect("R-ENT-2 is withdrawn");
        store
            .withdraw_requirement(ids::REQ_PLT_1_1, 1, ids::HTUI_FEAT_3, ids::USER, None)
            .await
            .expect("W-PLT-1.1 is withdrawn");
        let refused = "refused: requirement R-ENT-2 is withdrawn";
        assert_eq!(
            refusal(&store, &reach, amend("R-ENT-2", 1)).await,
            refused,
            "before the version, which is 2 now"
        );
        assert_eq!(
            refusal(&store, &reach, withdraw("R-ENT-2", 1)).await,
            refused
        );
        let refining = Proposal {
            refines: some("R-ENT-2"),
            ..new_in("htui", "ENT", "A body.")
        };
        assert_eq!(refusal(&store, &reach, refining).await, refused);
        assert_eq!(
            refusal(
                &store,
                &reach,
                split("W-PLT-1.1", vec![part("agy", "DRV", "text")])
            )
            .await,
            "refused: requirement W-PLT-1.1 is withdrawn"
        );
    }

    #[tokio::test]
    async fn a_stale_version_is_refused_with_the_head() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        assert_eq!(
            refusal(&store, &reach, amend("R-ENT-1", 1)).await,
            "refused: R-ENT-1 is at version 2, not 1: read it again"
        );
        assert_eq!(
            refusal(&store, &reach, withdraw("R-ENT-1", 3)).await,
            "refused: R-ENT-1 is at version 2, not 3: read it again"
        );
        let draft = built(&store, &reach, amend("R-ENT-1", 2)).await;
        assert_eq!(draft.base_version, Some(2));
    }

    #[tokio::test]
    async fn a_split_of_a_project_requirement_is_invalid() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        assert_eq!(
            refusal(
                &store,
                &reach,
                split("R-ENT-1", vec![part("agy", "DRV", "text")])
            )
            .await,
            "invalid arguments: split refines a workspace requirement; R-ENT-1 is a project's"
        );
    }

    #[tokio::test]
    async fn a_split_part_in_a_scope_row_or_outside_the_workspace_is_outside_reach() {
        let store = MemStore::demo();
        let platform_reach = platform(&store).await;
        let in_scope_row = split(
            "W-PLT-1",
            vec![part("agy", "DRV", "text"), part("@platform", "PLT", "text")],
        );
        assert_eq!(
            refusal(&store, &platform_reach, in_scope_row).await,
            "invalid arguments: a split part is a project requirement; @platform is the workspace"
        );

        // vulkan-tutorials is the home of this reach and no member of Platform.
        let rendering = area(&store, ids::PROJECT_VULKAN, "RND").await;
        assert_eq!(rendering.code, "RND");
        let vulkan = vulkan_in_platform(&store).await;
        let outside = format!("refused: {}", requirement_refines_outside_reach("W-PLT-1"));
        assert_eq!(
            refusal(
                &store,
                &vulkan,
                split("W-PLT-1", vec![part("vulkan-tutorials", "RND", "text")])
            )
            .await,
            outside
        );
        let across = Proposal {
            refines: some("W-PLT-1"),
            ..new_in("vulkan-tutorials", "RND", "A body.")
        };
        assert_eq!(refusal(&store, &vulkan, across).await, outside);

        // A new across owners is a project's, under a scope row's requirement.
        let into_project = Proposal {
            refines: some("agy:R-DRV-1"),
            ..new_in("htui", "ENT", "A body.")
        };
        assert_eq!(
            refusal(&store, &platform_reach, into_project).await,
            format!("refused: {}", requirement_refines_outside_reach("R-DRV-1")),
            "a project requirement is refined within its own project only"
        );
        let from_scope_row = Proposal {
            refines: some("W-PLT-1"),
            ..new_in("@platform", "PLT", "A body.")
        };
        assert_eq!(
            built(&store, &platform_reach, from_scope_row).await.op,
            RequirementDraftOp::New,
            "nested in its own scope row is no across-owners refinement"
        );
        let scope_row_under_project = Proposal {
            refines: some("agy:R-DRV-1"),
            ..new_in("@platform", "PLT", "A body.")
        };
        assert_eq!(
            refusal(&store, &platform_reach, scope_row_under_project).await,
            format!("refused: {}", requirement_refines_outside_reach("R-DRV-1"))
        );
        let in_workspace = Proposal {
            refines: some("W-PLT-1"),
            ..new_in("htui", "ENT", "A body.")
        };
        let draft = built(&store, &platform_reach, in_workspace).await;
        assert_eq!(draft.target_id, Some(ids::REQ_PLT_1));
    }

    #[tokio::test]
    async fn a_reach_of_several_workspaces_leaves_membership_to_the_mint() {
        let store = MemStore::demo();
        store
            .upsert_workspace_project(&WorkspaceProject {
                workspace_id: ids::WORKSPACE_GRAPHICS,
                project_id: ids::PROJECT_HTUI,
                position: 5,
            })
            .await
            .expect("htui joins Graphics");
        let rendering = area(&store, ids::PROJECT_VULKAN, "RND").await;
        let reach = reach(&store, ids::PROJECT_HTUI, None).await;
        assert_eq!(reach.workspaces.len(), 2);
        // vulkan-tutorials is in the reach (a Graphics member) and not in W-PLT-1's workspace:
        // the accept's mint says so, to a person.
        let draft = built(
            &store,
            &reach,
            split("W-PLT-1", vec![part("vulkan-tutorials", "RND", "text")]),
        )
        .await;
        assert_eq!(draft.parts[0].area_id, rendering.id);
    }

    #[tokio::test]
    async fn a_nested_new_in_another_area_is_refused() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        area(&store, ids::PROJECT_SCOPE_PLATFORM, "OPS").await;
        let nested = Proposal {
            refines: some("W-PLT-1"),
            ..new_in("@platform", "OPS", "A body.")
        };
        assert_eq!(
            refusal(&store, &reach, nested).await,
            "refused: a requirement nested under W-PLT-1 is minted in its area PLT"
        );
    }

    #[tokio::test]
    async fn a_nested_new_without_area_takes_the_parent_s() {
        let store = MemStore::demo();
        let reach = platform(&store).await;
        let nested = Proposal {
            area: None,
            refines: some("W-PLT-1"),
            ..new_in("@platform", "", "A body.")
        };
        let draft = built(&store, &reach, nested).await;
        assert_eq!(draft.project_id, ids::PROJECT_SCOPE_PLATFORM);
        assert_eq!(draft.target_id, Some(ids::REQ_PLT_1));
        assert_eq!(draft.parts.len(), 1);
        assert_eq!(draft.parts[0].area_id, ids::AREA_PLT);
    }

    #[tokio::test]
    async fn every_valid_kind_builds_its_draft() {
        let store = MemStore::demo();
        let reach = platform(&store).await;

        let new = Proposal {
            rationale: some("Keys are typed."),
            priority: some("later"),
            ..new_in("agy", "DRV", "A new requirement.")
        };
        let draft = built(&store, &reach, new).await;
        assert_eq!(draft.op, RequirementDraftOp::New);
        assert_eq!(draft.project_id, ids::PROJECT_AGY);
        assert_eq!(draft.target_id, None);
        assert_eq!(draft.base_version, None);
        assert_eq!(
            (draft.body, draft.rationale, draft.priority),
            (None, None, None)
        );
        assert_eq!(draft.why, "the spec drifted");
        assert_eq!(
            draft.parts,
            [NewRequirementDraftPart {
                area_id: ids::AREA_DRV,
                body: "A new requirement.".to_owned(),
                rationale: "Keys are typed.".to_owned(),
                priority: Priority::Later,
            }]
        );

        let home = Proposal {
            scope: None,
            ..new_in("", "ENT", "In the run's own project.")
        };
        let draft = built(&store, &reach, home).await;
        assert_eq!(
            draft.project_id,
            ids::PROJECT_HTUI,
            "the run's project by default"
        );
        assert_eq!(draft.parts[0].priority, Priority::Must);
        assert_eq!(draft.parts[0].rationale, "");

        let amended = Proposal {
            priority: some("later"),
            ..amend("R-ENT-1", 2)
        };
        let draft = built(&store, &reach, amended).await;
        assert_eq!(draft.op, RequirementDraftOp::Amend);
        assert_eq!(draft.project_id, ids::PROJECT_HTUI);
        assert_eq!(draft.target_id, Some(ids::REQ_ENT_1));
        assert_eq!(draft.base_version, Some(2));
        assert_eq!(draft.body.as_deref(), Some("A better body."));
        assert_eq!(draft.rationale, None);
        assert_eq!(draft.priority, Some(Priority::Later));
        assert!(draft.parts.is_empty());

        let draft = built(&store, &reach, withdraw("W-PLT-1", 1)).await;
        assert_eq!(draft.op, RequirementDraftOp::Withdraw);
        assert_eq!(draft.project_id, ids::PROJECT_SCOPE_PLATFORM);
        assert_eq!(draft.target_id, Some(ids::REQ_PLT_1));
        assert_eq!(draft.base_version, Some(1));
        assert_eq!(
            (draft.body, draft.rationale, draft.priority),
            (None, None, None)
        );

        let two = split(
            "W-PLT-1",
            vec![
                part("agy", "DRV", "The driver halts."),
                ProposalPart {
                    rationale: some("Why."),
                    priority: some("later"),
                    ..part("htui", "ENT", "The TUI halts.")
                },
            ],
        );
        let draft = built(&store, &reach, two).await;
        assert_eq!(draft.op, RequirementDraftOp::Split);
        assert_eq!(draft.project_id, ids::PROJECT_SCOPE_PLATFORM);
        assert_eq!(draft.target_id, Some(ids::REQ_PLT_1));
        assert_eq!(draft.base_version, None);
        let areas: Vec<_> = draft.parts.iter().map(|part| part.area_id).collect();
        assert_eq!(
            areas,
            [ids::AREA_DRV, ids::AREA_ENT],
            "in the order written"
        );
        assert_eq!(draft.parts[0].priority, Priority::Must);
        assert_eq!(draft.parts[1].rationale, "Why.");
        assert_eq!(draft.parts[1].priority, Priority::Later);
    }

    #[test]
    fn every_text_is_offered_to_the_scrubber() {
        let mut ask = Proposal {
            body: some("body"),
            rationale: some("rationale"),
            parts: Some(vec![
                part("agy", "DRV", "one"),
                ProposalPart {
                    rationale: some("two's why"),
                    ..part("agy", "DRV", "two")
                },
            ]),
            ..ask("split")
        };
        for text in ask.texts_mut() {
            text.make_ascii_uppercase();
        }
        assert_eq!(ask.why, "THE SPEC DRIFTED");
        assert_eq!(ask.body.as_deref(), Some("BODY"));
        assert_eq!(ask.rationale.as_deref(), Some("RATIONALE"));
        let parts = ask.parts.expect("parts");
        assert_eq!(parts[0].body, "ONE");
        assert_eq!(parts[0].rationale, None);
        assert_eq!(parts[1].body, "TWO");
        assert_eq!(parts[1].rationale.as_deref(), Some("TWO'S WHY"));
    }
}
