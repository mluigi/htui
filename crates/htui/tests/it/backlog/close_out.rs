//! The `close_out` topic of `backlog`.

use super::*;

impl Clock for Fixed {
    fn now(&self) -> DateTime<Utc> {
        demo_at(23, 9)
    }
}

impl StepAuthor for Author {
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument> {
        Some(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: format!("{} of attempt {}", phase.output_kind, step.attempt),
            body: "What the step found.\n\nThree sources agree; one does not.".to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: demo_at(23, 9),
        })
    }
}

/// D168, D201: `x` on a parked step opens a note that takes every letter, including the ones the
/// list moves on.
#[tokio::test]
async fn x_note_letters_do_not_move_the_list() {
    let mut harness = parked().await;
    harness.key("x");
    type_text(&mut harness, "jkgGlh[]q1");
    harness.drive().await;
    let frame = harness.render();
    assert!(on_item(&frame, "ANA-2"), "the list did not move:\n{frame}");
    assert!(
        frame.contains("jkgGlh[]q1"),
        "every letter is in the note, and the Runs pane is still the one shown:\n{frame}"
    );
    assert!(!harness.app().should_quit, "`q` was typed, not obeyed");
}

#[tokio::test]
async fn the_reject_note_renders_under_the_parked_run() {
    let mut harness = parked().await;
    harness.key("x");
    type_text(&mut harness, "needs work");
    harness.drive().await;
    insta::assert_snapshot!("runs_reject_note", harness.render());
}

/// D173: `o` on the parked step opens the document it produced, over the pane, read-only.
#[tokio::test]
async fn o_shows_the_step_s_document_read_only() {
    let mut harness = parked().await;
    harness.key("o");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("What the step found."),
        "the body is shown:\n{frame}"
    );
    insta::assert_snapshot!("runs_artifact", frame);

    harness.key("esc");
    assert!(
        harness.render().contains("research"),
        "`Esc` is back on the list"
    );
}

/// D167: `C` on a `done` item with no live run counts what the close-out writes, then asks for
/// the item's key typed back.
#[tokio::test]
async fn the_close_out_counts_then_asks_for_the_key() {
    let adapter = FakeAdapter::new();
    let mut harness = driving(MemStore::demo(), &adapter).await;
    sub_tab(&mut harness, 1);
    assert!(
        on_item(&harness.render(), "ANA-1"),
        "the arrival row is htui `ANA-1`"
    );
    harness.key("C");
    harness.drive().await;
    let warn = harness.render();
    assert!(warn.contains("close ANA-1"), "the counts line:\n{warn}");
    insta::assert_snapshot!("runs_closeout_warn", warn);

    harness.key("y");
    type_text(&mut harness, "ANA");
    harness.drive().await;
    let typed = harness.render();
    assert!(typed.contains("type ANA-1 to close it:"), "{typed}");
    // What is typed is on its own row in the question (MOD-115 M4 L-runs, MOD-81).
    assert!(
        typed
            .lines()
            .any(|row| row.split('\u{2502}').any(|cell| cell.trim() == "ANA")),
        "{typed}"
    );
    assert!(
        on_item(&typed, "ANA-1"),
        "`A`, `N` and `A` are typed, not bound"
    );
    insta::assert_snapshot!("runs_closeout_typed", typed);
    assert_eq!(harness.app().status, None);
    for frame in [&warn, &typed] {
        assert_dialog_rows_are_clear(frame);
    }
}

/// Review L7: every row the close-out dialog spans holds the box alone across the detail pane:
/// no run row shows through beside it.
fn assert_dialog_rows_are_clear(frame: &str) {
    let lines: Vec<&str> = frame.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains("\u{256d} Close out"))
        .unwrap_or_else(|| panic!("the dialog is drawn:\n{frame}"));
    let bottom = top
        + lines[top..]
            .iter()
            .position(|line| line.contains("\u{2570} "))
            .unwrap_or_else(|| panic!("the dialog's bottom border:\n{frame}"));
    for line in &lines[top..=bottom] {
        let (_, detail) = line
            .split_once("\u{2502}\u{2502}")
            .unwrap_or_else(|| panic!("the detail pane on {line:?}:\n{frame}"));
        let inside = detail.strip_suffix('\u{2502}').unwrap_or(detail).trim();
        let edges = ['\u{256d}', '\u{2570}', '\u{2502}', '\u{256e}', '\u{256f}'];
        assert!(
            inside.starts_with(edges) && inside.ends_with(edges),
            "the box alone on {line:?}:\n{frame}"
        );
    }
}

