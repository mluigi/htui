//! The prompt preview: the store reads a run would make, one `assemble()`, and no write at all
//! (plan D102, D103).
//!
//! This is the milestone's reason to exist. MOD-4's stage 3 will build a [`PromptSpec`] from a
//! `run_step` and hand it to [`assemble`]; the preview builds **the same type** and hands it to
//! **the same function**, so the bytes a maintainer reads here are the bytes a run would produce.
//! What differs is who fills three of the fields, and plan D103's rule is that every one of those
//! is declared in `trim_record.notes` rather than silently defaulted — see [`STAND_INS`]. Inventing
//! an `input_kinds` order or pointing the excerpt walk at the process's working directory would
//! make the preview's bytes a thing no real run would ever produce, which defeats the only purpose
//! it has. Since MOD-7 milestone 4 the excerpt section is real: the roots are this box's
//! `repo_box_path` rows, the rung a run reads before its trees exist, and the pass is
//! `htui_agent::excerpt::step_pass`, the engine's own. Since MOD-9 milestone 5 the same pass
//! builds the `glob` file set, so a glob attachment fires here over that checkout (MOD-9 D124).
//! Since MOD-163 M2 the memory section is the engine's `select` over the project's live `Active`
//! entries, a declared stand-in for the snapshot a run freezes at `StartRun` (D18).
//!
//! **It writes nothing.** No `set_step_prompt`, no `prompt` event, no run. That is correctness
//! rather than caution: `set_step_prompt` writes *a step's* audit row and a preview has no step.
//!
//! **It runs off the UI task and off the worker's `select!` arm** (`R-NF-3`, plan D102). The
//! assembly reads five tables and can be hundreds of kilobytes of rendering, so
//! [`AgentRuntime::serve`](crate::agent_worker::AgentRuntime::serve) spawns [`run_preview`] on a
//! cloned [`Backend`] and returns `Served::Deferred`, the shape milestone 5's `ProbeAgents`
//! established. The clone is a snapshot: it cannot perform the backend swap the worker owns, and a
//! task holding one past a swap reads the old arm, maps its `StoreError` to a `Failed` reply and
//! exits (blueprint H-17).
//!
//! **Offline it refuses before anything is spawned** (plan D109, blueprint H-16). `prompt_template`,
//! `skill*` and `box_tool` are not mirrored, so an offline preview is not one missing setting but
//! four missing tables; `htui` is an online-only program and says so in one sentence.

use htui_agent::excerpt::{PassInput, excerpt_roots, step_pass, touched_prefixes};
use htui_core::model::{
    ItemId, MemoryState, PromptScope, RepoId, ResolveScope, Scope, SnapshotMemory, StepFiles,
};
use htui_core::prompt::excerpt::ExcerptSet;
use htui_core::prompt::{
    AssembledPrompt, DEFAULT_TEMPLATES, InputDocument, MEMORY_TOKEN_CAP, PromptSpec, TemplateRef,
    TemplateRole, TokenEstimator, assemble, select_memory, settings,
};
use htui_core::qdrant::url_configured;
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{ReadStore as _, Result as StoreResult, StoreError, WriteStore as _};
use htui_store::Backend;
use tokio::sync::mpsc;

use crate::agent_worker::ReplyAddr;
use crate::store_worker::{ReplyEnvelope, StoreReply};

/// The `document.kind` the preview never renders as an input document.
///
/// `documents_of_kinds(item, &[])` means "every kind this item has", and a `summary` is upstream
/// context — §4.3 renders it inside the `upstream` section — not an input of this item's own phase
/// (blueprint H-21). Excluding it here and saying so is what keeps the two from being shown twice.
const SUMMARY_KIND: &str = "summary";

/// The two reserved template names (ANA-5 §4.6), never offered by the picker.
///
/// Their inputs are MOD-4's — a judge prompt needs a fan-out's candidates and a handoff prompt
/// needs an abandoned step's events — so previewing them would mean inventing both (plan D107).
const RESERVED: [&str; 2] = ["judge", "handoff"];

/// Plan D103's declared stand-ins, in the order [`build`] records them.
///
/// Every one of them is a field MOD-4's stage 3 will fill from a `run_step` or a `ResolvedPhase`
/// and the preview has no row for. They are a public constant so a test can assert the set rather
/// than a spelling, and so the sub-tab can render them without re-deriving the list: the risk the
/// plan records against this task is that the preview drifts from what a run assembles, and a
/// stand-in nobody can see is exactly how that happens.
pub const STAND_INS: [&str; 9] = [
    TEMPLATE_NOTE,
    DOCUMENTS_NOTE,
    SUMMARY_NOTE,
    SKILLS_NOTE,
    OUTPUT_KIND_NOTE,
    COMMAND_QUEUE_NOTE,
    ATTEMPT_NOTE,
    EXCERPTS_NOTE,
    MEMORY_NOTE,
];

