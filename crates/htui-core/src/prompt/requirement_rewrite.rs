//! The new-requirement modal's rewrite turn (MOD-118 M3 D6-D8): the fixed prompt a light-model
//! help turn sends and the parser its reply goes through. Pure: no store, no I/O, no clock. The
//! text is htui's own, not a library template; it mirrors [`super::edit_help`].
//!
//! The model answers one fenced JSON block (D7), the last closed one taken by
//! [`edit_help::proposal`](super::edit_help::proposal)'s scan. [`parse`] is strict about the head's
//! `must` and forgiving about the rest: a key, an area or a project not offered is dropped with a
//! note line instead of failing the whole reply. The rewrite is a draft on screen only (`R-ID-6`).

use serde_json::{Map, Value};

use crate::prompt::edit_help::proposal;
use crate::prompt::render::fence_for;
use crate::prompt::{SectionRefused, scrub_section};
use crate::scrub::Scrubber;

/// What the turn is asked to write (D7): the reply's JSON shape and the rule that every key comes
/// from the prompt's lists.
pub const INSTRUCTION: &str = "You are helping write one new requirement in htui, a terminal tool \
that runs coding agents. Rewrite the description below as a requirement: what must hold, in one or \
two sentences; how a person checks it; and the questions it leaves open. Reply with one fenced json \
code block holding one object, and put nothing else in the block:\n\
{\"must\": \"...\", \"how_to_check\": [\"...\"], \"open_questions\": [\"...\"], \"refines\": \
\"<parent key>\" or null, \"area\": \"<area code>\" or null, \"splits\": [{\"project\": \"<member \
project>\", \"area\": \"<area code>\" or null, \"must\": \"...\", \"how_to_check\": [\"...\"], \
\"open_questions\": [\"...\"]}]}\n\
Use only keys from the lists below: `refines` is one of the parents it may refine or null, `area` \
one of the areas or null. For a workspace requirement, `splits` proposes one project requirement \
per member project it touches, its `area` one of that project's; for a project requirement \
`splits` is empty. Do not use tools, run commands or edit files: only your reply is read.";

/// Where the new requirement lives (D8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteScope {
    /// Workspace-wide: the workspace's scope row.
    Workspace {
        /// The workspace's name.
        name: String,
    },
    /// One project.
    Project {
        /// The project's slug.
        slug: String,
    },
}

/// A parent the requirement may refine (its key and first body line) or an area (its code and
/// title).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The requirement key or the area code: what the reply names.
    pub key: String,
    /// The first body line or the area title; empty draws the key alone.
    pub line: String,
}

/// A workspace's member project and its areas, for a workspace-wide description's splits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberChoice {
    /// The project's slug: what a split names.
    pub slug: String,
    /// The project's areas.
    pub areas: Vec<Choice>,
}

/// One rewrite request (D8). `Debug` is hand-written (lengths and counts only): it rides in
/// `StoreRequest`, which derives `Debug`, and the description may hold a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct RewritePrompt {
    /// What the person typed, unscrubbed.
    pub description: String,
    /// The requirement's scope.
    pub scope: RewriteScope,
    /// The parents it may refine.
    pub parents: Vec<Choice>,
    /// The scope's areas.
    pub areas: Vec<Choice>,
    /// The member projects with their areas; workspace-wide only, empty for a project.
    pub members: Vec<MemberChoice>,
}

impl core::fmt::Debug for RewritePrompt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let scope = match self.scope {
            RewriteScope::Workspace { .. } => "workspace",
            RewriteScope::Project { .. } => "project",
        };
        f.debug_struct("RewritePrompt")
            .field("description_len", &self.description.len())
            .field("scope", &scope)
            .field("parents", &self.parents.len())
            .field("areas", &self.areas.len())
            .field("members", &self.members.len())
            .finish()
    }
}

