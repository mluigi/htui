//! The `machines` topic of `auto_queue`.

use super::*;

// ---------------------------------------------------------------------------------------------
// MOD-43 M1 (D3, P10): an entry whose target is another machine, over `Backend::Memory`
// ---------------------------------------------------------------------------------------------

/// The seeded demo with a second machine, `SECOND` (the demo box's row, copied), whose box
/// settings are `settings` on both boxes, and the scripted agent ready on `SECOND` too.
async fn with_second_machine(settings: Option<serde_json::Value>) -> (Harness, BoxId) {
    let mut data = htui_core::fixtures::demo_data();
    if let Some(settings) = settings {
        for row in &mut data.boxes {
            row.settings = settings.clone();
        }
    }
    let second = BoxId::new();
    let mut row = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the demo box")
        .clone();
    row.id = second;
    row.hostname = "SECOND".to_owned();
    data.boxes.push(row);
    let h = Harness::over(MemStore::from_demo(data), Repo::None).await;
    let scripted = h
        .store
        .agents()
        .await
        .expect("the read answers")
        .into_iter()
        .find(|summary| summary.agent.name == "scripted")
        .expect("the seeded scripted row")
        .agent
        .id;
    h.store
        .upsert_agent_box(&AgentBox {
            box_id: second,
            ..ready_on_box(scripted)
        })
        .await
        .expect("the agent_box row lands on SECOND");
    (h, second)
}

/// A fresh `ANA` item of the htui project whose own target is machine `on`'s `local` target, so
/// the cascade sends its run there (MOD-43 M1, P5).
async fn mint_for(h: &Harness, on: BoxId, title: &str, priority: i16) -> ItemId {
    let target = h
        .store
        .box_target(on)
        .await
        .expect("the machine is this user's");
    h.store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_ANA,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority,
            step_graph_id: None,
            target_id: Some(target.id),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the item mints")
        .id
}

/// `run`'s row.
async fn run_row(h: &Harness, run: RunId) -> htui_core::model::Run {
    h.store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the run exists")
}

/// D3: this box's runner admits an entry whose cascade names `SECOND`'s `local` target, as an
/// `auto` run of the open batch queued for `SECOND`; this box's claim scan, sweep after sweep,
/// leaves it `queued` and unleased.
#[tokio::test]
async fn an_entry_cascaded_to_another_box_is_admitted_here_and_queued_for_it() {
    let (h, second) = with_second_machine(None).await;
    h.parts.open();
    let item = mint_for(&h, second, "remote", 0).await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    let run = h.only_run(item).await;
    assert_eq!(run.mode, RunMode::Auto);
    assert!(
        h.admitted_under(item, batch).await,
        "the run carries the batch"
    );
    h.sweep(&mut runtime).await;
    let row = run_row(&h, run.id).await;
    assert_eq!(
        (
            row.status,
            row.target_box_id,
            row.executing_box_id,
            row.lease_box_id
        ),
        (RunStatus::Queued, second, None, None),
        "queued for SECOND, and this box's claim scan left it there"
    );
    assert_eq!(row.driver(), second);
}

/// D3: a run queued for `SECOND` holds no slot here. With one slot, the first sweep admits only
/// the remote entry (each admission counts against the sweep's free slots); the next sweep still
/// finds the slot free and admits the local entry.
#[tokio::test]
async fn a_run_queued_for_another_box_holds_no_slot_here() {
    let (h, second) = with_second_machine(Some(json!({ "max_concurrent_items": 1 }))).await;
    h.parts.open();
    let remote = mint_for(&h, second, "remote", 1).await;
    let local = mint_ana(&h.store, "local", 0).await;
    h.queue(remote).await;
    h.queue(local).await;
    h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    assert_eq!(h.only_run(remote).await.status, RunStatus::Queued);
    assert!(
        h.runs(local).await.is_empty(),
        "the remote admission took this sweep's one free slot"
    );

    h.sweep(&mut runtime).await;
    assert_eq!(
        h.only_run(remote).await.status,
        RunStatus::Queued,
        "still SECOND's to claim"
    );
    let ran = h.only_run(local).await;
    assert_eq!(
        (ran.mode, ran.status),
        (RunMode::Auto, RunStatus::AwaitingApproval),
        "the local entry was admitted and walked to verdict here"
    );
}

