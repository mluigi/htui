//! MOD-127 M2 MCP servers and M3 T3 commands.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-127 M2 T3: the MCP server registry and its attachments (plan D2-D5)
// ------------------------------------------------------------------------------------------------

/// A stdio server request with a fresh id and nothing optional set.
pub(super) fn new_mcp(name: &str) -> NewMcpServer {
    NewMcpServer {
        id: McpServerId::new(),
        name: name.to_owned(),
        description: String::new(),
        transport: McpTransport::Stdio,
        command: "mcp-docs".to_owned(),
        args: vec!["--stdio".to_owned()],
        url: None,
        headers: Vec::new(),
        env: Vec::new(),
        allow: Vec::new(),
        deny: Vec::new(),
        created_by: ids::USER,
    }
}

/// The key of a server's attachment at any of the five levels.
pub(super) fn mcp_key(
    server: McpServerId,
    workspace: Option<WorkspaceId>,
    project: Option<ProjectId>,
    item_kind: Option<ItemKindId>,
    phase: Option<PhaseId>,
) -> BindingKey {
    BindingKey {
        target: BindingRef::McpServer(server),
        workspace,
        project,
        item_kind,
        phase,
    }
}

/// The five levels' keys of one server, in specificity order, each with the home that lists it.
pub(super) fn mcp_levels(server: McpServerId) -> [(BindingKey, BindingHome); 5] {
    [
        (mcp_key(server, None, None, None, None), BindingHome::Global),
        (
            mcp_key(server, Some(ids::WORKSPACE_PLATFORM), None, None, None),
            BindingHome::Workspace(ids::WORKSPACE_PLATFORM),
        ),
        (
            mcp_key(server, None, Some(ids::PROJECT_HTUI), None, None),
            BindingHome::Project(ids::PROJECT_HTUI),
        ),
        (
            mcp_key(
                server,
                None,
                Some(ids::PROJECT_HTUI),
                Some(ids::KIND_HTUI_FEAT),
                None,
            ),
            BindingHome::Project(ids::PROJECT_HTUI),
        ),
        (
            mcp_key(
                server,
                None,
                Some(ids::PROJECT_HTUI),
                None,
                Some(ids::PHASE_HTUI_IMPLEMENT),
            ),
            BindingHome::Project(ids::PROJECT_HTUI),
        ),
    ]
}

/// The rows of `home` that attach `server`.
pub(super) async fn mcp_rows_at<S: WriteStore>(
    case: &str,
    store: &S,
    home: BindingHome,
    server: McpServerId,
) -> Vec<Binding> {
    store
        .skill_bindings(home)
        .await
        .expect(case)
        .into_iter()
        .filter(|row| row.target == BindingRef::McpServer(server))
        .collect()
}

/// MOD-128 M1 (claim C15): `list` without the rows the tools catalogue's parts own. A
/// bootstrapped `PgStore` (and, from T5, the demo `MemStore`) holds one `mcp_server` row per
/// bundled `mcp_server` part; a case about a person's servers reads the rest.
pub(super) fn user_servers(list: Vec<McpServer>) -> Vec<McpServer> {
    let owned: Vec<&str> = crate::model::bundle::bundled()
        .entries
        .values()
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| part.server())
        .map(|server| server.name.as_str())
        .collect();
    list.into_iter()
        .filter(|row| !owned.contains(&row.name.as_str()))
        .collect()
}

/// A server created through the store, or a panic naming the case.
pub(super) async fn made_mcp<S: WriteStore>(case: &str, store: &S, name: &str) -> McpServer {
    store
        .create_mcp_server(new_mcp(name))
        .await
        .unwrap_or_else(|error| panic!("{case}: create `{name}`: {error:?}"))
}

