//! The `htui` terminal UI.
//!
//! The crate is a library with a thin binary on top: an integration test can only link a lib
//! target, and T4/T5's snapshot tests live under `tests/` (blueprint A.1).
//!
//! Shape, from the outside in: [`store_worker`] owns the only `Backend`
//! and answers over two unbounded channels; [`app`] holds the state and is the only place a state
//! change happens; [`ui`] draws and emits actions. No view holds a store handle or a channel,
//! which is `R-NF-3` by construction rather than by convention (plan D4).
#![warn(missing_docs)]

pub mod agent_settings;
pub mod agent_worker;
pub mod app;
pub mod box_settings;
pub mod catalogue;
pub mod child_probe_cmd;
pub mod claude_emit;
pub mod cli;
pub mod component_host;
pub mod component_kind_settings;
pub mod components;
pub mod concepts;
pub mod concepts_worker;
pub mod connection;
pub mod editor;
pub mod enrolled_probe;
pub mod event_loop;
mod follow;
pub mod hand_written;
pub mod hierarchy;
pub mod item_writes;
pub mod keys;
pub mod live_relay;
pub mod live_relay_settings;
pub mod logging;
pub mod mcp_cmd;
pub mod mcp_search;
pub mod memory;
pub mod owner_documents;
pub mod persona_import;
pub mod persona_settings;
pub mod preview;
pub mod prompt_settings;
pub mod provision;
pub mod qdrant_cmd;
/// State and summary of the Qdrant connection string.
pub mod qdrant_settings_info;
pub mod queue_overview;
pub mod queue_settings;
pub mod requirements;
pub mod run_worker;
pub(crate) mod secrets;
pub mod secrets_settings;
pub mod server_cmd;
pub mod skill_import;
pub mod skills;
pub mod state_cmd;
pub mod stop_cmd;
pub mod stop_report;
pub mod store_worker;
pub mod target_install_cmd;
pub mod target_session_cmd;
pub mod target_settings;
pub mod templates;
pub mod terminal;
pub mod ui;
pub mod worker_cmd;
pub mod worker_log;
pub mod workspace_setup;
pub mod workspaces;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

/// How long the shell waits for the store worker to end every live chat before giving up.
///
/// Long enough for a cancel's grace window plus a process-tree kill, short enough that a wedged
/// agent cannot hold the terminal hostage after `q`. `main` bounds the runtime's own shutdown by
/// it too: a blocking task (a first model download) must not hold the process (MOD-64 review 1).
pub const SHUTDOWN: std::time::Duration = std::time::Duration::from_secs(5);

use std::sync::Arc;

use htui_core::store::MemStore;
use htui_store::{Backend, StartOptions, Started, connect, identity, secret};
use tokio::sync::mpsc;

use crate::agent_worker::AgentRuntime;
use crate::app::App;
use crate::ui::state_file::UiStore;

