//! Command line.

use std::net::SocketAddr;
use std::path::PathBuf;

/// `htui` command line.
#[derive(Debug, Clone, Default, clap::Parser)]
#[command(group = clap::ArgGroup::new("concepts").args(["index_items", "search_items"]))]
#[command(
    name = "htui",
    version,
    about = "Terminal UI for the htui workflow store",
    args_conflicts_with_subcommands = true
)]
pub struct Args {
    /// A subcommand instead of the TUI. With one, no flag of the TUI may be given.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Load the demo fixture instead of connecting to Postgres.
    #[arg(long)]
    pub demo: bool,

    /// Write logs to this file. Never stdout: stdout is the TUI. After a subcommand
    /// (`htui worker --log PATH`), not before it; `HTUI_LOG` works with either.
    #[arg(long, env = "HTUI_LOG", value_name = "PATH", global = true)]
    pub log: Option<PathBuf>,

    /// Read a Postgres DSN from stdin, store it in the OS keyring and exit (`R-STO-1`).
    #[arg(long, conflicts_with_all = ["clear_dsn", "demo"])]
    pub set_dsn: bool,

    /// Remove the stored DSN from the OS keyring and exit.
    #[arg(long, conflicts_with_all = ["set_dsn", "demo"])]
    pub clear_dsn: bool,

    /// Set the Qdrant URL every box uses (one setting in Postgres) and exit. A URL with a user
    /// name, password, query or fragment is refused (`R-STO-1`).
    #[arg(
        long,
        value_name = "URL",
        conflicts_with_all = [
            "clear_qdrant_url", "set_qdrant_key", "clear_qdrant_key", "set_dsn", "clear_dsn",
            "dsn_stdin", "demo", "offline", "index_items", "search_items", "keys", "default_keys",
            "print_keys", "project", "decisions", "limit", "json", "cwd"
        ]
    )]
    pub set_qdrant_url: Option<String>,

    /// Remove the Qdrant URL every box uses and exit.
    #[arg(
        long,
        conflicts_with_all = [
            "set_qdrant_url", "set_qdrant_key", "clear_qdrant_key", "set_dsn", "clear_dsn",
            "dsn_stdin", "demo", "offline", "index_items", "search_items", "keys", "default_keys",
            "print_keys", "project", "decisions", "limit", "json", "cwd"
        ]
    )]
    pub clear_qdrant_url: bool,

    /// Read a Qdrant API key from stdin, store it in this box's OS keyring and exit.
    #[arg(
        long,
        conflicts_with_all = [
            "set_qdrant_url", "clear_qdrant_url", "clear_qdrant_key", "set_dsn", "clear_dsn",
            "dsn_stdin", "demo", "offline", "index_items", "search_items", "keys", "default_keys",
            "print_keys", "project", "decisions", "limit", "json", "cwd"
        ]
    )]
    pub set_qdrant_key: bool,

    /// Remove this box's Qdrant API key from the OS keyring and exit.
    #[arg(
        long,
        conflicts_with_all = [
            "set_qdrant_url", "clear_qdrant_url", "set_qdrant_key", "set_dsn", "clear_dsn",
            "dsn_stdin", "demo", "offline", "index_items", "search_items", "keys", "default_keys",
            "print_keys", "project", "decisions", "limit", "json", "cwd"
        ]
    )]
    pub clear_qdrant_key: bool,

    /// Read a Postgres DSN for this session from one line of stdin, held in memory only and never
    /// stored (`R-STO-1`): for a TUI over `ssh -t` on a box with no keyring.
    #[arg(
        long,
        conflicts_with_all = ["set_dsn", "clear_dsn", "demo", "offline", "index_items", "search_items"]
    )]
    pub dsn_stdin: bool,

    /// Read key bindings from this file instead of `keys.toml` in htui's config directory
    /// (MOD-67). A missing or invalid file stops htui with status 2.
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["default_keys", "set_dsn", "clear_dsn", "index_items", "search_items"]
    )]
    pub keys: Option<PathBuf>,

    /// Ignore `keys.toml` for this run and start with the default keys.
    #[arg(
        long,
        conflicts_with_all = ["keys", "set_dsn", "clear_dsn", "index_items", "search_items"]
    )]
    pub default_keys: bool,

    /// Print the keys in force as a commented `keys.toml` and exit; with an invalid file, print
    /// its errors and exit with status 2.
    #[arg(
        long,
        conflicts_with_all = [
            "set_dsn", "clear_dsn", "index_items", "search_items", "dsn_stdin", "demo", "offline"
        ]
    )]
    pub print_keys: bool,

    /// Open from the local cache and never attempt a connection (demos, tests, a flaky network).
    #[arg(long)]
    pub offline: bool,

    /// Bring the Qdrant concepts index in step with Postgres items and documents, then exit
    /// (`R-STO-8`).
    #[arg(long, conflicts_with_all = ["set_dsn", "clear_dsn", "demo", "offline"])]
    pub index_items: bool,

    /// Search items and their documents by meaning and exact term, print the hits and exit.
    #[arg(long, value_name = "QUERY", conflicts_with_all = ["set_dsn", "clear_dsn", "demo", "offline"])]
    pub search_items: Option<String>,

    /// With `--index-items` or `--search-items`: only the project with this slug, or with
    /// `@<workspace>` only that workspace's own items and documents.
    #[arg(long, value_name = "SLUG", requires = "concepts")]
    pub project: Option<String>,

    /// With `--search-items`: decisions only (items closed as done, concluded or rejected, and
    /// their documents).
    #[arg(long, requires = "search_items", conflicts_with = "index_items")]
    pub decisions: bool,

    /// With `--search-items`: how many hits to print, 1 to 1000 (default 10).
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u64).range(1..=1000),
        requires = "search_items",
        conflicts_with = "index_items"
    )]
    pub limit: Option<u64>,

    /// With `--search-items`: print one versioned JSON document instead of lines
    /// (`docs/htui-cli.md`).
    #[arg(long, requires = "search_items", conflicts_with = "index_items")]
    pub json: bool,

    /// With `--search-items`: only the project whose repository, registered on this box, contains
    /// PATH (the deepest one); a PATH in no repository but inside a workspace folder of this box
    /// searches that workspace.
    #[arg(
        long,
        value_name = "PATH",
        requires = "search_items",
        conflicts_with_all = ["index_items", "project"]
    )]
    pub cwd: Option<PathBuf>,
}

