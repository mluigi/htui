//! Launch settings: refused overrides, the session marker, the billing env, the levers.

use super::*;

/// MOD-55 review M1: the refusal comes before the spawn. The row names a command that does not
/// exist, so a driver that spawned first would answer `Spawn` instead of naming the flag.
#[cfg(unix)]
#[tokio::test]
async fn a_tool_less_start_with_widening_extra_args_is_refused_before_the_spawn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut row = scripted_row(&dir.path().join("absent"), serde_json::Map::new());
    row.settings["cli"]["extra_args"] = json!(["--dangerously-skip-permissions"]);
    let mut factory = DriverFactory::new();
    factory.register(
        htui_agent::cli::ADAPTER_ID,
        Box::new(ClaudeStreamAdapter) as Box<dyn htui_agent::registry::TransportBuilder>,
    );
    let driver = factory.driver_for(&row, None).expect("the row builds");
    let mut with = spec(dir.path().to_path_buf());
    with.tools = tool_less();

    let refused = driver
        .start(with, "hello".to_owned())
        .await
        .expect_err("a tool-less session refuses the row");

    assert!(
        matches!(&refused, DriverError::Transport(message)
            if message.contains("--dangerously-skip-permissions")),
        "{refused:?}"
    );
}

/// MOD-91 D8: the refusal comes before the spawn, as the widening one does. The row names a
/// command that does not exist, so a driver that spawned first would answer `Spawn` instead.
#[cfg(unix)]
#[tokio::test]
async fn an_isolated_start_with_an_overriding_settings_is_refused_before_the_spawn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut row = scripted_row(&dir.path().join("absent"), serde_json::Map::new());
    row.settings["cli"]["extra_args"] = json!(["--settings", "/op/settings.json"]);

    let Err(refused) = driver(&row)
        .start(spec(dir.path().to_path_buf()), "hello".to_owned())
        .await
    else {
        panic!("an isolated session refuses the row");
    };

    assert!(
        matches!(&refused, DriverError::Transport(message)
            if message.contains("--settings") && !message.contains("/op/settings.json")),
        "{refused:?}"
    );
}

/// MOD-91 D4: what a session would spawn carries `HTUI_SESSION=1` whether or not the row opts back
/// in, and neither the row's `launch.env` nor the spec's `env` can set it to anything else: it is
/// inserted after both.
#[cfg(unix)]
#[tokio::test]
async fn launch_for_marks_the_session_whatever_the_setting() {
    let dir = tempfile::tempdir().expect("temp dir");
    for user_extensions in [false, true] {
        for (row_env, spec_env) in [(None, None), (Some("0"), None), (None, Some("0"))] {
            let env = row_env
                .map(|value| serde_json::Map::from_iter([(SESSION_VAR.to_owned(), json!(value))]))
                .unwrap_or_default();
            let mut row = scripted_row(&dir.path().join("absent"), env);
            row.settings["user_extensions"] = json!(user_extensions);
            let driver = CliDriver::from_row(&row, DriverCaps::default()).expect("the row builds");
            let mut with = spec(dir.path().to_path_buf());
            if let Some(value) = spec_env {
                with.env.insert(SESSION_VAR.to_owned(), value.to_owned());
            }

            let resolved = driver.launch_for(&with).await.expect("the row resolves");

            assert_eq!(
                resolved.env.get(SESSION_VAR).map(String::as_str),
                Some("1"),
                "user_extensions {user_extensions}, row {row_env:?}, spec {spec_env:?}"
            );
        }
    }
    assert_eq!(SESSION_VAR, "HTUI_SESSION");
}

// ---------------------------------------------------------------------------------------------
// MOD-97 D5: a subscription-billed row's API-billing variables never reach the session
// ---------------------------------------------------------------------------------------------

/// The two neutral names the MOD-97 cases list. Not a vendor's: the list is row data (`R-AGT-5`).
#[cfg(unix)]
const BILLING_ENV: [&str; 2] = ["HTUI_TEST_VENDOR_KEY", "HTUI_TEST_VENDOR_TOKEN"];

