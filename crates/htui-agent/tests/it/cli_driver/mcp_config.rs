//! The MCP config file the CLI reads: private, never on the argv, dropped with the session.

use super::*;

/// [`TURN_SCRIPT`], after copying its MCP config.
#[cfg(unix)]
const CONFIG_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
<COPY_CONFIG>
printf '%s\n' '<INIT>'
while IFS= read -r line; do
  printf '%s\n' '<REPLY>'
  printf '%s\n' '<RESULT>'
done
exit 0
"#;

/// Copies its MCP config, then exits before `system/init`, as an unauthenticated CLI does.
#[cfg(unix)]
const CONFIG_THEN_EXIT_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
<COPY_CONFIG>
printf '%s\n' 'not logged in' >&2
exit 1
"#;

/// The one `--mcp-config=` path a script recorded, and the whole argv text it recorded it in.
///
/// One argument per line (`RECORD`), and a config path holds no newline, so the split is exact
/// (blueprint H-17).
#[cfg(unix)]
fn recorded_config(argv: &Path) -> (PathBuf, String) {
    let text = std::fs::read_to_string(argv).expect("the script recorded its argv");
    let configs: Vec<&str> = text
        .lines()
        .filter(|arg| arg.starts_with("--mcp-config"))
        .collect();
    assert_eq!(configs.len(), 1, "one config argument: {text}");
    let path = configs[0]
        .strip_prefix("--mcp-config=")
        .expect("the `=`-joined form");
    (PathBuf::from(path), text)
}

/// The directory around a config file.
#[cfg(unix)]
fn config_dir(config: &Path) -> PathBuf {
    config
        .parent()
        .expect("the config file has a directory")
        .to_path_buf()
}

/// The CLI gets a path and can read the token through it; the argv shows neither the token nor any
/// other `env` value. The file lives while the session does and is gone once `cancel` has joined
/// the task (blueprint H-18: a natural end would race the drop).
#[tokio::test]
#[cfg(unix)]
async fn the_cli_reads_its_mcp_config_from_a_private_file_and_never_from_its_argv() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), CONFIG_SCRIPT);
    let mut spec = spec(tmp.path().to_path_buf());
    spec.mcp = vec![htui_server()];
    let mut session = start_with(&scripted.row, spec).await;
    // The script records and copies before it prints `init`, so both files exist by now.
    let _ = next(&mut session, "the banner").await;

    let (config, text) = recorded_config(&scripted.argv);
    for value in htui_server().env.values() {
        assert!(
            !text.contains(value.as_str()),
            "{value} stays off the argv: {text}"
        );
    }
    assert!(!text.contains("mcpServers"), "no JSON on the argv: {text}");
    assert_eq!(config.file_name(), Some("mcp.json".as_ref()), "{config:?}");
    let dir = config_dir(&config);
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 directory name");
    assert!(
        name.starts_with(&format!("htui-cli-{}-", std::process::id())),
        "{name}"
    );
    assert!(dir.is_dir(), "the file outlives `system/init` (D3)");

    let copied = std::fs::read_to_string(tmp.path().join("go.config"))
        .expect("the script copied its config");
    assert_eq!(
        Some(copied.as_str()),
        htui_agent::cli::mcp_config(&[htui_server()]).as_deref(),
        "the file is `mcp_config`'s JSON, byte for byte"
    );
    assert!(copied.contains("token-value"), "the CLI can read the token");

    session.cancel(Duration::ZERO).await.expect("cancel");
    assert!(!config.exists(), "{config:?}");
    assert!(!dir.exists(), "{dir:?}");
}

/// `open_session`'s exit (2): a CLI that read its config and then exited before `system/init`
/// fails `start`, and the awaited task has dropped the file by the time it does.
#[tokio::test]
#[cfg(unix)]
async fn a_cli_that_exits_before_init_leaves_no_mcp_config_behind() {
    let tmp = tempfile::tempdir().expect("temp box");
    let scripted = scripted(tmp.path(), CONFIG_THEN_EXIT_SCRIPT);
    let mut spec = spec(tmp.path().to_path_buf());
    spec.mcp = vec![htui_server()];
    // `let … else`, not `expect_err`: `Box<dyn AgentSession>` has no `Debug`.
    let Err(err) = driver(&scripted.row).start(spec, "hello".to_owned()).await else {
        panic!("a CLI that exits before `system/init` opens no session");
    };
    match &err {
        DriverError::Transport(message) => assert!(
            message.contains("system/init"),
            "the error names what never arrived: {message}"
        ),
        other => panic!("expected a transport error, got {other:?}"),
    }

    let copied = std::fs::read_to_string(tmp.path().join("go.config"))
        .expect("the script copied its config");
    assert!(
        copied.contains("token-value"),
        "the file existed while the CLI ran"
    );
    let (config, _) = recorded_config(&scripted.argv);
    assert!(!config.exists(), "{config:?}");
    assert!(!config_dir(&config).exists(), "{config:?}");
}

/// `open_session`'s exit (1), the abort: the config moved into the task is dropped with the
/// aborted future. No child is needed to show that, so the streams are a duplex nobody writes to,
/// as in [`a_stream_with_no_init_times_out_and_kills_its_child`]; the production minute cannot be
/// reached through `start`, which is why this builds the guard itself.
#[tokio::test]
#[cfg(unix)]
async fn an_open_session_that_times_out_drops_its_mcp_config() {
    let tmp = tempfile::tempdir().expect("temp box");
    let config = McpConfigFile::write(&[htui_server()])
        .expect("the config is written")
        .expect("one server writes a file");
    let dir = config_dir(config.path());
    assert!(dir.is_dir());

    // Held for the test's life: dropping the agent end is an EOF, which is exit (2), not this one.
    let (client_end, _agent_end) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(client_end);
    let io = ChildIo {
        reader: Box::new(reader),
        writer: Box::new(writer),
        child: None,
    };
    let opened = open_session(
        io,
        spec(tmp.path().to_path_buf()),
        "hi".to_owned(),
        short_init_options(),
        Some(config),
    )
    .await;

    match &opened {
        Err(DriverError::Transport(message)) => assert!(
            message.contains("system/init"),
            "the error names what never arrived: {message}"
        ),
        Err(other) => panic!("expected a transport error, got {other:?}"),
        Ok(_) => panic!("a silent agent does not open a session"),
    }
    assert!(!dir.exists(), "{dir:?}");
}
