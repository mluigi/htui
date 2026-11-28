//! The `browse` topic of `kinds`.

use super::*;

/// The demo catalogue as the section draws it (D4): the project, then each kind with the phases of
/// its default graph under it, and no `Graph` row at all — the seed is one graph per kind, so every
/// graph is spoken for.
#[tokio::test]
async fn the_demo_catalogue_renders_the_tree() {
    let mut harness = kinds_over(MemStore::demo()).await;
    let frame = harness.render();
    assert!(
        frame.contains(" Agents  Hierarchy  Kinds "),
        "the strip carries the third section: {frame}"
    );
    assert!(
        !frame.contains("graph, no kind"),
        "every seeded graph has a kind pointing at it: {frame}"
    );
    insta::assert_snapshot!("demo", frame);
}

/// Browse is not a mode: `captures_input` is false there, so the global table still owns `q`.
#[tokio::test]
async fn q_quits_from_browse() {
    let mut harness = kinds_over(MemStore::demo()).await;
    harness.key("q");
    harness.settle().await;
    assert!(
        harness.app().should_quit,
        "Browse binds no `q`, so the global binding takes it"
    );
}

/// An empty store answers an empty catalogue: the pane says the scope holds no project rather than
/// drawing a blank box.
#[tokio::test]
async fn no_workspace_says_so() {
    let mut harness = kinds_over(MemStore::new()).await;
    let frame = harness.render();
    assert!(frame.contains("no project in scope"), "{frame}");
    insta::assert_snapshot!("no_workspace", frame);
}

/// Offline the catalogue is one refused read — the read goes through `Backend::writer()` like every
/// write (D7) — so the section says what is missing, in `theme.error`, instead of an empty tree.
#[tokio::test]
async fn offline_is_unavailable_with_the_worker_sentence() {
    // `App::start` issues `ConnectionInfo` since MOD-15 M6, and over a non-`Memory` backend that
    // read reaches `secret::get_dsn` - the developer's own OS keyring without this guard.
    let _keyring = htui_store::testkit::mock_keyring().await;
    // The mirror outlives the harness: dropping the directory deletes it mid-test.
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "kinds-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
    ])))
    // `offline · 3s` would age between the render and the next tick.
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains("catalogue unavailable"),
        "a refused read says what is missing: {frame}"
    );
    assert!(frame.contains(DATABASE_UNREACHABLE), "{frame}");
    insta::assert_snapshot!("offline", frame);
}

/// The selected phase prints MOD-4's columns under it, dimmed and unselectable, and says who owns
/// them (D15, B-11): editing a column nothing reads would invent MOD-4's semantics a milestone
/// early, hiding it would pretend the column is not there.
#[tokio::test]
async fn the_selected_phase_shows_the_read_only_line() {
    let (bench, mut section, _) = bench_with_demo().await;
    // project → the ANA kind → its first phase.
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");

    let frame = bench.render_section(&section, 100);
    assert!(
        !frame.contains("MOD-4 owns these"),
        "the detail line has no owner tail any more (MOD-141 D14): {frame}"
    );
    assert!(frame.contains("template: latest"), "{frame}");
    assert!(
        error_text(&bench, &section, 100).is_empty(),
        "read-only is dim, not an error"
    );
    insta::assert_snapshot!("phase_detail", frame);
}

/// A kind whose `default_graph_id` names no graph of its project renders `graph missing` and
/// contributes no phase rows; the graph nothing points at is then listed on its own (D4).
#[tokio::test]
async fn a_kind_whose_graph_is_missing_says_so() {
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let mut snapshot = demo_catalogue(&demo()).await;
    snapshot.projects[0].kinds[0].default_graph_id = StepGraphId::new();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();

    let frame = bench.render_section(&section, 100);
    let lines: Vec<&str> = frame.lines().collect();
    assert_eq!(
        lines[1].trim(),
        "ANA  analysis · graph missing",
        "the kind says what it cannot resolve: {frame}"
    );
    assert!(
        lines[2].trim().starts_with("FEAT"),
        "and contributes no phase rows: {frame}"
    );
    assert!(
        error_text(&bench, &section, 100).contains(&"graph missing".to_owned()),
        "the tail is in `theme.error`: {frame}"
    );
    assert!(
        frame.contains("analysis · graph, no kind"),
        "the graph nobody points at is listed on its own: {frame}"
    );
}

