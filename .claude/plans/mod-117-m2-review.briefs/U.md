# MOD-117 M2 R1 area U: the htui UI (components sub-tab, wizard, catalogue settings, keys)

Read `shared.md` first. Your IDs (full text in the review file, section "htui UI"): **U-L1, U-L2, U-L3, U-L4,
U-L5 (decided), U-L6, U-L7, U-L8**, and the two nits if cheap.

- **U-L5 (decided):** drop the `type` column from the components table (`ui/tabs/workspaces/components.rs`
  ~115-123, ~739-753) so `status` and `used by` show at 100 columns; read the moved
  `it__workspaces_components__*` snapshots and confirm both columns now show.
- **U-L6:** adding the `WorkspacesNew` hint and changing `workspaces.new`'s help text moves the key docs: regenerate
  `docs/htui-keys.md`'s block and the `print.rs`/`keys_file.rs` pins so the `--print-keys` diff stays empty. Keys go
  through keys.toml only: no hardcoded keys (the `no_hardcoded_keys` test).
- **U-L8:** make the three tests assert what they claim (components table header or `detail_text` instead of the
  chips; a component sorting first before the wizard so `select` is exercised; a `component_service_clash` case).
- Compose lines cut at the pane border are **not** a finding (maintainer: leave as is).

Files: `crates/htui/src/ui/tabs/workspaces/{components,wizard,mod}.rs`, `crates/htui/src/ui/kit/wizard.rs`,
`crates/htui/src/ui/tabs/settings/component_catalogue.rs`, `crates/htui/src/keys/**`, `docs/htui-keys.md`,
`crates/htui/tests/it/{workspaces_*,keys_file}.rs` and their snapshots.

Check: `cargo test -p htui --all-features --lib -- keys:: ui::kit::wizard:: ui::tabs::workspaces::
ui::tabs::settings::component_catalogue::`; `cargo nextest run -p htui --all-features -E 'binary(it)'`;
`cargo insta test -p htui --all-features` then `cargo insta pending-snapshots` (read every moved one); the
`--print-keys` diff; clippy (all-features and featureless) on htui; `cargo fmt --all --check`;
`bash scripts/gate.sh --only doc`.
