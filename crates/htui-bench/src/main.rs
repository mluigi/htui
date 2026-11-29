//! `htui-bench`: the MOD-162 retrieval benchmark's command line (`docs/htui-bench.md`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::Parser as _;
use htui_bench::run::{self, CorpusSource, RunConfig};
use htui_bench::trial::fixture::seed_trial_fixture;
use htui_bench::trial::grader::load_overrides;
use htui_bench::trial::report::{
    TrialResults, regrade, summarize as summarize_trial, write as write_trial,
};
use htui_bench::trial::runner::{
    AgentBackend, ArmHost, CallAccumulator, CliAgent, DEFAULT_RUNS_PER_ARM,
    DEFAULT_TASK_TIMEOUT_SECS, StubAgent, TrialRunConfig, run_trial,
};
use htui_bench::trial::search::{BenchConceptSearch, index_trial_collection};
use htui_bench::trial::tasks::{self as trial_tasks, DEFAULT_TRIAL_FILE};
use htui_bench::{Backend, corpus, queries, report, workspace_corpus};
use htui_core::fixtures::ids as demo_ids;
use htui_core::model::UserId;
use htui_core::qdrant::QdrantUrl;
use htui_mcp::{Address, CallObserver, ENV_ADDR, ENV_TOKEN, McpHost, Token, relay};
use htui_store::PgStore;
use htui_store::qdrant_settings::QdrantSettings;

#[derive(Debug, clap::Parser)]
#[command(name = "htui-bench", about = "MOD-162 retrieval benchmark (dev tool)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Index the corpus, run every backend over the frozen set, write results.json and report.md.
    Run(RunArgs),
    /// Check the frozen set's hash, shape and targets against the corpus (network only for --workspace).
    Validate(SetArgs),
    /// Write the query file's sha256 sidecar.
    Freeze(FreezeArgs),
    /// Compare two runs (results.json files or their directories).
    Compare(CompareArgs),
    /// M3 agent A/B trial over real MCP read tools vs read tools + search_concepts.
    #[command(subcommand)]
    Trial(TrialCommand),
    /// Hidden stdio MCP relay invoked by trial agents (`htui-bench mcp`).
    #[command(hide = true)]
    Mcp,
}

#[derive(Debug, clap::Subcommand)]
enum TrialCommand {
    /// Verify the trial task set's sha256 sidecar, shape, and targets against the corpus.
    Validate(TrialSetArgs),
    /// Write the trial task file's sha256 sidecar.
    Freeze(TrialFreezeArgs),
    /// Execute Arm A (reads only) vs Arm B (reads + search_concepts) over isolated MCP sessions.
    Run(TrialRunArgs),
    /// Re-grade an existing trial_results.json (optionally applying manual overrides).
    Grade(TrialGradeArgs),
}

#[derive(Debug, clap::Args)]
struct TrialSetArgs {
    /// Frozen trial task file; its sidecar is `<file>.sha256`.
    #[arg(long, default_value = DEFAULT_TRIAL_FILE)]
    tasks: PathBuf,
    /// Use the built-in 136-item 3-project trial fixture instead of Postgres.
    #[arg(long, conflicts_with = "workspace")]
    fixture: bool,
    /// Workspace slug or UUID in Postgres.
    #[arg(long)]
    workspace: Option<String>,
    /// Source Postgres DSN for --workspace (defaults to HTUI_BENCH_DATABASE_URL / HTUI_TEST_DATABASE_URL).
    #[arg(long, env = "HTUI_BENCH_SOURCE_DATABASE_URL", hide_env_values = true)]
    source_database_url: Option<String>,
}

#[derive(Debug, clap::Args)]
struct TrialFreezeArgs {
    /// Trial task JSON file to freeze.
    #[arg(long, default_value = DEFAULT_TRIAL_FILE)]
    tasks: PathBuf,
    /// Overwrite an existing sidecar holding a different hash.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum TrialAgentKind {
    Claude,
    Agy,
    Stub,
    Custom,
}

