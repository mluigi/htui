//! The isolation levers: the default, the opt-in, and the settings checks.

use super::*;

// ---------------------------------------------------------------------------------------------
// MOD-91: the user's own Claude Code extensions stay out of the session
// ---------------------------------------------------------------------------------------------

/// The one literal pin of the levers (blueprint B1): what T1 case 1 probed against `claude`
/// 2.1.294. Every other case composes its argv from [`ISOLATION_ARGS`].
#[test]
fn isolation_args_are_the_probed_levers() {
    assert_eq!(
        ISOLATION_ARGS[..],
        [
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--disable-slash-commands",
            "--setting-sources",
            "",
        ],
    );
}

/// Where [`ISOLATION_ARGS`] start in `args`, asserting that they appear once, as one contiguous
/// window, and that neither lever appears anywhere else.
fn levers_at(args: &[String]) -> usize {
    let at: Vec<usize> = args
        .windows(ISOLATION_ARGS.len())
        .enumerate()
        .filter(|(_, window)| *window == ISOLATION_ARGS)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(at.len(), 1, "one window of levers: {args:?}");
    for lever in ISOLATION_ARGS {
        assert_eq!(
            args.iter().filter(|arg| *arg == lever).count(),
            1,
            "{lever} once: {args:?}"
        );
    }
    at[0]
}

/// The sessions D2 names, each with the MCP config path `io_in` would pass: a fresh one, a
/// resume, a tool-less help turn, and one with every field set, a server and a prompt port.
fn lever_grid() -> Vec<(&'static str, SessionSpec, Option<&'static Path>)> {
    let fresh = spec(PathBuf::from("/scratch"));
    let mut resuming = spec(PathBuf::from("/scratch"));
    resuming.resume = Some(AgentSessionRef::new("older-session"));
    let mut tool_less_spec = full_spec();
    tool_less_spec.tools = tool_less();
    let mut full = full_spec();
    full.mcp = vec![htui_server()];
    let (port, _ask) = bridge();
    full.prompt = Some(port);
    vec![
        ("fresh", fresh, None),
        ("resuming", resuming, None),
        ("tool-less", tool_less_spec, None),
        ("full", full, Some(Path::new(CONFIG_PATH))),
    ]
}

/// MOD-91 D1, D2: a row that has not opted back in carries the levers on every session, tool-less
/// help turns and resumes included.
#[test]
fn argv_isolates_by_default() {
    for (name, spec, config) in lever_grid() {
        let args = argv(
            &[],
            &cli_settings("acceptEdits", &[]),
            &spec,
            "minted-id",
            config,
            false,
        );
        assert_eq!(
            levers_at(&args) + ISOLATION_ARGS.len(),
            args.len(),
            "{name}: with no extra_args, the levers end the argv"
        );
    }
}

/// MOD-91 D3: a row that opts back in (`settings.user_extensions`) gets the same argv minus the
/// levers, and nothing else changes.
#[test]
fn argv_opt_in_drops_the_levers() {
    for (name, spec, config) in lever_grid() {
        let cli = cli_settings("acceptEdits", &["--x"]);
        let opted = argv(&[], &cli, &spec, "minted-id", config, true);
        let isolated = argv(&[], &cli, &spec, "minted-id", config, false);

        for lever in ISOLATION_ARGS.iter().filter(|arg| arg.starts_with("--")) {
            assert!(!opted.iter().any(|arg| arg == lever), "{name}: {opted:?}");
        }
        let at = levers_at(&isolated);
        assert_eq!(
            [&isolated[..at], &isolated[at + ISOLATION_ARGS.len()..]].concat(),
            opted,
            "{name}: the levers are the only difference"
        );
    }
}

/// MOD-91 D2: the levers come after the narrowing and before the operator's `extra_args`, so a
/// repeated flag there is still the operator's (7).
#[test]
fn the_levers_precede_extra_args() {
    let mut spec = full_spec();
    spec.mcp = vec![htui_server()];
    let (port, _ask) = bridge();
    spec.prompt = Some(port);
    let args = argv(
        &[],
        &cli_settings("acceptEdits", &["--y"]),
        &spec,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );

    let at = levers_at(&args);
    assert!(
        args[at - 1].starts_with("--disallowedTools="),
        "right after the narrowing: {args:?}"
    );
    assert_eq!(
        args[at + ISOLATION_ARGS.len()..],
        ["--y"],
        "right before extra_args, which stay last: {args:?}"
    );
}

/// MOD-91 D2: a tool-less help turn is isolated too: the levers follow `--strict-mcp-config` and
/// the deny list, and precede `extra_args`.
#[test]
fn a_tool_less_session_is_isolated_too() {
    let mut spec = full_spec();
    spec.tools = tool_less();
    let args = argv(
        &[],
        &cli_settings("acceptEdits", &["--x"]),
        &spec,
        "minted-id",
        None,
        false,
    );

    let at = levers_at(&args);
    assert_eq!(args[at - 2], "--strict-mcp-config", "{args:?}");
    assert!(args[at - 1].starts_with("--disallowedTools="), "{args:?}");
    assert_eq!(args[at + ISOLATION_ARGS.len()..], ["--x"], "{args:?}");
}

