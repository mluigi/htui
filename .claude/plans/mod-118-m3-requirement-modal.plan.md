# Plan: MOD-118 M3 — The new-requirement modal and splits

**Item**: MOD-118 — Requirements in Workspaces: nesting, splits, graph
**Source PRD**: `.claude/prds/mod-118-requirements-in-workspaces.prd.md`
**Selected Milestone**: 3 — The new-requirement modal and splits
**Routing**: routed as PRD by `/handoff-run` (C2, C3, C4); PRD gate answered (Q1-Q2, 2026-11-19). Sandbox run
`hr/MOD-118`, plan written at `aa8396a1` while M1 is being implemented on the same checkout. Survey:
`/tmp/mod-118-survey.md` (sandbox-local). Confirm step waived by the coordinator.
**Requirements**: `R-TUI-17` (the modal), `R-ENT-14`/`R-ENT-15` (refinement, splits), `R-ID-6` (nothing saved before
the person accepts), `R-TUI-12` (modal size saved the moment it changes), `R-HIS-1` (the model turn is recorded)
**Depends on**: M1 complete (T1-T5 of `.claude/plans/mod-118-m1-requirements-subtab.plan.md`). M2 (graph) is
independent: M3 touches none of its files except, possibly, `keys/{catalogue,views,stack}.rs` counts.
**Complexity**: Large (one `WriteStore` verb on five implementors and three conformance cases; one agent-runtime
request on MOD-55's help path; a shared modal kit with persisted size, resize, maximise and drag; a new key context
with 15 acts; the requirement subject of the modal and the worker's batch-mint request replacing M1's field-form
mint)
**Status**: DRAFT — claims unverified (see "Verified claims")

## Summary