/// MOD-135 M2: htui `ANA-1` on the Runs pane over a demo store with a run runtime, its close-out
/// checklist up (`C`), and the store to read back.
async fn ana_1_checklist() -> (Harness, MemStore) {
    ana_1_checklist_over(MemStore::demo()).await
}

/// [`ana_1_checklist`] over `store`.
async fn ana_1_checklist_over(store: MemStore) -> (Harness, MemStore) {
    let adapter = FakeAdapter::new();
    let mut harness = driving(store.clone(), &adapter).await;
    sub_tab(&mut harness, 1);
    assert!(
        on_item(&harness.render(), "ANA-1"),
        "the arrival row is htui `ANA-1`"
    );
    harness.key("C");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("R-ENT-1 addresses v1\u{2192}v2: leave"),
        "the demo's suspect citation is a row, on `leave`:\n{frame}"
    );
    (harness, store)
}

/// MOD-135 M3: [`ana_1_checklist`] with a pending follow-up draft, an htui `FEAT` titled
/// "Retry the landing" proposed by `ANA-1`'s research step before `C` reads the preview.
async fn ana_1_checklist_with_draft() -> (Harness, MemStore, Draft) {
    let store = MemStore::demo();
    let draft = DraftStore::propose_draft(
        &store,
        StepFence::Unleased,
        NewDraft {
            id: DraftId::new(),
            step: ids::STEP_R3_RESEARCH_A,
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "Retry the landing".to_owned(),
            body: String::new(),
        },
    )
    .await
    .expect("the draft is proposed");
    let (mut harness, store) = ana_1_checklist_over(store).await;
    let frame = harness.render();
    assert!(
        frame.contains(&format!("{}: leave", draft.reference())),
        "the draft is a follow-up row, on `leave`:\n{frame}"
    );
    (harness, store, draft)
}

/// `draft` as the store holds it now.
async fn draft_now(store: &MemStore, draft: &Draft) -> Draft {
    DraftStore::draft(store, draft.id)
        .await
        .expect("the memory store never fails")
        .expect("the draft is never deleted")
}

/// `ANA-1`'s live citation of `R-ENT-1`: whether it is suspect, and its stamp.
async fn ent_1_citation(store: &MemStore) -> (bool, i32) {
    let citations = store
        .item_requirements(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails");
    let citation = citations
        .iter()
        .find(|citation| citation.requirement.id == ids::REQ_ENT_1)
        .expect("ANA-1 cites R-ENT-1");
    (citation.suspect, citation.requirement_version)
}

/// `ANA-1`'s status and resolution now.
async fn ana_1_state(store: &MemStore) -> (Status, Option<Resolution>) {
    let item = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the fixture holds ANA-1");
    (item.status, item.resolution)
}

/// MOD-135 M2 D5: `j` to the citation, Space to re-confirm it, `y` and the key typed back: the
/// item closes and the citation is re-stamped in the same write.
#[tokio::test]
async fn the_close_out_reconfirms_a_suspect_citation() {
    let (mut harness, store) = ana_1_checklist().await;
    harness.key("j");
    harness.key("space");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("R-ENT-1 addresses v1\u{2192}v2: re-confirm"),
        "{frame}"
    );
    harness.key("y");
    harness.drive().await;
    let typed = harness.render();
    assert!(typed.contains("re-confirms 1 citation"), "{typed}");
    type_text(&mut harness, "ANA-1");
    harness.key("enter");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    assert_eq!(
        ana_1_state(&store).await,
        (Status::Closed, Some(Resolution::Done))
    );
    assert_eq!(ent_1_citation(&store).await, (false, 2), "re-stamped at v2");
}