/// Runs the whole application, terminal included.
///
/// Startup order (blueprint D.4), and it matters: logging (always captured in memory for the Logs
/// tab, MOD-122), then the two keyring flags — which exit
/// **before** any terminal work, so the DSN is typed into a normal shell and never into a raw-mode
/// terminal — then the four Qdrant flags (MOD-158 D8: the URL setting and this box's API key),
/// which act the same way, then the two concepts-index flags (MOD-34), which also print to the
/// shell and exit, then the key file (MOD-67), which `--print-keys` prints and exits on, then the
/// backend (`--demo`'s included), then the worker, then the shell, then the terminal. `htui
/// provision` (MOD-45) comes right after logging, before the keyring flags; it prints to the shell
/// and exits. `htui status` and `htui waiting` (MOD-92) come right after it: they read only, print
/// one answer and exit, and `--search-items` (read-only too since MOD-92) keeps its place after the
/// keyring flags; all three run before the key file is read. `htui claude emit` (MOD-93) comes
/// right after the state verbs: it writes only its plugin directory, prints and exits. The saved
/// logging settings (MOD-122 D5) apply after `--print-keys`, before the backend, so they are the
/// TUI's alone and see its every line. With `--dsn-stdin`, the session's DSN is read from stdin
/// before the backend starts.
///
/// The backend is always available immediately: `connect::start` opens the local mirror and hands
/// back an offline backend, and the connection runs on its own task (ANA-9 §4.4). A missing DSN, an
/// unreachable server and a pending schema are all states the shell renders, not startup failures.
///
/// `main` is [`cli::Args::parse`](clap::Parser::parse), this, and the exit-code mapping.
///
/// # Errors
///
/// Fails when the log file cannot be opened, when the keyring refuses a `--set-dsn` /
/// `--clear-dsn`, when the key file cannot be read or is invalid ([`keys::KeysError`], exit 2),
/// when the config directory or the cache file cannot be opened, or when drawing to the terminal
/// fails. The terminal is restored on every path out of here, error included
/// (MOD-1 plan D8).
pub async fn run(args: cli::Args) -> anyhow::Result<()> {
    if matches!(args.command, Some(cli::Command::Mcp)) {
        // MOD-11 D6, blueprint H-24: first, before any subscriber or print. Stdout is the
        // protocol, so nothing here logs; `main` prints a failure on stderr.
        return mcp_cmd::run().await.map_err(anyhow::Error::from);
    }
    if matches!(args.command, Some(cli::Command::ChildProbe)) {
        // MOD-44 P13: beside `mcp`, before any subscriber, for the same reason: stdout is the
        // report. It writes no log file and touches no keyring, store or cache.
        return child_probe_cmd::run().await.map_err(anyhow::Error::from);
    }
    if matches!(args.command, Some(cli::Command::TargetInstall)) {
        // MOD-131 M4 P55: beside `child-probe`, before any subscriber, for the same reason: stdout
        // is the report. It writes no log file and touches no keyring, store, cache or network.
        return target_install_cmd::run().await.map_err(anyhow::Error::from);
    }
    if let Some(cli::Command::TargetSession { argv }) = args.command.clone() {
        // MOD-131 P26: beside `child-probe`, before any subscriber, keyring, store or cache:
        // stdout and stdin are the agent's, and the helper writes nothing but its own stderr line.
        return target_session_cmd::run(argv)
            .await
            .map_err(anyhow::Error::from);
    }
    if let Some(cli::Command::Worker(worker)) = args.command.clone() {
        let enrolled_mode = worker.is_enrolled_mode();
        if let Some(cli::WorkerAction::Enroll(enroll)) = worker.action {
            if worker.pool_size.is_some()
                || worker.dsn_stdin
                || worker.qdrant_key_stdin
                || enrolled_mode
            {
                return Err(anyhow::Error::from(server_cmd::ServerExit::Refused(
                    "--pool-size, --dsn-stdin, --qdrant-key-stdin, and enrolled-worker flags \
                     (--enrolled, --server, --key-file, --key-stdin, --ca-cert, --config-path) \
                     apply to `htui worker`, not `htui worker enroll`"
                        .to_owned(),
                )));
            }
            return server_cmd::run_worker_enroll(enroll, args.log.as_deref())
                .await
                .map_err(anyhow::Error::from);
        }
        // The worker installs its own subscriber (stderr without `--log`), MOD-41 plan D14.
        return worker_cmd::run(worker, args.log.as_deref())
            .await
            .map_err(anyhow::Error::from);
    }
    if let Some(cli::Command::Server(server)) = args.command.clone() {
        // The control plane installs its own stderr/`--log` subscriber matching `worker_cmd`.
        return server_cmd::run(server, args.log.as_deref())
            .await
            .map_err(anyhow::Error::from);
    }
    // MOD-122 D1: one subscriber, always: the in-memory log, a file that can be switched at run
    // time, and Sentry only on a startup `--log`, exactly as before. After the `mcp`/`worker`
    // returns, which install their own (or none), and before anything that logs.
    let logging = logging::init(logging::Startup::from_env(args.log.as_deref()))?;

    if let Some(cli::Command::Provision(provision)) = args.command.clone() {
        // MOD-45 D307: after `logging::init`, so `--log` works the ordinary way.
        return provision::run(provision).await.map_err(anyhow::Error::from);
    }
    // MOD-92: the read-only state verbs, after `logging::init` (a `--log` file, never stdout) and
    // before anything that writes: the keyring flags, the key file, the cache.
    if let Some(cli::Command::Status(state)) = args.command.clone() {
        return state_cmd::run(state_cmd::Verb::Status, state)
            .await
            .map_err(anyhow::Error::from);
    }
    if let Some(cli::Command::Waiting(state)) = args.command.clone() {
        return state_cmd::run(state_cmd::Verb::Waiting, state)
            .await
            .map_err(anyhow::Error::from);
    }
    // MOD-125 M4: the workspace stop verbs, after `logging::init` and before the keyring flags,
    // the key file and the cache; each connects headless, asks, writes and prints its report.
    if let Some(cli::Command::Stop(stop)) = args.command.clone() {
        return stop_cmd::run_stop(stop).await.map_err(anyhow::Error::from);
    }
    if let Some(cli::Command::Resume(resume)) = args.command.clone() {
        return stop_cmd::run_resume(resume)
            .await
            .map_err(anyhow::Error::from);
    }
    // MOD-93: after `logging::init`, so `--log` works; it writes only its own directory.
    if let Some(cli::Command::Claude(cli::ClaudeArgs {
        command: cli::ClaudeCommand::Emit(emit),
    })) = args.command.clone()
    {
        return claude_emit::run(emit).await.map_err(anyhow::Error::from);
    }
    if args.set_dsn {
        return set_dsn_from_stdin();
    }
    if args.clear_dsn {
        secret::clear_dsn()?;
        eprintln!("DSN removed from the OS keyring.");
        return Ok(());
    }
    // MOD-158 D8: the Qdrant URL (one setting in Postgres) and this box's API key; each acts,
    // prints one line on stderr and exits with `StateExit`'s code.
    if let Some(url) = args.set_qdrant_url.as_deref() {
        return qdrant_cmd::set_url(url).await.map_err(anyhow::Error::from);
    }
    if args.clear_qdrant_url {
        return qdrant_cmd::clear_url().await.map_err(anyhow::Error::from);
    }
    if args.set_qdrant_key {
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            eprintln!("{}", qdrant_cmd::KEY_PROMPT);
        }
        eprintln!("{}", qdrant_cmd::set_key(&mut std::io::stdin().lock())?);
        return Ok(());
    }
    if args.clear_qdrant_key {
        eprintln!("{}", qdrant_cmd::clear_key()?);
        return Ok(());
    }
    if args.index_items {
        return concepts::index_items(args.project.as_deref()).await;
    }
    if let Some(query) = args.search_items {
        return concepts::search_items(&concepts::SearchOptions {
            query,
            project: args.project,
            decisions: args.decisions,
            limit: args.limit.unwrap_or(concepts::DEFAULT_LIMIT),
            cwd: args.cwd,
            json: args.json,
        })
        .await
        .map_err(anyhow::Error::from);
    }

    // MOD-67 M2 D5: the key file, after every flag that exits without the TUI and before the
    // backend, `--demo` included (ANA-26 §6.3), so a bad file stops htui before the store or the
    // terminal is touched (§7.4 step 8). `--print-keys` ends here.
    let resolved = keys::resolve(
        args.keys.as_deref(),
        args.default_keys,
        identity::config_root_path().ok().as_deref(),
    )?;
    // MOD-12 M3 R1 H1: a chord the file took from an action it leaves at its default is no
    // error, but the user is told, before the terminal hides stderr and with `--print-keys` too.
    for notice in resolved.notices() {
        eprintln!("htui: {notice}");
    }
    let keys = resolved.keys;
    if args.print_keys {
        return print_keys(&mut std::io::stdout().lock(), &keys::print(&keys));
    }

    // MOD-122 D5: the UI state from `ui-state.toml` in the config root, read once the verbs and
    // flags that exit have gone (a saved log file is the TUI's, `docs/htui-cli.md`) and before
    // anything of the TUI's logs (R1): the saved file and filter see the backend start, the MCP
    // host and the store worker. `--log`/`HTUI_LOG` and `HTUI_LOG_FILTER` keep theirs for this
    // session; one that cannot apply is a notice. A file that cannot be used starts from the
    // defaults and says why in the header (MOD-115 M2 D1). No config directory: every launch is
    // the first and nothing is saved.
    let ui_store = identity::config_root_path()
        .ok()
        .map_or(UiStore::Nowhere, |root| {
            UiStore::File(root.join(ui::state_file::FILE_NAME))
        });
    let loaded = ui_store.load();
    let logging_notice = logging.control().apply_saved(loaded.state.logging.as_ref());

    let started = if args.demo {
        Started::detached(Backend::memory(MemStore::demo()))
    } else {
        // MOD-45 OQ-1 (a): read before `terminal::init`, so the shell's cooked line editing
        // applies, as for `--set-dsn`.
        let dsn = if args.dsn_stdin {
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                eprintln!(
                    "paste the DSN for this session and press Enter (it will be visible; it is \
                     not stored):"
                );
            }
            Some(session_dsn(&mut std::io::stdin().lock())?)
        } else {
            None
        };
        connect::start(StartOptions {
            offline: args.offline,
            dsn,
            ..StartOptions::new(identity::config_root()?)
        })
        .await?
    };
    let label = started.backend.label();

    let (request_tx, request_rx) = mpsc::unbounded_channel();
    let (reply_tx, reply_rx) = mpsc::unbounded_channel();
    // MOD-11 D11: one MCP host for the TUI's walks and chats. A host that cannot start leaves
    // the TUI running without tools: a step then fails `missing_output`, loudly (OQ-9).
    // MOD-136 M3 T8 (S9): the host is built before the run runtime exists, so `item_enqueue` starts
    // runs through a late starter that `spawn_hosted` binds once the runtime is configured.
    let late = Arc::new(htui_orch::tools::LateStarter::default());
    // MOD-136 M4 T8 (S5): the same for `coordinator_relay`'s relayer.
    let late_relay = Arc::new(htui_orch::tools::LateRelayer::default());
    let tools = match htui_mcp::McpHost::new(started.backend.clone()) {
        Ok(host) => Some(Arc::new(
            match mcp_search::production() {
                Some(search) => host.with_search(search),
                None => host,
            }
            .with_starter(late.clone())
            .with_relayer(late_relay.clone()),
        )),
        Err(err) => {
            tracing::warn!(%err, "htui's MCP tools are not hosted this session");
            None
        }
    };
    // The backend moves into the worker here and is unreachable from the UI afterwards (D4).
    // MOD-7 D11: the binary, and only the binary, opts in to the registration probe.
    let worker = store_worker::spawn_hosted(
        started,
        request_rx,
        reply_tx,
        AgentRuntime::production().with_registration_probe(),
        tools,
        // MOD-10 D15: one secret source for the TUI's walks and chats, so they share each
        // provider's login latch; none under `--demo` (M4 blueprint A-5).
        secret_source(args.demo),
        Some(late),
        Some(late_relay),
    );

    let mut app = App::new(request_tx);
    // MOD-122 D7: before `register_all`, which hands the buffer and the control to the Logs tab
    // and Settings › Logging.
    app.logging = logging;
    app.top_bar.store = label;
    // MOD-80 D4: a NO_COLOR terminal gets the modifier-only theme.
    app.theme = ui::Theme::from_no_color(std::env::var_os("NO_COLOR").as_deref());
    // MOD-67 M2 D5: before `register_all`, so every `Ctx` the shell builds carries the file's keys.
    app.keys = keys;
    // MOD-115 M2 D1: the UI state read after `logging::init`, applied before the tabs are
    // registered.
    app.apply_ui_state(loaded.state);
    // RV2 H1: saved through a latest-wins writer thread, so no write or fsync runs on the loop.
    app.ui_store = ui_store.background();
    // MOD-116 M1 R1 F5: `--demo`'s workspaces are not the store's, so the file's last workspace
    // is neither used nor moved (a save of anything else writes it back as read).
    app.remembers_workspace = !args.demo;
    app.status = loaded.notice.or(logging_notice);
    app::register_all(&mut app);
    app.start();

    let mut term = terminal::init();
    let outcome = event_loop::run(&mut term, &mut app, reply_rx).await;
    term.restore();
    // RV2 H1: the last layout key may still be on its way to `ui-state.toml`; it is written
    // before htui exits, and a write that failed is said on the restored terminal.
    if let Err(reason) = app.flush_ui_state() {
        eprintln!("htui: {reason}");
    }

    // Quit order, and it matters (MOD-2 milestone 3). Dropping the shell closes the request
    // channel; the worker sees that, cancels every live chat and waits for each session task to
    // kill its process tree, and only then returns. Aborting it here instead — which is what this
    // did before there were sessions — drops every task at its first await and orphans the agent
    // processes they spawned (`docs/ANA-4.md` §11 criterion 11). The abort stays as the backstop
    // for a worker that will not stop.
    drop(app);
    if tokio::time::timeout(SHUTDOWN, worker).await.is_err() {
        tracing::warn!("the store worker did not stop within the shutdown window");
    }

    outcome.map_err(anyhow::Error::from)
}