#[derive(Debug, clap::Args)]
struct TrialRunArgs {
    #[command(flatten)]
    set: TrialSetArgs,
    /// Output directory for trial_results.json and trial_report.md.
    #[arg(long)]
    out: PathBuf,
    /// Overwrite an existing trial_results.json.
    #[arg(long)]
    force: bool,
    /// Independent runs per arm.
    #[arg(long, default_value_t = DEFAULT_RUNS_PER_ARM)]
    runs: usize,
    /// Agent backend to invoke.
    #[arg(long, value_enum, default_value_t = TrialAgentKind::Claude)]
    agent: TrialAgentKind,
    /// Shell command passed to `sh -c` when `--agent custom` is selected.
    #[arg(long)]
    agent_cmd: Option<String>,
    /// Optional model name passed to `--agent claude` or `--agent agy`.
    #[arg(long)]
    model: Option<String>,
    /// Per-task wall-clock timeout in seconds.
    #[arg(long, default_value_t = DEFAULT_TASK_TIMEOUT_SECS)]
    timeout_secs: u64,
    /// Qdrant gRPC URL; falls back to HTUI_TEST_QDRANT_URL.
    #[arg(long, env = "HTUI_BENCH_QDRANT_URL", hide_env_values = true)]
    qdrant_url: Option<String>,
    /// Scratch Qdrant collection (must start with `htui_bench`).
    #[arg(long)]
    collection: Option<String>,
}

#[derive(Debug, clap::Args)]
struct TrialGradeArgs {
    /// Path to `trial_results.json` or its containing directory.
    results: PathBuf,
    /// Optional `grades-override.json` manual adjudication file.
    #[arg(long)]
    overrides: Option<PathBuf>,
    /// Output directory for updated `trial_results.json` and `trial_report.md` (defaults to input dir).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct SetArgs {
    /// Commit to build the corpus from, or WORKTREE for the files on disk.
    #[arg(long, default_value = htui_bench::corpus::DEFAULT_PIN)]
    corpus_ref: String,
    /// The repository (default: this workspace).
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))]
    repo: PathBuf,
    /// Build a multi-project workspace corpus from Postgres (slug or UUID) instead of git.
    #[arg(long)]
    workspace: Option<String>,
    /// Source Postgres DSN for --workspace (defaults to HTUI_BENCH_DATABASE_URL / HTUI_TEST_DATABASE_URL).
    #[arg(long, env = "HTUI_BENCH_SOURCE_DATABASE_URL", hide_env_values = true)]
    source_database_url: Option<String>,
    /// The frozen query file; its sidecar is `<file>.sha256`.
    #[arg(long, default_value = htui_bench::queries::DEFAULT_FILE)]
    queries: PathBuf,
}

#[derive(Debug, clap::Args)]
struct RunArgs {
    #[command(flatten)]
    set: SetArgs,
    /// Output directory for results.json and report.md (refused if results.json exists, unless --force).
    #[arg(long)]
    out: PathBuf,
    /// Overwrite an existing results.json.
    #[arg(long)]
    force: bool,
    /// Qdrant gRPC URL; falls back to HTUI_TEST_QDRANT_URL.
    #[arg(long, env = "HTUI_BENCH_QDRANT_URL", hide_env_values = true)]
    qdrant_url: Option<String>,
    /// Postgres DSN for the L baselines; falls back to HTUI_TEST_DATABASE_URL.
    #[arg(long, env = "HTUI_BENCH_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    /// Default: htui_bench_<corpus ref>.
    #[arg(long)]
    collection: Option<String>,
    /// Postgres schema for the L baselines (dropped at the end).
    #[arg(long, default_value = htui_bench::pg_fts::SCHEMA)]
    schema: String,
}

