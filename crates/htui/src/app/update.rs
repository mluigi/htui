//! `App::update`: the single place a state change happens (plan D5).
//!
//! Everything else in the crate produces [`Action`]s; this file is the only consumer. Adding a
//! feature adds an arm here and a file under `ui/`, never an arm in the event loop.

use htui_core::model::{InBackground, RunId, Scope, StepId, WorkspaceId, WorkspaceSummary};
use htui_core::qdrant::KNOWLEDGE_SEARCH_UNAVAILABLE;
use htui_orch::Command;

use crate::app::action::{
    Action, HistoryAction, LayoutAction, LoggingAction, OverlayAction, PaneAction, RevealTarget,
    TabAction,
};
use crate::app::state::{App, Ctx, EDITOR_NEEDS_A_TAB};
use crate::concepts_worker::QdrantCheck;
use crate::connection::DsnState;
use crate::logging::LoggingPrefs;
use crate::run_worker::OrchRequest;
use crate::store_worker::{Origin, ReplyEnvelope, StoreReply, StoreRequest};
use crate::ui::overlay::{Overlay, OverlayId};
use crate::ui::shell::PaneId;
use crate::ui::shell::activity::ActivityJump;
use crate::ui::shell::history::Loc;
use crate::ui::shell::layout as pane_layout;
use crate::ui::tabs::SettingsTab;
use crate::ui::tabs::settings::ConnectionSection;

/// The top bar's counts are re-read once a second, i.e. every fourth 250 ms tick.
const TICKS_PER_REFRESH: u64 = 4;

/// MOD-122 M3 D6 (blueprint F10): the retention sweep goes once an hour of 250 ms ticks.
const SWEEP_TICKS: u64 = 3600 * 4;

impl App {
    /// Applies one action, recording the move it made in the history (MOD-115 M2 §8: a reply
    /// that reveals or redirects is a new place too). The tick moves nobody and comes four times a
    /// second, so it is not recorded (RV2 M3); it also flashes a save the background writer
    /// could not make (RV2 H1).
    pub fn update(&mut self, action: Action) {
        if matches!(action, Action::Tick) {
            self.apply(action);
        } else {
            self.recorded(|app| app.apply(action));
        }
    }

    /// [`update`](Self::update)'s body.
    fn apply(&mut self, action: Action) {
        // MOD-122 M3 D8: a move that may show the activity pane reads it at once, not a second on.
        let may_show_activity = matches!(
            action,
            Action::Tab(_) | Action::Layout(_) | Action::Pane(_) | Action::History(_)
        );
        match action {
            Action::Quit => self.should_quit = true,
            Action::Tab(tab) => self.update_tab(tab),
            Action::Overlay(overlay) => self.update_overlay(overlay),
            Action::Store(request) => self.dispatch(Origin::App, request),
            Action::Reply(envelope) => self.on_reply(envelope),
            // MOD-57 M2 E5: `set_scope` resets every tab, the asking one included.
            Action::SetScope { workspace } => match self.editor_steer_refusal() {
                Some(refusal) => self.status = Some(refusal),
                None => self.set_scope(workspace),
            },
            Action::Replay { step_id } => self.replay(step_id),
            Action::Promote { run, step } => self.promote(run, step),
            Action::Reveal(target) => self.reveal(&target),
            // The unstamped path (the shell itself, `Origin::App`): only a tab can open the
            // editor, because only a tab can be handed the outcome (MOD-9 D10).
            Action::EditExternally(_) => self.status = Some(EDITOR_NEEDS_A_TAB.to_owned()),
            Action::AbortEdit => self.abort_editor(),
            Action::ToggleHelp => self.help_visible = !self.help_visible,
            Action::ToggleAbout => {
                self.about_visible = !self.about_visible;
                self.save_ui_state();
            }
            Action::Pane(pane) => self.step_pane(pane),
            Action::Layout(step) => self.change_layout(step),
            Action::History(step) => self.go_history(step),
            Action::Logging(change) => self.change_logging(change),
            Action::SaveModalSize { name, size } => {
                self.ui.modals.insert(name.to_owned(), size);
                self.save_ui_state();
            }
            Action::Error(message) => self.status = Some(message),
            Action::Tick => {
                self.on_tick();
                return;
            }
        }
        if may_show_activity {
            self.poll_activity();
        }
        self.dirty = true;
    }

    /// MOD-122 M3 D8: reads the activity feed for the panel while the active tab shows its
    /// pane, one read in flight at most: the newest page first, then from the panel's cursor.
    /// Sent as `Origin::App`, which is never forgotten, so every reply passes the freshness gate
    /// to [`App::on_app_reply`] (blueprint F9).
    fn poll_activity(&mut self) {
        if self.activity_shown() && self.activity.begin_request() {
            let after = self.activity.after();
            self.dispatch(Origin::App, StoreRequest::Activity { after });
        }
    }

