//! Tests of `hierarchy`.
#![cfg(test)]

use super::*;

/// MOD-117 M3 D12: a project deleted here has its containers retired by label on the store's
/// reply, as a request of its own (no `busy`); the retire's sentence goes on the status line,
/// and a refused retire is absorbed.
#[tokio::test]
async fn a_deleted_project_retires_its_containers() {
    use htui_core::fixtures::ids;

    let bench = crate::testkit::SectionBench::new().await;
    let mut section = HierarchySection::new();
    bench.reply(
        &mut section,
        &StoreReply::Deleted {
            target: DeleteTarget::Project(ids::PROJECT_AGY),
            reach: Box::default(),
            mirror: MirrorAfterDelete::NoMirror,
        },
    );
    let sent: Vec<StoreRequest> = bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent.iter()
            .filter(|request| matches!(
                request,
                StoreRequest::RetireComponents(Retire::Project { project, .. })
                    if *project == ids::PROJECT_AGY
            ))
            .count(),
        1,
        "{sent:?}"
    );
    assert!(section.busy.is_none());
    bench.reply(
        &mut section,
        &StoreReply::ComponentsRetired(Box::new(crate::component_host::RetireReport {
            removed: vec!["htui-3f9a2c41-search-agy-1".to_owned()],
            told: "removed htui-3f9a2c41-search-agy-1".to_owned(),
            failed: false,
        })),
    );
    assert_eq!(bench.errors(), ["removed htui-3f9a2c41-search-agy-1"]);
    // C-L6: nothing removed, nothing failed: nothing said.
    bench.reply(
        &mut section,
        &StoreReply::ComponentsRetired(Box::new(crate::component_host::RetireReport {
            removed: Vec::new(),
            told: "no container to remove".to_owned(),
            failed: false,
        })),
    );
    assert!(bench.errors().is_empty(), "{:?}", bench.errors());
    assert!(section.absorbs_failure(RETIRE_COMPONENTS));
    assert!(!section.absorbs_failure("hierarchy"));
}

/// MOD-147 M3 review M1: the section's home is the one the worker resolves the default folder
/// under (`dirs::home_dir()`), not `$HOME`, which Windows does not set.
#[test]
fn the_home_is_the_workers_home_dir() {
    let worker = dirs::home_dir().and_then(|home| home.to_str().map(str::to_owned));
    assert_eq!(HierarchySection::new().home, worker);
}

/// MOD-147 M3 review M1: the part under the home is written with `/` whatever the native
/// separator, so `~/workspaces/graphics` reads the same on every box.
#[test]
fn the_part_under_home_is_joined_with_slashes() {
    let rest = Path::new("workspaces").join("graphics");
    assert_eq!(under_home(&rest), "~/workspaces/graphics");
    assert_eq!(under_home(Path::new("")), "~");
}

/// MOD-60: the confirm field's room is what the prompt leaves in **cells**. A CJK slug is
/// twice as wide as its `char` count, and measuring it by `char` handed the field 8 cells
/// (one per CJK `char`) the line does not have.
#[test]
fn a_wide_slug_leaves_the_confirm_field_its_room() {
    let width = 40;
    let stage = DeleteStage::Typed {
        reach: Box::default(),
        field: TextField::with_text(&"x".repeat(60)),
    };

    let lines = delete_pane(&"\u{6f22}".repeat(8), &stage, width, &Theme::default());

    let last = lines.last().expect("the confirm line");
    let prompt = format!("Type `{}` to confirm: ", "\u{6f22}".repeat(8));
    assert_eq!(last.spans[0].content, prompt);
    // The prompt is 36 cells, so the field gets the 4 left: `…`, two `x`, the cursor cell.
    let field: usize = last.spans[1..]
        .iter()
        .map(|span| cell_width(&span.content))
        .sum();
    assert_eq!(field, usize::from(width) - cell_width(&prompt), "{last:?}");
    assert_eq!(cell_width(&prompt) + field, usize::from(width), "{last:?}");
}

/// MOD-67 M6 T2: the row under the pane carries the notice alone, and the keys are the
/// section's [`SettingsSection::key_hint`], the shell's row.
#[test]
fn the_notice_row_carries_the_notice_alone() {
    let notice = changed_elsewhere(Some("Enter"));
    let section = HierarchySection {
        notice: Some(notice.clone()),
        ..HierarchySection::new()
    };
    let theme = Theme::default();
    let line = section.notice_line(&theme);
    assert_eq!(line.spans.len(), 1, "{line:?}");
    assert_eq!(line.spans[0].content, notice);
    assert_eq!(line.style, theme.error);
    let keys = section
        .key_hint(Keys::compiled(), &theme)
        .expect("the defaults bind the keys");
    assert_eq!(keys.to_string(), section.hint_text(Keys::compiled()));
}

