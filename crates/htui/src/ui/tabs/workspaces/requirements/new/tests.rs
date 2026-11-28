//! Tests of `new`.
#![cfg(test)]

use chrono::{TimeZone, Utc};
use crossterm::event::{KeyCode, KeyModifiers};
use htui_agent::driver::DriverCaps;
use htui_agent::event::{DriverEnvelope, DriverEvent, StopReason, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::StepId;

use super::*;
use crate::app::{Action, Emit, TopBarState};
use crate::requirements::REQUEST_NAMES;
use crate::store_worker::{ChatFrame, Origin};
use crate::ui::tabs::workspaces::WorkspacesTab;
use crate::ui::tabs::workspaces::requirements::tests::platform;

/// What a `Ctx` borrows, the demo's Platform snapshot and its words.
struct Bench {
    snapshot: RequirementsSnapshot,
    names: Names,
    scope: Scope,
    projects: Vec<ProjectRef>,
    top_bar: TopBarState,
    keys: Keys,
    theme: Theme,
    emit: Emit,
}

impl Bench {
    async fn new() -> Self {
        let (snapshot, projects, scope) = platform().await;
        Self {
            snapshot,
            names: Names {
                name: "Platform".to_owned(),
                slug: "platform".to_owned(),
                projects: projects.clone(),
            },
            scope,
            projects,
            top_bar: TopBarState::default(),
            keys: Keys::compiled().clone(),
            theme: Theme::default(),
            emit: Emit::default(),
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &self.projects,
            &self.top_bar,
            &self.keys,
            &self.theme,
            Origin::Tab(WorkspacesTab::ID),
            &self.emit,
        )
    }

    /// The modal opened on `owner`'s entry with `cursor`.
    fn open(&self, owner: Owner, cursor: Cursor) -> NewRequirementModal {
        NewRequirementModal::open(
            &self.snapshot,
            owner,
            cursor,
            self.names.clone(),
            &self.ctx(),
        )
    }

    fn key_event(&self, modal: &mut NewRequirementModal, key: KeyEvent) -> ModalOutcome {
        modal.on_key(key, &self.snapshot, &mut self.ctx())
    }

    fn key(&self, modal: &mut NewRequirementModal, code: KeyCode) -> ModalOutcome {
        self.key_event(modal, KeyEvent::from(code))
    }

    fn char(&self, modal: &mut NewRequirementModal, c: char) -> ModalOutcome {
        self.key(modal, KeyCode::Char(c))
    }

    fn typed(&self, modal: &mut NewRequirementModal, text: &str) {
        for c in text.chars() {
            self.char(modal, c);
        }
    }

    fn reply(&self, modal: &mut NewRequirementModal, reply: &StoreReply) -> ModalOutcome {
        modal.on_reply(reply, &self.snapshot, &mut self.ctx())
    }

    /// The requests sent since the last drain.
    fn sent(&self) -> Vec<StoreRequest> {
        self.emit
            .take()
            .into_iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    /// The entry of `project` made one this user does not maintain.
    fn unmaintained(&mut self, project: ProjectId) {
        for entry in &mut self.snapshot.projects {
            if entry.project_id == project {
                entry.maintainer = false;
            }
        }
    }

    /// Types `text`, presses `Enter` and answers the rewrite with `failure`: the review as
    /// typed.
    fn fallback(&self, modal: &mut NewRequirementModal, text: &str) {
        self.typed(modal, text);
        self.key(modal, KeyCode::Enter);
        let sent = self.sent();
        assert!(
            matches!(sent.as_slice(), [StoreRequest::RequirementRewrite { .. }]),
            "the rewrite went out: {sent:?}"
        );
        self.reply(
            modal,
            &StoreReply::Failed {
                request: REQUIREMENT_REWRITE,
                message: NO_LIGHT_MODEL.to_owned(),
            },
        );
        assert_eq!(modal.stage, Stage::Review);
    }

    /// Types `text`, presses `Enter` and answers the rewrite with `reply`'s text.
    fn rewritten(&self, modal: &mut NewRequirementModal, text: &str, reply: &str) {
        self.typed(modal, text);
        self.key(modal, KeyCode::Enter);
        let sent = self.sent();
        assert!(
            matches!(sent.as_slice(), [StoreRequest::RequirementRewrite { .. }]),
            "the rewrite went out: {sent:?}"
        );
        for frame in [accepted(StepId::new()), chunk(reply), ended()] {
            self.reply(modal, &frame);
        }
        assert_eq!(modal.stage, Stage::Review, "{:?}", modal.note);
    }

    /// `Enter` on the review: the batch sent.
    fn create(&self, modal: &mut NewRequirementModal) -> Vec<RequirementDraft> {
        self.key(modal, KeyCode::Enter);
        let sent = self.sent();
        let [StoreRequest::MintRequirements { batch, .. }] = sent.as_slice() else {
            panic!("the batch went out: {sent:?}")
        };
        batch.clone()
    }
}

fn accepted(step_id: StepId) -> StoreReply {
    StoreReply::ChatAccepted {
        step_id,
        session_ref: None,
        caps: DriverCaps {
            permission_requests: false,
            edit_proposals: false,
            plans: false,
            thoughts: false,
            follow_up_in_session: false,
            resume: false,
            usage: false,
            usage_mid_turn: false,
            authenticate: false,
            mcp_stdio: false,
            mcp_http: false,
        },
        prompts: false,
    }
}

fn chunk(text: &str) -> StoreReply {
    StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
        event: DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: None,
        }),
        raw: None,
        at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
    })))
}

fn ended() -> StoreReply {
    StoreReply::Chat(ChatFrame::Ended {
        stop_reason: StopReason::EndTurn,
    })
}

/// The model's answer for Platform: refines `W-PLT-1`, area `PLT`, one `agy` split.
const SPLIT_REPLY: &str = "Here:\n```json\n{\"must\": \"A run can be paused from the \
        workspace.\", \"how_to_check\": [\"Pause one\"], \"open_questions\": [], \"refines\": \
        \"W-PLT-1\", \"area\": \"PLT\", \"splits\": [{\"project\": \"agy\", \"area\": \"DRV\", \
        \"must\": \"The driver pauses a session.\", \"how_to_check\": [], \"open_questions\": \
        []}]}\n```\n";

fn cursor_on(requirement: RequirementId) -> Cursor {
    Cursor {
        requirement: Some(requirement),
        area: None,
    }
}

fn keys_of(snapshot: &RequirementsSnapshot, ids: &[RequirementId]) -> Vec<String> {
    ids.iter()
        .map(|id| snapshot.requirement(*id).expect("held").key.clone())
        .collect()
}

