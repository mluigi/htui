//! The `acts` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-118 M3 D16: the compose modal's stacks. Describing, the arrows pick the scope ahead of
/// the field's line moves, `tab` talks, the `ctrl` arrows and `f11` size the modal (no pane
/// or layout key below) and `enter` submits the field; editing, `enter` is the text area's
/// and `ctrl-s` keeps the edit; the discard question answers `y`, and `esc` says no.
#[test]
fn the_compose_stacks_resolve_their_keys() {
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "up"),
        [Act::ComposeScopePrev, Act::FieldLineUp]
    );
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "down"),
        [Act::ComposeScopeNext, Act::FieldLineDown]
    );
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "ctrl-right"),
        [Act::ComposeGrowWidth]
    );
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "ctrl-left"),
        [Act::ComposeShrinkWidth]
    );
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "ctrl-down"),
        [Act::ComposeGrowHeight]
    );
    assert_eq!(
        resolve(COMPOSE_DESCRIBE, "ctrl-up"),
        [Act::ComposeShrinkHeight]
    );
    assert_eq!(resolve(COMPOSE_DESCRIBE, "f11"), [Act::ComposeMaximise]);
    assert_eq!(resolve(COMPOSE_DESCRIBE, "tab"), [Act::ComposeTalk]);
    assert_eq!(resolve(COMPOSE_DESCRIBE, "enter"), [Act::FieldSubmit]);
    assert_eq!(resolve(COMPOSE_DESCRIBE, "esc"), [Act::FieldCancel]);
    assert_eq!(resolve(COMPOSE_REWRITING, "esc"), [Act::ComposeCancel]);
    assert_eq!(resolve(COMPOSE_REWRITING, "f11"), [Act::ComposeMaximise]);
    assert_eq!(resolve(COMPOSE_REWRITING, "r"), []);
    assert_eq!(resolve(COMPOSE_EDIT, "enter"), [Act::FieldSubmit]);
    assert_eq!(resolve(COMPOSE_EDIT, "ctrl-s"), [Act::FormSave]);
    assert_eq!(resolve(COMPOSE_EDIT, "esc"), [Act::FieldCancel]);
    assert_eq!(resolve(COMPOSE_EDIT, "ctrl-up"), [Act::ComposeShrinkHeight]);
    assert_eq!(resolve(COMPOSE_DISCARD, "y"), [Act::ConfirmYes]);
    assert_eq!(resolve(COMPOSE_DISCARD, "n"), [Act::ConfirmNo]);
    assert_eq!(resolve(COMPOSE_DISCARD, "esc"), [Act::ConfirmNo]);
    // MOD-118 M3 T5: the new-requirement review.
    let review = COMPOSE_REQUIREMENT_REVIEW;
    assert_eq!(resolve(review, "space"), [Act::ComposeKeep]);
    assert_eq!(resolve(review, "p"), [Act::ComposeRefines]);
    assert_eq!(resolve(review, "a"), [Act::ComposeArea]);
    assert_eq!(resolve(review, "e"), [Act::ComposeEdit]);
    assert_eq!(resolve(review, "r"), [Act::ComposeRewrite]);
    assert_eq!(resolve(review, "enter"), [Act::ComposeCreate]);
    assert_eq!(resolve(review, "esc"), [Act::ComposeCancel]);
    assert_eq!(resolve(review, "tab"), [Act::ComposeTalk]);
    assert_eq!(resolve(review, "m"), [Act::RequirementsPriorityMust]);
    assert_eq!(resolve(review, "l"), [Act::RequirementsPriorityLater]);
    assert_eq!(resolve(review, "j"), [Act::ListDown]);
    assert_eq!(resolve(review, "k"), [Act::ListUp]);
    assert_eq!(resolve(review, "ctrl-right"), [Act::ComposeGrowWidth]);
    assert_eq!(resolve(review, "f11"), [Act::ComposeMaximise]);
    for stack in [
        COMPOSE_DESCRIBE,
        COMPOSE_REWRITING,
        COMPOSE_EDIT,
        COMPOSE_DISCARD,
        COMPOSE_REQUIREMENT_REVIEW,
    ] {
        assert!(stack.captures_text() == (stack == COMPOSE_DESCRIBE || stack == COMPOSE_EDIT));
        for spec in ["ctrl-pgdn", "alt-left", "<", "z"] {
            assert_eq!(resolve(stack, spec), [], "{spec}");
        }
    }
}

