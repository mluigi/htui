//! `MemStore` itself: constructors, the fixture readers, the inherent reads, the queue and the test
//! seams.

use super::*;

impl MemStore {
    /// An empty store (plan D7: fixtures are opt-in).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A store loaded with the demo fixture of blueprint §G.
    #[cfg(feature = "demo")]
    #[must_use]
    pub fn demo() -> Self {
        Self::from_demo(crate::fixtures::demo_data())
    }

    /// Who this process is, as far as an in-memory store can know (MOD-2 milestone 3).
    ///
    /// `PgStore` learns its user by seeding or reading `app_user` on connect; a `MemStore` has no
    /// connect step, so "this user" is the earliest-created row, with the id as the tiebreak so
    /// two rows stamped at the same instant still answer deterministically. `None` for an empty
    /// store, which is what makes a chat against `MemStore::new()` refuse instead of inventing an
    /// author for a `run` row.
    #[must_use]
    pub fn this_user(&self) -> Option<UserId> {
        self.read(|state| {
            state
                .users
                .values()
                .min_by(|left, right| {
                    left.created_at
                        .cmp(&right.created_at)
                        .then_with(|| left.id.cmp(&right.id))
                })
                .map(|user| user.id)
        })
    }

    /// A store loaded with the given fixture and nothing else.
    #[cfg(feature = "demo")]
    #[must_use]
    pub fn from_demo(data: crate::fixtures::DemoData) -> Self {
        let state = State {
            users: data.users.into_iter().map(|row| (row.id, row)).collect(),
            boxes: data.boxes.into_iter().map(|row| (row.id, row)).collect(),
            targets: BTreeMap::new(),
            this_box: data.this_box,
            executor_seen: BTreeMap::new(),
            workspaces: data
                .workspaces
                .into_iter()
                .map(|row| (row.id, row))
                .collect(),
            workspace_projects: data.workspace_projects,
            workspace_box_paths: Vec::new(),
            projects: data.projects.into_iter().map(|row| (row.id, row)).collect(),
            repos: HashMap::new(),
            repo_box_paths: Vec::new(),
            kinds: data.kinds.into_iter().map(|row| (row.id, row)).collect(),
            graphs: data.graphs.into_iter().map(|row| (row.id, row)).collect(),
            phases: data.phases,
            phase_agents: BTreeMap::new(),
            edges: data.edges.into_iter().map(|row| (row.id, row)).collect(),
            phase_parts: BTreeMap::new(),
            templates: data.templates,
            skills: data.skills.into_iter().map(|row| (row.id, row)).collect(),
            personas: data.personas.into_iter().map(|row| (row.id, row)).collect(),
            skill_versions: data.skill_versions,
            skill_bindings: data.skill_bindings,
            mcp_servers: HashMap::new(),
            commands: HashMap::new(),
            env_presets: HashMap::new(),
            box_tools: data.box_tools,
            box_probe_digests: HashMap::new(),
            app_settings: BTreeMap::new(),
            qdrant_url_last_token: None,
            agents: data.agents.into_iter().map(|row| (row.id, row)).collect(),
            agent_boxes: HashMap::new(),
            agent_boxes_off: HashSet::new(),
            item_key_counter: data.item_key_counter,
            items: data.items.into_iter().map(|row| (row.id, row)).collect(),
            revisions: data
                .revisions
                .into_iter()
                .map(|row| ((row.item_id, row.version), row))
                .collect(),
            links: data.links,
            notes: data.notes,
            documents: data.documents,
            owner_documents: Vec::new(),
            artifact_links: Vec::new(),
            runs: data.runs.into_iter().map(|row| (row.id, row)).collect(),
            steps: data.steps.into_iter().map(|row| (row.id, row)).collect(),
            step_trees: BTreeMap::new(),
            step_commits: BTreeMap::new(),
            command_runs: BTreeMap::new(),
            command_logs: BTreeMap::new(),
            command_claims: HashMap::new(),
            lease_owners: HashMap::new(),
            checklist_turns: BTreeMap::new(),
            relayed_turns: BTreeMap::new(),
            openings: HashMap::new(),
            permissions: BTreeMap::new(),
            run_commands: BTreeMap::new(),
            queue_entries: BTreeMap::new(),
            queue_batches: BTreeMap::new(),
            workspace_stops: BTreeMap::new(),
            run_batches: HashMap::new(),
            follow_up_payloads: BTreeMap::new(),
            follow_up_windows: BTreeMap::new(),
            events: data.events,
            event_stored: BTreeMap::new(),
            requirement_specs: data
                .requirement_specs
                .into_iter()
                .map(|row| (row.project_id, row))
                .collect(),
            requirement_areas: data
                .requirement_areas
                .into_iter()
                .map(|row| (row.id, row))
                .collect(),
            requirement_key_counter: data.requirement_key_counter,
            requirement_child_counter: data.requirement_child_counter,
            requirements: data
                .requirements
                .into_iter()
                .map(|row| (row.id, row))
                .collect(),
            requirement_revisions: data.requirement_revisions,
            item_requirements: data.item_requirements,
            memory_entries: HashMap::new(),
            memory_revisions: Vec::new(),
            run_plans: Vec::new(),
            worker_logs: Vec::new(),
            worker_log_last_id: 0,
            activity: Vec::new(),
            activity_last_id: 0,
            indexer_leases: HashMap::new(),
            memory_neighbour_checks: BTreeMap::new(),
            integrations: BTreeMap::new(),
            run_collects: BTreeMap::new(),
            collect_bundles: BTreeMap::new(),
            drafts: Vec::new(),
            draft_numbers: 0,
            requirement_drafts: BTreeMap::new(),
            status_requests: BTreeMap::new(),
            draft_for: BTreeMap::new(),
            citation_proposals: BTreeMap::new(),
            component_kinds: BTreeMap::new(),
            component_catalogue: None,
            components: BTreeMap::new(),
            component_uses: BTreeMap::new(),
            bundle_entries: BTreeMap::new(),
            bundle_parts: BTreeMap::new(),
            bundle_switches: BTreeMap::new(),
            enrolment_tokens: BTreeMap::new(),
            worker_credentials: BTreeMap::new(),
            live_tickets: BTreeMap::new(),
        };
        let store = Self {
            state: Arc::new(RwLock::new(state)),
            #[cfg(feature = "test-support")]
            faults: Arc::default(),
            clock: MemClock::default(),
            server_id: MemServerId::default(),
            live_sink: Arc::default(),
        };
        store.apply_bundled_component_catalogue();
        // MOD-128 M1 plan D5: seeded as `PgStore::bootstrap` seeds a database, so the demo, the
        // TUI harness and the conformance factories hold the tools catalogue's rows. A demo with
        // no user row (a test's) loads unseeded. The bundled catalogue validates (its unit tests
        // pin that) and the author is a row of the store, so the seed meets no refusal; the
        // result is dropped rather than unwrapped, as loading a demo never panics.
        let _seeded = store.seed_bundled_bundles();
        store
    }

