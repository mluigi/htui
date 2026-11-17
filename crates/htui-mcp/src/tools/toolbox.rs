//! `toolbox_add` (MOD-127 M3 D11, `R-AGT-11`): adds one toolbox entry, unasked and unattached.
//!
//! The argument is one closed shape per kind, tagged by `kind`: a command, an environment preset,
//! an MCP server or a skill, each the record's fields without `id` and `created_by` (the
//! `McpServerDraft` pattern). The tool mints the id (UUIDv7) and takes the author from the scope.
//! Every text is scrubbed first, fail closed (I-5); the store's own refusals word a bad shape,
//! among them a literal under a key that looks secret (D4). A secret is held by reference only, so
//! a secret value is never an argument. The tool never edits, deletes or attaches: those ask
//! under `R-AGT-11` and have no tool in M3. It is offered only when the scope's `toolbox_writes`
//! is set, which no scope M3 builds does (D13).

use htui_core::model::{
    CommandId, EnvPresetId, EnvValue, McpServerId, McpTransport, NewCommand, NewEnvPreset,
    NewMcpServer, NewSkill, SkillId,
};
use htui_core::scrub::Scrubber;
use serde_json::{Value, json};

use super::{Ctx, ToolDef, ToolError, ToolResult, args, schema_of, scrubbed, store_error};

