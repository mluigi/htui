//! Refusals for the queue target and token.

use super::*;

/// MOD-12 M2 D9: the sentence for `key` on a `target` that does not take it, or `None`.
#[must_use]
pub fn queue_target_refusal(key: QueueSetting, target: QueueTarget) -> Option<String> {
    (!target.keys().contains(&key)).then(|| {
        format!(
            "`{key}` is not a{} {} setting",
            article(target),
            target.kind()
        )
    })
}

/// `a` or `an` before [`QueueTarget::kind`].
pub(super) const fn article(target: QueueTarget) -> &'static str {
    match target {
        QueueTarget::App => "n",
        QueueTarget::Project(_) | QueueTarget::Box(_) => "",
    }
}

/// MOD-12 M2 D9: the sentence for a token of the wrong kind for `target` (an `EditVersion` on
/// `App`/`Project`, a `Stamp` on `Box`, `Stamp(None)` on `Project`, or on any clear), or `None`.
#[must_use]
pub fn queue_token_refusal(
    key: QueueSetting,
    target: QueueTarget,
    token: QueueToken,
    clearing: bool,
) -> Option<String> {
    let kind = target.kind();
    let (needs, why) = match (target, token) {
        (QueueTarget::App, QueueToken::EditVersion(_)) => (
            "the app_setting row's `updated_at`",
            "`edit_version` guards a box",
        ),
        (QueueTarget::App, QueueToken::Stamp(None)) if clearing => (
            "the app_setting row's `updated_at`",
            "a clear removes a row, and `Stamp(None)` expects none",
        ),
        (QueueTarget::Project(_), QueueToken::EditVersion(_)) => {
            ("the project's `updated_at`", "`edit_version` guards a box")
        }
        (QueueTarget::Project(_), QueueToken::Stamp(None)) => (
            "the project's `updated_at`",
            "a project exists before its settings, so `Stamp(None)` is no insert",
        ),
        (QueueTarget::Box(_), QueueToken::Stamp(_)) => (
            "the box's `edit_version`",
            "`updated_at` guards an app_setting row or a project",
        ),
        _ => return None,
    };
    Some(format!("`{key}` on {kind} needs {needs}: {why}"))
}
