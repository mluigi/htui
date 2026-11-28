//! The tool table (MOD-11 blueprint §2.10): twenty-eight tools, fixed here once (MOD-127 M3 D11
//! adds `toolbox_add`; MOD-112 M1 D11 appends the workspace reads `item_query` and `item_read`;
//! MOD-112 M2 appends `document_read`, `requirement_query`, `requirement_read` and
//! `transcript_read`; MOD-112 M5 appends `item_create`; MOD-118 M4 D6 appends
//! `requirement_propose`; MOD-136 M2 S7 appends the coordinator's reads `run_query` and
//! `waiting_query` and its proposals `follow_up_propose`, `resolution_propose` and
//! `citation_propose`, offered to a coordinator turn alone; MOD-136 M2 S9 appends its enqueue
//! request `item_enqueue`, offered to a coordinator turn on a host with a run starter; MOD-136 M4 S5
//! appends `coordinator_relay`, offered to a workspace coordinator's turn on a host with a relayer).
//!
//! [`ALL`]'s order is `tools/list`'s order and a pin. Each file exports a [`ToolDef`] named `DEF`
//! and an `async fn call`; a tool's owning task replaces both in its own file and never edits this
//! one. A tool whose `advertised` answers `false` for a scope is absent from that session's
//! `tools/list` and refused by `tools/call` (I-7).

use htui_core::model::{CoordinatorOwner, Item, ItemKind, ProjectId, ReadReach};
use htui_core::reads::{self, ReadRefusal};
use htui_core::scrub::Scrubber;
use htui_core::store::{StoreError, WorkerStore};
use htui_orch::tools::ToolScope;
use serde_json::Value;

use crate::host::Session;
use crate::protocol::Progress;
pub(crate) use command_async::LiveCommands;

mod box_profile;
mod citation_propose;
mod command;
mod command_async;
mod command_log;
mod coordinator_relay;
mod document;
mod document_read;
mod follow_up_propose;
mod item_create;
mod item_enqueue;
mod item_query;
mod item_read;
mod link;
mod note;
mod permission;
mod requirement_propose;
mod requirement_query;
mod requirement_read;
mod resolution_propose;
mod run_query;
mod search;
mod status;
mod toolbox;
mod transcript_read;
mod waiting_query;

/// One tool: its name, its one-sentence description, its argument schema and when it is offered.
pub(crate) struct ToolDef {
    /// The name the agent calls (`mcp__htui__<name>`).
    pub(crate) name: &'static str,
    /// One sentence the agent reads.
    pub(crate) description: &'static str,
    /// The argument object's JSON Schema (schemars, `$schema` key removed).
    pub(crate) schema: fn() -> Value,
    /// Whether a session with this scope on this host is offered the tool.
    pub(crate) advertised: fn(&ToolScope, &HostCaps) -> bool,
}

/// What the host can do beyond the store, for `advertised`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HostCaps {
    /// A concept index is attached (D12): `search_concepts` can be offered.
    pub(crate) search: bool,
    /// MOD-136 M2 S9: a run starter is attached: `item_enqueue` can be offered.
    pub(crate) enqueue: bool,
    /// MOD-136 M4 S5: a turn relayer is attached: `coordinator_relay` can be offered.
    pub(crate) relay: bool,
}

/// Table order is `tools/list` order and a pin.
pub(crate) const ALL: [&ToolDef; 28] = [
    &box_profile::DEF,
    &document::DEF,
    &note::DEF,
    &status::DEF,
    &link::DEF,
    &search::DEF,
    &command::DEF,
    &command_log::DEF,
    &command_async::START,
    &command_async::WAIT,
    &command_async::CANCEL,
    &permission::DEF,
    &toolbox::DEF,
    &item_query::DEF,
    &item_read::DEF,
    &document_read::DEF,
    &requirement_query::DEF,
    &requirement_read::DEF,
    &transcript_read::DEF,
    &item_create::DEF,
    &requirement_propose::DEF,
    &run_query::DEF,
    &waiting_query::DEF,
    &follow_up_propose::DEF,
    &resolution_propose::DEF,
    &citation_propose::DEF,
    &item_enqueue::DEF,
    &coordinator_relay::DEF,
];

/// What a call sees: its session (scope, store, fence), the host it reads through, and the
/// client's progress token when it sent one.
pub(crate) struct Ctx<'a, H: htui_core::store::WorkerHost> {
    /// The session the token named.
    pub(crate) session: &'a Session<H::Store>,
    /// The host the session was opened on: reads (`box_profile`) go through it.
    pub(crate) host: H,
    /// `Some` when the client asked for progress (B-11).
    pub(crate) progress: Option<Progress>,
}