/// MOD-166 M3 D7: the memory pane's four new acts are rebound through `[settings.memory]`,
/// in the list and over the detail alike.
#[test]
fn the_memory_entry_acts_are_configurable() {
    let rebound = crate::keys::load_str(
        "version = 2\n[settings.memory]\ndetail = [\"v\"]\nreconfirm = [\"ctrl-k\"]\n\
             trust = [\"T\"]\npin = [\"P\"]\n",
    )
    .expect("the file loads");
    assert_eq!(
        rebound.actions(MEMORY_BROWSE, chord("v")),
        [Act::MemoryDetail]
    );
    assert_eq!(rebound.actions(MEMORY_BROWSE, chord("enter")), []);
    for stack in [MEMORY_BROWSE, MEMORY_DETAIL] {
        assert_eq!(
            rebound.actions(stack, chord("ctrl-k")),
            [Act::MemoryReconfirm]
        );
        assert_eq!(rebound.actions(stack, chord("T")), [Act::MemoryTrust]);
        assert_eq!(rebound.actions(stack, chord("P")), [Act::MemoryFacts]);
        assert_eq!(rebound.actions(stack, chord("c")), []);
        assert_eq!(rebound.actions(stack, chord("t")), []);
        assert_eq!(rebound.actions(stack, chord("p")), []);
    }
}

/// MOD-44 M3 P43: Settings › Targets' probe and retire are rebound through
/// `[settings.targets]`; `n` and `r` stay the common ones, and the form moves on `Down`/`Up`.
#[test]
fn the_targets_acts_are_configurable() {
    assert_eq!(resolve(TARGETS_BROWSE, "p"), [Act::TargetsProbe]);
    assert_eq!(resolve(TARGETS_BROWSE, "d"), [Act::TargetsRetire]);
    assert_eq!(resolve(TARGETS_BROWSE, "n"), [Act::New]);
    assert_eq!(resolve(TARGETS_BROWSE, "r"), [Act::Reload]);
    assert_eq!(
        resolve(TARGETS_FORM, "down").first(),
        Some(&Act::FormNextField)
    );
    assert_eq!(
        resolve(TARGETS_FORM, "up").first(),
        Some(&Act::FormPrevField)
    );
    // MOD-131 P12: the kind row is a choice, so the form resolves as the memory form does.
    for spec in [
        "left", "right", "h", "l", "enter", "esc", "down", "up", "tab",
    ] {
        assert_eq!(
            resolve(TARGETS_FORM, spec),
            resolve(MEMORY_EDIT, spec),
            "{spec}"
        );
    }
    assert_eq!(resolve(TARGETS_CONFIRM, "y"), [Act::ConfirmYes]);
    let rebound = crate::keys::load_str(
        "version = 2\n[settings.targets]\nprobe = [\"P\"]\nretire = [\"X\"]\n",
    )
    .expect("the file loads");
    assert_eq!(
        rebound.actions(TARGETS_BROWSE, chord("P")),
        [Act::TargetsProbe]
    );
    assert_eq!(
        rebound.actions(TARGETS_BROWSE, chord("X")),
        [Act::TargetsRetire]
    );
    assert_eq!(rebound.actions(TARGETS_BROWSE, chord("p")), []);
    assert_eq!(rebound.actions(TARGETS_BROWSE, chord("d")), []);

    // MOD-131 M4 P60: `a` opens a target's agents list; there `i` plans and `x` cancels,
    // and `x` still cancels once the list is left. The question answers `y`/`n`/`Esc`.
    assert_eq!(resolve(TARGETS_BROWSE, "a"), [Act::TargetsAgents]);
    assert_eq!(resolve(TARGETS_BROWSE, "x"), [Act::TargetsCancel]);
    assert_eq!(resolve(TARGETS_AGENTS, "i"), [Act::TargetsInstall]);
    assert_eq!(resolve(TARGETS_AGENTS, "x"), [Act::TargetsCancel]);
    assert_eq!(resolve(TARGETS_AGENTS, "esc"), [Act::Back]);
    assert_eq!(resolve(TARGETS_AGENTS, "r"), [Act::Reload]);
    assert_eq!(resolve(TARGETS_AGENTS, "j").first(), Some(&Act::ListDown));
    assert_eq!(resolve(TARGETS_CONSENT, "y"), [Act::ConfirmYes]);
    assert_eq!(resolve(TARGETS_CONSENT, "n"), [Act::ConfirmNo]);
    assert_eq!(resolve(TARGETS_CONSENT, "esc"), [Act::ConfirmNo]);
    assert_eq!(resolve(TARGETS_CONSENT, "i"), []);
    let rebound = crate::keys::load_str(
        "version = 2\n[settings.targets]\nagents = [\"A\"]\ninstall = [\"I\"]\ncancel = \
             [\"C\"]\n",
    )
    .expect("the file loads");
    assert_eq!(
        rebound.actions(TARGETS_BROWSE, chord("A")),
        [Act::TargetsAgents]
    );
    assert_eq!(
        rebound.actions(TARGETS_AGENTS, chord("I")),
        [Act::TargetsInstall]
    );
    assert_eq!(
        rebound.actions(TARGETS_AGENTS, chord("C")),
        [Act::TargetsCancel]
    );
    assert_eq!(rebound.actions(TARGETS_BROWSE, chord("a")), []);
    assert_eq!(rebound.actions(TARGETS_AGENTS, chord("i")), []);
    assert_eq!(rebound.actions(TARGETS_AGENTS, chord("x")), []);
}

