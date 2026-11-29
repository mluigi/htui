//! The `htui` binary: parse, run, map the outcome to an exit code.

use clap::Parser;
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;
use std::time::Duration;

/// Parses the command line and runs the shell, or `htui worker`.
///
/// Exit codes: 0 on success; 2 for `htui worker`'s startup refusals, `htui provision`'s
/// refusals (MOD-45 D292), `htui mcp` without its environment, a key file htui refuses (MOD-67),
/// a state verb's refusal (MOD-92), an `htui claude emit` refusal (MOD-93), an
/// `htui child-probe` input it refuses (MOD-44) and clap's usage errors; 3 for an `htui mcp` the host refused
/// (MOD-11 D6) and for a state verb whose store or index did not answer (MOD-92); for
/// `htui target-session` (MOD-131), the agent's own code, 128 + the signal that ended it, or 125,
/// 126 or 127 for the helper's own failures, with nothing printed by `main`; 1 for every other
/// failure (MOD-41 plan D14). The error is printed after [`run`](htui::run) has restored the
/// terminal, so a failure is readable instead of being drawn over the last frame.
///
/// MOD-41 review R-4: the runtime is built by hand, not by `#[tokio::main]`, so its teardown is
/// bounded by [`htui::SHUTDOWN`], whether the body returns or panics: a blocking task that never
/// ends cannot hold the exit.
fn main() -> ExitCode {
    let args = htui::cli::Args::parse();
    let grace = teardown_grace(&args);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the tokio runtime builds");
    run_bounded(runtime, grace, body(args))
}

/// How long the runtime's teardown may wait for blocking tasks once `body` has returned.
///
/// [`htui::SHUTDOWN`], except for `htui mcp` (MOD-11 D6), which gets none: its stdin is read by a
/// blocking read on fd 0 that nothing can cancel, so when the host ends the session first the
/// teardown would wait out the whole grace with the agent's stdout still open. Nothing of the
/// relay is left to finish by then: it returns only after flushing stdout. `htui target-session`
/// (MOD-131 P26) gets none either: it returns once its agent ended and its cleanup is done, and
/// its exit is the session's.
fn teardown_grace(args: &htui::cli::Args) -> Duration {
    if matches!(
        args.command,
        Some(htui::cli::Command::Mcp | htui::cli::Command::TargetSession { .. })
    ) {
        Duration::ZERO
    } else {
        htui::SHUTDOWN
    }
}

/// Runs `future` to its end on `runtime`, then tears the runtime down within `grace`.
///
/// MOD-41 review RF-4: a panic out of `future` is caught, the runtime is torn down within
/// `grace`, and the panic resumes: unwinding past a live runtime would drop it, and its drop
/// waits for every blocking task with no bound.
fn run_bounded<T>(
    runtime: tokio::runtime::Runtime,
    grace: Duration,
    future: impl Future<Output = T>,
) -> T {
    let out = std::panic::catch_unwind(AssertUnwindSafe(|| runtime.block_on(future)));
    runtime.shutdown_timeout(grace);
    match out {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Sentry options for `args`, or `None` when the command must never touch Sentry or the network:
/// `htui child-probe` runs inside a target container, `htui target-install` installs an agent on
/// a target, `htui mcp` is a child stdio relay and `htui target-session` runs an agent session on
/// an ssh target.
fn sentry_options(args: &htui::cli::Args) -> Option<sentry::ClientOptions> {
    if matches!(
        args.command,
        Some(
            htui::cli::Command::ChildProbe
                | htui::cli::Command::TargetInstall
                | htui::cli::Command::Mcp
                | htui::cli::Command::TargetSession { .. }
        )
    ) {
        return None;
    }
    let mut options = sentry::ClientOptions::default();
    options.dsn = "https://47539c499d6747008e7561dbbe1129cd@glitchtip.sette.mluigi.it/1"
        .parse()
        .ok();
    options.release = sentry::release_name!();
    options.attach_stacktrace = true;
    options.in_app_include = vec![
        "htui",
        "htui_core",
        "htui_store",
        "htui_agent",
        "htui_orch",
        "htui_worker",
        "htui_mcp",
        "htui_server",
    ];
    Some(options)
}

/// `main` inside the runtime. The Sentry guard lives here, so it flushes before the runtime's
/// teardown begins.
async fn body(args: htui::cli::Args) -> ExitCode {
    let _sentry = sentry_options(&args).map(sentry::init);

    match htui::run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(exit) = error.downcast_ref::<htui::target_session_cmd::TargetSessionExit>()
            {
                // MOD-131 P26: the agent's own stderr, or the helper's `htui-exec:` line, already
                // said why; the code is the session's.
                return ExitCode::from(exit.code());
            }
            // MOD-41 plan D14: `htui worker` exits 2 on a startup refusal, 1 on a failure, and
            // `htui provision` (MOD-45 D292) likewise; every other error is 1 as before. Never
            // `process::exit`: the `_sentry` guard must flush.
            let code = exit_code(&error);
            if reports_to_sentry(&error, code) {
                sentry_anyhow::capture_anyhow(&error);
            }
            eprintln!("htui: {error:#}");
            ExitCode::from(code)
        }
    }
}

