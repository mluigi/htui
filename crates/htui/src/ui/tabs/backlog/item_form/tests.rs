//! Tests of `item_form`.
#![cfg(test)]

use super::*;
use crate::item_writes;
use crate::store_worker::StoreReply;
use crate::testkit::DEFAULT_SIZE;
use crate::ui::cells::cell_width;
use crate::ui::kit::list::GUTTER;
use crate::ui::kit::pane::Pane;
use crate::ui::layout::chrome;
use crate::ui::tabs::backlog::panes;
use crossterm::event::{KeyCode, KeyModifiers};
use htui_core::fixtures::ids;
use htui_core::model::{
    GraphScope, ItemPatch, NewItemKind, NewRepo, NewStepGraph, NewTarget, RepoId, TargetId,
    TargetKind, WorkspaceProject,
};
use htui_core::store::{MemStore, WriteStore as _};
use htui_store::Backend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::from(code)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

/// `spec` through the form's stack under the default keys.
fn rendered(spec: HintSpec) -> String {
    Keys::compiled().hint(views::ITEM_FORM, spec)
}

fn type_text(form: &mut ItemForm, text: &str) {
    for c in text.chars() {
        form.on_key(key(KeyCode::Char(c)), Keys::compiled());
    }
}

/// The Platform workspace's two projects, as `ctx.projects` holds them.
fn projects() -> Vec<ProjectRef> {
    vec![
        ProjectRef {
            project_id: ids::PROJECT_HTUI,
            slug: "htui".to_owned(),
            name: "htui".to_owned(),
            position: 0,
        },
        ProjectRef {
            project_id: ids::PROJECT_AGY,
            slug: "agy".to_owned(),
            name: "agy".to_owned(),
            position: 1,
        },
    ]
}

/// The worker's answer to `ItemForm { project, item }` over `store`.
async fn context(store: &MemStore, project: ProjectId, item: Option<ItemId>) -> ItemFormContext {
    let backend = Backend::memory(store.clone());
    match item_writes::serve(&backend, &StoreRequest::ItemForm { project, item }).await {
        Ok(StoreReply::ItemForm(context)) => *context,
        other => panic!("the form read answered {other:?}"),
    }
}

async fn new_form() -> ItemForm {
    let store = MemStore::demo();
    ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    )
}

async fn edit_form(store: &MemStore, id: ItemId) -> ItemForm {
    ItemForm::open_edit(context(store, ids::PROJECT_HTUI, Some(id)).await)
        .expect("an edit context opens a form")
}

/// A patch through the store itself, around the validator (A4's legacy rows).
fn patch() -> ItemPatch {
    ItemPatch {
        author_id: ids::USER,
        reason: "elsewhere".to_owned(),
        ..ItemPatch::default()
    }
}

fn focus_on(form: &mut ItemForm, field: Field) {
    for _ in 0..ORDER.len() {
        if form.focus == field {
            return;
        }
        form.on_key(key(KeyCode::Tab), Keys::compiled());
    }
    assert_eq!(form.focus, field, "Tab reaches every field");
}

#[tokio::test]
async fn a_new_form_opens_on_the_title_with_the_hinted_kind() {
    let store = MemStore::demo();
    let htui = context(&store, ids::PROJECT_HTUI, None).await;
    let form = ItemForm::open_new(htui.clone(), &projects(), Some(ids::KIND_HTUI_FEAT));
    assert_eq!(form.focus, Field::Title);
    assert_eq!(form.kind, Some(ids::KIND_HTUI_FEAT));
    assert_eq!(form.graph, None, "the kind default");
    assert_eq!(form.priority.text(), Some("0"));
    assert_eq!(form.title.text(), Some(""));
    assert_eq!(form.busy(), None);
    assert_eq!(form.item_id(), None);
    assert_eq!(form.project(), ids::PROJECT_HTUI);

    let unknown = ItemForm::open_new(htui.clone(), &projects(), Some(ids::KIND_AGY_FEAT));
    assert_eq!(
        unknown.kind,
        Some(htui.kinds[0].id),
        "another project's kind falls back to the first"
    );
}

#[tokio::test]
async fn tab_cycles_every_field_and_the_edit_form_has_no_project() {
    let mut form = new_form().await;
    let mut seen = vec![form.focus];
    for _ in 0..ORDER.len() {
        form.on_key(key(KeyCode::Tab), Keys::compiled());
        seen.push(form.focus);
    }
    assert_eq!(
        seen,
        [
            Field::Title,
            Field::Priority,
            Field::Tags,
            Field::Graph,
            Field::Paths,
            Field::Body,
            Field::Project,
            Field::Kind,
            Field::Title,
        ]
    );
    form.on_key(
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        Keys::compiled(),
    );
    assert_eq!(form.focus, Field::Kind, "BackTab goes back");

    let store = MemStore::demo();
    let mut edit = edit_form(&store, ids::HTUI_ANA_1).await;
    let mut seen = vec![edit.focus];
    for _ in 0..ORDER.len() - 1 {
        edit.on_key(key(KeyCode::Tab), Keys::compiled());
        seen.push(edit.focus);
    }
    assert!(!seen.contains(&Field::Project), "{seen:?}");
    assert_eq!(seen.len(), 8);
    assert_eq!(seen.last(), Some(&Field::Title), "wrapped after seven");
}

#[tokio::test]
async fn enter_on_a_text_field_moves_on_and_never_saves() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    assert!(matches!(
        form.on_key(key(KeyCode::Enter), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.focus, Field::Priority);
    assert_eq!(form.busy(), None, "nothing went out");
    form.on_key(key(KeyCode::Down), Keys::compiled());
    assert_eq!(form.focus, Field::Tags, "Down moves on too");
    form.on_key(key(KeyCode::Up), Keys::compiled());
    assert_eq!(form.focus, Field::Priority, "and Up back");
}

#[tokio::test]
async fn ctrl_s_on_a_blank_title_refuses_in_the_notice() {
    let mut form = new_form().await;
    type_text(&mut form, "   ");
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(
        form.notice(),
        Some(SpecError::BlankTitle.to_string().as_str())
    );
    assert_eq!(form.busy(), None);
}

#[tokio::test]
async fn an_unchanged_edit_says_nothing_to_save() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.notice(), Some(NOTHING_TO_SAVE));
    assert_eq!(form.busy(), None);
}

#[tokio::test]
async fn a_changed_title_saves_only_the_title_at_the_opened_version() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    let title = format!("{} v2", form.opened.title);
    type_text(&mut form, " v2");
    let outcome = form.on_key(ctrl('s'), Keys::compiled());
    assert!(
        matches!(
            &outcome,
            ItemFormOutcome::Save(StoreRequest::EditItem {
                id,
                expected_version: 1,
                changes,
                reason: EditReason::Edited,
            }) if *id == ids::HTUI_ANA_1
                && *changes == SpecChanges { title: Some(title.clone()), ..SpecChanges::default() }
        ),
        "{outcome:?}"
    );
    assert_eq!(form.busy(), Some(Busy::Editing));
}

#[tokio::test]
async fn reformatted_tags_are_not_a_change() {
    let store = MemStore::demo();
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                required_tags: Some(vec!["docker".to_owned(), "rust".to_owned()]),
                ..patch()
            },
        )
        .await
        .expect("tag the item");
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    assert_eq!(form.tags.text(), Some("docker, rust"));
    form.tags = TextField::with_text("rust,docker");
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.notice(), Some(NOTHING_TO_SAVE));
}

#[tokio::test]
async fn a_legacy_tag_does_not_block_a_title_edit() {
    let store = MemStore::demo();
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                required_tags: Some(vec!["Rust".to_owned()]),
                touched_paths: Some(vec!["nope:x".to_owned()]),
                ..patch()
            },
        )
        .await
        .expect("a legacy row");
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    type_text(&mut form, " fixed");
    let outcome = form.on_key(ctrl('s'), Keys::compiled());
    assert!(
        matches!(
            &outcome,
            ItemFormOutcome::Save(StoreRequest::EditItem {
                expected_version: 2,
                changes,
                ..
            }) if changes.title.is_some()
                && changes.required_tags.is_none()
                && changes.touched_paths.is_none()
        ),
        "{outcome:?}"
    );
}

/// D4: a touched path naming a repo that is not the project's is refused by name before
/// anything is sent. The demo has no repos and `MOD-145 P19` refuses a repo-less project
/// first, so the test seeds a primary repo `htui`.
#[tokio::test]
async fn a_bad_path_is_refused_by_name_before_anything_is_sent() {
    let store = MemStore::demo();
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("create a repo");
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    type_text(&mut form, "Fresh item");
    focus_on(&mut form, Field::Paths);
    type_text(&mut form, "nope:src");
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    let notice = form.notice().expect("a refusal");
    assert!(
        notice.contains("names `nope`, which is not a repo of this project"),
        "{notice}"
    );
    assert_eq!(form.busy(), None);
}