/// The template is picked by name and pinned to its latest version, standing in for a phase row.
const TEMPLATE_NOTE: &str = "preview: the template is chosen by name at its latest version and \
                             stands in for the phase; the phase row's template_name and its pin \
                             arrive with MOD-4";
/// Blueprint D.4's first verbatim note.
const DOCUMENTS_NOTE: &str = "preview: documents are latest-per-kind; ANA-2 input_kinds resolution \
                              arrives with MOD-4";
/// Blueprint H-21: `documents_of_kinds(item, &[])` would otherwise return `summary` too.
const SUMMARY_NOTE: &str = "preview: the `summary` kind is excluded from documents; §4.3 renders \
                            it as upstream context instead";
/// MOD-9 D45, D124: which phase's attachments the preview shows, and what a glob one matches.
const SKILLS_NOTE: &str = "preview: phase-level skills come from the first phase of the item's \
                           graph that uses this template; glob attachments match this box's \
                           repo_box_path listing, narrowed to touched_paths, with no previous \
                           attempt";

/// MOD-9 D45's second note: no phase of the item's graph uses the chosen template, or the item
/// resolves to no graph, so only global and project attachments apply.
fn no_phase_note(template: &str) -> String {
    format!(
        "preview: no phase of this item's graph uses template `{template}`; global and project \
         skills only"
    )
}
/// Blueprint D.4's third verbatim note.
const OUTPUT_KIND_NOTE: &str = "preview: output_kind defaults to the template name; the phase \
                                row's value arrives with MOD-4";
/// Blueprint D.4's fourth verbatim note.
const COMMAND_QUEUE_NOTE: &str =
    "preview: command_queue exposure is a phase setting (R-MCP-4); absent until MOD-4";
/// Attempt 1, so `verify_failure` and `previous_diff` are absent by the normal empty-section rule.
const ATTEMPT_NOTE: &str = "preview: attempt 1, so verify_failure and previous_diff are absent; \
                            the real attempt comes from run_step (MOD-4)";
/// ANA-5 §12 criterion 12, as the preview meets it (plan D103; MOD-7 milestone 4 D120).
const EXCERPTS_NOTE: &str = "preview: no run exists, so no run_step_tree row; roots come from this \
                             box's repo_box_path rows, else no_path";
/// MOD-163 D18: the preview's memory is a live stand-in for a run-start snapshot.
const MEMORY_NOTE: &str = "preview: memory is selected now from the project's active entries; a \
                           run freezes its own at StartRun";

/// What the Prompt sub-tab receives: one reply per request, the assembler's verdict either way.
///
/// `outcome` is a `Result` rather than an `Option` because a refusal **is** a preview: "prompt
/// budget too small" is the most useful thing this pane can say to a maintainer who has just
/// mistyped a `token_budget`, and it is exactly what the run would have said.
#[derive(Debug, Clone)]
pub struct PromptPreview {
    /// The item previewed. The sub-tab drops a reply whose item is not its own.
    pub item: ItemId,
    /// The project's template names, deduplicated, minus the two reserved ones: the picker's list.
    pub available: Vec<String>,
    /// The row rendered, pinned to its version; `None` when `available` is empty.
    pub template: Option<TemplateRef>,
    /// The assembled prompt, or `AssembleError::to_string()`.
    pub outcome: Result<AssembledPrompt, String>,
}

/// The one sentence an offline preview is refused with (plan D109).
///
/// A function rather than a re-export so the refusal has one name in this crate and a test can
/// assert the sentence without reaching for the arm that produces it.
#[must_use]
pub fn offline_refusal() -> &'static str {
    htui_store::PROMPT_ON_SERVER_ONLY
}