/// What [`CliDriver::launch_for`] resolves for a row whose `launch.env` carries the first billing
/// name, whose settings list `billing_env` (or nothing, on `None`), and whose session's `spec.env`
/// carries the second name (the project-secret route) plus a plain `OTHER`.
#[cfg(unix)]
async fn cli_launch_with(
    billing: Billing,
    billing_env: Option<serde_json::Value>,
) -> htui_agent::launch::ResolvedLaunch {
    let dir = tempfile::tempdir().expect("temp dir");
    let env = serde_json::Map::from_iter([(BILLING_ENV[0].to_owned(), json!("row-value"))]);
    let mut row = scripted_row(&dir.path().join("absent"), env);
    row.billing = billing;
    if let Some(list) = billing_env {
        row.settings["api_billing_env"] = list;
    }
    cli_launch_for(&row, dir.path()).await
}

/// [`CliDriver::launch_for`] over `row`, with [`BILLING_ENV`]'s second name and `OTHER` in the
/// session's environment.
#[cfg(unix)]
async fn cli_launch_for(row: &AgentRow, cwd: &Path) -> htui_agent::launch::ResolvedLaunch {
    let driver = CliDriver::from_row(row, DriverCaps::default()).expect("the row builds");
    let mut with = spec(cwd.to_path_buf());
    with.env
        .insert(BILLING_ENV[1].to_owned(), "secret-value".to_owned());
    with.env.insert("OTHER".to_owned(), "kept".to_owned());
    driver.launch_for(&with).await.expect("the row resolves")
}

/// MOD-97 D1, D5: on a `subscription` row every listed name leaves the resolved environment,
/// whether the row's `launch.env` or the session's `spec.env` (a project secret) put it there, and
/// `env_remove` carries the whole list in order, so `spawn` removes an inherited copy too.
#[cfg(unix)]
#[tokio::test]
async fn launch_for_strips_the_billing_env_on_a_subscription_row() {
    let resolved = cli_launch_with(Billing::Subscription, Some(json!(BILLING_ENV))).await;

    for name in BILLING_ENV {
        assert!(!resolved.env.contains_key(name), "{name}: {resolved:?}");
    }
    assert_eq!(resolved.env.get("OTHER").map(String::as_str), Some("kept"));
    assert_eq!(resolved.env.get(SESSION_VAR).map(String::as_str), Some("1"));
    assert_eq!(resolved.env_remove, BILLING_ENV);
}

/// MOD-97 D2: a `per_token` row carrying the same list keeps every variable, so a copy of a
/// subscription row flipped to `per_token` bills the API without editing the list.
#[cfg(unix)]
#[tokio::test]
async fn launch_for_keeps_the_billing_env_on_a_per_token_row() {
    let resolved = cli_launch_with(Billing::PerToken, Some(json!(BILLING_ENV))).await;

    assert_eq!(
        resolved.env.get(BILLING_ENV[0]).map(String::as_str),
        Some("row-value")
    );
    assert_eq!(
        resolved.env.get(BILLING_ENV[1]).map(String::as_str),
        Some("secret-value")
    );
    assert!(resolved.env_remove.is_empty(), "{resolved:?}");
}

/// MOD-97 D2: a row without the list strips nothing, and neither does one whose settings document
/// is unreadable (it falls back to `AgentSettings::default()`, as every other setting does).
#[cfg(unix)]
#[tokio::test]
async fn launch_for_strips_nothing_without_the_list() {
    let without = cli_launch_with(Billing::Subscription, None).await;
    let empty = cli_launch_with(Billing::Subscription, Some(json!([]))).await;

    let dir = tempfile::tempdir().expect("temp dir");
    let env = serde_json::Map::from_iter([(BILLING_ENV[0].to_owned(), json!("row-value"))]);
    let mut unreadable = scripted_row(&dir.path().join("absent"), env);
    unreadable.settings = json!("x");
    let unreadable = cli_launch_for(&unreadable, dir.path()).await;

    for resolved in [without, empty, unreadable] {
        assert_eq!(
            resolved.env.get(BILLING_ENV[0]).map(String::as_str),
            Some("row-value"),
            "{resolved:?}"
        );
        assert_eq!(
            resolved.env.get(BILLING_ENV[1]).map(String::as_str),
            Some("secret-value"),
            "{resolved:?}"
        );
        assert!(resolved.env_remove.is_empty(), "{resolved:?}");
    }
}