/// `--print-keys` (MOD-67 M2 D10): the table on stdout. A reader that closed the pipe early
/// (`htui --print-keys | head`) is not a failure (B-4): `print!` would panic there, exit 101 and
/// reach Sentry.
fn print_keys(out: &mut dyn std::io::Write, text: &str) -> anyhow::Result<()> {
    write_out(out, text.as_bytes()).map_err(Into::into)
}

/// Writes `bytes` and flushes; a reader that closed the pipe early (`| head`) is not a failure
/// (MOD-67 M2 B-4), any other write error is. `--print-keys` and the state verbs (MOD-92) write
/// through it.
pub(crate) fn write_out(out: &mut dyn std::io::Write, bytes: &[u8]) -> std::io::Result<()> {
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Err(err) if err.kind() != std::io::ErrorKind::BrokenPipe => Err(err),
        _ => Ok(()),
    }
}

/// `--set-dsn`: one line from stdin into the OS keyring, then exit (plan D7, `R-STO-1`).
///
/// Stdin rather than an argument so the DSN never reaches `argv`, a shell history or a dotfile,
/// and before the terminal is put into raw mode so the shell's own line editing applies. Echo
/// suppression is not attempted — that would be another dependency — so the prompt says as much.
/// Everything printed goes to **stderr**: stdout belongs to the TUI, and a maintainer piping a DSN
/// in should still see the confirmation.
fn set_dsn_from_stdin() -> anyhow::Result<()> {
    eprintln!("paste the DSN and press Enter (it will be visible):");
    // MOD-41 blueprint F-25: the line is read into a wiped buffer, as `htui worker --dsn-stdin`.
    let dsn = secret::read_dsn_line(&mut std::io::stdin().lock())?;
    let Some(dsn) = dsn else {
        anyhow::bail!("no DSN on stdin; nothing was stored");
    };
    secret::set_dsn(&dsn)?;
    eprintln!(
        "DSN stored in the OS keyring ({}/{}).",
        secret::SERVICE,
        secret::USER
    );
    Ok(())
}