#[tokio::test]
async fn the_allowed_parents_follow_mint_s_reach() {
    let mut bench = Bench::new().await;
    let workspace = allowed_parents(&bench.snapshot, ScopeChoice::Workspace);
    assert_eq!(
        keys_of(&bench.snapshot, &workspace),
        ["W-PLT-1", "W-PLT-1.1"]
    );
    let agy = allowed_parents(&bench.snapshot, ScopeChoice::Project(ids::PROJECT_AGY));
    assert_eq!(
        keys_of(&bench.snapshot, &agy),
        ["R-DRV-1", "R-DRV-1.1", "R-DRV-1.2", "W-PLT-1", "W-PLT-1.1"]
    );
    for entry in &mut bench.snapshot.projects {
        for row in &mut entry.requirements {
            if row.id == ids::REQ_DRV_1_2 {
                row.state = RequirementState::Withdrawn;
            }
        }
    }
    let agy = allowed_parents(&bench.snapshot, ScopeChoice::Project(ids::PROJECT_AGY));
    assert_eq!(
        keys_of(&bench.snapshot, &agy),
        ["R-DRV-1", "R-DRV-1.1", "W-PLT-1", "W-PLT-1.1"],
        "a withdrawn row never"
    );
}

#[tokio::test]
async fn the_scope_is_preset_from_the_cursor_s_entry() {
    let bench = Bench::new().await;
    let modal = bench.open(Owner::Project(ids::PROJECT_AGY), Cursor::default());
    assert_eq!(
        modal.current(),
        Some(ScopeChoice::Project(ids::PROJECT_AGY))
    );
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    assert_eq!(modal.current(), Some(ScopeChoice::Workspace));
    assert_eq!(modal.key_stack(), views::COMPOSE_DESCRIBE);
    // `↓` moves the picker: the projects follow the scope row, wrapping.
    bench.key(&mut modal, KeyCode::Down);
    assert_eq!(
        modal.current(),
        Some(ScopeChoice::Project(ids::PROJECT_HTUI))
    );
    bench.key(&mut modal, KeyCode::Up);
    bench.key(&mut modal, KeyCode::Up);
    assert_eq!(
        modal.current(),
        Some(ScopeChoice::Project(ids::PROJECT_AGY))
    );
    assert!(bench.sent().is_empty());
}

#[tokio::test]
async fn p_cycles_none_and_the_allowed_parents() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    assert_eq!(modal.refines, None);
    let mut seen = Vec::new();
    for _ in 0..3 {
        bench.char(&mut modal, 'p');
        seen.push(modal.refines);
    }
    assert_eq!(
        seen,
        [Some(ids::REQ_PLT_1), Some(ids::REQ_PLT_1_1), None],
        "none → allowed[0] → … → none"
    );
}

#[tokio::test]
async fn a_same_owner_parent_forces_its_area() {
    let bench = Bench::new().await;
    let cursor = Cursor {
        requirement: None,
        area: Some(ids::AREA_STO),
    };
    let mut modal = bench.open(Owner::Project(ids::PROJECT_HTUI), cursor);
    bench.fallback(&mut modal, "Stores are fast.");
    assert_eq!(modal.rows[0].area, Some(ids::AREA_STO), "the cursor's area");
    bench.char(&mut modal, 'p');
    assert_eq!(modal.refines, Some(ids::REQ_ENT_1));
    assert_eq!(modal.rows[0].area, Some(ids::AREA_ENT), "the parent's area");
    bench.char(&mut modal, 'a');
    assert_eq!(modal.rows[0].area, Some(ids::AREA_ENT), "`a` is inert");
    assert_eq!(
        modal.said(),
        Some("the area follows the parent R-ENT-1: p changes the parent")
    );
    // `R-STO-1` forces `STO`; past htui's own rows `W-PLT-1` refines across owners, and the
    // area is free again.
    for _ in 0..3 {
        bench.char(&mut modal, 'p');
    }
    assert_eq!(modal.refines, Some(ids::REQ_PLT_1));
    assert_eq!(modal.rows[0].area, Some(ids::AREA_STO));
    bench.char(&mut modal, 'a');
    assert_eq!(modal.rows[0].area, Some(ids::AREA_ENT), "`a` cycles");
}

#[tokio::test]
async fn the_cursor_s_requirement_is_the_fallback_parent() {
    let mut bench = Bench::new().await;
    let mut modal = bench.open(Owner::Project(ids::PROJECT_AGY), cursor_on(ids::REQ_DRV_1));
    bench.fallback(&mut modal, "A third way to halt.");
    assert_eq!(modal.refines, Some(ids::REQ_DRV_1));
    assert_eq!(modal.rows[0].area, Some(ids::AREA_DRV));
    assert_eq!(modal.head_body(), Some("A third way to halt."));
    assert_eq!(
        modal.note.as_deref(),
        Some(
            "no light model is set (Settings \u{203a} Prompt \u{203a} Light model): your \
                 text as typed"
        )
    );
    // The cursor's requirement of another scope is not allowed in this one.
    let mut modal = bench.open(Owner::Workspace, cursor_on(ids::REQ_DRV_1));
    bench.fallback(&mut modal, "Nothing to nest under.");
    assert_eq!(modal.refines, None);
    // A withdrawn one never.
    for entry in &mut bench.snapshot.projects {
        for row in &mut entry.requirements {
            if row.id == ids::REQ_DRV_1 {
                row.state = RequirementState::Withdrawn;
            }
        }
    }
    let mut modal = bench.open(Owner::Project(ids::PROJECT_AGY), cursor_on(ids::REQ_DRV_1));
    bench.fallback(&mut modal, "Under a withdrawn one.");
    assert_eq!(modal.refines, None);
}

#[tokio::test]
async fn the_fallback_lists_maintained_members_none_kept() {
    let mut bench = Bench::new().await;
    bench.unmaintained(ids::PROJECT_HTUI);
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    let splits: Vec<_> = modal.rows[1..]
        .iter()
        .map(|row| (row.project, row.kept, row.body.as_str()))
        .collect();
    assert_eq!(splits, [(Some(ids::PROJECT_AGY), false, "")]);
    assert_eq!(modal.rows[1].area, Some(ids::AREA_DRV));
    // `Enter` creates the head alone.
    let batch = bench.create(&mut modal);
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].rationale.as_str(), "", "no rewrite, no rationale");
}

