# Plan: MOD-117 M1 — The component catalogue

**Item**: MOD-117 — Workspace components: catalogue, compose, start and stop
**Source PRD**: `.claude/prds/mod-117-workspace-components.prd.md`
**Selected Milestone**: 1 — Catalogue
**Routing**: routed as PRD by `/handoff-run` (C2, C4); PRD gate answered (Q1-Q4, 2026-11-19). Sandbox run
`hr/MOD-117`, plan written at `39d5203f`. Architect deltas folded (code-architect, 2026-11-19).
**Requirements**: `R-ENT-17` (catalogue part), `R-TUI-8` (Settings › Catalogue); M2/M3 read them for `R-SEC-5`, `R-ORCH-15`.
**Complexity**: Large (model, file format, validation, pure merge; a narrow store trait on MemStore, PgStore and
`Writer`, 10 conformance cases; migration 0053 and its pins; a seed at connect; OCI tag reads and the update in
`htui-agent`; six worker requests, a runtime arm; a Settings section, one key context, one act, three stacks)
**Status**: fact-checked; architect deltas folded; ready to implement

## Summary

M1 adds the **component catalogue**: the kinds of local service a workspace can declare (database, cache, queue,
cloud emulator, object storage, search, custom image) with their containers, project env, password variables,
versions, and LocalStack's services or floci's clouds. A bundled `catalogue/components.toml` (also the published
file) is seeded into Postgres at first connect and when a newer htui ships a higher `revision`. **Update** applies
the published file (else the bundled one, saying why) and registry tags through a pure merge that keeps user kinds
and edited fields. **Settings › Catalogue** lists, updates (`U`), adds, edits and deletes kinds. M2 (compose,
wizard) and M3 (start/stop, passwords, run env) are not here; the kinds carry what they read (D3).

## Shared decisions

- **D1 — Names.** "Catalogue" already names `crates/htui/src/catalogue.rs` (`StoreRequest::Catalogue`) and
  `keys/catalogue.rs`. In code the new thing is `component_kind`/`ComponentKind*`/`ComponentCatalogue*` (model
  `htui_core::model::component_kind`, trait `ComponentKindStore`, tables `component_kind`/`component_catalogue`,
  stacks `COMPONENT_CATALOGUE_*`); only user-facing words say "Catalogue" (title, key table `[settings.catalogue]`).
- **D2 — The file.** `catalogue/components.toml` at the repo root (new directory), `include_str!`ed by `htui-core`
  (`publish = false` workspace-wide; out-of-crate precedent `htui-core/src/prompt/settings.rs:1127`). It is also the
  published file (the GitHub mirror's raw `catalogue/components.toml` on `main`). The file's `KindEntry` is
  `deny_unknown_fields` throughout, the stored `ComponentKindSpec` is not (D4); types in T1 (`;` only joins lines in
  this sketch: TOML has none, and the bundled file puts one key per line):
  ```toml
  format = 1                                    # u32, COMPONENT_SPEC_FORMAT; bumped when the spec shape changes
  revision = 1                                  # u32 ≤ i32::MAX, bumped on every change
  [[kind]]
  slug = "postgres"                             # ^[a-z0-9][a-z0-9-]{0,39}$, unique; the merge key
  type = "database"                             # database|cache|queue|cloud_emulator|object_storage|search|custom_image
  name = "PostgreSQL"; description = "…"
  versions = ["18", "17", "16"]; default_version = "18"     # docker tags, D6 order
  tag_pattern = '^\d+$'; max_versions = 10      # optional; registry tags offered (D7)
  password = { container_var = "POSTGRES_PASSWORD", project_var = "PGPASSWORD" }  # optional, 1 container only
  services = { env_var = "SERVICES", options = ["s3", "sqs"], defaults = ["s3"] }  # optional, 1 container only
  [[kind.container]]                            # ≥ 1; > 1 = "clouds", each chosen on its own (floci)
  key = "main"; label = "PostgreSQL"; image = "postgres"     # image without tag (D7)
  volume = "/var/lib/postgresql"; docker_socket = false; default_on = true; command = []; serves = []
  env = { POSTGRES_USER = "postgres" }          # fixed container env, never a secret
  port = [{ name = "db", container = 5432, host = 5432 }]    # host = M2's starting host port
  project_env = [{ name = "DATABASE_URL", value = "postgres://postgres@{host}:{port}/{project}" }]
  healthcheck = { test = ["pg_isready", "-U", "postgres"], interval_s = 5, retries = 10 }  # optional
  ```
  `parse_catalogue` first reads `{format, revision}` through a probe struct that allows unknown fields: a `format`
  above `COMPONENT_SPEC_FORMAT` is refused "the catalogue needs a newer htui (format {n}, this build reads {m})", a
  `revision` above `i32::MAX` (an `INTEGER` column) is refused; then the strict `KindEntry` parse. Rules
  (`ComponentKindSpec::refusal`): names/keys by their patterns; ≥ 1 version, each a docker tag word
  `[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}`, no duplicates, `default_version` among them; `tag_pattern` compiles;
  `max_versions` 1..=50; container keys `^[a-z0-9-]{1,16}$` unique; port names unique and host ports distinct in the
  kind, ports ≥ 1; `volume` absolute; env names `^[A-Z_][A-Z0-9_]*$`; template placeholders (parsed by
  `template_placeholders`, T1) only `{host}`, `{port}` (first port), `{port.<name>}`, `{project}`, `{workspace}`,
  `{component}`, `{version}` (`{password}` refused: R-SEC-5); `services` and `password` only on a one-container
  kind, defaults ⊆ options; `password.project_var` a valid env name differing from every `project_env` name; a
  healthcheck has a non-empty `test`, `interval_s` and `retries` ≥ 1; a multi-container kind has ≥ 1 `default_on`;
  no NUL. Bundled versions are illustrative (findings §4.1 "Mock values") except floci's.
- **D3 — What M2/M3 read from a kind.** M2's compose: containers (image + `{version}`, ports, volume, docker socket,
  command, fixed env, `password.container_var` as `${<NAME>_PASSWORD}`, `healthcheck`), the services env var, the
  chosen containers, host ports shifted together (floci). M2's env file / M3's Infisical writes: `project_env`
  rendered (M2's renderer reuses `template_placeholders`). M3's passwords: `password` present, delivered to the
  project under `password.project_var` through the secret layer; M3 starts with `up -d --wait`. The spec is one
  JSONB value (D4), so a later field is a serde default, never a migration; a shape change bumps
  `COMPONENT_SPEC_FORMAT`, stored per row as `spec_format`.
- **D4 — Tables (`0053_component_catalogue.sql`).** `component_kind(id UUID PK, slug TEXT NOT NULL UNIQUE CHECK
  (slug ~ '^[a-z0-9][a-z0-9-]{0,39}$'), component_type TEXT NOT NULL CHECK (IN the seven words), origin TEXT NOT
  NULL CHECK (IN ('bundled','user')), spec JSONB NOT NULL CHECK (jsonb_typeof(spec) = 'object'), spec_format
  SMALLINT NOT NULL CHECK (spec_format >= 1), base JSONB NULL, edited BOOLEAN GENERATED ALWAYS AS (base IS NOT NULL
  AND spec <> base) STORED, created_at/updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), CHECK ((origin = 'bundled') =
  (base IS NOT NULL)))`; `component_catalogue(singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton), revision
  INTEGER NOT NULL CHECK (revision >= 0), source TEXT NOT NULL CHECK (IN ('bundled','published')), updated_at
  TIMESTAMPTZ NOT NULL, url TEXT NULL)`. `spec` is `ComponentKindSpec` (all but the slug); `component_type` copies
  `spec.component_type` for the CHECK and the order. `base` = the catalogue's spec last applied to a bundled row
  (`NULL` on user rows), `versions` as written into `spec`, so an untouched kind has `spec = base`. Every write
  stamps `spec_format = COMPONENT_SPEC_FORMAT`. Mixed-version boxes share one database (`raise_target`
  `pg/mod.rs:1120`, `below_target_notice` `app/update.rs:876`): a row with a higher `spec_format` is read (unknown
  fields dropped), never rewritten (D8, D11). Both tables are global, so `pg_criteria.rs`'s `DeleteReach` `TABLES`
  (`:3944`) does not move; M2's `component` will reference `component_kind(id)`.
- **D5 — A narrow online-only trait, no mirror.** `ComponentKindStore` beside `WriteStore`, as `DraftStore`
  (`htui-core/src/store/draft.rs`): MemStore, PgStore and `Writer` only (`UsageSpy`/`SpyStore` grow nothing). Not
  mirrored (Settings and M2's wizard write to Postgres anyway; offline the section says "unavailable", as
  `ProjectTypes`); `MIRRORED_TABLES` and `connection__confirm` do not move. Not in `WorkerStore` (implemented by
  MemStore `htui-core/src/store/worker.rs:1097`, PgStore and `Writer` `htui-store/src/worker.rs:128,931`;
  `DraftStore` a supertrait `store/worker.rs:40`): M2's components snapshot their spec, the engine never reads
  kinds.
- **D6 — Version order.** `version_order`: tags without a digit (`latest`, `nightly`) first, in file order; then by
  dot/dash chunks, numeric chunks as integers, others lexically, newest first (`18 > 17.6 > 17 > 9.4`). Every stored
  `versions` list is in this order.
- **D7 — Images and tags.** `ImageRef::parse`: a first segment with `.`/`:` or `localhost` is the registry, else
  `docker.io` (one-segment names get `library/`); API host `registry-1.docker.io` for `docker.io`, else the
  registry. A tag or digest in `image` is refused. T3 reads tags the OCI way: `GET
  <api>/v2/<repo>/tags/list?n=1000`; a `401` with `WWW-Authenticate: Bearer realm,service,scope` gets an anonymous
  token (`token` or `access_token`) and one retry; `Link: <…>; rel="next"` up to 10 pages. One flow for Docker Hub,
  ghcr, mcr and gcr. A token realm is followed only when it is `https://`, or when its scheme and host match the
  resolved registry base; no headers beyond the anonymous request's; else "`<image>`: refused token realm <url>".
  The merge keeps the newest `max_versions` matching `tag_pattern`.
- **D8 — The merge (pure `component_kind::merge`, both stores write its plan).** In order:
  1. The **file applies** iff no state yet or `file.revision >= state.revision`; else its part is skipped and
     reported (`file_skipped: Some((file, stored))`); tags still apply.
  2. A new slug → **added** (`bundled`). 3. A slug held by a **user** kind → untouched, **shadowed**.
  4. Bundled, not edited → spec replaced by the file's, `versions` = union(file, current) (**updated** when anything
     changed); `base` = the written spec.
  5. Bundled, **edited** → field-wise over the top-level JSON keys of `spec`, `base` and the file's spec: a key with
     `spec == base` takes the file's value, else keeps the user's; `versions` always the union. The result must pass
     `refusal`, else the slug is reported **conflicted**: keep base and the row unchanged (no rewrite,
     `updated_at` unmoved, no tags, never **updated**); reported conflicted until resolved (R1a). On a merge that
     passes, `base` = the file's spec (with the written `versions`). **kept_edited**: slug → the fields kept.
  6. A bundled row the file lacks → kept, **unpublished** (OQ2). A row whose `spec_format` is above
     `COMPONENT_SPEC_FORMAT` → untouched by every rule, reported **newer_format**.
  7. **Tags**: every bundled kind (edited or not) with a `tag_pattern` gains, from the newest `max_versions`
     matching tags, those not yet held, dropping any that is not a docker tag word (**versions_added**; added to
     `spec` and `base` alike); user kinds get none (OQ3).
  8. State: `revision` (= max(stored, file)) and `source` change only when the file applies; `updated_at` = store
     clock on every apply, tags-only included.
  Every spec the merge writes passes `refusal` before the plan includes it (else **conflicted**, row as is).