/// `--dsn-stdin` for the TUI (MOD-45 OQ-1 (a), `R-STO-1` as amended): one line, validated by
/// `Dsn::parse` before sqlx can log a parameter of it, held for this session only. The keyring is
/// neither read nor written. The line's buffer moves into `StartOptions` without a copy, and
/// `connect::start` wraps it in `Zeroizing` again. Reconnects reuse its own zeroizing copy and never
/// re-read the keyring (`connect.rs` `reconnect_over`).
///
/// # Errors
///
/// A blank line or end of input, a read error, or a DSN `Dsn::parse` refuses; never the DSN's text.
fn session_dsn(reader: &mut dyn std::io::BufRead) -> anyhow::Result<String> {
    let Some(mut line) = secret::read_dsn_line(reader)? else {
        anyhow::bail!("no DSN on stdin; nothing was read");
    };
    htui_store::Dsn::parse(&line)
        .map_err(|err| anyhow::anyhow!("the DSN on stdin cannot be used: {err}"))?;
    Ok(std::mem::take(&mut *line))
}

/// MOD-10 D15, M4 blueprint A-5: the process's one secret source, or none under `--demo`, which
/// never touches the keyring (D10). A demo walk, chat or check on a scoped project is refused.
/// Building the source reads nothing: the keyring is read per walk, chat and check.
fn secret_source(demo: bool) -> Option<Arc<dyn htui_core::secret::SecretSource>> {
    (!demo).then(|| {
        Arc::new(secrets::KeyringInfisical::new()) as Arc<dyn htui_core::secret::SecretSource>
    })
}

