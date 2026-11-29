//! MOD-47 M1: `htui-server` never links terminal crates (`ratatui` or `crossterm`).

use std::process::Command;

#[test]
fn the_library_links_no_terminal_crate() {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "htui-server",
            "-e",
            "normal",
            "--prefix",
            "none",
            "--all-features",
            "--offline",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let terminal: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("ratatui") || line.starts_with("crossterm"))
        .collect();
    assert!(
        terminal.is_empty(),
        "htui-server links a terminal crate: {terminal:?}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("axum")),
        "cargo tree named axum, so it really ran:\n{stdout}"
    );
}
