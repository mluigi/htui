//! The `editor` topic of `hierarchy`.

use super::*;

/// A bench section over the demo tree holding one repo `core` with `remote` (and the project's
/// `integrate` set to `default` when given), the cursor on the repo row and its editor open,
/// focused on the `integrate` row (MOD-133 M2 E8).
async fn integrate_row(
    bench: &SectionBench,
    remote: Option<&str>,
    default: Option<IntegrateMode>,
) -> HierarchySection {
    let backend = demo();
    create_repo(&backend, "core", remote).await;
    let mut opened = demo_tree(&backend, ids::WORKSPACE_GRAPHICS).await;
    if let Some(mode) = default {
        opened.projects[0]
            .project
            .settings
            .as_object_mut()
            .expect("the demo project's settings are an object")
            .insert(
                IntegrateMode::PROJECT_SETTING.to_owned(),
                mode.as_str().into(),
            );
    }
    let mut section = homed();
    bench.reply(&mut section, &StoreReply::Hierarchy(Some(Box::new(opened))));
    let _ = bench.drained();
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    for _ in 0..3 {
        assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    }
    section
}

/// MOD-133 M2 E8: the repo editor's fourth row is `integrate`, a choice that reads
/// `default (<project default>)` until one is picked, cycles `default → local → push →
/// pull_request → default` with the choice keys (either way), and is what `Enter` sends.
#[tokio::test]
async fn the_repo_editor_cycles_integrate_and_sends_it() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;

    let frame = bench.render_section(&section, 100);
    let rows: Vec<usize> = ["name", "remote url", "default branch", "integrate"]
        .into_iter()
        .map(|label| field_line(&frame, label).unwrap_or_else(|| panic!("`{label}`: {frame}")))
        .collect();
    assert!(
        rows.windows(2).all(|pair| pair[0] + 1 == pair[1]),
        "the choice is the fourth row: {rows:?} {frame}"
    );
    assert_eq!(
        field_value(&frame, "integrate").as_deref(),
        Some("\u{2039} default (local) \u{203a}"),
        "{frame}"
    );

    for (key, word) in [
        ("right", "local"),
        ("right", "push"),
        ("right", "pull_request"),
        ("right", "default (local)"),
        ("left", "pull_request"),
        ("left", "push"),
    ] {
        assert_eq!(bench.key(&mut section, key), Handled::Consumed);
        let frame = bench.render_section(&section, 100);
        assert_eq!(
            field_value(&frame, "integrate"),
            Some(format!("\u{2039} {word} \u{203a}")),
            "after `{key}`: {frame}"
        );
    }
    assert!(bench.drained().is_empty(), "a choice is not a write");

    // Down wraps from the choice row to the first field.
    bench.key(&mut section, "down");
    type_at(&bench, &mut section, "x");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "name").as_deref(),
        Some("corex"),
        "{frame}"
    );
    bench.key(&mut section, "up");

    bench.key(&mut section, "enter");
    let patch = repo_patch(&bench.drained());
    assert_eq!(patch.integrate, Some(Some(IntegrateMode::Push)));
    assert_eq!(patch.name.as_deref(), Some("corex"));
}

/// MOD-133 M2 E8: `default` sends `Some(None)`, the column cleared back to the project's default.
#[tokio::test]
async fn the_default_choice_sends_a_cleared_mode() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;
    bench.key(&mut section, "enter");
    assert_eq!(repo_patch(&bench.drained()).integrate, Some(None));
}

/// MOD-133 M2 E8: `pull_request` shows its refusal as the row's error and `Enter` refuses with it
/// in the notice, writing nothing.
#[tokio::test]
async fn pull_request_is_refused_on_the_repo_editor() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, Some(CORE_REMOTE), None).await;
    bench.key(&mut section, "left");
    let sentence = IntegrateMode::PullRequest
        .selectable_refusal(true)
        .expect("pull_request is refused");
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains(&sentence), "the row's error: {frame}");
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .any(|line| line.contains("forge adapter")),
        "in the error colour"
    );

    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        2,
        "the row's error and the notice: {frame}"
    );
}

