//! The `layers` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-115 M2 §1.5, B1-B3: exactly the blueprint's stacks capture text (a `[field]` layer,
/// right after the view layer, in a stack whose global layer is modal); no capturing stack
/// has the layout or history layer; no modal global layer admits the pane keys; the layout
/// and history layers sit right before an unfiltered global layer.
#[test]
fn the_m2_layers_sit_where_the_blueprint_puts_them() {
    let capturing: Vec<&str> = VIEW_STACKS
        .iter()
        .filter(|(_, stack)| stack.captures_text())
        .map(|&(name, _)| name)
        .collect();
    assert_eq!(
        capturing,
        [
            "CAPTURE",
            "AGENTS_FORM",
            "HIERARCHY_EDITOR",
            // MOD-145 P21: the archive question answers on the field's submit and cancel.
            "HIERARCHY_ARCHIVE",
            "MEMORY_EDIT",
            "MEMORY_BODY",
            "MEMORY_FACTS",
            "DOCUMENTS_FORM",
            "KINDS_EDITOR",
            "GRAPH_EDITOR_NODE_FORM",
            "GRAPH_EDITOR_EDGE_FORM",
            "GRAPH_EDITOR_PART_FORM",
            "BOXES_EDITOR",
            "PERSONAS_FORM",
            "PERSONAS_EDITOR",
            "SECRETS_FORM",
            "COMPONENT_CATALOGUE_FORM",
            "TARGETS_FORM",
            "CONCEPTS_QUERY",
            "LIBRARY_PROMPT",
            "LIBRARY_INFO",
            "LIBRARY_EDITOR",
            "MCP_FORM",
            "COMMANDS_FORM",
            "ENV_PRESETS_FORM",
            "ATTACH_FORM",
            "TEMPLATES_PROMPT",
            "TEMPLATES_EDITOR",
            "HELP_ASKING",
            "REQUIREMENTS_FORM",
            "AREA_FORM",
            "REQUIREMENTS_WITHDRAW",
            "DOCS_COMPOSE",
            "NOTES_COMPOSE",
            "BACKLOG_FILTER",
            "ITEM_FORM",
            "WORKSPACES_FORM",
            "COMPOSE_DESCRIBE",
            "COMPOSE_EDIT",
        ]
    );
    for &(phrase, stack) in DECLARED {
        let layers = stack.layers();
        let at = |layer: Layer| layers.iter().position(|&here| here == layer);
        if let Some(field) = at(FIELD) {
            assert_eq!(field, usize::from(layers[0].inherits()), "{phrase}: field");
            let (_, global) = stack.global().expect("a global layer");
            assert!(
                global.is_modal(),
                "{phrase}: captures under an unfiltered layer"
            );
            assert!(at(LAYOUT).is_none() && at(HISTORY).is_none(), "{phrase}");
        }
        for (index, layer) in layers.iter().enumerate() {
            if layer.context() == Context::Global && layer.is_modal() {
                assert!(
                    !stack.admits(index, Act::NextPane) && !stack.admits(index, Act::PrevPane),
                    "{phrase}: a modal layer offers the pane keys"
                );
            }
        }
        if let Some(history) = at(HISTORY) {
            assert_eq!(
                layers[history + 1],
                GLOBAL,
                "{phrase}: history before global"
            );
            if let Some(layout) = at(LAYOUT) {
                assert_eq!(layout + 1, history, "{phrase}: layout before history");
            }
        } else {
            assert!(at(LAYOUT).is_none(), "{phrase}: layout without history");
        }
    }
    assert_eq!(resolve(AGENTS_FORM, "ctrl-left"), []);
    assert_eq!(resolve(SETTINGS_TAB, "backspace"), [Act::HistoryBack]);
    assert_eq!(resolve(SETTINGS_TAB, "z"), []);
    assert_eq!(resolve(LEAVE, "enter"), [Act::LeaveConfirm]);
    assert_eq!(resolve(LEAVE, "n"), [Act::LeaveStay]);
    assert_eq!(resolve(LEAVE, "esc"), [Act::LeaveStay]);
    assert_eq!(resolve(LEAVE, "?"), [Act::Help]);
    assert_eq!(resolve(LEAVE, "q"), []);
    assert_eq!(resolve(RUNS_CONFIRM, "h"), [Act::ChoicePrev]);
    assert_eq!(resolve(ABORT_CONFIRM, "ctrl-c"), [Act::Quit]);
    assert_eq!(resolve(ABORT_CONFIRM, "q"), []);
}

/// MOD-67 M4 D5: a capturing or confirming mode never offers the Skills view switch, so a
/// letter it types never switches views.
#[test]
fn no_capturing_stack_offers_the_view_switch() {
    for &(phrase, stack) in DECLARED {
        let Some((_, global)) = stack.global() else {
            continue;
        };
        if !global.is_modal() {
            continue;
        }
        // Where a row of the act could sit: a `skills` layer, or a view layer inheriting it.
        for (index, layer) in stack.layers().iter().enumerate() {
            let holds = layer.context() == Context::Skills || layer.inherits();
            for act in [Act::SkillsSwitchView, Act::SkillsPrevView] {
                assert!(
                    !(holds && stack.admits(index, act)),
                    "{phrase}: layer {index} offers {act:?}"
                );
            }
        }
    }
}