#[cfg(test)]
mod tests {
    use super::{print_keys, secret_source, session_dsn};

    /// A writer whose every write fails with `kind`.
    struct Failing(std::io::ErrorKind);

    impl std::io::Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(self.0.into())
        }
    }

    /// MOD-67 M2 B-4: `htui --print-keys | head` is not a failure (`print!` would panic on the
    /// closed pipe, exit 101 and reach Sentry); any other write error still is.
    #[test]
    fn print_keys_writes_the_text_and_ignores_a_closed_pipe() {
        let mut out = Vec::new();
        print_keys(&mut out, "version = 1\n").expect("written");
        assert_eq!(out, b"version = 1\n");
        print_keys(&mut Failing(std::io::ErrorKind::BrokenPipe), "x\n")
            .expect("a closed pipe is not an error");
        assert!(print_keys(&mut Failing(std::io::ErrorKind::Other), "x\n").is_err());
    }

    /// M4 blueprint A-5: `--demo` hands the runtimes no secret source, so nothing in a demo
    /// session can reach the developer's keyring; a real session gets one. Building reads nothing.
    #[test]
    fn a_demo_session_has_no_secret_source() {
        assert!(secret_source(true).is_none());
        let source = secret_source(false).expect("a real session has a source");
        assert_eq!(format!("{source:?}"), "KeyringInfisical { cached: false }");
    }

    /// MOD-45 OQ-1 (a): one line, trimmed; the rest of stdin is left unread.
    #[test]
    fn session_dsn_reads_one_validated_line() {
        let mut input = std::io::Cursor::new("  postgres://u:p@db.example/htui  \nnext\n");
        let dsn = session_dsn(&mut input).expect("a DSN");
        assert_eq!(dsn, "postgres://u:p@db.example/htui");
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut input, &mut rest).expect("read");
        assert_eq!(rest, "next\n");
    }

    #[test]
    fn session_dsn_refuses_a_blank_line() {
        for input in ["\n", "   \n", ""] {
            let err = session_dsn(&mut std::io::Cursor::new(input)).expect_err("blank");
            assert_eq!(err.to_string(), "no DSN on stdin; nothing was read");
        }
    }

    /// E-13: refused by the scan, before sqlx could log the parameter's value.
    #[test]
    fn session_dsn_refuses_an_unusable_dsn_without_echoing_it() {
        let mut input = std::io::Cursor::new(
            "postgres://u:SENTINEL-DSN-PW@db.example/htui?bogus=SENTINEL-DSN-PW\n",
        );
        let err = session_dsn(&mut input).expect_err("refused");
        let text = format!("{err:#} {err:?}");
        assert!(text.contains("unrecognised parameter"), "{text}");
        assert!(!text.contains("SENTINEL"), "the error echoes the DSN");
    }

    /// MOD-158 D8: the four Qdrant flags exit after the DSN flags and before the concepts verbs,
    /// the key file and the backend, so the key is typed into a cooked shell and nothing else of
    /// htui starts.
    #[test]
    fn run_routes_the_qdrant_flags_before_the_key_file_and_the_backend() {
        let file = include_str!("lib.rs");
        let code = &file[..file.find("#[cfg(test)]").unwrap_or(file.len())];
        let at = |needle: &str| {
            code.find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is routed"))
        };
        let clear_dsn = at("if args.clear_dsn {");
        let routed = [
            at("qdrant_cmd::set_url(url)"),
            at("qdrant_cmd::clear_url()"),
            at("qdrant_cmd::set_key(&mut std::io::stdin().lock())"),
            at("qdrant_cmd::clear_key()"),
        ];
        let index_items = at("if args.index_items {");
        for place in routed {
            assert!(clear_dsn < place && place < index_items);
        }
        assert!(index_items < at("keys::resolve("));
    }

    /// MOD-122 D1, D5, D7: `run` installs the one subscriber before anything else that can log
    /// (the key file included), applies the saved logging settings once the verbs and flags that
    /// exit have gone and before the backend starts (R1), so the saved file and filter see every
    /// line the TUI logs, and hands it to the shell before the tabs are registered. The UI state
    /// is applied where it was, and the file's own notice still wins the status line.
    #[test]
    fn run_installs_logging_first_and_applies_saved_settings_before_the_tabs() {
        let file = include_str!("lib.rs");
        let code = &file[..file.find("#[cfg(test)]").unwrap_or(file.len())];
        let at = |needle: &str| {
            code.find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is in `run`"))
        };
        assert!(at("logging::init(") < at("cli::Command::Provision"));
        assert!(at("logging::init(") < at("keys::resolve("));
        assert!(at("if args.print_keys {") < at("ui_store.load()"));
        assert!(at("ui_store.load()") < at("apply_saved("));
        for later in [
            "session_dsn(&mut std::io::stdin().lock())",
            "connect::start(",
            "htui_mcp::McpHost::new(",
            "store_worker::spawn_hosted(",
        ] {
            assert!(at("apply_saved(") < at(later), "{later}");
        }
        assert!(at("app.logging = logging;") < at("app::register_all(&mut app)"));
        assert!(at("app.apply_ui_state(loaded.state)") < at("app::register_all(&mut app)"));
        assert!(code.contains("app.status = loaded.notice.or(logging_notice);"));
        assert!(!code.contains("init_tracing"), "the old installer is gone");
    }

    /// MOD-115 M2 RV2 H1: `run` saves the UI state through the background writer, and once the
    /// loop has ended it writes what is still pending before the shell (and the writer) goes.
    #[test]
    fn run_saves_off_the_loop_and_flushes_the_ui_state_before_exit() {
        let file = include_str!("lib.rs");
        let code = &file[..file.find("#[cfg(test)]").unwrap_or(file.len())];
        assert!(code.contains("app.ui_store = ui_store.background();"));
        let looped = code
            .find("event_loop::run(&mut term, &mut app, reply_rx)")
            .expect("the loop");
        let flush = code.find("app.flush_ui_state()").expect("the flush");
        let dropped = code.find("drop(app);").expect("the shell is dropped");
        assert!(looped < flush && flush < dropped);
    }
}
