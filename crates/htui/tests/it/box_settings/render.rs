//! The `render` topic of `box_settings`.

use super::*;

/// D47, D51, D57: the demo box through the shell.
#[tokio::test]
async fn the_demo_box_renders() {
    let mut harness = boxes_over(MemStore::demo()).await;
    let frame = harness.render();

    for expected in [
        " Boxes ",
        "DESKTOP-HTUI (this box)",
        "Windows 10.0.26200 \u{b7} x86_64",
        "last probe",
        "probed under the current spec: no",
        "cargo 1.98.0, cmake, git 2.51.0, rustc 1.98.0",
        "probe spec: seed \u{b7} ",
    ] {
        assert!(frame.contains(expected), "`{expected}` in {frame}");
    }

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("demo", frame);
    });
}

/// PRD `:262`: two listed boxes with one hostname both carry the last eight hex digits of their
/// id, and only this box is marked.
#[tokio::test]
async fn two_boxes_with_one_hostname_carry_their_id_suffix() {
    let mut snapshot = snap_of(MemStore::demo()).await;
    let mut other = snapshot.boxes[0].clone();
    other.row.id = BoxId::from_uuid(Uuid::from_u128(1));
    snapshot.boxes.insert(0, other);
    let (bench, section) = bench_with(&snapshot).await;

    let frame = bench.render_section(&section, 100);
    let other_suffix = "DESKTOP-HTUI \u{2026}00000001";
    let this_suffix = format!(
        "DESKTOP-HTUI \u{2026}{}",
        &ids::BOX.to_string().replace('-', "")[24..]
    );
    // The list pane only: the detail pane's `host` row also says `(this box)`.
    let list: Vec<String> = frame
        .lines()
        .map(|line| line.chars().take(28).collect())
        .collect();
    let rows_with = |needle: &str| list.iter().filter(|row| row.contains(needle)).count();
    assert_eq!(rows_with(other_suffix), 1, "{frame}");
    assert_eq!(
        rows_with(&this_suffix[this_suffix.len() - 8..]),
        1,
        "{frame}"
    );
    assert_eq!(rows_with("(this box)"), 1, "one box is this one: {frame}");
    assert!(
        list.iter()
            .any(|row| row.contains(&this_suffix[this_suffix.len() - 8..])
                && row.contains("(this box)")),
        "the marker sits on this box's row: {frame}"
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("two_boxes", frame);
    });
}

/// The demo world plus a container box `docker-here` on the fixture box. The container's id
/// (`from_u128(1)`) sorts before the machine's, so the store lists the container first and only
/// `tree_order` puts it under its parent.
fn parent_and_container() -> MemStore {
    let mut data = demo_data();
    let fixture = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    let mut container = fixture.clone();
    container.id = BoxId::from_uuid(Uuid::from_u128(1));
    container.hostname = "docker-here".to_owned();
    container.kind = BoxKind::Container;
    container.parent_box_id = Some(ids::BOX);
    container.os_family = None;
    data.boxes.push(container);
    MemStore::from_demo(data)
}

/// MOD-130 M4 P4: a container is listed under its machine, indented, and its detail names
/// `kind` and `parent`; a machine names `kind` alone.
#[tokio::test]
async fn a_container_box_is_listed_under_its_parent() {
    let snapshot = snap_of(parent_and_container()).await;
    assert_eq!(
        snapshot
            .boxes
            .iter()
            .map(|record| record.row.hostname.as_str())
            .collect::<Vec<_>>(),
        ["DESKTOP-HTUI", "docker-here"]
    );
    let (bench, mut section) = bench_with(&snapshot).await;

    let machine = bench.render_section(&section, 100);
    assert!(machine.contains("kind"), "{machine}");
    assert!(machine.contains("machine"), "{machine}");
    assert!(
        !machine.contains("parent "),
        "a machine has no parent row: {machine}"
    );

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("\u{2514} docker-here"), "{frame}");
    assert!(frame.contains("container"), "{frame}");
    assert!(
        frame.contains("parent") && frame.contains("DESKTOP-HTUI"),
        "{frame}"
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("parent_and_container", frame);
    });
}

