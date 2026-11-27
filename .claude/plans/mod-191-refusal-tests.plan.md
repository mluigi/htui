# MOD-191 — three htui refusal tests seed a repo before sending an unknown one

Routed: plan path (C3 only, resolved below). Shape: agents (config `implementer=sonnet` rules out inline).

## Decision (resolves the item's open question)

The order is right, the fixtures are what changed meaning. `MOD-145 P19` (`e98fc9f81`) made
`item_spec::path_refusal` refuse every entry of a repo-less project before the qualifier rule, and
`htui-core`'s `with_no_repos_every_entry_is_refused` pins that order. The demo fixture has never
seeded a repo (`MemStore::from_demo` starts `repos: HashMap::new()`; `item_writes` tests say
"A15: the demo has no repos"), so before P19 the three tests reached the unknown-repo rule by
accident of order. Their intent (D4: an entry naming a repo that is not the project's is refused
*by name*) needs a project that has a repo. Fix: each test adds a primary repo `htui` to
`ids::PROJECT_HTUI` first, the way `item_writes::tests::with_repos`, `prompt_preview::add_repo` and
`runs_pg` already do. No product code changes. The no-repos refusal stays covered by the core unit
test.

## T1 — seed a repo in the three refusal tests

- **Depends on**: none
- **Files**: `crates/htui/src/ui/tabs/backlog/item_form.rs`, `crates/htui/tests/it/backlog.rs`,
  `crates/htui/tests/it/item_writes_pg.rs`
- Change, in each test, before the form opens / the request is sent: `create_repo(NewRepo { id:
  RepoId::new(), project_id: ids::PROJECT_HTUI, name: "htui".into(), remote_url: None,
  default_branch: Some("main".into()), is_primary: true, vcs: htui_core::model::Vcs::Git })`.
  - `item_form.rs` `a_bad_path_is_refused_by_name_before_anything_is_sent`: it uses `new_form()`
    (demo store, no repo). Build the form from a `MemStore::demo()` that has the repo instead
    (`create_repo` on the store, then `ItemForm::open_new(context(&store, ids::PROJECT_HTUI, None)
    .await, &projects(), None)`). Do not change `new_form()` itself: ~35 other tests use it.
    `WriteStore as _` is already imported in the test module; add `NewRepo`, `RepoId` to its
    `htui_core::model` import if absent.
  - `tests/it/backlog.rs` `an_unknown_repo_in_touched_paths_is_refused_by_name`: create the repo on
    `store` right after `MemStore::demo()`, before `backlog_over`. Add `NewRepo`, `RepoId` to the
    `htui_core::model` import.
  - `tests/it/item_writes_pg.rs` `a_spec_refusal_writes_nothing_on_postgres`: create the repo on
    `stack.db.store` (a `PgStore`; `WriteStore as _` is imported) after `Stack::new`. Add `NewRepo`,
    `RepoId` to the import.
- Tighten each assertion to the exact sentence the core test pins, so a future rule reorder fails
  loudly: the notice/message contains ``names `nope`, which is not a repo of this project``.
  Update each test's doc comment to say it seeds a repo because the demo has none (MOD-145 P19
  refuses a repo-less project first). Requirement: cite the D4 tag already in the doc comments.
- **Check**:
  `cargo test -p htui --all-features --lib -- item_form::tests::a_bad_path_is_refused_by_name_before_anything_is_sent`,
  `cargo test -p htui --all-features --test it -- backlog::an_unknown_repo_in_touched_paths_is_refused_by_name item_writes_pg::a_spec_refusal_writes_nothing_on_postgres`
  (source the repo `.env` first so the Postgres case runs instead of skipping).

```context
crates/htui/src/ui/tabs/backlog/item_form.rs :: L1306-1325, L1345-1385, L1595-1607
crates/htui/tests/it/backlog.rs :: L28-43, L3071-3087
crates/htui/tests/it/item_writes_pg.rs :: L17-52, L246-270
crates/htui/src/item_writes.rs :: L651-667
```

## Verified claims

Checked on the session model while routing (the claims are few and were read directly; no
separate fact-check agent).

| claim | verdict | evidence |
|---|---|---|
| The no-repos refusal runs before the qualifier rule, on purpose | true | `item_spec.rs:363-366` (`MOD-145 P19`), pinned by `with_no_repos_every_entry_is_refused` |
| It entered in MOD-145 | true | `git log -S` → `e98fc9f81 feat(core): MOD-145 T4 touched paths refuse on a repo-less project` |
| The demo seeds no repos | true | `store/mem/handle.rs` `from_demo`: `repos: HashMap::new()`; `item_writes.rs:651` "A15: the demo has no repos" |
| The form reads repos from the store at open | true | `item_writes.rs:579` `catalogue`: `writer.repos(project)` |
| Tests already seed repos through `create_repo(NewRepo{..})` | true | `item_writes.rs:651-667`, `tests/it/prompt_preview.rs:233`, `tests/it/runs_pg.rs:396` (on `PgStore`) |
| All three fail only on the message | true | `gate.log` 3281, 4447, 5189: the refusal is the no-repos sentence |
| One task, three files, one crate | true | file list above |
