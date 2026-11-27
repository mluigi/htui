//! Step graphs, their phases, edges and parts: `impl WriteStore for PgStore` bodies and the graph
//! helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // step_graph and phase

    /// One `INSERT ... RETURNING`; the phases are [`create_phase`](WriteStore::create_phase)'s.
    /// MOD-137 D3: the scope binds both owner columns; an override outside a project is refused
    /// before the statement in `MemStore`'s sentence, and so is a name taken in the scope (the
    /// three partial unique indexes would word it as a constraint).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for an override outside a project, a name taken in the scope, or
    /// an owner that names no row (`23503`).
    pub(super) async fn create_step_graph_impl(&self, new: NewStepGraph) -> Result<StepGraph> {
        if new.is_override && !matches!(new.scope, GraphScope::Project(_)) {
            // `MemStore`'s order: the owner first, then the override rule.
            if let GraphScope::Workspace(workspace) = new.scope {
                let known = sqlx::query_scalar!(
                    r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
                    workspace.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
                if !known {
                    return Err(StoreError::Constraint(references_no_row(
                        "step_graph.workspace_id",
                        workspace,
                        "workspace",
                    )));
                }
            }
            return Err(StoreError::Constraint(override_outside_project(new.scope)));
        }
        let row = sqlx::query_as!(
            StepGraphRow,
            r#"
            INSERT INTO step_graph (id, project_id, workspace_id, name, description, is_override)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.scope.project_id().map(ProjectId::as_uuid),
            new.scope.workspace_id().map(WorkspaceId::as_uuid),
            new.name,
            new.description,
            new.is_override,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| graph_name_refused(err, &new.name, new.scope))?;
        StepGraph::try_from(row)
    }

    /// The compare-and-set of D3 over `name` and `description`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `name`
    /// collision.
    pub(super) async fn update_step_graph_impl(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>> {
        // MOD-137 D5: the bump rides in the CAS statement itself; the row is the graph, so the
        // lock order (graph first) holds.
        let name = patch.name.clone();
        let updated = sqlx::query_as!(
            StepGraphRow,
            r#"
            UPDATE step_graph SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description),
                revision    = revision + 1
             WHERE id = $1 AND updated_at = $2
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.description,
        )
        .fetch_optional(&self.pool)
        .await;
        let updated = match (updated, name) {
            (Err(err), Some(name)) => {
                // Review R1 A-L6: a row deleted since the clash has no scope to word it in.
                let Some(row) = self.step_graph_row(id).await? else {
                    return Err(StoreError::NotFound {
                        entity: "step_graph",
                        id: id.to_string(),
                    });
                };
                return Err(graph_name_refused(err, &name, row.scope));
            }
            (updated, _) => updated.map_err(map_sqlx)?,
        };

        match updated {
            Some(row) => Ok(CasOutcome::Applied(StepGraph::try_from(row)?)),
            None => cas_miss(self.step_graph_row(id).await?, "step_graph", id),
        }
    }

    /// A project's graphs ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn step_graphs_impl(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        self.step_graph_rows(project).await
    }

    /// The whole row (D10), minus `updated_at`: the column is left out of the insert so it takes
    /// the server's `now()` and the caller's stamp is discarded.
    ///
    /// `judge` and `handoff` are refused before the statement because they are **template** roles
    /// (ANA-5 §4.6) and nothing in the schema says so: a project cannot hold both a `judge` phase
    /// template and a `judge` judge template, since `prompt_template` is
    /// `UNIQUE (project_id, name, version)`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`], in MOD-137 blueprint §T2.2's order (both stores): a reserved
    /// name; a node CHECK [`phase_row_refusal`] decides (`split`/`fan_out`, divide columns off a
    /// divide node, `max_parts` below one, then `fan_out` below one, a negative `retry_limit`, a
    /// `token_budget` below 1
    /// ([`phase_token_budget_refusal`](htui_core::store::phase_token_budget_refusal)), a
    /// `judge_model` without a judge agent and a `deadline_seconds` below 1 (MOD-141 M2 D2)); a
    /// `graph_id` that names no row (the bump touches no
    /// row); a taken `(graph_id, position)`, then `(graph_id, name)`, then an `id` any phase holds
    /// ([`already_exists`]), decided by `phase_clash`'s pre-read since 0020's deferrable uniques
    /// report after the foreign keys;
    /// then `persona_id`, `planner_persona_id`, `integrate_persona_id`, `planner_agent_id`,
    /// `integrate_agent_id`, `judge_agent_id` naming no row, decided by
    /// `phase_reference_refusal`'s pre-read and worded
    /// `references_no_row("step_graph_phase.<column>", id, "persona" | "agent")` (MOD-26 D5); a
    /// row deleted after that read is the six FKs' `23503`, mapped to the same words by
    /// `phase_fk_refused`; then (MOD-143 R1 F3) the subgraph reference, read by
    /// `subgraph_ref_refusal_on` as `replace_graph` reads it, `FOR SHARE`; the seventh FK's
    /// entry in `phase_fk_refused` is a backstop in the same words.
    pub(super) async fn create_phase_impl(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase> {
        if let Some(refusal) = phase_name_refusal(&phase.name) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = phase_row_refusal(phase) {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-137 D5, F7: the bump is the transaction's first statement (graph row first).
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        if !bump_graph(&mut tx, phase.graph_id).await? {
            return Err(StoreError::Constraint(references_no_row(
                "step_graph_phase.graph_id",
                phase.graph_id,
                "step_graph",
            )));
        }
        if let Some(clash) = phase_clash(
            &mut tx,
            phase.graph_id,
            phase.position,
            &phase.name,
            None,
            Some(phase.id),
        )
        .await?
        {
            return Err(StoreError::Constraint(clash));
        }
        if let Some(refusal) = phase_reference_refusal(&mut tx, phase).await? {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-143 R1 F3: `replace_graph`'s subgraph-reference rule on the one new node, after the
        // agents as there; the bump holds the graph row, so its scope is the one written under.
        if phase.subgraph_graph_id.is_some()
            && let Some(graph) = step_graph_row_on(&mut *tx, phase.graph_id).await?
        {
            let scope = graph.scope;
            let body = GraphBody {
                graph,
                nodes: vec![NodeBody {
                    phase: phase.clone(),
                    agents: Vec::new(),
                    parts: Vec::new(),
                }],
                edges: Vec::new(),
            };
            if let Some(refusal) = Box::pin(subgraph_ref_refusal_on(&mut tx, scope, &body)).await? {
                return Err(StoreError::Constraint(refusal));
            }
        }
        // MOD-138 D7: the graph's shape under the bump's lock, then the edges follow the insert.
        let (before, before_edges) = Box::pin(graph_shape_on(&mut tx, phase.graph_id)).await?;
        let row = insert_phase(&mut *tx, phase)
            .await
            .map_err(|err| phase_fk_refused(err, phase))?;
        let mut after = before.clone();
        after.push(row.clone());
        after.sort_by_key(|phase| phase.position);
        if let Some(edges) = default_edges_follow(&before, &before_edges, &after, EdgeId::new) {
            Box::pin(replace_edges(&mut tx, phase.graph_id, &edges)).await?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// One `UNNEST` insert (MOD-37 R-6), so the batch lands whole or not at all. A row naming
    /// another phase is refused before the statement; everything else is the schema's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a row whose `phase_id` is not `phase`, a `phase` or an
    /// `agent_id` that names no row (`23503`), or a taken `(phase_id, position)`, stored or
    /// within the batch (`23505`).
    pub(super) async fn create_phase_agents_impl(
        &self,
        phase: PhaseId,
        agents: &[PhaseAgent],
    ) -> Result<()> {
        if agents.is_empty() {
            return Ok(());
        }
        if let Some(row) = agents.iter().find(|row| row.phase_id != phase) {
            return Err(StoreError::Constraint(row_names_another_phase(
                "phase_agent",
                row.phase_id,
                phase,
            )));
        }
        let positions: Vec<i32> = agents.iter().map(|row| row.position).collect();
        let agent_ids: Vec<Uuid> = agents.iter().map(|row| row.agent_id.as_uuid()).collect();
        let models: Vec<String> = agents.iter().map(|row| row.model.clone()).collect();
        // MOD-137 D5, F7: bump first; an unknown phase bumps nothing and still fails on the
        // insert's `23503`, as before.
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        bump_graph_of_phase(&mut tx, phase).await?;
        sqlx::query!(
            r#"
            INSERT INTO phase_agent (phase_id, position, agent_id, model)
            SELECT $1, t.position, t.agent_id, t.model
              FROM UNNEST($2::int4[], $3::uuid[], $4::text[]) AS t(position, agent_id, model)
            "#,
            phase.as_uuid(),
            &positions,
            &agent_ids,
            &models,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    /// The compare-and-set of D3 over [`PhasePatch`]'s six columns.
    ///
    /// `token_budget` is not among them and cannot be: the `Phase` rung of
    /// [`set_setting`](WriteStore::set_setting) is that column's one writer, so the value the
    /// resolver reads has one editor rather than two (D8).
    ///
    /// The reserved-name rule is checked **behind** the compare-and-set, for the reason and in the
    /// shape [`update_item_kind`](WriteStore::update_item_kind) gives (review M2).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] for a reserved name,
    /// a `(graph_id, position)` / `(graph_id, name)` collision against the patched row, decided by
    /// `phase_clash`'s pre-read once the row is locked and its token matches (MOD-137 blueprint
    /// §T2.2: 0020's deferrable uniques report after the foreign keys), or a `persona_id` that
    /// names no row (`fk_step_graph_phase_persona`'s `23503`, worded
    /// `references_no_row("step_graph_phase.persona_id", id, "persona")`), checked after the
    /// clashes (MOD-26 D5).
    pub(super) async fn update_phase_impl(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>> {
        if let Some(refusal) = patch.name.as_deref().and_then(phase_name_refusal) {
            let Some(current) = self.phase_row(id).await? else {
                return Err(StoreError::NotFound {
                    entity: "step_graph_phase",
                    id: id.to_string(),
                });
            };
            if current.updated_at != expected {
                return Ok(CasOutcome::Stale(current));
            }
            return Err(StoreError::Constraint(refusal));
        }

        // MOD-137 D5, F7: bump first (graph row), then the phase row `FOR UPDATE`; a miss on
        // either rolls the bump back.
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        if bump_graph_of_phase(&mut tx, id).await?.is_none() {
            tx.rollback().await.map_err(map_sqlx)?;
            return cas_miss(None, "step_graph_phase", id);
        }
        let current = sqlx::query_as!(
            StepGraphPhase,
            r#"
            SELECT id                   AS "id: PhaseId",
                   graph_id             AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate                 AS "gate: htui_core::model::Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation            AS "isolation: Isolation",
                   command_queue        AS "command_queue: htui_core::model::CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id           AS "persona_id: PersonaId",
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
               FOR UPDATE
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // Review R1 A-M1: the bump's join reuses the phase row it read before waiting on the
        // graph row lock, so it lands for a phase deleted meanwhile; this read is a new statement
        // and decides existence.
        let Some(current) = current else {
            tx.rollback().await.map_err(map_sqlx)?;
            return cas_miss(None, "step_graph_phase", id);
        };
        // `MemStore`'s order: not found, then `Stale`, then the clash, then the persona.
        if current.updated_at != expected {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(clash) = phase_clash(
            &mut tx,
            current.graph_id,
            patch.position.unwrap_or(current.position),
            patch.name.as_deref().unwrap_or(&current.name),
            Some(id),
            None,
        )
        .await?
        {
            return Err(StoreError::Constraint(clash));
        }
        // MOD-138 D7: only `name` and `position` are columns of `default_edges` a patch can set
        // (`retry_limit` is `replace_graph`'s alone, blueprint F12). `current.graph_id`, read
        // `FOR UPDATE` above, is the authoritative graph (review R1 A-M1).
        let graph = current.graph_id;
        let shape = if patch.name.is_some() || patch.position.is_some() {
            Some(Box::pin(graph_shape_on(&mut tx, graph)).await?)
        } else {
            None
        };

        // MOD-26 D5: `COALESCE` cannot clear, so the binding is a flag and a value; read before
        // the macro, which moves the patch's other fields.
        let persona = patch.persona;
        let written = StepGraphPhase {
            persona_id: persona.unwrap_or(current.persona_id),
            ..current
        };
        let updated = sqlx::query_as!(
            StepGraphPhase,
            r#"
            UPDATE step_graph_phase SET
                name          = COALESCE($3, name),
                position      = COALESCE($4, position),
                template_name = COALESCE($5, template_name),
                gate_hard     = COALESCE($6, gate_hard),
                input_kinds   = COALESCE($7, input_kinds),
                persona_id    = CASE WHEN $8::bool THEN $9::uuid ELSE persona_id END
             WHERE id = $1 AND updated_at = $2
            RETURNING id                   AS "id: PhaseId",
                      graph_id             AS "graph_id: StepGraphId",
                      position,
                      name,
                      fan_out,
                      gate                 AS "gate: htui_core::model::Gate",
                      gate_hard,
                      retry_limit,
                      input_kinds,
                      output_kind,
                      isolation            AS "isolation: Isolation",
                      command_queue        AS "command_queue: htui_core::model::CommandQueue",
                      verify_command,
                      template_name,
                      template_version,
                      token_budget,
                      persona_id           AS "persona_id: PersonaId",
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
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.position,
            patch.template_name,
            patch.gate_hard,
            patch.input_kinds.as_deref(),
            persona.is_some(),
            persona.flatten().map(PersonaId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| phase_fk_refused(err, &written))?;

        match updated {
            Some(row) => {
                if let Some((before, before_edges)) = shape {
                    let mut after: Vec<StepGraphPhase> = before
                        .iter()
                        .map(|phase| {
                            if phase.id == id {
                                row.clone()
                            } else {
                                phase.clone()
                            }
                        })
                        .collect();
                    after.sort_by_key(|phase| phase.position);
                    if let Some(edges) =
                        default_edges_follow(&before, &before_edges, &after, EdgeId::new)
                    {
                        Box::pin(replace_edges(&mut tx, graph, &edges)).await?;
                    }
                }
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                tx.rollback().await.map_err(map_sqlx)?;
                cas_miss(self.phase_row(id).await?, "step_graph_phase", id)
            }
        }
    }

    /// A graph's phases ordered by `position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn phases_impl(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        self.phase_rows(graph).await
    }

    /// MOD-137 D10 in one transaction (blueprint §T3.4). The CAS on `revision` is the bump and
    /// the graph row lock (F7); every refusal the conformance suite pins is decided by a pre-read
    /// or a shared pure rule before the first write (F6), in `MemStore`'s order, so the sentences
    /// are its own. The position and name uniques are deferred for the swap a reorder needs and
    /// forced immediate before the read-back, so a clash the pre-reads missed surfaces at a
    /// statement, never at `COMMIT`.
    ///
    /// The nested writers and reads are boxed: inline, their futures made this one's poll frame
    /// overflow the 2 MiB debug test stack under the conformance suite.
    ///
    /// # Errors
    ///
    /// The trait's, in its order; anything else through [`map_sqlx`].
    pub(super) async fn replace_graph_impl(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query!(
            "SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED"
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // 1. CAS + bump + lock.
        let owner = sqlx::query!(
            r#"
            UPDATE step_graph SET revision = revision + 1
             WHERE id = $1 AND revision = $2
            RETURNING project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId"
            "#,
            graph.as_uuid(),
            expected_revision,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(owner) = owner else {
            tx.rollback().await.map_err(map_sqlx)?;
            return match Box::pin(self.graph_body(graph)).await? {
                None => Err(StoreError::NotFound {
                    entity: "step_graph",
                    id: graph.to_string(),
                }),
                Some(current) => Ok(CasOutcome::Stale(current)),
            };
        };
        let scope =
            GraphScope::from_columns(owner.project_id, owner.workspace_id).ok_or_else(|| {
                StoreError::Backend(format!(
                    "step_graph `{graph}` has both project_id and workspace_id (ck_step_graph_owner)"
                ))
            })?;

        // 2. The body's own shape.
        if let Some(refusal) = graph_body_shape_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }

        // 3. The name in the graph's scope.
        let taken = sqlx::query_scalar!(
            r#"
            SELECT EXISTS (SELECT 1 FROM step_graph
                            WHERE id <> $1 AND name = $2
                              AND project_id IS NOT DISTINCT FROM $3
                              AND workspace_id IS NOT DISTINCT FROM $4) AS "taken!"
            "#,
            graph.as_uuid(),
            body.graph.name,
            scope.project_id().map(ProjectId::as_uuid),
            scope.workspace_id().map(WorkspaceId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if taken {
            return Err(StoreError::Constraint(graph_name_is_taken(
                &body.graph.name,
                scope,
            )));
        }

        // 4. Phase and edge ids another graph holds, the first in body order.
        let node_ids: Vec<Uuid> = body
            .nodes
            .iter()
            .map(|node| node.phase.id.as_uuid())
            .collect();
        let foreign_phases = sqlx::query_scalar!(
            r#"
            SELECT id AS "id: PhaseId" FROM step_graph_phase
             WHERE id = ANY($1) AND graph_id <> $2
            "#,
            &node_ids,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(node) = body
            .nodes
            .iter()
            .find(|node| foreign_phases.contains(&node.phase.id))
        {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_phase",
                node.phase.id,
            )));
        }
        let edge_ids: Vec<Uuid> = body.edges.iter().map(|edge| edge.id.as_uuid()).collect();
        let foreign_edges = sqlx::query_scalar!(
            r#"
            SELECT id AS "id: EdgeId" FROM step_graph_edge
             WHERE id = ANY($1) AND graph_id <> $2
            "#,
            &edge_ids,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(edge) = body
            .edges
            .iter()
            .find(|edge| foreign_edges.contains(&edge.id))
        {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_edge",
                edge.id,
            )));
        }

        // 5. Personas, then agents, that name no row; `FOR KEY SHARE` holds what was found, so a
        //    concurrent `delete_persona` waits for this transaction.
        let persona_refs = body_persona_refs(&body);
        let persona_ids: Vec<Uuid> = persona_refs.iter().map(|(_, id)| id.as_uuid()).collect();
        let personas = sqlx::query_scalar!(
            r#"SELECT id AS "id: PersonaId" FROM persona WHERE id = ANY($1) FOR KEY SHARE"#,
            &persona_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some((column, id)) = persona_refs
            .into_iter()
            .find(|(_, id)| !personas.contains(id))
        {
            return Err(StoreError::Constraint(references_no_row(
                column, id, "persona",
            )));
        }
        let agent_refs = body_agent_refs(&body);
        let agent_ids: Vec<Uuid> = agent_refs.iter().map(|(_, id)| id.as_uuid()).collect();
        let agents = sqlx::query_scalar!(
            r#"SELECT id AS "id: AgentId" FROM agent WHERE id = ANY($1) FOR KEY SHARE"#,
            &agent_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some((column, id)) = agent_refs.into_iter().find(|(_, id)| !agents.contains(id)) {
            return Err(StoreError::Constraint(references_no_row(
                column, id, "agent",
            )));
        }
        // MOD-143 S6: each subgraph node's graph, read `FOR SHARE` so it stays while this
        // transaction lives, then `MemStore`'s three refusals in body order.
        if let Some(refusal) = Box::pin(subgraph_ref_refusal_on(&mut tx, scope, &body)).await? {
            return Err(StoreError::Constraint(refusal));
        }

        // 6. Topology and the node CHECKs, then MOD-138 D9's shared walk validator.
        if let Some(refusal) = graph_body_topology_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = graph_body_walk_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }

        // 7. The graph row's two editable columns; a name taken by a graph committed after step
        //    3's read is the scope's unique, worded as step 3 words it (review R1 A-L3).
        sqlx::query!(
            "UPDATE step_graph SET name = $2, description = $3 WHERE id = $1",
            graph.as_uuid(),
            body.graph.name,
            body.graph.description,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| graph_name_refused(err, &body.graph.name, scope))?;

        // 8. The dropped nodes, cascading their candidates, parts, edges and phase bindings;
        //    what is left of the graph's phases is the kept set.
        sqlx::query!(
            "DELETE FROM step_graph_phase WHERE graph_id = $1 AND NOT (id = ANY($2))",
            graph.as_uuid(),
            &node_ids,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let kept = sqlx::query_scalar!(
            r#"SELECT id AS "id: PhaseId" FROM step_graph_phase WHERE graph_id = $1"#,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let kept_ids: Vec<Uuid> = kept.iter().map(|id| id.as_uuid()).collect();

        // 9. Candidates and parts are replaced wholesale (the edges in step 11, also whole).
        sqlx::query!(
            "DELETE FROM phase_agent WHERE phase_id = ANY($1)",
            &kept_ids
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!("DELETE FROM phase_part WHERE phase_id = ANY($1)", &kept_ids)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        // 10. Kept nodes in place, new ones through the shared insert; both write every column
        //     (MOD-141 M2 D1).
        for node in &body.nodes {
            let phase = &node.phase;
            if kept.contains(&phase.id) {
                Box::pin(update_kept_phase(&mut tx, phase))
                    .await
                    .map_err(|err| phase_fk_refused(err, phase))?;
            } else {
                Box::pin(insert_phase(&mut *tx, phase))
                    .await
                    .map_err(|err| phase_fk_refused(err, phase))?;
            }
        }

        // 11. Candidates in one statement, then parts row by row, then the edges whole through
        //     the shared `replace_edges` (MOD-138 D7's writers use it too).
        let agents: Vec<&PhaseAgent> = body.nodes.iter().flat_map(|node| &node.agents).collect();
        if !agents.is_empty() {
            let phases: Vec<Uuid> = agents.iter().map(|row| row.phase_id.as_uuid()).collect();
            let positions: Vec<i32> = agents.iter().map(|row| row.position).collect();
            let agent_ids: Vec<Uuid> = agents.iter().map(|row| row.agent_id.as_uuid()).collect();
            let models: Vec<String> = agents.iter().map(|row| row.model.clone()).collect();
            sqlx::query!(
                r#"
                INSERT INTO phase_agent (phase_id, position, agent_id, model)
                SELECT t.phase_id, t.position, t.agent_id, t.model
                  FROM UNNEST($1::uuid[], $2::int4[], $3::uuid[], $4::text[])
                       AS t(phase_id, position, agent_id, model)
                "#,
                &phases,
                &positions,
                &agent_ids,
                &models,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        for part in body.nodes.iter().flat_map(|node| &node.parts) {
            Box::pin(insert_part(&mut tx, part)).await?;
        }
        Box::pin(replace_edges(&mut tx, graph, &body.edges)).await?;

        // 12. F6's backstop: a clash the pre-reads missed is a statement error here.
        sqlx::query!("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        // 13-14. What this transaction wrote, then commit.
        let written = Box::pin(graph_body_on(&mut tx, graph))
            .await?
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "step_graph `{graph}` vanished inside its own replace"
                ))
            })?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(written))
    }

    /// MOD-137 D11 (blueprint §1.4 row 8): bump first, then the delete, whose cascade takes the
    /// candidates, parts, edges and phase bindings.
    ///
    /// The bump's join reuses the phase row it read before waiting on the graph row lock (review
    /// R1 A-M1), so it can land for a phase a concurrent transaction deleted; the `DELETE`, a new
    /// statement with a new snapshot, is what decides existence, and a miss rolls the bump back.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_phase"` for an unknown id.
    pub(super) async fn delete_phase_impl(&self, id: PhaseId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        // MOD-138 D7: the graph's shape under the bump's lock, before the delete.
        let mut shape = None;
        let deleted = if let Some(graph) = bump_graph_of_phase(&mut tx, id).await? {
            shape = Some((graph, Box::pin(graph_shape_on(&mut tx, graph)).await?));
            sqlx::query!("DELETE FROM step_graph_phase WHERE id = $1", id.as_uuid())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .rows_affected()
        } else {
            0
        };
        if deleted == 0 {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_phase",
                id: id.to_string(),
            });
        }
        if let Some((graph, (before, before_edges))) = shape {
            let after: Vec<StepGraphPhase> = before
                .iter()
                .filter(|phase| phase.id != id)
                .cloned()
                .collect();
            if let Some(edges) = default_edges_follow(&before, &before_edges, &after, EdgeId::new) {
                Box::pin(replace_edges(&mut tx, graph, &edges)).await?;
            }
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-137 D11 (blueprint §1.4 row 9): bump through the edge, then the delete.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_edge"` for an unknown id.
    pub(super) async fn delete_edge_impl(&self, id: EdgeId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let bumped = sqlx::query_scalar!(
            r#"
            UPDATE step_graph g SET revision = g.revision + 1
              FROM step_graph_edge e
             WHERE e.id = $1 AND g.id = e.graph_id
            RETURNING g.id AS "id: StepGraphId"
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // Review R1 A-M1: the bump may have joined an edge deleted while it waited; the `DELETE`
        // decides, and a miss rolls the bump back.
        let deleted = if bumped.is_some() {
            sqlx::query!("DELETE FROM step_graph_edge WHERE id = $1", id.as_uuid())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .rows_affected()
        } else {
            0
        };
        if deleted == 0 {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_edge",
                id: id.to_string(),
            });
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-137 D11 (blueprint §1.4 row 10): bump first, then every candidate of the phase; the
    /// bump stands when there were none.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_phase"` for an unknown phase.
    pub(super) async fn delete_phase_agents_impl(&self, phase: PhaseId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        // Review R1 A-M1: the bump may have joined a phase deleted while it waited, and the
        // candidates' `DELETE` touches no row for a phase with none, so a new statement decides
        // existence (and holds the row against a delete until commit); a miss rolls back.
        let exists = bump_graph_of_phase(&mut tx, phase).await?.is_some()
            && sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM step_graph_phase WHERE id = $1 FOR KEY SHARE"#,
                phase.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
        if !exists {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_phase",
                id: phase.to_string(),
            });
        }
        sqlx::query!(
            "DELETE FROM phase_agent WHERE phase_id = $1",
            phase.as_uuid()
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// A graph's edges in blueprint §1.3's order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn graph_edges_impl(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>> {
        graph_edges_on(&self.pool, graph).await
    }

    /// A phase's parts by `position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn phase_parts_impl(&self, phase: PhaseId) -> Result<Vec<PhasePart>> {
        phase_parts_on(&self.pool, phase).await
    }

    /// The whole body, read in one `REPEATABLE READ READ ONLY` transaction (review R1 A-L2):
    /// `graph_body_on`'s five statements share one snapshot, so a write committed between
    /// two of them cannot tear the body (a graph row of one revision with phases of another).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn graph_body_impl(&self, graph: StepGraphId) -> Result<Option<GraphBody>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let body = graph_body_on(&mut tx, graph).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(body)
    }
}

/// MOD-26 D5, MOD-137 D7, MOD-141 M2 D2, MOD-143 R1 F3: a phase row's seven foreign keys
/// (`fk_step_graph_phase_persona`, the four divide columns' and the judge's; 0003 left the
/// judge's unnamed: Postgres's own `<table>_<column>_fkey`; and the subgraph graph's) in
/// `MemStore`'s sentence (every other
/// `23xxx` stays raw, `error.rs`);
/// anything else through [`map_sqlx`]. Sound only because the writer decided the position and
/// name clashes before the statement (blueprint §T2.2): the deferrable uniques are checked after
/// every FK trigger, so an FK error no longer means "no clash". `create_phase` reaches it only
/// for a row deleted after [`phase_reference_refusal`]'s pre-read; `update_phase`'s one column
/// (`persona_id`) has no rival reference to order against.
pub(super) fn phase_fk_refused(err: sqlx::Error, phase: &StepGraphPhase) -> StoreError {
    let refs: [(&str, &str, Option<Uuid>, &str); 7] = [
        (
            "fk_step_graph_phase_persona",
            "step_graph_phase.persona_id",
            phase.persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_planner_persona",
            "step_graph_phase.planner_persona_id",
            phase.planner_persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_integrate_persona",
            "step_graph_phase.integrate_persona_id",
            phase.integrate_persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_planner_agent",
            "step_graph_phase.planner_agent_id",
            phase.planner_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "fk_step_graph_phase_integrate_agent",
            "step_graph_phase.integrate_agent_id",
            phase.integrate_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "step_graph_phase_judge_agent_id_fkey",
            "step_graph_phase.judge_agent_id",
            phase.judge_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "fk_step_graph_phase_subgraph",
            "step_graph_phase.subgraph_graph_id",
            phase.subgraph_graph_id.map(StepGraphId::as_uuid),
            "step_graph",
        ),
    ];
    if let sqlx::Error::Database(db) = &err
        && let Some((_, column, Some(id), table)) = refs
            .iter()
            .find(|(constraint, ..)| db.constraint() == Some(*constraint))
    {
        return StoreError::Constraint(references_no_row(column, id, table));
    }
    map_sqlx(err)
}

/// MOD-139 M1 F1: `fk_run_step_parent_step`'s `23503` in `MemStore`'s sentence. The key is
/// `(run_id, parent_step_id)`, so an unknown parent and a step of another run are one violation
/// and one sentence; anything else through [`map_sqlx`].
pub(super) fn parent_fk_refused(
    err: sqlx::Error,
    parent: Option<StepId>,
    run: RunId,
) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some("fk_run_step_parent_step")
        && let Some(parent) = parent
    {
        return StoreError::Constraint(references_no_row(
            "run_step.parent_step_id",
            parent,
            &format!("run_step of run {run}"),
        ));
    }
    map_sqlx(err)
}

/// MOD-143 S5: `create_run`'s `INSERT` refusals. `uq_run_parent_step_item`'s `23505` (a child
/// run raced in after the check) is [`child_run_exists`]'s sentence, `MemStore`'s; the rest
/// through [`workspace_fk_refused`].
pub(super) fn create_run_refused(err: sqlx::Error, new: &NewRun) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some("uq_run_parent_step_item")
        && let Some(step) = new.parent_step_id
    {
        return StoreError::Constraint(child_run_exists(step, new.item_id));
    }
    workspace_fk_refused(err, "fk_run_workspace")
}

/// MOD-125 M2 D10 (M1 review L-3): `constraint`'s `23503` (`fk_run_workspace`,
/// `fk_queue_entry_workspace`) in [`workspace_gone`]'s sentence, `MemStore`'s; anything else
/// through [`map_sqlx`].
pub(super) fn workspace_fk_refused(err: sqlx::Error, constraint: &str) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some(constraint)
    {
        return StoreError::Constraint(workspace_gone());
    }
    map_sqlx(err)
}

/// MOD-137 D3: the three `uq_step_graph_*_name` partial uniques' `23505` and the two owner FKs'
/// `23503` in `MemStore`'s sentences; anything else through [`map_sqlx`].
pub(super) fn graph_name_refused(err: sqlx::Error, name: &str, scope: GraphScope) -> StoreError {
    let sqlx::Error::Database(db) = &err else {
        return map_sqlx(err);
    };
    match (db.constraint(), scope) {
        (
            Some(
                "uq_step_graph_project_name"
                | "uq_step_graph_workspace_name"
                | "uq_step_graph_library_name",
            ),
            _,
        ) => StoreError::Constraint(graph_name_is_taken(name, scope)),
        (Some("step_graph_project_id_fkey"), GraphScope::Project(project)) => {
            StoreError::Constraint(references_no_row(
                "step_graph.project_id",
                project,
                "project",
            ))
        }
        (Some("fk_step_graph_workspace"), GraphScope::Workspace(workspace)) => {
            StoreError::Constraint(references_no_row(
                "step_graph.workspace_id",
                workspace,
                "workspace",
            ))
        }
        _ => map_sqlx(err),
    }
}

/// MOD-137 D5, F7: `graph`'s revision + 1, as the first statement of the caller's transaction
/// (graph row first, then its phase rows). `false` when no such graph (the writer's own statement
/// then refuses as it always has).
pub(super) async fn bump_graph(conn: &mut PgConnection, graph: StepGraphId) -> Result<bool> {
    let bumped = sqlx::query!(
        "UPDATE step_graph SET revision = revision + 1 WHERE id = $1",
        graph.as_uuid(),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(bumped.rows_affected() == 1)
}

/// [`bump_graph`] through a phase: `None` when the phase names no row.
///
/// `Some` does **not** prove the phase still exists (review R1 A-M1): after waiting on the graph
/// row lock, `UPDATE ... FROM` re-checks only the graph row and reuses the phase row it joined
/// before the wait, so a phase a concurrent transaction deleted still bumps. The caller's next
/// statement, which takes a new snapshot, must decide existence and roll back on a miss.
pub(super) async fn bump_graph_of_phase(
    conn: &mut PgConnection,
    phase: PhaseId,
) -> Result<Option<StepGraphId>> {
    sqlx::query_scalar!(
        r#"
        UPDATE step_graph g SET revision = g.revision + 1
          FROM step_graph_phase p
         WHERE p.id = $1 AND g.id = p.graph_id
        RETURNING g.id AS "id: StepGraphId"
        "#,
        phase.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-137 blueprint §T2.2 step 4, decided by the writer: after 0020 the deferrable
/// `uq_step_graph_phase_{position,name}` are checked after every FK trigger, so the statement
/// would report an unknown persona or agent before a clash. Run inside the writer's transaction,
/// after its bump has locked the graph row, against the row as it will be written; `except` is
/// the row's own id on an update. `new` is the id an insert mints (`None` on an update): one held
/// by any graph's phase is refused here, so the persona and agent pre-read cannot answer first
/// (review R1 A-L4). Position first, then name, then the id, `MemStore`'s order and sentences.
pub(super) async fn phase_clash(
    conn: &mut PgConnection,
    graph: StepGraphId,
    position: i32,
    name: &str,
    except: Option<PhaseId>,
    new: Option<PhaseId>,
) -> Result<Option<String>> {
    let clash = sqlx::query!(
        r#"
        SELECT EXISTS (SELECT 1 FROM step_graph_phase
                        WHERE graph_id = $1 AND position = $2
                          AND id IS DISTINCT FROM $4) AS "position!",
               EXISTS (SELECT 1 FROM step_graph_phase
                        WHERE graph_id = $1 AND name = $3
                          AND id IS DISTINCT FROM $4) AS "name!",
               EXISTS (SELECT 1 FROM step_graph_phase WHERE id = $5) AS "id!"
        "#,
        graph.as_uuid(),
        position,
        name,
        except.map(PhaseId::as_uuid),
        new.map(PhaseId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(if clash.position {
        Some(phase_position_is_taken(position, graph))
    } else if clash.name {
        Some(phase_name_is_taken(name, graph))
    } else {
        new.filter(|_| clash.id)
            .map(|id| already_exists("step_graph_phase", id))
    })
}

/// MOD-137 blueprint §T2.2 steps 5-6, decided by the writer: the six foreign-key triggers fire in
/// constraint creation order (0003's judge key is the oldest, so its trigger is not in the order
/// `MemStore` checks; then persona, planner persona, planner agent, integrate persona, integrate
/// agent), so a row with two bad references would name a different column than `MemStore`, which
/// checks the personas first, then planner, integrate and judge agents (MOD-141 M2 D2). One
/// pre-read inside the writer's transaction, after [`phase_clash`]; `None` when every named row
/// exists. A row deleted between this read and the insert still reaches [`phase_fk_refused`].
pub(super) async fn phase_reference_refusal(
    conn: &mut PgConnection,
    phase: &StepGraphPhase,
) -> Result<Option<String>> {
    let found = sqlx::query!(
        r#"
        SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $1)) AS "persona!",
               ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $2))
                   AS "planner_persona!",
               ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $3))
                   AS "integrate_persona!",
               ($4::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $4))
                   AS "planner_agent!",
               ($5::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $5))
                   AS "integrate_agent!",
               ($6::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $6))
                   AS "judge_agent!"
        "#,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.judge_agent_id.map(AgentId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    let personas = [
        (
            "step_graph_phase.persona_id",
            found.persona,
            phase.persona_id,
        ),
        (
            "step_graph_phase.planner_persona_id",
            found.planner_persona,
            phase.planner_persona_id,
        ),
        (
            "step_graph_phase.integrate_persona_id",
            found.integrate_persona,
            phase.integrate_persona_id,
        ),
    ];
    if let Some((column, _, Some(id))) = personas.into_iter().find(|(_, found, _)| !found) {
        return Ok(Some(references_no_row(column, id, "persona")));
    }
    let agents = [
        (
            "step_graph_phase.planner_agent_id",
            found.planner_agent,
            phase.planner_agent_id,
        ),
        (
            "step_graph_phase.integrate_agent_id",
            found.integrate_agent,
            phase.integrate_agent_id,
        ),
        (
            "step_graph_phase.judge_agent_id",
            found.judge_agent,
            phase.judge_agent_id,
        ),
    ];
    if let Some((column, _, Some(id))) = agents.into_iter().find(|(_, found, _)| !found) {
        return Ok(Some(references_no_row(column, id, "agent")));
    }
    Ok(None)
}

/// MOD-143 S6: `replace_graph`'s subgraph references (a graph scoped `scope`), in
/// [`graph_body_graph_refs`] order: the first that names no graph, an override graph, or a graph
/// `scope` cannot reach ([`subgraph_scope_reaches`]). The referenced graphs are read `FOR SHARE`.
pub(super) async fn subgraph_ref_refusal_on(
    conn: &mut PgConnection,
    scope: GraphScope,
    body: &GraphBody,
) -> Result<Option<String>> {
    let refs = graph_body_graph_refs(body);
    if refs.is_empty() {
        return Ok(None);
    }
    let ids: Vec<Uuid> = refs.iter().map(|(_, id)| id.as_uuid()).collect();
    let rows = sqlx::query!(
        r#"
        SELECT id           AS "id: StepGraphId",
               project_id   AS "project_id: ProjectId",
               workspace_id AS "workspace_id: WorkspaceId",
               is_override
          FROM step_graph WHERE id = ANY($1)
           FOR SHARE
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let workspaces = match scope {
        GraphScope::Project(project) => sqlx::query_scalar!(
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId"
              FROM workspace_project WHERE project_id = $1
            "#,
            project.as_uuid(),
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(map_sqlx)?,
        GraphScope::Workspace(_) | GraphScope::Library => Vec::new(),
    };
    for (column, child) in refs {
        let node = body
            .nodes
            .iter()
            .find(|node| node.phase.subgraph_graph_id == Some(child))
            .map_or("", |node| node.phase.name.as_str());
        let Some(row) = rows.iter().find(|row| row.id == child) else {
            return Ok(Some(references_no_row(column, child, "step_graph")));
        };
        if row.is_override {
            return Ok(Some(subgraph_graph_is_override(node, child)));
        }
        let Some(child_scope) = GraphScope::from_columns(row.project_id, row.workspace_id) else {
            return Err(StoreError::Backend(format!(
                "step_graph `{child}` has both project_id and workspace_id (ck_step_graph_owner)"
            )));
        };
        if !subgraph_scope_reaches(scope, child_scope, &workspaces) {
            return Ok(Some(subgraph_graph_out_of_scope(node, child)));
        }
    }
    Ok(None)
}

/// The one `INSERT INTO step_graph_phase ... RETURNING` (MOD-137 blueprint §T2.2), so
/// `create_phase` and `replace_graph` share the statement and its `.sqlx` entry. `updated_at` is
/// left to the server. The driver's error comes back raw for the caller's [`phase_fk_refused`].
pub(super) async fn insert_phase<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: &StepGraphPhase,
) -> std::result::Result<StepGraphPhase, sqlx::Error> {
    sqlx::query_as!(
        StepGraphPhase,
        r#"
        INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, gate_hard,
                                      retry_limit, input_kinds, output_kind, isolation,
                                      command_queue, verify_command, template_name,
                                      template_version, token_budget, persona_id, split,
                                      palette, plan_scope, planner_persona_id,
                                      planner_agent_id, planner_model, integrate_persona_id,
                                      integrate_agent_id, integrate_model, max_parts,
                                      deadline_seconds, judge_agent_id, judge_model,
                                      subgraph_graph_id, subgraph_source, needs_repo)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33)
        RETURNING id                   AS "id: PhaseId",
                  graph_id             AS "graph_id: StepGraphId",
                  position,
                  name,
                  fan_out,
                  gate                 AS "gate: htui_core::model::Gate",
                  gate_hard,
                  retry_limit,
                  input_kinds,
                  output_kind,
                  isolation            AS "isolation: Isolation",
                  command_queue        AS "command_queue: htui_core::model::CommandQueue",
                  verify_command,
                  template_name,
                  template_version,
                  token_budget,
                  persona_id           AS "persona_id: PersonaId",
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
        "#,
        phase.id.as_uuid(),
        phase.graph_id.as_uuid(),
        phase.position,
        phase.name,
        phase.fan_out,
        phase.gate.as_str(),
        phase.gate_hard,
        phase.retry_limit,
        &phase.input_kinds[..],
        phase.output_kind,
        phase.isolation.map(Isolation::as_str),
        phase.command_queue.as_str(),
        phase.verify_command.as_deref(),
        phase.template_name,
        phase.template_version,
        phase.token_budget,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.split.as_str(),
        phase.palette,
        phase.plan_scope.map(PlanScope::as_str),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.planner_model.as_deref(),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.integrate_model.as_deref(),
        phase.max_parts,
        phase.deadline_seconds,
        phase.judge_agent_id.map(AgentId::as_uuid),
        phase.judge_model.as_deref(),
        phase.subgraph_graph_id.map(StepGraphId::as_uuid),
        phase.subgraph_source.map(SubgraphSource::as_str),
        phase.needs_repo,
    )
    .fetch_one(executor)
    .await
}

