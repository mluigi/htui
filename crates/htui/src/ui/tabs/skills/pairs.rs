//! The text forms the Skills tab's toolbox views share (MOD-127 M3 D12): a shell-like word list,
//! `NAME=value` entries with `NAME=@SECRET` a secret reference and `@@` a literal `@`, and the
//! delete question that names a record's attachments. Moved from the MCP servers view (M2 T8)
//! unchanged, so the env presets and the commands views word them the same way.

use htui_core::model::EnvValue;

use crate::ui::kit::label;

/// Splits `text` into words the way a shell does, enough for an argument list: whitespace
/// separates, a `"..."` or `'...'` groups (an empty pair is an empty word), and a backslash
/// escapes the next character outside single quotes, inside double quotes only before `"` or `\`
/// (so a Windows path survives).
pub(super) fn split_words(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"'), '\\') => match chars.peek() {
                Some(&next) if next == '"' || next == '\\' => {
                    word.push(next);
                    chars.next();
                }
                _ => word.push('\\'),
            },
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                started = true;
                match chars.peek() {
                    Some(&next) if next.is_whitespace() || "\"'\\".contains(next) => {
                        word.push(next);
                        chars.next();
                    }
                    _ => word.push('\\'),
                }
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    out.push(core::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".to_owned());
    }
    if started {
        out.push(word);
    }
    Ok(out)
}

/// `word` as [`split_words`] reads it back: bare when it can be, else in double quotes.
pub(super) fn quote_word(word: &str) -> String {
    let plain = !word.is_empty()
        && !word
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'));
    if plain {
        word.to_owned()
    } else {
        format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// Env or header entries from `NAME=value` words: `NAME=@SECRET` is the project secret `SECRET`,
/// `NAME=@@text` the literal `@text`, anything else a literal.
pub(super) fn parse_pairs(text: &str) -> Result<Vec<(String, EnvValue)>, String> {
    // An error names the entry's place, never the word: a value typed without its `NAME=` may be
    // a secret, and the notice would show it.
    split_words(text)?
        .into_iter()
        .enumerate()
        .map(|(index, word)| {
            let place = index + 1;
            let Some((key, value)) = word.split_once('=') else {
                return Err(format!("entry {place} needs the form NAME=value"));
            };
            if key.is_empty() {
                return Err(format!("entry {place} has no name before the `=`"));
            }
            let value = match value.strip_prefix('@') {
                Some(literal) if literal.starts_with('@') => EnvValue::Literal(literal.to_owned()),
                Some("") => return Err(format!("`{key}=@` names no secret after the `@`")),
                Some(secret) => EnvValue::Secret(secret.to_owned()),
                None => EnvValue::Literal(value.to_owned()),
            };
            Ok((key.to_owned(), value))
        })
        .collect()
}

/// One entry as [`parse_pairs`] reads it back.
pub(super) fn pair(key: &str, value: &EnvValue) -> String {
    let value = match value {
        EnvValue::Literal(text) if text.starts_with('@') => format!("@{text}"),
        EnvValue::Literal(text) => text.clone(),
        EnvValue::Secret(name) => format!("@{name}"),
    };
    format!("{key}={}", quote_word(&value))
}

/// Entries one per line, as the env presets' form holds them (MOD-127 M3 D12): [`parse_pairs`]
/// reads them back, a line break separating as a space does.
pub(super) fn pair_lines(entries: &[(String, EnvValue)]) -> String {
    entries
        .iter()
        .map(|(key, value)| pair(key, value))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Entries as one line.
pub(super) fn pairs(entries: &[(String, EnvValue)]) -> String {
    entries
        .iter()
        .map(|(key, value)| pair(key, value))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The delete question over `name`, its answer `yes` (`ConfirmYes`'s label through the view's
/// confirm stack).
/// `bindings` counts the attachments the snapshot shows, the scope's own: the delete takes every
/// one the store holds, so the question says there may be more in other workspaces or projects,
/// and the notice after it names the store's exact count.
pub(super) fn delete_question(name: &str, bindings: usize, yes: Option<&str>) -> String {
    let goes = if bindings == 0 {
        " and any attachments in other workspaces or projects".to_owned()
    } else {
        format!(
            " and its {} here, and any in other workspaces or projects",
            label::plural(bindings, "attachment", "attachments")
        )
    };
    match yes {
        Some(yes) => {
            format!("delete `{name}`{goes}? {yes} deletes, any other key keeps it")
        }
        None => format!("delete `{name}`{goes}?"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_read_a_reference_a_literal_and_an_escaped_at() {
        let entries = vec![
            ("LOG".to_owned(), EnvValue::Literal("info".to_owned())),
            (
                "KEY".to_owned(),
                EnvValue::Secret("DOCS_API_KEY".to_owned()),
            ),
            ("MAIL".to_owned(), EnvValue::Literal("@home".to_owned())),
            ("NOTE".to_owned(), EnvValue::Literal("a b".to_owned())),
            ("EMPTY".to_owned(), EnvValue::Literal(String::new())),
        ];
        let line = pairs(&entries);
        assert_eq!(
            line,
            "LOG=info KEY=@DOCS_API_KEY MAIL=@@home NOTE=\"a b\" EMPTY=\"\""
        );
        assert_eq!(parse_pairs(&line), Ok(entries.clone()));
        assert!(parse_pairs("NOEQUALS").is_err());
        assert!(parse_pairs("=x").is_err());
        assert!(parse_pairs("K=@").is_err());
        // MOD-127 M3 T11: one per line reads back the same.
        let lines = pair_lines(&entries);
        assert_eq!(
            lines,
            "LOG=info\nKEY=@DOCS_API_KEY\nMAIL=@@home\nNOTE=\"a b\"\nEMPTY=\"\""
        );
        assert_eq!(parse_pairs(&lines), Ok(entries));
    }

    /// MOD-127 M2 R3: a parse error names the entry's place and, at most, its key; the typed
    /// word, which may be a pasted secret, is never echoed.
    #[test]
    fn a_pair_error_never_echoes_a_typed_word() {
        const SENTINEL: &str = "sentinel-secret-0451";
        let text = format!("A=1 {SENTINEL}");
        let why = parse_pairs(&text).expect_err("no `=`");
        assert!(why.contains("entry 2"), "{why}");
        assert!(!why.contains(SENTINEL), "{why}");
        let text = format!("A=1 B=2 ={SENTINEL}");
        let why = parse_pairs(&text).expect_err("no name");
        assert!(why.contains("entry 3"), "{why}");
        assert!(!why.contains(SENTINEL), "{why}");
        assert_eq!(
            parse_pairs("A=1 B=@").expect_err("no secret name"),
            "`B=@` names no secret after the `@`"
        );
    }

    #[test]
    fn the_delete_question_names_the_count_seen_here() {
        assert_eq!(
            delete_question("docs", 2, Some("y")),
            "delete `docs` and its 2 attachments here, and any in other workspaces or projects? \
             y deletes, any other key keeps it"
        );
        assert_eq!(
            delete_question("docs", 1, None),
            "delete `docs` and its 1 attachment here, and any in other workspaces or projects?"
        );
        assert_eq!(
            delete_question("docs", 0, None),
            "delete `docs` and any attachments in other workspaces or projects?"
        );
    }
}
