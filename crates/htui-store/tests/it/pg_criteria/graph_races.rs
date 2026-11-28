//! The `graph_races` topic of `pg_criteria`.

use super::*;

/// MOD-137 D3, blueprint F6: a graph whose owner names no row, or an override outside a project,
/// is refused in `MemStore`'s sentence, owner first, never as a raw `23503`/`23514`.
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_owner_refusal_reads_as_mem_store_words_it() {
    use htui_core::model::{GraphScope, NewStepGraph, StepGraphId};
    use htui_core::store::MemStore;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let mem = MemStore::demo();
    let new = |scope: GraphScope, is_override: bool| NewStepGraph {
        id: StepGraphId::new(),
        scope,
        name: "owned".to_owned(),
        description: String::new(),
        is_override,
    };
    let (project, workspace) = (ProjectId::new(), WorkspaceId::new());
    for (case, graph) in [
        ("unknown project", new(GraphScope::Project(project), false)),
        (
            "unknown workspace",
            new(GraphScope::Workspace(workspace), false),
        ),
        (
            "override in an unknown workspace",
            new(GraphScope::Workspace(workspace), true),
        ),
        (
            "override in a workspace",
            new(GraphScope::Workspace(ids::WORKSPACE_PLATFORM), true),
        ),
        ("override in the library", new(GraphScope::Library, true)),
    ] {
        let pg = db.store.create_step_graph(graph.clone()).await;
        let expected = mem.create_step_graph(graph).await;
        assert!(
            matches!(expected, Err(htui_core::store::StoreError::Constraint(_))),
            "{case}: MemStore refuses ({expected:?})"
        );
        assert_eq!(pg, expected, "{case}: both stores word it the same");
    }

    db.drop_db().await;
}

