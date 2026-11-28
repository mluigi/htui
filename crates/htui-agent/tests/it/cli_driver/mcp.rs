//! MCP servers on the argv: the stdio and http config shapes, caps, and the prompt tool.

use super::*;

/// I-7: a spec with no server gets exactly the pre-MOD-11 command line, flag for flag, plus the
/// isolation levers every session has carried since MOD-91.
#[test]
fn argv_without_mcp_is_unchanged() {
    let args = argv(
        &["--row-arg".to_owned()],
        &cli_settings("acceptEdits", &["--x"]),
        &full_spec(),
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
                "--max-budget-usd",
                "0.000300",
                "--tools=Read,Grep",
                "--disallowedTools=mcp__x__y",
            ][..],
            &ISOLATION_ARGS[..],
            &["--x"][..],
        ]
        .concat(),
    );
    assert!(mcp_configs(&args).is_empty(), "{args:?}");
    assert_eq!(htui_agent::cli::mcp_config(&[]), None);
}

/// D8: one `=`-joined `--mcp-config` argument (the CLI's variadic parse cannot swallow the next
/// token), after the last pair and before `--tools`, which is left as it was.
#[test]
fn argv_with_mcp_has_one_joined_config_before_tools() {
    let mut with = full_spec();
    with.mcp = vec![htui_server()];
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &with,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    let without = argv(
        &[],
        &cli_settings("", &[]),
        &full_spec(),
        "minted-id",
        None,
        false,
    );

    let configs = mcp_configs(&args);
    assert_eq!(configs.len(), 1, "{args:?}");
    assert!(configs[0].starts_with("--mcp-config="), "{args:?}");
    assert_eq!(
        configs[0],
        &format!("--mcp-config={CONFIG_PATH}"),
        "the path, joined"
    );
    let config_at = args
        .iter()
        .position(|arg| arg.starts_with("--mcp-config="))
        .expect("the config is there");
    let tools_at = args
        .iter()
        .position(|arg| arg.starts_with("--tools="))
        .expect("the allow-list is there");
    assert!(config_at < tools_at, "{args:?}");
    assert_eq!(
        args[config_at - 2..config_at],
        ["--max-budget-usd", "0.000300"],
        "right after the last pair: {args:?}"
    );
    assert_eq!(args[tools_at], "--tools=Read,Grep", "--tools is untouched");
    let rest: Vec<&String> = args
        .iter()
        .filter(|arg| !arg.starts_with("--mcp-config"))
        .collect();
    assert_eq!(
        rest,
        without.iter().collect::<Vec<_>>(),
        "the config is the only addition"
    );
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("--strict-mcp-config")),
        "the operator's own servers stay: {args:?}"
    );
}

/// D8: the JSON is the CLI's own `mcpServers` shape — keyed by name, `type: "stdio"`, `env` an
/// object — and serialises compactly in key order, and the argv carries only the file's path
/// (MOD-79): the JSON's `env` holds the session's `HTUI_MCP_TOKEN`.
#[test]
fn the_mcp_config_is_the_clis_stdio_shape() {
    let config = htui_agent::cli::mcp_config(&[htui_server()]).expect("one server, one config");
    let parsed: serde_json::Value = serde_json::from_str(&config).expect("the config is JSON");
    assert_eq!(
        parsed,
        serde_json::json!({
            "mcpServers": {
                "htui": {
                    "type": "stdio",
                    "command": "/abs/htui",
                    "args": ["mcp"],
                    "env": {
                        "HTUI_MCP_ADDR": "/run/htui-mcp-1-abcd/s",
                        "HTUI_MCP_TOKEN": "token-value",
                    },
                },
            },
        }),
    );
    assert!(
        !config.contains('\n') && !config.contains(": "),
        "compact: {config}"
    );
    assert!(
        config.find("HTUI_MCP_ADDR") < config.find("HTUI_MCP_TOKEN"),
        "env in key order: {config}"
    );

    let mut spec = spec(PathBuf::from("/scratch"));
    spec.mcp = vec![htui_server()];
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &spec,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    assert_eq!(
        mcp_configs(&args),
        [&format!("--mcp-config={CONFIG_PATH}")],
        "argv carries the file's path, never that JSON (MOD-79)"
    );
    for secret in ["token-value", "/run/htui-mcp-1-abcd/s", "mcpServers"] {
        assert!(
            !args.iter().any(|arg| arg.contains(secret)),
            "{secret} stays off the argv: {args:?}"
        );
    }
}