/// MOD-115 M2 D7: a picker's value keys are the `[choice]` rows: a rebound one picks, the
/// old letter does not, and `Enter`/`Esc` stay the canonical field events.
#[tokio::test]
async fn a_rebound_choice_key_picks_and_the_old_letter_does_not() {
    let store = MemStore::demo();
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    let keys =
        crate::keys::load_str("version = 2\n[choice]\nnext = \"ctrl-n\"\n").expect("the keys load");
    focus_on(&mut form, Field::Project);
    // RV1 H2: the picker's hint names the choice keys in force.
    assert_eq!(
        form.key_hint(&keys),
        "\u{2190}/Ctrl+n choose \u{b7} Tab field \u{b7} Esc cancel"
    );
    assert_eq!(
        form.key_hint(Keys::compiled()),
        "\u{2190}/\u{2192} choose \u{b7} Tab field \u{b7} Esc cancel"
    );
    assert!(matches!(
        form.on_key(key(KeyCode::Char('l')), &keys),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.busy(), None, "`l` picks nothing now");
    assert_eq!(form.picker_label(Field::Project), "htui");
    let outcome = form.on_key(ctrl('n'), &keys);
    assert!(
        matches!(outcome, ItemFormOutcome::Reload(project) if project == ids::PROJECT_AGY),
        "{outcome:?}"
    );
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    focus_on(&mut form, Field::Project);
    assert!(matches!(
        form.on_key(key(KeyCode::Enter), &keys),
        ItemFormOutcome::Stay
    ));
    assert_ne!(form.focus, Field::Project, "Enter moves on");
    focus_on(&mut form, Field::Kind);
    assert!(matches!(
        form.on_key(key(KeyCode::Esc), &keys),
        ItemFormOutcome::Cancel
    ));
}

/// MOD-115 M2 RV1 M: the form resolves its own acts from the chord pressed, not from the
/// `[field]` translation's canonical event: with `field.left = ["ctrl-b"]`, `ctrl-b` arrives
/// as `Left` and picks nothing (it is the text field's), while a pressed `Left` still picks;
/// and `field.line_down = ["ctrl-j"]` never moves the field from a one-line field.
#[tokio::test]
async fn a_translated_field_chord_is_never_a_choice_or_form_act() {
    let store = MemStore::demo();
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    let keys = crate::keys::load_str(
        "version = 2\n[field]\nleft = [\"ctrl-b\"]\nline_down = [\"ctrl-j\"]\n",
    )
    .expect("the keys load");
    let chord = |spec: &str| KeyChord::parse_strict(spec).expect("a valid spec");
    focus_on(&mut form, Field::Project);
    form.on_pressed(key(KeyCode::Left), chord("ctrl-b"), &keys);
    assert_eq!(form.busy(), None, "`ctrl-b` picks nothing");
    assert_eq!(form.picker_label(Field::Project), "htui");
    let outcome = form.on_pressed(key(KeyCode::Left), chord("left"), &keys);
    assert!(
        matches!(outcome, ItemFormOutcome::Reload(_)),
        "a pressed `Left` picks: {outcome:?}"
    );
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    focus_on(&mut form, Field::Title);
    form.on_pressed(key(KeyCode::Down), chord("ctrl-j"), &keys);
    assert_eq!(form.focus, Field::Title, "`ctrl-j` is no field move");
    form.on_pressed(key(KeyCode::Down), chord("down"), &keys);
    assert_ne!(form.focus, Field::Title, "a pressed `Down` moves on");
}

#[tokio::test]
async fn moving_the_project_picker_reloads_and_retarget_keeps_the_text() {
    let store = MemStore::demo();
    let mut form = ItemForm::open_new(
        context(&store, ids::PROJECT_HTUI, None).await,
        &projects(),
        None,
    );
    type_text(&mut form, "Fresh item");
    focus_on(&mut form, Field::Kind);
    form.on_key(key(KeyCode::Right), Keys::compiled());
    focus_on(&mut form, Field::Project);
    assert_eq!(form.picker_label(Field::Project), "htui");

    let outcome = form.on_key(key(KeyCode::Char('l')), Keys::compiled());
    assert!(
        matches!(outcome, ItemFormOutcome::Reload(project) if project == ids::PROJECT_AGY),
        "{outcome:?}"
    );
    assert_eq!(form.busy(), Some(Busy::Reloading(ids::PROJECT_AGY)));
    assert_eq!(form.picker_label(Field::Project), "agy", "drawn while read");
    assert!(matches!(
        form.on_key(key(KeyCode::Char('h')), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.busy(), Some(Busy::Reloading(ids::PROJECT_AGY)));

    let agy = context(&store, ids::PROJECT_AGY, None).await;
    let first = agy.kinds[0].id;
    form.retarget(agy);
    assert_eq!(form.busy(), None);
    assert_eq!(form.project(), ids::PROJECT_AGY);
    assert_eq!(form.kind, Some(first), "the kind resets");
    assert_eq!(form.graph, None);
    assert_eq!(form.title.text(), Some("Fresh item"), "the text is kept");
}

/// MOD-67 M5 D8: `form.save` resolves after the widget, so a rebound function key saves from
/// a text field, a picker and an area alike, and the old `Ctrl+S` is no act (it passes); the
/// hint names the new key. `F1` passes from every field (user-visible item 3).
#[tokio::test]
async fn a_rebound_save_saves_from_every_field_and_ctrl_s_passes() {
    let keys = crate::keys::load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("loads");
    let f2 = key(KeyCode::F(2));
    for field in [Field::Title, Field::Kind, Field::Body] {
        let mut form = new_form().await;
        type_text(&mut form, "Fresh item");
        focus_on(&mut form, field);
        assert!(
            matches!(form.on_key(ctrl('s'), &keys), ItemFormOutcome::Pass),
            "{field:?}"
        );
        assert!(
            matches!(
                form.on_key(key(KeyCode::F(1)), &keys),
                ItemFormOutcome::Pass
            ),
            "{field:?}"
        );
        assert_eq!(form.busy(), None, "{field:?}: nothing went out");
        assert!(
            matches!(form.on_key(f2, &keys), ItemFormOutcome::Save(_)),
            "{field:?}"
        );
        assert_eq!(form.busy(), Some(Busy::Minting), "{field:?}");
    }
    let form = new_form().await;
    let hint = form.key_hint(&keys);
    assert!(
        hint.contains("Tab field \u{b7} F2 save \u{b7} Esc cancel"),
        "{hint}"
    );
}

/// MOD-67 M5 D4: the divergence view's stack while it is open, else the form's.
#[tokio::test]
async fn the_key_stack_follows_the_divergence_view() {
    let form = new_form().await;
    assert_eq!(form.key_stack(), views::ITEM_FORM);
    let store = MemStore::demo();
    let form = resolving(&store, retitled("Theirs")).await;
    assert_eq!(form.key_stack(), views::ITEM_DIVERGENCE);
}

#[tokio::test]
async fn busy_swallows_plain_keys_esc_and_ctrl_s_but_passes_ctrl_c() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let outcome = form.on_key(ctrl('s'), Keys::compiled());
    assert!(
        matches!(
            &outcome,
            ItemFormOutcome::Save(StoreRequest::MintItem { project, spec })
                if *project == ids::PROJECT_HTUI && spec.title == "Fresh item"
        ),
        "{outcome:?}"
    );
    assert_eq!(form.busy(), Some(Busy::Minting));

    for code in [
        KeyCode::Char('x'),
        KeyCode::Esc,
        KeyCode::Tab,
        KeyCode::Enter,
    ] {
        assert!(
            matches!(
                form.on_key(key(code), Keys::compiled()),
                ItemFormOutcome::Stay
            ),
            "{code:?}"
        );
    }
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert!(matches!(
        form.on_key(ctrl('c'), Keys::compiled()),
        ItemFormOutcome::Pass
    ));
    assert_eq!(form.title.text(), Some("Fresh item"));
    assert_eq!(form.focus, Field::Title);

    form.settle(Some("why".to_owned()));
    assert_eq!(form.busy(), None);
    assert_eq!(form.notice(), Some("why"));
    assert!(matches!(
        form.on_key(key(KeyCode::Esc), Keys::compiled()),
        ItemFormOutcome::Cancel
    ));
}

#[tokio::test]
async fn a_paste_lands_in_the_focused_text_field_and_not_on_a_picker() {
    let mut form = new_form().await;
    form.on_paste("Pasted\n");
    assert_eq!(form.title.text(), Some("Pasted"));
    focus_on(&mut form, Field::Kind);
    let kind = form.kind;
    form.on_paste("ANA");
    assert_eq!(form.kind, kind);
    assert_eq!(form.title.text(), Some("Pasted"));
    focus_on(&mut form, Field::Body);
    form.on_paste("one\r\ntwo");
    assert_eq!(form.body.text(), "one\ntwo");
}

/// MOD-138 D12: a workspace or library graph is offered after the project's, and its label
/// says where it lives; a project graph's label is its bare name.
#[tokio::test]
async fn a_shared_graph_is_offered_with_its_scope_in_the_label() {
    let store = MemStore::demo();
    let mut ids_by_name = Vec::new();
    for (scope, name) in [
        (GraphScope::Workspace(ids::WORKSPACE_PLATFORM), "wsflow"),
        (GraphScope::Library, "libflow"),
    ] {
        let graph = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope,
                name: name.to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("a shared graph");
        ids_by_name.push((graph.id, name));
    }
    let htui = context(&store, ids::PROJECT_HTUI, None).await;
    let mut form = ItemForm::open_new(htui.clone(), &projects(), None);
    let options = form.graph_options();
    assert_eq!(
        &options[options.len() - 2..],
        &[Some(ids_by_name[0].0), Some(ids_by_name[1].0)],
        "after the project's graphs"
    );
    form.graph = Some(htui.graphs[0].id);
    assert_eq!(form.picker_label(Field::Graph), htui.graphs[0].name);
    form.graph = Some(ids_by_name[0].0);
    assert_eq!(
        form.picker_label(Field::Graph),
        "wsflow \u{b7} workspace Platform"
    );
    form.graph = Some(ids_by_name[1].0);
    assert_eq!(form.picker_label(Field::Graph), "libflow \u{b7} library");
}

/// MOD-141 M3 (the picker fix): htui sits in both demo workspaces and each has a graph named
/// `flow`; cycling the picker reads two labels, each naming its workspace.
#[tokio::test]
async fn two_workspaces_flow_graphs_cycle_to_two_labels() {
    let store = MemStore::demo();
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_HTUI,
            position: 9,
        })
        .await
        .expect("htui joins graphics");
    let mut flows = Vec::new();
    for workspace in [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS] {
        let graph = store
            .create_step_graph(NewStepGraph {
                id: StepGraphId::new(),
                scope: GraphScope::Workspace(workspace),
                name: "flow".to_owned(),
                description: String::new(),
                is_override: false,
            })
            .await
            .expect("a workspace graph");
        flows.push(graph.id);
    }
    let htui = context(&store, ids::PROJECT_HTUI, None).await;
    let mut form = ItemForm::open_new(htui, &projects(), None);
    focus_on(&mut form, Field::Graph);

    let mut seen = Vec::new();
    for _ in 0..form.graph_options().len() {
        if form.graph.is_some_and(|id| flows.contains(&id)) {
            seen.push(form.picker_label(Field::Graph));
        }
        form.on_key(key(KeyCode::Right), Keys::compiled());
    }
    seen.sort();
    assert_eq!(
        seen,
        [
            "flow \u{b7} workspace Graphics",
            "flow \u{b7} workspace Platform"
        ]
    );
}

