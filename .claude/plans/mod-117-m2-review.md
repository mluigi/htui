# MOD-117 M2 review (rust-reviewer, 2026-11-20) — closed, R1 landed

Range reviewed: `dadd09ba..da96ff96` (M2 T1–T6, ~14,700 lines), four read-only area instances: htui-core (T1, T2),
htui-store (T3), the htui worker side (T4), the htui UI (T5, T6). Every area: **approve**, no highs. Gate at
`da96ff96` green with Postgres and Qdrant (10,789/10,789).

## Closure & Dispositions (2026-11-23)

All three R1 fix areas (`KS`, `W`, `U`) completed implementation and read-only verification (`verify:KS:r1`, `verify:W:r1`,
`verify:U:r1`: **approve**, 0 findings) on `hr/MOD-117` (`390f0814`..`518e32e2`), followed by full `scripts/gate.sh`
at `518e32e2` (**PASSED**, all 11 steps incl. Postgres & Qdrant live, `10,815/10,815` nextest passed, 47 skipped, 0
flakes; slow sweep `1/1`; doctests `1+3+1`; 54 contiguous migrations; `workflow-docs` 0 errors/warnings; plugin
`168/168`), empty `cargo insta pending-snapshots`, and empty `--default-keys --print-keys` diff vs `docs/htui-keys.md`.

- **Maintainer decisions applied:**
  - **K-M1:** `390f0814` (`compose_word(slug)` for `{project}` and `{workspace}` in templates; M2 plan D9 & M3 plan updated).
  - **U-L5:** `232fd8bc` (dropped `type` column from components table so `status` and `used by` fit at 100 columns; moved
    `it__workspaces_components__components_workspace_100.snap` read and accepted).
  - **Compose line clipping:** left untouched (file on disk), per maintainer decision.
- **htui-core / htui-store (Area KS):** `K-M1` (`390f0814`), `K-L1` (`b776a0f5`), `K-L2` (`d973033c`),
  `set_component_use` `updated_at` conformance gap (`97eae098`), `S-L1` (`bdd19c4d`: `FOR SHARE` kind lock), `S-L2`
  (`ecbb5311`: SQLSTATE `23503` -> `NotFound` on component FKs), `S-L3` (`11f7d8ef`: `REPEATABLE READ READ ONLY`
  transaction in `workspace_components_on`).
- **Worker side (Area W):** `W-L4` (`653e7c1d`: marked `.tmp1234.env` pin), `W-L3` (`1becc5b3`: `AddrInUse`-only
  loopback `socket2` bind probe), `W-L2` (`332a6c8e`: carry partial `written`/`removed` on mid-way disk error),
  `W-L1` (`56948cff`: return `ComponentsChanged` with `FilesOutcome::Failed` when post-write re-read fails), `W-M1`
  (`e3ad61c4`: bound `here()` metadata check and `.htui/` `write_disk` with `DISK_TIMEOUT` via `write_set_within`),
  `W-M2` (`5722c783`: serialize `.htui/` reads/writes per workspace across `NewProject` and `store_worker`).
- **htui UI (Area U):** `U-L1` (`da4b9d0b`), `U-L3` (`f4388aa4`), wizard nits (`6267b691`: replan crumbs on type
  switch; retry failed `ProposeComponentPorts`), `U-L2` (`588b5838`: `writing: Option<ComponentId>` guard + re-read
  on failure), `U-L4` (`67dc905e`: `urls_owed` in `ComponentCatalogueSection`), `U-L7` (`89cb870d`: `list::scroll_into_view`
  in wizard lists & components), `U-L5` (`232fd8bc`), `U-L6` (`d5a0de5a`: `WorkspacesNew` hint/empty line/help text +
  `docs/htui-keys.md`, `print.rs`, `keys_file.rs` pins), `U-L8` (`c81a0d0f`: strengthened the 3 wizard tests + added
  `component_service_clash`), rustfmt (`518e32e2`).
- **Snapshots read and accepted:** `components_workspace_100.snap` (moved by U-L5 & U-L6) and
  `components_project_100.snap` (moved by U-L6).
- **M3:** `.claude/plans/mod-117-m3-start-stop-runs.plan.md` remains an un-fact-checked draft (starts in its own session).

## Maintainer decisions (2026-11-20)

- **K-M1:** `{project}` and `{workspace}` render as `compose_word(slug)` (only `[a-z0-9-]`) in every template; plan
  D9 is amended to say so, and M3's database creation must use the same word.
