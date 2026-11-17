//! The text forms the Skills tab's toolbox views share (MOD-127 M3 D12): a shell-like word list,
//! `NAME=value` entries (words, or one per line) with `NAME=@SECRET` a secret reference and `@@` a
//! literal `@`, and the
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
            Ok((key.to_owned(), env_value(key, value)?))
        })
        .collect()
}

/// The value after `key=`: `@SECRET` the project secret `SECRET`, `@@text` the literal `@text`,
/// anything else a literal. An error names the key, never the value.
fn env_value(key: &str, value: &str) -> Result<EnvValue, String> {
    Ok(match value.strip_prefix('@') {
        Some(literal) if literal.starts_with('@') => EnvValue::Literal(literal.to_owned()),
        Some("") => return Err(format!("`{key}=@` names no secret after the `@`")),
        Some(secret) => EnvValue::Secret(secret.to_owned()),
        None => EnvValue::Literal(value.to_owned()),
    })
}

/// Entries one per line, as the env presets' form holds them (MOD-127 M3 R2, L1): each non-blank
/// line is `NAME=value`, the value the rest of the line after the first `=`, spaces and quotes
/// kept, with [`parse_pairs`]'s `@` rule. A later word of the value shaped `NAME=` is refused as a
/// second entry on the line, unless the whole value is in double quotes: then it is the literal
/// between them, taken as it is. An error names the line, never what was typed on it.
pub(super) fn parse_pair_lines(text: &str) -> Result<Vec<(String, EnvValue)>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let place = index + 1;
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("line {place} needs the form NAME=value"));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(format!("line {place} has no name before the `=`"));
            }
            if let Some(literal) = quoted(value) {
                return Ok((key.to_owned(), EnvValue::Literal(literal.to_owned())));
            }
            if holds_an_entry(value) {
                return Err(format!(
                    "line {place} holds more than one entry: one NAME=value per line, a value \
                     holding a NAME= word in double quotes"
                ));
            }
            Ok((key.to_owned(), env_value(key, value)?))
        })
        .collect()
}

/// The text between `value`'s double quotes when the whole of it is quoted (at least the two
/// quotes), the form [`parse_pair_lines`] takes as it is.
fn quoted(value: &str) -> Option<&str> {
    value.strip_prefix('"')?.strip_suffix('"')
}

/// Whether a later word of `value` is shaped `NAME=`, so that [`parse_pair_lines`] reads the bare
/// value as a second entry on its line.
fn holds_an_entry(value: &str) -> bool {
    value.split_whitespace().skip(1).any(|word| {
        word.split_once('=')
            .is_some_and(|(name, _)| is_entry_name(name))
    })
}

