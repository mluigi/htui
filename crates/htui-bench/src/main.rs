//! `htui-bench`: the MOD-162 retrieval benchmark's command line (`docs/htui-bench.md`).

use std::path::PathBuf;

use anyhow::{Context as _, bail};
use clap::Parser as _;
use htui_bench::run::{self, CorpusSource, RunConfig};
use htui_bench::{Backend, corpus, queries, report, workspace_corpus};
use htui_core::qdrant::QdrantUrl;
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
}
