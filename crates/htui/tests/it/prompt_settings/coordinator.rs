//! The `coordinator` topic of `prompt_settings`.

use super::*;

/// `snapshot` with project entry `p`'s `coordinator` holding `held` (in its blob and in its row),
/// as a re-read after an applied write would carry it.
fn with_coordinator(
    snapshot: &SettingsSnapshot,
    p: usize,
    held: Option<Value>,
) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = &mut next.projects[p];
    let blob = entry
        .project
        .settings
        .as_object_mut()
        .expect("the project's settings are an object");
    match &held {
        Some(value) => blob.insert("coordinator".to_owned(), value.clone()),
        None => blob.remove("coordinator"),
    };
    entry
        .values
        .iter_mut()
        .find(|row| row.key == SettingKey::Coordinator)
        .expect("the entry lists `coordinator`")
        .value = held;
    next
}

/// MOD-136 M1 S11: the project's `coordinator` reads `not set` alone, as `light_model` does, and
/// its help says it cycles and lives on the project rung.
#[tokio::test]
async fn the_coordinator_row_shows_not_set() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::Coordinator, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "{frame}"
    );
    let flat = flat(&frame);
    assert!(
        flat.contains("The agent and model this project's coordinator runs on"),
        "{frame}"
    );
    assert!(
        flat.contains(
            "cycles through the enabled agents' models, then not set \u{b7} rungs project"
        ),
        "{frame}"
    );
    assert!(!flat.contains("range "), "no numeric range: {frame}");
}

/// MOD-136 M1 S11: the edit act on a project's `coordinator` opens no editor. Each press writes the
/// next enabled `(agent, model)` pair to the project rung against the project's token, and past
/// the last pair it clears the key.
#[tokio::test]
async fn the_edit_act_cycles_a_projects_coordinator_through_the_agents_then_clears() {
    let mut snapshot = demo_settings(&demo()).await;
    let base = snapshot.agents[0].clone();
    let alpha = agent_like(&base, "alpha", &["a1", "a2"], Some("a2"), true);
    let beta = agent_like(&base, "beta", &[], Some("b-default"), true);
    snapshot.agents = vec![alpha.clone(), beta.clone()];
    let token = project_token(&snapshot);
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));

    for (step, (agent, model)) in [
        (alpha.agent.id, "a1"),
        (alpha.agent.id, "a2"),
        (beta.agent.id, "b-default"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
        assert!(!section.captures_input(), "a choice opens no editor");
        let asked = bench.drained();
        let [
            Action::Store(StoreRequest::SetSetting {
                rung,
                key,
                value,
                expected,
                ..
            }),
        ] = asked.as_slice()
        else {
            panic!("press {step} writes the next pair, once: {asked:?}");
        };
        assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
        assert_eq!(*key, SettingKey::Coordinator);
        assert_eq!(*value, light(agent, model), "press {step}");
        assert_eq!(
            *expected,
            Some(token),
            "press {step} carries the project's token"
        );

        feed(
            &bench,
            &mut section,
            &with_coordinator(&snapshot, 0, Some(value.clone())),
        );
    }

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::Coordinator, 0).contains("beta \u{b7} b-default"),
        "the row names the agent and the model: {frame}"
    );

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::ClearSetting {
            rung,
            key,
            expected,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("past the last pair is `not set`, a clear: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    assert_eq!(*key, SettingKey::Coordinator);
    assert_eq!(*expected, token);

    feed(&bench, &mut section, &with_coordinator(&snapshot, 0, None));
    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("from `not set` the cycle starts again: {asked:?}");
    };
    assert_eq!(*value, light(alpha.agent.id, "a1"));
}

