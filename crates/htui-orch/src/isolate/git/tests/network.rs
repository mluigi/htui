//! The `network` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-133 D8 (PRD Q2), F2 L4: the network verbs' ssh command is git's own choice (the
/// inherited `GIT_SSH_COMMAND`, else `core.sshCommand`, else `ssh`), always in batch mode with
/// a connect timeout; a `GIT_SSH` (plink takes no `-o`) is left to git, with no command set.
#[test]
fn the_ssh_command_is_batch_mode_over_gits_own_choice() {
    const OPTIONS: &str = "-o BatchMode=yes -o ConnectTimeout=20";
    let ssh = |inherited, git_ssh, configured| {
        super::super::ssh_command(super::super::SshSources {
            inherited,
            git_ssh,
            configured,
        })
    };
    assert_eq!(ssh(None, None, None), Some(format!("ssh {OPTIONS}")));
    assert_eq!(
        ssh(Some("  "), None, Some("")),
        Some(format!("ssh {OPTIONS}"))
    );
    assert_eq!(
        ssh(Some("ssh -i /k/id"), Some("plink"), Some("ssh -i /c/id")),
        Some(format!("ssh -i /k/id {OPTIONS}")),
        "GIT_SSH_COMMAND outranks everything"
    );
    assert_eq!(
        ssh(None, Some("plink"), Some("ssh -i /c/id")),
        Some(format!("ssh -i /c/id {OPTIONS}")),
        "core.sshCommand outranks GIT_SSH, as in git's own `connect.c`"
    );
    assert_eq!(
        ssh(None, Some("C:\\plink.exe"), None),
        None,
        "GIT_SSH alone is left to git"
    );
    assert_eq!(
        ssh(Some("ssh -o BatchMode=no"), None, None),
        Some(format!("ssh -o BatchMode=no {OPTIONS}")),
        "ssh takes an option's first value, so the inherited one wins"
    );
}

/// MOD-133 F2 M1: `ls-remote` runs under its own 30 s bound, the push under the verb budget,
/// and both verbs carry the low-speed abort.
#[test]
fn the_network_verbs_are_bounded() {
    let cli = Cli {
        binary: PathBuf::from("git"),
        version: MIN_GIT,
        budget: super::super::VERB_TIMEOUT,
        quarantine: None,
    };
    assert_eq!(super::super::LS_REMOTE_TIMEOUT, Duration::from_secs(30));
    assert_eq!(cli.ls_remote_budget(), Duration::from_secs(30));
    assert_eq!(super::super::VERB_TIMEOUT, Duration::from_secs(120));
    let short = cli.with_budget(Duration::from_millis(200));
    assert_eq!(
        short.ls_remote_budget(),
        Duration::from_millis(200),
        "a shorter verb budget still wins"
    );
    assert_eq!(
        super::super::network_env(Some("ssh -o BatchMode=yes")),
        [
            ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
            ("GIT_HTTP_LOW_SPEED_TIME", "30"),
            ("GIT_ASKPASS", ""),
            ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
        ]
    );
    assert_eq!(
        super::super::network_env(None),
        [
            ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
            ("GIT_HTTP_LOW_SPEED_TIME", "30"),
            ("GIT_ASKPASS", ""),
        ]
    );
}