M1 moved requirements into the Workspaces tab and kept the old field form for a new requirement (`n`, M1 D12).
M3 replaces that form with the modal `R-TUI-17` asks for. `N` (and `n`) on the requirements sub-tab opens a centred
modal over the tab, resizable with `Ctrl ←→↑↓`, by dragging its border and `F11`, its size saved in the UI-state
file. **Describe**: free text, and a scope picker (`↑↓`: workspace-wide or one of the workspace's projects, preset
from the cursor's entry). **Rewrite**: the light model (MOD-164's `light_model` setting) gets one help-style turn on
the agent runtime (MOD-55's path: scrubbed, no tools, recorded as a chat run) and answers one fenced JSON block,
which htui turns into `# Must`, `# How to check`, `# Open questions`, a guessed parent among the allowed ones, a
guessed area, and for a workspace requirement one proposed project requirement per project it touches. **Review**:
`p` cycles the allowed parents, `a` the area, `e` edits the row's text, `r` rewrites again, `m`/`l` priority,
`↑↓ Space` keep or drop a proposed project requirement, `Enter` creates everything kept in one transaction through a
new batch verb, `WriteStore::mint_requirements`, and the sub-tab lands on the new requirement. With no light model,
a refused scrub, a failure or a 60-second timeout, the rewrite is skipped with a line saying so and the person's
text is reviewed as typed (refines defaults to the requirement under the cursor if allowed; a workspace requirement
lists the workspace's projects, none kept). Nothing is written before `Enter`. The modal is a shared kit
(`ui/kit/compose.rs`) MOD-119 hosts for items; `Tab` is its talk-it-through slot, answered in M3 by a one-line
notice. Amend stays on M1's form.

## Shared decisions

- **D1 — The batch verb.** `WriteStore::mint_requirements(&self, batch: Vec<(RequirementAreaId, NewRequirement)>)
  -> Result<Vec<Requirement>>`: mints every element in order in **one transaction**, each exactly as
  `mint_requirement` would (MOD-149's keys, counters, revision 1), and answers the rows in batch order. An element
  may refine an **earlier element of the batch** (its client-minted `NewRequirement.id`) or any existing
  requirement. Refusals are `mint_requirement`'s, checked per element in batch order (MOD-149 D4's order inside an
  element); the first refusal aborts the batch: **no row, no revision, no counter moved** (Postgres rolls back;
  MemStore restores what it touched). An empty batch is refused with `requirement_batch_empty()` ("a batch mint
  names at least one requirement"), a new sentence fn beside `requirement_withdrawn` in `store/traits.rs`. No size
  cap (the TUI's batch is at most 1 + the workspace's members; M4's agent tool caps its own input). Generic, not
  split-shaped, because M4's "split under an existing `W-`" is the same call with no new head. A required trait
  method on every implementor (no default body, the store-trait rule).
- **D2 — Implementors (all five `WriteStore`s).** `MemStore` (`store/mem.rs`: `State::mint_requirements` saves
  `requirements`, `requirement_key_counter`, `requirement_child_counter` and `requirement_revisions.len()`, loops
  `State::mint_requirement`, restores on the first `Err`; one `self.write` call), `PgStore` (`pg/write.rs`: the
  body of `mint_requirement` moves verbatim into `async fn mint_in(conn: &mut PgConnection, area, new) ->
  Result<Requirement>`; `mint_requirement` = begin, `mint_in`, commit; `mint_requirements` = begin, `mint_in` per
  element, commit; every `query!` keeps its literal SQL byte for byte, so **no new `.sqlx` entry**: the offline
  hash is the literal query), `Writer` (`htui-store/src/writer.rs`, the two-arm forward), `UsageSpy`
  (`htui-agent/src/conformance.rs`) and `SpyStore` (`htui-agent/tests/it/recorder.rs`), both one-line forwards.
  The mirror (`CacheStore`) and `Backend` implement no `WriteStore`; `WorkerStore` is not extended (no agent writes
  requirements in M3).
- **D3 — Concurrency.** Each element's parent is read `FOR SHARE` (MOD-149), so a withdraw of an existing parent
  either waits for the batch or makes it refuse whole. A parent minted earlier in the same batch is visible to the
  later `FOR SHARE` (same transaction). Counter rows are taken in batch order; two batches touching the same two
  areas in opposite order can deadlock: Postgres aborts one (`40P01`), which is an ordinary failed write (nothing
  half-landed) and the TUI's notice says so. Accepted (two people splitting across the same projects at the same
  second); not retried.
- **D4 — Where the rewrite runs (PRD open question, settled): the agent runtime, as a help turn.** Read:
  `frozen_capture` (`htui-orch/src/graph.rs:1147`) only freezes `resolve_light_model`'s agent and model into the
  run snapshot; the capture turn itself (`engine/capture.rs` `run_end_turn`) is a run step driven by the engine
  (isolator, recorder, `drive_once`, `CAPTURE_DEADLINE` 10 min) and needs an item and a run. That shape does not
  fit a TUI one-shot. MOD-55's **help turn** does: `StoreRequest::EditHelp` → `AgentRuntime::start` →
  `run_chat` in `ChatMode::Help` (spawned off the worker loop, `R-NF-3`), prompt scrubbed before anything is minted,
  no tools, deny-all policy, one turn, recorded as a `chat` run (`item_id NULL`) whose step names its purpose, and
  `start` already takes a `model: Option<String>`. M3 adds `StoreRequest::RequirementRewrite { project_id, prompt:
  RewritePrompt }`: the runtime resolves `resolve_light_model(&backend.app_settings().await?)`; `None` answers
  `Failed { request: REQUIREMENT_REWRITE, message: NO_LIGHT_MODEL }` with nothing started; `Some(light)` calls
  `start(.., project_id, light.agent_id, Some(light.model), Opening::Rewrite(prompt))`. A missing or disabled agent,
  offline, or a scrub refusal are `start`'s existing refusals under the new request name. The run's step is
  `phase_name = "requirement_rewrite"` (`REQUIREMENT_REWRITE_PHASE` in `model/run.rs` beside `EDIT_HELP_PHASE`; no
  CHECK constrains the column, no migration). `ChatMode::Help` gains `purpose: HelpPurpose { EditHelp,
  RequirementRewrite }`, which picks the request name (`request()`/`label()`) and the phase
  (`ChatRunSpec::for_edit_help` / new `for_requirement_rewrite`); everything else of help mode is shared.
- **D5 — The timeout lives in the modal: 60 refresh ticks.** `Tab::on_refresh` reaches the active tab once a
  second; the rewrite turn counts them (`REWRITE_TIMEOUT_TICKS = 60`, i.e. 60 s: a CLI agent's spawn plus a short
  light-model answer). At the limit the modal sends `ChatCancel { step_id }` (or, before `ChatAccepted`, cancels on
  acceptance, MOD-55's `esc_before_acceptance_cancels_on_acceptance`) and falls back at once; the cancelled turn's
  late frames are ignored outside the rewriting stage, and a new `RequirementRewrite` makes them stale anyway
  (`App::is_fresh`, newest request per kind and origin). Counting ticks, not reading a clock, keeps tests
  deterministic. The runtime gets no deadline of its own (help turns have none; `Esc` and closing cancel as today).
- **D6 — The prompt is fixed text in `htui-core`, not a library template.** Checked: the prompt library is
  per-project `template` rows seeded from `prompt::defaults::DEFAULT_TEMPLATES`, validated per `TemplateRole`
  (`Phase`, `Judge`, `Handoff`) with their placeholders; no role fits a TUI one-shot, and a fourth role would reach
  the template editor, the seeds and the role validator. The two existing one-shots keep fixed text in code:
  `prompt::edit_help::INSTRUCTION` (MOD-55) and `capture::capture_prompt` (MOD-164). New module
  `htui_core::prompt::requirement_rewrite` mirrors `edit_help`: `RewritePrompt` (its `Debug` prints lengths only),
  `scrubbed`, `assemble`, `sections`, `INSTRUCTION`, `parse`. MOD-119 adds an item sibling.
- **D7 — The reply format.** The model answers one fenced ```json block (the last closed fenced block is taken,
  `edit_help::proposal`'s scan, reused):
  `{"must": "...", "how_to_check": ["..."], "open_questions": ["..."], "refines": "W-PLT-1" | null,
  "area": "DRV" | null, "splits": [{"project": "agy", "area": "DRV" | null, "must": "...", "how_to_check": [..],
  "open_questions": [..]}]}`. `parse` is strict where it must be and forgiving where it can: a blank `must` or no
  readable block is `RewriteUnreadable` (fallback, D9); a `refines` key not in the prompt's allowed list, an area code
  not offered, a split naming an unknown or repeated project are dropped with a note line in the review
  (`the model named W-X-9, which this requirement may not refine: ignored`); `splits` on a project-scoped prompt are
  ignored. htui renders each body deterministically: `# Must\n<must>\n\n# How to check\n- ..\n\n# Open
  questions\n- ..` (`- none` when the list is empty). The rewrite's text is a draft on screen only (`R-ID-6`).
- **D8 — What the prompt carries.** The description, the scope (`workspace <name>` or `project <slug>`), the allowed
  parents (key and first body line, D10), the scope's areas (code and title), and for a workspace-wide one the
  member projects with their areas. Scrubbed as one prompt before anything is minted (`scrub_section` per section,
  `sections()` names them: `instruction`, `description`, `context`); the refusal names the section and the rule,
  never the text.
- **D9 — Fallback (no model, failure, timeout, unreadable, refused).** The review opens on the person's own text as
  the head's body (no headings added), one dim line naming why: `no light model is set (Settings › Prompt › Light
  model): your text as typed`, `the rewrite failed: <sentence>: your text as typed`, `the rewrite took over 60 s:
  your text as typed`, `the rewrite could not be read: your text as typed`, `not sent: <section> matches the <rule>
  rule: your text as typed`. Refines defaults to the cursor's requirement if allowed (D10), else none; area per D11;
  a workspace-wide one lists every member project the person maintains with an empty body and **none kept** (a kept
  row needs `e` to give it text: `Enter` refuses a kept row with a blank body). `r` tries again. The modal never
  blocks: `Esc` while rewriting stops the turn and reviews as typed.
- **D10 — Allowed parents (MOD-149's reach rules, over M1's `RequirementsSnapshot`).** Pure fn
  `allowed_parents(snapshot, scope) -> Vec<RequirementId>` in tree order: workspace-wide → the **active** rows of
  `snapshot.workspace` (any depth; a workspace one nests in its own scope row); project `P` → the active rows of
  `P`'s entry (nest) then the active rows of `snapshot.workspace` (cross-owner). `p` cycles `none → allowed[0] → …
  → none`. Preset: the model's guess if allowed, else the cursor's requirement if allowed, else none. "The cursor's
  requirement" from M1's `tree::Row`: `Requirement(id)` → id; `Covering { requirement, .. }` → requirement;
  `Split { parent, .. }` → parent; `From { child, .. }` → child; `Area` → none. A same-owner parent forces the
  area to the parent's (`requirement_child_area`), so `a` is inert then and says why.
- **D11 — Areas.** A top-level head (no parent, or a cross-owner one) needs one of its owner's areas: the model's
  guess if offered, else the cursor's area when it is in this scope, else the owner's first by `(position, code)`.
  A split row's area: the model's guess in that project, else the project's first. A scope with no area refuses at
  describe (`<scope> has no area yet: a on the sub-tab adds one`); a member project with no area is listed dim
  (`agy has no area yet`) and cannot be kept. `a` cycles the cursor row's area.
- **D12 — The worker request replaces M1's single mint.** `StoreRequest::MintRequirement` (with M1 D12's `refines`)
  is replaced by `StoreRequest::MintRequirements { scope: Scope, batch: Vec<RequirementDraft> }`, `RequirementDraft
  { project: ProjectId, area: RequirementAreaId, body: RequirementText, rationale: RequirementText, priority:
  Priority, refines: Refines }`, `enum Refines { None, Existing(RequirementId), Earlier(usize) }` (an index into
  `batch`, strictly less than its own). The worker (`requirements::serve`): write access; refuse an empty batch, a
  blank body, an area not of its project, an `Earlier` index not before the element; **read every distinct
  project's spec first and refuse if any is owned by someone else** (`not_the_maintainer(<slug>)`), only then claim
  the unowned ones (`gate`), so a refused batch claims nothing (MOD-39 F-9); mint ids, map `Earlier(i)` to
  `batch[i]`'s id, call `writer.mint_requirements`. Answer `RequirementWritten { outcome: RequirementWrite::Minted
  { id, key, split: Vec<String> } }` (`id`/`key` the batch's first row, `split` the others' keys in order). M1's
  landing code matches `Minted { id, key, .. }`. `mint_refused` (MOD-59 re-review L2) learns the batch's refusals
  (every project's maintainer sentence, every area, the empty batch, a bad index); the mint hedge (a COMMIT whose
  answer was lost) is unchanged in meaning: the modal keeps its review open and says the requirements may have been
  created.
- **D13 — The shared modal kit (`crate::ui::kit::compose`).** Two parts MOD-119 reuses: `ComposeFrame` (size,
  resize, maximise, drag, persistence, the crumb row `describe › rewrite › review`, the hint border; drawn with the
  existing `kit::modal::Modal` at `ModalSize::Fixed`) and `RewriteTurn` (follows one help-style turn: `ChatAccepted`
  → step id, `Chat(Event)` chunks accumulated, `Ended { EndTurn }` → the reply text, any other end or `Failed` →
  failure; tick count and timeout; cancel and cancel-on-accept). The subject (what is described, how it is
  rewritten, what review shows and what `Enter` sends) is the host's: `workspaces/requirements/new.rs` in M3.
  Default size `(96, 28)`, floor `(60, 16)`, steps of 4 columns and 2 rows, clamped to the tab body; `F11`
  toggles between the body less a one-cell margin and the last unmaximised size (the skeleton's numbers,
  `spikes/ui-skeleton/src/main.rs:196-207`). One size key, `"compose"`, so the item and requirement modals open at
  the same size.
- **D14 — Size persistence.** `UiState.modals` exists and is round-tripped by `state_file.rs` (`[modal.<name>]`,
  `ModalDto`) but nothing reads it. `Ctx` gains `modal_size(&self, name: &str) -> Option<(u16, u16)>` (the shell
  passes `&self.ui.modals` at every tab site, `None` elsewhere); `Action::SaveModalSize { name: &'static str, size:
  (u16, u16) }` makes `App` insert it and `save_ui_state()` (`R-TUI-12`: saved the moment it changes; a drag saves
  on release only, as the seam drag does).
- **D15 — Drag.** While a compose modal is open the tab answers `wants_mouse() == true` and handles `Down` on the
  box's right or bottom border, `Drag`, `Up` (saves). `App::dispatch_mouse` runs `shell_mouse` (seam drags, pane
  focus) **before** the tab, so a press on the modal border over a seam would start a seam drag: a new defaulted
  `Tab::covers_panes(&self) -> bool { false }` (true while a tab-owned modal is open) makes `dispatch_mouse` skip
  `shell_mouse` and the wheel mapping.
- **D16 — Keys (every key a catalogue row; memory: no hardcoded keys).** New context `[compose]`
  (`Context::Compose`, a view context, appended after `Answer`: `ALL.len()` 56 → 57, `context_position` 56,
  heading "New item / requirement"). Fifteen acts, rows appended, no `.since(..)`:
  `ComposeScopePrev` `up` and `ComposeScopeNext` `down` (capture rows, describe; `SHADOWING` gains
  `(ComposeScopePrev, FieldLineUp)` and `(ComposeScopeNext, FieldLineDown)`, as agent help's arrows),
  `ComposeTalk` `tab` (capture row; M3 answers `talk it through comes with MOD-119`, not in a hint row),
  `ComposeGrowWidth` `ctrl-right`, `ComposeShrinkWidth` `ctrl-left`, `ComposeGrowHeight` `ctrl-down`,
  `ComposeShrinkHeight` `ctrl-up`, `ComposeMaximise` `f11` (all capture rows: they work while describing),
  `ComposeRewrite` `r`, `ComposeEdit` `e`, `ComposeRefines` `p`, `ComposeArea` `a`, `ComposeKeep` `space`,
  `ComposeCreate` `enter`, `ComposeCancel` `esc`. Describe submits with the field's own `enter`
  (`FieldSubmit`) and closes with its `esc` (`FieldCancel`). Plus `[requirements] new` (`Act::RequirementsNew`,
  `N`, `n`). The global pane keys (`ctrl-left/right`) and layout keys (`ctrl-up/down`) never meet these: every
  compose stack ends `MODAL`, without `GLOBAL`/`LAYOUT`.
  Stacks (`keys/views.rs`): `COMPOSE_DESCRIBE` = view(Compose, [ScopePrev, ScopeNext, Talk, the five size acts]),
  `FIELD`, `MODAL`; `COMPOSE_REWRITING` = view(Compose, [Cancel, size acts]), `MODAL`; `COMPOSE_EDIT` =
  view(Compose, [size acts]), `FIELD`, `FORM_SAVE`, `MODAL` (a `TextArea`: `enter` breaks the line, `ctrl-s` keeps
  the edit, `esc` drops it); `COMPOSE_DISCARD` = only(Confirm, [ConfirmYes, ConfirmNo]), `MODAL`; and the subject's
  review stack, `COMPOSE_REQUIREMENT_REVIEW` = view(Compose, [Create, Edit, Rewrite, Refines, Area, Keep, Cancel,
  Talk, size acts]), only(Requirements, [PriorityMust, PriorityLater]), only(List, [ListDown, ListUp]),
  `PANE_SCROLL`, `MODAL`. `WORKSPACES_REQUIREMENTS` (M1 D11): `RequirementsNew` joins its view layer;
  `Common::New` leaves it (its `n` is now `RequirementsNew`'s) and `WorkspacesNew` leaves it (`N` = new
  requirement here; a new workspace or project stays `N` on the overview sub-tab, as M1 OQ1 kept `e`/`d` per
  sub-tab). Each new stack joins `VIEW_STACKS` and `DECLARED`.
- **D17 — Stages and `Esc`.** Describe (`esc` with text → `COMPOSE_DISCARD` "discard this draft?"; empty → close)
  → rewriting (`esc` stops, reviews as typed) → review (`esc` back to describe, text kept) ↔ edit. `r` on a review
  whose text the person edited asks `COMPOSE_DISCARD`-style "rewrite again and drop your edits?" first. Describe
  refuses before any request: blank text; a scope the person does not maintain (`not_the_maintainer(slug)`, from
  `ProjectRequirements.maintainer`, so no model call is wasted); a scope with no area (D11); offline
  (`writable == false`: `creating needs the database`).
- **D18 — What `Enter` creates and where it lands.** The batch: the head (scope's area per D11, body as reviewed,
  `rationale` = the description as typed when a rewrite was used, empty on fallback, priority as set, default
  `must`; `refines` = `Existing(parent)` or `None`), then each **kept** split row in member order
  (`refines: Earlier(0)`). Refused in the modal before sending: a kept row with a blank body; a kept project the
  person does not maintain (drawn dim, not keepable). On `RequirementWritten { Minted { id, key, split } }`: the
  modal closes, the notice reads `created W-PLT-2 · split into R-DRV-2, R-ENT-4`, and the view lands through M1's
  `RequirementsView::reveal(id, key)` (entry switched to the head's owner, ancestors unfolded, cursor on it); no
  `Action::Reveal`, so no history place (creating is not a jump). On `Failed`: the modal stays on review with the
  sentence; on the hedge (D12) it says the requirements may exist and the tree behind it is re-read.
- **D19 — Snapshots reviewed, never blindly accepted** (M1 D16). New frames only; the existing ones that move are
  the Workspaces requirements frames whose hint row names `N`/`n`, and `docs/htui-keys.md`.
- **D20 — Not in M3.** Talk it through and `draft_update` (MOD-119); requirement drafts and accepting them in the
  review step (M4); amend through the modal (stays on M1's form: an amend carries a deciding item and a version CAS,
  and M4's accept path decides whether amend drafts open the review); re-parenting; an editable rewrite prompt.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| A `WriteStore` verb on every implementor | `mint_requirement`: trait `store/traits.rs:2755`, Mem `mem.rs:10974` (state) / `:15385` (async), Pg `pg/write.rs:13484`, `Writer` `writer.rs:2056`, `UsageSpy` `htui-agent/src/conformance.rs:1809`, `SpyStore` `htui-agent/tests/it/recorder.rs:1548` | forwards are one line |
| MOD-149 conformance shape | `conformance.rs:26380-26460` (`refining`, `refused_with`, `requirement_keys`, `platform_orch`, `area_in`), cases `:26443`, `:26606`, `:26659`; CASES list `:592-599` | fixture-agnostic areas, exact sentences |
| Pg race tests | `htui-store/tests/it/pg_criteria.rs:222` `concurrent_requirement_mints_produce_consecutive_numbers`, `concurrent_children_take_distinct_numbers` | two pools, `join_all`, runtime-checked SQL |
| One-shot agent turn from the TUI | MOD-55: `StoreRequest::EditHelp` `store_worker.rs:288`, `agent_worker.rs:1513` (serve), `:2700-2950` (`start`, `Opening::Help`, help-mode policy/tools), `ChatMode` `:3255`, `run_chat` `:5546` | scrub first, no tools, one turn, chat run |
| TUI follower of a help turn | `ui/tabs/skills/agent_help.rs` (`AgentHelp`, `on_reply` state table, cancel-on-accept, A-2) | state reacts only to frames it can receive |
| Fixed prompt module | `htui-core/src/prompt/edit_help.rs` (`HelpPrompt`, `scrubbed`, `assemble`, `sections`, `proposal`) | `Debug` lengths only |
| Light model | `resolve_light_model` `prompt/settings.rs:1061`, `LightModel { agent_id, model }`; `Backend::app_settings` `backend.rs:456` | unset/malformed = not configured |
| Tab-owned modal | `ui/tabs/workspaces/chooser.rs` (`kit::modal::Modal` over the tab body) | the tab routes the act |
| Modal frame | `ui/kit/modal.rs` `Modal`, `ModalSize::Fixed`, `modal_rest` | backdrop, title, hint on the border |
| UI state | `ui/state_file.rs` `UiState.modals`, `ModalDto`; `App::save_ui_state` `app/state.rs:702`; `end_drag` | saved on change, drag on release |
| Capture rows beside a field | `[skills.help]` rows and `HELP_ASKING` (`catalogue.rs:2030-2052`, `views.rs:1011`); `SHADOWING` | arrows pick, the field types |
| Scripted agent in it-tests | `tests/it/templates.rs` `open_with_agent(Script)`, `ctrl_g_proposal_accept_and_save` | the real runtime, a fake driver |

## Tasks

Order **T1 → T2 → T3 → T4 → T5**, one serial lane after M1. **T1 is the foundation** (the store verb T4 calls).
T2 and T3 are independent of T1 and of each other and may run in parallel lanes (their only shared file with T4 is
`store_worker.rs` for T2: different variants of one enum, merged in order). Every task leaves `cargo check
--workspace --all-targets --all-features` green and runs only its own checks (never the workspace gate). Grep every
test log for `SIGABRT`. File-set intersections: T2∩T4 `crates/htui/src/store_worker.rs`; T3∩T5
`keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`; T4∩T5 `ui/tabs/workspaces/requirements/{mod,forms}.rs`
(T4 only re-points the request literal; T5 removes the form's mint mode); T1∩T2, T1∩T3, T1∩T5, T2∩T3: none.

### T1: `WriteStore::mint_requirements`, all or nothing (**foundation**)

- **Files**:
  - `crates/htui-core/src/store/traits.rs` (trait method after `mint_requirement`; `requirement_batch_empty`)
  - `crates/htui-core/src/store/mem.rs` (`State::mint_requirements`, the async forward, unit test)
  - `crates/htui-core/src/store/conformance.rs` (three cases appended to the MOD-149 block of `CASES`, `run_case`
    arms)
  - `crates/htui-core/tests/it/mem_store.rs` (`CASES.len()` 453 → 456 and its message)
  - `crates/htui-store/src/pg/write.rs` (`mint_in` extraction, `mint_requirements`)
  - `crates/htui-store/src/writer.rs` (forward)
  - `crates/htui-store/tests/it/pg_conformance.rs` (`EXPECTED_CASES` 453 → 456 and its history sentence)
  - `crates/htui-store/tests/it/pg_criteria.rs` (two race tests)
  - `crates/htui-agent/src/conformance.rs` (`UsageSpy` forward), `crates/htui-agent/tests/it/recorder.rs`
    (`SpyStore` forward)
- **Types and signatures**:
  ```rust
  // WriteStore, after mint_requirement
  /// MOD-118 M3 D1: mints `batch` in order in one transaction, each element exactly as
  /// [`mint_requirement`](WriteStore::mint_requirement) would; an element may refine an earlier element's
  /// client-minted id. The first refusal (mint_requirement's, in its order) aborts the batch: no row, no revision,
  /// no counter moved. Answers the rows in batch order.
  /// # Errors
  /// mint_requirement's, for the first element refused; Constraint(requirement_batch_empty()) for an empty batch.
  async fn mint_requirements(&self, batch: Vec<(RequirementAreaId, NewRequirement)>) -> Result<Vec<Requirement>>;
  /// The sentence an empty batch mint is refused with.
  #[must_use] pub fn requirement_batch_empty() -> String;   // "a batch mint names at least one requirement"
  // pg/write.rs
  async fn mint_in(conn: &mut PgConnection, area: RequirementAreaId, new: NewRequirement) -> Result<Requirement>;
  ```
  Re-export `requirement_batch_empty` where `htui_core::store` re-exports the MOD-149 sentence fns.
- **Tests first**:
  - conformance (MemStore and PgStore through the existing bindings):
    `requirement_batch_mints_a_split_in_one_go` (`platform_orch`'s scope-row area, a batch: head `W-ORCH-2`, then
    an `htui` part in `AREA_ENT` and an `agy` part in a new `CLI` area, both refining the head by its id: keys
    `W-ORCH-2`, `R-ENT-n`, `R-CLI-1`, `refines_id` = head, revision 1 each, `requirement_refinements(head)` lists
    both; a part nested under a batch parent in the same scope row keys `W-ORCH-2.1`);
    `requirement_batch_is_all_or_nothing` (each of: last element out of reach (`vulkan-tutorials` refining the
    head), last element's area unknown, last element's id equal to an existing requirement's, last element refining
    a withdrawn requirement → the element's sentence via `refused_with`/`NotFound`; after each: no row of the batch
    reads back, `requirement_keys` unchanged, and the next single mint in the head's area takes the number it would
    have taken before the batch); `requirement_batch_splits_an_existing_workspace_requirement` (no head: two parts
    refining `platform_orch`'s `W-ORCH-1`; an empty batch → `requirement_batch_empty()`).
  - `mem.rs` unit: `a_refused_batch_leaves_the_revisions_and_counters_as_they_were`.
  - `pg_criteria.rs`: `a_batch_and_a_withdraw_of_its_parent_never_half_land` (two pools, 20 rounds: a 3-part batch
    under an existing `W-` against `withdraw_requirement` of it: each round is all three minted or the batch refused
    with `requirement_withdrawn` and none minted); `concurrent_batches_take_consecutive_numbers` (two pools, 20
    batches of 2 into one area: numbers exactly consecutive, counter at the last).
- **`.sqlx`**: none expected. Prove it: `SQLX_OFFLINE=true cargo check -p htui-store --all-targets --all-features`
  green with `git status crates/htui-store/.sqlx` clean; if a literal moved, restore it rather than prepare.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- store::mem::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
  cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^pg_criteria::/))'
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'
  cargo clippy -p htui-core -p htui-store -p htui-agent --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui-store -p htui-agent -- -D warnings
  cargo fmt -p htui-core -p htui-store -p htui-agent --check
  ```

### T2: The rewrite prompt and the `RequirementRewrite` help turn

- **Files**:
  - CREATE `crates/htui-core/src/prompt/requirement_rewrite.rs`; `crates/htui-core/src/prompt/mod.rs` (`pub mod`)
  - `crates/htui-core/src/model/run.rs` (`REQUIREMENT_REWRITE_PHASE`, `ChatRunSpec::for_requirement_rewrite`, test)
  - `crates/htui/src/store_worker.rs` (`StoreRequest::RequirementRewrite`, `REQUIREMENT_REWRITE` name const beside
    `EDIT_HELP` `:144`, `name()` arm beside `:1747`, the two runtime dispatch lists beside `:3198` and `:4491`)
  - `crates/htui/src/agent_worker.rs` (serve arm beside `:1513`; `Opening::Rewrite`; `HelpPurpose`;
    `ChatMode::Help { sections, purpose }` with `request()`/`label()`/phase per purpose; unit tests beside the
    `EditHelp` ones `:7393-7860`)
  - `crates/htui/src/testkit.rs` (the runtime dispatch list `:338`)
- **Types and signatures**:
  ```rust
  // htui_core::prompt::requirement_rewrite
  pub const INSTRUCTION: &str;            // what to write, the JSON shape (D7), "only keys from the lists"
  #[derive(Clone, PartialEq, Eq)] pub enum RewriteScope { Workspace { name: String }, Project { slug: String } }
  #[derive(Clone, PartialEq, Eq)] pub struct Choice { pub key: String, pub line: String }    // a parent or an area
  #[derive(Clone, PartialEq, Eq)] pub struct MemberChoice { pub slug: String, pub areas: Vec<Choice> }
  #[derive(Clone, PartialEq, Eq)]
  pub struct RewritePrompt { pub description: String, pub scope: RewriteScope, pub parents: Vec<Choice>,
                             pub areas: Vec<Choice>, pub members: Vec<MemberChoice> }   // members: workspace only
  impl core::fmt::Debug for RewritePrompt { /* lengths only */ }
  impl RewritePrompt { pub fn scrubbed(&self, scrubber: &dyn Scrubber) -> Result<Self, SectionRefused>; }
  #[must_use] pub fn assemble(prompt: &RewritePrompt) -> String;
  #[must_use] pub const fn sections() -> &'static [&'static str];   // ["instruction", "description", "context"]
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Rewrite { pub must: String, pub how_to_check: Vec<String>, pub open_questions: Vec<String>,
                       pub refines: Option<String>, pub area: Option<String>, pub splits: Vec<SplitDraft>,
                       pub notes: Vec<String> }      // D7's "ignored" lines
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct SplitDraft { pub project: String, pub area: Option<String>, pub must: String,
                          pub how_to_check: Vec<String>, pub open_questions: Vec<String> }
  impl Rewrite { #[must_use] pub fn body(&self) -> String; }   // D7's markdown; SplitDraft has the same
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)] #[error("{0}")] pub struct RewriteUnreadable(pub String);
  pub fn parse(reply: &str, prompt: &RewritePrompt) -> Result<Rewrite, RewriteUnreadable>;
  // model/run.rs
  pub const REQUIREMENT_REWRITE_PHASE: &str = "requirement_rewrite";
  impl ChatRunSpec { #[must_use] pub fn for_requirement_rewrite(self) -> Self; }
  // store_worker.rs
  pub const REQUIREMENT_REWRITE: &str = "requirement_rewrite";
  /// MOD-118 M3 D4: one light-model turn rewriting a new requirement's description; MOD-55's help path with
  /// the `light_model` setting's agent and model. Answered as `EditHelp` is; `Failed` with [`NO_LIGHT_MODEL`]
  /// when none is set, nothing started.
  RequirementRewrite { project_id: ProjectId, prompt: htui_core::prompt::requirement_rewrite::RewritePrompt },
  pub const NO_LIGHT_MODEL: &str = "no light model is set (Settings \u{203a} Prompt \u{203a} Light model)";
  // agent_worker.rs
  enum Opening { Chat(String), Help(HelpPrompt), Rewrite(RewritePrompt) }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] enum HelpPurpose { EditHelp, RequirementRewrite }
  enum ChatMode { Conversation, Help { sections: &'static [&'static str], purpose: HelpPurpose } }
  ```
  The project of the run is the scope's: the scope row's id for a workspace-wide description (scope rows are
  projects; `ChatRunSpec.project_id`), the member's otherwise.
- **Tests first**:
  - `requirement_rewrite.rs` unit: `a_project_prompt_reads_exactly` (insta-free literal of `assemble` over a fixed
    prompt), `a_workspace_prompt_lists_every_member_with_its_areas`, `the_prompt_debugs_lengths_only`,
    `scrubbed_masks_a_known_value_and_refuses_a_pattern`, `sections_follow_the_assembly_order`;
    `parse_reads_the_last_json_block`, `a_blank_must_or_no_block_is_unreadable`,
    `a_parent_or_area_not_offered_is_dropped_with_a_note`, `splits_on_a_project_prompt_are_ignored`,
    `a_split_naming_an_unknown_or_repeated_project_is_dropped`, `the_body_has_the_three_headings_in_order`
    (`- none` for an empty list).
  - `run.rs`: `for_requirement_rewrite_names_its_phase`.
  - `agent_worker.rs` unit (the fake driver and `Fixture` of the `EditHelp` tests): `a_rewrite_without_a_light_model_
    answers_failed_and_starts_nothing` (no run row); `a_rewrite_runs_on_the_light_model_s_agent_and_model` (run step
    `phase_name == "requirement_rewrite"`, `run_step.model` = the setting's model, no MCP lease, every tool kind
    denied); `a_rewrite_ends_itself_after_one_turn`; `a_rewrite_refused_by_the_scrub_leaves_no_run`;
    `a_disabled_light_model_agent_is_start_s_refusal_under_the_rewrite_s_name`; the existing `EditHelp` tests stay
    green (request name `edit_help`, phase `edit_help`).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- prompt::requirement_rewrite:: model::run::
  cargo test -p htui --all-features --lib -- agent_worker:: store_worker::
  cargo clippy -p htui-core -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui -- -D warnings
  cargo fmt -p htui-core -p htui --check
  ```

### T3: The shared compose kit: frame, rewrite turn, keys, size

- **Files**:
  - CREATE `crates/htui/src/ui/kit/compose.rs`; `crates/htui/src/ui/kit/mod.rs` (`pub mod compose;`)
  - `crates/htui/src/app/state.rs` (`Ctx::modal_size` and the field the shell fills at tab sites; the
    `SaveModalSize` handling; `dispatch_mouse` skips `shell_mouse` and the wheel when `covers_panes`)
  - `crates/htui/src/app/action.rs` (`Action::SaveModalSize`), `crates/htui/src/app/update.rs` (its apply arm)
  - `crates/htui/src/ui/tabs/registry.rs` (`Tab::covers_panes`, defaulted `false`)
  - `crates/htui/src/keys/catalogue.rs` (`Context::Compose` + `ALL`, `context_position`, the table/heading test,
    `is_view`; the fifteen `Compose*` acts: `Act`, rows, the tests' `ALL` and `position` (`=> 268..=282` after M1's
    `RequirementsOpen => 267`); `SHADOWING` gains D16's two pairs; `CATALOGUE.len()` 268 → 283)
  - `crates/htui/src/keys/views.rs` (`COMPOSE_DESCRIBE`, `COMPOSE_REWRITING`, `COMPOSE_EDIT`, `COMPOSE_DISCARD`;
    `VIEW_STACKS`; resolve tests; `VIEWS` sources gain `ui/kit/compose.rs`; the declared-stacks count + 4)
  - `crates/htui/src/keys/stack.rs` (`DECLARED` + 4, labels `in the compose modal, describing` etc.; its len pin)
  - `docs/htui-keys.md` (regenerated: `cargo run -q -p htui -- --default-keys --print-keys`)
- **Types and signatures**:
  ```rust
  // ui/kit/compose.rs
  pub(crate) const SIZE_KEY: &str = "compose";
  pub(crate) const DEFAULT_SIZE: (u16, u16) = (96, 28);
  pub(crate) const MIN_SIZE: (u16, u16) = (60, 16);
  pub(crate) const REWRITE_TIMEOUT_TICKS: u32 = 60;
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub(crate) enum Stage { Describe, Rewriting, Review, Edit }
  pub(crate) struct ComposeFrame { size: (u16, u16), restore: Option<(u16, u16)>, drag: Option<Edge>, last_box: Cell<Rect> }
  impl ComposeFrame {
      pub(crate) fn open(ctx: &Ctx<'_>) -> Self;                       // the saved size, else DEFAULT_SIZE
      /// The five size acts; `true` when taken. Emits `Action::SaveModalSize` on every change.
      pub(crate) fn on_size_act(&mut self, act: Act, body: Rect, ctx: &mut Ctx<'_>) -> bool;
      pub(crate) fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled;   // border drag, D15
      /// Draws the box over `body`, the crumb row (`describe › rewrite › review`, the stage bold) and `hint` on
      /// the border; answers the content rect below the crumb row.
      pub(crate) fn render(&self, frame: &mut Frame<'_>, body: Rect, title: &str, stage: Stage, hint: &str,
                           theme: &Theme) -> Rect;
  }
  pub(crate) enum TurnEvent { None, Started, Reply(String), Failed(String), TimedOut }
  pub(crate) struct RewriteTurn { step: Option<StepId>, text: String, ticks: u32, cancel_on_accept: bool, request: &'static str }
  impl RewriteTurn {
      pub(crate) fn start(request: StoreRequest, name: &'static str, ctx: &mut Ctx<'_>) -> Self;
      pub(crate) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) -> TurnEvent;
      pub(crate) fn on_refresh(&mut self, ctx: &mut Ctx<'_>) -> TurnEvent;   // TimedOut at REWRITE_TIMEOUT_TICKS
      pub(crate) fn cancel(&mut self, ctx: &mut Ctx<'_>);                   // ChatCancel now, or on acceptance
      pub(crate) const fn elapsed(&self) -> u32;                            // for "rewriting… 12 s"
  }
  // app
  impl Ctx<'_> { pub fn modal_size(&self, name: &str) -> Option<(u16, u16)>; }
  Action::SaveModalSize { name: &'static str, size: (u16, u16) }
  // Tab
  /// MOD-118 M3 D15: a tab-owned modal covers the panes: the shell's seam and pane gestures stand aside.
  fn covers_panes(&self) -> bool { false }
  ```
  `RewriteTurn` reacts only to the frames it can receive in its state (`agent_help.rs`'s table): a `ChatAccepted`
  after `cancel` sends `ChatCancel` and reports nothing; an `Ended` other than `EndTurn` or a `Failed` whose request
  is its own name is `Failed`; `Failed { request: "chat_cancel" }` ends a cancelling turn quietly.
- **Tests first**:
  - `compose.rs` unit: `the_size_opens_saved_else_default`; `ctrl_arrows_step_and_clamp_to_the_floor_and_the_body`;
    `f11_maximises_to_the_body_and_back_to_the_last_size`; `every_size_change_asks_to_save_it`;
    `a_border_drag_resizes_and_saves_on_release`; `the_crumbs_mark_the_stage`;
    `a_turn_accumulates_chunks_and_answers_on_end_turn`; `a_turn_times_out_at_sixty_ticks_and_cancels`;
    `a_cancel_before_acceptance_cancels_on_acceptance`; `a_failed_start_is_a_failure_with_its_sentence`;
    `frames_after_a_cancel_report_nothing`.
  - `app` unit: `save_modal_size_lands_in_the_ui_state_file` (memory `UiStore`, a restart reads it back via
    `apply_ui_state` and `Ctx::modal_size`); `a_tab_that_covers_its_panes_gets_the_press_on_a_seam`.
  - `views.rs`: `resolve(COMPOSE_DESCRIBE, "up") == [ComposeScopePrev, FieldLineUp]`, `"ctrl-right"` →
    `[ComposeGrowWidth]`, `"f11"`, `"tab"` → `[ComposeTalk]`, `"enter"` → `[FieldSubmit]`; `COMPOSE_EDIT` `"enter"`
    → the field's, `"ctrl-s"` → `[FormSave]`; `validate::tests::the_compiled_defaults_validate` green (it fails on
    a missing `SHADOWING` pair); `every_view_layer_comes_first_and_every_modal_stack_ends_modal` with the new count;
    `every_act_is_offered_by_a_stack_and_handled_by_a_view` (acts handled in `ui/kit/compose.rs`, or a `DELEGATES`
    entry naming it).
  - `tests/it/keys_file.rs` `reference_page` against the regenerated `docs/htui-keys.md`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::kit::compose:: app:: keys::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^shell::/))'
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T4: The worker's batch mint request (after T1)

- **Files**:
  - `crates/htui/src/requirements.rs` (`RequirementDraft`, `Refines`; the `MintRequirements` arm replacing
    `MintRequirement`'s; the spec read-all-then-claim gate; `RequirementWrite::Minted { split }`; `mint_refused`,
    `MINT_NAME`/`REQUEST_NAMES[4]` re-pointed; unit tests: M1's `mint` helper builds a one-element batch, the old
    mint tests keep their subjects)
  - `crates/htui/src/store_worker.rs` (the variant swap; its doc; `name()` arm)
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (M1's mint `save` path sends a one-element
    `MintRequirements` so the tree keeps working until T5; matches `Minted { id, key, .. }`)
  - every other construction of `MintRequirement` (M1 T3's list: `requirements.rs` arm and unit tests,
    `tests/it/workspaces_requirements_pg.rs` (M1 T5's port of `requirements_pg.rs:116`, `:221`); find the rest with
    `git grep -n 'MintRequirement\b'`)
- **Types and signatures**:
  ```rust
  // requirements.rs
  /// MOD-118 M3 D12: one element of a batch mint, as the view sends it; the worker mints ids.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RequirementDraft { pub project: ProjectId, pub area: RequirementAreaId, pub body: RequirementText,
                                pub rationale: RequirementText, pub priority: Priority, pub refines: Refines }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum Refines { None, Existing(RequirementId), Earlier(usize) }
  RequirementWrite::Minted { id: RequirementId, key: String, split: Vec<String> }
  /// An `Earlier` index that is not before its element.
  #[must_use] pub fn refines_a_later_element(index: usize) -> String;
  // store_worker.rs
  MintRequirements { scope: Scope, batch: Vec<RequirementDraft> },
  ```
  The arm, in order: `write_access`; empty → `requirement_batch_empty()`; per element: blank body, area of its
  project (`requirement_areas(project)`), `Earlier(i)` with `i < index`; then every distinct project's
  `requirement_spec` read, any foreign owner → `not_the_maintainer(slug)`; then `gate` per unowned project; then
  ids minted, `Earlier` mapped, `writer.mint_requirements`; `answer(backend, scope, Applied(Minted { .. }))`.
- **Tests first** (`requirements.rs` unit, over `Backend::memory(MemStore::demo())` and Platform's scope, M1's
  fixture): `a_batch_answers_minted_with_the_head_and_its_split` (head in `AREA_PLT` → `W-PLT-2`, parts in `htui`
  `AREA_ENT` and `agy` `AREA_DRV`, `Earlier(0)` → `split == ["R-ENT-3", "R-DRV-2"]`, the snapshot re-read holds
  them under `W-PLT-2`'s `⇢` rows); `a_one_element_batch_is_a_plain_mint` (`refines: Existing(REQ_DRV_1)` →
  `R-DRV-1.3`); `a_batch_with_a_foreign_maintained_project_claims_nothing` (a stranger owns `agy`'s spec: refused
  with `not_the_maintainer("agy")`, the scope row's spec still unclaimed, nothing minted);
  `an_earlier_index_not_before_its_element_is_refused`; `an_empty_batch_is_refused`;
  `a_store_refusal_mid_batch_leaves_nothing` (a part in `vulkan-tutorials` refining the head: the reach sentence,
  no row); `mint_refused_knows_every_pre_insert_refusal`. Ported: every old mint test's subject (hedge, gate, blank
  body, area of another project). Postgres (`workspaces_requirements_pg.rs`): `a_split_lands_whole_on_postgres`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- requirements:: store_worker:: ui::tabs::workspaces::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and test(/^workspaces_requirements/)'
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T5: The new-requirement modal on the sub-tab (after T2, T3, T4)

- **Files**:
  - CREATE `crates/htui/src/ui/tabs/workspaces/requirements/new.rs` (`NewRequirement` modal: the subject)
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`RequirementsView` holds `compose: Option<Box<..>>`;
    `RequirementsNew` opens it; routing of keys, replies, `on_refresh`, mouse; `key_stack` answers the modal's;
    landing per D18; the field form's mint mode removed)
  - `crates/htui/src/ui/tabs/workspaces/requirements/forms.rs` (the mint mode and its unit tests go; amend stays)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (forwards `on_refresh`, `wants_mouse`/`on_mouse`/`covers_panes`
    to the view while the requirements sub-tab is shown; hint rows name `N`)
  - `crates/htui/src/keys/catalogue.rs` (`Act::RequirementsNew`, `[requirements] new`, `["N", "n"]`, position 283,
    `CATALOGUE.len()` 283 → 284), `crates/htui/src/keys/views.rs` (`COMPOSE_REQUIREMENT_REVIEW`;
    `WORKSPACES_REQUIREMENTS` per D16; resolve tests; `VIEWS` sources gain `new.rs`; count + 1),
    `crates/htui/src/keys/stack.rs` (`DECLARED` + 1), `docs/htui-keys.md`
  - CREATE `crates/htui/tests/it/workspaces_requirement_new.rs`; `crates/htui/tests/it/main.rs` (`mod`);
    `crates/htui/tests/it/snapshots/it__workspaces_requirement_new__*.snap` (CREATE);
    `crates/htui/tests/it/workspaces_requirements.rs` (M1's `area_new_nested_amend_and_withdraw_work_from_the_sub_
    tab` loses its two `n` mints, now here) and the `it__workspaces_requirements__*` frames whose hint row moves
- **Types and signatures**:
  ```rust
  // ui/tabs/workspaces/requirements/new.rs
  pub(crate) enum ScopeChoice { Workspace, Project(ProjectId) }
  /// D10, pure.
  pub(crate) fn allowed_parents(snapshot: &RequirementsSnapshot, scope: ScopeChoice) -> Vec<RequirementId>;
  /// D10's cursor rule over M1's rows.
  pub(crate) fn cursor_requirement(row: Option<&tree::Row>) -> Option<RequirementId>;
  pub(crate) struct ReviewRow { project: Option<ProjectId> /* None = the head */, area: Option<RequirementAreaId>,
                                body: String, kept: bool, keepable: Result<(), &'static str> }
  pub(crate) struct NewRequirementModal { frame: ComposeFrame, stage: Stage, describe: TextField,
      scopes: Vec<ScopeChoice>, scope: usize, turn: Option<RewriteTurn>, note: Option<String>,
      rows: Vec<ReviewRow>, cursor: usize, refines: Option<RequirementId>, priority: Priority,
      edit: Option<TextArea>, edited: bool, sent_description: String, busy: bool, ask: Option<Ask> }
  pub(crate) enum ModalOutcome { Stay, Close, Created(RequirementId, String) }
  impl NewRequirementModal {
      pub(crate) fn open(snapshot: &RequirementsSnapshot, owner: Owner, cursor: Option<&tree::Row>, ctx: &Ctx<'_>) -> Self;
      pub(crate) fn key_stack(&self) -> Stack<'static>;
      pub(crate) fn on_key(&mut self, key: KeyEvent, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) -> ModalOutcome;
      pub(crate) fn on_paste(&mut self, text: &str);
      pub(crate) fn on_reply(&mut self, reply: &StoreReply, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>) -> ModalOutcome;
      pub(crate) fn on_refresh(&mut self, snapshot: &RequirementsSnapshot, ctx: &mut Ctx<'_>);
      pub(crate) fn render(&self, frame: &mut Frame<'_>, body: Rect, snapshot: &RequirementsSnapshot, ctx: &Ctx<'_>);
      /// D18: the batch `Enter` sends, or the sentence it is refused with before sending.
      fn batch(&self, snapshot: &RequirementsSnapshot) -> Result<Vec<RequirementDraft>, String>;
  }
  ```
  Describe draws the question (`What must be true across the workspace?` / `What must this project do?`), the
  field, and the scope picker line `for ‹ workspace-wide ›` (a project the person does not maintain dim, `· you do
  not maintain it`). Rewriting draws `the light model is rewriting your description… <n> s` and the description
  dim. Review draws the head (`◇ new <W|R>-<AREA>-? <first line>`, the key the store will choose is not guessed),
  the note line (D7/D9), the body, `Refines ↑ <KEY> <line> · p changes` or `nothing: a top-level requirement · p
  picks a parent`, `area <CODE> · a changes`, `priority must · m/l`, and for a workspace head `Splits into project
  requirements  k of n kept · each refines the new requirement` with `[x]`/`[ ]` rows (the skeleton's
  `req_extra_lines`, `modal.rs:1072-1102`). The title: `new requirement · <workspace name>`.
- **Tests first**:
  - `new.rs` unit (M1's demo snapshot, Platform): `the_allowed_parents_follow_mint_s_reach` (workspace-wide →
    `W-PLT-1`, `W-PLT-1.1`; `agy` → `R-DRV-1`, `R-DRV-1.1`, `R-DRV-1.2`, then `W-PLT-1`, `W-PLT-1.1`; a withdrawn row
    never); `the_scope_is_preset_from_the_cursor_s_entry`; `p_cycles_none_and_the_allowed_parents`;
    `a_same_owner_parent_forces_its_area`; `the_cursor_s_requirement_is_the_fallback_parent`;
    `the_fallback_lists_maintained_members_none_kept`; `the_model_s_guesses_preset_parent_and_area`;
    `enter_refuses_a_kept_blank_row_and_sends_nothing`; `the_batch_puts_the_head_first_and_kept_parts_after_it`
    (`Refines::Earlier(0)`, rationale = the description when rewritten); `describe_refuses_an_unmaintained_scope_
    without_a_model_call`; `esc_with_text_asks_before_discarding`; `r_after_an_edit_asks_first`;
    `tab_says_talk_it_through_comes_with_mod_119`; `nothing_is_sent_before_enter` (the emitted requests over a
    whole describe → rewrite → review run are exactly one `RequirementRewrite` and no write).
  - `tests/it/workspaces_requirement_new.rs` (harness over `register_all`, `open_with_agent(Script)` as
    `tests/it/templates.rs`, `light_model` set to the scripted agent; `1`, Platform, `l`, focus the detail):
    `n_opens_the_modal_preset_to_the_workspace` (snapshot `describe_100`);
    `a_rewrite_reviews_the_model_s_draft_with_its_split` (scripted JSON with `refines: "W-PLT-1"` and an `agy` split;
    snapshot `review_split_100`); `enter_creates_the_head_and_the_kept_split_and_lands_on_it` (keys read back
    from the store, cursor on the head, notice `created W-PLT-1.2 · split into R-DRV-2`);
    `a_dropped_split_is_not_created`; `without_a_light_model_the_text_is_reviewed_as_typed` (no setting; snapshot
    `fallback_no_model_100`; the PRD's "works without a model" testkit test); `a_rewrite_that_never_answers_
    times_out_after_sixty_refreshes` (a script that never ends its turn; 60 `harness.refresh()`; review as typed,
    one `ChatCancel` sent); `an_unreadable_reply_falls_back`; `the_size_persists_across_a_restart` (`ctrl-right`
    twice, a second `App` over the same memory `UiStore` opens at +8 columns); `f11_maximises` (snapshot
    `maximised_80`); `a_project_requirement_from_the_project_row` (`agy` entry, scope preset `agy`, `refines`
    `R-DRV-1` from the cursor, created `R-DRV-1.3`); `esc_closes_and_nothing_is_written` (store unchanged).
  - `views.rs`: `resolve(WORKSPACES_REQUIREMENTS, "N") == [RequirementsNew]`, `"n"` → `[RequirementsNew]`;
    `resolve(COMPOSE_REQUIREMENT_REVIEW, "space") == [ComposeKeep]`, `"p"`, `"a"`, `"l"` → `[PriorityLater]`,
    `"j"` → `[ListDown]`.
- **Snapshots (D19)**: new `it__workspaces_requirement_new__{describe_100,review_split_100,fallback_no_model_100,
  maximised_80}`; moved: Workspaces requirements frames whose hint row names the new key. Run
  `cargo insta test -p htui --all-features; cargo insta pending-snapshots` and read every `.snap.new`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: keys::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^templates::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

## Validation (after T5, the merged tree)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace -- -D warnings
bash scripts/gate.sh                        # grep the log for SIGABRT
(cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

Manual run in the sandbox: `cargo run -p htui -- --demo` with Settings › Prompt › Light model unset: `1`, Platform,
`l`, `N`: the modal says workspace-wide; type, `Enter`: the review says no light model is set and lists `htui` and
`agy` unticked; `Space` on `agy`, `e`, write its text, `ctrl-s`, `Enter`: the tree shows the new `W-PLT-2` with `split
into ⇢ R-DRV-2`. `Ctrl →` twice, quit, start again, `N`: the same width.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| M1's names move while it is implemented | High | the plan cites M1's plan names; each brief re-checks `RequirementsSnapshot`, `tree::Row`, `RequirementsView`, `WORKSPACES_REQUIREMENTS` on the tree before starting |
| The `mint_in` extraction changes a literal and needs a new `.sqlx` entry | Medium | T1's `SQLX_OFFLINE` check with `.sqlx` clean; restore the literal rather than prepare |
| Deadlock between two batches over the same areas | Low | D3: an ordinary failed write, nothing half-landed; noted, not retried |
| The light model answers prose, not JSON | Medium | D7 strict parse, D9 fallback to the person's text with a line; the review always works |
| A rewrite run's transcript reaches a prompt before acceptance (`R-ID-6`) | Low | a chat run has `item_id NULL`, which the transcripts index never lists (`model/indexer.rs:258`); T2 adds no reader; a host check owed |
| The shell's seam drag steals the modal border | Medium | D15's `covers_panes`, T3's test |
| Key validator refusals for the new context and stacks | High | D16's `SHADOWING` pairs; no `GLOBAL`/`LAYOUT` in compose stacks; T3/T5 run `keys::` and `the_compiled_defaults_validate` |
| MOD-117/MOD-119 add acts or a context in parallel | Medium | appended rows and positions; renumber at collect (count pins listed per task) |
| Help-mode changes regress the Skills editors' agent help | Medium | `HelpPurpose` keeps every help behaviour shared; T2 keeps the `EditHelp` tests and runs `templates::` in T5 |

## Acceptance

- [ ] T1-T5 complete; `CASES` 456 green on MemStore and PgStore; the two Pg race tests green; no new `.sqlx` entry
- [ ] `N`/`n` on the requirements sub-tab opens the centred modal; size changes by `Ctrl ←→↑↓`, border drag and `F11`
  and is the same after a restart
- [ ] Describe → rewrite (light model, off the UI thread, 60 s) → review with `# Must`/`# How to check`/`# Open
  questions`, a guessed parent among the allowed ones, `p`, `a`, `e`, `r`, `m`/`l`; a workspace requirement's project
  requirements kept or dropped with `↑↓ Space`
- [ ] `Enter` creates the head and every kept project requirement in one transaction, or nothing; the sub-tab lands
  on the head
- [ ] Without a light model, on failure, timeout or an unreadable reply: a line says so and the text is reviewed as
  typed; nothing is written before `Enter`
- [ ] `Tab` is the talk-it-through slot (a notice until MOD-119); the field form no longer mints; amend unchanged
- [ ] Validation passes; patterns mirrored, not reinvented

## Owed on the host

- **A real light model** (sandbox has no live agent auth): one rewrite on the maintainer's workspace with the
  configured `light_model`; check the JSON is followed and the 60 s budget holds for a cold CLI start.
- **Real use** (PRD: an assumption): splitting one real workspace requirement.
- **Postgres gate on the merged tree** and the live-Qdrant suites.
- **`R-ID-6` read path**: confirm on the real database that `requirement_rewrite` chat runs appear in no search hit
  and no `transcript` read an agent can make.

## Open questions

**Maintainer decisions (2026-11-19):** OQ1 as recommended (the person's own description is the rationale when the
model rewrote it); OQ2 as recommended (`N`/`n` on the requirements sub-tab create a requirement; the findings' §4.1
asks for `N` there); OQ3 as recommended (one shared size under `compose` for the requirement and item modals).

- **OQ1 — The rationale of a rewritten requirement.** D18 stores the person's own description as the rationale
  when the model rewrote it (empty on fallback, where the body already is that text). Alternative: always empty
  (rationale only through amend). **Recommendation: as D18** — it keeps the human's words beside the model's
  wording, which is what `R-ID-6`'s "a draft a person accepts" is checked against later.
- **OQ2 — `N` on the requirements sub-tab.** D16 gives `N` (and `n`) to the new requirement there, so a new
  workspace or project is `N` on the overview sub-tab only. Alternative: keep `N` = new workspace everywhere in the
  tab and open the modal with `n` only. **Recommendation: as D16** — the findings and the PRD name `N`, and M1 OQ1
  already made the requirements sub-tab's letters act on what it shows.
- **OQ3 — One saved size for the item and requirement modals.** D13 keys both `"compose"`. Alternative: one key
  each. **Recommendation: one key** — the findings call it "the same centred, resizable modal".

## Verified claims

Not fact-checked yet: every verdict is `unverified` until the fact-check pass.

| Claim | Verdict | Evidence |
|---|---|---|
| `frozen_capture` only resolves the light model into `SnapshotCapture`; the turn runs in `engine/capture.rs` `run_end_turn` under `CAPTURE_DEADLINE` (10 min) | unverified | `htui-orch/src/graph.rs:1147-1168`; `engine/capture.rs:36`, `:375-445` |
| `resolve_light_model(&BTreeMap<String, Value>) -> Option<LightModel { agent_id, model }>`, `None` for unset or malformed | unverified | `htui-core/src/prompt/settings.rs:1020-1063` |
| `Backend::app_settings()` exists | unverified | `htui-store/src/backend.rs:456` |
| MOD-55's help path: `StoreRequest::EditHelp` → `AgentRuntime::start(.., model: Option<String>, Opening::Help)` → `run_chat` in `ChatMode::Help`, no tools, deny-all, one turn, a `chat` run with `phase_name` `edit_help` | unverified | `store_worker.rs:288`; `agent_worker.rs:1513-1530`, `:2700-2950`, `:3243-3290`, `:5546`; `model/run.rs:473-560`; `docs/decisions/mod/mod-55.md` |
| `start` falls back to the agent's `default_model` only when `model` is `None` | unverified | `agent_worker.rs` `start`: `let model = model.or_else(|| summary.agent.default_model.clone())` |
| `run_step.phase_name` has no CHECK; a new phase needs no migration | unverified | `model/run.rs:520` doc; `docs/decisions/mod/mod-55.md` ("No migration") |
| The testkit harness routes `EditHelp` to the real runtime, so a new runtime request must join that list | unverified | `testkit.rs:333-370` |
| Chat runs (`item_id NULL`) are never listed by the transcripts index | unverified | `htui-core/src/model/indexer.rs:258` ("a free chat is never listed") |
| The prompt library is per-project templates with roles `Phase`/`Judge`/`Handoff`; one-shots keep fixed text in code | unverified | `prompt/defaults.rs:226-249`; `prompt/template.rs:39-46`; `prompt/edit_help.rs` `INSTRUCTION`; `capture.rs:384` |
| `edit_help::proposal` takes the reply's last closed fenced block | unverified | `prompt/edit_help.rs:165` |
| `WriteStore` implementors are exactly `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` | unverified | `git grep 'impl.*WriteStore for'`: `mem.rs:14233`, `pg/write.rs:3735`, `writer.rs:419`, `htui-agent/src/conformance.rs:804`, `tests/it/recorder.rs:493`; `backend.rs:6` says `Backend` has none |
| Pg `mint_requirement` is one transaction reading the parent `FOR SHARE`, counters by upsert | unverified | `pg/write.rs:13484-13640` |
| A `.sqlx` entry is keyed by the literal query, so moving a `query!` unchanged into a helper needs no prepare | unverified | memory note "sqlx offline hash = literal query" |
| Mem mint checks every refusal before a counter moves, under one write lock; `MemStore::write` has no rollback | unverified | `mem.rs:10970-11075`, `:1868-1875` |
| `CASES.len()` is pinned at 453 in `mem_store.rs:77` and `pg_conformance.rs:106`; M1 adds no `CASES` entry | unverified | both files; M1 plan T2 adds a `READ_CASES` entry only |
| `UiState.modals` and `[modal.<name>]` round-trip but nothing reads them | unverified | `ui/state_file.rs:56-69`, `:154-157`, `:212`, `:241`; no other `.modals` reader |
| `Ctx` has no access to the UI state; `App` holds `ui: UiState` and `save_ui_state` | unverified | `app/state.rs:104-140`, `:690-716` |
| `App::dispatch_mouse` runs `shell_mouse` before the tab's `on_mouse` | unverified | `app/state.rs:1387-1425` |
| `Tab::on_refresh` is called once a second on the active tab | unverified | `ui/tabs/registry.rs` doc of `on_refresh` (MOD-41 D16) |
| `kit::modal::Modal` with `ModalSize::Fixed` clamps to the area | unverified | `ui/kit/modal.rs:40-111` |
| `N` is `workspaces.new` and in M1's `WORKSPACES_REQUIREMENTS`; `n` is `common.new` there | unverified | `catalogue.rs:1903-1909`, `:1331`; M1 plan D11 |
| `ctrl-left/right` are `NextPane`/`PrevPane` (Global) and `ctrl-up/down` the activity split (Layout); `f11` is free | unverified | `catalogue.rs:1205-1220`, `:2588-2603`; no `"f11"` in the catalogue |
| Agent help's arrows beside a text field need `SHADOWING` pairs with `FieldLineUp/Down` | unverified | `catalogue.rs` `SHADOWING`: `(SkillsHelpPrevAgent, FieldLineUp)`, `(SkillsHelpNextAgent, FieldLineDown)` |
| A same chord twice in one context is refused unless allow-listed, so the area cycle cannot share `a` with `[requirements] new_area` | unverified | `catalogue.rs` `STATE_GUARDED` doc ("share a chord in one context or stack"); hence `[compose] area` |
| `Context::ALL.len()` is 56, the last `Answer => 55` | unverified | `catalogue.rs` `every_context_is_listed_once_in_all`, `context_position` |
| `TextArea` breaks the line on `Enter` and never submits; the owner saves on `form.save` | unverified | `ui/text_area.rs:1-16` |
| The skeleton's numbers: default `(96, 28)`, floor `(60, 16)`, steps 4/2, `F11` toggles full and default | unverified | `spikes/ui-skeleton/src/main.rs:196-207`, `modal.rs:905-1102` |
| Integration tests can drive the real runtime with a scripted agent | unverified | `tests/it/templates.rs` `open_with_agent(Script)`, `ctrl_g_proposal_accept_and_save` |
| The worker's gate claims an unowned spec before writing, so a per-project gate in sequence could leave a claim behind | unverified | `requirements.rs:832-870` (`gate`, `gate_after_read`) |

### Task independence and brief size

Touched files per task: **T1** `htui-core` `store/{traits,mem,conformance}.rs`, `tests/it/mem_store.rs`;
`htui-store` `pg/write.rs`, `writer.rs`, `tests/it/{pg_conformance,pg_criteria}.rs`; `htui-agent`
`conformance.rs`, `tests/it/recorder.rs`. **T2** `htui-core` `prompt/{requirement_rewrite,mod}.rs`, `model/run.rs`;
`htui` `store_worker.rs`, `agent_worker.rs`, `testkit.rs`. **T3** `htui` `ui/kit/{compose,mod}.rs`,
`app/{state,action,update}.rs`, `ui/tabs/registry.rs`, `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`.
**T4** `htui` `requirements.rs`, `store_worker.rs`, `ui/tabs/workspaces/requirements/mod.rs`,
`tests/it/workspaces_requirements_pg.rs` and any other `MintRequirement` constructor. **T5** `htui`
`ui/tabs/workspaces/requirements/{new,mod,forms}.rs`, `ui/tabs/workspaces/mod.rs`, `keys/{catalogue,views,stack}.rs`,
`docs/htui-keys.md`, `tests/it/{workspaces_requirement_new,workspaces_requirements,main}.rs`, snapshots.

Brief size (task section + the decisions it needs): T1 + D1-D3 ≈ 110 lines; T2 + D4-D9 ≈ 150; T3 + D5, D13-D17 ≈
170; T4 + D1, D12 ≈ 90; T5 + D7-D19 ≈ 230. Each cuts under ~300.