/// MOD-91 D8: a later `--settings` replaces `htui`'s own whole (T1 case 1a), so an isolated row
/// refuses one in `extra_args` unless its value is inline JSON setting `"disableAllHooks": true`.
/// Spaced or joined, a path (`htui` does not read the operator's file), `false`, the string
/// `"true"`, a key nested one level down, a non-object or JSON scalar, an empty value, a dangling
/// flag, one behind an unrelated flag, and a bad value whatever follows it are all refused. The
/// refusal names the flag and both fixes, and never the value: a settings value can carry an `env`
/// block (`R-SEC-2`).
#[test]
fn an_isolated_row_refuses_a_settings_that_drops_the_hooks_lever() {
    for extra in [
        &["--settings", r#"{"env":{"TOKEN":"s3cret"}}"#][..],
        &[r#"--settings={"env":{"TOKEN":"s3cret"}}"#],
        &["--settings", "/op/settings.json"],
        &["--settings=/op/settings.json"],
        &["--settings", r#"{"disableAllHooks":false}"#],
        &["--settings", "[1]"],
        &["--settings", r#"{"x":{"disableAllHooks":true}}"#],
        &["--settings", r#"{"disableAllHooks":"true"}"#],
        &["--settings="],
        &["--settings", "true"],
        &["--settings", "null"],
        &["--settings"],
        &["--x", "--settings", "/op/settings.json"],
        &[
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--settings",
            "/op/settings.json",
        ],
        &[
            "--settings",
            "/op/settings.json",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ],
    ] {
        let refused = refuse_settings_override(&cli_settings("acceptEdits", extra), false)
            .expect_err(&format!("{extra:?} must be refused"));
        let message = refused.to_string();
        assert!(
            message.starts_with("agent transport error: "),
            "a transport refusal, never a spawn failure: {refused:?}"
        );
        for named in [
            "--settings",
            "disableAllHooks",
            "set `mods (y/n)` to `y` in Settings > Agents",
        ] {
            assert!(
                message.contains(named),
                "{extra:?}: names {named}: {message}"
            );
        }
        for secret in ["s3cret", "/op/settings.json", "TOKEN"] {
            assert!(
                !message.contains(secret),
                "{extra:?}: never quotes the value: {message}"
            );
        }
    }
}

/// MOD-91 D8: a `--settings` that keeps the hooks lever passes, spaced, joined or whitespace-laden,
/// whatever else it sets; so does a row with no `--settings`, and a flag that only shares a prefix
/// with MOD-96 D2's (the match is exact).
#[test]
fn a_settings_that_keeps_the_hooks_lever_passes() {
    for extra in [
        &["--settings", r#"{"disableAllHooks":true}"#][..],
        &[r#"--settings={"disableAllHooks":true,"env":{"A":"b"}}"#],
        &[
            "--settings",
            r#"{ "disableAllHooks" : true, "env": { "A": "b" } }"#,
        ],
        &[],
        &["--x"],
        &["--setting-source", "user"],
    ] {
        refuse_settings_override(&cli_settings("acceptEdits", extra), false)
            .unwrap_or_else(|err| panic!("{extra:?} keeps the session isolated: {err}"));
    }
}

/// MOD-91 D8: a row that opts back in has nothing to keep, so its `extra_args` are not read.
#[test]
fn an_opted_in_row_is_never_checked_for_settings() {
    refuse_settings_override(
        &cli_settings("acceptEdits", &["--settings", "/op/settings.json"]),
        true,
    )
    .expect("an opted-in row is not this check's business");
}

/// MOD-96 D2: the CLI keeps the last `--setting-sources` (probe E1), so any one in an isolated
/// row's `extra_args` would read the settings files again, and their permission rules would answer
/// before `htui` is asked. Spaced or joined, with any value, `""` included, none, or behind another
/// flag, it is refused before its value is read. The refusal names the flag and the fix, and never
/// the value, nor any source name it could have carried.
#[test]
fn an_isolated_row_refuses_a_setting_sources_override() {
    for extra in [
        &["--setting-sources", "user"][..],
        &["--setting-sources=user,project,local"],
        &["--setting-sources", ""],
        &["--setting-sources="],
        &["--setting-sources"],
        &["--x", "--setting-sources", "project"],
        &[
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--setting-sources",
            "s3cret-source",
        ],
        &["--setting-sources", "s3cret-source"],
    ] {
        let refused = refuse_settings_override(&cli_settings("acceptEdits", extra), false)
            .expect_err(&format!("{extra:?} must be refused"));
        let message = refused.to_string();
        assert!(
            message.starts_with("agent transport error: "),
            "a transport refusal, never a spawn failure: {refused:?}"
        );
        for named in [
            "--setting-sources",
            "set `mods (y/n)` to `y` in Settings > Agents",
        ] {
            assert!(
                message.contains(named),
                "{extra:?}: names {named}: {message}"
            );
        }
        for value in ["s3cret", "user", "project", "local"] {
            assert!(
                !message.contains(value),
                "{extra:?}: never quotes the value: {message}"
            );
        }
    }
}

/// MOD-96 D2: a row that opts back in reads its settings files anyway, so its `--setting-sources`
/// is not read either.
#[test]
fn an_opted_in_row_is_never_checked_for_setting_sources() {
    refuse_settings_override(
        &cli_settings("acceptEdits", &["--setting-sources", "user,project,local"]),
        true,
    )
    .expect("an opted-in row is not this check's business");
}