/// MOD-133 F2 L1: a failure to reach the remote is a transport failure (retried), an auth
/// failure or a remote's own answer is not (refused).
#[test]
fn a_transport_failure_is_told_from_a_refusal() {
    let transport = [
        "fatal: unable to access 'https://forge.example/o/r.git/': Could not resolve host: forge.example\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': Failed to connect to forge.example port 443: Connection refused\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': Connection timed out after 30001 milliseconds\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': Operation timed out after 30000 milliseconds with 0 bytes received\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': The requested URL returned error: 503\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': The requested URL returned error: 502 Bad Gateway\n",
        "ssh: connect to host forge.example port 22: Connection refused\r\n\
             fatal: Could not read from remote repository.\n\n\
             Please make sure you have the correct access rights\nand the repository exists.\n",
        "ssh: Could not resolve hostname forge.example: Name or service not known\r\n\
             fatal: Could not read from remote repository.\n",
        "kex_exchange_identification: Connection closed by remote host\r\n\
             fatal: Could not read from remote repository.\n",
    ];
    for stderr in transport {
        assert!(
            super::super::transport_failure(stderr),
            "transport: {stderr}"
        );
    }
    let refusals = [
        "git@forge.example: Permission denied (publickey).\r\n\
             fatal: Could not read from remote repository.\n",
        "remote: HTTP Basic: Access denied\n\
             fatal: Authentication failed for 'https://forge.example/o/r.git/'\n",
        "fatal: could not read Username for 'https://forge.example': terminal prompts disabled\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': The requested URL returned error: 403\n",
        "fatal: unable to access 'https://forge.example/o/r.git/': The requested URL returned error: 401\n",
        "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures\r\n\
             Disconnected from 192.0.2.1 port 22\r\n\
             fatal: Could not read from remote repository.\n",
        "Host key verification failed.\r\nfatal: Could not read from remote repository.\n",
        "git@forge.example: No supported authentication methods available (server sent: publickey)\r\n\
             fatal: Could not read from remote repository.\n",
        "remote: Repository not found.\nfatal: Could not read from remote repository.\n",
        "ERROR: Repository not found.\nfatal: Could not read from remote repository.\n",
        "fatal: '../nonexist.git' does not appear to be a git repository\n\
             fatal: Could not read from remote repository.\n",
        "error: failed to push some refs to 'https://forge.example/o/r.git'\n",
        "",
    ];
    for stderr in refusals {
        assert!(
            !super::super::transport_failure(stderr),
            "refusal: {stderr}"
        );
    }
}

/// MOD-133 F2 L2: a server's decline is the reason kept: the porcelain `[remote rejected]`
/// line's, else the first `remote: error:` line, else the `fatal:`/`error:` choice.
#[test]
fn a_remote_rejection_keeps_the_servers_reason() {
    let declined = Exited {
        code: Some(1),
        stdout: "To https://forge.example/o/r.git\n\
                     !\tabc:refs/heads/main\t[remote rejected] (protected branch hook declined)\n\
                     Done\n"
            .to_owned(),
        stderr: "remote: error: GH006: Protected branch update failed for refs/heads/main.\n\
                     error: failed to push some refs to 'https://forge.example/o/r.git'\n"
            .to_owned(),
    };
    assert!(!super::super::rejected_as_moved(&declined));
    assert_eq!(
        super::super::network_failure(&declined),
        "[remote rejected] (protected branch hook declined)"
    );
    let hook = Exited {
        code: Some(1),
        stdout: String::new(),
        stderr: "remote: some banner\n\
                     remote: error: pre-receive hook says no\n\
                     error: failed to push some refs to 'https://forge.example/o/r.git'\n"
            .to_owned(),
    };
    assert_eq!(
        super::super::network_failure(&hook),
        "remote: error: pre-receive hook says no"
    );
}

/// MOD-133 D8: the push is a fast-forward refspec, never `--force` and never `+`.
#[test]
fn the_push_argv_never_forces() {
    let args = super::super::push_args("-oops", "abc", "main");
    assert_eq!(
        args,
        ["push", "--porcelain", "--", "-oops", "abc:refs/heads/main"]
    );
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("--force") || arg == "-f" || arg.starts_with('+')),
        "{args:?}"
    );
}

/// MOD-133 D8: a moved remote (both of git 2.43's wordings) is told from any other failure,
/// whose first `fatal:` line is the one kept.
#[test]
fn a_push_exit_is_classified() {
    let fetch_first = Exited {
        code: Some(1),
        stdout: "To ../remote.git\n!\tHEAD:refs/heads/main\t[rejected] (fetch first)\nDone\n"
            .to_owned(),
        stderr: "error: failed to push some refs to '../remote.git'\nhint: …\n".to_owned(),
    };
    assert!(super::super::rejected_as_moved(&fetch_first));
    let non_ff = Exited {
        code: Some(1),
        stdout: String::new(),
        stderr: " ! [rejected]        main -> main (non-fast-forward)\n".to_owned(),
    };
    assert!(super::super::rejected_as_moved(&non_ff));
    let missing = Exited {
        code: Some(128),
        stdout: String::new(),
        stderr: "fatal: '../nonexist.git' does not appear to be a git repository\n\
                     fatal: Could not read from remote repository.\n\n\
                     Please make sure you have the correct access rights\n\
                     and the repository exists.\n"
            .to_owned(),
    };
    assert!(!super::super::rejected_as_moved(&missing));
    assert_eq!(
        super::super::network_failure(&missing),
        "fatal: '../nonexist.git' does not appear to be a git repository"
    );
    let silent = Exited {
        code: Some(2),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        super::super::network_failure(&silent),
        "exit status 2 with no stderr"
    );
}

