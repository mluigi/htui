//! Tests of `requirements`.
#![cfg(test)]

use super::{HINT_WRITES, Mode, Notice, Owner, RequirementsView, Revealed, Row, SAVING, View};
use crate::app::{Action, Ctx, Emit, Handled, RevealTarget, TopBarState};
use crate::keys::{Keys, views};
use crate::requirements::MINT_NAME;
use crate::requirements::{
    self, READ_NAME, Refines, RequirementDraft, RequirementWrite, RequirementsSnapshot,
    not_the_maintainer,
};
use crate::store_worker::{NO_LIGHT_MODEL, Origin, REQUIREMENT_REWRITE, StoreReply, StoreRequest};
use crate::ui::TextField;
use crate::ui::Theme;
use crate::ui::shell::PaneId;
use crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST;
use crate::ui::tabs::workspaces::WorkspacesTab;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use htui_core::fixtures::ids;
use htui_core::model::{ProjectRef, RequirementId, RequirementState, Scope, WorkspaceSummary};
use htui_core::store::{MemStore, StoreError, requirement_withdrawn};
use htui_store::{Backend, DATABASE_UNREACHABLE};
use ratatui::style::Style;

/// The demo's Platform snapshot (its scope row, `htui` and `agy`), its projects and its
/// scope.
pub(crate) async fn platform() -> (RequirementsSnapshot, Vec<ProjectRef>, Scope) {
    let (snapshot, summary) = platform_summary().await;
    let scope = Scope::from_workspace(&summary);
    (snapshot, summary.projects, scope)
}

/// The demo's Platform snapshot and its workspace summary.
async fn platform_summary() -> (RequirementsSnapshot, WorkspaceSummary) {
    let store = MemStore::demo();
    let workspace = store
        .workspaces()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|workspace| workspace.slug == "platform")
        .expect("the demo holds `platform`");
    let scope = Scope::from_workspace(&workspace);
    let snapshot = requirements::snapshot(&Backend::memory(store), &scope)
        .await
        .expect("the demo's requirements");
    (snapshot, workspace)
}

/// The ids of the draft rows' fixtures.
pub(crate) fn draft_id(at: u128) -> htui_core::model::DraftId {
    htui_core::model::DraftId::from_uuid(uuid::Uuid::from_u128(0x7000 + at))
}

/// A pending draft, the way the store lists one.
pub(crate) fn pending(
    at: u128,
    op: htui_core::model::RequirementDraftOp,
    project: htui_core::model::ProjectId,
    target: Option<RequirementId>,
    parts: &[(
        htui_core::model::ProjectId,
        htui_core::model::RequirementAreaId,
        &str,
    )],
) -> htui_core::model::StoredRequirementDraft {
    htui_core::model::StoredRequirementDraft {
        id: draft_id(at),
        number: i64::try_from(at).expect("a small number"),
        op,
        project_id: project,
        target_id: target,
        base_version: matches!(
            op,
            htui_core::model::RequirementDraftOp::Amend
                | htui_core::model::RequirementDraftOp::Withdraw
        )
        .then_some(2),
        body: None,
        rationale: None,
        priority: None,
        why: "Why one.\nA second line.".to_owned(),
        parts: parts
            .iter()
            .enumerate()
            .map(|(position, &(project_id, area_id, code))| {
                htui_core::model::RequirementDraftPart {
                    position: i16::try_from(position).expect("a few parts"),
                    area_id,
                    project_id,
                    area_code: code.to_owned(),
                    body: format!("Part {position} of draft {at}."),
                    rationale: String::new(),
                    priority: htui_core::model::Priority::Must,
                    minted_id: None,
                }
            })
            .collect(),
        run_id: htui_core::model::RunId::new(),
        step_id: None,
        status: htui_core::model::DraftStatus::Pending,
        applied_version: None,
        decided_by: None,
        decided_at: None,
        reason: None,
        created_at: chrono::DateTime::UNIX_EPOCH,
    }
}

/// `snapshot` with three drafts: draft 7 splits `W-PLT-1` into `agy`'s `DRV` and `htui`'s
/// `ENT`; draft 8 amends `R-ENT-1`; draft 9 is a new requirement of `agy`'s own `DRV`.
pub(crate) fn with_drafts(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
    snapshot.drafts = vec![
        pending(
            7,
            htui_core::model::RequirementDraftOp::Split,
            ids::PROJECT_SCOPE_PLATFORM,
            Some(ids::REQ_PLT_1),
            &[
                (ids::PROJECT_AGY, ids::AREA_DRV, "DRV"),
                (ids::PROJECT_HTUI, ids::AREA_ENT, "ENT"),
            ],
        ),
        pending(
            8,
            htui_core::model::RequirementDraftOp::Amend,
            ids::PROJECT_HTUI,
            Some(ids::REQ_ENT_1),
            &[],
        ),
        pending(
            9,
            htui_core::model::RequirementDraftOp::New,
            ids::PROJECT_AGY,
            None,
            &[(ids::PROJECT_AGY, ids::AREA_DRV, "DRV")],
        ),
    ];
    // The amend changes the body and the priority and leaves the rationale as it is.
    snapshot.drafts[1].body = Some("A tighter body.".to_owned());
    snapshot.drafts[1].priority = Some(htui_core::model::Priority::Later);
    snapshot.proposers = snapshot
        .drafts
        .iter()
        .map(|draft| (draft.id, "agy:FIX-1".to_owned()))
        .collect();
    snapshot
}