impl RewritePrompt {
    /// D8: the description through [`scrub_section`] under `"description"`, then every string of
    /// the scope, the parents, the areas and the members under `"context"`; the first refusal
    /// wins.
    ///
    /// # Errors
    ///
    /// [`SectionRefused`].
    pub fn scrubbed(&self, scrubber: &dyn Scrubber) -> Result<Self, SectionRefused> {
        const CONTEXT: &str = "context";
        let description = scrub_section(scrubber, &self.description, "description")?;
        let scope = match &self.scope {
            RewriteScope::Workspace { name } => RewriteScope::Workspace {
                name: scrub_section(scrubber, name, CONTEXT)?,
            },
            RewriteScope::Project { slug } => RewriteScope::Project {
                slug: scrub_section(scrubber, slug, CONTEXT)?,
            },
        };
        let choices = |list: &[Choice]| -> Result<Vec<Choice>, SectionRefused> {
            list.iter()
                .map(|choice| {
                    Ok(Choice {
                        key: scrub_section(scrubber, &choice.key, CONTEXT)?,
                        line: scrub_section(scrubber, &choice.line, CONTEXT)?,
                    })
                })
                .collect()
        };
        let parents = choices(&self.parents)?;
        let areas = choices(&self.areas)?;
        let members = self
            .members
            .iter()
            .map(|member| {
                Ok(MemberChoice {
                    slug: scrub_section(scrubber, &member.slug, CONTEXT)?,
                    areas: choices(&member.areas)?,
                })
            })
            .collect::<Result<_, SectionRefused>>()?;
        Ok(Self {
            description,
            scope,
            parents,
            areas,
            members,
        })
    }
}

/// The prompt a rewrite turn sends. Call on [`RewritePrompt::scrubbed`]'s output.
///
/// The [`INSTRUCTION`], the description in a fence no run inside it can close, then the context:
/// the scope line, the parents, the areas and, workspace-wide, the member projects with theirs.
/// An empty list reads `- none`.
#[must_use]
pub fn assemble(prompt: &RewritePrompt) -> String {
    let mut out = String::from(INSTRUCTION);
    out.push_str("\n\nThe description:\n");
    let fence = fence_for(&prompt.description);
    out.push_str(&fence);
    out.push('\n');
    out.push_str(&prompt.description);
    if !prompt.description.is_empty() && !prompt.description.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out.push_str("\n\nScope: ");
    match &prompt.scope {
        RewriteScope::Workspace { name } => {
            out.push_str("workspace ");
            out.push_str(name);
        }
        RewriteScope::Project { slug } => {
            out.push_str("project ");
            out.push_str(slug);
        }
    }
    out.push_str("\n\nParents it may refine:\n");
    push_choices(&mut out, &prompt.parents, "");
    out.push_str("\nAreas:\n");
    push_choices(&mut out, &prompt.areas, "");
    if matches!(prompt.scope, RewriteScope::Workspace { .. }) {
        out.push_str("\nMember projects and their areas:\n");
        if prompt.members.is_empty() {
            out.push_str("- none\n");
        }
        for member in &prompt.members {
            out.push_str("- ");
            out.push_str(&member.slug);
            out.push('\n');
            push_choices(&mut out, &member.areas, "  ");
        }
    }
    out
}

/// One `- key: line` per choice under `indent`, or `- none`.
fn push_choices(out: &mut String, choices: &[Choice], indent: &str) {
    if choices.is_empty() {
        out.push_str(indent);
        out.push_str("- none\n");
    }
    for choice in choices {
        out.push_str(indent);
        out.push_str("- ");
        out.push_str(&choice.key);
        if !choice.line.is_empty() {
            out.push_str(": ");
            out.push_str(&choice.line);
        }
        out.push('\n');
    }
}

/// The `sections[]` names of the recorded `prompt` row, in the order [`assemble`] writes them.
#[must_use]
pub const fn sections() -> &'static [&'static str] {
    &["instruction", "description", "context"]
}

/// A readable reply (D7): the head requirement, and for a workspace-wide one the proposed project
/// requirements. A draft on screen only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewrite {
    /// What must hold, trimmed, never blank.
    pub must: String,
    /// How a person checks it.
    pub how_to_check: Vec<String>,
    /// What it leaves open.
    pub open_questions: Vec<String>,
    /// The guessed parent, one of the prompt's.
    pub refines: Option<String>,
    /// The guessed area, one of the prompt's.
    pub area: Option<String>,
    /// One proposed project requirement per member project; empty for a project prompt.
    pub splits: Vec<SplitDraft>,
    /// D7's "ignored" lines: refines, then area, then splits in reply order.
    pub notes: Vec<String>,
}

impl Rewrite {
    /// D7's body: `# Must`, `# How to check`, `# Open questions`, `- none` for an empty list.
    #[must_use]
    pub fn body(&self) -> String {
        render_body(&self.must, &self.how_to_check, &self.open_questions)
    }
}