/// MOD-133 D8: `ls-remote`'s hash for exactly the asked reference.
#[test]
fn ls_remote_output_is_read_for_the_one_reference() {
    let out = "1111111111111111111111111111111111111111\trefs/heads/main-old\n\
                   2222222222222222222222222222222222222222\trefs/heads/main\n";
    assert_eq!(
        super::super::parse_ls_remote(out, "refs/heads/main").as_deref(),
        Some("2222222222222222222222222222222222222222")
    );
    assert_eq!(super::super::parse_ls_remote(out, "refs/heads/dev"), None);
    assert_eq!(super::super::parse_ls_remote("", "refs/heads/main"), None);
}

/// The argv as text, for comparing against string literals.
fn texts(args: &[std::ffi::OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// MOD-116 M3 D8: a clone forbids the `ext::` transport (it runs a command) and puts the URL
/// and the destination after `--`, so a URL spelled like an option stays a URL.
#[test]
fn the_clone_argv_forbids_ext_and_ends_with_the_url_and_dest() {
    let dest = PathBuf::from("/w/projects/api");
    assert_eq!(
        texts(&super::super::clone_args("https://h/x.git", &dest)),
        [
            "-c",
            "protocol.ext.allow=never",
            "clone",
            "--quiet",
            "--",
            "https://h/x.git",
            "/w/projects/api",
        ]
    );
    let args = texts(&super::super::clone_args("--upload-pack=x", &dest));
    let dashes = args.iter().position(|arg| arg == "--").expect("a `--`");
    let url = args
        .iter()
        .position(|arg| arg == "--upload-pack=x")
        .expect("the URL is passed");
    assert!(
        url > dashes,
        "the option-like URL comes after `--`: {args:?}"
    );
}

/// MOD-116 M3 D8: a clone gets ten minutes, not the two of every other verb; a test that
/// shortened this `git`'s budget keeps its shorter one.
#[test]
fn the_clone_budget_is_ten_minutes_unless_a_test_shortened_it() {
    let cli = Cli {
        binary: PathBuf::from("git"),
        version: MIN_GIT,
        budget: super::super::VERB_TIMEOUT,
        quarantine: None,
    };
    assert_eq!(super::super::CLONE_TIMEOUT, Duration::from_secs(600));
    assert_eq!(cli.clone_budget(), Duration::from_secs(600));
    let short = cli.with_budget(Duration::from_millis(200));
    assert_eq!(short.clone_budget(), Duration::from_millis(200));
}

/// MOD-116 M3 D8 (fact-check): a new repository's first commit runs no hook of any kind
/// (`--no-verify` alone still runs `prepare-commit-msg` and `post-commit`) and never asks to
/// sign, whatever the person's global configuration says.
#[test]
fn the_init_and_commit_argv_never_sign_and_never_run_hooks() {
    assert_eq!(
        texts(&super::super::init_args("main")),
        ["init", "--quiet", "--initial-branch=main"]
    );
    let commit = texts(&super::super::commit_args());
    let pairs: Vec<(&str, &str)> = commit
        .windows(2)
        .map(|pair| (pair[0].as_str(), pair[1].as_str()))
        .collect();
    assert!(
        pairs.contains(&("-c", "core.hooksPath=/dev/null")),
        "{commit:?}"
    );
    assert!(
        pairs.contains(&("-c", "commit.gpgsign=false")),
        "{commit:?}"
    );
    let verb = commit
        .iter()
        .position(|arg| arg == "commit")
        .expect("the verb is `commit`");
    assert!(
        commit[..verb].iter().filter(|arg| *arg == "-c").count() == 2,
        "both overrides come before the verb: {commit:?}"
    );
    for flag in ["--allow-empty", "--no-verify", "--quiet"] {
        assert!(
            commit[verb..].iter().any(|arg| arg == flag),
            "{flag} in {commit:?}"
        );
    }
    assert_eq!(&commit[commit.len() - 2..], ["-m", "Initial commit"]);
}