/// MOD-136 M1 S11: a stored value the resolver cannot read is read as `not set`, named under the
/// row, and the next press starts the cycle again rather than clearing a value it never showed.
#[tokio::test]
async fn a_stored_coordinator_the_resolver_cannot_read_is_noted() {
    let snapshot = demo_settings(&demo()).await;
    let bad = with_coordinator(
        &snapshot,
        0,
        Some(json!({ "agent_id": "nope", "model": "opus" })),
    );
    let (bench, mut section) = bench_from(&bad).await;
    move_to(&bench, &mut section, project_row(SettingKey::Coordinator));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::Coordinator, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "{frame}"
    );
    assert!(
        flat(&frame).contains("not an agent and a model; read as not set"),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { rung, value, .. })] = asked.as_slice() else {
        panic!("an unreadable value counts as not set, so the cycle starts: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(ids::PROJECT_VULKAN));
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    assert_eq!(*value, light(agy.id, &agy.models[0]));
}

/// MOD-136 M1 S11: with no enabled agent that offers a model and nothing stored, the edit act asks
/// nothing and says why, on a project's row and on the scope row's alike; a stored pair no agent
/// offers any more is cleared, so the key is not stuck.
#[tokio::test]
async fn with_no_agent_to_pick_the_coordinator_row_says_so() {
    let (_, _, snapshot) = bench_with(&demo()).await;
    let mut bare = snapshot.clone();
    bare.agents
        .retain(|summary| summary.agent.models.is_empty() && summary.agent.default_model.is_none());
    assert_eq!(bare.agents.len(), 2, "claude and claude-cli");

    for (row, p) in [
        (project_row(SettingKey::Coordinator), 0),
        (scope_row_row(), 1),
    ] {
        let (bench, mut section) = bench_from(&bare).await;
        move_to(&bench, &mut section, row);
        bench.key(&mut section, "e");
        assert!(
            bench.drained().is_empty(),
            "nothing to pick and nothing stored: nothing asked (entry {p})"
        );
        let frame = bench.render_section(&section, 100);
        assert!(
            flat(&frame).contains("no enabled agent offers a model"),
            "{frame}"
        );

        let stale = with_coordinator(&bare, p, Some(light(AgentId::new(), "gone")));
        feed(&bench, &mut section, &stale);
        bench.key(&mut section, "e");
        let asked = bench.drained();
        let [Action::Store(StoreRequest::ClearSetting { key, expected, .. })] = asked.as_slice()
        else {
            panic!("a pair no enabled agent offers is cleared (entry {p}): {asked:?}");
        };
        assert_eq!(*key, SettingKey::Coordinator);
        assert_eq!(*expected, stale.projects[p].project.updated_at);
    }
}

/// MOD-136 M1 S11: the workspace's scope row is a group of its own after the projects, headed by
/// its `@slug` and the word `workspace`, holding the `coordinator` row and nothing else.
#[tokio::test]
async fn the_workspaces_scope_row_is_a_group_with_its_own_coordinator_row() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let scope_row = snapshot.projects[1].project.clone();
    assert!(scope_row.slug.starts_with('@'), "{}", scope_row.slug);
    move_to(&bench, &mut section, scope_row_row());
    let frame = bench.render_section(&section, 100);

    assert!(
        has_heading(&frame, &format!("workspace {}", scope_row.slug)),
        "the scope row's group is headed by its slug and the word workspace: {frame}"
    );
    assert!(
        has_heading(&frame, "project Vulkan Tutorials"),
        "…beside the project's own: {frame}"
    );
    let rows = value_rows(&frame);
    let last = rows.last().expect("rows are drawn");
    assert_eq!(
        last.split_whitespace().collect::<Vec<_>>(),
        ["coordinator", "not", "set"],
        "the last row of the tree is the scope row's `coordinator`: {frame}"
    );
    let coordinators = rows
        .iter()
        .filter(|row| row.split_whitespace().next() == Some(SettingKey::Coordinator.key()))
        .count();
    assert!(coordinators >= 1, "{frame}");
    let heading_at = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .position(|line| line.trim_end() == format!("workspace {}", scope_row.slug))
        .expect("the heading is drawn");
    let after_heading = body(&frame)
        .into_iter()
        .filter_map(row_text)
        .skip(heading_at + 1)
        .filter(|line| SettingKey::from_key(line.split_whitespace().next().unwrap_or("")).is_some())
        .count();
    assert_eq!(after_heading, 1, "only `coordinator` is under it: {frame}");
}

/// MOD-136 M1 S11: the same cycle on the scope row writes the scope row's own `project.settings`
/// against the scope row's token, and the store takes it: the pair reads back from the scope
/// row's blob and the demo project's blob stays as it was.
#[tokio::test]
async fn the_scope_rows_cycle_writes_the_scope_rows_settings() {
    let backend = demo();
    let (bench, mut section, snapshot) = bench_with(&backend).await;
    let scope_row = snapshot.projects[1].project.clone();
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    move_to(&bench, &mut section, scope_row_row());

    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(!section.captures_input(), "a choice opens no editor");
    let asked = bench.drained();
    let [
        Action::Store(StoreRequest::SetSetting {
            rung,
            key,
            value,
            expected,
            ..
        }),
    ] = asked.as_slice()
    else {
        panic!("one write on the scope row: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::Project(scope_row.id));
    assert_eq!(*key, SettingKey::Coordinator);
    assert_eq!(*value, light(agy.id, &agy.models[0]));
    assert_eq!(*expected, Some(scope_row.updated_at));

    let after = applied(
        &backend,
        StoreRequest::SetSetting {
            scope: vulkan_scope(),
            rung: *rung,
            key: *key,
            value: value.clone(),
            expected: *expected,
        },
    )
    .await;
    assert_eq!(
        resolve_coordinator(Some(&after.projects[1].project.settings)),
        Some(LightModel {
            agent_id: agy.id,
            model: agy.models[0].clone(),
        }),
        "the store keeps it on the scope row"
    );
    assert_eq!(after.projects[1].values[0].value, Some(value.clone()));
    assert_eq!(
        resolve_coordinator(Some(&after.projects[0].project.settings)),
        None,
        "the demo project's own coordinator is untouched"
    );

    feed(&bench, &mut section, &after);
    let frame = bench.render_section(&section, 100);
    assert!(
        value_rows(&frame)
            .last()
            .is_some_and(|row| row.contains(&format!("agy \u{b7} {}", agy.models[0]))),
        "{frame}"
    );
}