/// A graph no kind names is listed after the kinds with its own phases under it — without it a
/// graph created here would be invisible the moment no kind pointed at it (D4).
#[tokio::test]
async fn an_unreferenced_graph_is_listed_after_the_kinds() {
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let mut snapshot = demo_catalogue(&demo()).await;
    let now = Utc::now();
    snapshot.projects[0].graphs.push(GraphEntry {
        graph: StepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_VULKAN),
            name: "orphan".to_owned(),
            description: String::new(),
            is_override: false,
            revision: 0,
            target_id: None,
            created_at: now,
            updated_at: now,
        },
        nodes: Vec::new(),
        edges: Vec::new(),
    });
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();

    let frame = bench.render_section(&section, 100);
    let last = frame
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .expect("the tree has rows");
    assert_eq!(
        last.trim(),
        "orphan · graph, no kind",
        "the unreferenced graph is the last row: {frame}"
    );
}

/// `r` re-reads the scope and `Esc` clears whatever the last reply said (T2 keys).
#[tokio::test]
async fn r_reloads_and_esc_clears_the_notice() {
    let (bench, mut section, _) = bench_with_demo().await;

    bench.key(&mut section, "r");
    let asked = bench.drained();
    let [Action::Store(StoreRequest::Catalogue(scope))] = asked.as_slice() else {
        panic!("`r` asks for the scope's catalogue, once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await);

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "update_kind",
            message: "nope".to_owned(),
        },
    );
    assert!(bench.render_section(&section, 100).contains("nope"));

    bench.key(&mut section, "esc");
    assert!(!bench.render_section(&section, 100).contains("nope"));
}

/// A scope change drops what belongs to the other workspace — the editor included, because its
/// compare-and-set token is the other workspace's — and keeps the notice, which is often the
/// *consequence* of the switch (B-12).
#[tokio::test]
async fn a_scope_change_drops_the_editor_and_keeps_the_notice() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    assert!(section.captures_input());
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "update_kind",
            message: "nope".to_owned(),
        },
    );
    let other = Scope {
        workspace_id: WorkspaceId::new(),
        project_ids: vec![ProjectId::new()],
    };

    section.on_scope_change(&other);

    assert!(!section.captures_input(), "the editor did not survive it");
    let wanted = section.wants_requests(&other);
    let [StoreRequest::Catalogue(scope)] = wanted.as_slice() else {
        panic!("the read the section wants is the new scope's, whole (D2): {wanted:?}");
    };
    assert_eq!(*scope, other);
    let frame = bench.render_section(&section, 100);
    assert!(!frame.contains("vulkan-tutorials"), "{frame}");
    assert!(frame.contains("nope"), "the notice survives: {frame}");
}

// -------------------------------------------------------------------------------------------
// The phase editor's `persona` field (MOD-26 M2 D23, OQ-11): typed like every other field, blank
// for none, resolved against the catalogue's persona list before anything is sent.
// -------------------------------------------------------------------------------------------

/// A bench over the demo world with vulkan `analysis/research` bound to `persona` (or left unbound
/// for `None`), the catalogue read back through the worker and delivered to a fresh section.
async fn bench_with_bound(
    persona: Option<PersonaId>,
) -> (SectionBench, KindsSection, CatalogueSnapshot) {
    let store = MemStore::demo();
    let research = store
        .phases(ids::GRAPH_VULKAN_ANA)
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|phase| phase.name == "research")
        .expect("the analysis graph's `research`");
    let outcome = store
        .update_phase(
            research.id,
            research.updated_at,
            PhasePatch {
                persona: Some(persona),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the binding is written");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "against the row's own token: {outcome:?}"
    );
    let snapshot = catalogue(
        serve(
            &Backend::memory(store),
            &StoreRequest::Catalogue(vulkan_scope()),
        )
        .await,
    );
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    (bench, section, snapshot)
}

