//! The tools half of the store conformance suite (MOD-128 M1, plan D5-D8): the cases every
//! [`BundleStore`] shows, written against no concrete store, as
//! `store::component_kind::conformance`'s are. `MemStore` runs them in `htui-core`'s
//! `bundle_store` tests, `PgStore` and `Writer` in `htui-store`'s.
//!
//! The factory hands each case a demo store, seeded or not: every case first seeds the bundled
//! catalogue, which is idempotent. Every name a case reads comes from [`bundled`]; the one entry
//! no catalogue has is built here, from neutral words (`fifth`), to show a new entry costs no
//! code.

use core::future::Future;

use chrono::TimeDelta;

use crate::fixtures::ids;
use crate::model::bundle::{bundled, effective};
use crate::model::{Activation, Attachment, BindingChange};
use crate::model::{
    BindingKey, BindingRef, BlockedPart, BundleCatalogue, BundleDefault, BundleEntry, BundlePart,
    BundlePartKind, BundleRole, BundleSeedReport, BundleSwitch, Hygiene, McpServer, McpServerId,
    McpServerPatch, McpTransport, NewMcpServer, PartServer, ProjectId, ReadyProbe, StateSource,
    StoredBundle, VersionRange,
};
use crate::store::{
    BindingHome, BundleStore, CasOutcome, StoreError, WriteStore, bundle_part_never_attaches,
    bundle_part_never_deletes, bundle_part_never_edits, bundle_part_not_switchable,
};

/// The tools cases (MOD-128 M1 plan D5-D8), in run order. A name never changes.
///
/// A list of its own, bound to [`BundleStore`] and [`WriteStore`]: only `MemStore`, `PgStore`
/// and `Writer` implement the first. Cases write, so [`run_all_bundles`] builds a fresh store
/// per case.
pub const BUNDLE_CASES: [&str; 11] = [
    "a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked",
    "a_second_seed_writes_nothing",
    "a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing",
    "a_users_server_holding_a_part_name_blocks_that_part_only",
    "an_owned_server_refuses_delete_edit_and_attach",
    "a_switch_is_per_project_and_clearing_it_restores_the_default",
    "a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found",
    "switches_list_in_project_entry_part_order",
    "deleting_a_project_drops_its_switches",
    "a_fifth_entry_needs_no_code",
    "a_dropped_part_is_unlinked_deleted_and_its_switches_go",
];

/// Runs one [`BUNDLE_CASES`] case by name against a demo store. Every arm is boxed, as
/// `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_bundle_case<S>(name: &str, store: &S)
where
    S: BundleStore + WriteStore,
{
    match name {
        "a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked" => {
            Box::pin(a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked(store)).await;
        }
        "a_second_seed_writes_nothing" => {
            Box::pin(a_second_seed_writes_nothing(store)).await;
        }
        "a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing" => {
            Box::pin(a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing(store))
                .await;
        }
        "a_users_server_holding_a_part_name_blocks_that_part_only" => {
            Box::pin(a_users_server_holding_a_part_name_blocks_that_part_only(
                store,
            ))
            .await;
        }
        "an_owned_server_refuses_delete_edit_and_attach" => {
            Box::pin(an_owned_server_refuses_delete_edit_and_attach(store)).await;
        }
        "a_switch_is_per_project_and_clearing_it_restores_the_default" => {
            Box::pin(a_switch_is_per_project_and_clearing_it_restores_the_default(store)).await;
        }
        "a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found" => {
            Box::pin(a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found(store))
                .await;
        }
        "switches_list_in_project_entry_part_order" => {
            Box::pin(switches_list_in_project_entry_part_order(store)).await;
        }
        "deleting_a_project_drops_its_switches" => {
            Box::pin(deleting_a_project_drops_its_switches(store)).await;
        }
        "a_fifth_entry_needs_no_code" => {
            Box::pin(a_fifth_entry_needs_no_code(store)).await;
        }
        "a_dropped_part_is_unlinked_deleted_and_its_switches_go" => {
            Box::pin(a_dropped_part_is_unlinked_deleted_and_its_switches_go(
                store,
            ))
            .await;
        }
        other => panic!("unknown bundle case `{other}`; BUNDLE_CASES and run_bundle_case disagree"),
    }
}