/// MOD-112 M5 D12: the item form's reject is `ctrl-r` by default, and a `keys.toml`
/// rebinding moves it.
#[test]
fn reject_draft_is_configurable() {
    assert_eq!(resolve(ITEM_FORM, "ctrl-r"), [Act::DraftReject]);
    let rebound =
        crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
            .expect("the file loads");
    assert_eq!(
        rebound.actions(ITEM_FORM, chord("ctrl-j")),
        [Act::DraftReject]
    );
    assert_eq!(rebound.actions(ITEM_FORM, chord("ctrl-r")), []);
    assert_eq!(
        rebound.label(ITEM_FORM, Act::DraftReject).as_deref(),
        Some("Ctrl+j")
    );
}

/// MOD-118 M4 D14: a requirement draft is rejected by the item drafts' act, `ctrl-r`, which
/// joins the new-requirement review and the amend and withdraw forms as it joins the item
/// form (no act and no stack of its own, so no other key moves), and a rebinding moves it in
/// every stack at once.
#[test]
fn reject_draft_is_the_requirement_review_s_and_forms_too() {
    let stacks = [
        COMPOSE_REQUIREMENT_REVIEW,
        REQUIREMENTS_FORM,
        REQUIREMENTS_WITHDRAW,
    ];
    for stack in stacks {
        assert_eq!(resolve(stack, "ctrl-r"), [Act::DraftReject]);
    }
    // The saves stay what they were.
    assert_eq!(resolve(REQUIREMENTS_FORM, "ctrl-s"), [Act::FormSave]);
    assert_eq!(resolve(REQUIREMENTS_WITHDRAW, "ctrl-s"), [Act::FormSave]);
    assert_eq!(resolve(COMPOSE_REQUIREMENT_REVIEW, "ctrl-s"), []);
    assert_eq!(
        resolve(AREA_FORM, "ctrl-r"),
        [],
        "the area form has no draft"
    );
    let rebound =
        crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
            .expect("the file loads");
    for stack in stacks {
        assert_eq!(rebound.actions(stack, chord("ctrl-j")), [Act::DraftReject]);
        assert_eq!(rebound.actions(stack, chord("ctrl-r")), []);
        assert_eq!(
            rebound.label(stack, Act::DraftReject).as_deref(),
            Some("Ctrl+j")
        );
    }
}

/// MOD-154 D8: the status request review modal reuses `backlog.item.reject_draft` (`ctrl-r`)
/// alongside `confirm` (`y`, `n`/`esc`) and `MODAL`, with zero new acts.
#[test]
fn status_request_confirm_resolves_as_designed() {
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "y"), [Act::ConfirmYes]);
    assert_eq!(
        resolve(STATUS_REQUEST_CONFIRM, "ctrl-r"),
        [Act::DraftReject]
    );
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "n"), [Act::ConfirmNo]);
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "esc"), [Act::ConfirmNo]);
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "q"), []);
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "ctrl-c"), [Act::Quit]);
    assert_eq!(resolve(STATUS_REQUEST_CONFIRM, "f1"), [Act::Help]);
    let rebound =
        crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
            .expect("the file loads");
    assert_eq!(
        rebound.actions(STATUS_REQUEST_CONFIRM, chord("ctrl-j")),
        [Act::DraftReject]
    );
    assert_eq!(rebound.actions(STATUS_REQUEST_CONFIRM, chord("ctrl-r")), []);
}

/// MOD-115 M2 T6 (blueprint D-15): `MODAL` admits neither the pane keys (B2) nor the tab
/// keys, so a form never switches tabs, on the default `ctrl-pgdn` or on a `next_tab` rebound
/// to a chord the modal filter passes; the capturing Skills modes keep them through `TABS`.
#[test]
fn a_capturing_mode_never_switches_tabs() {
    assert_eq!(resolve(ITEM_FORM, "ctrl-pgdn"), []);
    assert_eq!(resolve(ITEM_FORM, "ctrl-pgup"), []);
    let rebound = crate::keys::load_str("version = 2\n[global]\nnext_tab = [\"f7\"]\n")
        .expect("the file loads");
    assert_eq!(rebound.actions(ITEM_FORM, chord("f7")), []);
    assert_eq!(rebound.actions(BACKLOG_BODY, chord("f7")), [Act::NextTab]);
    assert_eq!(resolve(LIBRARY_EDITOR, "ctrl-pgdn"), [Act::NextTab]);
}