/// MOD-137 blueprint F7 (§T3.6): every graph-content writer bumps `revision` as the first
/// statement of its transaction, so a `replace_graph` that arrives while a phase write holds the
/// graph row waits on that row lock and, once the phase write commits, answers `Stale` (its
/// revision moved), never a deadlock (`40P01`) or a write over the other.
#[tokio::test(flavor = "multi_thread")]
async fn replace_graph_waits_for_a_concurrent_phase_write() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let review = htui_feature_phase(&db.store, "review").await;
    let before = db
        .store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("read the feature graph")
        .expect("the fixture's feature graph");
    let revision = before.graph.revision;

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "UPDATE step_graph g SET revision = g.revision + 1 FROM step_graph_phase p \
         WHERE p.id = $1 AND g.id = p.graph_id",
    )
    .bind(review.id.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing bump, graph row first");
    sqlx::query("UPDATE step_graph_phase SET gate_hard = true WHERE id = $1")
        .bind(review.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing phase write");

    let store = db.store.clone();
    let mut written = before.clone();
    written.graph.description = "never written".to_owned();
    let replacing = tokio::spawn(async move {
        store
            .replace_graph(ids::GRAPH_HTUI_FEAT, revision, written)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !replacing.is_finished(),
        "replace_graph waits on the graph row the phase write holds"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), replacing)
        .await
        .expect("replace_graph finishes once the phase write commits")
        .expect("the replace task");
    match answer {
        Ok(CasOutcome::Stale(current)) => {
            assert_eq!(
                current.graph.revision,
                revision + 1,
                "Stale carries the revision the phase write moved"
            );
            assert_eq!(
                current.graph.description, before.graph.description,
                "the stale replace wrote nothing"
            );
            assert!(
                current
                    .nodes
                    .iter()
                    .any(|node| node.phase.id == review.id && node.phase.gate_hard),
                "Stale carries the committed phase write"
            );
        }
        other => panic!("a replace behind a phase write is Stale, got {other:?}"),
    }

    db.drop_db().await;
}

/// The graph `revision` as `graph_body` reads it.
async fn graph_revision(store: &PgStore, graph: htui_core::model::StepGraphId) -> i64 {
    store
        .graph_body(graph)
        .await
        .expect("read the graph")
        .expect("the graph exists")
        .graph
        .revision
}

/// A new phase of `graph` at `position`, every other column copied from `like`, written through
/// `create_phase`.
async fn scratch_phase(
    store: &PgStore,
    like: &htui_core::model::StepGraphPhase,
    position: i32,
) -> htui_core::model::StepGraphPhase {
    store
        .create_phase(&htui_core::model::StepGraphPhase {
            id: htui_core::model::PhaseId::new(),
            position,
            name: format!("race-{position}"),
            ..like.clone()
        })
        .await
        .expect("create a scratch phase")
}

/// MOD-137 review R1 A-M1: a second connection bumps `graph` (holding its row) and runs `sql`
/// with `row` bound, the concurrent delete; then `write` starts, and once it waits on the graph
/// row the second connection commits. Answers what `write` answered.
async fn behind_a_concurrent_graph_delete<T: Send + 'static>(
    url: &str,
    graph: htui_core::model::StepGraphId,
    sql: &'static str,
    row: uuid::Uuid,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let mut racer = PgConnection::connect(url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump, graph row first");
    sqlx::query(sql)
        .bind(row)
        .execute(&mut racer)
        .await
        .expect("the racing delete");
    let writing = tokio::spawn(write);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !writing.is_finished(),
        "the writer waits on the graph row the racer holds"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");
    tokio::time::timeout(std::time::Duration::from_secs(5), writing)
        .await
        .expect("the writer finishes once the racer commits")
        .expect("the writer task")
}

/// MOD-137 review R1 A-M1: the bump's `UPDATE step_graph ... FROM step_graph_phase` (or
/// `step_graph_edge`) re-checks only the graph row after waiting on its lock and reuses the
/// joined row it read before the wait, so the bump lands for a phase or edge a concurrent
/// transaction deleted. A new statement after the bump decides existence: each writer answers
/// `NotFound` for its own entity and rolls its bump back (the revision moved once, the racer's).
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_write_behind_a_concurrent_delete_answers_not_found() {
    use htui_core::model::PhasePatch;
    use htui_core::store::StoreError;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let like = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases")
        .into_iter()
        .next()
        .expect("the feature graph has phases");
    let not_found = |answer: &Result<(), StoreError>, entity: &str| matches!(answer, Err(StoreError::NotFound { entity: e, .. }) if *e == entity);

    // delete_edge
    let edge = db
        .store
        .graph_edges(graph)
        .await
        .expect("read the feature graph's edges")
        .first()
        .map(|edge| edge.id)
        .expect("the feature graph has edges");
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_edge WHERE id = $1",
        edge.as_uuid(),
        async move { store.delete_edge(edge).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_edge"),
        "delete_edge behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_edge rolled its bump back"
    );

    // delete_phase_agents
    let phase = scratch_phase(&db.store, &like, 101).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move { store.delete_phase_agents(phase.id).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_phase"),
        "delete_phase_agents behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_phase_agents rolled its bump back"
    );

    // delete_phase
    let phase = scratch_phase(&db.store, &like, 102).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move { store.delete_phase(phase.id).await },
    )
    .await;
    assert!(
        not_found(&answer, "step_graph_phase"),
        "delete_phase behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "delete_phase rolled its bump back"
    );

    // update_phase
    let phase = scratch_phase(&db.store, &like, 103).await;
    let before = graph_revision(&db.store, graph).await;
    let store = db.store.clone();
    let answer = behind_a_concurrent_graph_delete(
        &db.url,
        graph,
        "DELETE FROM step_graph_phase WHERE id = $1",
        phase.id.as_uuid(),
        async move {
            store
                .update_phase(
                    phase.id,
                    phase.updated_at,
                    PhasePatch {
                        gate_hard: Some(!phase.gate_hard),
                        ..PhasePatch::default()
                    },
                )
                .await
        },
    )
    .await;
    assert!(
        matches!(
            answer,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "update_phase behind a concurrent delete is NotFound, got {answer:?}"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        before + 1,
        "update_phase rolled its bump back"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L1: a second connection holds `graph`'s row `FOR NO KEY UPDATE`; `write`
/// starts and must wait on it; then, under a short `lock_timeout`, the second connection takes
/// `phase`'s row `FOR UPDATE`, which succeeds only if the writer has not touched the phase before
/// its bump (blueprint §1.4, F7: graph row first). Answers what `write` answered once the second
/// connection commits.
async fn the_writer_bumps_before_it_touches_the_phase<T: Send + 'static>(
    url: &str,
    graph: htui_core::model::StepGraphId,
    phase: htui_core::model::PhaseId,
    write: impl Future<Output = T> + Send + 'static,
) -> T {
    let mut racer = PgConnection::connect(url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("SELECT 1 FROM step_graph WHERE id = $1 FOR NO KEY UPDATE")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("hold the graph row");
    let writing = tokio::spawn(write);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !writing.is_finished(),
        "the writer waits on the graph row the racer holds"
    );
    sqlx::raw_sql("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut racer)
        .await
        .expect("a short lock_timeout");
    let locked = sqlx::query("SELECT 1 FROM step_graph_phase WHERE id = $1 FOR UPDATE")
        .bind(phase.as_uuid())
        .fetch_optional(&mut racer)
        .await;
    assert!(
        matches!(locked, Ok(Some(_))),
        "the phase row is free while the writer waits on the graph row, got {locked:?}"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");
    tokio::time::timeout(std::time::Duration::from_secs(5), writing)
        .await
        .expect("the writer finishes once the racer commits")
        .expect("the writer task")
}

/// MOD-137 review R1 A-L1: the real writers keep F7's lock order, graph row before phase row,
/// which `replace_graph_waits_for_a_concurrent_phase_write` only plays with raw SQL.
#[tokio::test(flavor = "multi_thread")]
async fn graph_writers_lock_the_graph_row_before_the_phase_row() {
    use htui_core::model::{PhaseAgent, PhasePatch};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let like = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases")
        .into_iter()
        .next()
        .expect("the feature graph has phases");

    let phase = scratch_phase(&db.store, &like, 111).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store
                .update_phase(
                    phase.id,
                    phase.updated_at,
                    PhasePatch {
                        gate_hard: Some(!phase.gate_hard),
                        ..PhasePatch::default()
                    },
                )
                .await
        })
        .await;
    assert!(
        matches!(answer, Ok(CasOutcome::Applied(_))),
        "update_phase lands after the wait, got {answer:?}"
    );

    let phase = scratch_phase(&db.store, &like, 112).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store
                .create_phase_agents(
                    phase.id,
                    &[PhaseAgent {
                        phase_id: phase.id,
                        position: 0,
                        agent_id: ids::AGENT_CLAUDE,
                        model: "opus".to_owned(),
                    }],
                )
                .await
        })
        .await;
    assert!(
        answer.is_ok(),
        "create_phase_agents lands after the wait, got {answer:?}"
    );

    let phase = scratch_phase(&db.store, &like, 113).await;
    let store = db.store.clone();
    let answer =
        the_writer_bumps_before_it_touches_the_phase(&db.url, graph, phase.id, async move {
            store.delete_phase(phase.id).await
        })
        .await;
    assert!(
        answer.is_ok(),
        "delete_phase lands after the wait, got {answer:?}"
    );

    db.drop_db().await;
}