/// MOD-97 (MOD-91 D4): a list naming `HTUI_SESSION` cannot unset the session marker; the name is
/// dropped from the list, so `spawn` never removes it either.
#[cfg(unix)]
#[tokio::test]
async fn a_billing_list_cannot_strip_the_session_marker() {
    let resolved = cli_launch_with(
        Billing::Subscription,
        Some(json!([SESSION_VAR, BILLING_ENV[0]])),
    )
    .await;

    assert_eq!(resolved.env.get(SESSION_VAR).map(String::as_str), Some("1"));
    assert_eq!(resolved.env_remove, [BILLING_ENV[0]]);
    assert!(!resolved.env.contains_key(BILLING_ENV[0]));
}

/// MOD-97 R1 L1: the marker is dropped from the list whatever its case, because Windows removes
/// environment names case-insensitively, so `htui_session` there would unset `HTUI_SESSION`.
#[cfg(unix)]
#[tokio::test]
async fn a_billing_list_cannot_strip_the_session_marker_in_another_case() {
    let lower = SESSION_VAR.to_ascii_lowercase();
    let resolved = cli_launch_with(
        Billing::Subscription,
        Some(json!([lower, "Htui_Session", BILLING_ENV[0]])),
    )
    .await;

    assert_eq!(resolved.env.get(SESSION_VAR).map(String::as_str), Some("1"));
    assert_eq!(resolved.env_remove, [BILLING_ENV[0]]);
}

/// MOD-97 R1 M1: a hand-written bare string is a one-name list, and a subscription row strips it,
/// rather than failing the settings document and stripping nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_bare_string_list_is_stripped_on_a_subscription_row() {
    let resolved = cli_launch_with(Billing::Subscription, Some(json!(BILLING_ENV[0]))).await;

    assert!(!resolved.env.contains_key(BILLING_ENV[0]), "{resolved:?}");
    assert_eq!(resolved.env_remove, [BILLING_ENV[0]]);
    assert_eq!(
        resolved.env.get(BILLING_ENV[1]).map(String::as_str),
        Some("secret-value"),
        "an unlisted name is kept"
    );
}

/// [`TURN_SCRIPT`], after copying the two [`BILLING_ENV`] variables it was started with (or `unset`)
/// to `$HTUI_GO_FILE.billing`, one per line.
#[cfg(unix)]
const BILLING_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n%s\n' "${HTUI_TEST_VENDOR_KEY-unset}" "${HTUI_TEST_VENDOR_TOKEN-unset}" > "$HTUI_GO_FILE.billing"
printf '%s\n' '<INIT>'
while IFS= read -r line; do
  printf '%s\n' '<REPLY>'
  printf '%s\n' '<RESULT>'
done
exit 0
"#;

/// MOD-97 D5 composed, through the factory and a real child: the row's `launch.env` carries the
/// first listed variable and the session's `spec.env` (a project secret) the second. A
/// `subscription` row's child sees neither; a `per_token` row's sees both.
#[cfg(unix)]
#[tokio::test]
async fn a_started_session_never_sees_the_billing_env_on_a_subscription_row() {
    for (billing, expected) in [
        (Billing::Subscription, "unset\nunset\n"),
        (Billing::PerToken, "row-value\nsecret-value\n"),
    ] {
        let tmp = tempfile::tempdir().expect("temp box");
        let mut scripted = scripted(tmp.path(), BILLING_SCRIPT);
        scripted.row.billing = billing;
        scripted.row.launch["env"][BILLING_ENV[0]] = json!("row-value");
        scripted.row.settings["api_billing_env"] = json!(BILLING_ENV);
        let mut with = spec(tmp.path().to_path_buf());
        with.env
            .insert(BILLING_ENV[1].to_owned(), "secret-value".to_owned());
        let mut session = start_with(&scripted.row, with).await;
        // The script records before it prints `init`, so the file exists by now.
        let _ = next(&mut session, "the banner").await;

        assert_eq!(
            std::fs::read_to_string(tmp.path().join("go.billing"))
                .expect("the script recorded its billing variables"),
            expected,
            "{billing:?}"
        );

        session.cancel(Duration::ZERO).await.expect("cancel");
    }
}

