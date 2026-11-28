//! The `light_model` topic of `prompt_settings`.

use super::*;

/// `snapshot` with its `light_model` row holding `held` under the token `at`, as the re-read after
/// an applied write would carry it.
fn with_light(
    snapshot: &SettingsSnapshot,
    held: Option<Value>,
    at: Option<DateTime<Utc>>,
) -> SettingsSnapshot {
    let mut next = snapshot.clone();
    let entry = next
        .app
        .iter_mut()
        .find(|entry| entry.key == SettingKey::LightModel)
        .expect("the snapshot carries all fifteen keys");
    entry.value = held;
    entry.updated_at = at;
    next
}

/// MOD-164 D7: on a fresh store the `light_model` row reads `not set` alone — no stored JSON,
/// no number, no unit — and its help says how it is chosen and where it lives.
#[tokio::test]
async fn the_light_model_row_shows_not_set() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    let frame = bench.render_section(&section, 100);

    assert_eq!(
        row_of(&frame, SettingKey::LightModel, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["light_model", "not", "set"],
        "{frame}"
    );
    let flat = flat(&frame);
    assert!(
        flat.contains("cycles through the enabled agents' models, then not set \u{b7} rungs app"),
        "{frame}"
    );
    assert!(!flat.contains("range "), "no numeric range: {frame}");
}

/// MOD-164 D7: the edit act opens no editor on the `light_model` row. Each press writes the next
/// `(agent, model)` pair of the enabled agents, in registry order and each agent's `models`
/// order — an agent with no models offers its `default_model` — and past the last pair it
/// clears the row (`not set`). A disabled agent offers nothing, and neither does an agent with
/// no models and no default.
#[tokio::test]
async fn the_edit_act_cycles_enabled_agents_pairs_then_not_set() {
    let mut snapshot = demo_settings(&demo()).await;
    let base = snapshot.agents[0].clone();
    let alpha = agent_like(&base, "alpha", &["a1", "a2"], Some("a2"), true);
    let gamma = agent_like(&base, "gamma", &["g1"], Some("g1"), false);
    let delta = agent_like(&base, "delta", &[], None, true);
    let beta = agent_like(&base, "beta", &[], Some("b-default"), true);
    snapshot.agents = vec![alpha.clone(), gamma, delta, beta.clone()];
    let (bench, mut section) = bench_from(&snapshot).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));

    let mut token: Option<DateTime<Utc>> = None;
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
        assert_eq!(*rung, SettingRung::App);
        assert_eq!(*key, SettingKey::LightModel);
        assert_eq!(*value, light(agent, model), "press {step}");
        assert_eq!(*expected, token, "press {step} carries the row's token");

        let at = DateTime::from_timestamp(1_800_000_000 + i64::try_from(step).expect("small"), 0)
            .expect("a valid timestamp");
        token = Some(at);
        feed(
            &bench,
            &mut section,
            &with_light(&snapshot, Some(value.clone()), token),
        );
    }

    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::LightModel, 0).contains("beta \u{b7} b-default"),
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
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::LightModel);
    assert_eq!(Some(*expected), token);

    feed(&bench, &mut section, &with_light(&snapshot, None, None));
    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("from `not set` the cycle starts again: {asked:?}");
    };
    assert_eq!(*value, light(alpha.agent.id, "a1"));
}

/// MOD-164 D7, unlike the graph editor's `agent_pairs`: an agent with no models and no default
/// offers nothing. The demo registry's two such agents are skipped, so the first press picks
/// `agy`'s first model; with only such agents there is nothing to pick and nothing is asked.
#[tokio::test]
async fn an_agent_with_no_models_and_no_default_is_left_out() {
    let (bench, mut section, snapshot) = bench_with(&demo()).await;
    let agy = demo_agent(&snapshot, "agy").agent.clone();
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::SetSetting { value, .. })] = asked.as_slice() else {
        panic!("one write: {asked:?}");
    };
    assert_eq!(*value, light(agy.id, &agy.models[0]));

    let mut bare = snapshot.clone();
    bare.agents
        .retain(|summary| summary.agent.models.is_empty() && summary.agent.default_model.is_none());
    assert_eq!(bare.agents.len(), 2, "claude and claude-cli");
    let (bench, mut section) = bench_from(&bare).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    bench.key(&mut section, "e");

    assert!(bench.drained().is_empty(), "nothing to pick, nothing asked");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains("no enabled agent offers a model"),
        "{frame}"
    );
}

/// MOD-164 D7: `not set` is a clear, which deletes the `app_setting` row, so the resolver is
/// back to "not configured". The set before it goes through the seam's own `validate`.
#[tokio::test]
async fn not_set_clears_the_row() {
    let backend = demo();
    let before = demo_settings(&backend).await;
    let agy = demo_agent(&before, "agy").agent.clone();
    let last = agy.models.last().expect("agy lists models").clone();

    let seeded = applied(
        &backend,
        set_app(SettingKey::LightModel, light(agy.id, &last), None),
    )
    .await;
    assert_eq!(
        resolve_light_model(&seeded.app_map()),
        Some(LightModel {
            agent_id: agy.id,
            model: last.clone(),
        })
    );
    let token = app_token(&seeded, SettingKey::LightModel);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::LightModel));
    let frame = bench.render_section(&section, 100);
    assert!(
        row_of(&frame, SettingKey::LightModel, 0).contains(&format!("agy \u{b7} {last}")),
        "{frame}"
    );

    bench.key(&mut section, "e");
    let asked = bench.drained();
    let [Action::Store(request @ StoreRequest::ClearSetting { expected, .. })] = asked.as_slice()
    else {
        panic!("the last pair moves on to `not set`: {asked:?}");
    };
    assert_eq!(*expected, token);

    let cleared = applied(&backend, request.clone()).await;
    let entry = cleared
        .app_entry(SettingKey::LightModel)
        .expect("the snapshot carries all fifteen keys");
    assert_eq!(entry.value, None, "the row is gone");
    assert_eq!(entry.updated_at, None);
    assert_eq!(resolve_light_model(&cleared.app_map()), None);

    feed(&bench, &mut section, &cleared);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        row_of(&frame, SettingKey::LightModel, 0)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["light_model", "not", "set"],
        "{frame}"
    );
}

/// MOD-164 D7: the seam refuses a malformed value with `validate`'s sentence.
#[tokio::test]
async fn a_malformed_light_model_is_refused_by_the_seam() {
    let (request, message) = refusal(
        serve(
            &demo(),
            &set_app(
                SettingKey::LightModel,
                json!({ "agent_id": "nope", "model": "opus" }),
                None,
            ),
        )
        .await,
    );
    assert_eq!(request, "set_setting");
    assert!(
        message.contains("`light_model` must be null or "),
        "the seam's own sentence: {message}"
    );
}
