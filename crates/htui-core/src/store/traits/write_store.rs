//! The WriteStore trait, moved whole (CLEAN-15 D9).

use super::*;

/// Everything a write path needs.
///
/// Implemented by the stores that write where they read — `PgStore`, which needs a connection,
/// and `MemStore` — and by `htui-store`'s `Writer`, which holds one of the two. The read-only
/// mirror does not implement it, so an offline write is a compile error. (Between MOD-2 milestone
/// 4 and MOD-25 an offline sink implemented it too; MOD-25 removed it.)
#[allow(async_fn_in_trait)] // D2 / plan V3, as above.
pub trait WriteStore: ReadStore {
    /// Mints an item: counter upsert, key assembly and revision 1 in one transaction (§7.1, §4.1).
    async fn mint_item(&self, new: NewItem) -> Result<Item>;
    /// Compare-and-set edit on `item.version` (§7.2, §4.2).
    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome>;
    /// Compare-and-set status move; never bumps `version`, never writes a revision (§4.2), never
    /// touches `closed_at` (MOD-144: only close-out sets it).
    ///
    /// `open ↔ blocked` only (MOD-144, ANA-35 §7.1). An illegal `(from, to)` is
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) without an update
    /// ([`legal_move`]); a missing row is
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) first (plan D14). A stale
    /// `from` on a legal pair is still `Ok(false)`. `to = closed` is refused from every status
    /// (MOD-38 PRD D1); use [`close_out`](WriteStore::close_out).
    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool>;

    /// A refusal at `StartRun` written to an item no run holds (MOD-144 R1, MOD-7 D98): under the
    /// lock of `note.item_id` (`FOR UPDATE` on Pg, the write lock on Mem), the item's live graph
    /// runs are read **after** the lock is taken. A live graph run → `Ok(false)` and nothing
    /// written (D98: a refused item writes no note; the run holds it). Otherwise the note is
    /// written and an `open` item moves to `blocked`, `Ok(true)`; an item another writer already
    /// moved (`blocked`, `closed`) keeps its status and still gets the note (invariant 7).
    ///
    /// The engine's rung 4 and missing-tags refusals use it instead of
    /// [`transition`](Self::transition) and [`add_note`](Self::add_note): their `startable` read
    /// takes no lock, and `create_run` no longer writes the item, so a plain compare-and-set could
    /// block an item whose run another box created in between. A single `UPDATE ... WHERE NOT
    /// EXISTS (live run)` is not enough on Postgres (no re-check after the row-lock wait); the lock
    /// comes first.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown item;
    /// [`add_note`](Self::add_note)'s
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)s, with nothing written.
    async fn block_if_idle(&self, note: NewNote) -> Result<bool>;

    /// Appends session events under `fence`, skipping any `(run_step_id, seq)` already stored, and
    /// answers how many rows were actually inserted (`docs/ANA-4.md` §4.1, `docs/ANA-9.md` §4.3,
    /// MOD-40 plan D1).
    ///
    /// One statement: either every new row lands or none does, so a batch naming a step that does
    /// not exist, or a step whose run does not carry `fence`'s lease, writes nothing at all.
    /// Idempotence is the primary key's: a row already stored is skipped and not counted. That is
    /// what makes the recorder's re-offer of a batch whose answer it never got safe, and why such a
    /// replay may answer less than it offered; a **fresh** batch that answers less has met a second
    /// writer, which the recorder reports (MOD-40 plan D3).
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint) when an
    /// event names a `run_step` that does not exist;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when a named step's run has a
    /// `lease_owner` other than `fence`'s, even if every row is already stored;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `kind` / `role`
    /// outside the §4.3 `CHECK` lists.
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize>;

    /// Writes `run_step.usage`, and `run_step.prompt_digest` when `prompt_digest` is `Some`
    /// (`docs/ANA-4.md` §4.1; the digest parameter survives to milestone 9, plan D15(b)).
    ///
    /// `None` leaves the stored digest as it is rather than clearing it: the recorder computes the
    /// digest once, at the prompt, and every later usage write for the same step passes `None`.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-40 plan D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when the step does not exist;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when it does and its run's
    /// `lease_owner` is not `fence`'s.
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()>;

    /// Creates or edits one `agent` row, keyed by `agent.id` (`docs/ANA-4.md` §4.1, §5.7), as a
    /// compare-and-set on `agent.updated_at` (MOD-40 plan D5, `docs/ANA-16.md` C6) — the
    /// [`set_setting`](WriteStore::set_setting) `App` rung's shape.
    ///
    /// `expected: None` is "I expect no row": every column is inserted as given, `created_at` and
    /// `updated_at` included (the migration's trigger is `BEFORE UPDATE` only). An id that is
    /// already stored is [`CasOutcome::Stale`] with the stored row, and nothing is written — so
    /// an agent seeded or created by another process is never overwritten by a create.
    ///
    /// `Some(t)` is the `updated_at` of the row the caller read and edited. Every column but the
    /// two stamps is written where the stored `updated_at` is still `t`; `created_at` is never
    /// rewritten and `updated_at` becomes the store's clock. A token that no longer matches is
    /// `Stale` with the row as it is now, and nothing is written.
    ///
    /// `Applied` carries the row as stored; its `updated_at` is the next token. Take tokens from
    /// a row the store answered (this outcome, or a registry read), never from a struct the caller
    /// built: Postgres keeps microseconds (MOD-40 blueprint F-17).
    ///
    /// Order, the same on every store: the id and the token first (`Stale`, `NotFound`), then the
    /// name, then the write. A stale edit is `Stale` even when it would also take another agent's
    /// name.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "agent"` for
    /// `Some(_)` on an id no row has; [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// when the write would give this id a name another id holds (`agent.name` is `UNIQUE`).
    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>>;

    /// Inserts or updates one `agent_box` row, keyed by `(agent_id, box_id)` (`docs/ANA-4.md`
    /// §4.1, §5.7).
    ///
    /// `row.quota` and `row.quota_at` are **not part of what this writes** (MOD-2 plan D74). On
    /// the insert they land as `None`; on the update the stored pair is left exactly as it stood.
    /// [`set_agent_box_quota`](WriteStore::set_agent_box_quota) is their only writer, so a probe
    /// that read a row cannot hand a stale allowance back over a latch that landed after it - the
    /// lost update D74 removes.
    ///
    /// An [`AgentBox`] carrying either field is therefore neither an error nor a write. That is
    /// the one sharp edge the design keeps, and `store::conformance`'s
    /// `upsert_agent_box_cannot_write_quota` is what pins it.
    ///
    /// Since MOD-23 (D242) the update writes `enabled` as `row.enabled && !user_off`: a row the
    /// human switched off on this box stays off whatever the probe proposes. The insert is
    /// unchanged, since a fresh row has `user_off = false`.
    /// [`set_agent_box_enabled`](WriteStore::set_agent_box_enabled) is the switch.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the agent or the box
    /// does not exist.
    async fn upsert_agent_box(&self, row: &AgentBox) -> Result<()>;

    /// Writes `agent_box.quota` and `quota_at` of one **existing** row and nothing else — never
    /// `probe`, `enabled`, `version` or `path` (MOD-2 plan D67; `docs/ANA-4.md` §7's passive
    /// latch).
    ///
    /// Narrow on purpose: the latch runs inside a chat while a re-probe of the same row may be
    /// running beside it (plan D55/D60), and two writers of one row must not be one statement
    /// wide. No insert: a row that has never been probed has no columns to latch into.
    ///
    /// Since plan D74 this is also the **only** writer of the two columns —
    /// [`upsert_agent_box`](WriteStore::upsert_agent_box) cannot set or clear either — so a latch
    /// cannot be discarded by a re-probe that read the row before it landed.
    ///
    /// # Nothing can clear them yet (review L-6)
    ///
    /// The parameters are `Value` and `DateTime`, not `Option`s, so the single writer of the two
    /// columns can write them and **not** blank them: `Value::Null` would store a JSON null where
    /// `NULL` belongs, which no reader treats as "never latched". No caller needs clearing today —
    /// the latch always has a document, and a row nobody has latched into is `NULL` from its
    /// insert. **MOD-7 is the caller that will**: unregistering an agent from a box, or a
    /// re-registration that must not carry the last box's allowance forward, has to put the pair
    /// back to `NULL`, and that is when these two parameters become `Option`s across the five
    /// implementations and `store::conformance`. Widening them before there is a caller would be
    /// five signatures changed to express a case no code can reach.
    ///
    /// # Newest wins (MOD-40 plan D4)
    ///
    /// The write lands only when `quota_at` is at least the stored one: `quota_at IS NULL OR
    /// quota_at <= $quota_at`. Two chats on one box latch the same row from two processes, and a
    /// report that arrives late must not overwrite a newer allowance with an older one. `<=`, not
    /// `<`: a second latch of the same instant rewrites the document, which is how one session
    /// refreshes the spend under an unchanged `observed_at`. Callers pass microseconds, as the
    /// recorder does (`stamp`), so the comparison means the same on every store.
    ///
    /// Answers `true` when the pair was written and `false` when an equal-or-newer `quota_at`
    /// was already stored and nothing was written. `false` is not an error: the latch is
    /// best-effort, and "somebody newer got there first" is the ordering working.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "agent_box"` and
    /// id `"<agent_id>/<box_id>"` when no row has that key, whatever `quota_at` is.
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Switches this agent on or off **on one box** (MOD-23 D242): writes `agent_box.user_off` and
    /// re-derives `agent_box.enabled`, and nothing else. It never writes `probe`, `version`,
    /// `path`, `probed_at`, `quota` or `quota_at`.
    ///
    /// The probe proposes `enabled` and the human vetoes it. `false` sets `user_off` and
    /// `enabled = false`, and while `user_off` holds,
    /// [`upsert_agent_box`](WriteStore::upsert_agent_box) cannot turn `enabled` back on. `true`
    /// clears `user_off` and sets `enabled` to the stored probe's verdict: `true` when the row
    /// holds no probe document, else whether its `status` is `ready` (a document without a
    /// `status` is not ready).
    ///
    /// An absent row is inserted bare: `enabled` as switched, every probe column `NULL`, so a
    /// reader treats it as never probed. No compare-and-set: the switch is an absolute set, and a
    /// token on `agent_box.updated_at` would be spent by every probe. The last of two concurrent
    /// switches wins, and both see it on their re-read.
    ///
    /// The only writer of `user_off` (MOD-2 D74's single-writer shape).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the agent or the box
    /// does not exist; nothing is written.
    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()>;

    /// Writes one box probe (MOD-7 D10): the hardware columns, `probed_tags`, `htui_version`,
    /// `last_probed_at` and `probe_spec_digest`, and replaces this box's `box_tool` set, in one
    /// transaction. A narrow machine writer (MOD-2 D74): never `hostname`, `declared_tags`, `quirks`,
    /// `settings`, `machine_fingerprint`, `edit_version` or `last_seen_at`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "box"` when no
    /// row has `probe.box_id`; [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// when a tool name repeats or `spec_digest` is not 64 lowercase hex. `NotFound` for an
    /// unknown box wins over any `Constraint` the same probe would also hit. Either way nothing is
    /// written.
    async fn record_box_probe(&self, probe: &BoxProbe) -> Result<()>;

    /// Every box of this user with its tools and recorded spec digest (MOD-7 D10, D18): boxes by
    /// id, tools by name byte order (`COLLATE "C"`), so every store answers byte for byte.
    ///
    /// # Errors
    ///
    /// Whatever the backend's read fails with.
    async fn boxes(&self) -> Result<Vec<BoxRecord>>;

    /// The box editors' compare-and-set (MOD-7 milestone 2, D41; MOD-41 plan D10): writes the
    /// columns `edit` names, the `executor` key of `box.settings` when `edit.executor` is `Some`,
    /// and `edit_version + 1`, where the row is this user's and its `edit_version` is `expected`,
    /// in one statement. A narrow human writer (MOD-2 D74): never `hostname`, the probe columns,
    /// `htui_version`, any other `settings` key, `machine_fingerprint`, `probe_spec_digest`,
    /// `last_seen_at` or `box_tool`. Registration and the probe never write `edit_version`, so
    /// neither can stale an open editor.
    ///
    /// **Every human writer of `box` is this compare-and-set** (MOD-40 plan D6, `docs/ANA-16.md`
    /// C7). It and [`set_queue_setting`](WriteStore::set_queue_setting)'s `Box` target (MOD-12 M2
    /// D9) are `box.settings`' only writers, which admission reads under `claim_run`'s row lock:
    /// both key by key (`executor` here, `max_concurrent_items` there), under the same
    /// `edit_version` guard, and every other key (`command_limits`, unknown ones) survives. A second, unguarded
    /// `UPDATE box SET settings` would let two editors overwrite each other silently.
    ///
    /// Answers [`CasOutcome::Applied`] with the row as written, or [`CasOutcome::Stale`] with the
    /// row as it is now when `expected` is spent (nothing is written).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "box"` for an
    /// unknown id **or a box of another `app_user`** (the reach of [`boxes`](WriteStore::boxes));
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) carrying
    /// [`canonical_declared_tags`](crate::model::canonical_declared_tags)'s sentence for a tag it
    /// refuses, [`EXECUTOR_MUST_BE_KNOWN`] for an
    /// [`Executor::Other`](crate::model::Executor::Other), or [`BOX_SETTINGS_NOT_AN_OBJECT`] for an
    /// executor asked of a blob that is not a JSON object. Precedence: `NotFound`, then `Stale`,
    /// then `Constraint` (tags, executor, blob), and a refusal writes nothing.
    async fn edit_box(&self, id: BoxId, expected: i32, edit: BoxEdit)
    -> Result<CasOutcome<BoxRow>>;

    /// The stored `app_setting` row keyed
    /// [`BOX_PROBE_SPEC_KEY`](crate::model::BOX_PROBE_SPEC_KEY) and its compare-and-set token
    /// (MOD-51 D2, MOD-7 D52), **unvalidated**: whether the probe would accept the value is
    /// `htui-agent`'s question (`htui_agent::box_probe::spec::effective`), not the store's.
    ///
    /// `None` when there is no row; a row always answers `value: Some`.
    ///
    /// # Errors
    ///
    /// Whatever the backend's read fails with.
    async fn box_probe_spec(&self) -> Result<Option<StoredSetting>>;

    /// Sets, replaces or clears the `box_probe_spec` overlay, a compare-and-set on the row's
    /// `updated_at` (MOD-51 D2, `docs/ANA-16.md` C7). The narrow typed writer beside the `App` rung
    /// of [`set_setting`](WriteStore::set_setting), whose keys are the closed `SettingKey` enum.
    ///
    /// - `overlay: Some(v)`, `expected: None` ("I expect no row"): inserts. A row already there is
    ///   [`CasOutcome::Stale`] carrying it, never an overwrite.
    /// - `overlay: Some(v)`, `expected: Some(t)`: replaces the value where `updated_at = t`.
    /// - `overlay: None`, `expected: Some(t)`: deletes the row where `updated_at = t`, answering
    ///   `Applied(None)`.
    ///
    /// `Applied(Some(row))` carries the value as written and the store's new token. A miss is
    /// `Stale` with the row as it is now, and **`Stale(None)` when the row is gone**. That differs
    /// from `set_setting`'s `NotFound` on purpose: a row deleted under an open editor is a miss
    /// like a spent token (MOD-7 D48), and the editor retries with `expected: None`. Nothing is
    /// written on a miss.
    ///
    /// The store checks only what it can know without the probe. Whether the keys, tools and
    /// patterns mean anything is checked by the caller first (`htui::box_settings::serve`, through
    /// `htui_agent::box_probe::spec::check`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) carrying
    /// [`BOX_PROBE_SPEC_NOT_AN_OBJECT`] for a `Some(v)` that is not a JSON object, or
    /// [`BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN`] for `None` with `expected: None`. Both are decided
    /// before any read, so they win over `Stale`, and a refusal writes nothing.
    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>>;

    /// Mints the `run` / `run_step` pair of a free-standing chat, both `ON CONFLICT (id) DO
    /// NOTHING` (MOD-2 plan D4).
    ///
    /// Both rows are written `status = 'running'` with `finished_at NULL`, which
    /// [`finish_chat_run`](WriteStore::finish_chat_run) closes. The ids are the spec's, minted
    /// client-side, so a start retried after an answer that never arrived converges on one pair of
    /// rows rather than two.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the project, box,
    /// user or agent the spec names does not exist.
    async fn start_chat_run(&self, chat: &ChatRunSpec) -> Result<()>;

    /// Closes both rows of a chat run: `run.status` / `run_step.status` to the same name, and
    /// `finished_at` on both (MOD-2 plan D4).
    ///
    /// Without this the chat would count towards `active_runs` forever. `status` must be one of
    /// the three terminal values [`RunStatus`] and
    /// [`StepStatus`] share - `done`, `failed`, `cancelled` - because a
    /// live status has no `run_step` counterpart to write.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when the run or the step does
    /// not exist; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// non-terminal `status`.
    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()>;

    /// Starts a coordinator turn (`R-ORCH-14`, MOD-136 S4): in one transaction, the item-less
    /// `run` of `kind 'coordinator'` and its one `run_step` (position 0, attempt 1, fanout 0,
    /// [`COORDINATOR_PHASE`](crate::model::COORDINATOR_PHASE), the spec's agent and model), both
    /// `running` with `finished_at NULL` and the run's `target_box_id` = `executing_box_id` = the
    /// spec's box. The run carries the owner's `project_id` and `workspace_id`
    /// ([`CoordinatorOwner::project`](crate::model::CoordinatorOwner::project) and
    /// [`workspace`](crate::model::CoordinatorOwner::workspace)), `mode 'manual'` and no lease: the
    /// host that runs the turn leases it, as a chat's host does. A turn ends through
    /// [`finish_chat_run`](WriteStore::finish_chat_run) and its opening is
    /// [`record_opening`](WriteStore::record_opening).
    ///
    /// An owner has one live turn (`uq_run_coordinator_live`): while its run is in a non-terminal
    /// status a second spec writes nothing and answers [`CoordinatorStart::Live`] with the live run
    /// and its step. The ids are the spec's, minted client-side, so a start retried after an
    /// answer that never arrived finds its own run stored and answers [`CoordinatorStart::Started`]
    /// (writing the step if only the run was stored), whatever the run's status by then.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the project, box,
    /// user or agent the spec names does not exist; with
    /// [`coordinator_owner_is_a_scope_row`] for a `Project` owner that is a workspace's scope
    /// row, and with [`coordinator_owner_not_the_scope_row`] for a `Workspace` owner whose
    /// `scope_row` is not that workspace's.
    async fn start_coordinator_run(&self, spec: &CoordinatorRunSpec) -> Result<CoordinatorStart>;

    /// Starts a coordinator turn under its host's lease (MOD-136 M3 S2, S3): in one transaction,
    /// first the owner's live coordinator turn is reaped when its lease has expired (`failed`, with
    /// its running step, [`coordinator_turn_interrupted`]'s words, the lease released; the spec's own
    /// run is never the one reaped), then everything
    /// [`start_coordinator_run`](WriteStore::start_coordinator_run) checks and writes, with
    /// `lease_owner = lease.owner`, `lease_box_id = lease.box_id`, `lease_expires_at = <store now> +
    /// lease.ttl` and `checklist_of` on the run. A turn is leased from its first row, so the host
    /// refreshes the lease with [`refresh_lease`](WriteStore::refresh_lease) and fences its writes on
    /// it, and a host that died leaves a turn the next start or
    /// [`reap_coordinator_turns`](WriteStore::reap_coordinator_turns) closes.
    ///
    /// Answers, in this order: [`TurnStart::Started`] when the spec's rows are stored, written now or
    /// by an earlier attempt of the same spec; [`TurnStart::Checklisted`] with the turn that names
    /// `checklist_of` already (`uq_run_checklist_of`: one turn per graph run, whatever its status;
    /// nothing written); [`TurnStart::Live`] with the owner's live turn, its step and its
    /// `lease_box_id` (nothing written).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for everything
    /// [`start_coordinator_run`](WriteStore::start_coordinator_run) refuses, and with
    /// [`checklist_turn_needs_a_graph_run`] when `checklist_of` names no `graph` run of the owner's
    /// project; a `ttl` out of range, as [`take_lease`](WriteStore::take_lease) refuses it.
    ///
    /// A spec with `relayed_from` (MOD-136 M4 S2) is checked after the owner, box, user, agent and
    /// `checklist_of` checks and before the reaping: the origin is a live workspace coordinator
    /// turn ([`relay_needs_a_workspace_turn`]), not itself relayed ([`relay_is_one_hop`]); the
    /// owner is a project of that workspace ([`relay_target_not_below`]); and `checklist_of` is
    /// none ([`relayed_turn_is_not_a_checklist`]).
    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart>;

    /// Ends a coordinator turn its host leased (MOD-136 M3 S2), fenced on `lease_owner = owner`: the
    /// run and its running step move to `status` (`done`, `failed` or `cancelled`), `failure` is
    /// written to `run.failure` and the lease is released, in one transaction. `Ok(false)` when
    /// another owner holds the lease, none does, or the run is already terminal: nothing is written.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `status` that is not
    /// `done`, `failed` or `cancelled` ([`not_a_terminal_status`]);
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }` for no such
    /// run.
    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool>;

    /// The sweep of a box's dead turns (MOD-136 M3 S2, S3): every `running` coordinator turn with
    /// `executing_box_id = box_id` and no lease or one that expired by `now` moves to `failed`
    /// with its running step, `failure` = [`coordinator_turn_interrupted`]'s words and the lease
    /// released. Answers the runs it moved, oldest first.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn reap_coordinator_turns(&self, box_id: BoxId, now: DateTime<Utc>)
    -> Result<Vec<RunId>>;

    /// The checklists waiting for a turn on `box_id` (MOD-136 M3 S2, S7, D2): the items whose
    /// close-out row shows ([`ItemState::Done`] by the `items` projection's own rule: `open`, the
    /// latest non-cancelled graph run `done`, every record of it landed), whose latest graph
    /// run's `executing_box_id` is `box_id`, whose project's `settings` hold a non-null
    /// `coordinator` key, and that run no turn names in `checklist_of`; by `(run.finished_at,
    /// item.id)`, at most [`CHECKLIST_TURNS_DUE_MAX`]. The host validates the key
    /// (`resolve_coordinator`).
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>>;

    /// The owner's newest terminal coordinator turn by `(started_at, id)` (MOD-136 M3 S2, S5), with
    /// its step's agent; `project` is [`CoordinatorOwner::project`](crate::model::CoordinatorOwner::project), the scope row for a workspace's.
    /// `None` for an owner with no finished turn. A live turn is never answered.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>>;

    /// The turns whose `relayed_from` names a coordinator turn of `project`, the **origin** owner's
    /// project (the scope row of the relaying workspace), newest first by `(started_at, id)`, at
    /// most `limit` capped at [`RELAYED_TURNS_MAX`](crate::model::RELAYED_TURNS_MAX) (MOD-136 M4 S2). Ids, status, times and the
    /// failure sentence only: no proposal's text is read (S7).
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>>;

    /// The coordinator conversations of `workspace` (MOD-136 M4 S9): the workspace's own first
    /// (`owner: Workspace`, the scope row's slug), then one per member project in
    /// `workspace_project.position` order, ties by project slug, **every** one of them even with no
    /// turns. `turns` counts every coordinator run of the owner and `latest` is its newest by
    /// `(started_at, id)` of any status.
    ///
    /// # Errors
    ///
    /// `NotFound` `workspace` for an unknown id.
    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>>;

    /// Writes `run_step.prompt_digest` and `run_step.trim_record`, both, and nothing else
    /// (`docs/ANA-5.md` §4.4): the pre-flight audit of `R-PRM-3` / `R-ORCH-11`, written at stage 3
    /// before a session starts.
    ///
    /// The same digest `htui_agent`'s `Recorder::record_prompt_digesting` will later recompute
    /// over the digest text ANA-5 supplies (MOD-33 D271) and hand to
    /// [`set_step_usage`](WriteStore::set_step_usage), so the column's two writers agree by
    /// construction rather than by ordering. The digest text is the sent text with each undigested
    /// span's value replaced by its stand-in; where there is none, as for a chat, it is the same
    /// text.
    ///
    /// Not folded into `set_step_usage`: that one is the **chat** path's digest writer (plan D97),
    /// whose prompt has no template, no sections and no trim record to write.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-41 plan D1, as
    /// [`set_step_usage`](WriteStore::set_step_usage) since MOD-40 plan D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "run_step"` when
    /// the step does not exist; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when it
    /// does and its run's `lease_owner` is not `fence`'s.
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()>;

    // ---- MOD-15 milestone 1: the hierarchy (plan D1-D12) -----------------------------------
    //
    // Every edit is a compare-and-set on `updated_at` (D3): the caller passes the token it edited
    // from, the trigger (`clock_timestamp()`) writes the next one, no statement here sets it.
    // `workspace_project` has no `updated_at` and the two path tables are per-box rows with one
    // writer each, so those three are plain upserts. Readers are here rather than on `ReadStore`
    // (D1) so the conformance suite can read back what it wrote on both stores.

    // workspace

    /// Inserts a workspace **and its scope row** (MOD-147: `@<slug>`, type `workspace`, the
    /// `WS` seed — one kind, one graph, two phases, two edges, ten templates) in one transaction;
    /// the returned row carries the store's clock, not the caller's.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `slug` is taken (or
    /// its scope row's `@<slug>` is) or `created_by` names no user; nothing is written then.
    async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace>;

    /// Edits `slug` / `name` / `description` when the row's `updated_at` still equals `expected`;
    /// `Stale` carries the row as it is now so the editor can reload (D3). A `slug`/`name` edit
    /// renames the scope row (`@<slug>`, the workspace's name) in the same transaction (MOD-147
    /// D7).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the new `slug`
    /// collides.
    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>>;

    /// One workspace by id, `None` when there is no such row.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace(&self, id: WorkspaceId) -> Result<Option<Workspace>>;

    // workspace links and box paths

    /// Inserts or repositions a workspace-to-project link (PK `(workspace_id, project_id)`, no
    /// `updated_at`, so no CAS).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`scope_row_joins_no_workspace`], MOD-147 D4) when the project is a scope row, judged
    /// first; [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names
    /// no row.
    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> Result<()>;

    /// Removes one link; the project survives (D4).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`entity: "workspace_project"`)
    /// when no such link exists.
    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()>;

    /// A workspace's links ordered by `position`, then `project_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>>;

    /// Inserts or replaces this box's root path for a workspace (PK `(workspace_id, box_id)`); the
    /// trigger advances `updated_at` on replace.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row.
    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> Result<()>;

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>>;

    // project

    /// Inserts a project with `settings = {}` and no secret provider (M1 D9) and seeds it, in
    /// the same transaction, with `htui_core::seed`'s catalogue: five default graphs, their
    /// fifteen phases (ANA-2 §4.1 as amended by PRD D3/D5), five kinds and the ten
    /// `DEFAULT_TEMPLATES` at version 1 (M2 D4). `item_key_counter` is not seeded.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`project_slug_refusal`], MOD-147 D3) when `slug` starts with `@`, judged first;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `slug` is taken or
    /// `created_by` names no user; either way nothing is written.
    async fn create_project(&self, new: NewProject) -> Result<Project>;

    /// Edits `slug` / `name` / `description` under CAS; never touches `settings` (that is
    /// [`set_setting`](Self::set_setting)'s).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`project_slug_refusal`], MOD-147 D3) when a `slug` patch starts with `@`, judged first;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a `slug` collision, or
    /// on any `slug` patch of a scope row (its slug follows its workspace's).
    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>>;

    // repo and repo box paths

    /// Inserts a repo. `is_primary: true` clears the project's current primary in the same
    /// transaction so `uq_repo_primary` never trips (D10). MOD-106: the project's **first live
    /// repo is primary whatever `is_primary` says**, so a project with live repos always has
    /// exactly one live primary (`trg_repo_one_primary` is the backstop). Names are unique among
    /// live repos: an archived repo's name is free again. Postgres locks the project row first, so
    /// two first-repo creates serialise.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), before any write, with
    /// [`folder_has_no_git_fields`] for a folder with a remote or a branch and
    /// [`git_needs_branch`] for a git repo without a branch; then when `(project_id, name)` is
    /// taken by a live repo or `project_id` names no row.
    async fn create_repo(&self, new: NewRepo) -> Result<Repo>;

    /// Edits under CAS; `is_primary: Some(true)` demotes the other primary (its `updated_at`
    /// advances too); `remote_url: Some(None)` clears the URL. `vcs` never changes (MOD-145 P3).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id; a spent
    /// token is [`CasOutcome::Stale`]; then, before any write,
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`repo_archived`]
    /// on an archived row, [`primary_required`] for `is_primary: Some(false)` on the primary
    /// (MOD-106: promote another repo instead), [`folder_has_no_git_fields`] for a branch or a
    /// remote on a folder, [`folder_integrates_locally`] for a folder's `integrate` other than
    /// `local`; and on a `name` collision among live repos.
    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>>;

    /// MOD-106: archives a repo under CAS on `updated_at`, in one transaction, in this order:
    /// the row becomes `is_primary = false, archived_at = now`; then, when it was the primary,
    /// `successor` (else the oldest live repo by `(created_at, id)`) becomes primary. Archiving
    /// the last live repo leaves the project repo-less. `repo_box_path` rows and every history
    /// row stay. Answers the archived row.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id; a spent
    /// token is [`CasOutcome::Stale`] and writes nothing; then
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`repo_archived`]
    /// for an archived row, [`successor_not_live`] when `successor` is not another live repo of
    /// the same project, and [`repo_in_use`] while a live run
    /// ([`RunStatus::is_active`](crate::model::RunStatus::is_active)) holds the repo in its
    /// `repo_scope`.
    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>>;

    /// A project's **live** repos ordered by `name` bytes (`COLLATE "C"`, as
    /// `prompt_templates`). MOD-106: archived repos are out of scope, overlap and repo maps, so
    /// every reader of this list sees live repos only; [`repos_with_archived`] is the history
    /// read.
    ///
    /// [`repos_with_archived`]: WriteStore::repos_with_archived
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>>;

    /// MOD-106: a project's repos, live and archived, ordered by `name` bytes, then
    /// `archived_at` (a live row after the archived ones of its name), then id. For the readers
    /// that name repos out of history: Settings, close-out, run history, collect questions.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>>;

    /// Inserts or replaces this box's checkout path for a repo (PK `(repo_id, box_id)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row.
    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()>;

    /// Inserts this box's checkout path for a repo **only where none exists** (MOD-7 milestone 4,
    /// D104): `Ok(true)` when the row was written, `Ok(false)` when a row for
    /// `(repo_id, box_id)` already existed, which is then left exactly as it was.
    ///
    /// The compare-and-set path inference needs, keyed on the row's **absence**, which no
    /// reconnect changes (the PRD's box-writer constraint). A manual
    /// [`upsert_repo_box_path`](Self::upsert_repo_box_path) racing it either lands first, so this
    /// answers `false`, or overwrites the inferred row, so the manual path wins. `updated_at` is the
    /// store's: the value passed in is ignored on both backends.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row, and nothing is written.
    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> Result<bool>;

    /// Every box's checkout path for a repo, ordered by `box_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>>;

    // item_kind

    /// Inserts a kind. The prefix is checked by [`ItemKind::prefix_is_valid`] before the statement
    /// and `default_graph_id` must be a graph the kind's project may use (D11, widened by MOD-138
    /// D12): its own, a workspace's that holds it, or the library's.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a bad prefix, a taken
    /// `(project_id, prefix)` or `(project_id, name)`, or a graph the project may not use
    /// ([`graph_not_usable`]). MOD-147: a scope row may also use its own workspace's graphs (D7),
    /// and its kind may not take a prefix a current member project's kind uses
    /// ([`workspace_prefix_taken`], D5, checked before the graph).
    async fn create_item_kind(&self, new: NewItemKind) -> Result<ItemKind>;

    /// Edits under CAS with the same three rules as [`create_item_kind`](Self::create_item_kind),
    /// except that `default_graph_id` is checked against the usable-graphs rule only when the patch
    /// changes it (A7), as an item's graph is: a kind keeps a workspace graph its project has left.
    /// Renaming the prefix leaves existing keys (`ANA-2`) and counters alone; the next mint under
    /// the kind starts a counter for the new prefix (PRD D12).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as for create, the graph
    /// only when the patch changes it and [`workspace_prefix_taken`] only when it changes the
    /// prefix.
    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>>;

    /// A project's kinds ordered by `position`, then `prefix` bytes (`position` is not unique).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>>;

    /// Deletes a kind nothing references (D6). `item_key_counter` is keyed by prefix and is never
    /// touched.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// `"item_kind FEAT is held by 4 items"` while items reference it;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id.
    async fn delete_item_kind(&self, id: ItemKindId) -> Result<()>;

    // step_graph and phase

    /// Inserts a graph (no phases; [`create_phase`](Self::create_phase) adds them) at
    /// `revision` 0. MOD-137 D3: `new.scope` names the owner (a project, a workspace or the
    /// library), and a name is unique per scope.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), in this order: an owner
    /// that names no row (`step_graph.project_id` / `step_graph.workspace_id`, the latter
    /// [`references_no_row`]); an override outside a project ([`override_outside_project`]); a
    /// name taken in the scope ([`graph_name_is_taken`]). A taken `id` is refused too; where it
    /// falls in that order is the backend's.
    async fn create_step_graph(&self, new: NewStepGraph) -> Result<StepGraph>;

    /// Edits `name` / `description` under CAS; an applied edit bumps `revision` (MOD-137 D5).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a `name` taken in the
    /// graph's scope ([`graph_name_is_taken`]).
    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>>;

    /// A project's graphs ordered by `name` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn step_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>>;

    /// MOD-138 D12 (blueprint A4): every graph a kind or item of `project` may name
    /// ([`graph_usable_by`](crate::store::graph_rules::graph_usable_by)): the project's, then each
    /// workspace's that holds it, then the library's; by `name` bytes within each scope, then id.
    /// Overrides included (callers filter `is_override`, as for [`step_graphs`](Self::step_graphs)).
    /// An unknown project answers the library's graphs alone.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>>;

    /// Inserts a whole phase row (D10); `phase.updated_at` is ignored and the store's clock is
    /// returned. `judge` and `handoff` are template roles, not phase names
    /// ([`TemplateRole::of_name`](crate::prompt::template::TemplateRole::of_name)).
    ///
    /// A successful insert bumps the graph's `revision` (MOD-137 D5). MOD-138 D7: on a
    /// default-edged graph the edges are re-derived in the same write; authored edges are left
    /// alone ([`default_edges_follow`](crate::store::default_edges_follow)). A `palette` phase is
    /// left unlinked, so creating one moves no edge (a palette node has no edges).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), in MOD-137 blueprint
    /// §T2.2's order (both stores), nothing written on any of them: a reserved name
    /// ([`reserved_phase_name`]); a node CHECK
    /// [`phase_row_refusal`](crate::store::phase_row_refusal) decides (`split`/`fan_out`, divide
    /// columns off a divide node, `max_parts` below one, then `fan_out` below one, a negative
    /// `retry_limit`, a `token_budget` below 1 ([`phase_token_budget_refusal`]), a `judge_model`
    /// without a judge agent ([`judge_model_without_agent`]) and a `deadline_seconds` below 1
    /// ([`deadline_below_one`])); a `graph_id`
    /// that names no row; a taken `(graph_id, position)`, then `(graph_id, name)`, then an `id`
    /// any phase holds ([`already_exists`]); then `persona_id`,
    /// `planner_persona_id`, `integrate_persona_id`, `planner_agent_id`, `integrate_agent_id`,
    /// `judge_agent_id` naming no row, in that order and worded
    /// `references_no_row("step_graph_phase.<column>", id, "persona" | "agent")` (MOD-26 D5);
    /// then (MOD-143 R1 F3) a `subgraph_graph_id` refused as
    /// [`replace_graph`](Self::replace_graph) refuses it, in the same sentences: a graph that
    /// names no row (`references_no_row("step_graph_phase.subgraph_graph_id", id, "step_graph")`),
    /// an override graph ([`subgraph_graph_is_override`]), then a graph the phase's graph's scope
    /// cannot reach ([`subgraph_graph_out_of_scope`]).
    async fn create_phase(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase>;

    /// Inserts `agents` as `phase`'s candidate rows, all or nothing; an empty slice writes nothing
    /// and checks nothing (MOD-37 R-6). Insert-only: `override_graph` writes to fresh phases. The
    /// rows may come in any order; the readers sort by `position`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a row whose `phase_id`
    /// is not `phase` ([`row_names_another_phase`]), a `phase` or an `agent_id` that names no
    /// row, or a `(phase_id, position)` already taken, by a stored row or by another row of the
    /// batch.
    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> Result<()>;

    /// Edits the six columns of [`PhasePatch`] under CAS; `token_budget` is
    /// [`set_setting`](Self::set_setting)'s on the `Phase` rung and is not here (D8). MOD-138
    /// D7: on a default-edged graph the edges are re-derived in the same write; authored edges
    /// are left alone. Only a patch setting `name` or `position` can move them.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a reserved name, a
    /// `(graph_id, position)` / `(graph_id, name)` collision, or a `persona_id` that names no row
    /// (`references_no_row("step_graph_phase.persona_id", id, "persona")`), checked after the
    /// position and name clashes (MOD-26 D5).
    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>>;

    /// A graph's phases ordered by `position` (unique per graph).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>>;

    // MOD-137: graph v2 writers and reads (plan D10, D11)

    /// Replaces a graph's editable content in one write (MOD-137 D10). From `body.graph` only
    /// `name` and `description` are written; its `id` must be `graph`, and `scope`,
    /// `is_override`, `revision` and the timestamps are ignored. `target_id` is never written;
    /// [`set_graph_target`](Self::set_graph_target) is its writer (MOD-130 M1, blueprint B9).
    /// Nodes are diffed **by phase
    /// id**: a kept id is updated in place and keeps its `toolbox_binding` rows; a new id is
    /// inserted; a stored id missing from `body` is deleted with its candidates, parts, edges and
    /// phase bindings. Every node's candidates and parts, and the graph's edges, are replaced
    /// wholesale. `revision` + 1.
    ///
    /// Answers `Applied` with the body as stored (nodes, candidates and parts by `position`,
    /// edges by from position, to position and kind bytes; every `updated_at` the store's clock).
    /// Every column [`StepGraphPhase`] carries is written, on a kept node and on a new one alike
    /// (MOD-141 M2 D1).
    ///
    /// # Errors
    /// In this order, and nothing is written on any of them:
    /// 1. [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph"` for an
    ///    unknown `graph`;
    /// 2. `Ok(CasOutcome::Stale(current body))` when `expected_revision` is not the stored one;
    /// 3. [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    ///    [`graph_body_shape_refusal`](crate::store::graph_body_shape_refusal)'s sentence (ids of
    ///    the body against `graph` and their own node, reserved names, duplicate ids, position and
    ///    name clashes, candidate and part position/key clashes, duplicate edge ids);
    /// 4. `Constraint` [`graph_name_is_taken`] when the new name is taken in the graph's scope;
    /// 5. `Constraint` [`already_exists`] for a phase or edge id held by another graph;
    /// 6. `Constraint` [`references_no_row`] for the first persona, then the first agent, that
    ///    names no row, in [`body_persona_refs`](crate::store::body_persona_refs) /
    ///    [`body_agent_refs`](crate::store::body_agent_refs) order;
    /// 7. `Constraint` with
    ///    [`graph_body_topology_refusal`](crate::store::graph_body_topology_refusal)'s sentence
    ///    (edge endpoints, edge CHECKs, duplicate edges, node CHECKs, palette edges, parts on a
    ///    non-divide node);
    /// 8. `Constraint` with
    ///    [`graph_body_walk_refusal`](crate::store::graph_body_walk_refusal)'s sentence (MOD-138
    ///    D9: forward cycles, a `changes_requested` or `fails` edge that does not loop back),
    ///    then (MOD-138 M2 D4, W4) an `if` edge's predicate outside the closed set
    ///    ([`if_predicate_outside_the_closed_set`]).
    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>>;

    /// Deletes a phase with its candidates, parts, edges and phase bindings (MOD-137 D11); the
    /// graph's last phase may go. `revision` + 1. MOD-138 D7: on a default-edged graph the edges
    /// are re-derived in the same write; authored edges are left alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_phase"` for an
    /// unknown id.
    async fn delete_phase(&self, id: PhaseId) -> Result<()>;

    /// Deletes one edge (MOD-137 D11). `revision` + 1.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_edge"` for an
    /// unknown id.
    async fn delete_edge(&self, id: EdgeId) -> Result<()>;

    /// Deletes every candidate of `phase` (MOD-137 D11); the editor re-adds through
    /// [`create_phase_agents`](Self::create_phase_agents). `revision` + 1, also when the phase had
    /// none.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_phase"` for an
    /// unknown phase.
    async fn delete_phase_agents(&self, phase: PhaseId) -> Result<()>;

    /// A graph's edges by (from position, to position, kind bytes); empty for an unknown graph.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn graph_edges(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>>;

    /// A phase's parts by `position`; empty for an unknown phase.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn phase_parts(&self, phase: PhaseId) -> Result<Vec<PhasePart>>;

    /// The whole body [`replace_graph`](Self::replace_graph) writes, as stored (blueprint F10);
    /// `None` for an unknown graph. Any scope: the one reader of a workspace or library graph.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn graph_body(&self, graph: StepGraphId) -> Result<Option<GraphBody>>;

    // prompt_template (MOD-9 milestone 1, plan D1-D4)

    /// Appends version `head + 1` of `(new.project_id, new.name)` iff the head version is
    /// `expected` (`None`: the name has no row yet), as one compare-and-set. Rows are never
    /// updated or deleted (PRD D5): `step_graph_phase.template_version`, a run snapshot and
    /// `trim_record.template` refer to versions by number. The reads stay inherent
    /// (`MemStore::prompt_templates`), because `prompt_template` is not mirrored.
    ///
    /// Order, the same on every store (plan D4, blueprint D18): the token first, so a spent token
    /// answers `Stale` even for bad input; then the name and the body (`parse` in the role
    /// `TemplateRole::of_name(name)`); then the project and `created_by`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "prompt_template" }`
    /// when `expected` is `Some` and the name has no row;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an invalid name, a body
    /// `parse` refuses, or a project or `created_by` that names no row. Nothing is written.
    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>>;

    // skill, skill_version, skill_binding (MOD-9 milestone 3, plan D75-D79)
    //
    // Readers sit beside the writers, as MOD-15's do, so the conformance suite can read back what
    // it wrote on both stores; the not-mirrored rule of this file's header is about `ReadStore`
    // and the mirror, which these do not touch. Every writer is a compare-and-set, and the
    // precedence is `append_prompt_template`'s: the token first, then `NotFound`, then
    // `Constraint` (D75). The refusal sentences are the pure helpers below (D88).

    /// Every skill, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skills(&self) -> Result<Vec<Skill>>;

    /// One skill's versions, ascending; empty for an unknown skill.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skill_versions(&self, skill: SkillId) -> Result<Vec<SkillVersion>>;

    /// The attachments at one [`BindingHome`] (MOD-127 D6): the global rows, one workspace's, or
    /// one project's project, item-kind and phase rows. Ordered by `(ref_id, kind, item_kind_id,
    /// phase_id)` bytes, `NULL` first (D91, extended): the kind breaks the tie of a command or env
    /// preset holding another kind's id (MOD-127 M3 R1).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skill_bindings(&self, home: BindingHome) -> Result<Vec<Binding>>;

    /// Inserts the skill and its version 1 together (D75, D77, OQ-16).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// [`new_skill_refusal`]'s sentences, a taken name (`already_exists("skill", name)`), a taken
    /// id, an id an MCP server holds (`already_exists("mcp_server", id)`), or a `created_by` that
    /// names no user. Nothing is written.
    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)>;

    /// Renames and/or re-describes under CAS on `skill.updated_at` (D76, OQ-17). Order: `NotFound`
    /// (unknown id), then `Stale` (spent token, even for bad input), then `Constraint`.
    ///
    /// # Errors
    /// `NotFound { entity: "skill" }`; `Constraint` for [`skill_patch_refusal`]'s sentences or a
    /// taken name (`already_exists("skill", name)`).
    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>>;

    /// Appends version `expected + 1` iff the head is `expected` (`0`: "the skill has no version",
    /// a hand-written or imported row). Order (D89): a head other than `expected` is `Stale(head)`;
    /// then `NotFound { entity: "skill" }`; then, with no version at all and `expected != 0`,
    /// `NotFound { entity: "skill_version", id: skill_version_key(skill, expected) }`; then
    /// `Constraint`. `skill.updated_at` is not touched.
    ///
    /// # Errors
    /// As above; `Constraint` for [`skill_body_refusal`]'s sentences or an unknown `created_by`.
    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>>;

    /// Attaches, changes or detaches the one row at `key` (D78). `expected: None` is "I expect no
    /// row"; `Some(t)` is that row's `updated_at`. Order (D90): the row at `key` is read and a
    /// token that does not match it answers `Stale(row or None)`; then `NotFound` for the skill,
    /// the project, the phase (`entity`: `"skill"`, `"project"`, `"step_graph_phase"`); then
    /// `Detach` deletes (no row: `Applied(None)`); then [`check_attachment`]'s `Constraint`s; then
    /// the write. `Applied` carries the row as stored (`None` after a detach).
    ///
    /// # Errors
    /// As above.
    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>>;

    // mcp_server (MOD-127 M2 D2)
    //
    // A global registry like `skill`, without versions: one row, edited under CAS on `updated_at`.
    // Attached by `set_skill_binding` with a `BindingRef::McpServer` key (D1). The refusal
    // sentences are `model::mcp`'s pure helpers, so both stores word them once.

    /// Every MCP server, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn mcp_servers(&self) -> Result<Vec<McpServer>>;

    /// Inserts one server; both stamps are the store's clock. Order:
    /// [`new_mcp_server_refusal`](crate::model::new_mcp_server_refusal)'s sentences, then a
    /// `created_by` that names no user, then a taken id (`already_exists("mcp_server", id)`), then
    /// an id a skill holds (`already_exists("skill", id)`: one id is never both kinds, since a
    /// binding row's `ref_id` holds either), then a taken name
    /// (`already_exists("mcp_server", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer>;

    /// Edits a server under CAS on `mcp_server.updated_at`, `update_skill`'s order:
    /// `NotFound { entity: "mcp_server" }` for an unknown id, then `Stale(current)` for a spent
    /// token (even with bad input), then `Constraint` for [`mcp_server_patch_refusal`](crate::model::mcp_server_patch_refusal)'s sentences
    /// or a taken name (`already_exists("mcp_server", name)`). A started run never sees the edit:
    /// it reads its snapshot.
    ///
    /// # Errors
    /// As above.
    async fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> Result<CasOutcome<McpServer>>;

    /// Deletes a server and every `toolbox_binding` row that names it (`ref_id` has no foreign
    /// key, M1 D3), returning how many bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "mcp_server" }` for an unknown id.
    async fn delete_mcp_server(&self, id: McpServerId) -> Result<u64>;

    // command (MOD-127 M3 D3)
    //
    // `mcp_server`'s shape: a global registry without versions, one row edited under CAS on
    // `updated_at`, attached by `set_skill_binding` with a `BindingRef::Command` key. The refusal
    // sentences are `model::command`'s pure helpers.

    /// Every command, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn commands(&self) -> Result<Vec<Command>>;

    /// Inserts one command; both stamps are the store's clock. Order:
    /// [`new_command_refusal`](crate::model::new_command_refusal)'s sentences, then a `created_by`
    /// that names no user, then a taken id (`already_exists("command", id)`), then a taken name
    /// (`already_exists("command", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_command(&self, new: NewCommand) -> Result<Command>;

    /// Edits a command under CAS on `command.updated_at`, `update_mcp_server`'s order:
    /// `NotFound { entity: "command" }` for an unknown id, then `Stale(current)` for a spent token
    /// (even with bad input), then `Constraint` for
    /// [`command_patch_refusal`](crate::model::command_patch_refusal)'s sentences or a taken name
    /// (`already_exists("command", name)`). A started run never sees the edit: it reads its
    /// snapshot.
    ///
    /// # Errors
    /// As above.
    async fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> Result<CasOutcome<Command>>;

    /// Deletes a command and every `toolbox_binding` row that names it (`ref_id` has no foreign
    /// key, M1 D3), returning how many bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "command" }` for an unknown id.
    async fn delete_command(&self, id: CommandId) -> Result<u64>;

    // env_preset (MOD-127 M3 D4)
    //
    // `command`'s shape, attached with a `BindingRef::EnvPreset` key. The refusal sentences are
    // `model::env_preset`'s pure helpers.

    /// Every env preset, ordered by `name` bytes (`COLLATE "C"`), entries in their stored order.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn env_presets(&self) -> Result<Vec<EnvPreset>>;

    /// Inserts one env preset; both stamps are the store's clock. Order:
    /// [`new_env_preset_refusal`](crate::model::new_env_preset_refusal)'s sentences, then a
    /// `created_by` that names no user, then a taken id (`already_exists("env_preset", id)`), then
    /// a taken name (`already_exists("env_preset", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset>;

    /// Edits an env preset under CAS on `env_preset.updated_at`, `update_command`'s order with
    /// `entity: "env_preset"` and
    /// [`env_preset_patch_refusal`](crate::model::env_preset_patch_refusal)'s sentences.
    ///
    /// # Errors
    /// As above.
    async fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> Result<CasOutcome<EnvPreset>>;

    /// Deletes an env preset and every `toolbox_binding` row that names it, returning how many
    /// bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "env_preset" }` for an unknown id.
    async fn delete_env_preset(&self, id: EnvPresetId) -> Result<u64>;

    // persona (MOD-26 milestone 1, plan D4; milestone 2, D14)
    //
    // A global registry like `skill`, read and written here for the skill block's reason
    // (above). `step_graph_phase.persona_id` is `ON DELETE RESTRICT`, and `delete_persona` refuses a
    // bound persona first with [`persona_is_bound`]'s sentence, so the constraint is never what the
    // caller reads. The refusal sentences are `model::persona`'s pure helpers, re-exported below
    // (plan D3), so both stores word them once.

    /// Every persona, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn personas(&self) -> Result<Vec<Persona>>;

    /// Inserts one persona; both stamps are the store's clock (plan D4). Order:
    /// [`new_persona_refusal`]'s sentences, then a taken id (`already_exists("persona", id)`),
    /// then a taken name (`already_exists("persona", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_persona(&self, new: NewPersona) -> Result<Persona>;

    /// Edits a persona under CAS on `persona.updated_at` (plan D4), `update_skill`'s order:
    /// `NotFound { entity: "persona" }` for an unknown id, then `Stale(current)` for a spent token
    /// (even with bad input), then `Constraint` for [`persona_patch_refusal`]'s sentences or a
    /// taken name (`already_exists("persona", name)`). An all-`None` patch still stamps
    /// `updated_at`. A started run never sees the edit: it reads its snapshot (I-3).
    ///
    /// # Errors
    /// As above.
    async fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>>;

    /// Deletes a persona no phase binds (MOD-26 milestone 2 D14, I-9). No compare-and-set token,
    /// as [`delete_item_kind`](WriteStore::delete_item_kind). Order: `NotFound { entity:
    /// "persona" }` for an unknown id; then [`persona_is_bound`]'s sentence while any
    /// `step_graph_phase` names it, override graphs included; then the delete. A started run never
    /// needs the row: it reads its snapshot (M1 I-3).
    ///
    /// # Errors
    /// As above. A refusal writes nothing.
    async fn delete_persona(&self, id: PersonaId) -> Result<()>;

    // project_type (MOD-146, plan D5)
    //
    // A global registry like `persona`, read here for the same reason: it is not mirrored, so the
    // read is online-only and an offline caller is refused. No writer ships with it (ANA-33's
    // editor owns user-defined types); both stores answer `seed::PROJECT_TYPES`' six built-ins.

    /// Every project type, ordered by `slug` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn project_types(&self) -> Result<Vec<ProjectType>>;

    // settings (D7, D8)

    /// Writes one setting on one rung after [`validate`]:
    /// rung, kind, range, `not_above` against the same rung's current peer (or its default).
    /// `App` is an `app_setting` row (`expected: None` = "I expect no row", the insert after a
    /// clear; `Stale` if one exists); `Project` merges one key into `project.settings` under CAS
    /// on `project.updated_at`; `Phase` writes `step_graph_phase.token_budget` under CAS on the
    /// phase's `updated_at`. `Stale` carries the setting as stored now.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with the key, value and
    /// rule for every validation refusal, and for `expected: None` on `Project` / `Phase`;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown project or
    /// phase.
    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>>;

    /// Removes one setting from one rung under CAS: `DELETE` on `app_setting` (the returned
    /// `updated_at` is the deleted row's; the next `set_setting` passes `expected: None`),
    /// `settings - key` on the project, `NULL` on the phase. `Applied` always carries
    /// `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the key is not
    /// accepted on the rung; [`StoreError::NotFound`](crate::store::StoreError::NotFound) when
    /// the row (or, on `App`, the setting) does not exist.
    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>>;

    /// One setting on one rung with its CAS token. `None` only when the rung's row is absent
    /// (`App`: no such `app_setting`; `Project` / `Phase`: no such id); a present project or
    /// phase without the key answers `Some` with `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the key is not
    /// accepted on the rung.
    async fn setting(&self, rung: SettingRung, key: SettingKey) -> Result<Option<StoredSetting>>;

    // queue settings (MOD-12 M2 D8, D9)

    /// One queue key on one target with its token (MOD-12 M2 D9). `None` only when the target's
    /// row is absent (`App`: no `app_setting` row; `Project`: no such id; `Box`: no such id, or a
    /// box of another `app_user`); a present project or box without the key answers `Some` with
    /// `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`queue_target_refusal`]'s sentence.
    async fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>>;

    /// Writes one queue key (MOD-12 M2 D9). Precedence: [`queue_target_refusal`],
    /// [`queue_token_refusal`], [`QueueSetting::validate`] (before the compare-and-set, as
    /// `set_setting` validates first), then the row: `NotFound`, `Stale`, and last a non-object
    /// blob (`Constraint`).
    ///
    /// - `App` upserts its row (`Stamp(None)` = "I expect no row"; `Stale` if one exists).
    /// - `Project` merges the key into `project.settings` under CAS on `updated_at`,
    ///   [`set_setting`](WriteStore::set_setting)'s project rung exactly.
    /// - `Box` merges it into `box.settings` under CAS on `edit_version`, bumping it as
    ///   [`edit_box`](WriteStore::edit_box) does, every other key (`executor`, `command_limits`,
    ///   unknown ones) kept.
    ///
    /// `Applied` carries the value as written and the next token; `Stale` the key as stored now
    /// with its token. A refusal writes nothing.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for the three refusals
    /// and for [`BOX_SETTINGS_NOT_AN_OBJECT`] or a project blob that is not an object;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an absent row (on `App`,
    /// a `Stamp(Some)` naming a row that is gone, as `set_setting` answers).
    async fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>>;

    /// Removes one queue key (MOD-12 M2 D9): `DELETE` on `app_setting`, `settings - key` on the
    /// project (CAS on `updated_at`) or the box (CAS on `edit_version`, bumped). `Applied`
    /// carries `value: None`; on `App` its token is `Stamp(None)`, because no row is left to carry
    /// one. Clearing an absent key of a present project or box applies.
    ///
    /// # Errors
    /// The refusals of [`set_queue_setting`](WriteStore::set_queue_setting) minus the validator;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an absent row.
    async fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>>;

    // deletes (D4)

    /// What a delete would remove, counted without removing; `None` when the target does not
    /// exist. The same counting code feeds [`delete_workspace`](Self::delete_workspace) and
    /// [`delete_project`](Self::delete_project), so the report equals the act (PRD D13).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn delete_reach(&self, target: DeleteTarget) -> Result<Option<DeleteReach>>;

    /// Removes a workspace, its links and its box paths; member projects survive
    /// (`0001_init.sql:162,174`). Its graphs go with it (MOD-137 D3), and so do its scope row and
    /// everything the scope row owns (MOD-147 A1), counted in the returned reach as
    /// [`delete_reach`](Self::delete_reach) counts them.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_graph_is_held`], MOD-138 A3) while a kind's `default_graph_id` or an item's
    /// `step_graph_id` names one of its graphs, naming the first holder in (graph name bytes,
    /// holder bytes, project slug bytes) order;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_has_live_run`], MOD-147 A1) while a run of its scope row is live
    /// ([`RunStatus::is_active`]: queued, running, awaiting_approval or stopped);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_has_stopped_run`], MOD-125 M2 D9) while a run of a member project that
    /// recorded this workspace is `stopped` (or `running` under the workspace's stop, DV-2),
    /// checked after A1's. Nothing is deleted then.
    async fn delete_workspace(&self, id: WorkspaceId) -> Result<DeleteReach>;

    /// Removes a project and everything PRD D13 lists, in one transaction, and returns the counts
    /// it took. The mirror rebuild is the caller's (D5).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`scope_row_is_deleted_with_its_workspace`], MOD-147 A2) for a scope row, before any
    /// write.
    async fn delete_project(&self, id: ProjectId) -> Result<DeleteReach>;

    // ---- ANA-2 §8: graph runs (MOD-4 milestone 1) --------------------------------------------
    //
    // In §8's order. Seven are transactions on every backend, `MemStore` included (plan M1 D6,
    // M2 D7): `create_run`, `claim_run`, `select_fanout`, `write_document`, `promote_step`,
    // `finish_run` and `close_out`. Every writer
    // that stamps a clock takes the instant from the caller (blueprint F-S); `updated_at` stays
    // the trigger's and is never set by hand.

    /// Inserts a `kind = 'graph'` run at `queued` with its snapshot, in one transaction (plan
    /// D6). **Writes nothing to the item** (MOD-144: it reads `queued` from the run). Refused
    /// unless the item is `open` with no live graph run ([`startable`]), checked under the item
    /// lock; `uq_run_item_live` backs it in Postgres.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when [`startable`]
    /// refuses (the item is `blocked` or `closed`, or a graph run of it is `queued | running |
    /// awaiting_approval | stopped`), when the item is not in
    /// `new.project_id` ([`item_not_in_project`] — the run is filed under that id and
    /// [`delete_project`](WriteStore::delete_project) counts by it), when `id` already exists, or
    /// on any foreign key. For `new.batch_id` (MOD-12 D7): `NotFound { entity: "queue_batch" }`
    /// for an unknown batch, `Constraint` ([`batch_is_closed`]) for a closed one. MOD-147 D8: a run
    /// on a scope row carries its workspace ([`run_workspace_for`]: `None` is filled), another
    /// workspace is `Constraint` ([`scope_row_run_workspace`]), checked before any foreign key.
    /// MOD-125 M2 D10: an unknown (or deleted) `new.workspace_id` is `Constraint` in
    /// [`workspace_gone`]'s sentence on both stores. MOD-130 M2 P8: a `new.target` naming no row
    /// is `Constraint(`[`references_no_row`]`("run.target_id", ..))`, a retired one
    /// `Constraint(`[`target_retired`]`)`, checked after `repo_scope` and before the batch.
    async fn create_run(&self, new: NewRun) -> Result<Run>;

    /// ANA-2 §4.7's admission, one transaction, answered as a [`Claim`] (plan D83).
    ///
    /// The decision order: `NotFound` for the run, then the box; [`Claim::NotClaimable`] when the
    /// run is not `queued` or is not driven by `box_id`, its driver being
    /// `COALESCE(executing_box_id, target_box_id)` (MOD-130 M3, D8, P4); then
    /// [`Claim::WorkspaceStopped`] when the run's `workspace_id` names a workspace with a
    /// `workspace_stop` row (MOD-125 D5; nothing written, the run stays `queued`; a run with no
    /// workspace is never gated); [`Claim::MissingTags`] when the run's item requires a tag in
    /// neither the `probed_tags` nor the `declared_tags` of the run's target box, the box the work
    /// runs on (`R-ORCH-10`, MOD-7 milestone 3 D80, D81, MOD-130 M3 D9: exact bytes, the missing
    /// tags in byte order and deduplicated; a run with no item has none); [`Claim::SlotFull`] when
    /// the claiming box (the driver) already runs its limit of **`running`** runs
    /// ([`BoxSettings::max_concurrent_items`](crate::model::BoxSettings::max_concurrent_items),
    /// else `app_setting`, else
    /// [`DEFAULT_MAX_CONCURRENT_ITEMS`](crate::model::DEFAULT_MAX_CONCURRENT_ITEMS)); then
    /// [`Claim::Overlaps`] naming the first **non-terminal** run on the box, in
    /// `(queued_at, id)` order, that §4.7's predicate
    /// [`overlaps`](crate::model::overlap::overlaps) says it collides with: rule L (either run is
    /// `local` in a shared repo), rule I (either is not isolated there), rule P (both are
    /// isolated but their path prefixes intersect, an empty list meaning the whole repo). Only
    /// runs whose `repo_scope` shares a repo with this one are compared. Each side's scope is
    /// [`scope_of`](crate::model::overlap::scope_of) over its `graph_snapshot`, so a run written
    /// before milestone 5 (no `scope`) reads conservatively: any shared repo overlaps, as
    /// [`OverlapRule::NotIsolated`](crate::model::OverlapRule::NotIsolated).
    ///
    /// On [`Claim::Admitted`] the run moves `queued -> running` with `executing_box_id = box_id`,
    /// `started_at = at`, `lease_box_id = box_id`, `lease_owner = owner`, and `lease_expires_at`
    /// the **store's** clock plus `ttl` (MOD-40 plan D10: Postgres's `clock_timestamp()`); the
    /// item is not written (MOD-144). On [`Claim::MissingTags`] the run moves `queued -> failed`
    /// with `failure` = [`missing_tags_failure`](crate::model::missing_tags_failure) of the list
    /// and `finished_at = at`, and its item `open -> blocked` when it is `open`, in the same
    /// transaction;
    /// `executing_box_id`, `started_at` and the lease stay unset, so no slot is taken. Every other
    /// answer writes nothing, [`Claim::WorkspaceStopped`] included.
    ///
    /// `at` is the caller's clock, like every other stamp of the run's timeline; only the lease is
    /// the store's, because only the lease is compared by another process (MOD-40 blueprint B25).
    ///
    /// The two predicates range over two different sets, and `awaiting_approval` is where they
    /// part: a parked run consumes no compute and so holds no slot, but it still owns its trees
    /// and its unmerged branch and so still refuses an overlapping scope (§4.7, invariant 6).
    ///
    /// MOD-143 S9: the overlap comparison skips the run whose id is the candidate's
    /// `parent_run_id`, so a `waiting` parent never refuses its own child. Siblings, and every
    /// other run, still overlap.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` outside
    /// [`lease_ttl_micros`]'s range, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown run (`"run"`)
    /// or box (`"box"`), the run looked up first.
    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim>;

    /// ANA-2 §4.9's heartbeat: `UPDATE run SET lease_expires_at = <store now> + ttl WHERE id = run
    /// AND lease_owner = owner`. `Ok(false)` = zero rows = abandon; the run exists but is not
    /// ours. The expiry is the store's clock (MOD-40 plan D10) and is not returned: the caller
    /// fences on its own clock, from the instant it sent the refresh (plan OQ-2).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`.
    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool>;

    /// ANA-2 §4.9's sweep: every `running` run of `kind = 'graph'` whose `executing_box_id` is
    /// `box_id` and whose lease is `NULL` or expired **by the store's clock** becomes ours
    /// (`lease_owner = owner`, `lease_expires_at` = the store's clock plus `ttl`); never a chat
    /// run (MOD-24 D3b). Returns the adopted rows in `queued_at` order, ties broken by `id` so the
    /// order is total and the same on every backend; empty when nothing was abandoned. A box that
    /// does not exist adopts nothing (`Ok(vec![])`).
    ///
    /// **Never** a run whose `lease_owner` is `owner` (plan D88): a process whose heartbeat
    /// stalled past its TTL must not adopt its own live walk and run it twice under one owner.
    ///
    /// MOD-125 D6: a candidate whose `workspace_id` has a `workspace_stop` row is **settled, not
    /// adopted**. In the same transaction it moves `running -> stopped` with every `running` step,
    /// its lease is released as [`release_lease`](WriteStore::release_lease) releases it, and it
    /// is left out of the answer. On Postgres a candidate whose running step another transaction
    /// holds is deferred to a later sweep, neither settled nor adopted (step-then-run lock order).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// the backend's own failures.
    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>>;

    /// Plan D87: the lease of a run that is ours or free, taken before a command's first write on
    /// a parked or running run. `UPDATE run SET lease_owner = owner, lease_box_id = box_id,
    /// lease_expires_at = <store now> + ttl WHERE id = run AND status IN
    /// ('running','awaiting_approval') AND executing_box_id = box_id AND (lease_owner = owner OR
    /// lease_owner IS NULL OR lease_expires_at IS NULL OR lease_expires_at <= <store now>)`.
    ///
    /// `Ok(false)` = zero rows: another owner holds a lease live by the store's clock, or the run
    /// is not takeable here (not `running`/`awaiting_approval`, or executing on another box).
    /// Nothing is written then.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, told
    /// apart from "not takeable" by one follow-up read.
    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool>;

    /// Plan D139: gives a lease back. `UPDATE run SET lease_owner = NULL, lease_expires_at =
    /// <store now> WHERE id = run AND lease_owner = owner`. `Ok(false)` = zero rows = not ours,
    /// and nothing is written.
    ///
    /// The owner is cleared, not only the expiry. Plan D88 keeps [`adopt_runs`] off a run whose
    /// `lease_owner` is the sweeper, so a lease released with [`refresh_lease`] stayed out of its
    /// own process's sweep for ever. A released run is free to every sweep, this process's
    /// included. A heartbeat that hung and commits after the release matches no row, so it
    /// cannot bring the lease back.
    ///
    /// `lease_box_id` is left as it was. [`claim_run`], [`take_lease`] and [`adopt_runs`] all
    /// select on `executing_box_id`, never on `lease_box_id`, and each of them overwrites it.
    /// So it only names the box that last held the lease.
    ///
    /// [`adopt_runs`]: WriteStore::adopt_runs
    /// [`refresh_lease`]: WriteStore::refresh_lease
    /// [`claim_run`]: WriteStore::claim_run
    /// [`take_lease`]: WriteStore::take_lease
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, told
    /// apart from "not ours" by one follow-up read.
    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool>;

    // ---- MOD-125 M1 (plan D4, D7): workspace stops ---------------------------------------------

    /// MOD-125 D4: records that `workspace` is stopped and answers the record as stored. An upsert
    /// on `workspace_stop`'s key, decided in this order: an unknown workspace is `NotFound`, an
    /// unknown `by` is `Constraint`; no row inserts one (`mode`, `requested_by = by`,
    /// `requested_at = at`); a `graceful` row asked `forced` **escalates**, all three columns
    /// taking this request's values; every other repeat (`graceful` over `graceful`, anything over
    /// `forced`) writes nothing and answers the stored row, so a forced stop is never downgraded
    /// and the first request's instant is kept. Moves no run: the executors apply the stop (M2).
    /// `at` is the caller's clock, microsecond-truncated.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "workspace" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown user.
    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop>;

    /// MOD-125 D4: the workspace's stop record; `None` when it is not stopped, or does not exist.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>>;

    /// MOD-125 D4: deletes the workspace's stop record; `Ok(true)` when one existed, `Ok(false)`
    /// when the workspace was not stopped. Moves no run: a queued run starts at its next claim,
    /// and a stopped run is resumed by M3.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "workspace" }`, told
    /// apart from "not stopped" by one follow-up read.
    async fn resume_workspace(&self, workspace: WorkspaceId) -> Result<bool>;

    /// MOD-125 M4 D4: every run whose `workspace_id` is `workspace` and whose status is not terminal
    /// (`queued`, `running`, `awaiting_approval`, `stopped`; `RunStatus::is_terminal`), in
    /// `(queued_at, id)` order, whole rows as [`ReadStore::run`]. Empty for an unknown workspace (a list
    /// read is total). Runs without a workspace never appear. Postgres serves it from
    /// `idx_run_workspace_status` (`0019_stop_runs.sql`).
    ///
    /// MOD-136 S5: a coordinator turn is not listed. A workspace stop never stops one, so
    /// `htui stop --wait` has nothing to wait on and the stop report no run to name. `delete_workspace` still refuses while one is live.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> Result<Vec<Run>>;

    /// MOD-116 M1 D3: one row per workspace, zeros included, in workspace-id byte order: its runs
    /// counted by non-terminal status (`queued`, `running`, `awaiting_approval`, `stopped`) and its
    /// `workspace_stop` row. Runs without a workspace never count. One query on Postgres, served
    /// by `idx_run_workspace_status` (`0019_stop_runs.sql`) or one scan of `run`. MOD-136 S5: a
    /// coordinator turn is not counted, for the reason [`workspace_live_runs`](WriteStore::workspace_live_runs)
    /// does not list it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_run_counts(&self) -> Result<Vec<WorkspaceRunCounts>>;

    /// MOD-125 D7: a compare-and-set `running -> stopped` on a run whose `lease_owner` is `owner`.
    /// In one transaction every `running` step of the run moves to `stopped` and the lease is
    /// released as [`release_lease`](WriteStore::release_lease) releases it (`lease_owner = NULL`,
    /// `lease_expires_at = <store now>`, `lease_box_id` and `executing_box_id` kept). No
    /// `finished_at`, no item write. `Ok(false)` when the run is not `running` or not `owner`'s,
    /// or (MOD-125 M2 R1, review M-1) a cancel of it is `pending`, decided under the run's lock:
    /// a pending cancel wins (M2 D4). Nothing is written then. The caller has quiesced its walk
    /// (M2): a step it starts concurrently is not this verb's to stop.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool>;

    // ---- MOD-125 M3 (plan D1, D2): resume and cancel of a stopped run --------------------------

    /// MOD-125 M3 D1: the runs `box_id` owes a resume: `status = 'stopped' AND executing_box_id =
    /// box_id` and no `workspace_stop` row for the run's `workspace_id`, in `(queued_at, id)`
    /// order. The request is the absence of the stop row ([`resume_workspace`] deletes it), so a
    /// box that was offline resumes its runs when it comes back. A run without a workspace has no
    /// stop row and is listed as soon as it stops; a box-less stopped run never is (it can only be
    /// cancelled). Served by `idx_run_stopped_box` (`0037_stopped_run_index.sql`, M4).
    ///
    /// [`resume_workspace`]: WriteStore::resume_workspace
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-125 M3 D2: one compare-and-set `stopped -> running` that takes the lease, in
    /// [`take_lease`]'s shape: `lease_owner = owner`, `lease_box_id = box_id`, `lease_expires_at =
    /// <store now> + ttl`. No step moves (the engine resumes them). `Ok(false)`, nothing written,
    /// when the run is not `stopped`, executes on another box, its workspace has a
    /// `workspace_stop` row (stopped again), or a cancel of it is `pending` (the hold-off
    /// [`stop_run`] has: the cancel wins). A run without a workspace passes the gate. On Postgres,
    /// as [`claim_run`]: the run locked, then the stop row `FOR SHARE`, then the cancel read; a
    /// stop committed after the gate read finds a `running` run leased to `owner`, which
    /// [`pending_stops`] lists.
    ///
    /// [`take_lease`]: WriteStore::take_lease
    /// [`stop_run`]: WriteStore::stop_run
    /// [`claim_run`]: WriteStore::claim_run
    /// [`pending_stops`]: WriteStore::pending_stops
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range,
    /// before any read; [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run" }`, the first read.
    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool>;

    /// MOD-125 M3 D2, D6: one compare-and-set `stopped -> cancelled`, `finished_at =
    /// COALESCE(finished_at, at)` (the caller's clock, as [`finish_run`]), lease-less. In the same
    /// transaction every step of the run that is not terminal (`stopped`, `pending`,
    /// `awaiting_approval`, `failed`) moves to `cancelled` with the same `finished_at`, every
    /// `pending` follow-up of the run is refused with
    /// [`FOLLOW_UP_RUN_CANCELLED`](crate::model::FOLLOW_UP_RUN_CANCELLED) and its windows closed
    /// (`close_dropped_follow_ups` writes only for a lease owner, and the run has none), and a
    /// `pending` cancel of the run is resolved `applied`. `Some(b)` requires `executing_box_id =
    /// b`, `None` requires it `NULL`. `Ok(false)`, nothing written, when the run is not `stopped`
    /// or executes elsewhere. The item is not written (MOD-144). On Postgres the steps are locked
    /// before the run, as [`stop_run`] locks them.
    ///
    /// [`finish_run`]: WriteStore::finish_run
    /// [`stop_run`]: WriteStore::stop_run
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    // ---- MOD-143 T3: the wait of a subgraph node -----------------------------------------------

    /// MOD-143 T3 (S11): the items whose live `parent` link points at `parent` (`kind = 'parent'
    /// AND deleted_at IS NULL`), each as [`ReadStore::items`] projects it (`latest_run_status` and
    /// `latest_run_landing` filled), in `item.id` order. An unknown `parent` answers `Ok(vec![])`.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>>;

    /// MOD-143 T3 (S12): every run whose `parent_run_id` is `parent`, whole rows as
    /// [`ReadStore::run`] reads them, a terminal one included, in `(queued_at, id)` order. Empty
    /// for an unknown run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>>;

    /// MOD-143 T3 (S1, S12): a compare-and-set `running -> waiting` on a run whose `lease_owner`
    /// is `owner`. In the same statement the lease is released as
    /// [`release_lease`](WriteStore::release_lease) releases it (`lease_owner = NULL`,
    /// `lease_expires_at = <store now>`, `lease_box_id` and `executing_box_id` kept). No step
    /// moves: the subgraph step stays `running`. `Ok(false)`, nothing written, when the run is not
    /// `running`, is not `owner`'s, or has a `pending` cancel, decided under the run's lock as in
    /// [`stop_run`](WriteStore::stop_run).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool>;

    /// MOD-143 T3 (S13): the runs `box_id` owes a wake: `status = 'waiting' AND executing_box_id =
    /// box_id`, with no child (`parent_run_id = run`) in a live status, and no `workspace_stop`
    /// row for the run's `workspace_id`, in `(queued_at, id)` order. Served by
    /// `idx_run_waiting_box` (`0052_subgraph_nodes.sql`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-143 T3 (S12): wakes a `waiting` run, one transaction in this order. A `ttl` out of range
    /// is `Constraint` before any read; then `NotFound` for the run, then for the box. Then
    /// [`Claim::NotClaimable`] unless the run is `waiting`, `executing_box_id = box_id`, no child is
    /// live and no cancel of it is `pending`; then [`Claim::WorkspaceStopped`] while its workspace
    /// has a stop row; then [`Claim::SlotFull`] by [`claim_run`](WriteStore::claim_run)'s count and
    /// limit rule. Every one of those writes nothing. Then [`Claim::Admitted`]: `waiting ->
    /// running`, with the lease as [`take_lease`](WriteStore::take_lease) writes it
    /// (`lease_owner = owner`, `lease_box_id = box_id`, `lease_expires_at = <store now> + ttl`). No
    /// overlap check: the run kept its trees. On Postgres the run is locked first, then the box,
    /// then the stop row `FOR SHARE`, as [`resume_run`](WriteStore::resume_run).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown run (`"run"`)
    /// or box (`"box"`), the run looked up first.
    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim>;

    /// MOD-143 T3 (S12): [`cancel_stopped_run`](WriteStore::cancel_stopped_run)'s contract with
    /// `waiting` in place of `stopped`: one compare-and-set `waiting -> cancelled`, lease-less,
    /// with every step that is not terminal (the running subgraph step included), the run's
    /// pending follow-ups and windows, and its pending cancel. `Ok(false)`, nothing written, when
    /// the run is not `waiting` or executes elsewhere.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Inserts a step at `pending`. `fanout_index = -1` is the judge and is accepted. `role`,
    /// `parent_step_id` and `node_key` (MOD-139 D3) are written once, here.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) first for a row
    /// [`run_step_refusal`] refuses (a part without its parent or key; a stage off -4..-1 or off
    /// [`STAGE_KEYS`]; a negative position on any other role; a NUL key),
    /// judged before any read and worded alike on every backend; then on an unknown run, agent or
    /// parent step (foreign key, like [`append_events`](WriteStore::append_events)), a duplicate
    /// id, or a repeat of `(run_id, position, attempt, fanout_index)`.
    async fn create_step(&self, new: NewRunStep) -> Result<RunStep>;

    /// §4.3 compare-and-set on `run.status`; `started_at = COALESCE(started_at, at)` when `to` is
    /// `running`, `finished_at = COALESCE(finished_at, at)` when `to` is terminal. Same contract
    /// as [`transition`](WriteStore::transition): `Ok(false)` on a stale `from`, `Constraint` on
    /// an illegal pair without an update, `NotFound` first (plan D14).
    ///
    /// A production stop goes through [`stop_run`](WriteStore::stop_run) (fenced on
    /// `lease_owner`, moves the running steps, releases the lease) or the
    /// [`adopt_runs`](WriteStore::adopt_runs) settlement (MOD-125 D6, D7); a bare
    /// `running -> stopped` here is a test or seeding move that leaves the lease and the steps
    /// alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a pair outside
    /// [`RunStatus::can_move_to`].
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// The `run_step` twin of [`transition_run`](WriteStore::transition_run).
    ///
    /// A production stop moves a step through [`stop_run`](WriteStore::stop_run) or the
    /// [`adopt_runs`](WriteStore::adopt_runs) settlement (MOD-125 D6, D7); a bare
    /// `running -> stopped` here is a test or seeding move that leaves its run and the run's lease
    /// alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a pair outside
    /// [`StepStatus::can_move_to`].
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Writes the settle columns of [`StepOutcome`]; never `status`. Only while the step's run
    /// carries `fence`'s lease (MOD-40 plan D1).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step exists and its run's
    /// `lease_owner` is not `fence`'s.
    async fn finish_step(&self, fence: StepFence, step: StepId, outcome: StepOutcome)
    -> Result<()>;

    /// Plan D89, ANA-2 §4.9's interrupted step: a compare-and-set `running -> failed` with
    /// `gate_note = note` and `finished_at = COALESCE(finished_at, at)`, `gate_outcome` left
    /// untouched (`NULL`: a crash is not a gate answer). `Ok(false)` when the step is not
    /// `running`, with nothing written.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool>;

    /// The four `R-ORCH-2` answers, a compare-and-set on `awaiting_approval`:
    /// `Approved | Skipped -> done`, `Rejected -> failed`, `Retried -> superseded`, with
    /// `gate_outcome`, `gate_note` and `finished_at = COALESCE(finished_at, at)`. `Ok(false)` when
    /// the step is not awaiting.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// ANA-2 §4.5's bookkeeping, one transaction (plan D6): among the steps of
    /// `(run, position, attempt)` with `fanout_index >= 0`, the winner becomes
    /// `selected = true, status = done`; every other candidate becomes `selected = false` and,
    /// when its status is `pending`, `awaiting_approval`, `done` or (MOD-125 M3, L-7) `stopped`,
    /// `superseded` (a `failed` or `cancelled` loser keeps its status); the judge row
    /// (`fanout_index = -1`), when there is one, becomes `done` with `gate_note = reason` — but
    /// only from `pending`, `running` or `awaiting_approval`; a `stopped` judge becomes
    /// `superseded` with `gate_note = reason` instead (`stopped -> done` is not a move §4.3
    /// sanctions). A judge that already reached an outcome is left alone entirely, status
    /// and `gate_note` both: §4.5's judge-failure path (`docs/ANA-2.md:858-862`) parks the run at
    /// `awaiting_approval` with the failure reason in the judge's `gate_note` and has *a human*
    /// pick through this method, so settling it here would be the `failed -> done` §4.3 rejects,
    /// written over the reason the pick was made from. "Nothing is lost" is that sentence.
    ///
    /// §4.5 selects among *settled* candidates, so a candidate still `running` is not a case the
    /// slot is expected to hold; one that is gets `selected = false` and keeps `running`, exactly
    /// as a `failed` loser keeps `failed`. Nothing here refuses it — a live loser is the
    /// orchestrator's to cancel (§4.4), not this write's.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }` for
    /// `winner`; [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `winner` is
    /// not a candidate of that `(run, position, attempt)` or is not `awaiting_approval | done`.
    /// Either refusal leaves every row untouched.
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()>;

    /// §4.4's loop half: `pending | awaiting_approval | done -> superseded`, and M3's
    /// fresh-rerun fallback `stopped -> superseded` (MOD-125 D1); no other status.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) from any other status (the
    /// law's table, not a stale compare-and-set).
    async fn supersede_step(&self, step: StepId) -> Result<()>;

    /// Upserts `run_step_tree` rows on the table's `(run_step_id, repo_id)` key; an empty slice
    /// checks the step and writes nothing.
    ///
    /// Also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33): the `path` of the batch's
    /// row whose repo `is_primary`, else of its lowest `repo_id` — the order
    /// [`step_trees`](ReadStore::step_trees) answers in. An empty batch names no tree, so the
    /// column is left as it was rather than cleared. One step has many trees and one
    /// `isolation_path`, and this is where that choice is made, so the two can never disagree.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-41 plan D1, as
    /// [`set_step_usage`](WriteStore::set_step_usage) since MOD-40 plan D1).
    ///
    /// A row's `files_changed` is never written here (MOD-145 F1 S-L3): a new row has none and a
    /// replaced row keeps its own, whatever the caller's row carries; only
    /// [`record_folder_sync`](WriteStore::record_folder_sync) writes it.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a row's
    /// `run_step_id` is not `step` or names an unknown repo.
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()>;

    /// MOD-145 P15: `run_step.isolation_path = path`, the session folder of a step with no trees
    /// (a repo-less run), under `fence` as [`upsert_step_tree`](WriteStore::upsert_step_tree).
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`step_has_trees`]
    /// when the step has a `run_step_tree` row (MOD-145 F1 S-L4): its path is then
    /// `upsert_step_tree`'s.
    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()>;

    /// MOD-145 P8: `run_step_tree.files_changed = files_changed` on the step's `copy` row of
    /// `repo`, a folder (a folder's copy-back count), under `fence`. Touches `run_step.updated_at` as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s `isolation_path` write does, so the
    /// mirror's cursor moves.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`files_changed_negative`] for a negative count and [`no_folder_copy`] when the step has
    /// no `copy` row of `repo` or `repo` is not a folder (a git repo's copy, MOD-145 F1 S-L4).
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()>;

    /// `R-ORCH-11`'s two hashes, upserted on `(run_step_id, repo_id)`; same fence and refusals as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree).
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a row's
    /// `run_step_id` is not `step` or names an unknown repo.
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()>;

    /// MOD-138 M2 D5 (Q-A): `run_step.branch = branch`, the `if` decision of a done step; written
    /// once, under `fence`, as [`pass_step`](Self::pass_step) is. `updated_at` moves (Postgres'
    /// trigger; `MemStore`: its clock). The first decision wins, so every reader, offline ones
    /// included, reads the same answer and a replayed decision writes nothing.
    ///
    /// # Errors
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`branch_is_not_an_object_of_booleans`]) when `branch` is not an object whose every
    /// member is a boolean ([`branch_refusal`]), judged before any read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step's run does not carry
    /// `fence`'s lease. `Ok(false)`: the step is not `done`, or its `branch` is already set;
    /// nothing is written.
    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool>;

    /// MOD-139 D4: inserts one `run_plan` revision of `plan.run_id` at
    /// [`PlanStatus::Proposed`] with no `base_refs`, under
    /// `fence` (as [`write_step_document`](Self::write_step_document) writes under one), and answers
    /// the stored row, `created_at == updated_at`. Admission (the status move, `base_refs`, the part
    /// rows) is MOD-139 M2's one-transaction verb, not this one. MOD-140's `plan_submit` and M2's
    /// revision-1 test path write through it.
    ///
    /// # Errors
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`run_plan_refusal`]) for a negative `revision` or `base_position` or a NUL, judged before
    /// any read; [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: plan.planner_step_id }`
    /// when the run does not carry `fence`'s lease, nothing written;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) ([`planner_not_in_run`])
    /// when `planner_step_id` is unknown or a step of another run; then `Constraint` for a
    /// duplicate id (`already_exists("run_plan", id)`) or a taken `(run_id, revision)`
    /// ([`plan_revision_taken`]). Every text is the same on every backend; the last two are not
    /// ordered between themselves.
    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan>;

    /// MOD-139 M2 D9: admits one plan revision of `admission.run_id` in one transaction, under
    /// `fence` (fenced on the planner step): the plan moves to (or is inserted at)
    /// [`PlanStatus::Admitted`] with `admission.base_refs`,
    /// every part row is inserted `pending`, and the planner moves `running -> done` with
    /// `finished_at = COALESCE(finished_at, admission.at)`. Answers the admitted row: a
    /// [`PlanToAdmit::New`] answers `created_at == updated_at`; a [`PlanToAdmit::Proposed`] keeps
    /// its `created_at` and moves `updated_at`.
    ///
    /// # Errors
    /// Refusals before any write, in this order, nothing written:
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`plan_admission_refusal`]) for the shape, judged before any read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: planner_step_id }` when
    /// the run does not carry `fence`'s lease; `Constraint` ([`planner_not_in_run`]) when the
    /// planner is unknown or a step of another run; `Constraint` ([`planner_not_running`]) when the
    /// planner is not `running`; for a `Proposed` plan, `Constraint` ([`plan_not_this_planners`])
    /// when the plan is unknown, of another run or of another planner, then `Constraint`
    /// ([`plan_not_proposed`]) when it may not move to `admitted`; `Constraint`
    /// ([`planner_already_admitted`]) when a plan of this planner is already admitted;
    /// `Constraint` ([`step_slot_is_taken`]) for the first part whose slot is taken; for a `New`
    /// plan, `Constraint` for a duplicate id (`already_exists("run_plan", id)`) or a taken
    /// `(run_id, revision)` ([`plan_revision_taken`]), not ordered between themselves. Every text
    /// listed so far is the same on every backend. Last, the part rows' own keys: a taken part id
    /// or a part `agent_id` naming no agent is a `Constraint` too, but its text differs by
    /// backend — `MemStore` answers `already_exists("run_step", id)` and
    /// `references_no_row("run_step.agent_id", ..)`, Postgres the raw text of its unique (`23505`)
    /// or foreign-key (`23503`) violation.
    ///
    /// [`PlanToAdmit::New`]: crate::model::PlanToAdmit::New
    /// [`PlanToAdmit::Proposed`]: crate::model::PlanToAdmit::Proposed
    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan>;

    /// MOD-139 M2 D9, D11: moves every `proposed` and `admitted` plan of `planner_step` to
    /// [`PlanStatus::Abandoned`] (`updated_at` moves), under
    /// `fence`, and answers how many moved; a second call answers `Ok(0)`.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }` for an unknown planner;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: planner_step }` when the
    /// step's run does not carry `fence`'s lease, nothing written.
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32>;

    /// Records one `command_run` row (ANA-2 §4.2, `docs/ANA-2.md:501-506`; plan D31): this
    /// milestone's `verify_command` runs, later MOD-11's queue.
    ///
    /// Every column is the caller's, `queued_at` included, so the row is the durable input of a
    /// later `verify_failure` render (`docs/ANA-5.md:335`) rather than a second reading of a
    /// second clock. Nothing is allocated server-side, so the stored row is the argument and is
    /// handed straight back.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`,
    /// checked before the box;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`references_no_row`] for an unknown `box_id` and with [`already_exists`] for an `id` the
    /// store already holds. Both sentences are `MemStore`'s; Postgres answers the same variant in
    /// its own constraint's words.
    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun>;

    /// A step's `command_run` rows in `(queued_at, id)` order.
    ///
    /// A read on [`WriteStore`] rather than [`ReadStore`], by milestone 1's precedent for
    /// [`repos`](WriteStore::repos) and [`phases`](WriteStore::phases): `command_run` is not a
    /// mirrored table — htui-store's `MIRRORED_TABLES` does not list it — so a
    /// `ReadStore` placement would put it where the conformance suite, which is written against
    /// `WriteStore` alone, could never reach it.
    ///
    /// Total, like [`step_trees`](ReadStore::step_trees): a step with no rows and a step id
    /// nothing has both answer `Ok(vec![])`.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>>;

    /// Inserts the document at `max(version) + 1` for `(item, kind)` under the item's row lock
    /// (plan D6), so two writers cannot allocate the same version.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a duplicate id or an
    /// unknown `produced_by_step_id` / `created_by`.
    async fn write_document(&self, new: NewDocument) -> Result<Document>;

    /// Inserts an owner document at `max(version) + 1` for `(project, kind)` among the project's
    /// owner documents, under the project's row lock (MOD-147 D2), so two writers cannot allocate
    /// one version. An item document of the same kind does not move the count, nor this one the
    /// item's.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "project" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a duplicate id (any
    /// document) or an unknown `created_by`.
    async fn write_owner_document(&self, new: NewOwnerDocument) -> Result<OwnerDocument>;

    /// §4.8's promotion, one transaction over the step and its run: the step
    /// `failed | awaiting_approval -> awaiting_approval` with `promoted_at = at`; its run
    /// `running -> awaiting_approval` (already `awaiting_approval` is fine). The item is not
    /// written (MOD-144: it reads `needs you` from the run).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the step's status is
    /// any other, or its run is terminal.
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()>;

    /// MOD-37 M5 (R-48): `run_step.opening = opening`, replacing any earlier value: how the step's
    /// promoted chat opened. Unfenced, as [`promote_step`](Self::promote_step) is, because a promoted
    /// step's run is parked and holds no lease. `updated_at` moves (the store's), so the mirror
    /// picks the column up.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()>;

    /// MOD-37 R-5, ANA-2 §4.2's "done + skipped" cell: the step `running -> done` with
    /// `gate_outcome = 'skipped'`, `gate_note = note` when `note` is `Some` (kept otherwise) and
    /// the first `finished_at` (`COALESCE(finished_at, at)`). One statement, under `fence`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`, then
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step's run does not carry
    /// `fence`'s lease. `Ok(false)`: the step is not `running`, and nothing is written.
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// MOD-37 R-5, ANA-2 §4.2's park, one transaction and [`promote_step`](Self::promote_step)'s
    /// shape: the step and its run `running -> awaiting_approval`. The item is not written
    /// (MOD-144: it reads `needs you` from the run, or stays `blocked`). No instant moves:
    /// `running -> awaiting_approval` stamps nothing, and `updated_at` is the store's.
    ///
    /// Decided before the first write, in this order: the step exists, its run carries `fence`'s
    /// lease, the step is `running` ([`ParkOutcome::StepMoved`]), the run is `running`
    /// ([`ParkOutcome::RunMoved`]). A refusal writes nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced).
    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome>;

    /// `status = failed, failure = failure, finished_at = COALESCE(finished_at, at)` from any
    /// non-terminal status (the law allows `queued | running | awaiting_approval -> failed`).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the run is already
    /// terminal.
    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()>;

    /// Ends a graph run (ANA-2 §4.3 verdict 3; milestone 2 plan D7). The item is not written
    /// (MOD-144: its state derives from the run, ANA-35 §7.1).
    ///
    /// MOD-133 D4: `to = done` also writes, in the same transaction, one `pending`
    /// [`Integration`] per entry of the run's `graph_snapshot.integrate` whose repo has at least
    /// one `run_step_commit` with an `after_hash` in this run, carrying the snapshot's mode, remote
    /// and target and the run's project (`ON CONFLICT DO NOTHING`). `failed` and `cancelled`
    /// write none, nor does a repo the run did not change.
    ///
    /// `to` must be terminal (`done`, `failed`, `cancelled`). The run moves `<current> -> to`
    /// under [`legal_move`], `finished_at = COALESCE(finished_at, at)`, and `failure` is written
    /// when `to = failed`.
    ///
    /// [`transition_run`](WriteStore::transition_run) and [`fail_run`](WriteStore::fail_run) are
    /// unchanged and remain the run-only writers the chat path uses.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`finish_run_needs_a_terminal_status`] when `to` is not terminal, with
    /// [`failure_disagrees_with_status`] when `failure.is_some() != (to == Failed)`, and with
    /// [`illegal_move`]'s sentence when the run is already terminal.
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()>;

    /// MOD-133 D6: the `integration` records of `run`, ordered by `repo_id` bytes; empty for a run
    /// that wrote none (every `local` run) and for an unknown run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>>;

    /// MOD-133 D6: leases and returns every `pending` record whose run's `executing_box_id` is
    /// `box_id` (and whose `run_id` is `run`, when given) and whose lease is free, expired **by the
    /// store's clock**, or already `owner`'s: `lease_box_id = box_id`, `lease_owner = owner`,
    /// `lease_expires_at` = the store's clock plus `ttl` (the [`claim_run`](Self::claim_run)
    /// rule). Ordered by `(run_id, repo_id)` bytes; empty when nothing is takeable, an unknown box
    /// or run included. A record under another owner's live lease is left alone, so two sweeps of
    /// one box never land one record twice. MOD-133 M3 D5: a `pull_request` record with a
    /// `landed_hash` (its run branch pushed, [`LandOutcome::Pushed`]) is never taken, whatever its
    /// lease: it waits for MOD-134 to open the pull request.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` outside
    /// [`lease_ttl_micros`]'s range, before anything is read.
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>>;

    /// MOD-133 D6: settles one record that is `pending` under `owner`'s lease:
    /// [`LandOutcome::Landed`] → `landed` with `landed_hash`, [`LandOutcome::Refused`] →
    /// `refused` with `refusal`, [`LandOutcome::Pushed`] (MOD-133 M3 D5) → still `pending`, with
    /// `landed_hash`; the lease is cleared and `updated_at` moves. `Ok(false)`, writing nothing,
    /// when the row is not this owner's `pending` row (a lost lease, an already-settled record, an
    /// unknown pair), or for [`LandOutcome::Pushed`] on a record whose mode is not
    /// `pull_request`: never an error, so a sweep that lost the race moves on.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool>;

    /// MOD-133 M2 E5: Unblock's retry. Every `refused` record of `run` goes back to `pending`
    /// with `refusal` and the lease (`lease_box_id`, `lease_owner`, `lease_expires_at`) cleared
    /// and `updated_at` moved, so the executing box's next land pass (or sweep) takes it again.
    /// Answers how many moved: `0` when nothing of `run` is refused (a stale press, an unknown
    /// run) is never an error. Records in any other state are left alone, a pushed `pull_request`
    /// record (`pending` with a `landed_hash`, MOD-133 M3 D5) included.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn retry_landing(&self, run: RunId) -> Result<usize>;

    // ---- MOD-132 M2 (P5): a driven run's `run_collect` rows ------------------------------------

    /// MOD-132 M2 P5: the `prepare` stage's write. Inserts `row` as a `prepared` row of its run and
    /// repo, under `fence`; `Ok(false)`, writing nothing, when the pair already has a row (`ON
    /// CONFLICT DO NOTHING`), so a resumed prepare never seeds a repo twice.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`NewRunCollect::refusal`]'s sentence, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `prepare` stage row (the nil step when it has none);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown repo.
    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool>;

    /// MOD-132 M2 P5: the `run_collect` rows of `run`, ordered by `repo_id` bytes; empty for an
    /// unknown run and for a run that is not driven.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>>;

    /// MOD-132 M2 P8: the run reached its `collect` stage. Every `prepared` row of `run` becomes
    /// `waiting`, under `fence`; answers how many moved. Rows in any other state are left alone,
    /// so a re-park after a stop moves nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `collect` stage row (the nil step when it has none).
    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize>;

    /// MOD-132 M2 P5, P10: a person's collect request, one compare-and-set, unfenced (a parked run
    /// holds no lease). Only while `run` is `awaiting_approval`: every row of it in `waiting`,
    /// `needs_consent` or `refused` becomes `requested`, with its repo's consent out of `consents`
    /// (the first one naming the repo) or `NULL`, `requested_by = user`, and `requested_at` and
    /// `updated_at` at `at`. The refusal is cleared (`chk_run_collect_refusal` holds it to
    /// `refused`); a `needs_consent` row's tip, local tip, rewrite and paths stay until the collect
    /// settles. A consent naming a repo with no moving row is ignored. Rows in any other state are
    /// left alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`; the
    /// backend's own failures, an unknown `user` among them.
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect>;

    /// MOD-132 M2 P10: the runs `box_id` owes a collect: `executing_box_id = box_id`, status
    /// `awaiting_approval`, and at least one `requested` row, in `(queued_at, id)` order. The
    /// request is the row's state, so a box that was offline collects when it comes back. R1 F2:
    /// also a run with at least one row and every row home (`collected` or `nothing`), a collect
    /// that died before its unpark, whose collect then ends the run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-132 M2 P9: one repo's collect answered. A `requested` row of `run` and `repo` moves to
    /// `outcome`'s state, under `fence`: every outcome fact (`tip`, `rewritten_from`, `local_tip`,
    /// `config_paths`, `refusal`) is overwritten with `outcome`'s, `consent` is cleared, and
    /// `updated_at` is `at`. `Ok(false)`, writing nothing, when the row is not `requested` or does
    /// not exist.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`CollectSettle::refusal`]'s sentence, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `collect` stage row (the nil step when it has none).
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// `R-TUI-9`'s three effects, one transaction (plan D6): the summary document at its next
    /// version, the commits upserted, and the item set to `closed` with `resolution` and
    /// `closed_at`. Close-out is the **only** way into `closed` and the only writer of
    /// `closed_at` (MOD-38 PRD D1, MOD-144); its law is [`Resolution::closes_from`]`(status,
    /// finished)`, not [`legal_move`]: `finished` is the item's latest non-cancelled graph run
    /// being `done` (ANA-35 §7.1, PD18). Refused while any run of the item is `queued | running |
    /// awaiting_approval | stopped`. Guard order: NotFound, live run, summary kind, summary item,
    /// `closes_from`, landed work (MOD-135 S4, [`close_out_landed_refusal`]), the MOD-150 link
    /// rule, commit steps.
    ///
    /// It is [`close_out_accepted`](WriteStore::close_out_accepted) with no re-confirmations
    /// ([`CloseOutAccept::new`](crate::model::CloseOutAccept::new)).
    ///
    /// # Errors
    /// Its own refusals, plus - because it performs their work - every refusal of
    /// [`record_commits`](WriteStore::record_commits) and
    /// [`write_document`](WriteStore::write_document). In full:
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`, or
    /// `{ entity: "run_step" }` for a commit row naming a step that does not exist;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a run of the item is
    /// `queued | running | awaiting_approval | stopped`, when `summary.kind != "summary"`, when
    /// `summary.item_id != item`, when `!resolution.closes_from(status, finished)`
    /// ([`resolution_not_closable`], naming the item's [`ItemState`]), when `done` or `concluded`
    /// would close over a record of the latest graph run that is not landed
    /// ([`close_out_needs_landed_work`]), when a commit row names an
    /// unknown repo, or when the summary
    /// duplicates a document id or names an unknown `created_by` / `produced_by_step_id`. Any
    /// refusal writes nothing: every one of these is decided before the first write.
    ///
    /// MOD-150 M2 (R-ENT-9): `names` is the item a `duplicate` close-out duplicates or the item
    /// a `superseded` one is superseded by, and the close-out records that link as a person's
    /// (`proposed_by_step_id` NULL): `item -duplicates-> named` or `named -supersedes-> item`.
    /// A live row keeps its proposer; a tombstone revives with none. Without a name, `duplicate`
    /// needs a live `duplicates` link from the item and `superseded` a live `supersedes` link to
    /// it. This link rule runs after `closes_from` and before the commit steps, in the order:
    /// a name on another resolution ([`close_out_names_no_link`]), the item itself
    /// ([`self_link`]), an unknown named item (`NotFound { entity: "item" }`), one outside the
    /// reach of the item's project ([`link_outside_reach`]), then a second live canonical
    /// ([`second_canonical`]) or a missing link ([`close_out_needs_a_link`]). `supersedes` is
    /// multi-valued: a live one from another item refuses nothing.
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document>;

    /// MOD-135 M1 S8: the close-out a person accepted on the checklist
    /// ([`close_out_checklist`](ReadStore::close_out_checklist)): [`close_out`](Self::close_out)
    /// with `accept.resolution` and `accept.names`, plus every citation in `accept.reconfirm`
    /// re-stamped at the version the person saw, in the same transaction.
    ///
    /// Guard order, every guard before any write: `NotFound` item; live run; summary kind;
    /// summary item; `closes_from`; landed work (S4, [`close_out_needs_landed_work`]); the MOD-150
    /// link rule; then each accepted citation in the order given: no live citation
    /// (`NotFound { entity: "item_requirement" }`, [`citation_key`]), then an `addresses` or
    /// `reserves` citation of a withdrawn requirement ([`withdrawn_requirement_cited`]), then a
    /// requirement whose current version is not the one seen
    /// ([`reconfirm_saw_another_version`]); then the commit steps. Writes, in order: the
    /// document, the commits, the link, the re-stamps, and the item set `closed`; then it settles
    /// what is pending on the item (MOD-136 M2 S5, D6): the status requests (MOD-154 D4) and the
    /// citation proposals of a coordinator's turn
    /// ([`DraftStore::propose_citation`](crate::store::DraftStore::propose_citation)), each
    /// decided by the closer: a re-confirm `accepted` when it is one of `accept.reconfirm`, at the
    /// version it read, an amend when its requirement draft is `accepted`, the rest `rejected`; the
    /// still-pending requirement draft of a rejected amend is rejected with it.
    ///
    /// # Errors
    /// Every error of [`close_out`](Self::close_out), plus the three citation refusals above.
    /// Any refusal writes nothing.
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document>;

    /// Inserts an `item_note`; the refusal notes of ANA-2 invariant 7.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on an unknown item,
    /// author, box or step (foreign keys) or a duplicate id.
    async fn add_note(&self, note: NewNote) -> Result<Note>;

    // ---- ANA-11 §5.1: requirements and citations (MOD-38) ------------------------------------

    /// Compare-and-set write of the spec header (plan D9): `expected_version: None` inserts
    /// version 1 when the project has no header, `Some(v)` updates the header at `v` to `v + 1`.
    /// A token that does not match the stored row (including `None` when a row exists) is
    /// `Ok(Stale(row as it is))`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "requirement_spec" }` for `Some(_)` with no header;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown project or
    /// owner.
    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>>;

    /// Inserts one `requirement_area`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a code outside
    /// `^[A-Z][A-Z0-9]{1,15}$` ([`invalid_area_code`]), a code the project already has, a
    /// duplicate id or an unknown project.
    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea>;

    /// Mints a requirement and its revision 1 (`reason = "created"`) atomically (MOD-149 D5).
    ///
    /// Without `refines_id` the row is top-level: it takes the area's next `number`, and its key
    /// is `W-{area}-{n}` in a workspace's scope row, `R-{area}-{n}` in any other project
    /// ([`Requirement::top_level_key`](crate::model::Requirement::top_level_key)). With
    /// `refines_id` naming a requirement of the same project, the row is nested: it takes its
    /// parent's next `child_number` and no `number`, and its key is
    /// `{parent_key}.{child_number}` ([`Requirement::child_key`](crate::model::Requirement::child_key)).
    /// Naming a workspace requirement the project's workspace holds, it refines it across owners
    /// and is top-level in its own project.
    ///
    /// Every refusal is decided before a number is taken, in MOD-149 D4's order (the area, then
    /// the parent: found, in reach, in its own area when nested, not withdrawn), and a refused
    /// mint consumes no number.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "requirement_area" }` for an unknown area and `{ entity: "requirement" }` for
    /// an unknown parent;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a parent out of reach
    /// ([`requirement_refines_outside_reach`]), a nested child in another area
    /// ([`requirement_child_area`]), a withdrawn parent ([`requirement_withdrawn`]), a duplicate
    /// id or a `created_by` / `box_id` that names no row.
    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement>;

    /// MOD-118 M3 D1: mints `batch` in order in one transaction, each element exactly as
    /// [`mint_requirement`](WriteStore::mint_requirement) would (its key, its counter, revision
    /// 1), and answers the rows in batch order. An element may refine an earlier element of the
    /// batch by its client-minted id, or any existing requirement.
    ///
    /// Each element's refusals are `mint_requirement`'s, checked in batch order and in MOD-149
    /// D4's order inside an element. The first refusal aborts the batch: no row, no revision, no
    /// counter moved.
    ///
    /// # Errors
    /// `mint_requirement`'s, for the first element refused;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`requirement_batch_empty`]) for an empty batch.
    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>>;

    /// Compare-and-set amend, one transaction (PRD D3): the row at `version + 1`, its revision
    /// with `amended_by_item_id = amended_by`, and `amended_by`'s `amends` citation upserted at the
    /// new version (a tombstone revived). Checked in the order NotFound, divergence, Constraint.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "requirement" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a withdrawn
    /// requirement ([`requirement_withdrawn`]) or an `amended_by` / author / box that names no
    /// row.
    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate>;

    /// [`amend_requirement`](WriteStore::amend_requirement) for `state = withdrawn`: revision
    /// `reason = "withdrawn"`, and `withdrawn_by`'s `withdraws` citation at the new version.
    ///
    /// # Errors
    /// As [`amend_requirement`](WriteStore::amend_requirement), an already-withdrawn requirement
    /// included.
    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate>;

    /// Upserts a live citation stamped at the requirement's current version, reviving a tombstone
    /// and overwriting `proposed_by_step_id` (plan D10).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"item"` then
    /// `"requirement"`; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// `addresses`/`reserves` of a withdrawn requirement ([`withdrawn_requirement_cited`]) or an
    /// unknown step.
    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement>;

    /// Tombstones a live citation (`deleted_at = now`).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "item_requirement", id: citation_key(..) }` ([`citation_key`]) when no live row
    /// matches.
    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()>;

    /// Re-stamps a live citation at the requirement's current version, clearing `suspect`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "item_requirement", id: citation_key(..) }` ([`citation_key`]) when no live row
    /// matches; then [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// `addresses`/`reserves` of a withdrawn requirement ([`withdrawn_requirement_cited`]), as
    /// [`cite`](Self::cite) refuses it (plan D10).
    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement>;

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14)

    /// D1, D5, B-9: parks one stage-3 request. In one transaction: the step and its run's lease
    /// (`NotFound { entity: "run_step" }`; `Constraint` when the step is not `open.run_id`'s;
    /// `Fenced { step }` when `run.lease_owner` is not `open.owner`), then every `pending` or
    /// `answered` row of the same step from **another session** moves to `stale` (D5), then the
    /// insert. Answers `open.id`. `created_at` is the store's clock (I-4).
    ///
    /// # Errors
    /// The three above; `Constraint` for a repeated id or a repeated `(session, request_id)`.
    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId>;

    /// One row by id; `None` for an id no row has.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>>;

    /// D4: compare-and-set `answered → applied`, only while `run.lease_owner = owner` (B-9: owner
    /// only, as a step fence). `Some(choice)` = applied now; `None` = not `answered`, not
    /// `owner`'s row, or the run's lease is not `owner`'s. `resolved_at` is the store's clock.
    ///
    /// # Errors
    /// `NotFound { entity: "step_permission" }` for an unknown id, told apart by one re-read.
    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>>;

    /// D5, I-7: every `pending` or `answered` row of `session` moves to `to` (`Cancelled` or
    /// `Stale`), `resolved_at` the store's clock. Answers how many moved.
    ///
    /// # Errors
    /// `Constraint` for any other `to`, before anything is written.
    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64>;

    /// D12: one `pending` cancel per run. Writes `(id, run, 'cancel', user, box_id)` unless a
    /// pending cancel exists. Otherwise never reads the run's status: the caller decides (B-20).
    /// And, in the same transaction, refuses every `pending` follow-up of the run with
    /// [`FOLLOW_UP_RUN_CANCELLED`](crate::model::FOLLOW_UP_RUN_CANCELLED) (MOD-70 D5, B-14; on
    /// `AlreadyPending` too).
    ///
    /// MOD-125 M2 R1 (review M-1): the run row is read under a share lock that
    /// [`stop_run`](WriteStore::stop_run)'s own lock waits on (and the reverse), so a cancel and a
    /// stop of one run serialise: either the row is written first and the stop answers `false`,
    /// or the stop commits first and the cancel is written on the `stopped` run. MOD-125 M3 D6:
    /// a `stopped` run takes the cancel, which [`pending_commands`](WriteStore::pending_commands)
    /// lists for the box it executes on, and which
    /// [`cancel_stopped_run`](WriteStore::cancel_stopped_run) applies.
    ///
    /// # Errors
    /// `NotFound { entity: "run" }`; `Constraint` for an unknown user or box (B-7), in that order.
    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest>;

    /// D13, B-4: the `pending` commands this process applies, **cancels only** (MOD-70 D5, I-9),
    /// `(issued_at, id)` order: runs whose
    /// `lease_owner = owner`; runs executing on `box_id` whose lease is free or expired by the
    /// store's clock and whose status is `running` or `awaiting_approval`; runs executing on
    /// `box_id` that are `stopped` (MOD-125 M3 D6: no lease, so the box applies them) or
    /// `waiting` (MOD-143 T3, the same reason, applied by
    /// [`cancel_waiting_run`](WriteStore::cancel_waiting_run)); and runs executing on `box_id`
    /// that are already terminal (the caller refuses those with their status).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>>;

    /// MOD-125 M2 D1: the stops this process applies: every `running` run whose
    /// `lease_owner = owner` (live or lapsed, as [`pending_commands`](Self::pending_commands)'
    /// owner arm) and whose `workspace_id` has a `workspace_stop` row, with that row's mode, in
    /// `(queued_at, id)` order. A run without a workspace, a parked, queued or stopped run, and
    /// another owner's run are never listed: another owner's lapsed lease is the sweep's
    /// (`adopt_runs` settles it, M1 D6), and its live one is that process's poll. The owner's own
    /// lapsed lease is listed, as in `pending_commands`: `settle_stop`'s `take_lease` and the
    /// sweep converge on that run. No row is written: the request is the `workspace_stop` row
    /// itself.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>>;

    /// D12, D13: compare-and-set `pending → to` (`Applied` or `Refused`), with `resolution`,
    /// `resolved_at` the store's clock. `Ok(false)` = not pending any more (I-3). Always clears
    /// `text` (MOD-70 D5).
    ///
    /// # Errors
    /// `Constraint` for `to = Pending`, before anything is read; `NotFound { entity:
    /// "run_command" }` for an unknown id.
    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool>;

    /// D14: the item's `pending` requests whose owner holds the run's lease live by the store's
    /// clock, its non-terminal runs with a `pending` cancel, and (MOD-70 D5, B-13) `follow_ups`,
    /// the newest follow-up of each step of its non-terminal runs, without text. A read on
    /// `WriteStore` by the `command_runs` precedent: none of the tables is mirrored (OQ-4).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn relay_view(&self, item: ItemId) -> Result<RelayView>;

    /// D3: compare-and-set `pending → answered`, only while `option_id` is one of the row's
    /// options and the row's `owner` holds the run's lease live by the store's clock. Never
    /// touches `run`, the lease or `session_event` (I-1). A loser is `Refused` with the actual
    /// state, decided by one re-read in this order: status (not `pending`), then `NotOffered`,
    /// then `ExecutorGone`.
    ///
    /// # Errors
    /// `NotFound { entity: "step_permission" }`; `Constraint` for an unknown user or box.
    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome>;

    // -- MOD-70: follow-ups for engine steps (plan D1-D5, D9)

    /// D3: one pending follow-up per step, admitted only while the step's window is open, under a
    /// `FOR SHARE OF w` on that window row (`READ COMMITTED`; I-3). On a miss one re-read decides,
    /// in this order: `NotFound { entity: "run_step" }`; the actor (`Constraint`, MOD-42 A-1);
    /// `ChatRun`; `Judge` (`fanout_index < 0`); `NotRunning`; `Cancelling`; `AlreadyQueued`;
    /// `ExecutorGone` (the run's lease is not live under the window's owner, B-4); `NotStarted`
    /// (no window); `SessionEnded` (window closed). Never touches `run`, the lease or
    /// `session_event` (I-1). `issued_at` is the store's clock (I-4).
    ///
    /// # Errors
    /// The two above; `Constraint` for a repeated id; `Constraint` after three re-reads that each
    /// found every guard passing (the pending row it collided with resolved in between).
    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest>;

    /// D4, B-6: opens (or re-opens for a new session) the step's window under `owner`, then
    /// refuses with [`FOLLOW_UP_SESSION_ENDED`](crate::model::FOLLOW_UP_SESSION_ENDED) every
    /// follow-up still pending on the step (an older window's). `Ok(false)` = `run.lease_owner`
    /// is not `owner` (B-3, owner only); nothing written.
    ///
    /// # Errors
    /// `NotFound { entity: "run_step" }`; `Constraint` when the step is not `run`'s.
    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool>;

    /// D4: the step's pending follow-up while its window is `session`'s and open; else `None`
    /// (also for an unknown step). A read: never fenced.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>>;

    /// D4, B-3, B-19: compare-and-set `pending → applied | refused` while `run.lease_owner =
    /// owner`; always `text = NULL`, `resolved_at` the store's clock. A miss is told apart by one
    /// re-read.
    ///
    /// # Errors
    /// `NotFound { entity: "run_command" }`; `Constraint` for a `cancel` row.
    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome>;

    /// D4, D6 step 8, B-5: closes the step's window if it is `session`'s, then — only while it
    /// is — refuses the step's pending follow-ups with `reason`. Two statements in one `READ
    /// COMMITTED` transaction on Postgres (never one CTE). Idempotent. Answers how many rows it
    /// refused.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64>;

    /// D9, B-3, F-22: while `owner` is the run's lease owner, closes every open window of `run`
    /// and refuses every pending follow-up of `run` with `reason`; otherwise `Ok(0)`, nothing
    /// written. Idempotent (the sweep reaches it twice).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64>;

    // -- MOD-11: agent writes (plan D13, B-4..B-6) ------------------------------------------

    /// D13: [`write_document`](Self::write_document) for a step's own item under its fence. One
    /// transaction; the step's and its run's rows `FOR SHARE` first, then the item `FOR UPDATE`
    /// (step → run → item, the `park_step` order). Several calls write several versions ("newest
    /// wins").
    ///
    /// # Errors
    /// `Constraint(document_needs_a_step())` when `produced_by_step_id` is `None`, then
    /// `Constraint(step_document_refusal(..))` for a NUL (both before any read);
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced)
    /// `{ step }`; `Constraint(step_writes_own_item(..))` when the run's `item_id` is not
    /// `new.item_id`; then `write_document`'s own errors.
    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document>;

    /// D13: [`add_note`](Self::add_note) with `via_step_id` required, on the step's own item,
    /// under its fence. Same order of refusals as
    /// [`write_step_document`](Self::write_step_document) (`note_needs_a_step()` first).
    ///
    /// # Errors
    /// `Constraint(note_needs_a_step())`; `Constraint(step_note_refusal(..))` for a NUL in the
    /// body; `NotFound { entity: "run_step" }`; `Fenced { step }`;
    /// `Constraint(step_writes_own_item(..))`; then `add_note`'s own errors.
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note>;

    /// D13, B-6: upserts a live `item_link` proposed by `link.step`; revives a tombstone with the
    /// new proposer, keeps a live row's proposer. `updated_at` is the trigger's (Pg) / the clock's
    /// (Mem). MOD-150 D3: on Postgres a `parent` proposal takes one database-wide advisory lock
    /// before its walks.
    ///
    /// # Errors
    /// `Constraint(self_link(..))` when `from == to` (before any read); `NotFound { run_step }`;
    /// `Fenced`; `Constraint(step_writes_own_item(..))` when `from` is not the run's item;
    /// `NotFound { entity: "item" }` for `to`; `Constraint(link_outside_reach(..))` when `to` is
    /// outside the run's reach (MOD-147 D3): not in the run's project, in no workspace holding it
    /// (its scope row) and in none of those workspaces' member projects. Then (MOD-150 D4), for
    /// `parent`: `Constraint(second_parent(..))` when `from` has a live parent other than `to`,
    /// `Constraint(parent_cycle(..))` when `from` is among `to`'s ancestors, and
    /// `Constraint(parent_too_deep(..))` when the chain would pass [`MAX_PARENT_DEPTH`]; for
    /// `duplicates`: `Constraint(second_canonical(..))` when `from` has a live canonical other
    /// than `to`. A live row with the same `to` is an upsert, never a second one; reviving a
    /// tombstone runs every check, as an insert does.
    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink>;

    /// D13, B-5: tombstones the live link `(from, to, kind)` when its `proposed_by_step_id` is a
    /// step of `link.step`'s run. Answers the tombstoned row.
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`; then
    /// `NotFound { entity: "item_link", id: link_key(..) }` when no live row matches, else
    /// `Constraint(link_not_proposed_by_run(..))`.
    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink>;

    /// MOD-150 M3 D4: upserts a live `item_artifact_link` from `link.from` to the document
    /// `link.to` names, pinned at the named version or, without one, the latest at write (D3,
    /// resolved in the write's transaction). A live row keeps its proposer and only moves
    /// `updated_at`; a tombstone revives with this step as proposer, after every check below.
    /// On Postgres the write takes a per-item advisory lock before the pin check (D6).
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`;
    /// `Constraint(document_outside_reach(..))` when the owner (an item key first, then a project
    /// slug) names nothing or its project is outside the step's reach (MOD-147 D3): one answer
    /// for both, so a refusal never tells what exists outside the reach;
    /// `NotFound { entity: "document", id: document_ref_label(..) }` when the owner, in reach, has
    /// no document of the kind or no such version; `Constraint(document_already_pinned(..))` when
    /// a live link of the same kind pins another version of the same owner's kind.
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink>;

    /// MOD-150 M3 D4: tombstones the live link of `link.kind` from `link.from` to any version of
    /// the owner's kind (a named version must be the pinned one) when a step of `link.step`'s run
    /// proposed it. Answers the tombstoned row and its document.
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`;
    /// `Constraint(document_outside_reach(..))` when the owner names nothing (no reach check, as
    /// in [`withdraw_link`](Self::withdraw_link)); `NotFound { entity: "item_artifact_link", id:
    /// document_ref_label(..) }` when no live link of the kind reaches a version of the owner's
    /// kind, or the named version is not the pinned one (a version or kind that does not exist
    /// included: neither is resolved); `Constraint(link_not_proposed_by_run(..))` for another
    /// run's link.
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink>;

    /// B-4: the item of `project` whose `key` is `key`; `None` when there is none, a key holding
    /// a NUL included (answered before any read: no key holds one, and Postgres would fail the
    /// parameter, `22021`). MOD-147 D2: a qualified `slug:KEY` (split at the last `:`) is looked
    /// up by slug and `project` is ignored; an unknown slug is `None`. A read on `WriteStore` by
    /// the `command_runs` precedent: `WorkerStore`'s reads come from here.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>>;

    /// MOD-78 D1: whether `run` carries `fence`'s lease now: `run.lease_owner IS NOT DISTINCT FROM`
    /// [`StepFence::owner`], the predicate every fenced write uses ([`StepFence`]), read with no row
    /// lock (no `FOR SHARE`), so the answer may be stale by the time the caller acts on it. Owner
    /// only, never the expiry (MOD-78 D2): an expired lease nobody has taken still holds, as it still
    /// writes. `command_run` reads it before it queues, while queued at most once per heartbeat, at
    /// admission, and on every heartbeat (MOD-78 D3), because the queue's own writes take no
    /// fence. A read on `WriteStore` by the `command_runs` precedent: `run.lease_owner` is not a
    /// [`Run`] field, so no `ReadStore` read answers it.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }` for an
    /// unknown run; the backend's own failures.
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool>;

    // -- MOD-11 M4: the command queue (plan D14, OQ-3, B-16) ------------------------------------

    /// D14: inserts a `queued` row. The row's own fields are the caller's (F-S), `queued_at`
    /// included: admission order is `(queued_at, id)`. Its heartbeat is stamped now (R-3), so a
    /// waiter that dies before its first claim is reaped like one that dies later.
    ///
    /// # Errors
    /// `Constraint(command_not_queued())` when `new.status != Queued` or any of `started_at`,
    /// `finished_at`, `exit_code`, `output` is set (before any read); then
    /// [`record_command_run`](Self::record_command_run)'s errors.
    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun>;

    /// D14: admits `id` when it is the oldest `queued` row of its `(box, class)` and fewer than
    /// `limit` rows of that pair are `running`, after reaping that pair's stale rows (heartbeat
    /// older than [`COMMAND_STALE_AFTER`]): `running` ones `failed` (OQ-3), `queued` ones whose
    /// waiter stopped asking `cancelled` (R-3: a dead waiter would otherwise stand first in line
    /// for ever); either way `finished_at` now, `output` += [`reaped_note`]. Asking beats the
    /// `queued` row first, so a waiter that asks at least once per [`COMMAND_STALE_AFTER`] is
    /// never reaped; a `queued` row with no heartbeat (none `enqueue_command` wrote) never is.
    /// `Ok(None)`: not admitted now (wait and ask again). `limit` 0 reads as 1.
    /// An admitted row is `running` under `claimant`, `started_at` now, heartbeat now.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }`;
    /// `Constraint(command_not_claimable(status))` when the row is no longer `queued`
    /// (cancelled, reaped, or another claimant's).
    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>>;

    /// D14: `heartbeat_at = now` while `id` is `running` under `claimant`. `Ok(false)`: it is not
    /// (reaped, cancelled, finished, or never was) — the executor kills its child.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool>;

    /// D14: `running → status` (`done | failed | cancelled`) with `exit_code`, `output` (already
    /// scrubbed and capped) and `finished_at` now, while `claimant` holds it. `Ok(false)`: it
    /// does not, and nothing moved.
    ///
    /// # Errors
    /// `Constraint(command_finish_status(status))` for `queued | running` (before any read).
    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool>;

    /// D14: `queued | running → cancelled`, `finished_at` now; a running row's claimant then
    /// beats `false` and kills its child. `Ok(false)`: already terminal.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }`.
    async fn cancel_command(&self, id: CommandRunId) -> Result<bool>;

    /// MOD-152 D1, D5: the log of one `command_run` row, upserted by `command_run_id` (the second
    /// write replaces the first). Unfenced like the queue's own writes: the row is the fence. The
    /// text arrives scrubbed and capped by the caller (D2, D3); the store only refuses more than
    /// [`COMMAND_LOG_STORE_MAX`](crate::model::COMMAND_LOG_STORE_MAX) bytes.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }` for
    /// an unknown row; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a text
    /// over the maximum (before any write).
    async fn put_command_log(&self, log: CommandLog) -> Result<()>;

    /// MOD-152 D5: a `command_run` row of `run` (a row of any of the run's steps) with its log, if
    /// one was written. `id: None` is the run's latest row by `(queued_at, id)`. `Ok(None)`: `id`
    /// names no row of that run (an unknown row, or another run's), or `id` is `None` and the run
    /// has no command row. A read on `WriteStore` by the `command_runs` precedent.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>>;

    /// MOD-69 plan D4: every `pending` permission request of a scope project's **item** runs whose
    /// owner holds the run's lease live by the store's clock — [`relay_view`](Self::relay_view)'s
    /// predicate over a scope instead of one item — each with the item's key and project, the
    /// run's `queued_at` and the step's slot and phase (blueprint A-2). A chat run's request is
    /// never listed: it is answered in its Chat tab and has no item to reveal. In
    /// [`WaitingPermission::sort_canonical`](crate::model::WaitingPermission::sort_canonical)
    /// order. Empty for an empty scope.
    ///
    /// MOD-136 S7, S8: a **coordinator turn's** request is listed too, with no item: its subject is
    /// [`WaitingSubject::Coordinator`](crate::model::WaitingSubject::Coordinator) and its project
    /// the run's `project_id` (the scope row for a workspace's turn). It is listed while the turn's
    /// run is `running` and holds no lease (the TUI host) or a lease live under the request's
    /// owner (the executor host). The scope names the projects asked: a workspace coordinator's
    /// rows sit on its scope row, so the CLI widens its scope to the scope row only for a
    /// whole-workspace target (`state_cmd::answer_online`) and the TUI always (`serve_waiting`).
    ///
    /// A read on `WriteStore` by `relay_view`'s precedent: `step_permission` is not mirrored
    /// (MOD-42 OQ-4), so offline there is nothing to answer from.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>>;

    // ---- MOD-163 M1: project memory entries (plan D3-D6) ------------------------------------

    /// Inserts a live (`active`) entry at version 1 in `project` with `confirmed_at` = now, and
    /// its revision 1 (`reason = "created"`, `author_id = new.created_by`, `box_id = new.box_id`),
    /// in one statement. The text arrives as [`MemorySubject`](crate::model::MemorySubject) and
    /// [`MemoryBody`](crate::model::MemoryBody), already trimmed, scrubbed and capped (`R-ID-7`). Checked in the order NotFound, Constraint.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "project" }` for an
    /// unknown project; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// duplicate id, a subject that folds to a live entry's of the same project
    /// ([`memory_subject_taken`], naming that entry; plan D4), or a `created_by` / `box_id` that
    /// names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`] and [`memory_subject_taken`] have
    /// backend-independent text.
    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry>;

    /// Compare-and-set amend, one transaction (plan D3, D6): the patched columns, `version + 1`,
    /// `confirmed_at` = now and a revision with `reason = "amended"`. The state is kept: a
    /// suspect entry stays suspect with its suspicion, and the freshness re-confirm that clears
    /// it is [`reconfirm_memory_entry`](WriteStore::reconfirm_memory_entry). The text changed,
    /// so the usage baseline is set to the counters (MOD-166 D5); the requirement stamps stay.
    /// Only a person amends, so a `run` entry is marked `person_touched` (MOD-166 D3); a
    /// `person` entry is the person's whatever the mark says and keeps it as it was. A patch that
    /// sets nothing only moves `confirmed_at`, the baseline and the version. Checked in the order
    /// NotFound, divergence, Constraint.
    /// A token that does not match answers `Diverged` with the revision at `expected_version` and
    /// writes nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "memory_entry" }`,
    /// or `{ entity: "memory_entry_revision", id: "<id>@<expected_version>" }` for a token newer
    /// than the head; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// `retired` or `superseded` entry ([`memory_entry_closed`]), a new subject that folds to
    /// another live entry's ([`memory_subject_taken`]), or an author / box that names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate>;

    /// `active | suspect → retired`, compare-and-set like
    /// [`amend_memory_entry`](WriteStore::amend_memory_entry): `version + 1`, a revision with
    /// `reason = "retired"`, and `confirmed_at` left as it was (plan D3). A retired subject is free
    /// again (plan D4).
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry), an already-retired or superseded
    /// entry included ([`memory_entry_closed`]).
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// Plan D4's "replace" and MOD-164's automatic supersede, in one transaction (plan D6). `old`
    /// (`active | suspect`, compare-and-set on `expected_version`) moves to `superseded` with
    /// `superseded_by = new.id`, `version + 1` and a revision with `reason = "superseded"`, written by
    /// `new.created_by` / `new.box_id`; its `confirmed_at` is left. Then `new` is created in
    /// `old`'s project as [`create_memory_entry`](WriteStore::create_memory_entry) creates one.
    /// The new subject may equal or differ from the old one. Checked in the order NotFound (old),
    /// divergence, Constraint. A divergence or a refusal writes nothing, the new entry included.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "memory_entry" }`
    /// for an unknown `old` (or `{ entity: "memory_entry_revision" }` as above);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an `old` that is
    /// already `retired` or `superseded` ([`memory_entry_closed`]), a duplicate `new.id`, a new
    /// subject that folds to a **third** live entry's ([`memory_subject_taken`]), or a
    /// `created_by` / `box_id` that names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede>;

    // ---- MOD-164: a run's capture (and MOD-166 M2 revalidate) step writes memory (plan D4) ---

    /// A capture or revalidate step's memory write, one transaction (MOD-164 D4, MOD-166 M2 D5).
    /// Decided in this order:
    ///
    /// 1. `step` exists and its run carries `fence`'s lease (`NotFound { entity: "run_step" }`,
    ///    then `Fenced { step }`: `write_step_document`'s order);
    /// 2. the step is a `stage` row keyed `capture` or `revalidate` (MOD-166 M2 D5), else
    ///    `Constraint(`[`MEMORY_NEEDS_A_CAPTURE_STEP`]`)`;
    /// 3. `new.evidence` cites at least one step, and every cited step is a step of `step`'s run,
    ///    else `Constraint(`[`MEMORY_EVIDENCE_OUTSIDE_THE_RUN`]`)`;
    ///
    ///    a. (MOD-166 D4) with `new.pin` set ([`memory_pin_is_well_formed`]): a non-blank commit,
    ///    stored trimmed, and 1 to [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX)
    ///    distinct paths, each one
    ///    [`normalise_pin_path`](crate::model::normalise_pin_path) leaves as it is, else
    ///    `Constraint(`[`MEMORY_PIN_REFUSED`]`)`; then a repo of the run's project, else
    ///    `Constraint(`[`MEMORY_PIN_OUTSIDE_THE_PROJECT`]`)`. The pin's box is the run's
    ///    `lease_box_id`, taken from the rows;
    ///
    ///    b. (MOD-166 D4) `new.requirements` keeps the keys the run's item cites live
    ///    (`item_requirement.deleted_at IS NULL`), each stamped at the requirement's current
    ///    version, in the order `new` names them, the first of a repeated key, at most
    ///    [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX). An uncited key, and a key two
    ///    cited requirements share, is dropped silently. Then (MOD-166 M2 A2) `new.carry_stamps`,
    ///    each requirement that still exists at its current key and version, cited or not, joins
    ///    them ([`run_memory_carried_stamps`]);
    /// 4. [`MEMORY_RUN_WRITE_CAP`](crate::model::MEMORY_RUN_WRITE_CAP) entries already name
    ///    `step` (every state): [`RunMemoryWrite::CapReached`], nothing written;
    /// 5. the live entry of the run's project whose subject folds to `new.subject`'s:
    ///    none - the entry is created ([`RunMemoryWrite::Created`]); a person's - nothing is
    ///    written ([`RunMemoryWrite::PersonHolds`]); a run's - it is superseded as
    ///    [`supersede_memory_entry`](WriteStore::supersede_memory_entry) supersedes one
    ///    ([`RunMemoryWrite::Superseded`]). A person's is a `person` entry, or a `run` entry a
    ///    person amended, re-confirmed or trusted (`person_touched`, MOD-166 D3;
    ///    [`run_memory_held_by_a_person`]). An amend (MOD-166 M2 D3, D5) is compare-and-set:
    ///    with [`new.supersedes`](NewRunMemory::supersedes) `Some((id, version))`, after the
    ///    person's rule, a holder that is not `id` at `version`, or no live holder at all (it was
    ///    retired or superseded in the window), is
    ///    `Constraint(`[`MEMORY_SUPERSEDE_MOVED`]`)` and nothing is written, never `Created`.
    ///    The holder is read under the write's lock (Postgres: `FOR UPDATE`).
    ///
    /// Two writes on one step are serialized: Postgres locks the step row `FOR NO KEY UPDATE`
    /// before step 1, so the cap's count in step 4 is never read by two writers at once; the
    /// in-memory store holds its one lock throughout.
    ///
    /// The new entry is `source = run`, stamped from the rows, never from `new`: `run_id`,
    /// `step_id`, `item_id`, `agent_id` and `model` from the step and its run, `created_by` (and
    /// the revisions' author) the run's `started_by`, the revisions' `box_id` its
    /// `lease_box_id`. `commit` and `evidence` are `new`'s. Revision 1 is `created`; the old
    /// entry's is `superseded`.
    ///
    /// # Errors
    /// The refusals of steps 1 to 3 above, step 5's [`MEMORY_SUPERSEDE_MOVED`], then
    /// `Constraint(`[`already_exists`]`)` for a duplicate `new.id`, and the backend's own
    /// failures.
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite>;

    // ---- MOD-166 M1: memory freshness (blueprint D4) ----------------------------------------

    /// The current `version` of each of `ids` that names a requirement; an unknown id is absent
    /// (MOD-166 D4). The freshness sweep compares an entry's stamps with it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>>;

    /// The freshness sweep doubts an entry (MOD-166 D4): `active → suspect`, compare-and-set as
    /// [`amend_memory_entry`](WriteStore::amend_memory_entry), with `suspect_reason = reason`
    /// and `suspect_since = at`, `version + 1` and a revision `suspect_<reason>` with no author
    /// on `box_id`. `at` is kept to the microsecond, as Postgres keeps it, in both stores. The
    /// text and `confirmed_at` stay. Checked in the order NotFound, divergence, closed, not
    /// active, trusted (a `usage` flag only), box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry),
    /// `Constraint(`[`MEMORY_ENTRY_NOT_ACTIVE`]`)` for a live entry that is already `suspect`,
    /// and `Constraint(`[`MEMORY_ENTRY_TRUSTED`]`)` for a [`SuspectReason::Usage`] flag on a
    /// trusted entry (trust exempts an entry from demotion).
    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate>;

    /// The freshness sweep retires a run's entry left suspect for `period` (MOD-166 D4, D5):
    /// `suspect → retired`, compare-and-set, `version + 1` and a revision `auto_retired` with no
    /// author on `box_id`. `confirmed_at` and the suspicion stay, for audit. Only a `suspect`,
    /// `run`-written entry that is neither trusted nor person-touched, and whose
    /// `suspect_since + period <= at`, retires, `at` judged to the microsecond. Checked in the
    /// order NotFound, divergence, closed, not retirable, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry), and
    /// `Constraint(`[`MEMORY_NOT_AUTO_RETIRABLE`]`)` for any entry the rule above keeps.
    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate>;

    /// A person re-confirms an entry (MOD-166 D4, amendment A1): compare-and-set,
    /// `active | suspect → active` with the suspicion cleared, every requirement stamp re-stamped
    /// at the requirement's current key and version (a stamp whose requirement is gone is
    /// dropped), the usage baseline set to the current counters, `confirmed_at` = now,
    /// `person_touched` set, `version + 1` and a revision `reconfirmed`. `reconfirm.pin_commit`
    /// `Some` moves the pin's commit, trimmed, and sets its box to `reconfirm.box_id`. Checked in
    /// the order blank commit (before anything is read), NotFound, divergence, closed, no pin,
    /// author, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry),
    /// `Constraint(`[`MEMORY_PIN_REFUSED`]`)` for a blank `reconfirm.pin_commit`, and
    /// `Constraint(`[`MEMORY_ENTRY_HAS_NO_PIN`]`)` for a commit to move a pin the entry does not
    /// have.
    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate>;

    /// A re-validation turn's answer for one entry (MOD-166 M2 D4), one transaction, written by
    /// the model: no author, the revision on the run's lease box. A blank `pin_commit` is
    /// refused ([`MEMORY_PIN_REFUSED`]) before anything is read. Then, in this order:
    ///
    /// 1. `step` exists and its run carries `fence`'s lease (`NotFound { entity: "run_step" }`,
    ///    then `Fenced { step }`);
    /// 2. the step is a `stage` row keyed `revalidate`, else
    ///    `Constraint(`[`MEMORY_NEEDS_A_REVALIDATE_STEP`]`)`;
    /// 3. the entry exists and is the run's project's (`NotFound { entity: "memory_entry" }`),
    ///    the compare-and-set on `expected_version` (`Diverged`), and a live head
    ///    ([`memory_entry_closed`]);
    /// 4. the answer's own rule:
    ///    [`Reconfirm`](MemoryRevalidation::Reconfirm) takes an `active` or `suspect` head, as
    ///    [`reconfirm_memory_entry`](WriteStore::reconfirm_memory_entry) does: `active`, the
    ///    suspicion and note cleared, the stamps re-stamped, the baseline set to the counters,
    ///    `confirmed_at` = now, the pin's commit (trimmed, a blank one is
    ///    [`MEMORY_PIN_REFUSED`], one for an unpinned entry [`MEMORY_ENTRY_HAS_NO_PIN`]) and box
    ///    moved when `pin_commit` is `Some`, a revision `revalidated`; `person_touched` and
    ///    `trusted` stay as they were.
    ///    [`Retire`](MemoryRevalidation::Retire) takes a `suspect` head
    ///    ([`MEMORY_ENTRY_NOT_SUSPECT`]) that [`memory_model_retirable`] ([`MEMORY_NOT_MODEL_RETIRABLE`]):
    ///    `retired`, the suspicion kept, a revision `revalidation_retired`.
    ///    [`Decline`](MemoryRevalidation::Decline) takes a `suspect` head
    ///    ([`MEMORY_ENTRY_NOT_SUSPECT`]) and keeps it `suspect`, sets the note, `version + 1`
    ///    and a revision `revalidation_declined`.
    ///
    /// Every other revise of an entry clears its `suspect_note`.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate>;

    /// A person marks an entry trusted or not (MOD-166 D4): compare-and-set, `trusted` set,
    /// `person_touched` set, `version + 1` and a revision `trusted` or `untrusted`, always, even
    /// when the mark does not change. The state, the text and `confirmed_at` stay. Checked in the
    /// order NotFound, divergence, closed, author, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry).
    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// A person sets their entry's pin and requirement stamps (MOD-166 M3 D3): compare-and-set.
    /// The stamps are **replaced** (an empty `facts.requirement_keys` clears them); the pin moves
    /// as `facts.pin` says ([`MemoryPinChange`](crate::model::MemoryPinChange)): `Keep` leaves its
    /// repo, commit, paths and box exactly as stored and checks nothing about it, `Clear` clears
    /// it, `Set` replaces it, its commit stored trimmed and its box `box_id`. The keys are
    /// trimmed, blank ones and repeats dropped, in order; each is stamped at the current id, key and
    /// version of the requirement of the entry's project that has it (a withdrawn one included,
    /// as a run's stamp of one is). `version + 1` and a revision `facts_set` by `author_id` on
    /// `box_id`. The state, the suspicion, the text, `confirmed_at`, the usage baseline and the
    /// marks stay; `suspect_note` clears (M2's rule).
    ///
    /// Checked in this order: NotFound, divergence, closed ([`memory_entry_closed`]), an entry
    /// that is not a person's (`Constraint(`[`MEMORY_FACTS_PERSON_ONLY`]`)`), a set pin's shape
    /// ([`memory_pin_is_well_formed`], else `Constraint(`[`MEMORY_PIN_REFUSED`]`)`), a set pin's
    /// repo a repo of the entry's project (else
    /// `Constraint(`[`MEMORY_PIN_OUTSIDE_THE_PROJECT`]`)`), more than
    /// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct keys
    /// (`Constraint(`[`memory_stamps_too_many`]`())`), the first key no requirement of the
    /// entry's project has (`Constraint(`[`memory_stamp_unknown`]`(key))`; a key is unique in a
    /// project, so one names at most one requirement, and another project's key, a workspace's
    /// `W-` key included, is unknown here), author, box. A refusal writes nothing.
    ///
    /// # Errors
    /// The refusals above, as [`amend_memory_entry`](WriteStore::amend_memory_entry) answers
    /// NotFound, author and box.
    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: crate::model::MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// The newest runs whose prompts showed entry `id` (MOD-166 M3 D2), for the Settings detail
    /// view. Of the newest [`MEMORY_SHOWINGS_SCAN_RUNS`](crate::model::MEMORY_SHOWINGS_SCAN_RUNS)
    /// runs of the entry's project by `(queued_at DESC, id DESC)`, those with at least one step
    /// whose `trim_record.memory.shown` is an array holding an element whose `id` is `id`'s text:
    /// one row per run, newest first, at most
    /// [`MEMORY_SHOWINGS_MAX`](crate::model::MEMORY_SHOWINGS_MAX). A run older than the scanned
    /// ones is never looked at, so the answer is a recent window, not a history. An unknown entry
    /// answers `vec![]`.
    ///
    /// A read on `WriteStore` by [`open_permissions`](Self::open_permissions)' precedent: a run
    /// step's `trim_record` is read live, and memory is not mirrored.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn memory_showings(&self, id: MemoryEntryId) -> Result<Vec<crate::model::MemoryShowing>>;

    // ---- MOD-130 M1: execution targets (P4, P6, P9, blueprint B2, B10) -------------------------

    /// Creates a target, unbound (MOD-130 M1, P4), with both stamps equal. Decided in this order,
    /// before anything is written:
    ///
    /// 1. a `local` kind is [`target_built_in`] (D2);
    /// 2. [`target_name_refusal`](crate::model::target_name_refusal);
    /// 3. [`locator_refusal`](crate::model::locator_refusal);
    /// 4. a stored `id`, the local target's included, is [`already_exists`] (blueprint B2);
    /// 5. a stored name is [`target_name_taken`].
    ///
    /// # Errors
    /// The refusals above as [`StoreError::Constraint`](crate::store::StoreError::Constraint),
    /// and the backend's own failures.
    async fn create_target(&self, new: crate::model::NewTarget) -> Result<crate::model::Target>;

    /// Renames a target or replaces its locator under compare-and-set on `updated_at` (MOD-130
    /// M1, P6). A retired target can be edited. When `locator` changes from the stored one,
    /// `probed_at`, `probed_by` (MOD-131 M1), `probe_error` and `image_digest` are cleared so the
    /// target is probed again against the new locator (MOD-44 R1 C-M1); a rename or unchanged
    /// locator keeps them. Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. the name and locator refusals of [`create_target`](Self::create_target);
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`;
    /// 5. a name another target holds is [`target_name_taken`].
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn edit_target(
        &self,
        id: crate::model::TargetId,
        expected: DateTime<Utc>,
        edit: crate::model::TargetEdit,
    ) -> Result<CasOutcome<crate::model::Target>>;

    /// Registers a container box under a machine and binds it to a `docker` or `ssh_docker`
    /// target (MOD-130 M1, P4, P5, blueprint B10). The child is inserted with the parent's user,
    /// `new.hostname`, no `os_family`, empty `os_version`, `arch` and `htui_version`, no tags and
    /// `edit_version` 0, unless it exists; the target's `box_id` is set unless it already is the
    /// child. A repeat answers the same pair and writes nothing. Decided in this order:
    ///
    /// 0. a blank hostname is [`box_hostname_is_blank`], a NUL in it [`has_nul`]`("box.hostname")`;
    /// 1. an unknown target is `NotFound { entity: "target" }`;
    /// 2. a retired target is [`target_retired`];
    /// 3. a kind other than `docker` is [`target_takes_no_container`]: an `ssh_docker` target's
    ///    container is bound with its remote machine, by
    ///    [`bind_remote_container`](Self::bind_remote_container), never under a machine here;
    /// 4. an unknown parent is [`references_no_row`]`("box.parent_box_id", parent, "box")`;
    /// 5. a container parent is [`child_box_needs_a_machine`];
    /// 6. a stored `id` that is not a container of `parent` is [`box_not_a_child_of`];
    /// 7. a child another target is bound to is [`box_bound_to_other_target`];
    /// 8. a target bound to another box is [`target_bound_elsewhere`].
    ///
    /// Postgres runs it in one transaction that locks the target row `FOR UPDATE` before step 2
    /// and the child row before step 7.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn attach_child_box(
        &self,
        new: crate::model::NewChildBox,
    ) -> Result<crate::model::AttachedBox>;

    /// Registers a remote machine as a box of its own and binds it to an `ssh` target (MOD-131
    /// M1, P9), in one transaction, `attach_child_box`'s twin. The box is inserted as a
    /// `machine` with no parent, the owner's user, `new.hostname` and `new.os_family`, empty
    /// `os_version`, `arch` and `htui_version`, no tags and `edit_version` 0, and the target's
    /// `box_id` is set. A repeat on the target's own box answers the same pair and writes
    /// nothing. Decided in this order:
    ///
    /// 1. a blank hostname is [`box_hostname_is_blank`], a NUL in it [`has_nul`]`("box.hostname")`;
    /// 2. an unknown target is `NotFound { entity: "target" }`; a retired one is
    ///    [`target_retired`];
    /// 3. a kind other than `ssh` is [`target_takes_no_machine`];
    /// 4. an unknown owner is [`references_no_row`]`("owner", owner, "box")`; a known one's
    ///    `user_id` is the remote box's;
    /// 5. a target already bound to `new.id` is answered as it is; one bound to another box is
    ///    [`target_bound_elsewhere`];
    /// 6. a stored `new.id` is [`box_not_a_remote`]: no box is reused, so neither a registered
    ///    machine (this box included) nor a container is ever bound.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 2.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn bind_remote_box(
        &self,
        new: crate::model::NewRemoteBox,
    ) -> Result<crate::model::AttachedBox>;

    /// Registers a remote machine and the container an `ssh_docker` target runs in there, and
    /// binds the target to the container (MOD-131 M3, P37), in one transaction,
    /// [`bind_remote_box`](Self::bind_remote_box)'s twin. The machine is inserted as
    /// `bind_remote_box` inserts one (no parent, the owner's user, `new.hostname`,
    /// `new.os_family`), with `new.arch` (F3: the target's probe writes the container's arch,
    /// never the machine's); the container as [`attach_child_box`](Self::attach_child_box) inserts
    /// one (parent `new.machine`, the same user, `new.container_hostname`, no `os_family`); the
    /// target's `box_id` is set to the container. The answer is the container and the target. A
    /// repeat on the target's own container answers the same pair and writes nothing. Decided in
    /// this order:
    ///
    /// 1. a blank `hostname` or `container_hostname` is [`box_hostname_is_blank`], a NUL in
    ///    either [`has_nul`]`("box.hostname")`, a NUL in `arch` [`has_nul`]`("box.arch")`;
    /// 2. an unknown target is `NotFound { entity: "target" }`; a retired one is
    ///    [`target_retired`];
    /// 3. a kind other than `ssh_docker` is [`target_takes_no_remote_container`];
    /// 4. an unknown owner is [`references_no_row`]`("owner", owner, "box")`; a known one's
    ///    `user_id` is both boxes';
    /// 5. a target already bound to `new.container` is answered as it is; one bound to another
    ///    box is [`target_bound_elsewhere`];
    /// 6. a stored `new.machine`, then a stored `new.container`, is [`box_not_a_remote`]: no
    ///    box is reused (M1 P9); one new id for both is [`box_not_a_remote`]`(new.container)`.
    ///
    /// The machine is remote while the target is bound to its container: out of
    /// [`box_choices`](Self::box_choices), refused by [`box_target`](Self::box_target). Postgres
    /// locks the target row `FOR UPDATE` before step 2.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn bind_remote_container(
        &self,
        new: crate::model::NewRemoteContainer,
    ) -> Result<crate::model::AttachedBox>;

    /// Writes one probe of a target's bound box (MOD-44 M1, P12), in one transaction, and
    /// answers the target as written. Decided in this order, writing nothing on a refusal:
    ///
    /// 1. an unknown target is `NotFound { entity: "target" }`;
    /// 2. the `local` kind is [`target_takes_no_probe`](crate::model::target_takes_no_probe);
    /// 3. a retired target is [`target_retired`];
    /// 4. no bound box is [`target_not_bound`](crate::model::target_not_bound);
    /// 5. a `Probed` whose `child.box_id` is not the bound box is
    ///    [`probe_of_another_box`](crate::model::probe_of_another_box);
    /// 6. a `Probed` of a `docker` or `ssh_docker` target with no digest is
    ///    [`image_digest_required`](crate::model::image_digest_required), and of an `ssh` one
    ///    with a digest [`target_takes_no_digest`](crate::model::target_takes_no_digest)
    ///    (MOD-131 M1, P9; `enrolled` takes either);
    /// 7. a digest that is not `sha256:` and 64 lowercase hex is
    ///    [`image_digest_refused`](crate::model::image_digest_refused);
    /// 8. a NUL in `arch` is [`has_nul`]`("box.arch")`;
    /// 9. a blank `Failed` error is
    ///    [`probe_error_is_blank`](crate::model::probe_error_is_blank), one with a NUL
    ///    [`has_nul`]`("target.probe_error")`;
    /// 10. [`record_box_probe`](Self::record_box_probe)'s own `Constraint`s;
    /// 11. a `by` naming no box is
    ///     [`references_no_row`]`("target.probed_by_box_id", by, "box")`.
    ///
    /// `Probed` writes the bound box as [`record_box_probe`](Self::record_box_probe) does (its
    /// `box_tool` set replaced, never merged) plus `os_family` and `arch`, and on the target
    /// `probed_at = at`, `probe_error = NULL` and `image_digest`. `Failed` writes
    /// `probed_at = at` and `probe_error`, and keeps the digest. Both write
    /// `probed_by_box_id = by` (MOD-131 M1, P9). Either way `updated_at` moves, which stales an
    /// open target editor. Postgres locks the target row `FOR UPDATE` first.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn record_target_probe(
        &self,
        probe: &crate::model::TargetProbe,
    ) -> Result<crate::model::Target>;

    // ---- MOD-130 M1 T4: the levels, the Settings default, retire and delete (D3, D5, D11, D14)

    /// Sets or clears a project's target under compare-and-set on `updated_at` (MOD-130 M1, P6).
    /// On a workspace's scope row this is the workspace level (D5). `revision` of no graph moves.
    /// Decided in this order, before anything is written:
    ///
    /// 1. an unknown project is `NotFound { entity: "project" }`;
    /// 2. a `Some(t)` naming no row is
    ///    [`references_no_row`]`("project.target_id", t, "target")` (blueprint B3);
    /// 3. a retired `t` is [`target_retired`];
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`.
    ///
    /// The built-in local target is a valid `Some`. Postgres reads the target `FOR SHARE` in the
    /// write's transaction before step 2 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<crate::model::TargetId>,
    ) -> Result<CasOutcome<Project>>;

    /// Sets or clears a workflow's target under compare-and-set on `updated_at` (MOD-130 M1, P6),
    /// bumping `revision` by one (D11). The order of
    /// [`set_project_target`](Self::set_project_target), with `NotFound { entity: "step_graph" }`
    /// and the column `step_graph.target_id`. A miss bumps nothing.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<crate::model::TargetId>,
    ) -> Result<CasOutcome<StepGraph>>;

    /// The Settings default target (MOD-130 M1, D3, blueprint B11): the `app_setting` row
    /// [`DEFAULT_TARGET_KEY`](crate::model::DEFAULT_TARGET_KEY), parsed. `None` when there is no
    /// row, which means the local target.
    ///
    /// # Errors
    /// [`StoreError::Backend`](crate::store::StoreError::Backend) naming the key when the stored
    /// value is not a JSON string holding a target id, and the backend's own failures.
    async fn default_target(&self) -> Result<Option<crate::model::DefaultTarget>>;

    /// Sets, replaces or clears the Settings default target, a compare-and-set on the row's
    /// `updated_at` (MOD-130 M1, D3, P6), with
    /// [`set_box_probe_spec`](Self::set_box_probe_spec)'s token rules: `expected: None` means "I
    /// expect no row", a miss is `Stale` with the row as it is now (`Stale(None)` when it is
    /// gone), and `target: None` deletes the row (`Applied(None)`). Decided in this order:
    ///
    /// 0. `target: None` with `expected: None` is [`DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN`], before
    ///    any read;
    /// 1. a `Some(t)` naming no row is
    ///    [`references_no_row`]`("app_setting.default_target", t, "target")`;
    /// 2. a retired `t` is [`target_retired`];
    /// 3. the token compare.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_default_target(
        &self,
        target: Option<crate::model::TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<crate::model::DefaultTarget>>>;

    /// Retires a target under compare-and-set on `updated_at` (MOD-130 M1, D14): `retired_at` is
    /// set, the row and its history stay, and pickers hide it. A retired target answers
    /// `Applied` unchanged. Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. a target a level or the Settings default names is [`target_in_use`], listing them;
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 3 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn retire_target(
        &self,
        id: crate::model::TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<crate::model::Target>>;

    /// Deletes a target that nothing names (MOD-130 M1, D14). Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. a target a level or the Settings default names is [`target_in_use`];
    /// 4. a target a run references is [`target_has_runs`];
    /// 5. an `ssh` target bound to its remote box, or an `ssh_docker` target bound to its
    ///    container, is [`target_has_remote_box`] (MOD-131 M1, M3 P37): the machine is remote
    ///    only while the target names it (or its container), so deleting the row would hand the
    ///    machine back to `box_choices` and `box_target`. An unbound `ssh` or `ssh_docker` target
    ///    deletes as before; a `docker` target's container box stays out of both by its kind,
    ///    and its machine is this box's own.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 3 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn delete_target(&self, id: crate::model::TargetId) -> Result<()>;

    // ---- MOD-43 M1: send a run to another box (P2, P4) ------------------------------------------

    /// The `local` target bound to machine `box_id`, created on first ask (MOD-43 M1, P2): a
    /// worktree on that box, driven by that box's own executor (D1). Decided in this order:
    ///
    /// 1. a box that does not exist or is not this user's is `NotFound { entity: "box" }`;
    /// 2. a container is [`box_target_refused`]; a remote box, the machine an `ssh` target is
    ///    bound to or whose container an `ssh_docker` target is bound to, is
    ///    [`box_target_is_remote`] naming that target, the first by name bytes (MOD-131 M1, P9;
    ///    M3, P37);
    /// 3. a stored `local` row bound to the box is answered as it is: a later ask, even after the
    ///    hostname changed, never rewrites its name.
    ///
    /// Else the row is created with both stamps equal, named the box's hostname cut to 64
    /// characters, or, when another target holds that name, the hostname cut to 53 followed by
    /// ` (<the first 8 hex of the box id>)`. Postgres reads the box `FOR NO KEY UPDATE`, then
    /// inserts `ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING` and reads the row back, in
    /// one transaction, so two first asks race to one row. The row is `local`, so
    /// [`edit_target`](Self::edit_target), [`retire_target`](Self::retire_target) and
    /// [`delete_target`](Self::delete_target) refuse it as [`target_built_in`].
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn box_target(&self, box_id: BoxId) -> Result<crate::model::Target>;

    /// The machines a run of `item` can be sent to (MOD-43 M1, P4): this user's machine boxes,
    /// containers and remote boxes (an `ssh` target's machine, or the machine an `ssh_docker`
    /// target's container runs on, where no htui claims work; MOD-131 M1, P9; M3, P37) left
    /// out, by hostname bytes then id, each with its
    /// [`Executor::of`](crate::model::Executor::of), `last_seen_at` and the item's
    /// `required_tags` it has neither probed nor declared (`missing_tags`' rule). `at` is the
    /// database clock (`MemStore`'s own), so an age never reads this box's clock.
    ///
    /// # Errors
    /// `NotFound { entity: "item" }` for an unknown item, and the backend's own failures.
    async fn box_choices(&self, item: ItemId) -> Result<crate::model::BoxChoices>;

    /// The liveness evidence of `item`'s `queued` and `running` runs (MOD-43 M3, P4), one read:
    /// each run in `(queued_at, id)` order with its lease (held, expiry) and the box it waits for
    /// or runs on (`COALESCE(executing_box_id, target_box_id)`: hostname,
    /// [`Executor::of`](crate::model::Executor::of) its settings, `executor_seen_at`); a
    /// `running` run's `running` steps in `(position, attempt, fanout_index)` order, each with
    /// `started_at`, the newest stored stamp among its 64 highest `seq`s, the snapshot's phase
    /// deadline ([`deadline_of`](crate::model::deadline_of): anything but a whole number in
    /// `u32` is `None`, never an error) and whether it was promoted; and the two
    /// [`LivenessWindows`](crate::model::LivenessWindows) from their `app_setting` rows. `at` is
    /// the database clock read after the rows (`MemStore`'s own), so no stamp the read shows is
    /// later and no age reads this box's clock.
    ///
    /// A display read: an unknown item answers `runs: []`, never `NotFound`.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn liveness(&self, item: ItemId) -> Result<crate::model::LivenessRead>;
}