/// One-line reason; becomes `isError: true` (D2, "Tools").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolError(pub(crate) String);

/// `Ok` becomes the result's text as compact JSON.
pub(crate) type ToolResult = Result<Value, ToolError>;

/// Runs the tool `name`. The caller has already checked that it is advertised.
pub(crate) async fn dispatch<H: htui_core::store::WorkerHost>(
    name: &str,
    ctx: Ctx<'_, H>,
    args: Value,
) -> ToolResult {
    match name {
        "box_profile" => box_profile::call(ctx, args).await,
        "document_write" => document::call(ctx, args).await,
        "note_add" => note::call(ctx, args).await,
        "item_status" => status::call(ctx, args).await,
        "item_link" => link::call(ctx, args).await,
        "search_concepts" => search::call(ctx, args).await,
        "command_run" => command::call(ctx, args).await,
        "command_output_read" => command_log::call(ctx, args).await,
        "command_start" => command_async::start_call(ctx, args).await,
        "command_wait" => command_async::wait_call(ctx, args).await,
        "command_cancel" => command_async::cancel_call(ctx, args).await,
        "permission_prompt" => permission::call(ctx, args).await,
        "toolbox_add" => toolbox::call(ctx, args).await,
        // MOD-112 D15: boxed, as `item_read` awaits several store reads.
        "item_query" => Box::pin(item_query::call(ctx, args)).await,
        "item_read" => Box::pin(item_read::call(ctx, args)).await,
        // MOD-112 M2 D11: boxed as M1's reads are.
        "document_read" => Box::pin(document_read::call(ctx, args)).await,
        "requirement_query" => Box::pin(requirement_query::call(ctx, args)).await,
        "requirement_read" => Box::pin(requirement_read::call(ctx, args)).await,
        "transcript_read" => Box::pin(transcript_read::call(ctx, args)).await,
        // MOD-112 M5 D9: boxed as the reads are (ANA-36 rule 15).
        "item_create" => Box::pin(item_create::call(ctx, args)).await,
        // MOD-118 M4 D6: boxed as `item_create` is, the call awaits the proposal's reads.
        "requirement_propose" => Box::pin(requirement_propose::call(ctx, args)).await,
        // MOD-136 M2 S7: boxed as the reads are, each awaits several store reads.
        "run_query" => Box::pin(run_query::call(ctx, args)).await,
        "waiting_query" => Box::pin(waiting_query::call(ctx, args)).await,
        // MOD-136 M2 S7: boxed as the reads are, each awaits the key's reads and a store write.
        "follow_up_propose" => Box::pin(follow_up_propose::call(ctx, args)).await,
        "resolution_propose" => Box::pin(resolution_propose::call(ctx, args)).await,
        "citation_propose" => Box::pin(citation_propose::call(ctx, args)).await,
        // MOD-136 M2 S9: boxed as the proposals are, it awaits the key's reads and the starter.
        "item_enqueue" => Box::pin(item_enqueue::call(ctx, args)).await,
        // MOD-136 M4 S8: boxed as `item_enqueue` is, it awaits a store read and the relayer.
        "coordinator_relay" => Box::pin(coordinator_relay::call(ctx, args)).await,
        other => Err(ToolError(format!("unknown tool: {other}"))),
    }
}

/// Decodes a tool's arguments; a failure is `invalid arguments: <serde message>`.
pub(crate) fn args<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ToolError> {
    serde_json::from_value(v).map_err(|err| ToolError(format!("invalid arguments: {err}")))
}

/// The JSON Schema of `T`, without the `$schema` key the agent does not need.
pub(crate) fn schema_of<T: schemars::JsonSchema>() -> Value {
    let mut schema = schemars::schema_for!(T).to_value();
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
    }
    schema
}

/// `text` masked by the session's scrubber, or refused when a credential survives (I-5, fail
/// closed). The refusal names the rule, never the text.
pub(crate) fn scrubbed(s: &dyn Scrubber, text: String) -> Result<String, ToolError> {
    let mut value = Value::String(text);
    s.scrub(&mut value).map_err(|unmasked| {
        ToolError(format!(
            "refused: the text matched credential rule {}; nothing was written",
            unmasked.rule
        ))
    })?;
    match value {
        Value::String(text) => Ok(text),
        _ => Err(ToolError(
            "refused: the scrubber changed the text's type; nothing was written".to_owned(),
        )),
    }
}