#[derive(Debug, clap::Args)]
struct FreezeArgs {
    /// The query file to freeze.
    #[arg(long, default_value = htui_bench::queries::DEFAULT_FILE)]
    queries: PathBuf,
    /// Overwrite a sidecar holding another hash.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, clap::Args)]
struct CompareArgs {
    /// The first run.
    a: PathBuf,
    /// The second run.
    b: PathBuf,
}

/// The flag (or its `HTUI_BENCH_*` variable, which clap reads), else the `HTUI_TEST_*` fallback;
/// a blank value is unset.
fn pick(flag: Option<String>, fallback: Option<String>) -> Option<String> {
    flag.filter(|v| !v.trim().is_empty())
        .or_else(|| fallback.filter(|v| !v.trim().is_empty()))
}

/// [`pick`] with the fallback read from the environment, or an error naming both variables.
fn resolve(
    flag: Option<String>,
    primary: &str,
    fallback: &str,
    what: &str,
) -> anyhow::Result<String> {
    pick(flag, std::env::var(fallback).ok())
        .with_context(|| format!("no {what}: pass the flag, or set {primary} or {fallback}"))
}

/// Resolves the read-only source DSN for `--workspace`: explicit flag / `HTUI_BENCH_SOURCE_DATABASE_URL`,
/// then `HTUI_BENCH_DATABASE_URL`, then `HTUI_TEST_DATABASE_URL`.
fn resolve_source_dsn(
    flag: Option<String>,
    database_url: Option<String>,
) -> anyhow::Result<String> {
    pick(flag, database_url)
        .or_else(|| pick(std::env::var("HTUI_BENCH_DATABASE_URL").ok(), std::env::var("HTUI_TEST_DATABASE_URL").ok()))
        .context(
            "no source Postgres DSN: pass --source-database-url, or set HTUI_BENCH_SOURCE_DATABASE_URL, \
             HTUI_BENCH_DATABASE_URL, or HTUI_TEST_DATABASE_URL",
        )
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Run(args) => run(args).await,
        Command::Validate(args) => validate(&args).await,
        Command::Freeze(args) => freeze(&args),
        Command::Compare(args) => compare(&args),
        Command::Trial(cmd) => match cmd {
            TrialCommand::Validate(args) => trial_validate(&args).await,
            TrialCommand::Freeze(args) => trial_freeze(&args),
            TrialCommand::Run(args) => trial_run(args).await,
            TrialCommand::Grade(args) => trial_grade(&args),
        },
        Command::Mcp => run_mcp_relay().await,
    }
}

async fn run(args: RunArgs) -> anyhow::Result<()> {
    let results_path = args.out.join("results.json");
    if results_path.exists() && !args.force {
        bail!(
            "{} exists; pass --force to overwrite it",
            results_path.display()
        );
    }
    let qdrant_url = resolve(
        args.qdrant_url,
        "HTUI_BENCH_QDRANT_URL",
        "HTUI_TEST_QDRANT_URL",
        "Qdrant URL",
    )?;
    let url = QdrantUrl::parse(&qdrant_url)
        .map_err(|e| anyhow::anyhow!("the Qdrant URL is not valid: {e}"))?;
    // The key only ever comes from the environment, never a flag, and is never printed.
    let api_key = std::env::var("HTUI_BENCH_QDRANT_API_KEY").ok();
    let database_url = resolve(
        args.database_url,
        "HTUI_BENCH_DATABASE_URL",
        "HTUI_TEST_DATABASE_URL",
        "Postgres DSN",
    )?;
    let (source, default_collection) = match args.set.workspace {
        Some(ws) => {
            let source_database_url =
                resolve_source_dsn(args.set.source_database_url, Some(database_url.clone()))?;
            let coll = run::collection_name(&format!("ws_{ws}"));
            (
                CorpusSource::Workspace {
                    source_database_url,
                    workspace: ws,
                },
                coll,
            )
        }
        None => {
            let coll = run::collection_name(&args.set.corpus_ref);
            (
                CorpusSource::Git {
                    repo: args.set.repo,
                    corpus_ref: args.set.corpus_ref,
                },
                coll,
            )
        }
    };
    let collection = args.collection.unwrap_or(default_collection);
    let config = RunConfig {
        source,
        queries: args.set.queries,
        out: args.out,
        qdrant: QdrantSettings::new(url, api_key),
        database_url,
        collection,
        schema: args.schema,
    };
    let results = run::run(&config).await?;
    report::write(&results, &config.out)?;
    let summary = report::summarize(&results);
    println!("{}", config.out.join("results.json").display());
    println!("{}", config.out.join("report.md").display());
    println!(
        "S recall@5 on duplicates: {}/{}",
        summary.thresholds.s_hit5_a, summary.thresholds.n_a
    );
    if let Some(note) = error_note(&summary) {
        eprintln!("{note}");
    }
    Ok(())
}

