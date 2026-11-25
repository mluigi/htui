//! The Backlog's writes (MOD-115 M4 T1): the filter form's apply, and the item form's opening,
//! saves and their answers (applied, diverged, failed). MOD-112 M5 D12: the same form opened on
//! a pending draft, accepted or rejected.

use htui_core::model::{
    Draft, DraftId, DraftRef, DraftStatus, ItemId, Status, StatusRequest, StatusRequestId,
};
use htui_core::store::draft::status_request_decided;
use htui_core::store::{StoreError, draft_decided};

use crate::app::{Action, Ctx, Handled, RevealTarget};
use crate::item_writes::{self, ItemDivergence, ItemFormContext, ItemWrite};
use crate::keys::{Act, views};
use crate::store_worker::StoreRequest;
use crate::ui::kit::modal::modal_rest;
use crate::ui::tabs::backlog::filter::{BacklogFilter, FormOutcome};
use crate::ui::tabs::backlog::item_form::{
    Busy, ItemForm, ItemFormOutcome, mint_may_have_landed, mint_may_have_landed_in_the_old_scope,
};
use crate::ui::tabs::backlog::list::Selection;
use crate::ui::tabs::backlog::status_request::{
    Busy as StatusRequestBusy, Outcome as StatusRequestOutcome, StatusRequestModal,
};
use crate::ui::tabs::backlog::{BacklogTab, Opening};
use crate::ui::tabs::registry::Tab;
use crossterm::event::KeyEvent;