/// Plan D103's spec builder and the `assemble()` that follows it. **Never writes.**
///
/// Blueprint D.4's table, read top to bottom: the item, its project, its kind, the project's
/// templates, the item's graph (for the phase id), `app_setting`, the documents, the upstream
/// walk, the box (its info and profile) and the skills, every one of them the same read MOD-4
/// will make, with the fields a `run_step` would fill declared in [`STAND_INS`]. Since MOD-163
/// M2: the project's live `Active` memory entries, selected under the cap by the engine's own
/// `select` (D18). Since MOD-7 milestone 4, last: the project's repos and this box's
/// `repo_box_path` rows, the roots the excerpt pass reads (plan D120).
///
/// Returns a whole [`PromptPreview`] rather than a bare [`PromptSpec`] because both halves of the
/// answer are things the pane renders: a project with no template row is not an error, and neither
/// is a refusal. Only a **store** failure is — and that is what the `Err` arm carries.
///
/// # Errors
///
/// Whatever the backend's reads report, including [`StoreError::Unreachable`] with
/// [`offline_refusal`] on an offline arm, and [`StoreError::NotFound`] when the item, its project
/// or its kind is not in this backend.
pub async fn build(
    backend: &Backend,
    item: ItemId,
    template_name: Option<&str>,
    scope: &Scope,
) -> StoreResult<PromptPreview> {
    let row = backend
        .item(item)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: item.to_string(),
        })?;
    let project = backend
        .project(row.project_id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: row.project_id.to_string(),
        })?;
    let kind = backend
        .item_kind(row.kind_id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item_kind",
            id: row.kind_id.to_string(),
        })?;

    let templates = backend.prompt_templates(row.project_id).await?;
    let available = offered(&templates);
    let Some(chosen) = choose(&templates, template_name, &available) else {
        return Ok(PromptPreview {
            item,
            available,
            template: None,
            outcome: Err("this project has no prompt template to preview".to_owned()),
        });
    };
    let pinned = TemplateRef {
        name: chosen.name.clone(),
        version: chosen.version,
    };
    // MOD-9 D45: the phase whose attachments this template's step would get — the first phase, in
    // position order, of the item's graph whose `template_name` is the chosen one. Read after the
    // templates (D64, F-L), so an offline arm refuses with the prompt sentence first.
    let phase = backend
        .resolve_graph(item)
        .await?
        .and_then(|graph| {
            graph
                .phases
                .into_iter()
                .filter(|row| row.phase.template_name == chosen.name)
                .min_by_key(|row| row.phase.position)
        })
        .map(|row| row.phase.id);

    // The settings chain, once, so `budget_source` is decided inside `resolve_budget` and nowhere
    // else — an offline preview would then *say* `app_setting_default` rather than look identical
    // to a project-configured one (plan D101).
    let app = backend.app_settings().await?;
    let mut notes: Vec<String> = STAND_INS.iter().map(|note| (*note).to_owned()).collect();
    if phase.is_none() {
        notes.push(no_phase_note(&chosen.name));
    }
    let budget = settings::resolve_budget(None, Some(&project.settings), &app);
    let hops = settings::resolve_hops(Some(&project.settings), &app, &mut notes);
    let max_skill_tokens = settings::resolve_max_skill_tokens(&app);
    // MOD-33 D267: the project's switch, as the engine's `phase_spec` resolves it.
    let box_hostname = settings::resolve_box_hostname(Some(&project.settings));

    let documents = backend
        .documents_of_kinds(item, &[])
        .await?
        .into_iter()
        .filter(|document| document.kind != SUMMARY_KIND)
        .map(|document| InputDocument {
            kind: document.kind,
            version: document.version,
            body: document.body,
        })
        .collect();
    let upstream = backend
        .upstream_summaries(item, hops, &PromptScope::from_scope(scope, row.project_id))
        .await?;
    let (box_id, box_profile) =
        match backend.box_info().await? {
            Some(info) => {
                let profile = backend.box_profile(info.box_id).await?.ok_or_else(|| {
                    StoreError::NotFound {
                        entity: "box",
                        id: info.box_id.to_string(),
                    }
                })?;
                (info.box_id, profile)
            }
            None => {
                return Err(StoreError::NotFound {
                    entity: "box",
                    id: "this box is not registered".to_owned(),
                });
            }
        };
    let skills = backend
        .bound_skills(ResolveScope {
            // MOD-127 D5: the open workspace, as the UI holds it. A project in several workspaces
            // is previewed under the one open, and a run started from here would carry it.
            workspace: Some(scope.workspace_id),
            project: row.project_id,
            item_kind: Some(row.kind_id),
            phase,
        })
        .await?;
    // MOD-163 D18: what a run started now would freeze — the same `select`, over the project's
    // live `Active` entries. Read after the templates, so an offline arm refuses with the prompt
    // sentence before it gets here; a `None` ("not available here") is no memory, as the engine's
    // `graph::frozen_memory` treats it. MOD-167 D7: `searchable` is set from the same app settings
    // the backend just read, so the left-out line carries the `search_concepts` pointer exactly
    // when a run started now would freeze it.
    let memory = backend
        .memory_entries(row.project_id, Some(vec![MemoryState::Active]))
        .await?
        .and_then(|entries| select_memory(&entries, MEMORY_TOKEN_CAP, TokenEstimator::DEFAULT))
        .map(|memory| SnapshotMemory {
            searchable: url_configured(&app),
            ..memory
        });
    // MOD-7 milestone 4 (plan D120): ANA-5 §4.5 step 1's "otherwise the project's repos". A
    // preview has no run, so no `run_step_tree` row: each root is this box's `repo_box_path` row,
    // else `no_path`. Read after every other read, so an offline arm still refuses with the prompt
    // sentence first (D64, F-L).
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(offline_refusal().to_owned()))?;
    let repos = writer.repos(row.project_id).await?;
    let paths = backend.repo_paths(box_id).await?;
    let repo_scope: Vec<(RepoId, String)> = repos
        .iter()
        .map(|repo| (repo.id, repo.name.clone()))
        .collect();
    let input = PassInput {
        roots: excerpt_roots(&repo_scope, &[], &paths, box_id),
        touched_prefixes: touched_prefixes(&row.touched_paths, &repos),
        notes: Vec::new(),
        changed_paths: Vec::new(),
    };

    let mut spec = PromptSpec {
        role: TemplateRole::of_name(&chosen.name),
        template: pinned.clone(),
        body: chosen.body.clone(),
        item_key: format!("{}:{}", project.slug, row.key),
        item_title: row.title.clone(),
        item_kind: kind.name.clone(),
        item_body: row.body.clone(),
        phase: chosen.name.clone(),
        output_kind: Some(chosen.name.clone()),
        attempt: 1,
        documents,
        upstream,
        box_profile,
        box_hostname,
        skills,
        // MOD-127 M3 D9: the preview renders no command; a run renders its frozen ones.
        commands: Vec::new(),
        // MOD-26 D13: the preview renders no persona frame.
        persona: None,
        // MOD-163 D18: the live stand-in for the run's frozen memory (`MEMORY_NOTE`).
        memory,
        // MOD-139 M2 D10: the preview renders no part section.
        part: None,
        // MOD-139 M3 D5: nor an integrate's `premerge` and `parts` sections.
        premerge: None,
        parts: Vec::new(),
        excerpts: ExcerptSet::default(),
        step_files: StepFiles::default(),
        command_queue: false,
        // MOD-11 D19: a preview has no session, so no tool to name.
        document_tool: false,
        verify_failure: None,
        previous_diff: None,
        judge: None,
        handoff: None,
        budget,
        max_skill_tokens,
        estimator: TokenEstimator::DEFAULT,
        notes,
    };

    // No session secrets to mask, and still fail-closed on the prefix rules (`R-SEC-3`): the
    // preview shows the screen exactly what a run would send, never less masked. One scrubber for
    // both, so the pass drops exactly what `assemble` would refuse to send.
    let scrubber = MinimalScrubber::new([]);
    // The engine's own pass, one call (MOD-7 P-1): the preview's bytes and a run's cannot drift.
    // MOD-9 D124: and the `glob` file set, from the same walk, with no previous attempt.
    let pass = step_pass(&spec, input, &app, &scrubber).await;
    spec.excerpts = pass.excerpts;
    spec.step_files = pass.files;

    Ok(PromptPreview {
        item,
        available,
        template: Some(pinned),
        outcome: assemble(&spec, &scrubber).map_err(|error| error.to_string()),
    })
}