/// `text` trimmed, refused when nothing is left or a NUL is, in the words `item_status` uses for its
/// `reason`: `invalid arguments: <field> is empty` and `invalid arguments: <field> may not contain
/// NUL`. Called on the scrubbed text, so the store's own refusal of a blank or NUL field is never
/// the agent's first word (MOD-136 M2 F2).
pub(crate) fn non_blank<'a>(field: &str, text: &'a str) -> Result<&'a str, ToolError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ToolError(format!("invalid arguments: {field} is empty")));
    }
    if text.contains('\0') {
        return Err(ToolError(format!(
            "invalid arguments: {field} may not contain NUL"
        )));
    }
    Ok(text)
}

/// The kind of `project` (whose slug is `slug`) that `wanted` names, by prefix or by name in any
/// case; refused as `invalid arguments: <slug> has no kind <wanted>; its kinds: <prefix (name)>, …`
/// when it names none (`item_create`, `follow_up_propose`).
pub(crate) async fn resolve_kind<S: WorkerStore>(
    store: &S,
    project: ProjectId,
    slug: &str,
    wanted: &str,
) -> Result<ItemKind, ToolError> {
    let mut kinds = WorkerStore::item_kinds(store, project)
        .await
        .map_err(store_error)?;
    let lowered = wanted.to_lowercase();
    match kinds.iter().position(|known| {
        known.prefix.to_lowercase() == lowered || known.name.to_lowercase() == lowered
    }) {
        Some(at) => Ok(kinds.swap_remove(at)),
        None => {
            let names: Vec<String> = kinds
                .iter()
                .map(|known| format!("{} ({})", known.prefix, known.name))
                .collect();
            Err(ToolError(format!(
                "invalid arguments: {slug} has no kind {wanted}; its kinds: {}",
                names.join(", ")
            )))
        }
    }
}

/// The item a coordinator's tool names, below the turn's coordinator (MOD-136 M2 S7, S8).
pub(crate) struct Below {
    /// The coordinator the turn belongs to.
    pub(crate) owner: CoordinatorOwner,
    /// The reach the scope's project and workspace resolve to.
    pub(crate) reach: ReadReach,
    /// The item the key names.
    pub(crate) item: Item,
    /// The item's key as `item_query` prints it: bare in the owner's project, else `slug:KEY`.
    pub(crate) key: String,
}

/// Resolves `key`, as the agent wrote it, to an item below the turn's coordinator: the reach's
/// resolution, then the below check ([`reads::coordinator::resolve_below`]); `tool` is the tool
/// asking, whose name a scope with no coordinator reads as missing (`advertised` keeps every
/// such session out).
pub(crate) async fn below<S: WorkerStore>(
    store: &S,
    scope: &ToolScope,
    tool: &str,
    key: &str,
) -> Result<Below, ToolError> {
    let owner = scope
        .coordinator_owner()
        .ok_or_else(|| ToolError(format!("unknown tool: {tool}")))?;
    let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)
        .await
        .map_err(store_error)?;
    let item = reads::coordinator::resolve_below(store, &reach, owner, key)
        .await
        .map_err(read_refusal)?;
    let key = reach.canonical_key(
        item.project_id,
        reach.slug(item.project_id).unwrap_or_default(),
        &item.key,
    );
    Ok(Below {
        owner,
        reach,
        item,
        key,
    })
}

/// A read's refusal as the agent reads it (MOD-112 D12): `out of scope: `, `invalid arguments: `
/// or, through [`store_error`], `store unavailable: `.
pub(crate) fn read_refusal(refusal: ReadRefusal) -> ToolError {
    match refusal {
        ReadRefusal::Store(err) => store_error(err),
        other @ (ReadRefusal::OutOfScope(_) | ReadRefusal::Invalid(_)) => {
            ToolError(other.to_string())
        }
    }
}

/// A read's answer as JSON, scrubbed leaf by leaf (MOD-112 D10): a leaf the scrubber cannot mask
/// is withheld by rule and the read still answers; only a match on the whole answer refuses it.
/// A withheld leaf can be longer than the text it replaces, so the answer is fitted to
/// [`reads::READ_BUDGET`] again after the scrub ([`fit_scrubbed`]).
pub(crate) fn scrubbed_read<T: serde::Serialize>(s: &dyn Scrubber, answer: &T) -> ToolResult {
    let mut value = serde_json::to_value(answer)
        .map_err(|err| ToolError(format!("refused: the read did not serialise: {err}")))?;
    reads::scrub_read(s, &mut value).map_err(|unmasked| {
        ToolError(format!(
            "refused: the read matched credential rule {}",
            unmasked.rule
        ))
    })?;
    fit_scrubbed(&mut value)?;
    Ok(value)
}

/// The refusal of a scrubbed answer still past the budget with no list left to shed.
const GREW_PAST_BUDGET: &str =
    "refused: the answer grew past the read budget after scrubbing; narrow the read";