#[tokio::test]
async fn the_graph_picker_offers_kind_default_project_graphs_and_keeps_an_override() {
    let store = MemStore::demo();
    let htui = context(&store, ids::PROJECT_HTUI, None).await;
    let mut form = ItemForm::open_new(htui.clone(), &projects(), None);
    let mut expected = vec![None];
    expected.extend(htui.graphs.iter().map(|graph| Some(graph.id)));
    assert_eq!(form.graph_options(), expected);
    assert_eq!(form.picker_label(Field::Graph), "kind default");
    focus_on(&mut form, Field::Graph);
    form.on_key(key(KeyCode::Right), Keys::compiled());
    assert_eq!(form.graph, Some(htui.graphs[0].id));
    assert_eq!(form.picker_label(Field::Graph), htui.graphs[0].name);
    form.on_key(key(KeyCode::Left), Keys::compiled());
    form.on_key(key(KeyCode::Left), Keys::compiled());
    assert_eq!(form.graph, expected.last().copied().flatten(), "wraps");

    let clone = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "ANA-1 override".to_owned(),
            description: String::new(),
            is_override: true,
        })
        .await
        .expect("an override graph");
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                ..patch()
            },
        )
        .await
        .expect("the item takes it");
    let edit = edit_form(&store, ids::HTUI_ANA_1).await;
    assert_eq!(edit.graph_options().last(), Some(&Some(clone.id)));
    assert_eq!(edit.graph_options().len(), expected.len() + 1);
    assert_eq!(edit.picker_label(Field::Graph), "override (this item's)");
}

/// MOD-138 D12: an item keeps its workspace graph after the project leaves that workspace,
/// and the picker still offers that graph at the end of the list, labelled with its scope
/// rather than as an override, which it is not.
#[tokio::test]
async fn a_left_workspace_graph_is_labelled_with_its_scope_not_as_an_override() {
    let store = MemStore::demo();
    let shared = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
            name: "wsflow".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("a workspace graph");
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                step_graph_id: Some(Some(shared.id)),
                ..patch()
            },
        )
        .await
        .expect("the item takes it");
    store
        .remove_workspace_project(ids::WORKSPACE_PLATFORM, ids::PROJECT_HTUI)
        .await
        .expect("the project leaves the workspace");

    let edit = edit_form(&store, ids::HTUI_ANA_1).await;
    assert!(
        !edit
            .context
            .graphs
            .iter()
            .any(|graph| graph.id == shared.id),
        "the project may no longer pick it"
    );
    assert_eq!(edit.graph_options().last(), Some(&Some(shared.id)));
    assert_eq!(
        edit.picker_label(Field::Graph),
        "wsflow \u{b7} workspace Platform"
    );
}

#[test]
fn the_hints_fit_the_detail_pane() {
    let (width, height) = DEFAULT_SIZE;
    let room = panes(chrome(Rect::new(0, 0, width, height)).body)[1].width - 2;
    for spec in [HINT_TEXT, HINT_PICK, HINT_AREA, HINT_DRAFT] {
        let hint = rendered(spec);
        let hint = hint.as_str();
        assert!(
            cell_width(hint) <= usize::from(room),
            "{hint:?} is {} columns against {room}",
            cell_width(hint)
        );
    }
}

#[tokio::test]
async fn debug_prints_no_body() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Body);
    form.on_paste("SECRET-BODY");
    focus_on(&mut form, Field::Paths);
    form.on_paste("secret/dir/**");
    assert_eq!(form.body.text(), "SECRET-BODY");
    let printed = format!("{form:?}");
    assert!(!printed.contains("SECRET-BODY"), "{printed}");
    assert!(!printed.contains("secret/dir"), "{printed}");
    assert!(printed.contains("body_len"), "{printed}");
}

/// A path refusal's notice names the entry, so `Debug` prints the notice's length only (E10).
#[tokio::test]
async fn debug_prints_no_path_from_a_refusal_notice() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    focus_on(&mut form, Field::Paths);
    type_text(&mut form, "nope:secret/dir");
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert!(
        form.notice()
            .is_some_and(|notice| notice.contains("secret/dir"))
    );
    let printed = format!("{form:?}");
    assert!(!printed.contains("secret/dir"), "{printed}");
    assert!(printed.contains("notice_len"), "{printed}");
}

/// The accent the tests draw the form's gutter in: not a theme role, so a cell in it is the
/// gutter's and nothing else's.
const ACCENT: Style = Style::new().fg(Color::Magenta);

/// The form drawn as the Backlog draws it (MOD-115 M4 D-9): its rows inside a kit pane titled
/// [`title`] over `area`; the rect it claims.
fn framed(frame: &mut Frame<'_>, area: Rect, form: &ItemForm) -> Rect {
    framed_in(frame, area, form, &Theme::default())
}

/// [`framed`] in `theme`.
fn framed_in(frame: &mut Frame<'_>, area: Rect, form: &ItemForm, theme: &Theme) -> Rect {
    let inner = Pane::new(&title(form)).render(frame, area, theme);
    render(frame, inner, form, ACCENT, theme)
}

/// The form drawn into the detail pane at the default size in `theme`: the buffer, the pane's
/// inner rect and the rect the form claims.
fn painted(form: &ItemForm, theme: &Theme) -> (Buffer, Rect, Rect) {
    let [_, right] = panes(chrome(Rect::new(0, 0, DEFAULT_SIZE.0, DEFAULT_SIZE.1)).body);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        right.width,
        right.height,
    ))
    .expect("a test terminal");
    let mut claim = None;
    terminal
        .draw(|frame| claim = Some(framed_in(frame, frame.area(), form, theme)))
        .expect("the frame draws");
    let area = Rect::new(0, 0, right.width, right.height);
    (
        terminal.backend().buffer().clone(),
        Pane::inner(area),
        claim.expect("the frame drew"),
    )
}