/// A binding to an id the loaded list does not know — a persona created after the catalogue was
/// read — prints as the id (D23). Editing it is the graph editor's (MOD-141 D14).
#[tokio::test]
async fn an_id_the_list_does_not_know_prints_as_the_id() {
    let unknown = PersonaId::new();
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let mut snapshot = demo_catalogue(&demo()).await;
    snapshot.projects[0]
        .graphs
        .iter_mut()
        .find(|entry| entry.graph.id == ids::GRAPH_VULKAN_ANA)
        .expect("the analysis graph")
        .nodes[0]
        .phase
        .persona_id = Some(unknown);
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();

    let frame = bench.render_section(&section, 160);
    let line = frame
        .lines()
        .find(|line| line.contains(". research "))
        .unwrap_or_else(|| panic!("the research row: {frame}"));
    assert!(
        line.trim_end()
            .ends_with(&format!(" \u{b7} persona {unknown}")),
        "an id the list does not know prints as the id: {line}"
    );
}

/// A bound phase's row ends with its persona's name; an unbound one's is exactly what it was
/// (D23, I-12).
#[tokio::test]
async fn a_bound_phase_line_names_its_persona() {
    let (bench, section, _) = bench_with_bound(Some(ids::PERSONA_REVIEWER)).await;

    let frame = bench.render_section(&section, 100);
    let research = frame
        .lines()
        .find(|line| line.contains(". research "))
        .unwrap_or_else(|| panic!("the research row: {frame}"));
    assert!(
        research
            .trim_end()
            .ends_with(" \u{b7} budget inherited \u{b7} persona reviewer"),
        "the bound row names its persona last: {research}"
    );
    let verdict = frame
        .lines()
        .find(|line| line.contains(". verdict "))
        .unwrap_or_else(|| panic!("the verdict row: {frame}"));
    assert!(
        !verdict.contains("persona"),
        "an unbound row says nothing of personas: {verdict}"
    );
    insta::assert_snapshot!("phase_persona", frame);
}

/// `d` on a kind asks once and writes nothing until `y` (D11).
///
/// One confirmation and not PRD D13's two: a kind any item holds cannot be deleted at all, so the
/// destructive case the typed slug exists for does not arise here.
#[tokio::test]
async fn d_on_a_kind_asks_once() {
    let (bench, mut section, _) = bench_with_demo().await;
    // project, ANA, its two phases, FEAT.
    for _ in 0..4 {
        bench.key(&mut section, "j");
    }

    bench.key(&mut section, "d");

    assert!(bench.drained().is_empty(), "the question is not a write");
    assert!(section.captures_input(), "and it is modal while it is up");
    let frame = bench.render_section(&section, 100);
    assert!(
        error_text(&bench, &section, 100).contains(
            &"delete kind feature (FEAT)? a kind any item uses is refused. y delete \u{b7} n/Esc \
              stop"
                .to_owned()
        ),
        "the question names the kind and what the store will refuse: {frame}"
    );
    insta::assert_snapshot!("delete_ask", frame);
}

/// `y` sends the delete, and a kind an item holds comes back refused in the seam's own words
/// (D11, F-7) — the section neither counts the items nor phrases the refusal.
#[tokio::test]
async fn y_sends_delete_kind_and_a_refusal_is_the_seams_sentence() {
    let (bench, mut section, _) = bench_with_demo().await;
    for _ in 0..4 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "d");

    bench.key(&mut section, "y");

    let asked = bench.drained();
    let [Action::Store(StoreRequest::DeleteKind { scope, id })] = asked.as_slice() else {
        panic!("`y` deletes once: {asked:?}");
    };
    assert_eq!(*scope, bench_scope().await);
    assert_eq!(*id, ids::KIND_VULKAN_FEAT);
    let waiting = bench.render_section(&section, 100);
    assert!(
        waiting.contains("deleting the kind\u{2026}"),
        "the delete in flight reads in words: {waiting}"
    );
    assert!(!waiting.contains("delete_kind"), "{waiting}");

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "delete_kind",
            message: item_kind_is_held("FEAT", 1),
        },
    );

    assert!(!section.captures_input(), "the question has been answered");
    assert!(
        error_text(&bench, &section, 100).contains(&"item_kind FEAT is held by 1 items".to_owned()),
        "the seam's sentence reaches the user untouched"
    );
}