/// Brings a scrubbed answer back within [`reads::READ_BUDGET`] (MOD-112 M2 R1 L-1): while it is
/// over, entries go from the end of its longest array (by serialised bytes, at any depth) and
/// the answer is marked `"truncated": true`. With no entry left to shed, it is refused.
fn fit_scrubbed(value: &mut Value) -> Result<(), ToolError> {
    if json_len(value) <= reads::READ_BUDGET {
        return Ok(());
    }
    if let Value::Object(fields) = value {
        fields.insert("truncated".to_owned(), Value::Bool(true));
    }
    loop {
        let over = json_len(value).saturating_sub(reads::READ_BUDGET);
        if over == 0 {
            return Ok(());
        }
        let mut longest = None;
        longest_array(value, &mut String::new(), &mut longest);
        let Some(list) = longest
            .and_then(|(_, path)| value.pointer_mut(&path))
            .and_then(Value::as_array_mut)
        else {
            return Err(ToolError(GREW_PAST_BUDGET.to_owned()));
        };
        let mut gone = 0;
        while gone < over {
            let Some(last) = list.pop() else { break };
            // The entry and the comma before it.
            gone += json_len(&last) + 1;
        }
    }
}

/// The bytes `value` serialises to.
fn json_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// Records in `best` the JSON pointer of the non-empty array under `value` (at `path`) that
/// serialises longest, with its length.
fn longest_array(value: &Value, path: &mut String, best: &mut Option<(usize, String)>) {
    let mark = path.len();
    match value {
        Value::Array(items) => {
            let bytes = json_len(value);
            if !items.is_empty() && best.as_ref().is_none_or(|(most, _)| bytes > *most) {
                *best = Some((bytes, path.clone()));
            }
            for (index, item) in items.iter().enumerate() {
                path.push('/');
                path.push_str(&index.to_string());
                longest_array(item, path, best);
                path.truncate(mark);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                path.push('/');
                path.push_str(&key.replace('~', "~0").replace('/', "~1"));
                longest_array(item, path, best);
                path.truncate(mark);
            }
        }
        _ => {}
    }
}

/// A store failure as the agent reads it.
pub(crate) fn store_error(err: StoreError) -> ToolError {
    ToolError(match err {
        StoreError::Fenced { .. } => "fenced: lease lost".to_owned(),
        StoreError::NotFound { entity, id } => format!("not found: {entity} {id}"),
        StoreError::Constraint(sentence) => format!("refused: {sentence}"),
        StoreError::Unreachable(message) | StoreError::Backend(message) => {
            format!("store unavailable: {message}")
        }
        other @ (StoreError::ReadOnly(_) | StoreError::ParseEnum(_)) => {
            format!("store unavailable: {other}")
        }
    })
}

#[cfg(test)]
mod tests {
    use htui_core::model::StepId;
    use htui_core::scrub::MinimalScrubber;
    use htui_core::store::StoreError;

    use htui_core::reads::ReadRefusal;
    use serde_json::json;

    use htui_core::reads::READ_BUDGET;

    use super::{
        ALL, GREW_PAST_BUDGET, ToolError, read_refusal, scrubbed, scrubbed_read, store_error,
    };

    #[test]
    fn the_table_is_the_pinned_order() {
        let names: Vec<&str> = ALL.iter().map(|def| def.name).collect();
        assert_eq!(
            names,
            [
                "box_profile",
                "document_write",
                "note_add",
                "item_status",
                "item_link",
                "search_concepts",
                "command_run",
                "command_output_read",
                "command_start",
                "command_wait",
                "command_cancel",
                "permission_prompt",
                "toolbox_add",
                "item_query",
                "item_read",
                "document_read",
                "requirement_query",
                "requirement_read",
                "transcript_read",
                "item_create",
                "requirement_propose",
                "run_query",
                "waiting_query",
                "follow_up_propose",
                "resolution_propose",
                "citation_propose",
                "item_enqueue",
                "coordinator_relay",
            ]
        );
    }

    #[test]
    fn store_errors_read_as_one_line_reasons() {
        assert_eq!(
            store_error(StoreError::Fenced {
                step: StepId::new()
            }),
            ToolError("fenced: lease lost".to_owned())
        );
        assert_eq!(
            store_error(StoreError::NotFound {
                entity: "box",
                id: "b-1".to_owned()
            }),
            ToolError("not found: box b-1".to_owned())
        );
        assert_eq!(
            store_error(StoreError::Constraint("no".to_owned())),
            ToolError("refused: no".to_owned())
        );
        assert_eq!(
            store_error(StoreError::Unreachable("down".to_owned())),
            ToolError("store unavailable: down".to_owned())
        );
    }