/// The text of row `y` of `buffer` inside `inner`.
fn inner_row(buffer: &Buffer, inner: Rect, y: u16) -> String {
    (inner.x..inner.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// The first row inside `inner` whose text after the gutter starts with `label`.
fn row_of(buffer: &Buffer, inner: Rect, label: &str) -> u16 {
    (inner.y..inner.bottom())
        .find(|y| {
            inner_row(buffer, inner, *y)
                .chars()
                .skip(1)
                .collect::<String>()
                .starts_with(label)
        })
        .unwrap_or_else(|| panic!("a {label:?} row"))
}

/// Whether `cell` is drawn in the selection band (`theme.selected`).
fn banded(cell: &ratatui::buffer::Cell, theme: &Theme) -> bool {
    theme.selected.bg.is_none_or(|bg| cell.bg == bg)
        && cell.modifier.contains(theme.selected.add_modifier)
}

/// MOD-115 M4 L-forms: the rows are `kit::form` rows. The gutter marks the focused one, the
/// pickers read `‹ word ›`, paths and body are labels over their text, and no `> ` marker is
/// left.
#[tokio::test]
async fn the_rows_are_kit_form_rows_with_the_gutter_on_the_focus() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let rows = drawn(&form);
    let text = rows.join("\n");
    for wanted in [
        "\u{2502}\u{258c}title      Fresh item",
        "\u{2502} project    \u{2039} htui \u{203a}",
        "\u{2502} kind       \u{2039} ANA analysis \u{203a}",
        "\u{2502} priority   0",
        "\u{2502} graph      \u{2039} kind default \u{203a}",
        "\u{2502} paths (one per line)",
        "\u{2502} body ",
    ] {
        assert!(text.contains(wanted), "{wanted:?} in\n{text}");
    }
    assert!(
        !rows.iter().any(|row| row.contains("\u{2502}> ")),
        "no `> ` marker:\n{text}"
    );
    let order = [
        "project", "kind", "title", "priority", "tags", "graph", "paths", "body",
    ];
    let at: Vec<usize> = order
        .iter()
        .map(|label| {
            rows.iter()
                .position(|row| row.chars().skip(2).collect::<String>().starts_with(label))
                .unwrap_or_else(|| panic!("a {label:?} row in\n{text}"))
        })
        .collect();
    assert!(at.is_sorted(), "{order:?} at {at:?} in\n{text}");
    assert_eq!(at[6] + 1 + usize::from(PATHS_HEIGHT), at[7], "{text}");
}

/// MOD-115 M4 L-forms (MOD-85): the focused text row's gutter is the accent and only its
/// label is banded, so the field's reversed cursor still shows in monochrome; a focused
/// picker is banded whole. Both themes.
#[tokio::test]
async fn the_focus_is_the_accent_gutter_and_the_band_in_both_themes() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh");
    for theme in [Theme::default(), Theme::monochrome()] {
        let (buffer, inner, _) = painted(&form, &theme);
        let y = row_of(&buffer, inner, "title");
        assert_eq!(buffer[(inner.x, y)].symbol(), GUTTER);
        assert_eq!(buffer[(inner.x, y)].fg, Color::Magenta, "the accent");
        assert!(banded(&buffer[(inner.x + 1, y)], &theme), "the label");
        let value = inner.x + 1 + 9 + 2;
        assert_eq!(buffer[(value, y)].symbol(), "F");
        assert!(
            !banded(&buffer[(value, y)], &theme),
            "the value is typed into"
        );
        let kind = row_of(&buffer, inner, "kind");
        assert_eq!(
            buffer[(inner.x, kind)].symbol(),
            " ",
            "no gutter off the focus"
        );
        assert!(!banded(&buffer[(inner.x + 1, kind)], &theme));
    }

    focus_on(&mut form, Field::Kind);
    for theme in [Theme::default(), Theme::monochrome()] {
        let (buffer, inner, _) = painted(&form, &theme);
        let y = row_of(&buffer, inner, "kind");
        assert_eq!(buffer[(inner.x, y)].symbol(), GUTTER);
        let word = inner_row(&buffer, inner, y)
            .chars()
            .position(|c| c == 'A')
            .expect("the kind's word");
        let word = inner.x + u16::try_from(word).expect("on screen");
        assert!(
            banded(&buffer[(word, y)], &theme),
            "a picker is banded whole"
        );
    }
}

/// MOD-115 M4 L-forms (repair 1): a pane too short for every row scrolls the focused
/// field into view, and the rect it claims for an editor is the scrolled text's.
#[tokio::test]
async fn a_short_pane_scrolls_and_the_claim_follows() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Paths);
    form.on_paste("src/**");
    let (width, height) = (60, 8);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("a test terminal");
    let mut claim = None;
    terminal
        .draw(|frame| claim = Some(framed(frame, frame.area(), &form)))
        .expect("the frame draws");
    let claim = claim.expect("the form claims a rect");
    let buffer = terminal.backend().buffer().clone();
    let inner = Pane::inner(Rect::new(0, 0, width, height));
    let label = row_of(&buffer, inner, "paths (one per line)");
    assert_eq!(buffer[(inner.x, label)].symbol(), GUTTER, "paths in view");
    assert_eq!(claim.y, label + 1, "the claim is the scrolled text");
    assert!(
        inner_row(&buffer, inner, claim.y)
            .chars()
            .skip(1)
            .collect::<String>()
            .starts_with("src/**")
    );
}

/// MOD-115 M4 L-forms: paths and body are their labels over their text across the form's
/// width after the gutter, the gutter on the label of the focused one.
#[tokio::test]
async fn paths_and_body_are_labels_over_their_text() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Paths);
    form.on_paste("src/**");
    focus_on(&mut form, Field::Body);
    form.on_paste("First line.");
    let (buffer, inner, claim) = painted(&form, &Theme::default());
    let label = row_of(&buffer, inner, "body");
    assert_eq!(
        buffer[(inner.x, label)].symbol(),
        GUTTER,
        "the body is focused"
    );
    assert_eq!(claim.y, label + 1, "the text is under its label");
    assert_eq!((claim.x, claim.right()), (inner.x + 1, inner.right()));
    assert!(
        inner_row(&buffer, inner, claim.y)
            .chars()
            .skip(1)
            .collect::<String>()
            .starts_with("First line.")
    );
    let paths = row_of(&buffer, inner, "paths (one per line)");
    assert_eq!(buffer[(inner.x, paths)].symbol(), " ");
    assert!(
        inner_row(&buffer, inner, paths + 1)
            .chars()
            .skip(1)
            .collect::<String>()
            .starts_with("src/**")
    );
}

/// MOD-115 M4 L-forms: the notice is the form's last rows, after the gutter, in the error
/// role.
#[tokio::test]
async fn the_notice_is_the_last_rows_in_the_error_role() {
    let mut form = new_form().await;
    form.settle(Some(NO_KINDS.to_owned()));
    let theme = Theme::default();
    let (buffer, inner, _) = painted(&form, &theme);
    let rows: Vec<String> = (inner.y..inner.bottom())
        .map(|y| inner_row(&buffer, inner, y))
        .collect();
    let flowed = rows[rows.len() - usize::from(NOTICE_HEIGHT)..]
        .iter()
        .map(|row| row.trim())
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(flowed, NO_KINDS, "{}", rows.join("\n"));
    let y = inner.bottom() - NOTICE_HEIGHT;
    assert_eq!(buffer[(inner.x, y)].symbol(), " ", "after the gutter");
    assert_eq!(
        buffer[(inner.x + 1, y)].fg,
        theme.error.fg.expect("a colour")
    );
}

/// MOD-115 M4 L-forms (MD-A): every hint the form shows names its keys through `Keys`, so a
/// rebound key is the one named; only `Esc` (never configurable, M2 MD7) is written out.
#[tokio::test]
async fn the_hints_name_the_keys_in_force() {
    let keys = crate::keys::load_str(
        "version = 1\n[form]\nnext_field = \"f3\"\nsave = \"f2\"\nexternal_editor = \"f4\"\n\
             [choice]\nprev = \"f5\"\nnext = \"f6\"\n",
    )
    .expect("loads");
    let mut form = new_form().await;
    assert_eq!(
        form.key_hint(&keys),
        "F3 field \u{b7} F2 save \u{b7} Esc cancel"
    );
    focus_on(&mut form, Field::Kind);
    assert!(
        form.key_hint(&keys)
            .starts_with("F5/F6 choose \u{b7} F3 field"),
        "{}",
        form.key_hint(&keys)
    );
    focus_on(&mut form, Field::Body);
    assert_eq!(
        form.key_hint(&keys),
        "F4 $EDITOR \u{b7} F2 save \u{b7} Esc cancel"
    );
    for spec in [HINT_TEXT, HINT_PICK, HINT_AREA, HINT_DRAFT] {
        for hint in spec {
            if let Hint::Text(text) = hint {
                assert!(text.starts_with("Esc "), "{text:?} names a key");
            }
        }
    }
}

/// The form drawn into the detail pane at the default size, one string per row.
fn drawn(form: &ItemForm) -> Vec<String> {
    drawn_at(form, DEFAULT_SIZE)
}

/// The form drawn into the detail pane of a `(width, height)` terminal, one string per row.
fn drawn_at(form: &ItemForm, (width, height): (u16, u16)) -> Vec<String> {
    let [_, right] = panes(chrome(Rect::new(0, 0, width, height)).body);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        right.width,
        right.height,
    ))
    .expect("a test terminal");
    terminal
        .draw(|frame| {
            framed(frame, frame.area(), form);
        })
        .expect("the frame draws");
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