/// A kind that is gone reports what happened to the mirror with it (D12): the Backlog must not
/// keep offering a kind no row answers for.
#[tokio::test]
async fn a_kind_delete_reports_the_mirror() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "d");
    bench.key(&mut section, "y");
    let _ = bench.drained();

    let mut after = snapshot.clone();
    after.projects[0]
        .kinds
        .retain(|k| k.id != ids::KIND_VULKAN_ANA);
    bench.reply(
        &mut section,
        &StoreReply::KindDeleted {
            mirror: MirrorAfterDelete::Rebuilt,
            catalogue: Box::new(after),
        },
    );

    assert!(!section.captures_input(), "back to the tree");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("deleted kind `ANA`; mirror rebuilt"),
        "the notice says what went and what was rebuilt: {frame}"
    );
    assert!(
        !frame.contains("ANA  analysis"),
        "the kind is gone: {frame}"
    );
    assert!(
        frame.contains("analysis \u{b7} graph, no kind"),
        "and its graph is now the one nothing points at (D4, D5): {frame}"
    );
}

/// `d` elsewhere says where deletes live: graphs have no seam method at all (D5), steps are deleted
/// in the graph editor (MOD-141 D14), and projects belong to the hierarchy section (B-13).
#[tokio::test]
async fn d_on_a_phase_or_graph_is_refused() {
    let (bench, mut section) = bench_with_unreferenced_analysis().await;

    bench.key(&mut section, "d");
    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).contains(&"projects are edited in Hierarchy".to_owned())
    );

    cursor_to(&bench, &mut section, "analysis \u{b7} graph, no kind");
    bench.key(&mut section, "d");
    assert!(bench.drained().is_empty());
    assert!(
        error_text(&bench, &section, 100).contains(&"graphs are not deleted here".to_owned()),
        "a graph row says so in the section's own words"
    );

    cursor_to(&bench, &mut section, ". verdict ");
    bench.key(&mut section, "d");
    assert!(bench.drained().is_empty());
    assert!(!section.captures_input(), "no question is asked");
    assert!(
        error_text(&bench, &section, 100).contains(
            &"steps are added and deleted in the graph editor: Enter opens it".to_owned()
        ),
        "a phase row points at the graph editor"
    );
}

/// MOD-80 review L1: the Kinds cursor row is drawn in `theme.selected`, as Connection's is, and a
/// kind whose graph is missing is one block too, its `graph missing` tail included.
#[tokio::test]
async fn the_cursor_row_is_drawn_selected() {
    let (bench, mut section, _) = bench_with_demo().await;
    let on_project = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(on_project.len(), 1, "{on_project:?}");
    bench.key(&mut section, "j");
    let on_kind = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(on_kind.len(), 1, "{on_kind:?}");
    assert_eq!(
        on_kind[0].0,
        on_project[0].0 + 1,
        "the cursor moved one row"
    );
    assert!(on_kind[0].1.trim_start().starts_with("ANA"), "{on_kind:?}");

    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let mut snapshot = demo_catalogue(&demo()).await;
    snapshot.projects[0].kinds[0].default_graph_id = StepGraphId::new();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();
    bench.key(&mut section, "j");
    let missing = selected_rows(&drawn(&bench, &section, 100));
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert_eq!(missing[0].1.trim(), "ANA  analysis \u{b7} graph missing");
}

// -------------------------------------------------------------------------------------------
// MOD-67 M3 (lane L-C): Browse dispatches through `views::KINDS_BROWSE`, so a chord matches with
// its modifiers, and every mode resolves through its own stack.
// -------------------------------------------------------------------------------------------