/// `htui`'s subcommands (MOD-41 plan D14).
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum Command {
    /// Run this box's runs with no terminal: claim queued runs this box drives, walk them,
    /// heartbeat, recover, and stop on SIGINT/SIGTERM. The DSN comes from the OS keyring, the
    /// systemd credential `htui-dsn`, or `--dsn-stdin`; never argv or the environment.
    /// A step whose agent asks for a permission waits for an answer from a TUI's Runs pane.
    Worker(WorkerArgs),
    /// Run the self-hosted `htui server` control plane or manage its enrolment tokens and enrolled
    /// worker boxes (`R-ID-3`, `R-ID-7`, `R-ORCH-15`).
    Server(ServerArgs),
    /// Install this htui build as the `htui-worker` service on a Linux host over your own `ssh`
    /// (system unit, sudo), with the DSN encrypted on that host by `systemd-creds`; then set the
    /// new box's executor to `worker`. The DSN comes from the OS keyring or `--dsn-stdin`; never
    /// argv or the environment.
    Provision(ProvisionArgs),
    /// Print the top bar's facts and exit: store state, workspace, box, working and waiting counts.
    /// Reads only (MOD-92): the DSN comes from the OS keyring; nothing is written. `--json` prints one
    /// versioned document (`docs/htui-cli.md`); exit 3 when the store does not answer, 2 on a refusal.
    Status(StateArgs),
    /// Print what waits on you (`R-TUI-11`): gates, failed judges, selections, Unblock rows, interrupted
    /// runs and permission requests, in the overlay's order (project in scope order, then item key,
    /// run, step and reason), with their age. Reads only, as `status`.
    Waiting(StateArgs),
    /// Stop every run in a workspace (`R-ORCH-16`), after a confirmation: each agent step stops at
    /// its turn boundary and keeps its session, checks and htui's own steps stop at once; with
    /// `--force` every step is killed mid-turn (a graceful stop already in force is escalated).
    /// Nothing new starts in the workspace until `htui resume`. Waits up to 20 s for the runs to
    /// stop, then prints each run and how it will resume.
    Stop(StopArgs),
    /// Resume a stopped workspace, after a confirmation: each stopped run resumes on the box that
    /// ran it, at that box's next command poll; queued runs can start again. Prints each run and
    /// how it will resume.
    Resume(ResumeArgs),
    /// Write htui's Claude Code plugin (MOD-93). `htui claude emit` writes a directory marketplace
    /// and prints the two `claude plugin` commands. It runs neither, and never edits `~/.claude`.
    Claude(ClaudeArgs),
    /// Serve htui's MCP tools to one agent session over stdio. Started by the agent htui launched,
    /// never by hand: it reads HTUI_MCP_ADDR and HTUI_MCP_TOKEN, writes only MCP to stdout, and exits
    /// when the agent closes stdin.
    Mcp,
    /// Probe the machine this runs on for a container target (MOD-44): one JSON input on stdin,
    /// one JSON report on stdout. Started by htui inside a probe container, never by hand; it
    /// writes nothing but stdout.
    #[command(hide = true, name = "child-probe")]
    ChildProbe,
    /// Install an agent on the machine this runs on for an ssh or ssh_docker target (MOD-131 M4):
    /// one JSON input on stdin (the root's facts, or an install from an archive already uploaded
    /// beside the install root), one JSON report on stdout. Started by htui on the target, never
    /// by hand; it writes nothing but stdout and the install root.
    #[command(hide = true, name = "target-install")]
    TargetInstall,
    /// Run one agent session on an ssh target (MOD-131): read the session's stdin preamble, set
    /// its environment, staged files and relay link up, run the agent, clean up and exit with its
    /// code. Started by htui's session wrapper on the target, never by hand; it writes nothing to
    /// stdout.
    #[command(hide = true, name = "target-session")]
    TargetSession {
        /// The agent's program and its arguments, after `--`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        argv: Vec<String>,
    },
}

/// `htui stop`'s arguments (MOD-125 M4 D1). None reads the environment.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct StopArgs {
    /// The workspace's slug.
    #[arg(value_name = "WORKSPACE")]
    pub workspace: String,
    /// Kill every step mid-turn instead of stopping at turn boundaries.
    #[arg(long)]
    pub force: bool,
    /// Answer the confirmation yes; without a terminal it is required.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// `htui resume`'s arguments (MOD-125 M4 D1). None reads the environment.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ResumeArgs {
    /// The workspace's slug.
    #[arg(value_name = "WORKSPACE")]
    pub workspace: String,
    /// Answer the confirmation yes; without a terminal it is required.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// `htui provision`'s arguments. None reads the environment (MOD-45 D291).
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ProvisionArgs {
    /// The ssh destination: a host, `user@host`, or a `~/.ssh/config` alias.
    #[arg(value_name = "DESTINATION")]
    pub destination: String,
    /// Read the DSN the remote host should use from one line of stdin instead of the keyring
    /// (when it reaches Postgres at another address).
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Re-encrypt the DSN on a host that already has one, and restart the service.
    #[arg(long)]
    pub replace_credential: bool,
}

/// `htui worker`'s flags. None reads the environment.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct WorkerArgs {
    /// Optional worker action (e.g. `enroll`); omit to run queued jobs as the box worker.
    #[command(subcommand)]
    pub action: Option<WorkerAction>,
    /// Postgres connections, 2 to 8 (clamped, default 4).
    #[arg(long, value_name = "N")]
    pub pool_size: Option<u32>,
    /// Read the DSN from one line of stdin instead of the keyring or the credential.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Read the Qdrant API key from one line of stdin, after the DSN line with `--dsn-stdin`,
    /// instead of the keyring or the credential `htui-qdrant-key`.
    #[arg(long)]
    pub qdrant_key_stdin: bool,
    /// Connect to `htui server` via WebSocket RPC instead of Postgres (MOD-47 M2).
    #[arg(long, conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin"])]
    pub enrolled: bool,
    /// Override `server_url` from `enrolled.toml` when running as an enrolled worker.
    #[arg(long, value_name = "URL", conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin"])]
    pub server: Option<String>,
    /// Read the worker bearer key (`htui_wk_...`) from a `0600` file instead of the OS keyring.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin", "key_stdin"])]
    pub key_file: Option<PathBuf>,
    /// Read the worker bearer key (`htui_wk_...`) from one line of stdin.
    #[arg(long, conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin", "key_file"])]
    pub key_stdin: bool,
    /// Custom CA PEM file for `https://`/`wss://` control-plane certificate validation.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin"])]
    pub ca_cert: Option<PathBuf>,
    /// Override `enrolled.toml` path (defaults to `<config_root>/enrolled.toml`).
    #[arg(long, value_name = "PATH", conflicts_with_all = ["pool_size", "dsn_stdin", "qdrant_key_stdin"])]
    pub config_path: Option<PathBuf>,
}

impl WorkerArgs {
    /// Whether this invocation should connect to `htui server` instead of opening Postgres.
    #[must_use]
    pub fn is_enrolled_mode(&self) -> bool {
        self.enrolled
            || self.server.is_some()
            || self.key_file.is_some()
            || self.key_stdin
            || self.ca_cert.is_some()
            || self.config_path.is_some()
    }
}