/// Runs every case in [`BUNDLE_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_bundles<S, F, Fut>(make: F)
where
    S: BundleStore + WriteStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in BUNDLE_CASES {
        run_bundle_case(name, &make().await).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// The test entry's key: no catalogue has it.
const FIFTH: &str = "fifth";
/// The test entry's switchable part, on by default.
const FIFTH_MCP: (&str, &str) = ("mcp", "fifth-mcp");
/// The test entry's second switchable part, off by default.
const FIFTH_EXTRA: (&str, &str) = ("extra", "fifth-extra");
/// The test entry's observed part.
const FIFTH_BINARY: &str = "binary";

/// A stdio server of the test entry.
fn fifth_server(name: &str) -> PartServer {
    PartServer {
        name: name.to_owned(),
        description: "A fifth tool for the conformance cases".to_owned(),
        command: "fifth".to_owned(),
        args: vec!["serve".to_owned()],
        env: Vec::new(),
    }
}

/// An entry no catalogue has, built in code: off by default, two `mcp_server` parts (the second
/// off by default) and one observed part.
fn fifth_entry() -> BundleEntry {
    BundleEntry {
        name: "Fifth".to_owned(),
        description: "A tool the catalogue gained without a code change".to_owned(),
        roles: vec![BundleRole::Compressor],
        mandatory_reader: false,
        default: BundleDefault::Off,
        install: None,
        languages: vec!["rust".to_owned()],
        version: VersionRange {
            min: "1.0.0".to_owned(),
            below: None,
        },
        preset: None,
        expected_tools: Vec::new(),
        edit_tools: Vec::new(),
        excerpt: None,
        hygiene: Hygiene::default(),
        parts: vec![
            BundlePart {
                key: FIFTH_MCP.0.to_owned(),
                default: true,
                kind: BundlePartKind::McpServer {
                    server: fifth_server(FIFTH_MCP.1),
                },
            },
            BundlePart {
                key: FIFTH_EXTRA.0.to_owned(),
                default: false,
                kind: BundlePartKind::McpServer {
                    server: fifth_server(FIFTH_EXTRA.1),
                },
            },
            BundlePart {
                key: FIFTH_BINARY.to_owned(),
                default: true,
                kind: BundlePartKind::Binary {
                    probe: FIFTH.to_owned(),
                },
            },
        ],
        ready: ReadyProbe {
            binary: FIFTH_BINARY.to_owned(),
            daemon: None,
            llm: None,
        },
    }
}

/// The bundled catalogue with the test entry added.
fn with_fifth() -> BundleCatalogue {
    let mut catalogue = bundled().clone();
    catalogue.entries.insert(FIFTH.to_owned(), fifth_entry());
    catalogue
}

/// Seeds `catalogue` as the demo user, or panics naming the case.
async fn seed<S: BundleStore>(
    case: &str,
    store: &S,
    catalogue: &BundleCatalogue,
) -> BundleSeedReport {
    store
        .seed_bundles(catalogue, ids::USER)
        .await
        .unwrap_or_else(|error| panic!("{case}: seed: {error:?}"))
}

/// Seeds the bundled catalogue, which every case starts with: a no-op on a seeded store.
async fn seeded<S: BundleStore>(case: &str, store: &S) {
    seed(case, store, bundled()).await;
}

async fn entries<S: BundleStore>(case: &str, store: &S) -> Vec<StoredBundle> {
    store
        .bundle_entries()
        .await
        .unwrap_or_else(|error| panic!("{case}: bundle_entries: {error:?}"))
}

async fn servers<S: WriteStore>(case: &str, store: &S) -> Vec<McpServer> {
    store
        .mcp_servers()
        .await
        .unwrap_or_else(|error| panic!("{case}: mcp_servers: {error:?}"))
}

async fn switches<S: BundleStore>(
    case: &str,
    store: &S,
    projects: &[ProjectId],
) -> Vec<BundleSwitch> {
    store
        .bundle_switches(projects)
        .await
        .unwrap_or_else(|error| panic!("{case}: bundle_switches: {error:?}"))
}

async fn set<S: BundleStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    entry: &str,
    part: Option<&str>,
    enabled: Option<bool>,
) {
    store
        .set_bundle_switch(project, entry, part, enabled)
        .await
        .unwrap_or_else(|error| {
            panic!("{case}: switch {entry}/{part:?} to {enabled:?}: {error:?}")
        });
}