/// ANA-26 §2.6 defect 1 (MOD-67 D14): `ctrl-d` on a kind is not `d`. It used to open the delete
/// question, because Browse matched `key.code` alone; the other browse letters with `CONTROL`
/// held open or send nothing either.
#[tokio::test]
async fn ctrl_d_in_browse_opens_no_delete_question() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");

    assert_eq!(bench.key(&mut section, "ctrl-d"), Handled::Pass);
    assert!(!section.captures_input(), "no question was opened");
    assert!(
        !bench
            .render_section(&section, 100)
            .contains("a kind any item uses is refused"),
        "no question on screen"
    );

    for chord in ["ctrl-n", "ctrl-g", "ctrl-o", "ctrl-e", "ctrl-r"] {
        assert_eq!(bench.key(&mut section, chord), Handled::Pass, "{chord}");
        assert!(!section.captures_input(), "{chord} opened nothing");
        assert!(bench.drained().is_empty(), "{chord} asked nothing");
    }
}

/// MOD-67 D5: an `ALT` chord is not an answer. `alt-y` at the delete question used to send the
/// delete (only `CONTROL` was carved out); now it is swallowed and the question stays.
#[tokio::test]
async fn alt_y_does_not_answer_the_delete_question() {
    let (bench, mut section, _) = bench_with_demo().await;
    for _ in 0..4 {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "d");

    bench.key(&mut section, "alt-y");
    assert!(bench.drained().is_empty(), "`alt-y` deleted nothing");
    assert!(section.captures_input(), "the question is still up");
    assert_eq!(bench.key(&mut section, "q"), Handled::Consumed, "and modal");
    assert_eq!(
        bench.key(&mut section, "ctrl-c"),
        Handled::Pass,
        "`ctrl-c` passes"
    );
}

/// MOD-67 M3 `VIEW_DEFAULTS`: the editor moves its focus on `Down` and `Up` as on `Tab` and
/// `Shift+Tab`.
#[tokio::test]
async fn the_editor_moves_focus_on_down_and_up() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "n");

    assert_eq!(bench.key(&mut section, "down"), Handled::Consumed);
    type_at(&bench, &mut section, "docs");
    assert_eq!(bench.key(&mut section, "up"), Handled::Consumed);
    type_at(&bench, &mut section, "DOC");

    let frame = bench.render_section(&section, 100);
    assert_eq!(
        field_value(&frame, "prefix").as_deref(),
        Some("DOC"),
        "{frame}"
    );
    assert_eq!(
        field_value(&frame, "name").as_deref(),
        Some("docs"),
        "{frame}"
    );
}

/// MOD-67 D14, a second rebinding: `[settings.kinds] graph = "G"` opens the graph editor on `G`,
/// leaves `g` inert, and the hint row follows.
#[tokio::test]
async fn a_rebound_graph_acts_on_its_new_chord_and_the_hint_follows() {
    let keys = htui::keys::load_str("version = 1\n[settings.kinds]\ngraph = \"G\"\n")
        .expect("the key file loads");
    let (bench, mut section, _) = bench_with_demo().await;
    let bench = bench.with_keys(keys);
    bench.key(&mut section, "j");

    assert!(
        bench
            .key_hint(&section)
            .contains("e edit \u{b7} G graph \u{b7} Enter graph editor \u{b7} d delete kind"),
        "{}",
        bench.key_hint(&section)
    );
    assert_eq!(bench.key(&mut section, "g"), Handled::Pass);
    assert!(!section.captures_input(), "`g` is unbound now");
    assert_eq!(bench.key(&mut section, "G"), Handled::Consumed);
    assert_eq!(
        field_value(&bench.render_section(&section, 100), "name").as_deref(),
        Some("analysis"),
        "`G` opened the kind's graph"
    );
}

// -------------------------------------------------------------------------------------------
// MOD-115 M3 (lane L-kinds): the section on the kit. The tree is a `kit::list`, the editor a
// `kit::form`, the notices `kit::text` lines and the empty states `kit::empty` with a next
// step; every hint and every sentence that names a key reads it from the keys in force.
// -------------------------------------------------------------------------------------------