/// A container whose parent is not in the list is still indented, last, and says so.
#[tokio::test]
async fn a_container_of_an_unlisted_parent_says_not_listed() {
    let mut data = demo_data();
    let mut orphan = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    orphan.id = BoxId::from_uuid(Uuid::from_u128(1));
    orphan.hostname = "lost-box".to_owned();
    orphan.kind = BoxKind::Container;
    orphan.parent_box_id = Some(BoxId::from_uuid(Uuid::from_u128(99)));
    data.boxes.push(orphan);
    let snapshot = snap_of(MemStore::from_demo(data)).await;
    let (bench, mut section) = bench_with(&snapshot).await;

    bench.key(&mut section, "down");
    let frame = bench.render_section(&section, 100);

    assert!(frame.contains("\u{2514} lost-box"), "{frame}");
    assert!(frame.contains("(not listed)"), "{frame}");
}

/// F-G: offline, the read is refused with the worker's sentence, and the section says so.
#[tokio::test]
async fn offline_says_boxes_unavailable() {
    // `App::start` issues `ConnectionInfo`, and over a non-`Memory` backend that read reaches the
    // OS keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "box-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        BoxesSection::new(),
    )])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains("boxes unavailable: "), "{frame}");
    assert!(frame.contains(DATABASE_UNREACHABLE), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("offline", frame);
    });
}

/// D50: the tag editor's field and the dim line of every tag seen on a listed box.
#[tokio::test]
async fn the_tag_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("gpu, vulkan"), "{frame}");
    assert!(frame.contains("seen: cmake, gpu, msvc, rust"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("tag_editor", frame);
    });
}

/// D44: the quirks editor over two typed lines.
#[tokio::test]
async fn the_quirks_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights\nuse the D: drive");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no admin rights"), "{frame}");
    assert!(frame.contains("use the D: drive"), "{frame}");
    assert!(bench.key_hint(&section).contains("Ctrl+s saves"));

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("quirks_editor", frame);
    });
}

/// D48: a stale reply over an open editor: the kept text and the `changed elsewhere` notice.
#[tokio::test]
async fn a_stale_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("gpu, vulkan"), "{frame}");
    assert!(frame.contains("changed elsewhere"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("stale", frame);
    });
}

/// MOD-41 plan D10: the executor confirmation over the demo box.
#[tokio::test]
async fn the_executor_confirmation_renders() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "w");

    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains(
            "executor of `DESKTOP-HTUI`: `tui` \u{2192} `worker`? The TUI stops walking runs \
             here; `htui worker` must run on this box."
        ),
        "{frame}"
    );
    assert!(
        bench
            .key_hint(&section)
            .contains("y write \u{b7} n/Esc cancel")
    );

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("executor_confirm", frame);
    });
}

/// MOD-51 D6: the spec editor over the terraform overlay: the spec in force, the title, the
/// overlay pretty-printed, and the editor's keys.
#[tokio::test]
async fn the_spec_editor_renders() {
    let (bench, mut section) = bench_with(&snap_of(terraform_store()).await).await;
    bench.key(&mut section, "s");

    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("\"terraform\": {"), "{frame}");
    assert!(frame.contains("blank clears"), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("spec_editor", frame);
    });
}

/// MOD-51 LOW-6: Browse over a read list with no box in it: the message, the spec lines under
/// it, and the keys that still work.
#[tokio::test]
async fn the_empty_list_renders() {
    let (bench, section) = bench_with(&no_boxes().await).await;

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(frame.contains("probe spec: seed \u{b7} "), "{frame}");

    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("no_boxes", frame);
    });
}

/// MOD-67 M6 D4: a stale quirks save names the save key in force as its retry.
#[tokio::test]
async fn a_rebound_save_key_is_named_after_a_stale_quirks_save() {
    let keys =
        htui::keys::load_str("version = 1\n[form]\nsave = \"f2\"\n").expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    bench.key(&mut section, "e");
    type_at(&bench, &mut section, "no admin rights");
    bench.key(&mut section, "f2");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = bench.render_section(&section, 100);
    let words = frame.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains("reloaded; F2 retries against the current row"),
        "{frame}"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-hier): the section on the kit. The list is a `kit::list`, the detail a
