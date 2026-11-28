//! The scripted orchestrator: its builders, scripts, recorders and driving calls.

use super::*;

impl FakeOrchestrator {
    /// The demo fixture, full driver capabilities, and a happy-path default script.
    ///
    /// The box is `ids::BOX` because `demo_data()` sets `this_box: Some(ids::BOX)`
    /// (`crates/htui-core/src/fixtures.rs:375`) and the user is `MemStore::this_user()`, which the
    /// one seeded `app_user` makes unambiguous.
    ///
    /// # Panics
    /// When the demo fixture seeds no `app_user`, which it always does.
    #[must_use]
    pub fn demo() -> Self {
        let clock = TestClock::new();
        let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
        let targets = Arc::new(FakeTargets::for_server(store.server_id()));
        Self::new_demo_parts(clock, store, targets)
    }

    /// MOD-44 R1 C-H1: a second server (`server_id`) with its own fresh store and clock sharing
    /// this box id and the underlying run host via [`FakeTargets::share_host`].
    ///
    /// # Panics
    /// When the demo fixture seeds no `app_user`, which it always does.
    #[must_use]
    pub fn other_server(&self) -> Self {
        let clock = TestClock::new();
        let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
        let targets = Arc::new(self.targets.share_host(store.server_id()));
        let mut other = Self::new_demo_parts(clock, store, targets);
        other.box_id = self.box_id;
        other.default_script = self.default_script.clone();
        other.caps = self.caps;
        other.relays = Relays::new(Arc::clone(&self.relays.policies));
        other
    }

    pub(super) fn new_demo_parts(
        clock: TestClock,
        store: MemStore,
        targets: Arc<FakeTargets>,
    ) -> Self {
        let user = store
            .this_user()
            .expect("the demo fixture seeds exactly one `app_user`");
        Self {
            store,
            isolator: FakeIsolator::new(),
            verifier: FakeVerifier::new(),
            clock,
            dead_walks: DeadWalks::new(),
            scripts: Mutex::new(BTreeMap::new()),
            candidates: Mutex::new(BTreeMap::new()),
            after_done_advance: Mutex::new(None),
            stalls: Mutex::new(BTreeMap::new()),
            resume_refusals: Mutex::new(BTreeMap::new()),
            banners: Mutex::new(BTreeMap::new()),
            refused_prompts: Mutex::new(BTreeSet::new()),
            missing_templates: Mutex::new(BTreeSet::new()),
            tails: Mutex::new(Tails::Walk),
            default_script: ScriptedStep::done_with_output("scripted output"),
            caps: FakeDriver::full_caps(),
            box_id: ids::BOX,
            user,
            owner: Uuid::now_v7(),
            relays: Relays::new(Arc::new(Mutex::new(BTreeMap::new()))),
            tools: None,
            specs: Mutex::new(BTreeMap::new()),
            tool_bodies: Mutex::new(BTreeMap::new()),
            steal_before_tool_writes: AtomicBool::new(false),
            tool_writes: Arc::new(Mutex::new(Vec::new())),
            secret_source: Mutex::new(None),
            sessions: Arc::new(Sessions::default()),
            targets,
            driven: Mutex::new(None),
            profile_reads: Arc::new(AtomicUsize::new(0)),
            components: None,
        }
    }