- **U-L5:** drop the `type` column from the components table so `status` and `used by` fit at 100 columns.
- **Compose lines cut at the pane border** (wizard preview and T5's compose view): left as is; the file is on disk.

## htui-core (T1, T2) — approve, 0 high
- K-M1 {project}/{workspace} rendered unescaped in URL templates (compose.rs:445-446; catalogue/components.toml:40,:60 postgres/mysql DATABASE_URL .../{project}). Slug "Vulkan Tutorials" -> invalid URL; `?`/`#`/`/`/`@` change it; renames move the DB name. Fix: render as compose_word(slug) (or percent-encode); agree with M3's DB creation; plan D9 follow-up.
- K-L1 (carried, confirmed) env_file_names (compose.rs:512-526) can still give two projects one file name (agy, Agy, and a slug "agy-<id8 of agy>"). Fix: re-suffix repeats until unique; add case to colliding_project_words_get_distinct_env_files.
- K-L2 kind volume path with ':' gives a wrong mount (compose.rs:241-243; check model/component_kind.rs:799-803 only requires leading '/'): "/data:ro" -> read-only. Fix: refuse ':' and ',' in KindContainer.volume, or long volume form.
- gap: no conformance case that set_component_use moves updated_at.

## htui-store (T3) — approve, 0 high, 0 medium
- S-L1 add checks one kind version but copies the kind at INSERT time (pg/component.rs:355 kind_on unlocked; :374 spec_format, :380 refusal, :387 service_clash; :400 INSERT…SELECT k.spec). A catalogue update in between stores spec_format N+1 (D2) -> NewerHtui, no .htui files. Fix: kind_on … FOR SHARE in add_component_on, or guard the copy on spec/spec_format.
- S-L2 race failures reach the user as raw PG text (component.rs:433-444 maps only uq_component_name/fk_component_member; :555-561 only fk_component_use_member). Workspace FK, kind FK, fk_component_use_component -> Constraint(raw). Test pg_components.rs:194 accepts any Constraint. Fix: map 23503 on those to not_found(workspace/component_kind/component).
- S-L3 workspace_components_on (component.rs:179-255) is four autocommit reads, no shared snapshot; worker writes files from it -> mixed state on disk until next read. Fix: one REPEATABLE READ READ ONLY transaction.

## Worker side (components.rs, store_worker.rs, workspace_setup.rs) — approve, 0 high
- W-M1 store loop stalls on a hung workspace mount: components::serve runs inline in store_worker.rs:3467-3471; here() metadata and blocking(on_disk) awaited inline (components.rs:299,333,366,407-414,489). Fix: tokio::time::timeout like LIST_TIMEOUT -> FilesOutcome::Failed / probed:false, or answer from own task with a per-workspace lock.
- W-M2 NewProject's own task (workspace_setup.rs:588 write_files) races the loop's inline component writes (store_worker.rs:4731-4738): stale S1 compose file renamed over S2's. Fix: per-workspace mutex held across read+write in both paths, or NewProject sends a WorkspaceComponents read through the loop.
- W-L1 a committed add/remove/set_use answered as failure when the re-read fails (components.rs:344-346, 274) -> retry gives component_name_taken. Fix: after Ok write, read errors become ComponentsChanged with FilesOutcome::Failed.
- W-L2 mid-way disk failure discards `written` (components.rs:556-560,566,572,594): status line says not written though compose changed. Fix: carry partial written/removed, or "stopped at …".
- W-L3 bind probe treats any bind error as in use (components.rs:425-429, 338-341): port 80 EACCES reads "in use"; Windows 0.0.0.0 listen may prompt firewall. Fix: only AddrInUse counts; socket2 bind without listen.
- W-L4 test at components.rs:1009 writes `.tmp1234` which is not a generated name, so the `.tmp` skip at :575 is untested. Fix: marked `.tmp1234.env`.

## htui UI (T5, T6) — approve, 0 high, 0 medium
- U-L1 wizard top line shows "catalogue not applied yet · U update" while catalogue Reading/Unavailable; U does nothing there (wizard.rs:878-891, :490-491, :524-533). Fix: neutral line unless Catalogue::Read, or stack without U.
- U-L2 second d→y / u before the first write's reply: stale rows, wrong error box, lost press (components.rs:342-363, :367-383, :395-397, :461-466; staleness gate app/update.rs:543). Fix: `writing: Option<ComponentId>`; ignore u/d while set; clear on ComponentsChanged/Failed; mark_stale + re-read on Failed.
- U-L3 Esc from preview while add is out allows edits that are silently dropped (wizard.rs:650-656 back, :757-760 send). Fix: while sending, ignore ConfirmNo/FieldCancel or allow only close.
- U-L4 Settings › Catalogue reads_owed drifts under the staleness gate (component_catalogue.rs:379-382, :559-565, :1345). Fix: report_reads = urls_owed + 1; no counter for ComponentKinds.
- U-L5 (maintainer) components table hides status and used-by at 100 cols (components.rs:115-123, :739-753; snapshot components_workspace_100).
- U-L6 N undiscoverable on components sub-tab: no WorkspacesNew in HINT_WORKSPACE/HINT_PROJECT (components.rs:82, :144-166), bare "no components yet", `workspaces.new` help still "new workspace or project" (keys/catalogue.rs:1939). Fix: hint first, empty line names the key, help text + docs/print/keys_file pins.
- U-L7 selection can leave the viewport: wizard scrolls only preview (wizard.rs:1154-1158); components J/K never adjusts scroll (components.rs:335-338). Fix: Scroll::follow.
- U-L8 tests: the_chooser_offers_a_component final assert vacuous (tests/it/workspaces_wizard.rs:221); adding_postgres_lands_on_its_row never exercises select (:170-176); a_clash_or_refusal_stays_on_its_step lacks component_service_clash (wizard.rs:1597-1624).
- nits: crumbs keep old kind's step until replan (wizard.rs:662-674); failed ProposeComponentPorts not retried (wizard.rs:732-734).