/// On `racer`, a new phase `id` of `from`'s graph at `position` named `name`, every other column
/// copied from `from`, and never a palette node.
async fn racer_copies_phase(
    racer: &mut PgConnection,
    from: htui_core::model::PhaseId,
    id: htui_core::model::PhaseId,
    position: i32,
    name: &str,
) {
    sqlx::query(
        "INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, gate_hard, \
                retry_limit, input_kinds, output_kind, isolation, command_queue, verify_command, \
                template_name, template_version, token_budget, persona_id, split, palette, \
                plan_scope, planner_persona_id, planner_agent_id, planner_model, \
                integrate_persona_id, integrate_agent_id, integrate_model, max_parts, \
                deadline_seconds, judge_agent_id, judge_model) \
         SELECT $1, graph_id, $2, $3, fan_out, gate, gate_hard, retry_limit, input_kinds, \
                output_kind, isolation, command_queue, verify_command, template_name, \
                template_version, token_budget, persona_id, split, false, plan_scope, \
                planner_persona_id, planner_agent_id, planner_model, integrate_persona_id, \
                integrate_agent_id, integrate_model, max_parts, deadline_seconds, \
                judge_agent_id, judge_model \
           FROM step_graph_phase WHERE id = $4",
    )
    .bind(id.as_uuid())
    .bind(position)
    .bind(name)
    .bind(from.as_uuid())
    .execute(racer)
    .await
    .expect("the racing phase insert");
}

