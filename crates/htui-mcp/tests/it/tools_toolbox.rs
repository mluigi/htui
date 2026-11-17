//! MOD-127 M3 T8: `toolbox_add` (`R-AGT-11`, an unasked add) through `McpHost::client`.
//!
//! The tool creates one toolbox entry, unattached, of the kind its argument names, and answers
//! the entry's kind, id and name only. It is offered only to a scope with `toolbox_writes`, which
//! no scope M3 builds sets (D11, D13). Every Mem case hosts `McpHost<Backend>` over a
//! `MemStore::demo()`; the Postgres case hosts `McpHost<PgStore>` over a throwaway database and is
//! skipped when `HTUI_TEST_DATABASE_URL` is unset.

use std::sync::Arc;

use htui_core::fixtures::ids;
use htui_core::model::{
    BindingRef, CommandId, EnvPresetId, EnvValue, McpServerId, McpTransport, NewCommand,
    NewEnvPreset, NewMcpServer, NewSkill, ProjectId, RunId, SkillId, StepId, Transport, UserId,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::scrub::{Scrubber, Unmasked};
use htui_core::store::{BindingHome, MemStore, StepFence, WriteStore};
use htui_mcp::protocol::CallResult;
use htui_mcp::{ENV_TOKEN, McpClient, McpHost};
use htui_orch::tools::{ToolHost, ToolLease, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A scope that may write the toolbox: no item, no fence (the tool takes none), the given user.
fn scope(user: UserId, project: ProjectId) -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: project,
        item_id: None,
        box_id: ids::BOX,
        user,
        fence: StepFence::Unleased,
        output_kind: None,
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: true,
    }
}

/// A demo-store host and the store behind it.
fn demo() -> (MemStore, McpHost<Backend>) {
    let store = MemStore::demo();
    let host = McpHost::new(Backend::memory(store.clone())).expect("a host");
    (store, host)
}