/// MOD-57 P2 (PD-3): `render` returns the rect its body is drawn in, which the Backlog claims
/// for an in-pane editor: inside the frame, under the body label and above the notice and
/// the hint.
#[tokio::test]
async fn render_returns_the_body_rect() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Body);
    form.on_paste("First line.\nSecond.");
    let [_, right] = panes(chrome(Rect::new(0, 0, DEFAULT_SIZE.0, DEFAULT_SIZE.1)).body);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        right.width,
        right.height,
    ))
    .expect("a test terminal");
    let mut body = None;
    terminal
        .draw(|frame| {
            body = Some(framed(frame, frame.area(), &form));
        })
        .expect("the frame draws");
    let body = body.expect("the frame drew");
    let buffer = terminal.backend().buffer();
    let row = |y: u16| {
        (body.x..body.right())
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    };
    // MOD-115 M4 L-forms: after the form's one-cell gutter, across the rest of the pane.
    assert_eq!((body.x, body.width), (2, right.width - 3), "{body:?}");
    assert!(row(body.y).starts_with("First line."), "{:?}", row(body.y));
    assert!(row(body.y - 1).starts_with("body"), "{:?}", row(body.y - 1));
    assert_eq!(buffer[(body.x - 1, body.y - 1)].symbol(), GUTTER, "focused");
    // The notice's two rows and the frame's bottom border are below it (the keys are the
    // shell's hint row since MOD-67 M6 T2).
    assert_eq!(body.bottom() + NOTICE_HEIGHT + 1, right.height, "{body:?}");
}

/// MOD-57 R0 F1: with Paths focused or handed to `$EDITOR`, `render` returns the paths rect,
/// never the body the editor is not editing. It is `PATHS_HEIGHT` rows, under `MIN_PANE`, so
/// the pane goes over the whole tab body (D1).
#[tokio::test]
async fn render_returns_the_paths_rect_when_paths_is_handed_off() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Paths);
    form.on_paste("src/**");
    let [_, right] = panes(chrome(Rect::new(0, 0, DEFAULT_SIZE.0, DEFAULT_SIZE.1)).body);
    let drawn = |form: &ItemForm| {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
            right.width,
            right.height,
        ))
        .expect("a test terminal");
        let mut rect = None;
        terminal
            .draw(|frame| {
                rect = Some(framed(frame, frame.area(), form));
            })
            .expect("the frame draws");
        let rect = rect.expect("the frame drew");
        let buffer = terminal.backend().buffer();
        let row = |y: u16| {
            (rect.x..rect.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        (rect, row(rect.y - 1), row(rect.y))
    };
    let (focused, _, _) = drawn(&form);

    let _ = handed(&mut form);
    assert_eq!(form.external, Some(Field::Paths));
    let (paths, label, first) = drawn(&form);
    assert_eq!(paths, focused, "focused or handed off, the same rect");
    assert_eq!((paths.x, paths.width), (2, right.width - 3), "{paths:?}");
    assert_eq!(paths.height, PATHS_HEIGHT, "{paths:?}");
    assert!(paths.height < crate::app::MIN_PANE.height);
    assert!(label.starts_with("paths"), "{label:?}");
    assert!(first.starts_with("src/**"), "{first:?}");
}

/// Every state shows as characters, because the snapshots are text (blueprint §4 render).
#[tokio::test]
async fn the_new_form_draws_its_rows_and_names_its_keys() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let text = drawn(&form).join("\n");
    for wanted in [
        " New item \u{b7} htui ",
        "\u{258c}title      Fresh item",
        " project    \u{2039} htui \u{203a}",
        "\u{2039} ANA ",
        "\u{2039} kind default \u{203a}",
        "paths (one per line)",
    ] {
        assert!(text.contains(wanted), "{wanted:?} in\n{text}");
    }
    // MOD-67 M6 T2: the keys are the shell's hint row, not the form's.
    assert!(!text.contains(&rendered(HINT_TEXT)), "{text}");
    assert_eq!(form.key_hint(Keys::compiled()), rendered(HINT_TEXT));
}

/// D11: a Postgres `Unreachable` message runs past two rows, and the hedge after it still
/// shows whole, because the warning is what stops a second Ctrl+S from minting a duplicate.
#[tokio::test]
async fn the_hedge_after_a_long_failure_shows_whole() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let why = "store unreachable: error communicating with database: Connection reset by \
                   peer (os error 104)";
    let hedge = mint_may_have_landed(why, Some("Ctrl+s"));
    form.settle(Some(hedge.clone()));
    let rows = drawn(&form);
    let flowed = rows
        .iter()
        .map(|row| row.trim_matches(|c| c == ' ' || c == '\u{2502}'))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(flowed.contains(&hedge), "{hedge:?} in\n{}", rows.join("\n"));
}

/// MOD-67 M6 D4: the mint hedge names the save key in force, and says to look first unbound.
#[test]
fn the_mint_hedge_names_the_save_key_or_none() {
    assert!(mint_may_have_landed("boom", Some("F2")).ends_with("look for it before F2"));
    assert_eq!(
        mint_may_have_landed("boom", None),
        "boom \u{2014} it may have been written; the list is being re-read, look for it first"
    );
}

/// The notice's rows drawn at `size` in the detail pane of the Backlog's default layout
/// (`ide_activity`, MOD-122 M3 D11), joined back into one sentence, and the rows as text.
fn flowed_at(form: &ItemForm, (width, height): (u16, u16)) -> (String, String) {
    use crate::ui::shell::{PaneId, layout::areas};
    use crate::ui::tabs::backlog::BACKLOG_LAYOUT;

    let right = areas(
        chrome(Rect::new(0, 0, width, height)).body,
        &BACKLOG_LAYOUT,
        PaneId::List,
    )
    .detail;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        right.width,
        right.height,
    ))
    .expect("a test terminal");
    terminal
        .draw(|frame| {
            framed(frame, frame.area(), form);
        })
        .expect("the frame draws");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect();
    let flowed = rows
        .iter()
        .map(|row| row.trim_matches(|c| c == ' ' || c == '\u{2502}'))
        .collect::<Vec<_>>()
        .join(" ");
    (flowed, rows.join("\n"))
}

/// D11 on a standard 80x24 terminal: the notice takes the body's rows rather than lose the
/// hedge, because the hedge is the end of the sentence and the rows past the room are cut.
#[tokio::test]
async fn the_hedge_shows_whole_on_an_80_by_24_terminal() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let why = "store unreachable: error communicating with database: Connection reset by \
                   peer (os error 104)";
    let hedge = mint_may_have_landed(why, Some("Ctrl+s"));
    form.settle(Some(hedge.clone()));
    let (flowed, rows) = flowed_at(&form, (80, 24));
    assert!(flowed.contains(&hedge), "{hedge:?} in\n{rows}");
}

/// A failure too long for the pane loses its start, never the hedge at its end (D11).
#[tokio::test]
async fn a_failure_too_long_for_the_pane_keeps_the_hedge() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    let why = format!(
        "store unreachable: {}",
        "connection reset by peer ".repeat(12)
    );
    form.settle(Some(mint_may_have_landed(why.trim_end(), Some("Ctrl+s"))));
    let tail = mint_may_have_landed("", Some("Ctrl+s"));
    let (flowed, rows) = flowed_at(&form, (80, 24));
    assert!(flowed.contains(tail.trim_start()), "{tail:?} in\n{rows}");
    assert!(
        rows.contains("Fresh item"),
        "the focused field stays:\n{rows}"
    );
}

/// Review H1: the hedge takes the form's fixed rows when the body's are too few, and the
/// focused field scrolls into what is left; a focused body keeps a row.
#[tokio::test]
async fn the_hedge_takes_fixed_rows_and_a_focused_body_keeps_one() {
    let why = "store unreachable: error communicating with database: Connection reset by \
                   peer (os error 104)";
    let hedge = mint_may_have_landed(why, Some("Ctrl+s"));
    let mut form = new_form().await;
    form.focus = Field::Body;
    type_text(&mut form, "Body words");
    form.settle(Some(hedge.clone()));
    let (flowed, rows) = flowed_at(&form, (80, 24));
    assert!(flowed.contains(&hedge), "{hedge:?} in\n{rows}");
    assert!(
        rows.contains("Body words"),
        "the focused body keeps a row:\n{rows}"
    );

    let mut form = new_form().await;
    form.focus = Field::Paths;
    type_text(&mut form, "src/**");
    form.settle(Some(hedge.clone()));
    let (flowed, rows) = flowed_at(&form, (80, 24));
    assert!(flowed.contains(&hedge), "{hedge:?} in\n{rows}");
    assert!(rows.contains("src/**"), "the focused paths stay:\n{rows}");
}

/// Review H1: a notice that fits the body's rows leaves the fixed rows alone.
#[tokio::test]
async fn a_notice_that_fits_leaves_the_fixed_rows() {
    let mut form = new_form().await;
    form.settle(Some(NO_KINDS.to_owned()));
    let (_, rows) = flowed_at(&form, (80, 24));
    let first = rows.lines().nth(1).unwrap_or_default();
    assert!(first.contains("project"), "the first row stays:\n{rows}");
}

/// A word wider than the pane (a long path in a refusal) breaks inside, never off the edge.
#[tokio::test]
async fn a_notice_word_wider_than_the_pane_breaks_inside() {
    let mut form = new_form().await;
    let long = format!("touched path `{}` is bad", "a/".repeat(40));
    form.settle(Some(long.clone()));
    let rows = drawn(&form);
    let flowed = rows
        .iter()
        .map(|row| row.trim_matches(|c| c == ' ' || c == '\u{2502}'))
        .collect::<String>();
    assert!(flowed.contains(&"a/".repeat(40)), "{}", rows.join("\n"));
}