impl BacklogTab {
    /// A key while the filter form is open (MOD-13 D1).
    ///
    /// Every plain key the form does not use is consumed; CONTROL, ALT and function keys pass
    /// (`BACKLOG_FILTER`'s modal layer, MOD-67 M5), so `ctrl-c` quits, `Ctrl+f` searches and `F1`
    /// opens help.
    pub(super) fn on_form_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let Some(form) = self.form.as_mut() else {
            return Handled::Pass;
        };
        // MOD-115 M2 RV1 M: the form resolves its acts from the chord pressed (`Ctx::pressed`).
        let pressed = ctx.pressed(&key);
        match form.on_pressed(key, pressed, ctx.keys()) {
            FormOutcome::Pass => {
                return modal_rest(views::BACKLOG_FILTER, pressed);
            }
            FormOutcome::Stay => {}
            FormOutcome::Cancel => self.form = None,
            FormOutcome::Refused(sentence) => ctx.emit(Action::Error(sentence)),
            FormOutcome::Apply(filter) => {
                self.form = None;
                self.apply(filter, ctx);
            }
        }
        Handled::Consumed
    }

    /// Sets the filter and re-reads: one `Items`, the request kind the unfiltered list uses, so
    /// the shell's staleness index supersedes an earlier read (MOD-13 D2). An unchanged filter
    /// still reads.
    pub(super) fn apply(&mut self, filter: BacklogFilter, ctx: &Ctx<'_>) {
        self.filter = filter;
        // A filtered reply must not decide a reveal sent before it (D251): the item may be
        // hidden. An unfiltered one may, and is the read a reveal miss waits for (review N5).
        if !self.filter.is_empty() {
            self.pending_reveal = None;
        }
        ctx.request(self.filter.to_request(ctx.scope));
    }

    /// MOD-13 milestone 2 D7: `N` reads the form's catalogue for the selected item's project, a
    /// selected header's project, else the first scope project. The selected item's kind is the
    /// hint (§9 decision 4).
    pub(super) fn open_new(&mut self, ctx: &Ctx<'_>) {
        let target = match self.selected {
            Some(Selection::Item(_)) => self
                .item()
                .map(|item| (item.project_id, Some(item.kind_id))),
            Some(Selection::Project(project)) => Some((project, None)),
            None => None,
        }
        .or_else(|| ctx.projects.first().map(|first| (first.project_id, None)));
        let Some((project, kind)) = target else {
            return;
        };
        self.opening = Some(Opening::Item {
            project,
            item: None,
            kind,
        });
        ctx.request(StoreRequest::ItemForm {
            project,
            item: None,
        });
    }

    /// D7: `e` reads the selected item fresh with its project's catalogue; with no item
    /// selected nothing is sent.
    pub(super) fn open_edit(&mut self, ctx: &Ctx<'_>) {
        let Some((project, id)) = self.item().map(|item| (item.project_id, item.id)) else {
            return;
        };
        self.opening = Some(Opening::Item {
            project,
            item: Some(id),
            kind: None,
        });
        ctx.request(StoreRequest::ItemForm {
            project,
            item: Some(id),
        });
    }

    /// MOD-112 M5 D12: a draft reveal reads the draft's form; its reply opens it
    /// ([`on_draft_form`](Self::on_draft_form)).
    pub(super) fn open_draft(&mut self, draft: DraftId, ctx: &Ctx<'_>) {
        self.opening = Some(Opening::Draft(draft));
        ctx.request(StoreRequest::DraftForm { draft });
    }

    /// MOD-112 M5 D12: a `DraftForm` reply opens the new-item form prefilled from the draft in its
    /// target project, only when it answers the read the reveal sent and nothing captures
    /// meanwhile (as [`on_item_form`](Self::on_item_form)). A target that is the workspace's
    /// scope row picks from that row alone (MOD-147 M3 D5).
    pub(super) fn on_draft_form(
        &mut self,
        draft: &Draft,
        context: &ItemFormContext,
        target: &str,
        ctx: &Ctx<'_>,
    ) {
        if self.opening != Some(Opening::Draft(draft.id)) {
            return;
        }
        self.opening = None;
        if self.item_form.is_some()
            || self.form.is_some()
            || self.status_request.is_some()
            || self.detail.captures_input()
        {
            return;
        }
        let scope_row = self
            .scope_row
            .as_ref()
            .filter(|row| row.project_id == context.project);
        let projects = scope_row.map_or(ctx.projects, std::slice::from_ref);
        self.item_form = Some(ItemForm::open_draft(
            context.clone(),
            projects,
            draft,
            target,
        ));
    }

    /// MOD-112 M5 D12: an applied reject closes the form rejecting it, says so on the status
    /// line, and re-reads the waiting list so the row goes (self-naming: a reply for another
    /// draft, or with no form rejecting, is dropped).
    pub(super) fn on_draft_rejected(&mut self, draft: DraftRef, ctx: &Ctx<'_>) {
        let rejecting = self.item_form.as_ref().is_some_and(|form| {
            form.busy() == Some(Busy::Rejecting) && form.draft().map(|r| r.id) == Some(draft.id)
        });
        if !rejecting {
            return;
        }
        self.item_form = None;
        ctx.emit(Action::Error(format!("{draft} rejected")));
        Self::reread_waiting(ctx);
    }

    /// MOD-154 D8: a status request reveal reads the request's details; its reply opens the
    /// modal ([`on_status_request_form`](Self::on_status_request_form)).
    pub(super) fn open_status_request(&mut self, id: StatusRequestId, ctx: &Ctx<'_>) {
        self.opening = Some(Opening::StatusRequest(id));
        ctx.request(StoreRequest::StatusRequestForm { id });
    }

    /// MOD-154 D8: opens the status request review modal when the reply answers the active
    /// reveal and nothing else captures meanwhile.
    pub(super) fn on_status_request_form(
        &mut self,
        request: &StatusRequest,
        item_key: &str,
        item_status: Status,
        step_label: Option<&str>,
        ctx: &Ctx<'_>,
    ) {
        let _ = ctx;
        if self.opening != Some(Opening::StatusRequest(request.id)) {
            return;
        }
        self.opening = None;
        if self.item_form.is_some()
            || self.form.is_some()
            || self.status_request.is_some()
            || self.detail.captures_input()
        {
            return;
        }
        self.status_request = Some(StatusRequestModal::open(
            request.clone(),
            item_key.to_owned(),
            item_status,
            step_label.map(str::to_owned),
        ));
    }

    /// MOD-154 D8: handles a key while the status request review modal is open.
    pub(super) fn on_status_request_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Some(modal) = self.status_request.as_mut() else {
            return Handled::Pass;
        };
        match modal.on_pressed(ctx.pressed(&key), ctx.keys()) {
            StatusRequestOutcome::Pass => return Handled::Pass,
            StatusRequestOutcome::Stay => {}
            StatusRequestOutcome::Close => self.status_request = None,
            StatusRequestOutcome::Error(message) => ctx.emit(Action::Error(message)),
            StatusRequestOutcome::CloseOut { item, key } => {
                self.status_request = None;
                Tab::reveal(self, &RevealTarget::CloseOut { item, key }, ctx);
            }
            StatusRequestOutcome::Send(request) => ctx.request(request),
        }
        Handled::Consumed
    }

    /// MOD-154 D8: closes the modal on a matching `StatusRequestAccepted`, emits a status
    /// notice, and re-reads items, the selected item (if selected), and `Waiting`.
    pub(super) fn on_status_request_accepted(
        &mut self,
        id: StatusRequestId,
        item: ItemId,
        item_key: &str,
        status: Status,
        moved: bool,
        ctx: &Ctx<'_>,
    ) {
        let accepting = self.status_request.as_ref().is_some_and(|modal| {
            modal.id() == id && modal.busy() == Some(StatusRequestBusy::Accepting)
        });
        if !accepting {
            return;
        }
        self.status_request = None;
        let notice = if moved {
            format!("{item_key} is now {status}")
        } else {
            format!("{item_key} was already {status}; request accepted")
        };
        ctx.emit(Action::Error(notice));
        ctx.request(self.filter.to_request(ctx.scope));
        if self.selected == Some(Selection::Item(item)) {
            self.read_item(item, ctx);
        }
        Self::reread_waiting(ctx);
    }

    /// MOD-154 D8: closes the modal on a matching `StatusRequestRejected`, emits a status
    /// notice, and re-reads `Waiting`.
    pub(super) fn on_status_request_rejected(
        &mut self,
        id: StatusRequestId,
        item_key: &str,
        ctx: &Ctx<'_>,
    ) {
        let rejecting = self.status_request.as_ref().is_some_and(|modal| {
            modal.id() == id && modal.busy() == Some(StatusRequestBusy::Rejecting)
        });
        if !rejecting {
            return;
        }
        self.status_request = None;
        ctx.emit(Action::Error(format!("{item_key} status request rejected")));
        Self::reread_waiting(ctx);
    }

    /// MOD-112 M5 D12: after a draft is decided, one `Waiting` read for the scope, whose reply
    /// the top bar and the waiting list take whatever its address, so the row goes at once.
    fn reread_waiting(ctx: &Ctx<'_>) {
        if !ctx.scope.is_empty() {
            ctx.request(StoreRequest::Waiting {
                scope: ctx.scope.clone(),
            });
        }
    }

    /// A key while the item form is open (D8, A7).
    ///
    /// Every plain key is consumed, used by the form or not: a passed `q`, digit, `w`, `?` or
    /// `Tab` would act globally (blueprint §8). The form already applied its stack's pass rule
    /// (`ITEM_FORM`/`ITEM_DIVERGENCE`, MOD-67 M5): a `Pass` is a CONTROL, ALT or function key it
    /// did not use.
    pub(super) fn on_item_form_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let Some(form) = self.item_form.as_mut() else {
            return Handled::Pass;
        };
        // MOD-115 M2 RV1 M: the form resolves its acts from the chord pressed (`Ctx::pressed`).
        match form.on_pressed(key, ctx.pressed(&key), ctx.keys()) {
            ItemFormOutcome::Pass => return Handled::Pass,
            ItemFormOutcome::Stay => {}
            ItemFormOutcome::Cancel => self.item_form = None,
            ItemFormOutcome::Reload(project) => ctx.request(StoreRequest::ItemForm {
                project,
                item: None,
            }),
            ItemFormOutcome::Save(request) => ctx.request(request),
            ItemFormOutcome::External(edit) => ctx.emit(Action::EditExternally(edit)),
        }
        Handled::Consumed
    }

    /// An `ItemForm` reply: a reloading form re-targets (E7); otherwise it opens a form only when
    /// it answers the read `N`/`e` sent (E8) and nothing else captures meanwhile.
    ///
    /// Review M1: an edit opens only while its item is still the selected one. The cursor may
    /// have moved while the read was out, and a form on the old item would sit under the new
    /// selection's header.
    pub(super) fn on_item_form(&mut self, context: &ItemFormContext, ctx: &Ctx<'_>) {
        if let Some(form) = self.item_form.as_mut() {
            if form.busy() == Some(Busy::Reloading(context.project)) && context.item.is_none() {
                form.retarget(context.clone());
            }
            return;
        }
        // A draft's read waits for its own reply (MOD-112 M5 D12).
        let Some(Opening::Item {
            project,
            item: opened,
            kind,
        }) = self.opening
        else {
            return;
        };
        self.opening = None;
        let answers =
            project == context.project && opened == context.item.as_ref().map(|item| item.id);
        let moved = opened.is_some() && opened != self.selected_item();
        if !answers
            || moved
            || self.form.is_some()
            || self.status_request.is_some()
            || self.detail.captures_input()
        {
            return;
        }
        // MOD-147 M3 D5: a form on the workspace's scope row picks from that row alone, so its
        // picker cannot cycle to a member and its title names `@<ws>`; its kinds are the row's
        // (`WS`), served for its id unchanged.
        let scope_row = self
            .scope_row
            .as_ref()
            .filter(|row| row.project_id == project);
        let projects = scope_row.map_or(ctx.projects, std::slice::from_ref);
        self.item_form = match opened {
            None => Some(ItemForm::open_new(context.clone(), projects, kind)),
            Some(_) => ItemForm::open_edit(context.clone()),
        };
    }

    /// An applied write lands only on the write in flight (MOD-59's self-naming rule).
    ///
    /// An edit closes the form and re-reads the item and the list under the active filter (D9,
    /// A5). The item's reads go out only while it is still selected (review M1): a list that
    /// moved the cursor off it would otherwise put its fresh Body under another item's header,
    /// and the list re-read alone carries the edit then. A mint closes it and reveals the new
    /// item, whose miss branch clears the filter (A5).
    pub(super) fn on_item_written(&mut self, item: ItemId, outcome: &ItemWrite, ctx: &mut Ctx<'_>) {
        let Some(form) = self.item_form.as_ref() else {
            return;
        };
        match outcome {
            ItemWrite::Edited { .. }
                if form.busy() == Some(Busy::Editing) && form.item_id() == Some(item) =>
            {
                self.item_form = None;
                if self.selected == Some(Selection::Item(item)) {
                    self.read_item(item, ctx);
                }
                ctx.request(self.filter.to_request(ctx.scope));
            }
            ItemWrite::Minted { key } if form.busy() == Some(Busy::Minting) => {
                // MOD-112 M5 D12: an accepted draft answers as a mint; its waiting row goes.
                let accepted = form.draft().is_some();
                self.item_form = None;
                if accepted {
                    Self::reread_waiting(ctx);
                }
                Tab::reveal(
                    self,
                    &RevealTarget::Item {
                        id: item,
                        key: key.clone(),
                    },
                    ctx,
                );
            }
            ItemWrite::Edited { .. } | ItemWrite::Minted { .. } => {}
        }
    }

    /// Milestone 3 D1, D3: a stale edit opens the three-way view, only on the form whose save it
    /// answers: busy editing this item, and the reply's ancestor at this form's token. A late reply
    /// from an earlier token (a resolution has since moved it) is dropped, as one for another item
    /// is.
    pub(super) fn on_item_diverged(&mut self, divergence: &ItemDivergence) {
        if let Some(form) = self.item_form.as_mut()
            && form.busy() == Some(Busy::Editing)
            && form.item_id() == Some(divergence.head.id)
            && form.token() == Some(divergence.ancestor.version)
        {
            form.open_divergence(divergence);
        }
    }

    /// An item request's `Failed`. `App::on_reply` already reports every `Failed` on the status
    /// line (A8), so the tab adds no `Action::Error` of its own but in one case below.
    ///
    /// A refused form read opens nothing (D2). A mint that may have followed a COMMIT is hedged
    /// and the whole list re-read, the filter cleared so it cannot hide the item (D11, §10.1,
    /// §10.2); a refusal given before the insert is said plainly with nothing re-read.
    ///
    /// Review L4, the one case: such a mint `Failed` that finds no minting form (a scope change
    /// dropped it, and a form opened since is not the mint's) has nowhere to show its hedge, so
    /// the tab emits a status-line hedge as an `Action::Error`. It is drained after `App`'s plain
    /// report, so the hedge is what the status line keeps. Nothing is re-read: the item would be
    /// the old scope's, so the hedge promises no re-read and no Ctrl+S, and names that scope. A
    /// refused mint stays silent there, `App`'s report says it all.
    ///
    /// Review R1 L4c: an accept or a reject refused because the draft was decided or deleted
    /// elsewhere closes the draft's form with a notice and re-reads the waiting list, so the form
    /// is not left open to be refused again.
    pub(super) fn on_item_failed(&mut self, request: &str, message: &str, ctx: &Ctx<'_>) {
        if request == item_writes::STATUS_REQUEST_FORM_NAME {
            if matches!(self.opening, Some(Opening::StatusRequest(_))) {
                self.opening = None;
            }
            return;
        }
        if matches!(
            request,
            item_writes::ACCEPT_STATUS_REQUEST_NAME | item_writes::REJECT_STATUS_REQUEST_NAME
        ) {
            let expected = if request == item_writes::ACCEPT_STATUS_REQUEST_NAME {
                StatusRequestBusy::Accepting
            } else {
                StatusRequestBusy::Rejecting
            };
            if let Some(modal) = self.status_request.as_mut()
                && modal.busy() == Some(expected)
            {
                if let Some(notice) =
                    status_request_decided_elsewhere(message, modal.id(), modal.item_key())
                {
                    self.status_request = None;
                    ctx.emit(Action::Error(notice));
                    Self::reread_waiting(ctx);
                } else {
                    modal.settle(Some(message.to_owned()));
                }
            }
            return;
        }
        let busy = self.item_form.as_ref().and_then(ItemForm::busy);
        let deciding = matches!(
            (request, busy),
            (item_writes::ACCEPT_NAME, Some(Busy::Minting))
                | (item_writes::REJECT_NAME, Some(Busy::Rejecting))
        );
        if deciding
            && let Some(notice) = self
                .item_form
                .as_ref()
                .and_then(ItemForm::draft)
                .and_then(|draft| decided_elsewhere(message, draft))
        {
            self.item_form = None;
            ctx.emit(Action::Error(notice));
            Self::reread_waiting(ctx);
            return;
        }
        match (request, busy) {
            (item_writes::FORM_NAME, Some(Busy::Reloading(_))) => {
                if let Some(form) = self.item_form.as_mut() {
                    form.settle(Some(message.to_owned()));
                }
            }
            (item_writes::FORM_NAME, _) => {
                if matches!(self.opening, Some(Opening::Item { .. })) {
                    self.opening = None;
                }
            }
            // MOD-112 M5 D12: a refused draft form opens nothing.
            (item_writes::DRAFT_FORM_NAME, _) => {
                if matches!(self.opening, Some(Opening::Draft(_))) {
                    self.opening = None;
                }
            }
            // A draft's accept is a mint: refused (a decided draft included) in the notice, else
            // hedged as one.
            (item_writes::MINT_NAME | item_writes::ACCEPT_NAME, Some(Busy::Minting)) => {
                let refused = refused_write(request, message);
                if let Some(form) = self.item_form.as_mut() {
                    form.settle(Some(if refused {
                        message.to_owned()
                    } else {
                        mint_may_have_landed(
                            message,
                            ctx.keys().label(views::ITEM_FORM, Act::FormSave).as_deref(),
                        )
                    }));
                }
                if !refused {
                    self.apply(BacklogFilter::default(), ctx);
                }
            }
            (item_writes::MINT_NAME | item_writes::ACCEPT_NAME, _)
                if !refused_write(request, message) =>
            {
                ctx.emit(Action::Error(mint_may_have_landed_in_the_old_scope(
                    message,
                )));
            }
            (item_writes::REJECT_NAME, Some(Busy::Rejecting)) => {
                if let Some(form) = self.item_form.as_mut() {
                    form.settle(Some(message.to_owned()));
                }
            }
            (item_writes::EDIT_NAME, Some(Busy::Editing)) => {
                if let Some(form) = self.item_form.as_mut() {
                    form.settle(Some(message.to_owned()));
                }
            }
            _ => {}
        }
    }
}

