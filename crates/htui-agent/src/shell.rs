//! POSIX shell quoting (MOD-131 M1, plan P3).
//!
//! A command that crosses `ssh` is one string the remote login shell parses again, so every word
//! of it goes through [`quote`]; docker's login command ([`login_command`]) does too.
//!
//! [`login_command`]: crate::docker::container::login_command

/// `word` as one POSIX shell word: as it is when it holds only characters no shell treats
/// specially (ASCII letters, digits and `/._:@=+-,%`) and does not start with `=` (zsh's EQUALS
/// expands `=cmd` to a command's path), else single-quoted, with each `'` written `'\''`. The
/// empty word is `''`.
#[must_use]
pub fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && !word.starts_with('=')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._:@=+-,%".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}