/// The row `entry`'s `part` owns, from the stored links and the server list.
async fn owned<S: BundleStore + WriteStore>(
    case: &str,
    store: &S,
    entry: &str,
    part: &str,
) -> McpServer {
    let id = entries(case, store)
        .await
        .into_iter()
        .find(|stored| stored.key == entry)
        .and_then(|stored| stored.parts.into_iter().find(|link| link.part == part))
        .map(|link| link.server)
        .unwrap_or_else(|| panic!("{case}: `{entry}`'s `{part}` is linked"));
    servers(case, store)
        .await
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{case}: the row `{entry}`'s `{part}` owns is listed"))
}

/// The first bundled entry with an `mcp_server` part, and that part.
fn first_mcp_part() -> (&'static str, &'static BundlePart) {
    bundled()
        .entries
        .iter()
        .find_map(|(key, entry)| {
            entry
                .parts
                .iter()
                .find(|part| part.switchable())
                .map(|part| (key.as_str(), part))
        })
        .expect("the bundled catalogue has an mcp_server part")
}

/// The first bundled entry with an observed part, and that part's key.
fn first_observed_part() -> (&'static str, &'static str) {
    bundled()
        .entries
        .iter()
        .find_map(|(key, entry)| {
            entry
                .parts
                .iter()
                .find(|part| !part.switchable())
                .map(|part| (key.as_str(), part.key.as_str()))
        })
        .expect("the bundled catalogue has an observed part")
}

/// The bundled entry on by default for a coding project.
fn coding_entry() -> &'static str {
    bundled()
        .entries
        .iter()
        .find(|(_, entry)| entry.default == BundleDefault::Coding)
        .map(|(key, _)| key.as_str())
        .expect("the bundled catalogue has an entry on for coding projects")
}

/// Every home a `toolbox_binding` row of the demo can sit at.
fn every_home() -> [BindingHome; 6] {
    [
        BindingHome::Global,
        BindingHome::Workspace(ids::WORKSPACE_PLATFORM),
        BindingHome::Workspace(ids::WORKSPACE_GRAPHICS),
        BindingHome::Project(ids::PROJECT_HTUI),
        BindingHome::Project(ids::PROJECT_AGY),
        BindingHome::Project(ids::PROJECT_VULKAN),
    ]
}

/// Asserts no `toolbox_binding` row names `server`.
async fn unattached<S: WriteStore>(case: &str, store: &S, server: McpServerId) {
    for home in every_home() {
        let rows = store
            .skill_bindings(home)
            .await
            .unwrap_or_else(|error| panic!("{case}: skill_bindings({home:?}): {error:?}"));
        assert!(
            rows.iter()
                .all(|row| row.target != BindingRef::McpServer(server)),
            "{case}: no attachment names an owned server ({home:?})"
        );
    }
}

/// A switch row.
fn switch(project: ProjectId, entry: &str, part: Option<&str>, enabled: bool) -> BundleSwitch {
    BundleSwitch {
        project,
        entry: entry.to_owned(),
        part: part.map(str::to_owned),
        enabled,
    }
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// Plan D5: one stored entry per catalogue entry at its revision, one link per `mcp_server`
/// part whose row is the part's definition; observed parts have no row; no attachment names an
/// owned row.
async fn a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked";
    seeded(CASE, store).await;
    let stored = entries(CASE, store).await;
    let rows = servers(CASE, store).await;
    let keys: Vec<&str> = stored.iter().map(|entry| entry.key.as_str()).collect();
    let expected: Vec<&str> = bundled().entries.keys().map(String::as_str).collect();
    assert_eq!(
        keys, expected,
        "{CASE}: one stored entry per catalogue entry, in key order"
    );
    for at in &stored {
        let entry = &bundled().entries[&at.key];
        assert_eq!(
            at.revision,
            bundled().revision,
            "{CASE}: `{}`'s revision",
            at.key
        );
        let mut switchable: Vec<&BundlePart> = entry
            .parts
            .iter()
            .filter(|part| part.switchable())
            .collect();
        switchable.sort_by(|left, right| left.key.cmp(&right.key));
        let linked: Vec<&str> = at.parts.iter().map(|link| link.part.as_str()).collect();
        let parts: Vec<&str> = switchable.iter().map(|part| part.key.as_str()).collect();
        assert_eq!(
            linked, parts,
            "{CASE}: `{}` links exactly its mcp_server parts, in part key order; observed parts \
             have no row",
            at.key
        );
        for (link, part) in at.parts.iter().zip(&switchable) {
            let definition = part.server().expect("a switchable part has a server");
            let row = rows
                .iter()
                .find(|row| row.id == link.server)
                .unwrap_or_else(|| panic!("{CASE}: `{}`'s `{}` row is listed", at.key, link.part));
            assert_eq!(
                row.name, definition.name,
                "{CASE}: the row holds the part's name"
            );
            assert!(
                !definition.differs(row),
                "{CASE}: `{}` is the catalogue's definition",
                row.name
            );
            assert_eq!(
                row.transport,
                McpTransport::Stdio,
                "{CASE}: `{}` is stdio",
                row.name
            );
            assert!(
                row.allow.is_empty() && row.deny.is_empty(),
                "{CASE}: `{}` pre-approves and denies nothing",
                row.name
            );
            unattached(CASE, store, row.id).await;
        }
    }
}