/// MOD-127 M2 D2: a server is created once, listed in name byte order, edited under
/// compare-and-set on `updated_at` (`NotFound`, then `Stale`, then `Constraint`) and deleted once.
pub(super) async fn mcp_server_create_edit_delete_with_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "mcp_server_create_edit_delete_with_cas";
    assert!(
        user_servers(store.mcp_servers().await.expect(CASE)).is_empty(),
        "{CASE}: the demo fixture has no server"
    );

    let mut docs = new_mcp("docs");
    docs.description = "Reads the docs.".to_owned();
    docs.env = vec![
        ("DOCS_MODE".to_owned(), EnvValue::Literal("fast".to_owned())),
        (
            "DOCS_TOKEN".to_owned(),
            EnvValue::Secret("docs-token".to_owned()),
        ),
    ];
    docs.allow = vec!["search".to_owned()];
    docs.deny = vec!["delete".to_owned()];
    let created = store.create_mcp_server(docs.clone()).await.expect(CASE);
    assert_eq!(
        (
            created.id,
            created.name.as_str(),
            created.description.as_str(),
            created.transport,
            created.command.as_str(),
            &created.args,
            &created.url,
            &created.env,
            &created.allow,
            &created.deny,
            created.created_by,
        ),
        (
            docs.id,
            "docs",
            "Reads the docs.",
            McpTransport::Stdio,
            "mcp-docs",
            &docs.args,
            &None,
            &docs.env,
            &docs.allow,
            &docs.deny,
            ids::USER,
        ),
        "{CASE}: the row is what was asked for, secrets as references"
    );
    assert_eq!(
        created.created_at, created.updated_at,
        "{CASE}: both stamps are the store's clock"
    );

    let mut remote = new_mcp("remote");
    remote.transport = McpTransport::Http;
    remote.command = String::new();
    remote.args = Vec::new();
    remote.url = Some("https://mcp.example.test/rpc".to_owned());
    remote.headers = vec![(
        "Authorization".to_owned(),
        EnvValue::Secret("remote-auth".to_owned()),
    )];
    let remote = store.create_mcp_server(remote).await.expect(CASE);
    let dash = made_mcp(CASE, store, "a-b").await;
    let underscore = made_mcp(CASE, store, "a_b").await;
    assert_eq!(
        user_servers(store.mcp_servers().await.expect(CASE))
            .into_iter()
            .map(|row| row.name)
            .collect::<Vec<_>>(),
        ["a-b", "a_b", "docs", "remote"],
        "{CASE}: name byte order (`-` before `_`), as `COLLATE \"C\"`"
    );
    assert_eq!(
        store
            .mcp_servers()
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == remote.id),
        Some(remote.clone()),
        "{CASE}: an http row reads back whole"
    );

    constraint_exactly(
        CASE,
        store
            .create_mcp_server(NewMcpServer {
                name: "other".to_owned(),
                ..docs.clone()
            })
            .await,
        &already_exists("mcp_server", docs.id),
        "a taken id",
    );
    constraint_exactly(
        CASE,
        store.create_mcp_server(new_mcp("docs")).await,
        &already_exists("mcp_server", "docs"),
        "a taken name",
    );
    let mut stranger = new_mcp("stranger");
    stranger.created_by = UserId::new();
    constraint_exactly(
        CASE,
        store.create_mcp_server(stranger.clone()).await,
        &references_no_row("mcp_server.created_by", stranger.created_by, "app_user"),
        "a created_by that names no app_user",
    );
    // The creator is judged before the id and the name: a request that is wrong in all three is
    // refused with the creator sentence.
    let mut everything_wrong = new_mcp("docs");
    everything_wrong.id = docs.id;
    everything_wrong.created_by = stranger.created_by;
    constraint_exactly(
        CASE,
        store.create_mcp_server(everything_wrong).await,
        &references_no_row("mcp_server.created_by", stranger.created_by, "app_user"),
        "an unknown creator beside a taken id and a taken name",
    );
    assert_eq!(
        user_servers(store.mcp_servers().await.expect(CASE)).len(),
        4,
        "{CASE}: the refusals wrote nothing"
    );

    let edited = applied(
        CASE,
        store
            .update_mcp_server(
                created.id,
                created.updated_at,
                McpServerPatch {
                    description: Some("Reads more docs.".to_owned()),
                    args: Some(vec!["--stdio".to_owned(), "--fast".to_owned()]),
                    env: Some(vec![(
                        "DOCS_TOKEN".to_owned(),
                        EnvValue::Secret("other-token".to_owned()),
                    )]),
                    ..McpServerPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            edited.id,
            edited.name.as_str(),
            edited.description.as_str(),
            edited.args.len(),
            edited.env.len(),
            edited.created_at,
        ),
        (
            created.id,
            "docs",
            "Reads more docs.",
            2,
            1,
            created.created_at
        ),
        "{CASE}: the patched columns moved and the others stayed"
    );
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: the edit moved the token"
    );

    let spent = stale(
        CASE,
        store
            .update_mcp_server(
                created.id,
                created.updated_at,
                McpServerPatch {
                    description: Some("late".to_owned()),
                    ..McpServerPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, edited,
        "{CASE}: a spent token finds the row as it is"
    );
    let spent_and_bad = stale(
        CASE,
        store
            .update_mcp_server(
                created.id,
                created.updated_at,
                McpServerPatch {
                    name: Some("htui".to_owned()),
                    ..McpServerPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent_and_bad, edited,
        "{CASE}: a spent token is Stale even over bad input"
    );
    not_found_on(
        CASE,
        store
            .update_mcp_server(
                McpServerId::new(),
                created.updated_at,
                McpServerPatch::default(),
            )
            .await,
        "mcp_server",
        "an unknown id",
    );

    let patch = McpServerPatch {
        transport: Some(McpTransport::Http),
        ..McpServerPatch::default()
    };
    let refusal = mcp_server_patch_refusal(&edited, &patch)
        .unwrap_or_else(|| panic!("{CASE}: a stdio server turned http without a url is refused"));
    constraint_exactly(
        CASE,
        store
            .update_mcp_server(edited.id, edited.updated_at, patch)
            .await,
        &refusal,
        "a patch that leaves the shape broken",
    );
    constraint_exactly(
        CASE,
        store
            .update_mcp_server(
                edited.id,
                edited.updated_at,
                McpServerPatch {
                    name: Some("remote".to_owned()),
                    ..McpServerPatch::default()
                },
            )
            .await,
        &already_exists("mcp_server", "remote"),
        "a rename into a taken name",
    );
    let renamed = applied(
        CASE,
        store
            .update_mcp_server(
                edited.id,
                edited.updated_at,
                McpServerPatch {
                    name: Some("manuals".to_owned()),
                    ..McpServerPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(renamed.name, "manuals", "{CASE}: a rename into a free name");
    let touched = applied(
        CASE,
        store
            .update_mcp_server(renamed.id, renamed.updated_at, McpServerPatch::default())
            .await
            .expect(CASE),
    );
    assert!(
        touched.updated_at > renamed.updated_at,
        "{CASE}: an all-`None` patch still stamps `updated_at`"
    );
    let cleared = applied(
        CASE,
        store
            .update_mcp_server(
                remote.id,
                remote.updated_at,
                McpServerPatch {
                    headers: Some(Vec::new()),
                    allow: Some(vec!["fetch".to_owned()]),
                    ..McpServerPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            cleared.headers.len(),
            cleared.allow.as_slice(),
            &cleared.url
        ),
        (0, ["fetch".to_owned()].as_slice(), &remote.url),
        "{CASE}: a list is replaced whole and the url stays"
    );

    assert_eq!(
        store.delete_mcp_server(dash.id).await.expect(CASE),
        0,
        "{CASE}: a server nothing attaches takes no binding"
    );
    not_found_on(
        CASE,
        store.delete_mcp_server(dash.id).await,
        "mcp_server",
        "a second delete",
    );
    not_found_on(
        CASE,
        store.delete_mcp_server(McpServerId::new()).await,
        "mcp_server",
        "an unknown id",
    );
    assert_eq!(
        user_servers(store.mcp_servers().await.expect(CASE))
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [underscore.id, touched.id, cleared.id],
        "{CASE}: the other three stand, in name byte order (a_b, manuals, remote)"
    );
}

/// MOD-127 M2 D2, D3: every rule of the record refuses with the one sentence `model::mcp` words
/// it in and writes nothing, on create and on edit.
pub(super) async fn mcp_server_refuses_by_rule<S: WriteStore>(store: &S) {
    const CASE: &str = "mcp_server_refuses_by_rule";
    let literal = |text: &str| EnvValue::Literal(text.to_owned());
    let secret = |text: &str| EnvValue::Secret(text.to_owned());
    let http = |url: &str| NewMcpServer {
        transport: McpTransport::Http,
        command: String::new(),
        args: Vec::new(),
        url: Some(url.to_owned()),
        ..new_mcp("remote")
    };
    let cases: Vec<(&str, NewMcpServer)> = vec![
        ("an upper-case name", new_mcp("Docs")),
        ("an empty name", new_mcp("")),
        ("a leading digit", new_mcp("1docs")),
        ("htui's own name", new_mcp("htui")),
        ("a name over 32 bytes", new_mcp(&"a".repeat(33))),
        (
            "a stdio server with no command",
            NewMcpServer {
                command: " ".to_owned(),
                ..new_mcp("docs")
            },
        ),
        (
            "a stdio server with a url",
            NewMcpServer {
                url: Some("https://mcp.example.test".to_owned()),
                ..new_mcp("docs")
            },
        ),
        (
            "an http server with no url",
            NewMcpServer {
                url: None,
                ..http("https://x.test")
            },
        ),
        (
            "an http server with a command",
            NewMcpServer {
                command: "mcp-docs".to_owned(),
                ..http("https://x.test")
            },
        ),
        ("an http url with another scheme", http("ftp://x.test")),
        (
            "an env name that is not a name",
            NewMcpServer {
                env: vec![("1BAD".to_owned(), literal("x"))],
                ..new_mcp("docs")
            },
        ),
        (
            "an env name under the reserved prefix",
            NewMcpServer {
                env: vec![("htui_MODE".to_owned(), literal("x"))],
                ..new_mcp("docs")
            },
        ),
        (
            "an env name listed twice",
            NewMcpServer {
                env: vec![
                    ("A".to_owned(), literal("1")),
                    ("A".to_owned(), literal("2")),
                ],
                ..new_mcp("docs")
            },
        ),
        (
            "a literal under a key that looks secret",
            NewMcpServer {
                env: vec![("API_TOKEN".to_owned(), literal("sentinel-not-a-secret"))],
                ..new_mcp("docs")
            },
        ),
        (
            "a literal authorization header",
            NewMcpServer {
                headers: vec![("Authorization".to_owned(), literal("sentinel-not-a-secret"))],
                ..http("https://x.test")
            },
        ),
        (
            "a url with userinfo",
            http("https://user:sentinel-not-a-secret@x.test/rpc"),
        ),
        (
            "a url query key that looks secret",
            http("https://x.test/rpc?api_key=sentinel-not-a-secret"),
        ),
        (
            "a line break in the url",
            http("https://x.test/rpc\r\nHost: y"),
        ),
        (
            "a line break in a header value",
            NewMcpServer {
                headers: vec![("X-Tenant".to_owned(), literal("a\r\nX-Evil: 1"))],
                ..http("https://x.test")
            },
        ),
        (
            "a literal under a pwd key",
            NewMcpServer {
                env: vec![("MYSQL_PWD".to_owned(), literal("sentinel-not-a-secret"))],
                ..new_mcp("docs")
            },
        ),
        (
            "a secret reference naming nothing",
            NewMcpServer {
                env: vec![("A".to_owned(), secret(" "))],
                ..new_mcp("docs")
            },
        ),
        (
            "an allow entry that is not a tool name",
            NewMcpServer {
                allow: vec!["two words".to_owned()],
                ..new_mcp("docs")
            },
        ),
        (
            "a deny entry that is empty",
            NewMcpServer {
                deny: vec![String::new()],
                ..new_mcp("docs")
            },
        ),
        (
            "a NUL in the description",
            NewMcpServer {
                description: "a\0b".to_owned(),
                ..new_mcp("docs")
            },
        ),
    ];
    for (what, new) in cases {
        let sentence = new_mcp_server_refusal(&new)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(CASE, store.create_mcp_server(new).await, &sentence, what);
    }
    assert!(
        user_servers(store.mcp_servers().await.expect(CASE)).is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let kept = made_mcp(CASE, store, "docs").await;
    for (what, patch) in [
        (
            "a rename to htui's own name",
            McpServerPatch {
                name: Some("htui".to_owned()),
                ..McpServerPatch::default()
            },
        ),
        (
            "a literal under a secret-looking key",
            McpServerPatch {
                env: Some(vec![(
                    "DB_PASSWORD".to_owned(),
                    literal("sentinel-not-a-secret"),
                )]),
                ..McpServerPatch::default()
            },
        ),
        (
            "an http turn with no url",
            McpServerPatch {
                transport: Some(McpTransport::Http),
                ..McpServerPatch::default()
            },
        ),
    ] {
        let sentence = mcp_server_patch_refusal(&kept, &patch)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(
            CASE,
            store
                .update_mcp_server(kept.id, kept.updated_at, patch)
                .await,
            &sentence,
            what,
        );
    }
    assert_eq!(
        user_servers(store.mcp_servers().await.expect(CASE)),
        [kept],
        "{CASE}: no refused edit wrote anything"
    );
}

/// MOD-127 M2 D4: a server attaches, changes and detaches at each of the five levels under
/// compare-and-set (`None` means "I expect no row"), each row lists at its own home, and an
/// unknown server is `NotFound`.
pub(super) async fn mcp_binding_attach_change_detach_at_each_level<S: WriteStore>(store: &S) {
    const CASE: &str = "mcp_binding_attach_change_detach_at_each_level";
    let server = made_mcp(CASE, store, "docs").await;
    let skill_rows_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);

    not_found_on(
        CASE,
        store
            .set_skill_binding(
                mcp_key(McpServerId::new(), None, None, None, None),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await,
        "mcp_server",
        "an unknown server",
    );

    for (level, (key, home)) in mcp_levels(server.id).into_iter().enumerate() {
        let what = format!("level {level}");
        let row = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: an attach carries its row"));
        assert_eq!(
            (
                row.target,
                row.workspace_id,
                row.project_id,
                row.item_kind_id,
                row.phase_id,
                row.pinned_version,
                row.activation,
                row.level(),
            ),
            (
                BindingRef::McpServer(server.id),
                key.workspace,
                key.project,
                key.item_kind,
                key.phase,
                None,
                Activation::Always,
                key.level(),
            ),
            "{CASE}: {what}: the row sits at its key"
        );
        assert_eq!(
            mcp_rows_at(CASE, store, home, server.id).await,
            std::slice::from_ref(&row),
            "{CASE}: {what}: the home lists it"
        );
        let again = stale(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        );
        assert_eq!(
            again.as_ref(),
            Some(&row),
            "{CASE}: {what}: `None` finds the row"
        );
        let off = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    Some(row.updated_at),
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: a change carries its row"));
        assert_eq!(off.id, row.id, "{CASE}: {what}: a change keeps the id");
        assert_eq!(
            off.activation,
            Activation::Off,
            "{CASE}: {what}: the change landed"
        );
        assert!(
            off.updated_at > row.updated_at,
            "{CASE}: {what}: the change moved the token"
        );
        let spent = stale(
            CASE,
            store
                .set_skill_binding(key, Some(row.updated_at), BindingChange::Detach)
                .await
                .expect(CASE),
        );
        assert_eq!(
            spent.as_ref(),
            Some(&off),
            "{CASE}: {what}: a spent token finds the changed row"
        );
        assert_eq!(
            applied(
                CASE,
                store
                    .set_skill_binding(key, Some(off.updated_at), BindingChange::Detach)
                    .await
                    .expect(CASE),
            ),
            None,
            "{CASE}: {what}: a detach carries no row"
        );
        assert!(
            mcp_rows_at(CASE, store, home, server.id).await.is_empty(),
            "{CASE}: {what}: the row is gone"
        );
    }
    assert_eq!(
        store.skill_bindings(BindingHome::Global).await.expect(CASE),
        skill_rows_before,
        "{CASE}: no skill row moved"
    );
}

/// MOD-127 M2 D4: a server attachment has no versions, no `glob` activation, no globs or
/// languages and a non-negative position; each refusal writes nothing, a spent token is `Stale`
/// before the input is judged, and an unknown server is `NotFound`.
pub(super) async fn an_mcp_binding_refuses_pin_and_glob<S: WriteStore>(store: &S) {
    const CASE: &str = "an_mcp_binding_refuses_pin_and_glob";
    let server = made_mcp(CASE, store, "docs").await;
    let key = mcp_key(server.id, None, Some(ids::PROJECT_HTUI), None, None);
    let home = BindingHome::Project(ids::PROJECT_HTUI);
    for (what, attachment, sentence) in [
        (
            "a pin",
            Attachment {
                pinned_version: Some(1),
                ..attachment(Activation::Always, 0)
            },
            MCP_BINDING_HAS_NO_VERSIONS,
        ),
        (
            "glob activation",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Glob, 0)
            },
            MCP_BINDING_NEVER_GLOBS,
        ),
        (
            "globs under always",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Always, 0)
            },
            MCP_BINDING_HAS_NO_GLOBS,
        ),
        (
            "languages under off",
            Attachment {
                languages: vec!["rust".to_owned()],
                ..attachment(Activation::Off, 0)
            },
            MCP_BINDING_HAS_NO_GLOBS,
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .set_skill_binding(key, None, BindingChange::Attach(attachment))
                .await,
            sentence,
            what,
        );
    }
    assert!(
        matches!(
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, -1)),
                )
                .await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: a negative position is Constraint"
    );
    assert!(
        mcp_rows_at(CASE, store, home, server.id).await.is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let row = applied(
        CASE,
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    let spent = stale(
        CASE,
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(Attachment {
                    pinned_version: Some(1),
                    ..attachment(Activation::Always, 0)
                }),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent.as_ref(),
        Some(&row),
        "{CASE}: a spent token is Stale before the input is judged"
    );
    constraint_exactly(
        CASE,
        store
            .set_skill_binding(
                key,
                Some(row.updated_at),
                BindingChange::Attach(Attachment {
                    pinned_version: Some(1),
                    ..attachment(Activation::Always, 0)
                }),
            )
            .await,
        MCP_BINDING_HAS_NO_VERSIONS,
        "a pin on a change",
    );
    assert_eq!(
        mcp_rows_at(CASE, store, home, server.id).await,
        [row],
        "{CASE}: the refused change left the row"
    );
}

/// MOD-127 M2 D3: `toolbox_binding.ref_id` has no foreign key, so deleting a server takes its own
/// attachments at every level, reports how many, and leaves the other server's and the skills'.
pub(super) async fn deleting_a_server_takes_its_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "deleting_a_server_takes_its_bindings";
    let doomed = made_mcp(CASE, store, "doomed").await;
    let other = made_mcp(CASE, store, "other").await;
    let skill_rows_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    let project_rows_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    for server in [doomed.id, other.id] {
        for (key, _) in mcp_levels(server) {
            applied(
                CASE,
                store
                    .set_skill_binding(
                        key,
                        None,
                        BindingChange::Attach(attachment(Activation::Always, 0)),
                    )
                    .await
                    .expect(CASE),
            );
        }
    }
    assert_eq!(
        store.delete_mcp_server(doomed.id).await.expect(CASE),
        5,
        "{CASE}: the five attachments went with the server"
    );
    for (_, home) in mcp_levels(doomed.id) {
        assert!(
            mcp_rows_at(CASE, store, home, doomed.id).await.is_empty(),
            "{CASE}: nothing names the deleted server at {home:?}"
        );
    }
    for (_, home) in mcp_levels(other.id) {
        assert_eq!(
            mcp_rows_at(CASE, store, home, other.id).await.len(),
            mcp_levels(other.id)
                .iter()
                .filter(|(_, level_home)| *level_home == home)
                .count(),
            "{CASE}: the other server keeps its rows at {home:?}"
        );
    }
    let mut left_global = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    left_global.retain(|row| row.target != BindingRef::McpServer(other.id));
    assert_eq!(
        left_global, skill_rows_before,
        "{CASE}: the skill rows stand"
    );
    let mut left_project = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    left_project.retain(|row| row.target != BindingRef::McpServer(other.id));
    assert_eq!(
        left_project, project_rows_before,
        "{CASE}: a project's skill rows stand"
    );

    let revived = store
        .create_mcp_server(NewMcpServer {
            id: doomed.id,
            ..new_mcp("doomed")
        })
        .await
        .expect(CASE);
    applied(
        CASE,
        store
            .set_skill_binding(
                mcp_key(revived.id, None, None, None, None),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    );
}

/// MOD-127 M2 D1: `kind` is part of the attachment's key, so a skill and a server that share a
/// name are two entries with their own rows, and neither's delete or detach touches the other's.
/// Review R1: a binding row holds a skill's or a server's id in one column, so the two id spaces
/// are disjoint: a server may not take a skill's id, nor a skill a server's.
pub(super) async fn a_skill_and_a_server_of_one_name_do_not_collide<S: WriteStore>(store: &S) {
    const CASE: &str = "a_skill_and_a_server_of_one_name_do_not_collide";
    let (skill, _) = store
        .create_skill(new_skill("docs", "Read the docs."))
        .await
        .expect(CASE);
    let server = made_mcp(CASE, store, "docs").await;
    let global = BindingHome::Global;
    let skill_key = key(skill.id, None, None);
    let server_key = mcp_key(server.id, None, None, None, None);
    let attach = |key: BindingKey| async move {
        applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        )
        .expect("an attach carries its row")
    };
    let listed = |row: &Binding| {
        let row = row.clone();
        async move {
            store
                .skill_bindings(global)
                .await
                .expect(CASE)
                .contains(&row)
        }
    };
    let skill_row = attach(skill_key).await;
    let server_row = attach(server_key).await;
    assert_ne!(skill_row.id, server_row.id, "{CASE}: two rows");
    assert!(
        listed(&skill_row).await && listed(&server_row).await,
        "{CASE}: both list"
    );

    let counts = (
        store.skills().await.expect(CASE).len(),
        store.mcp_servers().await.expect(CASE).len(),
    );

    // One id is one kind.
    constraint_exactly(
        CASE,
        store
            .create_mcp_server(NewMcpServer {
                id: McpServerId::from_uuid(skill.id.as_uuid()),
                ..new_mcp("other")
            })
            .await,
        &already_exists("skill", skill.id),
        "a server that takes a skill's id",
    );
    constraint_exactly(
        CASE,
        store
            .create_skill(NewSkill {
                id: SkillId::from_uuid(server.id.as_uuid()),
                ..new_skill("other", "Other.")
            })
            .await,
        &already_exists("mcp_server", server.id),
        "a skill that takes a server's id",
    );
    assert_eq!(
        (
            store.skills().await.expect(CASE).len(),
            store.mcp_servers().await.expect(CASE).len()
        ),
        counts,
        "{CASE}: the refusals wrote nothing"
    );

    // Detaching one kind's row leaves the other's.
    assert_eq!(
        applied(
            CASE,
            store
                .set_skill_binding(
                    server_key,
                    Some(server_row.updated_at),
                    BindingChange::Detach
                )
                .await
                .expect(CASE),
        ),
        None,
        "{CASE}: the server's row detaches"
    );
    assert!(
        listed(&skill_row).await && !listed(&server_row).await,
        "{CASE}: detaching the server's row left the skill's"
    );
    let server_row = attach(server_key).await;
    assert_eq!(
        applied(
            CASE,
            store
                .set_skill_binding(skill_key, Some(skill_row.updated_at), BindingChange::Detach)
                .await
                .expect(CASE),
        ),
        None,
        "{CASE}: the skill's row detaches"
    );
    assert!(
        listed(&server_row).await && !listed(&skill_row).await,
        "{CASE}: detaching the skill's row left the server's"
    );
    let skill_row = attach(skill_key).await;

    // Deleting the server takes its own attachment and not the skill's.
    assert_eq!(
        store.delete_mcp_server(server.id).await.expect(CASE),
        1,
        "{CASE}: the server took its own attachment"
    );
    let rows = store.skill_bindings(global).await.expect(CASE);
    assert!(
        rows.contains(&skill_row) && !rows.iter().any(|row| row.id == server_row.id),
        "{CASE}: the skill's row stands and the server's is gone"
    );
    assert!(
        store
            .skills()
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == skill.id),
        "{CASE}: the skill stands"
    );
}

/// MOD-127 M3 D1: a [`Binding`] carries its target, kind included, so a skill's row and a
/// server's row listed from one home read back as [`BindingRef::Skill`] and
/// [`BindingRef::McpServer`], and an attach returns the row with the target it was asked under.
pub(super) async fn a_binding_reads_back_its_target_kind<S: WriteStore>(store: &S) {
    const CASE: &str = "a_binding_reads_back_its_target_kind";
    let (skill, _) = store
        .create_skill(new_skill("lint", "Run the linter."))
        .await
        .expect(CASE);
    let server = made_mcp(CASE, store, "lint-docs").await;
    let skill_target = BindingRef::Skill(skill.id);
    let server_target = BindingRef::McpServer(server.id);
    for (target, home) in [
        (skill_target, BindingHome::Global),
        (server_target, BindingHome::Global),
        (skill_target, BindingHome::Project(ids::PROJECT_HTUI)),
        (server_target, BindingHome::Project(ids::PROJECT_HTUI)),
    ] {
        let key = match home {
            BindingHome::Project(project) => BindingKey::project(target, project),
            _ => BindingKey::global(target),
        };
        let row = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        )
        .expect("an attach carries its row");
        assert_eq!(row.target, target, "{CASE}: the attach returns its target");
        let listed: Vec<BindingRef> = store
            .skill_bindings(home)
            .await
            .expect(CASE)
            .into_iter()
            .filter(|listed| listed.id == row.id)
            .map(|listed| listed.target)
            .collect();
        assert_eq!(listed, [target], "{CASE}: {home:?} lists it with its kind");
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-127 M3 T3: the command registry and its attachments (plan D3, D5)
// ------------------------------------------------------------------------------------------------

/// A command request with a fresh id, no description and a one-line body.
pub(super) fn new_command(name: &str) -> NewCommand {
    NewCommand {
        id: CommandId::new(),
        name: name.to_owned(),
        description: String::new(),
        body: format!("Do the {name} step."),
        created_by: ids::USER,
    }
}

/// The key of an entry's attachment at any of the five levels.
pub(super) fn entry_key(
    target: BindingRef,
    workspace: Option<WorkspaceId>,
    project: Option<ProjectId>,
    item_kind: Option<ItemKindId>,
    phase: Option<PhaseId>,
) -> BindingKey {
    BindingKey {
        target,
        workspace,
        project,
        item_kind,
        phase,
    }
}

/// The five levels' keys of one entry, in specificity order, each with the home that lists it.
pub(super) fn entry_levels(target: BindingRef) -> [(BindingKey, BindingHome); 5] {
    let project = Some(ids::PROJECT_HTUI);
    let home = BindingHome::Project(ids::PROJECT_HTUI);
    [
        (
            entry_key(target, None, None, None, None),
            BindingHome::Global,
        ),
        (
            entry_key(target, Some(ids::WORKSPACE_PLATFORM), None, None, None),
            BindingHome::Workspace(ids::WORKSPACE_PLATFORM),
        ),
        (entry_key(target, None, project, None, None), home),
        (
            entry_key(target, None, project, Some(ids::KIND_HTUI_FEAT), None),
            home,
        ),
        (
            entry_key(target, None, project, None, Some(ids::PHASE_HTUI_IMPLEMENT)),
            home,
        ),
    ]
}

/// The rows of `home` that attach `target`.
pub(super) async fn entry_rows_at<S: WriteStore>(
    case: &str,
    store: &S,
    home: BindingHome,
    target: BindingRef,
) -> Vec<Binding> {
    store
        .skill_bindings(home)
        .await
        .expect(case)
        .into_iter()
        .filter(|row| row.target == target)
        .collect()
}

/// A command created through the store, or a panic naming the case.
pub(super) async fn made_command<S: WriteStore>(case: &str, store: &S, name: &str) -> Command {
    store
        .create_command(new_command(name))
        .await
        .unwrap_or_else(|error| panic!("{case}: create `{name}`: {error:?}"))
}

/// The commands' names, as listed.
pub(super) async fn command_names<S: WriteStore>(case: &str, store: &S) -> Vec<String> {
    store
        .commands()
        .await
        .expect(case)
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// MOD-127 M3 D3: a command is created once, listed in name byte order, edited under
/// compare-and-set on `updated_at` (`NotFound`, then `Stale`, then `Constraint`) and deleted once.
pub(super) async fn command_create_edit_delete_with_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "command_create_edit_delete_with_cas";
    assert!(
        store.commands().await.expect(CASE).is_empty(),
        "{CASE}: the demo fixture has no command"
    );

    let mut review = new_command("review");
    review.description = "Reviews the diff.".to_owned();
    review.body = "Review the diff.\nName every finding.".to_owned();
    let created = store.create_command(review.clone()).await.expect(CASE);
    assert_eq!(
        (
            created.id,
            created.name.as_str(),
            created.description.as_str(),
            created.body.as_str(),
            created.created_by,
        ),
        (
            review.id,
            "review",
            "Reviews the diff.",
            "Review the diff.\nName every finding.",
            ids::USER,
        ),
        "{CASE}: the row is what was asked for"
    );
    assert_eq!(
        created.created_at, created.updated_at,
        "{CASE}: both stamps are the store's clock"
    );

    let dash = made_command(CASE, store, "a-b").await;
    let plain = made_command(CASE, store, "ab").await;
    assert_eq!(
        command_names(CASE, store).await,
        ["a-b", "ab", "review"],
        "{CASE}: name byte order (`-` before `b`), as `COLLATE \"C\"`"
    );
    assert_eq!(
        store
            .commands()
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == created.id),
        Some(created.clone()),
        "{CASE}: a row reads back whole"
    );

    constraint_exactly(
        CASE,
        store
            .create_command(NewCommand {
                name: "other".to_owned(),
                ..review.clone()
            })
            .await,
        &already_exists("command", review.id),
        "a taken id",
    );
    constraint_exactly(
        CASE,
        store.create_command(new_command("review")).await,
        &already_exists("command", "review"),
        "a taken name",
    );
    let mut stranger = new_command("stranger");
    stranger.created_by = UserId::new();
    constraint_exactly(
        CASE,
        store.create_command(stranger.clone()).await,
        &references_no_row("command.created_by", stranger.created_by, "app_user"),
        "a created_by that names no app_user",
    );
    // The creator is judged before the id and the name.
    let mut everything_wrong = new_command("review");
    everything_wrong.id = review.id;
    everything_wrong.created_by = stranger.created_by;
    constraint_exactly(
        CASE,
        store.create_command(everything_wrong).await,
        &references_no_row("command.created_by", stranger.created_by, "app_user"),
        "an unknown creator beside a taken id and a taken name",
    );
    assert_eq!(
        store.commands().await.expect(CASE).len(),
        3,
        "{CASE}: the refusals wrote nothing"
    );

    let edited = applied(
        CASE,
        store
            .update_command(
                created.id,
                created.updated_at,
                CommandPatch {
                    description: Some("Reviews more.".to_owned()),
                    body: Some("Review the diff twice.".to_owned()),
                    ..CommandPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            edited.id,
            edited.name.as_str(),
            edited.description.as_str(),
            edited.body.as_str(),
            edited.created_at,
        ),
        (
            created.id,
            "review",
            "Reviews more.",
            "Review the diff twice.",
            created.created_at
        ),
        "{CASE}: the patched columns moved and the others stayed"
    );
    assert!(
        edited.updated_at > created.updated_at,
        "{CASE}: the edit moved the token"
    );

    let spent = stale(
        CASE,
        store
            .update_command(
                created.id,
                created.updated_at,
                CommandPatch {
                    description: Some("late".to_owned()),
                    ..CommandPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, edited,
        "{CASE}: a spent token finds the row as it is"
    );
    let spent_and_bad = stale(
        CASE,
        store
            .update_command(
                created.id,
                created.updated_at,
                CommandPatch {
                    name: Some("Not A Name".to_owned()),
                    ..CommandPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent_and_bad, edited,
        "{CASE}: a spent token is Stale even over bad input"
    );
    not_found_on(
        CASE,
        store
            .update_command(
                CommandId::new(),
                created.updated_at,
                CommandPatch::default(),
            )
            .await,
        "command",
        "an unknown id",
    );

    let patch = CommandPatch {
        body: Some("  \n ".to_owned()),
        ..CommandPatch::default()
    };
    let refusal = command_patch_refusal(&edited, &patch)
        .unwrap_or_else(|| panic!("{CASE}: a blank body is refused"));
    constraint_exactly(
        CASE,
        store
            .update_command(edited.id, edited.updated_at, patch)
            .await,
        &refusal,
        "a patch that blanks the body",
    );
    constraint_exactly(
        CASE,
        store
            .update_command(
                edited.id,
                edited.updated_at,
                CommandPatch {
                    name: Some("ab".to_owned()),
                    ..CommandPatch::default()
                },
            )
            .await,
        &already_exists("command", "ab"),
        "a rename into a taken name",
    );
    let renamed = applied(
        CASE,
        store
            .update_command(
                edited.id,
                edited.updated_at,
                CommandPatch {
                    name: Some("check".to_owned()),
                    ..CommandPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (renamed.name.as_str(), renamed.body.as_str()),
        ("check", "Review the diff twice."),
        "{CASE}: a rename into a free name keeps the body"
    );
    let touched = applied(
        CASE,
        store
            .update_command(renamed.id, renamed.updated_at, CommandPatch::default())
            .await
            .expect(CASE),
    );
    assert!(
        touched.updated_at > renamed.updated_at,
        "{CASE}: an all-`None` patch still stamps `updated_at`"
    );

    assert_eq!(
        store.delete_command(dash.id).await.expect(CASE),
        0,
        "{CASE}: a command nothing attaches takes no binding"
    );
    not_found_on(
        CASE,
        store.delete_command(dash.id).await,
        "command",
        "a second delete",
    );
    not_found_on(
        CASE,
        store.delete_command(CommandId::new()).await,
        "command",
        "an unknown id",
    );
    assert_eq!(
        store
            .commands()
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [plain.id, touched.id],
        "{CASE}: the other two stand, in name byte order (ab, check)"
    );
}

/// MOD-127 M3 D3: every rule of the record refuses with the one sentence `model::command` words
/// it in and writes nothing, on create and on edit; a body of exactly
/// [`COMMAND_BODY_MAX`] bytes is taken.
pub(super) async fn command_refuses_by_rule<S: WriteStore>(store: &S) {
    const CASE: &str = "command_refuses_by_rule";
    let with_body = |body: String| NewCommand {
        body,
        ..new_command("review")
    };
    let cases: Vec<(&str, NewCommand)> = vec![
        ("an upper-case name", new_command("Review")),
        ("an empty name", new_command("")),
        ("a leading hyphen", new_command("-review")),
        ("a trailing hyphen", new_command("review-")),
        ("a doubled hyphen", new_command("re--view")),
        ("an underscore", new_command("re_view")),
        ("a slash", new_command("/review")),
        ("a name over 64 bytes", new_command(&"a".repeat(65))),
        ("an empty body", with_body(String::new())),
        ("a body of whitespace", with_body(" \n\t ".to_owned())),
        ("a NUL in the body", with_body("a\0b".to_owned())),
        (
            "a body over the cap",
            with_body("a".repeat(COMMAND_BODY_MAX + 1)),
        ),
        (
            "a NUL in the description",
            NewCommand {
                description: "a\0b".to_owned(),
                ..new_command("review")
            },
        ),
    ];
    for (what, new) in cases {
        let sentence = new_command_refusal(&new)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(CASE, store.create_command(new).await, &sentence, what);
    }
    assert!(
        store.commands().await.expect(CASE).is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let longest = store
        .create_command(NewCommand {
            body: "a".repeat(COMMAND_BODY_MAX),
            ..new_command(&"a".repeat(64))
        })
        .await
        .expect(CASE);
    assert_eq!(
        (longest.name.len(), longest.body.len()),
        (64, COMMAND_BODY_MAX),
        "{CASE}: the longest name and body are taken"
    );

    let kept = made_command(CASE, store, "review").await;
    for (what, patch) in [
        (
            "a rename that is not a name",
            CommandPatch {
                name: Some("Review".to_owned()),
                ..CommandPatch::default()
            },
        ),
        (
            "an empty body",
            CommandPatch {
                body: Some(String::new()),
                ..CommandPatch::default()
            },
        ),
        (
            "a body over the cap",
            CommandPatch {
                body: Some("a".repeat(COMMAND_BODY_MAX + 1)),
                ..CommandPatch::default()
            },
        ),
        (
            "a NUL in the description",
            CommandPatch {
                description: Some("a\0b".to_owned()),
                ..CommandPatch::default()
            },
        ),
    ] {
        let sentence = command_patch_refusal(&kept, &patch)
            .unwrap_or_else(|| panic!("{CASE}: the pure rule refuses {what}"));
        constraint_exactly(
            CASE,
            store.update_command(kept.id, kept.updated_at, patch).await,
            &sentence,
            what,
        );
    }
    assert_eq!(
        store.commands().await.expect(CASE),
        [longest, kept],
        "{CASE}: no refused edit wrote anything"
    );
}

/// MOD-127 M3 D5: a command attaches, changes and detaches at each of the five levels under
/// compare-and-set (`None` means "I expect no row"), each row lists at its own home with its kind,
/// and an unknown command is `NotFound`.
pub(super) async fn command_binding_attach_change_detach_at_each_level<S: WriteStore>(store: &S) {
    const CASE: &str = "command_binding_attach_change_detach_at_each_level";
    let command = made_command(CASE, store, "review").await;
    let target = BindingRef::Command(command.id);
    let global_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);

    not_found_on(
        CASE,
        store
            .set_skill_binding(
                BindingKey::global(BindingRef::Command(CommandId::new())),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await,
        "command",
        "an unknown command",
    );

    for (level, (key, home)) in entry_levels(target).into_iter().enumerate() {
        let what = format!("level {level}");
        let row = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: an attach carries its row"));
        assert_eq!(
            (
                row.target,
                row.workspace_id,
                row.project_id,
                row.item_kind_id,
                row.phase_id,
                row.pinned_version,
                row.activation,
                row.level(),
            ),
            (
                target,
                key.workspace,
                key.project,
                key.item_kind,
                key.phase,
                None,
                Activation::Always,
                key.level(),
            ),
            "{CASE}: {what}: the row sits at its key"
        );
        assert_eq!(
            entry_rows_at(CASE, store, home, target).await,
            std::slice::from_ref(&row),
            "{CASE}: {what}: the home lists it"
        );
        let again = stale(
            CASE,
            store
                .set_skill_binding(
                    key,
                    None,
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        );
        assert_eq!(
            again.as_ref(),
            Some(&row),
            "{CASE}: {what}: `None` finds the row"
        );
        let off = applied(
            CASE,
            store
                .set_skill_binding(
                    key,
                    Some(row.updated_at),
                    BindingChange::Attach(attachment(Activation::Off, 0)),
                )
                .await
                .expect(CASE),
        )
        .unwrap_or_else(|| panic!("{CASE}: {what}: a change carries its row"));
        assert_eq!(
            (off.id, off.activation),
            (row.id, Activation::Off),
            "{CASE}: {what}: a change keeps the id and lands"
        );
        assert!(
            off.updated_at > row.updated_at,
            "{CASE}: {what}: the change moved the token"
        );
        let spent = stale(
            CASE,
            store
                .set_skill_binding(key, Some(row.updated_at), BindingChange::Detach)
                .await
                .expect(CASE),
        );
        assert_eq!(
            spent.as_ref(),
            Some(&off),
            "{CASE}: {what}: a spent token finds the changed row"
        );
        assert_eq!(
            applied(
                CASE,
                store
                    .set_skill_binding(key, Some(off.updated_at), BindingChange::Detach)
                    .await
                    .expect(CASE),
            ),
            None,
            "{CASE}: {what}: a detach carries no row"
        );
        assert!(
            entry_rows_at(CASE, store, home, target).await.is_empty(),
            "{CASE}: {what}: the row is gone"
        );
    }
    assert_eq!(
        store.skill_bindings(BindingHome::Global).await.expect(CASE),
        global_before,
        "{CASE}: no other row moved"
    );
}

/// MOD-127 M3 D5: a command attachment has `mcp_server`'s shape: no versions, no `glob`
/// activation, no globs or languages, a non-negative position, each refusal in the kind's own
/// words and writing nothing; a spent token is `Stale` before the input is judged.
pub(super) async fn a_command_binding_refuses_pin_and_glob<S: WriteStore>(store: &S) {
    const CASE: &str = "a_command_binding_refuses_pin_and_glob";
    let command = made_command(CASE, store, "review").await;
    let target = BindingRef::Command(command.id);
    let key = BindingKey::project(target, ids::PROJECT_HTUI);
    let home = BindingHome::Project(ids::PROJECT_HTUI);
    let kind = BindingKind::Command;
    assert_eq!(
        binding_has_no_versions(kind),
        "a command attachment has no versions, so it cannot be pinned",
        "{CASE}: the kind's own sentence"
    );
    for (what, attachment, sentence) in [
        (
            "a pin",
            Attachment {
                pinned_version: Some(1),
                ..attachment(Activation::Always, 0)
            },
            binding_has_no_versions(kind),
        ),
        (
            "glob activation",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Glob, 0)
            },
            binding_never_globs(kind),
        ),
        (
            "globs under always",
            Attachment {
                globs: vec!["**/*.rs".to_owned()],
                ..attachment(Activation::Always, 0)
            },
            binding_has_no_globs(kind),
        ),
        (
            "languages under off",
            Attachment {
                languages: vec!["rust".to_owned()],
                ..attachment(Activation::Off, 0)
            },
            binding_has_no_globs(kind),
        ),
        (
            "a negative position",
            attachment(Activation::Always, -1),
            negative_position(-1),
        ),
    ] {
        constraint_exactly(
            CASE,
            store
                .set_skill_binding(key, None, BindingChange::Attach(attachment))
                .await,
            &sentence,
            what,
        );
    }
    assert!(
        entry_rows_at(CASE, store, home, target).await.is_empty(),
        "{CASE}: no refusal wrote a row"
    );

    let row = applied(
        CASE,
        store
            .set_skill_binding(
                key,
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    let pinned = || {
        BindingChange::Attach(Attachment {
            pinned_version: Some(1),
            ..attachment(Activation::Always, 0)
        })
    };
    let spent = stale(
        CASE,
        store
            .set_skill_binding(key, None, pinned())
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent.as_ref(),
        Some(&row),
        "{CASE}: a spent token is Stale before the input is judged"
    );
    constraint_exactly(
        CASE,
        store
            .set_skill_binding(key, Some(row.updated_at), pinned())
            .await,
        &binding_has_no_versions(kind),
        "a pin on a change",
    );
    assert_eq!(
        entry_rows_at(CASE, store, home, target).await,
        [row],
        "{CASE}: the refused change left the row"
    );
}

/// MOD-127 M3 D3: `toolbox_binding.ref_id` has no foreign key, so deleting a command takes its
/// own attachments at every level, reports how many, and leaves the other command's, a server's
/// that holds the same id (the binding key carries the kind, D1) and the skills'.
pub(super) async fn deleting_a_command_takes_its_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "deleting_a_command_takes_its_bindings";
    let doomed = made_command(CASE, store, "doomed").await;
    let other = made_command(CASE, store, "other").await;
    // One id, two kinds: only `skill` and `mcp_server` ids are kept disjoint (M2 R1).
    let twin = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::from_uuid(doomed.id.as_uuid()),
            ..new_mcp("twin")
        })
        .await
        .expect(CASE);
    let global_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    let project_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    let attach_all = |target: BindingRef| async move {
        for (key, _) in entry_levels(target) {
            applied(
                CASE,
                store
                    .set_skill_binding(
                        key,
                        None,
                        BindingChange::Attach(attachment(Activation::Always, 0)),
                    )
                    .await
                    .expect(CASE),
            );
        }
    };
    let doomed_target = BindingRef::Command(doomed.id);
    let other_target = BindingRef::Command(other.id);
    let twin_target = BindingRef::McpServer(twin.id);
    for target in [doomed_target, other_target, twin_target] {
        attach_all(target).await;
    }
    assert_eq!(
        store.delete_command(doomed.id).await.expect(CASE),
        5,
        "{CASE}: the five attachments went with the command"
    );
    for (_, home) in entry_levels(doomed_target) {
        assert!(
            entry_rows_at(CASE, store, home, doomed_target)
                .await
                .is_empty(),
            "{CASE}: nothing names the deleted command at {home:?}"
        );
    }
    for target in [other_target, twin_target] {
        for (_, home) in entry_levels(target) {
            assert_eq!(
                entry_rows_at(CASE, store, home, target).await.len(),
                entry_levels(target)
                    .iter()
                    .filter(|(_, level_home)| *level_home == home)
                    .count(),
                "{CASE}: {target:?} keeps its rows at {home:?}"
            );
        }
    }
    let mut left_global = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    left_global.retain(|row| row.target != other_target && row.target != twin_target);
    assert_eq!(left_global, global_before, "{CASE}: the skill rows stand");
    let mut left_project = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    left_project.retain(|row| row.target != other_target && row.target != twin_target);
    assert_eq!(
        left_project, project_before,
        "{CASE}: a project's skill rows stand"
    );
    assert_eq!(
        user_servers(store.mcp_servers().await.expect(CASE))
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [twin.id],
        "{CASE}: the server of the same id stands"
    );

    let revived = store
        .create_command(NewCommand {
            id: doomed.id,
            ..new_command("doomed")
        })
        .await
        .expect(CASE);
    applied(
        CASE,
        store
            .set_skill_binding(
                BindingKey::global(BindingRef::Command(revived.id)),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    );
}