/// `snapshot` and draft 10, a withdraw of `R-STO-1`.
pub(crate) fn with_withdraw_draft(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
    let draft = pending(
        10,
        htui_core::model::RequirementDraftOp::Withdraw,
        ids::PROJECT_HTUI,
        Some(ids::REQ_STO_1),
        &[],
    );
    snapshot.proposers.insert(draft.id, "agy:FIX-1".to_owned());
    snapshot.drafts.push(draft);
    snapshot
}

/// The worker's review of draft `at` of `snapshot`: its target as the snapshot holds it and a
/// split's places.
pub(crate) fn review_of(
    snapshot: &RequirementsSnapshot,
    at: u128,
) -> requirements::RequirementDraftReview {
    let draft = snapshot
        .drafts
        .iter()
        .find(|draft| draft.id == draft_id(at))
        .cloned()
        .expect("the fixture holds the draft");
    let slug = |project| {
        if project == ids::PROJECT_AGY {
            "agy"
        } else {
            "htui"
        }
    };
    requirements::RequirementDraftReview {
        proposer: "agy:FIX-1".to_owned(),
        target: draft
            .target_id
            .and_then(|id| snapshot.requirement(id).cloned()),
        owner_slug: "htui".to_owned(),
        places: draft
            .parts
            .iter()
            .map(|part| (slug(part.project_id).to_owned(), part.area_code.clone()))
            .collect(),
        stale: false,
        draft,
    }
}

/// A view on `snapshot`, `htui`'s tree, R-ENT-1 selected.
fn view_on(snapshot: RequirementsSnapshot, summary: &WorkspaceSummary) -> RequirementsView {
    RequirementsView {
        scope: Some(Scope::from_workspace(summary)),
        labels: Some((summary.slug.clone(), summary.projects.clone())),
        owner: Some(Owner::Project(ids::PROJECT_HTUI)),
        snapshot: Some(snapshot),
        selected: Some(Row::Requirement(ids::REQ_ENT_1)),
        ..RequirementsView::default()
    }
}

/// Everything a `Ctx` borrows; the detail pane (the tree) is focused.
struct Bench {
    scope: Scope,
    summary: WorkspaceSummary,
    projects: Vec<ProjectRef>,
    top_bar: TopBarState,
    keys: Keys,
    theme: Theme,
    emit: Emit,
}

impl Bench {
    fn new(summary: WorkspaceSummary) -> Self {
        Self {
            scope: Scope::from_workspace(&summary),
            projects: summary.projects.clone(),
            summary,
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
        .with_focus(PaneId::Detail)
    }

    fn view(&self, snapshot: RequirementsSnapshot) -> RequirementsView {
        view_on(snapshot, &self.summary)
    }

    fn key(&self, view: &mut RequirementsView, code: KeyCode) -> Handled {
        view.on_key(KeyEvent::from(code), &mut self.ctx())
    }

    fn key_at(&self, view: &mut RequirementsView, focus: PaneId, code: KeyCode) -> Handled {
        view.on_key(KeyEvent::from(code), &mut self.ctx().with_focus(focus))
    }

    fn reply(&self, view: &mut RequirementsView, reply: &StoreReply) {
        view.on_reply(reply, &mut self.ctx());
    }

    fn typed(&self, view: &mut RequirementsView, text: &str) {
        for c in text.chars() {
            self.key(view, KeyCode::Char(c));
        }
    }
}

/// The demo's Platform snapshot, a bench over it.
async fn bench() -> (RequirementsSnapshot, Bench) {
    let (snapshot, summary) = platform_summary().await;
    (snapshot, Bench::new(summary))
}

fn requests(actions: &[Action]) -> Vec<&StoreRequest> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn errors(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Error(message) => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

/// `Ctrl+S`: a form's save.
fn save(bench: &Bench, view: &mut RequirementsView) {
    view.on_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        &mut bench.ctx(),
    );
}

/// R-ENT-1 at `version` in `state`, everything else as the demo has it.
fn with_ent_1(
    mut snapshot: RequirementsSnapshot,
    version: i32,
    state: RequirementState,
) -> RequirementsSnapshot {
    for entry in &mut snapshot.projects {
        for row in &mut entry.requirements {
            if row.id == ids::REQ_ENT_1 {
                row.version = version;
                row.state = state;
            }
        }
    }
    snapshot
}

/// MOD-118 M3: `n` opens the new-requirement modal on the cursor, `body` is typed and sent
/// for a rewrite the light model is not set for (D9), and `Enter` sends the review as typed:
/// the batch it sent, in flight.
fn create(bench: &Bench, view: &mut RequirementsView, body: &str) -> Vec<RequirementDraft> {
    bench.key(view, KeyCode::Char('n'));
    assert!(view.composing(), "the modal opened");
    bench.typed(view, body);
    bench.key(view, KeyCode::Enter);
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::RequirementRewrite { .. }]
        ),
        "the rewrite went out: {sent:?}"
    );
    bench.reply(
        view,
        &StoreReply::Failed {
            request: REQUIREMENT_REWRITE,
            message: NO_LIGHT_MODEL.to_owned(),
        },
    );
    bench.key(view, KeyCode::Enter);
    let sent = bench.emit.take();
    let [StoreRequest::MintRequirements { batch, .. }] = requests(&sent)[..] else {
        panic!("the batch went out: {sent:?}")
    };
    batch.clone()
}