/// Plan D5: a seed of a seeded store owes nothing: an empty report, no row moved.
async fn a_second_seed_writes_nothing<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_second_seed_writes_nothing";
    seeded(CASE, store).await;
    let (before, rows) = (entries(CASE, store).await, servers(CASE, store).await);
    let report = seed(CASE, store, bundled()).await;
    assert_eq!(
        report,
        BundleSeedReport::default(),
        "{CASE}: nothing reported"
    );
    assert_eq!(
        entries(CASE, store).await,
        before,
        "{CASE}: the entries are unchanged"
    );
    assert_eq!(
        servers(CASE, store).await,
        rows,
        "{CASE}: every row is unchanged, `updated_at` included"
    );
}

/// Plan D5 (c), (e), (a): a higher revision rewrites an owned row whose definition moved, its
/// name included, and raises every entry; a lower one is reported `newer` and changes nothing.
async fn a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing";
    seeded(CASE, store).await;
    let (entry, part) = first_mcp_part();
    let before = owned(CASE, store, entry, &part.key).await;
    let others: Vec<McpServer> = servers(CASE, store)
        .await
        .into_iter()
        .filter(|row| row.id != before.id)
        .collect();

    let mut next = bundled().clone();
    next.revision += 1;
    let moved = next
        .entries
        .get_mut(entry)
        .and_then(|entry| entry.parts.iter_mut().find(|each| each.key == part.key))
        .expect("the part is in the copy");
    let BundlePartKind::McpServer { server } = &mut moved.kind else {
        panic!("{CASE}: the part is an mcp_server part");
    };
    server.name = format!("{}-revised", server.name);
    server.description = format!("{} (revised)", server.description);
    server.args.push("--revised".to_owned());
    let revised = server.clone();

    let report = seed(CASE, store, &next).await;
    assert_eq!(
        report,
        BundleSeedReport {
            updated: vec![revised.name.clone()],
            ..BundleSeedReport::default()
        },
        "{CASE}: only the moved definition is rewritten"
    );
    let after = owned(CASE, store, entry, &part.key).await;
    assert_eq!(
        after.id, before.id,
        "{CASE}: the same row, rewritten in place"
    );
    assert!(
        !revised.differs(&after),
        "{CASE}: the row is the new definition"
    );
    assert_eq!(after.name, revised.name, "{CASE}: the row is renamed");
    assert!(
        after.updated_at > before.updated_at,
        "{CASE}: the rewrite moves updated_at"
    );
    assert_eq!(
        after.created_at, before.created_at,
        "{CASE}: created_at stays"
    );
    let unmoved: Vec<McpServer> = servers(CASE, store)
        .await
        .into_iter()
        .filter(|row| row.id != before.id)
        .collect();
    assert_eq!(unmoved, others, "{CASE}: every other row is untouched");
    let stored = entries(CASE, store).await;
    assert!(
        stored.iter().all(|at| at.revision == next.revision),
        "{CASE}: every entry rises to the new revision: {stored:?}"
    );

    let (rows, kept) = (servers(CASE, store).await, stored);
    let report = seed(CASE, store, bundled()).await;
    assert_eq!(
        report,
        BundleSeedReport {
            newer: bundled().entries.keys().cloned().collect(),
            ..BundleSeedReport::default()
        },
        "{CASE}: an older catalogue reports every entry newer"
    );
    assert_eq!(
        servers(CASE, store).await,
        rows,
        "{CASE}: no row moves back"
    );
    assert_eq!(
        entries(CASE, store).await,
        kept,
        "{CASE}: no revision falls"
    );
}

