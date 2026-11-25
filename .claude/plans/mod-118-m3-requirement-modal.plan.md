# Plan: MOD-118 M3 — The new-requirement modal and splits

**Item**: MOD-118 — Requirements in Workspaces: nesting, splits, graph
**Source PRD**: `.claude/prds/mod-118-requirements-in-workspaces.prd.md`
**Selected Milestone**: 3 — The new-requirement modal and splits
**Routing**: routed as PRD by `/handoff-run` (C2, C3, C4); PRD gate answered (Q1-Q2, 2026-11-19). Sandbox run
`hr/MOD-118`, plan written at `aa8396a1` while M1 is being implemented on the same checkout. Survey:
`/tmp/mod-118-survey.md` (sandbox-local). Confirm step waived by the coordinator. Resumed 2026-11-24 after M2
(`/handoff-run MOD-118` at M3, `hr/MOD-118` with main merged: MOD-44, MOD-117, M1 and M2 landed); fact-checked
against `2c73105c` the same day, pins renumbered and the designs fitted to the merged tree (see "Verified claims").
**Requirements**: `R-TUI-17` (the modal), `R-ENT-14`/`R-ENT-15` (refinement, splits), `R-ID-6` (nothing saved before
the person accepts), `R-TUI-12` (modal size saved the moment it changes), `R-HIS-1` (the model turn is recorded)
**Depends on**: M1 and M2 complete (both landed: `45071426..499a8368`, `f4ec80ac..a0d5e467`). M2's graph shares
`requirements/mod.rs` and its key stack with the tree, so the modal opens from both views (D10's cursor rule follows
M2's link cards).
**Complexity**: Large (one `WriteStore` verb on five implementors and three conformance cases; one agent-runtime
request on MOD-55's help path; a shared modal kit with persisted size, resize, maximise and drag; a new key context
with 15 acts; the requirement subject of the modal and the worker's batch-mint request replacing M1's field-form
mint)
**Status**: IMPLEMENTED (`ac5371aa..fd3303ae`, review R1 applied `1f9e7551..fd3303ae`; gate green on `fd3303ae` but for the known refresher flake). Fact-checked at `2c73105c` (2026-11-24); briefs in `.claude/plans/mod-118-m3-requirement-modal.briefs/`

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
  hash is the SHA-256 of the literal, whitespace included (checked: all six literals of today's `mint_requirement`
  hash to existing `.sqlx` files), so the raw strings move **without re-indenting their contents**), `Writer` (`htui-store/src/writer.rs`, the two-arm forward), `UsageSpy`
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
  `frozen_capture` (`htui-orch/src/graph.rs:1159`) only freezes `resolve_light_model`'s agent and model into the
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
  second (every `TICKS_PER_REFRESH = 4` `Action::Tick`s, `app/update.rs:29`, `:395-411`; the Workspaces tab's
  `on_refresh`, `workspaces/mod.rs:2642`, does not forward it to the requirements view today, T5 adds that); the
  rewrite turn counts them (`REWRITE_TIMEOUT_TICKS = 60`, i.e. 60 s: a CLI agent's spawn plus a short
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
- **D7 — The reply format.** The model answers one fenced ```json block (the last closed fenced block is taken:
  `edit_help::proposal`, `prompt/edit_help.rs:165`, reused; its `scan` is private):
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
  requirement" is the view's `subject(row)` (`requirements/mod.rs:456`, M2 R1 F2): in the tree M1's
  `Row::anchor()` (`tree.rs:115`: `Requirement(id)` → id; `Covering { requirement, .. }` → requirement;
  `Split { parent, .. }` → parent; `From { child, .. }` → child; `Area` → none); in M2's graph a link card's own
  requirement (a `↑ from` card's `parent`, a `⇢` card's `child`). In the graph, on another owner's (or another
  workspace's) link card `N`/`n` is refused before the modal opens with M2 R1 F2's notice
  (`another_owners_card`, `requirements/mod.rs:655`: `that requirement is <whose>'s: Enter goes there`), as `n`
  is today, so `writes_on_another_owner_s_card_are_refused` keeps its `'n'`; a write in flight is refused too
  (`in_flight`). Offline and not-the-maintainer are describe's refusals (D17), not the key's: the scope picker may
  move to a project the person maintains. A same-owner parent forces the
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
  { id, key, split: Vec<String> } }` (`id`/`key` the batch's first row, `split` the others' keys in order; today's
  variant is `Minted { id, key }`, `requirements.rs:646`). M1's landing code (`requirements/mod.rs:1090`) matches
  `Minted { id, key, .. }`; every other construction of `Minted` gains `split: Vec::new()` (`requirements.rs:793`,
  `:1578`, `:1793`, `:1969`, `:2471`; `requirements/mod.rs` tests `:2501`, `:2521`, `:2655`). The request's name
  (`StoreRequest::name`, `REQUEST_NAMES[4]`, `MINT_NAME`) becomes `"mint_requirements"`. `mint_refused`
  (`requirements.rs:350`, MOD-59 re-review L2; today `(message, project, area, parent)` for one mint) takes the
  batch's parts, `parts: &[(&str, RequirementAreaId, Option<(&str, &str)>)]` (each element's project label, area
  and parent key and code), and learns the batch's refusals (every project's maintainer sentence, every area, every
  parent's three MOD-149 sentences, the empty batch, a bad index); the mint hedge (a COMMIT whose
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
  `ModalDto`) but nothing reads it. `Ctx` gains a field `modals: Option<&'a BTreeMap<String, (u16, u16)>>`, a
  builder `with_modals(self, &'a BTreeMap<String, (u16, u16)>) -> Self` (as `with_editor_area`,
  `app/state.rs:403`, so none of the 61 `Ctx::new` call sites changes) and `modal_size(&self, name: &str) ->
  Option<(u16, u16)>`; the shell adds `.with_modals(&self.ui.modals)` where it builds a tab's `Ctx`
  (`call_tab` and the active tab's render in `app/state.rs`), `None` elsewhere; `Action::SaveModalSize { name: &'static str, size:
  (u16, u16) }` makes `App` insert it and `save_ui_state()` (`R-TUI-12`: saved the moment it changes; a drag saves
  on release only, as the seam drag does).
- **D15 — Drag.** While a compose modal is open the tab answers `wants_mouse() == true` and handles `Down` on the
  box's right or bottom border, `Drag`, `Up` (saves). `App::dispatch_mouse` (`app/state.rs:1412`) runs `shell_mouse` (`:1463`, seam drags,
  pane focus) **before** the tab, so a press on the modal border over a seam would start a seam drag: a new defaulted
  `Tab::covers_panes(&self) -> bool { false }` (true while a tab-owned modal is open) makes `dispatch_mouse` skip
  `shell_mouse` and the wheel mapping.
- **D16 — Keys (every key a catalogue row; memory: no hardcoded keys).** New context `[compose]`
  (`Context::Compose`, a view context (`is_view`), appended after `Answer`: `ALL.len()` 58 → 59,
  `context_position` `Compose => 58`, table `compose`, heading "New item / requirement"). Fifteen acts, rows
  appended at the end of `CATALOGUE` (after the `[answer]` block, `catalogue.rs:2831-2841`, since
  `catalogue_blocks_follow_context_all` keeps rows in `Context::ALL` order), no `.since(..)`, row names the act's
  snake case without `Compose` (`scope_prev`, `scope_next`, `talk`, `grow_width`, `shrink_width`, `grow_height`,
  `shrink_height`, `maximise`, `rewrite`, `edit`, `refines`, `area`, `keep`, `create`, `cancel`):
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
  the edit, `esc` drops it); `COMPOSE_DISCARD` = view(Compose, []), only(Confirm, [ConfirmYes, ConfirmNo]), `MODAL` (view-led, as
  `WORKSPACES_CONFIRM` is: `every_view_layer_comes_first_and_every_modal_stack_ends_modal` demands a view layer
  first of every declared stack not in its `NOT_VIEW_LED`; `y` / `n`, `esc`); and the subject's
  review stack, `COMPOSE_REQUIREMENT_REVIEW` = view(Compose, [Create, Edit, Rewrite, Refines, Area, Keep, Cancel,
  Talk, size acts]), only(Requirements, [PriorityMust, PriorityLater]), only(List, [ListDown, ListUp]),
  `PANE_SCROLL`, `MODAL`. `WORKSPACES_REQUIREMENTS` (M1 D11, `views.rs:1444-1472`; today its view layer is `RequirementsOpen`,
  `NewArea`, `Amend`, `Withdraw`, `Filter`, M2's `ToggleView`): `RequirementsNew` joins its view layer;
  `Common::New` leaves it (its `n` is now `RequirementsNew`'s; `Back` stays) and `WorkspacesNew` leaves it (`N` =
  new requirement here; a new workspace or project stays `N` on the overview sub-tab, and on the components
  sub-tab `N` stays MOD-117's add-component wizard, as M1 OQ1 kept `e`/`d` per sub-tab). Checked for collisions:
  in that stack `N`/`n` were only `WorkspacesNew`/`Common::New`; MOD-117's `space` (`workspaces.start_stop`) sits
  only in `WORKSPACES_COMPONENTS`; `ctrl-arrows`, `f11`, `space`, `tab`, `p`, `a`, `e`, `r`, `m`, `l` meet nothing in
  the compose stacks (no `LAYOUT`, `GLOBAL`, `PANE` sub-tab or `CHOICE` layer there). `MERGED`
  (`views.rs:1554-1564`) is unchanged: acts leaving a stack never meet. `RequirementsNew`'s row goes in the
  `[requirements]` block (after `requirements.toggle_view`, `catalogue.rs:2201-2207`), its `Act` appended after
  T3's. Each new stack joins `VIEW_STACKS` (the test list `views.rs:1850`) and `DECLARED` (appended at the end, so
  `stack.rs`'s pinned indexes `[54]`, `[55]`, `[119]`, `[121]` do not move).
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
  `RequirementsView::reveal(id, key, ctx) -> Revealed` (`requirements/mod.rs:1504`; entry switched to the head's
  owner, ancestors unfolded, cursor on it; called after the modal is closed, since `reveal` refuses while a form is
  open); on `Revealed::Landed(owner)` the view sets its `landed`, so the tab's existing `take_landed` →
  `land_requirements(owner)` (`workspaces/mod.rs:2295`) selects that entry in the list; no `Action::Reveal`, so no
  history place (creating is not a jump). On `Failed`: the modal stays on review with the
  sentence; on the hedge (D12) it says the requirements may exist and the tree behind it is re-read.
- **D19 — Snapshots reviewed, never blindly accepted** (M1 D16). New frames only; the existing ones that move are
  the 14 frames whose hint row reads `n new` today (`HINT_WRITES`, `requirements/mod.rs:136-141`, names
  `Act::New`; it becomes `RequirementsNew`, drawn `N new`): the 13 `it__workspaces_requirements__*.snap` and
  `it__workspaces_tab__sub_tab_requirements_100.snap`; `minted` goes with the field-form mint test it belongs to
  (`n_on_an_area_mints_the_next_key_in_it`, ported in T5); and `docs/htui-keys.md`.
- **D20 — Not in M3.** Talk it through and `draft_update` (MOD-119); requirement drafts and accepting them in the
  review step (M4); amend through the modal (stays on M1's form: an amend carries a deciding item and a version CAS,
  and M4's accept path decides whether amend drafts open the review); re-parenting; an editable rewrite prompt.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| A `WriteStore` verb on every implementor | `mint_requirement`: trait `store/traits.rs:2770`, Mem `mem.rs:11021` (state) / `:15530` (async), Pg `pg/write.rs:13597-13777`, `Writer` `writer.rs:2085`, `UsageSpy` `htui-agent/src/conformance.rs:1822`, `SpyStore` `htui-agent/tests/it/recorder.rs:1560`; sentence fns `traits.rs:5366-5386`, re-exported `store/mod.rs:82` | forwards are one line |
| MOD-149 conformance shape | `conformance.rs:26407-26468` (`refining`, `refused_with`, `requirement_keys`, `platform_orch`, `area_in`), cases `:26472`, `:26635`, `:26688`; CASES list `:592-599`; `run_case_inline` arms `:1949-1969`, each `boxed(case, store).await` (MOD-150 M2) | fixture-agnostic areas, exact sentences; a duplicate id is any `Constraint` (Pg's text is the server's) |
| Pg race tests | `htui-store/tests/it/pg_criteria.rs:222` `concurrent_requirement_mints_produce_consecutive_numbers`, `:284` `concurrent_children_take_distinct_numbers` | two pools, `join_all`, runtime-checked SQL |
| One-shot agent turn from the TUI | MOD-55: `StoreRequest::EditHelp` `store_worker.rs:299`, `agent_worker.rs:1671` (serve), `:3151-3400` (`start`, `Opening::Help`, help-mode policy/tools), `Opening` `:3677`, `ChatMode` `:3687`, `run_chat` `:6229`; unit tests `:8086-9060` | scrub first, no tools, one turn, chat run |
| TUI follower of a help turn | `ui/tabs/skills/agent_help.rs` (`AgentHelp`, `on_reply` state table `:497-600`, cancel-on-accept, A-2; test `esc_before_acceptance_cancels_on_acceptance` `:1339`) | state reacts only to frames it can receive |
| Fixed prompt module | `htui-core/src/prompt/edit_help.rs` (`HelpPrompt` `:27`, `scrubbed` `:55`, `INSTRUCTION` `:73`, `assemble` `:83`, `sections` `:123`, `proposal` `:165`) | `Debug` lengths only |
| Light model | `resolve_light_model` `prompt/settings.rs:1158`, `LightModel { agent_id, model }` `:1117`; `Backend::app_settings` `backend.rs:466`; test seam `MemStore::set_app_setting` `mem.rs:1070` | unset/malformed = not configured |
| Tab-owned modal | `ui/tabs/workspaces/chooser.rs` (`kit::modal::Modal` over the tab body, drawn by `workspaces/mod.rs` render `:2580-2590` over the tab's `area`) | the tab routes the act |
| Modal frame | `ui/kit/modal.rs` `Modal` `:59`, `ModalSize::Fixed { w, h }` `:49`, `modal_rest` `:439` | backdrop, title, hint on the border |
| UI state | `ui/state_file.rs` `UiState.modals` `:63`, `ModalDto` `:154`; `App::save_ui_state` `app/state.rs:706`; `end_drag` `:1372`; `Harness::with_ui_store` / `ui_store` `testkit.rs:278-294` | saved on change, drag on release |
| Capture rows beside a field | `[skills.help]` rows and `HELP_ASKING` (`catalogue.rs:2124-2155`, `views.rs:1060`); `SHADOWING` `catalogue.rs:2921-2945` | arrows pick, the field types |
| Scripted agent in it-tests | `tests/it/templates.rs` `open_with_agent(Script)` `:1354` (private: copy its setup), `ctrl_g_proposal_accept_and_save` `:1404` | the real runtime, a fake driver |

## Tasks

Order **T1 → T2 → T3 → T4 → T5**, one serial lane on one checkout (M1 and M2 landed). **T1 is the foundation**
(the store verb T4 calls). T2 and T3 do not depend on T1 or on each other (in a parallel run their only shared file
with T4 would be `store_worker.rs` for T2: different variants of one enum, merged in order). Every task leaves `cargo
check --workspace --all-targets --all-features` green and runs only its own checks (never the workspace gate).
Grep every test log for `SIGABRT`. File-set intersections (recomputed at `2c73105c`): T2∩T4
`crates/htui/src/store_worker.rs`; T3∩T5 `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`; T4∩T5
`ui/tabs/workspaces/requirements/mod.rs` (T4 only re-points the request literal and the `Minted` patterns; T5
removes the form's mint mode, `forms.rs` is T5's alone); T1∩T2, T1∩T3, T1∩T4, T1∩T5, T2∩T3, T2∩T5, T3∩T4: none.
Hidden couplings: T4 needs T1's `mint_requirements`; T5 needs T2's `RequirementRewrite`, T3's kit and keys and T4's
`MintRequirements`; T3 and T5 both move `CATALOGUE.len()`, `DECLARED.len()` and the view-stack count, in that
order.

### T1: `WriteStore::mint_requirements`, all or nothing (**foundation**)

- **Files**:
  - `crates/htui-core/src/store/traits.rs` (trait method after `mint_requirement` `:2770`; `requirement_batch_empty`
    beside `requirement_withdrawn` `:5368`); `crates/htui-core/src/store/mod.rs` (re-export beside the MOD-149
    sentence fns, `:82`)
  - `crates/htui-core/src/store/mem.rs` (`State::mint_requirements`, the async forward, unit test)
  - `crates/htui-core/src/store/conformance.rs` (three cases appended to the MOD-149 block of `CASES`, after
    `workspace_delete_detaches_refining_requirements` `:599`; `run_case_inline` arms after `:1967`, each
    `boxed(case, store).await`)
  - `crates/htui-core/tests/it/mem_store.rs` (`CASES.len()` 457 → 460 at `:77`, and its message)
  - `crates/htui-store/src/pg/write.rs` (`mint_in` extraction, `mint_requirements`)
  - `crates/htui-store/src/writer.rs` (forward)
  - `crates/htui-store/tests/it/pg_conformance.rs` (`EXPECTED_CASES` 457 → 460 at `:108`, its doc history
    `:100-107` and the assert message's history sentence `:116`)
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
    an `htui` part in `ids::AREA_ENT` and an `agy` part in a new `CLI` area (`area_in(store, ids::PROJECT_AGY,
    "CLI", CASE)`), both refining the head by its id: keys `W-ORCH-2`, `R-ENT-3` (the fixture holds `R-ENT-1`,
    `R-ENT-2`), `R-CLI-1`, `refines_id` = head, revision 1 each, `requirement_refinements(head)` lists
    both; a part nested under a batch parent in the same scope row keys `W-ORCH-2.1`);
    `requirement_batch_is_all_or_nothing` (each of: last element out of reach (`vulkan-tutorials` refining the
    head, in an `area_in(store, ids::PROJECT_VULKAN, "GFX", CASE)`) → `refused_with` the reach sentence; last
    element's area unknown → `NotFound { entity: "requirement_area" }`; last element's id equal to an existing
    requirement's → any `StoreError::Constraint(_)` (Mem says `already_exists`, Pg the server's unique-violation
    text, as the other duplicate-id cases assert, e.g. `:23823`); last element refining a withdrawn requirement
    (`ids::REQ_ENT_2` withdrawn as `requirement_refinement_outside_reach_is_refused` does) → `refused_with`
    `requirement_withdrawn`; after each: no row of the batch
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
  cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
  cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^pg_criteria::/))'
  cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'
  cargo clippy -p htui-core -p htui-store -p htui-agent --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui-store -p htui-agent -- -D warnings
  cargo fmt -p htui-core -p htui-store -p htui-agent --check
  ```