- **D9 — The published URL.** htui has no `config.toml` (OQ1): the URL is one Postgres-wide value,
  `component_catalogue.url`, set in Settings › Catalogue. It sits on the singleton state row (not an `app_setting`
  key, as the Qdrant URL `qdrant_url` is: `htui-core/src/qdrant.rs:10`, read `pg/read.rs:2766`) because it is read
  and written with the catalogue state it decides. `NULL` = `PUBLISHED_CATALOGUE_URL`, a `pub const Option<&str>`,
  `None` with a `MAINTAINER:` comment naming
  `https://raw.githubusercontent.com/<owner>/<repo>/main/catalogue/components.toml`. No URL, an unreachable one, or
  a file that does not parse or validate → the **bundled** file is applied and the report says why. A URL is
  `http://`/`https://`, ≤ 2048 bytes, no whitespace.
- **D10 — Seeding.** `PgStore::bootstrap` (`pg/mod.rs:827`; run from `connect`, `connect_headless` and
  `apply_migrations`, `:269,308,406`) calls `seed_component_catalogue` after `seed_if_empty`: read
  `component_catalogue.revision` without a lock; only when there is no state row or the bundled `revision` is
  higher, take the lock, re-read under it, and apply the bundled file (source `bundled`, no tags); else no lock, no
  write. A reconnect writes nothing; an upgrade with a newer file refreshes kinds (D8). Read-only connects do not
  bootstrap. `MemStore::new()` stays empty; `MemStore::from_demo` applies the bundled file, so the demo, the TUI
  harness and the conformance factory start seeded like Postgres.