/// `field.submit` and `field.cancel` moved (MOD-115 M3 C6): the editor's `Enter` and `Esc`.
const FIELD_REBOUND: &str = "version = 2\n[field]\nsubmit = [\"ctrl-t\"]\ncancel = [\"ctrl-o\"]\n";

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

/// One section drawn into a `width`x`height` buffer.
fn drawn_at(
    bench: &SectionBench,
    section: &dyn SettingsSection,
    width: u16,
    height: u16,
) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, height),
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

/// The editor's hint names the field's own keys through the editor's stack (MD-A, C6): `Enter
/// save · Esc cancel` under the compiled keys, the rebound chords once `[field]` moves them.
#[tokio::test]
async fn the_editor_hint_names_the_field_keys_in_force() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    let hint = bench.key_hint(&section);
    assert!(
        hint.contains("Tab/Shift+Tab field \u{b7} Enter save \u{b7} Esc cancel"),
        "{hint}"
    );

    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    let hint = bench.key_hint(&section);
    assert!(hint.contains("Ctrl+t save \u{b7} Ctrl+o cancel"), "{hint}");
    assert!(!hint.contains("Enter"), "no literal key is left: {hint}");
}

/// A compare-and-set miss under an open editor names the key that retries as the editor's stack
/// binds it (MD-A, D-5): `Enter` under the compiled keys, the rebound chord otherwise.
#[tokio::test]
async fn a_stale_reply_names_the_retry_key_in_force() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    let bench = bench.with_keys(rebound(FIELD_REBOUND));
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "enter");
    let _ = bench.drained();

    bench.reply(
        &mut section,
        &StoreReply::CatalogueStale(Box::new(snapshot)),
    );

    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.iter().any(|line| line
            == "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+t retries against \
                the current row"),
        "{flagged:?}"
    );
}

/// MOD-83: a phase row reads its gate, inputs and budget as words, not as column values.
#[tokio::test]
async fn a_phase_row_reads_its_gate_inputs_and_budget_in_words() {
    let (bench, section, _) = bench_with_demo().await;
    let frame = bench.render_section(&section, 100);
    let row = |name: &str| -> String {
        frame
            .lines()
            .find(|line| line.contains(&format!(". {name} ")))
            .unwrap_or_else(|| panic!("the {name} row: {frame}"))
            .trim()
            .to_owned()
    };
    assert_eq!(
        row("research"),
        "0. research \u{b7} template research \u{b7} soft gate \u{b7} no inputs \u{b7} budget \
         inherited"
    );
    assert_eq!(
        row("verdict"),
        "1. verdict \u{b7} template verdict \u{b7} hard gate \u{b7} inputs research \u{b7} \
         budget inherited"
    );
    assert!(
        frame.contains("inputs plan, review"),
        "a list of inputs reads as one: {frame}"
    );
    // `budget inherited` (MOD-115 M3 L-kinds deviation from §5.4's `inherits the budget`): three
    // cells shorter, so a bound phase's persona still fits a 100-column row. The raw column read
    // `budget inherit` followed by a separator.
    for raw in ["gate soft", "gate hard", "in none", "budget inherit "] {
        assert!(!frame.contains(raw), "`{raw}` is gone: {frame}");
    }
}