/// MOD-133 M2 E8: `push` with an empty remote URL is refused as `pull_request` is; typing a URL
/// lifts the refusal and the same `Enter` sends both.
#[tokio::test]
async fn push_needs_the_remote_url_field() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, None, None).await;
    bench.key(&mut section, "right");
    bench.key(&mut section, "right");
    let sentence = IntegrateMode::Push
        .selectable_refusal(false)
        .expect("push without a remote is refused");
    let frame = bench.render_section(&section, 100);
    assert!(flat(&frame).contains(&sentence), "{frame}");
    bench.key(&mut section, "enter");
    assert!(bench.drained().is_empty(), "nothing is written");
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        2,
        "the row's error and the notice: {frame}"
    );

    // Up to the remote URL (the choice row, then the branch, then the URL).
    bench.key(&mut section, "up");
    bench.key(&mut section, "up");
    type_at(&bench, &mut section, CORE_REMOTE);
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        flat(&frame).matches(sentence.as_str()).count(),
        1,
        "a URL lifts the row's error; the notice is the last press's: {frame}"
    );
    bench.key(&mut section, "enter");
    let patch = repo_patch(&bench.drained());
    assert_eq!(patch.integrate, Some(Some(IntegrateMode::Push)));
    assert_eq!(patch.remote_url, Some(Some(CORE_REMOTE.to_owned())));
}

/// MOD-133 M2 E8: an inherited default that would refuse is the row's help only — runs refuse
/// at start (M1 D3) — and never blocks the submit.
#[tokio::test]
async fn an_inherited_default_that_would_refuse_is_help_only() {
    let bench = SectionBench::new().await;
    let mut section = integrate_row(&bench, None, Some(IntegrateMode::Push)).await;
    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "integrate").as_deref(),
        Some("\u{2039} default (push) \u{203a}"),
        "{frame}"
    );
    let sentence = IntegrateMode::Push
        .selectable_refusal(false)
        .expect("push without a remote is refused");
    assert!(
        flat(&frame).contains(&sentence),
        "the help says so: {frame}"
    );
    assert!(
        error_text(&bench, &section, 100)
            .iter()
            .all(|line| !line.contains("needs a remote URL")),
        "as help, not as an error"
    );
    bench.key(&mut section, "enter");
    assert_eq!(repo_patch(&bench.drained()).integrate, Some(None));
}

/// MOD-133 M2 E8: only an existing repo's editor has the row; a new repo is created with the
/// project's default.
#[tokio::test]
async fn the_new_repo_editor_has_no_integrate_row() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    assert_eq!(field_line(&frame, "integrate"), None, "{frame}");
}

/// MOD-83: the repo editor's labels read as words, not as column names.
#[tokio::test]
async fn the_editor_labels_read_as_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    let frame = bench.render_section(&section, 100);
    let rows: Vec<usize> = ["name", "remote url", "default branch", "primary (y/n)"]
        .into_iter()
        .map(|label| field_line(&frame, label).unwrap_or_else(|| panic!("`{label}`: {frame}")))
        .collect();
    assert!(
        rows.windows(2).all(|pair| pair[0] + 1 == pair[1]),
        "one row per field, in editor order: {rows:?} {frame}"
    );
    assert_eq!(
        field_value(&frame, "default branch").as_deref(),
        Some("main")
    );
    for raw in ["remote_url", "default_branch"] {
        assert!(!frame.contains(raw), "`{raw}` is gone: {frame}");
    }

    // The name is required, and the refusal names the field as the form does.
    bench.key(&mut section, "enter");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("`name` is required"), "{frame}");
}

/// MOD-85: in the editor the accent marks the focused row's gutter and the tree's cursor, and
/// nothing else: no label is drawn in it.
#[tokio::test]
async fn the_editor_marks_its_focused_row_and_no_label_takes_the_accent() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");
    bench.key(&mut section, "tab");
    let frame = bench.render_section(&section, 100);
    let url = u16::try_from(field_line(&frame, "remote url").expect("a `remote url` row"))
        .expect("a row");
    let accent = bench
        .ctx()
        .accent()
        .fg
        .expect("the Settings accent has a colour");
    let buffer = drawn(&bench, &section, 100);
    let accented: Vec<(u16, u16)> = (0..buffer.area.height)
        .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
        .filter(|(x, y)| buffer[(*x, *y)].fg == accent)
        .collect();
    assert!(
        accented
            .iter()
            .all(|(x, y)| *x == 0 && buffer[(*x, *y)].symbol() == "\u{258c}"),
        "only gutters take the accent: {accented:?}"
    );
    assert!(
        accented.contains(&(0, url)),
        "the focused field is marked: {accented:?} {frame}"
    );
    assert_eq!(
        accented.len(),
        2,
        "that field and the tree's cursor: {accented:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2, MOD-83).
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = homed();
    bench.reply(&mut section, &StoreReply::Hierarchy(None));
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no workspace"), "{frame}");
    assert!(
        frame.contains("`N` on the Workspaces tab creates one"),
        "{frame}"
    );

    let unbound = SectionBench::new()
        .await
        .with_keys(keys_from("[workspaces]\nnew = []\n"));
    let frame = unbound.render_section(&section, 100);
    assert!(!frame.contains("creates one"), "{frame}");
    assert!(
        frame.contains("a workspace created elsewhere shows up here"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "hierarchy",
            message: "connection refused".to_owned(),
        },
    );
    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.contains(&"hierarchy needs Postgres".to_owned()),
        "the refusal is an error: {flagged:?}"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("Settings \u{203a} Connection stores a DSN"),
        "{frame}"
    );
    assert!(
        frame.contains("r asks again once the store answers"),
        "{frame}"
    );
}