/// D3: the batch stays open while its run on `SECOND` is live, queued or running there, and
/// closes once `SECOND` finishes it. `SECOND`'s claim and finish go straight through
/// [`WorkerStore`](htui_core::store::WorkerStore), standing in for its executor.
#[tokio::test]
async fn a_batch_stays_open_while_its_run_on_another_box_is_live() {
    let (h, second) = with_second_machine(None).await;
    h.parts.open();
    let item = mint_for(&h, second, "remote", 0).await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    let run = h.only_run(item).await.id;
    h.sweep(&mut runtime).await;
    assert_eq!(
        open_batch(&h).await,
        Some(batch),
        "nothing is admissible, but the batch's run is queued on SECOND"
    );

    let claimed = htui_core::store::WorkerStore::claim_run(
        &h.store,
        run,
        second,
        Uuid::now_v7(),
        Utc::now(),
        TimeDelta::minutes(5),
    )
    .await
    .expect("the claim answers");
    assert_eq!(claimed, Claim::Admitted, "SECOND claims its run");
    h.sweep(&mut runtime).await;
    assert_eq!(
        (open_batch(&h).await, run_row(&h, run).await.status),
        (Some(batch), RunStatus::Running),
        "the batch's run is running on SECOND"
    );

    htui_core::store::WorkerStore::finish_run(&h.store, run, RunStatus::Done, None, Utc::now())
        .await
        .expect("SECOND finishes its run");
    h.sweep(&mut runtime).await;
    assert_eq!(
        open_batch(&h).await,
        None,
        "the batch's last run ended on SECOND, so it drained"
    );
    assert_eq!(
        h.store.batch_runs(batch).await.expect("the read answers"),
        vec![(run, RunStatus::Done)],
        "the batch kept its one run"
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-44 M3 (P46): an entry is judged on its own target box's tags
// ---------------------------------------------------------------------------------------------

/// Sets box `id`'s declared tags to `tags` at its current edit version.
async fn declare(h: &Harness, id: BoxId, tags: &[&str]) {
    let row = h
        .store
        .boxes()
        .await
        .expect("the read answers")
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is the user's")
        .row;
    let outcome = h
        .store
        .edit_box(
            id,
            row.edit_version,
            BoxEdit {
                declared_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the box accepts the edit");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// A probed `docker` target bound to a new child box of the demo box, named by the htui
/// project's target level, with the scripted agent ready on the child. The demo box declares
/// `here` and `docker` (beside its probed `rust`, `msvc`, `cmake`) and the child declares
/// `child`. Answers the child.
async fn docker_child(h: &Harness, here: &[&str], child: &[&str]) -> BoxId {
    let target = h
        .store
        .create_target(htui_core::model::NewTarget {
            id: htui_core::model::TargetId::new(),
            name: "child docker".to_owned(),
            kind: htui_core::model::TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("the target is created");
    let child_box = BoxId::new();
    h.store
        .attach_child_box(htui_core::model::NewChildBox {
            id: child_box,
            parent: ids::BOX,
            hostname: "child-box".to_owned(),
            target: target.id,
        })
        .await
        .expect("the demo box takes a child");
    assert!(
        h.store.set_target_probed(target.id, Utc::now()),
        "the target exists"
    );
    // The host of a `docker` target has `docker` (the target is `unreachable` otherwise).
    let here: Vec<&str> = here.iter().copied().chain(["docker"]).collect();
    declare(h, ids::BOX, &here).await;
    declare(h, child_box, child).await;
    let scripted = h
        .store
        .agents()
        .await
        .expect("the read answers")
        .into_iter()
        .find(|summary| summary.agent.name == "scripted")
        .expect("the seeded scripted row")
        .agent
        .id;
    h.store
        .upsert_agent_box(&AgentBox {
            box_id: child_box,
            ..ready_on_box(scripted)
        })
        .await
        .expect("the agent_box row lands on the child");
    let project = h
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("the read answers")
        .expect("the project exists");
    let set = h
        .store
        .set_project_target(ids::PROJECT_HTUI, project.updated_at, Some(target.id))
        .await
        .expect("the project accepts the target");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
    child_box
}

/// P46: an entry whose project names a `docker` target whose child has `gpu`, which this box has
/// not, is admitted, as a run on the child.
#[tokio::test]
async fn an_entry_needing_a_tag_only_its_docker_child_has_is_admitted() {
    let h = Harness::open().await;
    let child = docker_child(&h, &[], &["gpu"]).await;
    let item = mint(&h.store, "gpu", 0, vec!["gpu".to_owned()]).await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    assert!(
        h.admitted_under(item, batch).await,
        "the child has the tag: {:?}",
        h.runs(item).await
    );
    assert_eq!(
        run_row(&h, h.only_run(item).await.id).await.target_box_id,
        child
    );
}

/// P46: an entry whose `docker` child lacks `gpu`, while this box has it, is not ready: it waits
/// `open` and unnoted, and the next entry is admitted in the same sweep.
#[tokio::test]
async fn an_entry_whose_docker_child_lacks_a_tag_waits_unblocked() {
    let h = Harness::open().await;
    docker_child(&h, &["gpu"], &[]).await;
    let gpu = mint(&h.store, "gpu", 5, vec!["gpu".to_owned()]).await;
    let plain = mint_ana(&h.store, "plain", 0).await;
    h.queue(gpu).await;
    h.queue(plain).await;
    let notes = h.store.notes(gpu).await.expect("the read answers").len();
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    assert!(h.runs(gpu).await.is_empty(), "{:?}", h.runs(gpu).await);
    assert_eq!(h.status(gpu).await, Status::Open);
    assert_eq!(
        h.store.notes(gpu).await.expect("the read answers").len(),
        notes,
        "no note"
    );
    assert!(
        h.admitted_under(plain, batch).await,
        "the next entry is admitted"
    );
}

/// P46, MOD-43 M1 Q2: an entry cascaded to another machine's `local` target is judged on that
/// machine's tags: `SECOND` has `gpu`, this box has not, and the entry is admitted for `SECOND`.
#[tokio::test]
async fn an_entry_cascaded_to_another_machine_is_judged_on_its_tags() {
    let (h, second) = with_second_machine(None).await;
    h.parts.open();
    declare(&h, ids::BOX, &[]).await;
    declare(&h, second, &["gpu"]).await;
    let item = mint_for(&h, second, "remote gpu", 0).await;
    patch_item(
        &h,
        item,
        htui_core::model::ItemPatch {
            required_tags: Some(vec!["gpu".to_owned()]),
            ..htui_core::model::ItemPatch::default()
        },
    )
    .await;
    h.queue(item).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    assert!(
        h.admitted_under(item, batch).await,
        "SECOND has the tag: {:?}",
        h.runs(item).await
    );
    let run = run_row(&h, h.only_run(item).await.id).await;
    assert_eq!((run.status, run.target_box_id), (RunStatus::Queued, second));
}

/// M3 review R1 E-C4: the swapped case: this box has `gpu`, `SECOND` has not, and the entry
/// cascaded to `SECOND` is not ready: it waits `open` and unrun.
#[tokio::test]
async fn an_entry_cascaded_to_a_machine_lacking_its_tag_waits() {
    let (h, second) = with_second_machine(None).await;
    h.parts.open();
    declare(&h, ids::BOX, &["gpu"]).await;
    declare(&h, second, &[]).await;
    let item = mint_for(&h, second, "remote gpu", 0).await;
    patch_item(
        &h,
        item,
        htui_core::model::ItemPatch {
            required_tags: Some(vec!["gpu".to_owned()]),
            ..htui_core::model::ItemPatch::default()
        },
    )
    .await;
    h.queue(item).await;
    h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;

    assert!(h.runs(item).await.is_empty(), "{:?}", h.runs(item).await);
    assert_eq!(h.status(item).await, Status::Open);
}

/// Applies `patch` to `item` at its current version, as its author.
async fn patch_item(h: &Harness, item: ItemId, patch: htui_core::model::ItemPatch) {
    let row = h
        .store
        .item(item)
        .await
        .expect("the read answers")
        .expect("the item exists");
    h.store
        .update_item(
            item,
            row.version,
            htui_core::model::ItemPatch {
                author_id: row.created_by,
                reason: "a queue case's edit".to_owned(),
                ..patch
            },
        )
        .await
        .expect("the item's version is current");
}

/// [`HostGraphs`](htui_worker::HostGraphs) over `Backend::Memory`, except that `gone`'s graph
/// does not resolve: the one per-item failure of the cascade after its item read that the
/// store's integrity checks leave a test to reach.
struct GraphGone {
    inner: htui_worker::HostGraphs<Backend>,
    gone: ItemId,
}

/// M3 review R1 E-L2: an entry whose cascade fails once its row is read (here, its graph does
/// not resolve) is judged on this box and keeps its place in `ready_items`' order
/// (`priority DESC, created_at, id`) beside an entry placed on another box.
#[tokio::test]
async fn an_entry_whose_target_does_not_resolve_keeps_its_place() {
    let h = Harness::open().await;
    let child = docker_child(&h, &["gpu"], &["cuda"]).await;
    let on_child = mint(&h.store, "cuda on the child", 0, vec!["cuda".to_owned()]).await;
    let plain = mint_ana(&h.store, "plain", 0).await;
    let gone = mint(&h.store, "its graph is gone", 0, vec!["gpu".to_owned()]).await;
    let backend = Backend::memory(h.store.clone());
    let app = h.store.app_settings().await.expect("the read answers");
    let scope = htui_core::model::Scope {
        workspace_id: htui_core::model::WorkspaceId::default(),
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let placed = htui_orch::target::resolve::ready_on_targets(
        &backend,
        &GraphGone {
            inner: htui_worker::HostGraphs(backend.clone()),
            gone,
        },
        &app,
        ids::BOX,
        &scope,
        &[(on_child, None), (plain, None), (gone, None)],
    )
    .await
    .expect("the reads answer");

    assert_eq!(
        (placed.boxes[&on_child], placed.boxes[&gone]),
        (child, ids::BOX)
    );
    assert_eq!(
        placed.ready.iter().map(|row| row.id).collect::<Vec<_>>(),
        [on_child, plain, gone],
        "the store's order: {:?}",
        placed.ready
    );
}

impl htui_orch::graph::GraphSource for GraphGone {
    async fn resolve_graph(
        &self,
        item: ItemId,
    ) -> htui_core::store::Result<Option<htui_core::model::ResolvedGraph>> {
        if item == self.gone {
            return Ok(None);
        }
        self.inner.resolve_graph(item).await
    }

    async fn resolve_graph_by_id(
        &self,
        graph: StepGraphId,
    ) -> htui_core::store::Result<Option<htui_core::model::ResolvedGraph>> {
        self.inner.resolve_graph_by_id(graph).await
    }

    async fn phase_agents(
        &self,
        phase: PhaseId,
    ) -> htui_core::store::Result<Vec<htui_core::model::PhaseAgent>> {
        self.inner.phase_agents(phase).await
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> htui_core::store::Result<Option<htui_core::model::PromptTemplate>> {
        self.inner.prompt_template(project, name, version).await
    }

    async fn agent(&self, id: AgentId) -> htui_core::store::Result<Option<Agent>> {
        self.inner.agent(id).await
    }

    async fn agent_boxes(&self, box_id: BoxId) -> htui_core::store::Result<Vec<AgentBox>> {
        self.inner.agent_boxes(box_id).await
    }

    async fn bound_skills(
        &self,
        scope: htui_core::model::ResolveScope,
    ) -> htui_core::store::Result<Vec<htui_core::model::BoundSkill>> {
        self.inner.bound_skills(scope).await
    }

    async fn bound_mcp_servers(
        &self,
        scope: htui_core::model::ResolveScope,
    ) -> htui_core::store::Result<Vec<htui_core::model::BoundMcp>> {
        self.inner.bound_mcp_servers(scope).await
    }

    async fn bound_commands(
        &self,
        scope: htui_core::model::ResolveScope,
    ) -> htui_core::store::Result<Vec<htui_core::model::BoundCommand>> {
        self.inner.bound_commands(scope).await
    }

    async fn bound_env_presets(
        &self,
        scope: htui_core::model::ResolveScope,
    ) -> htui_core::store::Result<Vec<htui_core::model::BoundEnvPreset>> {
        self.inner.bound_env_presets(scope).await
    }

    async fn missing_tags(
        &self,
        item: ItemId,
        box_id: BoxId,
    ) -> htui_core::store::Result<Vec<String>> {
        self.inner.missing_tags(item, box_id).await
    }

    async fn box_profile(
        &self,
        id: BoxId,
    ) -> htui_core::store::Result<Option<htui_core::model::BoxProfile>> {
        self.inner.box_profile(id).await
    }
}