/// A stderr line counting the failed calls per backend, so a backend that errored is not read
/// as a real miss from the terminal; `None` when every call succeeded.
/// S-points rows that repeat S10's failure are not counted again.
fn error_note(summary: &report::Summary) -> Option<String> {
    let total = summary.failed_calls().count();
    if total == 0 {
        return None;
    }
    let per_backend: Vec<String> = Backend::ALL
        .iter()
        .filter_map(|&backend| {
            let n = summary
                .failed_calls()
                .filter(|e| e.backend == backend)
                .count();
            (n > 0).then(|| format!("{} {n}", backend.name()))
        })
        .collect();
    Some(format!(
        "htui-bench: {total} failed calls ({}); see the Errors table in report.md",
        per_backend.join(", ")
    ))
}

async fn validate(args: &SetArgs) -> anyhow::Result<()> {
    let frozen = queries::load_frozen(&args.queries)?;
    let corpus = match &args.workspace {
        Some(ws) => {
            let dsn = resolve_source_dsn(args.source_database_url.clone(), None)?;
            let corpus = workspace_corpus::load_from_pg(&dsn, ws).await?;
            if frozen.set.corpus_ref != corpus.corpus_ref {
                eprintln!(
                    "htui-bench: warning: the query set was written against {}, the corpus is {}",
                    frozen.set.corpus_ref, corpus.corpus_ref
                );
            }
            corpus
        }
        None => {
            let corpus = corpus::build(&args.repo, &args.corpus_ref)?;
            if let Some(warning) =
                run::ref_warning(&args.repo, &frozen.set.corpus_ref, &args.corpus_ref)
            {
                eprintln!("htui-bench: {warning}");
            }
            corpus
        }
    };
    let ids = corpus.ids();
    let unknown = queries::validate(&frozen.set.queries, &ids);
    if !unknown.is_empty() {
        for target in &unknown {
            eprintln!("{target}");
        }
        bail!(
            "{} unknown target(s) against {}",
            unknown.len(),
            corpus.corpus_ref
        );
    }
    println!(
        "{} queries (sha256 {}) valid against {} ({} documents)",
        frozen.set.queries.len(),
        frozen.sha256,
        corpus.corpus_ref,
        ids.len()
    );
    Ok(())
}

fn freeze(args: &FreezeArgs) -> anyhow::Result<()> {
    let bytes = std::fs::read(&args.queries)
        .with_context(|| format!("reading {}", args.queries.display()))?;
    let set = queries::parse(&bytes)?;
    queries::check_shape(&set)?;
    let sha = queries::sha256_hex(&bytes);
    let file_name = args
        .queries
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{} has no file name", args.queries.display()))?;
    let sidecar = queries::sidecar_path(&args.queries);
    if sidecar.exists() {
        let text = std::fs::read_to_string(&sidecar)
            .with_context(|| format!("reading {}", sidecar.display()))?;
        match queries::parse_sidecar(&text) {
            Ok(old) if old == sha => {
                println!("{} already holds {sha}; nothing written", sidecar.display());
                return Ok(());
            }
            Ok(old) if !args.force => bail!(
                "{} holds {old}, the file hashes to {sha}; pass --force to re-freeze",
                sidecar.display()
            ),
            Err(err) if !args.force => {
                return Err(err.context(format!(
                    "{} is not a sidecar; pass --force to overwrite it",
                    sidecar.display()
                )));
            }
            _ => {}
        }
    }
    std::fs::write(&sidecar, queries::sidecar_line(&sha, file_name))
        .with_context(|| format!("writing {}", sidecar.display()))?;
    println!("froze {} at {sha}", args.queries.display());
    Ok(())
}

fn compare(args: &CompareArgs) -> anyhow::Result<()> {
    let a = report::load_results(&args.a)?;
    let b = report::load_results(&args.b)?;
    let comparison = report::compare(&a, &b);
    if !comparison.same_queries {
        eprintln!(
            "htui-bench: warning: the two runs used different query files; comparing the {} \
             query ids both hold",
            comparison.common_queries
        );
    }
    print!("{}", report::render_comparison(&comparison));
    Ok(())
}

async fn run_mcp_relay() -> anyhow::Result<()> {
    let addr = std::env::var(ENV_ADDR)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("{ENV_ADDR} is not set"))?;
    let token_raw = std::env::var(ENV_TOKEN)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("{ENV_TOKEN} is not set"))?;
    let token = Token::parse(&token_raw)
        .with_context(|| format!("{ENV_TOKEN} is not a valid htui session token"))?;
    relay(
        &Address::new(addr),
        &token,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )
    .await
    .map_err(|err| anyhow::anyhow!("mcp relay failed: {err}"))
}