#[tokio::test]
async fn the_model_s_guesses_preset_parent_and_area() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
    assert_eq!(modal.refines, Some(ids::REQ_PLT_1));
    assert_eq!(modal.rows[0].area, Some(ids::AREA_PLT));
    assert!(
        modal
            .head_body()
            .is_some_and(|body| body.starts_with("# Must\nA run can be paused")),
        "{:?}",
        modal.head_body()
    );
    assert_eq!(modal.note, None);
    assert!(modal.notes.is_empty(), "{:?}", modal.notes);
    let splits: Vec<_> = modal.rows[1..]
        .iter()
        .map(|row| (row.project, row.area, row.kept))
        .collect();
    assert_eq!(
        splits,
        [(Some(ids::PROJECT_AGY), Some(ids::AREA_DRV), true)]
    );

    // A project's: a cross-owner parent and an area of its own.
    let mut modal = bench.open(Owner::Project(ids::PROJECT_HTUI), cursor_on(ids::REQ_ENT_1));
    bench.rewritten(
        &mut modal,
        "stores",
        "```json\n{\"must\": \"Stores are fast.\", \"refines\": \"W-PLT-1\", \"area\": \
             \"STO\"}\n```",
    );
    assert_eq!(
        modal.refines,
        Some(ids::REQ_PLT_1),
        "the model's guess wins"
    );
    assert_eq!(modal.rows[0].area, Some(ids::AREA_STO));
    assert_eq!(modal.rows.len(), 1, "a project's has no split");
}

#[tokio::test]
async fn an_unreadable_reply_reviews_the_text_as_typed() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.rewritten(&mut modal, "Runs pause.", "no block here");
    assert_eq!(modal.note.as_deref(), Some(UNREADABLE));
    assert_eq!(modal.head_body(), Some("Runs pause."));
    assert!(!modal.rewritten);
}

#[tokio::test]
async fn a_rewrite_past_its_timeout_reviews_as_typed_and_cancels() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "Runs pause.");
    bench.key(&mut modal, KeyCode::Enter);
    let step = StepId::new();
    bench.reply(&mut modal, &accepted(step));
    let _ = bench.sent();
    for _ in 0..compose::REWRITE_TIMEOUT_TICKS {
        modal.on_refresh(&bench.snapshot, &mut bench.ctx());
    }
    assert_eq!(modal.stage, Stage::Review);
    assert_eq!(modal.note.as_deref(), Some(TIMED_OUT));
    let sent = bench.sent();
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step),
        "{sent:?}"
    );
    // A reply after it changes nothing.
    bench.reply(&mut modal, &chunk(SPLIT_REPLY));
    bench.reply(&mut modal, &ended());
    assert_eq!(modal.head_body(), Some("Runs pause."));
}

#[tokio::test]
async fn esc_while_rewriting_stops_and_cancels_on_acceptance() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "Runs pause.");
    bench.key(&mut modal, KeyCode::Enter);
    let _ = bench.sent();
    assert_eq!(modal.key_stack(), views::COMPOSE_REWRITING);
    bench.key(&mut modal, KeyCode::Esc);
    assert_eq!(modal.stage, Stage::Review);
    assert_eq!(modal.note.as_deref(), Some(STOPPED));
    assert!(bench.sent().is_empty(), "nothing to cancel yet");
    let step = StepId::new();
    bench.reply(&mut modal, &accepted(step));
    let sent = bench.sent();
    assert!(
        matches!(sent.as_slice(), [StoreRequest::ChatCancel { step_id }] if *step_id == step),
        "{sent:?}"
    );
    // `Esc` on the review goes back to the description, its text kept.
    bench.key(&mut modal, KeyCode::Esc);
    assert_eq!(modal.stage, Stage::Describe);
    assert_eq!(modal.describe.text(), Some("Runs pause."));
}

#[tokio::test]
async fn enter_refuses_a_kept_blank_row_and_sends_nothing() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    assert_eq!(modal.rows.len(), 3, "htui and agy");
    bench.char(&mut modal, 'j');
    bench.key(&mut modal, KeyCode::Char(' '));
    assert!(modal.rows[1].kept);
    bench.key(&mut modal, KeyCode::Enter);
    assert!(bench.sent().is_empty(), "nothing was sent");
    assert_eq!(
        modal.said(),
        Some("the requirement for htui needs a body: edit it, or drop it")
    );
    // `e` gives it a body; `Ctrl+S` keeps it; now it goes.
    bench.char(&mut modal, 'e');
    assert_eq!(modal.key_stack(), views::COMPOSE_EDIT);
    bench.typed(&mut modal, "Entries pause.");
    bench.key_event(
        &mut modal,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    assert_eq!(modal.stage, Stage::Review);
    let batch = bench.create(&mut modal);
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[1].body.as_str(), "Entries pause.");
}

#[tokio::test]
async fn the_batch_puts_the_head_first_and_kept_parts_after_it() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
    bench.char(&mut modal, 'l');
    let batch = bench.create(&mut modal);
    let scope_row = bench.snapshot.workspace.as_ref().expect("a scope row");
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0].project, scope_row.project_id);
    assert_eq!(batch[0].area, ids::AREA_PLT);
    assert_eq!(batch[0].refines, Refines::Existing(ids::REQ_PLT_1));
    assert_eq!(batch[0].rationale.as_str(), "pause runs", "the description");
    assert_eq!(batch[0].priority, Priority::Later);
    assert!(batch[0].body.as_str().starts_with("# Must\n"));
    assert_eq!(batch[1].project, ids::PROJECT_AGY);
    assert_eq!(batch[1].area, ids::AREA_DRV);
    assert_eq!(batch[1].refines, Refines::Earlier(0));
    assert!(modal.busy(), "the batch is in flight");

    // A dropped part is not sent.
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
    bench.char(&mut modal, 'j');
    bench.key(&mut modal, KeyCode::Char(' '));
    assert_eq!(bench.create(&mut modal).len(), 1);
}

#[tokio::test]
async fn describe_refuses_an_unmaintained_scope_without_a_model_call() {
    let mut bench = Bench::new().await;
    bench.unmaintained(ids::PROJECT_HTUI);
    let mut modal = bench.open(Owner::Project(ids::PROJECT_HTUI), Cursor::default());
    bench.key(&mut modal, KeyCode::Enter);
    assert_eq!(modal.said(), Some(DESCRIBE_FIRST));
    bench.typed(&mut modal, "Anything.");
    bench.key(&mut modal, KeyCode::Enter);
    assert_eq!(modal.said(), Some(not_the_maintainer("htui").as_str()));
    assert_eq!(modal.stage, Stage::Describe);
    assert!(bench.sent().is_empty(), "no model call");
    // The picker moves to a project this user maintains, and the rewrite goes.
    bench.key(&mut modal, KeyCode::Down);
    assert_eq!(
        modal.current(),
        Some(ScopeChoice::Project(ids::PROJECT_AGY))
    );
    bench.key(&mut modal, KeyCode::Enter);
    assert_eq!(modal.stage, Stage::Rewriting);
    assert_eq!(bench.sent().len(), 1);

    // Offline, and a scope with no area.
    let mut offline = Bench::new().await;
    offline.snapshot.writable = false;
    let mut modal = offline.open(Owner::Workspace, Cursor::default());
    offline.typed(&mut modal, "Anything.");
    offline.key(&mut modal, KeyCode::Enter);
    assert_eq!(modal.said(), Some(CREATING_NEEDS_THE_DATABASE));
    assert!(offline.sent().is_empty());
    let mut bare = Bench::new().await;
    for entry in &mut bare.snapshot.projects {
        if entry.project_id == ids::PROJECT_AGY {
            entry.areas.clear();
        }
    }
    let mut modal = bare.open(Owner::Project(ids::PROJECT_AGY), Cursor::default());
    bare.typed(&mut modal, "Anything.");
    bare.key(&mut modal, KeyCode::Enter);
    assert_eq!(
        modal.said(),
        Some("agy has no area yet: a on the sub-tab adds one")
    );
    assert!(bare.sent().is_empty());
}