/// A live session on `scope` and its initialised client. The host and the lease must outlive the
/// client's calls: dropping either ends the session.
async fn open<H: htui_core::store::WorkerHost>(
    host: &McpHost<H>,
    scope: ToolScope,
) -> (ToolLease, McpClient) {
    let lease = host.open(scope).expect("a lease");
    let mut client = host
        .client(&lease.spec.env[ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");
    (lease, client)
}

/// The successful call's JSON.
fn ok(result: &CallResult) -> Value {
    assert!(!result.is_error, "{}", result.text);
    serde_json::from_str(&result.text).expect("the result is JSON")
}

/// The refused call's one-line reason.
fn refused(result: &CallResult) -> &str {
    assert!(result.is_error, "expected a refusal, got {}", result.text);
    &result.text
}

/// A scrubber that cannot mask anything it is given: every text is `Unmasked` (fail closed).
#[derive(Debug)]
struct Unmaskable;

impl Scrubber for Unmaskable {
    fn scrub(&self, _: &mut Value) -> Result<(), Unmasked> {
        Err(Unmasked {
            path: String::new(),
            rule: "test_rule",
        })
    }
}

/// One argument per kind, as an agent writes it.
fn command_args() -> Value {
    json!({
        "kind": "command",
        "name": "review-diff",
        "description": "Reviews the step's diff",
        "body": "Read the diff and list what would break.",
    })
}

fn env_preset_args() -> Value {
    json!({
        "kind": "env_preset",
        "name": "ci",
        "description": "What CI sets",
        "entries": [
            ["RUST_LOG", {"literal": "debug"}],
            ["DEPLOY_TOKEN", {"secret": "CI_DEPLOY_TOKEN"}],
        ],
    })
}

fn mcp_server_args() -> Value {
    json!({
        "kind": "mcp_server",
        "name": "files",
        "description": "A file server",
        "transport": "stdio",
        "command": "mcp-files",
        "args": ["--root", "."],
        "env": [["FILES_ROOT", {"literal": "/srv"}]],
        "allow": ["read_file"],
    })
}

fn skill_args() -> Value {
    json!({
        "kind": "skill",
        "name": "tidy-imports",
        "description": "Sorts imports",
        "body": "Sort the imports of every file you touch.",
    })
}

/// The entry's id as the reply names it.
fn id_of<T: serde::de::DeserializeOwned>(reply: &Value) -> T {
    serde_json::from_value(reply["id"].clone()).expect("an id")
}

/// Every attachment at the global level and at the demo project.
async fn bindings<S: WriteStore>(store: &S) -> Vec<BindingRef> {
    let mut all = Vec::new();
    for home in [BindingHome::Global, BindingHome::Project(ids::PROJECT_HTUI)] {
        all.extend(
            store
                .skill_bindings(home)
                .await
                .expect("bindings")
                .into_iter()
                .map(|row| row.target),
        );
    }
    all
}

/// Calls `toolbox_add` once per kind and checks each entry landed as written, unattached.
async fn creates_each_kind<S: WriteStore>(client: &mut McpClient, store: &S, user: UserId) {
    let before = bindings(store).await;
    let mut made = Vec::new();

    let reply = ok(&client
        .call("toolbox_add", command_args())
        .await
        .expect("a call"));
    assert_eq!(
        (&reply["kind"], &reply["name"]),
        (&json!("command"), &json!("review-diff"))
    );
    let command: CommandId = id_of(&reply);
    let row = store
        .commands()
        .await
        .expect("commands")
        .into_iter()
        .find(|row| row.id == command)
        .expect("the command landed");
    assert_eq!(
        (
            row.name.as_str(),
            row.description.as_str(),
            row.body.as_str()
        ),
        (
            "review-diff",
            "Reviews the step's diff",
            "Read the diff and list what would break."
        )
    );
    assert_eq!(row.created_by, user);
    made.push(BindingRef::from(command));

    let reply = ok(&client
        .call("toolbox_add", env_preset_args())
        .await
        .expect("a call"));
    assert_eq!(
        (&reply["kind"], &reply["name"]),
        (&json!("env_preset"), &json!("ci"))
    );
    let preset: EnvPresetId = id_of(&reply);
    let row = store
        .env_presets()
        .await
        .expect("env presets")
        .into_iter()
        .find(|row| row.id == preset)
        .expect("the preset landed");
    assert_eq!(
        row.entries,
        [
            ("RUST_LOG".to_owned(), EnvValue::Literal("debug".to_owned())),
            (
                "DEPLOY_TOKEN".to_owned(),
                EnvValue::Secret("CI_DEPLOY_TOKEN".to_owned())
            ),
        ]
    );
    assert_eq!(
        (row.description.as_str(), row.created_by),
        ("What CI sets", user)
    );
    made.push(BindingRef::from(preset));

    let reply = ok(&client
        .call("toolbox_add", mcp_server_args())
        .await
        .expect("a call"));
    assert_eq!(
        (&reply["kind"], &reply["name"]),
        (&json!("mcp_server"), &json!("files"))
    );
    let server: McpServerId = id_of(&reply);
    let row = store
        .mcp_servers()
        .await
        .expect("servers")
        .into_iter()
        .find(|row| row.id == server)
        .expect("the server landed");
    assert_eq!(row.transport, McpTransport::Stdio);
    assert_eq!(
        (row.command.as_str(), row.args.as_slice()),
        ("mcp-files", &["--root".to_owned(), ".".to_owned()][..])
    );
    assert_eq!(row.url, None);
    assert_eq!(
        row.env,
        [(
            "FILES_ROOT".to_owned(),
            EnvValue::Literal("/srv".to_owned())
        )]
    );
    assert_eq!(
        (row.allow.as_slice(), row.deny.as_slice()),
        (&["read_file".to_owned()][..], &[][..])
    );
    assert!(row.headers.is_empty());
    assert_eq!(row.created_by, user);
    made.push(BindingRef::from(server));

    let reply = ok(&client
        .call("toolbox_add", skill_args())
        .await
        .expect("a call"));
    assert_eq!(
        (&reply["kind"], &reply["name"]),
        (&json!("skill"), &json!("tidy-imports"))
    );
    let skill: SkillId = id_of(&reply);
    let row = store
        .skills()
        .await
        .expect("skills")
        .into_iter()
        .find(|row| row.id == skill)
        .expect("the skill landed");
    assert_eq!(
        (row.description.as_str(), row.created_by),
        ("Sorts imports", user)
    );
    let versions = store.skill_versions(skill).await.expect("versions");
    assert_eq!(versions.len(), 1, "version 1 only");
    assert_eq!(
        versions[0].body,
        "Sort the imports of every file you touch."
    );
    made.push(BindingRef::from(skill));

    let after = bindings(store).await;
    assert_eq!(after, before, "nothing was attached");
    assert!(after.iter().all(|target| !made.contains(target)));
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// D11: one call per kind; each entry lands unattached, attributed to the scope's user.
#[tokio::test]
async fn toolbox_add_creates_each_kind_unattached() {
    let (store, host) = demo();
    let (_lease, mut client) = open(&host, scope(ids::USER, ids::PROJECT_HTUI)).await;
    creates_each_kind(&mut client, &store, ids::USER).await;
}

/// D11 on Postgres: the same four creates through `PgStore`'s `WorkerStore`.
#[tokio::test]
async fn toolbox_add_creates_each_kind_unattached_on_postgres() {
    let Some(db) = htui_store::testkit::fresh_db().await else {
        return;
    };
    let user = db.store.this_user();
    {
        let host = McpHost::new(db.store.clone()).expect("a host");
        let (_lease, mut client) = open(&host, scope(user, ids::PROJECT_HTUI)).await;
        creates_each_kind(&mut client, &db.store, user).await;
    }
    db.drop_db().await;
}

/// D11: `WorkerStore`'s four creates forward to `WriteStore` on the `MemStore`.
#[tokio::test]
async fn the_worker_store_creates_each_kind_on_mem() {
    use htui_core::store::WorkerStore;
    let store = MemStore::demo();
    let command = WorkerStore::create_command(
        &store,
        NewCommand {
            id: CommandId::new(),
            name: "plan-it".to_owned(),
            description: String::new(),
            body: "Plan it.".to_owned(),
            created_by: ids::USER,
        },
    )
    .await
    .expect("a command");
    let preset = WorkerStore::create_env_preset(
        &store,
        NewEnvPreset {
            id: EnvPresetId::new(),
            name: "dev".to_owned(),
            description: String::new(),
            entries: vec![("RUST_LOG".to_owned(), EnvValue::Literal("info".to_owned()))],
            created_by: ids::USER,
        },
    )
    .await
    .expect("a preset");
    let server = WorkerStore::create_mcp_server(
        &store,
        NewMcpServer {
            id: McpServerId::new(),
            name: "web".to_owned(),
            description: String::new(),
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            url: Some("https://mcp.example.test/v1".to_owned()),
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        },
    )
    .await
    .expect("a server");
    let (skill, version) = WorkerStore::create_skill(
        &store,
        NewSkill {
            id: SkillId::new(),
            name: "plan-well".to_owned(),
            description: String::new(),
            body: "Plan well.".to_owned(),
            source: json!({}),
            created_by: ids::USER,
        },
    )
    .await
    .expect("a skill");
    assert_eq!(
        (
            command.name.as_str(),
            preset.name.as_str(),
            server.name.as_str(),
            skill.name.as_str(),
            version.body.as_str()
        ),
        ("plan-it", "dev", "web", "plan-well", "Plan well.")
    );
}

/// D4, D11: a literal under a key that looks secret is the store's refusal, worded by the rule;
/// the value is not echoed and nothing is written.
#[tokio::test]
async fn a_literal_secret_is_refused_with_the_rule_sentence() {
    let (store, host) = demo();
    let (_lease, mut client) = open(&host, scope(ids::USER, ids::PROJECT_HTUI)).await;
    for (args, what) in [
        (
            json!({
                "kind": "env_preset",
                "name": "leaky",
                "entries": [["API_TOKEN", {"literal": "plain-value-77"}]],
            }),
            "env",
        ),
        (
            json!({
                "kind": "mcp_server",
                "name": "leaky",
                "transport": "http",
                "url": "https://mcp.example.test/v1",
                "headers": [["Authorization", {"literal": "plain-value-77"}]],
            }),
            "header",
        ),
    ] {
        let answer = client.call("toolbox_add", args).await.expect("a call");
        let key = if what == "env" {
            "API_TOKEN"
        } else {
            "Authorization"
        };
        assert_eq!(
            refused(&answer),
            format!(
                "refused: the {what} `{key}` looks like a secret: store it as a secret \
                 reference (`secret`), not as a literal value"
            )
        );
        assert!(!answer.text.contains("plain-value-77"));
    }
    assert!(store.env_presets().await.expect("presets").is_empty());
    assert!(
        !store
            .mcp_servers()
            .await
            .expect("servers")
            .iter()
            .any(|row| row.name == "leaky")
    );
}

/// D11: the argument is a closed shape per kind: an `id`, a `created_by` or any other unknown
/// field is refused before anything is written, as is an unknown kind.
#[tokio::test]
async fn an_unknown_field_is_refused() {
    let (store, host) = demo();
    let (_lease, mut client) = open(&host, scope(ids::USER, ids::PROJECT_HTUI)).await;
    let mut with_id = command_args();
    with_id["id"] = json!(CommandId::new());
    let mut with_author = skill_args();
    with_author["created_by"] = json!(ids::USER);
    let mut with_extra = env_preset_args();
    with_extra["attach"] = json!("global");
    for args in [
        with_id,
        with_author,
        with_extra,
        json!({"kind": "persona", "name": "x"}),
    ] {
        let answer = client
            .call("toolbox_add", args.clone())
            .await
            .expect("a call");
        assert!(
            refused(&answer).starts_with("invalid arguments: "),
            "{args}: {}",
            answer.text
        );
    }
    assert!(store.commands().await.expect("commands").is_empty());
    assert!(store.env_presets().await.expect("presets").is_empty());
    assert!(
        !store
            .skills()
            .await
            .expect("skills")
            .iter()
            .any(|row| row.name == "tidy-imports")
    );
}

/// I-5: every text goes through the scrubber, fail closed: a text it cannot mask is refused by
/// rule and nothing is written.
#[tokio::test]
async fn an_unmaskable_text_is_refused_and_writes_nothing() {
    let store = MemStore::demo();
    let host = McpHost::new(Backend::memory(store.clone()))
        .expect("a host")
        .with_scrubber(Arc::new(Unmaskable));
    let (_lease, mut client) = open(&host, scope(ids::USER, ids::PROJECT_HTUI)).await;
    let answer = client
        .call("toolbox_add", command_args())
        .await
        .expect("a call");
    assert_eq!(
        refused(&answer),
        "refused: the text matched credential rule test_rule; nothing was written"
    );
    assert!(store.commands().await.expect("commands").is_empty());
}

/// D11: the tool is listed, and callable, only when the scope has `toolbox_writes`.
#[tokio::test]
async fn toolbox_add_is_offered_only_with_toolbox_writes() {
    let (store, host) = demo();
    let writes = scope(ids::USER, ids::PROJECT_HTUI);
    let (_lease, mut client) = open(
        &host,
        ToolScope {
            toolbox_writes: false,
            ..writes.clone()
        },
    )
    .await;
    let names = client.tool_names().await.expect("tools/list");
    assert!(!names.iter().any(|name| name == "toolbox_add"), "{names:?}");
    let answer = client
        .call("toolbox_add", command_args())
        .await
        .expect("a call");
    assert_eq!(refused(&answer), "unknown tool: toolbox_add");
    assert!(store.commands().await.expect("commands").is_empty());

    let lease = host.open(writes.clone()).expect("a lease");
    assert!(lease.tools.iter().any(|tool| tool == "toolbox_add"));
    let (_lease, mut client) = open(&host, writes).await;
    let names = client.tool_names().await.expect("tools/list");
    assert!(names.iter().any(|name| name == "toolbox_add"), "{names:?}");
}

/// D13: the scopes M3 builds (an item step, a chat, a promoted step's chat; a help turn opens
/// none) carry `toolbox_writes: false`, so none is offered `toolbox_add`.
#[tokio::test]
async fn no_scope_m3_builds_offers_it() {
    let (_store, host) = demo();
    let base = ToolScope {
        toolbox_writes: false,
        ..scope(ids::USER, ids::PROJECT_HTUI)
    };
    for (shape, on) in [
        (
            "item step",
            ToolScope {
                item_id: Some(ids::HTUI_ANA_2),
                output_kind: Some("plan".to_owned()),
                command_queue: true,
                fence: StepFence::Lease(uuid::Uuid::new_v4()),
                ..base.clone()
            },
        ),
        ("chat", base.clone()),
        (
            "promoted chat",
            ToolScope {
                item_id: Some(ids::HTUI_ANA_2),
                transport: Transport::Cli,
                ..base.clone()
            },
        ),
    ] {
        let lease = host.open(on).expect("a lease");
        assert!(
            !lease.tools.iter().any(|tool| tool == "toolbox_add"),
            "{shape}: {:?}",
            lease.tools
        );
    }
}

/// D11, `R-SEC-2`: the reply names the entry (kind, id, name) and nothing else: not a secret
/// reference's name, not a literal value.
#[tokio::test]
async fn a_reply_never_echoes_a_secret_reference_value() {
    let (_store, host) = demo();
    let (_lease, mut client) = open(&host, scope(ids::USER, ids::PROJECT_HTUI)).await;
    let answer = client
        .call("toolbox_add", env_preset_args())
        .await
        .expect("a call");
    let reply = ok(&answer);
    let mut keys: Vec<&str> = reply
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["id", "kind", "name"]);
    for hidden in ["CI_DEPLOY_TOKEN", "DEPLOY_TOKEN", "RUST_LOG", "debug"] {
        assert!(!answer.text.contains(hidden), "{hidden}: {}", answer.text);
    }
}