/// The picker's list: every distinct template name the project has, minus the two reserved ones,
/// in byte order.
fn offered(templates: &[htui_core::model::PromptTemplate]) -> Vec<String> {
    let mut names: Vec<String> = templates
        .iter()
        .map(|row| row.name.clone())
        .filter(|name| !RESERVED.contains(&name.as_str()))
        .collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    names.dedup();
    names
}

/// The latest version of `wanted`, or of the default name when `wanted` is absent or unknown.
///
/// The default is the first of [`DEFAULT_TEMPLATES`]'s names the project actually has (`prd` for
/// every seeded project, blueprint D.4), falling back to the first offered name so a project whose
/// templates htui never shipped still previews.
fn choose<'a>(
    templates: &'a [htui_core::model::PromptTemplate],
    wanted: Option<&str>,
    available: &[String],
) -> Option<&'a htui_core::model::PromptTemplate> {
    let name = wanted
        .filter(|name| available.iter().any(|offered| offered == name))
        .map(str::to_owned)
        .or_else(|| {
            DEFAULT_TEMPLATES
                .iter()
                .map(|(name, ..)| *name)
                .find(|name| available.iter().any(|offered| offered == name))
                .map(str::to_owned)
        })
        .or_else(|| available.first().cloned())?;
    templates
        .iter()
        .filter(|row| row.name == name)
        .max_by_key(|row| row.version)
}