/// Whether `name` is shaped as an environment variable name, `[A-Za-z_][A-Za-z0-9_]*`: what a
/// second entry typed on one line starts with.
fn is_entry_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The first entry of `entries` (`what`: `env` or `header`) its form cannot show so that it reads
/// back the same, and why, by key alone (MOD-127 M3 R2, L2): a secret reference starting with `@`
/// (`@@` makes it a literal), and, `per_line`, a literal holding a line break or a secret reference
/// [`parse_pair_lines`] would read as a second entry (a reference has no quoted form). `None` when
/// every entry reads back.
pub(super) fn unshown(
    what: &str,
    entries: &[(String, EnvValue)],
    per_line: bool,
) -> Option<String> {
    entries.iter().find_map(|(key, value)| match value {
        EnvValue::Secret(name) if name.starts_with('@') => Some(format!(
            "the secret reference of {what} `{key}` starts with `@`, which this form cannot read \
             back: it would save as a literal"
        )),
        EnvValue::Literal(text) if per_line && text.contains(['\n', '\r']) => Some(format!(
            "the {what} `{key}` holds a line break, which this form cannot show"
        )),
        EnvValue::Secret(name) if per_line && holds_an_entry(name) => Some(format!(
            "the secret reference of {what} `{key}` holds a NAME= word, which this form would \
             read as a second entry"
        )),
        _ => None,
    })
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

/// One entry as [`parse_pair_lines`] reads it back: the value as it is, in double quotes only when
/// it would read as a second entry or is itself wholly quoted.
pub(super) fn pair_line(key: &str, value: &EnvValue) -> String {
    match value {
        EnvValue::Literal(text) if quoted(text).is_some() || holds_an_entry(text) => {
            format!("{key}=\"{text}\"")
        }
        EnvValue::Literal(text) if text.starts_with('@') => format!("{key}=@{text}"),
        EnvValue::Literal(text) => format!("{key}={text}"),
        EnvValue::Secret(name) => format!("{key}=@{name}"),
    }
}

/// Entries one per line, as the env presets' form holds them (MOD-127 M3 D12, R2):
/// [`parse_pair_lines`] reads them back.
pub(super) fn pair_lines(entries: &[(String, EnvValue)]) -> String {
    entries
        .iter()
        .map(|(key, value)| pair_line(key, value))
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

    /// MOD-127 M3 R2 (L1): the preset form's entries are lines: the value is the rest of its
    /// line, spaces and quotes kept, and reads back the same.
    #[test]
    fn a_line_holds_one_entry_and_its_value_keeps_its_spaces() {
        let entries = vec![
            (
                "GREETING".to_owned(),
                EnvValue::Literal("hello world".to_owned()),
            ),
            (
                "KEY".to_owned(),
                EnvValue::Secret("DOCS_API_KEY".to_owned()),
            ),
            ("MAIL".to_owned(), EnvValue::Literal("@home".to_owned())),
            (
                "QUOTED".to_owned(),
                EnvValue::Literal("say \"hi\" a\\b".to_owned()),
            ),
            ("EMPTY".to_owned(), EnvValue::Literal(String::new())),
            ("EQ".to_owned(), EnvValue::Literal("a=b".to_owned())),
        ];
        let lines = pair_lines(&entries);
        assert_eq!(
            lines,
            "GREETING=hello world\nKEY=@DOCS_API_KEY\nMAIL=@@home\nQUOTED=say \"hi\" a\\b\n\
             EMPTY=\nEQ=a=b"
        );
        assert_eq!(parse_pair_lines(&lines), Ok(entries));
        // A blank line is skipped; a line's place counts it.
        assert_eq!(
            parse_pair_lines("A=1\n\n   \nB=2\n"),
            Ok(vec![
                ("A".to_owned(), EnvValue::Literal("1".to_owned())),
                ("B".to_owned(), EnvValue::Literal("2".to_owned())),
            ])
        );
        assert_eq!(parse_pair_lines("  \n"), Ok(Vec::new()));
        assert!(parse_pair_lines("K=@").is_err());
    }

    /// MOD-127 M3 R2 (L1): two entries on one line are refused by the line's place; an error never
    /// echoes a typed value.
    #[test]
    fn a_line_error_names_the_line_and_never_the_value() {
        const SENTINEL: &str = "sentinel-secret-0451";
        let why = parse_pair_lines("A=1 B=2").expect_err("two entries");
        assert!(why.contains("line 1"), "{why}");
        let why = parse_pair_lines("A=1\n\nB=x SENTINEL_0451=2").expect_err("two entries");
        assert!(why.contains("line 3") && !why.contains("SENTINEL"), "{why}");
        // A later word that is no name is part of the value.
        assert!(parse_pair_lines("A=x --flag=on").is_ok());
        let text = format!("A=1\n{SENTINEL}");
        let why = parse_pair_lines(&text).expect_err("no `=`");
        assert!(why.contains("line 2") && !why.contains(SENTINEL), "{why}");
        let text = format!("A=1\nB=2\n={SENTINEL}");
        let why = parse_pair_lines(&text).expect_err("no name");
        assert!(why.contains("line 3") && !why.contains(SENTINEL), "{why}");
        assert_eq!(
            parse_pair_lines("A=1\nB=@").expect_err("no secret name"),
            "`B=@` names no secret after the `@`"
        );
    }

    /// MOD-127 M3 R2 (repair): a value whose later word is shaped `NAME=` is entered in double
    /// quotes, taken as it is; a literal that would read as two entries, or is itself wholly
    /// quoted, is shown quoted and reads back the same.
    #[test]
    fn a_value_holding_a_name_word_is_quoted_and_reads_back() {
        assert_eq!(
            parse_pair_lines("PGOPTIONS=\"-c search_path=foo\""),
            Ok(vec![(
                "PGOPTIONS".to_owned(),
                EnvValue::Literal("-c search_path=foo".to_owned())
            )])
        );
        let why = parse_pair_lines("PGOPTIONS=-c search_path=foo").expect_err("two entries");
        assert!(
            why.contains("line 1") && why.contains("double quotes"),
            "{why}"
        );
        assert!(!why.contains("search_path"), "{why}");
        let entries = vec![
            (
                "PGOPTIONS".to_owned(),
                EnvValue::Literal("-c search_path=foo".to_owned()),
            ),
            (
                "MAKEFLAGS".to_owned(),
                EnvValue::Literal("@j4 V=1".to_owned()),
            ),
            ("QUOTED".to_owned(), EnvValue::Literal("\"x\"".to_owned())),
            ("PAIR".to_owned(), EnvValue::Literal("\"\"".to_owned())),
            ("ONE".to_owned(), EnvValue::Literal("\"".to_owned())),
            ("OPEN".to_owned(), EnvValue::Literal("\"a\" b".to_owned())),
        ];
        let lines = pair_lines(&entries);
        assert_eq!(
            lines,
            "PGOPTIONS=\"-c search_path=foo\"\nMAKEFLAGS=\"@j4 V=1\"\nQUOTED=\"\"x\"\"\n\
             PAIR=\"\"\"\"\nONE=\"\nOPEN=\"a\" b"
        );
        assert_eq!(parse_pair_lines(&lines), Ok(entries.clone()));
        assert_eq!(
            unshown("env", &entries, true),
            None,
            "every literal reads back"
        );
        // A secret reference has no quoted form: one that would read as two entries is named.
        let secret = vec![("TOKEN".to_owned(), EnvValue::Secret("docs B=1".to_owned()))];
        let why = unshown("env", &secret, true).expect("refused one per line");
        assert!(
            why.contains("env `TOKEN`") && !why.contains("docs"),
            "{why}"
        );
        assert_eq!(
            unshown("env", &secret, false),
            None,
            "the word form quotes it"
        );
    }

    /// MOD-127 M3 R2 (L2): an entry the form syntax cannot read back the same, a secret reference
    /// starting with `@` (it reads back as a literal) or, one per line, a literal holding a line
    /// break, is named by its key alone; every other entry is shown.
    #[test]
    fn an_entry_the_form_cannot_read_back_is_named() {
        let secret = vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("@DOCS_TOKEN".to_owned()),
        )];
        assert_eq!(
            pair(&secret[0].0, &secret[0].1),
            "API_TOKEN=@@DOCS_TOKEN",
            "it would read back as a literal"
        );
        let why = unshown("env", &secret, false).expect("refused");
        assert!(why.contains("env `API_TOKEN`"), "{why}");
        assert!(!why.contains("DOCS_TOKEN"), "{why}");
        let broken = vec![("NOTE".to_owned(), EnvValue::Literal("one\ntwo".to_owned()))];
        assert_eq!(
            unshown("env", &broken, false),
            None,
            "the word form quotes it"
        );
        let why = unshown("env", &broken, true).expect("refused one per line");
        assert!(why.contains("env `NOTE`") && !why.contains("two"), "{why}");
        let fine = vec![
            ("A".to_owned(), EnvValue::Secret("B@C".to_owned())),
            ("D".to_owned(), EnvValue::Literal("@e f".to_owned())),
        ];
        assert_eq!(unshown("env", &fine, true), None);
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
