# MOD-179 M1 R1a — review fix round, `htui-agent`

Source: rust-reviewer over `fd5b007b..49328b2d -- crates/htui-agent` (2026-11-17). Plan:
`.claude/plans/mod-179-m1-tool-installer.plan.md` (read D9, D10, D5 only if needed). Confirm each finding
against the code before acting; if one is wrong, say so in `rejected_findings` with evidence and skip it.
Every fix that changes behaviour gets a test first.

## Medium

1. **An archive plan with no digest installs.** `install/tool/archive.rs:93` passes `sha256: sha256.as_deref()`
   through; `fetch::verify_digest` answers `None => Ok(false)` (unverified install), while
   `consent_lines` (`tool/plan.rs:667`) says "none published: not installed". The plan is untrusted at run
   time (D10). Fix: `archive::recheck` refuses a missing digest (and one that is not 64 lowercase hex) with
   `InstallError::PlanChanged`. Test: a deserialised archive plan with `sha256: None` is refused before any GET.
2. **The re-probe's tool name comes from the plan unchecked.** `tool/mod.rs:308` `reprobe` matches
   `job.plan.probe`; neither recheck compares it with `job.entry.probe`. Fix: `reprobe` looks up
   `job.entry.probe`, and both rechecks refuse `plan.probe != entry.probe` with `PlanChanged`. Test in
   `tool_manager.rs` (and one in `tool_archive.rs`): a plan whose `probe` names another tool is refused, nothing runs.
3. **Manager commands inherit htui's own secret env.** `tool/manager.rs:248-256` does `.env_clear().envs(&env.vars)`
   and `ProbeEnv::host` copies the whole process env (incl. `HTUI_QDRANT_API_KEY`). Every other spawn of
   third-party code removes `htui_core::secret::HTUI_OWN_ENV` (`launch.rs:1338`, `target_channel.rs:328`).
   Fix: remove those keys after `.envs(..)`. Test: a fake manager that dumps its env never sees any
   `HTUI_OWN_ENV` key set in `env.vars`.
4. **Windows cancel/timeout leaves the manager's children.** `tool/manager.rs:257-260`: only unix gets
   `ProcessGroup::leader()`. Mirror the crate's Windows pattern (`launch.rs:1356-1363`,
   `target_channel.rs:733-740`: `CreationFlags(CREATE_NO_WINDOW)` + `JobObject`) under `#[cfg(windows)]`.
   Cannot be compiled here unless the Windows target is installed; if `rustup target list --installed`
   lacks it, say so as owed on the host.
5. **A failed manifest write after a successful manager install drops the probe.** `tool/manager.rs:147`
   `manifest.store(&path).await?` returns `Err(Io)` after the probe found the tool, losing the `BoxProbe`
   the caller must record. Fix: log (`tracing::warn!`) and return `Installed`, as `archive.rs:330-359` does;
   update the `# Errors` doc. Test: a manifest path that cannot be written (its parent is a file) still
   answers `Installed` with the probe.

## Low

6. `tool::reprobe` is `pub` (`tool/mod.rs:295`); only crate code calls it. Make it `pub(crate)`.
7. `tool/plan.rs:174-199` `with_tools_bin` duplicates `box_probe/mod.rs:91-117` `append_to_path`; make the
   latter `pub(crate)` and call it from `plan.rs` (one definition).
8. `archive.rs:347-350` records the plan's version; `ToolInstallRecord.version` (`mod.rs:260`) is documented
   as the probed version. When shadowed (`shadowed_by`), a user copy at an older version makes the next plan
   offer an Update forever. Fix: record the installed (plan) version and correct the doc; in the plan's D7
   decision, a tool whose probed path is not htui's link (shadowed) and whose recorded version equals latest
   is `Current`, not Update. Test it in `tool_plan.rs`.
9. A command timeout reads "was ended by a signal" (`manager.rs:297-303`, `exit_words(None)`). Add a
   `timed_out: bool` to `InstallError::Command` (or a variant) so the message says it timed out.
10. A failed checksums download maps to `PlanError::LatestUnknown` (`tool/plan.rs:526-529`), whose text is
    wrong for it. Use `NoDigest` carrying the cause, or a variant naming the checksums URL.
11. Re-validate the version at run time: make `latest.rs`'s `plain_version` `pub(crate)`, apply it in both
    rechecks, and for uv/mise sources require `version == Some(&plan.latest)`.
12. `seed.rs:339-355` `check_source`: require the archive `cmd` file stem to be one of the probe entry's
    names (the link is named after it, `archive.rs:77-83`). Test with a seed whose cmd stem differs.
13. `tests/it/tool_archive.rs:400-425`: the digest-mismatch test must also assert no progress frame has
    `InstallPhase::Unpacking`.
14. `tests/extensibility.rs` `names_identifier`: compare lowercased text so `Gortex`/`SERENA` are caught
    (identifier bounds kept; `headroom_factor` must still pass).

Files: `crates/htui-agent/src/install/**`, `crates/htui-agent/src/box_probe/mod.rs`,
`crates/htui-agent/tests/it/tool_*.rs`, `crates/htui-agent/tests/extensibility.rs`.
Check: `cargo test -p htui-agent --all-features --test it -- tool_ install:: box_probe::` ·
`cargo test -p htui-agent --all-features --test extensibility` · clippy with and without `--all-features`
(`-D warnings`) · `RUSTDOCFLAGS="-D warnings" cargo doc -p htui-agent --all-features --no-deps` ·
`cargo check -p htui --all-features --all-targets` (the worker uses the error types).