    #[test]
    fn a_surviving_credential_is_refused_by_rule_never_by_text() {
        let scrubber = MinimalScrubber::new(["hunter2-secret".to_owned()]);
        assert_eq!(
            scrubbed(&scrubber, "the hunter2-secret value".to_owned()),
            Ok("the [REDACTED] value".to_owned())
        );
        let leaked = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        let refused = scrubbed(&scrubber, format!("key {leaked}")).expect_err("fails closed");
        assert!(
            refused
                .0
                .starts_with("refused: the text matched credential rule "),
            "{refused:?}"
        );
        assert!(!refused.0.contains(leaked));
    }

    /// MOD-112 D12: a read's refusals keep their prefixes; a store failure reads as `store_error`.
    #[test]
    fn read_refusals_read_with_their_prefixes() {
        assert_eq!(
            read_refusal(ReadRefusal::OutOfScope(
                "x:FEAT-1 is not an item of this workspace".to_owned()
            )),
            ToolError("out of scope: x:FEAT-1 is not an item of this workspace".to_owned())
        );
        assert_eq!(
            read_refusal(ReadRefusal::Invalid("unknown cursor".to_owned())),
            ToolError("invalid arguments: unknown cursor".to_owned())
        );
        assert_eq!(
            read_refusal(ReadRefusal::Store(StoreError::Unreachable(
                "down".to_owned()
            ))),
            ToolError("store unavailable: down".to_owned())
        );
    }

    /// MOD-112 D10: a read withholds the leaf a credential survives in and refuses only when the
    /// whole answer is that leaf, naming the rule, never the text.
    #[test]
    fn a_read_withholds_a_leaf_and_refuses_only_a_whole_match() {
        let scrubber = MinimalScrubber::new([]);
        let leaked = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        assert_eq!(
            scrubbed_read(&scrubber, &json!({"key": "FEAT-1", "body": leaked})),
            Ok(json!({
                "key": "FEAT-1",
                "body": "[withheld: it matched credential rule anthropic_api_key]",
            }))
        );
        let refused = scrubbed_read(&scrubber, &leaked).expect_err("the whole answer");
        assert_eq!(
            refused,
            ToolError("refused: the read matched credential rule anthropic_api_key".to_owned())
        );
    }

    /// MOD-112 M2 R1 L-1: an answer at the budget whose leaves are withheld grows; the longest
    /// array sheds its tail and the answer says `truncated`; with no array, it is refused.
    #[test]
    fn a_read_that_grew_past_the_budget_by_scrubbing_is_fitted_again() {
        let scrubber = MinimalScrubber::new([]);
        let leaked = "sk-ant-abcdefghijklmnopqrstuvwxyz";
        let len = |value: &serde_json::Value| serde_json::to_vec(value).expect("json").len();
        let at_budget = |mut answer: serde_json::Value| {
            let room = READ_BUDGET - len(&answer);
            answer["pad"] = json!("x".repeat(room));
            assert_eq!(len(&answer), READ_BUDGET);
            answer
        };

        let clean = at_budget(json!({"key": "FEAT-1", "items": vec!["a"; 100], "pad": ""}));
        assert_eq!(
            scrubbed_read(&scrubber, &clean),
            Ok(clean.clone()),
            "within: untouched"
        );

        let answer = at_budget(json!({
            "key": "FEAT-1",
            "notes": ["a short note"],
            "items": vec![leaked; 100],
            "pad": "",
        }));
        let fitted = scrubbed_read(&scrubber, &answer).expect("fitted, not refused");
        assert!(len(&fitted) <= READ_BUDGET, "{}", len(&fitted));
        assert_eq!(fitted["truncated"], true);
        assert_eq!(fitted["key"], "FEAT-1");
        assert_eq!(
            fitted["notes"],
            json!(["a short note"]),
            "only the longest array sheds"
        );
        let items = fitted["items"].as_array().expect("items");
        assert!(!items.is_empty() && items.len() < 100, "{}", items.len());
        assert!(
            items
                .iter()
                .all(|item| item == "[withheld: it matched credential rule anthropic_api_key]")
        );

        let mut fields = serde_json::Map::new();
        for n in 0..100 {
            fields.insert(format!("leaf{n:03}"), json!(leaked));
        }
        fields.insert("pad".to_owned(), json!(""));
        let flat = at_budget(serde_json::Value::Object(fields));
        assert_eq!(
            scrubbed_read(&scrubber, &flat),
            Err(ToolError(GREW_PAST_BUDGET.to_owned()))
        );
    }
}