- **D11 — Edits.** `edit_component_kind` replaces the spec (never the slug, the merge key) under CAS on `updated_at`
  (`update_persona`'s precedent, `htui-core/src/store/traits.rs:1538`), in its order: `NotFound { entity:
  "component_kind" }`, then `Stale(current)` for a spent token (even with a bad spec), then `Constraint`
  (`spec.refusal`, or `component_kind_from_newer_htui(slug, n)` for a row whose `spec_format` is above this
  build's). A bundled kind reads `edited` while its spec differs from `base`. Delete takes no token (as
  `delete_persona`): unknown → `NotFound`, bundled → `component_kind_is_bundled` (a seed would bring it back); M2
  adds `component_kind_in_use` after them. No "reset" in M1.
- **D12 — Where the update runs.** All of it in `htui-agent` (`install/component_catalogue.rs`, through
  `install/http.rs`, still the one `htui-agent/src` file naming `reqwest`), so `htui-mcp` and `htui-worker` (which
  cannot depend on `htui`) can call it too; test hosts through a new `InstallConfig::registry_hosts`.
  `StoreRequest::UpdateComponentCatalogue` is served by `AgentRuntime` (it holds the `InstallConfig`, as for
  `ToolVersions`, `agent_worker.rs:1627`) from its own task; one at a time.
- **D13 — Settings › Catalogue**, appended after Logging (`app/mod.rs:98`). A **source** row (`published · <url>` or
  `bundled only · no published URL set`, `r<revision> · updated 3 days ago`), then kinds grouped by type in D2's
  order: `Name · slug · image:default · :port[+n] · bundled|bundled, edited|user`, the cursor row's versions,
  containers and project env wrapped beneath. After an update its report shows under the source row until the next
  read (`added 2 · updated 3 · 14 versions · kept 1 edited · failed: floci (…)`). Keys: `U` update, `n` new
  (`common.new`, `catalogue.rs:1331`), `e` edit (URL on the source row, the form on a kind), `d` delete a user kind
  (asks). Form (one-container kinds): slug (new only), name, type, image, versions (comma list), default version,
  container port, host port, volume, password variable, project env (`NAME=template; …`), tag pattern; a
  multi-container kind edits name, versions, default version and tag pattern only. Validation is D2's, shown on the
  form's error line. The form keeps the row's `updated_at` as its token; on `Stale` the section reloads the row and
  says the kind changed since the form opened.
- **D14 — Keys.** New `Context::SettingsCatalogue` (`settings.catalogue`, "Catalogue") after `SettingsLogging`; one
  act `Act::CatalogueUpdate` (`update = ["U"]`); three stacks `COMPONENT_CATALOGUE_{BROWSE,FORM,DELETE}` shaped as
  `PERSONAS_{BROWSE,FORM,DELETE}`. `U` is bound elsewhere only in `graph_editor`. Pins in T5.
- **D15 — Snapshots are reviewed, never blindly accepted** (MOD-116 D13): `cargo insta test -p htui --all-features`,
  then `cargo insta pending-snapshots`; every `.snap.new` is read against what T5 says moves.
- Maintainer-facing choices confirmed by the run: `n` (shared `common.new`) for a new kind; `DECLARED` stack entries
  appended at the end.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Narrow online-only trait + its cases | `htui-core/src/store/draft.rs`, `store/draft/conformance.rs`, `store/mem/draft.rs`, `htui-store/src/pg/draft.rs:247`, `writer.rs:2534`; runs `htui-core/tests/it/draft_store.rs`, `htui-store/tests/it/pg_drafts.rs:128` | `fn … -> impl Future<…> + Send`, impls `async fn`; `Writer` forwards; `CASES` + `run_all_*` + `run_*_case`, one Pg DB per case |
| Bundled seed | `PgStore::seed_if_empty` (`pg/mod.rs:420`) / `seed_if_empty_as` (`:468-607`), `bootstrap` `:827-838`; `include_str!` seeds `model/agent.rs:141-145` | idempotent, every connect; locks only when it writes |
| Small GET on the installer | `install/tool/latest.rs` (`read`), `install/http.rs` `get_small` `:144` (size cap twice) | one sentence per error; bases in `InstallConfig` |
| Loopback HTTP fixture | `htui-agent/tests/it/tool_support.rs:36-235` (`Route`, `Fixture`) | copied per file, not shared (its own header comment) |
| Runtime-served request | `ToolVersions`: `agent_worker.rs:1627` arm, `tool_versions` + `install_config` (`:2604`), store_worker refusal arm `:3204`, loop arm `:4502`, `testkit.rs:348` | spawned task, `Background::reading`, answers once |
| Settings serve module | `crates/htui/src/persona_settings.rs:79-110` (`serve`), or-arm `store_worker.rs:3312-3316` | writer or `Unreachable` |
| Read-only list section | `settings/project_types.rs` (whole file) | `wants_requests`, `on_reply`, `absorbs_failure`, wrapped detail under the cursor |
| List + form + delete section | `settings/personas.rs` (`Mode`, `Act::New/Edit/Delete` `:548-600`, `kit::form::Form`) | form over `*_FORM`, delete over `*_DELETE` |
| Key context + stacks | `SettingsLogging`: `catalogue.rs:104-105,213,275,339,397,2915,3896,3954`; `views.rs:746-754`; `stack.rs:273`; `views.rs` `DELEGATES` `:1758-1792` | view layer then shared layers |

## Tasks

Order: **T1 → (T2 ∥ T3) → T4 → T5**. T1 is the foundation (`htui-core` only); T2 (`htui-store`) and T3
(`htui-agent`) have disjoint files and need only T1; T4 and T5 share `crates/htui/src/`, so they are serial. Each
task keeps `cargo check --workspace --all-targets --all-features` green, runs its crate-scoped checks (TOOL-15),
greps test logs for `SIGABRT`, and never writes the htui-agent extensibility test's forbidden agent name.

### T1: Model, bundled file, merge, store trait and MemStore (foundation; `verify: foundation`)

- **Files** (create unless noted):
  - `catalogue/components.toml`
  - `crates/htui-core/Cargo.toml` (edit: `toml = { workspace = true }`; 1.1 already in the lock)
  - `crates/htui-core/src/model/component_kind.rs`, `crates/htui-core/src/model/mod.rs` (edit: `pub mod`, `pub use
    component_kind::{…}`), `crates/htui-core/src/model/ids.rs` (edit: `ComponentKindId` in the `id_newtype!` list
    beside `DraftId` `:147`)
  - `crates/htui-core/src/store/component_kind.rs`, `crates/htui-core/src/store/component_kind/conformance.rs`,
    `crates/htui-core/src/store/mod.rs` (edit: `pub mod component_kind;`, `pub use`)
  - `crates/htui-core/src/store/mem/component_kind.rs`, `crates/htui-core/src/store/mem.rs` (edit: `mod
    component_kind;` beside `mod draft;` `:215`; two `State` fields `:324`; `from_demo` applies the bundled file)
  - `crates/htui-core/tests/it/component_kind_store.rs`, `crates/htui-core/tests/it/main.rs` (edit: `mod`)
- **Types** (`htui_core::model::component_kind`; all `Debug, Clone, PartialEq, Eq, Serialize, Deserialize`):
  ```rust
  pub enum ComponentType { Database, Cache, Queue, CloudEmulator, ObjectStorage, Search, CustomImage }
  // ALL in that order, as_str()/parse() over the D4 words, label() "cloud emulator" etc.
  pub enum KindOrigin { Bundled, User }                pub enum CatalogueSource { Bundled, Published }
  pub struct KindPort { pub name: String, pub container: u16, pub host: u16 }
  pub struct EnvTemplate { pub name: String, pub value: String }
  pub struct KindHealthcheck { pub test: Vec<String>, pub interval_s: u16, pub retries: u16 }
  pub struct KindContainer { pub key: String, pub label: String, pub image: String, pub ports: Vec<KindPort>,
      pub volume: Option<String>, pub docker_socket: bool, pub default_on: bool, pub command: Vec<String>,
      pub serves: Vec<String>, pub env: BTreeMap<String, String>, pub project_env: Vec<EnvTemplate>,
      #[serde(default)] pub healthcheck: Option<KindHealthcheck> }
  pub struct PasswordSpec { pub container_var: String, #[serde(default)] pub project_var: Option<String> }
  pub enum Placeholder { Host, Port(Option<String>), Project, Workspace, Component, Version }
  pub const COMPONENT_SPEC_FORMAT: u32 = 1;
  pub fn template_placeholders(value: &str) -> Result<Vec<Placeholder>, String>;   // refusal and M2's renderer
  pub struct ServicesSpec { pub env_var: String, pub options: Vec<String>, pub defaults: Vec<String> }
  pub struct ComponentKindSpec { pub component_type: ComponentType, pub name: String, pub description: String,
      pub versions: Vec<String>, pub default_version: String, pub tag_pattern: Option<String>,
      pub max_versions: u16, pub password: Option<PasswordSpec>, pub services: Option<ServicesSpec>,
      pub containers: Vec<KindContainer> }
  impl ComponentKindSpec { pub fn refusal(&self, slug: &str) -> Option<String>; }   // D2's rules; no deny_unknown_fields
  pub struct ComponentKind { pub id: ComponentKindId, pub slug: String, pub origin: KindOrigin,
      pub edited: bool, pub spec: ComponentKindSpec, pub spec_format: u32, pub base: Option<ComponentKindSpec>,
      pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }   // edited = base.is_some_and(|b| b != spec)
  pub struct NewComponentKind { pub id: ComponentKindId, pub slug: String, pub spec: ComponentKindSpec }
  pub struct ComponentCatalogue { pub format: u32, pub revision: u32, pub kinds: Vec<(String, ComponentKindSpec)> }
  pub fn parse_catalogue(text: &str) -> Result<ComponentCatalogue, String>; // probe, then TOML → validated (D2)
  pub fn bundled() -> &'static ComponentCatalogue;   // LazyLock over include_str!("../../../../catalogue/components.toml")
  pub const PUBLISHED_CATALOGUE_URL: Option<&str> = None;   // MAINTAINER: D9
  pub fn catalogue_url_refusal(url: &str) -> Option<String>;
  pub struct ComponentCatalogueState { pub revision: u32, pub source: CatalogueSource,
      pub updated_at: DateTime<Utc>, pub url: Option<String> }
  impl ComponentCatalogueState { pub fn updated_ago(&self, now: DateTime<Utc>) -> String; } // "today", "1 day ago", "n days ago"
  pub struct ImageRef { pub registry: String, pub api_host: String, pub repository: String }
  impl ImageRef { pub fn parse(image: &str) -> Result<Self, String>; }        // D7
  pub fn version_order(a: &str, b: &str) -> Ordering;                          // D6, "newer is Less"
  pub fn select_tags(raw: &[String], pattern: &Regex, max: usize, have: &[String]) -> Vec<String>;
      // of the newest `max` matches, those not held; non-tag words dropped (D8 rule 7)
  pub struct ComponentCatalogueUpdate { pub file: ComponentCatalogue, pub source: CatalogueSource,
      pub tags: BTreeMap<String, Vec<String>> }
  pub struct CatalogueMergeOutcome { pub added: Vec<String>, pub updated: Vec<String>,
      pub kept_edited: BTreeMap<String, Vec<String>>, pub conflicted: Vec<String>, pub shadowed: Vec<String>,
      pub unpublished: Vec<String>, pub newer_format: Vec<String>, pub versions_added: BTreeMap<String, Vec<String>>,
      pub file_skipped: Option<(u32, u32)> }
  pub struct KindRewrite { pub id: ComponentKindId, pub spec: ComponentKindSpec, pub base: ComponentKindSpec }
  pub struct CataloguePlan { pub inserts: Vec<NewComponentKind>, pub updates: Vec<KindRewrite>,
      pub revision: u32, pub source: CatalogueSource, pub outcome: CatalogueMergeOutcome } // inserts: base = spec
  // The update's report (built by T3's update_component_catalogue, carried by T4's reply, drawn by T5):
  pub struct CatalogueUpdateReport { pub used: CatalogueSourceUsed, pub outcome: CatalogueMergeOutcome,
      pub tag_failures: Vec<(String, String)> }
  pub enum CatalogueSourceUsed { Published { url: String, revision: u32 }, Bundled { revision: u32, reason: String } }
  pub fn merge(current: &[ComponentKind], state: Option<&ComponentCatalogueState>,
               update: &ComponentCatalogueUpdate, mint: impl FnMut() -> ComponentKindId) -> CataloguePlan;   // D8
  ```
  The TOML entry is its own private `KindEntry` (slug + `type` + the spec fields, `deny_unknown_fields`,
  `max_versions` default 10, container `key` default `"main"`, `default_on` default `true`), mapped to `(slug,
  ComponentKindSpec)`; no serde `flatten` (unsupported beside `deny_unknown_fields`; on toml 1.1.5 an unknown key
  under it is reported at line 1, column 1, naming no field). A probe reads `format`/`revision` first (D2). Trait
  (`htui_core::store::component_kind`, doc mirrors `draft.rs`'s module doc):
  ```rust
  pub trait ComponentKindStore: Send + Sync {
      fn component_kinds(&self) -> impl Future<Output = Result<Vec<ComponentKind>>> + Send;   // type order, then name
      fn component_catalogue_state(&self) -> impl Future<Output = Result<Option<ComponentCatalogueState>>> + Send;
      fn apply_component_catalogue(&self, update: ComponentCatalogueUpdate)
          -> impl Future<Output = Result<CatalogueMergeOutcome>> + Send;        // D8 in one write, store clock
      fn add_component_kind(&self, new: NewComponentKind) -> impl Future<Output = Result<ComponentKind>> + Send;
      fn edit_component_kind(&self, id: ComponentKindId, expected: DateTime<Utc>, spec: ComponentKindSpec)
          -> impl Future<Output = Result<CasOutcome<ComponentKind>>> + Send;    // D11's order
      fn delete_component_kind(&self, id: ComponentKindId) -> impl Future<Output = Result<()>> + Send;
      fn set_component_catalogue_url(&self, url: Option<String>)
          -> impl Future<Output = Result<ComponentCatalogueState>> + Send;      // refused before seeding
  }
  pub fn component_kind_slug_taken(slug: &str) -> String;   // "a component kind `x` already exists"
  pub fn component_kind_is_bundled(slug: &str) -> String;   // delete refusal
  pub fn component_kind_from_newer_htui(slug: &str, format: u32) -> String;   // edit refusal (D4)
  pub fn component_catalogue_not_seeded() -> String;        // set_url before any apply
  ```
  Refusals are `StoreError::Constraint` (texts above, `spec.refusal`, `catalogue_url_refusal`), unknown id
  `StoreError::NotFound` (`component_kind`), D11's order. `CasOutcome` is `store::traits`' (`Applied`/`Stale`). Adds
  and edits write `spec_format = COMPONENT_SPEC_FORMAT`. MemStore stamps with `self.now()` (`mem/draft.rs:26`) and
  computes `edited` as the column does (D4).
- **Bundled kinds** (12; ports are container = default host; env templates use `{host}`/`{port}`):

  | slug | type | image(s) | port(s) | volume | password var | project env | versions | tag_pattern |
  |---|---|---|---|---|---|---|---|---|
  | postgres | database | `postgres` | db 5432 | `/var/lib/postgresql` | `POSTGRES_PASSWORD` | `DATABASE_URL=postgres://postgres@{host}:{port}/{project}` | 18,17,16 | `^\d+$` |
  | mysql | database | `mysql` | db 3306 | `/var/lib/mysql` | `MYSQL_ROOT_PASSWORD` | `DATABASE_URL=mysql://root@{host}:{port}/{project}` | 9.4,8.4 | `^\d+\.\d+$` |
  | redis | cache | `redis` | redis 6379 | `/data` | — | `REDIS_URL=redis://{host}:{port}` | 8,7 | `^\d+$` |
  | valkey | cache | `valkey/valkey` | redis 6379 | `/data` | — | `REDIS_URL=redis://{host}:{port}` | 8 | `^\d+$` |
  | rabbitmq | queue | `rabbitmq` | amqp 5672 | `/var/lib/rabbitmq` | `RABBITMQ_DEFAULT_PASS` | `AMQP_URL=amqp://guest@{host}:{port}` | 4 | `^\d+$` |
  | elasticmq | queue | `softwaremill/elasticmq-native` | sqs 9324 | — | — | `SQS_ENDPOINT_URL=http://{host}:{port}` | latest | — |
  | localstack | cloud_emulator | `localstack/localstack` | edge 4566 | `/var/lib/localstack` | — | `AWS_ENDPOINT_URL=http://{host}:{port}` | latest | `^\d+\.\d+$`; services `SERVICES` options s3,sqs,sns,dynamodb,lambda,kinesis,secretsmanager, defaults s3,sqs |
  | azurite | cloud_emulator | `mcr.microsoft.com/azure-storage/azurite` | blob 10000, queue 10001, table 10002 | `/data` | — | `AZURE_STORAGE_BLOB_URL=http://{host}:{port.blob}/devstoreaccount1` | latest | `^\d+\.\d+\.\d+$` |
  | gcp-pubsub | cloud_emulator | `gcr.io/google.com/cloudsdktool/google-cloud-cli`, command `gcloud beta emulators pubsub start --host-port=0.0.0.0:8085` | pubsub 8085 | — | — | `PUBSUB_EMULATOR_HOST={host}:{port}` | emulators | `^\d+\.\d+\.\d+-emulators$` |
  | minio | object_storage | `minio/minio`, command `server /data --console-address :9001` | api 9000, console 9001 | `/data` | `MINIO_ROOT_PASSWORD` | `S3_ENDPOINT_URL=http://{host}:{port}` | latest | — |
  | meilisearch | search | `getmeili/meilisearch` | http 7700 | `/meili_data` | `MEILI_MASTER_KEY` | `MEILI_URL=http://{host}:{port}` | v1.15 | `^v\d+\.\d+$` |
  | floci | cloud_emulator | containers `aws` `floci/floci` 4566 (default_on), `az` `floci/floci-az` 4577 (docker_socket), `gcp` `floci/floci-gcp` 4588, `oci` `floci/floci-oci` 4599, `ui` `floci/floci-ui` 4500 (default_on) | as listed | — | — | aws `AWS_ENDPOINT_URL`, az `AZURE_ENDPOINT_URL`, gcp `GCP_ENDPOINT_URL`, oci `OCI_ENDPOINT_URL`, ui `FLOCI_CONSOLE_URL`, each `http://{host}:{port}` | latest, nightly | — |

  `serves` for floci from findings §4.1's table; `custom_image` has no bundled kind (it is the form's type).
  `password.project_var`: postgres `PGPASSWORD`, mysql `MYSQL_PWD`, others none. Healthchecks (`interval_s` 5,
  `retries` 10): postgres `pg_isready -U postgres`, mysql `mysqladmin ping -h 127.0.0.1`, redis `redis-cli ping`,
  valkey `valkey-cli ping`, rabbitmq `rabbitmq-diagnostics -q ping`; others none.
- **Tests first**:
  - `model/component_kind.rs` unit tests: `the_bundled_catalogue_parses_and_validates` (revision ≥ 1, 12 slugs,
    every pattern compiles, floci's five containers with D2's images/ports, `aws` and `ui` default_on, `az`
    docker_socket, postgres/mysql `project_var`s, five healthchecks);
    `a_catalogue_refuses_unknown_fields_and_names_the_kind`; `a_newer_format_or_an_oversized_revision_is_refused`;
    `a_stored_spec_reads_with_unknown_fields`; `template_placeholders_parse` (each `Placeholder`, `{port.db}`,
    unknown and unclosed refused); `spec_refusals_cover_each_rule` (one table row per D2 rule: slug, empty versions,
    default not in versions, bad tag word, duplicate port name, duplicate host port, port 0, relative volume, bad
    env name, unknown placeholder `{password}`, services or password on a multi-container kind, bad or clashing
    `project_var`, empty healthcheck test, no default_on, image with a tag, NUL); `image_refs_parse` (`postgres`,
    `floci/floci`, `ghcr.io/o/r`, `mcr.microsoft.com/azure-storage/azurite`, `localhost:5000/x`, refusals);
    `version_order_sorts_words_then_numbers_descending`; `select_tags_keeps_the_newest_matches_not_held` (and drops
    non-tag words); `updated_ago_reads_days`; `catalogue_url_refusals`; merge table `merge_follows_d8`, one case per
    D8 rule and branch (new; shadowed; unedited with version union and `base`; edited field-wise, kept fields named,
    plus tags; edited failing `refusal` → conflicted; unpublished; newer `spec_format`; older file skipped, tags
    applied, only `updated_at` moved; user kind no tags; no state).
  - Conformance (`store/component_kind/conformance.rs`, `COMPONENT_KIND_CASES`, 10 names): the store starts seeded
    (factory = `MemStore::demo()` / a fresh Pg database), so cases build on the bundled state:
    `the_seeded_catalogue_lists_every_bundled_kind`, `an_update_adds_new_kinds_and_versions`,
    `an_update_keeps_user_kinds_and_edits`, `an_older_file_changes_no_kind`, `a_kind_no_longer_published_is_kept`,
    `adding_refuses_a_taken_slug_and_an_invalid_spec`, `editing_marks_a_bundled_kind_edited`,
    `editing_with_a_spent_token_is_stale` (`Stale(current)` even with a bad spec; unknown id `NotFound` first),
    `deleting_takes_user_kinds_only`, `the_catalogue_url_is_set_and_cleared`. Each asserts rows, outcome and state
    (`updated_at` non-decreasing; equality of times avoided, except a token read back from the row).
  - `tests/it/component_kind_store.rs`: `component_kind_cases_pass_on_mem_store` and a count pin
    (`COMPONENT_KIND_CASES.len() == 10`, names unique), as `draft_store.rs`.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib model::component_kind::
  cargo test -p htui-core --all-features --test it -- component_kind_store:: mem_store:: draft_store::
  cargo clippy -p htui-core --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -- -D warnings
  cargo fmt -p htui-core --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T1 (copied into its brief).

### T2: Migration 0053, PgStore, seed at connect, `Writer` (after T1)

- **Files**:
  - `crates/htui-store/migrations/0053_component_catalogue.sql` (create, D4)
  - `crates/htui-store/src/pg/component_kind.rs` (create), `crates/htui-store/src/pg/mod.rs` (edit: `mod
    component_kind;`; `bootstrap` `:827` calls `seed_component_catalogue`)
  - `crates/htui-store/src/writer.rs` (edit: `impl ComponentKindStore for Writer` beside `:2534`)
  - `crates/htui-store/.sqlx/query-<hash>.json` (create, one per new query)
  - `crates/htui-store/tests/it/pg_component_kinds.rs` (create), `crates/htui-store/tests/it/main.rs` (edit)
  - `crates/htui-store/tests/it/migrations.rs` (edit: `TABLES` `:44` + the doc lines above it; applied list `:156`
    and its message `:157-181`; `TABLES.len()` `65` `:199` → 67 and its message, the "the 65 tables" message `:223`
    and the "and nothing else" list `:237`; `Pending(52)` `:4784,4885`; `MigrationsPending(52)` `:4894,4917`; count
    `52` `:5069` and message; new `migration_0053_creates_the_component_catalogue`)
  - `crates/htui-store/tests/it/connect.rs` (edit: `Pending(52)` `:140,241`, the `MigrationsPending` event's
    `pending, 52` `:155`, and their messages)
- **PgStore** (`impl ComponentKindStore for PgStore`, `sqlx::query!`/`query_as!`; spec through
  `sqlx::types::Json<ComponentKindSpec>`, decoded with a `StoreError::Backend` on a bad document):
  - `apply_component_catalogue`: one transaction, `LOCK TABLE component_kind IN SHARE ROW EXCLUSIVE MODE` first;
    read rows and state; `merge` (T1) with `ComponentKindId::new`; `INSERT` each insert (`origin 'bundled'`, `base =
    spec`), `UPDATE … SET spec, base, spec_format, component_type, updated_at = now()` each update; upsert the state
    row (`INSERT … ON CONFLICT (singleton) DO UPDATE`, `revision`/`source` from the plan, `updated_at = now()`,
    `url` untouched). Answer the outcome. `edited` is generated (D4), never written.
  - `add`: `spec.refusal` first; `INSERT … origin 'user'`, `base NULL`; a `23505` on `slug` →
    `component_kind_slug_taken`.
  - `edit` (D11's order): read the row: absent `NotFound`, `updated_at <> expected` `Stale(current)`; then
    `Constraint` (`spec.refusal`, `component_kind_from_newer_htui` for a `spec_format` above
    `COMPONENT_SPEC_FORMAT`); then `UPDATE … SET spec, spec_format, component_type, updated_at = now() WHERE id = $1
    AND updated_at = $2 RETURNING …`; zero rows (a race) → re-read: absent `NotFound`, present `Stale(current)`.
  - `delete`: `DELETE … WHERE id = $1 AND origin = 'user'`; zero rows → read the row: absent `NotFound`, bundled
    `component_kind_is_bundled`.
  - `set_component_catalogue_url`: `catalogue_url_refusal`; `UPDATE component_catalogue SET url = $1 RETURNING …`;
    no row → `component_catalogue_not_seeded`.
  - `PgStore::seed_component_catalogue(&self) -> Result<()>` (D10), `pub(crate)` or private, called from `bootstrap`
    after `seed_if_empty`: unlocked read of the state's `revision`; only when it must seed, the lock, a re-read
    under it, then the merge. Nothing to seed → no lock.
- **Tests first** (`pg_component_kinds.rs`, a `fresh_db` per case, looped as `pg_drafts.rs:121-131` loops its cases
  over `demo_db`; the demo fixture adds nothing a component kind reads): `component_kind_cases_pass_on_pg` (loops
  `COMPONENT_KIND_CASES`); `a_first_connect_seeds_and_a_reconnect_does_not_restamp` (connect twice, `updated_at` and
  row `updated_at`s equal); `a_newer_bundled_revision_reseeds` (lower the stored `revision` by SQL, reconnect: rows
  refreshed, edited kind kept); `two_applies_at_once_leave_one_row_per_slug` (two pools, `tokio::join!`);
  `a_row_from_a_newer_htui_is_left_alone` (raise a row's `spec_format` by SQL: an apply reports it `newer_format`
  and leaves it, an edit is refused); `the_writer_forwards_both_ways` (`Writer::Online` and `Writer::Memory`).
  `migration_0053_creates_the_component_catalogue` in `migrations.rs` (over a v52 schema via `MIGRATOR.run_to(53,
  …)` as `:12010`: a bad `component_type`, `origin 'user'` with a `base`, `bundled` without one, a non-object
  `spec`, `spec_format 0`, a second catalogue row are refused with `23514`/`23505`; `edited` reads `spec <> base`).
- **`.sqlx`**: scratch DB recipe `docs/hr-sandbox.md:227-236` (`CREATE DATABASE htui_sqlx` on localhost:5439, `cargo
  sqlx migrate run --source migrations`, then `cargo sqlx prepare -- --all-targets --all-features` from
  `crates/htui-store`); commit only new `query-*.json`. The compose `htui` DB is empty: never prepare against it.
- **Check**:
  ```bash
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-store --all-features -E 'binary(it)'   # whole: seed on connect
  cargo test -p htui-store --all-features --lib
  (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
  cargo clippy -p htui-store --all-targets --all-features -- -D warnings
  cargo clippy -p htui-store -- -D warnings
  cargo fmt -p htui-store --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T2 (copied into its brief).

### T3: Published file, registry tag reads and the update in `htui-agent` (after T1; parallel with T2)

- **Files**:
  - `crates/htui-agent/src/install/http.rs` (edit: one method, one struct)
  - `crates/htui-agent/src/install/component_catalogue.rs` (create), `crates/htui-agent/src/install/mod.rs` (edit:
    `pub mod component_catalogue;`; `InstallConfig.registry_hosts` + `Default`)
  - `crates/htui-agent/tests/it/catalogue_fetch.rs` (create, own responder), `crates/htui-agent/tests/it/main.rs`
    (edit)
- **Signatures**:
  ```rust
  // install/mod.rs, InstallConfig:
  /// API host → base URL (`http://127.0.0.1:<port>` under test); a host not listed is `https://<host>`.
  pub registry_hosts: BTreeMap<String, String>,          // Default: empty
  // install/http.rs:
  pub(crate) struct OciResponse { pub status: u16, pub www_authenticate: Option<String>,
      pub link: Option<String>, pub body: Vec<u8> }
  /// GET on the short client with an optional bearer and Accept; any status answers; body bounded as get_small.
  pub(crate) async fn get_oci(&self, url: &str, bearer: Option<&str>, accept: Option<&str>)
      -> Result<OciResponse, HttpError>;
  // install/component_catalogue.rs:
  pub async fn published_catalogue(installer: &Installer, url: &str) -> Result<String, String>; // UTF-8 text
  pub async fn registry_tags(installer: &Installer, image: &ImageRef) -> Result<Vec<String>, String>; // D7
  pub async fn update_component_catalogue<S: ComponentKindStore>(installer: &Installer, store: &S)
      -> Result<CatalogueUpdateReport, StoreError>;   // report types: htui_core::model::component_kind (T1)
  fn bearer_challenge(header: &str) -> Option<(String, Vec<(String, String)>)>;   // realm + params
  fn next_link(header: &str, base: &str) -> Option<String>;                       // rel="next", relative ok
  ```
  `registry_tags` resolves the base through `registry_hosts`, requests `/v2/<repo>/tags/list?n=1000`, does D7's one
  token retry (the realm is followed only when `https://` or on the resolved base's scheme and host, so under test
  the fixture points it at itself; no headers beyond the anonymous request's), follows at most 10 `next` links, and
  returns every tag in server order (filtering is the merge's). Errors are one sentence naming the image: `postgres:
  registry answered 404`, `…: no token from <realm>`, `…: refused token realm <url>`, `…: not a tag list`. No
  retries beyond the token one. `update_component_catalogue` (D9, D12): state → URL (`state.url`, else
  `PUBLISHED_CATALOGUE_URL`); none → bundled, reason "no published catalogue URL is set"; fetch error → bundled,
  reason "the published catalogue could not be read: …"; parse/validate error → bundled, reason "the published
  catalogue is not valid: …". Then for each bundled kind (current rows ∪ the file's) with a `tag_pattern`:
  `ImageRef::parse` of its first container's image → `registry_tags`; failures kept. Then
  `apply_component_catalogue`.
- **Tests first**: unit (`install/component_catalogue.rs`): `bearer_challenges_parse` (Docker Hub's and ghcr's real
  header shapes, quoted commas), `next_links_parse` (absolute, relative, absent). `catalogue_fetch.rs` (its
  responder copied from `tool_support.rs:36-235`, extended to record request headers and to answer a route `401` +
  challenge unless `authorization: Bearer <t>` is sent; the original keys routes by path with the query stripped
  (`:140-144`), so the copy keys by the full target, or each `next` page gets its own path):
  `anonymous_tags_list_answers_at_once` (mcr shape); `a_401_gets_a_token_and_one_retry` (Docker Hub shape:
  `library/postgres`, `token`); `ghcr_access_token_field_is_read`; `a_foreign_http_realm_is_refused` (an `http://`
  realm on another host than the base); `next_links_are_followed_and_capped_at_ten`;
  `a_refused_port_is_one_sentence`; `a_bad_body_is_not_a_tag_list`; `the_published_file_is_read_as_text` and
  `an_oversized_file_is_refused` (size cap). The update, over a `MemStore::demo()` (`test-support` forwards to
  `htui-core/test-support`, which turns on `demo`): `no_url_uses_the_bundled_file_and_says_so`;
  `a_published_file_with_a_new_kind_is_applied`; `an_unreachable_url_falls_back_to_bundled`;
  `an_invalid_file_falls_back_to_bundled`; `a_failing_registry_is_reported_per_kind_and_the_rest_applies` (two
  kinds, one 500, one with tags); `user_kinds_are_never_queried` (the responder's log has no request for a user
  kind's image). All offline, on `127.0.0.1`.
- **Check**:
  ```bash
  cargo test -p htui-agent --all-features --lib install::component_catalogue::
  cargo test -p htui-agent --all-features --test it -- catalogue_fetch:: install:: tool_plan:: tool_manager::
  cargo test -p htui-agent --all-features --test extensibility
  cargo clippy -p htui-agent --all-targets --all-features -- -D warnings
  cargo clippy -p htui-agent -- -D warnings
  cargo fmt -p htui-agent --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T3 (copied into its brief).

### T4: Worker requests, the serve module and the runtime arm (after T2 and T3)

- **Files**:
  - `crates/htui/src/store_worker.rs` (edit: 6 `StoreRequest` variants, their `name()` arms, 5 `StoreReply`
    variants, the or-arm in `try_serve` beside `:3312`, `UpdateComponentCatalogue` in the refusal arm `:3204` (its
    comment's "all twenty-three" `:3188` becomes twenty-four) and the loop's runtime arm `:4502`, name pins in its
    tests beside `:8342`)
  - `crates/htui/src/component_kind_settings.rs` (create: `serve`), `crates/htui/src/lib.rs` (edit: `mod`)
  - `crates/htui/src/agent_worker.rs` (edit: serve arm beside `:1627`, `catalogue_update` method, in-flight flag)
  - `crates/htui/src/testkit.rs` (edit: `UpdateComponentCatalogue` in the runtime list `:348`)
- **Requests** (name → reply): `ComponentKinds` "component_kinds" → `ComponentKinds { kinds: Vec<ComponentKind>,
  state: Option<ComponentCatalogueState> }`; `AddComponentKind { new }` "add_component_kind" →
  `ComponentKindSaved(Box<ComponentKind>)`; `EditComponentKind { id, expected, spec }` "edit_component_kind" →
  `ComponentKindSaved` on `Applied`, `ComponentKindStale(Box<ComponentKind>)` (the row as it is now) on `Stale`
  (`UpdatePersona`'s CAS arms in `persona_settings::serve`); `DeleteComponentKind { id }` "delete_component_kind" →
  `ComponentKindDeleted(ComponentKindId)`; `SetComponentCatalogueUrl { url: Option<String> }`
  "set_component_catalogue_url" → `ComponentKinds` (re-read after the write); `UpdateComponentCatalogue`
  "update_component_catalogue" → `ComponentCatalogueUpdated(Box<CatalogueUpdateReport>)` (T1's type). The first
  five: `component_kind_settings::serve` through `backend.writer()`, else `Unreachable(DATABASE_UNREACHABLE)`; a
  `Constraint` answers `Failed` with its sentence (`persona_settings.rs` shape).
- **The runtime arm** calls T3's `htui_agent::install::component_catalogue::update_component_catalogue` (the
  orchestration lives there; this task adds no update logic): `install_config()?` (refused without an installer, as
  `tool_versions`), `backend.writer()` (else `Unreachable`), one in flight (else `Failed` "an update is already
  running"), spawned as `Background::reading`, answering once even on panic: the `answering` wrapper with
  `Some(frames.answer(…))`, as `tool_paths` (`agent_worker.rs:1924-1940`) does (`tool_versions` passes `None`: its
  last word goes through `ToolRead`). The runtime holds an `InstallConfig` (`:580`), not an `Installer`: the task
  builds `Installer::new(config)` first, as `run_tool_versions` (`:4411`) does.
- **Tests first** (the update's own six tests are T3's, in `htui-agent/tests/it/catalogue_fetch.rs`):
  - `component_kind_settings.rs`: each request served on `Backend::Memory(MemStore::demo())` (`serve` takes
    `&Backend` and asks `backend.writer()`, as `persona_settings::serve` `:79`); an edit with a spent token answers
    `ComponentKindStale`; offline backend → `Unreachable`.
  - `store_worker.rs`: the six names; `try_serve_without_a_runtime_refuses_the_update_by_name` (as `:8912`).
  - `agent_worker.rs`: `a_second_update_while_one_runs_is_refused` and `the_update_answers_once`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- component_kind_settings:: store_worker:: agent_worker:: testkit::
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T4 (copied into its brief).

### T5: Settings › Catalogue and its keys (after T4)

- **Files**:
  - `crates/htui/src/ui/tabs/settings/component_catalogue.rs` (create), `settings/mod.rs` (edit: `pub mod`,
    re-export as the other sections are)
  - `crates/htui/src/app/mod.rs` (edit: `Box::new(ComponentCatalogueSection::new())` last, after Logging `:98`, with
    the "appending moves no existing section's line" comment)
  - `crates/htui/src/keys/catalogue.rs` (edit: `Context::SettingsCatalogue` in the enum, `ALL`, `name()` `:275`,
    heading `:339`, `is_view` group `:398`, `context_position` (21; later +1), the `ALL.len()` pin `:2958` 56 → 57
    with a comment line, the table test `:3896`, the view/shared test `:3954`; `Act::CatalogueUpdate` in the enum,
    its row, `ALL`, `position()` 267, `CATALOGUE.len()` `:3586` 267 → 268 with a comment line)
  - `crates/htui/src/keys/views.rs` (edit: three stacks after `LOGGING_BROWSE` `:754`, the all-stacks list
    `:1680-1690`, `DELEGATES` entry `("COMPONENT_CATALOGUE_BROWSE", &[SETTINGS_TAB_RS])`)
  - `crates/htui/src/keys/stack.rs` (edit: three `DECLARED` entries appended at the end (indexes 119-121, as MOD-166
    M3's memory stacks were), `"in Settings > Catalogue"`; `len()` `:519` 119 → 122 with a comment line; inserting
    after Logging `:273` would move the `DECLARED[n]` pins at `:500-560`)
  - `crates/htui/src/keys/load.rs` (edit: `TABLES` const `:577-581` gains `settings.catalogue` after
    `settings.logging`)
  - `crates/htui/tests/it/keys_file.rs` (edit: the table list `:244-256`)
  - `docs/htui-keys.md` (regenerated)
  - `crates/htui/tests/it/component_catalogue.rs` (create), `crates/htui/tests/it/main.rs` (edit)
  - snapshots under `crates/htui/{src,tests/it}/**/snapshots/` that draw the Settings section strip (D15)
- **Section** (`ComponentCatalogueSection`, `SectionId("component_catalogue")`, title `"Catalogue"`): state = last
  `ComponentKinds` reply, `read`, `unavailable`, cursor (0 = source row), `Mode::{Browsing, Form(…), Deleting{…},
  Updating}`, `last_report: Option<CatalogueUpdateReport>` (T1's type). `wants_requests` → `[ComponentKinds]`
  (unscoped; `on_scope_change` does nothing). Keys through D14's stacks; `U` sends `UpdateComponentCatalogue` unless
  `Updating` (then ignored); a reply or a `Failed` for `update_component_catalogue` ends `Updating` and asks
  `ComponentKinds` again. `n` (`Act::New`) opens the empty form (type `custom_image`, one container `main`, one port
  `main`); `e` on the source row opens a one-field URL form (blank = default); `e` on a kind opens D13's form; `d`
  on a user kind asks (`confirm.yes` sends `DeleteComponentKind`), on a bundled kind flashes
  `component_kind_is_bundled`. Save builds the spec, runs `spec.refusal` (error line, nothing sent), sends
  `AddComponentKind` or `EditComponentKind { id, expected, spec }` with the `updated_at` the form opened on;
  `ComponentKindStale` reloads the row into the form and says the kind changed since the form opened.
  `absorbs_failure` for its own read. Hints as `personas.rs:63-73` plus `U update`. Every word a `pub const`
  (Project types' pattern) so tests assert on them.
- **Tests first**:
  - Unit (`component_catalogue.rs`): `the_rows_group_kinds_by_type_after_the_source_row`;
    `the_source_row_reads_the_url_revision_and_age` (with/without URL, `PUBLISHED_CATALOGUE_URL` `None`);
    `u_sends_one_update_and_ignores_a_second_until_it_answers`; `the_report_line_counts_and_names_failures`;
    `the_form_refuses_an_invalid_spec_without_sending`; `d_on_a_bundled_kind_sends_nothing`;
    `a_multi_container_kind_edits_versions_only`; `a_stale_edit_reloads_the_form_and_says_so`.
  - `keys::` units: the moved pins; `settings_catalogue_update_is_u` (row, context, default).
  - `tests/it/component_catalogue.rs` (`Harness::demo()`, Settings, cycle to Catalogue): insta snapshot
    `catalogue_section` at 100×30 (the bundled kinds grouped); `n_adds_a_user_kind_and_the_list_shows_it`;
    `e_on_postgres_marks_it_edited`; `offline_the_section_says_unavailable`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- keys:: ui::tabs::settings::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D15: only strip lines + new files
  cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T5 (copied into its brief).

## Validation (after T5, the merged tree)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace -- -D warnings
bash scripts/gate.sh                        # grep the log for SIGABRT
(cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

Manual: `cargo run -p htui -- --demo`, Settings › Catalogue lists 12 kinds and `bundled only`; `U` reports the
bundled fallback (and tag failures without network); `n` adds a user kind; `e` on PostgreSQL marks it edited.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The seed on every connect moves a test that counts rows or times a connect; the test template is unseeded (`testkit.rs:160`), so every `fresh_db` connect writes the bundled kinds | Medium | T2 runs the whole `htui-store` `it` binary; the seed locks and writes only when the bundled revision is newer |
| Registry shapes differ (Docker Hub, ghcr, mcr, gcr) | Medium | one OCI flow with the challenge parsed from the header; per-kind failure, never fatal; host smoke owed |
| Builds of two versions share one database | Low | file `format` refuses a newer file (bundled fallback, says so); rows carry `spec_format`, newer ones read but never rewritten; new fields get serde defaults |
| Settings strip churn hides a regression | Medium | D15: every `.snap.new` read |
| Parallel items touch `store_worker.rs`, `catalogue.rs`, migrations | Medium | additions beside named anchors; the migration number is checked at T2 start (`ls migrations`) |

## Acceptance

- [ ] T1-T5 complete; 10 component-kind conformance cases green on MemStore and PgStore; new `.sqlx` entries
- [ ] A first connect seeds 12 bundled kinds and stamps the update time; a reconnect writes nothing
- [ ] An update adds kinds and versions, refreshes unedited bundled kinds and unedited fields of edited ones, keeps
      user kinds, reports unpublished, shadowed, conflicted, newer-format kinds and per-kind tag failures, and falls
      back to the bundled file with its reason; an edit with a spent token is `Stale`
- [ ] Settings › Catalogue lists kinds, source and "updated n days ago"; `U`/`n`/`e`/`d` work; keys doc matches
- [ ] Every kind carries what M2/M3 read (D3), no M2/M3 behaviour shipped; Validation passes

## Owed on the host

- **Fill `PUBLISHED_CATALOGUE_URL`** (mirror owner/repo, PRD Q4); push `catalogue/components.toml` to its `main`.
- **Real registries**: `U` against Docker Hub, ghcr, mcr, gcr: each patterned kind gains versions or a sentence.
- **Real use** (PRD evidence): edit the maintainer's Postgres and floci kinds; check the edits survive `U`.
- **Postgres gate on the merged tree** and the live-Qdrant suites (sandbox limits).

## Notes for M2/M3

- **Component rows snapshot their kind** (architect 4c, no M1 code): M2's `component` row copies the kind's `spec`
  and `spec_format` when added; compose, env and prepare read the copy, so updates never change a running workspace.

## Open questions

None blocks M1; each is settled here at the recommendation, named so the maintainer can override it.

- **OQ1 — Where the URL is configured.** The brief says `config.toml`; htui has none (only `box.toml`, `keys.toml`,
  `ui-state.toml`). **Recommendation: D9**, not a new per-box file format for one URL.
- **OQ2 — A bundled kind the published file drops.** **Recommendation: kept, reported "unpublished"** (D8 rule 6),
  so the wizard can still offer it; deleting when unused would be a later change to the merge only.
- **OQ3 — Registry tags for user kinds.** **Recommendation: never** (PRD: "user kinds an update never touches");
  edited bundled kinds do get them.
- **OQ4 — Services pick for Azurite and the GCP emulators** (a command line, not an env var). **Recommendation:
  LocalStack's env-var pick only; M2's wizard revisits it** (a per-choice `command` is a serde default, D3).

## Verified claims

| task | claim | verdict | evidence |
|---|---|---|---|
| T1, T4, T5 | D1: `crates/htui/src/catalogue.rs`, `StoreRequest::Catalogue`, `keys/catalogue.rs` exist; no `component_kind`/`ComponentKind*`/`ComponentCatalogue*` symbol | true | files present; `store_worker.rs:853,1824`; `git grep` for the new names empty |
| T1 | D2: `include_str!` out of crate precedent `prompt/settings.rs:1127`; `../../../../catalogue/components.toml` from `model/` reaches the repo root; `include_str!` seeds `model/agent.rs:141-145` | true | `settings.rs:1127` `../../../htui-store/migrations/…`; `agent.rs:143` `../../seeds/` resolves the same way; `agent.rs:143-145` |
| T1 | D2: TOML sketch lines joined with `;` | false → amended | probe (toml 1.1.5): `name = "x"; a = 1` → "TOML parse error at line 3, column 11"; note added |
| T1 | `publish = false` in `[workspace.package]` (`Cargo.toml:14`); `htui-core` has no `toml` dep; workspace `toml = "1.1"` (`:105`), 1.1 in the lock; `regex` is an `htui-core` dependency | true | `Cargo.toml:14`; `htui-core/Cargo.toml` deps; `Cargo.toml:105`; `Cargo.lock:6854-6855` 1.1.5; `htui-core/Cargo.toml` `regex = { workspace = true }` |
| T1 | no `catalogue/` directory at the repo root | true | `ls catalogue`: no such file |
| T1 | `id_newtype!` (`ids.rs:15`), `DraftId` `:147` | true | macro defined `:15`, invoked `:77`, `DraftId` `:147` |
| T1 | `store/mod.rs` `pub mod draft` `:7`, re-export `:21` | true | `git show HEAD:…/store/mod.rs` lines 7, 21 |
| T1 | `mem.rs` `mod draft;` `:215`, `struct State` `:324`; `MemStore::demo`/`from_demo` `:593` | true; false → amended | `mem.rs:215,324`; `demo` `:593`, `from_demo` `:622` (`#[cfg(feature = "demo")]`) |
| T1 | `mem/draft.rs:26` uses `self.now()` | true | `mem/draft.rs:26` |
| T1 | `draft_store.rs` runner shape (`run_all_drafts` over `MemStore::demo()` + count/unique pin) | true | `htui-core/tests/it/draft_store.rs:9-26` |
| T1 | `htui-core/tests/it/main.rs` wires `mod` lines (`draft_store`, `mem_store`) | true | `tests/it/main.rs:2,4` |
| T1, T2 | Trait shape `fn … -> impl Future<…> + Send`, impls `async fn` | true | `store/draft.rs:11,41-73`; `mem/draft.rs:24-26` |
| T1 | serde `flatten` disables `deny_unknown_fields` | false → amended | probe: flattened inner struct with `deny_unknown_fields` still refuses `bogus`, but at line 1 col 1 with no expected list; reason reworded |
| T1 | `pub const PUBLISHED_CATALOGUE_URL: Option<&str> = None` compiles | true | probe on 1.98.1: compiles, prints `None` |
| T2 | Pattern: `pg/draft.rs:247`, `writer.rs:2534`, `pg_drafts.rs:128` | true | `impl DraftStore for PgStore` `:247`; `for Writer` `:2534`; `run_draft_case` `:128` |
| T2 | Pattern: `seed_if_empty_as` `pg/mod.rs:420-603`, `bootstrap` `:823-836`; `bootstrap` `pg/mod.rs:827-836` calls `seed_if_empty` first | false → amended | `seed_if_empty` `:420`, `seed_if_empty_as` `:468-607`, `bootstrap` `:827-838`; `LOCK TABLE app_user` `:471`; `:827-838`; first statement `:828` |
| T2 | latest migration `0052_subgraph_nodes.sql` | true | `ls migrations` tail |
| T2 | read-only connects do not bootstrap (`read_only_pg.rs:38-46`) | true | bootstrap callers `pg/mod.rs:269,308,406`; `read_only_pg.rs:2-3,46-51` |
| T2 | `pg/mod.rs` declares `mod draft` | true | `pg/mod.rs:10` |
| T2 | `Writer` = `Memory(MemStore)` or `Online(PgStore)`, `DraftStore` forwarded `:2534` | true | `writer.rs:70-75,2534` |
| T2 | `TABLES` `:44`; applied list `:156`; `htui-store/tests/it/main.rs` wires by `mod` | true | `migrations.rs:44,156`; `main.rs:13` `mod pg_drafts;` |
| T2 | migrations.rs pins: `Pending(52)` `:4784,4885`; `MigrationsPending(52)` `:4894,4917`; `52` `:5069`; `run_to(52)` `:12010`; migrations.rs pin list complete | true; false → amended | each line read; missed `TABLES.len() == 65` `:199` and its messages `:223`, `:237` |
| T2 | connect.rs `Pending(52)` `:140,241`; connect.rs pin list complete | true; false → amended | lines read; missed `pending, 52` `:155` |
| T2 | `pg_criteria.rs` `TABLES` `:3944` is `DeleteReach`'s, workspace-reached only | true | `pg_criteria.rs:3931-3978` |
| T2 | `MIRRORED_TABLES` `cache/mod.rs:59`; `connection__confirm` snapshot | true | `cache/mod.rs:59`; `htui/tests/it/snapshots/it__connection__confirm.snap` |
| T2 | `public_tables` compares before/after, not a fixed number | false → amended | `migrations.rs:4903,4929` pin `1`/`0` (headless applies nothing, so no move); `read_only_pg.rs:168-179` before/after |
| T2 | `pg_drafts.rs:128` uses a `fresh_db` per case | false → amended | it loops `demo_db` (`:121-131`); `fresh_db` `testkit.rs:302` kept, citation fixed |
| T2 | `.sqlx` recipe `docs/hr-sandbox.md:227-236`; `cargo sqlx` present | true | recipe `:226-236`; `sqlx-cli-sqlx 0.9.0` |
| T3 | `install/http.rs` is the only `htui-agent` file naming `reqwest` | false → amended | also `tests/it/install.rs:48`; only `src` file (D12 too) |
| T3 | `get_small` `:144` `pub(crate)`; `REGISTRY_MAX_BYTES` 4 MiB | true | `http.rs:144`, `:30` |
| T3 | `InstallConfig` `install/mod.rs:101` derives `Debug, Clone, PartialEq, Eq` | true | `mod.rs:100-101` |
| T3 | every construction outside `Default`/`new` uses `..` | true | `agent_worker.rs:13026`, `htui/tests/it/install.rs:828`, `tool_plan.rs:172`, `tool_manager.rs:203`; `new` uses `..Self::default()` `:159` |
| T3 | `Installer::config()` `:204`; `http` field reachable from a child module | true | `mod.rs:187,204`; `pub(crate) fn http()` `:209` |
| T3 | `tool_support.rs` `Fixture` routes by path, records request lines only; copied per file | true | `:72-129`; query stripped `:140-144` (note added to T3 tests); header `:5-9` |
| T3 | no `wiremock`/`httpmock`/`mockito` | true | absent from `Cargo.lock` and every `Cargo.toml` |
| T3 | `htui-agent` depends on `htui-core` (for `ImageRef`) | true | `htui-agent/Cargo.toml:18` |
| T4 | `StoreRequest::name` arms `~1774-1797` | true | `store_worker.rs:1773-1802` |
| T4 | `try_serve` `:3149`, refusal arm `:3184-3215`, persona or-arm `:3312-3316`, loop runtime arm `:4490-4523` | true | lines read; refusal comment count "twenty-three" `:3188` added to T4 |
| T4 | `answer_from_own_task` `:3845` | false → amended | `:3848` |
| T4 | `ToolVersions` arm `agent_worker.rs:1627`; `tool_versions` spawn + `Background::reading` + `answering`; `install_config` `:2604` | true | `:1627,2553-2592,2604`; it passes `answering(…, None)`; T4 now cites `tool_paths` `:1924-1940` for `Some(answer)` |
| T4 | `testkit.rs:335-360` routes runtime requests (`:348`) | true | `testkit.rs:332-365` |
| T4 | `persona_settings.rs:85-110` serves through the writer | false → amended | `serve` `:79`, writer `:80-82`; `:79-110` |
| T4 | `htui::lib.rs` declares crate modules | true | `lib.rs:16,35` |
| T4 | `Writer::Memory` constructible in `htui` unit tests | true | `pub enum Writer` `writer.rs:70`; serve tests use `Backend::Memory` (`backend.rs:69-71`), T4 test text fixed |
| T4 | `htui` depends on `htui-agent`, `htui-store`, `htui-core` | true | `htui/Cargo.toml:29,36,48` |
| T4 | `try_serve_without_a_runtime_refuses_all_four_by_name` `:8912`; name pins `:8342` | true | `store_worker.rs:8912,8341` |
| T4 | other exhaustive `StoreRequest`/`StoreReply` matches found by `cargo check` | true | no-wildcard matches (`store_worker.rs:3189`, `testkit.rs`) fail to compile on a new variant |
| T5 | sections registered `app/mod.rs:72-99`, Logging last `:96` | false → amended | Logging `:98` (D13, T5) |
| T5 | `SettingsSection` methods as `project_types.rs` | true | `project_types.rs:138-207` |
| T5 | `personas.rs`: `kit::form::{Form, Value}`, `PERSONAS_FORM/DELETE`, hints `:63-73`, acts `:548-600` | true | `personas.rs:47,63-73,522-525,548-600` |
| T5 | D13 `N` new user kind | false → amended | `Act::New` is `common.new` `["n"]` (`catalogue.rs:1331`); D14 adds no act; `n` in D13, T5, Manual, Acceptance |
| T5 | `Context::SettingsLogging => 20` … `Answer => 55` (`:2893-2950`); `name()` `:274`, heading `:338`, `is_view` `:397` | true; false → amended | `catalogue.rs:2893,2915,2950`; `:275`, `:339`, `:398` |
| T5 | `ALL.len() == 56` `:2958`; `CATALOGUE.len() == 267` `:3586`; last `MemoryFacts => 266` | true | `catalogue.rs:2958,3586,3538` |
| T5 | `U` bound only by `graph_editor.redo` `:1743` | true | sole `"U"` in `keys/` |
| T5 | `SETTINGS` `views.rs:67`, `PERSONAS_*` `:658-694`, `LOGGING_BROWSE` `:746-754`, all-stacks `:1680-1690`, `DELEGATES` `:1758` | true | `views.rs:67,658,671,687,746,1680-1690,1759` |
| T5 | `DECLARED` 119 `stack.rs:519`, Logging `:273`; three entries after it move only `len()` | false → amended | index pins `DECLARED[101..=118]` `:500-560` would move +3; plan now appends at the end |
| T5 | load.rs `TABLES` `:577`; `keys_file.rs:244-256`; keys doc pin `:817-825` | true | lines read; `--print-keys --default-keys` parses (`cli.rs:602`) |
| T5 | `htui/tests/it/main.rs` wires `mod` lines | true | `main.rs:1-33` |
| T1 | htui has no `config.toml` (OQ1) | true | only `box.toml`/`keys.toml`/`ui-state.toml` constants; `config.toml` appears only as test data in `htui-orch` |
| T1, T3 | Registry behaviour (Docker Hub/ghcr/mcr/gcr challenge and tag shapes, floci images, `emulators` tag) | unverifiable | no network in the sandbox; owed on the host (plan § Owed) |
| T1, T2, T4 | `CasOutcome<T>` (`Applied`/`Stale`) `store/traits.rs:6082`; `update_persona`'s order NotFound → Stale (even with bad input) → Constraint `:1538` | true | lines read at the fold (2026-11-19) |
| T1 | `serde_json` is an `htui-core` dependency | true | `htui-core/Cargo.toml:20` |
| T1 | D5: `DraftStore` is a supertrait of `WorkerStore` | true | `htui-core/src/store/worker.rs:40` module doc; implementor anchors (`:1097`, `htui-store/src/worker.rs:128,931`) are the architect's, not re-read |
| T1 | D9: the Qdrant URL is `app_setting` key `qdrant_url` | true | `htui-core/src/qdrant.rs:10` `QDRANT_URL_KEY` |
| T2 | the test template database is unseeded (`testkit.rs:160`); `raise_target` `pg/mod.rs:1120` | true | `testkit.rs:159-161` "Nothing is seeded"; `pg/mod.rs:1120` |
| T3 | `htui-agent`'s `test-support` forwards to `htui-core/test-support` (`= ["demo"]`), so `MemStore::demo()` is in reach | true | `htui-agent/Cargo.toml:15`; `htui-core/Cargo.toml` `[features]` |
| T4 | `persona_settings::serve` maps `Stale`/`NotFound`/`Constraint` to `PersonaWrite::Stale`/`Gone`/`Failed` | true | `persona_settings.rs:79-106` |
