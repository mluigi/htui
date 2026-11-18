# Plan: MOD-166 M3 - Visibility in the Memory pane

**Source PRD**: `.claude/prds/mod-166-memory-freshness.prd.md`
**Selected Milestone**: 3 (Visibility)
**Complexity**: Large (5 tasks, ~25 files; one serial lane)
**Routing**: plan path on the PRD (PRD gate passed in M1), `/handoff-run` 2026-11-18, sandbox `hr/MOD-166`. Models all inherit.
**Status**: fact-checked 2026-11-18 (23 claims: 15 confirmed, 8 partly or carrying a hazard; amended A1-A12 below, binding on the tasks).

**Outcome (2026-11-18)**: built (T1-T5, `cea2e137`..`6ba8e907`); `rust-reviewer` in two areas (area A: 6 Low; area B: 2 Medium, Lows), applied in fix round R1a/R1b (`53666445`..`73f45f5f`, `MemoryPinChange::Keep` added to D3). Final gate 10,514/10,515 (the known `cache::` flake), slow sweep green.

## Summary
The Settings › Hierarchy › Memory pane (`htui/src/ui/tabs/settings/memory.rs`) learns what M1 and M2 store. The list
shows each suspect entry's reason and a trusted mark. `Enter` opens a detail view ("why is this here"): provenance,
evidence, pin, stamps, suspicion and the re-validation note, the usage counters, the recent runs whose prompts showed
the entry, and the revisions. Three person actions join new/edit/body/retire: re-confirm, trust/untrust, and (on a
person's own entry) set its pin paths and requirement keys, checked as a run's are and pinned at this box's
default-branch head. A trusted entry is labelled `person-trusted` in prompts. No migration.

## Shared decisions (every brief carries this section)

**Carried from the PRD gate and M1/M2, unchanged.** Pins name paths only. A suspect entry stays out of prompts.
`set_memory_trusted` and `reconfirm_memory_entry` (M1) are the person's verbs; any revise clears `suspect_note` (M2).
The pane holds no store handle (`R-NF-3`): every read and write goes through `ctx.request` to `crate::memory::serve`.
Every key is a catalogue act, configurable through `keys.toml`; no hard-coded key.

**Plan decisions** (the PRD's open questions that concern M3):
- **D1. Trust label in prompts.** `SnapshotMemoryEntry` gains `#[serde(default)] trusted: bool`, set by `freeze` from
  `entry.freshness.trusted`. The memory section renders `trust="person-trusted"` for a trusted entry, else the
  source's label as today. Not `pinned`: since M1 "pin" names a path pin, and the prompt must not say an entry is
  pinned when it is not. `MemorySource::trust`'s doc line ("MOD-166 adds `pinned`") is corrected. An old snapshot
  decodes with `trusted: false` and renders byte-identically.
- **D2. Recent runs that showed an entry.** New `WriteStore::memory_showings(id) -> Result<Vec<MemoryShowing>>` (a read
  on `WriteStore`, `open_permissions`' precedent: run steps' trim records are read live, memory is not mirrored).
  Bound: the newest `MEMORY_SHOWINGS_SCAN_RUNS` (200) runs of the entry's project by `(queued_at DESC, id DESC)`;
  of those, the runs with at least one step whose `trim_record.memory.shown` is an array holding an element whose
  `id` is the entry's; one row per run, newest first, at most `MEMORY_SHOWINGS_MAX` (10). An unknown entry answers
  `vec![]`. `MemoryShowing { run_id: RunId, item_id: Option<ItemId>, item_key: Option<String>, status: RunStatus,
  queued_at: DateTime<Utc>, steps: i32, failed: i32 }` (`steps`: that run's steps showing it; `failed`: of those,
  `status = 'failed'`, `finish_run`'s tally rule).
- **D3. Person pins and stamps: a new verb.** `WriteStore::set_memory_facts(id, expected_version, facts: MemoryFacts,
  author_id: UserId, box_id: Option<BoxId>) -> Result<MemoryUpdate>` with
  `MemoryFacts { pin: Option<NewMemoryPin>, requirement_keys: Vec<String> }`. It **replaces** both: `pin: None` clears
  the pin, an empty key list clears the stamps. Checked in the order NotFound, divergence, closed
  (`memory_entry_closed`), not a person's entry (`source <> person`: `Constraint(MEMORY_FACTS_PERSON_ONLY)`), pin shape
  (`memory_pin_is_well_formed`, else `MEMORY_PIN_REFUSED`), pin repo not of the entry's project
  (`MEMORY_PIN_OUTSIDE_THE_PROJECT`), more than `MEMORY_STAMPS_MAX` distinct keys (`Constraint(memory_stamps_too_many())`),
  a key that does not name exactly one requirement of the entry's project (`Constraint(memory_stamp_unknown(key))`,
  the text names the key; withdrawn requirements count, as a run's stamp of one does), author, box. Keys are trimmed
  and de-duplicated in order. Effect: the pin with `pin_box_id = box_id`; each key stamped at the requirement's
  current id, key and version; `version + 1`; a revision `facts_set` with the author. State, suspicion, text,
  `confirmed_at`, baseline and `trusted` stay; `suspect_note` clears (M2's rule). No migration: the revision reason
  is free text, and the author CHECK only restricts author-less reasons.
- **D4. Which entries take which action.** Re-confirm: any live entry (the store's rule). Trust/untrust: any live
  entry. Pin and keys: a person's entry (`source = person`) only; on a run's entry the key is refused in place
  ("a run's entry keeps the pin and keys its run wrote: re-confirm or trust it"), nothing sent.
- **D5. Where the pin's commit comes from (the store worker, `crate::memory`).** The TUI's box is
  `backend.box_info()`; a repo's checkout on it is its `repo_box_paths(repo)` row for that box; the head is
  `htui_orch::isolate::git::branch_target(path, &repo.default_branch)`; held paths come from
  `htui_orch::isolate::git::paths_at(path, head, paths)`. Both are gix reads: run them in `tokio::task::spawn_blocking`.
  - **Set facts with paths**: every project repo with a checkout here is tried; the pin goes to the repo whose head
    holds the most of the paths (tie: the project's primary repo first, then id order, the capture's rule in
    `htui-orch/src/engine/capture.rs` `pin_of`). Unlike a run, a person is told rather than silently trimmed: unless
    the chosen repo holds **every** path, nothing is written and the reply is a refusal naming the missing paths
    (`not at <repo> <branch> head: a, b; nothing was written`). No repo: `pins need a git repo; this project has none`.
    No checkout here: `no repo of this project is checked out on this box`.
  - **Re-confirm**: a pinned entry whose pin repo is checked out here and whose every pinned path is held at that
    head has its pin moved to the head (`MemoryReconfirm.pin_commit = Some(head)`, box this box). Otherwise the
    re-confirm lands without moving the pin, and the outcome says why (`PinMove::Kept(reason)`), so the person knows
    the sweep may flag it again. Unpinned entries: `PinMove::Unpinned`.
- **D6. Store-worker family** (`crate::memory`, `crate::store_worker`). Four new requests, in this order after the
  existing five in `REQUEST_NAMES` (now nine): `memory_detail` (a read), `reconfirm_memory_entry`,
  `set_memory_trusted`, `set_memory_facts` (writes; `is_write` covers them, `memory_detail` is not a write).
  - `StoreRequest::MemoryDetail { project, id }` answers `StoreReply::MemoryDetail { project, id, detail: Box<MemoryDetail> }`
    with `MemoryDetail { revisions: Vec<MemoryRevision>, showings: Vec<MemoryShowing>, repos: Vec<(RepoId, String)>,
    item_key: Option<String> }` (`repos`: the project's repo names, for the pin line; `item_key`: the provenance item's
    key). Offline: refused before sending, as a write is (the pane already has no list offline).
  - `ReconfirmMemoryEntry { project, all, id, expected }`, `SetMemoryTrusted { project, all, id, expected, trusted }`,
    `SetMemoryFacts { project, all, id, expected, paths: Vec<String>, keys: Vec<String> }` answer as the existing
    writes do: `MemoryWritten` (with the re-read), `MemoryStale` on `Diverged`, the store's refusal as `Failed`.
  - `MemoryWrite` gains `Reconfirmed { id, pin: PinMove }`, `Trusted { id, trusted: bool }`, `FactsSet { id }`;
    `PinMove` is `Moved | Kept { why: &'static str } | Unpinned` and `MemoryWrite` stays `Copy` (A2).
  - D5's refusals are `StoreError::Constraint(<sentence>)`, so they reach the pane as `Failed` and the open form stays.
- **D7. Keys.** Four new acts in context `SettingsMemory`, appended to the catalogue (ordinals 263..266):
  `MemoryDetail` (`settings.memory.detail`, `enter`, "why is this here"), `MemoryReconfirm` (`reconfirm`, `c`,
  "re-confirm"), `MemoryTrust` (`trust`, `t`, "trust/untrust"), `MemoryFacts` (`pin`, `p`, "pin and keys").
  `MEMORY_BROWSE` gains all four; a new `MEMORY_DETAIL` stack holds `MemoryReconfirm`, `MemoryTrust`, `MemoryFacts`,
  `Back` and the list moves (which scroll the detail); a new `MEMORY_FACTS` stack is the form's (the `MEMORY_EDIT`
  shape: field, form fields, `FormSave`, `FieldCancel`). `docs/htui-keys.md` lists them.
- **D8. The list.** `row_line` becomes `{kind:<8} {subject:<column}  {state:<20}  {source:<6}  {confirmed:%Y-%m-%d}{trusted}`
  where `state` is `active`, `superseded`, `retired`, or `suspect: <reason>` (`suspect: requirement` is 20 chars), and `{trusted}` is `  trusted` or empty. The cursor row's note rows keep the
  body, then for a suspect entry `suspect since <YYYY-MM-DD>` and, if set, `note: <suspect_note>`.
- **D9. The detail view** (`Mode::Detail`). Opened by `MemoryDetail` on the cursor row (any state); sends
  `MemoryDetail`; draws from the row in the list plus the reply (`detail: None` until it arrives: "reading..." for
  the three reply-fed sections). Sections, in order, each a heading line then indented lines; empty facts read
  `none`:
  1. `why this is here` - `<kind> · <subject> · <state> · v<version>`; source line: `written by a person on <date>`
     or `written by run <run8> (item <key|id8>, <model>, commit <hash12>) on <date>`.
  2. `evidence` - one line per citation: `step <id8>: "<quote>"`, wrapped; a person's entry: `none`.
  3. `freshness` - `trusted: yes|no`, `person-touched: yes|no`, `pin: <repo name|repo gone> @ <hash12>: <paths, comma>`
     (box `<box8>`), `stamps: R-X-1 v3, ...`, `suspect: <reason> since <date>`, `note: <suspect_note>`.
  4. `usage` - `shown <n> · done <n> · failed <n>; since the last confirm: shown <n - baseline.shown> · failed <n - baseline.failed>`.
  5. `shown in` - one line per `MemoryShowing`: `<queued date> <run8> <item key|-> <status> · <steps> steps, <failed> failed`.
  6. `revisions` - newest first: `v<n> <date> <reason> <state> by <person|htui>` (`htui` when `author_id` is `None`).
  The list's moves scroll it; `Back` returns to Browse with the cursor on the same entry; the three actions work
  here as in Browse and the view stays open over the re-read (it re-requests the detail after a landed write).
- **D10. The facts form** (`Mode::Facts`). Opened by `MemoryFacts` on a live person entry. Two text rows: `paths`
  (prefilled with the pin's paths, space separated) and `requirements` (the stamps' keys, space separated). Split on
  whitespace and commas. Checked before sending: each path through `normalise_pin_path` (a refusal names it), at most
  `MEMORY_PIN_PATHS_MAX` paths, at most `MEMORY_STAMPS_MAX` keys; an unchanged form is `UNCHANGED`, nothing sent.
  `FormSave` sends `SetMemoryFacts` under the row's version; `FieldCancel` goes back. A `Failed` reply keeps the form
  open (the shell shows the sentence); `MemoryStale` rebases the version as the amend form does.
- **D11. Offline and busy.** Every new action goes through `write_refusal` exactly as edit/retire do (offline, refused
  read, not read, a write in flight); `MemoryDetail` too.

## Amendments from the fact-check (binding on the tasks; they override the decisions above where they differ)
- **A1 (C4).** `uq_requirement_key UNIQUE (project_id, key)` (0035): a key names at most one requirement of a project,
  so D3's "exactly one" is "exists". D3's resolution is the entry's project only: a workspace-scope `W-` key (another,
  hidden project) is refused by `memory_stamp_unknown` in M3 and noted as deferred. Withdrawn requirements stamp.
  There is no key-to-requirement read: the stores resolve keys inside the verb (Pg: one query on
  `requirement(project_id, key)`; Mem: the project's requirements).
- **A2 (C10).** `MemoryWrite` stays `Copy`, and `name`/`entry` stay `const fn(self)`: `PinMove` is
  `Moved | Kept { why: &'static str } | Unpinned` (no `String`). The landed notice reads the new commit from the
  re-read list's entry (`freshness.pin.commit`, first 12 chars).
- **A3 (C11).** `is_write` becomes an explicit list of the seven writes (`create`, `amend`, `retire`, `supersede`,
  `reconfirm`, `set_memory_trusted`, `set_memory_facts`); `memory_detail` is a read. `request_names_match_the_name_arms`
  asserts that split instead of `index > 0`. `StoreRequest` derives `Debug`: paths and keys are not secrets and may
  print; only `MemorySubject`/`MemoryBody` keep their length-only `Debug`.
- **A4 (C12).** T4 also owns `htui/src/keys/stack.rs` (append `MEMORY_DETAIL` and `MEMORY_FACTS` at the **end** of
  `DECLARED`; its length pin 117 -> 119; the index checks at [83], [84], [101]-[116] stay), `views.rs` `VIEW_STACKS`
  (~:1617) gains both, `MEMORY_FACTS` joins the capturing-stacks list after `"MEMORY_BODY"` (~:2453), and the
  catalogue length pin `assert_eq!(CATALOGUE.len(), 262)` becomes 266. T5 adds `ui/tabs/settings/memory_detail.rs`
  to the `VIEWS` source list (views.rs ~:1495) if that file names any `views::*`/`Act::*`; so T5 also owns
  `htui/src/keys/views.rs` for that one line.
- **A5 (C13).** `docs/htui-keys.md`'s toml block must equal `keys::print(&Keys::defaults())`
  (`keys_file::reference_page::the_key_reference_page_is_the_default_print`): regenerate it with
  `cargo run -q -p htui -- --default-keys --print-keys` and paste the block; add prose rows where the page has them.
- **A6 (C14).** `SnapshotMemoryEntry.trusted` is `#[serde(default, skip_serializing_if = "core::ops::Not::not")]`, so an
  untrusted entry serialises to the old bytes. The render site is `htui-core/src/prompt/render.rs:722-730`
  `memory_entry_block`. `prompt_memory.rs` asserts inline literals, not insta.
- **A7 (C15).** The new field breaks four struct literals, which T1 owns: `htui-core/src/model/memory.rs:1016`,
  `htui-core/src/model/run.rs:3026` (tests), `htui-core/src/prompt/fixtures.rs:850` and `:858`. `freeze` callers are
  unchanged.
- **A8 (C16).** Check filters: htui-core's `it` has no `store`/`memory` modules; Mem conformance runs under
  `mem_store::`. T1 runs `-- mem_store:: prompt_memory::`; T2 runs `prompt_memory::`.
- **A9 (C17, C23).** `hierarchy.rs` `on_reply` (~:1736) lists the memory reply variants explicitly: T4 adds
  `StoreReply::MemoryDetail`. The pane's `MemoryWritten` arm takes the mode (`core::mem::take`, ~:1043): T5 keeps
  `Mode::Detail` across a landed write (re-requesting the detail) and adds a `Failed { request: "memory_detail" }`
  arm, which leaves the detail with `read failed: <message>` in place of "reading...".
- **A10 (T1 note).** `MemoryPin.repo_id` is `Option` (`None`: repo deleted). D5's re-confirm treats it as
  `Kept { why: "the pin's repo is gone" }`; D9 renders `repo gone`.
- **A11 (C2).** MemStore's and PgStore's `MemoryEdit` only move an existing pin's commit and restamp from stored
  rows. T1 adds fields that replace the pin (or clear it) and replace the stamps outright, in both twins.
- **A12 (C5, C7).** No index serves `run(project_id, queued_at)`; the 200-run bound keeps the sort small (accepted,
  display-only). Git testkit: `repo_with_one_commit` commits on whatever `HEAD` names after `gix::init`; T3's tests
  read the branch from the repo and set `Repo.default_branch` to it, never a hard-coded `main`.

## Verified claims
| Claim | Verdict | Evidence |
|---|---|---|
| C1 five `impl WriteStore` (Mem, Pg, Writer, UsageSpy, SpyStore), no default bodies | confirmed | mem.rs:13774, pg/write.rs:3492, writer.rs:419, htui-agent conformance.rs:804, recorder.rs:493 |
| C2 revision `reason` is free text | confirmed | 0022:64; only `chk_memory_entry_revision_author` (0046:96, 0051:51) |
| C3 pin/stamp helpers exist and are pub | confirmed | traits.rs:5191-5271; model/memory.rs:24, :27, :186 |
| C4 requirement keys and stamps | partly | unique per project (0035:42); no key read; W- keys (A1) |
| C5 run/item fields | confirmed | model/run.rs:285; `ReadStore::item` traits.rs:139; no project/queued_at index (A12) |
| C6 MemStore holds steps' trim records | confirmed | mem.rs:431, :433, tally :12142 |
| C7 git helpers reachable from htui | confirmed | git.rs:2821, :3359; testkit via dev-dep test-support (htui/Cargo.toml:105) |
| C8 `Repo.name`, `default_branch`, `is_primary` | confirmed | model/hierarchy.rs:180; capture.rs:505-527 |
| C9 box_info, RepoBoxPath, repos/repo_box_paths on WriteStore | confirmed | backend.rs:271; hierarchy.rs:254; writer.rs:826/:847 |
| C10 `MemoryWrite` is `Copy` | confirmed, hazard | memory.rs:52; const fns break on `String` (A2) |
| C11 request plumbing | partly | store_worker.rs:1449-1516, :2442-2476, :3324; `is_write` and Debug (A3) |
| C12 keys | partly | ordinal 262; chords free; stack.rs/VIEW_STACKS/capturing/catalogue pins (A4) |
| C13 keys reference page test | confirmed | keys_file.rs:821 (A5) |
| C14 trust render | partly | render.rs:722-730; serde bytes (A6) |
| C15 freeze callers and literals | confirmed | 4 literals (A7) |
| C16 filters | partly | A8 |
| C17 hierarchy routing list | confirmed | hierarchy.rs:1736-1744 (A9) |
| C18 `MemoryReconfirm` fields | confirmed | model/memory.rs:544-551 |
| C19 `open_permissions` on WriteStore | confirmed | traits.rs:3171 |
| C20 model re-exports are an explicit list | confirmed | model/mod.rs:211-220 |
| C21 `pub mod memory;` in settings/mod.rs | confirmed | settings/mod.rs:24 |
| C22 three settings_memory snapshots | confirmed | all, list, source: all change (D8 row, hint) |
| C23 Constraint refusal reaches the pane as `Failed` | confirmed, caveat | store_worker.rs:2876, :3811; pane mode take (A9) |

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Store verb (person, CAS) | `htui-store/src/pg/write.rs` `PgStore::set_memory_trusted`, `reconfirm_memory_entry` (`MemoryEdit`, `revise_memory_entry`), `htui-core/src/store/mem.rs` `State::revise_memory_entry` | compare-and-set, revision row, a gate on the locked head, MemStore and PgStore refuse alike |
| Read on WriteStore | `WriteStore::open_permissions` (`htui-core/src/store/traits.rs` ~:3160) | a display read of unmirrored rows on `WriteStore` |
| JSONB trim scan | `htui-store/src/pg/write.rs` `tally_memory_usage` | `jsonb_typeof(... 'shown') = 'array'` guard, element `->> 'id'` |
| Run's pin choice | `htui-orch/src/engine/capture.rs` `pin_of` | most paths held, tie by primary then id |
| Git reads from the TUI | `htui/src/workspace_setup.rs` (`htui_orch::isolate::git`) | gix helpers called from `htui` |
| Store-worker family | `htui/src/memory.rs` `serve`, `written`, `stale`, `clash` | one request per event, re-read after a write, typed outcomes |
| Pane modes | `htui/src/ui/tabs/settings/memory.rs` `Mode`, `on_browse_key`, `open_write`, `on_reply`, `on_stale` | mode-per-stack, refusal in place, cursor follows ids |
| Keys | commit `c7906b4f` (MOD-112 M5-T6: `catalogue.rs`, `views.rs`, `hint.rs`, `docs/htui-keys.md`) | a new act: catalogue row, `ALL` list, ordinal, view stack, docs |
| Tests | `htui-core/src/store/conformance.rs` (cases + name list + dispatch), `htui/tests/it/settings_memory.rs` (insta) | one case per rule on Mem and Pg; pane driven by keys and crafted replies |

## Files to Change (by task; used for the independence check)
| Task | Files |
|---|---|
| T1 | `htui-core/src/model/memory.rs`, `htui-core/src/model/mod.rs` (re-exports), `htui-core/src/model/run.rs` (test literal, A7), `htui-core/src/prompt/fixtures.rs` (A7), `htui-core/src/store/traits.rs`, `htui-core/src/store/mem.rs`, `htui-core/src/store/conformance.rs`, `htui-store/src/pg/write.rs`, `htui-store/src/writer.rs`, `htui-agent/src/conformance.rs` (`UsageSpy`), `htui-agent/tests/it/recorder.rs` (`SpyStore`), `htui-store/.sqlx/**`, plus any other `impl WriteStore` the workspace check finds |
| T2 | `htui-core/src/prompt/render.rs`, `htui-core/tests/it/prompt_memory.rs` (and its snapshots, if any) |
| T3 | `htui/src/memory.rs`, `htui/src/store_worker.rs` |
| T4 | `htui/src/keys/catalogue.rs`, `htui/src/keys/views.rs`, `htui/src/keys/hint.rs` (if a hint needs it), `docs/htui-keys.md`, `htui/src/ui/tabs/settings/memory.rs`, `htui/src/ui/tabs/settings/hierarchy.rs` (route `MemoryDetail`), `htui/tests/it/settings_memory.rs`, `htui/tests/it/snapshots/it__settings_memory__*.snap`, `htui/src/keys/stack.rs` (A4) |
| T5 | `htui/src/ui/tabs/settings/memory.rs`, `htui/src/ui/tabs/settings/memory_detail.rs` (new), `htui/src/ui/tabs/settings/mod.rs` (mod line), `htui/src/keys/views.rs` (the `VIEWS` source list only, A4), `htui/tests/it/settings_memory.rs`, `htui/tests/it/snapshots/it__settings_memory__*.snap` |

**Independence.** T1 and T2 are disjoint, but T2 reads T1's field; T3 needs T1's verbs; T4 needs T3's requests; T4 and
T5 share the pane and its tests. The lane is **serial: T1, T2, T3, T4, T5**.

## Tasks

### Task 1: Model and store verbs (foundation, verify)
- **Owns**: the T1 file set.
- **Add**:
  - `model/memory.rs`: `MemoryFacts`, `MemoryShowing` (D2, D3), `MEMORY_SHOWINGS_MAX = 10`,
    `MEMORY_SHOWINGS_SCAN_RUNS = 200`; `SnapshotMemoryEntry.trusted` (`#[serde(default)]`) and `freeze` setting it
    (D1); `MemorySource::trust`'s doc corrected.
  - `store/traits.rs`: `WriteStore::set_memory_facts` and `WriteStore::memory_showings` with D2/D3's docs;
    `MEMORY_FACTS_PERSON_ONLY`, `memory_stamp_unknown(key: &str) -> String`, `memory_stamps_too_many() -> String`.
  - `MemStore` (`store/mem.rs`: a `State::revise_memory_entry` edit for facts, and the showings scan over its steps'
    trim records), `PgStore` (`pg/write.rs`: `MemoryEdit` gains what facts needs, or a dedicated statement under
    `memory_cas_head`; one `sqlx::query!` for showings), `Writer` (`writer.rs`: delegate), `UsageSpy`, `SpyStore`.
    Regenerate `.sqlx` (scratch-DB DSN, see the sqlx note).
- **Tests first** (conformance cases, registered in the name list and dispatch; run on Mem and Pg):
  facts on a person entry set pin (box = given box) and stamps at current versions, clear with `None`/empty, keep
  state/suspicion/text/confirmed_at/baseline/trusted, clear a suspect note, write `facts_set` with the author;
  refused on a run entry, on a closed entry, for a malformed pin, a pin repo of another project, an unknown key and a
  key two requirements share (each text pinned), too many keys; `Diverged` on a stale version. Showings: an entry
  shown by two steps of one run (one failed) and one step of another answers two rows newest first with
  `steps`/`failed`; a non-array `shown` and other entries' ids count nothing; more than 10 runs answer 10; a run
  outside the newest 200 is not scanned; unknown entry `[]`. `freeze` sets `trusted`; an old JSON without it decodes.
- **Check**: `cargo test -p htui-core --all-features --test it -- mem_store:: prompt_memory::`,
  `cargo test -p htui-core --all-features --lib model::memory`,
  `cargo test -p htui-store --all-features --test it pg_conformance::` (Postgres, test DSN),
  `cargo check --workspace --all-features --tests`, `cargo sqlx prepare --check` (scratch-DB DSN),
  `cargo clippy -p htui-core -p htui-store --all-features -- -D warnings`.

### Task 2: The trust label in prompts
- **Owns**: the T2 file set. Depends on T1's field.
- **Add**: the memory section renders `trust="person-trusted"` for a snapshot entry with `trusted`, else
  `source.trust()` (D1).
- **Tests first**: a trusted person entry and a trusted run entry render `person-trusted`; an untrusted entry renders
  as before (existing snapshots unchanged).
- **Check**: `cargo test -p htui-core --all-features --test it prompt_memory::`,
  `cargo clippy -p htui-core --all-features -- -D warnings`.

### Task 3: The store-worker family
- **Owns**: the T3 file set. Depends on T1.
- **Add** (D5, D6): the four `StoreRequest` variants (with `name()` arms and the `Debug` that prints lengths only, as
  the existing memory requests do), `StoreReply::MemoryDetail`, `try_serve` routing all nine to `crate::memory::serve`,
  `REQUEST_NAMES` of nine, `is_write` over the three new writes too, `MemoryDetail`, `PinMove`, the new `MemoryWrite`
  variants, and the D5 pin resolution helper (`async fn pin_head(backend, writer, repo, paths) -> Result<...>` or
  similar, gix reads in `spawn_blocking`).
- **Tests first** (the module's `tests`, `demo()` backend; git through `htui_orch::isolate::git::testkit`): detail
  answers revisions, showings, repo names and the item key; trust toggles and answers `Trusted`; re-confirm of an
  unpinned entry answers `Unpinned`; of a pinned entry whose repo is checked out here with every path at head answers
  `Moved` and the stored pin commit is the head; with a path gone, `Kept`; set facts with held paths pins the repo
  holding all of them at head; a missing path refuses naming it and writes nothing; no repo / no checkout refusals;
  a run entry is refused by the store (`MEMORY_FACTS_PERSON_ONLY`); a stale version answers `MemoryStale`; every
  new write offline is refused before sending; `request_names_match_the_name_arms` and the routing test cover nine.
- **Check**: `cargo test -p htui --features testkit --lib -- memory:: store_worker::`,
  `cargo clippy -p htui --features testkit -- -D warnings`.

### Task 4: Keys, list row, re-confirm and trust in the pane
- **Owns**: the T4 file set. Depends on T3.
- **Add**: D7's four acts (catalogue rows, the `ALL`-acts list, ordinals 263..266, `views::MEMORY_BROWSE` gains them,
  `MEMORY_DETAIL` and `MEMORY_FACTS` stacks declared for T5, the stacks' resolve tests), `docs/htui-keys.md`; D8's
  list row and cursor notes; `MemoryReconfirm` and `MemoryTrust` in Browse (through `write_refusal`, live row only,
  sending the T3 requests under the row's version); `on_reply` for the new `MemoryWrite` variants (`landed` says
  `re-confirmed `x` · pin moved to <hash>` / `· pin kept: <why>`, `trusted `x``, `untrusted `x``, `saved pin and keys of `x``);
  `MemoryFacts` on a run entry refused in place (D4); hierarchy routes `StoreReply::MemoryDetail` to the pane. The
  Browse hint gains the new acts.
- **Tests first** (`settings_memory.rs`): the list snapshot shows `suspect: pin` and `trusted`; the cursor notes show
  since and note; `c` sends `ReconfirmMemoryEntry` with the row's version and the landed notice reads the pin move;
  `t` sends `SetMemoryTrusted { trusted: !current }`; offline / in-flight refusals; `p` on a run entry is refused in
  place; the keys file test and the view resolve tests cover the four acts.
- **Check**: `cargo test -p htui --features testkit --test it -- settings_memory:: keys`,
  `cargo test -p htui --features testkit --lib keys::`, `cargo clippy -p htui --features testkit -- -D warnings`.

### Task 5: Detail view and facts form
- **Owns**: the T5 file set. Depends on T4.
- **Add**: `Mode::Detail` (D9) with its renderer in `memory_detail.rs` (`fn detail_lines(entry, detail: Option<&MemoryDetail>, width, theme) -> Vec<Line<'static>>`,
  pure), scroll, `Back`, actions from the detail with the view re-requesting after a landed write; `Mode::Facts`
  (D10) with its form, checks, `SetMemoryFacts`, `Failed`/`MemoryStale` handling, `stack()`/`hint_spec()` arms and
  hints for both modes; `targets()` covers both.
- **Tests first**: detail snapshot of a run entry with evidence, pin, stamps, suspicion, note, usage, two showings and
  three revisions; detail of a person entry (evidence `none`); "reading..." before the reply; `Back` keeps the cursor;
  facts form prefill, a bad path refused in place naming it, too many paths/keys refused, unchanged refused, save sends
  the request with the row's version, a `Failed` reply keeps the form, a stale reply rebases.
- **Check**: `cargo test -p htui --features testkit --test it settings_memory::`,
  `cargo clippy -p htui --features testkit -- -D warnings`.

## Validation
```bash
bash scripts/gate.sh        # main thread, once, after the lane
```

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| The showings scan is slow on a big project | Low | Bounded to the newest 200 runs of one project; display-only, one read per `Enter` |
| A person pin at a lagging local checkout | Medium | Same reading as the sweep (local default branch); a lag only delays a flag, never writes a false fresh stamp |
| Re-confirm without a checkout here leaves a stale pin that the sweep re-flags | Medium | The landed notice says the pin was kept and why |
| UI redesign items (MOD-123 Settings) move the pane | Low | The pane is self-contained and re-mountable (MOD-116); the detail renderer is a pure function |
| Snapshot churn in `settings_memory` | High | T4 owns the list snapshots, T5 the new detail/form ones; reviewed in the diff |

## Acceptance
- [ ] All tasks complete
- [ ] Validation passes
- [ ] Patterns mirrored, not reinvented
