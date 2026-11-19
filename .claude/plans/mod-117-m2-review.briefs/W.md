# MOD-117 M2 R1 area W: the htui worker side (components requests, `.htui/` files)

Read `shared.md` first. Your IDs (full text in the review file, section "Worker side"):

- **W-M1:** the store loop must not wait unbounded on the workspace folder. Bound the disk part of
  `components::serve` (`here()`'s metadata and `write_set`'s `blocking(on_disk)`) with `tokio::time::timeout` (reuse
  the loop's `LIST_TIMEOUT` or a sibling constant); on timeout answer `FilesOutcome::Failed("folder … did not
  answer")` / `probed: false`. Keep the store read/write inline. Test with a fake that never returns (paused time is
  fine when no real child process is involved).
- **W-M2:** serialise `.htui/` writes per workspace so `NewProject`'s own task (`workspace_setup.rs` ~588) and the
  loop's component writes cannot interleave read-set → rename: a process-wide lock keyed by `WorkspaceId`, held
  across the set read and the file write in both paths (or have `NewProject` route a `WorkspaceComponents` read
  through the loop instead of writing itself — pick the simpler and say which). Test the ordering.
- **W-L1:** after a write returned `Ok`, a failing re-read must not answer as if the write failed: answer
  `ComponentsChanged` with the landed id and `FilesOutcome::Failed(<err>)` (or an equivalent the UI already handles).
- **W-L2:** a mid-way disk failure says what was already written (carry the partial `written`/`removed`, or word it
  "stopped at …").
- **W-L3:** the bind probe counts only `ErrorKind::AddrInUse` as bound; another error means "could not check"
  (skip or say so), never "in use". Probe loopback-only if that still detects a port bound on `0.0.0.0`
  (check with a test that binds `0.0.0.0` and probes).
- **W-L4:** fix the `.tmp` test (components.rs ~1009) to write a marked `.tmp1234.env` and assert it survives both
  add and remove.

Files: `crates/htui/src/{components.rs,store_worker.rs,workspace_setup.rs,workspaces.rs,testkit.rs}` and their unit
tests; htui `tests/it/` files only if a worker-side test lives there.

Check: `cargo test -p htui --all-features --lib -- components:: store_worker:: workspace_setup:: workspaces::`;
`cargo nextest run -p htui --all-features -E 'binary(it) and test(/workspaces/)'`; clippy (all-features and
featureless) on htui; `cargo fmt --all --check`.