    /// MOD-122 M3 D6 (blueprint F10): the retention sweep, on the first refresh tick and then
    /// every [`SWEEP_TICKS`]; a store that was down is swept by the next one. Idempotent, so no
    /// answer is waited on. Review M2: only to a store that is up (`top_bar.store` online or
    /// memory): one still connecting would answer nothing and put the next sweep an hour off,
    /// so the first goes on the first refresh after the store is up.
    fn sweep_retention(&mut self) {
        let up = matches!(self.top_bar.store.as_str(), "online" | "memory");
        if up && self.ticks >= self.sweep_due {
            self.sweep_due = self.ticks + SWEEP_TICKS;
            self.dispatch(Origin::App, StoreRequest::SweepRetention);
        }
    }

    /// MOD-122 M3 D9: `Enter` on an activity row. A chat replays; an item in this workspace is
    /// revealed; one in another workspace enters it first, then reveals (a scope change clears a
    /// pending reveal) and says so, unless an open in-pane edit refuses the move; a row whose
    /// item or run went says so and moves nothing.
    pub(super) fn activity_jump(&mut self, jump: ActivityJump) {
        match jump {
            ActivityJump::Replay { step } => self.update(Action::Replay { step_id: step }),
            ActivityJump::Gone { key } => self.status = Some(format!("{key} was deleted")),
            ActivityJump::Reveal {
                workspace: None,
                target,
            } => self.reveal_from_activity(target),
            ActivityJump::Reveal {
                workspace: Some(workspace),
                target,
            } => {
                if let Some(refusal) = self.editor_steer_refusal() {
                    self.status = Some(refusal);
                    return;
                }
                let key = target.key().to_owned();
                let said = format!("opened workspace {} for {key}", workspace.name);
                self.update(Action::SetScope { workspace });
                self.reveal_from_activity(target);
                self.status = Some(said);
            }
        }
    }

    /// D9: reveals `target`, then focuses the detail of the tab that revealed it: the jump lands
    /// on the step, not back on the activity pane. A refused reveal moves nothing.
    fn reveal_from_activity(&mut self, target: RevealTarget) {
        let kind = target.kind();
        self.update(Action::Reveal(target));
        if let Some(tab) = self.tabs.active_id()
            && self.editor_tab() != Some(tab)
            && self
                .reveal_tabs
                .iter()
                .any(|(registered, id)| *registered == kind && *id == tab)
        {
            self.focus.insert(tab, PaneId::Detail);
        }
    }

    /// MOD-122 D5, D6: applies one logging setting through the control; on success records it in
    /// the UI state, saves `ui-state.toml` (the latest-wins writer) and logs the directive or the
    /// path, never a value read from the keyring or the environment. A refusal goes on the status
    /// line and nothing changes.
    fn change_logging(&mut self, change: LoggingAction) {
        let control = self.logging.control().clone();
        let applied = match &change {
            LoggingAction::Filter(directive) => control.set_filter(directive),
            LoggingAction::File(path) => control.set_file(path.as_deref()),
        };
        if let Err(err) = applied {
            self.status = Some(err.to_string());
            return;
        }
        let prefs = self.ui.logging.get_or_insert_with(LoggingPrefs::default);
        match change {
            LoggingAction::Filter(directive) => {
                let directive = directive.trim().to_owned();
                tracing::info!(filter = %directive, "log filter set in Settings");
                prefs.filter = Some(directive);
            }
            LoggingAction::File(path) => {
                tracing::info!(file = ?path, "log file set in Settings");
                prefs.file = path;
            }
        }
        self.save_ui_state();
    }

    /// Tab movement. A move that lands on another tab issues that tab's `wants_requests`.
    fn update_tab(&mut self, action: TabAction) {
        let before = self.tabs.active_id();
        match action {
            TabAction::Next => self.tabs.next(),
            TabAction::Prev => self.tabs.prev(),
            TabAction::Select(idx) => {
                self.tabs.select(idx);
            }
            TabAction::Focus(id) => {
                self.tabs.focus(id);
            }
            // The tab first, then the section inside it (D7). A section id nothing registers
            // leaves the tab focused and the section where it was, which is the honest outcome:
            // the addressed tab *is* on screen, and moving its cursor somewhere unasked-for
            // would be worse than not moving it.
            TabAction::FocusSection(id, section) => {
                if self.tabs.focus(id)
                    && let Some(tab) = self.tabs.by_id_mut(id)
                    && !tab.focus_section(section)
                {
                    tracing::debug!(tab = %id, %section, "no such section to focus");
                }
            }
        }
        if self.tabs.active_id() != before {
            // MOD-57 M2 R2 LOW-3: the abort question asks on the asking tab only; left up over
            // another, its `editor.abort` would abort from there (E2).
            if self.editor_tab().is_some() && self.tabs.active_id() != self.editor_tab() {
                self.close_abort_question();
            }
            self.activate_tab();
        }
    }

