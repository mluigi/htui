//! The `validation` topic of `prompt_settings`.

use super::*;

/// D11 for the switch: anything but on/off/true/false is refused by shape and asks nothing.
#[tokio::test]
async fn a_switch_that_is_not_on_or_off_is_refused_locally() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, project_row(SettingKey::BoxHostname));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "maybe");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "a shape refusal asks nothing");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("`box_hostname` is on or off, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );
}

/// D10: an empty field **clears** rather than writing a guessed constant, so the rung below — and
/// in the end the compiled table — answers.
#[tokio::test]
async fn an_empty_field_clears_when_the_rung_holds_a_value() {
    let backend = demo();
    let seeded = applied(
        &backend,
        set_app(SettingKey::MaxSkillTokens, json!(4_000), None),
    )
    .await;
    let token = app_token(&seeded, SettingKey::MaxSkillTokens);
    let (bench, mut section) = bench_from(&seeded).await;
    move_to(&bench, &mut section, app_row(SettingKey::MaxSkillTokens));

    bench.key(&mut section, "e");
    clear_field(&bench, &mut section);
    bench.key(&mut section, "enter");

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
        panic!("an empty field clears, once: {asked:?}");
    };
    assert_eq!(*rung, SettingRung::App);
    assert_eq!(*key, SettingKey::MaxSkillTokens);
    assert_eq!(*expected, token);
}

/// The other half of D10: clearing a rung that holds nothing is not a write at all, and saying so
/// beats a refusal from a store that was never asked.
#[tokio::test]
async fn an_empty_field_on_an_unset_rung_sends_nothing_and_says_so() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "nothing was asked of the store");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("nothing is set on this rung"), "{frame}");
    assert!(
        !error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("nothing is set")),
        "it is a report, not something to act on"
    );
}

/// D11: the section parses shape and nothing else, and its two sentences name the key the registry
/// spells.
#[tokio::test]
async fn a_shape_refusal_names_the_key() {
    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(&bench, &mut section, app_row(SettingKey::TokenBudget));

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "abc");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty(), "a shape refusal asks nothing");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("`token_budget` is a whole number, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );

    let (bench, mut section, _) = bench_with(&demo()).await;
    move_to(
        &bench,
        &mut section,
        app_row(SettingKey::PromptReserveFraction),
    );
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "abc");
    bench.key(&mut section, "enter");

    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).iter().any(|line| line
            .contains("`prompt_reserve_fraction` is a decimal fraction, or empty to clear")),
        "{:?}",
        error_text(&bench, &section, 100)
    );
}

/// H-6: `inf` and `nan` are the shape refusals `parse::<f64>()` does **not** make.
///
/// `"abc"` never reaches the guard — it fails the parse — so the `is_finite()` filter is what this
/// pins: on this toolchain `"inf".parse::<f64>()` is `Ok(f64::INFINITY)` and `"nan"` is `Ok(NaN)`,
/// and `Value::from` turns either into `Null`. Without the filter a `SetSetting` carrying `Null`
/// would leave for the seam and come back "not a finite JSON number" one round trip later; with it
/// the section says the fraction sentence and asks nothing at all.
#[tokio::test]
async fn inf_and_nan_are_refused_by_shape_and_never_leave_the_section() {
    for typed in ["inf", "nan"] {
        let (bench, mut section, _) = bench_with(&demo()).await;
        move_to(
            &bench,
            &mut section,
            app_row(SettingKey::PromptReserveFraction),
        );

        bench.key(&mut section, "e");
        clear_field(&bench, &mut section);
        type_at(&bench, &mut section, typed);
        bench.key(&mut section, "enter");

        assert!(
            bench.drained().is_empty(),
            "`{typed}` parses but is not a number to store, so nothing leaves the section"
        );
        let errors = error_text(&bench, &section, 100);
        assert!(
            errors.iter().any(|line| line
                .contains("`prompt_reserve_fraction` is a decimal fraction, or empty to clear")),
            "`{typed}` gets the fraction sentence: {errors:?}"
        );
        assert!(
            section.captures_input(),
            "`{typed}` leaves the editor open over its text, as any shape refusal does"
        );
    }
}
