//! The `graphs` topic of `read`.

use super::*;

impl PgStore {
    // -------------------------------------------------------------------------------------------
    // MOD-4 milestone 1: the eleven orchestration reads of plan D1 (blueprint F-N).
    //
    // Inherent and not [`ReadStore`] methods for the same reason MOD-2's five prompt reads are:
    // each one's table - `phase_agent`, `agent_box`, `repo_box_path`, `box` whole rather than
    // projected - is absent from the mirrored list of `docs/ANA-9.md` §4.4, so `CacheStore` has
    // nothing to answer from and [`Backend::Offline`] refuses them. `MemStore` carries a
    // like-named inherent for each so that `Backend`'s `match self` has three arms to dispatch
    // over, and `pg_criteria::inherent_orchestration_reads_answer_the_fixture` is what pins the
    // two answers together - there is no conformance case, because the suite reaches only the
    // traits.
    //
    // ANA-2 §8 names sixteen reads; five of them (`agents`, `app_settings`, `item_kind`,
    // `phases`, `repos`) already existed when MOD-4 began and two of those the shipped tree keeps
    // elsewhere. The shipped placement wins (plan D1), which is why this block is eleven long.
    // -------------------------------------------------------------------------------------------

    /// One `step_graph` row, or `None`.
    ///
    /// The statement is `step_graph_row`'s - MOD-15 already needed a
    /// graph by id for its compare-and-set follow-ups. This is the public name `Backend` dispatches
    /// to, so the two crates do not each grow a copy of the select list.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn step_graph(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        self.step_graph_row(id).await
    }

    /// A phase's candidate agents in `position` order (`R-ORCH-1`, `R-AGT-8`).
    ///
    /// `(phase_id, position)` is the table's primary key, so the order is total without a
    /// tie-break. `MemStore` answers the same rows since MOD-37 R-6 gave it the table, and the
    /// snapshot builder falls back to `project.settings.default_agent_id` for a phase with none.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        phase_agents_on(&self.pool, phase).await
    }

    /// The graph an item runs under - its own `step_graph_id`, else its kind's default - with the
    /// phases in `position` order, each phase's candidate agents and parts, and the graph's edges
    /// (ANA-2 §8, MOD-138 D10).
    ///
    /// Several statements rather than one join, because [`ResolvedGraph`] is a tree and
    /// `query_as!` builds rows: the alternative is a `jsonb_agg` the two backends would then have
    /// to decode alike. They run in one `REPEATABLE READ, READ ONLY` transaction (MOD-138 F7, the
    /// `graph_body` precedent), so a Settings edit committed between the phase read and the edge
    /// read cannot hand resolve edges of one revision and phases of another. `None` when the
    /// item, its kind or the graph is gone, which is `MemStore`'s `?`-chain in SQL - the
    /// `COALESCE` resolves the graph id and the row read after it decides whether such a graph
    /// exists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        // Boxed: the engine awaits this future inside its own (MOD-138 blueprint §4).
        let resolved = Box::pin(resolve_graph_on(&mut tx, item)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(resolved)
    }

    /// MOD-143 S8: one graph by id, as [`Self::resolve_graph`] reads it after its graph-id lookup,
    /// in the same `REPEATABLE READ, READ ONLY` transaction shape. `None` when the graph is gone.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let resolved = Box::pin(resolve_graph_by_id_on(&mut tx, graph)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(resolved)
    }

    /// One `step_graph` row by id, for [`repo_row`](PgStore::repo_row)'s reason.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn step_graph_row(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        step_graph_row_on(&self.pool, id).await
    }

    /// One `step_graph_phase` row by id, for [`repo_row`](PgStore::repo_row)'s reason.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn phase_row(&self, id: PhaseId) -> Result<Option<StepGraphPhase>> {
        sqlx::query_as!(
            StepGraphPhase,
            r#"
            SELECT id               AS "id: PhaseId",
                   graph_id         AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate             AS "gate: Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation        AS "isolation: Isolation",
                   command_queue    AS "command_queue: CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id       AS "persona_id: PersonaId",
                   split                AS "split: Split",
                   palette,
                   plan_scope           AS "plan_scope: PlanScope",
                   planner_persona_id   AS "planner_persona_id: PersonaId",
                   planner_agent_id     AS "planner_agent_id: AgentId",
                   planner_model,
                   integrate_persona_id AS "integrate_persona_id: PersonaId",
                   integrate_agent_id   AS "integrate_agent_id: AgentId",
                   integrate_model,
                   max_parts,
                   deadline_seconds,
                   judge_agent_id       AS "judge_agent_id: AgentId",
                   judge_model,
                   subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                   subgraph_source      AS "subgraph_source: SubgraphSource",
                   needs_repo,
                   updated_at
              FROM step_graph_phase WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's graphs, ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn step_graph_rows(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        sqlx::query_as!(
            StepGraphRow,
            r#"
            SELECT id           AS "id: StepGraphId",
                   project_id   AS "project_id: ProjectId",
                   workspace_id AS "workspace_id: WorkspaceId",
                   name,
                   description,
                   -- Inserted between `description` and `created_at`, never appended:
                   -- `is_override` sits mid-struct and `query_as!` binds positionally, so an
                   -- appended column would map `created_at` onto it and type-check (T1 audit A-4).
                   is_override,
                   revision,
                   target_id    AS "target_id: TargetId",
                   created_at,
                   updated_at
              FROM step_graph
             WHERE project_id = $1
             ORDER BY name COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(StepGraph::try_from)
        .collect()
    }

    /// MOD-138 D12 (A4): every graph `project` may use: its own, each workspace's that holds it
    /// (`workspace_project`) and, for a scope row, its own workspace's (MOD-147 D7), and the
    /// library's (neither owner column set); ordered by scope in
    /// that order, then `name` bytes, then id, as `MemStore` orders them.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn usable_graph_rows(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        sqlx::query_as!(
            StepGraphRow,
            r#"
            SELECT g.id           AS "id: StepGraphId",
                   g.project_id   AS "project_id: ProjectId",
                   g.workspace_id AS "workspace_id: WorkspaceId",
                   g.name,
                   g.description,
                   -- `StepGraphRow`'s order: `query_as!` binds positionally (T1 audit A-4).
                   g.is_override,
                   g.revision,
                   g.target_id    AS "target_id: TargetId",
                   g.created_at,
                   g.updated_at
              FROM step_graph g
             WHERE g.project_id = $1
                OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                OR g.workspace_id IN (SELECT wp.workspace_id
                                        FROM workspace_project wp
                                       WHERE wp.project_id = $1)
                OR g.workspace_id = (SELECT p.owner_workspace_id FROM project p WHERE p.id = $1)
             ORDER BY CASE WHEN g.project_id IS NOT NULL THEN 0
                           WHEN g.workspace_id IS NOT NULL THEN 1
                           ELSE 2 END,
                      g.name COLLATE "C",
                      g.id
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(StepGraph::try_from)
        .collect()
    }

    /// A graph's phases, ordered by `position`, which is unique per graph.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn phase_rows(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        phase_rows_on(&self.pool, graph).await
    }
}