    /// Stable short identifier of this in-memory store instance.
    #[must_use]
    pub fn server_id(&self) -> &str {
        &self.server_id.0
    }

    /// How many items the store holds. Tests only; the UI counts what a query returned.
    #[must_use]
    pub fn item_count(&self) -> usize {
        self.read(|state| state.items.len())
    }

    /// The workspaces of this store, ordered by name.
    ///
    /// Inherent rather than a [`ReadStore`] method: §6.1 is quoted verbatim and has no
    /// `workspaces()`, so the `Backend` enum of `htui-store` exposes hierarchy reads inherently
    /// (blueprint B.7).
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        Ok(self.read(State::workspace_summaries))
    }

    /// This box's row, projected for the top bar.
    ///
    /// This box is always a machine, so a row without an OS family is a store bug (MOD-130 M1,
    /// blueprint B12), answered as a backend error rather than an invented family.
    pub async fn box_info(&self) -> Result<Option<BoxInfo>> {
        self.read(|state| {
            let Some(row) = state.this_box.and_then(|id| state.boxes.get(&id)) else {
                return Ok(None);
            };
            let os_family = row
                .os_family
                .ok_or_else(|| StoreError::Backend(format!("box {} has no os_family", row.id)))?;
            Ok(Some(BoxInfo {
                box_id: row.id,
                hostname: row.hostname.clone(),
                os_family,
                probed_tags: row.probed_tags.clone(),
                declared_tags: row.declared_tags.clone(),
                settings: row.settings.clone(),
            }))
        })
    }

    /// How many runs of the scope are on the top bar (`RunStatus::on_top_bar`, MOD-125 D2). A
    /// coordinator turn (MOD-136 S5) does not count, though a free-standing chat run does:
    /// `WaitingView::working` leaves it out the same way.
    pub async fn active_runs(&self, scope: &Scope) -> Result<usize> {
        Ok(self.read(|state| {
            state
                .runs
                .values()
                .filter(|run| {
                    run.status.on_top_bar()
                        && scope.contains(run.project_id)
                        && run.kind != RunKind::Coordinator
                })
                .count()
        }))
    }

    /// The scope's projects, ordered by `workspace_project.position`.
    pub async fn projects(&self, scope: &Scope) -> Result<Vec<ProjectRef>> {
        Ok(self.read(|state| state.project_refs(scope)))
    }

    /// The agent registry, ordered by `agent.name`, each row carrying **this box's** `agent_box`
    /// when there is one.
    ///
    /// Inherent for the same reason the four reads above are, and one more: `agent` and
    /// `agent_box` are not mirrored (`docs/ANA-9.md` §4.4), so no offline backend could answer it
    /// (MOD-2 plan D3).
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn agents(&self) -> Result<Vec<AgentSummary>> {
        Ok(self.read(State::agent_summaries))
    }

    /// `project.settings` of one project, or `None` when this store holds no such project.
    ///
    /// Inherent for the reason [`MemStore::agents`] is — `Backend` dispatches over three stores and
    /// no trait method is needed — and read at all because the per-run token cap lives in this
    /// column (MOD-2 plan D70, `docs/ANA-4.md` §7 `:1143-1150`). The offline mirror carries
    /// `project.settings`, so every backend can answer it, which is why the cap needed no migration
    /// and no env stand-in.
    ///
    /// The whole document and not the two cap keys: reading the column is what the store owes, and
    /// what a caller makes of its contents is
    /// [`ProjectCaps::from_settings`](crate::model::ProjectCaps::from_settings)'s business.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        Ok(self.read(|state| state.projects.get(&project).map(|row| row.settings.clone())))
    }

    /// A project's `prompt_template` rows, ordered by `(name, version)` (`docs/ANA-5.md` §4.6).
    ///
    /// Inherent rather than a [`ReadStore`] method for the reason [`MemStore::agents`] is, plus
    /// the one that decided the other four prompt reads: `prompt_template` has no cache mirror
    /// (`cache_migrations/0001_mirror.sql` declares no such table), so no offline backend could
    /// answer it and the `Backend::Offline` arm refuses (plan D109).
    ///
    /// Every version, not the latest per name: the caller picks by `(name, version)` because a
    /// phase may pin `template_version`, and picking here would hide the pin.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn prompt_templates(&self, project: ProjectId) -> Result<Vec<PromptTemplate>> {
        Ok(self.read(|state| {
            let mut rows: Vec<PromptTemplate> = state
                .templates
                .iter()
                .filter(|row| row.project_id == project)
                .cloned()
                .collect();
            rows.sort_by(|left, right| {
                left.name
                    .as_bytes()
                    .cmp(right.name.as_bytes())
                    .then_with(|| left.version.cmp(&right.version))
            });
            rows
        }))
    }

    /// The skill candidates of one step (ANA-22 §6 items 2-3, MOD-127 D5): the global attachments,
    /// the scope's workspace's, the project's, the item kind's and the phase's, each only when the
    /// scope names it, resolved most-specific-wins by
    /// [`resolve`](crate::model::skill::resolve), exactly as `PgStore`'s two `SELECT`s are, so the
    /// rule has one definition rather than one per backend.
    ///
    /// Inactive winners are included — an `off` or `glob` attachment, and a winning pin that
    /// names no version (`version: None`, plan D39); the assembler's `select` decides and records
    /// them. A binding whose `skill` row is missing is dropped.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        Ok(self.read(|state| {
            let rows = state
                .skill_bindings
                .iter()
                .filter(|binding| binding_applies(binding, scope))
                .filter_map(|binding| {
                    let BindingRef::Skill(skill) = binding.target else {
                        return None;
                    };
                    state
                        .skills
                        .get(&skill)
                        .map(|skill| (binding.clone(), skill.name.clone()))
                })
                .collect();
            crate::model::skill::resolve(rows, &state.skill_versions)
        }))
    }

    /// A step's MCP servers (MOD-127 M2 D5): the `mcp_server` attachments that apply in `scope`
    /// (`binding_applies`, the filter `PgStore`'s `WHERE` says in SQL), resolved most-specific-wins
    /// by [`resolve_mcp`] and ordered by server name bytes. An `off` winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        Ok(self.read(|state| {
            let candidates: Vec<McpCandidate> = state
                .skill_bindings
                .iter()
                .filter(|binding| binding_applies(binding, scope))
                .filter_map(|binding| {
                    let BindingRef::McpServer(server) = binding.target else {
                        return None;
                    };
                    state.mcp_servers.get(&server).map(|server| McpCandidate {
                        server: server.clone(),
                        level: binding.level(),
                        activation: binding.activation,
                    })
                })
                .collect();
            resolve_mcp(&candidates)
        }))
    }

    /// A step's commands (MOD-127 M3 D6): the `command` attachments that apply in `scope`
    /// (`binding_applies`, as for [`bound_mcp_servers`](Self::bound_mcp_servers)), resolved
    /// most-specific-wins by [`resolve_commands`] and ordered by command name bytes. An `off`
    /// winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        Ok(self.read(|state| {
            let candidates: Vec<CommandCandidate> = state
                .skill_bindings
                .iter()
                .filter(|binding| binding_applies(binding, scope))
                .filter_map(|binding| {
                    let BindingRef::Command(command) = binding.target else {
                        return None;
                    };
                    state
                        .commands
                        .get(&command)
                        .map(|command| CommandCandidate {
                            command: command.clone(),
                            level: binding.level(),
                            activation: binding.activation,
                        })
                })
                .collect();
            resolve_commands(&candidates)
        }))
    }

    /// A step's env presets (MOD-127 M3 D6): the `env_preset` attachments that apply in `scope`
    /// (`binding_applies`, as for [`bound_mcp_servers`](Self::bound_mcp_servers)), resolved per
    /// preset most-specific-wins by [`resolve_env_presets`] and ordered by preset name bytes. An
    /// `off` winner is included, inactive.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        Ok(self.read(|state| {
            let candidates: Vec<EnvPresetCandidate> = state
                .skill_bindings
                .iter()
                .filter(|binding| binding_applies(binding, scope))
                .filter_map(|binding| {
                    let BindingRef::EnvPreset(preset) = binding.target else {
                        return None;
                    };
                    state
                        .env_presets
                        .get(&preset)
                        .map(|preset| EnvPresetCandidate {
                            preset: preset.clone(),
                            level: binding.level(),
                            activation: binding.activation,
                        })
                })
                .collect();
            resolve_env_presets(&candidates)
        }))
    }

    /// One box projected for the prompt's `box` section, or `None` when no row has that id.
    ///
    /// The `box_tool` join is [`BoxProfile::project`](crate::model::BoxProfile::project)'s: name
    /// byte order, capped, `path` dropped.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        Ok(self.read(|state| {
            let row = state.boxes.get(&id)?;
            let tools: Vec<BoxTool> = state
                .box_tools
                .iter()
                .filter(|tool| tool.box_id == id)
                .cloned()
                .collect();
            Some(BoxProfile::project(row, tools))
        }))
    }

    /// Every `app_setting` row, keyed by name: the last rung of the prompt's settings chain
    /// (`docs/ANA-5.md` §4.4).
    ///
    /// A [`BTreeMap`] and not a [`HashMap`]: the assembler's budget resolution records which rung
    /// answered, and a map iterated in hash order would make that record depend on the process's
    /// random state.
    ///
    /// A `MemStore` loads none of these from the fixture, so this is empty unless something wrote
    /// one. That is not a gap: plan D101 compiles the defaults into `prompt::settings::DEFAULTS`
    /// precisely because `app_setting` is the one prompt input with no mirror **and** no generic
    /// reader, so an absent row is the normal case, not a failure.
    ///
    /// The stored `updated_at` is projected away here: the settings chain resolves values, and the
    /// CAS token belongs to [`WriteStore::setting`], which is where an editor reads it.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        Ok(self.read(|state| {
            state
                .app_settings
                .iter()
                .map(|(key, (value, _))| (key.clone(), value.clone()))
                .collect()
        }))
    }

    /// Writes one `app_setting` row without validating it or comparing a token. **Tests only.**
    ///
    /// [`WriteStore::set_setting`] is the product writer since MOD-15, and it refuses every value
    /// the reader would clamp or ignore (plan D7). This one stays because the opposite is also
    /// worth testing: the resolvers' fall-through rule only fires on a stored value the validator
    /// would never have accepted, and there has to be a way to plant one.
    pub fn set_app_setting(&self, key: &str, value: Value) {
        let now = self.now();
        self.write(|state| state.app_settings.insert(key.to_owned(), (value, now)));
    }

    /// MOD-158 D1: the `qdrant_url` row, malformed or not (blueprint P-3); `None` when there is
    /// none.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s.
    pub async fn qdrant_url(&self) -> Result<Option<StoredQdrantUrl>> {
        Ok(self.read(State::qdrant_url))
    }

    /// MOD-158 D1: the URL's compare-and-set. `expected: None` means "I expect no row". Answers
    /// `Applied(Some(row))`, or `Stale(current)`, where `current` is `None` when the row is gone
    /// (blueprint P-4); never `NotFound`.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s.
    pub async fn set_qdrant_url(
        &self,
        url: &QdrantUrl,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        let now = self.now();
        Ok(self.write(|state| {
            let current = state.qdrant_url();
            if current.as_ref().map(|row| row.token) != expected {
                return CasOutcome::Stale(current);
            }
            // The token moves past every one handed out before, the row's and a cleared row's
            // alike, even under a clock that does not move (a test's), so a spent token never
            // matches the row again (MOD-158 R1). One microsecond is `timestamptz`'s resolution,
            // the same as Postgres's `updated_at`.
            let floor = expected.max(state.qdrant_url_last_token);
            let now = match floor {
                Some(old) if now <= old => old + TimeDelta::microseconds(1),
                _ => now,
            };
            state.qdrant_url_last_token = Some(now);
            state
                .app_settings
                .insert(QDRANT_URL_KEY.to_owned(), (url.to_value(), now));
            CasOutcome::Applied(Some(StoredQdrantUrl {
                url: Ok(url.clone()),
                token: now,
            }))
        }))
    }

    /// MOD-158 D1: removes the `qdrant_url` row whose token is `expected`: `Applied(None)`, or
    /// `Stale(current)` (blueprint P-4).
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s.
    pub async fn clear_qdrant_url(
        &self,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        Ok(self.write(|state| {
            let current = state.qdrant_url();
            if current.as_ref().map(|row| row.token) != Some(expected) {
                return CasOutcome::Stale(current);
            }
            state.app_settings.remove(QDRANT_URL_KEY);
            CasOutcome::Applied(None)
        }))
    }

    /// Replaces one project's `settings` blob without validation. **Tests only** — same reason as
    /// [`set_app_setting`](Self::set_app_setting): no seam writer reaches `project.settings`
    /// (`update_project` never touches the column), and a harness built on a finished store
    /// cannot rebuild it to plant, say, a `judge_agent_id` (plan D69).
    ///
    /// A project that is not there is left alone, as a no-op.
    pub fn set_project_settings(&self, project: ProjectId, settings: Value) {
        let now = self.now();
        self.write(|state| {
            if let Some(row) = state.projects.get_mut(&project) {
                row.settings = settings;
                row.updated_at = now;
            }
        });
    }

    /// Plants `project.secret_provider` and `project.secret_scope` without validation. **Tests
    /// only**, like [`set_project_settings`](Self::set_project_settings): the validated writer is
    /// `update_project`'s `secret` (MOD-10 M4); this stays the tests' unvalidated planter. A
    /// project that is not there is left alone.
    pub fn set_project_secret_columns(
        &self,
        project: ProjectId,
        provider: Option<&str>,
        scope: Option<&str>,
    ) {
        let now = self.now();
        self.write(|state| {
            if let Some(row) = state.projects.get_mut(&project) {
                row.secret_provider = provider.map(str::to_owned);
                row.secret_scope = scope.map(str::to_owned);
                row.updated_at = now;
            }
        });
    }

    /// One `item_kind` row, or `None` when no row has that id.
    ///
    /// The prompt's `{{item}}` section names the kind, and `item` carries only `kind_id`; `§6.1`
    /// returns the kind nowhere, so the assembler's caller reads it here.
    ///
    /// # Errors
    ///
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn item_kind(&self, id: ItemKindId) -> Result<Option<ItemKind>> {
        Ok(self.read(|state| state.kinds.get(&id).cloned()))
    }

    // ---- MOD-4 milestone 1: the eleven inherent reads of ANA-2 §8 ------------------------------
    //
    // Inherent rather than [`ReadStore`] methods for the reason [`MemStore::agents`] is: none of
    // `step_graph`, `step_graph_phase`, `phase_agent`, `prompt_template`, `agent_box`, `box`,
    // `repo_box_path` or `app_setting` is mirrored, so no offline backend could answer them and
    // `Backend` dispatches with a `match self` (plan D1, blueprint F-N). The five §8 names that
    // already existed — `agents`, `app_settings`, `item_kind`, `phases`, `repos` — are not
    // repeated here.

    /// One `step_graph` row, or `None`.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn step_graph(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        Ok(self.read(|state| state.graphs.get(&id).cloned()))
    }

    /// A phase's candidate agents in `position` order: the rows
    /// [`WriteStore::create_phase_agents`] wrote (MOD-37 R-6). The fixture seeds none, and the
    /// snapshot builder falls back to `project.settings.default_agent_id` when a phase has no
    /// candidate.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        Ok(self.read(|state| state.phase_agents_of(phase)))
    }

    /// One `prompt_template` by `(project, name)`: the pinned `version` when there is one, else
    /// the highest. `None` when the pin cannot be honoured, which is
    /// [`Binding::version_in_force`]'s rule for the same shape of question.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        Ok(self.read(|state| {
            state
                .templates
                .iter()
                .filter(|row| row.project_id == project && row.name == name)
                .filter(|row| version.is_none_or(|want| row.version == want))
                .max_by_key(|row| row.version)
                .cloned()
        }))
    }

    /// The graph an item runs under — its own `step_graph_id`, else its kind's default — with the
    /// phases in `position` order (ANA-2 §8). `None` when the item, its kind or the graph is gone.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        Ok(self.read(|state| state.resolve_graph(item)))
    }

    /// MOD-143 S8: one graph by id, as [`Self::resolve_graph`] reads it after its graph-id lookup.
    /// `None` when the graph is gone.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        Ok(self.read(|state| state.resolve_graph_by_id(graph)))
    }

    /// Every `agent_box` row of one box, in `agent_id` byte order.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        Ok(self.read(|state| {
            let mut rows: Vec<AgentBox> = state
                .agent_boxes
                .values()
                .filter(|row| row.box_id == box_id)
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.agent_id);
            rows
        }))
    }

    /// One whole `box` row, unlike [`MemStore::box_info`]'s top-bar projection: the admission of
    /// §4.7 needs `settings`, and `R-ORCH-10`'s matching needs both tag lists.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        Ok(self.read(|state| state.boxes.get(&id).cloned()))
    }

    /// Every repo checkout path on one box, in `repo_id` byte order (`R-BOX-4`).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        Ok(self.read(|state| {
            let mut rows: Vec<RepoBoxPath> = state
                .repo_box_paths
                .iter()
                .filter(|row| row.box_id == box_id)
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.repo_id);
            rows
        }))
    }

    /// The scope's ready items this box can actually take: §7.4's store-side half, then
    /// `R-ORCH-10`'s capability half — `required_tags` must be a subset of the box's
    /// `probed_tags ∪ declared_tags`. In queue order: `priority DESC, created_at, id` (MOD-12 D4,
    /// ANA-2 criterion 22).
    ///
    /// The capability half lives here rather than in [`ItemFilter`] because the filter's `tags`
    /// conjunct is the caller's own vocabulary; this one is the machine's, and MOD-4 is the first
    /// caller that has a box to match against.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        Ok(self.read(|state| {
            let capabilities = state.box_capabilities(box_id);
            let mut rows: Vec<ItemSummary> = state
                .item_summaries(
                    scope,
                    &ItemFilter {
                        ready: Some(true),
                        ..ItemFilter::default()
                    },
                )
                .into_iter()
                .filter(|row| {
                    row.required_tags
                        .iter()
                        .all(|tag| capabilities.contains(tag))
                })
                .collect();
            // `ItemId`'s `Ord` is uuid byte order, which is Postgres' uuid order.
            rows.sort_by_cached_key(|row| {
                let item = state.items.get(&row.id);
                (
                    core::cmp::Reverse(item.map_or(row.priority, |item| item.priority)),
                    item.map(|item| item.created_at),
                    row.id,
                )
            });
            rows
        }))
    }

    /// The `required_tags` of one item the box has neither probed nor declared, in byte order:
    /// what the Backlog renders beside an item it cannot start here (`R-ORCH-10`).
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown item (`"item"`) or box (`"box"`), the item looked
    /// up first.
    pub async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        self.read(|state| {
            let required = state.require_item(item)?.required_tags.clone();
            if !state.boxes.contains_key(&box_id) {
                return Err(StoreError::NotFound {
                    entity: "box",
                    id: box_id.to_string(),
                });
            }
            Ok(state.missing_for(&required, box_id))
        })
    }

    /// MOD-12 M3 review R1 M2: [`missing_tags`](MemStore::missing_tags) for many items in one
    /// read, keyed by item: each known item maps to exactly what `missing_tags` answers for it
    /// (empty when the box covers every tag). An unknown item, which `missing_tags` refuses, is
    /// left out, so one item deleted under the queue overlay costs only its own row.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] `{ entity: "box" }` for an unknown box.
    pub async fn missing_tags_of(
        &self,
        items: &[ItemId],
        box_id: BoxId,
    ) -> Result<BTreeMap<ItemId, Vec<String>>> {
        self.read(|state| {
            if !state.boxes.contains_key(&box_id) {
                return Err(StoreError::NotFound {
                    entity: "box",
                    id: box_id.to_string(),
                });
            }
            Ok(items
                .iter()
                .filter_map(|id| {
                    let item = state.items.get(id)?;
                    Some((*id, state.missing_for(&item.required_tags, box_id)))
                })
                .collect())
        })
    }

    /// How many runs hold a slot on one box: §4.7's admission count, which is `running` and
    /// `awaiting_approval` and **not** `queued` — a queued run occupies nothing yet.
    ///
    /// Distinct from [`MemStore::active_runs`], which counts a scope's live runs for the top bar
    /// and does count `queued`.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Ok(self.read(|state| {
            state
                .runs
                .values()
                .filter(|row| {
                    row.executing_box_id == Some(box_id)
                        && matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval)
                })
                .count()
        }))
    }

    /// The `queued` runs this box drives, `(id, queued_at)` by `(queued_at, id)` (MOD-41 plan
    /// D11; MOD-130 M3 D8: keyed on [`Run::driver`], so a child-box run is its driver's).
    /// `RunId`'s `Ord` is uuid byte order, which is Postgres' uuid order. MOD-125 M2 D8: less the
    /// queued runs of a stopped workspace (they hold no slot and cannot be claimed until the
    /// resume).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        Ok(self.read(|state| {
            let mut rows: Vec<(RunId, DateTime<Utc>)> = state
                .runs
                .values()
                .filter(|row| {
                    row.driver() == box_id
                        && row.status == RunStatus::Queued
                        // MOD-125 M2 D8: a stopped workspace's queued run takes no free slot and
                        // is not re-claimed every sweep; it reappears at the resume.
                        && row
                            .workspace_id
                            .is_none_or(|ws| !state.workspace_stops.contains_key(&ws))
                })
                .map(|row| (row.id, row.queued_at))
                .collect();
            rows.sort_by_key(|(id, at)| (*at, *id));
            rows
        }))
    }

    // ---- MOD-12 M1: the queue (plan D1-D9). Neither table is mirrored, so these are inherent,
    // dispatched by `Backend`; `PgStore` carries the same nine.

    /// MOD-12 D1: queue `item` on `box_id`. Idempotent: an item already queued (on any box)
    /// answers its stored entry unchanged. `at` is microsecond-truncated. `workspace` (MOD-125 D3)
    /// is recorded on a new entry. An entry already stored comes back unchanged, its workspace
    /// included. MOD-147 D8: a scope row's entry carries its workspace ([`run_workspace_for`]:
    /// `None` is filled), checked before the stored entry is answered, so a re-queue naming
    /// another workspace is refused too.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item;
    /// [`StoreError::Constraint`] for a scope row's item queued under another workspace
    /// ([`scope_row_run_workspace`]), then for an unknown box, workspace or user; an unknown
    /// workspace is [`workspace_gone`]'s sentence (MOD-125 M2 D10).
    pub async fn queue_item(
        &self,
        item: ItemId,
        box_id: BoxId,
        workspace: Option<WorkspaceId>,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueEntry> {
        self.write(|state| {
            let project_id = state.require_item(item)?.project_id;
            let workspace = state.run_workspace(project_id, workspace)?;
            if let Some(stored) = state.queue_entries.get(&item) {
                return Ok(stored.clone());
            }
            if !state.boxes.contains_key(&box_id) {
                return Err(StoreError::Constraint(references_no_row(
                    "queue_entry.box_id",
                    box_id,
                    "box",
                )));
            }
            if let Some(workspace) = workspace
                && !state.workspaces.contains_key(&workspace)
            {
                // MOD-125 M2 D10: `fk_queue_entry_workspace`, in the readable sentence.
                return Err(StoreError::Constraint(workspace_gone()));
            }
            state.require_user(by, "queue_entry.queued_by")?;
            let entry = QueueEntry {
                item_id: item,
                project_id,
                box_id,
                workspace_id: workspace,
                position: None,
                queued_at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
                queued_by: by,
            };
            state.queue_entries.insert(item, entry.clone());
            Ok(entry)
        })
    }

    /// MOD-12 D9: `item` leaves whatever queue holds it; `false` when none did. Never touches a
    /// run.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn dequeue_item(&self, item: ItemId) -> Result<bool> {
        Ok(self.write(|state| state.queue_entries.remove(&item).is_some()))
    }

    /// MOD-12 M3 D3: moves `item` one place `to` in `box_id`'s queue, in one closure. The first
    /// move of a queue writes `position = 1..n` over every entry in the current D2 order, so an
    /// entry queued later (`None`) goes after them. `false`, writing nothing, when `item` is not
    /// in `box_id`'s queue or is already at that end. Never touches `item.priority`.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn move_queue_entry(
        &self,
        box_id: BoxId,
        item: ItemId,
        to: QueueMove,
    ) -> Result<bool> {
        Ok(self.write(|state| {
            let order: Vec<ItemId> = state
                .queue_sorted(box_id)
                .iter()
                .map(|entry| entry.item_id)
                .collect();
            let Some(moved) = moved_order(&order, item, to) else {
                return false;
            };
            for (position, id) in (1..).zip(moved) {
                if let Some(entry) = state.queue_entries.get_mut(&id) {
                    entry.position = Some(position);
                }
            }
            true
        }))
    }

    /// MOD-12 D4, M3 D2: `box_id`'s queue entries in queue order, `position NULLS LAST, priority
    /// DESC, created_at, id`: `admission_order`'s order over every entry, ready or not.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        Ok(self.read(|state| state.queue_sorted(box_id)))
    }

    /// MOD-12 M3 D6: `box_id`'s entries in queue order (D2), each with its item's key, title,
    /// status, priority and `created_at`, its latest graph run (target hostname, parked step), its
    /// latest note and its open `blocked_by` keys. An entry whose item is gone is skipped, as
    /// Postgres' inner join skips it.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn queue_rows(&self, box_id: BoxId) -> Result<Vec<QueueRow>> {
        Ok(self.read(|state| {
            state
                .queue_sorted(box_id)
                .into_iter()
                .filter_map(|entry| {
                    let item = state.items.get(&entry.item_id)?;
                    Some(QueueRow {
                        key: item.key.clone(),
                        title: item.title.clone(),
                        status: item.status,
                        priority: item.priority,
                        created_at: item.created_at,
                        latest_run: state.latest_queue_run(item.id),
                        latest_note: state
                            .notes
                            .iter()
                            .filter(|note| note.item_id == item.id)
                            .max_by_key(|note| (note.created_at, note.id))
                            .map(|note| note.body.clone()),
                        open_blockers: state.open_blocker_keys(item.id),
                        latest_run_status: state.latest_run_status(item.id),
                        latest_run_landing: state.latest_run_landing(item.id),
                        entry,
                    })
                })
                .collect()
        }))
    }

    /// MOD-12 D2: resume — the open batch of `box_id`, opened now under a fresh `BatchId` unless
    /// one is already open (idempotent; two racing resumes answer the same row).
    ///
    /// # Errors
    /// [`StoreError::Constraint`] for an unknown box or user.
    pub async fn open_batch(
        &self,
        box_id: BoxId,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueBatch> {
        self.write(|state| {
            if let Some(open) = state.open_batch_of(box_id) {
                return Ok(open.clone());
            }
            if !state.boxes.contains_key(&box_id) {
                return Err(StoreError::Constraint(references_no_row(
                    "queue_batch.box_id",
                    box_id,
                    "box",
                )));
            }
            state.require_user(by, "queue_batch.opened_by")?;
            let batch = QueueBatch {
                id: BatchId::new(),
                box_id,
                opened_at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
                opened_by: by,
                closed_at: None,
                closed_reason: None,
            };
            state.queue_batches.insert(batch.id, batch.clone());
            Ok(batch)
        })
    }

    /// MOD-12 D2: `box_id`'s open batch, if any: whether its queue runs.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        Ok(self.read(|state| state.open_batch_of(box_id).cloned()))
    }

    /// MOD-12 M3 review R1 L4: `box_id`'s most recently closed batch, by `(closed_at, id)`,
    /// whatever is open now; `None` before any closed. Its `closed_reason` tells the queue
    /// overlay's header why a queue the user resumed reads paused again (a stall's drain).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn last_closed_batch(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        Ok(self.read(|state| {
            state
                .queue_batches
                .values()
                .filter(|batch| batch.box_id == box_id)
                .filter_map(|batch| batch.closed_at.map(|closed| (closed, batch)))
                .max_by_key(|(closed, batch)| (*closed, batch.id))
                .map(|(_, batch)| batch.clone())
        }))
    }

    /// MOD-12 D2, D3: close `box_id`'s open batch with `reason`; `None` when none was open.
    ///
    /// In the same closure every run of the batch still `queued` is cancelled through
    /// `State::finish_run`, so the item's state falls back to its previous run (MOD-144) and its
    /// queue entry stays (review H2): a pause stops the runs nobody has claimed yet. A `drained`
    /// close finds none.
    ///
    /// # Errors
    /// Never in practice: a `queued` run always cancels. The signature matches `PgStore`'s so
    /// `Backend` can dispatch over both.
    pub async fn close_batch(
        &self,
        box_id: BoxId,
        reason: BatchClose,
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        let now = self.now();
        self.write(|state| {
            let Some(id) = state.open_batch_of(box_id).map(|batch| batch.id) else {
                return Ok(None);
            };
            let stamp = at.trunc_subsecs(TIMESTAMPTZ_DIGITS);
            let mut waiting: Vec<&Run> = state
                .run_batches
                .iter()
                .filter(|(_, of)| **of == id)
                .filter_map(|(run, _)| state.runs.get(run))
                .filter(|row| row.status == RunStatus::Queued)
                .collect();
            waiting.sort_by_key(|row| (row.queued_at, row.id));
            let waiting: Vec<RunId> = waiting.into_iter().map(|row| row.id).collect();
            for run in waiting {
                state.finish_run(run, RunStatus::Cancelled, None, stamp, now)?;
            }
            Ok(state.queue_batches.get_mut(&id).map(|batch| {
                batch.closed_at = Some(stamp);
                batch.closed_reason = Some(reason);
                batch.clone()
            }))
        })
    }

    /// MOD-12 D3 (review M1), M3 D4 (L4): the runner's close of exactly `batch`, only while it is
    /// open and no run of its own is live (`queued`, `running`, `awaiting_approval` or, MOD-125
    /// D2, `stopped`). The entries the runner read do not keep it open: it calls this when
    /// nothing is admissible (an empty queue, or a stalled one). An entry it did not read does
    /// (review R1 L2): `seen` is the items of the entries it read (empty when it read none),
    /// and an entry of the box for any other item
    /// means an item may be ready that the runner never judged. The check is by item, not by
    /// `queued_at`, which is the queuing client's clock and not commit order. The re-check is one
    /// closure, as `PgStore`'s is the UPDATE's own `WHERE`, so a resume
    /// that opened a new batch after the runner's reads is never closed by it, and a run that
    /// committed before the close keeps the batch open. `None` when it did not close.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        Ok(self.write(|state| {
            let row = state.queue_batches.get(&batch)?;
            if row.closed_at.is_some()
                || state
                    .run_batches
                    .iter()
                    .filter(|(_, of)| **of == batch)
                    .filter_map(|(run, _)| state.runs.get(run))
                    .any(|row| row.status.is_active())
                || state
                    .queue_entries
                    .values()
                    .any(|entry| entry.box_id == row.box_id && !seen.contains(&entry.item_id))
            {
                return None;
            }
            let row = state.queue_batches.get_mut(&batch)?;
            row.closed_at = Some(at.trunc_subsecs(TIMESTAMPTZ_DIGITS));
            row.closed_reason = Some(BatchClose::Drained);
            Some(row.clone())
        }))
    }

    /// MOD-12 D3, MOD-144: drop `box_id`'s entries whose item is closed or finished (latest
    /// graph run `done`); how many went.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        Ok(self.write(|state| {
            let finished: BTreeSet<ItemId> = state
                .queue_entries
                .iter()
                .filter(|(_, entry)| entry.box_id == box_id)
                .filter_map(|(item, _)| state.items.get(item))
                .filter(|row| {
                    row.status == Status::Closed
                        || state.latest_run_status(row.id) == Some(RunStatus::Done)
                })
                .map(|row| row.id)
                .collect();
            let before = state.queue_entries.len();
            state
                .queue_entries
                .retain(|item, entry| entry.box_id != box_id || !finished.contains(item));
            rows(before - state.queue_entries.len())
        }))
    }

    /// MOD-12 D3, D9: the runs admitted under `batch`, `(id, status)` by `(queued_at, id)`.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn batch_runs(&self, batch: BatchId) -> Result<Vec<(RunId, RunStatus)>> {
        Ok(self.read(|state| {
            let mut runs: Vec<&Run> = state
                .run_batches
                .iter()
                .filter(|(_, of)| **of == batch)
                .filter_map(|(run, _)| state.runs.get(run))
                .collect();
            runs.sort_by_key(|row| (row.queued_at, row.id));
            runs.into_iter().map(|row| (row.id, row.status)).collect()
        }))
    }

    /// MOD-12 (review H1): the items with a `cancelled` run under `batch`, in uuid order (`ItemId`'s
    /// `Ord`, Postgres' uuid order). The queue runner admits none of them again under that batch.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        Ok(self.read(|state| {
            let items: BTreeSet<ItemId> = state
                .run_batches
                .iter()
                .filter(|(_, of)| **of == batch)
                .filter_map(|(run, _)| state.runs.get(run))
                .filter(|row| row.status == RunStatus::Cancelled)
                .filter_map(|row| row.item_id)
                .collect();
            items.into_iter().collect()
        }))
    }

    /// MOD-12 M2 D1: `Σ run_step.usage["cost_micros"]` over the steps of every run admitted under
    /// `batch`; `None` when no step reports an integer cost. Computed, never stored (ANA-2 §4.10).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        Ok(self.read(|state| state.batch_spend(batch)))
    }

    /// MOD-12 M2 D5: the batch `run` was admitted under, with [`MemStore::batch_spend`] of it;
    /// `None` for a manual or chat run, and for an unknown run.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s.
    pub async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        Ok(self.read(|state| {
            state
                .run_batches
                .get(&run)
                .map(|batch| (*batch, state.batch_spend(*batch)))
        }))
    }

    /// MOD-112 M1 D2: [`WorkerStore::read_reach`](crate::store::WorkerStore::read_reach) over
    /// the state's workspaces, scope rows and `workspace_project` rows.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] (`entity: "project"`) when no project has the id `home`.
    pub async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<crate::model::ReadReach> {
        self.read(|state| state.read_reach(home, workspace))
    }

    /// MOD-112 M1 D3, D4: [`WorkerStore::item_text_matches`](crate::store::WorkerStore::item_text_matches):
    /// the items of `projects` whose key, title or body holds `needle`, Unicode case-folded.
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s.
    pub async fn item_text_matches(
        &self,
        projects: &[ProjectId],
        needle: &str,
    ) -> Result<Vec<ItemId>> {
        let needle = needle.to_lowercase();
        Ok(self.read(|state| {
            state
                .items
                .values()
                .filter(|item| projects.contains(&item.project_id))
                .filter(|item| {
                    item.key.to_lowercase().contains(&needle)
                        || item.title.to_lowercase().contains(&needle)
                        || item.body.to_lowercase().contains(&needle)
                })
                .map(|item| item.id)
                .collect()
        }))
    }

    /// MOD-12 D6: `claim_run`'s slot count — `running` runs executing on `box_id`, **not**
    /// `awaiting_approval` (that is [`MemStore::active_runs_on_box`]).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Ok(self.read(|state| {
            state
                .runs
                .values()
                .filter(|row| {
                    row.executing_box_id == Some(box_id) && row.status == RunStatus::Running
                })
                .count()
        }))
    }

    /// Every active run whose `repo_scope` intersects `scope`, in `queued_at` order: what §4.7's
    /// overlap refusal names. An empty `scope` intersects nothing (hazard H-10).
    ///
    /// # Errors
    /// Never; the signature matches `PgStore`'s so `Backend` can dispatch over both.
    pub async fn overlapping_runs(&self, scope: &[RepoId]) -> Result<Vec<Run>> {
        Ok(self.read(|state| {
            let mut rows: Vec<Run> = state
                .runs
                .values()
                .filter(|row| {
                    row.status.is_active() && row.repo_scope.iter().any(|repo| scope.contains(repo))
                })
                .cloned()
                .collect();
            rows.sort_by_key(|row| (row.queued_at, row.id));
            rows
        }))
    }

    /// Takes the read lock, runs `f`, drops the guard and returns `f`'s owned result.
    ///
    /// A poisoned lock is recovered rather than propagated: `State` mutations are infallible map
    /// inserts, so an unrelated panic must not take the store down for the rest of the process.
    pub(super) fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let guard = self.state.read().unwrap_or_else(PoisonError::into_inner);
        f(&guard)
    }

    /// Takes the write lock, runs `f`, drops the guard and returns `f`'s owned result.
    ///
    /// MOD-122 M3 plan D2 (blueprint F5): every mutation passes here, so this is the activity
    /// writer's one hook. The statuses are snapshotted before `f` and diffed after it, under the
    /// same guard, and the events the write owes are appended there ([`State::record_activity`]).
    /// `now` is read before the lock: [`MemClock`] takes none.
    pub(super) fn write<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let now = self.now();
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let before = guard.status_snapshot();
        let r = f(&mut guard);
        guard.record_activity(&before, now);
        r
    }

    /// MOD-47 M4 D8: the sink [`RecorderStore::live_sink`] answers on this store and every clone,
    /// or none. A test seam: the engine test that checks what the recorder offers uses it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_live_sink(&self, sink: Option<Arc<dyn crate::model::LiveSink>>) {
        *self
            .live_sink
            .write()
            .unwrap_or_else(PoisonError::into_inner) = sink;
    }

    /// The sink [`MemStore::set_live_sink`] set.
    pub(crate) fn live_sink_handle(&self) -> Option<Arc<dyn crate::model::LiveSink>> {
        self.live_sink
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// MOD-4 plan D152: `on` makes the write `fault` names answer [`StoreError::Unreachable`]
    /// before it touches any state, on this store and every clone of it, until a call with
    /// `on == false` switches it off. A test seam; see [`MemFault`].
    #[cfg(feature = "test-support")]
    pub fn set_fault(&self, fault: MemFault, on: bool) {
        let mut faults = self.faults.write().unwrap_or_else(PoisonError::into_inner);
        if on {
            faults.insert(fault);
        } else {
            faults.remove(&fault);
        }
    }

    /// MOD-122 M3 plan D1: appends `event` to the feed as this store's user's (the earliest
    /// `app_user`, or the nil id in an empty store), with the next id and this handle's "now";
    /// answers the id. Seeds rows for UI tests only: no product path appends an event (plan D2).
    #[cfg(feature = "test-support")]
    pub fn push_activity(&self, event: ActivityEvent) -> i64 {
        // Both before the write lock: `this_user` takes the read lock.
        let user = self
            .this_user()
            .unwrap_or_else(|| UserId::from_uuid(Uuid::nil()));
        let now = self.now();
        self.write(|state| state.push_activity(user, event, now))
    }

    /// This handle, reading `clock` for every stamp and every lease comparison it makes (MOD-40
    /// plan D10, D11). The rows and the fault switches stay shared with every clone; the clock is
    /// this handle's alone.
    ///
    /// A frozen clock stamps every write with one instant, so a compare-and-set on `updated_at`
    /// cannot tell two edits made at it apart: a case that checks a spent token moves the clock
    /// between the two edits (blueprint F-42).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = MemClock(Some(clock));
        self
    }

    /// A handle on the same rows whose clock is a `TestClock` frozen at `now`: a second
    /// process's view, for a case that stages a stranger at another instant than its own clock
    /// (MOD-40 blueprint B24).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn handle_at(&self, now: DateTime<Utc>) -> Self {
        self.clone().with_clock(Arc::new(TestClock::at(now)))
    }

    /// Every `step_permission` row, in id order (MOD-42 blueprint B-21): for tests that must see
    /// rows no trait method lists (stale, cancelled, another item's).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn relay_rows(&self) -> Vec<StepPermission> {
        self.read(|state| state.permissions.values().map(|p| p.row.clone()).collect())
    }

    /// Every `run_command` row, in id order (MOD-42 blueprint B-21).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn command_rows(&self) -> Vec<RunCommand> {
        self.read(|state| state.run_commands.values().cloned().collect())
    }

    /// Every `queue_batch` row, open or closed, in id order (MOD-12 blueprint C.5): no store
    /// method reads a closed batch back, so a test that checks a close's reason reads it here.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn batch_rows(&self) -> Vec<QueueBatch> {
        self.read(|state| state.queue_batches.values().cloned().collect())
    }

    /// Every `follow_up` row as the Runs pane would see it, with whether its text is still stored
    /// (MOD-70 blueprint B-1): `true` exactly while it is pending (I-5). In id order.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn follow_up_rows(&self) -> Vec<(FollowUpView, bool)> {
        self.read(|state| {
            state
                .run_commands
                .values()
                .filter_map(|row| {
                    let payload = state.follow_up_payloads.get(&row.id)?;
                    Some((
                        FollowUpView {
                            id: row.id,
                            run_id: row.run_id,
                            run_step_id: payload.run_step_id,
                            status: row.status,
                            resolution: row.resolution.clone(),
                            issued_at: row.issued_at,
                            resolved_at: row.resolved_at,
                        },
                        payload.text.is_some(),
                    ))
                })
                .collect()
        })
    }

    /// Every `follow_up_window` row, in step-id order (MOD-70 blueprint B-1).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn follow_up_windows(&self) -> Vec<FollowUpWindow> {
        self.read(|state| state.follow_up_windows.values().cloned().collect())
    }

    /// MOD-76 D4 (R-55): sets `settings[key]` on box `id`'s row, on this store and every clone
    /// of it, as no `BoxEdit` field writes it (`command_limits`). `edit_version` does not move.
    /// Whether the row exists.
    ///
    /// # Panics
    /// When the row's `settings` is neither an object nor `null` (`edit_box` refuses to write
    /// one, so only a hand-built fixture has it).
    #[cfg(feature = "test-support")]
    pub fn set_box_setting(&self, id: BoxId, key: &str, value: Value) -> bool {
        self.write(|state| {
            state
                .boxes
                .get_mut(&id)
                .map(|row| row.settings[key] = value)
                .is_some()
        })
    }

    /// MOD-43 M3 (P3): the box heartbeat, `PgStore::touch_box`'s rule on this store and every
    /// clone of it. `last_seen_at` moves to this handle's "now"; `executor_seen_at` moves with it
    /// only when `role` is the box's executor by `Executor::of`'s reading of a JSON object
    /// (a missing `executor` key is `tui`; JSON `null`, a number, a non-object blob or another
    /// case is nobody). `edit_version` and `updated_at` do not move (Postgres's trigger moves
    /// `updated_at`, which nothing keys on). Whether the row exists.
    ///
    /// Not a test seam alone (P-FC 6): the store worker's beat calls it on a Memory backend, so
    /// `--demo` never warns that its own box's executor is missing.
    pub fn touch_box(&self, id: BoxId, role: &Executor) -> bool {
        let now = self.now();
        self.write(|state| {
            let Some(row) = state.boxes.get_mut(&id) else {
                return false;
            };
            row.last_seen_at = now;
            let executes = row.settings.as_object().is_some_and(|map| {
                map.get(Executor::KEY)
                    .map_or(*role == Executor::Tui, |value| {
                        value.as_str() == Some(role.as_str())
                    })
            });
            if executes {
                state.executor_seen.insert(id, now);
            }
            true
        })
    }

    /// MOD-138 T5: replaces `run.graph_snapshot` as no writer does (a run's snapshot is frozen,
    /// `R-ORCH-11`), on this store and every clone of it; `updated_at` does not move. The v1
    /// resume fixtures rewrite a run's snapshot through it. Whether the run exists.
    #[cfg(feature = "test-support")]
    pub fn set_run_snapshot(&self, run: RunId, snapshot: Value) -> bool {
        self.write(|state| {
            state
                .runs
                .get_mut(&run)
                .map(|row| row.graph_snapshot = Some(snapshot))
                .is_some()
        })
    }

    /// MOD-130 M3 P7: sets `target.probed_at` as no writer does until MOD-44/131 probe a target,
    /// on this store and every clone of it; `updated_at` does not move. The engine tests that start
    /// a run on a child-box target make it `ready` through it. Whether the target exists.
    #[cfg(feature = "test-support")]
    pub fn set_target_probed(&self, id: TargetId, at: DateTime<Utc>) -> bool {
        self.write(|state| {
            state
                .targets
                .get_mut(&id)
                .map(|row| row.probed_at = Some(at))
                .is_some()
        })
    }

    /// This handle's "now": its injected clock, else `Utc::now()` untruncated (blueprint B21).
    pub(super) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// `Err(Unreachable)` when `fault` is switched on (plan D152), `Ok(())` otherwise.
    #[cfg(feature = "test-support")]
    pub(super) fn check_fault(&self, fault: MemFault) -> Result<()> {
        let faults = self.faults.read().unwrap_or_else(PoisonError::into_inner);
        if faults.contains(&fault) {
            return Err(StoreError::Unreachable(format!(
                "MemFault::{fault:?} is switched on"
            )));
        }
        Ok(())
    }
}