#[tokio::test]
async fn esc_with_text_asks_before_discarding() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    assert_eq!(bench.key(&mut modal, KeyCode::Esc), ModalOutcome::Close);
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "half a thought");
    assert_eq!(bench.key(&mut modal, KeyCode::Esc), ModalOutcome::Stay);
    assert_eq!(modal.said(), Some(DISCARD_QUESTION));
    assert_eq!(modal.key_stack(), compose::DISCARD_STACK);
    assert_eq!(bench.char(&mut modal, 'n'), ModalOutcome::Stay);
    assert_eq!(modal.describe.text(), Some("half a thought"), "kept");
    bench.key(&mut modal, KeyCode::Esc);
    assert_eq!(bench.char(&mut modal, 'y'), ModalOutcome::Close);
    assert!(bench.sent().is_empty());
}

#[tokio::test]
async fn r_after_an_edit_asks_first() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    // Unedited, `r` rewrites at once.
    bench.char(&mut modal, 'r');
    assert_eq!(modal.stage, Stage::Rewriting);
    assert_eq!(bench.sent().len(), 1);
    bench.reply(
        &mut modal,
        &StoreReply::Failed {
            request: REQUIREMENT_REWRITE,
            message: "boom".to_owned(),
        },
    );
    assert_eq!(
        modal.note.as_deref(),
        Some("the rewrite failed: boom: your text as typed")
    );
    bench.char(&mut modal, 'e');
    bench.typed(&mut modal, "!");
    bench.key_event(
        &mut modal,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    bench.char(&mut modal, 'r');
    assert_eq!(modal.said(), Some(REWRITE_QUESTION));
    assert!(bench.sent().is_empty(), "asked first");
    bench.char(&mut modal, 'n');
    assert_eq!(modal.stage, Stage::Review);
    bench.char(&mut modal, 'r');
    bench.char(&mut modal, 'y');
    assert_eq!(modal.stage, Stage::Rewriting);
    assert!(matches!(
        bench.sent().as_slice(),
        [StoreRequest::RequirementRewrite { .. }]
    ));
}

#[tokio::test]
async fn tab_says_talk_it_through_comes_with_mod_119() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    assert_eq!(bench.key(&mut modal, KeyCode::Tab), ModalOutcome::Stay);
    assert_eq!(modal.said(), Some(TALK_LATER));
    assert!(bench.sent().is_empty());
}

#[tokio::test]
async fn nothing_is_sent_before_enter() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    let mut sent = Vec::new();
    bench.typed(&mut modal, "pause runs");
    bench.key(&mut modal, KeyCode::Down);
    bench.key(&mut modal, KeyCode::Up);
    bench.key(&mut modal, KeyCode::Enter);
    sent.extend(bench.sent());
    for frame in [accepted(StepId::new()), chunk(SPLIT_REPLY), ended()] {
        bench.reply(&mut modal, &frame);
    }
    for c in ['p', 'p', 'a', 'j', ' ', ' ', 'k', 'm', 'l'] {
        bench.char(&mut modal, c);
    }
    bench.char(&mut modal, 'e');
    bench.typed(&mut modal, " Really.");
    bench.key_event(
        &mut modal,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    sent.extend(bench.sent());
    assert!(
        matches!(sent.as_slice(), [StoreRequest::RequirementRewrite { .. }]),
        "exactly one rewrite and no write: {sent:?}"
    );
    bench.create(&mut modal);
}

/// D12: a refusal given before the insert is said plainly; any other failure is hedged and
/// the tree read again. `Created` answers the batch's own reply.
#[tokio::test]
async fn a_failed_batch_is_a_refusal_or_a_hedge() {
    let bench = Bench::new().await;
    let refused = htui_core::store::StoreError::Constraint(not_the_maintainer("agy")).to_string();
    for (message, hedged) in [
        (refused.as_str(), false),
        ("store unreachable: reset", true),
    ] {
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
        bench.create(&mut modal);
        bench.reply(
            &mut modal,
            &StoreReply::Failed {
                request: MINT_NAME,
                message: message.to_owned(),
            },
        );
        assert!(!modal.busy());
        assert_eq!(modal.stage, Stage::Review, "the review stays");
        let reads = bench.sent();
        if hedged {
            assert_eq!(modal.said(), Some(mint_hedged(message, 2).as_str()));
            assert!(
                matches!(reads.as_slice(), [StoreRequest::Requirements(_)]),
                "{reads:?}"
            );
        } else {
            assert_eq!(modal.said(), Some(message));
            assert!(reads.is_empty(), "{reads:?}");
        }
    }
    assert_eq!(REQUEST_NAMES[4], MINT_NAME);
}

/// The review's lines at `width`, as text.
fn review_text(bench: &Bench, modal: &NewRequirementModal, width: usize) -> Vec<String> {
    modal
        .review_lines(width, &bench.snapshot, &bench.ctx())
        .0
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
}

/// `[ChatCancel { step }]`.
fn cancels(sent: &[StoreRequest], step: StepId) -> bool {
    matches!(sent, [StoreRequest::ChatCancel { step_id }] if *step_id == step)
}