/// MOD-83: the read-only line under the selected phase names its columns in words and shows the
/// gate, isolation and command queue through their labels (D15 kept: MOD-4 still owns them).
#[tokio::test]
async fn the_read_only_line_names_its_columns_in_words() {
    let (bench, mut section, mut snapshot) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "j");
    let frame = bench.render_section(&section, 100);
    assert!(
        flat(&frame).contains(
            "fan-out 1 \u{b7} gate: always \u{b7} isolation: project default \u{b7} commands: \
             queued when fanned out \u{b7} verify: none \u{b7} retries 1 \u{b7} output: research \
             \u{b7} template: latest"
        ),
        "{frame}"
    );
    for raw in [
        "fan_out",
        "command_queue",
        "verify_command",
        "retry_limit",
        "output_kind",
        "template_version",
    ] {
        assert!(!frame.contains(raw), "`{raw}` is not on screen: {frame}");
    }

    let phase = &mut snapshot.projects[0]
        .graphs
        .iter_mut()
        .find(|entry| entry.graph.id == ids::GRAPH_VULKAN_ANA)
        .expect("the analysis graph")
        .nodes
        .get_mut(0)
        .expect("research")
        .phase;
    phase.isolation = Some(Isolation::Local);
    phase.template_version = Some(3);
    phase.verify_command = Some("cargo test".to_owned());
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let frame = flat(&bench.render_section(&section, 100));
    for words in [
        "isolation: none (local tree)",
        "verify: cargo test",
        "template: v3",
    ] {
        assert!(frame.contains(words), "`{words}`: {frame}");
    }
}

/// MOD-85: in the editor the accent marks the focused row's gutter and the tree's cursor, and
/// nothing else: no label is drawn in it.
#[tokio::test]
async fn the_editor_marks_its_focused_row_and_no_label_takes_the_accent() {
    let (bench, mut section, _) = bench_with_demo().await;
    bench.key(&mut section, "j");
    bench.key(&mut section, "e");
    bench.key(&mut section, "tab");
    let frame = bench.render_section(&section, 100);
    let name = u16::try_from(field_line(&frame, "name").expect("a `name` row")).expect("a row");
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
        accented.contains(&(0, name)),
        "the focused field is marked: {accented:?} {frame}"
    );
    assert_eq!(
        accented.len(),
        2,
        "that field and the tree's cursor: {accented:?}"
    );
}

/// The empty states say what is missing and what to do next (MOD-115 audit item 2).
#[tokio::test]
async fn the_empty_states_carry_a_next_step() {
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no workspace: nothing to list"), "{frame}");
    assert!(frame.contains("r reads the catalogue again"), "{frame}");

    let mut snapshot = demo_catalogue(&demo()).await;
    snapshot.projects.clear();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains("no project in scope"), "{frame}");
    assert!(
        frame.contains("Settings \u{203a} Hierarchy adds a project"),
        "{frame}"
    );

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "catalogue",
            message: "store unreachable".to_owned(),
        },
    );
    let flagged = error_text(&bench, &section, 100);
    assert!(
        flagged.contains(&"catalogue unavailable: store unreachable".to_owned()),
        "the refusal is an error: {flagged:?}"
    );
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("r asks again once the store answers"),
        "{frame}"
    );
}

/// The section reports its scroll for the Settings pane's scrollbar (MOD-115 M3 D-11): the
/// tree's rows and the first one drawn, the cursor kept on screen.
#[tokio::test]
async fn the_section_reports_its_scroll_for_the_pane() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        None,
        "nothing is drawn yet"
    );
    let rows = 1 + snapshot.projects[0]
        .kinds
        .iter()
        .map(|kind| {
            1 + snapshot.projects[0]
                .graph(kind.default_graph_id)
                .map_or(0, |entry| entry.nodes.len())
        })
        .sum::<usize>();

    // The tree's own rows (RV1 M2): the notice line under it is not padded in.
    let _ = drawn_at(&bench, &section, 100, 10);
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((rows, 0))
    );
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert_eq!(tree.height, 9, "the rows above the notice line");

    // The last kind, `TOOL`, with its three phases under it: a kind row has no detail line.
    let tool = rows - 4;
    for _ in 0..tool {
        bench.key(&mut section, "j");
    }
    let buffer = drawn_at(&bench, &section, 100, 10);
    // Nine rows above the notice line; the cursor's is the last of them.
    assert_eq!(
        section.scroll().map(|span| (span.total, span.offset)),
        Some((rows, tool - 8))
    );
    let last: String = (0..100).map(|x| buffer[(x, 8)].symbol()).collect();
    assert!(
        last.starts_with('\u{258c}') && last.contains("TOOL"),
        "the cursor is on screen: {last}"
    );
}