/// The one `INSERT INTO step_graph_edge` (MOD-137 blueprint §T3.4), shared by `replace_graph`,
/// `seed_project` and `load_demo` so the three bind one statement and one `.sqlx` entry.
pub(in crate::pg) async fn insert_edge<'e, E: PgExecutor<'e>>(
    executor: E,
    edge: &StepGraphEdge,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO step_graph_edge (id, graph_id, from_phase_id, to_phase_id, kind, predicate, \
         loop_limit) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        edge.id.as_uuid(),
        edge.graph_id.as_uuid(),
        edge.from.as_uuid(),
        edge.to.as_uuid(),
        edge.kind.as_str(),
        // Review R1 B-L1: a JSON `null` predicate is SQL `NULL`, never `jsonb 'null'`.
        edge_predicate(edge).map(|predicate| &predicate.0),
        edge.loop_limit,
    )
    .execute(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-138 D7: `graph`'s phases and edges, read inside a per-row writer's transaction after its
/// bump, so the graph row lock is held and every graph-content writer that committed before it
/// is seen (READ COMMITTED: each statement takes a fresh snapshot). The readers' own literals,
/// so no new `.sqlx` entry.
pub(super) async fn graph_shape_on(
    conn: &mut PgConnection,
    graph: StepGraphId,
) -> Result<(Vec<StepGraphPhase>, Vec<StepGraphEdge>)> {
    let phases = phase_rows_on(&mut *conn, graph).await?;
    let edges = graph_edges_on(&mut *conn, graph).await?;
    Ok((phases, edges))
}

/// Replaces `graph`'s edges whole: `replace_graph`'s step 11 and MOD-138 D7's re-derivation.
/// The `DELETE` is the literal `replace_graph` always prepared (the offline hash is the literal),
/// then the one shared [`insert_edge`] per edge.
pub(super) async fn replace_edges(
    conn: &mut PgConnection,
    graph: StepGraphId,
    edges: &[StepGraphEdge],
) -> Result<()> {
    sqlx::query!(
        "DELETE FROM step_graph_edge WHERE graph_id = $1",
        graph.as_uuid()
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    for edge in edges {
        Box::pin(insert_edge(&mut *conn, edge)).await?;
    }
    Ok(())
}

/// `replace_graph`'s in-place write of a kept node: every column [`StepGraphPhase`] carries
/// (MOD-141 M2 D1). The driver's error comes back raw for the caller's [`phase_fk_refused`].
pub(super) async fn update_kept_phase(
    conn: &mut PgConnection,
    phase: &StepGraphPhase,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE step_graph_phase SET position = $3, name = $4, fan_out = $5, gate = $6,
            gate_hard = $7, retry_limit = $8, input_kinds = $9, output_kind = $10, isolation = $11,
            command_queue = $12, verify_command = $13, template_name = $14,
            template_version = $15, token_budget = $16, persona_id = $17, split = $18,
            palette = $19, plan_scope = $20, planner_persona_id = $21, planner_agent_id = $22,
            planner_model = $23, integrate_persona_id = $24, integrate_agent_id = $25,
            integrate_model = $26, max_parts = $27, deadline_seconds = $28, judge_agent_id = $29,
            judge_model = $30, subgraph_graph_id = $31, subgraph_source = $32, needs_repo = $33
         WHERE id = $1 AND graph_id = $2
        "#,
        phase.id.as_uuid(),
        phase.graph_id.as_uuid(),
        phase.position,
        phase.name,
        phase.fan_out,
        phase.gate.as_str(),
        phase.gate_hard,
        phase.retry_limit,
        &phase.input_kinds[..],
        phase.output_kind,
        phase.isolation.map(Isolation::as_str),
        phase.command_queue.as_str(),
        phase.verify_command.as_deref(),
        phase.template_name,
        phase.template_version,
        phase.token_budget,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.split.as_str(),
        phase.palette,
        phase.plan_scope.map(PlanScope::as_str),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.planner_model.as_deref(),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.integrate_model.as_deref(),
        phase.max_parts,
        phase.deadline_seconds,
        phase.judge_agent_id.map(AgentId::as_uuid),
        phase.judge_model.as_deref(),
        phase.subgraph_graph_id.map(StepGraphId::as_uuid),
        phase.subgraph_source.map(SubgraphSource::as_str),
        phase.needs_repo,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// One `phase_part` row (MOD-137 D8), written by `replace_graph` only.
pub(super) async fn insert_part(conn: &mut PgConnection, part: &PhasePart) -> Result<()> {
    sqlx::query!(
        "INSERT INTO phase_part (phase_id, position, key, title, brief, owned_paths, acceptance, \
         agent_id, model, persona_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        part.phase_id.as_uuid(),
        part.position,
        part.key,
        part.title,
        part.brief,
        &part.owned_paths[..],
        part.acceptance.as_deref(),
        part.agent_id.map(AgentId::as_uuid),
        part.model.as_deref(),
        part.persona_id.map(PersonaId::as_uuid),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}