/// Plan D6: a person's row holding a part's name is never adopted; only that part waits, and it
/// links at the first seed after the name is free.
async fn a_users_server_holding_a_part_name_blocks_that_part_only<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_users_server_holding_a_part_name_blocks_that_part_only";
    seeded(CASE, store).await;
    let mine = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: FIFTH_MCP.1.to_owned(),
            description: "My own server".to_owned(),
            transport: McpTransport::Stdio,
            command: "my-server".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the person's server: {error:?}"));
    let catalogue = with_fifth();

    let report = seed(CASE, store, &catalogue).await;
    assert_eq!(
        report,
        BundleSeedReport {
            added: vec![FIFTH.to_owned()],
            linked: vec![FIFTH_EXTRA.1.to_owned()],
            blocked: vec![BlockedPart {
                entry: FIFTH.to_owned(),
                part: FIFTH_MCP.0.to_owned(),
                server: FIFTH_MCP.1.to_owned(),
            }],
            ..BundleSeedReport::default()
        },
        "{CASE}: the held name blocks its part; the other part links"
    );
    let stored = entries(CASE, store).await;
    let fifth = stored
        .iter()
        .find(|at| at.key == FIFTH)
        .unwrap_or_else(|| panic!("{CASE}: the entry is stored"));
    let linked: Vec<&str> = fifth.parts.iter().map(|link| link.part.as_str()).collect();
    assert_eq!(
        linked,
        [FIFTH_EXTRA.0],
        "{CASE}: the blocked part has no link"
    );
    let rows = servers(CASE, store).await;
    assert_eq!(
        rows.iter().find(|row| row.id == mine.id),
        Some(&mine),
        "{CASE}: the person's row is untouched"
    );
    assert!(
        fifth.parts.iter().all(|link| link.server != mine.id),
        "{CASE}: the person's row is never adopted"
    );

    let again = seed(CASE, store, &catalogue).await;
    assert_eq!(
        again.blocked, report.blocked,
        "{CASE}: a blocked part is retried and blocked again"
    );
    assert!(
        again.added.is_empty() && again.linked.is_empty() && again.updated.is_empty(),
        "{CASE}: the retry writes nothing else: {again:?}"
    );

    store
        .delete_mcp_server(mine.id)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the person deletes their row: {error:?}"));
    let freed = seed(CASE, store, &catalogue).await;
    assert_eq!(
        freed,
        BundleSeedReport {
            linked: vec![FIFTH_MCP.1.to_owned()],
            ..BundleSeedReport::default()
        },
        "{CASE}: the freed name links"
    );
    let row = owned(CASE, store, FIFTH, FIFTH_MCP.0).await;
    assert_ne!(row.id, mine.id, "{CASE}: a new row, not the person's");
    assert!(
        !fifth_server(FIFTH_MCP.1).differs(&row),
        "{CASE}: the part's definition"
    );
}

/// Plan D7: an owned row refuses delete, edit and attach with the shared sentences, and stays as
/// it was; a person's row still deletes.
async fn an_owned_server_refuses_delete_edit_and_attach<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "an_owned_server_refuses_delete_edit_and_attach";
    seeded(CASE, store).await;
    let (entry, part) = first_mcp_part();
    let row = owned(CASE, store, entry, &part.key).await;

    match store.delete_mcp_server(row.id).await {
        Err(StoreError::Constraint(sentence)) => assert_eq!(
            sentence,
            bundle_part_never_deletes(entry, &row.name),
            "{CASE}: delete"
        ),
        other => panic!("{CASE}: delete is refused, got {other:?}"),
    }
    let patch = McpServerPatch {
        description: Some("edited".to_owned()),
        ..McpServerPatch::default()
    };
    match store
        .update_mcp_server(row.id, row.updated_at, patch.clone())
        .await
    {
        Err(StoreError::Constraint(sentence)) => {
            assert_eq!(sentence, bundle_part_never_edits(&row.name), "{CASE}: edit");
        }
        other => panic!("{CASE}: edit is refused, got {other:?}"),
    }
    // The refusal is judged before the `updated_at` compare: an owned row is never editable, so
    // a stale stamp earns the sentence, not `Stale`.
    let stale = row.updated_at - TimeDelta::seconds(1);
    match store.update_mcp_server(row.id, stale, patch).await {
        Err(StoreError::Constraint(sentence)) => assert_eq!(
            sentence,
            bundle_part_never_edits(&row.name),
            "{CASE}: a stale edit"
        ),
        other => panic!("{CASE}: a stale edit is refused, not stale, got {other:?}"),
    }
    let attach = BindingChange::Attach(Attachment {
        pinned_version: None,
        position: 0,
        activation: Activation::Always,
        globs: Vec::new(),
        languages: Vec::new(),
    });
    for key in [
        BindingKey::global(BindingRef::McpServer(row.id)),
        BindingKey::project(BindingRef::McpServer(row.id), ids::PROJECT_HTUI),
    ] {
        match store.set_skill_binding(key, None, attach.clone()).await {
            Err(StoreError::Constraint(sentence)) => {
                assert_eq!(
                    sentence,
                    bundle_part_never_attaches(&row.name),
                    "{CASE}: attach"
                );
            }
            other => panic!(
                "{CASE}: attach at {:?} is refused, got {other:?}",
                key.level()
            ),
        }
    }
    assert_eq!(
        servers(CASE, store)
            .await
            .into_iter()
            .find(|each| each.id == row.id),
        Some(row.clone()),
        "{CASE}: the owned row is unchanged"
    );
    unattached(CASE, store, row.id).await;

    let mine = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "mine".to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: "my-server".to_owned(),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the person's server: {error:?}"));
    match store
        .set_skill_binding(
            BindingKey::global(BindingRef::McpServer(mine.id)),
            None,
            attach.clone(),
        )
        .await
    {
        Ok(CasOutcome::Applied(Some(_))) => {}
        other => panic!("{CASE}: a person's server still attaches, got {other:?}"),
    }
    assert_eq!(
        store.delete_mcp_server(mine.id).await.ok(),
        Some(1),
        "{CASE}: a person's server still deletes, with its attachment"
    );
}