/// On `racer`, one `step_graph_edge` row as `edge` carries it (a default edge: no predicate).
async fn racer_inserts_edge(racer: &mut PgConnection, edge: &htui_core::model::StepGraphEdge) {
    assert!(edge.predicate.is_none(), "the racer writes default edges");
    sqlx::query(
        "INSERT INTO step_graph_edge (id, graph_id, from_phase_id, to_phase_id, kind, loop_limit) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(edge.id.as_uuid())
    .bind(edge.graph_id.as_uuid())
    .bind(edge.from.as_uuid())
    .bind(edge.to.as_uuid())
    .bind(edge.kind.as_str())
    .bind(edge.loop_limit)
    .execute(racer)
    .await
    .expect("the racing edge insert");
}

/// MOD-138 D7's edge shape, `(from, to, kind, loop_limit, predicate is none)`, as a sorted
/// multiset so two edge lists compare without their ids.
fn edge_shapes(
    edges: &[htui_core::model::StepGraphEdge],
) -> Vec<(String, String, &'static str, Option<i32>, bool)> {
    let mut shapes: Vec<_> = edges
        .iter()
        .map(|edge| {
            (
                edge.from.to_string(),
                edge.to.to_string(),
                edge.kind.as_str(),
                edge.loop_limit,
                edge.predicate.is_none(),
            )
        })
        .collect();
    shapes.sort();
    shapes
}

/// MOD-138 D7: the default edges of `phases`' non-palette nodes, the rule `create_phase` follows.
fn default_edges_of(
    phases: &[htui_core::model::StepGraphPhase],
) -> Vec<htui_core::model::StepGraphEdge> {
    let mut linear: Vec<_> = phases
        .iter()
        .filter(|phase| !phase.palette)
        .cloned()
        .collect();
    linear.sort_by_key(|phase| phase.position);
    htui_core::seed::default_edges(&linear, htui_core::model::EdgeId::new)
}

/// MOD-138 M1 review R1 P3, F7: `resolve_graph` reads phases and edges in one `REPEATABLE READ`
/// snapshot. A racer holds `step_graph_edge` `ACCESS EXCLUSIVE`, so `resolve_graph` takes its
/// snapshot (the item, graph and phase reads) and then blocks at the edge read; the racer then
/// moves a phase (a copy under a new id and position, the original deleted) and re-points its
/// edges to the copy, consistently, and commits. The resolve answers the graph as it stood
/// before that commit, phases and edges of one read, never edges naming a phase the read lacks
/// (what `htui_orch::graph::live_graph_refusal` refuses as "moved while it was being resolved").
/// At `READ COMMITTED` the edge read would see the racer's edges, which name the copy.
#[tokio::test(flavor = "multi_thread")]
async fn resolve_graph_reads_phases_and_edges_in_one_snapshot() {
    use htui_core::model::{PhaseId, StepGraphEdge};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    let start = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let like = start
        .phases
        .iter()
        .map(|row| &row.phase)
        .find(|phase| !phase.palette)
        .cloned()
        .expect("the graph has a linear phase");
    // A fresh phase, so nothing outside the graph references the one the racer deletes; D7 links
    // it into the default chain.
    let moving = scratch_phase(&db.store, &like, 131).await;
    let before = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let graph = before.graph.id;
    let moving_edges: Vec<StepGraphEdge> = before
        .edges
        .iter()
        .filter(|edge| edge.from == moving.id || edge.to == moving.id)
        .cloned()
        .collect();
    assert!(
        !moving_edges.is_empty(),
        "the scratch phase is linked by the default edges"
    );

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::raw_sql("LOCK TABLE step_graph_edge IN ACCESS EXCLUSIVE MODE")
        .execute(&mut racer)
        .await
        .expect("hold step_graph_edge on the racing connection");
    let store = db.store.clone();
    let resolving = tokio::spawn(async move { store.resolve_graph(item).await });
    a_backend_waits_on_a_lock_in(&db.pool, "step_graph_edge").await;
    assert!(
        !resolving.is_finished(),
        "resolve_graph waits at the edge read, its snapshot already taken"
    );

    // The move, as a graph writer would make it: graph row first, then the phase, then the edges.
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump");
    let moved = PhaseId::new();
    racer_copies_phase(&mut racer, moving.id, moved, 132, "race-moved").await;
    sqlx::query("DELETE FROM step_graph_phase WHERE id = $1")
        .bind(moving.id.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing delete, its edges cascading");
    let re_point = |id: PhaseId| if id == moving.id { moved } else { id };
    for edge in &moving_edges {
        racer_inserts_edge(
            &mut racer,
            &StepGraphEdge {
                id: htui_core::model::EdgeId::new(),
                from: re_point(edge.from),
                to: re_point(edge.to),
                ..edge.clone()
            },
        )
        .await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), resolving)
        .await
        .expect("resolve_graph finishes once the racer commits")
        .expect("the resolve task")
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    let read = |id: PhaseId| answer.phases.iter().any(|row| row.phase.id == id);
    assert!(
        answer
            .edges
            .iter()
            .all(|edge| read(edge.from) && read(edge.to)),
        "every edge names a phase of the same read (never `moved while it was being resolved`), \
         got {answer:?}"
    );
    assert_eq!(
        answer, before,
        "resolve_graph answers the graph as its snapshot saw it, before the racer's commit"
    );

    // The racer's move did land: a fresh resolve sees the copy, not the original.
    let after = db
        .store
        .resolve_graph(item)
        .await
        .expect("resolve_graph must not fail")
        .expect("FEAT-3's kind has a default graph");
    assert!(
        after.phases.iter().any(|row| row.phase.id == moved)
            && after.phases.iter().all(|row| row.phase.id != moving.id),
        "the racer moved the phase"
    );
    assert!(
        after
            .edges
            .iter()
            .any(|edge| edge.from == moved || edge.to == moved),
        "the racer re-pointed the edges to the moved phase"
    );

    db.drop_db().await;
}

/// MOD-138 M1 review R1 P3, D7: `create_phase` keeps F7's lock order (graph row first, no phase
/// row touched before its bump) and derives the default edges from the phases as they stand once
/// it holds the graph row. A racer bumps the graph (holding its row), and while `create_phase`
/// waits on it inserts a phase of its own and re-derives the default edges over it, then commits:
/// the waiting `create_phase` re-reads that shape, so the graph ends default-edged over both new
/// phases, never over a shape read before the wait.
#[tokio::test(flavor = "multi_thread")]
async fn create_phase_behind_a_racing_phase_insert_derives_edges_from_the_final_phases() {
    use htui_core::model::{PhaseId, StepGraphPhase};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let phases = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases");
    let like = phases
        .iter()
        .find(|phase| !phase.palette)
        .cloned()
        .expect("the feature graph has a linear phase");
    assert_eq!(
        edge_shapes(
            &db.store
                .graph_edges(graph)
                .await
                .expect("read the feature graph's edges")
        ),
        edge_shapes(&default_edges_of(&phases)),
        "the feature graph starts default-edged"
    );
    let racing = StepGraphPhase {
        id: PhaseId::new(),
        position: 121,
        name: "race-121".to_owned(),
        palette: false,
        ..like.clone()
    };
    let waiting = StepGraphPhase {
        id: PhaseId::new(),
        position: 122,
        name: "race-122".to_owned(),
        palette: false,
        ..like.clone()
    };

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query("UPDATE step_graph SET revision = revision + 1 WHERE id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racing bump, graph row first");
    let store = db.store.clone();
    let creating = {
        let waiting = waiting.clone();
        tokio::spawn(async move { store.create_phase(&waiting).await })
    };
    a_backend_waits_on_a_lock_in(&db.pool, "UPDATE step_graph SET revision").await;
    assert!(
        !creating.is_finished(),
        "create_phase waits on the graph row the racer holds"
    );
    sqlx::raw_sql("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut racer)
        .await
        .expect("a short lock_timeout");
    let locked = sqlx::query("SELECT 1 FROM step_graph_phase WHERE id = $1 FOR UPDATE")
        .bind(like.id.as_uuid())
        .fetch_optional(&mut racer)
        .await;
    assert!(
        matches!(locked, Ok(Some(_))),
        "no phase row is held while create_phase waits on the graph row, got {locked:?}"
    );

    racer_copies_phase(
        &mut racer,
        like.id,
        racing.id,
        racing.position,
        &racing.name,
    )
    .await;
    let mut raced = phases.clone();
    raced.push(racing.clone());
    sqlx::query("DELETE FROM step_graph_edge WHERE graph_id = $1")
        .bind(graph.as_uuid())
        .execute(&mut racer)
        .await
        .expect("the racer clears the edges");
    for edge in default_edges_of(&raced) {
        racer_inserts_edge(&mut racer, &edge).await;
    }
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), creating)
        .await
        .expect("create_phase finishes once the racer commits")
        .expect("the create task");
    assert!(
        answer.is_ok(),
        "create_phase lands after the wait, got {answer:?}"
    );

    let after = db
        .store
        .phases(graph)
        .await
        .expect("read the feature graph's phases");
    assert!(
        after.iter().any(|phase| phase.id == racing.id)
            && after.iter().any(|phase| phase.id == waiting.id),
        "both new phases are stored"
    );
    let edges = db
        .store
        .graph_edges(graph)
        .await
        .expect("read the feature graph's edges");
    assert_eq!(
        edge_shapes(&edges),
        edge_shapes(&default_edges_of(&after)),
        "create_phase re-derived the default edges from the final phases, the racer's included"
    );
    assert!(
        edges
            .iter()
            .any(|edge| edge.from == racing.id && edge.to == waiting.id),
        "the chain runs through the racer's phase into the waiting writer's"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L3: a graph name committed after `replace_graph`'s name pre-read (step 3)
/// reaches step 7's `UPDATE` as the scope unique's `23505`, and is worded as the pre-read words
/// it, never as raw driver text.
#[tokio::test(flavor = "multi_thread")]
async fn replace_graph_words_a_name_taken_behind_its_pre_read() {
    use htui_core::model::GraphScope;
    use htui_core::store::{StoreError, graph_name_is_taken};

    let Some(db) = common::demo_db().await else {
        return;
    };
    let graph = ids::GRAPH_HTUI_FEAT;
    let mut body = db
        .store
        .graph_body(graph)
        .await
        .expect("read the feature graph")
        .expect("the fixture's feature graph");
    let revision = body.graph.revision;
    body.graph.name = "taken-late".to_owned();

    let mut racer = PgConnection::connect(&db.url)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN")
        .execute(&mut racer)
        .await
        .expect("BEGIN on the racing connection");
    sqlx::query(
        "INSERT INTO step_graph (id, project_id, name, description) VALUES ($1, $2, 'taken-late', '')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(ids::PROJECT_HTUI.as_uuid())
    .execute(&mut racer)
    .await
    .expect("the racing graph, not yet committed");

    let store = db.store.clone();
    let replacing = tokio::spawn(async move { store.replace_graph(graph, revision, body).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !replacing.is_finished(),
        "the rename waits on the uncommitted name in the scope's unique index"
    );
    sqlx::raw_sql("COMMIT")
        .execute(&mut racer)
        .await
        .expect("COMMIT on the racing connection");
    racer.close().await.expect("close the racing connection");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), replacing)
        .await
        .expect("replace_graph finishes once the racer commits")
        .expect("the replace task");
    assert_eq!(
        answer,
        Err(StoreError::Constraint(graph_name_is_taken(
            "taken-late",
            GraphScope::Project(ids::PROJECT_HTUI),
        ))),
        "the lost race reads as the pre-read's sentence"
    );
    assert_eq!(
        graph_revision(&db.store, graph).await,
        revision,
        "the refused replace wrote nothing"
    );

    db.drop_db().await;
}

/// MOD-137 review R1 A-L5: `load_demo` writes every column a fixture graph and phase carry, so a
/// demo with MOD-137 D7's node columns (or a moved revision) loads as `MemStore::from_demo` holds
/// it, never with those columns silently at their defaults.
#[tokio::test(flavor = "multi_thread")]
async fn load_demo_keeps_every_graph_and_phase_column() {
    use htui_core::model::{PlanScope, Split};

    let Some(mut db) = common::fresh_db().await else {
        return;
    };
    let mut data = htui_core::fixtures::demo_data();
    let phase = data
        .phases
        .iter_mut()
        .find(|row| row.id == ids::PHASE_HTUI_IMPLEMENT)
        .expect("the fixture's implement phase");
    phase.split = Split::Divide;
    phase.fan_out = 1;
    phase.palette = true;
    phase.plan_scope = Some(PlanScope::Graph);
    phase.planner_persona_id = Some(ids::PERSONA_REVIEWER);
    phase.planner_agent_id = Some(ids::AGENT_CLAUDE);
    phase.planner_model = Some("opus".to_owned());
    phase.integrate_persona_id = Some(ids::PERSONA_ARCHITECT);
    phase.integrate_agent_id = Some(ids::AGENT_AGY);
    phase.integrate_model = Some("sonnet".to_owned());
    phase.max_parts = Some(3);
    phase.deadline_seconds = Some(900);
    // Review R1 A-L1: an agent and a model no other column holds, so a swapped bind reads back
    // wrong.
    phase.judge_agent_id = Some(ids::AGENT_CLAUDE_CLI);
    phase.judge_model = Some("haiku".to_owned());
    let phase = phase.clone();
    let graph = data
        .graphs
        .iter_mut()
        .find(|row| row.id == phase.graph_id)
        .expect("the implement phase's graph");
    graph.revision = 7;
    graph.is_override = true;
    let graph = graph.clone();

    db.store.load_demo(&data).await.expect("load the demo");
    let body = db
        .store
        .graph_body(graph.id)
        .await
        .expect("read the graph")
        .expect("the graph loaded");
    assert_eq!(body.graph, graph, "every step_graph column loaded");
    assert_eq!(
        body.nodes
            .iter()
            .find(|node| node.phase.id == phase.id)
            .map(|node| &node.phase),
        Some(&phase),
        "every step_graph_phase column loaded"
    );

    db.drop_db().await;
}