/// MOD-135 M3 D2, D8: `j` twice (past `R-ENT-1`) to the follow-up, Space to accept it, `y` and
/// the key typed back: the item closes, the draft is accepted, and its item is minted as
/// proposed with an `origin` link to `ANA-1`.
#[tokio::test]
async fn the_close_out_creates_an_accepted_follow_up() {
    let (mut harness, store, draft) = ana_1_checklist_with_draft().await;
    harness.key("j");
    harness.key("j");
    harness.key("space");
    harness.drive().await;
    let frame = harness.render();
    assert!(frame.contains("follow-ups:"), "{frame}");
    assert!(
        frame.contains(&format!("{}: accept", draft.reference())),
        "{frame}"
    );
    insta::assert_snapshot!("runs_closeout_follow_up", frame);
    harness.key("y");
    harness.drive().await;
    let typed = harness.render();
    // The modal wraps the summary: `creates 1` ends a line, `follow-up` starts the next.
    assert!(typed.contains("creates 1"), "{typed}");
    type_text(&mut harness, "ANA-1");
    harness.key("enter");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    assert_eq!(ana_1_state(&store).await.0, Status::Closed);
    let decided = draft_now(&store, &draft).await;
    assert_eq!(decided.status, DraftStatus::Accepted);
    assert_eq!(
        decided.decided_by,
        Some(ids::USER),
        "the person accepted it"
    );
    let minted = decided.item_id.expect("the acceptance names its item");
    let item = store
        .item(minted)
        .await
        .expect("the memory store never fails")
        .expect("the follow-up is an item");
    assert_eq!(item.title, "Retry the landing");
    assert_eq!(item.project_id, ids::PROJECT_HTUI);
    assert_eq!(item.kind_id, ids::KIND_HTUI_FEAT);
    assert!(item.key.starts_with("FEAT-"), "{}", item.key);
    let links = store
        .links(minted, 1)
        .await
        .expect("the memory store never fails");
    assert!(
        links.edges.iter().any(|edge| edge.from_item_id == minted
            && edge.to_item_id == ids::HTUI_ANA_1
            && edge.kind == LinkKind::Origin),
        "{links:?}"
    );
}

/// MOD-135 M3 D2 (R-ID-6): a follow-up left on `leave` is not written: the item closes, and the
/// draft stays pending on the waiting list.
#[tokio::test]
async fn a_left_follow_up_stays_pending() {
    let (mut harness, store, draft) = ana_1_checklist_with_draft().await;
    harness.key("y");
    harness.drive().await;
    let typed = harness.render();
    assert!(!typed.contains("creates"), "{typed}");
    type_text(&mut harness, "ANA-1");
    harness.key("enter");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    assert_eq!(ana_1_state(&store).await.0, Status::Closed);
    assert_eq!(draft_now(&store, &draft).await.status, DraftStatus::Pending);
    let pending = DraftStore::pending_drafts(
        &store,
        &Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        },
    )
    .await
    .expect("the memory store never fails");
    assert!(
        pending.iter().any(|row| row.draft == draft.reference()),
        "the waiting list still lists it: {pending:?}"
    );
}

/// MOD-135 M2 D4 (R-ID-6): a citation left on `leave` stays suspect after the close-out.
#[tokio::test]
async fn a_left_citation_stays_suspect() {
    let (mut harness, store) = ana_1_checklist().await;
    harness.key("y");
    type_text(&mut harness, "ANA-1");
    harness.key("enter");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    assert_eq!(ana_1_state(&store).await.0, Status::Closed);
    assert_eq!(ent_1_citation(&store).await, (true, 1), "still suspect");
}