/// `htui worker`'s subcommands.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum WorkerAction {
    /// Enrol this headless box against a running `htui server` using a single-use token on stdin.
    Enroll(EnrollArgs),
}

/// `htui worker enroll`'s flags. None reads the environment.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct EnrollArgs {
    /// Control-plane server URL (`https://...`, or `http://` for loopback only).
    #[arg(long, value_name = "URL")]
    pub server: String,
    /// Read the single-use enrolment token from one line of stdin (always read from stdin; never argv).
    #[arg(long)]
    pub token_stdin: bool,
    /// Enrolled target name to register (defaults to this machine's hostname).
    #[arg(long, value_name = "NAME")]
    pub target_name: Option<String>,
    /// Write the revocable worker bearer key to this `0600` file instead of the OS keyring.
    #[arg(long, value_name = "PATH")]
    pub key_file: Option<PathBuf>,
    /// Custom CA certificate PEM file used when connecting to an `https://` server.
    #[arg(long, value_name = "PATH")]
    pub ca_cert: Option<PathBuf>,
    /// Override path for the non-secret `enrolled.toml` metadata file.
    #[arg(long, value_name = "PATH")]
    pub config_path: Option<PathBuf>,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui server`'s arguments (MOD-47 M1). None reads the environment.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServerArgs {
    /// Control-plane action to execute.
    #[command(subcommand)]
    pub action: ServerAction,
}

/// `htui server`'s verbs.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum ServerAction {
    /// Run the `htui server` HTTP/TLS control plane until SIGINT/SIGTERM.
    Run(ServerRunArgs),
    /// Manage single-use worker enrolment tokens.
    Token(TokenCommand),
    /// Manage enrolled worker boxes and credentials.
    Worker(ServerWorkerCommand),
}

/// `htui server run`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServerRunArgs {
    /// Socket address to bind (`IP:PORT`). Non-loopback binds require TLS or `--behind-tls-proxy`.
    #[arg(long, value_name = "ADDR", default_value = "127.0.0.1:7433")]
    pub bind: SocketAddr,
    /// PEM-encoded TLS certificate chain for direct TLS termination.
    #[arg(long, value_name = "PATH")]
    pub tls_cert: Option<PathBuf>,
    /// PEM-encoded private key matching `--tls-cert`.
    #[arg(long, value_name = "PATH")]
    pub tls_key: Option<PathBuf>,
    /// Acknowledge that an external reverse proxy (Caddy/nginx/SSH tunnel) terminates TLS in front of this server.
    #[arg(long)]
    pub behind_tls_proxy: bool,
    /// Postgres connections, 2 to 8 (clamped).
    #[arg(long, value_name = "N", default_value_t = 4)]
    pub pool_size: u32,
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
}

/// `htui server token`'s verb wrapper.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct TokenCommand {
    /// Token subcommand.
    #[command(subcommand)]
    pub action: TokenAction,
}

/// `htui server token`'s verbs.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum TokenAction {
    /// Mint a single-use enrolment token and print its raw value once.
    Create(TokenCreateArgs),
    /// List existing enrolment tokens.
    List(TokenListArgs),
    /// Revoke an unconsumed enrolment token before use.
    Revoke(TokenRevokeArgs),
}

/// `htui server token create`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct TokenCreateArgs {
    /// Optional human-readable label recorded on the token row.
    #[arg(long, value_name = "TEXT", default_value = "")]
    pub label: String,
    /// Time-to-live in minutes (must be >= 1; default 60).
    #[arg(long, value_name = "N", default_value_t = 60)]
    pub ttl_minutes: i64,
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui server token list`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct TokenListArgs {
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui server token revoke`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct TokenRevokeArgs {
    /// Enrolment token UUID to revoke.
    #[arg(value_name = "TOKEN_ID")]
    pub token_id: String,
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui server worker`'s verb wrapper.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServerWorkerCommand {
    /// Worker management subcommand.
    #[command(subcommand)]
    pub action: ServerWorkerAction,
}

/// `htui server worker`'s verbs.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum ServerWorkerAction {
    /// List enrolled workers and their credential status.
    List(ServerWorkerListArgs),
    /// Revoke an enrolled worker credential (`worker_credential.id`) or all active credentials for a box (`box.id`).
    Revoke(ServerWorkerRevokeArgs),
}