/// [`create`]: the batch's request name.
fn mint(bench: &Bench, view: &mut RequirementsView, body: &str) -> &'static str {
    create(bench, view, body);
    MINT_NAME
}

/// The open modal's head body on its review.
fn draft(view: &RequirementsView) -> Option<&str> {
    view.compose
        .as_ref()
        .and_then(|compose| compose.head_body())
}

/// The open modal's own line.
fn modal_said(view: &RequirementsView) -> Option<&str> {
    view.compose.as_ref().and_then(|compose| compose.said())
}

/// Opens the amend form on R-ENT-1, appends to its body, names ANA-2 and saves.
fn amend(bench: &Bench, view: &mut RequirementsView) -> &'static str {
    bench.key(view, KeyCode::Char('e'));
    bench.key(view, KeyCode::End);
    bench.typed(view, " Mine.");
    for _ in 0..3 {
        bench.key(view, KeyCode::Tab);
    }
    bench.typed(view, "ANA-2");
    bench.key(view, KeyCode::Enter);
    let sent = bench.emit.take();
    let [request @ StoreRequest::AmendRequirement { .. }] = requests(&sent)[..] else {
        panic!("the amend went out: {sent:?}")
    };
    request.name()
}

/// MOD-118 M4 D13, D14, D15: the requirement drafts on the sub-tab: the reveal, the reviews
/// by operation, the accept and the reject, and what a decision leaves behind.
mod drafts {
    use super::{
        Bench, bench, draft_id, errors, requests, review_of, with_drafts, with_withdraw_draft,
    };
    use crate::app::{Action, Handled, RevealTarget};
    use crate::requirements::{DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, RequirementsSnapshot};
    use crate::store_worker::{StoreReply, StoreRequest};
    use crate::ui::tabs::workspaces::requirements::forms::{FormFocus, FormTarget, WithdrawForm};
    use crate::ui::tabs::workspaces::requirements::tree::Row;
    use crate::ui::tabs::workspaces::requirements::{
        Mode, Notice, RequirementsView, draft_is_stale,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use htui_core::fixtures::ids;
    use htui_core::model::{DraftStatus, Priority, RequirementDraftText, RequirementState, Scope};
    use htui_core::store::{StoreError, draft_decided, requirement_draft_stale};

    /// `ctrl-<c>`.
    fn ctrl(bench: &Bench, view: &mut RequirementsView, c: char) {
        view.on_key(
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
            &mut bench.ctx(),
        );
    }

    /// A bench and a view on the snapshot holding drafts 7 (a split), 8 (an amend of R-ENT-1),
    /// 9 (a new in agy's DRV) and 10 (a withdraw of R-STO-1).
    async fn drafted() -> (RequirementsSnapshot, Bench, RequirementsView) {
        let (snapshot, bench) = bench().await;
        let snapshot = with_withdraw_draft(with_drafts(snapshot));
        let view = bench.view(snapshot.clone());
        (snapshot, bench, view)
    }

    /// The review of draft `at` asked for and answered, as the tab's reveal does.
    fn reviewed(
        snapshot: &RequirementsSnapshot,
        bench: &Bench,
        view: &mut RequirementsView,
        at: u128,
    ) {
        let draft = snapshot
            .drafts
            .iter()
            .find(|d| d.id == draft_id(at))
            .expect("held");
        view.review_draft(draft.reference(), &bench.ctx());
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent)[..],
                [StoreRequest::RequirementDraftReview { draft: asked, .. }] if *asked == draft.id
            ),
            "{sent:?}"
        );
        bench.reply(
            view,
            &StoreReply::RequirementDraftReview(Box::new(review_of(snapshot, at))),
        );
    }

    /// The one request the last key sent.
    fn sent_one(bench: &Bench) -> StoreRequest {
        let sent = bench.emit.take();
        match requests(&sent)[..] {
            [request] => request.clone(),
            ref other => panic!("one request went out: {other:?} of {sent:?}"),
        }
    }

    #[tokio::test]
    async fn enter_on_a_draft_row_reveals_it_as_the_waiting_list_does() {
        let (_, bench, mut view) = drafted().await;
        view.selected = Some(Row::Draft(draft_id(8)));

        assert_eq!(bench.key(&mut view, KeyCode::Enter), Handled::Consumed);

        let actions = bench.emit.take();
        let [Action::Reveal(RevealTarget::RequirementDraft { draft, key })] = &actions[..] else {
            panic!("the reveal went out: {actions:?}")
        };
        assert_eq!((draft.number, key.as_str()), (8, "draft:8"));
        assert_eq!(draft.id, draft_id(8));
        assert!(
            matches!(view.mode, Mode::Browse),
            "opened by the answer, not by the key"
        );
    }

    #[tokio::test]
    async fn only_the_asked_for_review_opens() {
        let (snapshot, bench, mut view) = drafted().await;
        let asked = snapshot.drafts[1].reference();
        view.review_draft(asked, &bench.ctx());
        let _ = bench.emit.take();

        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 7))),
        );
        assert!(
            !view.composing() && matches!(view.mode, Mode::Browse),
            "another draft's"
        );

        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
        );
        assert!(matches!(view.mode, Mode::Requirement(_)));
        // And an answer nobody asked for, after it, opens nothing.
        bench.key(&mut view, KeyCode::Esc);
        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
        );
        assert!(matches!(view.mode, Mode::Browse));
    }

    /// A new or a split opens M3's modal on its review, with nothing sent and nothing to
    /// describe.
    #[tokio::test]
    async fn a_new_or_split_draft_opens_the_modal() {
        let (snapshot, bench, mut view) = drafted().await;
        for at in [7, 9] {
            reviewed(&snapshot, &bench, &mut view, at);
            assert!(view.composing(), "draft {at}");
            assert_eq!(
                view.compose.as_ref().and_then(|modal| modal.draft_ref()),
                Some(
                    snapshot
                        .drafts
                        .iter()
                        .find(|d| d.id == draft_id(at))
                        .expect("held")
                        .reference()
                )
            );
            assert!(bench.emit.take().is_empty(), "opening sends nothing");
            bench.key(&mut view, KeyCode::Esc);
            assert!(!view.composing(), "`Esc` closes it");
            assert!(
                bench.emit.take().is_empty(),
                "and sends nothing: the draft stays pending"
            );
        }
    }

    #[tokio::test]
    async fn an_amend_draft_form_is_prefilled_from_the_head_overlaid_with_the_draft() {
        let (snapshot, bench, mut view) = drafted().await;

        reviewed(&snapshot, &bench, &mut view, 8);

        let Mode::Requirement(form) = &view.mode else {
            panic!("the amend form opened: {:?}", view.mode)
        };
        let FormTarget::AmendDraft {
            note,
            id,
            key,
            expected_version,
        } = &form.target
        else {
            panic!("a draft's form: {:?}", form.target)
        };
        assert_eq!(
            (note.draft.number, note.proposer.as_str()),
            (8, "agy:FIX-1")
        );
        assert_eq!(
            (*id, key.as_str(), *expected_version),
            (ids::REQ_ENT_1, "R-ENT-1", 2)
        );
        // The draft changes the body and the priority; the rationale is the head's.
        assert_eq!(form.body.text(), "A tighter body.");
        assert_eq!(form.rationale.text(), "Keys are what people type.");
        assert_eq!(form.priority, Priority::Later);
        assert_eq!(form.focus, FormFocus::Body);
        assert_eq!(view.notice, None, "the head has not moved");
        // The row's owner is selected behind the form, and the tab told to select its entry.
        assert_eq!(view.selected, Some(Row::Draft(draft_id(8))));
        assert_eq!(
            view.take_landed(),
            Some(super::Owner::Project(ids::PROJECT_HTUI))
        );
    }

    #[tokio::test]
    async fn an_amend_draft_save_sends_accept_without_a_deciding_key() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        // No deciding field to cycle to: Tab goes Body, Rationale, Priority, Body.
        for _ in 0..3 {
            bench.key(&mut view, KeyCode::Tab);
        }
        let Mode::Requirement(form) = &view.mode else {
            panic!("{:?}", view.mode)
        };
        assert_eq!(form.focus, FormFocus::Body, "three fields only");
        bench.key(&mut view, KeyCode::End);
        bench.typed(&mut view, " More.");

        super::save(&bench, &mut view);

        let StoreRequest::AcceptRequirementDraft {
            scope,
            draft,
            texts,
        } = sent_one(&bench)
        else {
            panic!("the accept went out")
        };
        assert_eq!(scope, bench.scope);
        assert_eq!(draft, draft_id(8));
        assert_eq!(
            texts,
            [RequirementDraftText {
                position: 0,
                body: "A tighter body. More.".to_owned(),
                rationale: "Keys are what people type.".to_owned(),
                priority: Priority::Later,
            }]
        );
        assert_eq!(view.busy, Some(DRAFT_ACCEPT_NAME));
    }

    #[tokio::test]
    async fn a_blank_body_is_refused_before_the_accept_is_sent() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        let Mode::Requirement(form) = &mut view.mode else {
            panic!("{:?}", view.mode)
        };
        form.body = crate::ui::TextArea::with_text("  ");

        super::save(&bench, &mut view);

        assert!(requests(&bench.emit.take()).is_empty());
        assert_eq!(
            view.notice,
            Some(Notice::Error(crate::requirements::BLANK_BODY.to_owned()))
        );
    }

    #[tokio::test]
    async fn a_withdraw_draft_skips_the_deciding_key() {
        let (snapshot, bench, mut view) = drafted().await;

        reviewed(&snapshot, &bench, &mut view, 10);

        let Mode::Withdraw(form) = &view.mode else {
            panic!("the withdraw form opened: {:?}", view.mode)
        };
        assert!(
            matches!(form, WithdrawForm::Typed { .. }),
            "straight to the typed key"
        );
        assert_eq!(form.key(), "R-STO-1");
        assert_eq!(form.draft().map(|note| note.draft.number), Some(10));
        // The wrong key is refused as ever.
        bench.typed(&mut view, "R-STO-2");
        bench.key(&mut view, KeyCode::Enter);
        assert!(requests(&bench.emit.take()).is_empty());
        assert_eq!(
            view.notice,
            Some(Notice::Error(
                super::super::NOT_THE_REQUIREMENT_KEY.to_owned()
            ))
        );
        // The right one accepts, with no text and no deciding key.
        bench.typed(&mut view, "R-STO-1");
        bench.key(&mut view, KeyCode::Enter);
        let StoreRequest::AcceptRequirementDraft { draft, texts, .. } = sent_one(&bench) else {
            panic!("the accept went out")
        };
        assert_eq!((draft, texts), (draft_id(10), Vec::new()));
        assert_eq!(view.busy, Some(DRAFT_ACCEPT_NAME));
    }

    /// The head moved on since the draft was proposed: the review says so, and `ctrl-s` still
    /// sends: the store's refusal lands in the notice, the form keeping its text.
    #[tokio::test]
    async fn a_stale_accept_lands_in_the_notice() {
        let (snapshot, bench, mut view) = drafted().await;
        let mut review = review_of(&snapshot, 8);
        review.stale = true;
        review.target.as_mut().expect("a target").version = 3;
        let draft = snapshot.drafts[1].reference();
        view.review_draft(draft, &bench.ctx());
        let _ = bench.emit.take();
        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftReview(Box::new(review)),
        );
        assert_eq!(
            view.notice,
            Some(Notice::Error(draft_is_stale("R-ENT-1", 3, 2))),
            "{}",
            draft_is_stale("R-ENT-1", 3, 2)
        );
        assert_eq!(
            draft_is_stale("R-ENT-1", 3, 2),
            "R-ENT-1 is at version 3 now; this draft is against 2: reject it, or ask for a \
                 new one"
        );

        super::save(&bench, &mut view);
        let _ = sent_one(&bench);
        let said =
            StoreError::Constraint(requirement_draft_stale(draft, "R-ENT-1", 2, 3)).to_string();
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: DRAFT_ACCEPT_NAME,
                message: said.clone(),
            },
        );

        assert_eq!(view.notice, Some(Notice::Error(said)));
        assert_eq!(view.busy, None);
        let Mode::Requirement(form) = &view.mode else {
            panic!("the form stays: {:?}", view.mode)
        };
        assert_eq!(form.body.text(), "A tighter body.", "its text is kept");
    }

    #[tokio::test]
    async fn ctrl_r_rejects_a_draft_in_either_form_and_a_requirement_s_own_declines_it() {
        let (snapshot, bench, mut view) = drafted().await;
        for at in [8, 10] {
            reviewed(&snapshot, &bench, &mut view, at);
            ctrl(&bench, &mut view, 'r');
            let StoreRequest::RejectRequirementDraft { scope, draft } = sent_one(&bench) else {
                panic!("the reject went out for draft {at}")
            };
            assert_eq!((scope, draft), (bench.scope.clone(), draft_id(at)));
            assert_eq!(view.busy, Some(DRAFT_REJECT_NAME));
            // Busy: another reject says so, as the modal does, and sends nothing.
            ctrl(&bench, &mut view, 'r');
            assert!(requests(&bench.emit.take()).is_empty());
            assert_eq!(
                view.notice,
                Some(Notice::Error(super::super::in_flight(DRAFT_REJECT_NAME))),
                "draft {at}"
            );
            assert_eq!(view.busy, Some(DRAFT_REJECT_NAME), "still the first");
            view.busy = None;
            bench.key(&mut view, KeyCode::Esc);
            assert!(matches!(view.mode, Mode::Browse), "draft {at}");
            let _ = bench.emit.take();
        }

        // `e` on a requirement: no draft behind the form, so the key does nothing.
        view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
        bench.key(&mut view, KeyCode::Char('e'));
        assert!(matches!(view.mode, Mode::Requirement(_)));
        ctrl(&bench, &mut view, 'r');
        assert!(
            bench.emit.take().is_empty(),
            "an amend of a requirement itself"
        );
        assert!(view.busy.is_none());
        assert!(!view.offers(crate::keys::Act::DraftReject));
    }

    #[tokio::test]
    async fn the_reject_key_is_offered_while_a_draft_is_under_review() {
        let (snapshot, bench, mut view) = drafted().await;
        assert!(!view.offers(crate::keys::Act::DraftReject));
        reviewed(&snapshot, &bench, &mut view, 8);
        assert!(view.offers(crate::keys::Act::DraftReject));
        assert!(
            !view.offers(crate::keys::Act::FormSave),
            "only the reject is situational"
        );
        bench.key(&mut view, KeyCode::Esc);
        reviewed(&snapshot, &bench, &mut view, 7);
        assert!(
            view.offers(crate::keys::Act::DraftReject),
            "the modal's too"
        );
        // Closed, and the key is no one's again.
        bench.key(&mut view, KeyCode::Esc);
        assert!(!view.offers(crate::keys::Act::DraftReject));
    }

    /// The form's hint row names the accept and the reject keys.
    #[tokio::test]
    async fn the_draft_form_hints_accept_and_reject() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        let line = view
            .keys_line(&bench.keys, &bench.theme)
            .expect("a hint")
            .to_string();
        assert!(
            line.contains("Ctrl+s accept") && line.contains("Ctrl+r reject"),
            "{line}"
        );
        bench.key(&mut view, KeyCode::Esc);
        reviewed(&snapshot, &bench, &mut view, 10);
        let line = view
            .keys_line(&bench.keys, &bench.theme)
            .expect("a hint")
            .to_string();
        assert!(
            line.contains("Enter accept") && line.contains("Ctrl+r reject"),
            "{line}"
        );
    }

    /// A decision closes the review, takes the re-read, says so on the status line and the
    /// pane, and asks for the waiting list again; an accept lands on what it wrote.
    #[tokio::test]
    async fn a_decision_closes_the_form_and_reads_the_waiting_list_again() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        super::save(&bench, &mut view);
        let _ = bench.emit.take();
        let mut fresh = snapshot.clone();
        fresh.drafts.retain(|draft| draft.id != draft_id(8));
        let draft = snapshot.drafts[1].reference();

        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftDecided {
                draft,
                accepted: Some(vec!["R-ENT-1".to_owned()]),
                snapshot: Some(Box::new(fresh)),
            },
        );

        assert!(matches!(view.mode, Mode::Browse));
        assert_eq!(view.busy, None);
        let actions = bench.emit.take();
        assert_eq!(errors(&actions), ["draft:8 accepted: R-ENT-1"]);
        assert!(
            requests(&actions).iter().any(|request| matches!(
                request,
                StoreRequest::Waiting { scope } if *scope == bench.scope
            )),
            "the waiting list is read again: {actions:?}"
        );
        assert_eq!(
            view.notice,
            Some(Notice::Info("draft:8 accepted: R-ENT-1".to_owned()))
        );
        assert_eq!(view.snapshot.as_ref().map(|s| s.drafts.len()), Some(3));
        assert_eq!(
            view.selected,
            Some(Row::Requirement(ids::REQ_ENT_1)),
            "on what it wrote"
        );
    }

    #[tokio::test]
    async fn a_rejection_says_so_and_closes_the_modal() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 7);
        ctrl(&bench, &mut view, 'r');
        let StoreRequest::RejectRequirementDraft { draft, .. } = sent_one(&bench) else {
            panic!("the reject went out")
        };
        assert_eq!(draft, draft_id(7));

        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftDecided {
                draft: snapshot.drafts[0].reference(),
                accepted: None,
                snapshot: None,
            },
        );

        assert!(!view.composing());
        let actions = bench.emit.take();
        assert_eq!(errors(&actions), ["draft:7 rejected"]);
        assert!(
            requests(&actions)
                .iter()
                .any(|request| matches!(request, StoreRequest::Waiting { .. }))
        );
        // The re-read failed: said, with the way back, and the held read stays.
        let Some(Notice::Error(said)) = &view.notice else {
            panic!("{:?}", view.notice)
        };
        assert!(said.starts_with("draft:7 rejected"), "{said}");
        assert!(said.contains("re-read"), "{said}");
    }

    /// A refusal on the modal is said on its review, which keeps its texts; a draft decided
    /// elsewhere closes it.
    #[tokio::test]
    async fn a_refused_decision_stays_on_the_modal_and_a_decided_draft_closes_it() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 7);
        bench.key(&mut view, KeyCode::Enter);
        let _ = sent_one(&bench);
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: DRAFT_ACCEPT_NAME,
                message: StoreError::Constraint(crate::requirements::not_the_maintainer("htui"))
                    .to_string(),
            },
        );
        assert!(view.composing(), "the review stays");
        assert!(
            super::modal_said(&view).is_some_and(|said| said.contains("only the owner of htui")),
            "{:?}",
            super::modal_said(&view)
        );

        bench.key(&mut view, KeyCode::Enter);
        let _ = sent_one(&bench);
        let decided = StoreError::Constraint(draft_decided(
            snapshot.drafts[0].reference(),
            DraftStatus::Rejected,
        ))
        .to_string();
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: DRAFT_ACCEPT_NAME,
                message: decided,
            },
        );
        assert!(!view.composing(), "closed: decided elsewhere");
        assert_eq!(
            view.notice,
            Some(Notice::Info(
                "draft:7 is already rejected; its review is closed".to_owned()
            ))
        );
        assert!(
            requests(&bench.emit.take())
                .iter()
                .any(|request| matches!(request, StoreRequest::Waiting { .. }))
        );
    }

    #[tokio::test]
    async fn a_form_refused_with_a_decided_draft_closes() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        super::save(&bench, &mut view);
        let _ = sent_one(&bench);
        let gone = StoreError::NotFound {
            entity: "requirement_draft",
            id: draft_id(8).to_string(),
        }
        .to_string();

        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: DRAFT_ACCEPT_NAME,
                message: gone,
            },
        );

        assert!(matches!(view.mode, Mode::Browse));
        assert_eq!(
            view.notice,
            Some(Notice::Info(
                "draft:8 is gone; its review is closed".to_owned()
            ))
        );
    }

    /// A review answered before the first read landed waits for it.
    #[tokio::test]
    async fn a_review_that_beats_the_read_opens_with_it() {
        let (snapshot, bench) = bench().await;
        let snapshot = with_drafts(snapshot);
        let mut view = bench.view(snapshot.clone());
        view.snapshot = None;
        let draft = snapshot.drafts[1].reference();
        view.review_draft(draft, &bench.ctx());
        let _ = bench.emit.take();

        bench.reply(
            &mut view,
            &StoreReply::RequirementDraftReview(Box::new(review_of(&snapshot, 8))),
        );
        assert!(matches!(view.mode, Mode::Browse), "no read to open it over");

        bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
        assert!(matches!(view.mode, Mode::Requirement(_)));
    }

    /// A review refused (offline, a draft gone) is a notice.
    #[tokio::test]
    async fn a_refused_review_is_a_notice() {
        let (snapshot, bench, mut view) = drafted().await;
        let draft = snapshot.drafts[1].reference();
        view.review_draft(draft, &bench.ctx());
        let _ = bench.emit.take();

        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: crate::requirements::DRAFT_REVIEW_NAME,
                message: htui_store::DATABASE_UNREACHABLE.to_owned(),
            },
        );

        assert_eq!(
            view.notice,
            Some(Notice::Error(htui_store::DATABASE_UNREACHABLE.to_owned()))
        );
        assert!(view.review_asked.is_none());
        assert!(RequirementsView::absorbs(DRAFT_ACCEPT_NAME));
        assert!(RequirementsView::absorbs(DRAFT_REJECT_NAME));
        assert!(RequirementsView::absorbs(
            crate::requirements::DRAFT_REVIEW_NAME
        ));
    }

    /// A form with a draft's text open: the reveal keeps its text and says why nothing moved
    /// (the sub-tab's `refuse_over_form`), the modal's own line too.
    #[tokio::test]
    async fn an_open_review_keeps_its_text_against_a_reveal() {
        let (snapshot, bench, mut view) = drafted().await;
        reviewed(&snapshot, &bench, &mut view, 8);
        assert!(view.refuse_over_form());
        assert_eq!(
            view.notice,
            Some(Notice::Error(
                crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST.to_owned()
            ))
        );
        bench.key(&mut view, KeyCode::Esc);
        reviewed(&snapshot, &bench, &mut view, 7);
        assert!(view.refuse_over_form());
        assert_eq!(
            super::modal_said(&view),
            Some(crate::ui::tabs::registry::CLOSE_THE_FIELD_FIRST)
        );
    }

    /// D10: a draft row is a place: its cursor restores it, and a draft the read no longer
    /// holds moves nothing.
    #[tokio::test]
    async fn a_draft_row_restores_by_its_cursor() {
        let (snapshot, bench, mut view) = drafted().await;
        view.selected = Some(Row::Draft(draft_id(8)));
        let cursor = view.row_cursor().expect("a cursor");
        assert_eq!(cursor, format!("draft:{}:8", draft_id(8)));

        view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
        assert!(view.restore_row(&cursor, &bench.ctx()));
        assert_eq!(view.selected, Some(Row::Draft(draft_id(8))));

        let mut gone = snapshot;
        gone.drafts.retain(|draft| draft.id != draft_id(8));
        view.snapshot = Some(gone);
        view.selected = Some(Row::Requirement(ids::REQ_ENT_1));
        assert!(!view.restore_row(&cursor, &bench.ctx()));
        assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    }

    /// D13: the lower pane on a draft row says what is proposed, why and by whom; a write key
    /// on it has no requirement to act on.
    #[tokio::test]
    async fn the_lower_pane_on_a_draft_row_says_what_is_proposed() {
        let (_, bench, mut view) = drafted().await;
        view.selected = Some(Row::Draft(draft_id(8)));

        let lines: Vec<String> = view
            .detail_lines(60, &bench.theme)
            .iter()
            .map(ToString::to_string)
            .collect();

        assert_eq!(lines[0], "draft:8 \u{b7} amend R-ENT-1");
        assert_eq!(lines[1], "proposed by agy:FIX-1");
        assert!(lines.contains(&"Why one.".to_owned()), "{lines:#?}");
        assert!(lines.contains(&"A tighter body.".to_owned()), "{lines:#?}");
        assert!(
            lines.contains(&"later".to_owned()),
            "the priority: {lines:#?}"
        );
        view.selected = Some(Row::Draft(draft_id(7)));
        let split: Vec<String> = view
            .detail_lines(60, &bench.theme)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            split.contains(&"Part 1 \u{b7} DRV".to_owned()),
            "{split:#?}"
        );
        assert!(
            split.contains(&"Part 2 \u{b7} ENT".to_owned()),
            "{split:#?}"
        );

        for code in ['e', 'W'] {
            bench.key(&mut view, KeyCode::Char(code));
            assert!(requests(&bench.emit.take()).is_empty(), "`{code}`");
            assert!(matches!(view.mode, Mode::Browse), "`{code}` opened no form");
            assert_eq!(
                view.notice,
                Some(Notice::Info(super::super::SELECT_A_REQUIREMENT.to_owned()))
            );
        }
    }

    /// Unused outside these cases.
    #[allow(dead_code)]
    fn _types(_: (RequirementState, Scope)) {}
}