/// MOD-67 M6 D3: the picker resolves its keys through `views::HIERARCHY_PICKER`; its go-to
/// field is a text field and nothing else, so the section is on `views::CAPTURE` while it is
/// open.
#[test]
fn the_picker_mode_reports_the_picker_stack() {
    let (picker, _) = PathPicker::open("Root", "/srv".to_owned());
    let mut section = HierarchySection {
        mode: Mode::Picking {
            target: PathTarget::RepoPath {
                project: ProjectId::new(),
                id: RepoId::new(),
            },
            picker,
            chosen: None,
        },
        ..HierarchySection::new()
    };
    assert_eq!(section.key_stack(), Some(views::HIERARCHY_PICKER));

    if let Mode::Picking { picker, .. } = &mut section.mode {
        picker.on_paste("/opt");
    }
    assert_eq!(section.key_stack(), Some(views::CAPTURE));
}

/// MOD-115 M3: a write in flight reads in words. Every request name the section sends has its
/// own phrase, and neither the refusal nor the Browse hint prints the name itself. The four the
/// workspace row's verbs sent are the Workspaces tab's now (MOD-116 M3 D17): still served, but
/// never in flight here.
#[test]
fn a_write_in_flight_reads_in_words() {
    const NOT_SENT_HERE: [&str; 4] = [
        "create_workspace",
        "update_workspace",
        "set_workspace_root",
        "delete_workspace",
    ];
    for name in REQUEST_NAMES {
        if NOT_SENT_HERE.contains(&name) {
            assert_eq!(doing(name), doing("unknown"), "`{name}` is not sent here");
            continue;
        }
        assert_ne!(doing(name), doing("unknown"), "`{name}` has its own phrase");
        assert!(!in_flight(name).contains('_'), "{}", in_flight(name));
    }
    let section = HierarchySection {
        busy: Some(REQUEST_NAMES[7]),
        ..HierarchySection::new()
    };
    let hint = section.hint_text(Keys::compiled());
    assert!(hint.ends_with(" \u{b7} saving the repo\u{2026}"), "{hint}");
}

/// MOD-115 M3 C6: the typed confirmation's keys are the field's through `views::CAPTURE`,
/// so a rebound `field.submit` is the one it names.
#[test]
fn the_typed_hint_names_the_field_keys() {
    let keys = crate::keys::load_str("version = 2\n[field]\nsubmit = [\"ctrl-t\"]\n")
        .expect("the key file loads");
    assert_eq!(
        Keys::compiled().hint(views::CAPTURE, HINT_TYPED),
        "Enter confirm \u{b7} Esc stop"
    );
    assert_eq!(
        keys.hint(views::CAPTURE, HINT_TYPED),
        "Ctrl+t confirm \u{b7} Esc stop"
    );
}

/// MOD-67 M6 D4: each key-naming sentence names the label it is handed, and none when the
/// act is unbound.
#[test]
fn the_prose_names_the_keys_in_force() {
    assert_eq!(
        no_workspace(Some("W")),
        "no workspace \u{2014} `W` on the Workspaces tab creates one"
    );
    assert_eq!(no_workspace(None), "no workspace");
    assert_eq!(
        creates_one(Some("W")),
        "`W` on the Workspaces tab creates one"
    );
    assert_eq!(
        creates_one(None),
        "a workspace created elsewhere shows up here"
    );
    assert_eq!(
        unavailable_next(Some("R")),
        "Settings \u{203a} Connection stores a DSN \u{b7} R asks again once the store answers"
    );
    assert_eq!(
        unavailable_next(None),
        "Settings \u{203a} Connection stores a DSN"
    );
    assert_eq!(reloaded(Some("P")), "reloaded; press P again");
    assert_eq!(reloaded(None), "reloaded");

    let unmatched = InferReport {
        root: Some("/work".to_owned()),
        truncated: false,
        repos: vec![crate::hierarchy::RepoInference {
            repo: RepoId::new(),
            name: "docs".to_owned(),
            outcome: InferOutcome::NoMatch,
        }],
    };
    assert_eq!(
        inferred_notice(&unmatched, Some("B"), Some("E"), Some("I")),
        "inferred 0 of 1 \u{b7} no checkout: docs \u{2014} B on a repo sets it by hand"
    );
    assert_eq!(
        inferred_notice(&unmatched, None, None, None),
        "inferred 0 of 1 \u{b7} no checkout: docs \u{2014} set it by hand on a repo row"
    );

    let rootless = InferReport {
        root: None,
        truncated: false,
        repos: Vec::new(),
    };
    // R1b B9: the folder set, `infer` here runs the pass (the tab's edit runs none).
    assert_eq!(
        inferred_notice(&rootless, Some("B"), Some("E"), Some("I")),
        "no root on this box for this workspace \u{2014} E on the Workspaces tab sets its \
             folder, then I here"
    );
    assert_eq!(
        inferred_notice(&rootless, None, None, Some("I")),
        "no root on this box for this workspace \u{2014} set its folder on the Workspaces tab, \
             then I here"
    );
    assert_eq!(
        inferred_notice(&rootless, Some("B"), Some("E"), None),
        "no root on this box for this workspace \u{2014} E on the Workspaces tab sets its folder"
    );
    assert_eq!(
        inferred_notice(&rootless, None, None, None),
        "no root on this box for this workspace \u{2014} set its folder on the Workspaces tab"
    );
}