/// The exit code `error` ends `body` with: a [`WorkerExit`](htui::worker_cmd::WorkerExit)'s, a
/// [`ProvisionExit`](htui::provision::ProvisionExit)'s or an [`McpExit`](htui::mcp_cmd::McpExit)'s
/// own code (MOD-11 B-13: 2, 3 or 1), a [`KeysError`](htui::keys::KeysError)'s (MOD-67 M2 D9:
/// 2), a [`StateExit`](htui::state_cmd::StateExit)'s (MOD-92: 3, 2 or 1), an
/// [`EmitExit`](htui::claude_emit::EmitExit)'s (MOD-93: 2 or 1), a
/// [`ChildProbeExit`](htui::child_probe_cmd::ChildProbeExit)'s (MOD-44: 2 or 1), a
/// [`TargetInstallExit`](htui::target_install_cmd::TargetInstallExit)'s (MOD-131 M4: 2 or 1), a
/// [`TargetSessionExit`](htui::target_session_cmd::TargetSessionExit)'s (MOD-131: the session's),
/// else 1.
fn exit_code(error: &anyhow::Error) -> u8 {
    error
        .downcast_ref::<htui::worker_cmd::WorkerExit>()
        .map(htui::worker_cmd::WorkerExit::code)
        .or_else(|| {
            error
                .downcast_ref::<htui::server_cmd::ServerExit>()
                .map(htui::server_cmd::ServerExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::provision::ProvisionExit>()
                .map(htui::provision::ProvisionExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::mcp_cmd::McpExit>()
                .map(htui::mcp_cmd::McpExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::keys::KeysError>()
                .map(htui::keys::KeysError::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::state_cmd::StateExit>()
                .map(htui::state_cmd::StateExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::claude_emit::EmitExit>()
                .map(htui::claude_emit::EmitExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::child_probe_cmd::ChildProbeExit>()
                .map(htui::child_probe_cmd::ChildProbeExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::target_install_cmd::TargetInstallExit>()
                .map(htui::target_install_cmd::TargetInstallExit::code)
        })
        .or_else(|| {
            error
                .downcast_ref::<htui::target_session_cmd::TargetSessionExit>()
                .map(htui::target_session_cmd::TargetSessionExit::code)
        })
        .unwrap_or(1)
}

/// Whether `body` sends `error`, ending in exit `code`, to Sentry.
///
/// MOD-41 E-1: a startup refusal (2) is a configuration state the user reads on stderr and in the
/// log, not a crash report. MOD-45 review finding 1: no `htui provision` end is either, whatever
/// its code: its sentences carry `user@host`, remote paths and the host's journal and log lines,
/// and each describes that host's state. MOD-11 B-13: no `htui mcp` end is either; an agent's
/// relay ending is the session's state, not a crash. MOD-67 M2 D9: no key-file refusal either,
/// whatever its code: the report carries the user's home path. MOD-92: a state verb whose store
/// or index did not answer (3) or that refused (2) is a state, not a crash, by its type; its failure
/// (1) is still reported. MOD-93: no `htui claude emit` end, whatever its code: its sentences carry
/// home paths. MOD-44 P13: no `htui child-probe` end either, whatever its code: it runs inside a
/// container for the box that asked, which reports the failure as that target's probe state.
/// MOD-131 P26: no `htui target-session` end either: its code is an agent session's. MOD-131 M4
/// P55: no `htui target-install` end either, as `child-probe`'s: it runs on a target for the box
/// that asked, which reports the failure as that install's outcome.
fn reports_to_sentry(error: &anyhow::Error, code: u8) -> bool {
    code != 2
        && error
            .downcast_ref::<htui::provision::ProvisionExit>()
            .is_none()
        && error.downcast_ref::<htui::mcp_cmd::McpExit>().is_none()
        && error.downcast_ref::<htui::keys::KeysError>().is_none()
        && !matches!(
            error.downcast_ref::<htui::state_cmd::StateExit>(),
            Some(htui::state_cmd::StateExit::Offline(_) | htui::state_cmd::StateExit::Refused(_))
        )
        && error
            .downcast_ref::<htui::claude_emit::EmitExit>()
            .is_none()
        && error
            .downcast_ref::<htui::child_probe_cmd::ChildProbeExit>()
            .is_none()
        && error
            .downcast_ref::<htui::target_install_cmd::TargetInstallExit>()
            .is_none()
        && error
            .downcast_ref::<htui::target_session_cmd::TargetSessionExit>()
            .is_none()
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::{reports_to_sentry, run_bounded, teardown_grace};
    use htui::child_probe_cmd::ChildProbeExit;
    use htui::claude_emit::EmitExit;
    use htui::keys::{KeyFileError, KeysError};
    use htui::mcp_cmd::McpExit;
    use htui::provision::ProvisionExit;
    use htui::server_cmd::ServerExit;
    use htui::state_cmd::StateExit;
    use htui::target_install_cmd::TargetInstallExit;
    use htui::target_session_cmd::TargetSessionExit;
    use htui::worker_cmd::WorkerExit;

    /// MOD-45 review finding 1: no `htui provision` end reaches Sentry, whatever its code; a
    /// worker refusal does not either, and every other failure still does.
    #[test]
    fn only_crashes_are_reported_to_sentry() {
        let failed = anyhow::Error::from(ProvisionExit::Failed("provisioning h failed".into()));
        assert!(!reports_to_sentry(&failed, 1), "a provision failure");
        let refused = anyhow::Error::from(ProvisionExit::Refused("not provisioning h".into()));
        assert!(!reports_to_sentry(&refused, 2), "a provision refusal");
        let wrapped = failed.context("while provisioning");
        assert!(
            !reports_to_sentry(&wrapped, 1),
            "a wrapped provision failure"
        );

        let refused = anyhow::Error::from(WorkerExit::Refused("no DSN".into()));
        assert!(!reports_to_sentry(&refused, 2), "a worker refusal");
        let failed = anyhow::Error::from(WorkerExit::Failed("lost".into()));
        assert!(reports_to_sentry(&failed, 1), "a worker failure");
        assert!(
            reports_to_sentry(&anyhow::anyhow!("boom"), 1),
            "any other error"
        );

        // MOD-11 B-13: an agent's relay ending is never a crash report, whatever its code.
        let missing = anyhow::Error::from(McpExit::MissingEnv("HTUI_MCP_ADDR is not set".into()));
        assert!(!reports_to_sentry(&missing, 2), "a relay missing its env");
        let refused = anyhow::Error::from(McpExit::Refused("unknown session".into()));
        assert!(!reports_to_sentry(&refused, 3), "a refused relay");
        let failed = anyhow::Error::from(McpExit::Failed("cannot reach the host".into()));
        assert!(!reports_to_sentry(&failed, 1), "a failed relay");
    }

    /// MOD-67 M2 D9: a key file htui refuses exits 2 and never reaches Sentry, by its type and
    /// not only by its code (the report carries the user's home path), wrapped or not.
    #[test]
    fn a_key_file_refusal_exits_2_and_never_reaches_sentry() {
        let refusals = || {
            [
                KeysError::Invalid {
                    path: "/home/u/.config/htui/keys.toml".into(),
                    errors: vec![KeyFileError {
                        line: 3,
                        message: "[global] quit = \"ctrl-c\": ctrl-c always quits".to_owned(),
                    }],
                },
                KeysError::Unreadable {
                    path: "/home/u/k.toml".into(),
                    source: std::io::ErrorKind::NotFound.into(),
                },
            ]
        };
        for refusal in refusals() {
            let error = anyhow::Error::from(refusal);
            assert_eq!(super::exit_code(&error), 2, "{error}");
            assert!(!reports_to_sentry(&error, 2), "{error}");
            assert!(!reports_to_sentry(&error, 1), "refused by type: {error}");
            let wrapped = error.context("while starting");
            assert_eq!(super::exit_code(&wrapped), 2, "{wrapped:#}");
            assert!(!reports_to_sentry(&wrapped, 1), "{wrapped:#}");
        }
    }

    /// MOD-11 D6, B-13: `htui mcp` exits 2 without its environment, 3 when the host refuses it, 1
    /// on any other failure; `body` reads the code off the error the same way.
    #[test]
    fn mcp_exit_codes_are_2_3_1() {
        assert_eq!(McpExit::MissingEnv(String::new()).code(), 2);
        assert_eq!(McpExit::Refused(String::new()).code(), 3);
        assert_eq!(McpExit::Failed(String::new()).code(), 1);
        for exit in [
            McpExit::MissingEnv("m".into()),
            McpExit::Refused("r".into()),
            McpExit::Failed("f".into()),
        ] {
            let expected = exit.code();
            let error = anyhow::Error::from(exit);
            assert_eq!(super::exit_code(&error), expected, "{error}");
        }
        assert_eq!(super::exit_code(&anyhow::anyhow!("boom")), 1);
    }

    /// MOD-11 D6: `htui mcp` tears its runtime down at once (its stdin read cannot be
    /// cancelled), and so does `htui target-session` (MOD-131 P26); every other command keeps
    /// the bounded grace.
    #[test]
    fn only_mcp_and_target_session_skip_the_teardown_grace() {
        use clap::Parser;
        let grace = |argv: &[&str]| {
            teardown_grace(&htui::cli::Args::try_parse_from(argv).expect("the arguments parse"))
        };
        assert_eq!(grace(&["htui", "mcp"]), Duration::ZERO);
        assert_eq!(
            grace(&["htui", "target-session", "--", "true"]),
            Duration::ZERO
        );
        assert_eq!(grace(&["htui"]), htui::SHUTDOWN);
        assert_eq!(grace(&["htui", "--clear-dsn"]), htui::SHUTDOWN);
        assert_eq!(grace(&["htui", "status"]), htui::SHUTDOWN);
    }

    #[test]
    fn child_probe_target_install_mcp_and_target_session_skip_sentry() {
        use clap::Parser;
        let has_sentry = |argv: &[&str]| {
            super::sentry_options(
                &htui::cli::Args::try_parse_from(argv).expect("the arguments parse"),
            )
            .is_some()
        };
        assert!(!has_sentry(&["htui", "child-probe"]));
        assert!(!has_sentry(&["htui", "target-install"]));
        assert!(!has_sentry(&["htui", "mcp"]));
        assert!(!has_sentry(&[
            "htui",
            "target-session",
            "--",
            "sh",
            "-c",
            "true"
        ]));
        assert!(has_sentry(&["htui"]));
        assert!(has_sentry(&["htui", "worker"]));
        assert!(has_sentry(&["htui", "status"]));
    }

    /// MOD-92 D3: a state verb exits 3 offline, 2 refused, 1 failed, wrapped or not; only the
    /// failure reaches Sentry.
    #[test]
    fn state_exits_are_3_2_1_and_only_failures_reach_sentry() {
        assert_eq!(StateExit::Offline(String::new()).code(), 3);
        assert_eq!(StateExit::Refused(String::new()).code(), 2);
        assert_eq!(StateExit::Failed(String::new()).code(), 1);
        for (exit, reported) in [
            (StateExit::Offline("cannot reach Postgres".into()), false),
            (StateExit::Refused("no DSN".into()), false),
            (StateExit::Failed("reading the store failed".into()), true),
        ] {
            let expected = exit.code();
            let error = anyhow::Error::from(exit);
            assert_eq!(super::exit_code(&error), expected, "{error}");
            assert_eq!(reports_to_sentry(&error, expected), reported, "{error}");
            let wrapped = error.context("while answering");
            assert_eq!(super::exit_code(&wrapped), expected, "{wrapped:#}");
            assert_eq!(
                reports_to_sentry(&wrapped, expected),
                reported,
                "{wrapped:#}"
            );
        }
    }

    /// MOD-93 D8: `htui claude emit` exits 2 refused, 1 failed, wrapped or not, and neither
    /// reaches Sentry, by its type and not only by its code (its sentences carry home paths).
    #[test]
    fn emit_exits_are_2_1_and_never_reach_sentry() {
        assert_eq!(EmitExit::Refused(String::new()).code(), 2);
        assert_eq!(EmitExit::Failed(String::new()).code(), 1);
        for exit in [
            EmitExit::Refused("/home/u/x already holds the htui plugin".into()),
            EmitExit::Failed("cannot create /home/u/x.emit-1".into()),
        ] {
            let expected = exit.code();
            let error = anyhow::Error::from(exit);
            assert_eq!(super::exit_code(&error), expected, "{error}");
            assert!(!reports_to_sentry(&error, expected), "{error}");
            assert!(!reports_to_sentry(&error, 1), "by type: {error}");
            let wrapped = error.context("while emitting");
            assert_eq!(super::exit_code(&wrapped), expected, "{wrapped:#}");
            assert!(!reports_to_sentry(&wrapped, expected), "{wrapped:#}");
        }
    }

    /// MOD-44 P13: `htui child-probe` exits 2 refused, 1 failed, wrapped or not, and neither
    /// reaches Sentry, by its type and not only by its code.
    #[test]
    fn child_probe_exits_are_2_1_and_never_reach_sentry() {
        assert_eq!(ChildProbeExit::Refused(String::new()).code(), 2);
        assert_eq!(ChildProbeExit::Failed(String::new()).code(), 1);
        for exit in [
            ChildProbeExit::Refused("the child probe input is not readable".into()),
            ChildProbeExit::Failed("cannot write stdout".into()),
        ] {
            let expected = exit.code();
            let error = anyhow::Error::from(exit);
            assert_eq!(super::exit_code(&error), expected, "{error}");
            assert!(!reports_to_sentry(&error, expected), "{error}");
            assert!(!reports_to_sentry(&error, 1), "by type: {error}");
            let wrapped = error.context("while probing");
            assert_eq!(super::exit_code(&wrapped), expected, "{wrapped:#}");
            assert!(!reports_to_sentry(&wrapped, expected), "{wrapped:#}");
        }
    }

    /// MOD-131 M4 P55: `htui target-install` exits 2 refused, 1 failed, wrapped or not, and
    /// neither reaches Sentry, by its type and not only by its code.
    #[test]
    fn target_install_exits_are_2_1_and_never_reach_sentry() {
        assert_eq!(TargetInstallExit::Refused(String::new()).code(), 2);
        assert_eq!(TargetInstallExit::Failed(String::new()).code(), 1);
        for exit in [
            TargetInstallExit::Refused("the target install input is not readable".into()),
            TargetInstallExit::Failed("cannot write stdout".into()),
        ] {
            let expected = exit.code();
            let error = anyhow::Error::from(exit);
            assert_eq!(super::exit_code(&error), expected, "{error}");
            assert!(!reports_to_sentry(&error, expected), "{error}");
            assert!(!reports_to_sentry(&error, 1), "by type: {error}");
            let wrapped = error.context("while installing");
            assert_eq!(super::exit_code(&wrapped), expected, "{wrapped:#}");
            assert!(!reports_to_sentry(&wrapped, expected), "{wrapped:#}");
        }
    }

    /// MOD-131 P26: `htui target-session -- <argv…>` takes every word after `--`, hyphens
    /// included; it exits with the session's code, wrapped or not, and never reaches Sentry.
    #[test]
    fn target_session_takes_its_argv_and_exits_with_the_sessions_code() {
        use clap::Parser;
        let args = htui::cli::Args::try_parse_from([
            "htui",
            "target-session",
            "--",
            "agent",
            "--flag",
            "-x",
            "--",
            "y",
        ])
        .expect("the arguments parse");
        assert_eq!(
            args.command,
            Some(htui::cli::Command::TargetSession {
                argv: ["agent", "--flag", "-x", "--", "y"]
                    .map(str::to_owned)
                    .to_vec(),
            })
        );
        assert!(
            htui::cli::Args::try_parse_from(["htui", "target-session"]).is_err(),
            "the argv is required"
        );
        for code in [3, 125, 127, 143] {
            let error = anyhow::Error::from(TargetSessionExit(code));
            assert_eq!(super::exit_code(&error), code, "{error}");
            assert!(!reports_to_sentry(&error, code), "{error}");
            let wrapped = error.context("while running the session");
            assert_eq!(super::exit_code(&wrapped), code, "{wrapped:#}");
            assert!(!reports_to_sentry(&wrapped, code), "{wrapped:#}");
        }
    }

    /// MOD-47 M1: `htui server` and `htui worker enroll` exit 2 on refusal (skip Sentry) and
    /// 1 on failure (report to Sentry), whether or not wrapped in anyhow context.
    #[test]
    fn server_exits_are_2_1_and_refusals_skip_sentry() {
        let refused = anyhow::Error::from(ServerExit::Refused("non-loopback bind".into()));
        assert_eq!(super::exit_code(&refused), 2);
        assert!(!reports_to_sentry(&refused, 2));
        let refused_wrapped = refused.context("starting htui server");
        assert_eq!(super::exit_code(&refused_wrapped), 2);
        assert!(!reports_to_sentry(&refused_wrapped, 2));

        let failed = anyhow::Error::from(ServerExit::Failed("listener died".into()));
        assert_eq!(super::exit_code(&failed), 1);
        assert!(reports_to_sentry(&failed, 1));
    }

    /// MOD-41 review RF-4: a body that panics while a blocking task never ends still leaves
    /// within the grace, so the panic reaches its exit (101) and a unit's `Restart=on-failure`.
    #[test]
    fn a_panicking_body_still_bounds_the_teardown() {
        let (release, blocked) = mpsc::channel::<()>();
        let (done, finished) = mpsc::channel();
        let runner = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("the tokio runtime builds");
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                run_bounded(runtime, Duration::from_millis(100), async move {
                    let (started, running) = tokio::sync::oneshot::channel();
                    tokio::task::spawn_blocking(move || {
                        let _ = started.send(());
                        // Held until the case releases it: a blocking task that does not end.
                        let _ = blocked.recv();
                    });
                    running.await.expect("the blocking task starts");
                    panic!("the scripted body panics");
                })
            }));
            let _ = done.send(outcome.is_err());
        });

        let panicked = finished.recv_timeout(Duration::from_secs(10));
        drop(release);
        runner.join().expect("the runner thread ends");
        assert_eq!(
            panicked,
            Ok(true),
            "the panic leaves within the grace instead of waiting on the blocking task"
        );
    }
}