// `kit::form` whose open editor is the focused row, the notices `kit::text` lines and the empty
// states `kit::empty` with a next step; every hint and every sentence that names a key reads it
// from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editors' `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// The section drawn into a `width`x30 buffer, for the styles a text frame cannot show.
fn drawn(bench: &SectionBench, section: &BoxesSection, width: u16) -> Buffer {
    let area = Rect::new(0, 0, width, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// The text of row `y` of `buffer`.
fn row_text(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// Every editor's hint names the field's own keys through its stack (MD-A, C6): the tag editor's
/// `Enter`/`Esc` (`views::CAPTURE`), and the line break and the way out of the quirks and probe
/// spec editors (`views::BOXES_EDITOR`), under the compiled keys and once `[field]` moves them.
#[tokio::test]
async fn the_editor_hints_name_the_field_keys_in_force() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.key(&mut section, "t");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Enter saves \u{b7} Esc cancels \u{b7} comma-separated"),
        "{hint}"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+t saves \u{b7} Ctrl+o cancels \u{b7} comma-separated"),
        "{hint}"
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Ctrl+s saves \u{b7} Ctrl+o cancels \u{b7} Ctrl+t breaks the line"),
        "{hint}"
    );
    assert!(
        !hint.contains("Enter") && !hint.contains("Esc"),
        "no literal key is left: {hint}"
    );
    bench.key(&mut section, "esc");

    bench.key(&mut section, "s");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains(
            "Ctrl+s saves \u{b7} Ctrl+o cancels \u{b7} Ctrl+t breaks the line \u{b7} blank clears"
        ),
        "{hint}"
    );
}

/// A stale tag save names `field.submit` in force as its retry (MD-A, D-5).
#[tokio::test]
async fn a_stale_tag_save_names_the_retry_key_in_force() {
    let bench = SectionBench::new().await.with_keys(rebound(FIELD_REBOUND));
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);
    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    let frame = words(&bench.render_section(&section, 100));
    assert!(
        frame.contains("reloaded; Ctrl+t retries against the current row"),
        "{frame}"
    );
    assert!(!frame.contains("Enter retries"), "{frame}");
}

/// `kit::list` and MOD-85: the selected box carries the gutter in the tab's accent and the band;
/// an open editor's row carries the form's marker; nothing else takes the accent.
#[tokio::test]
async fn the_list_and_the_editor_mark_their_rows_with_the_gutter() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes()).await).await;
    let accent = bench
        .ctx()
        .accent()
        .fg
        .expect("the Settings accent has a colour");
    let band = Theme::default().selected.bg.unwrap_or(Color::Reset);
    let accented = |buffer: &Buffer| -> Vec<(u16, u16)> {
        (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| buffer[(*x, *y)].fg == accent)
            .collect()
    };

    let buffer = drawn(&bench, &section, 100);
    let marks = accented(&buffer);
    assert_eq!(marks.len(), 1, "the selected box alone: {marks:?}");
    let (x, y) = marks[0];
    assert_eq!((x, buffer[(x, y)].symbol()), (0, "\u{258c}"));
    assert!(
        row_text(&buffer, y).contains("(this box)"),
        "the first read selects this box"
    );
    assert_eq!(buffer[(1, y)].bg, band, "the row is in the band");

    bench.key(&mut section, "t");
    let buffer = drawn(&bench, &section, 100);
    let marks = accented(&buffer);
    assert!(
        marks
            .iter()
            .all(|(x, y)| buffer[(*x, *y)].symbol() == "\u{258c}"),
        "only gutters take the accent: {marks:?}"
    );
    assert_eq!(marks.len(), 2, "the box and the field: {marks:?}");
    assert!(
        marks
            .iter()
            .any(|(x, y)| *x > 0 && row_text(&buffer, *y).contains("declared tags")),
        "the tag editor's row is marked: {marks:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2, MOD-83).
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("boxes not read yet"), "{frame}");
    assert!(frame.contains("r reads the boxes"), "{frame}");

    feed(&bench, &mut section, &no_boxes().await);
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert!(
        frame.contains("a box is listed once htui connects from it"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: box_settings::READ_NAME,
            message: "store unreachable".to_owned(),
        },
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("boxes unavailable: store unreachable"),
        "{frame}"
    );
    assert!(
        frame.contains("r asks again once the store answers"),
        "{frame}"
    );
}

