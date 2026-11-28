//! The argv: its order, the prompt, modes, budget, persona flags and exposure.

use super::*;

// ---------------------------------------------------------------------------------------------
// The invocation (§4.4), with no process in sight
// ---------------------------------------------------------------------------------------------

/// Every flag §4.4 verified, in the order blueprint B.2 fixes, with the row's own arguments in
/// front and the operator's `extra_args` behind — so a repeated flag is settled by the operator's
/// copy, which is the one the CLI keeps.
#[test]
fn argv_is_the_ana4_line_in_order() {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.model = Some("sonnet".to_owned());
    spec.extra_dirs = vec![PathBuf::from("/a"), PathBuf::from("/b")];
    spec.budget_micros = Some(300);

    let args = argv(
        &["--row-arg".to_owned()],
        &cli_settings("acceptEdits", &["--x"]),
        &spec,
        "minted-id",
        None,
        false,
    );

    assert_eq!(
        args,
        [
            &[
                "--row-arg",
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-mode",
                "acceptEdits",
                "--session-id",
                "minted-id",
                "--model",
                "sonnet",
                "--add-dir",
                "/a",
                "--add-dir",
                "/b",
                "--max-budget-usd",
                "0.000300",
            ][..],
            &ISOLATION_ARGS[..],
            &["--x"][..],
        ]
        .concat(),
    );
    assert!(
        !args.contains(&"--bare".to_owned()),
        "`--bare` is the seed's business and D92 dropped it there; the supervisor never adds one"
    );
}

/// The prompt is not on the command line, and the case says why rather than only that.
///
/// `-p` takes a positional prompt and the temptation is to put it there. An argv is world-readable
/// through `ps` on a shared box, so the prompt travels on stdin as the first user message instead
/// (blueprint P-2). Nothing in [`argv`]'s signature can carry it, and this asserts that the flag
/// that would have is bare.
#[test]
fn the_prompt_has_no_place_on_the_command_line() {
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &spec(PathBuf::from("/scratch")),
        "minted-id",
        None,
        false,
    );
    let after_p = args
        .iter()
        .position(|arg| arg == "-p")
        .map(|at| args[at + 1].clone())
        .expect("`-p` is always passed");
    assert_eq!(
        after_p, "--output-format",
        "`-p` is followed by the next flag, never by a prompt: {args:?}"
    );
}

/// `--session-id` and `--resume` are exclusive: the CLI refuses the pair (blueprint H-18), so the
/// spec's `resume` picks one and the minted id is simply unused.
#[test]
fn a_resuming_session_names_the_old_id_and_mints_nothing() {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.resume = Some(AgentSessionRef::new("older-session"));

    let args = argv(&[], &cli_settings("", &[]), &spec, "minted-id", None, false);

    assert!(
        args.windows(2)
            .any(|pair| pair == ["--resume", "older-session"]),
        "{args:?}"
    );
    assert!(
        !args.contains(&"--session-id".to_owned()) && !args.contains(&"minted-id".to_owned()),
        "the two flags are exclusive, so the mint does not travel beside the resume: {args:?}"
    );
}

/// Every value `args` passes `--permission-mode`, in order.
fn permission_modes(args: &[String]) -> Vec<&str> {
    args.windows(2)
        .filter(|pair| pair[0] == "--permission-mode")
        .map(|pair| pair[1].as_str())
        .collect()
}

/// MOD-96 D3: an isolated row that names no permission mode says [`ISOLATED_PERMISSION_MODE`]
/// rather than leave the CLI to pick one: no settings file is read, and the CLI's own default was
/// `auto` (probe F3). Rule 3's place, unchanged: right after the fixed flags, before the session id.
#[test]
fn isolated_session_with_no_mode_says_default() {
    assert_eq!(ISOLATED_PERMISSION_MODE, "default");
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &spec(PathBuf::from("/scratch")),
        "minted-id",
        None,
        false,
    );
    assert_eq!(
        permission_modes(&args),
        [ISOLATED_PERMISSION_MODE],
        "{args:?}"
    );
    let at = args
        .iter()
        .position(|arg| arg == "--permission-mode")
        .expect("the flag is passed");
    assert_eq!(args[at - 1], "--include-partial-messages", "{args:?}");
    assert_eq!(args[at + 2], "--session-id", "{args:?}");
}

