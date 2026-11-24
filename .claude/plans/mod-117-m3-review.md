# MOD-117 M3 — review findings and fix round

Range reviewed: `456ef09e..5d89ddb6` (the lane's end) (17 commits, 73 files, +11,368/−312), by three `rust-reviewer`
instances (A: htui-core/htui-secrets/htui-store; B: htui-orch/htui-agent/htui-worker/htui-mcp; C: htui). Full gate on
that tip: PASSED (11,217/11,217, 0 flaky, slow sweep 1/1). Plan: `.claude/plans/mod-117-m3-start-stop-runs.plan.md`.

## Maintainer decisions (2026-11-24, binding)

- **R-D1 (A-H1, A-M1) — keyring home, Infisical copies.** Every component password's **home is the OS keyring**
  (`component-password/<workspace uuid>/<service>`, ids and frozen service names, never slugs), for every instance:
  the workspace's, a bound project's own instance and a project-only one alike. Infisical holds **only copies**
  (`password.project_var` in each bound user's folder), rewritten by every sync at the current folder, so a rename
  only moves the copies (old copies stay: never delete, OQ7). Ensure (start, bring-up, sync): read the keyring home →
  empty → adopt the first copy found in the bound users' folders (position order) → else generate and store. A failed
  read (keyring unreadable, Infisical unreachable while looking for a copy) refuses, never generates over an unknown.
  The Infisical folder gains the workspace id8 so two workspaces never share one:
  `infisical_folder = "/<compose_word(workspace slug)>-<workspace id8>/<M2 env_file_names word of the project>"`
  (e.g. `/platform-a1b2c3d4/api`). Amends plan D5 (Home) and D6 (folder). Cost accepted: a box without a keyring
  cannot start a component that has a password; the refusal names the keyring.
- **R-D2 (B-M1) — retry passing failures.** `ComponentOps::bring_up` returns a typed error
  `BringUpError { Refused(String), Unavailable(String) }`. `Refused` (port in use, unhealthy / did not come up, no
  docker installed, no compose, a write refused, no folder) fails the run as today (`components_refusal`).
  `Unavailable` (docker daemon unreachable, a compose/docker timeout, keyring not readable, Infisical unreachable)
  does **not** end the run: the walk returns an `EngineError` that the runtime's back-off retries, the run stays
  `running` under its lease, nothing is cancelled or cleaned, and the next resume tries again. On the accept path an
  `Unavailable` is the same no-write `EngineError::Components` refusal as today (retryable by design). Amends D9.

## Findings and what the fix round does

### Area A (task RA)

- **A-H1/A-M1** — R-D1: `instance::infisical_folder` takes the workspace id and appends `-<id8>` to the workspace
  segment; its unit test `infisical_folders_use_compose_words` updated plus a new
  `two_workspaces_with_one_word_get_two_folders` and `a_rename_moves_only_the_folder_word` (documents that the folder
  follows slugs; the home does not). Doc comments of `Instance`/D5 text in `instance.rs` that say "Infisical home"
  change to "copy".
- **A-L1** — `fake::FakeSecretProvider::write_values`: return `WriteReport::default()` before touching the store when
  `values.is_empty()`; assert it in `the_fake_reports_created_updated_unchanged`.
- **A-L2** — `htui-secrets` `write_inner`/`map_write_status`: a 400 "already exist(s)" on a secret `POST` (create race)
  re-reads the folder's own value: equal → counted `unchanged`; different → a distinct error saying another writer
  created the key and a retry adopts it (no value in it). Never fall back to `PATCH`. Test
  `a_create_race_with_an_equal_value_is_unchanged`, `a_create_race_with_another_value_is_refused_without_the_value`.
- **A-L3** — `a_refused_token_logs_in_once_and_retries_the_write` gains the two missing paths: a 401 on the
  own-values list `GET` then success; a 401 on the first folder `POST` then a `TokenError` on the secret `POST` → ends
  `Protocol` with exactly two logins.

### Area B (task RB)

- **B-M1** — R-D2: `BringUpError` in `htui_orch::components` (with `Display` = its sentence, no value), `ComponentOps`
  returns it; `FakeComponentOps` scripts either; `components_ready` maps `Refused` → today's refusal, `Unavailable` →
  a new `EngineError` variant (or an existing back-off one — follow how `backs_off` classifies) so `run_to_rest`
  neither ends nor cleans the run. `htui`'s `LocalComponents` must compile against the new signature: map its
  failures **minimally** (everything `Refused`) — RC classifies them. Tests: `an_unavailable_bring_up_leaves_the_run_running`
  (resume after a gate answer: run still `running`, no row cancelled, no cleanup, a second walk brings up),
  `a_refused_bring_up_still_fails_the_run`, accept path unchanged. Update
  `a_walk_top_failure_on_a_resumed_walk_cleans_up` to use `Refused`.
- **B-L1** — `components_ready`: when a layer is bound, compare its project with `row.project_id` **before** the
  `is_driven()` early return; a mismatch is `EngineError::Secrets(FOREIGN_PROJECT)`; `component_env()` stays as is.
  Reword the doc comment to the true reason (a `RunSecrets` is single-project per walk; empty layers are not bound so a
  harness may reuse one `RunSecrets`). Test `a_bound_layer_of_another_project_is_refused_even_for_a_driven_run`.
- **B-L2** — race the boxed `bring_up` against the run's cancel signal (`select!`); cancel → `EngineError::Cancelled`.
  Test `a_cancel_during_bring_up_cancels_cleanly` (FakeComponentOps that pends; real time, no child).
- **B-L3** — `SystemCompose::cli`: cache only a successful locate; an `Err` is re-located on the next call. Unit test.
- **B-L4** — split a cheap `has_instances` read (set + `project_instances`) for the prepare refusal and
  `warn_driven_components`; `run_instances` (members, folder row) stays for `components_ready`.
- **B-L5** — `ComposeTarget::of` and `ps_call`'s `is_dir`/`is_file` via `tokio::fs::metadata` (or computed under the
  host's `spawn_blocking`).

### Area C (task RC)

- **R-D1 in the host** — `ComponentHost::ensure_password`: keyring home for every instance; adopt a copy from the
  bound users' folders, else generate; Infisical only receives copies through `sync_secrets` (and the copy for the
  owner when it is bound). Update the T5a tests that assume an Infisical home
  (`a_bound_projects_own_instance_keeps_its_password_in_infisical` → `..._keeps_a_copy_in_infisical_and_its_home_in_the_keyring`,
  plus `a_rename_keeps_the_password` — rename the workspace slug between two starts: same password, new folder gets
  the copy).
- **R-D2 in the host** — `LocalComponents::bring_up` classifies: docker unreachable / timeout / keyring unreadable /
  Infisical unreachable → `Unavailable`; the rest → `Refused`. Test per class.
- **C-M1** — `sync_secrets` holds `compose_lock(workspace)` around its `ensure_password` loop per workspace; the
  keyring write is create-only (re-read under the lock; a value that appeared meanwhile wins and is returned). Test
  `a_sync_and_a_start_agree_on_one_password` (gated `ComposeCli`, real time).
- **C-L1** — a port-check seam on `ComponentHost` (and use M2's existing `bound_with` seam in `serve_with`'s `Ops`) so
  unit tests use a fake check; keep one real-bind test per refusal sentence.
- **C-L2** — `Retire` carries the workspace id; `retire` takes `compose_lock(workspace)` around `remove_labelled`.
- **C-L3** — absorb only the refusal sentences (`COMPONENTS_OFF`, "no agent runtime in this build") for
  `sync_component_secrets`; any other failure goes to the status line.
- **C-L4** — split `component_task` into a writer-taking form and a writer-less form (retire); the four `expect`s and
  the bool go.
- **C-L5** — `HINT_PROJECT` at 100 columns shows `Space start/stop` (drop or shorten lower-value pairs); snapshot read
  and accepted.
- **C-L6** — a retire reply with nothing removed and no failure says nothing (files line stays).

## Not changed

- None deferred: every finding above is applied in the fix round.