/// R3 D-M1 (b): a rewrite stopped before its acceptance holds the next one (`r` on the
/// review, or describe's `Enter`) until that acceptance arrived and cancelled it: exactly one
/// `ChatCancel`, then the held rewrite, whose timeout counts from then.
#[tokio::test]
async fn a_new_rewrite_waits_for_the_stopped_one_s_cancel() {
    for again in ["r", "describe"] {
        let bench = Bench::new().await;
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.typed(&mut modal, "Runs pause.");
        bench.key(&mut modal, KeyCode::Enter);
        let _ = bench.sent();
        bench.key(&mut modal, KeyCode::Esc);
        assert_eq!(modal.note.as_deref(), Some(STOPPED));
        if again == "r" {
            bench.char(&mut modal, 'r');
        } else {
            bench.key(&mut modal, KeyCode::Esc);
            assert_eq!(modal.stage, Stage::Describe);
            bench.key(&mut modal, KeyCode::Enter);
        }
        assert_eq!(modal.stage, Stage::Rewriting, "{again}");
        assert!(bench.sent().is_empty(), "{again}: held, nothing sent");
        let lines = modal.rewriting_lines(60, &bench.theme);
        assert_eq!(lines[0].to_string(), STOPPING, "{again}");
        // Ticks while held count nothing.
        for _ in 0..compose::REWRITE_TIMEOUT_TICKS {
            modal.on_refresh(&bench.snapshot, &mut bench.ctx());
        }
        assert_eq!(
            modal.stage,
            Stage::Rewriting,
            "{again}: no timeout while held"
        );
        let old = StepId::new();
        bench.reply(&mut modal, &accepted(old));
        let sent = bench.sent();
        assert!(
            matches!(
                sent.as_slice(),
                [StoreRequest::ChatCancel { step_id }, StoreRequest::RequirementRewrite { .. }]
                    if *step_id == old
            ),
            "{again}: one cancel, then the held rewrite: {sent:?}"
        );
        // The new turn answers; the old one's late frames change nothing.
        bench.reply(&mut modal, &ended());
        for frame in [accepted(StepId::new()), chunk(SPLIT_REPLY), ended()] {
            bench.reply(&mut modal, &frame);
        }
        assert_eq!(modal.stage, Stage::Review, "{again}");
        assert!(modal.rewritten, "{again}: the model's draft");
        assert!(bench.sent().is_empty(), "{again}: no second cancel");
    }
}

/// R3 D-M1 (b): the old turn's refusal frees the held rewrite as its acceptance would; `Esc`
/// while held drops it unsent.
#[tokio::test]
async fn a_held_rewrite_goes_on_the_old_refusal_and_esc_drops_it() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "Runs pause.");
    bench.key(&mut modal, KeyCode::Enter);
    bench.key(&mut modal, KeyCode::Esc);
    bench.char(&mut modal, 'r');
    let _ = bench.sent();
    bench.reply(
        &mut modal,
        &StoreReply::Failed {
            request: REQUIREMENT_REWRITE,
            message: "boom".to_owned(),
        },
    );
    let sent = bench.sent();
    assert!(
        matches!(sent.as_slice(), [StoreRequest::RequirementRewrite { .. }]),
        "{sent:?}"
    );
    assert_eq!(modal.stage, Stage::Rewriting, "the held one runs");

    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "Runs pause.");
    bench.key(&mut modal, KeyCode::Enter);
    bench.key(&mut modal, KeyCode::Esc);
    bench.char(&mut modal, 'r');
    bench.key(&mut modal, KeyCode::Esc);
    assert_eq!(modal.note.as_deref(), Some(STOPPED));
    let _ = bench.sent();
    let old = StepId::new();
    bench.reply(&mut modal, &accepted(old));
    assert!(cancels(&bench.sent(), old), "the cancel alone");
}

/// R3 D-M1 (a): a closed modal leaves its host a turn still waiting on its cancel, and a
/// running one to cancel; not a turn over.
#[tokio::test]
async fn a_closed_modal_leaves_its_unfinished_turn() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.typed(&mut modal, "Runs pause.");
    bench.key(&mut modal, KeyCode::Enter);
    bench.key(&mut modal, KeyCode::Esc);
    let left = modal.close(&bench.ctx());
    assert!(left.turn.as_ref().is_some_and(RewriteTurn::awaits_cancel));
    assert!(left.batch.is_none());
    let _ = bench.sent();

    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    let left = modal.close(&bench.ctx());
    assert!(left.turn.is_none(), "a turn over is dropped");
}

/// R3 D-L3: `Esc` on an edited review, then describe's `Enter`, asks before the edits go.
#[tokio::test]
async fn enter_on_describe_over_an_edited_review_asks_first() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    bench.char(&mut modal, 'e');
    bench.typed(&mut modal, "!");
    bench.key_event(
        &mut modal,
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
    );
    bench.key(&mut modal, KeyCode::Esc);
    assert_eq!(modal.stage, Stage::Describe);
    bench.key(&mut modal, KeyCode::Enter);
    assert_eq!(modal.said(), Some(REWRITE_QUESTION));
    assert!(bench.sent().is_empty(), "asked first");
    bench.char(&mut modal, 'n');
    assert_eq!(modal.stage, Stage::Describe);
    assert_eq!(modal.head_body(), Some("!Runs pause."), "the edits kept");
    bench.key(&mut modal, KeyCode::Enter);
    bench.char(&mut modal, 'y');
    assert_eq!(modal.stage, Stage::Rewriting);
    assert!(matches!(
        bench.sent().as_slice(),
        [StoreRequest::RequirementRewrite { .. }]
    ));
}

/// R3 B-L1: a failed batch is read against the batch as it was sent, not the snapshot at the
/// reply; R1's out-of-reach `Earlier` part is a plain refusal; the hedge of one requirement
/// is singular.
#[tokio::test]
async fn a_failed_batch_is_read_against_the_batch_sent() {
    let mut bench = Bench::new().await;
    let refusals = [
        htui_core::store::StoreError::Constraint(not_the_maintainer("agy")).to_string(),
        htui_core::store::StoreError::Constraint(
            crate::requirements::part_out_of_reach_of_earlier(1),
        )
        .to_string(),
    ];
    for message in &refusals {
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
        bench.create(&mut modal);
        // The snapshot moves under the batch: agy left the workspace.
        let saved = bench.snapshot.clone();
        bench
            .snapshot
            .projects
            .retain(|entry| entry.project_id != ids::PROJECT_AGY);
        bench.reply(
            &mut modal,
            &StoreReply::Failed {
                request: MINT_NAME,
                message: message.clone(),
            },
        );
        bench.snapshot = saved;
        assert_eq!(modal.said(), Some(message.as_str()), "plain");
        assert!(bench.sent().is_empty(), "{message}: nothing read");
    }

    let mut modal = bench.open(Owner::Project(ids::PROJECT_AGY), Cursor::default());
    bench.fallback(&mut modal, "One alone.");
    bench.create(&mut modal);
    bench.reply(
        &mut modal,
        &StoreReply::Failed {
            request: MINT_NAME,
            message: "store unreachable: reset".to_owned(),
        },
    );
    assert_eq!(
        modal.said(),
        Some(
            "store unreachable: reset \u{2014} the requirement may have been created; the \
                 tree is being re-read, look for it there first"
        )
    );
}

