//! A requirement draft reviewed on the Workspaces tab's requirements sub-tab (MOD-118 M4 T5,
//! `R-TUI-17`, `R-ID-6`), through a `Harness` over the demo world registered as the shell
//! registers it: the waiting list's `Enter` (or the sub-tab's) reveals the draft, the sub-tab opens
//! its review (M3's modal for a split, M1's form for an amend), and the review accepts or rejects
//! it.
//!
//! Each case proposes its drafts from a step of `htui` `FEAT-1`'s open run, opens Platform from the
//! Workspaces tab (`w`, three rows down, `o`) and lets the waiting list read the scope.
#![cfg(feature = "testkit")]

use chrono::TimeZone as _;
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, register_all};
use htui::testkit::Harness;
use htui::ui::overlay::WaitingList;
use htui::ui::tabs::WorkspacesTab;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    DraftId, DraftStatus, NewRequirementDraft, NewRequirementDraftPart, NewRunStep, Priority,
    ProjectId, RequirementAreaId, RequirementDraftOp, RequirementFilter, RequirementId, StepId,
    StepRole, StoredRequirementDraft,
};
use htui_core::store::{DraftStore as _, MemStore, ReadStore as _, StepFence, WriteStore as _};

/// A proposed draft's part.
fn part(area: RequirementAreaId, body: &str) -> NewRequirementDraftPart {
    NewRequirementDraftPart {
        area_id: area,
        body: body.to_owned(),
        rationale: "Because a session can wait.".to_owned(),
        priority: Priority::Must,
    }
}

/// A draft of `op` under `project`, from `step`.
fn draft(
    step: StepId,
    op: RequirementDraftOp,
    project: ProjectId,
    target: RequirementId,
) -> NewRequirementDraft {
    NewRequirementDraft {
        id: DraftId::new(),
        op,
        project_id: project,
        target_id: Some(target),
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why: "The agent explains why.".to_owned(),
        parts: Vec::new(),
        step,
    }
}

/// The demo world with two pending requirement drafts: a split of `W-PLT-1` into `agy`'s `DRV` and
/// `htui`'s `ENT`, and an amend of `R-ENT-1`'s body.
async fn world() -> (MemStore, StoredRequirementDraft, StoredRequirementDraft) {
    let store = MemStore::demo();
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_4,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step lands")
        .id;
    let mut split = draft(
        step,
        RequirementDraftOp::Split,
        ids::PROJECT_SCOPE_PLATFORM,
        ids::REQ_PLT_1,
    );
    split.parts = vec![
        part(ids::AREA_DRV, "The driver pauses a session on request."),
        part(ids::AREA_ENT, "An entity can be paused."),
    ];
    let split = store
        .propose_requirement_draft(StepFence::Unleased, split)
        .await
        .expect("the split lands");
    let head = store
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|row| row.id == ids::REQ_ENT_1)
        .expect("the demo's R-ENT-1");
    let mut amend = draft(
        step,
        RequirementDraftOp::Amend,
        ids::PROJECT_HTUI,
        ids::REQ_ENT_1,
    );
    amend.base_version = Some(head.version);
    amend.body = Some("Every item has one stable key.".to_owned());
    let amend = store
        .propose_requirement_draft(StepFence::Unleased, amend)
        .await
        .expect("the amend lands");
    (store, split, amend)
}

/// The instant the shell's writes are stamped at, so a minted requirement's `created_at` in a
/// snapshot reads the same on every run.
fn frozen() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc
        .with_ymd_and_hms(2026, 11, 2, 9, 41, 0)
        .single()
        .expect("a valid instant")
}

/// The shell over `store` (a handle whose clock is [`frozen`]), every tab registered, moved to
/// Platform with its waiting list read: the Workspaces tab in front.
async fn platform(store: &MemStore, width: u16, height: u16) -> Harness {
    let mut harness = Harness::over(store.handle_at(frozen()))
        .size(width, height)
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(harness.app());
    harness.drive_to_end().await;
    harness.key("w");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    // The Workspaces tab lists Graphics, its overview, Vulkan Tutorials, then Platform.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.drive_to_end().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    refresh(&mut harness).await;
    harness
}