/// One proposed project requirement of a workspace-wide rewrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitDraft {
    /// The member project's slug, one of the prompt's.
    pub project: String,
    /// The guessed area, one of that project's.
    pub area: Option<String>,
    /// What must hold, trimmed, never blank.
    pub must: String,
    /// How a person checks it.
    pub how_to_check: Vec<String>,
    /// What it leaves open.
    pub open_questions: Vec<String>,
}

impl SplitDraft {
    /// [`Rewrite::body`]'s shape.
    #[must_use]
    pub fn body(&self) -> String {
        render_body(&self.must, &self.how_to_check, &self.open_questions)
    }
}

/// The three headings in order.
fn render_body(must: &str, how_to_check: &[String], open_questions: &[String]) -> String {
    let mut out = format!("# Must\n{must}\n\n# How to check\n");
    push_bullets(&mut out, how_to_check);
    out.push_str("\n# Open questions\n");
    push_bullets(&mut out, open_questions);
    out.pop();
    out
}

/// One `- line\n` per entry, or `- none\n`.
fn push_bullets(out: &mut String, lines: &[String]) {
    if lines.is_empty() {
        out.push_str("- none\n");
    }
    for line in lines {
        out.push_str("- ");
        out.push_str(line);
        out.push('\n');
    }
}

/// A reply [`parse`] could not read: no closed fenced block, not a JSON object, or a blank `must`.
/// The modal falls back to the person's text (D9).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RewriteUnreadable(pub String);

/// The reply's last closed fenced block read against `prompt` (D7).
///
/// `how_to_check` and `open_questions` take a list of strings (a lone string is one entry; blanks
/// and non-strings are skipped; missing or `null` is empty). A `refines` or `area` not offered,
/// and on a workspace prompt a split naming an unknown or repeated project, with an area its
/// project does not offer, with a blank `must` or not an object, are dropped with a note.
/// `splits` on a project prompt are ignored. A `refines` or `area` (a split's too) that is
/// `null`, blank, or the text `none` or `null` in any case is absent; any other non-string, and
/// on a workspace prompt a `splits` neither an array nor `null`, is dropped with a note. A note
/// quotes a model value on one line of at most 40 characters.
///
/// # Errors
///
/// [`RewriteUnreadable`] when there is no closed block, the block is not a JSON object, or its
/// `must` is missing, not a string or blank.
pub fn parse(reply: &str, prompt: &RewritePrompt) -> Result<Rewrite, RewriteUnreadable> {
    let block = proposal(reply)
        .ok_or_else(|| RewriteUnreadable("the reply holds no closed fenced block".to_owned()))?;
    let value: Value = serde_json::from_str(&block)
        .map_err(|error| RewriteUnreadable(format!("the block is not JSON: {error}")))?;
    let Value::Object(object) = value else {
        return Err(RewriteUnreadable(
            "the block is not a JSON object".to_owned(),
        ));
    };
    let must = must_of(&object)
        .ok_or_else(|| RewriteUnreadable("the reply's must is missing or blank".to_owned()))?;
    let mut notes = Vec::new();
    let refines = choice_of(&object, "refines", &mut notes, || {
        "the model's refines could not be read: ignored".to_owned()
    })
    .and_then(|key| {
        if prompt.parents.iter().any(|parent| parent.key == key) {
            Some(key)
        } else {
            notes.push(format!(
                "the model named {}, which this requirement may not refine: ignored",
                quoted(&key)
            ));
            None
        }
    });
    let area = choice_of(&object, "area", &mut notes, || {
        "the model's area could not be read: ignored".to_owned()
    })
    .and_then(|code| {
        if prompt.areas.iter().any(|area| area.key == code) {
            Some(code)
        } else {
            notes.push(format!(
                "the model named area {}, which is not offered here: ignored",
                quoted(&code)
            ));
            None
        }
    });
    let splits = match prompt.scope {
        RewriteScope::Workspace { .. } => splits_of(&object, prompt, &mut notes),
        RewriteScope::Project { .. } => Vec::new(),
    };
    Ok(Rewrite {
        must,
        how_to_check: list_of(&object, "how_to_check"),
        open_questions: list_of(&object, "open_questions"),
        refines,
        area,
        splits,
        notes,
    })
}