/// R3 D-L4, D-L5: the splits heading names the keep key and fits 80 columns; under a
/// same-owner parent the area line says it follows the parent.
#[tokio::test]
async fn the_review_names_the_keep_key_and_a_followed_area() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.rewritten(&mut modal, "pause runs", SPLIT_REPLY);
    let text = review_text(&bench, &modal, 76);
    assert!(
        text.iter().any(|line| line
            == "Splits \u{b7} 1 of 1 kept \u{b7} each refines the new one \
                                     \u{b7} Space keeps"),
        "{text:#?}"
    );
    assert!(
        text.iter()
            .any(|line| line == "area PLT \u{b7} follows W-PLT-1"),
        "{text:#?}"
    );
    bench.char(&mut modal, 'p');
    bench.char(&mut modal, 'p');
    assert_eq!(modal.refines, None);
    let text = review_text(&bench, &modal, 76);
    assert!(
        text.iter().any(|line| line == "area PLT \u{b7} a changes"),
        "{text:#?}"
    );
}

/// R3 D-M2: a cursor move scrolls the review so the cursor's row is in view; the scroll is
/// clamped to the last page.
#[tokio::test]
async fn the_review_scroll_follows_the_cursor_and_is_clamped() {
    let bench = Bench::new().await;
    let mut modal = bench.open(Owner::Workspace, Cursor::default());
    bench.fallback(&mut modal, "Runs pause.");
    let rows = [0, 20, 21];
    assert_eq!(modal.review_scroll(30, &rows, 10), 0, "nothing moved");
    bench.char(&mut modal, 'j');
    bench.char(&mut modal, 'j');
    assert_eq!(modal.cursor, 2);
    assert_eq!(
        modal.review_scroll(30, &rows, 10),
        12,
        "line 21 at the foot"
    );
    bench.char(&mut modal, 'k');
    bench.char(&mut modal, 'k');
    assert_eq!(modal.review_scroll(30, &rows, 10), 0, "back to the head");
    for _ in 0..40 {
        bench.key(&mut modal, KeyCode::PageDown);
    }
    assert_eq!(
        modal.review_scroll(30, &rows, 10),
        20,
        "clamped to the last page"
    );
    let mut wheel = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert_eq!(modal.on_mouse(wheel, &mut bench.ctx()), Handled::Consumed);
    assert_eq!(
        modal.review_scroll(30, &rows, 10),
        19,
        "the wheel scrolls it"
    );
    wheel.kind = MouseEventKind::ScrollDown;
    assert_eq!(modal.on_mouse(wheel, &mut bench.ctx()), Handled::Consumed);
    assert_eq!(modal.review_scroll(30, &rows, 10), 20);
}

/// MOD-118 M4 D14: the review of a `new` or `split` requirement draft on this modal.
mod drafts {
    use super::*;
    use crate::requirements::{DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME};
    use crate::ui::tabs::workspaces::requirements::tests::{draft_id, review_of, with_drafts};
    use crossterm::event::KeyModifiers;
    use htui_core::model::RequirementDraftText;

    /// The Platform bench with its snapshot holding the drafts 7 (a split of `W-PLT-1` into
    /// `agy`'s `DRV` and `htui`'s `ENT`) and 9 (a new in `agy`'s `DRV`).
    async fn bench() -> Bench {
        let mut bench = Bench::new().await;
        bench.snapshot = with_drafts(bench.snapshot.clone());
        bench
    }

    /// The modal opened on draft `at`.
    fn open_draft(bench: &Bench, at: u128) -> NewRequirementModal {
        NewRequirementModal::open_draft(
            &bench.snapshot,
            &review_of(&bench.snapshot, at),
            bench.names.clone(),
            &bench.ctx(),
        )
    }

    fn ctrl(bench: &Bench, modal: &mut NewRequirementModal, c: char) -> ModalOutcome {
        bench.key_event(
            modal,
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
        )
    }

    /// The one request the last key sent.
    fn sent_one(bench: &Bench) -> StoreRequest {
        let sent = bench.sent();
        match &sent[..] {
            [request] => request.clone(),
            other => panic!("one request went out: {other:?}"),
        }
    }

    fn kept(modal: &NewRequirementModal) -> Vec<bool> {
        modal.rows.iter().map(|row| row.kept).collect()
    }

    /// The modal drawn at 110 by 40, as text.
    fn drawn(bench: &Bench, modal: &NewRequirementModal) -> String {
        let (width, height) = (110, 40);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("a terminal");
        terminal
            .draw(|frame| modal.render(frame, frame.area(), &bench.snapshot, &bench.ctx()))
            .expect("a frame");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn a_draft_review_opens_without_describe_or_rewrite() {
        let bench = bench().await;

        let split = open_draft(&bench, 7);

        assert_eq!(split.stage, Stage::Review);
        assert!(
            bench.sent().is_empty(),
            "no rewrite request: nothing to describe"
        );
        assert!(split.turn.is_none() && split.held.is_none() && split.prompt.is_none());
        assert_eq!(
            split.scope,
            Some(ScopeChoice::Workspace),
            "the draft's owner"
        );
        assert_eq!(split.refines, Some(ids::REQ_PLT_1), "the draft's target");
        assert_eq!(split.draft_ref().map(|draft| draft.number), Some(7));
        assert!(split.headless());
        assert_eq!(split.priority, Priority::Must);
        assert_eq!(split.rows.len(), 2);
        assert!(
            split
                .rows
                .iter()
                .all(|row| row.kept && row.keepable.is_ok())
        );
        assert_eq!(
            split
                .rows
                .iter()
                .map(|row| (row.project, row.area, row.position))
                .collect::<Vec<_>>(),
            [
                (Some(ids::PROJECT_AGY), Some(ids::AREA_DRV), 0),
                (Some(ids::PROJECT_HTUI), Some(ids::AREA_ENT), 1)
            ]
        );
        assert_eq!(split.rows[0].body, "Part 0 of draft 7.");

        let new = open_draft(&bench, 9);
        assert_eq!(new.scope, Some(ScopeChoice::Project(ids::PROJECT_AGY)));
        assert_eq!(new.refines, None, "an unrefined new");
        assert_eq!(new.rows.len(), 1);
        // A typed modal is not headless, and its rows carry no draft part.
        let typed = bench.open(Owner::Workspace, Cursor::default());
        assert!(!typed.headless() && typed.draft_ref().is_none());
    }

    #[tokio::test]
    async fn a_split_draft_has_no_head_and_every_part_is_droppable() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        assert_eq!(modal.cursor, 0);

        bench.key(&mut modal, KeyCode::Char(' '));

        assert_eq!(
            kept(&modal),
            [false, true],
            "the first part is no head: it drops"
        );
        assert_eq!(modal.said(), None, "no `{HEAD_IS_KEPT}`");
        bench.char(&mut modal, 'j');
        bench.key(&mut modal, KeyCode::Char(' '));
        assert_eq!(kept(&modal), [false, false]);
        assert_eq!(modal.said(), None);
        // The area key is inert on part 0 (it would be a head's).
        let area_of =
            |modal: &NewRequirementModal| modal.rows.iter().map(|row| row.area).collect::<Vec<_>>();
        let before = area_of(&modal);
        bench.char(&mut modal, 'k');
        bench.char(&mut modal, 'a');
        assert_eq!(area_of(&modal), before);
    }