/// MOD-83: the counts of a delete read as words with their nouns, never `1 rows`.
#[tokio::test]
async fn a_delete_counts_in_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::DeleteReach(Some(Box::new(DeleteReach {
            items: 1,
            phases: 2,
            ..DeleteReach::default()
        }))),
    );
    let frame = flat(&bench.render_section(&section, 100));
    assert!(
        frame.contains("Gone for good: 1 item, 2 phases."),
        "{frame}"
    );

    bench.key(&mut section, "y");
    type_at(&bench, &mut section, "vulkan-tutorials");
    bench.key(&mut section, "enter");
    let _ = bench.drained();
    bench.reply(
        &mut section,
        &StoreReply::Deleted {
            target: DeleteTarget::Project(ids::PROJECT_VULKAN),
            reach: Box::new(DeleteReach {
                items: 1,
                ..DeleteReach::default()
            }),
            mirror: MirrorAfterDelete::Rebuilt,
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("deleted `vulkan-tutorials`: 1 row across 1 table; mirror rebuilt"),
        "{frame}"
    );
}

/// MOD-147 A1: a workspace delete takes its scope row and everything the row owns, and the
/// warning names those counts as a project delete's does, after the links and box paths; with
/// nothing beyond those two, it adds nothing. The warning is the Workspaces tab's since MOD-116 M3
/// D10 (the same headline, [`workspace_delete_warning`]), so it is read here directly.
#[test]
fn a_workspace_delete_names_what_its_scope_row_takes() {
    let warning = workspace_delete_warning(
        "graphics",
        &DeleteReach {
            workspace_links: 1,
            items: 1,
            item_kinds: 1,
            step_graphs: 1,
            phases: 2,
            prompt_templates: 10,
            documents: 1,
            ..DeleteReach::default()
        },
    );
    assert_eq!(
        warning,
        "This deletes workspace `graphics`: 1 project link and 0 box root paths. Its projects \
         survive and stay reachable from other workspaces. Gone for good with it: 1 item, 1 kind, \
         1 graph, 2 phases, 10 templates, 1 document."
    );

    let warning = workspace_delete_warning(
        "graphics",
        &DeleteReach {
            workspace_links: 1,
            workspace_box_paths: 1,
            ..DeleteReach::default()
        },
    );
    assert!(
        warning.contains("1 project link and 1 box root path"),
        "{warning}"
    );
    assert!(!warning.contains("Gone for good"), "{warning}");
}

/// MOD-83: a write in flight reads in words, on the Browse hint as in the refusal, and never as a
/// store request name.
#[tokio::test]
async fn a_write_in_flight_reads_in_words() {
    let bench = SectionBench::new().await;
    let mut section = bench_over_demo(&bench).await;
    bench.key(&mut section, "i");
    let _ = bench.drained();
    let hint = bench.key_hint(&section);
    assert!(
        hint.ends_with(" \u{b7} inferring the repo paths\u{2026}"),
        "{hint}"
    );
    for name in REQUEST_NAMES {
        assert!(!hint.contains(name), "`{name}` on the hint: {hint}");
    }
}