/// Plan D8: a switch belongs to one project; clearing it leaves no row and the default rules
/// again.
async fn a_switch_is_per_project_and_clearing_it_restores_the_default<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_switch_is_per_project_and_clearing_it_restores_the_default";
    seeded(CASE, store).await;
    let entry = coding_entry();
    let projects = [ids::PROJECT_HTUI, ids::PROJECT_AGY];
    let state = |rows: &[BundleSwitch], project: ProjectId| {
        effective(bundled(), project, true, rows)
            .into_iter()
            .find(|each| each.key == entry)
            .map(|each| each.state)
            .expect("the entry is in the catalogue")
    };
    assert!(
        switches(CASE, store, &projects).await.is_empty(),
        "{CASE}: no switch yet"
    );

    set(CASE, store, ids::PROJECT_HTUI, entry, None, Some(false)).await;
    let rows = switches(CASE, store, &projects).await;
    assert_eq!(
        rows,
        [switch(ids::PROJECT_HTUI, entry, None, false)],
        "{CASE}: one row, on the project switched"
    );
    let off = state(&rows, ids::PROJECT_HTUI);
    assert_eq!(
        (off.on, off.from),
        (false, StateSource::Project),
        "{CASE}: htui is off"
    );
    let other = state(&rows, ids::PROJECT_AGY);
    assert_eq!(
        (other.on, other.from),
        (true, StateSource::Default),
        "{CASE}: agy keeps the default"
    );

    set(CASE, store, ids::PROJECT_HTUI, entry, None, Some(true)).await;
    assert_eq!(
        switches(CASE, store, &projects).await,
        [switch(ids::PROJECT_HTUI, entry, None, true)],
        "{CASE}: a second write replaces the row"
    );

    set(CASE, store, ids::PROJECT_HTUI, entry, None, None).await;
    let rows = switches(CASE, store, &projects).await;
    assert!(rows.is_empty(), "{CASE}: clearing leaves no row: {rows:?}");
    let back = state(&rows, ids::PROJECT_HTUI);
    assert_eq!(
        (back.on, back.from),
        (true, StateSource::Default),
        "{CASE}: the default rules"
    );
    set(CASE, store, ids::PROJECT_HTUI, entry, None, None).await;
}