/// The demo tree's line count: the project row, then each kind's row and its graph's phases.
fn tree_lines(snapshot: &CatalogueSnapshot) -> usize {
    1 + snapshot.projects[0]
        .kinds
        .iter()
        .map(|kind| {
            1 + snapshot.projects[0]
                .graph(kind.default_graph_id)
                .map_or(0, |entry| entry.nodes.len())
        })
        .sum::<usize>()
}

/// One section drawn inside a kit pane as the Settings tab draws it (MOD-115 M3 C3, D-11): the
/// section into the pane's inner rect first, then the frame with the section's scroll as its bar.
fn framed_at(
    bench: &SectionBench,
    section: &dyn SettingsSection,
    width: u16,
    height: u16,
) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, height),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    let theme = Theme::default();
    terminal
        .draw(|frame| {
            let area = frame.area();
            section.render(frame, Pane::inner(area), &ctx);
            let mut pane = Pane::new(section.title());
            if let Some(span) = section.scroll() {
                pane = pane.scroll(span);
            }
            let _ = pane.render(frame, area, &theme);
        })
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// The rows of the right border the scrollbar's thumb (`┃`) is drawn on.
fn thumb_rows(buffer: &Buffer) -> Vec<u16> {
    let x = buffer.area.width - 1;
    (0..buffer.area.height)
        .filter(|y| buffer[(x, *y)].symbol() == "\u{2503}")
        .collect()
}

/// MOD-115 M3 D-11, RV1 M2: the pane measures its bar against the rows the section says it
/// scrolls, the tree's. A thumb shows exactly when a tree row is hidden: the notice line, and an
/// open editor, are rows under the tree it cannot use.
#[tokio::test]
async fn the_pane_draws_a_thumb_exactly_when_a_tree_row_is_hidden() {
    let (bench, mut section, snapshot) = bench_with_demo().await;
    let rows = tree_lines(&snapshot);
    // The borders, the tree, the notice line: every tree row fits.
    let height = u16::try_from(rows + 3).expect("a small tree");
    let fits = framed_at(&bench, &section, 100, height);
    assert!(thumb_rows(&fits).is_empty(), "nothing is hidden, no bar");

    // One row less: the last phase is off screen, and the bar says so.
    let cut = framed_at(&bench, &section, 100, height - 1);
    assert!(!thumb_rows(&cut).is_empty(), "a hidden row shows a thumb");

    // An editor under the tree, opened on the last phase (`N`, a new graph: MOD-141 D14 took the
    // phase editor into the graph editor): the tree scrolls to its end, the thumb with it.
    for _ in 1..rows {
        bench.key(&mut section, "j");
    }
    bench.key(&mut section, "N");
    assert!(section.captures_input(), "the graph form is open");
    let editing = framed_at(&bench, &section, 100, height);
    let thumb = thumb_rows(&editing);
    assert!(!thumb.is_empty(), "the form hides tree rows");
    // RV1 M2: beside the tree's rows only, never the editor's under them.
    let tree = section
        .scroll()
        .and_then(|span| span.rows)
        .expect("the tree's rows");
    assert!(
        tree.bottom() < height - 1,
        "the editor takes rows: {tree:?}"
    );
    assert_eq!(
        thumb.last(),
        Some(&(tree.bottom() - 1)),
        "scrolled to the end, the thumb sits beside the tree's last row: {thumb:?}"
    );
    assert!(
        thumb.iter().all(|y| (tree.y..tree.bottom()).contains(y)),
        "{thumb:?}"
    );
}

/// MOD-81: the section at 80 columns, through the shell.
#[tokio::test]
async fn the_section_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo())
        .size(80, 24)
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(AgentsSection::new()),
            Box::new(HierarchySection::new()),
            Box::new(KindsSection::new()),
        ])));
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("soft gate"), "{frame}");
    assert!(
        frame.contains('\u{2503}'),
        "the tree overflows the pane, so the pane shows a thumb: {frame}"
    );
    insta::assert_snapshot!("demo_80", frame);
}