    /// `global.next_pane`/`prev_pane` (MOD-115 M2 D3): the next visible pane of the panes the
    /// active tab claimed in the last frame. Nothing on a tab that claimed none (a single-pane
    /// tab).
    fn step_pane(&mut self, step: PaneAction) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id();
        let from = self.focus_of(tab);
        let Some((_, _, areas)) = self.last_claim.filter(|(claimed, _, _)| *claimed == id) else {
            return;
        };
        let to = pane_layout::step(&areas, from, step == PaneAction::Next);
        self.focus.insert(id, to);
    }

    /// One `[layout]` key on the active tab (MOD-115 M2 D2): the stored layout steps, a focused
    /// pane it hides gives the focus to the detail, and the UI state is saved. Nothing on a
    /// single-pane tab.
    fn change_layout(&mut self, step: LayoutAction) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id();
        let focus = self.focus_of(tab);
        let Some(mut layout) = self.layout_of(tab) else {
            return;
        };
        match step {
            LayoutAction::NextPreset => layout.next_preset(),
            LayoutAction::PrevPreset => layout.prev_preset(),
            LayoutAction::GrowList => layout.grow_list(),
            LayoutAction::ShrinkList => layout.shrink_list(),
            LayoutAction::GrowActivity => layout.grow_activity(),
            LayoutAction::ShrinkActivity => layout.shrink_activity(),
            LayoutAction::ToggleList => layout.toggle_list(),
            LayoutAction::ToggleActivity => layout.toggle_activity(),
            LayoutAction::Zoom => layout.toggle_zoom(),
        }
        self.ui.layouts.insert(id.0.to_owned(), layout);
        // The focus is stored as resolved, always: one the old layout only derived (the detail of
        // a restart onto a hidden list) stays put when the new layout shows the list again (T6R).
        let focus = if self.hides(id, &layout, focus) {
            PaneId::Detail
        } else {
            focus
        };
        self.focus.insert(id, focus);
        self.save_ui_state();
    }

    /// `history.back`/`forward` (MOD-115 M2 D5): to the place on the history, the place left
    /// kept for the way back; the move itself is not recorded.
    fn go_history(&mut self, step: HistoryAction) {
        let Some(here) = self.here() else {
            return;
        };
        let to = match step {
            HistoryAction::Back => self.history.back(here),
            HistoryAction::Forward => self.history.forward(here),
        };
        let Some(to) = to else {
            return;
        };
        self.history_move = true;
        self.go(&to);
    }

    /// Goes to `loc`: its tab, the focused pane and the tab's own location (`Tab::restore`, with
    /// the pane it restores focused in its `Ctx`, and what it emitted drained). A tab that is no
    /// longer registered is a no-op; the tab an in-pane editor is open for is focused but not
    /// restored (MOD-57 M2 E5: nothing steers it).
    fn go(&mut self, loc: &Loc) {
        if self.tabs.title(loc.tab).is_none() {
            return;
        }
        self.update_tab(TabAction::Focus(loc.tab));
        // D3: a pane the layout has hidden since the place was left gives the focus to the
        // detail, as a layout key that hides it does.
        let hidden = self
            .tabs
            .active()
            .filter(|tab| tab.id() == loc.tab)
            .and_then(|tab| self.layout_of(tab))
            .is_some_and(|layout| self.hides(loc.tab, &layout, loc.pane));
        let pane = if hidden { PaneId::Detail } else { loc.pane };
        self.focus.insert(loc.tab, pane);
        if self.editor_tab() != Some(loc.tab) {
            let _ = self.call_tab(loc.tab, |view, ctx| view.restore(&loc.at, ctx));
        }
    }

    /// Opening and closing overlays. An unregistered id is ignored: the shell must not die
    /// because a binding names an overlay a build did not register.
    fn update_overlay(&mut self, action: OverlayAction) {
        match action {
            OverlayAction::Open(id) => {
                if let Some(overlay) = self.overlay_factories.create(id) {
                    self.push_overlay(overlay);
                } else {
                    tracing::warn!(overlay = %id, "no factory registered");
                }
            }
            OverlayAction::Close => self.close_top_overlay(),
            OverlayAction::CloseAll => self.close_every_overlay(),
        }
    }

    /// Pops the top overlay and forgets its requests (MOD-64 D240): `latest` is keyed by origin,
    /// and a later overlay under the same id would otherwise take a reply to one of this one's.
    fn close_top_overlay(&mut self) {
        let Some(id) = self.overlays.top().map(Overlay::id) else {
            return;
        };
        self.overlays.pop();
        self.forget_overlay(id);
    }

    /// Closes the overlay `id` wherever it is in the stack and forgets its requests (D240): the
    /// abort question when its edit ends (MOD-57 M2 R1 M-2). Nothing if it is not open.
    pub(super) fn close_overlay(&mut self, id: OverlayId) {
        if self.overlays.remove(id) {
            self.forget_overlay(id);
        }
    }

    /// Closes every overlay and forgets their requests (D240): `CloseAll` and a scope change.
    fn close_every_overlay(&mut self) {
        let ids: Vec<OverlayId> = self.overlays.iter().map(Overlay::id).collect();
        self.overlays.clear();
        for id in ids {
            self.forget_overlay(id);
        }
    }

    /// [`App::forget`] for `Origin::Overlay(id)`, unless an overlay under that id is still open.
    fn forget_overlay(&mut self, id: OverlayId) {
        if !self.overlays.iter().any(|open| open.id() == id) {
            self.forget(&Origin::Overlay(id));
        }
    }

    /// The 250 ms timer. Only every fourth tick costs a redraw, and it is the one that re-reads
    /// the store state and the waiting list so the top bar stays live without a request per
    /// tick.
    ///
    /// `StoreState` is **not** gated on a non-empty scope: `connecting`, `offline · 3m` and a
    /// pending-migration count all have to keep arriving on a shell that never entered a
    /// workspace, which is exactly the shell a first launch shows (blueprint D.5).
    fn on_tick(&mut self) {
        self.ticks += 1;
        // RV2 H1: a save is written off the loop, so its failure is known only later.
        if let Some(reason) = self.ui_store.take_failure() {
            self.status = Some(reason);
            self.dirty = true;
        }
        self.say_qdrant_offer();
        self.say_qdrant_warning();
        if self.ticks.is_multiple_of(TICKS_PER_REFRESH) {
            self.dispatch(Origin::App, StoreRequest::StoreState);
            if !self.scope.is_empty() {
                let scope = self.scope.clone();
                self.dispatch(Origin::App, StoreRequest::Waiting { scope });
            }
            // MOD-116 M1 D5: every workspace's counts, for the header's background chip and the
            // Workspaces tab, which never polls them itself; M3 D16: once the scope names a
            // workspace, with a project or not (a new workspace starts with none).
            if self.scope.workspace_id != WorkspaceId::default() {
                self.dispatch(Origin::App, StoreRequest::WorkspaceRunCounts);
            }
            self.poll_activity();
            self.sweep_retention();
            self.refresh_active_tab();
            self.refresh_top_overlay();
            self.dirty = true;
        }
    }

    /// MOD-41 plan D16: the active tab's refresh hook, with a [`Ctx`] addressed as that tab, then
    /// what it emitted drained, as [`App::finish_external_edit`] does.
    fn refresh_active_tab(&mut self) {
        if let Some(id) = self.tabs.active_id() {
            let _ = self.call_tab(id, |view, ctx| view.on_refresh(ctx));
        }
    }

    /// MOD-12 M3 D9: the top overlay's refresh hook, with a [`Ctx`] addressed as that overlay, then
    /// what it emitted drained. Overlays below the top are not ticked.
    fn refresh_top_overlay(&mut self) {
        let Some(id) = self.overlays.top().map(Overlay::id) else {
            return;
        };
        let origin = Origin::Overlay(id);
        {
            let Self {
                scope,
                projects,
                top_bar,
                keys,
                theme,
                emit,
                overlays,
                ..
            } = self;
            let Some(top) = overlays.top_mut() else {
                return;
            };
            let mut ctx = Ctx::new(scope, projects, top_bar, keys, theme, origin.clone(), emit);
            top.refresh(&mut ctx);
        }
        self.drain(&origin);
    }

    /// Enters a workspace: the only path that changes the scope (plan D10).
    fn set_scope(&mut self, workspace: WorkspaceSummary) {
        // MOD-116 M1 D12: the workspace entered last, saved when it moved, for the next start
        // (never under `--demo`, R1 F5). The startup scope has set it already, unsaved (R1 F4).
        if self.remembers_workspace && self.ui.last_workspace != Some(workspace.workspace_id) {
            self.ui.last_workspace = Some(workspace.workspace_id);
            self.save_ui_state();
        }
        self.scope = Scope::from_workspace(&workspace);
        let mut projects = workspace.projects;
        projects.sort_by_key(|p| p.position);
        self.projects = projects;
        self.top_bar.workspace = workspace.name;

        let scope = self.scope.clone();
        for tab in self.tabs.iter_mut() {
            tab.on_scope_change(&scope);
        }
        self.close_every_overlay();
        self.activate_tab();
        // MOD-69 blueprint E9, H-10: the old workspace's rows never show under the new name.
        self.top_bar.waiting = None;
        // MOD-116 M1 D5: the rows are every workspace's, so they stay; only which one is open
        // moved, and the chip is recounted from them at once, before the fresh read lands.
        self.recount_background();
        self.dispatch(Origin::App, StoreRequest::Waiting { scope });
        self.dispatch(Origin::App, StoreRequest::WorkspaceRunCounts);
    }

    /// MOD-116 M1 D4: the header's background chip from the cached run counts and the scope.
    fn recount_background(&mut self) {
        if let Some(rows) = &self.top_bar.workspace_runs {
            self.top_bar.background = InBackground::of(self.scope.workspace_id, rows);
        }
    }

    /// Reopens a past step: focus the replay tab, then ask for its rows on that tab's behalf
    /// (MOD-2 D39).
    ///
    /// The request is stamped with the *replay* tab's origin, not the origin of whoever pressed
    /// the key, which is the whole reason [`App::dispatch`] takes one: the reply lands in that
    /// tab's `on_reply` like every other read, so no `Tab` method and no downcast is needed to
    /// hand a step to a view that did not ask for it. The staleness index does its ordinary work
    /// too — a second replay supersedes the first under `(Tab(replay), StepEvents)`.
    fn replay(&mut self, step_id: StepId) {
        let Some(tab) = self.replay_tab else {
            self.status = Some("no tab can replay a step".to_owned());
            return;
        };
        self.update_tab(TabAction::Focus(tab));
        self.dispatch(Origin::Tab(tab), StoreRequest::StepEvents(step_id));
    }

    /// Promotes a step to a chat: focus the tab that drives chats, then ask for the promotion on
    /// its behalf (MOD-4 plan D165), the shape of [`Self::replay`].
    ///
    /// The request carries `chat_open: false`; the run runtime overwrites it with what this
    /// process knows (blueprint D185).
    fn promote(&mut self, run: RunId, step: StepId) {
        let Some(tab) = self.replay_tab else {
            self.status = Some("no tab can drive a promoted step".to_owned());
            return;
        };
        self.update_tab(TabAction::Focus(tab));
        self.dispatch(
            Origin::Tab(tab),
            StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
                run,
                step,
                chat_open: false,
            })),
        );
    }

    /// Selects an entity in the tab registered for its kind (MOD-64 D235): focus that tab —
    /// which re-sends its `wants_requests` if it was not the active one — then hand it the target
    /// with a `Ctx` of its own, as `finish_external_edit` does, and drain what it emitted. A kind
    /// nothing is registered for is a no-op, logged. MOD-57 M2 E5: a reveal into the tab an
    /// in-pane editor is open for is refused on the status line; it would re-select what the
    /// edit waits on.
    ///
    /// MOD-118 M1 D9: a reveal is a jump, so the step that made it records any change of place,
    /// the cursor's too ([`History::jump`](crate::ui::shell::history::History::jump)).
    fn reveal(&mut self, target: &RevealTarget) {
        let kind = target.kind();
        let Some(tab) = self
            .reveal_tabs
            .iter()
            .find(|(registered, _)| *registered == kind)
            .map(|(_, tab)| *tab)
        else {
            tracing::debug!(?kind, "no tab reveals this kind");
            return;
        };
        if self.editor_tab() == Some(tab) {
            self.status = self.editor_steer_refusal();
            return;
        }
        self.jumped = true;
        self.update_tab(TabAction::Focus(tab));
        if self.call_tab(tab, |view, ctx| view.reveal(target, ctx)) == Some(false) {
            tracing::debug!(%tab, "the tab does not reveal this target");
        }
    }

    /// A reply came back: top bar first, then the staleness gate, then the addressee.
    fn on_reply(&mut self, envelope: ReplyEnvelope) {
        self.observe_reply(&envelope.reply);
        if !self.is_fresh(&envelope.origin, envelope.seq) {
            // A newer request of the same kind was issued from the same origin (blueprint C.2).
            return;
        }
        // Below the gate: a superseded failure is as stale as any other reply, and reporting it
        // would blame the user's current selection for a request they have already moved past.
        // A tab that draws the refusal itself keeps it off the line (MOD-146 R1 L4).
        if let StoreReply::Failed { request, message } = &envelope.reply
            && !self.absorbed(&envelope.origin, request)
        {
            self.update(Action::Error(format!("{request}: {message}")));
        }
        let ReplyEnvelope { origin, reply, .. } = envelope;
        match origin {
            Origin::App => self.on_app_reply(reply),
            Origin::Tab(id) => {
                let _ = self.call_tab(id, |tab, ctx| tab.on_reply(&reply, ctx));
            }
            Origin::Overlay(id) => {
                let origin = Origin::Overlay(id);
                {
                    let Self {
                        scope,
                        projects,
                        top_bar,
                        keys,
                        theme,
                        emit,
                        overlays,
                        ..
                    } = self;
                    // A reply to an overlay that has been popped is dropped silently.
                    if let Some(overlay) = overlays.by_id_mut(id) {
                        let mut ctx =
                            Ctx::new(scope, projects, top_bar, keys, theme, origin.clone(), emit);
                        overlay.on_reply(&reply, &mut ctx);
                    }
                }
                self.drain(&origin);
            }
        }
    }

    /// Whether the tab a refused `request` was issued from draws it itself
    /// ([`Tab::absorbs_failure`]). The shell's and an overlay's refusals are the line's, but for
    /// the polls below.
    ///
    /// One shell request is not the line's either: the launch's old-URL check (MOD-158 R1, C-L7),
    /// which the user never asked for. Its refusal is logged at `debug` instead.
    fn absorbed(&mut self, origin: &Origin, request: &str) -> bool {
        match origin {
            Origin::Tab(id) => self
                .tabs
                .by_id_mut(*id)
                .is_some_and(|tab| tab.absorbs_failure(request)),
            Origin::App if request == StoreRequest::QdrantOldUrlCheck.name() => {
                tracing::debug!("the launch's old Qdrant URL check was refused; nothing is said");
                true
            }
            // MOD-122 M3 D6, D8: the panel's poll and the retention sweep go on their own, once
            // a second and once an hour; a database that is down must not fill the line. The
            // panel keeps its rows (`on_app_reply` lets the next read go).
            // MOD-116 M1 D5: so does the counts read, once a second; the top bar keeps the last
            // rows.
            Origin::App
                if request == StoreRequest::Activity { after: None }.name()
                    || request == StoreRequest::SweepRetention.name()
                    || request == StoreRequest::WorkspaceRunCounts.name() =>
            {
                true
            }
            // MOD-116 M2 R1 F8: so does the leave dialog's own counts read while its stops
            // settle, once a second; it keeps the last rows and its bound still runs.
            Origin::Overlay(id)
                if *id == crate::ui::overlay::LeaveDialog::ID
                    && request == StoreRequest::WorkspaceRunCounts.name() =>
            {
                true
            }
            Origin::App | Origin::Overlay(_) => false,
        }
    }

    /// The read-only look every reply gets, top bar only (blueprint C.2).
    pub fn observe_reply(&mut self, reply: &StoreReply) {
        match reply {
            StoreReply::Workspaces(workspaces) => {
                if let Some(current) = workspaces
                    .iter()
                    .find(|w| w.workspace_id == self.scope.workspace_id)
                {
                    self.top_bar.workspace = current.name.clone();
                }
            }
            StoreReply::BoxInfo(Some(info)) => self.top_bar.box_name = info.hostname.clone(),
            // MOD-116 M1 D5: whatever its origin, as `Waiting`; the rows are every workspace's,
            // so no scope check: the chip is counted against the scope in force now.
            StoreReply::WorkspaceRunCounts(rows) => {
                self.top_bar.workspace_runs = Some(rows.clone());
                self.recount_background();
            }
            // Review M1: the old scope's queued reply lands after `set_scope` (blueprint H-10). The
            // whole scope is compared, not its workspace: Settings re-scopes the same workspace
            // when a project is created, deleted or reordered (R2).
            StoreReply::Waiting { scope, view } => {
                if *scope == self.scope {
                    self.top_bar.waiting = Some(view.clone());
                } else {
                    tracing::debug!(
                        workspace = %scope.workspace_id,
                        "a waiting reply for a scope since left"
                    );
                }
            }
            StoreReply::StoreState {
                label,
                migrations_pending,
                below_target,
            } => {
                self.top_bar.store = label.clone();
                // MOD-160 D9 (blueprint P-12): the launch's Qdrant probe, once the store is first
                // online: `App::start` runs while it is still `connecting`, when the URL row
                // cannot be read and a probe would say nothing. Off the loop, never blocking.
                if label == "online" && self.qdrant_offer_check && !self.qdrant_probe_sent {
                    self.qdrant_probe_sent = true;
                    self.dispatch(Origin::App, StoreRequest::ProbeQdrant);
                }
                if migrations_pending.is_some_and(|n| n > 0) {
                    self.offer_migration_prompt();
                }
                if let Some(target) = below_target {
                    self.note_below_target(target);
                }
            }
            StoreReply::MigrationsApplied { applied } => {
                self.status = Some(format!(
                    "applied {}",
                    crate::ui::kit::label::plural(*applied, "migration", "migrations")
                ));
            }
            // MOD-7 D13, blueprint D25: the registration probe answers at `UNSOLICITED`, which the
            // freshness gate drops, so its report is rendered here, above the gate.
            StoreReply::BoxProbed(report) => self.status = Some(report.status_line()),
            // MOD-44 M3 P39: a target probe can take minutes (a pull), so its outcome goes on the
            // status line whichever view is showing when it answers.
            StoreReply::TargetProbed(report) => self.status = Some(report.status_line()),
            _ => {}
        }
    }

    /// Opens the migration prompt, once per session (`R-STO-5`, plan D11).
    ///
    /// Opening an overlay is the one thing `observe_reply` does beyond the top bar, and
    /// `migration_prompt_shown` is why it can: the count is re-reported every fourth tick, so
    /// without it an answered `n` would be asked again a second later. The overlay is named by id
    /// and set by `register_all`, so the shell still never names a concrete view.
    fn offer_migration_prompt(&mut self) {
        if self.migration_prompt_shown {
            return;
        }
        let Some(id) = self.migration_overlay else {
            return;
        };
        if self.overlays.iter().any(|overlay| overlay.id() == id) {
            return;
        }
        self.migration_prompt_shown = true;
        self.update(Action::Overlay(OverlayAction::Open(id)));
    }

    /// Says the waiting old-URL offer (MOD-158 D10) once the status line is free.
    fn say_qdrant_offer(&mut self) {
        if self.qdrant_offer_pending && self.status.is_none() {
            self.qdrant_offer_pending = false;
            self.status = Some(QDRANT_OFFER_NOTICE.to_owned());
            self.dirty = true;
        }
    }

    /// Says the launch's knowledge-search warning (MOD-160 D9) once the status line is free.
    fn say_qdrant_warning(&mut self) {
        if self.status.is_none()
            && let Some(said) = self.qdrant_warning_pending.take()
        {
            self.status = Some(said);
            self.dirty = true;
        }
    }

    /// Says once per session that this build is below the database's target version (MOD-40
    /// plan D9, PRD D3): a TUI warns and runs, where a headless process refuses.
    fn note_below_target(&mut self, target: &str) {
        if self.below_target_shown {
            return;
        }
        self.below_target_shown = true;
        self.status = Some(below_target_notice(target));
    }

    /// Whether a workspace has been entered yet.
    ///
    /// `App::new` starts on the nil workspace id, which no row can carry (`uuid v7`, ANA-9 §3),
    /// so "is the scope still the startup placeholder?" is a comparison rather than a flag.
    fn has_scope(&self) -> bool {
        self.scope.workspace_id != WorkspaceId::default()
    }

    /// Replies the shell asked for itself.
    ///
    /// The first workspace list picks the startup scope, which is what makes `--demo` open
    /// inside a workspace instead of an empty shell: the workspace entered last when the list
    /// still holds it, else the first (MOD-116 M1 D12; the first under `--demo`, R1 F5), set in
    /// memory and not saved (R1 F4). An empty list lands on `empty_tab` (the
    /// Workspaces tab, once registered) instead of leaving the shell blank (blueprint D,
    /// "Startup"; MOD-116 M1 D11). Nothing moves before that reply, so the first frame is always
    /// the shell itself.
    fn on_app_reply(&mut self, reply: StoreReply) {
        // MOD-122 M3 D8 (blueprint F9): the activity panel's read, after the freshness gate,
        // taken by value (review L2: it comes once a second). A refusal lets the next read go
        // and keeps the rows; a sweep's answer needs nothing, and its refusal, kept off the line
        // (`absorbed`), is logged (review L3).
        let reply = match reply {
            StoreReply::Activity { page, workspaces } => {
                self.activity.merge(page, workspaces);
                return;
            }
            reply => reply,
        };
        let reply = &reply;
        match reply {
            StoreReply::Failed { request, .. }
                if *request == StoreRequest::Activity { after: None }.name() =>
            {
                self.activity.failed();
            }
            StoreReply::Failed { request, message }
                if *request == StoreRequest::SweepRetention.name() =>
            {
                tracing::warn!(%message, "the retention sweep failed; the next goes in an hour");
            }
            _ => {}
        }

        if let StoreReply::Workspaces(workspaces) = reply
            && !self.has_scope()
        {
            let last = self
                .ui
                .last_workspace
                .filter(|_| self.remembers_workspace)
                .and_then(|last| {
                    workspaces
                        .iter()
                        .find(|workspace| workspace.workspace_id == last)
                });
            match last.or_else(|| workspaces.first()) {
                Some(open) => {
                    // R1 F4: the startup scope is no change of the user's: it is remembered in
                    // memory, so `set_scope` saves nothing, and a `ui-state.toml` that failed to
                    // load is left alone until the user changes something (MOD-115 M2 D1).
                    if self.remembers_workspace {
                        self.ui.last_workspace = Some(open.workspace_id);
                    }
                    self.update(Action::SetScope {
                        workspace: open.clone(),
                    });
                }
                None => {
                    if let Some(id) = self.empty_tab {
                        self.land_on(id);
                    }
                }
            }
        }

        // MOD-15 M6 D6: a box whose keyring is empty is redirected rather than stranded.
        //
        // Without this it parks at `offline · 0s` forever — the reconnect ticker is guarded on a
        // `reconnect` that a box with no DSN never has — pointing at a CLI flag the user cannot
        // reach without quitting.
        //
        // `NotStored` and nothing else. `NotApplicable` is `--demo`, which has no keyring story at
        // all; `Unreadable` is a keyring nobody could open, and sending that user to a masked
        // credential field would ask them to retype a DSN into a store that cannot hold it, over a
        // stored one that is still there and will read again when the collection unlocks.
        //
        // Once per session, for the reason `migration_prompt_shown` exists: `ConnectionInfo` is
        // re-issued whenever the shell asks again, and a redirect that fired on every reply would
        // drag the user back to Settings from whatever they had moved on to.
        if let StoreReply::Connection(snapshot) = reply
            && snapshot.dsn_state == DsnState::NotStored
            && !self.connection_redirect_done
        {
            self.connection_redirect_done = true;
            self.update(Action::Tab(TabAction::FocusSection(
                SettingsTab::ID,
                ConnectionSection::ID,
            )));
        }

        // MOD-158 D10: this box's keyring still holds the retired Qdrant URL. Said once per launch,
        // for `below_target_shown`'s reason; the offer itself is the section's row. It never
        // displaces a notice already on the line (the below-target warning, the ui-state load
        // notice: each said once): it waits, and `on_tick` says it once the line is clear.
        if let StoreReply::QdrantOldUrl(true) = reply
            && !self.qdrant_offer_noted
        {
            self.qdrant_offer_noted = true;
            self.qdrant_offer_pending = true;
            self.say_qdrant_offer();
        }

        // MOD-160 D9: the launch's probe found knowledge search unavailable. Said once per launch,
        // the state and where to look (the cause is Settings › Qdrant's row), and like the offer
        // it never displaces a notice already on the line. Ready, keyless (an info line, the
        // section's alone) and nothing probed say nothing. No modal, nothing blocked.
        if let StoreReply::QdrantProbe(check) = reply
            && !self.qdrant_warning_noted
        {
            self.qdrant_warning_noted = true;
            if let Some(state) = check.as_ref().and_then(QdrantCheck::state) {
                self.qdrant_warning_pending = Some(format!(
                    "{KNOWLEDGE_SEARCH_UNAVAILABLE}: {state} \u{2014} Settings \u{203a} Qdrant"
                ));
                self.say_qdrant_warning();
            }
        }
    }
}

/// The status line's old-URL sentence (MOD-158 D10). It promises no action (R1, C-L3): the old URL
/// can be used for every box only while no URL is set and it parses; otherwise only discarded.
pub(crate) const QDRANT_OFFER_NOTICE: &str =
    "this box's keyring holds an old Qdrant URL that is no longer read; see Settings > Qdrant";

/// The status line's below-the-target sentence (MOD-40 plan D9).
fn below_target_notice(target: &str) -> String {
    format!(
        "htui {} is older than {target}, which last migrated this database; upgrade this box",
        htui_store::HTUI_VERSION
    )
}

#[cfg(test)]
mod tests;

/// MOD-122 M3 T5 (D6, D8, blueprint F9, F10): the shell's activity poll, its replies and the
/// retention sweep, read off the wire the store worker would read.
#[cfg(test)]
mod activity_tests;