/// MOD-83: the OS reads by its name, not by its column value.
#[tokio::test]
async fn the_os_reads_by_its_name() {
    let (bench, section) = bench_with(&snap_of(MemStore::demo()).await).await;
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("Windows 10.0.26200"), "{frame}");
    assert!(!frame.contains("windows"), "{frame}");
}

/// MOD-81: the section at 80 columns, through the shell.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = boxes_over(MemStore::demo()).await.size(80, 24);
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("DESKTOP-HTUI (this box)"), "{frame}");
    insta::with_settings!({ filters => vec![DIGEST_FILTER] }, {
        insta::assert_snapshot!("demo_80", frame);
    });
}

/// MD-A, C5: the spec-saved notice names the probe key in force (`p` by default), and the probe
/// itself when the key is unbound, never a literal `p`.
#[tokio::test]
async fn the_spec_saved_notice_names_the_probe_key_in_force() {
    for (file, expected) in [
        (
            "version = 1\n",
            "probe spec saved \u{2014} the next p (or the next connect) re-probes under it",
        ),
        (
            "version = 1\n[settings.boxes]\nprobe = \"P\"\n",
            "probe spec saved \u{2014} the next P (or the next connect) re-probes under it",
        ),
        (
            "version = 1\n[settings.boxes]\nprobe = []\n",
            "probe spec saved \u{2014} the next probe (or the next connect) re-probes under it",
        ),
    ] {
        let bench = SectionBench::new().await.with_keys(rebound(file));
        let mut section = BoxesSection::new();
        feed(&bench, &mut section, &snap_of(MemStore::demo()).await);
        bench.key(&mut section, "s");
        bench.paste(&mut section, "{}");
        bench.key(&mut section, "ctrl-s");
        only_spec(&requests(&bench));
        bench.reply(
            &mut section,
            &StoreReply::Boxes(Box::new(snap_of(terraform_store()).await)),
        );
        let frame = bench.render_section(&section, 100);
        assert_eq!(last_line(&frame).trim(), expected, "{file}");
    }
}

/// The demo world plus `extra` more boxes of the demo user, `BOX-00` on, whose ids sort after the
/// fixture box's.
fn many_boxes(extra: u128) -> MemStore {
    let mut data = demo_data();
    let fixture = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    for n in 0..extra {
        let mut row = fixture.clone();
        row.id = BoxId::from_uuid(Uuid::from_u128(u128::MAX - extra + n));
        row.hostname = format!("BOX-{n:02}");
        data.boxes.push(row);
    }
    MemStore::from_demo(data)
}

/// MOD-115 M3 RV2: the list reports its scroll for the Settings pane's scrollbar, beside the
/// rows it was drawn into (RV1 M2's span), and keeps the selection in view. Boxes reported none,
/// so a list longer than the pane had no bar.
#[tokio::test]
async fn the_list_reports_its_scroll_for_the_pane() {
    let snapshot = snap_of(many_boxes(40)).await;
    let total = snapshot.boxes.len();
    assert!(total > 30, "more boxes than rows");
    let (bench, mut section) = bench_with(&snapshot).await;
    let _ = bench.render_section(&section, 100);
    let span = section.scroll().expect("a long list reports its scroll");
    assert_eq!((span.total, span.offset), (total, 0));
    let rows = span.rows.expect("the rect the list was drawn into");
    assert_eq!((rows.y, rows.height), (0, 30), "{rows:?}");

    for _ in 0..total {
        bench.key(&mut section, "j");
    }
    let frame = bench.render_section(&section, 100);
    let span = section.scroll().expect("the list scrolls");
    assert_eq!(
        span.offset,
        total - 30,
        "the selection is on the last row: {frame}"
    );
}