/// MOD-127 M2 D8: an Http server is the CLI's own `{"type":"http","url","headers"}` entry, with no
/// `command`, `args` or `env`, and stays beside a stdio one in the same file.
#[test]
fn an_http_server_renders_the_clis_http_shape() {
    let remote = McpServerSpec {
        transport: McpTransport::Http,
        url: Some("https://mcp.example.test/v1".to_owned()),
        headers: BTreeMap::from([
            ("X-Zone".to_owned(), "eu".to_owned()),
            (
                "Authorization".to_owned(),
                "Bearer planted-header".to_owned(),
            ),
        ]),
        ..McpServerSpec::new("docs", "", Vec::new(), BTreeMap::new())
    };
    let config = htui_agent::cli::mcp_config(&[htui_server(), remote]).expect("two servers");
    let parsed: serde_json::Value = serde_json::from_str(&config).expect("the config is JSON");
    assert_eq!(
        parsed["mcpServers"]["docs"],
        json!({
            "type": "http",
            "url": "https://mcp.example.test/v1",
            "headers": {
                "Authorization": "Bearer planted-header",
                "X-Zone": "eu",
            },
        }),
        "{config}"
    );
    assert_eq!(parsed["mcpServers"]["htui"]["type"], "stdio", "{config}");
    assert!(
        config.find("Authorization") < config.find("X-Zone"),
        "headers in key order: {config}"
    );
}

/// MOD-127 M2 D8: a header value is a credential like an `env` value, so `Debug` prints the name
/// and never the value, on the spec and on the session spec around it.
#[test]
fn headers_never_reach_debug() {
    let remote = McpServerSpec {
        transport: McpTransport::Http,
        url: Some("https://mcp.example.test/v1".to_owned()),
        headers: BTreeMap::from([(
            "Authorization".to_owned(),
            "Bearer planted-header".to_owned(),
        )]),
        ..McpServerSpec::new("docs", "", Vec::new(), BTreeMap::new())
    };
    let text = format!("{remote:?}");
    assert!(text.contains("Authorization"), "names stay: {text}");
    assert!(!text.contains("planted-header"), "{text}");

    let mut session = spec(PathBuf::from("/scratch"));
    session.mcp = vec![remote];
    let text = format!("{session:?}");
    assert!(!text.contains("planted-header"), "{text}");
}

/// MOD-127 M2 D8: a spec serialised before `transport` existed still decodes, as stdio, and a
/// stdio spec round-trips to the same value.
#[test]
fn a_stdio_spec_json_without_transport_still_decodes() {
    let old = json!({
        "name": "htui",
        "command": "/abs/htui",
        "args": ["mcp"],
        "env": { "HTUI_MCP_TOKEN": "token-value" },
    });
    let decoded: McpServerSpec = serde_json::from_value(old).expect("the old shape decodes");
    assert_eq!(
        decoded,
        McpServerSpec::new(
            "htui",
            "/abs/htui",
            vec!["mcp".to_owned()],
            BTreeMap::from([("HTUI_MCP_TOKEN".to_owned(), "token-value".to_owned())]),
        )
    );
    assert_eq!(decoded.transport, McpTransport::Stdio);
    assert_eq!(decoded.url, None);
    assert!(decoded.headers.is_empty());
    let again: McpServerSpec =
        serde_json::from_value(serde_json::to_value(&decoded).expect("serialises"))
            .expect("round-trips");
    assert_eq!(again, decoded);
}