#[test]
fn every_view_layer_comes_first_and_every_modal_stack_ends_modal() {
    let views: Vec<_> = DECLARED
        .iter()
        .filter(|(_, stack)| !NOT_VIEW_LED.contains(stack))
        .collect();
    // MOD-146 D8: Settings > Project types' browse stack is the 76th; MOD-122 D5:
    // Settings > Logging's the 77th, D4: the Logs tab's the 78th; MOD-163 D22 (and O-1): the
    // Hierarchy memory pane's six, 84; MOD-141 D12: the graph editor's six, 90; MOD-141 M2
    // D14: the part form's, 91; MOD-147 M3 D9: the owner documents pane's three, 94; MOD-122
    // M3 D10: the activity panel's, 95; MOD-127 M2 T8: the MCP servers view's three, 98;
    // MOD-116 M1 D10: the Workspaces tab's took the retired switcher's place, still 98;
    // MOD-116 M2 D6: its question's, 99; MOD-116 M3 D14: its chooser's and forms', 101;
    // MOD-127 M3 T10: the Commands view's three, 104; M3 T11: the Env presets view's, 107.
    // MOD-179 M2: the Boxes code tools list and its install question, 109.
    // MOD-43 M1 P11: the run-on picker's, 110.
    // MOD-166 M3 D7: the memory entry detail's and its pin and keys form's, 112.
    // MOD-117 M1 D14: Settings › Catalogue's browse, form and delete question, 115.
    // MOD-117 M2 D15: the Workspaces tab's components sub-tab, 116.
    // MOD-117 M2 D15 (T6): the add-component wizard's pick, toggle and preview stacks, 119.
    // MOD-118 M1 D11: the Workspaces requirements sub-tab's, 120; T5: the Requirements
    // tab's browse stack went with the tab, 119.
    // MOD-44 M3 P43: Settings › Targets' browse, add form and retire question, 122.
    // MOD-118 M3 D16: the compose modal's describe, rewriting, edit and discard stacks, 126.
    // MOD-118 M3 T5: the new-requirement modal's review, 127.
    // MOD-128 M1 D11: Skills › Tools' browse, 128.
    // MOD-154 D8: Backlog's status request review modal, 129.
    // MOD-131 M4 P60: Settings › Targets' agents list and install question, 131.
    // MOD-145 P21: the Hierarchy archive question, 132.
    // MOD-47 M4 T6c: Settings › Live relay's browse, 133.
    assert_eq!(views.len(), 133);
    for &&(phrase, stack) in &views {
        let first = stack.layers()[0];
        assert!(first.inherits(), "{phrase}: layer 0 is not a view layer");
        assert!(first.context().is_view(), "{phrase}");
        let (index, global) = stack.global().expect("a global layer");
        assert_eq!(
            index,
            stack.layers().len() - 1,
            "{phrase}: global is not last"
        );
        if global.is_modal() {
            assert!(
                stack
                    .layers()
                    .iter()
                    .all(|layer| layer.context() != Context::Settings),
                "{phrase}: a modal stack has a settings layer"
            );
        }
        for layer in &stack.layers()[1..] {
            assert!(!layer.inherits(), "{phrase}: a view layer below the first");
        }
        // MOD-67 M4 PA-2: a second global layer is `TABS`, just before the modal one; or
        // (MOD-115 M2 B4) an overlay's `QUIT`, just before its last `HELP` layer.
        let globals: Vec<usize> = (0..stack.layers().len())
            .filter(|&at| stack.layers()[at].context() == Context::Global)
            .collect();
        if let [quit, _] = globals[..]
            && stack.layers()[quit] == QUIT
        {
            assert_eq!(quit, index - 1, "{phrase}: QUIT is not just before HELP");
            assert!(
                global.admits(Act::Help) && !global.admits(Act::Quit),
                "{phrase}"
            );
        } else if let [tabs, _] = globals[..] {
            assert_eq!(tabs, index - 1, "{phrase}: TABS is not just before MODAL");
            assert!(
                global.is_modal(),
                "{phrase}: TABS before an unfiltered layer"
            );
            let offered: Vec<Act> = CATALOGUE
                .iter()
                .filter(|row| row.context == Context::Global && stack.admits(tabs, row.act))
                .map(|row| row.act)
                .collect();
            assert_eq!(offered, [Act::NextTab, Act::PrevTab], "{phrase}");
            assert!(!stack.layers()[tabs].is_modal(), "{phrase}");
        } else {
            assert_eq!(globals.len(), 1, "{phrase}: more than two global layers");
        }
    }
}

#[test]
fn every_view_default_is_an_extra_chord_some_stack_offers() {
    for &(context, act, extra) in VIEW_DEFAULTS {
        let spec = act.spec().expect("a catalogue row");
        assert!(context.is_view(), "{context:?}");
        assert!(spec.context.is_shared(), "{act:?}");
        for written in extra {
            assert!(
                KeyChord::parse_strict(written).is_ok(),
                "{context:?} {act:?} {written:?}"
            );
            assert!(
                !spec.defaults.contains(written),
                "{context:?} {act:?}: {written:?} is already a default"
            );
        }
        assert!(
            DECLARED
                .iter()
                .any(|(_, stack)| stack.view_admits(context, act)),
            "no declared stack offers {act:?} in {context:?}"
        );
    }
}

#[test]
fn no_view_name_hides_a_shared_name_it_inherits() {
    for &(phrase, stack) in DECLARED {
        for (index, layer) in stack.layers().iter().enumerate() {
            if !layer.inherits() {
                continue;
            }
            let own: Vec<&str> = CATALOGUE
                .iter()
                .filter(|row| row.context == layer.context())
                .map(|row| row.name)
                .collect();
            for shared in CATALOGUE.iter().filter(|row| row.context.is_shared()) {
                if stack.admits(index, shared.act) {
                    assert!(
                        !own.contains(&shared.name),
                        "{phrase}: [{}] {} hides the inherited {}.{}",
                        layer.context().table(),
                        shared.name,
                        shared.context.table(),
                        shared.name
                    );
                }
            }
        }
    }
}