/// One shell refresh (`update.rs`'s private `TICKS_PER_REFRESH` is 4), everything served.
async fn refresh(harness: &mut Harness) {
    for _ in 0..4 {
        harness.app().update(Action::Tick);
    }
    harness.drive_to_end().await;
}

/// Whether the waiting list is the top overlay.
fn list_is_open(harness: &mut Harness) -> bool {
    harness.app().overlays.top().map(|top| top.id()) == Some(WaitingList::ID)
}

/// The waiting list's selected row: the one its inner border (`│ │`) then the cursor mark `▌`
/// opens, not the Workspaces list's under it.
fn waiting_cursor(frame: &str) -> &str {
    frame
        .lines()
        .find(|line| line.contains("\u{2502} \u{2502}\u{258c}"))
        .unwrap_or_else(|| panic!("no waiting cursor:\n{frame}"))
}

/// The tree's selected row: the detail pane's row that opens with the cursor mark `▌`.
fn tree_cursor(frame: &str) -> &str {
    frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .find(|detail| detail.starts_with('\u{258c}'))
        .unwrap_or_else(|| panic!("no tree cursor:\n{frame}"))
}

/// Opens the waiting list and moves its cursor onto the row holding `needle`.
async fn waiting_on(harness: &mut Harness, needle: &str) {
    harness.key("ctrl-w");
    assert!(list_is_open(harness));
    for _ in 0..30 {
        let frame = harness.render();
        if waiting_cursor(&frame).contains(needle) {
            return;
        }
        harness.key("j");
    }
    panic!("no waiting row holds `{needle}`:\n{}", harness.render());
}

/// `Enter` on the waiting row holding `needle`: the list closes and the sub-tab reviews it.
async fn review_from_the_list(harness: &mut Harness, needle: &str) {
    waiting_on(harness, needle).await;
    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.app().overlays.is_empty(), "the list closed");
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
}

/// The draft as the store holds it now.
async fn stored(store: &MemStore, draft: &StoredRequirementDraft) -> StoredRequirementDraft {
    store
        .requirement_draft(draft.id)
        .await
        .expect("the memory store never fails")
        .expect("the draft is never deleted")
}

/// Every requirement of `project`'s keys.
async fn keys(store: &MemStore, project: ProjectId) -> Vec<String> {
    store
        .requirements(project, &RequirementFilter::default())
        .await
        .expect("the memory store never fails")
        .into_iter()
        .map(|row| row.key)
        .collect()
}

/// The status line.
fn status(harness: &mut Harness) -> String {
    harness.app().status.clone().unwrap_or_default()
}

#[tokio::test]
async fn enter_on_a_waiting_draft_row_opens_the_review_on_the_sub_tab() {
    let (store, _, amend) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    let reference = format!("draft:{}", amend.number);

    review_from_the_list(
        &mut harness,
        &format!("{reference} \u{b7} htui \u{b7} amend R-ENT-1"),
    )
    .await;

    let frame = harness.render();
    assert!(
        frame.contains(&format!(
            "{reference} \u{b7} amend R-ENT-1 \u{b7} htui:FEAT-1"
        )),
        "the form's title: {frame}"
    );
    assert!(
        frame.contains("Every item has one stable key."),
        "the draft's body: {frame}"
    );
    assert!(frame.contains("Ctrl+s accept"), "{frame}");
    assert!(frame.contains("Ctrl+r reject"), "{frame}");
    assert!(
        !frame.contains("deciding item"),
        "no deciding key is asked: {frame}"
    );
    insta::assert_snapshot!("review_amend_120", frame);
}