/// Plan D8: a part takes a switch only while linked; an unknown project, then an unknown entry,
/// is `NotFound`.
async fn a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found";
    seeded(CASE, store).await;
    let (entry, part) = first_mcp_part();
    let (observed_entry, observed) = first_observed_part();
    let project = ids::PROJECT_HTUI;

    match store
        .set_bundle_switch(ProjectId::new(), "absent", None, Some(true))
        .await
    {
        Err(StoreError::NotFound { entity, .. }) => {
            assert_eq!(entity, "project", "{CASE}: the project is judged first");
        }
        other => panic!("{CASE}: an unknown project is NotFound, got {other:?}"),
    }
    match store
        .set_bundle_switch(project, "absent", None, Some(true))
        .await
    {
        Err(StoreError::NotFound { entity, .. }) => {
            assert_eq!(entity, "bundle_entry", "{CASE}: then the entry");
        }
        other => panic!("{CASE}: an unknown entry is NotFound, got {other:?}"),
    }
    for (entry, part) in [(observed_entry, observed), (entry, "absent")] {
        match store
            .set_bundle_switch(project, entry, Some(part), Some(false))
            .await
        {
            Err(StoreError::Constraint(sentence)) => assert_eq!(
                sentence,
                bundle_part_not_switchable(entry, part),
                "{CASE}: `{entry}`'s `{part}`"
            ),
            other => panic!("{CASE}: `{entry}`'s `{part}` takes no switch, got {other:?}"),
        }
    }
    assert!(
        switches(CASE, store, &[project]).await.is_empty(),
        "{CASE}: a refusal writes nothing"
    );

    set(CASE, store, project, entry, Some(&part.key), Some(false)).await;
    assert_eq!(
        switches(CASE, store, &[project]).await,
        [switch(project, entry, Some(&part.key), false)],
        "{CASE}: a linked part takes its own switch"
    );
}

/// Plan D8: switches list by project id, then entry key, then part with the entry's own first;
/// projects not asked for are left out.
async fn switches_list_in_project_entry_part_order<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "switches_list_in_project_entry_part_order";
    seeded(CASE, store).await;
    let catalogue = with_fifth();
    seed(CASE, store, &catalogue).await;
    let first = first_mcp_part().0;
    let writes = [
        (ids::PROJECT_HTUI, FIFTH, Some(FIFTH_MCP.0), false),
        (ids::PROJECT_AGY, FIFTH, Some(FIFTH_EXTRA.0), true),
        (ids::PROJECT_HTUI, first, None, false),
        (ids::PROJECT_VULKAN, FIFTH, None, true),
        (ids::PROJECT_AGY, FIFTH, None, true),
        (ids::PROJECT_HTUI, FIFTH, None, true),
        (ids::PROJECT_AGY, FIFTH, Some(FIFTH_MCP.0), false),
        (ids::PROJECT_AGY, first, None, false),
    ];
    for (project, entry, part, enabled) in writes {
        set(CASE, store, project, entry, part, Some(enabled)).await;
    }
    let mut expected: Vec<BundleSwitch> = writes
        .iter()
        .filter(|(project, ..)| *project != ids::PROJECT_VULKAN)
        .map(|&(project, entry, part, enabled)| switch(project, entry, part, enabled))
        .collect();
    expected.sort_by(|left, right| {
        (left.project, &left.entry, &left.part).cmp(&(right.project, &right.entry, &right.part))
    });
    assert_eq!(
        switches(CASE, store, &[ids::PROJECT_AGY, ids::PROJECT_HTUI]).await,
        expected,
        "{CASE}: project, entry, then part (the entry's own first)"
    );
    assert!(
        switches(CASE, store, &[]).await.is_empty(),
        "{CASE}: no project asked, no row"
    );
}

/// Plan D13: a project's switches go with it; another project's stay.
async fn deleting_a_project_drops_its_switches<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "deleting_a_project_drops_its_switches";
    seeded(CASE, store).await;
    let (entry, part) = first_mcp_part();
    set(CASE, store, ids::PROJECT_VULKAN, entry, None, Some(true)).await;
    set(
        CASE,
        store,
        ids::PROJECT_VULKAN,
        entry,
        Some(&part.key),
        Some(false),
    )
    .await;
    set(CASE, store, ids::PROJECT_AGY, entry, None, Some(true)).await;
    store
        .delete_project(ids::PROJECT_VULKAN)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the delete lands: {error:?}"));
    assert_eq!(
        switches(CASE, store, &[ids::PROJECT_VULKAN, ids::PROJECT_AGY]).await,
        [switch(ids::PROJECT_AGY, entry, None, true)],
        "{CASE}: only the surviving project's switch is left"
    );
}