### T2: The rewrite prompt and the `RequirementRewrite` help turn

- **Files**:
  - CREATE `crates/htui-core/src/prompt/requirement_rewrite.rs`; `crates/htui-core/src/prompt/mod.rs` (`pub mod`)
  - `crates/htui-core/src/model/run.rs` (`REQUIREMENT_REWRITE_PHASE`, `ChatRunSpec::for_requirement_rewrite`, test)
  - `crates/htui/src/store_worker.rs` (`StoreRequest::RequirementRewrite` after `EditHelp` `:299`,
    `REQUIREMENT_REWRITE` and `NO_LIGHT_MODEL` consts beside `EDIT_HELP` `:155`, `name()` arm beside `:1906`, the
    two runtime dispatch lists beside `:3433` (`try_serve`'s no-runtime refusal) and `:4901` (the store loop's
    hand-off to the runtime); its unit tests beside `edit_help_request` `:9572-9625`)
  - `crates/htui/src/agent_worker.rs` (serve arm beside `EditHelp`'s `:1671`; `Opening::Rewrite` `:3677`;
    `HelpPurpose`; `ChatMode::Help { sections, purpose }` `:3687` with `request()`/`label()`/phase per purpose; every
    `EDIT_HELP` literal on the help path through the purpose: `start`'s scrub refusal `:3216`, its secrets refusal
    `:3290`, `for_edit_help` `:3302-3306`; unit tests beside the `EditHelp` ones `:8086-9060`)
  - `crates/htui/src/testkit.rs` (the runtime dispatch list `:394-430`, `EditHelp` at `:400`)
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
  - `agent_worker.rs` unit (the fake driver, `help_script` `:8106` and the fixture of the `EditHelp` tests; the
    light model is set with `MemStore::set_app_setting("light_model", LightModel { .. }.to_value())`,
    `mem.rs:1070`, `prompt/settings.rs:1124`): `a_rewrite_without_a_light_model_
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
  - `crates/htui/src/app/state.rs` (`Ctx.modals`, `Ctx::with_modals`, `Ctx::modal_size` (`Ctx` `:104-140`,
    builders `:265-410`) and `.with_modals(&self.ui.modals)` where the shell builds a tab's `Ctx`; the
    `SaveModalSize` handling (insert into `self.ui.modals`, `save_ui_state()` `:706`); `dispatch_mouse` `:1412`
    skips `shell_mouse` and the wheel when `covers_panes`)
  - `crates/htui/src/app/action.rs` (`Action::SaveModalSize`), `crates/htui/src/app/update.rs` (its apply arm)
  - `crates/htui/src/ui/tabs/registry.rs` (`Tab::covers_panes`, defaulted `false`)
  - `crates/htui/src/keys/catalogue.rs` (`Context::Compose` (enum `:62`) + `Context::ALL` `:197-256`,
    `table()`, `heading()`, `is_view` `:395`, `context_position` `Compose => 58` (after `Answer => 57`, `:3073`),
    `every_context_is_listed_once_in_all` 58 → 59 (`:3083`), the table/heading test `:4146-4170`; the fifteen
    `Compose*` acts: `Act` (after `WorkspacesStartStop` `:656`), rows at the end of `CATALOGUE` (after `:2841`),
    the tests' `ALL` (after `Act::WorkspacesStartStop` `:3400`) and `position` (`=> 277..=291` after
    `WorkspacesStartStop => 276`, `:3683`); `SHADOWING` `:2921-2945` gains D16's two pairs;
    `catalogue_blocks_follow_context_all`'s `CATALOGUE.len()` 277 → 292 (`:3812`) and its history comment)
  - `crates/htui/src/keys/views.rs` (`COMPOSE_DESCRIBE`, `COMPOSE_REWRITING`, `COMPOSE_EDIT`, `COMPOSE_DISCARD`;
    `VIEW_STACKS` `:1850`; resolve tests; `VIEWS` sources `:1727` gain `ui/kit/compose.rs`;
    `every_view_layer_comes_first_and_every_modal_stack_ends_modal`'s `views.len()` 122 → 126 (`:3037`))
  - `crates/htui/src/keys/stack.rs` (`DECLARED` `:226` + 4, appended at the end, labels `in the compose modal,
    describing` etc.; its len pin 129 → 133 (`:556`))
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
  `RewriteTurn` reacts only to the frames it can receive in its state (`agent_help.rs`'s table, `:497-600`):
  `StoreReply::ChatAccepted { step_id, .. }` → `Started` (after `cancel`, it sends `ChatCancel { step_id }` and
  reports nothing); `StoreReply::Chat(ChatFrame::Event(envelope))` appends a `DriverEvent::AssistantChunk`'s text;
  `Chat(ChatFrame::Ended { stop_reason: StopReason::EndTurn })` → `Reply(text)`; another `Ended`,
  `Chat(ChatFrame::Failed { message })` or a `Failed` whose request is its own name → `Failed`;
  `Failed { request: "chat_cancel" }` ends a cancelling turn quietly.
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
    → the field's, `"ctrl-s"` → `[FormSave]`; `COMPOSE_DISCARD` `"y"` → `[ConfirmYes]`, `"esc"` → `[ConfirmNo]`;
    `validate::tests::the_compiled_defaults_validate` (`validate.rs:712`) green (it fails on a missing `SHADOWING`
    pair); `every_view_layer_comes_first_and_every_modal_stack_ends_modal` with 126;
    `every_act_is_offered_by_a_stack_and_handled_by_a_view` (acts handled in `ui/kit/compose.rs`, or a `DELEGATES`
    entry naming it).
  - `tests/it/keys_file.rs` `reference_page` (`:824-846`) against the regenerated `docs/htui-keys.md` (replace its
    ```` ```toml ```` block with the output of `cargo run -q -p htui -- --default-keys --print-keys`).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::kit::compose:: app:: keys::
  cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^shell::/))'
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T4: The worker's batch mint request (after T1)