/// MOD-97 D6(a), the one case here that reads a seed row (H-7's exception): the seeded
/// `claude-cli` row never asks for `--bare`. Claude Code has no `--no-bare`, and `--bare` sets
/// `CLAUDE_CODE_SIMPLE=1` and makes authentication strictly an API key or an `apiKeyHelper`, so a
/// seed that asked for it would bill a subscription row to the key [`launch_for`] strips. The argv
/// is built straight from the row, without `launch_for`, which would resolve `${claude}` on the
/// `PATH`.
///
/// [`launch_for`]: CliDriver::launch_for
#[test]
fn the_seeded_cli_row_never_asks_for_bare() {
    let rows = htui_core::model::agent::seed_rows(
        chrono::DateTime::from_timestamp(1_788_393_600, 0).expect("a valid timestamp"),
    );
    let row = rows
        .iter()
        .find(|row| row.name == "claude-cli")
        .expect("the seed rows carry `claude-cli`");
    let launch: AgentLaunch =
        serde_json::from_value(row.launch.clone()).expect("the seeded launch parses");
    let settings: AgentSettings =
        serde_json::from_value(row.settings.clone()).expect("the seeded settings parse");
    let cli = settings
        .cli
        .expect("the seeded CLI row carries a cli block");

    let args = argv(
        &launch.args,
        &cli,
        &spec(PathBuf::from("/scratch")),
        "sid",
        None,
        settings.user_extensions,
    );

    assert!(!args.contains(&"--bare".to_owned()), "{args:?}");
    assert!(
        !cli.extra_args.contains(&"--bare".to_owned()),
        "{:?}",
        cli.extra_args
    );
    assert!(
        !launch.env.contains_key("CLAUDE_CODE_SIMPLE"),
        "the seed sets no `CLAUDE_CODE_SIMPLE`"
    );
}

/// [`TURN_SCRIPT`], after copying its own `HTUI_SESSION` (or `unset`) to `$HTUI_GO_FILE.session`.
#[cfg(unix)]
const SESSION_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s' "${HTUI_SESSION-unset}" > "$HTUI_GO_FILE.session"
printf '%s\n' '<INIT>'
while IFS= read -r line; do
  printf '%s\n' '<REPLY>'
  printf '%s\n' '<RESULT>'
done
exit 0
"#;

/// MOD-91 D1–D4 through a real child: an isolated row's process is started with the levers, an
/// opted-in row's without them, and both see `HTUI_SESSION=1`.
#[cfg(unix)]
#[tokio::test]
async fn a_started_session_spawns_the_levers_and_marks_its_environment() {
    for user_extensions in [false, true] {
        let tmp = tempfile::tempdir().expect("temp box");
        let mut scripted = scripted(tmp.path(), SESSION_SCRIPT);
        scripted.row.settings["user_extensions"] = json!(user_extensions);
        let mut session = start(&scripted.row, tmp.path()).await;
        // The script records before it prints `init`, so both files exist by now.
        let _ = next(&mut session, "the banner").await;

        let text = std::fs::read_to_string(&scripted.argv).expect("the script recorded its argv");
        let args: Vec<&str> = text.lines().collect();
        assert_eq!(
            args.windows(ISOLATION_ARGS.len())
                .any(|window| window == ISOLATION_ARGS),
            !user_extensions,
            "user_extensions {user_extensions}: {args:?}"
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("go.session"))
                .expect("the script recorded its HTUI_SESSION"),
            "1",
            "user_extensions {user_extensions}"
        );

        session.cancel(Duration::ZERO).await.expect("cancel");
    }
}