/// MOD-127 M2 D7: the profile per transport: every CLI row takes stdio and http servers, an ACP row
/// stdio only, and a transport that declares nothing (the fake, [`DriverCaps::default`]) neither.
#[test]
fn caps_say_cli_stdio_http_acp_stdio_other_none() {
    let rows = htui_core::model::agent::seed_rows(chrono::DateTime::UNIX_EPOCH);
    let mut cli = 0;
    let mut acp = 0;
    for row in &rows {
        let caps = htui_agent::registry::caps_for(row);
        match row.transport {
            Transport::Cli => {
                cli += 1;
                assert!(
                    (caps.mcp_stdio, caps.mcp_http) == (true, true),
                    "{}",
                    row.name
                );
            }
            Transport::Acp => {
                acp += 1;
                assert!(
                    (caps.mcp_stdio, caps.mcp_http) == (true, false),
                    "{}",
                    row.name
                );
            }
        }
    }
    assert!(cli > 0 && acp > 0, "the seed rows hold both transports");
    let none = DriverCaps::default();
    assert!(!none.mcp_stdio && !none.mcp_http);
    let fake = htui_agent::fake::FakeDriver::full_caps();
    assert!(
        !fake.mcp_stdio && !fake.mcp_http,
        "the fake offers none unless a test says so"
    );
}

/// MOD-127 M2 D9: an MCP server's `deny` entries ride in `tools.deny` and reach
/// `--disallowedTools`; its `allow` entries never reach `--allowedTools` or `--tools` (an
/// allow-list entry widens, it does not narrow).
#[test]
fn deny_entries_in_tools_deny_become_disallowed_tools() {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.mcp = vec![htui_server()];
    spec.tools.deny = vec![
        "mcp__docs__delete_page".to_owned(),
        "mcp__docs__drop_space".to_owned(),
    ];
    let args = argv(
        &[],
        &cli_settings("", &[]),
        &spec,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    assert!(
        args.iter()
            .any(|arg| arg == "--disallowedTools=mcp__docs__delete_page,mcp__docs__drop_space"),
        "{args:?}"
    );
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("--allowedTools") || arg.starts_with("--tools")),
        "{args:?}"
    );
}

/// D8: the operator's `extra_args` still come last, so a repeated flag is theirs.
#[test]
fn extra_args_stay_last_with_mcp() {
    let mut spec = full_spec();
    spec.mcp = vec![htui_server()];
    let args = argv(
        &[],
        &cli_settings("", &["--mcp-config=operator.json", "--y"]),
        &spec,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    assert_eq!(
        args[args.len() - 2..],
        ["--mcp-config=operator.json", "--y"],
        "{args:?}"
    );
    assert!(
        args.iter()
            .position(|arg| arg.starts_with("--disallowedTools="))
            .expect("the deny list travels")
            < args.len() - 2,
        "{args:?}"
    );
}

/// MOD-11 D18: a spec with a prompt port names `htui`'s prompt tool as one flag pair right after
/// the `--mcp-config=` argument; a spec without one passes no such flag at all.
#[test]
fn argv_names_the_prompt_tool_only_with_a_port() {
    let mut with = full_spec();
    with.mcp = vec![htui_server()];
    let without = argv(
        &[],
        &cli_settings("", &["--y"]),
        &with,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    assert!(
        !without.contains(&"--permission-prompt-tool".to_owned()),
        "no port, no prompt tool: {without:?}"
    );

    let (port, _ask) = bridge();
    with.prompt = Some(port);
    let args = argv(
        &[],
        &cli_settings("", &["--y"]),
        &with,
        "minted-id",
        Some(Path::new(CONFIG_PATH)),
        false,
    );
    let config_at = args
        .iter()
        .position(|arg| arg.starts_with("--mcp-config="))
        .expect("the config is there");
    assert_eq!(
        args[config_at + 1..config_at + 3],
        ["--permission-prompt-tool", "mcp__htui__permission_prompt"],
        "the pair follows the config: {args:?}"
    );
    assert_eq!(PROMPT_TOOL, "mcp__htui__permission_prompt");
    let rest: Vec<&String> = args
        .iter()
        .filter(|arg| *arg != "--permission-prompt-tool" && *arg != PROMPT_TOOL)
        .collect();
    assert_eq!(
        rest,
        without.iter().collect::<Vec<_>>(),
        "the pair is the only addition"
    );
    assert_eq!(
        args.last().map(String::as_str),
        Some("--y"),
        "extra_args last"
    );
}