- **Files**:
  - `crates/htui/src/requirements.rs` (`RequirementDraft`, `Refines`; the `MintRequirements` arm replacing
    `MintRequirement`'s (`:753-799`); the spec read-all-then-claim gate (beside `gate`/`gate_after_read`
    `:1047-1082`); `RequirementWrite::Minted { split }` (`:646`) and every construction of it (`:793`, `:1578`,
    `:1793`, `:1969`, `:2471`); `mint_refused` (`:350`, batch-shaped per D12), `MINT_NAME` (`:307`) /
    `REQUEST_NAMES[4]` (`:286`) re-pointed to `"mint_requirements"`; unit tests: the old mint requests at `:1229`,
    `:1247`, `:2401` become one-element batches, the old mint tests keep their subjects;
    `request_names_match_the_name_arms` `:2456` follows the rename)
  - `crates/htui/src/store_worker.rs` (the variant swap `:1530-1547`; its doc; `name()` arm `:2093`; the
    requirement requests' or-list `:3651`)
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (M1's mint `save` path `:984-997` sends a one-element
    `MintRequirements` so the tree keeps working until T5; `land` `:1090` matches `Minted { id, key, .. }`; the view's
    `mint_refused` `:1220` calls the batch-shaped fn with one part; unit tests: the `mint` helper's pattern `:2107`,
    `:2820`, `:2838`, and the `Minted` literals `:2501`, `:2521`, `:2655`)
  - `crates/htui/tests/it/workspaces_requirements_pg.rs` (the three `MintRequirement` requests `:118`, `:141`,
    `:251`); `git grep -n 'MintRequirement\b'` at `2c73105c` lists exactly these sites and the ones above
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
  `R-DRV-1.3`, the fixture's child counter for `R-DRV-1` being 2); `a_batch_with_a_foreign_maintained_project_claims_nothing` (a stranger owns `agy`'s spec: refused
  with `not_the_maintainer("agy")`, the scope row's spec still unclaimed, nothing minted);
  `an_earlier_index_not_before_its_element_is_refused`; `an_empty_batch_is_refused`;
  `a_store_refusal_mid_batch_leaves_nothing` (a part in `vulkan-tutorials` refining the head: the reach sentence,
  no row); `mint_refused_knows_every_pre_insert_refusal`. Ported: every old mint test's subject (hedge, gate, blank
  body, area of another project). Postgres (`workspaces_requirements_pg.rs`): `a_split_lands_whole_on_postgres`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- requirements:: store_worker:: ui::tabs::workspaces::
  cargo nextest run -p htui --all-features -E 'binary(it) and test(/^workspaces_requirements/)'
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