    /// A second orchestrator over the **same** store, as a process started after this one died
    /// (plan D118).
    ///
    /// The `MemStore` clone shares its rows (`Arc<RwLock<State>>`). The isolator and the verifier
    /// are fresh, because neither survives a process. The clock starts [`RESTART_GAP`] past this
    /// one's, the scripts, candidates, default script and capabilities are cloned, the box and user
    /// are the same, and the `owner` is **new** — which is what makes the lease this process wrote
    /// someone else's. The dead-walk set is new and empty too (plan D140). An
    /// `advance_after_done` is not carried, and neither is a
    /// [`stall_after_done`](Self::stall_after_done): the crash was the first process's.
    ///
    /// The store is a new handle on the same rows that reads the new clock, so this process judges
    /// every lease by its own clock, as a process with its own database session would (MOD-40
    /// blueprint B23).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn restarted(&self) -> Self {
        let scripts = self
            .scripts
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone();
        let candidates = self
            .candidates
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone();
        let clock = TestClock::at(self.clock.now() + RESTART_GAP);
        Self {
            store: self.store.clone().with_clock(Arc::new(clock.clone())),
            isolator: FakeIsolator::new(),
            verifier: FakeVerifier::new(),
            clock,
            dead_walks: DeadWalks::new(),
            scripts: Mutex::new(scripts),
            candidates: Mutex::new(candidates),
            after_done_advance: Mutex::new(None),
            stalls: Mutex::new(BTreeMap::new()),
            resume_refusals: Mutex::new(BTreeMap::new()),
            banners: Mutex::new(BTreeMap::new()),
            refused_prompts: Mutex::new(
                self.refused_prompts
                    .lock()
                    .expect("no panic holds the fake orchestrator's lock")
                    .clone(),
            ),
            missing_templates: Mutex::new(
                self.missing_templates
                    .lock()
                    .expect("no panic holds the fake orchestrator's lock")
                    .clone(),
            ),
            tails: Mutex::new(Tails::Walk),
            default_script: self.default_script.clone(),
            caps: self.caps,
            box_id: self.box_id,
            user: self.user,
            owner: Uuid::now_v7(),
            relays: Relays::new(Arc::clone(&self.relays.policies)),
            tools: None,
            specs: Mutex::new(BTreeMap::new()),
            tool_bodies: Mutex::new(BTreeMap::new()),
            steal_before_tool_writes: AtomicBool::new(false),
            tool_writes: Arc::new(Mutex::new(Vec::new())),
            secret_source: Mutex::new(self.secret_source()),
            sessions: Arc::new(Sessions::default()),
            targets: Arc::clone(&self.targets),
            driven: Mutex::new(self.driven_pair()),
            profile_reads: Arc::new(AtomicUsize::new(0)),
            components: self.components.clone(),
        }
    }

    /// MOD-138 M3 T3 (F14): the most sessions this orchestrator's engines had live at once.
    #[must_use]
    pub fn live_sessions_high_water(&self) -> usize {
        self.sessions.high_water.load(Ordering::SeqCst)
    }

    /// MOD-138 M3 T3 (F14): from now on each session yields once before its first event, so the
    /// walk's admitted node futures interleave rather than each running to completion in turn.
    pub fn interleave_sessions(&self) {
        self.sessions.interleave.store(true, Ordering::SeqCst);
    }

    /// MOD-138 M3 T3 (F14): every session of the listed `(phase, attempt)`s started from now on
    /// waits before its first event until the returned hold is released, or the session is
    /// cancelled.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn hold_sessions(&self, keys: &[(&str, i32)]) -> SessionHold {
        let state = Arc::new(HoldState {
            keys: keys
                .iter()
                .map(|(phase, attempt)| ((*phase).to_owned(), *attempt))
                .collect(),
            live: watch::channel(0).0,
            released: watch::channel(false).0,
            cancels: watch::channel(0).0,
            hold_cancels: AtomicBool::new(false),
        });
        self.sessions
            .holds
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .push(Arc::clone(&state));
        SessionHold(state)
    }

    /// The hold `key`'s session waits on, if a case asked for one.
    pub(super) fn hold_for(&self, key: &SessionKey<'_>) -> Option<Arc<HoldState>> {
        self.sessions
            .holds
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .iter()
            .find(|hold| {
                hold.keys
                    .iter()
                    .any(|(phase, attempt)| phase == key.phase && *attempt == key.attempt)
            })
            .cloned()
    }

    /// MOD-10 D15: every engine built over this harness from now on resolves a provider
    /// project's secrets through `source` (one fresh `RunSecrets` per `*_fake` call, D14).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn set_secret_source(&self, source: Arc<dyn SecretSource>) {
        *self
            .secret_source
            .lock()
            .expect("no panic holds the fake orchestrator's lock") = Some(source);
    }

    /// The secret source `*_fake` hands each walk's `RunSecrets`, or `None`.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn secret_source(&self) -> Option<Arc<dyn SecretSource>> {
        self.secret_source
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone()
    }

    /// MOD-11 D4, B-9: every engine built over this harness opens a lease on `tools` per session.
    #[must_use]
    pub fn with_tool_host(mut self, tools: Arc<FakeToolHost>) -> Self {
        self.tools = Some(tools);
        self
    }

    /// The tool host `fake_parts` lends the engine, or `None` (today's specs exactly).
    #[must_use]
    pub fn tool_host(&self) -> Option<Arc<dyn ToolHost>> {
        self.tools
            .as_ref()
            .map(|tools| Arc::clone(tools) as Arc<dyn ToolHost>)
    }

    /// MOD-132 M2 P3: the target operations `fake_parts` lends the engine: [`targets`](Self::targets)
    /// once [`driven`](Self::driven) seeded a target, else `None`, the production value, under
    /// which a driven run is refused at prepare.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn target_ops(&self) -> Option<&dyn TargetOps> {
        self.driven_pair().map(|_| &*self.targets as &dyn TargetOps)
    }

    /// MOD-117 M3 D9: every engine built over this harness brings a run's components up through
    /// `components`; a [`restarted`](Self::restarted) process keeps them unless it is given others.
    #[must_use]
    pub fn with_component_ops(mut self, components: Arc<FakeComponentOps>) -> Self {
        self.components = Some(components);
        self
    }

    /// MOD-117 M3 D9: the component operations `fake_parts` lends the engine, or `None` (the
    /// value under `--demo`, which refuses a run with components).
    #[must_use]
    pub fn component_ops(&self) -> Option<&dyn ComponentOps> {
        self.components
            .as_deref()
            .map(|components| components as &dyn ComponentOps)
    }

    /// The child box and target [`driven`](Self::driven) seeded, if it ran.
    pub(super) fn driven_pair(&self) -> Option<(BoxId, TargetId)> {
        *self
            .driven
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
    }

    /// MOD-132 M2 P2: a `docker` target named `driven docker`, bound to a new child container
    /// box of this harness's box, probed, and from now on answered by
    /// [`targets`](Self::targets). Answers the child box and the target; a second call answers
    /// the same pair and writes nothing.
    ///
    /// The shape of the engine tests' `child_box_target`: this box declares `docker` beside its
    /// own tags, and the child declares every tag this box has (probed or declared), so an item
    /// startable here passes `R-ORCH-10` on the child too.
    ///
    /// # Panics
    /// When a store write is refused, which the demo fixture never does, or a lock is poisoned.
    pub async fn driven(&self) -> (BoxId, TargetId) {
        if let Some(pair) = self.driven_pair() {
            return pair;
        }
        let docker = self
            .store
            .create_target(htui_core::model::NewTarget {
                id: TargetId::new(),
                name: "driven docker".to_owned(),
                kind: htui_core::model::TargetKind::Docker,
                locator: serde_json::json!({}),
            })
            .await
            .expect("the driven target is created");
        let child = BoxId::new();
        self.store
            .attach_child_box(htui_core::model::NewChildBox {
                id: child,
                parent: self.box_id,
                hostname: "driven-box".to_owned(),
                target: docker.id,
            })
            .await
            .expect("this box takes a child");
        assert!(
            self.store.set_target_probed(docker.id, self.clock.now()),
            "the driven target exists"
        );
        let here = self
            .store
            .boxes()
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .find(|record| record.row.id == self.box_id)
            .expect("this box is the user's")
            .row;
        let mut declared: BTreeSet<String> = here.declared_tags.iter().cloned().collect();
        declared.insert("docker".to_owned());
        let mut child_tags = declared.clone();
        child_tags.extend(here.probed_tags.iter().cloned());
        for (id, version, tags) in [
            (self.box_id, here.edit_version, declared),
            (child, 0, child_tags),
        ] {
            let outcome = self
                .store
                .edit_box(
                    id,
                    version,
                    htui_core::model::BoxEdit {
                        declared_tags: Some(tags.into_iter().collect()),
                        quirks: None,
                        executor: None,
                    },
                )
                .await
                .expect("the box accepts the edit");
            assert!(
                matches!(outcome, htui_core::store::CasOutcome::Applied(_)),
                "{outcome:?}"
            );
        }
        *self
            .driven
            .lock()
            .expect("no panic holds the fake orchestrator's lock") = Some((child, docker.id));
        (child, docker.id)
    }

    /// MOD-132 M2 P2: enqueues `item` on the [`driven`](Self::driven) target (seeded first when
    /// it is not yet), through one engine whose runnable set is every kind. The target is set at
    /// the item's project level, as `child_box_target` sets it, so a later `enqueue` in that
    /// project resolves it too. Claiming, walking and collecting go through the ordinary
    /// `*_fake` helpers: the runnable set is read at enqueue only.
    ///
    /// # Errors
    /// [`Engine::enqueue`](crate::engine::Engine::enqueue)'s.
    ///
    /// # Panics
    /// When the item or its project is not there, or a store write is refused.
    pub async fn enqueue_driven(&self, item: ItemId) -> std::result::Result<RunId, EngineError> {
        let (_, target) = self.driven().await;
        let project = self
            .store
            .item(item)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?
            .project_id;
        let row = self
            .store
            .project(project)
            .await?
            .expect("the item's project is there");
        let set = self
            .store
            .set_project_target(project, row.updated_at, Some(target))
            .await?;
        assert!(
            matches!(set, htui_core::store::CasOutcome::Applied(_)),
            "{set:?}"
        );
        let graphs = self.graphs();
        let driver = |_candidate: &htui_core::model::SnapshotCandidate, key: &SessionKey<'_>| {
            self.driver_for_key(key)
        };
        let scrubber = crate::secrets::RunSecrets::new(self.secret_source());
        let engine = crate::engine::Engine::new(
            crate::engine::fake_parts(self, &graphs, &driver, &scrubber).await?,
        )
        .with_runnable_kinds(htui_core::model::TargetKind::ALL);
        Box::pin(engine.enqueue(item, htui_core::model::RunMode::Manual, None, None)).await
    }

    /// MOD-11 D9: the spec the session at `key` was started with, or `None` before it started.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn spec_for(&self, key: &SessionKey<'_>) -> Option<SessionSpec> {
        self.specs
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .get(&owned(key))
            .and_then(SpecSlot::get)
    }

    /// MOD-11 B-9: the session at `key` writes its output document with `body` through its
    /// scope's fence when it starts, as an agent calling `document_write` would: kind, item, step
    /// and author are the scope's. Script the session `done_without_output` so the harness sink
    /// writes nothing (production's `author: None`).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn writes_through_tools(&self, key: &SessionKey<'_>, body: &str) {
        self.tool_bodies
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(owned(key), body.to_owned());
    }

    /// Every tool write lets a stranger take the run's lease first, so it is fenced.
    pub fn take_lease_before_tool_writes(&self) {
        self.steal_before_tool_writes.store(true, Ordering::SeqCst);
    }

    /// Every tool write's outcome so far, in order.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn tool_writes(&self) -> Vec<ToolWrite> {
        self.tool_writes
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone()
    }

    /// MOD-42 plan D9: `agent`'s policy in every engine built over this harness.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn set_policy(&self, agent: AgentId, policy: PermissionPolicy) {
        self.relays
            .policies
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(agent, policy);
    }

    /// MOD-42 plan D10: every walk of this harness is asked to stop gracefully.
    pub fn cancel_walks(&self, grace: std::time::Duration) {
        self.relays.signal.send_replace(Signal::Cancel { grace });
    }

    /// MOD-89 review L5: [`cancel_walks`](Self::cancel_walks), sent by the next env-file scan
    /// while it runs — a cancel that lands mid-scan, after the walk's last check before it.
    pub fn cancel_walks_during_env_files(&self, grace: std::time::Duration) {
        self.isolator
            .cancel_at_env_files(self.relays.signal.clone(), grace);
    }

    /// The policy lookup `fake_parts` lends.
    #[must_use = "the lookup is lent to an engine's parts; dropping it lends nothing"]
    pub fn policy_for(&self) -> PolicyFor<'_> {
        &*self.relays.policy
    }

    /// The control lookup `fake_parts` lends.
    #[must_use = "the lookup is lent to an engine's parts; dropping it lends nothing"]
    pub fn control_for(&self) -> ControlFor<'_> {
        &*self.relays.control
    }

    /// Script one `(phase name, attempt)`: every session of that attempt that has no script of
    /// its own plays it. An unscripted attempt plays the default.
    pub fn script(&self, phase: &str, attempt: i32, step: ScriptedStep) {
        self.scripts
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert((phase.to_owned(), attempt, None), step);
    }

    /// Script one session exactly (plan D68): candidate `fanout_index` of `(phase, attempt)`, or
    /// the judge's ordering `call` at `fanout_index = -1` with `phase` = `<phase>:judge`. It wins
    /// over a [`script`](Self::script) of the same `(phase, attempt)`.
    pub fn script_candidate(
        &self,
        phase: &str,
        attempt: i32,
        fanout_index: i32,
        call: u32,
        step: ScriptedStep,
    ) {
        self.scripts
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(
                (phase.to_owned(), attempt, Some((fanout_index, call))),
                step,
            );
    }

    /// MOD-125 M3 D9: the next driver of `(phase, attempt)` (or of one session's `slot`, as
    /// [`script_candidate`](Self::script_candidate) keys it) answers its first `start` with
    /// `DriverError::Transport(reason)` and plays its script on the next: a resume that fails on
    /// the wire, then the fresh start that falls back. One-shot: the driver takes it.
    ///
    /// # Panics
    /// When the lock is poisoned, which no case does.
    pub fn refuse_resume(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, reason: &str) {
        self.resume_refusals
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(
                (phase.to_owned(), attempt, slot),
                vec![DriverError::Transport(reason.to_owned())],
            );
    }

    /// The start failures [`refuse_resume`](Self::refuse_resume) queued for `key`, the exact
    /// session's before its `(phase, attempt)`'s, taken.
    pub(super) fn take_resume_refusals(&self, key: &SessionKey<'_>) -> Vec<DriverError> {
        let mut refusals = self
            .resume_refusals
            .lock()
            .expect("no panic holds the fake orchestrator's lock");
        refusals
            .remove(&(
                key.phase.to_owned(),
                key.attempt,
                Some((key.fanout_index, key.call)),
            ))
            .or_else(|| refusals.remove(&(key.phase.to_owned(), key.attempt, None)))
            .unwrap_or_default()
    }

    /// MOD-125 M3 F1 (review L4): the next session of `(phase, attempt)` (or of one session's
    /// `slot`, as [`script_candidate`](Self::script_candidate) keys it) reports `id` as its
    /// banner's `session_id` and its `session_ref`, where the fake would derive `fake-<step>`. A
    /// resume of it then reopens `id`, which the fake's derived id cannot pass for. One-shot: the
    /// driver takes it.
    ///
    /// # Panics
    /// When the lock is poisoned, which no case does.
    pub fn rename_banner(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, id: &str) {
        self.banners
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert((phase.to_owned(), attempt, slot), id.to_owned());
    }

    /// The banner id [`rename_banner`](Self::rename_banner) queued for `key`, the exact
    /// session's before its `(phase, attempt)`'s, taken.
    pub(super) fn take_banner(&self, key: &SessionKey<'_>) -> Option<AgentSessionRef> {
        let mut banners = self
            .banners
            .lock()
            .expect("no panic holds the fake orchestrator's lock");
        banners
            .remove(&(
                key.phase.to_owned(),
                key.attempt,
                Some((key.fanout_index, key.call)),
            ))
            .or_else(|| banners.remove(&(key.phase.to_owned(), key.attempt, None)))
            .map(AgentSessionRef::new)
    }

    /// Replace the driver capabilities every session is built with.
    ///
    /// The CLI-shaped profile — `permission_requests` and `edit_proposals` both false — is what
    /// stage 1's interlock refuses at a gated phase (`docs/ANA-2.md:476-482`). Note that the
    /// interlock reads `registry::caps_for(&agent)` from the *agent row*, not from the driver
    /// (plan D6), so this knob changes the session and the candidates map changes the refusal.
    #[must_use]
    pub fn with_caps(mut self, caps: DriverCaps) -> Self {
        self.caps = caps;
        self
    }

    /// Name a phase's candidates, overriding the `(AGENT_CLAUDE, "sonnet")` stand-in.
    pub fn with_candidates(&self, phase: &str, agents: Vec<(AgentId, &str)>) {
        self.candidates
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(
                phase.to_owned(),
                agents
                    .into_iter()
                    .map(|(id, model)| (id, model.to_owned()))
                    .collect(),
            );
    }

    /// Give a phase no candidate at all, for the rung-4 refusal.
    pub fn without_candidates(&self, phase: &str) {
        self.with_candidates(phase, Vec::new());
    }

    /// Make stage 3 refuse `phase`'s own prompt (MOD-4 plan D162, ANA-5 criterion 3): the
    /// graph source answers the phase's pinned template with [`REFUSED_TEMPLATE_BODY`], which
    /// `assemble` refuses as an unknown placeholder. Every seeded phase pins the template named
    /// after itself, so the template is found by the phase's name. Its version is unchanged, so
    /// resolution still pins it.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn refuse_prompt(&self, phase: &str) {
        self.refused_prompts
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(phase.to_owned());
    }

    /// Make the graph source answer `None` for the project's `name` template, as if the row were
    /// gone (MOD-37 review M-1).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn drop_template(&self, name: &str) {
        self.missing_templates
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(name.to_owned());
    }

    /// Make one session's [`after_done`](Self::after_done) **never return** — a process killed
    /// between the driver's `done` and the settle (plan D100, blueprint A-2).
    ///
    /// Keyed like [`script_candidate`](Self::script_candidate) (blueprint F-O): `slot = None`
    /// stalls any session of `(phase, attempt)` without a stall of its own, and
    /// `Some((fanout_index, call))` one session exactly — a candidate, or a judge's call at
    /// `fanout_index = -1` under `phase = "<phase>:judge"`. The stall fires after any
    /// [`advance_after_done`](Self::advance_after_done) and, when `write_output`, after the
    /// scripted document is written; it then signals the returned [`Notify`] and awaits forever.
    /// One-shot: a later session with the same key plays normally.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn stall_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
        write_output: bool,
    ) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.stalls
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(
                (phase.to_owned(), attempt, slot),
                (write_output, Arc::clone(&notify), None),
            );
        notify
    }

    /// MOD-40 T2: [`stall_after_done`](Self::stall_after_done) with no document, as a
    /// **suspend** rather than a death — the session signals the first [`Notify`], then awaits
    /// the second and returns `Ok(None)`, and the walk settles on. A laptop lid, not a kill.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn suspend_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
    ) -> (Arc<Notify>, Arc<Notify>) {
        let stalled = Arc::new(Notify::new());
        let wake = Arc::new(Notify::new());
        self.stalls
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .insert(
                (phase.to_owned(), attempt, slot),
                (false, Arc::clone(&stalled), Some(Arc::clone(&wake))),
            );
        (stalled, wake)
    }

    /// The stall for one session, the exact key's before its `(phase, attempt)`'s, taken.
    pub(super) fn take_stall(&self, key: &SessionKey<'_>) -> Option<Stall> {
        let mut stalls = self
            .stalls
            .lock()
            .expect("no panic holds the fake orchestrator's lock");
        stalls
            .remove(&(
                key.phase.to_owned(),
                key.attempt,
                Some((key.fanout_index, key.call)),
            ))
            .or_else(|| stalls.remove(&(key.phase.to_owned(), key.attempt, None)))
    }

    /// Elapse `by` between the driver's `done` and the settle, so a step outlives its deadline
    /// without anything sleeping (ANA-2 `:439`, plan D8).
    pub fn advance_after_done(&self, by: TimeDelta) {
        *self
            .after_done_advance
            .lock()
            .expect("no panic holds the fake orchestrator's lock") = Some(by);
    }

    /// The [`GraphSource`] the walk resolves through, built fresh so its `PhaseId -> name` index
    /// belongs to one resolution.
    #[must_use]
    pub fn graphs(&self) -> FakeGraphSource<'_> {
        let registered = self
            .candidates
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone();
        let mut source = FakeGraphSource::new(&self.store);
        source.candidates = registered;
        source.refused = self
            .refused_prompts
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone();
        source.missing = self
            .missing_templates
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
            .clone();
        source.profile_reads = Arc::clone(&self.profile_reads);
        source
    }

    /// MOD-44 M3 P48: how many box profiles the walk read through [`graphs`](Self::graphs).
    #[must_use]
    pub fn box_profile_reads(&self) -> usize {
        self.profile_reads.load(Ordering::SeqCst)
    }

    /// The script for one `(phase, attempt)`'s index-0 session, or the default.
    #[must_use]
    pub fn script_for(&self, phase: &str, attempt: i32) -> ScriptedStep {
        self.script_for_key(&SessionKey {
            phase,
            attempt,
            fanout_index: 0,
            call: 0,
        })
    }

    /// The script for one session (plan D68): the exact key's, else its `(phase, attempt)`'s, else
    /// the default — so every script written before fan-out keeps working unchanged.
    #[must_use]
    pub fn script_for_key(&self, key: &SessionKey<'_>) -> ScriptedStep {
        let scripts = self
            .scripts
            .lock()
            .expect("no panic holds the fake orchestrator's lock");
        scripts
            .get(&(
                key.phase.to_owned(),
                key.attempt,
                Some((key.fanout_index, key.call)),
            ))
            .or_else(|| scripts.get(&(key.phase.to_owned(), key.attempt, None)))
            .cloned()
            .unwrap_or_else(|| self.default_script.clone())
    }

    /// One driver per session, which is `FakeDriver`'s own rule: it plays its script once and
    /// refuses a second `start` (`crates/htui-agent/src/fake.rs:178-180`, blueprint H-12).
    ///
    /// Boxed rather than a bare `FakeDriver` because
    /// [`ScriptedStep::refusing_to_start`] hands out a [`RefusingDriver`] instead, which is the
    /// only way a case can drive ANA-2 `:639`'s spawn failure without editing `htui-agent`.
    #[must_use]
    pub fn driver_for(&self, phase: &str, attempt: i32) -> Box<dyn AgentDriver> {
        self.driver_for_key(&SessionKey {
            phase,
            attempt,
            fanout_index: 0,
            call: 0,
        })
    }

    /// [`driver_for`](Self::driver_for) for one session, by its whole [`SessionKey`] (plan D68):
    /// the shape `engine::DriverFor` hands the walk.
    #[must_use]
    pub fn driver_for_key(&self, key: &SessionKey<'_>) -> Box<dyn AgentDriver> {
        // MOD-138 M3 T3: every session counted, and held when a case asked for it.
        Box::new(Counted {
            inner: self.scripted_driver(key),
            sessions: Arc::clone(&self.sessions),
            hold: self.hold_for(key),
            banner: self.take_banner(key),
        })
    }

    /// [`driver_for_key`](Self::driver_for_key)'s driver before it is counted.
    pub(super) fn scripted_driver(&self, key: &SessionKey<'_>) -> Box<dyn AgentDriver> {
        let scripted = self.script_for_key(key);
        match scripted.spawn_failure {
            Some(reason) => Box::new(RefusingDriver {
                name: FAKE_AGENT_NAME.to_owned(),
                caps: self.caps,
                reason,
            }),
            None => {
                // MOD-125 M3 D9: a refused resume answers the first start, the script the next.
                let driver = FakeDriver::new(FAKE_AGENT_NAME, self.caps, scripted.script)
                    .failing_starts(self.take_resume_refusals(key));
                // MOD-11 D9: the handle is taken before the driver is boxed.
                self.specs
                    .lock()
                    .expect("no panic holds the fake orchestrator's lock")
                    .insert(owned(key), driver.spec_handle());
                let body = self
                    .tool_bodies
                    .lock()
                    .expect("no panic holds the fake orchestrator's lock")
                    .get(&owned(key))
                    .cloned();
                match body {
                    Some(body) => Box::new(ToolWriting {
                        inner: driver,
                        store: self.store.clone(),
                        clock: self.clock.clone(),
                        host: self.tools.clone(),
                        body,
                        steal: self
                            .steal_before_tool_writes
                            .load(Ordering::SeqCst)
                            .then_some(self.owner),
                        outcomes: Arc::clone(&self.tool_writes),
                    }),
                    None => Box::new(driver),
                }
            }
        }
    }

    /// Plan D13's stand-in for MOD-11's `document_write`, called between stage 4 and stage 5.
    ///
    /// Elapses any [`advance_after_done`](Self::advance_after_done) first — that is what "after the
    /// session and before the settle" means for a deadline case — then writes the scripted output
    /// document, or none. T4's `impl SessionSink for FakeOrchestrator` forwards to this and adds
    /// nothing. A [`stall_after_done`](Self::stall_after_done) of this session never returns; a
    /// [`suspend_after_done`](Self::suspend_after_done) returns `Ok(None)` once woken.
    ///
    /// # Errors
    /// The store's own refusals.
    pub async fn after_done(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
    ) -> Result<Option<Document>> {
        if let Some(by) = *self
            .after_done_advance
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
        {
            self.clock.advance(by);
        }
        if let Some((write_output, stalled, wake)) = self.take_stall(key) {
            if write_output {
                self.write_output(item, step, phase, key).await?;
            }
            stalled.notify_one();
            let Some(wake) = wake else {
                return std::future::pending().await;
            };
            wake.notified().await;
            return Ok(None);
        }
        self.write_output(item, step, phase, key).await
    }

    /// Blueprint D203's author, on the fake: writes `step`'s output document of `kind` with
    /// `body`, stamped by this harness's user and clock, as a promoted step's chat — or MOD-11's
    /// `document_write` — would. `run_worker`'s `StepAuthor` is the same seam behind the real
    /// worker; a case uses this one to give a promoted step the artefact `AcceptArtifact` needs.
    ///
    /// # Errors
    /// The store's own refusals.
    pub async fn author(
        &self,
        item: ItemId,
        step: &RunStep,
        kind: &str,
        body: &str,
    ) -> Result<Document> {
        self.store
            .write_document(NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: kind.to_owned(),
                title: format!("{kind} (attempt {}, authored)", step.attempt),
                body: body.to_owned(),
                produced_by_step_id: Some(step.id),
                created_by: self.user,
                created_at: self.clock.now(),
            })
            .await
    }

    /// The scripted output document of one session, or none.
    pub(super) async fn write_output(
        &self,
        item: ItemId,
        step: &RunStep,
        phase: &SnapshotPhase,
        key: &SessionKey<'_>,
    ) -> Result<Option<Document>> {
        let Some(body) = self.script_for_key(key).output else {
            return Ok(None);
        };
        let document = self
            .store
            .write_document(NewDocument {
                id: DocumentId::new(),
                item_id: item,
                kind: phase.output_kind.clone(),
                title: format!("{} (attempt {})", phase.output_kind, step.attempt),
                body,
                produced_by_step_id: Some(step.id),
                created_by: self.user,
                created_at: self.clock.now(),
            })
            .await?;
        Ok(Some(document))
    }

    /// `run.target_box_id` for every run this harness starts.
    #[must_use]
    pub const fn box_id(&self) -> BoxId {
        self.box_id
    }

    /// `run.started_by` and `document.created_by`.
    #[must_use]
    pub const fn user(&self) -> UserId {
        self.user
    }

    /// `claim_run`'s owner token, minted once per orchestrator.
    #[must_use]
    pub const fn owner(&self) -> Uuid {
        self.owner
    }

    /// MOD-41 plan D12: who walks a command's tail in the engines built over this harness.
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    #[must_use]
    pub fn tails(&self) -> Tails {
        *self
            .tails
            .lock()
            .expect("no panic holds the fake orchestrator's lock")
    }

    /// Sets [`tails`](Self::tails) for every engine built from now on: a TUI on a `worker` box is
    /// [`Tails::HandBack`] (MOD-41 plan D12).
    ///
    /// # Panics
    /// When a lock is poisoned, which no case does.
    pub fn set_tails(&self, tails: Tails) {
        *self
            .tails
            .lock()
            .expect("no panic holds the fake orchestrator's lock") = tails;
    }

    /// The driver capabilities every session is built with.
    #[must_use]
    pub const fn caps(&self) -> DriverCaps {
        self.caps
    }

    /// Build an `Engine` over this harness's parts and dispatch one command (blueprint §4.4).
    ///
    /// One line, because every part it borrows is already public on this type and
    /// `crate::engine::dispatch_fake` is the single place that assembles them: the store is
    /// [`store`](Self::store), the graph source is [`graphs`](Self::graphs), the isolator and clock
    /// are the two public fields, the driver factory is [`driver_for`](Self::driver_for), the
    /// session sink is [`after_done`](Self::after_done), and the three identities are
    /// [`box_id`](Self::box_id) / [`user`](Self::user) / [`owner`](Self::owner). Forwarding rather
    /// than re-assembling is what keeps `engine.rs`'s own tests and the conformance binding on one
    /// wiring instead of two.
    ///
    /// # Errors
    /// Every [`EngineError`] the walk raises.
    pub async fn dispatch(
        &self,
        command: Command,
    ) -> std::result::Result<CommandOutcome, EngineError> {
        crate::engine::dispatch_fake(self, command).await
    }

    /// `Engine::claim` over the same parts (plan D84): re-attempt a run a refusal left `queued`.
    ///
    /// # Errors
    /// Every [`EngineError`] the claim and the walk raise.
    pub async fn claim(&self, run: RunId) -> std::result::Result<CommandOutcome, EngineError> {
        crate::engine::claim_fake(self, run).await
    }

    /// `Engine::enqueue_in_batch` over the same parts (MOD-12 M2): an `auto` run of `item` under
    /// `batch`, left `queued` for [`claim`](Self::claim).
    ///
    /// # Errors
    /// Every [`EngineError`] the enqueue raises.
    pub async fn enqueue_in_batch(
        &self,
        item: ItemId,
        batch: BatchId,
        workspace: Option<htui_core::model::WorkspaceId>,
    ) -> std::result::Result<RunId, EngineError> {
        crate::engine::enqueue_in_batch_fake(self, item, batch, workspace).await
    }

    /// `Engine::sweep` over the same parts (plan D98): adopt every expired lease on this box,
    /// adjudicate, and walk nothing.
    ///
    /// # Errors
    /// The adoption's own store error; a run's recovery failure is its `Next::Error`.
    pub async fn sweep(&self) -> std::result::Result<Vec<crate::engine::Adopted>, EngineError> {
        crate::engine::sweep_fake(self).await
    }

    /// `Engine::land` over the same parts (MOD-133 D9): take and land this box's `pending`
    /// integration records (only `run`'s, when given).
    ///
    /// # Errors
    /// As `Engine::land`.
    pub async fn land(&self, run: Option<RunId>) -> std::result::Result<usize, EngineError> {
        crate::engine::land_fake(self, run).await
    }

    /// `Engine::resume` over the same parts (ANA-2 §12 criterion 3).
    ///
    /// The twin of [`dispatch`](Self::dispatch), and the one the conformance suite's
    /// `topology_mismatch_parks_on_resume` drives: a resumed run re-resolves the live graph and
    /// compares its `topology` with the snapshot it was created with.
    ///
    /// # Errors
    /// Every [`EngineError`] the walk raises.
    pub async fn resume(
        &self,
        run: RunId,
    ) -> std::result::Result<crate::engine::Resume, EngineError> {
        crate::engine::resume_fake(self, run).await
    }

    /// The run's steps in `(position, attempt, fanout_index)` order.
    ///
    /// # Panics
    /// Never: `MemStore` fails no read.
    #[must_use]
    pub async fn steps(&self, run: RunId) -> Vec<RunStep> {
        self.store
            .run_steps(run)
            .await
            .expect("MemStore never fails a read")
    }

    /// One item row.
    ///
    /// # Panics
    /// When the item is not there, which in a case means the fixture moved.
    #[must_use]
    pub async fn item(&self, id: ItemId) -> Item {
        self.store
            .item(id)
            .await
            .expect("MemStore never fails a read")
            .expect("the case names an item the fixture holds")
    }

    /// The item's derived display state (MOD-144): its stored status over its latest graph run.
    ///
    /// # Panics
    /// When the item is not there, which in a case means the fixture moved.
    pub async fn state(&self, id: ItemId) -> ItemState {
        state_in(&self.store, id).await
    }

    /// One run row.
    ///
    /// # Panics
    /// When the run is not there, which in a case means the walk never created it.
    #[must_use]
    pub async fn run(&self, id: RunId) -> Run {
        self.store
            .run(id)
            .await
            .expect("MemStore never fails a read")
            .expect("the case names a run the walk created")
    }
}