#[tokio::test]
async fn accepting_a_split_with_one_part_dropped_mints_the_kept_ones() {
    let (store, split, _) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    let reference = format!("draft:{}", split.number);
    review_from_the_list(
        &mut harness,
        &format!("{reference} \u{b7} @platform \u{b7} split W-PLT-1"),
    )
    .await;
    let frame = harness.render();
    assert!(
        frame.contains(&format!(
            "{reference} \u{b7} split W-PLT-1 \u{b7} htui:FEAT-1"
        )),
        "the modal's title: {frame}"
    );
    assert!(frame.contains("Parts \u{b7} 2 of 2 kept"), "{frame}");

    // The first part is `agy`'s: dropped, so only `htui`'s is minted.
    harness.key("space");
    let frame = harness.render();
    assert!(frame.contains("Parts \u{b7} 1 of 2 kept"), "{frame}");
    harness.key("enter");
    harness.drive_to_end().await;

    let decided = stored(&store, &split).await;
    assert_eq!(decided.status, DraftStatus::Accepted);
    assert_eq!(
        decided.parts[0].minted_id, None,
        "the dropped part is never minted"
    );
    let minted = decided.parts[1].minted_id.expect("the kept part is minted");
    let htui = store
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect("the memory store never fails");
    let row = htui
        .iter()
        .find(|row| row.id == minted)
        .expect("the new requirement");
    assert_eq!(row.body, "An entity can be paused.");
    assert_eq!(row.refines_id, Some(ids::REQ_PLT_1));
    assert_eq!(
        keys(&store, ids::PROJECT_AGY).await,
        ["R-DRV-1", "R-DRV-1.1", "R-DRV-1.2"],
        "agy's part was dropped"
    );
    let said = format!("{reference} accepted: {}", row.key);
    assert_eq!(status(&mut harness), said);
    let frame = harness.render();
    assert!(!frame.contains("Parts \u{b7}"), "the modal closed: {frame}");
    assert!(frame.contains(&said), "the notice on the pane: {frame}");
    assert!(
        !frame.contains(&format!("{reference} split")),
        "no draft row left: {frame}"
    );
    insta::assert_snapshot!("split_accepted_120", frame);
}

#[tokio::test]
async fn dropping_every_part_rejects() {
    let (store, split, _) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    let reference = format!("draft:{}", split.number);
    review_from_the_list(
        &mut harness,
        &format!("{reference} \u{b7} @platform \u{b7} split W-PLT-1"),
    )
    .await;

    harness.key("space");
    harness.key("j");
    harness.key("space");
    let frame = harness.render();
    assert!(frame.contains("no part kept"), "{frame}");
    assert!(frame.contains("rejects the draft"), "{frame}");
    harness.key("enter");
    harness.drive_to_end().await;

    let decided = stored(&store, &split).await;
    assert_eq!(decided.status, DraftStatus::Rejected);
    assert!(decided.parts.iter().all(|part| part.minted_id.is_none()));
    assert_eq!(status(&mut harness), format!("{reference} rejected"));
    assert_eq!(
        keys(&store, ids::PROJECT_AGY).await,
        ["R-DRV-1", "R-DRV-1.1", "R-DRV-1.2"]
    );
}

#[tokio::test]
async fn rejecting_leaves_no_row_on_either_list() {
    let (store, _, amend) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    let reference = format!("draft:{}", amend.number);
    review_from_the_list(
        &mut harness,
        &format!("{reference} \u{b7} htui \u{b7} amend R-ENT-1"),
    )
    .await;

    harness.key("ctrl-r");
    harness.drive_to_end().await;

    assert_eq!(stored(&store, &amend).await.status, DraftStatus::Rejected);
    assert_eq!(status(&mut harness), format!("{reference} rejected"));
    // The sub-tab's tree: no draft row for the amend (the split's remains).
    let frame = harness.render();
    assert!(!frame.contains(&format!("{reference} amend")), "{frame}");
    assert!(
        frame.contains("proposed by agents"),
        "the split is still there: {frame}"
    );
    // The waiting list: re-read by the sub-tab itself, so the row went at once.
    harness.key("ctrl-w");
    assert!(list_is_open(&mut harness));
    let frame = harness.render();
    assert!(!frame.contains(&format!("{reference} \u{b7}")), "{frame}");
    assert!(
        frame.contains("split W-PLT-1"),
        "the split's row stays: {frame}"
    );
}