async fn trial_validate(args: &TrialSetArgs) -> anyhow::Result<()> {
    let frozen = trial_tasks::read_verified(&args.tasks)?;
    let (corpus, label) = if args.fixture || args.workspace.is_none() {
        let (store, ws) = seed_trial_fixture().await;
        let corpus = workspace_corpus::build_from_store(&store, &ws).await?;
        (corpus, format!("fixture:{}", ws.slug))
    } else {
        let ws = args.workspace.as_deref().context("--workspace required")?;
        let dsn = resolve_source_dsn(args.source_database_url.clone(), None)?;
        let corpus = workspace_corpus::load_from_pg(&dsn, ws).await?;
        (corpus, format!("workspace:{ws}"))
    };
    trial_tasks::check_targets(&corpus, &frozen.set)?;
    println!(
        "{} trial tasks (sha256 {}) valid against {} ({} documents)",
        frozen.set.tasks.len(),
        frozen.sha256,
        label,
        corpus.docs.len()
    );
    Ok(())
}

fn trial_freeze(args: &TrialFreezeArgs) -> anyhow::Result<()> {
    let sha = trial_tasks::freeze(&args.tasks, args.force)?;
    println!("froze {} at {sha}", args.tasks.display());
    Ok(())
}

async fn trial_run(args: TrialRunArgs) -> anyhow::Result<()> {
    let results_path = args.out.join("trial_results.json");
    if results_path.exists() && !args.force {
        bail!(
            "{} exists; pass --force to overwrite it",
            results_path.display()
        );
    }
    if !args.set.fixture && args.set.workspace.is_none() {
        bail!("pass either --fixture or --workspace <SLUG>");
    }
    let frozen = trial_tasks::read_verified(&args.set.tasks)?;
    let qdrant_url = resolve(
        args.qdrant_url,
        "HTUI_BENCH_QDRANT_URL",
        "HTUI_TEST_QDRANT_URL",
        "Qdrant URL",
    )?;
    let url = QdrantUrl::parse(&qdrant_url)
        .map_err(|e| anyhow::anyhow!("the Qdrant URL is not valid: {e}"))?;
    let api_key = std::env::var("HTUI_BENCH_QDRANT_API_KEY").ok();
    let qdrant_settings = QdrantSettings::new(url, api_key);
    let self_bin = std::env::current_exe().context("resolving htui-bench binary path")?;
    let work_dir = std::env::current_dir().context("resolving current working directory")?;

    let results = if args.set.fixture {
        let (store, ws) = seed_trial_fixture().await;
        let corpus = workspace_corpus::build_from_store(&store, &ws).await?;
        trial_tasks::check_targets(&corpus, &frozen.set)?;
        let collection = args
            .collection
            .unwrap_or_else(|| run::collection_name("trial_fixture_platform"));
        let embedder = run::load_embedder().await?;
        let qdrant_store =
            index_trial_collection(&qdrant_settings, &collection, embedder, &corpus).await?;

        let acc_a = Arc::new(CallAccumulator::new());
        let host_a = Arc::new(
            McpHost::new(htui_store::Backend::memory(store.clone()))
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_binary(self_bin.clone())
                .with_observer(Arc::clone(&acc_a) as Arc<dyn CallObserver>),
        );
        let acc_b = Arc::new(CallAccumulator::new());
        let host_b = Arc::new(
            McpHost::new(htui_store::Backend::memory(store))
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_binary(self_bin)
                .with_search(Arc::new(BenchConceptSearch::new(qdrant_store)))
                .with_observer(Arc::clone(&acc_b) as Arc<dyn CallObserver>),
        );
        let config = TrialRunConfig {
            workspace_label: format!("fixture:{}", ws.slug),
            runs_per_arm: args.runs,
            timeout: Duration::from_secs(args.timeout_secs),
            user: demo_ids::USER,
            workspace_id: ws.workspace_id,
            anchor_project_id: ws.projects[0].project_id,
            workspace_slug: ws.slug,
        };
        dispatch_trial_agent(
            args.agent,
            args.agent_cmd,
            args.model,
            work_dir,
            &config,
            ArmHost {
                host: &host_a,
                observer: &acc_a,
            },
            ArmHost {
                host: &host_b,
                observer: &acc_b,
            },
            &frozen,
            &corpus,
        )
        .await?
    } else {
        let ws_selector = args
            .set
            .workspace
            .as_deref()
            .context("--workspace required")?;
        let dsn = resolve_source_dsn(args.set.source_database_url, None)?;
        let pg = PgStore::connect_read_only(&dsn, None, Duration::from_secs(10))
            .await
            .map_err(|_| anyhow::anyhow!("connecting read-only to source Postgres failed"))?;
        let workspaces = pg.workspaces().await.context("listing workspaces")?;
        let ws = workspaces
            .into_iter()
            .find(|w| w.slug == ws_selector || w.workspace_id.to_string() == ws_selector)
            .with_context(|| format!("workspace {ws_selector:?} not found in Postgres"))?;
        let anchor_project_id = ws
            .projects
            .first()
            .map(|p| p.project_id)
            .with_context(|| format!("workspace {} has no member projects", ws.slug))?;
        let corpus = workspace_corpus::build_from_store(&pg, &ws).await?;
        trial_tasks::check_targets(&corpus, &frozen.set)?;
        let collection = args
            .collection
            .unwrap_or_else(|| run::collection_name(&format!("trial_ws_{}", ws.slug)));
        let embedder = run::load_embedder().await?;
        let qdrant_store =
            index_trial_collection(&qdrant_settings, &collection, embedder, &corpus).await?;

        let acc_a = Arc::new(CallAccumulator::new());
        let host_a = Arc::new(
            McpHost::new(pg.clone())
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_binary(self_bin.clone())
                .with_observer(Arc::clone(&acc_a) as Arc<dyn CallObserver>),
        );
        let acc_b = Arc::new(CallAccumulator::new());
        let host_b = Arc::new(
            McpHost::new(pg)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_binary(self_bin)
                .with_search(Arc::new(BenchConceptSearch::new(qdrant_store)))
                .with_observer(Arc::clone(&acc_b) as Arc<dyn CallObserver>),
        );
        let config = TrialRunConfig {
            workspace_label: format!("workspace:{}", ws.slug),
            runs_per_arm: args.runs,
            timeout: Duration::from_secs(args.timeout_secs),
            user: UserId::new(),
            workspace_id: ws.workspace_id,
            anchor_project_id,
            workspace_slug: ws.slug,
        };
        dispatch_trial_agent(
            args.agent,
            args.agent_cmd,
            args.model,
            work_dir,
            &config,
            ArmHost {
                host: &host_a,
                observer: &acc_a,
            },
            ArmHost {
                host: &host_b,
                observer: &acc_b,
            },
            &frozen,
            &corpus,
        )
        .await?
    };

    write_trial(&results, &args.out)?;
    let summary = summarize_trial(&results);
    println!("{}", args.out.join("trial_results.json").display());
    println!("{}", args.out.join("trial_report.md").display());
    println!(
        "Arm A lenient {}/{}, Arm B lenient {}/{} (McNemar p={:.4})",
        summary.arm_a.overall.lenient,
        summary.arm_a.overall.n,
        summary.arm_b.overall.lenient,
        summary.arm_b.overall.n,
        summary.mcnemar_lenient.p_value
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_trial_agent<H: htui_core::store::WorkerHost>(
    agent_kind: TrialAgentKind,
    agent_cmd: Option<String>,
    model: Option<String>,
    work_dir: PathBuf,
    config: &TrialRunConfig,
    arm_a: ArmHost<'_, H>,
    arm_b: ArmHost<'_, H>,
    frozen: &trial_tasks::FrozenTrialTasks,
    corpus: &corpus::Corpus,
) -> anyhow::Result<TrialResults> {
    match agent_kind {
        TrialAgentKind::Stub => {
            let agent = StubAgent::new(
                Arc::clone(arm_a.host),
                Arc::clone(arm_b.host),
                &frozen.set.tasks,
            );
            run_trial(config, arm_a, arm_b, frozen, corpus, &agent).await
        }
        TrialAgentKind::Claude => {
            let agent = CliAgent::new(AgentBackend::Claude { model }, work_dir);
            run_trial(config, arm_a, arm_b, frozen, corpus, &agent).await
        }
        TrialAgentKind::Agy => {
            let agent = CliAgent::new(AgentBackend::Agy { model }, work_dir);
            run_trial(config, arm_a, arm_b, frozen, corpus, &agent).await
        }
        TrialAgentKind::Custom => {
            let command = agent_cmd.context("--agent-cmd is required when --agent custom")?;
            let agent = CliAgent::new(AgentBackend::Custom { command }, work_dir);
            run_trial(config, arm_a, arm_b, frozen, corpus, &agent).await
        }
    }
}

fn trial_grade(args: &TrialGradeArgs) -> anyhow::Result<()> {
    let json_path = if args.results.is_dir() {
        args.results.join("trial_results.json")
    } else {
        args.results.clone()
    };
    let bytes =
        std::fs::read(&json_path).with_context(|| format!("reading {}", json_path.display()))?;
    let mut results: TrialResults = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {}", json_path.display()))?;
    let overrides = match &args.overrides {
        Some(path) => load_overrides(path)?,
        None => Vec::new(),
    };
    regrade(&mut results, &overrides)?;
    let out_dir = args.out.clone().unwrap_or_else(|| {
        json_path
            .parent()
            .map_or_else(|| PathBuf::from("."), PathBuf::from)
    });
    write_trial(&results, &out_dir)?;
    let summary = summarize_trial(&results);
    println!("{}", out_dir.join("trial_results.json").display());
    println!("{}", out_dir.join("trial_report.md").display());
    println!(
        "Regraded: Arm A lenient {}/{}, Arm B lenient {}/{} (McNemar p={:.4})",
        summary.arm_a.overall.lenient,
        summary.arm_a.overall.n,
        summary.arm_b.overall.lenient,
        summary.arm_b.overall.n,
        summary.mcnemar_lenient.p_value
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("htui-bench").chain(args.iter().copied()))
    }

    #[test]
    fn run_parses_with_defaults() {
        let cli = parse(&["run", "--out", "target/bench/x"]).expect("parses");
        let Command::Run(args) = cli.command else {
            panic!("not run: {cli:?}");
        };
        assert_eq!(args.out, PathBuf::from("target/bench/x"));
        assert!(!args.force);
        assert_eq!(args.set.corpus_ref, corpus::DEFAULT_PIN);
        assert_eq!(args.set.queries, PathBuf::from(queries::DEFAULT_FILE));
        assert_eq!(args.schema, htui_bench::pg_fts::SCHEMA);
        assert_eq!(args.collection, None);
    }

    #[test]
    fn run_takes_every_flag() {
        let cli = parse(&[
            "run",
            "--out",
            "o",
            "--force",
            "--corpus-ref",
            "WORKTREE",
            "--repo",
            "/r",
            "--queries",
            "/q.json",
            "--qdrant-url",
            "http://q:6334",
            "--database-url",
            "postgres://x",
            "--collection",
            "c",
            "--schema",
            "s",
        ])
        .expect("parses");
        let Command::Run(args) = cli.command else {
            panic!("not run");
        };
        assert!(args.force);
        assert_eq!(args.set.corpus_ref, "WORKTREE");
        assert_eq!(args.set.repo, PathBuf::from("/r"));
        assert_eq!(args.set.queries, PathBuf::from("/q.json"));
        assert_eq!(args.qdrant_url.as_deref(), Some("http://q:6334"));
        assert_eq!(args.database_url.as_deref(), Some("postgres://x"));
        assert_eq!(args.collection.as_deref(), Some("c"));
        assert_eq!(args.schema, "s");
    }

    #[test]
    fn run_without_out_is_an_error() {
        let err = parse(&["run"]).expect_err("--out is required");
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn validate_freeze_and_compare_parse() {
        let cli = parse(&["validate", "--corpus-ref", "abc"]).expect("validate");
        assert!(matches!(cli.command, Command::Validate(ref a) if a.corpus_ref == "abc"));

        let cli = parse(&["freeze"]).expect("freeze");
        let Command::Freeze(args) = cli.command else {
            panic!("not freeze");
        };
        assert!(!args.force);
        assert_eq!(args.queries, PathBuf::from(queries::DEFAULT_FILE));
        assert!(matches!(
            parse(&["freeze", "--force"]).expect("freeze").command,
            Command::Freeze(FreezeArgs { force: true, .. })
        ));

        let cli = parse(&["compare", "a/results.json", "b"]).expect("compare");
        let Command::Compare(args) = cli.command else {
            panic!("not compare");
        };
        assert_eq!(args.a, PathBuf::from("a/results.json"));
        assert_eq!(args.b, PathBuf::from("b"));
        assert!(parse(&["compare", "only-one"]).is_err());
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn error_note_counts_failed_calls_per_backend() {
        let row = |query: &str, backend| report::ErrorRow {
            query: query.into(),
            backend,
            message: "boom".into(),
            derived_from: None,
        };
        let mut summary = report::Summary::default();
        assert_eq!(error_note(&summary), None);
        summary.errors = vec![
            row("d02", Backend::H),
            row("a01", Backend::S),
            row("a02", Backend::S),
        ];
        assert_eq!(
            error_note(&summary).as_deref(),
            Some(
                "htui-bench: 3 failed calls (S 2, H 1); \
                 see the Errors table in report.md"
            )
        );

        // S-points repeats S10's failed call: one failed call, not two.
        summary.errors = vec![
            row("a01", Backend::S10),
            report::ErrorRow {
                derived_from: Some(Backend::S10),
                ..row("a01", Backend::SPoints)
            },
            row("d02", Backend::H),
        ];
        assert_eq!(
            error_note(&summary).as_deref(),
            Some(
                "htui-bench: 2 failed calls (S10 1, H 1); \
                 see the Errors table in report.md"
            )
        );
    }

    #[test]
    fn urls_fall_back_and_blank_is_unset() {
        assert_eq!(
            pick(Some("flag".into()), Some("test".into())).as_deref(),
            Some("flag")
        );
        assert_eq!(pick(None, Some("test".into())).as_deref(), Some("test"));
        assert_eq!(
            pick(Some("  ".into()), Some("test".into())).as_deref(),
            Some("test")
        );
        assert_eq!(pick(None, Some(String::new())), None);
        assert_eq!(pick(None, None), None);
    }

    #[test]
    fn workspace_and_source_database_url_flags_parse() {
        let cli = parse(&[
            "validate",
            "--workspace",
            "platform",
            "--source-database-url",
            "postgres://ro@localhost:5432/htui",
            "--queries",
            "crates/htui-bench/queries/workspace-fixture.json",
        ])
        .expect("validate with workspace");
        let Command::Validate(args) = cli.command else {
            panic!("not validate");
        };
        assert_eq!(args.workspace.as_deref(), Some("platform"));
        assert_eq!(
            args.source_database_url.as_deref(),
            Some("postgres://ro@localhost:5432/htui")
        );

        let cli = parse(&[
            "run",
            "--out",
            "target/bench/ws",
            "--workspace",
            "platform",
            "--source-database-url",
            "postgres://ro@localhost:5432/htui",
        ])
        .expect("run with workspace");
        let Command::Run(args) = cli.command else {
            panic!("not run");
        };
        assert_eq!(args.set.workspace.as_deref(), Some("platform"));
        assert_eq!(
            args.set.source_database_url.as_deref(),
            Some("postgres://ro@localhost:5432/htui")
        );
    }

    #[test]
    fn resolve_source_dsn_prefers_explicit_flag_then_fallback() {
        assert_eq!(
            resolve_source_dsn(
                Some("postgres://explicit".into()),
                Some("postgres://fallback".into())
            )
            .expect("explicit"),
            "postgres://explicit"
        );
        assert_eq!(
            resolve_source_dsn(Some("   ".into()), Some("postgres://fallback".into()))
                .expect("blank explicit falls back"),
            "postgres://fallback"
        );
    }

    #[test]
    fn trial_subcommands_parse() {
        let cli = parse(&["trial", "validate", "--fixture"]).expect("trial validate");
        assert!(matches!(
            cli.command,
            Command::Trial(TrialCommand::Validate(a)) if a.fixture
        ));

        let cli = parse(&[
            "trial",
            "run",
            "--fixture",
            "--out",
            "target/bench/trial1",
            "--runs",
            "3",
            "--agent",
            "stub",
        ])
        .expect("trial run");
        assert!(matches!(
            cli.command,
            Command::Trial(TrialCommand::Run(a)) if a.set.fixture && a.runs == 3
        ));

        let cli = parse(&["mcp"]).expect("mcp");
        assert!(matches!(cli.command, Command::Mcp));
    }
}