/// `htui server worker list`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServerWorkerListArgs {
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui server worker revoke`'s flags.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ServerWorkerRevokeArgs {
    /// Credential UUID (`worker_credential.id`) or box UUID (`box.id`) to revoke.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Read the Postgres DSN from one line of stdin instead of the keyring or `$CREDENTIALS_DIRECTORY`.
    #[arg(long)]
    pub dsn_stdin: bool,
    /// Print JSON instead of human-readable output.
    #[arg(long)]
    pub json: bool,
}

/// `htui claude`'s verb (MOD-93). The verb is required: `htui claude` alone is a usage error.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ClaudeArgs {
    /// What to do.
    #[command(subcommand)]
    pub command: ClaudeCommand,
}

/// `htui claude`'s verbs.
#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub enum ClaudeCommand {
    /// Write htui's Claude Code plugin, stamped with this htui's version, as a directory
    /// marketplace in `<local data dir>/htui/claude-plugin` (or `--dir`), then print the two
    /// commands that install it. Below Claude Code 2.1.287 only the skill is written. `--force`
    /// replaces an earlier emit, never a directory `emit` did not write.
    Emit(EmitArgs),
}

/// `htui claude emit`'s flags (MOD-93 D3, D4). None reads the environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct EmitArgs {
    /// Write here instead of `<local data dir>/htui/claude-plugin`.
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
    /// Replace a directory an earlier `htui claude emit` wrote. A directory holding anything else
    /// is refused.
    #[arg(long)]
    pub force: bool,
}

/// `htui status` / `htui waiting`'s flags (MOD-92 D1). None reads the environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct StateArgs {
    /// Print one versioned JSON document instead of text.
    #[arg(long)]
    pub json: bool,
    /// Scope to the project with this slug instead of the first workspace.
    #[arg(long, value_name = "SLUG", conflicts_with = "cwd")]
    pub project: Option<String>,
    /// Scope to the project whose repository, registered on this box, contains PATH (the deepest
    /// one); a PATH in no repository but inside a workspace folder of this box reads that
    /// workspace.
    #[arg(long, value_name = "PATH")]
    pub cwd: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::{
        Args, ClaudeArgs, ClaudeCommand, Command, EmitArgs, EnrollArgs, ProvisionArgs, ResumeArgs,
        ServerAction, ServerArgs, ServerRunArgs, ServerWorkerAction, ServerWorkerCommand,
        ServerWorkerListArgs, ServerWorkerRevokeArgs, StateArgs, StopArgs, TokenAction,
        TokenCommand, TokenCreateArgs, TokenListArgs, TokenRevokeArgs, WorkerAction, WorkerArgs,
    };
    use clap::{CommandFactory as _, Parser as _};

    #[test]
    fn the_dsn_flags_exclude_each_other_and_demo() {
        for pair in [
            ["--set-dsn", "--clear-dsn"],
            ["--set-dsn", "--demo"],
            ["--clear-dsn", "--demo"],
        ] {
            assert!(
                Args::try_parse_from(["htui", pair[0], pair[1]]).is_err(),
                "{pair:?} must not parse together"
            );
        }
    }

    #[test]
    fn the_concepts_flags_parse_and_exclude_each_other() {
        let args = Args::try_parse_from([
            "htui",
            "--search-items",
            "MOD-34",
            "--project",
            "htui",
            "--decisions",
            "--limit",
            "3",
        ])
        .expect("parse");
        assert_eq!(args.search_items.as_deref(), Some("MOD-34"));
        assert_eq!(args.project.as_deref(), Some("htui"));
        assert!(args.decisions);
        assert_eq!(args.limit, Some(3));
        assert!(Args::try_parse_from(["htui", "--index-items", "--project", "htui"]).is_ok());
        for bad in [
            &["htui", "--index-items", "--search-items", "q"][..],
            &["htui", "--index-items", "--demo"],
            &["htui", "--project", "htui"],
            &["htui", "--decisions"],
            &["htui", "--index-items", "--decisions"],
            &["htui", "--index-items", "--limit", "3"],
            &["htui", "--json"],
            &["htui", "--search-items", "q", "--limit", "0"],
            &[
                "htui",
                "--search-items",
                "q",
                "--limit",
                "18446744073709551615",
            ],
        ] {
            assert!(Args::try_parse_from(bad).is_err(), "{bad:?} must not parse");
        }
    }

    #[test]
    fn offline_parses_next_to_the_log_flag() {
        let args = Args::try_parse_from(["htui", "--offline", "--log", "htui.log"]).expect("parse");
        assert!(args.offline);
        assert!(!args.demo);
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("htui.log")));
    }

    /// MOD-41 plan D14, MOD-158 D4: `htui worker` takes `--pool-size` (default 4), `--dsn-stdin`
    /// and `--qdrant-key-stdin`.
    #[test]
    fn worker_parses_its_three_flags() {
        let args = Args::try_parse_from([
            "htui",
            "worker",
            "--pool-size",
            "6",
            "--dsn-stdin",
            "--qdrant-key-stdin",
        ])
        .expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Worker(WorkerArgs {
                action: None,
                pool_size: Some(6),
                dsn_stdin: true,
                qdrant_key_stdin: true,
                enrolled: false,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            }))
        );
        let args = Args::try_parse_from(["htui", "worker", "--qdrant-key-stdin"]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Worker(WorkerArgs {
                action: None,
                pool_size: None,
                dsn_stdin: false,
                qdrant_key_stdin: true,
                enrolled: false,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            }))
        );
        let args = Args::try_parse_from(["htui", "worker"]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Worker(WorkerArgs {
                action: None,
                pool_size: None,
                dsn_stdin: false,
                qdrant_key_stdin: false,
                enrolled: false,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            }))
        );
        assert!(
            Args::try_parse_from(["htui", "--qdrant-key-stdin"]).is_err(),
            "a worker flag, not the TUI's"
        );

        let enrolled = Args::try_parse_from([
            "htui",
            "worker",
            "--enrolled",
            "--server",
            "https://ctl.example.test:7433",
            "--key-file",
            "/etc/htui/worker.key",
            "--ca-cert",
            "/etc/htui/ca.pem",
            "--config-path",
            "/etc/htui/enrolled.toml",
        ])
        .expect("parse enrolled worker flags");
        assert_eq!(
            enrolled.command,
            Some(Command::Worker(WorkerArgs {
                action: None,
                pool_size: None,
                dsn_stdin: false,
                qdrant_key_stdin: false,
                enrolled: true,
                server: Some("https://ctl.example.test:7433".to_owned()),
                key_file: Some("/etc/htui/worker.key".into()),
                key_stdin: false,
                ca_cert: Some("/etc/htui/ca.pem".into()),
                config_path: Some("/etc/htui/enrolled.toml".into()),
            }))
        );
        assert!(
            Args::try_parse_from(["htui", "worker", "--enrolled", "--dsn-stdin"]).is_err(),
            "--enrolled and --dsn-stdin must conflict"
        );
        assert!(
            Args::try_parse_from(["htui", "worker", "--enrolled", "--pool-size", "8"]).is_err(),
            "--enrolled and --pool-size must conflict"
        );
        assert!(
            Args::try_parse_from(["htui", "worker", "--key-file", "worker.key", "--key-stdin"])
                .is_err(),
            "--key-file and --key-stdin must conflict"
        );
    }

    /// Plan D14: every flat flag parses as before, with no subcommand; none may stand beside one.
    #[test]
    fn flat_flags_still_parse_and_refuse_a_subcommand_beside_them() {
        let args = Args::try_parse_from(["htui", "--offline"]).expect("parse");
        assert!(args.offline);
        assert_eq!(args.command, None);
        assert!(
            Args::try_parse_from(["htui", "--demo", "worker"]).is_err(),
            "a TUI flag beside `worker` must not parse"
        );
    }

    /// PRD D3, plan D14: no argument of `htui worker` reads the environment, except the
    /// propagated global `--log`, whose `HTUI_LOG` is the TUI's.
    #[test]
    fn no_worker_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        let worker = command
            .find_subcommand("worker")
            .expect("`worker` is a subcommand");
        let mut saw_log = false;
        for arg in worker.get_arguments() {
            if arg.get_id() == "log" {
                saw_log = true;
                assert_eq!(
                    arg.get_env(),
                    Some(std::ffi::OsStr::new("HTUI_LOG")),
                    "the global `--log` keeps `HTUI_LOG`"
                );
            } else {
                assert_eq!(
                    arg.get_env(),
                    None,
                    "`htui worker --{}` must not read the environment",
                    arg.get_id()
                );
            }
        }
        assert!(saw_log, "`--log` is propagated to `worker`");
    }

    /// Plan D14 (clap 4.6.6 with `args_conflicts_with_subcommands`): the global `--log` goes after
    /// the subcommand.
    #[test]
    fn log_goes_after_the_subcommand() {
        let args = Args::try_parse_from(["htui", "worker", "--log", "x"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("x")));
        assert!(matches!(args.command, Some(Command::Worker(_))));
        assert!(
            Args::try_parse_from(["htui", "--log", "x", "worker"]).is_err(),
            "`--log` before `worker` must not parse"
        );
    }

    /// PRD D3: the DSN is never an argument.
    #[test]
    fn worker_takes_no_dsn_argument() {
        assert!(Args::try_parse_from(["htui", "worker", "--dsn", "x"]).is_err());
    }

    /// MOD-45 D291: a positional destination and two flags.
    #[test]
    fn provision_parses_its_destination_and_both_flags() {
        let args = Args::try_parse_from([
            "htui",
            "provision",
            "box1",
            "--dsn-stdin",
            "--replace-credential",
        ])
        .expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Provision(ProvisionArgs {
                destination: "box1".to_owned(),
                dsn_stdin: true,
                replace_credential: true,
            }))
        );
        assert!(
            !args.dsn_stdin,
            "the flag is the subcommand's, not the TUI's"
        );
        let args = Args::try_parse_from(["htui", "provision", "box1"]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Provision(ProvisionArgs {
                destination: "box1".to_owned(),
                dsn_stdin: false,
                replace_credential: false,
            }))
        );
    }

    /// MOD-45 D291, PRD D3: the destination is required and the DSN is never an argument.
    #[test]
    fn provision_needs_a_destination_and_takes_no_dsn_argument() {
        assert!(Args::try_parse_from(["htui", "provision"]).is_err());
        assert!(Args::try_parse_from(["htui", "provision", "box1", "--dsn", "x"]).is_err());
    }

    /// MOD-45 D291: no argument of `htui provision` reads the environment, except the propagated
    /// global `--log`.
    #[test]
    fn no_provision_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        let provision = command
            .find_subcommand("provision")
            .expect("`provision` is a subcommand");
        let mut saw_log = false;
        for arg in provision.get_arguments() {
            if arg.get_id() == "log" {
                saw_log = true;
                assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
            } else {
                assert_eq!(
                    arg.get_env(),
                    None,
                    "`htui provision --{}` must not read the environment",
                    arg.get_id()
                );
            }
        }
        assert!(saw_log, "`--log` is propagated to `provision`");
    }

    /// MOD-45 D307: `--log` goes after `provision`, as after `worker`.
    #[test]
    fn log_goes_after_provision() {
        let args =
            Args::try_parse_from(["htui", "provision", "box1", "--log", "x"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("x")));
        assert!(Args::try_parse_from(["htui", "--log", "x", "provision", "box1"]).is_err());
    }

    /// MOD-45 OQ-1 (a), E-13: the TUI's `--dsn-stdin` stands alone.
    #[test]
    fn the_tui_dsn_stdin_flag_parses_alone_and_excludes_the_keyring_flags() {
        let args = Args::try_parse_from(["htui", "--dsn-stdin"]).expect("parse");
        assert!(args.dsn_stdin);
        assert_eq!(args.command, None);
        for other in [
            &["--set-dsn"][..],
            &["--clear-dsn"],
            &["--demo"],
            &["--offline"],
            &["--index-items"],
            &["--search-items", "q"],
        ] {
            let mut argv = vec!["htui", "--dsn-stdin"];
            argv.extend_from_slice(other);
            assert!(
                Args::try_parse_from(&argv).is_err(),
                "{argv:?} must not parse"
            );
        }
        assert!(Args::try_parse_from(["htui", "--dsn-stdin", "worker"]).is_err());
        let args = Args::try_parse_from(["htui", "worker", "--dsn-stdin"]).expect("parse");
        assert!(!args.dsn_stdin);
        assert!(matches!(
            args.command,
            Some(Command::Worker(WorkerArgs {
                dsn_stdin: true,
                ..
            }))
        ));
    }

    /// MOD-67 M2 D4: the three key flags parse alone and beside every flag that starts the TUI.
    #[test]
    fn the_key_flags_parse_alone_and_beside_the_tui_flags() {
        let args = Args::try_parse_from(["htui", "--keys", "k.toml"]).expect("parse");
        assert_eq!(args.keys.as_deref(), Some(std::path::Path::new("k.toml")));
        assert!(!args.default_keys);
        assert!(!args.print_keys);
        let args = Args::try_parse_from(["htui", "--default-keys"]).expect("parse");
        assert!(args.default_keys);
        assert_eq!(args.keys, None);
        let args = Args::try_parse_from(["htui", "--print-keys"]).expect("parse");
        assert!(args.print_keys);
        for good in [
            &["htui", "--print-keys", "--keys", "k.toml"][..],
            &["htui", "--print-keys", "--default-keys"],
            &["htui", "--keys", "k.toml", "--demo"],
            &["htui", "--keys", "k.toml", "--offline"],
            &["htui", "--keys", "k.toml", "--dsn-stdin"],
            &["htui", "--default-keys", "--demo"],
        ] {
            assert!(Args::try_parse_from(good).is_ok(), "{good:?} must parse");
        }
    }

    /// MOD-67 M2 D4: a flag that exits before the keys are read refuses the key flags, which it
    /// would silently ignore; `--print-keys` also refuses every flag of a TUI it never starts.
    #[test]
    fn the_key_flags_refuse_flags_that_never_read_keys() {
        let mut refused: Vec<Vec<&str>> = vec![vec!["--keys", "k", "--default-keys"]];
        for key_flag in [&["--keys", "k"][..], &["--default-keys"], &["--print-keys"]] {
            for other in [
                &["--set-dsn"][..],
                &["--clear-dsn"],
                &["--index-items"],
                &["--search-items", "q"],
            ] {
                refused.push([key_flag, other].concat());
            }
        }
        for other in ["--dsn-stdin", "--demo", "--offline"] {
            refused.push(vec!["--print-keys", other]);
        }
        refused.push(vec!["--print-keys", "worker"]);
        refused.push(vec!["--keys", "k", "worker"]);
        for flags in refused {
            let mut argv = vec!["htui"];
            argv.extend_from_slice(&flags);
            assert!(
                Args::try_parse_from(&argv).is_err(),
                "{argv:?} must not parse"
            );
        }
    }

    /// `R-STO-1`: no top-level argument reads the environment but `--log`.
    #[test]
    fn no_tui_argument_but_log_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        for arg in command.get_arguments() {
            if arg.get_id() == "log" {
                continue;
            }
            assert_eq!(
                arg.get_env(),
                None,
                "`htui --{}` must not read the environment",
                arg.get_id()
            );
        }
    }

    /// MOD-158 D8: the four Qdrant flags, each with one of its own.
    const QDRANT_FLAGS: [&[&str]; 4] = [
        &["--set-qdrant-url", "http://qdrant.lan:6334"],
        &["--clear-qdrant-url"],
        &["--set-qdrant-key"],
        &["--clear-qdrant-key"],
    ];

    /// MOD-158 D8: each Qdrant flag parses alone and beside the global `--log`. A URL D2 refuses
    /// still parses: `qdrant_cmd` refuses it with htui's sentence, not a clap usage error.
    #[test]
    fn the_qdrant_flags_parse_alone() {
        let args = Args::try_parse_from(["htui", "--set-qdrant-url", "http://qdrant.lan:6334"])
            .expect("parse");
        assert_eq!(
            args.set_qdrant_url.as_deref(),
            Some("http://qdrant.lan:6334")
        );
        assert!(!args.clear_qdrant_url && !args.set_qdrant_key && !args.clear_qdrant_key);
        assert_eq!(args.command, None);
        let args = Args::try_parse_from(["htui", "--set-qdrant-url", "http://u:p@qdrant.lan"])
            .expect("a refused URL is htui's refusal, not clap's");
        assert_eq!(
            args.set_qdrant_url.as_deref(),
            Some("http://u:p@qdrant.lan")
        );
        let args = Args::try_parse_from(["htui", "--clear-qdrant-url"]).expect("parse");
        assert!(args.clear_qdrant_url);
        assert_eq!(args.set_qdrant_url, None);
        let args = Args::try_parse_from(["htui", "--set-qdrant-key"]).expect("parse");
        assert!(args.set_qdrant_key);
        let args = Args::try_parse_from(["htui", "--clear-qdrant-key"]).expect("parse");
        assert!(args.clear_qdrant_key);
        for flag in QDRANT_FLAGS {
            let mut argv = vec!["htui"];
            argv.extend_from_slice(flag);
            argv.extend_from_slice(&["--log", "x"]);
            let args = Args::try_parse_from(&argv).unwrap_or_else(|err| panic!("{argv:?}: {err}"));
            assert_eq!(args.log.as_deref(), Some(std::path::Path::new("x")));
        }
        assert!(
            Args::try_parse_from(["htui", "--set-qdrant-url"]).is_err(),
            "`--set-qdrant-url` needs its URL"
        );
    }

    /// MOD-158 D8: one Qdrant flag at a time, none beside a DSN flag, a key-file flag or a flag
    /// of the TUI or the concepts verbs (it would be silently ignored), and none beside a
    /// subcommand.
    #[test]
    fn the_qdrant_flags_exclude_each_other_the_dsn_and_key_flags_and_tui_flags() {
        let tail: [&[&str]; 15] = [
            &["--set-dsn"],
            &["--clear-dsn"],
            &["--dsn-stdin"],
            &["--demo"],
            &["--offline"],
            &["--index-items"],
            &["--search-items", "q"],
            &["--keys", "k.toml"],
            &["--default-keys"],
            &["--print-keys"],
            // `--search-items`' own flags: their `requires` never fires beside a flag that
            // conflicts with `--search-items`, so each needs its own conflict.
            &["--project", "p"],
            &["--decisions"],
            &["--limit", "5"],
            &["--json"],
            &["--cwd", "/tmp"],
        ];
        let mut refused: Vec<Vec<&str>> = Vec::new();
        for (i, flag) in QDRANT_FLAGS.iter().enumerate() {
            for other in QDRANT_FLAGS.iter().skip(i + 1).chain(tail.iter()) {
                refused.push([*flag, *other].concat());
                refused.push([*other, *flag].concat());
            }
            refused.push([*flag, &["worker"]].concat());
            refused.push([*flag, &["status"]].concat());
        }
        for flags in refused {
            let mut argv = vec!["htui"];
            argv.extend_from_slice(&flags);
            assert!(
                Args::try_parse_from(&argv).is_err(),
                "{argv:?} must not parse"
            );
        }
        for flag in QDRANT_FLAGS {
            let mut argv = vec!["htui", "worker"];
            argv.extend_from_slice(flag);
            assert!(
                Args::try_parse_from(&argv).is_err(),
                "{argv:?}: a top-level flag, not the worker's"
            );
        }
    }

    /// `R-STO-1`, MOD-158 D8: no Qdrant flag reads the environment (the URL and the key come from
    /// the command line and stdin only); `no_tui_argument_but_log_reads_the_environment` covers
    /// them too, this names them.
    #[test]
    fn no_qdrant_flag_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        for id in [
            "set_qdrant_url",
            "clear_qdrant_url",
            "set_qdrant_key",
            "clear_qdrant_key",
        ] {
            let arg = command
                .get_arguments()
                .find(|arg| arg.get_id() == id)
                .unwrap_or_else(|| panic!("`{id}` is a top-level argument"));
            assert_eq!(arg.get_env(), None, "`{id}` must not read the environment");
        }
    }

    /// MOD-92 D1: `status` and `waiting` take `--json`, `--project` and `--cwd`.
    #[test]
    fn status_and_waiting_parse_their_three_flags() {
        let args = Args::try_parse_from(["htui", "status"]).expect("parse");
        assert_eq!(args.command, Some(Command::Status(StateArgs::default())));
        let args = Args::try_parse_from(["htui", "waiting", "--json", "--project", "htui"])
            .expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Waiting(StateArgs {
                json: true,
                project: Some("htui".to_owned()),
                cwd: None,
            }))
        );
        let args = Args::try_parse_from(["htui", "status", "--cwd", "."]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Status(StateArgs {
                json: false,
                project: None,
                cwd: Some(".".into()),
            }))
        );
    }

    /// MOD-92 D1: one scope at a time.
    #[test]
    fn state_project_and_cwd_exclude_each_other() {
        for verb in ["status", "waiting"] {
            assert!(
                Args::try_parse_from(["htui", verb, "--project", "a", "--cwd", "."]).is_err(),
                "`{verb} --project --cwd` must not parse"
            );
        }
    }

    /// MOD-92 D1: no TUI flag stands beside a state verb; the global `--log` does.
    #[test]
    fn state_verbs_refuse_tui_flags_beside_them() {
        for bad in [
            &["htui", "--demo", "status"][..],
            &["htui", "--offline", "waiting"],
            &["htui", "status", "--decisions"],
        ] {
            assert!(Args::try_parse_from(bad).is_err(), "{bad:?} must not parse");
        }
        let args = Args::try_parse_from(["htui", "status", "--log", "x"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("x")));
    }

    /// MOD-92 D1: at top level, `--json` and `--cwd` belong to `--search-items`.
    #[test]
    fn json_and_cwd_need_search_items_at_top_level() {
        for bad in [
            &["htui", "--json"][..],
            &["htui", "--cwd", "."],
            &["htui", "--index-items", "--json"],
            &[
                "htui",
                "--search-items",
                "q",
                "--cwd",
                ".",
                "--project",
                "p",
            ],
        ] {
            assert!(Args::try_parse_from(bad).is_err(), "{bad:?} must not parse");
        }
        let args = Args::try_parse_from(["htui", "--search-items", "q", "--json", "--cwd", "."])
            .expect("parse");
        assert!(args.json);
        assert_eq!(args.cwd.as_deref(), Some(std::path::Path::new(".")));
    }

    /// `R-STO-1`, MOD-92: no argument of `htui status` or `htui waiting` reads the environment,
    /// except the propagated global `--log`.
    #[test]
    fn no_state_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        for name in ["status", "waiting"] {
            let verb = command
                .find_subcommand(name)
                .unwrap_or_else(|| panic!("`{name}` is a subcommand"));
            let mut saw_log = false;
            for arg in verb.get_arguments() {
                if arg.get_id() == "log" {
                    saw_log = true;
                    assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
                } else {
                    assert_eq!(
                        arg.get_env(),
                        None,
                        "`htui {name} --{}` must not read the environment",
                        arg.get_id()
                    );
                }
            }
            assert!(saw_log, "`--log` is propagated to `{name}`");
        }
    }

    /// `htui stop` over `workspace` with these flags.
    fn stop(workspace: &str, force: bool, yes: bool) -> Option<Command> {
        Some(Command::Stop(StopArgs {
            workspace: workspace.to_owned(),
            force,
            yes,
        }))
    }

    /// MOD-125 M4 D1: `htui stop [--force] [--yes|-y] <WORKSPACE>`, `htui resume [--yes|-y]
    /// <WORKSPACE>`.
    #[test]
    fn stop_and_resume_parse_their_flags() {
        let args = Args::try_parse_from(["htui", "stop", "x"]).expect("parse");
        assert_eq!(args.command, stop("x", false, false));
        let args = Args::try_parse_from(["htui", "stop", "--force", "-y", "x"]).expect("parse");
        assert_eq!(args.command, stop("x", true, true));
        let args = Args::try_parse_from(["htui", "stop", "x", "--yes"]).expect("parse");
        assert_eq!(args.command, stop("x", false, true));
        let args = Args::try_parse_from(["htui", "resume", "--yes", "x"]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Resume(ResumeArgs {
                workspace: "x".to_owned(),
                yes: true,
            }))
        );
        let args = Args::try_parse_from(["htui", "resume", "x"]).expect("parse");
        assert_eq!(
            args.command,
            Some(Command::Resume(ResumeArgs {
                workspace: "x".to_owned(),
                yes: false,
            }))
        );
    }

    /// MOD-125 M4 D1: the workspace is required, `--force` is `stop`'s alone, and no TUI flag
    /// stands beside either verb.
    #[test]
    fn stop_and_resume_need_a_workspace_and_refuse_tui_flags() {
        for bad in [
            &["htui", "stop"][..],
            &["htui", "resume"],
            &["htui", "--demo", "stop", "x"],
            &["htui", "--offline", "resume", "x"],
            &["htui", "stop", "--decisions", "x"],
            &["htui", "resume", "--force", "x"],
            &["htui", "stop", "x", "y"],
        ] {
            assert!(Args::try_parse_from(bad).is_err(), "{bad:?} must not parse");
        }
    }

    /// MOD-125 M4 D1: the global `--log` goes after `stop` and `resume`, as after every
    /// subcommand.
    #[test]
    fn log_goes_after_stop() {
        let args = Args::try_parse_from(["htui", "stop", "x", "--log", "l"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("l")));
        assert_eq!(args.command, stop("x", false, false));
        let args = Args::try_parse_from(["htui", "resume", "--log", "l", "x"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("l")));
    }

    /// `R-STO-1`, MOD-125 M4 D1: no argument of `htui stop` or `htui resume` reads the
    /// environment, except the propagated global `--log`.
    #[test]
    fn no_stop_or_resume_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        for name in ["stop", "resume"] {
            let verb = command
                .find_subcommand(name)
                .unwrap_or_else(|| panic!("`{name}` is a subcommand"));
            let mut saw_log = false;
            for arg in verb.get_arguments() {
                if arg.get_id() == "log" {
                    saw_log = true;
                    assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
                } else {
                    assert_eq!(
                        arg.get_env(),
                        None,
                        "`htui {name} --{}` must not read the environment",
                        arg.get_id()
                    );
                }
            }
            assert!(saw_log, "`--log` is propagated to `{name}`");
        }
    }

    /// `htui claude emit` with these flags.
    fn emit(dir: Option<&str>, force: bool) -> Option<Command> {
        Some(Command::Claude(ClaudeArgs {
            command: ClaudeCommand::Emit(EmitArgs {
                dir: dir.map(Into::into),
                force,
            }),
        }))
    }

    /// MOD-93: `htui claude emit` takes `--dir PATH` and `--force`, both optional.
    #[test]
    fn claude_emit_parses_its_two_flags() {
        let args = Args::try_parse_from(["htui", "claude", "emit"]).expect("parse");
        assert_eq!(args.command, emit(None, false));
        let args = Args::try_parse_from(["htui", "claude", "emit", "--dir", "x", "--force"])
            .expect("parse");
        assert_eq!(args.command, emit(Some("x"), true));
        let args = Args::try_parse_from(["htui", "claude", "emit", "--force"]).expect("parse");
        assert_eq!(args.command, emit(None, true));
    }

    /// MOD-93: `claude` needs its verb, and no TUI flag stands beside it.
    #[test]
    fn claude_needs_its_verb_and_refuses_tui_flags() {
        for bad in [
            &["htui", "claude"][..],
            &["htui", "--demo", "claude", "emit"],
            &["htui", "claude", "emit", "--decisions"],
        ] {
            assert!(Args::try_parse_from(bad).is_err(), "{bad:?} must not parse");
        }
    }

    /// MOD-93: the global `--log` goes after `claude emit`, as after every subcommand.
    #[test]
    fn log_goes_after_claude_emit() {
        let args = Args::try_parse_from(["htui", "claude", "emit", "--log", "x"]).expect("parse");
        assert_eq!(args.log.as_deref(), Some(std::path::Path::new("x")));
        assert_eq!(args.command, emit(None, false));
    }

    /// `R-STO-1`, MOD-93: no argument of `htui claude emit` reads the environment, except the
    /// propagated global `--log`.
    #[test]
    fn no_claude_emit_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        let emit = command
            .find_subcommand("claude")
            .and_then(|claude| claude.find_subcommand("emit"))
            .expect("`claude emit` is a subcommand");
        let mut saw_log = false;
        for arg in emit.get_arguments() {
            if arg.get_id() == "log" {
                saw_log = true;
                assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
            } else {
                assert_eq!(
                    arg.get_env(),
                    None,
                    "`htui claude emit --{}` must not read the environment",
                    arg.get_id()
                );
            }
        }
        assert!(saw_log, "`--log` is propagated to `claude emit`");
    }

    /// MOD-93 D14: `htui --version` prints `htui <crate version>`, the line the mod parses.
    #[test]
    fn the_version_line_is_htui_and_the_crate_version() {
        assert_eq!(
            Args::command().render_version(),
            format!("htui {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn server_run_token_and_worker_subcommands_parse_all_flags() {
        let args = Args::try_parse_from(["htui", "server", "run"]).expect("parse server run");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Run(ServerRunArgs {
                    bind: "127.0.0.1:7433".parse().unwrap(),
                    tls_cert: None,
                    tls_key: None,
                    behind_tls_proxy: false,
                    pool_size: 4,
                    dsn_stdin: false,
                }),
            }))
        );

        let args = Args::try_parse_from([
            "htui",
            "server",
            "run",
            "--bind",
            "0.0.0.0:8443",
            "--tls-cert",
            "cert.pem",
            "--tls-key",
            "key.pem",
            "--behind-tls-proxy",
            "--pool-size",
            "8",
            "--dsn-stdin",
        ])
        .expect("parse server run flags");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Run(ServerRunArgs {
                    bind: "0.0.0.0:8443".parse().unwrap(),
                    tls_cert: Some("cert.pem".into()),
                    tls_key: Some("key.pem".into()),
                    behind_tls_proxy: true,
                    pool_size: 8,
                    dsn_stdin: true,
                }),
            }))
        );

        let args = Args::try_parse_from([
            "htui",
            "server",
            "token",
            "create",
            "--label",
            "gpu-1",
            "--ttl-minutes",
            "30",
            "--dsn-stdin",
            "--json",
        ])
        .expect("parse token create");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Token(TokenCommand {
                    action: TokenAction::Create(TokenCreateArgs {
                        label: "gpu-1".to_owned(),
                        ttl_minutes: 30,
                        dsn_stdin: true,
                        json: true,
                    }),
                }),
            }))
        );

        let args = Args::try_parse_from(["htui", "server", "token", "list", "--json"])
            .expect("parse token list");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Token(TokenCommand {
                    action: TokenAction::List(TokenListArgs {
                        dsn_stdin: false,
                        json: true,
                    }),
                }),
            }))
        );

        let args = Args::try_parse_from([
            "htui",
            "server",
            "token",
            "revoke",
            "01950000-0000-7000-8000-000000000001",
            "--dsn-stdin",
            "--json",
        ])
        .expect("parse token revoke");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Token(TokenCommand {
                    action: TokenAction::Revoke(TokenRevokeArgs {
                        token_id: "01950000-0000-7000-8000-000000000001".to_owned(),
                        dsn_stdin: true,
                        json: true,
                    }),
                }),
            }))
        );

        let args = Args::try_parse_from(["htui", "server", "worker", "list", "--dsn-stdin"])
            .expect("parse server worker list");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Worker(ServerWorkerCommand {
                    action: ServerWorkerAction::List(ServerWorkerListArgs {
                        dsn_stdin: true,
                        json: false,
                    }),
                }),
            }))
        );

        let args = Args::try_parse_from([
            "htui",
            "server",
            "worker",
            "revoke",
            "01950000-0000-7000-8000-000000000002",
            "--json",
        ])
        .expect("parse server worker revoke");
        assert_eq!(
            args.command,
            Some(Command::Server(ServerArgs {
                action: ServerAction::Worker(ServerWorkerCommand {
                    action: ServerWorkerAction::Revoke(ServerWorkerRevokeArgs {
                        id: "01950000-0000-7000-8000-000000000002".to_owned(),
                        dsn_stdin: false,
                        json: true,
                    }),
                }),
            }))
        );
    }

    #[test]
    fn worker_enroll_parses_all_flags_and_never_accepts_token_or_env() {
        let args = Args::try_parse_from([
            "htui",
            "worker",
            "enroll",
            "--server",
            "https://ctl.example.test:7433",
            "--token-stdin",
            "--target-name",
            "gpu-box",
            "--key-file",
            "/etc/htui/worker.key",
            "--ca-cert",
            "/etc/htui/ca.pem",
            "--config-path",
            "/etc/htui/enrolled.toml",
            "--json",
        ])
        .expect("parse worker enroll");
        assert_eq!(
            args.command,
            Some(Command::Worker(WorkerArgs {
                action: Some(WorkerAction::Enroll(EnrollArgs {
                    server: "https://ctl.example.test:7433".to_owned(),
                    token_stdin: true,
                    target_name: Some("gpu-box".to_owned()),
                    key_file: Some("/etc/htui/worker.key".into()),
                    ca_cert: Some("/etc/htui/ca.pem".into()),
                    config_path: Some("/etc/htui/enrolled.toml".into()),
                    json: true,
                })),
                pool_size: None,
                dsn_stdin: false,
                qdrant_key_stdin: false,
                enrolled: false,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            }))
        );
        assert!(
            Args::try_parse_from([
                "htui",
                "worker",
                "enroll",
                "--server",
                "https://ctl.example.test",
                "--token",
                "secret"
            ])
            .is_err(),
            "enrolment token must never be accepted on argv"
        );
        assert!(
            Args::try_parse_from(["htui", "server"]).is_err(),
            "`htui server` requires a subcommand"
        );
    }

    #[test]
    fn no_server_or_worker_enroll_argument_reads_the_environment() {
        let mut command = Args::command();
        command.build();
        let server = command
            .find_subcommand("server")
            .expect("`server` subcommand");
        for path in [
            vec!["run"],
            vec!["token", "create"],
            vec!["token", "list"],
            vec!["token", "revoke"],
            vec!["worker", "list"],
            vec!["worker", "revoke"],
        ] {
            let mut cur = server;
            for seg in &path {
                cur = cur.find_subcommand(seg).unwrap_or_else(|| panic!("{seg}"));
            }
            for arg in cur.get_arguments() {
                if arg.get_id() == "log" {
                    assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
                } else {
                    assert_eq!(
                        arg.get_env(),
                        None,
                        "`htui server {} --{}` must not read env",
                        path.join(" "),
                        arg.get_id()
                    );
                }
            }
        }
        let enroll = command
            .find_subcommand("worker")
            .and_then(|w| w.find_subcommand("enroll"))
            .expect("`worker enroll` subcommand");
        for arg in enroll.get_arguments() {
            if arg.get_id() == "log" {
                assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("HTUI_LOG")));
            } else {
                assert_eq!(
                    arg.get_env(),
                    None,
                    "`htui worker enroll --{}` must not read env",
                    arg.get_id()
                );
            }
        }
    }
}