    #[tokio::test]
    async fn space_drops_and_keeps_a_part() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        bench.char(&mut modal, 'j');
        assert_eq!(modal.cursor, 1);

        bench.key(&mut modal, KeyCode::Char(' '));
        assert_eq!(kept(&modal), [true, false]);
        bench.key(&mut modal, KeyCode::Char(' '));
        assert_eq!(kept(&modal), [true, true], "Space keeps it again");
        // A one-part draft's only part is droppable too.
        let mut single = open_draft(&bench, 9);
        bench.key(&mut single, KeyCode::Char(' '));
        assert_eq!(kept(&single), [false]);
    }

    #[tokio::test]
    async fn enter_sends_the_kept_parts_texts() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        bench.key(&mut modal, KeyCode::Char(' '));

        bench.key(&mut modal, KeyCode::Enter);

        let StoreRequest::AcceptRequirementDraft {
            scope,
            draft,
            texts,
        } = sent_one(&bench)
        else {
            panic!("the accept went out")
        };
        assert_eq!(draft, draft_id(7));
        assert_eq!(scope.workspace_id, ids::WORKSPACE_PLATFORM);
        assert_eq!(scope.project_ids, [ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        assert_eq!(
            texts,
            [RequirementDraftText {
                position: 1,
                body: "Part 1 of draft 7.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
            }],
            "the dropped part has no text"
        );
        assert!(modal.busy());
        assert_eq!(modal.said(), Some("accepting\u{2026}"));
        // A second Enter says it is in flight and sends nothing.
        bench.key(&mut modal, KeyCode::Enter);
        assert!(bench.sent().is_empty());
        assert_eq!(
            modal.said(),
            Some(crate::ui::tabs::workspaces::requirements::in_flight(DRAFT_ACCEPT_NAME).as_str())
        );
    }

    #[tokio::test]
    async fn enter_with_no_part_kept_rejects() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        bench.key(&mut modal, KeyCode::Char(' '));
        bench.char(&mut modal, 'j');
        bench.key(&mut modal, KeyCode::Char(' '));
        assert_eq!(kept(&modal), [false, false]);
        let hint = modal.hint(&bench.keys);
        assert!(hint.contains("no part kept"), "{hint}");
        assert!(hint.contains("Enter rejects the draft"), "{hint}");

        bench.key(&mut modal, KeyCode::Enter);

        let StoreRequest::RejectRequirementDraft { scope, draft } = sent_one(&bench) else {
            panic!("the reject went out")
        };
        assert_eq!(
            (draft, scope.workspace_id),
            (draft_id(7), ids::WORKSPACE_PLATFORM)
        );
        assert_eq!(modal.said(), Some("rejecting\u{2026}"));
        assert!(modal.busy());
        // A second Enter says the reject is in flight and sends nothing.
        bench.key(&mut modal, KeyCode::Enter);
        assert!(bench.sent().is_empty());
        assert_eq!(
            modal.said(),
            Some(crate::ui::tabs::workspaces::requirements::in_flight(DRAFT_REJECT_NAME).as_str())
        );
    }

    #[tokio::test]
    async fn an_unedited_accept_sends_the_draft_s_text() {
        let mut bench = bench().await;
        // The draft's text, a trailing newline included, rationale and priority as proposed.
        bench.snapshot.drafts[0].parts[0].body = "The driver pauses.\n".to_owned();
        bench.snapshot.drafts[0].parts[0].rationale = "So a session can wait.".to_owned();
        bench.snapshot.drafts[0].parts[0].priority = Priority::Later;
        let mut modal = open_draft(&bench, 7);
        assert_eq!(
            modal.priority,
            Priority::Later,
            "the batch priority follows the first part"
        );

        bench.key(&mut modal, KeyCode::Enter);

        let StoreRequest::AcceptRequirementDraft { texts, .. } = sent_one(&bench) else {
            panic!("the accept went out")
        };
        let draft = &bench.snapshot.drafts[0];
        assert_eq!(
            texts,
            draft
                .parts
                .iter()
                .map(|part| RequirementDraftText {
                    position: part.position,
                    body: part.body.clone(),
                    rationale: part.rationale.clone(),
                    priority: part.priority,
                })
                .collect::<Vec<_>>(),
            "exactly the draft's"
        );
    }

    #[tokio::test]
    async fn an_edit_and_a_priority_change_what_is_sent() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        bench.char(&mut modal, 'e');
        assert_eq!(modal.stage, Stage::Edit);
        bench.key(&mut modal, KeyCode::End);
        bench.typed(&mut modal, " Edited.");
        bench.key_event(
            &mut modal,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        );
        assert_eq!(modal.stage, Stage::Review);
        // `l` is the cursor part's priority: part 0 only.
        bench.char(&mut modal, 'l');
        assert_eq!(
            modal
                .rows
                .iter()
                .map(|row| row.priority)
                .collect::<Vec<_>>(),
            [Priority::Later, Priority::Must]
        );

        bench.key(&mut modal, KeyCode::Enter);

        let StoreRequest::AcceptRequirementDraft { texts, .. } = sent_one(&bench) else {
            panic!("the accept went out")
        };
        assert_eq!(
            texts
                .iter()
                .map(|text| (text.position, text.body.as_str(), text.priority))
                .collect::<Vec<_>>(),
            [
                (0, "Part 0 of draft 7. Edited.", Priority::Later),
                (1, "Part 1 of draft 7.", Priority::Must)
            ]
        );
        // A part edited to nothing is refused before anything is sent.
        let mut blank = open_draft(&bench, 9);
        blank.rows[0].body = "  ".to_owned();
        bench.key(&mut blank, KeyCode::Enter);
        assert!(bench.sent().is_empty());
        assert_eq!(
            blank.said(),
            Some("part 1 needs a body: edit it, or drop it")
        );
    }

    #[tokio::test]
    async fn rewrite_refines_and_area_are_inert_for_a_draft() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        let before = (modal.refines, modal.rows.clone());
        for key in ['r', 'p', 'a'] {
            modal.said = None;
            bench.char(&mut modal, key);
            assert_eq!(modal.said(), Some(DRAFT_IS_FIXED), "`{key}`");
            assert_eq!((modal.refines, modal.rows.clone()), before, "`{key}`");
            assert_eq!(modal.stage, Stage::Review, "`{key}`");
            assert!(bench.sent().is_empty(), "`{key}` sent nothing");
        }
        modal.said = None;
        bench.key(&mut modal, KeyCode::Tab);
        assert_eq!(modal.said(), Some(DRAFT_IS_FIXED), "the talk slot");
        assert_eq!(modal.stage, Stage::Review);
        assert!(modal.turn.is_none(), "no rewrite turn started");
    }

    #[tokio::test]
    async fn ctrl_r_rejects_and_a_rebound_reject_key_works() {
        let mut bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        assert_eq!(ctrl(&bench, &mut modal, 'r'), ModalOutcome::Stay);
        let StoreRequest::RejectRequirementDraft { draft, .. } = sent_one(&bench) else {
            panic!("the reject went out")
        };
        assert_eq!(draft, draft_id(7));
        assert!(modal.busy());

        bench.keys =
            crate::keys::load_str("version = 2\n[backlog.item]\nreject_draft = [\"ctrl-j\"]\n")
                .expect("the file loads");
        let mut modal = open_draft(&bench, 9);
        ctrl(&bench, &mut modal, 'r');
        assert!(bench.sent().is_empty(), "the old key does nothing");
        assert!(!modal.busy());
        ctrl(&bench, &mut modal, 'j');
        let StoreRequest::RejectRequirementDraft { draft, .. } = sent_one(&bench) else {
            panic!("the rebound key rejected")
        };
        assert_eq!(draft, draft_id(9));
    }

    /// A typed review declines the reject act the stack admits.
    #[tokio::test]
    async fn a_typed_review_declines_ctrl_r() {
        let bench = Bench::new().await;
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.fallback(&mut modal, "Runs pause.");

        let outcome = ctrl(&bench, &mut modal, 'r');

        // As a chord no stack binds at all: the modal's rest, which passes it to the shell.
        assert_eq!(outcome, ctrl(&bench, &mut modal, 'x'));
        assert!(bench.sent().is_empty());
        assert_eq!(modal.stage, Stage::Review);
        assert!(!modal.busy());
    }

    /// A typed review mid-mint says nothing of `ctrl-r`: its reject is a draft's, so the key
    /// falls through as it did before M4, while the typed path's own `Enter` still says what
    /// is in flight.
    #[tokio::test]
    async fn a_typed_review_mid_mint_does_not_call_ctrl_r_in_flight() {
        let bench = Bench::new().await;
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.fallback(&mut modal, "Runs pause.");
        let _ = bench.create(&mut modal);
        assert!(modal.busy(), "the batch is in flight");
        let said = modal.said().map(str::to_owned);

        let outcome = ctrl(&bench, &mut modal, 'r');

        assert_eq!(outcome, ctrl(&bench, &mut modal, 'x'), "the modal's rest");
        assert_eq!(modal.said().map(str::to_owned), said, "nothing is said");
        assert!(bench.sent().is_empty());

        bench.key(&mut modal, KeyCode::Enter);
        assert_eq!(
            modal.said(),
            Some(crate::ui::tabs::workspaces::requirements::in_flight(MINT_NAME).as_str())
        );
    }

    #[tokio::test]
    async fn esc_closes_a_draft_review_and_leaves_the_draft_pending() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);

        assert_eq!(bench.key(&mut modal, KeyCode::Esc), ModalOutcome::Close);

        assert!(bench.sent().is_empty());
    }

    #[tokio::test]
    async fn a_refused_decision_is_said_on_the_review_and_keeps_its_texts() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);
        bench.char(&mut modal, 'l');
        bench.key(&mut modal, KeyCode::Enter);
        let _ = bench.sent();

        bench.reply(
            &mut modal,
            &StoreReply::Failed {
                request: DRAFT_ACCEPT_NAME,
                message: "constraint: nope".to_owned(),
            },
        );

        assert!(!modal.busy());
        assert_eq!(modal.said(), Some("constraint: nope"));
        assert_eq!(modal.rows[0].priority, Priority::Later, "the texts stay");
        // And it can be sent again.
        bench.key(&mut modal, KeyCode::Enter);
        assert!(matches!(
            sent_one(&bench),
            StoreRequest::AcceptRequirementDraft { .. }
        ));
    }

    #[tokio::test]
    async fn a_draft_review_draws_its_title_crumb_hint_and_parts() {
        let bench = bench().await;
        let mut modal = open_draft(&bench, 7);

        let frame = drawn(&bench, &modal);

        assert!(
            frame.contains("draft:7 \u{b7} split W-PLT-1 \u{b7} agy:FIX-1"),
            "{frame}"
        );
        assert!(!frame.contains("describe"), "no describe crumb: {frame}");
        assert!(frame.contains("review"), "{frame}");
        assert!(frame.contains("Why the agent proposes it"), "{frame}");
        assert!(frame.contains("Why one."), "{frame}");
        assert!(frame.contains("Refines \u{2191} W-PLT-1"), "{frame}");
        assert!(frame.contains("Parts \u{b7} 2 of 2 kept"), "{frame}");
        assert!(frame.contains("[x] agy DRV Part 0 of draft 7."), "{frame}");
        assert!(frame.contains("[x] htui ENT Part 1 of draft 7."), "{frame}");
        for hint in ["Enter accept", "Ctrl+r reject", "Esc close"] {
            assert!(frame.contains(hint), "`{hint}`: {frame}");
        }
        bench.key(&mut modal, KeyCode::Char(' '));
        let frame = drawn(&bench, &modal);
        assert!(frame.contains("Parts \u{b7} 1 of 2 kept"), "{frame}");
        assert!(frame.contains("[ ] agy DRV Part 0 of draft 7."), "{frame}");
    }

    #[tokio::test]
    async fn the_typed_path_draws_as_it_did() {
        let bench = Bench::new().await;
        let mut modal = bench.open(Owner::Workspace, Cursor::default());
        bench.fallback(&mut modal, "Runs pause.");

        let frame = drawn(&bench, &modal);

        assert!(frame.contains("new requirement \u{b7} Platform"), "{frame}");
        assert!(
            frame.contains("describe \u{203a} rewrite \u{203a} review"),
            "{frame}"
        );
        assert!(!frame.contains("Ctrl+r"), "no reject hint: {frame}");
    }
}