// ---- MOD-137: the graph v2 readers (plan D10, D11; blueprint §T3.4) ----------------------------
//
// Generic over the executor so `replace_graph` reads back, inside its transaction, the body it
// wrote with the same statements (and `.sqlx` entries) the pool readers use.

/// [`PgStore::step_graph_row`] on any executor.
pub(crate) async fn step_graph_row_on<'e, E: PgExecutor<'e>>(
    executor: E,
    id: StepGraphId,
) -> Result<Option<StepGraph>> {
    sqlx::query_as!(
        StepGraphRow,
        r#"
            SELECT id           AS "id: StepGraphId",
                   project_id   AS "project_id: ProjectId",
                   workspace_id AS "workspace_id: WorkspaceId",
                   name,
                   description,
                   -- Inserted between `description` and `created_at`, never appended:
                   -- `is_override` sits mid-struct and `query_as!` binds positionally, so an
                   -- appended column would map `created_at` onto it and type-check (T1 audit A-4).
                   is_override,
                   revision,
                   target_id    AS "target_id: TargetId",
                   created_at,
                   updated_at
              FROM step_graph WHERE id = $1
            "#,
        id.as_uuid(),
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)?
    .map(StepGraph::try_from)
    .transpose()
}

/// [`PgStore::phase_rows`] on any executor.
pub(crate) async fn phase_rows_on<'e, E: PgExecutor<'e>>(
    executor: E,
    graph: StepGraphId,
) -> Result<Vec<StepGraphPhase>> {
    sqlx::query_as!(
        StepGraphPhase,
        r#"
            SELECT id               AS "id: PhaseId",
                   graph_id         AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate             AS "gate: Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation        AS "isolation: Isolation",
                   command_queue    AS "command_queue: CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id       AS "persona_id: PersonaId",
                   split                AS "split: Split",
                   palette,
                   plan_scope           AS "plan_scope: PlanScope",
                   planner_persona_id   AS "planner_persona_id: PersonaId",
                   planner_agent_id     AS "planner_agent_id: AgentId",
                   planner_model,
                   integrate_persona_id AS "integrate_persona_id: PersonaId",
                   integrate_agent_id   AS "integrate_agent_id: AgentId",
                   integrate_model,
                   max_parts,
                   deadline_seconds,
                   judge_agent_id       AS "judge_agent_id: AgentId",
                   judge_model,
                   subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                   subgraph_source      AS "subgraph_source: SubgraphSource",
                   needs_repo,
                   updated_at
              FROM step_graph_phase
             WHERE graph_id = $1
             ORDER BY position
            "#,
        graph.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// A graph's edges by (from position, to position, kind bytes), blueprint §1.3; empty for an
/// unknown graph.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn graph_edges_on<'e, E: PgExecutor<'e>>(
    executor: E,
    graph: StepGraphId,
) -> Result<Vec<StepGraphEdge>> {
    let rows = sqlx::query_as!(
        EdgeRow,
        r#"
        SELECT e.id            AS "id: EdgeId",
               e.graph_id      AS "graph_id: StepGraphId",
               e.from_phase_id AS "from_phase_id: PhaseId",
               e.to_phase_id   AS "to_phase_id: PhaseId",
               e.kind          AS "kind: EdgeKind",
               e.predicate,
               e.loop_limit
          FROM step_graph_edge e
          JOIN step_graph_phase f ON f.id = e.from_phase_id
          JOIN step_graph_phase t ON t.id = e.to_phase_id
         WHERE e.graph_id = $1
         ORDER BY f.position, t.position, e.kind COLLATE "C"
        "#,
        graph.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(StepGraphEdge::from).collect())
}

/// A phase's parts by `position`; empty for an unknown phase.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn phase_parts_on<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: PhaseId,
) -> Result<Vec<PhasePart>> {
    sqlx::query_as!(
        PhasePart,
        r#"
        SELECT phase_id   AS "phase_id: PhaseId",
               position,
               key,
               title,
               brief,
               owned_paths,
               acceptance,
               agent_id   AS "agent_id: AgentId",
               model,
               persona_id AS "persona_id: PersonaId"
          FROM phase_part
         WHERE phase_id = $1
         ORDER BY position
        "#,
        phase.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// [`PgStore::phase_agents`] on any executor.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn phase_agents_on<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: PhaseId,
) -> Result<Vec<PhaseAgent>> {
    // The literal is byte-identical to the one `phase_agents` held, so `.sqlx` is unchanged.
    sqlx::query_as!(
        PhaseAgent,
        r#"
            SELECT phase_id AS "phase_id: PhaseId",
                   position,
                   agent_id AS "agent_id: htui_core::model::AgentId",
                   model
              FROM phase_agent
             WHERE phase_id = $1
             ORDER BY position
            "#,
        phase.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// The personas `ids` name, in `name` byte order; an id that names no row is absent. On any
/// executor, because [`resolve_graph_on`] reads them inside its transaction.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn persona_rows_by_id_on<'e, E: PgExecutor<'e>>(
    executor: E,
    ids: &[Uuid],
) -> Result<Vec<Persona>> {
    // Byte-identical to the literal `PgStore::persona_rows_by_id` held, so `.sqlx` is unchanged.
    let rows = sqlx::query_as!(
        PersonaRow,
        r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             WHERE id = ANY($1)
             ORDER BY name COLLATE "C"
            "#,
        ids,
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(Persona::from).collect())
}

/// [`PgStore::resolve_graph`]'s reads on one connection, which the caller holds in a
/// `REPEATABLE READ` transaction (MOD-138 F7).
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn resolve_graph_on(
    conn: &mut PgConnection,
    item: ItemId,
) -> Result<Option<ResolvedGraph>> {
    // Byte-identical to the literal `resolve_graph` held, so `.sqlx` is unchanged.
    let Some(graph_id) = sqlx::query_scalar!(
        r#"
            SELECT COALESCE(i.step_graph_id, k.default_graph_id)
                       AS "graph_id?: htui_core::model::StepGraphId"
              FROM item i JOIN item_kind k ON k.id = i.kind_id
             WHERE i.id = $1
            "#,
        item.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .flatten() else {
        return Ok(None);
    };
    Box::pin(resolve_graph_by_id_on(conn, graph_id)).await
}

/// MOD-143 S8: [`resolve_graph_on`]'s reads after its graph-id lookup, for one graph by id, on a
/// connection the caller holds in a `REPEATABLE READ` transaction. `None` when the graph is gone.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn resolve_graph_by_id_on(
    conn: &mut PgConnection,
    graph_id: StepGraphId,
) -> Result<Option<ResolvedGraph>> {
    let Some(graph) = step_graph_row_on(&mut *conn, graph_id).await? else {
        return Ok(None);
    };

    let mut phases = Vec::new();
    for phase in phase_rows_on(&mut *conn, graph_id).await? {
        let agents = phase_agents_on(&mut *conn, phase.id).await?;
        // MOD-138 D10: the node's default parts.
        let parts = phase_parts_on(&mut *conn, phase.id).await?;
        phases.push(ResolvedPhase {
            phase,
            agents,
            persona: None,
            parts,
        });
    }
    // MOD-26 D6: one read over the distinct bound personas.
    let mut ids: Vec<Uuid> = phases
        .iter()
        .filter_map(|row| row.phase.persona_id)
        .map(PersonaId::as_uuid)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if !ids.is_empty() {
        let personas = persona_rows_by_id_on(&mut *conn, &ids).await?;
        for row in &mut phases {
            row.persona = row
                .phase
                .persona_id
                .and_then(|id| personas.iter().find(|persona| persona.id == id).cloned());
        }
    }
    // MOD-138 D10: the edges, in the same snapshot as the phases they name.
    let edges = graph_edges_on(&mut *conn, graph_id).await?;
    Ok(Some(ResolvedGraph {
        graph,
        phases,
        edges,
    }))
}

/// The whole body `replace_graph` writes, as stored (blueprint F10, §T3.4): the graph row, its
/// phases, their candidates and parts (one statement each, grouped by phase here) and its edges.
/// `None` for an unknown graph.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn graph_body_on(
    conn: &mut PgConnection,
    graph: StepGraphId,
) -> Result<Option<GraphBody>> {
    let Some(row) = step_graph_row_on(&mut *conn, graph).await? else {
        return Ok(None);
    };
    let phases = phase_rows_on(&mut *conn, graph).await?;
    let agents = sqlx::query_as!(
        PhaseAgent,
        r#"
        SELECT a.phase_id AS "phase_id: PhaseId",
               a.position,
               a.agent_id AS "agent_id: AgentId",
               a.model
          FROM phase_agent a
          JOIN step_graph_phase p ON p.id = a.phase_id
         WHERE p.graph_id = $1
         ORDER BY p.position, a.position
        "#,
        graph.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let parts = sqlx::query_as!(
        PhasePart,
        r#"
        SELECT pp.phase_id   AS "phase_id: PhaseId",
               pp.position,
               pp.key,
               pp.title,
               pp.brief,
               pp.owned_paths,
               pp.acceptance,
               pp.agent_id   AS "agent_id: AgentId",
               pp.model,
               pp.persona_id AS "persona_id: PersonaId"
          FROM phase_part pp
          JOIN step_graph_phase p ON p.id = pp.phase_id
         WHERE p.graph_id = $1
         ORDER BY p.position, pp.position
        "#,
        graph.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let edges = graph_edges_on(&mut *conn, graph).await?;
    let mut agents_of: BTreeMap<PhaseId, Vec<PhaseAgent>> = BTreeMap::new();
    for agent in agents {
        agents_of.entry(agent.phase_id).or_default().push(agent);
    }
    let mut parts_of: BTreeMap<PhaseId, Vec<PhasePart>> = BTreeMap::new();
    for part in parts {
        parts_of.entry(part.phase_id).or_default().push(part);
    }
    let nodes = phases
        .into_iter()
        .map(|phase| NodeBody {
            agents: agents_of.remove(&phase.id).unwrap_or_default(),
            parts: parts_of.remove(&phase.id).unwrap_or_default(),
            phase,
        })
        .collect();
    Ok(Some(GraphBody {
        graph: row,
        nodes,
        edges,
    }))
}