### T5: The new-requirement modal on the sub-tab (after T2, T3, T4)

- **Files**:
  - CREATE `crates/htui/src/ui/tabs/workspaces/requirements/new.rs` (`NewRequirement` modal: the subject)
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` (`RequirementsView` (`:292`) holds `compose:
    Option<Box<NewRequirementModal>>`; `RequirementsNew` opens it from `on_browse_key` (`:803`, in the tree and the
    graph alike) after D10's pre-checks (`busy`, `another_owners_card`); while it is open `captures()` and
    `form_open()` answer `true` (the tab hands it every key, `workspaces/mod.rs:2158-2163`, and history `restore` and
    `reveal` refuse as for a form) and `key_stack` (`:405`) answers the modal's; replies, `on_refresh`, mouse and
    paste are routed to it; landing per D18; `HINT_WRITES` (`:136-141`) names `Act::RequirementsNew`; the field
    form's mint mode removed: the `Act::New` arms of `write_key` (`:722-750`), the `FormTarget::Mint` arm of `save`
    (`:984-997`), the view's `mint_refused` (`:1220`) and its hedge in `on_reply` (`:1361-1370`) move to the modal,
    `SELECT_AN_AREA` (`:126`) goes with its last user; its unit tests on the form's mint (helper `mint` `:2101`,
    `a_read_that_shows_the_mint_does_not_land_it` `:2467`, `a_failed_mint_rereads_the_tree_and_keeps_the_draft`
    `:2593`, `a_mint_whose_reread_failed_lands_and_reads_nothing_more` `:2646`,
    `n_on_a_requirement_row_opens_a_nested_form` `:2808`, `a_mint_refused_before_its_insert_is_a_plain_refusal`
    `:3072`) keep their subjects on the modal (landing, the unread re-read, the hedge, the plain refusal) or go
    with the mode; `writes_on_another_owner_s_card_are_refused` (`:3835`) stays as it is (D10))
  - `crates/htui/src/ui/tabs/workspaces/requirements/forms.rs` (the mint mode goes: `FormTarget::Mint`,
    `RequirementForm::mint`/`mint_under` (`:231-250`, the target's doc `:162`) and their unit tests (e.g. `:611`); amend and the area form stay)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (while the requirements sub-tab is shown: `on_refresh` (`:2642`)
    also calls the view's; `wants_mouse`/`on_mouse`/`covers_panes` (no override today) forward to it; `on_reply`
    (`:2225`, the requirements arm `:2289-2301`) also hands the view `StoreReply::ChatAccepted { .. }`,
    `StoreReply::Chat(_)` and `Failed { request }` for `REQUIREMENT_REWRITE` and `"chat_cancel"` while its modal is
    open; `absorbs_failure` (`:2479`) adds `REQUIREMENT_REWRITE`; `render` (`:2528`) draws the panes as browsing and
    then the open modal over the whole tab body `area`, as `Mode::Choosing`'s chooser (`:2580-2590`))
  - `crates/htui/src/keys/catalogue.rs` (`Act::RequirementsNew` (after T3's acts), `[requirements] new`, `["N",
    "n"]`, the row in the `[requirements]` block after `requirements.toggle_view` (`:2201-2207`), position 292,
    `CATALOGUE.len()` 292 → 293), `crates/htui/src/keys/views.rs` (`COMPOSE_REQUIREMENT_REVIEW`;
    `WORKSPACES_REQUIREMENTS` per D16; resolve tests, among them the existing `resolve(WORKSPACES_REQUIREMENTS, "n")
    == [Act::New]` (`:2619`) and `"N" == [Act::WorkspacesNew]` (`:2628`), both now `[RequirementsNew]`; `VIEWS`
    sources gain `new.rs`; `views.len()` 126 → 127), `crates/htui/src/keys/stack.rs` (`DECLARED` + 1, appended:
    133 → 134), `docs/htui-keys.md`
  - CREATE `crates/htui/tests/it/workspaces_requirement_new.rs`; `crates/htui/tests/it/main.rs` (`mod`, beside
    `workspaces_requirements` `:82`); `crates/htui/tests/it/snapshots/it__workspaces_requirement_new__*.snap`
    (CREATE); `crates/htui/tests/it/workspaces_requirements.rs`, whose field-form mints go: M1's
    `area_new_nested_amend_and_withdraw_work_from_the_sub_tab` (`:549`) loses its two `n` mints (now here);
    `n_on_an_area_mints_the_next_key_in_it` (`:716`) and its `minted` frame go (its subject is
    `enter_creates_the_head_and_the_kept_split_and_lands_on_it`); `a_non_maintainer_is_answered_and_nothing_is_
    written` (`:679`), `a_rebound_save_saves_a_requirements_draft` (`:968`), `f1_opens_help_from_a_form_and_the_
    form_stays` (`:989`) and `a_write_in_flight_swallows_keys_but_save_says_so` (`:1009`) press `n` for the mint
    form: each keeps its subject on the area form (`a`); and D19's 14 frames whose hint row moves
    (`it__workspaces_requirements__*`, `it__workspaces_tab__sub_tab_requirements_100`)
- **Types and signatures**:
  ```rust
  // ui/tabs/workspaces/requirements/new.rs
  pub(crate) enum ScopeChoice { Workspace, Project(ProjectId) }
  /// D10, pure.
  pub(crate) fn allowed_parents(snapshot: &RequirementsSnapshot, scope: ScopeChoice) -> Vec<RequirementId>;
  /// What the cursor offers the presets (D10, D11): the view fills it from `cursor_subject()` (M2's rule in the
  /// graph, `Row::anchor` in the tree) and the area of an `Area` row or of that requirement.
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
  pub(crate) struct Cursor { pub(crate) requirement: Option<RequirementId>, pub(crate) area: Option<RequirementAreaId> }
  pub(crate) struct ReviewRow { project: Option<ProjectId> /* None = the head */, area: Option<RequirementAreaId>,
                                body: String, kept: bool, keepable: Result<(), &'static str> }
  pub(crate) struct NewRequirementModal { frame: ComposeFrame, stage: Stage, describe: TextField,
      scopes: Vec<ScopeChoice>, scope: usize, turn: Option<RewriteTurn>, note: Option<String>,
      rows: Vec<ReviewRow>, cursor: usize, refines: Option<RequirementId>, priority: Priority,
      edit: Option<TextArea>, edited: bool, sent_description: String, busy: bool, ask: Option<Ask> }
  pub(crate) enum ModalOutcome { Stay, Close, Created(RequirementId, String) }
  impl NewRequirementModal {
      /// `workspace`: the shown workspace's name (`WorkspaceSummary.name`; the view keeps it beside the slug
      /// it holds in `labels` today, `show` `:339`), for the title and `RewriteScope::Workspace`.
      pub(crate) fn open(snapshot: &RequirementsSnapshot, owner: Owner, cursor: Cursor, workspace: &str,
                         ctx: &Ctx<'_>) -> Self;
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
  - `tests/it/workspaces_requirement_new.rs` (harness over `register_all` with the scripted agent runtime of
    `tests/it/templates.rs`'s `open_with_agent(Script)` (`:1354-1376`, private there: copy its setup: the fixture's
    agents disabled, `scripted_row()`, `FakeAdapter` behind `SharedAdapter`), `light_model` set to the scripted
    agent with `MemStore::set_app_setting("light_model", LightModel { .. }.to_value())` before the harness; then the
    path of `workspaces_requirements.rs`'s `on_platform`/`requirements_of` (`:40-75`): `1`, `j` three times, `o`
    (Platform), `l`, `l` (overview → components → requirements), `render`, `tab` (the detail focused); `agy` is
    three `j` further):
    `n_opens_the_modal_preset_to_the_workspace` (snapshot `describe_100`);
    `a_rewrite_reviews_the_model_s_draft_with_its_split` (scripted JSON with `refines: "W-PLT-1"` and an `agy` split;
    snapshot `review_split_100`); `enter_creates_the_head_and_the_kept_split_and_lands_on_it` (keys read back
    from the store, cursor on the head, notice `created W-PLT-1.2 · split into R-DRV-2`);
    `a_dropped_split_is_not_created`; `without_a_light_model_the_text_is_reviewed_as_typed` (no setting; snapshot
    `fallback_no_model_100`; the PRD's "works without a model" testkit test); `a_rewrite_that_never_answers_
    times_out_after_sixty_refreshes` (a script that never ends its turn; 60 refreshes = 240
    `harness.app().update(Action::Tick)` (`TICKS_PER_REFRESH = 4`, as `tests/it/backlog.rs:292-294` drives them);
    review as typed, one `ChatCancel` sent); `an_unreadable_reply_falls_back`; `the_size_persists_across_a_restart` (`ctrl-right`
    twice, a second `App` over the same memory `UiStore` opens at +8 columns); `f11_maximises` (snapshot
    `maximised_80`); `a_project_requirement_from_the_project_row` (`agy` entry, scope preset `agy`, `refines`
    `R-DRV-1` from the cursor, created `R-DRV-1.3`); `esc_closes_and_nothing_is_written` (store unchanged).
  - `requirements/mod.rs` unit: `n_opens_the_modal_in_the_tree_and_in_the_graph` (the cursor's requirement is
    `subject(row)`: on an own `⇢`/`↑ from` row in the tree its anchor, in the graph on an own card the card's);
    `writes_on_another_owner_s_card_are_refused` unchanged (D10).
  - `views.rs`: `resolve(WORKSPACES_REQUIREMENTS, "N") == [RequirementsNew]`, `"n"` → `[RequirementsNew]`;
    `resolve(COMPOSE_REQUIREMENT_REVIEW, "space") == [ComposeKeep]`, `"p"`, `"a"`, `"l"` → `[PriorityLater]`,
    `"j"` → `[ListDown]`.
- **Snapshots (D19)**: new `it__workspaces_requirement_new__{describe_100,review_split_100,fallback_no_model_100,
  maximised_80}`; moved by their hint row alone (`n new` → `N new`): the 13 `it__workspaces_requirements__*` and
  `it__workspaces_tab__sub_tab_requirements_100`; deleted: `it__workspaces_requirements__minted`. Run
  `cargo insta test -p htui --all-features --test it -- workspaces_` then `cargo insta pending-snapshots` and read
  every `.snap.new`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- ui::tabs::workspaces:: keys::
  cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^templates::/))'
  cargo insta test -p htui --all-features --test it -- workspaces_; cargo insta pending-snapshots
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
| M1/M2's names move under M3 | Low | M1 and M2 landed; the names were checked at `2c73105c` (Verified claims) and the briefs cite today's lines |
| The `mint_in` extraction changes a literal and needs a new `.sqlx` entry | Medium | T1's `SQLX_OFFLINE` check with `.sqlx` clean; restore the literal rather than prepare |
| Deadlock between two batches over the same areas | Low | D3: an ordinary failed write, nothing half-landed; noted, not retried |
| The light model answers prose, not JSON | Medium | D7 strict parse, D9 fallback to the person's text with a line; the review always works |
| A rewrite run's transcript reaches a prompt before acceptance (`R-ID-6`) | Low | a chat run has `item_id NULL`, which the transcripts index never lists (`model/indexer.rs:258`); T2 adds no reader; a host check owed |
| The shell's seam drag steals the modal border | Medium | D15's `covers_panes`, T3's test |
| Key validator refusals for the new context and stacks | High | D16's `SHADOWING` pairs; no `GLOBAL`/`LAYOUT` in compose stacks; T3/T5 run `keys::` and `the_compiled_defaults_validate` |
| MOD-117/MOD-119 add acts or a context in parallel | Medium | appended rows and positions; renumber at collect (count pins listed per task) |
| Help-mode changes regress the Skills editors' agent help | Medium | `HelpPurpose` keeps every help behaviour shared; T2 keeps the `EditHelp` tests and runs `templates::` in T5 |

## Acceptance

- [ ] T1-T5 complete; `CASES` 460 green on MemStore and PgStore; the two Pg race tests green; no new `.sqlx` entry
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

Fact-checked 2026-11-24 against `2c73105c` (`hr/MOD-118`: main with MOD-44, MOD-117, MOD-118 M1 and M2 merged), by
reading the tree (`git grep`, `git show HEAD:<path>`); no build and no compile probe (no construct in the plan is
new to the workspace's 1.98.1). Verdicts: `verified` (true at HEAD; a moved pin is noted and the plan now cites
today's); `falsified → amended` (wrong at HEAD, the plan was changed); `unverifiable` (needs a run or the host).

| Claim | Verdict | Evidence at `2c73105c` |
|---|---|---|
| `frozen_capture` only resolves the light model into `SnapshotCapture`; the turn runs in `engine/capture.rs` `run_end_turn` under `CAPTURE_DEADLINE` (10 min) | verified (pin moved) | `htui-orch/src/graph.rs:1159-1180`; `engine/capture.rs:36`, `:375` |
| `resolve_light_model(&BTreeMap<String, Value>) -> Option<LightModel { agent_id, model }>`, `None` for unset or malformed | verified (pin moved) | `htui-core/src/prompt/settings.rs:1117-1128`, `:1155-1161` |
| `Backend::app_settings()` exists | verified (pin moved) | `htui-store/src/backend.rs:466` |
| MOD-55's help path: `StoreRequest::EditHelp` → `AgentRuntime::start(.., model: Option<String>, Opening::Help)` → `run_chat` in `ChatMode::Help`, no tools, deny-all, one turn, a `chat` run with `phase_name` `edit_help` | verified (pins moved) | `store_worker.rs:293-307`; `agent_worker.rs:1669-1690` (serve), `:3151-3160` (`start` signature), `:3201-3221` (scrub), `:3300-3306` (`for_edit_help`), `:3677-3723` (`Opening`, `ChatMode`), `:6229` (`run_chat`); `model/run.rs:477`, `:497-556` |
| `start` falls back to the agent's `default_model` only when `model` is `None`; a disabled or missing agent is its refusal | verified | `agent_worker.rs:3232-3246`, `:3260` |
| `run_step.phase_name` has no CHECK; a new phase needs no migration | verified | `model/run.rs:520-521` doc |
| The testkit harness routes `EditHelp` to the real runtime, so a new runtime request joins that list (and the store loop's two) | verified (pins moved) | `testkit.rs:394-430` (`:400`); `store_worker.rs:3433`, `:4901` |
| Chat runs (`item_id NULL`) are never listed by the transcripts index | verified | `htui-core/src/model/indexer.rs:258` |
| The prompt library is per-project templates with roles `Phase`/`Judge`/`Handoff`; one-shots keep fixed text in code | verified | `prompt/defaults.rs:226`; `prompt/template.rs:39-46`; `prompt/edit_help.rs:73`; `capture.rs:384` |
| `edit_help::proposal` takes the reply's last closed fenced block | verified | `prompt/edit_help.rs:165-171`; its `scan` is private (`:192`), so D7 reuses `proposal` |
| `WriteStore` implementors are exactly `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` (MOD-44/117 added none) | verified (pins moved) | `git grep 'impl.*WriteStore for'`: `mem.rs:14378`, `pg/write.rs:3805`, `writer.rs:438`, `htui-agent/src/conformance.rs:811`, `htui-agent/tests/it/recorder.rs:499`; `backend.rs:6` |
| Pg `mint_requirement` is one transaction reading the parent `FOR SHARE`, counters by upsert | verified (pin moved) | `pg/write.rs:13597-13777` (`FOR SHARE` `:13636`, counter upserts `:13687`, `:13703`) |
| A `.sqlx` entry is keyed by the literal query, so moving a `query!` unchanged into a helper needs no prepare | verified, D2 amended | SHA-256 of each of the six literals in `mint_requirement` (whitespace included) names an existing `crates/htui-store/.sqlx/query-<hash>.json`; so re-indenting a raw string would need a prepare: D2 says not to |
| Mem mint checks every refusal before a counter moves, under one write lock; `MemStore::write` has no rollback | verified (pins moved) | `mem.rs:11017-11130`; `write` `:1909-1916` (records activity, no rollback) |
| `CASES.len()` is pinned at 453 in `mem_store.rs` and `pg_conformance.rs` | falsified → amended | 457 at `htui-core/tests/it/mem_store.rs:77` and `htui-store/tests/it/pg_conformance.rs:108` (MOD-143, MOD-44 added four); T1 makes it 460 |
| The MOD-149 block of `CASES` and its helpers | verified (pins moved) | `conformance.rs:592-599` (list), `:1949-1969` (`boxed` arms), `:26407-26468` (helpers), cases `:26472`, `:26635`, `:26688` |
| A batch element whose id is an existing requirement's is refused with "the element's sentence" on both stores | falsified → amended | Mem: `Constraint(already_exists(..))` (`mem.rs:11065-11069`); Pg: the server's unique-violation text (`htui-store/src/error.rs:43-45`); conformance asserts any `Constraint` (`conformance.rs:23823`); T1 says so |
| The conformance fixture's next `htui` key in `ENT` is `R-ENT-3`; `platform_orch` makes `W-ORCH-1` | verified | `conformance.rs:26444-26455`, `:26654` |
| The two Pg race tests exist as the pattern | verified (pin moved) | `htui-store/tests/it/pg_criteria.rs:222`, `:284` |
| `UiState.modals` and `[modal.<name>]` round-trip but nothing reads them | verified (pins moved) | `ui/state_file.rs:63`, `:86`, `:152-158`, `:210-213`, `:241-243`; no `.modals` outside `state_file.rs` |
| `Ctx` has no access to the UI state; `App` holds `ui: UiState` and `save_ui_state` | verified, D14 amended | `app/state.rs:104-140`, `:568`, `:706-711`; 61 `Ctx::new` call sites, so D14 adds a `with_modals` builder (as `with_editor_area` `:403`) |
| `App::dispatch_mouse` runs `shell_mouse` before the tab's `on_mouse` | verified (pin moved) | `app/state.rs:1412-1437`, `shell_mouse` `:1463`, `wheel_key` `:1446` |
| `Tab::on_refresh` is called once a second on the active tab | verified | `ui/tabs/registry.rs:120-123`; `app/update.rs:29` (`TICKS_PER_REFRESH = 4`), `:395-411` |
| The Workspaces tab forwards `on_refresh`, `wants_mouse`/`on_mouse` to the requirements view | falsified → amended (T5 adds them) | `workspaces/mod.rs:2642-2659` (`on_refresh`: overview and components only); no `wants_mouse`/`on_mouse` override in its `impl Tab` (`:2116-2800`) |
| `Harness::refresh()` drives a refresh | falsified → amended | no such method (`testkit.rs` API); tests send `Action::Tick` four times per refresh (`tests/it/backlog.rs:292-294`) |
| `kit::modal::Modal` with `ModalSize::Fixed` clamps to the area | verified | `ui/kit/modal.rs:40-59`, `:95`, `:109` |
| `ui/kit/compose.rs` is free | verified | `ui/kit/` holds no `compose.rs`; `htui_core::compose` (docker compose) and `ui/tabs/backlog/detail/compose.rs` are other paths |
| `N` is `workspaces.new` and in `WORKSPACES_REQUIREMENTS`; `n` is `common.new` there | verified (pins moved) | `catalogue.rs:1964-1970`, `:1373`; `views.rs:1444-1472`; tests `views.rs:2619`, `:2628` |
| `WORKSPACES_REQUIREMENTS` after M2 and MOD-117: `v` joined it; `workspaces.start_stop` (`space`) and the components sub-tab's acts did not | verified | `views.rs:1444-1472`; `catalogue.rs:2005-2014`; `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` `views.rs:1525-1545` |
| Every chord D16 assigns is free in the stacks it joins | verified | `[compose]` is new; `[requirements]` holds no `N`/`n` (`catalogue.rs:2157-2224`); `MODAL_GLOBALS` (`views.rs:40-57`) has no pane, layout, `tab` or `space` act; `[field]` binds `enter`, `esc`, arrows, `home`, `end`, `backspace`, `delete`, `pgup`/`pgdn` only (`catalogue.rs:2772-2810`) |
| `ctrl-left/right` are `NextPane`/`PrevPane` (Global) and `ctrl-up/down` the activity split (Layout); `f11` is free | verified (pins moved) | `catalogue.rs:1247-1262`, `:2701-2716`; no `"f11"` in the catalogue; `f1`..`f12` parse (`keys/chord.rs:505-510`) and pass the modal filter (`:56`) |
| Agent help's arrows beside a text field need `SHADOWING` pairs with `FieldLineUp/Down` | verified | `catalogue.rs:2942-2944` |
| A same chord twice in one context is refused unless allow-listed, hence `[compose] area` rather than sharing `[requirements] new_area`'s `a` | falsified (the reason only) → no design change | the validator's per-context pass skips view contexts (`is_view` doc, `catalogue.rs:388-393`; `[requirements]` is one); the stack check applies where both meet in one stack (`STATE_GUARDED` doc `:2967-2969`); `area` lives in `[compose]` because the compose stacks hold it |
| `Context::ALL.len()` is 56, the last `Answer => 55` | falsified → amended | 58, `Answer => 57` (`catalogue.rs:3073`, `:3083`; MOD-117 M1 `settings.catalogue`, MOD-44 M3 `settings.targets`); `Compose => 58`, 59 |
| `CATALOGUE.len()` is 268 after M1 (`RequirementsOpen => 267`); M3's acts are `268..=282`, `RequirementsNew` 283 | falsified → amended | 277, last `WorkspacesStartStop => 276` (`catalogue.rs:3683`, `:3812`); `RequirementsOpen => 272`, `RequirementsToggleView => 275`; T3: `277..=291`, 292; T5: 292, 293 |
| `DECLARED` + 4 (T3), + 1 (T5); HANDOFF's base 126 | falsified (HANDOFF's base) → amended | 129 (`keys/stack.rs:556`, MOD-44 M3 P43 added three after HANDOFF's note): 133, then 134 |
| The view-led stack count | verified, pinned | `views.rs:3037` `views.len() == 122`: 126 after T3, 127 after T5 |
| `COMPOSE_DISCARD` = only(Confirm, ..), `MODAL` | falsified → amended | `every_view_layer_comes_first_and_every_modal_stack_ends_modal` (`views.rs:3015-3040`) needs a view layer first outside `NOT_VIEW_LED` (`:1707-1716`); D16: view(Compose, []) first, as `WORKSPACES_CONFIRM` (`views.rs:1187-1188`) |
| Catalogue rows may be appended anywhere | falsified → amended | `catalogue_blocks_follow_context_all` (`catalogue.rs:3100-3107`): `Compose` rows go last (its context is last), `RequirementsNew`'s in the `[requirements]` block |
| `TextArea` breaks the line on `Enter` and never submits; the owner saves on `form.save` | verified | `ui/text_area.rs:1-16` |
| The skeleton's numbers: default `(96, 28)`, floor `(60, 16)`, steps 4/2, `F11` toggles | verified | `spikes/ui-skeleton/src/main.rs:195-207` (`F11` toggles full ↔ `(96, 28)`; D13's "the last unmaximised size" is the plan's choice); `req_extra_lines` `modal.rs:1072` |
| Integration tests can drive the real runtime with a scripted agent | verified | `tests/it/templates.rs:1354-1376` `open_with_agent(Script)` (private helper), `:1404` `ctrl_g_proposal_accept_and_save`; `MemStore::set_app_setting` `mem.rs:1070` sets `light_model` |
| The worker's gate claims an unowned spec before writing, so a per-project gate in sequence could leave a claim behind | verified (pin moved) | `requirements.rs:1047-1082` (`gate`, `gate_after_read`) |
| M1's `RequirementsSnapshot` (`workspace`, `projects`, `writable`) and `ProjectRequirements.maintainer` | verified | `requirements.rs:105-150` |
| M1's `tree::Row` variants and the cursor rule | verified, D10 amended for M2 | `tree.rs:82-125` (`anchor` `:115`); M2's `subject` (`requirements/mod.rs:456-462`) gives a graph link card its own requirement; `another_owners_card` `:655-674` refuses `n` there (`writes_on_another_owner_s_card_are_refused` `:3835`) |
| `RequirementsView::reveal(id, key)` lands the view | falsified → amended | `reveal(&mut self, id, key: &str, ctx) -> Revealed` (`requirements/mod.rs:1504-1530`), refused while a form is open; the tab selects the entry from `take_landed` (`workspaces/mod.rs:2295`) |
| `StoreRequest::MintRequirement` and every constructor of it | verified (listed) | `store_worker.rs:1530`, `:2093`, `:3651`; `requirements.rs:753`, `:1229`, `:1247`, `:2401`; `requirements/mod.rs:990`, `:2107`, `:2820`, `:2838`; `tests/it/workspaces_requirements_pg.rs:118`, `:141`, `:251` |
| `RequirementWrite::Minted { id, key }`, `mint_refused`, `MINT_NAME` = `REQUEST_NAMES[4]` | verified | `requirements.rs:646-651`, `:350-374`, `:280-307`; the `Minted` constructions in D12 |
| The field form's mint mode (`forms.rs`) | verified | `forms.rs:162`, `:231-250` (`mint`, `mint_under`) |
| Demo fixture: `W-PLT-1`, `W-PLT-1.1`, `R-DRV-1` (refining `W-PLT-1`), `R-DRV-1.1/1.2`; counters; only `htui` has a spec | verified | `fixtures.rs:2177-2190` (`ENT` 2, `PLT` 1, `DRV` 1; children `REQ_PLT_1` 1, `REQ_DRV_1` 2), `:2297-2345`, `:2138-2150`; so `W-PLT-2`, `R-ENT-3`, `R-DRV-2`, `R-DRV-1.3`, `W-PLT-1.2` are the next keys |
| The Workspaces sub-tabs read overview, components, requirements | verified, T5 amended | `workspaces/mod.rs` `SubTab`; `tests/it/workspaces_requirements.rs:61-75` presses `l` twice (the plan's single `l` was M1's) |
| `HINT_WRITES` names `Act::New`; the frames that show it | verified | `requirements/mod.rs:136-141`; `n new` in the 13 `it__workspaces_requirements__*.snap` and `it__workspaces_tab__sub_tab_requirements_100.snap` |
| The help turn's reply frames | verified | `StoreReply::ChatAccepted`, `Chat(ChatFrame::{Event, Ended, Failed})` (`agent_help.rs:520-575`) |
| `App::is_fresh` keeps the newest request per origin and kind | verified | `app/state.rs:1140-1162` (`std::mem::discriminant`) |
| Every check command's module and filter exists | verified | `tests/it/main.rs` of `htui-core` (`mem_store`), `htui-store` (`pg_conformance`, `pg_criteria`), `htui-agent` (`recorder`), `htui` (`keys`, `keys_file`, `no_hardcoded_keys`, `shell`, `templates`, `workspaces_*`); lib modules `store::mem`, `prompt`, `model::run`, `agent_worker`, `store_worker`, `requirements`, `keys`, `app`, `ui::tabs::workspaces`; `--default-keys --print-keys` (`cli.rs:600-607`, `keys_file.rs:824-846`); cargo-insta 1.48, nextest 0.9.151 present. `env -u HTUI_TEST_QDRANT_URL` dropped (the sandbox's test Qdrant is tmpfs); T5's `cargo insta test` scoped to `--test it -- workspaces_` |
| D3: two batches over the same areas in opposite order abort one with `40P01`, nothing half-landed | unverifiable | needs a Postgres run; T1's race tests cover the batch-versus-withdraw case only |
| The 60 s budget holds for a cold CLI start of the light model | unverifiable | host check ("Owed on the host") |

### Task independence and brief size

Touched files per task (at `2c73105c`): **T1** `htui-core` `store/{traits,mod,mem,conformance}.rs`,
`tests/it/mem_store.rs`; `htui-store` `pg/write.rs`, `writer.rs`, `tests/it/{pg_conformance,pg_criteria}.rs`;
`htui-agent` `src/conformance.rs`, `tests/it/recorder.rs`. **T2** `htui-core` `prompt/{requirement_rewrite,mod}.rs`,
`model/run.rs`; `htui` `store_worker.rs`, `agent_worker.rs`, `testkit.rs`. **T3** `htui` `ui/kit/{compose,mod}.rs`,
`app/{state,action,update}.rs`, `ui/tabs/registry.rs`, `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`.
**T4** `htui` `requirements.rs`, `store_worker.rs`, `ui/tabs/workspaces/requirements/mod.rs`,
`tests/it/workspaces_requirements_pg.rs`. **T5** `htui` `ui/tabs/workspaces/requirements/{new,mod,forms}.rs`,
`ui/tabs/workspaces/mod.rs`, `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`,
`tests/it/{workspaces_requirement_new,workspaces_requirements,main}.rs`, snapshots (`it__workspaces_requirement_new__*`
new, 14 moved, `it__workspaces_requirements__minted` deleted).

Intersections: T2∩T4 `store_worker.rs`; T3∩T5 `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`; T4∩T5
`ui/tabs/workspaces/requirements/mod.rs`; every other pair is empty. The lane runs T1 → T2 → T3 → T4 → T5 serially on
one checkout, so none of them conflicts; T3 and T5 move the same count pins in that order.

Briefs (`.claude/plans/mod-118-m3-requirement-modal.briefs/T<n>.md`): T1 carries D1-D3; T2 D4-D9; T3 D5, D13-D17;
T4 D1, D12; T5 D8-D13 and D16-D18 (trimmed from D7-D19 to stay near 300 lines; the brief says why). Lines: T1 142,
T2 182, T3 213, T4 130, T5 301.