/// MOD-135 M2 D6: the requirement is amended after the checklist was read, so the version the
/// person re-confirmed is stale: the close-out is refused with the store's sentence, the item
/// stays open and no summary is written.
#[tokio::test]
async fn a_stale_reconfirm_refuses_and_writes_nothing() {
    let (mut harness, store) = ana_1_checklist().await;
    let summaries = |heads: Vec<DocumentHead>| {
        heads
            .into_iter()
            .filter(|head| head.kind == "summary")
            .count()
    };
    let before = summaries(store.documents(ids::HTUI_ANA_1).await.expect("reads"));
    store
        .amend_requirement(
            ids::REQ_ENT_1,
            2,
            htui_core::model::RequirementPatch {
                body: Some("v3".to_owned()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
            },
            ids::HTUI_ANA_2,
        )
        .await
        .expect("the amend lands");
    harness.key("j");
    harness.key("space");
    harness.key("y");
    type_text(&mut harness, "ANA-1");
    harness.key("enter");
    harness.drive().await;
    let status = harness.app().status.clone().unwrap_or_default();
    assert!(
        status.starts_with("close_out: constraint violated: requirement R-ENT-1 is at version"),
        "{status}"
    );
    assert_eq!(
        ana_1_state(&store).await,
        (Status::Open, None),
        "still open"
    );
    assert_eq!(
        summaries(store.documents(ids::HTUI_ANA_1).await.expect("reads")),
        before,
        "no summary was written"
    );
    assert_eq!(
        ent_1_citation(&store).await,
        (true, 1),
        "nothing re-stamped"
    );
    assert!(
        !harness.render().contains("Close out"),
        "the refusal closes the close-out"
    );
}

/// MOD-39 plan P13 through the whole tab: the engine's preview starts an `open` item's picker on
/// `withdrawn`; `l`/`→` and `h`/`←`, which cycle the sub-tabs elsewhere, reach the Runs pane's
/// picker while it captures input; and the key typed back closes the item with the resolution
/// picked, not the default.
#[tokio::test]
async fn the_close_out_picker_takes_h_and_l_and_lands_the_pick() {
    let adapter = FakeAdapter::new();
    let store = MemStore::demo();
    let mut harness = driving(store.clone(), &adapter).await;
    for _ in 0..TO_ANA_2 {
        harness.key("j");
        harness.drive().await;
    }
    sub_tab(&mut harness, 1);
    harness.key("C");
    harness.drive().await;
    let warn = harness.render();
    assert!(
        warn.contains("close ANA-2 as withdrawn"),
        "an `open` item's picker starts on `withdrawn`:\n{warn}"
    );

    for (key, picked) in [
        ("l", "superseded"),
        ("right", "duplicate"),
        ("h", "superseded"),
        ("left", "withdrawn"),
        ("left", "rejected"),
    ] {
        harness.key(key);
        harness.drive().await;
        let frame = harness.render();
        assert!(
            frame.contains(&format!("close ANA-2 as {picked}")),
            "`{key}` picks `{picked}` and stays on the Runs pane:\n{frame}"
        );
    }

    harness.key("y");
    type_text(&mut harness, "ANA-2");
    harness.key("enter");
    harness.drive().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    let closed = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("the memory store never fails")
        .expect("the item exists");
    assert_eq!(
        (closed.status, closed.resolution),
        (Status::Closed, Some(Resolution::Rejected))
    );
}

/// D168, D182: a refused key shows the engine guard's own sentence and sends nothing: with no run
/// runtime here, an `Orch` request would put `no run runtime in this build` on the status line.
#[tokio::test]
async fn the_runs_pane_greys_a_key_with_the_guard_s_sentence() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, 1);
    past_the_rework_run(&mut harness);

    let verdicts = run_worker::actions(
        &Backend::memory(MemStore::demo()),
        ids::HTUI_FEAT_1,
        &LiveChats::default(),
    )
    .await
    .expect("the verdicts read");
    let sentence = verdicts.steps[&ids::STEP_PRD]
        .approve
        .clone()
        .expect_err("a `done` step cannot be approved");

    harness.key("a");
    harness.drive().await;
    assert_eq!(harness.app().status.as_deref(), Some(sentence.as_str()));
}