/// The deferred task: [`build`], then exactly one reply at `addr`, whatever happened.
///
/// Owns its [`Backend`] clone (blueprint E-10): `Writer` is the only other owned handle the tree
/// has and it exposes none of the five inherent prompt reads. A clone that outlives a backend swap
/// reads the arm it was cloned from, fails on it and exits — one-shot, so there is nothing to leak
/// (blueprint H-17).
///
/// A [`StoreError`] becomes [`StoreReply::Failed`] rather than a dropped reply: exactly one reply
/// per request is the contract the whole worker is written to, and a pane waiting forever on a
/// preview that failed is the one outcome worse than a message.
pub async fn run_preview(
    backend: Backend,
    item: ItemId,
    template_name: Option<String>,
    scope: Scope,
    replies: mpsc::UnboundedSender<ReplyEnvelope>,
    addr: ReplyAddr,
) {
    let reply = match build(&backend, item, template_name.as_deref(), &scope).await {
        Ok(preview) => StoreReply::PromptPreview(Box::new(preview)),
        Err(error) => StoreReply::Failed {
            // The constant, not the literal: `store_worker::PROMPT_PREVIEW` exists because this
            // task cannot call `StoreRequest::name()` — it no longer has the request — and the
            // pane's `on_reply` compares against it (finding L4).
            request: crate::store_worker::PROMPT_PREVIEW,
            message: error.to_string(),
        },
    };
    // A UI that has gone away is not an error.
    let _ = replies.send(ReplyEnvelope {
        seq: addr.seq,
        origin: addr.origin,
        reply,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::PromptTemplate;

    /// Every `prompt_template` row of the demo fixture's first project.
    ///
    /// One project rather than all three: `offered` deduplicates, so the three projects' identical
    /// name sets would hide a duplicate rather than expose one.
    fn demo_templates() -> Vec<PromptTemplate> {
        let data = htui_core::fixtures::demo_data();
        let project = data
            .templates
            .first()
            .expect("the fixture seeds templates")
            .project_id;
        data.templates
            .into_iter()
            .filter(|row| row.project_id == project)
            .collect()
    }

    #[test]
    fn the_stand_in_list_is_the_one_the_notes_are_built_from() {
        // A set, not a bag: a duplicated constant would make the sub-tab render the same sentence
        // twice and would make the `STAND_INS` assertion in `prompt_preview.rs` vacuous.
        let mut sorted = STAND_INS.to_vec();
        sorted.sort_unstable();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(before, sorted.len(), "every stand-in is distinct");
        for note in STAND_INS {
            assert!(
                note.starts_with("preview: "),
                "a stand-in says which pass invented it: `{note}`"
            );
        }
    }

    #[test]
    fn the_reserved_names_are_never_offered() {
        let rows = demo_templates();
        let names = offered(&rows);
        assert!(!names.is_empty(), "the demo fixture seeds templates");
        for reserved in RESERVED {
            assert!(
                !names.iter().any(|name| name == reserved),
                "`{reserved}` is MOD-4's, not the picker's"
            );
        }
        let mut sorted = names.clone();
        sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_eq!(names, sorted, "byte order, not collation order");
    }

    #[test]
    fn the_default_is_the_first_default_name_the_project_has() {
        let rows = demo_templates();
        let available = offered(&rows);
        let chosen = choose(&rows, None, &available).expect("the fixture has templates");
        assert_eq!(chosen.name, "prd", "blueprint D.4's default");
    }

    #[test]
    fn an_unknown_wanted_name_falls_back_to_the_default() {
        let rows = demo_templates();
        let available = offered(&rows);
        let chosen =
            choose(&rows, Some("no-such-template"), &available).expect("the fixture has templates");
        assert_eq!(
            chosen.name, "prd",
            "a stale picker name must not make the pane empty"
        );
    }

    #[test]
    fn a_reserved_name_is_not_choosable_even_when_asked_for_by_name() {
        let rows = demo_templates();
        let available = offered(&rows);
        let chosen = choose(&rows, Some("judge"), &available).expect("the fixture has templates");
        assert_ne!(
            chosen.name, "judge",
            "plan D107: the reserved names are MOD-4's"
        );
    }
}