// ---- MOD-118 M2: the graph view ----------------------------------------------------------

/// `agy`'s `↳ FIX-1` row under `R-DRV-1.1`.
const FIX_1_ROW: Row = Row::Covering {
    requirement: ids::REQ_DRV_1_1,
    item: ids::AGY_FIX_1,
    kind: htui_core::model::CitationKind::Addresses,
};

/// A view on `agy`'s entry with `row` selected.
fn agy_view(bench: &Bench, snapshot: RequirementsSnapshot, row: Row) -> RequirementsView {
    let mut view = bench.view(snapshot);
    view.owner = Some(Owner::Project(ids::PROJECT_AGY));
    view.selected = Some(row);
    view
}

/// The requirements whose detail `actions` asked for.
fn details(actions: &[Action]) -> Vec<RequirementId> {
    requests(actions)
        .into_iter()
        .filter_map(|request| match request {
            StoreRequest::RequirementDetail(id) => Some(*id),
            _ => None,
        })
        .collect()
}

/// The view drawn in a `width` x `height` area through `bench`'s ctx, as its rows.
fn drawn(view: &RequirementsView, bench: &Bench, width: u16, height: u16) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    terminal
        .draw(|frame| view.render(frame, frame.area(), &bench.ctx()))
        .expect("the frame draws");
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `W-PLT-1` as a parent of another workspace's (Graphics'), the rest as the demo has it.
fn with_outside_plt_1(mut snapshot: RequirementsSnapshot) -> RequirementsSnapshot {
    let scope_row = snapshot.workspace.take().expect("Platform's scope row");
    let parent = scope_row
        .requirements
        .iter()
        .find(|row| row.id == ids::REQ_PLT_1)
        .expect("W-PLT-1")
        .clone();
    snapshot.outside.push(parent);
    snapshot.outside_owners.insert(
        ids::REQ_PLT_1,
        (ids::WORKSPACE_GRAPHICS, "Graphics".to_owned()),
    );
    snapshot
}

mod forms;
mod graph_view;
mod hints;
mod link_cards;
mod modal;
mod refusals;
mod replies;
mod reveal;