/// A workspace reply's splits, each checked against the prompt's members.
fn splits_of(
    object: &Map<String, Value>,
    prompt: &RewritePrompt,
    notes: &mut Vec<String>,
) -> Vec<SplitDraft> {
    let entries = match object.get("splits") {
        Some(Value::Array(entries)) => entries,
        None | Some(Value::Null) => return Vec::new(),
        Some(_) => {
            notes.push(UNREADABLE_SPLITS.to_owned());
            return Vec::new();
        }
    };
    let mut splits: Vec<SplitDraft> = Vec::new();
    for entry in entries {
        let Value::Object(split) = entry else {
            notes.push(UNREADABLE_SPLIT.to_owned());
            continue;
        };
        let Some(project) = text_of(split, "project") else {
            notes.push(UNREADABLE_SPLIT.to_owned());
            continue;
        };
        let Some(member) = prompt.members.iter().find(|member| member.slug == project) else {
            notes.push(format!(
                "the model named project {}, which is not in this workspace: ignored",
                quoted(&project)
            ));
            continue;
        };
        if splits.iter().any(|split| split.project == project) {
            notes.push(format!(
                "the model named project {} twice: the repeat is ignored",
                quoted(&project)
            ));
            continue;
        }
        let Some(must) = must_of(split) else {
            notes.push(format!(
                "the model's requirement for {} has no must: ignored",
                quoted(&project)
            ));
            continue;
        };
        let area = choice_of(split, "area", notes, || {
            format!(
                "the model's area for {} could not be read: ignored",
                quoted(&project)
            )
        })
        .and_then(|code| {
            if member.areas.iter().any(|area| area.key == code) {
                Some(code)
            } else {
                notes.push(format!(
                    "the model named area {} for {}, which that project does not offer: ignored",
                    quoted(&code),
                    quoted(&project)
                ));
                None
            }
        });
        splits.push(SplitDraft {
            project,
            area,
            must,
            how_to_check: list_of(split, "how_to_check"),
            open_questions: list_of(split, "open_questions"),
        });
    }
    splits
}

/// The note for a split that is not an object or names no project.
const UNREADABLE_SPLIT: &str =
    "the model proposed a project requirement that could not be read: ignored";

/// The note for a workspace reply whose `splits` is neither an array nor `null`.
const UNREADABLE_SPLITS: &str = "the model's project requirements could not be read: ignored";

/// The most characters of a model value a note quotes (M3 R1 A-L3).
const QUOTED_MAX: usize = 40;

/// A model value as a note quotes it (M3 R1 A-L3): each control character, newlines included,
/// becomes a space, and a value longer than [`QUOTED_MAX`] characters is cut to that many, the
/// last an ellipsis.
fn quoted(value: &str) -> String {
    let line: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if line.chars().count() <= QUOTED_MAX {
        return line;
    }
    let mut cut: String = line.chars().take(QUOTED_MAX - 1).collect();
    cut.push('…');
    cut
}

/// `object[key]` as a guessed choice: a trimmed, non-blank string other than `none` or `null`
/// (any case). Missing, `null`, blank, `none` and `null` are absent without a note; any other
/// value is absent with `unreadable`'s note (M3 R1 A-L2).
fn choice_of(
    object: &Map<String, Value>,
    key: &str,
    notes: &mut Vec<String>,
    unreadable: impl FnOnce() -> String,
) -> Option<String> {
    match object.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let text = text.trim();
            let absent = text.is_empty()
                || text.eq_ignore_ascii_case("none")
                || text.eq_ignore_ascii_case("null");
            (!absent).then(|| text.to_owned())
        }
        Some(_) => {
            notes.push(unreadable());
            None
        }
    }
}

/// `object.must`, trimmed, when a non-blank string.
fn must_of(object: &Map<String, Value>) -> Option<String> {
    text_of(object, "must")
}

/// `object[key]`, trimmed, when a non-blank string.
fn text_of(object: &Map<String, Value>, key: &str) -> Option<String> {
    match object.get(key) {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    }
}