/// MOD-60 D1: a picker value is clipped in cells, so a CJK graph name stays inside the row.
#[tokio::test]
async fn a_wide_graph_name_is_clipped_to_the_row() {
    let store = MemStore::demo();
    let mut htui = context(&store, ids::PROJECT_HTUI, None).await;
    htui.graphs[0].name = "\u{6f22}".repeat(30);
    let id = htui.graphs[0].id;
    let mut form = ItemForm::open_new(htui, &projects(), None);
    form.graph = Some(id);
    // A 32-column pane: 30 cells inside its borders.
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 20)).expect("a terminal");
    terminal
        .draw(|frame| {
            framed(frame, frame.area(), &form);
        })
        .expect("the frame draws");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..20)
        .map(|y| (0..32).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    let row = rows
        .iter()
        .find(|row| row.contains(" graph "))
        .unwrap_or_else(|| panic!("a graph row in\n{}", rows.join("\n")));
    assert!(
        row.contains('\u{6f22}') && row.contains('\u{2026}'),
        "{row:?}"
    );
    assert!(row.ends_with('\u{2502}'), "the border is intact: {row:?}");
}

/// MOD-60 D5: a CJK notice wraps by cells, so its last character is on screen, not past the
/// pane's edge.
#[tokio::test]
async fn a_wide_notice_wraps_by_cells_and_keeps_its_end() {
    let mut form = new_form().await;
    form.settle(Some(format!("{}\u{7d42}", "\u{6f22}".repeat(60))));
    let rows = drawn(&form);
    assert!(
        rows.iter().any(|row| row.contains('\u{7d42}')),
        "{}",
        rows.join("\n")
    );
}

/// MOD-60 B9: the notice wraps by clusters, so a run of combining-mark clusters exactly as
/// wide as the pane fills one row. A per-char cut after the wrap (the deleted `notice_lines`)
/// would halve it, and at an odd width strand an accent at the start of the next row.
#[tokio::test]
async fn a_combining_notice_fills_its_row_by_clusters() {
    let mut form = new_form().await;
    let [_, right] = panes(chrome(Rect::new(0, 0, DEFAULT_SIZE.0, DEFAULT_SIZE.1)).body);
    // The pane's inner width less the form's one-cell gutter (MOD-115 M4 L-forms).
    let inner = usize::from(right.width - 3);
    let accented = "e\u{301}".repeat(inner);
    form.settle(Some(accented.clone()));
    let rows = drawn(&form);
    assert!(
        rows.iter().any(|row| row.contains(&accented)),
        "{inner} accented cells in one row of\n{}",
        rows.join("\n")
    );
}

// ---- MOD-13 milestone 3: the divergence view -------------------------------------------

/// Ctrl+S on `form`, its `Save` served over `store`: the divergence it answered.
async fn diverged(store: &MemStore, form: &mut ItemForm) -> ItemDivergence {
    let outcome = form.on_key(ctrl('s'), Keys::compiled());
    let ItemFormOutcome::Save(request) = outcome else {
        panic!("a save: {outcome:?} ({:?})", form.notice())
    };
    let backend = Backend::memory(store.clone());
    match item_writes::serve(&backend, &request).await {
        Ok(StoreReply::ItemDiverged(divergence)) => *divergence,
        other => panic!("the stale save answered {other:?}"),
    }
}

/// The edit form on ANA-1, then `theirs` written through the store at v1.
async fn behind(store: &MemStore, theirs: ItemPatch) -> ItemForm {
    let form = edit_form(store, ids::HTUI_ANA_1).await;
    store
        .update_item(ids::HTUI_ANA_1, 1, theirs)
        .await
        .expect("their edit");
    form
}

/// `behind`, ` mine` typed into the title, the stale save answered: the view is open.
async fn resolving(store: &MemStore, theirs: ItemPatch) -> ItemForm {
    let mut form = behind(store, theirs).await;
    type_text(&mut form, " mine");
    let divergence = diverged(store, &mut form).await;
    form.open_divergence(&divergence);
    assert!(form.resolving().is_some(), "the view opened");
    assert_eq!(form.busy(), None);
    form
}

fn retitled(title: &str) -> ItemPatch {
    ItemPatch {
        title: Some(title.to_owned()),
        ..patch()
    }
}

/// The `EditItem` a Ctrl+S sent, or a panic naming what it answered.
fn edit_sent(form: &mut ItemForm) -> (i32, SpecChanges, EditReason) {
    match form.on_key(ctrl('s'), Keys::compiled()) {
        ItemFormOutcome::Save(StoreRequest::EditItem {
            expected_version,
            changes,
            reason,
            ..
        }) => (expected_version, changes, reason),
        other => panic!("an edit: {other:?} ({:?})", form.notice()),
    }
}