// The kind picks the shape; each shape refuses a field it does not name (an `id`, a `created_by`).
// [`schema`] lists the shapes as one object. Plain comments, not docs, on the draft types:
// schemars would hand a doc to the agent as a description.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ToolboxArgs {
    /// A named instruction the prompt inlines, called as `/<name>`.
    Command(CommandDraft),
    /// Environment variables an item step's agent starts with.
    EnvPreset(EnvPresetDraft),
    /// An MCP server an agent is handed.
    McpServer(McpServerDraft),
    /// A skill, created at version 1.
    Skill(SkillDraft),
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CommandDraft {
    /// 1-64 of `[a-z0-9-]`, no leading, trailing or doubled hyphen; unique.
    name: String,
    /// A one-line description.
    #[serde(default)]
    description: String,
    /// The instruction, at most 32768 bytes.
    body: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EnvPresetDraft {
    /// `^[a-z][a-z0-9_-]{0,31}$`; unique.
    name: String,
    /// A one-line description.
    #[serde(default)]
    description: String,
    /// `[name, value]` pairs, at least one. A key that looks secret takes a `secret` reference.
    entries: Vec<(String, ValueDraft)>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpServerDraft {
    /// `^[a-z][a-z0-9_-]{0,31}$`, never `htui`; unique.
    name: String,
    /// A one-line description.
    #[serde(default)]
    description: String,
    /// How an agent reaches the server.
    transport: TransportDraft,
    /// The program to start (`stdio`).
    #[serde(default)]
    command: String,
    /// The program's arguments (`stdio`).
    #[serde(default)]
    args: Vec<String>,
    /// The endpoint (`http`).
    #[serde(default)]
    url: Option<String>,
    /// `[name, value]` HTTP headers (`http`). A key that looks secret takes a `secret` reference.
    #[serde(default)]
    headers: Vec<(String, ValueDraft)>,
    /// `[name, value]` environment variables of the program (`stdio`).
    #[serde(default)]
    env: Vec<(String, ValueDraft)>,
    /// Tool names pre-approved for the agent.
    #[serde(default)]
    allow: Vec<String>,
    /// Tool names removed from the agent.
    #[serde(default)]
    deny: Vec<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SkillDraft {
    /// 1-64 of `[a-z0-9-]`, no leading, trailing or doubled hyphen; unique.
    name: String,
    /// A one-line description.
    #[serde(default)]
    description: String,
    /// Version 1's body; not blank.
    body: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum ValueDraft {
    /// The text itself; refused under a key that looks secret.
    Literal(String),
    /// The name of a project secret, never its value.
    Secret(String),
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TransportDraft {
    /// A child process the agent starts.
    Stdio,
    /// A remote endpoint.
    Http,
}

/// Advertised when the scope may write the toolbox (D11).
pub(crate) const DEF: ToolDef = ToolDef {
    name: "toolbox_add",
    description: "Adds a command, env preset, MCP server or skill to the toolbox, unattached.",
    schema,
    advertised: |scope, _| scope.toolbox_writes,
};

/// The argument schema: one flat object. An agent's API refuses `oneOf`/`anyOf`/`allOf` at a tool
/// schema's top, which is what [`ToolboxArgs`] derives, so `kind` names the shape and every field
/// of every kind is a property whose description names the kinds that take it. The decode stays
/// per kind ([`args`] over [`ToolboxArgs`]): a field the named kind does not take is refused.
fn schema() -> Value {
    let kinds: [(&str, Value); 4] = [
        ("command", schema_of::<CommandDraft>()),
        ("env_preset", schema_of::<EnvPresetDraft>()),
        ("mcp_server", schema_of::<McpServerDraft>()),
        ("skill", schema_of::<SkillDraft>()),
    ];
    let mut properties = serde_json::Map::new();
    properties.insert(
        "kind".to_owned(),
        json!({
            "type": "string",
            "enum": kinds.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            "description": "Which entry to add; it decides the fields taken.",
        }),
    );
    // Per property: its schema (the first kind's) and, per kind that takes it, its description.
    let mut taken: Vec<Taken<'_>> = Vec::new();
    let mut defs = serde_json::Map::new();
    for (kind, draft) in &kinds {
        let required: Vec<&str> = draft["required"]
            .as_array()
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for (name, property) in draft["properties"].as_object().into_iter().flatten() {
            let mut doc = property["description"].as_str().unwrap_or("").to_owned();
            if required.contains(&name.as_str()) {
                doc.push_str(" Required.");
            }
            match taken.iter_mut().find(|(known, _, _)| known == name) {
                Some((_, _, docs)) => docs.push((kind, doc)),
                None => taken.push((name.clone(), property.clone(), vec![(kind, doc)])),
            }
        }
        for (name, def) in draft["$defs"].as_object().into_iter().flatten() {
            defs.entry(name.clone()).or_insert_with(|| def.clone());
        }
    }
    for (name, mut property, docs) in taken {
        let description = if docs.iter().all(|(_, doc)| *doc == docs[0].1) {
            let kinds: Vec<&str> = docs.iter().map(|(kind, _)| *kind).collect();
            format!("{} ({})", docs[0].1, kinds.join(", "))
        } else {
            docs.iter()
                .map(|(kind, doc)| format!("{kind}: {doc}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        if let Some(object) = property.as_object_mut() {
            object.insert("description".to_owned(), Value::String(description));
            // A per-kind default reads as one kind's; the descriptions say what is optional.
            object.remove("default");
        }
        properties.insert(name, property);
    }
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "required": ["kind", "name"],
        "additionalProperties": false,
    });
    if !defs.is_empty() {
        schema["$defs"] = Value::Object(defs);
    }
    schema
}

/// One property of [`schema`]: its name, its schema, and each kind that takes it with its doc.
type Taken<'a> = (String, Value, Vec<(&'a str, String)>);

/// `{"kind": "<kind>", "id": "<uuid>", "name": "<name>"}`: the entry, never its contents.
pub(crate) async fn call<H: htui_core::store::WorkerHost>(
    ctx: Ctx<'_, H>,
    arguments: Value,
) -> ToolResult {
    let draft: ToolboxArgs = args(arguments)?;
    let session = ctx.session;
    let scrub = Scrub(session.scrubber.as_ref());
    let user = session.scope.user;
    let store = &session.store;
    match draft {
        ToolboxArgs::Command(draft) => {
            let new = NewCommand {
                id: CommandId::new(),
                name: scrub.text(draft.name)?,
                description: scrub.text(draft.description)?,
                body: scrub.text(draft.body)?,
                created_by: user,
            };
            let row = htui_core::store::WorkerStore::create_command(store, new)
                .await
                .map_err(store_error)?;
            Ok(reply("command", row.id, &row.name))
        }
        ToolboxArgs::EnvPreset(draft) => {
            let new = NewEnvPreset {
                id: EnvPresetId::new(),
                name: scrub.text(draft.name)?,
                description: scrub.text(draft.description)?,
                entries: scrub.pairs(draft.entries)?,
                created_by: user,
            };
            let row = htui_core::store::WorkerStore::create_env_preset(store, new)
                .await
                .map_err(store_error)?;
            Ok(reply("env_preset", row.id, &row.name))
        }
        ToolboxArgs::McpServer(draft) => {
            let new = NewMcpServer {
                id: McpServerId::new(),
                name: scrub.text(draft.name)?,
                description: scrub.text(draft.description)?,
                transport: match draft.transport {
                    TransportDraft::Stdio => McpTransport::Stdio,
                    TransportDraft::Http => McpTransport::Http,
                },
                command: scrub.text(draft.command)?,
                args: scrub.texts(draft.args)?,
                url: draft.url.map(|url| scrub.text(url)).transpose()?,
                headers: scrub.pairs(draft.headers)?,
                env: scrub.pairs(draft.env)?,
                allow: scrub.texts(draft.allow)?,
                deny: scrub.texts(draft.deny)?,
                created_by: user,
            };
            let row = htui_core::store::WorkerStore::create_mcp_server(store, new)
                .await
                .map_err(store_error)?;
            Ok(reply("mcp_server", row.id, &row.name))
        }
        ToolboxArgs::Skill(draft) => {
            let new = NewSkill {
                id: SkillId::new(),
                name: scrub.text(draft.name)?,
                description: scrub.text(draft.description)?,
                body: scrub.text(draft.body)?,
                source: json!({}),
                created_by: user,
            };
            let (row, _) = htui_core::store::WorkerStore::create_skill(store, new)
                .await
                .map_err(store_error)?;
            Ok(reply("skill", row.id, &row.name))
        }
    }
}

/// The answer: what was made, by kind, id and name only.
fn reply(kind: &str, id: impl serde::Serialize, name: &str) -> Value {
    json!({"kind": kind, "id": id, "name": name})
}

/// The session's scrubber over every text of a draft (I-5, fail closed).
struct Scrub<'a>(&'a dyn Scrubber);

impl Scrub<'_> {
    fn text(&self, text: String) -> Result<String, ToolError> {
        scrubbed(self.0, text)
    }

    fn texts(&self, texts: Vec<String>) -> Result<Vec<String>, ToolError> {
        texts.into_iter().map(|text| self.text(text)).collect()
    }

    fn pairs(
        &self,
        pairs: Vec<(String, ValueDraft)>,
    ) -> Result<Vec<(String, EnvValue)>, ToolError> {
        pairs
            .into_iter()
            .map(|(key, value)| {
                let value = match value {
                    ValueDraft::Literal(text) => EnvValue::Literal(self.text(text)?),
                    ValueDraft::Secret(name) => EnvValue::Secret(self.text(name)?),
                };
                Ok((self.text(key)?, value))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::DEF;

    /// An agent's API takes an object schema with no `oneOf`/`anyOf`/`allOf` at its top, so the
    /// per-kind shapes are listed as one object: `kind` names the shape, every field of every
    /// kind is a property, and the decode stays per kind.
    #[test]
    fn the_schema_is_one_flat_object() {
        let schema = (DEF.schema)();
        assert_eq!(schema["type"], "object", "{schema}");
        for combinator in ["oneOf", "anyOf", "allOf"] {
            assert!(schema.get(combinator).is_none(), "{combinator}: {schema}");
        }
        assert_eq!(
            schema["properties"]["kind"]["enum"],
            serde_json::json!(["command", "env_preset", "mcp_server", "skill"])
        );
        let mut names: Vec<&str> = schema["properties"]
            .as_object()
            .expect("properties")
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "allow",
                "args",
                "body",
                "command",
                "deny",
                "description",
                "entries",
                "env",
                "headers",
                "kind",
                "name",
                "transport",
                "url"
            ]
        );
        assert_eq!(schema["required"], serde_json::json!(["kind", "name"]));
        assert_eq!(schema["additionalProperties"], Value::Bool(false));
        let refs = schema.to_string();
        for target in ["ValueDraft", "TransportDraft"] {
            if refs.contains(&format!("#/$defs/{target}")) {
                assert!(schema["$defs"].get(target).is_some(), "{target}: {schema}");
            }
        }
    }
}