/// MOD-96 D3: a row that opts back in and names no mode passes no flag: its settings files are
/// read, and their `defaultMode` is the operator's answer, not a mode `htui` picked.
#[test]
fn opted_in_session_with_no_mode_passes_none() {
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &spec(PathBuf::from("/scratch")),
        "minted-id",
        None,
        true,
    );
    assert!(!args.contains(&"--permission-mode".to_owned()), "{args:?}");
}

/// MOD-55 review M1 survives MOD-96 D3: a tool-less session drops the mode, the substituted one
/// included, because nothing is left for a mode to approve.
#[test]
fn tool_less_session_still_drops_the_mode() {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.tools = tool_less();
    for mode in ["", "acceptEdits"] {
        let args = argv(
            &[],
            &cli_settings(mode, &[]),
            &spec,
            "minted-id",
            None,
            false,
        );
        assert!(
            !args.contains(&"--permission-mode".to_owned()),
            "{mode:?}: {args:?}"
        );
    }
}

/// MOD-96 D3 fills only an empty mode: an operator's own passes as written, once, on an isolated
/// session too.
#[test]
fn an_operators_mode_passes_unchanged() {
    for mode in ["acceptEdits", "plan"] {
        let args = argv(
            &[],
            &cli_settings(mode, &[]),
            &spec(PathBuf::from("/scratch")),
            "minted-id",
            None,
            false,
        );
        assert_eq!(permission_modes(&args), [mode], "{args:?}");
        assert!(!args.contains(&"default".to_owned()), "{mode}: {args:?}");
    }
}

/// **F-10, and the reason this case exists at all.** `--max-budget-usd 0` is refused *before* the
/// CLI reads a byte of stdin — the recorded `claude_stream_json_budget_zero.jsonl` transcript is
/// two lines long, exit 1, no stdout whatsoever. A supervisor that passed the flag for an absent
/// cap would therefore turn "this project sets no per-run cap" into "this project cannot hold a
/// turn", and would do it silently.
#[test]
fn a_budget_that_is_absent_or_zero_or_negative_passes_no_flag() {
    for budget in [None, Some(0), Some(-1)] {
        let mut spec = spec(PathBuf::from("/scratch"));
        spec.budget_micros = budget;
        let args = argv(&[], &cli_settings("", &[]), &spec, "minted-id", None, false);
        assert!(
            !args.contains(&"--max-budget-usd".to_owned()),
            "budget {budget:?} must not reach the command line: {args:?}"
        );
    }
}

/// Micros → the decimal the flag takes, by integer arithmetic: the recorder's client-side cap and
/// the CLI's server-side one read one number, and a float round-trip is what would make them
/// disagree in the sixth place (D83, D90).
#[test]
fn usd_is_six_places_of_integer_arithmetic() {
    assert_eq!(usd(1_500_000), "1.500000");
    assert_eq!(usd(300), "0.000300");
    assert_eq!(usd(0), "0.000000");
    assert_eq!(usd(1), "0.000001", "the smallest cap the flag can express");
    assert_eq!(usd(1_000_000), "1.000000");
}

/// `args` up to the isolation levers, asserting that they end it: the cases whose subject is the
/// flag an isolated session's levers follow (MOD-91 D2), over a row with no `extra_args`.
fn without_levers(args: &[String]) -> &[String] {
    assert!(
        args.ends_with(&ISOLATION_ARGS.map(ToOwned::to_owned)),
        "the levers end a row with no extra_args: {args:?}"
    );
    &args[..args.len() - ISOLATION_ARGS.len()]
}

/// [`argv`] over a bare spec carrying `tools`, with `extra_args`.
fn narrowed_argv(tools: ToolExposure, extra_args: &[&str]) -> Vec<String> {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.tools = tools;
    argv(
        &[],
        &cli_settings("", extra_args),
        &spec,
        "minted-id",
        None,
        false,
    )
}

/// D11's position: both flags come right after the last pair and before the operator's
/// `extra_args`, each as one `=`-joined argument, and `deny_kinds` is inverted onto the deny list
/// after the names it already carries.
#[test]
fn persona_flags_follow_the_pairs_and_precede_extra_args() {
    let args = narrowed_argv(
        exposure(&["Read", "Grep"], &["mcp__x__y"], &[ToolKind::Execute]),
        &["--foo"],
    );
    assert_eq!(
        args,
        [
            &[
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-mode",
                "default",
                "--session-id",
                "minted-id",
                "--tools=Read,Grep",
                "--disallowedTools=mcp__x__y,Bash,BashOutput,KillShell",
            ][..],
            &ISOLATION_ARGS[..],
            &["--foo"][..],
        ]
        .concat(),
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--session-id", "minted-id"]),
        "the last pair is intact: {args:?}"
    );
}