/// MOD-83: the primary repo says so in a word, not with a bare `*`.
#[tokio::test]
async fn the_primary_repo_reads_as_a_word() {
    let bench = SectionBench::new().await;
    let tree = tree_with_two_repos(&demo()).await;
    let section = picker_section(&bench, tree, None);
    let frame = bench.render_section(&section, 100);
    let row = |name: &str| -> String {
        frame
            .lines()
            .find(|line| line.contains(&format!(" {name} ")))
            .unwrap_or_else(|| panic!("the {name} row: {frame}"))
            .trim()
            .to_owned()
    };
    assert!(
        row("alpha").starts_with("alpha \u{b7} primary  main"),
        "{}",
        row("alpha")
    );
    assert!(!row("beta").contains("primary"), "{}", row("beta"));
    assert!(!frame.contains('*'), "{frame}");
}

/// The section reports its scroll for the Settings pane's scrollbar (MOD-115 M3 D-11): the tree's
/// rows beside the rect they were drawn into (RV2, RV1 M2's span), the rows under it not padded
/// in, and the first one drawn, the cursor kept on screen.
#[tokio::test]
async fn the_section_reports_its_scroll_for_the_pane() {
    let bench = SectionBench::new().await;
    let tree = tree_with_two_repos(&demo()).await;
    let mut section = picker_section(&bench, tree, None);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        None,
        "nothing is drawn yet"
    );

    // Four tree rows (workspace, project, two repos) over three, the notice line under them.
    let _ = drawn_at(&bench, &section, 100, 4);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((4, 0))
    );
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert_eq!(
        (tree.y, tree.height),
        (0, 3),
        "above the notice line: {tree:?}"
    );

    for _ in 0..3 {
        bench.key(&mut section, "j");
    }
    let buffer = drawn_at(&bench, &section, 100, 4);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((4, 1))
    );
    let last = row_text(&buffer, 2);
    assert!(
        last.starts_with('\u{258c}') && last.contains("beta"),
        "the cursor is on screen: {last}"
    );
}

/// The picker is a kit modal (MOD-115 M3): rounded, titled, its cursor the list's gutter and
/// band (MOD-85: not the accent alone), its path header in the title role.
#[tokio::test]
async fn the_picker_is_a_kit_modal_over_a_kit_list() {
    let bench = SectionBench::new().await;
    let rooted = with_root(tree_with_two_repos(&demo()).await, "/srv");
    let mut section = picker_section(&bench, rooted, None);
    onto_alpha(&bench, &mut section);
    bench.key(&mut section, "b");
    bench.reply(
        &mut section,
        &dirs("/srv", &[("htui", false), ("notes", false)], 0),
    );
    bench.key(&mut section, "j");

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("\u{256d} Checkout of `alpha` on this box \u{2500}"),
        "{frame}"
    );
    assert!(frame.contains("\u{258c}notes/"), "{frame}");
    assert!(!frame.contains("> "), "no `>` cursor: {frame}");

    let theme = Theme::default();
    let buffer = drawn(&bench, &section, 100);
    // The modal's content starts on row 2 of the 30: the tree's own `/srv` is on row 0, under it.
    let at = |needle: &str| -> (u16, u16) {
        (2..buffer.area.height)
            .find_map(|y| {
                let text = row_text(&buffer, y);
                text.find(needle).map(|byte| {
                    let x = text[..byte].chars().count();
                    (u16::try_from(x).expect("a column"), y)
                })
            })
            .unwrap_or_else(|| panic!("`{needle}` is drawn"))
    };
    let (x, y) = at("notes/");
    assert_eq!(buffer[(x, y)].bg, theme.selected.bg.unwrap_or(Color::Reset));
    assert_eq!(
        buffer[(x - 1, y)].fg,
        theme.accent.fg.unwrap_or(Color::Reset),
        "the modal's own accent marks the gutter"
    );
    let (x, y) = at("/srv");
    assert_eq!(y, 2, "the header is the modal's first row");
    assert!(
        buffer[(x, y)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD),
        "the header is in the title role"
    );
    assert_ne!(buffer[(x, y)].fg, theme.accent.fg.unwrap_or(Color::Reset));
    let (x, y) = at("htui/");
    assert_ne!(buffer[(x, y)].fg, theme.accent.fg.unwrap_or(Color::Reset));

    // The go-to field is a one-row form: the marker, its label, the field.
    bench.key(&mut section, "/");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.lines().any(|line| line.contains("\u{258c}go to")
            && line
                .trim_end()
                .trim_end_matches('\u{2502}')
                .trim_end()
                .ends_with('/')),
        "{frame}"
    );
}