/// MOD-154 D8: closes the modal with a notice when `message` says the status request is already
/// accepted/rejected or missing (`NotFound("status_request")`).
fn status_request_decided_elsewhere(
    message: &str,
    id: StatusRequestId,
    item_key: &str,
) -> Option<String> {
    let decided = [DraftStatus::Accepted, DraftStatus::Rejected]
        .into_iter()
        .map(status_request_decided)
        .find(|said| StoreError::Constraint(said.clone()).to_string() == message);
    let gone = StoreError::NotFound {
        entity: "status_request",
        id: id.to_string(),
    }
    .to_string()
        == message;
    match (decided, gone) {
        (Some(said), _) => Some(format!("{said}; modal closed")),
        (None, true) => Some(format!("{item_key} status request is gone; modal closed")),
        (None, false) => None,
    }
}

/// Review R1 L4c: the status line's notice when `message`, a draft accept's or reject's
/// `Failed` as the worker renders it, says `draft` is no longer pending (decided, or gone with its
/// run or project); `None` for any other refusal, which the form's notice keeps.
fn decided_elsewhere(message: &str, draft: DraftRef) -> Option<String> {
    let decided = [DraftStatus::Accepted, DraftStatus::Rejected]
        .into_iter()
        .map(|status| draft_decided(draft, status))
        .find(|said| StoreError::Constraint(said.clone()).to_string() == message);
    let gone = StoreError::NotFound {
        entity: "item_draft",
        id: draft.id.to_string(),
    }
    .to_string()
        == message;
    match (decided, gone) {
        (Some(said), _) => Some(format!("{said}; its form is closed")),
        (None, true) => Some(format!("{draft} is gone; its form is closed")),
        (None, false) => None,
    }
}

/// Whether a failed mint (`request` [`item_writes::MINT_NAME`]) or draft accept
/// ([`item_writes::ACCEPT_NAME`], MOD-112 M5 D12) was refused before anything was written,
/// each by its own test.
fn refused_write(request: &str, message: &str) -> bool {
    if request == item_writes::ACCEPT_NAME {
        item_writes::accept_refused(message)
    } else {
        item_writes::mint_refused(message)
    }
}