/// I-1: `--allowedTools` auto-approves (probed), so no exposure ever produces it.
#[test]
fn allowed_tools_is_never_emitted() {
    let grid = [
        ToolExposure::default(),
        exposure(&["Read"], &[], &[]),
        exposure(&[], &["Bash"], &[]),
        exposure(&[], &[], &[ToolKind::Edit, ToolKind::Delete]),
        exposure(&["Read", "Grep"], &["mcp__x__y"], ToolKind::ALL),
    ];
    for tools in grid {
        let args = narrowed_argv(tools.clone(), &[]);
        assert!(
            !args.iter().any(|arg| arg.starts_with("--allowedTools")),
            "{tools:?} → {args:?}"
        );
    }
}

/// D11: `--tools=""` would disable every tool, so an empty allow-list passes no `--tools` at all.
#[test]
fn tools_is_absent_when_allow_is_empty() {
    let args = narrowed_argv(exposure(&[], &["Bash"], &[ToolKind::Read]), &[]);
    assert!(
        !args.iter().any(|arg| arg.starts_with("--tools")),
        "{args:?}"
    );
    assert!(
        args.iter().any(|arg| arg.starts_with("--disallowedTools=")),
        "the deny list still travels: {args:?}"
    );
}

/// D11: `deny_kinds: [edit]` is the four claude names that edit a file.
#[test]
fn deny_kinds_edit_yields_the_four_claude_names() {
    let args = narrowed_argv(exposure(&[], &[], &[ToolKind::Edit]), &[]);
    assert_eq!(
        without_levers(&args).last().map(String::as_str),
        Some("--disallowedTools=Edit,Write,MultiEdit,NotebookEdit"),
        "{args:?}"
    );
}

/// MOD-11 D17: an exposed `command_run` denies every OQ-5 prefix as `Bash(<prefix>:*)`, after
/// the names the exposure already denies, in the list's order.
#[test]
fn command_run_exposure_denies_the_heavy_bash_prefixes() {
    let mut tools = exposure(&[], &["mcp__x__y", "Bash(make:*)"], &[]);
    tools.command_run = true;
    let args = narrowed_argv(tools, &[]);
    let mut expected = vec!["mcp__x__y".to_owned(), "Bash(make:*)".to_owned()];
    for prefix in htui_core::model::kind::HEAVY_COMMAND_PREFIXES {
        let name = format!("Bash({prefix}:*)");
        if !expected.contains(&name) {
            expected.push(name);
        }
    }
    assert_eq!(
        expected.len(),
        2 + 14,
        "`make` was already denied: kept once"
    );
    assert_eq!(
        without_levers(&args).last().cloned(),
        Some(format!("--disallowedTools={}", expected.join(","))),
        "{args:?}"
    );
    assert!(
        args.iter()
            .any(|arg| arg.contains("Bash(cargo build:*)") && arg.contains("Bash(go test:*)")),
        "{args:?}"
    );
}

/// MOD-11 D17: no exposure, no Bash denial — a persona's deny list travels as it was.
#[test]
fn no_exposure_no_bash_denials() {
    let args = narrowed_argv(exposure(&[], &["mcp__x__y"], &[]), &[]);
    assert_eq!(
        without_levers(&args).last().map(String::as_str),
        Some("--disallowedTools=mcp__x__y"),
        "{args:?}"
    );
    let args = narrowed_argv(ToolExposure::default(), &[]);
    assert!(!args.iter().any(|arg| arg.contains("Bash(")), "{args:?}");
}

/// I-7: a step with no persona gets exactly today's command line.
#[test]
fn a_default_exposure_adds_no_flag() {
    let args = narrowed_argv(ToolExposure::default(), &[]);
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("--tools") || arg.starts_with("--disallowedTools")),
        "{args:?}"
    );
    assert_eq!(
        without_levers(&args).last().map(String::as_str),
        Some("minted-id"),
        "{args:?}"
    );
}