/// `object[key]` as a list of trimmed, non-blank strings.
fn list_of(object: &Map<String, Value>, key: &str) -> Vec<String> {
    let keep = |value: &Value| match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    };
    match object.get(key) {
        Some(Value::Array(values)) => values.iter().filter_map(keep).collect(),
        Some(value) => keep(value).into_iter().collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrub::MinimalScrubber;

    fn choice(key: &str, line: &str) -> Choice {
        Choice {
            key: key.to_owned(),
            line: line.to_owned(),
        }
    }

    fn project_prompt() -> RewritePrompt {
        RewritePrompt {
            description: "the driver must reconnect after a drop".to_owned(),
            scope: RewriteScope::Project {
                slug: "agy".to_owned(),
            },
            parents: vec![
                choice("R-DRV-1", "Drivers stay connected"),
                choice("W-PLT-1", ""),
            ],
            areas: vec![choice("DRV", "Drivers")],
            members: Vec::new(),
        }
    }

    fn workspace_prompt() -> RewritePrompt {
        RewritePrompt {
            description: "every tool reconnects".to_owned(),
            scope: RewriteScope::Workspace {
                name: "core".to_owned(),
            },
            parents: vec![choice("W-PLT-1", "The platform is stable")],
            areas: vec![choice("PLT", "Platform")],
            members: vec![
                MemberChoice {
                    slug: "agy".to_owned(),
                    areas: vec![choice("DRV", "Drivers"), choice("UI", "Interface")],
                },
                MemberChoice {
                    slug: "htui".to_owned(),
                    areas: Vec::new(),
                },
            ],
        }
    }

    fn key() -> String {
        format!("ghp_{}", "A1b2".repeat(9))
    }

    fn reply(json: &str) -> String {
        format!("Here it is.\n```json\n{json}\n```\n")
    }

    /// A project prompt, byte for byte.
    #[test]
    fn a_project_prompt_reads_exactly() {
        let expected = format!(
            concat!(
                "{instruction}\n",
                "\n",
                "The description:\n",
                "```\n",
                "the driver must reconnect after a drop\n",
                "```\n",
                "\n",
                "Scope: project agy\n",
                "\n",
                "Parents it may refine:\n",
                "- R-DRV-1: Drivers stay connected\n",
                "- W-PLT-1\n",
                "\n",
                "Areas:\n",
                "- DRV: Drivers\n",
            ),
            instruction = INSTRUCTION
        );
        assert_eq!(assemble(&project_prompt()), expected);
        assert!(
            INSTRUCTION.contains("only keys from the lists"),
            "{INSTRUCTION}"
        );
        assert!(INSTRUCTION.contains("\"how_to_check\""), "{INSTRUCTION}");
        assert!(INSTRUCTION.contains("\"splits\""), "{INSTRUCTION}");
    }

    /// A workspace prompt lists every member project with its areas, `- none` for a member
    /// without any, and empty lists say so.
    #[test]
    fn a_workspace_prompt_lists_every_member_with_its_areas() {
        let assembled = assemble(&workspace_prompt());
        assert!(assembled.contains("Scope: workspace core\n"), "{assembled}");
        assert!(
            assembled.ends_with(concat!(
                "Member projects and their areas:\n",
                "- agy\n",
                "  - DRV: Drivers\n",
                "  - UI: Interface\n",
                "- htui\n",
                "  - none\n",
            )),
            "{assembled}"
        );

        let bare = assemble(&RewritePrompt {
            parents: Vec::new(),
            areas: Vec::new(),
            ..project_prompt()
        });
        assert!(
            bare.contains("Parents it may refine:\n- none\n\nAreas:\n- none\n"),
            "{bare}"
        );
        assert!(!bare.contains("Member projects"), "{bare}");
    }

    /// `Debug` spells lengths and counts, never the description or a list's text.
    #[test]
    fn the_prompt_debugs_lengths_only() {
        let debugged = format!(
            "{:?}",
            RewritePrompt {
                description: "SECRET-TEXT".to_owned(),
                ..workspace_prompt()
            }
        );
        assert!(!debugged.contains("SECRET-TEXT"), "{debugged}");
        assert!(!debugged.contains("The platform is stable"), "{debugged}");
        assert!(!debugged.contains("Drivers"), "{debugged}");
        assert!(debugged.contains("description_len: 11"), "{debugged}");
        assert!(debugged.contains("parents: 1"), "{debugged}");
        assert!(debugged.contains("members: 2"), "{debugged}");
    }

    /// A known value is masked everywhere; a credential pattern refuses, naming the section and
    /// the rule, never the text; the description is scrubbed before the context.
    #[test]
    fn scrubbed_masks_a_known_value_and_refuses_a_pattern() {
        let scrubber = MinimalScrubber::new(["hunter2-secret".to_owned()]);
        let mut prompt = workspace_prompt();
        prompt.description = "pw hunter2-secret".to_owned();
        prompt.parents[0].line = "uses hunter2-secret".to_owned();
        prompt.members[0].areas[0].line = "hunter2-secret".to_owned();
        let masked = prompt.scrubbed(&scrubber).expect("a known value masks");
        assert_eq!(masked.description, "pw [REDACTED]");
        assert_eq!(masked.parents[0].line, "uses [REDACTED]");
        assert_eq!(masked.members[0].areas[0].line, "[REDACTED]");
        assert_eq!(masked.scope, prompt.scope);

        let key = key();
        let refused = RewritePrompt {
            description: format!("token {key}"),
            ..project_prompt()
        }
        .scrubbed(&scrubber)
        .expect_err("a GitHub token pattern is refused");
        assert_eq!(
            refused,
            SectionRefused {
                section: "description",
                rule: "github_token",
            }
        );
        assert!(!refused.to_string().contains("ghp_"));
        assert!(!format!("{refused:?}").contains("ghp_"));

        let mut in_context = project_prompt();
        in_context.areas[0].line = format!("area {key}");
        assert_eq!(
            in_context.scrubbed(&scrubber),
            Err(SectionRefused {
                section: "context",
                rule: "github_token",
            })
        );
        let mut both = workspace_prompt();
        both.description = key.clone();
        both.members[1].slug = key;
        assert_eq!(
            both.scrubbed(&scrubber),
            Err(SectionRefused {
                section: "description",
                rule: "github_token",
            }),
            "the description before the context"
        );
    }

    /// The recorded section names follow the assembly order.
    #[test]
    fn sections_follow_the_assembly_order() {
        assert_eq!(sections(), ["instruction", "description", "context"]);
        let assembled = assemble(&project_prompt());
        let instruction = assembled.find(INSTRUCTION).expect("the instruction");
        let description = assembled.find("The description:").expect("the description");
        let context = assembled.find("Scope: ").expect("the context");
        assert!(instruction < description && description < context);
    }

    /// The last closed fenced block is the reply; everything else around it is ignored.
    #[test]
    fn parse_reads_the_last_json_block() {
        let text = concat!(
            "An example first:\n",
            "```json\n",
            "{\"must\": \"not this one\"}\n",
            "```\n",
            "And the answer:\n",
            "```json\n",
            "{\"must\": \" The driver reconnects within 5 s. \", ",
            "\"how_to_check\": [\"drop the link\", \" \", \"watch the log\"], ",
            "\"open_questions\": [], \"refines\": \"R-DRV-1\", \"area\": \"DRV\", \"splits\": []}\n",
            "```\n",
            "Done.\n",
        );
        let rewrite = parse(text, &project_prompt()).expect("a readable reply");
        assert_eq!(
            rewrite,
            Rewrite {
                must: "The driver reconnects within 5 s.".to_owned(),
                how_to_check: vec!["drop the link".to_owned(), "watch the log".to_owned()],
                open_questions: Vec::new(),
                refines: Some("R-DRV-1".to_owned()),
                area: Some("DRV".to_owned()),
                splits: Vec::new(),
                notes: Vec::new(),
            }
        );

        let nulls = parse(
            &reply("{\"must\": \"x\", \"refines\": null, \"area\": null}"),
            &project_prompt(),
        )
        .expect("missing lists and nulls are empty");
        assert_eq!(nulls.refines, None);
        assert_eq!(nulls.area, None);
        assert!(nulls.how_to_check.is_empty() && nulls.notes.is_empty());
    }

    /// No block, an open block, a non-object, a missing or blank `must` are unreadable.
    #[test]
    fn a_blank_must_or_no_block_is_unreadable() {
        let prompt = project_prompt();
        for text in [
            "I cannot help with that.".to_owned(),
            "```json\n{\"must\": \"cut off\"\n".to_owned(),
            reply("not json"),
            reply("[\"must\"]"),
            reply("{\"how_to_check\": [\"a\"]}"),
            reply("{\"must\": \"   \"}"),
            reply("{\"must\": 3}"),
        ] {
            let error = parse(&text, &prompt).expect_err("unreadable");
            assert!(!error.0.is_empty(), "{text}");
        }
    }

    /// A parent or an area not offered is dropped with a note naming it.
    #[test]
    fn a_parent_or_area_not_offered_is_dropped_with_a_note() {
        let rewrite = parse(
            &reply("{\"must\": \"x\", \"refines\": \"W-X-9\", \"area\": \"ZZZ\"}"),
            &project_prompt(),
        )
        .expect("readable");
        assert_eq!(rewrite.refines, None);
        assert_eq!(rewrite.area, None);
        assert_eq!(
            rewrite.notes,
            [
                "the model named W-X-9, which this requirement may not refine: ignored",
                "the model named area ZZZ, which is not offered here: ignored",
            ]
        );
    }

    /// `splits` on a project prompt are ignored without a note.
    #[test]
    fn splits_on_a_project_prompt_are_ignored() {
        let rewrite = parse(
            &reply(
                "{\"must\": \"x\", \"splits\": [{\"project\": \"agy\", \"must\": \"y\"}, \
                 {\"project\": \"nope\", \"must\": \"z\"}]}",
            ),
            &project_prompt(),
        )
        .expect("readable");
        assert!(rewrite.splits.is_empty());
        assert!(rewrite.notes.is_empty(), "{:?}", rewrite.notes);

        let rewrite = parse(
            &reply("{\"must\": \"x\", \"splits\": 3}"),
            &project_prompt(),
        )
        .expect("readable");
        assert!(rewrite.notes.is_empty(), "{:?}", rewrite.notes);
    }

    /// M3 R1 A-L2: a `refines` or `area` that is neither a string nor `null`, a split's area of
    /// the same kind, and on a workspace prompt `splits` that is not an array, are dropped with a
    /// note, in the order refines, area, splits.
    #[test]
    fn an_unexpected_value_type_is_dropped_with_a_note() {
        let rewrite = parse(
            &reply("{\"must\": \"x\", \"refines\": 3, \"area\": [\"DRV\"]}"),
            &project_prompt(),
        )
        .expect("readable");
        assert_eq!((rewrite.refines, rewrite.area), (None, None));
        assert_eq!(
            rewrite.notes,
            [
                "the model's refines could not be read: ignored",
                "the model's area could not be read: ignored",
            ]
        );

        let rewrite = parse(
            &reply("{\"must\": \"x\", \"area\": true, \"splits\": {\"project\": \"agy\"}}"),
            &workspace_prompt(),
        )
        .expect("readable");
        assert!(rewrite.splits.is_empty());
        assert_eq!(
            rewrite.notes,
            [
                "the model's area could not be read: ignored",
                "the model's project requirements could not be read: ignored",
            ]
        );

        let rewrite = parse(
            &reply(
                "{\"must\": \"x\", \"splits\": [{\"project\": \"agy\", \"area\": 5, \
                 \"must\": \"y\"}]}",
            ),
            &workspace_prompt(),
        )
        .expect("readable");
        assert_eq!(rewrite.splits.len(), 1);
        assert_eq!(rewrite.splits[0].area, None);
        assert_eq!(
            rewrite.notes,
            ["the model's area for agy could not be read: ignored"]
        );

        let rewrite = parse(
            &reply("{\"must\": \"x\", \"splits\": null}"),
            &workspace_prompt(),
        )
        .expect("readable");
        assert!(
            rewrite.notes.is_empty(),
            "null splits are none: {:?}",
            rewrite.notes
        );
    }

    /// M3 R1 A-L2: the strings `none` and `null`, in any case and trimmed, are an absent
    /// `refines` or `area` (a split's too), without a note.
    #[test]
    fn none_or_null_text_is_absent_without_a_note() {
        for text in ["none", " None ", "NULL", "null"] {
            let rewrite = parse(
                &reply(&format!(
                    "{{\"must\": \"x\", \"refines\": \"{text}\", \"area\": \"{text}\", \
                     \"splits\": [{{\"project\": \"agy\", \"area\": \"{text}\", \"must\": \"y\"}}]}}"
                )),
                &workspace_prompt(),
            )
            .expect("readable");
            assert_eq!((rewrite.refines, rewrite.area), (None, None), "{text:?}");
            assert_eq!(rewrite.splits[0].area, None, "{text:?}");
            assert!(rewrite.notes.is_empty(), "{text:?}: {:?}", rewrite.notes);
        }
    }

    /// M3 R1 A-L3: a model value a note quotes has its control characters, newlines included,
    /// replaced with a space, and is cut to 40 characters, the last an ellipsis.
    #[test]
    fn a_quoted_model_value_is_one_bounded_line() {
        let long = format!("W-\nX\t{}", "Y".repeat(60));
        let cut = format!("W- X {}…", "Y".repeat(34));
        assert_eq!(cut.chars().count(), 40);
        let rewrite = parse(
            &reply(&format!(
                "{{\"must\": \"x\", \"refines\": {long:?}, \"area\": \"A\\u0007B\", \
                 \"splits\": [{{\"project\": {long:?}, \"must\": \"y\"}}, \
                 {{\"project\": \"agy\", \"area\": {long:?}, \"must\": \"y\"}}]}}"
            )),
            &workspace_prompt(),
        )
        .expect("readable");
        assert_eq!(
            rewrite.notes,
            [
                format!("the model named {cut}, which this requirement may not refine: ignored"),
                "the model named area A B, which is not offered here: ignored".to_owned(),
                format!("the model named project {cut}, which is not in this workspace: ignored"),
                format!(
                    "the model named area {cut} for agy, which that project does not offer: \
                     ignored"
                ),
            ]
        );
        let exactly = "Z".repeat(40);
        let rewrite = parse(
            &reply(&format!("{{\"must\": \"x\", \"refines\": \"{exactly}\"}}")),
            &project_prompt(),
        )
        .expect("readable");
        assert_eq!(
            rewrite.notes,
            [format!(
                "the model named {exactly}, which this requirement may not refine: ignored"
            )],
            "40 characters are not cut"
        );
    }

    /// On a workspace prompt a split naming an unknown or a repeated project, or with a blank
    /// `must`, is dropped with a note; a split's area not offered by its project is dropped too.
    #[test]
    fn a_split_naming_an_unknown_or_repeated_project_is_dropped() {
        let rewrite = parse(
            &reply(concat!(
                "{\"must\": \"every tool reconnects\", \"area\": \"PLT\", \"splits\": [",
                "{\"project\": \"agy\", \"area\": \"DRV\", \"must\": \" agy reconnects \", ",
                "\"how_to_check\": [\"kill it\"], \"open_questions\": [\"how fast?\"]},",
                "{\"project\": \"nope\", \"must\": \"z\"},",
                "{\"project\": \"agy\", \"must\": \"again\"},",
                "{\"project\": \"htui\", \"area\": \"DRV\", \"must\": \"htui reconnects\"},",
                "\"not an object\"",
                "]}",
            )),
            &workspace_prompt(),
        )
        .expect("readable");
        assert_eq!(rewrite.area.as_deref(), Some("PLT"));
        assert_eq!(
            rewrite.splits,
            [
                SplitDraft {
                    project: "agy".to_owned(),
                    area: Some("DRV".to_owned()),
                    must: "agy reconnects".to_owned(),
                    how_to_check: vec!["kill it".to_owned()],
                    open_questions: vec!["how fast?".to_owned()],
                },
                SplitDraft {
                    project: "htui".to_owned(),
                    area: None,
                    must: "htui reconnects".to_owned(),
                    how_to_check: Vec::new(),
                    open_questions: Vec::new(),
                },
            ]
        );
        assert_eq!(
            rewrite.notes,
            [
                "the model named project nope, which is not in this workspace: ignored",
                "the model named project agy twice: the repeat is ignored",
                "the model named area DRV for htui, which that project does not offer: ignored",
                "the model proposed a project requirement that could not be read: ignored",
            ]
        );
    }

    /// The body has the three headings in order and `- none` for an empty list; a split renders
    /// the same way.
    #[test]
    fn the_body_has_the_three_headings_in_order() {
        let rewrite = Rewrite {
            must: "The driver reconnects.".to_owned(),
            how_to_check: vec!["drop the link".to_owned(), "watch the log".to_owned()],
            open_questions: Vec::new(),
            refines: None,
            area: None,
            splits: Vec::new(),
            notes: Vec::new(),
        };
        assert_eq!(
            rewrite.body(),
            concat!(
                "# Must\n",
                "The driver reconnects.\n",
                "\n",
                "# How to check\n",
                "- drop the link\n",
                "- watch the log\n",
                "\n",
                "# Open questions\n",
                "- none",
            )
        );
        let split = SplitDraft {
            project: "agy".to_owned(),
            area: None,
            must: "agy reconnects".to_owned(),
            how_to_check: Vec::new(),
            open_questions: vec!["how fast?".to_owned()],
        };
        assert_eq!(
            split.body(),
            "# Must\nagy reconnects\n\n# How to check\n- none\n\n# Open questions\n- how fast?"
        );
    }
}