#[tokio::test]
async fn esc_leaves_the_draft_pending() {
    let (store, split, amend) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    for (draft, needle) in [(&amend, "amend R-ENT-1"), (&split, "split W-PLT-1")] {
        let reference = format!("draft:{}", draft.number);
        review_from_the_list(&mut harness, &format!("{reference} \u{b7}")).await;
        let frame = harness.render();
        assert!(
            frame.contains(&format!("{reference} \u{b7} {needle}")),
            "{frame}"
        );
        harness.key("esc");
        harness.drive_to_end().await;
        let frame = harness.render();
        assert!(
            !frame.contains("Ctrl+r reject"),
            "the review closed: {frame}"
        );
        assert_eq!(stored(&store, draft).await.status, DraftStatus::Pending);
        // Its row is still on the sub-tab's tree and on the waiting list.
        assert!(frame.contains(&format!("{reference} {needle}")), "{frame}");
        waiting_on(&mut harness, &format!("{reference} \u{b7}")).await;
        harness.key("esc");
        assert!(!list_is_open(&mut harness));
    }
    assert!(keys(&store, ids::PROJECT_HTUI).await.len() >= 3);
}

#[tokio::test]
async fn a_draft_row_in_the_tree() {
    let (store, split, _) = world().await;
    let mut harness = platform(&store, 100, 34).await;
    // The requirements sub-tab, on Platform's own row; its tree focused.
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    let _ = harness.render();
    harness.key("tab");
    harness.drive_to_end().await;

    let frame = harness.render();

    let reference = format!("draft:{}", split.number);
    assert!(frame.contains("proposed by agents"), "{frame}");
    assert!(
        frame.contains(&format!(
            "\u{270e} {reference} split W-PLT-1 \u{b7} htui:FEAT-1"
        )),
        "{frame}"
    );
    let header = frame
        .lines()
        .position(|line| line.contains("proposed by agents"))
        .expect("the group header");
    let area = frame
        .lines()
        .position(|line| line.contains("PLT Platform"))
        .expect("the area");
    assert!(header < area, "above its first area: {frame}");
    insta::assert_snapshot!("draft_row_100", frame);

    // `Enter` on the row reviews it, as the waiting list's does.
    // The cursor starts on `W-PLT-1`; the area header and the draft row are above it.
    harness.key("k");
    harness.key("k");
    let frame = harness.render();
    assert!(tree_cursor(&frame).contains(&reference), "{frame}");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("Parts \u{b7} 2 of 2 kept"), "{frame}");
}

#[tokio::test]
async fn a_reveal_over_an_open_form_keeps_its_text() {
    let (store, split, _) = world().await;
    let mut harness = platform(&store, 120, 34).await;
    // The sub-tab, its tree focused: `e` opens the amend form on `W-PLT-1`, which gets a word.
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    let _ = harness.render();
    harness.key("tab");
    harness.drive_to_end().await;
    harness.key("e");
    harness.key("x");
    let frame = harness.render();
    assert!(frame.contains("Amend W-PLT-1"), "{frame}");

    let reference = format!("draft:{}", split.number);
    waiting_on(&mut harness, &format!("{reference} \u{b7}")).await;
    harness.key("enter");
    harness.drive_to_end().await;

    // The form is still there with its text, and nothing was asked of the store.
    let frame = harness.render();
    assert!(frame.contains("Amend W-PLT-1"), "{frame}");
    assert!(!frame.contains("Parts \u{b7}"), "no modal opened: {frame}");
    assert!(frame.contains("close the open field"), "{frame}");
    assert_eq!(stored(&store, &split).await.status, DraftStatus::Pending);
}