#[tokio::test]
async fn open_resolution_opens_on_the_head_with_the_resolved_text() {
    let store = MemStore::demo();
    let mut form = behind(&store, retitled("Theirs")).await;
    type_text(&mut form, " mine");
    let divergence = diverged(&store, &mut form).await;
    let head = divergence.head.clone();
    let resolved = ItemSpec {
        title: "Resolved".to_owned(),
        ..ItemSpec::of(&head)
    };
    let rebased =
        ItemForm::open_resolution(divergence.context.clone(), &resolved, Keys::compiled())
            .expect("a context with an item");
    assert_eq!(rebased.token(), Some(head.version));
    assert_eq!(rebased.reason(), EditReason::DivergenceResolution);
    assert_eq!(
        rebased.notice(),
        Some(rebased_on(head.version, Some("Ctrl+s")).as_str())
    );
    assert_eq!(rebased.opened.title, head.title, "unchanged means the head");
    assert_eq!(rebased.title.text(), Some("Resolved"));
    assert_eq!(rebased.focus(), Field::Title);
    assert!(rebased.resolving().is_none());

    let mut same = ItemForm::open_resolution(
        divergence.context.clone(),
        &ItemSpec::of(&head),
        Keys::compiled(),
    )
    .expect("a context with an item");
    assert!(matches!(
        same.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(same.notice(), Some(NOTHING_TO_SAVE));

    let mut new = divergence.context;
    new.item = None;
    assert!(ItemForm::open_resolution(new, &resolved, Keys::compiled()).is_none());
}

/// D2, D5: my title wins its conflict, their priority is kept, and the save is a resolution
/// at the head's version.
#[tokio::test]
async fn m_takes_mine_for_conflicts_and_theirs_elsewhere() {
    let store = MemStore::demo();
    let mut form = resolving(
        &store,
        ItemPatch {
            title: Some("Theirs".to_owned()),
            priority: Some(7),
            ..patch()
        },
    )
    .await;
    assert_ne!(
        form.opened.priority, "7",
        "the ancestor's priority is not theirs"
    );
    let mine = format!("{} mine", form.opened.title);
    assert!(matches!(
        form.on_key(key(KeyCode::Char('m')), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert!(form.resolving().is_none());
    assert_eq!(form.priority.text(), Some("7"), "their priority is kept");
    let (version, changes, reason) = edit_sent(&mut form);
    assert_eq!(version, 2);
    assert_eq!(reason, EditReason::DivergenceResolution);
    assert_eq!(
        changes,
        SpecChanges {
            title: Some(mine),
            ..SpecChanges::default()
        }
    );
}

/// Blueprint §6 (MOD-13 review L4): a legacy head value never blocks the resolution save.
/// Their edit wrote a tag and a path the parsers refuse (through the store, past the
/// validator); `m` keeps them as the head stores them, and Ctrl+S sends my title only.
#[tokio::test]
async fn a_legacy_head_value_does_not_block_the_resolution_save() {
    let store = MemStore::demo();
    let mut form = resolving(
        &store,
        ItemPatch {
            required_tags: Some(vec!["Rust".to_owned()]),
            touched_paths: Some(vec!["nope:x".to_owned()]),
            ..patch()
        },
    )
    .await;
    let mine = format!("{} mine", form.opened.title);
    assert!(matches!(
        form.on_key(key(KeyCode::Char('m')), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert!(form.resolving().is_none());
    assert_eq!(form.tags.text(), Some("Rust"), "the head's legacy tag");
    let (version, changes, reason) = edit_sent(&mut form);
    assert_eq!(version, 2);
    assert_eq!(reason, EditReason::DivergenceResolution);
    assert_eq!(
        changes,
        SpecChanges {
            title: Some(mine),
            ..SpecChanges::default()
        }
    );
}

#[tokio::test]
async fn t_takes_theirs_for_conflicts_and_keeps_my_other_changes() {
    let store = MemStore::demo();
    let mut form = behind(&store, retitled("Theirs")).await;
    type_text(&mut form, " mine");
    form.priority = TextField::with_text("9");
    let divergence = diverged(&store, &mut form).await;
    form.open_divergence(&divergence);
    form.on_key(key(KeyCode::Char('t')), Keys::compiled());
    assert_eq!(form.title.text(), Some("Theirs"));
    let (version, changes, reason) = edit_sent(&mut form);
    assert_eq!((version, reason), (2, EditReason::DivergenceResolution));
    assert_eq!(
        changes,
        SpecChanges {
            priority: Some(9),
            ..SpecChanges::default()
        }
    );
}

/// D8: `t` when every change of mine conflicted resolves to the head itself.
#[tokio::test]
async fn t_with_every_change_conflicting_has_nothing_to_save() {
    let store = MemStore::demo();
    let mut form = resolving(&store, retitled("Theirs")).await;
    form.on_key(key(KeyCode::Char('t')), Keys::compiled());
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.notice(), Some(NOTHING_TO_SAVE));
    assert_eq!(form.busy(), None);
}

/// E5: the head already holds my edit, so `m` resolves to it and there is nothing to save.
#[tokio::test]
async fn my_edit_already_in_the_head_has_nothing_to_save() {
    let store = MemStore::demo();
    let opened = edit_form(&store, ids::HTUI_ANA_1).await.opened.title;
    let mut form = resolving(&store, retitled(&format!("{opened} mine"))).await;
    let view = form.resolving().expect("the view");
    assert!(view.rows().is_empty(), "{view:?}");
    form.on_key(key(KeyCode::Char('m')), Keys::compiled());
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.notice(), Some(NOTHING_TO_SAVE));
}

/// D5: `Esc` closes the view and keeps everything; the next save is the same stale one.
#[tokio::test]
async fn esc_in_the_view_returns_to_the_form_unchanged() {
    let store = MemStore::demo();
    let mut form = resolving(&store, retitled("Theirs")).await;
    assert!(matches!(
        form.on_key(key(KeyCode::Esc), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert!(form.resolving().is_none());
    assert_eq!(form.token(), Some(1));
    assert_eq!(form.reason(), EditReason::Edited);
    assert!(
        form.title
            .text()
            .is_some_and(|text| text.ends_with(" mine")),
        "{:?}",
        form.title.text()
    );
    assert_eq!(
        form.notice(),
        Some(still_behind(2, Some("Ctrl+s")).as_str())
    );

    let (version, changes, reason) = edit_sent(&mut form);
    assert_eq!((version, reason), (1, EditReason::Edited));
    assert!(changes.title.is_some());
    form.settle(None);
    assert!(matches!(
        form.on_key(key(KeyCode::Esc), Keys::compiled()),
        ItemFormOutcome::Cancel
    ));
}

/// D7: the rebased form opens on the reply's catalogue, so a kind and a graph made after the
/// form opened are labelled, not `?` or `override`.
#[tokio::test]
async fn the_rebased_pickers_label_a_kind_and_graph_only_the_new_catalogue_has() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    let graph = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "after the form".to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("a graph");
    let kind = store
        .create_item_kind(NewItemKind {
            id: ItemKindId::new(),
            project_id: ids::PROJECT_HTUI,
            prefix: "NEW".to_owned(),
            name: "Newcomer".to_owned(),
            description: String::new(),
            default_graph_id: graph.id,
            position: 99,
        })
        .await
        .expect("a kind");
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                kind_id: Some(kind.id),
                step_graph_id: Some(Some(graph.id)),
                ..patch()
            },
        )
        .await
        .expect("their move");
    type_text(&mut form, " mine");
    let divergence = diverged(&store, &mut form).await;
    form.open_divergence(&divergence);
    form.on_key(key(KeyCode::Char('t')), Keys::compiled());
    assert!(form.resolving().is_none());
    assert_eq!(form.picker_label(Field::Kind), "NEW Newcomer");
    assert_eq!(form.picker_label(Field::Graph), graph.name);
}

/// MOD-67 M5 (user-visible item 7): the view swallows plain keys it does not use; `Ctrl+S` is
/// no act there and passes like `ctrl-c` and `F1` (the modal layer), and saves nothing.
#[tokio::test]
async fn the_view_swallows_letters_and_passes_ctrl_s_and_ctrl_c() {
    let store = MemStore::demo();
    let mut form = resolving(&store, retitled("Theirs")).await;
    let title = form.title.text().map(str::to_owned);
    for event in [
        key(KeyCode::Char('x')),
        key(KeyCode::Tab),
        key(KeyCode::Enter),
    ] {
        assert!(
            matches!(form.on_key(event, Keys::compiled()), ItemFormOutcome::Stay),
            "{event:?}"
        );
    }
    for event in [ctrl('s'), ctrl('c'), key(KeyCode::F(1))] {
        assert!(
            matches!(form.on_key(event, Keys::compiled()), ItemFormOutcome::Pass),
            "{event:?}"
        );
    }
    assert!(form.resolving().is_some(), "still open");
    assert_eq!(form.busy(), None, "Ctrl+S sent nothing");
    assert_eq!(form.title.text().map(str::to_owned), title);
    assert_eq!(form.focus(), Field::Title);
}

#[tokio::test]
async fn a_paste_while_the_view_is_open_is_dropped() {
    let store = MemStore::demo();
    let mut form = resolving(&store, retitled("Theirs")).await;
    let title = form.title.text().map(str::to_owned);
    form.on_paste("PASTED");
    assert_eq!(form.title.text().map(str::to_owned), title);
}

#[tokio::test]
async fn debug_prints_no_body_while_resolving() {
    let store = MemStore::demo();
    let mut form = behind(
        &store,
        ItemPatch {
            body: Some("SECRET-THEIRS".to_owned()),
            // Through the store, around the validator: the demo project has no repo.
            touched_paths: Some(vec!["secret/dir/**".to_owned()]),
            ..patch()
        },
    )
    .await;
    form.body = TextArea::with_text("SECRET-BODY");
    let divergence = diverged(&store, &mut form).await;
    form.open_divergence(&divergence);
    assert!(form.resolving().is_some());
    for printed in [format!("{form:?}"), format!("{form:#?}")] {
        for secret in ["SECRET-BODY", "SECRET-THEIRS", "secret/dir"] {
            assert!(!printed.contains(secret), "{secret} in {printed}");
        }
        assert!(printed.contains("resolving"), "{printed}");
    }
}

// $EDITOR round-trip (milestone 4, plan D1-D8).

/// Ctrl+E on `form`'s focused field: the `ExternalEdit` it answered, or a panic naming the
/// outcome.
fn handed(form: &mut ItemForm) -> ExternalEdit {
    match form.on_key(ctrl('e'), Keys::compiled()) {
        ItemFormOutcome::External(edit) => edit,
        other => panic!("an external edit: {other:?} ({:?})", form.notice()),
    }
}

#[tokio::test]
async fn ctrl_e_on_the_body_or_paths_hands_out_that_text_with_the_item_key_stem() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    focus_on(&mut form, Field::Body);
    assert_eq!(
        handed(&mut form),
        ExternalEdit {
            text: form.opened.body.clone(),
            stem: "ANA-1-body".to_owned(),
        }
    );
    assert_eq!(form.external, Some(Field::Body));
    assert_eq!(form.busy(), None);

    focus_on(&mut form, Field::Paths);
    form.on_paste("src/**");
    let outcome = form.on_key(
        KeyEvent::new(
            KeyCode::Char('E'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        Keys::compiled(),
    );
    assert!(
        matches!(
            &outcome,
            ItemFormOutcome::External(edit)
                if edit.text == "src/**" && edit.stem == "ANA-1-paths"
        ),
        "{outcome:?}"
    );
    assert_eq!(form.external, Some(Field::Paths));
}

#[tokio::test]
async fn ctrl_e_on_a_new_form_uses_the_new_stem() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Body);
    form.on_paste("draft");
    assert_eq!(
        handed(&mut form),
        ExternalEdit {
            text: "draft".to_owned(),
            stem: "new-body".to_owned(),
        }
    );
}

/// D1: a one-line field or a picker swallows Ctrl+E; it never passes to the tab.
#[tokio::test]
async fn ctrl_e_on_a_one_line_field_or_a_picker_is_swallowed() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    for field in [
        Field::Kind,
        Field::Title,
        Field::Priority,
        Field::Tags,
        Field::Graph,
    ] {
        focus_on(&mut form, field);
        let outcome = form.on_key(ctrl('e'), Keys::compiled());
        assert!(
            matches!(outcome, ItemFormOutcome::Stay),
            "{field:?}: {outcome:?}"
        );
        assert_eq!(form.external, None, "{field:?}");
        assert_eq!(form.focus(), field);
    }
    let mut form = new_form().await;
    focus_on(&mut form, Field::Project);
    let outcome = form.on_key(ctrl('e'), Keys::compiled());
    assert!(matches!(outcome, ItemFormOutcome::Stay), "{outcome:?}");
    assert_eq!(form.external, None);
    assert_eq!(form.focus(), Field::Project);
}

/// D2: while a save is in flight, Ctrl+E is swallowed, as Ctrl+S is.
#[tokio::test]
async fn ctrl_e_while_busy_is_swallowed() {
    let mut form = new_form().await;
    type_text(&mut form, "Fresh item");
    focus_on(&mut form, Field::Body);
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Save(_)
    ));
    assert_eq!(form.busy(), Some(Busy::Minting));
    assert!(matches!(
        form.on_key(ctrl('e'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.external, None);
}

/// Review L3: no editor opens over the three-way view. MOD-67 M5 (user-visible item 7):
/// `Ctrl+E` is no act in `ITEM_DIVERGENCE`, so it passes; nothing global binds it.
#[tokio::test]
async fn ctrl_e_in_the_divergence_view_opens_no_editor() {
    let store = MemStore::demo();
    let mut form = resolving(&store, retitled("Theirs")).await;
    for event in [
        ctrl('e'),
        KeyEvent::new(
            KeyCode::Char('E'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
    ] {
        let outcome = form.on_key(event, Keys::compiled());
        assert!(matches!(outcome, ItemFormOutcome::Pass), "{outcome:?}");
    }
    assert!(form.resolving().is_some(), "still open");
    assert_eq!(form.external, None);
}

/// MOD-130 M1 D11, D16: the form has no target widget, so an edit keeps the item's stored
/// target: a title edit sends no `target_id` change.
#[tokio::test]
async fn an_edit_keeps_the_items_target() {
    let store = MemStore::demo();
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "builder".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
        })
        .await
        .expect("a target");
    store
        .update_item(
            ids::HTUI_ANA_1,
            1,
            ItemPatch {
                target_id: Some(Some(target.id)),
                ..patch()
            },
        )
        .await
        .expect("the item takes the target");
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    focus_on(&mut form, Field::Title);
    type_text(&mut form, " too");
    let (version, changes, _) = edit_sent(&mut form);
    assert_eq!(version, 2, "the edit is at the head's version");
    assert!(changes.title.is_some(), "the title moved");
    assert_eq!(changes.target_id, None, "the stored target is kept");
    assert_eq!(
        changes,
        SpecChanges {
            title: changes.title.clone(),
            ..SpecChanges::default()
        },
        "the title alone"
    );
}

/// D4: only the body moves; the token, reason and other fields stay, so the save is the
/// compare-and-set at the opened version with the body alone.
#[tokio::test]
async fn an_edited_body_replaces_only_the_body_and_saves_it_at_the_opened_version() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    focus_on(&mut form, Field::Body);
    handed(&mut form);
    // Stands in for the move D4 undoes; the loop never does it.
    form.focus = Field::Title;
    let (title, paths) = (
        form.title.text().map(str::to_owned),
        form.paths.text().to_owned(),
    );
    form.on_external_edit(
        ExternalEditOutcome::Edited("New body.\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(
        form.body.text(),
        "New body.",
        "D5 dropped the editor's newline"
    );
    assert_eq!(
        form.body.cursor_line_col(),
        (0, 9),
        "review L4: the cursor ends the text"
    );
    assert_eq!(form.focus(), Field::Body);
    assert_eq!(form.notice(), Some(edited(Some("Ctrl+s")).as_str()));
    assert_eq!(form.title.text().map(str::to_owned), title);
    assert_eq!(form.paths.text(), paths);
    assert_eq!(form.token(), Some(1));
    assert_eq!(form.reason(), EditReason::Edited);
    assert_eq!(form.external, None);
    assert_eq!(
        edit_sent(&mut form),
        (
            1,
            SpecChanges {
                body: Some("New body.".to_owned()),
                ..SpecChanges::default()
            },
            EditReason::Edited,
        )
    );
}

#[tokio::test]
async fn an_edited_paths_area_lands_in_paths() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    let body = form.body.text().to_owned();
    focus_on(&mut form, Field::Paths);
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("src/**\nlib/**\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.paths.text(), "src/**\nlib/**");
    assert_eq!(
        form.paths.cursor_line_col(),
        (1, 6),
        "review L4: at the end"
    );
    assert_eq!(form.body.text(), body);
    assert_eq!(form.focus(), Field::Paths);
    assert_eq!(form.notice(), Some(edited(Some("Ctrl+s")).as_str()));
}

/// A4: "unchanged" compares against what the form opened with, not what was handed out.
#[tokio::test]
async fn an_edit_back_to_the_opened_text_has_nothing_to_save() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    focus_on(&mut form, Field::Body);
    type_text(&mut form, "x");
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited(form.opened.body.clone()),
        Keys::compiled(),
    );
    assert_eq!(form.notice(), Some(edited(Some("Ctrl+s")).as_str()));
    assert!(matches!(
        form.on_key(ctrl('s'), Keys::compiled()),
        ItemFormOutcome::Stay
    ));
    assert_eq!(form.notice(), Some(NOTHING_TO_SAVE));
}

#[tokio::test]
async fn unchanged_and_failed_keep_the_text() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    focus_on(&mut form, Field::Body);
    let body = form.body.text().to_owned();
    for (outcome, notice) in [
        (
            ExternalEditOutcome::Unchanged { quick: true },
            format!("{NO_CHANGES}{WAIT_FLAG}"),
        ),
        (
            ExternalEditOutcome::Unchanged { quick: false },
            NO_CHANGES.to_owned(),
        ),
        (
            ExternalEditOutcome::Failed("boom".to_owned()),
            "boom".to_owned(),
        ),
    ] {
        handed(&mut form);
        form.on_external_edit(outcome, Keys::compiled());
        assert_eq!(form.notice(), Some(notice.as_str()));
        assert_eq!(form.body.text(), body);
        assert_eq!(form.external, None);
    }
}

/// D5 through the form: `:wq` on a body without a final newline is no change.
#[tokio::test]
async fn an_editor_added_final_newline_is_no_change() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    form.body = TextArea::with_text("abc");
    focus_on(&mut form, Field::Body);
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("abc\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.notice(), Some(NO_CHANGES));
    assert_eq!(form.body.text(), "abc");

    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("abd\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.body.text(), "abd");

    form.body = TextArea::with_text("abc\n");
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("abc\n\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.body.text(), "abc\n\n");
    assert_eq!(form.notice(), Some(edited(Some("Ctrl+s")).as_str()));
}

/// Review L2: a control character from the editor is dropped, as a paste drops one; a `\t`
/// is kept, because the area draws it to the next tab stop.
#[tokio::test]
async fn an_editor_return_loses_its_control_characters_and_keeps_its_tabs() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    form.body = TextArea::with_text("abc");
    focus_on(&mut form, Field::Body);
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("a\u{1b}[31mb\u{7}c\u{0}\n\tindented\u{7f}\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.body.text(), "a[31mbc\n\tindented");
    assert_eq!(form.notice(), Some(edited(Some("Ctrl+s")).as_str()));
}

/// Review L2: the filter runs before D5's compare, so a return that differs only by control
/// characters (and the editor's final newline) is no change.
#[tokio::test]
async fn a_return_differing_only_by_control_characters_is_no_change() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    form.body = TextArea::with_text("abc");
    focus_on(&mut form, Field::Body);
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Edited("a\u{1b}bc\u{0}\n".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.notice(), Some(NO_CHANGES));
    assert_eq!(form.body.text(), "abc");
}

#[tokio::test]
async fn an_outcome_with_no_edit_out_is_ignored() {
    let store = MemStore::demo();
    let mut form = edit_form(&store, ids::HTUI_ANA_1).await;
    let body = form.body.text().to_owned();
    form.on_external_edit(
        ExternalEditOutcome::Edited("x".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.body.text(), body);
    assert_eq!(form.notice(), None);

    focus_on(&mut form, Field::Body);
    handed(&mut form);
    form.on_external_edit(
        ExternalEditOutcome::Failed("one".to_owned()),
        Keys::compiled(),
    );
    form.on_external_edit(
        ExternalEditOutcome::Failed("two".to_owned()),
        Keys::compiled(),
    );
    assert_eq!(form.notice(), Some("one"), "the second had no field out");
}

/// D7: the areas hint Ctrl+E, the one-line fields keep `Tab field`.
#[tokio::test]
async fn the_body_and_paths_areas_hint_ctrl_e() {
    let mut form = new_form().await;
    for field in [Field::Body, Field::Paths] {
        focus_on(&mut form, field);
        let hint = form.key_hint(Keys::compiled());
        assert_eq!(hint, rendered(HINT_AREA), "{field:?}");
        assert!(!hint.contains("Tab field"), "{field:?}: {hint}");
    }
    focus_on(&mut form, Field::Title);
    assert_eq!(form.key_hint(Keys::compiled()), rendered(HINT_TEXT));
}

#[tokio::test]
async fn debug_prints_no_body_while_an_edit_is_out() {
    let mut form = new_form().await;
    focus_on(&mut form, Field::Body);
    form.on_paste("SECRET-BODY");
    let outcome = form.on_key(ctrl('e'), Keys::compiled());
    let printed = format!("{outcome:?}");
    assert!(printed.contains("text_len"), "{printed}");
    assert!(!printed.contains("SECRET-BODY"), "{printed}");
    for printed in [format!("{form:?}"), format!("{form:#?}")] {
        assert!(!printed.contains("SECRET-BODY"), "{printed}");
    }
    let printed = format!("{form:?}");
    assert!(printed.contains("external: Some(Body)"), "{printed}");
}