/// The PRD's metric: an entry the catalogue gains is seeded, listed, switched and resolved with
/// no line of code naming it.
async fn a_fifth_entry_needs_no_code<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_fifth_entry_needs_no_code";
    seeded(CASE, store).await;
    let catalogue = with_fifth();
    let report = seed(CASE, store, &catalogue).await;
    assert_eq!(
        report,
        BundleSeedReport {
            added: vec![FIFTH.to_owned()],
            linked: vec![FIFTH_MCP.1.to_owned(), FIFTH_EXTRA.1.to_owned()],
            ..BundleSeedReport::default()
        },
        "{CASE}: the new entry is added and its parts linked"
    );
    let stored = entries(CASE, store).await;
    assert_eq!(
        stored.len(),
        bundled().entries.len() + 1,
        "{CASE}: the catalogue's entries and the new one"
    );
    let project = ids::PROJECT_HTUI;
    let state_of = |rows: &[BundleSwitch]| {
        let all = effective(&catalogue, project, true, rows);
        let fifth = all
            .into_iter()
            .find(|each| each.key == FIFTH)
            .expect("effective answers the new entry");
        let parts: Vec<(String, bool)> = fifth
            .parts
            .iter()
            .map(|part| (part.part.key.clone(), part.state.on))
            .collect();
        (fifth.state.on, parts)
    };
    let off = state_of(&switches(CASE, store, &[project]).await);
    assert_eq!(
        off,
        (
            false,
            vec![
                (FIFTH_MCP.0.to_owned(), false),
                (FIFTH_EXTRA.0.to_owned(), false),
                (FIFTH_BINARY.to_owned(), false)
            ]
        ),
        "{CASE}: off by default, every part with it"
    );
    set(CASE, store, project, FIFTH, None, Some(true)).await;
    set(CASE, store, project, FIFTH, Some(FIFTH_EXTRA.0), Some(true)).await;
    let on = state_of(&switches(CASE, store, &[project]).await);
    assert_eq!(
        on,
        (
            true,
            vec![
                (FIFTH_MCP.0.to_owned(), true),
                (FIFTH_EXTRA.0.to_owned(), true),
                (FIFTH_BINARY.to_owned(), true)
            ]
        ),
        "{CASE}: switched on, its parts follow their defaults and switches"
    );
}

/// Plan D5 (d): a part a newer catalogue no longer lists is unlinked and its row deleted, with
/// its attachments (an owned row has none) and its switches; the entry's other part, its row and
/// its switches stay.
async fn a_dropped_part_is_unlinked_deleted_and_its_switches_go<S>(store: &S)
where
    S: BundleStore + WriteStore,
{
    const CASE: &str = "a_dropped_part_is_unlinked_deleted_and_its_switches_go";
    seeded(CASE, store).await;
    let catalogue = with_fifth();
    seed(CASE, store, &catalogue).await;
    let project = ids::PROJECT_HTUI;
    set(CASE, store, project, FIFTH, None, Some(true)).await;
    set(CASE, store, project, FIFTH, Some(FIFTH_MCP.0), Some(false)).await;
    set(CASE, store, project, FIFTH, Some(FIFTH_EXTRA.0), Some(true)).await;
    let kept = owned(CASE, store, FIFTH, FIFTH_MCP.0).await;
    let gone = owned(CASE, store, FIFTH, FIFTH_EXTRA.0).await;

    let mut next = catalogue.clone();
    next.revision += 1;
    next.entries
        .get_mut(FIFTH)
        .expect("the copy holds the test entry")
        .parts
        .retain(|part| part.key != FIFTH_EXTRA.0);
    let report = seed(CASE, store, &next).await;
    assert_eq!(
        report,
        BundleSeedReport::default(),
        "{CASE}: a drop is not reported; nothing else moved"
    );

    let stored = entries(CASE, store).await;
    let fifth = stored
        .iter()
        .find(|at| at.key == FIFTH)
        .unwrap_or_else(|| panic!("{CASE}: the entry is stored"));
    let linked: Vec<&str> = fifth.parts.iter().map(|link| link.part.as_str()).collect();
    assert_eq!(
        linked,
        [FIFTH_MCP.0],
        "{CASE}: the dropped part is unlinked"
    );
    assert_eq!(
        fifth.revision, next.revision,
        "{CASE}: the entry rises to the new revision"
    );
    let rows = servers(CASE, store).await;
    assert!(
        rows.iter().all(|row| row.id != gone.id),
        "{CASE}: the dropped part's row is deleted"
    );
    assert_eq!(
        rows.iter().find(|row| row.id == kept.id),
        Some(&kept),
        "{CASE}: the other part's row is untouched"
    );
    unattached(CASE, store, gone.id).await;
    assert_eq!(
        switches(CASE, store, &[project]).await,
        [
            switch(project, FIFTH, None, true),
            switch(project, FIFTH, Some(FIFTH_MCP.0), false),
        ],
        "{CASE}: the dropped part's switch goes; the entry's and the other part's stay"
    );
}
