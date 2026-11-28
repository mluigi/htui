//! Tests of `update`.
#![cfg(test)]

use super::*;
use crate::app::state::EDITOR_NEEDS_A_TAB;
use crate::app::{Handled, RevealKind};
use crate::editor::{ExternalEdit, ExternalEditOutcome};
use crate::store_worker::{RequestEnvelope, UNSOLICITED};
use crate::ui::overlay::{MigrationPrompt, Overlay, OverlayId, WaitingList};
use crate::ui::tabs::{Tab, TabId};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    InBackground, ItemFilter, ItemId, ItemKindId, ItemSummary, ProjectId, ProjectRef, RunStatus,
    Status, WorkspaceRunCounts,
};
use htui_orch::Command;
use htui_worker::WaitingView;
use ratatui::Frame;
use ratatui::layout::Rect;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tokio::sync::mpsc;
use tokio::sync::mpsc::UnboundedReceiver;

/// What a [`Recorder`] was handed: the length of every `Items` reply it received.
type Seen = Rc<RefCell<Vec<usize>>>;

/// A tab that asks for `Items` and remembers every reply it was handed.
#[derive(Debug, Default)]
struct Recorder {
    seen: Seen,
}

impl Recorder {
    const ID: TabId = TabId("recorder");
}

impl Tab for Recorder {
    fn id(&self) -> TabId {
        Self::ID
    }
    fn title(&self) -> &str {
        "Recorder"
    }
    fn wants_requests(&self, scope: &Scope) -> Vec<StoreRequest> {
        vec![StoreRequest::Items {
            scope: scope.clone(),
            filter: ItemFilter::default(),
            ready_here: false,
        }]
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, reply: &StoreReply, _ctx: &mut Ctx<'_>) {
        if let StoreReply::Items { items, .. } = reply {
            self.seen.borrow_mut().push(items.len());
        }
    }
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
}

fn workspace(name: &str) -> WorkspaceSummary {
    WorkspaceSummary {
        workspace_id: ids::WORKSPACE_PLATFORM,
        slug: name.to_lowercase(),
        name: name.to_owned(),
        projects: vec![ProjectRef {
            project_id: ids::PROJECT_HTUI,
            slug: "p".to_owned(),
            name: "P".to_owned(),
            position: 0,
        }],
    }
}

/// A shell with one recorder tab, the channel the worker would read, and the recorder's log.
fn shell() -> (App, UnboundedReceiver<RequestEnvelope>, Seen) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    let seen: Seen = Seen::default();
    app.register_tab(Box::new(Recorder {
        seen: Rc::clone(&seen),
    }));
    (app, rx, seen)
}

/// The `seq` of the next `Items` request on the wire.
fn next_items_seq(rx: &mut UnboundedReceiver<RequestEnvelope>) -> u64 {
    while let Ok(envelope) = rx.try_recv() {
        if matches!(envelope.request, StoreRequest::Items { .. }) {
            return envelope.seq;
        }
    }
    panic!("no Items request was dispatched")
}

fn items_reply(seq: u64, count: usize) -> ReplyEnvelope {
    let row = ItemSummary {
        id: ItemId::default(),
        project_id: ProjectId::default(),
        kind_id: ItemKindId::default(),
        key: "FEAT-1".to_owned(),
        key_prefix: "FEAT".to_owned(),
        key_number: 1,
        title: "t".to_owned(),
        status: Status::Open,
        latest_run_status: None,
        latest_run_landing: None,
        priority: 0,
        required_tags: Vec::new(),
        updated_at: htui_core::fixtures::demo_at(0, 0),
        touched_paths: Vec::new(),
    };
    ReplyEnvelope {
        seq,
        origin: Origin::Tab(Recorder::ID),
        reply: StoreReply::Items {
            items: vec![row; count],
            scope_row: None,
        },
    }
}

#[test]
fn a_reply_overtaken_by_a_newer_request_of_the_same_kind_is_dropped() {
    let (mut app, mut rx, seen) = shell();
    let first = next_items_seq(&mut rx);

    // The first reply is still the newest of its kind, so it reaches the tab.
    app.update(Action::Reply(items_reply(first, 1)));
    assert_eq!(*seen.borrow(), vec![1]);

    // A scope change re-issues `Items` from the same origin: `first` is now stale.
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    let second = next_items_seq(&mut rx);
    assert_ne!(first, second);

    app.update(Action::Reply(items_reply(first, 7)));
    assert_eq!(*seen.borrow(), vec![1], "the stale reply is dropped");

    app.update(Action::Reply(items_reply(second, 2)));
    assert_eq!(*seen.borrow(), vec![1, 2], "the newest reply is delivered");
}

#[test]
fn a_reply_addressed_to_another_view_never_reaches_a_tab() {
    let (mut app, mut rx, seen) = shell();
    let seq = next_items_seq(&mut rx);
    let mut envelope = items_reply(seq, 3);
    envelope.origin = Origin::Tab(TabId("someone-else"));
    app.update(Action::Reply(envelope));
    assert!(seen.borrow().is_empty());
}

/// A tab that only shows: for a second registered tab (MOD-116 M1 D11's empty tab).
#[derive(Debug)]
struct Plain(TabId);

impl Tab for Plain {
    fn id(&self) -> TabId {
        self.0
    }
    fn title(&self) -> &str {
        "Plain"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
}

/// A workspace named `name` with id `id` and no projects.
fn named(id: WorkspaceId, name: &str) -> WorkspaceSummary {
    WorkspaceSummary {
        workspace_id: id,
        slug: name.to_lowercase(),
        name: name.to_owned(),
        projects: Vec::new(),
    }
}

/// `app.start()`, then the first `Workspaces` reply answered with `rows`.
fn first_list(
    app: &mut App,
    rx: &mut UnboundedReceiver<RequestEnvelope>,
    rows: Vec<WorkspaceSummary>,
) {
    app.start();
    let seq = loop {
        let envelope = rx.try_recv().expect("start dispatched its requests");
        if matches!(envelope.request, StoreRequest::Workspaces) {
            break envelope.seq;
        }
    };
    app.update(Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::Workspaces(rows),
    }));
}

/// MOD-116 M1 D12: the UI state's last workspace, still in the list, is the one entered.
#[test]
fn the_first_workspace_list_reopens_the_last_workspace() {
    let (mut app, mut rx, _seen) = shell();
    let graphics = WorkspaceId::new();
    app.ui.last_workspace = Some(graphics);
    first_list(
        &mut app,
        &mut rx,
        vec![
            named(WorkspaceId::new(), "Platform"),
            named(graphics, "Graphics"),
        ],
    );
    assert_eq!(app.top_bar.workspace, "Graphics");
    assert_eq!(app.scope.workspace_id, graphics);
}

/// D12: a last workspace the list no longer holds opens the first, as a first launch does.
#[test]
fn a_last_workspace_that_is_gone_opens_the_first() {
    let (mut app, mut rx, _seen) = shell();
    app.ui.last_workspace = Some(WorkspaceId::new());
    let platform = WorkspaceId::new();
    first_list(
        &mut app,
        &mut rx,
        vec![
            named(platform, "Platform"),
            named(WorkspaceId::new(), "Graphics"),
        ],
    );
    assert_eq!(app.top_bar.workspace, "Platform");
    assert_eq!(
        app.ui.last_workspace,
        Some(platform),
        "the first is now the last"
    );
}

/// MOD-116 M1 D11: an empty first list lands on the empty tab: no overlay opens and no
/// history place is recorded.
#[test]
fn an_empty_first_list_lands_on_the_empty_tab() {
    const EMPTY: TabId = TabId("empty");
    let (mut app, mut rx, _seen) = shell();
    app.register_tab(Box::new(Plain(EMPTY)));
    app.empty_tab = Some(EMPTY);
    assert_eq!(app.tabs.active_id(), Some(Recorder::ID));
    first_list(&mut app, &mut rx, Vec::new());
    assert_eq!(app.tabs.active_id(), Some(EMPTY));
    assert!(app.overlays.is_empty(), "no overlay opened");
    assert!(app.history.peek_back().is_none(), "no history place");
    assert!(!app.has_scope());
}

/// D12: a scope change saves the last workspace when it moved, and only then.
#[test]
fn a_scope_change_saves_the_last_workspace_once() {
    use std::sync::{Arc, Mutex};

    use crate::ui::state_file::UiStore;

    let (mut app, _rx, _seen) = shell();
    let text = Arc::new(Mutex::new(None));
    app.ui_store = UiStore::Memory(Arc::clone(&text));
    let platform = WorkspaceId::new();
    app.update(Action::SetScope {
        workspace: named(platform, "Platform"),
    });
    let saved = text
        .lock()
        .expect("the lock")
        .take()
        .expect("the first entry saves");
    assert!(saved.contains(&format!("last = \"{platform}\"")), "{saved}");
    app.update(Action::SetScope {
        workspace: named(platform, "Platform"),
    });
    assert_eq!(
        *text.lock().expect("the lock"),
        None,
        "re-entering saves nothing"
    );
    app.update(Action::SetScope {
        workspace: named(WorkspaceId::new(), "Graphics"),
    });
    assert!(
        text.lock().expect("the lock").is_some(),
        "another workspace saves"
    );
}

/// MOD-116 M1 R1 F5: a shell that does not remember the workspace (`--demo`) neither reads
/// nor saves it: the first list opens the first workspace, a scope change saves nothing, and
/// a later save writes the file's last workspace back as it was read.
#[test]
fn a_shell_that_does_not_remember_the_workspace_neither_reads_nor_saves_it() {
    use std::sync::{Arc, Mutex};

    use crate::ui::state_file::UiStore;

    let (mut app, mut rx, _seen) = shell();
    let text = Arc::new(Mutex::new(None));
    app.ui_store = UiStore::Memory(Arc::clone(&text));
    app.remembers_workspace = false;
    let (platform, graphics) = (WorkspaceId::new(), WorkspaceId::new());
    app.ui.last_workspace = Some(graphics);
    first_list(
        &mut app,
        &mut rx,
        vec![named(platform, "Platform"), named(graphics, "Graphics")],
    );
    assert_eq!(
        app.scope.workspace_id, platform,
        "the first, not the saved one"
    );
    app.update(Action::SetScope {
        workspace: named(graphics, "Graphics"),
    });
    app.update(Action::SetScope {
        workspace: named(WorkspaceId::new(), "Other"),
    });
    assert_eq!(
        *text.lock().expect("the lock"),
        None,
        "no scope change saved"
    );
    assert_eq!(app.ui.last_workspace, Some(graphics));
    app.update(Action::ToggleAbout);
    let saved = text
        .lock()
        .expect("the lock")
        .take()
        .expect("the about toggle saves");
    assert!(saved.contains(&format!("last = \"{graphics}\"")), "{saved}");
}

#[test]
fn the_first_workspace_list_picks_the_startup_scope() {
    let (mut app, mut rx, _seen) = shell();
    app.start();
    let seq = loop {
        let envelope = rx.try_recv().expect("start dispatched its requests");
        if matches!(envelope.request, StoreRequest::Workspaces) {
            break envelope.seq;
        }
    };
    app.update(Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::Workspaces(vec![workspace("Platform")]),
    }));
    assert_eq!(app.top_bar.workspace, "Platform");
    assert_eq!(app.scope.project_ids.len(), 1);
    assert_eq!(app.projects.len(), 1);
}

#[test]
fn a_scope_change_closes_every_overlay_and_re_reads_the_waiting_list() {
    let (mut app, mut rx, _seen) = shell();
    app.top_bar.waiting = Some(WaitingView::default());
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    assert!(app.overlays.is_empty());
    // MOD-69 blueprint E9: the old workspace's rows never show under the new name.
    assert!(app.top_bar.waiting.is_none());
    let mut saw_waiting = false;
    while let Ok(envelope) = rx.try_recv() {
        saw_waiting |= matches!(envelope.request, StoreRequest::Waiting { .. });
    }
    assert!(saw_waiting);
}

/// MOD-69 plan D6: `observe_reply` runs before the freshness gate, so a `Waiting` reply sets
/// the top bar whoever it is addressed to, even an unsolicited one.
#[test]
fn a_waiting_reply_sets_the_top_bar_whatever_its_origin() {
    let (mut app, _rx, _seen) = shell();
    let view = WaitingView {
        working: 3,
        rows: Vec::new(),
        permissions_known: true,
        offline: false,
    };
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::Overlay(WaitingList::ID),
        reply: StoreReply::Waiting {
            scope: app.scope.clone(),
            view: view.clone(),
        },
    }));
    assert_eq!(app.top_bar.waiting, Some(view));
}

/// MOD-69 review M1: a reply for the workspace the shell just left lands after `set_scope`
/// (blueprint H-10) and is dropped; the new workspace's reply is taken.
#[test]
fn a_waiting_reply_for_the_old_workspace_is_dropped_after_a_scope_change() {
    let (mut app, _rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    let view = |working| WaitingView {
        working,
        rows: Vec::new(),
        permissions_known: true,
        offline: false,
    };
    let scope_of = |workspace_id| Scope {
        workspace_id,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let reply = |scope, view| {
        Action::Reply(ReplyEnvelope {
            seq: UNSOLICITED,
            origin: Origin::App,
            reply: StoreReply::Waiting { scope, view },
        })
    };

    app.update(reply(scope_of(ids::WORKSPACE_GRAPHICS), view(7)));
    assert_eq!(
        app.top_bar.waiting, None,
        "the old workspace's counts never show"
    );

    app.update(reply(scope_of(ids::WORKSPACE_PLATFORM), view(2)));
    assert_eq!(app.top_bar.waiting, Some(view(2)));

    app.update(reply(scope_of(ids::WORKSPACE_GRAPHICS), view(7)));
    assert_eq!(
        app.top_bar.waiting,
        Some(view(2)),
        "nor overwrite the new one"
    );
}

/// MOD-69 review R2 (M1): Settings re-scopes the *same* workspace when its project set
/// changes, and a reply read under the old project set is dropped all the same.
#[test]
fn a_waiting_reply_for_the_old_project_set_of_the_same_workspace_is_dropped() {
    let (mut app, _rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    let old = app.scope.clone();
    let mut grown = workspace("Platform");
    grown.projects.push(ProjectRef {
        project_id: ids::PROJECT_AGY,
        slug: "q".to_owned(),
        name: "Q".to_owned(),
        position: 1,
    });
    app.update(Action::SetScope { workspace: grown });
    assert_eq!(app.scope.workspace_id, old.workspace_id);
    assert_ne!(app.scope, old);

    let view = |working| WaitingView {
        working,
        rows: Vec::new(),
        permissions_known: true,
        offline: false,
    };
    let reply = |scope, view| {
        Action::Reply(ReplyEnvelope {
            seq: UNSOLICITED,
            origin: Origin::App,
            reply: StoreReply::Waiting { scope, view },
        })
    };

    app.update(reply(old, view(7)));
    assert_eq!(
        app.top_bar.waiting, None,
        "the old project set's rows never show"
    );

    app.update(reply(app.scope.clone(), view(2)));
    assert_eq!(app.top_bar.waiting, Some(view(2)));
}

/// A `Failed` reply at `seq`, addressed to the recorder tab.
fn failed_reply(seq: u64) -> ReplyEnvelope {
    ReplyEnvelope {
        seq,
        origin: Origin::Tab(Recorder::ID),
        reply: StoreReply::Failed {
            request: "items",
            message: "boom".to_owned(),
        },
    }
}

#[test]
fn the_status_line_shows_a_failed_reply() {
    let (mut app, mut rx, _seen) = shell();
    let seq = next_items_seq(&mut rx);
    app.update(Action::Reply(failed_reply(seq)));
    assert_eq!(app.status.as_deref(), Some("items: boom"));
}

#[test]
fn a_failure_overtaken_by_a_newer_request_never_reaches_the_status_line() {
    let (mut app, mut rx, seen) = shell();
    let first = next_items_seq(&mut rx);

    // A scope change re-issues `Items` from the same origin: `first` is now stale.
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    let second = next_items_seq(&mut rx);
    assert_ne!(first, second);

    app.update(Action::Reply(failed_reply(first)));
    assert_eq!(
        app.status, None,
        "a stale failure is dropped like any other"
    );
    assert!(seen.borrow().is_empty());
}

#[test]
fn the_next_key_clears_a_failure_from_the_status_line() {
    let (mut app, mut rx, _seen) = shell();
    let seq = next_items_seq(&mut rx);
    app.update(Action::Reply(failed_reply(seq)));
    assert_eq!(app.status.as_deref(), Some("items: boom"));

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(app.status, None, "the help line comes back on the next key");
}

#[test]
fn a_tick_only_asks_for_the_top_bar_once_a_second() {
    let (mut app, mut rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    app.top_bar.store = "online".to_owned();
    while rx.try_recv().is_ok() {}
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    // MOD-122 M3 D6: the first refresh also sweeps a store that is up; `activity_tests`
    // pins its schedule.
    assert_eq!(requests.len(), 4, "one refresh per second, not per tick");
    assert!(matches!(requests[0].request, StoreRequest::StoreState));
    assert!(matches!(requests[1].request, StoreRequest::Waiting { .. }));
    assert!(matches!(
        requests[2].request,
        StoreRequest::WorkspaceRunCounts
    ));
    assert!(matches!(requests[3].request, StoreRequest::SweepRetention));
}

/// MOD-116 M3 D16: a workspace with no project (every one the Workspaces tab creates starts
/// so) still reads its counts once a second, or its state and the background chip would
/// freeze; `Waiting` keeps its project gate.
#[test]
fn a_workspace_with_no_project_still_reads_its_counts() {
    let (mut app, mut rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: WorkspaceSummary {
            projects: Vec::new(),
            ..workspace("Mobile App")
        },
    });
    assert!(app.scope.is_empty(), "a scope with no project");
    app.top_bar.store = "online".to_owned();
    while rx.try_recv().is_ok() {}
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(matches!(requests[0].request, StoreRequest::StoreState));
    assert!(matches!(
        requests[1].request,
        StoreRequest::WorkspaceRunCounts
    ));
    assert!(matches!(requests[2].request, StoreRequest::SweepRetention));
}

/// `workspace`'s counts with `running` running runs and nothing else.
fn running_in(workspace: WorkspaceId, running: usize) -> WorkspaceRunCounts {
    WorkspaceRunCounts::tally(workspace, vec![RunStatus::Running; running], None)
}

/// `name`'s summary under `workspace_id`, with [`workspace`]'s one project.
fn workspace_at(name: &str, workspace_id: WorkspaceId) -> WorkspaceSummary {
    WorkspaceSummary {
        workspace_id,
        ..workspace(name)
    }
}

/// MOD-116 M1 D5: the run counts reach the top bar whoever they are addressed to, as
/// `Waiting` does: an overlay's reply and an unsolicited one both set them.
#[test]
fn a_run_counts_reply_sets_the_background_whatever_its_origin() {
    let (mut app, _rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace_at("Platform", ids::WORKSPACE_PLATFORM),
    });
    let rows = vec![
        running_in(ids::WORKSPACE_PLATFORM, 1),
        running_in(ids::WORKSPACE_GRAPHICS, 2),
    ];
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::Overlay(WaitingList::ID),
        reply: StoreReply::WorkspaceRunCounts(rows.clone()),
    }));
    assert_eq!(app.top_bar.workspace_runs.as_ref(), Some(&rows));
    assert_eq!(
        app.top_bar.background,
        InBackground {
            workspaces: 1,
            running: 2
        }
    );

    let fewer = vec![
        running_in(ids::WORKSPACE_PLATFORM, 1),
        running_in(ids::WORKSPACE_GRAPHICS, 3),
    ];
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::App,
        reply: StoreReply::WorkspaceRunCounts(fewer.clone()),
    }));
    assert_eq!(app.top_bar.workspace_runs, Some(fewer));
    assert_eq!(
        app.top_bar.background,
        InBackground {
            workspaces: 1,
            running: 3
        }
    );
}

/// MOD-116 M1 D5: entering another workspace recounts the chip from the cached rows at once
/// (the one left becomes background, the one entered stops being so) and asks again.
#[test]
fn a_scope_change_recounts_the_background_and_rereads() {
    let (mut app, mut rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace_at("Platform", ids::WORKSPACE_PLATFORM),
    });
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::App,
        reply: StoreReply::WorkspaceRunCounts(vec![
            running_in(ids::WORKSPACE_PLATFORM, 1),
            running_in(ids::WORKSPACE_GRAPHICS, 2),
        ]),
    }));
    assert_eq!(
        app.top_bar.background,
        InBackground {
            workspaces: 1,
            running: 2
        }
    );
    while rx.try_recv().is_ok() {}

    app.update(Action::SetScope {
        workspace: workspace_at("Graphics", ids::WORKSPACE_GRAPHICS),
    });
    assert_eq!(
        app.top_bar.background,
        InBackground {
            workspaces: 1,
            running: 1
        },
        "recounted before any reply"
    );
    let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(|envelope| envelope.request)
        .collect();
    let waiting = requests
        .iter()
        .position(|request| matches!(request, StoreRequest::Waiting { .. }))
        .expect("the waiting list is re-read");
    let counts = requests
        .iter()
        .position(|request| matches!(request, StoreRequest::WorkspaceRunCounts))
        .expect("the counts are re-read");
    assert!(waiting < counts, "after `Waiting`: {requests:?}");
}

/// MOD-116 M1 D5: the shell's once-a-second counts read goes on its own, so a database that
/// is down must not fill the status line; the last rows are kept.
#[test]
fn a_refused_run_counts_read_stays_off_the_status_line() {
    let (mut app, mut rx, _seen) = shell();
    app.update(Action::SetScope {
        workspace: workspace_at("Platform", ids::WORKSPACE_PLATFORM),
    });
    let rows = vec![running_in(ids::WORKSPACE_GRAPHICS, 2)];
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::App,
        reply: StoreReply::WorkspaceRunCounts(rows.clone()),
    }));
    while rx.try_recv().is_ok() {}
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    let seq = std::iter::from_fn(|| rx.try_recv().ok())
        .find(|envelope| matches!(envelope.request, StoreRequest::WorkspaceRunCounts))
        .expect("the tick asked")
        .seq;
    app.update(Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::Failed {
            request: StoreRequest::WorkspaceRunCounts.name(),
            message: htui_store::DATABASE_UNREACHABLE.to_owned(),
        },
    }));
    assert_eq!(app.status, None, "{:?}", app.status);
    assert_eq!(app.top_bar.workspace_runs, Some(rows), "the last rows stay");
    assert_eq!(
        app.top_bar.background,
        InBackground {
            workspaces: 1,
            running: 2
        }
    );
}

/// An overlay that counts the refresh ticks it is handed (MOD-12 M3 D9).
struct Ticked {
    id: OverlayId,
    refreshed: Rc<Cell<usize>>,
}

impl Overlay for Ticked {
    fn id(&self) -> OverlayId {
        self.id
    }
    fn title(&self) -> &str {
        self.id.0
    }
    fn is_modal(&self) -> bool {
        true
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn refresh(&mut self, ctx: &mut Ctx<'_>) {
        self.refreshed.set(self.refreshed.get() + 1);
        ctx.request(StoreRequest::QueueOverview);
    }
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
}

/// MOD-12 M3 D9: the refresh tick reaches the top overlay once a second, and only the top
/// one; what it requests leaves addressed to it.
#[test]
fn the_refresh_tick_refreshes_the_top_overlay_only() {
    let (mut app, mut rx, _seen) = shell();
    let (lower, top) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    app.push_overlay(Box::new(Ticked {
        id: OverlayId("lower"),
        refreshed: Rc::clone(&lower),
    }));
    app.push_overlay(Box::new(Ticked {
        id: OverlayId("top"),
        refreshed: Rc::clone(&top),
    }));
    while rx.try_recv().is_ok() {}
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    assert_eq!((lower.get(), top.get()), (0, 1));
    let asked: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|envelope| matches!(envelope.request, StoreRequest::QueueOverview))
        .collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].origin, Origin::Overlay(OverlayId("top")));
}

#[test]
fn the_store_state_refresh_is_not_gated_on_a_scope() {
    // A first launch never enters a workspace, and `offline · 3m` still has to keep ticking.
    let (mut app, mut rx, _seen) = shell();
    app.top_bar.store = "online".to_owned();
    while rx.try_recv().is_ok() {}
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    // MOD-122 M3 D6: nor is the retention sweep, which the first refresh sends a store
    // that is up.
    assert_eq!(requests.len(), 2);
    assert!(matches!(requests[0].request, StoreRequest::StoreState));
    assert!(matches!(requests[1].request, StoreRequest::SweepRetention));
}

/// A `StoreState` reply addressed to the shell.
fn store_state(label: &str, migrations_pending: Option<usize>) -> ReplyEnvelope {
    ReplyEnvelope {
        seq: 0,
        origin: Origin::App,
        reply: StoreReply::StoreState {
            label: label.to_owned(),
            migrations_pending,
            below_target: None,
        },
    }
}

/// A `StoreState` reply from a store whose database was last migrated by `target`.
fn store_state_below(label: &str, target: &str) -> ReplyEnvelope {
    ReplyEnvelope {
        seq: 0,
        origin: Origin::App,
        reply: StoreReply::StoreState {
            label: label.to_owned(),
            migrations_pending: None,
            below_target: Some(target.to_owned()),
        },
    }
}

#[test]
fn a_store_state_reply_writes_the_top_bar_and_opens_the_prompt_once() {
    let (mut app, _rx, _seen) = shell();
    // The real prompt, registered as `register_all` registers it: the shell names it by id.
    app.overlay_factories
        .register(MigrationPrompt::ID, || Box::new(MigrationPrompt::new()));
    app.migration_overlay = Some(MigrationPrompt::ID);

    app.update(Action::Reply(store_state("offline · 3m", None)));
    assert_eq!(app.top_bar.store, "offline · 3m");
    assert!(
        app.overlays.is_empty(),
        "no pending count, no prompt (plan D11)"
    );

    app.update(Action::Reply(store_state("online", Some(3))));
    assert_eq!(app.top_bar.store, "online");
    assert_eq!(app.overlays.iter().count(), 1, "the prompt opened");

    app.update(Action::Overlay(OverlayAction::Close));
    app.update(Action::Reply(store_state("online", Some(3))));
    assert!(
        app.overlays.is_empty(),
        "an answered prompt is not re-asked every fourth tick"
    );
}

/// MOD-40 plan D9, PRD D3: a TUI below the database's target version says so on the status
/// line, once per session: the next key clears it and the fourth-tick re-read does not bring
/// it back.
#[test]
fn a_store_state_below_the_target_says_so_once() {
    let (mut app, _rx, _seen) = shell();

    app.update(Action::Reply(store_state("online", None)));
    assert_eq!(app.status, None, "no target above this build, no notice");

    app.update(Action::Reply(store_state_below("online", "99.0.0")));
    assert_eq!(app.top_bar.store, "online");
    assert_eq!(app.status, Some(below_target_notice("99.0.0")));
    assert!(
        app.status
            .as_deref()
            .is_some_and(|line| line.contains("99.0.0") && line.contains(htui_store::HTUI_VERSION)),
        "the notice names both versions: {:?}",
        app.status
    );

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(
        app.status, None,
        "the next key clears it, as every status line"
    );

    app.update(Action::Reply(store_state_below("online", "99.0.0")));
    assert_eq!(
        app.status, None,
        "said once per session, not every fourth tick"
    );
}

/// The old-URL check `start` sent, if any: its `seq`. Never the whole `QdrantInfo`
/// (MOD-158 R1, C-M2): the launch reads the retired keyring entry and nothing else.
fn qdrant_info_seq(rx: &mut UnboundedReceiver<RequestEnvelope>) -> Option<u64> {
    let mut found = None;
    while let Ok(envelope) = rx.try_recv() {
        assert!(
            !matches!(envelope.request, StoreRequest::QdrantInfo),
            "start never reads the whole Qdrant snapshot"
        );
        if matches!(envelope.request, StoreRequest::QdrantOldUrlCheck) {
            assert_eq!(envelope.origin, Origin::App, "the shell's own read");
            found = Some(envelope.seq);
        }
    }
    found
}

/// The old-URL check's answer addressed to the shell, with or without an old keyring URL.
fn qdrant_reply(seq: u64, old_url: bool) -> ReplyEnvelope {
    ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::QdrantOldUrl(old_url),
    }
}

/// MOD-158 R1 (C-L7): the launch's check is one the user never asked for, so its refusal (a
/// keyring task that failed to join) is logged, never put on the status line.
#[test]
fn a_failed_launch_check_stays_off_the_status_line() {
    let (mut app, mut rx, _seen) = shell();
    app.qdrant_offer_check = true;
    app.start();
    let seq = qdrant_info_seq(&mut rx).expect("start asked");
    app.update(Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::Failed {
            request: "qdrant_old_url_check",
            message: "keyring task failed: panicked".to_owned(),
        },
    }));
    assert_eq!(app.status, None, "{:?}", app.status);
}

/// MOD-158 R1 (C-L3): the notice is true whether the old URL can be used for every box or
/// only discarded: it names the section, not an action it may not offer.
#[test]
fn the_offer_notice_promises_no_action() {
    assert!(QDRANT_OFFER_NOTICE.contains("Settings > Qdrant"));
    assert!(
        !QDRANT_OFFER_NOTICE.contains("use it"),
        "{QDRANT_OFFER_NOTICE}"
    );
    assert!(
        !QDRANT_OFFER_NOTICE.contains("for every box"),
        "{QDRANT_OFFER_NOTICE}"
    );
}

/// MOD-158 D10, blueprint P-6: `start` asks for the Qdrant snapshot only once `register_all`
/// has run, as the binary does; a bare shell (every test harness) never reads a keyring for it.
#[test]
fn start_asks_for_the_offer_only_after_register_all() {
    let (mut app, mut rx, _seen) = shell();
    app.start();
    assert_eq!(qdrant_info_seq(&mut rx), None, "a bare shell asks nothing");

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    crate::app::register_all(&mut app);
    app.start();
    assert!(
        qdrant_info_seq(&mut rx).is_some(),
        "after register_all, start asks"
    );
}

/// MOD-158 D10: an old keyring URL is said once per launch on the status line, and a snapshot
/// without one says nothing.
#[test]
fn the_qdrant_offer_is_said_once_per_launch() {
    let (mut app, mut rx, _seen) = shell();
    app.qdrant_offer_check = true;
    app.start();
    let seq = qdrant_info_seq(&mut rx).expect("start asked");

    app.update(Action::Reply(qdrant_reply(seq, false)));
    assert_eq!(app.status, None, "no old URL, no notice");

    app.update(Action::Reply(qdrant_reply(seq, true)));
    assert_eq!(app.status.as_deref(), Some(QDRANT_OFFER_NOTICE));
    assert!(
        QDRANT_OFFER_NOTICE.contains("Settings > Qdrant"),
        "{QDRANT_OFFER_NOTICE}"
    );

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(app.status, None, "the next key clears it");
    app.update(Action::Reply(qdrant_reply(seq, true)));
    assert_eq!(app.status, None, "said once per launch");
}

/// MOD-158 D10, repair 1: the offer never displaces a notice already on the line (the
/// below-target warning or the ui-state load notice, each said once per launch). It waits for
/// the line to clear and is said on the next tick after that, still once.
#[test]
fn the_qdrant_offer_waits_for_a_busy_status_line() {
    let (mut app, mut rx, _seen) = shell();
    app.qdrant_offer_check = true;
    app.start();
    let seq = qdrant_info_seq(&mut rx).expect("start asked");

    app.note_below_target("9.9.9");
    let below = app.status.clone().expect("the below-target warning");

    app.update(Action::Reply(qdrant_reply(seq, true)));
    assert_eq!(
        app.status.as_deref(),
        Some(below.as_str()),
        "the warning stays"
    );
    app.update(Action::Tick);
    assert_eq!(app.status.as_deref(), Some(below.as_str()), "still busy");

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(app.status, None, "the key clears the warning");
    app.update(Action::Tick);
    assert_eq!(
        app.status.as_deref(),
        Some(QDRANT_OFFER_NOTICE),
        "then the offer"
    );

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    app.update(Action::Tick);
    app.update(Action::Reply(qdrant_reply(seq, true)));
    assert_eq!(app.status, None, "said once per launch");
}

/// The `seq` of every Qdrant probe on the wire, each the shell's own (MOD-160 D9).
fn probe_seqs(rx: &mut UnboundedReceiver<RequestEnvelope>) -> Vec<u64> {
    let mut found = Vec::new();
    while let Ok(envelope) = rx.try_recv() {
        if matches!(envelope.request, StoreRequest::ProbeQdrant) {
            assert_eq!(envelope.origin, Origin::App, "the shell's own probe");
            found.push(envelope.seq);
        }
    }
    found
}

/// The probe's answer addressed to the shell.
fn probe_reply(seq: u64, check: Option<QdrantCheck>) -> ReplyEnvelope {
    ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply: StoreReply::QdrantProbe(check),
    }
}

/// A shell after `register_all`'s flag and `start`, its launch requests drained.
fn launched() -> (App, UnboundedReceiver<RequestEnvelope>) {
    let (mut app, mut rx, _seen) = shell();
    app.qdrant_offer_check = true;
    app.start();
    assert!(probe_seqs(&mut rx).is_empty(), "start probes nothing yet");
    (app, rx)
}

/// MOD-160 D9, blueprint P-12: the launch probe waits for the store to be online (a probe
/// while `connecting` would resolve nothing), and is sent once per launch, not on every
/// `StoreState` re-read nor after a reconnect.
#[test]
fn the_qdrant_probe_is_sent_once_when_the_store_is_first_online() {
    let (mut app, mut rx) = launched();
    app.update(Action::Reply(store_state("connecting", None)));
    assert!(probe_seqs(&mut rx).is_empty(), "not while connecting");

    app.update(Action::Reply(store_state("online", None)));
    assert_eq!(probe_seqs(&mut rx).len(), 1, "once the store is online");

    for label in ["online", "offline \u{b7} 3s", "online"] {
        app.update(Action::Reply(store_state(label, None)));
    }
    assert!(probe_seqs(&mut rx).is_empty(), "once per launch");
}

/// MOD-160 D9 (P-12, MOD-158 P-6): a shell `register_all` never ran on (every test harness)
/// sends no launch probe.
#[test]
fn no_probe_without_register_all() {
    let (mut app, mut rx, _seen) = shell();
    app.start();
    app.update(Action::Reply(store_state("online", None)));
    assert!(probe_seqs(&mut rx).is_empty(), "{:?}", app.status);
}

/// MOD-160 D9: a warning state is said once on the status line, naming the state and where to
/// look, never its cause's key; it never displaces an earlier notice: it waits for the line to
/// clear, as the old-URL offer does.
#[test]
fn a_warning_is_said_once_and_never_over_an_earlier_notice() {
    let (mut app, mut rx) = launched();
    app.update(Action::Reply(store_state("online", None)));
    let [seq] = probe_seqs(&mut rx)[..] else {
        panic!("one probe")
    };
    let said = "knowledge search unavailable: this box lacks the Qdrant API key \
                    \u{2014} Settings \u{203a} Qdrant";

    app.note_below_target("9.9.9");
    let below = app.status.clone().expect("the below-target warning");
    let check = QdrantCheck::NoKey("qdrant: access refused".to_owned());
    app.update(Action::Reply(probe_reply(seq, Some(check.clone()))));
    assert_eq!(
        app.status.as_deref(),
        Some(below.as_str()),
        "the warning stays"
    );
    app.update(Action::Tick);
    assert_eq!(app.status.as_deref(), Some(below.as_str()), "still busy");

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(app.status, None, "the key clears the warning");
    app.update(Action::Tick);
    assert_eq!(app.status.as_deref(), Some(said), "then the probe's");

    app.on_key(KeyEvent::from(KeyCode::Char('x')));
    app.update(Action::Tick);
    app.update(Action::Reply(probe_reply(seq, Some(check))));
    app.update(Action::Tick);
    assert_eq!(app.status, None, "said once per launch");
}

/// MOD-160 D9: a free status line says the warning at once.
#[test]
fn a_warning_on_a_free_line_is_said_at_once() {
    let (mut app, mut rx) = launched();
    app.update(Action::Reply(store_state("online", None)));
    let [seq] = probe_seqs(&mut rx)[..] else {
        panic!("one probe")
    };
    app.update(Action::Reply(probe_reply(
        seq,
        Some(QdrantCheck::NotConfigured(
            "no Qdrant URL is set".to_owned(),
        )),
    )));
    assert_eq!(
        app.status.as_deref(),
        Some(
            "knowledge search unavailable: no Qdrant is configured \u{2014} Settings \u{203a} \
                 Qdrant"
        )
    );
}

/// MOD-160 R1 (review gate): settings this box cannot read (the `qdrant_url` row, or its
/// keyring) never reached Qdrant, so the notice says so and never calls Qdrant unreachable;
/// the cause stays Settings › Qdrant's row.
#[test]
fn unreadable_settings_are_never_said_unreachable() {
    let (mut app, mut rx) = launched();
    app.update(Action::Reply(store_state("online", None)));
    let [seq] = probe_seqs(&mut rx)[..] else {
        panic!("one probe")
    };
    app.update(Action::Reply(probe_reply(
        seq,
        Some(QdrantCheck::Unreadable(
            "the keyring cannot be read: no Secret Service".to_owned(),
        )),
    )));
    let said = app.status.clone().expect("the notice");
    assert_eq!(
        said,
        "knowledge search unavailable: this box cannot read the Qdrant settings \u{2014} \
             Settings \u{203a} Qdrant"
    );
    assert!(!said.contains("unreachable"), "{said}");
    assert!(
        !said.contains("Secret Service"),
        "the cause is the row's: {said}"
    );
}

/// MOD-160 D9, Q4: a ready Qdrant, a keyless one (an info line, Settings' alone) and nothing
/// probed (offline, no runtime) say nothing at launch.
#[test]
fn ready_keyless_and_nothing_probed_say_nothing() {
    for check in [Some(QdrantCheck::Ready), Some(QdrantCheck::Keyless), None] {
        let (mut app, mut rx) = launched();
        app.update(Action::Reply(store_state("online", None)));
        let [seq] = probe_seqs(&mut rx)[..] else {
            panic!("one probe")
        };
        app.update(Action::Reply(probe_reply(seq, check.clone())));
        app.update(Action::Tick);
        assert_eq!(app.status, None, "{check:?}");
    }
}

/// MOD-4 plan D165: the promotion is asked for on the chat-driving tab's behalf, so its replies
/// land there.
#[test]
fn promote_focuses_the_chat_tab_and_addresses_it() {
    let (mut app, mut rx, _seen) = shell();
    app.replay_tab = Some(Recorder::ID);
    while rx.try_recv().is_ok() {}
    let (run, step) = (RunId::new(), StepId::new());

    app.update(Action::Promote { run, step });
    assert_eq!(app.tabs.active_id(), Some(Recorder::ID));
    let envelope = std::iter::from_fn(|| rx.try_recv().ok())
        .find(|envelope| matches!(envelope.request, StoreRequest::Orch(_)))
        .expect("the promotion is dispatched");
    assert_eq!(envelope.origin, Origin::Tab(Recorder::ID));
    assert!(matches!(
        envelope.request,
        StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
            run: asked,
            step: promoted,
            chat_open: false,
        })) if asked == run && promoted == step
    ));
}

#[test]
fn promote_with_no_chat_tab_says_so() {
    let (mut app, mut rx, _seen) = shell();
    while rx.try_recv().is_ok() {}
    app.update(Action::Promote {
        run: RunId::new(),
        step: StepId::new(),
    });
    assert_eq!(
        app.status.as_deref(),
        Some("no tab can drive a promoted step")
    );
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok())
            .all(|envelope| !matches!(envelope.request, StoreRequest::Orch(_))),
        "nothing is asked for"
    );
}

#[test]
fn an_applied_migration_lands_on_the_status_line() {
    let (mut app, _rx, _seen) = shell();
    app.update(Action::Reply(ReplyEnvelope {
        seq: 0,
        origin: Origin::App,
        reply: StoreReply::MigrationsApplied { applied: 2 },
    }));
    assert_eq!(app.status.as_deref(), Some("applied 2 migrations"));
}

/// MOD-115 M4 D-2: the count reads as a word, never `(s)`.
#[test]
fn one_applied_migration_is_one_migration() {
    let (mut app, _rx, _seen) = shell();
    app.update(Action::Reply(ReplyEnvelope {
        seq: 0,
        origin: Origin::App,
        reply: StoreReply::MigrationsApplied { applied: 1 },
    }));
    assert_eq!(app.status.as_deref(), Some("applied 1 migration"));
}

/// What an [`Asker`] was handed back by the editor.
type Heard = Rc<RefCell<Vec<ExternalEditOutcome>>>;

/// A tab that asks for `$EDITOR` on `e` and remembers every outcome it is handed back
/// (MOD-9 D10, blueprint D26).
struct Asker {
    id: TabId,
    heard: Heard,
}

impl Asker {
    fn new(id: &'static str) -> (Self, Heard) {
        let heard = Heard::default();
        let asker = Self {
            id: TabId(id),
            heard: Rc::clone(&heard),
        };
        (asker, heard)
    }
}

/// The edit every [`Asker`] and [`Popup`] asks for.
fn asked() -> ExternalEdit {
    ExternalEdit {
        text: "body\n".to_owned(),
        stem: "implement".to_owned(),
    }
}

impl Tab for Asker {
    fn id(&self) -> TabId {
        self.id
    }
    fn title(&self) -> &str {
        self.id.0
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if key.code == KeyCode::Char('e') {
            ctx.emit(Action::EditExternally(asked()));
            return Handled::Consumed;
        }
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn on_external_edit(&mut self, outcome: ExternalEditOutcome, ctx: &mut Ctx<'_>) {
        self.heard.borrow_mut().push(outcome);
        // Emitted from the callback, so the test sees that `finish_external_edit` drains.
        ctx.emit(Action::Error(format!("{} heard back", self.id)));
    }
}

/// An overlay that asks for `$EDITOR` on `e`: only a tab may (D10).
struct Popup;

impl Popup {
    const ID: OverlayId = OverlayId("popup");
}

impl Overlay for Popup {
    fn id(&self) -> OverlayId {
        Self::ID
    }
    fn title(&self) -> &str {
        "Popup"
    }
    fn is_modal(&self) -> bool {
        true
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_key(&mut self, _key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        ctx.emit(Action::EditExternally(asked()));
        Handled::Consumed
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
}

#[test]
fn an_external_edit_from_a_tab_is_held_for_the_loop() {
    let (mut app, _rx, _seen) = shell();
    let (asker, heard) = Asker::new("asker");
    app.register_tab(Box::new(asker));
    app.update(Action::Tab(TabAction::Focus(TabId("asker"))));
    app.dirty = false;

    app.on_key(KeyEvent::from(KeyCode::Char('e')));
    assert!(app.dirty);
    assert_eq!(app.status, None);
    assert_eq!(
        app.take_external_edit(),
        Some((TabId("asker"), asked())),
        "stamped with the emitting tab"
    );
    assert_eq!(app.take_external_edit(), None, "taken once");
    assert!(heard.borrow().is_empty(), "nothing ran yet");
}

#[test]
fn an_external_edit_from_an_overlay_is_refused_on_the_status_line() {
    let (mut app, _rx, _seen) = shell();
    app.push_overlay(Box::new(Popup));

    app.on_key(KeyEvent::from(KeyCode::Char('e')));
    assert_eq!(app.status.as_deref(), Some(EDITOR_NEEDS_A_TAB));
    assert_eq!(app.take_external_edit(), None);

    // The unstamped path: the shell itself (`Origin::App`).
    app.status = None;
    app.update(Action::EditExternally(asked()));
    assert_eq!(app.status.as_deref(), Some(EDITOR_NEEDS_A_TAB));
    assert_eq!(app.take_external_edit(), None);
}

#[test]
fn finish_external_edit_reaches_only_the_asking_tab() {
    let (mut app, _rx, _seen) = shell();
    let (first, first_heard) = Asker::new("first");
    let (second, second_heard) = Asker::new("second");
    app.register_tab(Box::new(first));
    app.register_tab(Box::new(second));
    app.dirty = false;

    let outcome = ExternalEditOutcome::Edited("new body\n".to_owned());
    app.finish_external_edit(TabId("second"), outcome.clone());
    assert_eq!(*second_heard.borrow(), vec![outcome]);
    assert!(first_heard.borrow().is_empty());
    assert_eq!(
        app.status.as_deref(),
        Some("second heard back"),
        "what the tab emitted was drained"
    );
    assert!(app.dirty);

    // A tab that is no longer registered: the outcome is dropped, nobody else hears it.
    app.finish_external_edit(
        TabId("gone"),
        ExternalEditOutcome::Unchanged { quick: false },
    );
    assert_eq!(first_heard.borrow().len(), 0);
    assert_eq!(second_heard.borrow().len(), 1);
}

/// MOD-7 D13, blueprint D25: the registration probe answers at `UNSOLICITED`, which the
/// freshness gate drops, so the report is rendered above it, and no view sees the reply.
#[test]
fn a_box_probed_reply_lands_on_the_status_line_whatever_its_seq() {
    let (mut app, _rx, seen) = shell();
    let report = crate::agent_worker::BoxProbeReport {
        tools: 3,
        probed_tags: vec!["rust".to_owned()],
        ..Default::default()
    };
    app.update(Action::Reply(ReplyEnvelope {
        seq: UNSOLICITED,
        origin: Origin::App,
        reply: StoreReply::BoxProbed(report.clone()),
    }));
    assert_eq!(app.status, Some(report.status_line()));
    assert!(seen.borrow().is_empty(), "no tab saw it");
}

/// What an [`Asking`] overlay was handed.
type Answers = Rc<RefCell<Vec<StoreReply>>>;

/// An overlay that asks for `Workspaces` on `s` and never on open, so a reopened one has no
/// request of its own to overwrite the staleness entry with (MOD-64 D240, blueprint F8).
struct Asking {
    seen: Answers,
}

impl Asking {
    const ID: OverlayId = OverlayId("asking");
}

impl Overlay for Asking {
    fn id(&self) -> OverlayId {
        Self::ID
    }
    fn title(&self) -> &str {
        "Asking"
    }
    fn is_modal(&self) -> bool {
        true
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if key.code == KeyCode::Char('s') {
            ctx.request(StoreRequest::Workspaces);
            return Handled::Consumed;
        }
        Handled::Pass
    }
    fn on_reply(&mut self, reply: &StoreReply, _ctx: &mut Ctx<'_>) {
        self.seen.borrow_mut().push(reply.clone());
    }
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
}

/// A shell with [`Asking`] registered, and what every instance of it is handed.
fn asking_shell() -> (App, UnboundedReceiver<RequestEnvelope>, Answers) {
    let (mut app, rx, _seen) = shell();
    let answers = Answers::default();
    let shared = Rc::clone(&answers);
    app.overlay_factories.register(Asking::ID, move || {
        Box::new(Asking {
            seen: Rc::clone(&shared),
        })
    });
    (app, rx, answers)
}

/// Opens [`Asking`], presses `s` and answers the `seq` of the `Workspaces` it sent.
fn open_and_ask(app: &mut App, rx: &mut UnboundedReceiver<RequestEnvelope>) -> u64 {
    app.update(Action::Overlay(OverlayAction::Open(Asking::ID)));
    app.on_key(KeyEvent::from(KeyCode::Char('s')));
    std::iter::from_fn(|| rx.try_recv().ok())
        .find(|envelope| {
            envelope.origin == Origin::Overlay(Asking::ID)
                && matches!(envelope.request, StoreRequest::Workspaces)
        })
        .expect("the overlay asked")
        .seq
}

/// The `Workspaces` answer to `seq`, addressed to [`Asking`].
fn answer(seq: u64) -> Action {
    Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::Overlay(Asking::ID),
        reply: StoreReply::Workspaces(Vec::new()),
    })
}

/// MOD-64 D240: `latest` is keyed by origin, so without the fix a reopened overlay under the
/// same id takes the answer to a request its closed predecessor made.
#[test]
fn a_reply_to_a_closed_overlay_never_reaches_the_next_one() {
    let (mut app, mut rx, answers) = asking_shell();
    let seq = open_and_ask(&mut app, &mut rx);

    app.update(Action::Overlay(OverlayAction::Close));
    app.update(Action::Overlay(OverlayAction::Open(Asking::ID)));
    app.update(answer(seq));
    assert!(
        answers.borrow().is_empty(),
        "the reopened overlay never asked"
    );
}

#[test]
fn close_all_and_a_scope_change_forget_an_overlays_requests_too() {
    let (mut app, mut rx, answers) = asking_shell();

    let seq = open_and_ask(&mut app, &mut rx);
    app.update(Action::Overlay(OverlayAction::CloseAll));
    app.update(Action::Overlay(OverlayAction::Open(Asking::ID)));
    app.update(answer(seq));
    assert!(answers.borrow().is_empty(), "CloseAll forgets");

    app.update(Action::Overlay(OverlayAction::CloseAll));
    let seq = open_and_ask(&mut app, &mut rx);
    app.update(Action::SetScope {
        workspace: workspace("Platform"),
    });
    app.update(Action::Overlay(OverlayAction::Open(Asking::ID)));
    app.update(answer(seq));
    assert!(answers.borrow().is_empty(), "a scope change forgets");
}

#[test]
fn closing_the_top_overlay_keeps_the_one_below_fresh() {
    let (mut app, mut rx, answers) = asking_shell();
    let seq = open_and_ask(&mut app, &mut rx);
    app.push_overlay(Box::new(Popup));

    app.update(Action::Overlay(OverlayAction::Close));
    app.update(answer(seq));
    let delivered = matches!(
        answers.borrow().as_slice(),
        [StoreReply::Workspaces(listed)] if listed.is_empty()
    );
    assert!(delivered, "the overlay below still waits for its answer");
}

/// What a [`Revealer`] was handed.
type Revealed = Rc<RefCell<Vec<RevealTarget>>>;

/// A tab that reveals items: it records the target and asks for `Items`, as the Backlog does
/// for an item it has not loaded (MOD-64 D235). It asks for nothing on activation, so the
/// `Items` on the wire is the reveal's.
struct Revealer {
    revealed: Revealed,
}

impl Revealer {
    const ID: TabId = TabId("revealer");
}

impl Tab for Revealer {
    fn id(&self) -> TabId {
        Self::ID
    }
    fn title(&self) -> &str {
        "Revealer"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn reveal(&mut self, target: &RevealTarget, ctx: &mut Ctx<'_>) -> bool {
        self.revealed.borrow_mut().push(target.clone());
        ctx.request(StoreRequest::Items {
            scope: ctx.scope.clone(),
            filter: ItemFilter::default(),
            ready_here: false,
        });
        true
    }
}

/// A shell whose recorder tab is active, with a [`Revealer`] registered after it and named as
/// the tab that reveals items.
fn revealing_shell() -> (App, UnboundedReceiver<RequestEnvelope>, Revealed) {
    let (mut app, mut rx, _seen) = shell();
    let revealed = Revealed::default();
    app.register_tab(Box::new(Revealer {
        revealed: Rc::clone(&revealed),
    }));
    app.reveal_tabs = vec![(RevealKind::Item, Revealer::ID)];
    while rx.try_recv().is_ok() {}
    assert_eq!(app.tabs.active_id(), Some(Recorder::ID));
    (app, rx, revealed)
}

#[test]
fn reveal_focuses_the_registered_tab_and_hands_it_the_target() {
    let (mut app, mut rx, revealed) = revealing_shell();
    let target = RevealTarget::Item {
        id: ItemId::new(),
        key: "FEAT-1".to_owned(),
    };

    app.update(Action::Reveal(target.clone()));
    assert_eq!(app.tabs.active_id(), Some(Revealer::ID));
    assert_eq!(*revealed.borrow(), vec![target]);
    let asked = std::iter::from_fn(|| rx.try_recv().ok())
        .find(|envelope| matches!(envelope.request, StoreRequest::Items { .. }))
        .expect("what the tab emitted was drained");
    assert_eq!(asked.origin, Origin::Tab(Revealer::ID));
}

/// A tab whose `reveal` moves its cursor to the target's key, and whose location is that
/// cursor (MOD-118 M1 D9).
struct Jumper {
    cursor: String,
}

impl Jumper {
    const ID: TabId = TabId("jumper");
}

impl Tab for Jumper {
    fn id(&self) -> TabId {
        Self::ID
    }
    fn title(&self) -> &str {
        "Jumper"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn location(&self) -> crate::ui::shell::TabLoc {
        crate::ui::shell::TabLoc {
            cursor: Some(self.cursor.clone()),
            ..crate::ui::shell::TabLoc::default()
        }
    }
    fn restore(&mut self, loc: &crate::ui::shell::TabLoc, _ctx: &mut Ctx<'_>) -> bool {
        self.cursor = loc.cursor.clone().unwrap_or_default();
        true
    }
    fn reveal(&mut self, target: &RevealTarget, _ctx: &mut Ctx<'_>) -> bool {
        if let RevealTarget::Item { key, .. } = target {
            self.cursor.clone_from(key);
        }
        true
    }
}

/// A shell whose only tab is a [`Jumper`] on `FEAT-1`, revealing items.
fn jumping_shell() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(Jumper {
        cursor: "FEAT-1".to_owned(),
    }));
    app.reveal_tabs = vec![(RevealKind::Item, Jumper::ID)];
    app
}

fn reveal_item(key: &str) -> Action {
    Action::Reveal(RevealTarget::Item {
        id: ItemId::new(),
        key: key.to_owned(),
    })
}

/// MOD-118 M1 D9 (R-TUI-13: every jump): a reveal that only moves the tab's cursor is a
/// history place, and back returns to the cursor it left.
#[test]
fn a_reveal_that_moves_the_cursor_is_a_history_place() {
    let mut app = jumping_shell();
    let cursor = |app: &App| app.here().and_then(|loc| loc.at.cursor);

    app.update(reveal_item("FEAT-2"));
    assert_eq!(cursor(&app).as_deref(), Some("FEAT-2"));
    assert_eq!(
        app.history
            .peek_back()
            .and_then(|loc| loc.at.cursor.as_deref()),
        Some("FEAT-1"),
        "the place the jump left"
    );

    app.update(Action::History(HistoryAction::Back));
    assert_eq!(cursor(&app).as_deref(), Some("FEAT-1"), "back restores it");
    assert!(app.history.can_forward());
}

#[test]
fn a_reveal_that_lands_where_it_was_records_nothing() {
    let mut app = jumping_shell();

    app.update(reveal_item("FEAT-1"));

    assert_eq!(
        app.here().and_then(|loc| loc.at.cursor).as_deref(),
        Some("FEAT-1")
    );
    assert!(app.history.peek_back().is_none(), "no place was recorded");
}

#[test]
fn a_reveal_kind_no_tab_is_registered_for_does_nothing() {
    let (mut app, mut rx, revealed) = revealing_shell();

    app.update(Action::Reveal(RevealTarget::Requirement {
        id: htui_core::model::RequirementId::new(),
        key: "R-STO-1".to_owned(),
    }));
    assert_eq!(app.tabs.active_id(), Some(Recorder::ID));
    assert_eq!(app.status, None);
    assert!(revealed.borrow().is_empty());
    assert!(rx.try_recv().is_err(), "nothing is asked for");
}

// ---- MOD-71: the mouse seam (plan D1, D4) ------------------------------------------------

/// What a [`Pointer`] was offered.
type Pointed = Rc<RefCell<Vec<MouseEventKind>>>;

/// A tab that wants the mouse while `wants` is set, answers `answer`, and logs every mouse
/// event it is offered (MOD-71 D4).
#[derive(Debug)]
struct Pointer {
    wants: Rc<Cell<bool>>,
    answer: Handled,
    seen: Pointed,
    /// How many times it was told capture went off (MOD-74 D1).
    lost: Lost,
}

/// How many capture losses a [`Pointer`] was told of (MOD-74 D1).
type Lost = Rc<Cell<usize>>;

impl Tab for Pointer {
    fn id(&self) -> TabId {
        TabId("pointer")
    }
    fn title(&self) -> &str {
        "Pointer"
    }
    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }
    fn on_scope_change(&mut self, _scope: &Scope) {}
    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }
    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}
    fn render(&self, _frame: &mut Frame<'_>, _area: Rect, _ctx: &Ctx<'_>) {}
    fn wants_mouse(&self) -> bool {
        self.wants.get()
    }
    fn on_mouse(&mut self, mouse: MouseEvent, _ctx: &mut Ctx<'_>) -> Handled {
        self.seen.borrow_mut().push(mouse.kind);
        self.answer
    }
    fn on_mouse_lost(&mut self) {
        self.lost.set(self.lost.get() + 1);
    }
}

/// A shell whose only tab is a [`Pointer`], `dirty` cleared.
fn pointing(
    wants: bool,
    answer: Handled,
) -> (
    App,
    UnboundedReceiver<RequestEnvelope>,
    Rc<Cell<bool>>,
    Pointed,
    Lost,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    let wants = Rc::new(Cell::new(wants));
    let seen = Pointed::default();
    let lost = Lost::default();
    app.register_tab(Box::new(Pointer {
        wants: Rc::clone(&wants),
        answer,
        seen: Rc::clone(&seen),
        lost: Rc::clone(&lost),
    }));
    app.dirty = false;
    (app, rx, wants, seen, lost)
}

/// `kind` at a fixed cell, no modifier.
fn at(kind: MouseEventKind) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: 3,
        row: 4,
        modifiers: KeyModifiers::NONE,
    })
}

/// MOD-71 D1: every single-pane view the shell starts with keeps the terminal's own text
/// selection; MOD-115 M2 MD8 (T7): a tab with a list and a detail takes the mouse for pane
/// focus and seams.
#[test]
fn only_a_list_and_detail_tab_wants_the_mouse_at_start_up() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    crate::app::register_all(&mut app);
    assert!(!app.tabs.is_empty());
    for i in 0..app.tabs.len() {
        assert!(app.tabs.select(i));
        let split = app
            .tabs
            .active()
            .is_some_and(|tab| matches!(tab.panes(), crate::ui::shell::Panes::ListDetail(_)));
        assert_eq!(app.wants_mouse(), split, "{:?}", app.tabs.active_id());
    }
}

/// MOD-71 D4: an event queued before capture went off reaches nobody and costs nothing.
#[test]
fn a_mouse_event_nobody_wants_changes_nothing() {
    let (mut app, _rx, _wants, seen, _lost) = pointing(false, Handled::Consumed);
    app.status = Some("boom".into());
    app.on_terminal_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert!(seen.borrow().is_empty());
    assert!(!app.dirty);
    assert_eq!(app.status.as_deref(), Some("boom"));
}

/// MOD-71 D4, blueprint H-5: capture is any-motion, so a pointer crossing the canvas must not
/// redraw once per cell; the horizontal wheel has no meaning here either.
#[test]
fn motion_and_the_horizontal_wheel_never_reach_a_tab_or_redraw() {
    let (mut app, _rx, _wants, seen, _lost) = pointing(true, Handled::Consumed);
    for kind in [
        MouseEventKind::Moved,
        MouseEventKind::ScrollLeft,
        MouseEventKind::ScrollRight,
    ] {
        app.on_terminal_event(at(kind));
    }
    assert!(seen.borrow().is_empty());
    assert!(!app.dirty);
}

/// MOD-71 D4, blueprint E8: a consumed event redraws and, like a key, clears the status line.
#[test]
fn a_consumed_mouse_event_redraws_and_clears_the_status_line() {
    let (mut app, _rx, _wants, seen, _lost) = pointing(true, Handled::Consumed);
    app.status = Some("boom".into());
    app.on_terminal_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert_eq!(
        *seen.borrow(),
        vec![MouseEventKind::Down(MouseButton::Left)]
    );
    assert!(app.dirty);
    assert_eq!(app.status, None);
}

/// MOD-71 D4, blueprint E8: an event the tab passed did nothing, so it neither redraws nor
/// wipes an error nobody acted on.
#[test]
fn a_passed_mouse_event_keeps_the_status_line_and_does_not_redraw() {
    let (mut app, _rx, _wants, seen, _lost) = pointing(true, Handled::Pass);
    app.status = Some("boom".into());
    app.on_terminal_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert_eq!(
        *seen.borrow(),
        vec![MouseEventKind::Down(MouseButton::Left)]
    );
    assert!(!app.dirty);
    assert_eq!(app.status.as_deref(), Some("boom"));
}

/// MOD-71 D1, blueprint E7: an overlay and the `?` box both draw over the tab, so either one
/// takes the mouse away from it.
#[test]
fn an_overlay_or_the_help_box_takes_the_mouse_away() {
    let (mut app, _rx, _wants, seen, _lost) = pointing(true, Handled::Consumed);
    assert!(app.wants_mouse(), "the tab wants it with nothing over it");
    app.push_overlay(Box::new(Popup));
    app.dirty = false;
    assert!(!app.wants_mouse());
    app.on_terminal_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert!(seen.borrow().is_empty());
    assert!(!app.dirty);

    let (mut app, _rx, _wants, seen, _lost) = pointing(true, Handled::Consumed);
    app.help_visible = true;
    assert!(!app.wants_mouse());
    app.on_terminal_event(at(MouseEventKind::Down(MouseButton::Left)));
    assert!(seen.borrow().is_empty());
    assert!(!app.dirty);
}

// ---- MOD-74: a lost capture (plan D1, D2) -----------------------------------------------

/// MOD-74 D1: only an on-to-off edge tells the tabs; off staying off and on staying on never
/// do.
#[test]
fn only_an_on_to_off_edge_is_a_lost_capture() {
    let (mut app, _rx, wants, _seen, lost) = pointing(false, Handled::Consumed);
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 0, "off to off");
    wants.set(true);
    assert!(app.mouse_capture());
    assert!(app.mouse_capture());
    assert_eq!(lost.get(), 0, "off to on, on to on");
    wants.set(false);
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 1, "on to off");
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 1, "off stays off");
}

/// MOD-74 D1: an overlay or the `?` box opening over a tab that held capture is a loss.
#[test]
fn an_overlay_or_the_help_box_opening_is_a_lost_capture() {
    let (mut app, _rx, _wants, _seen, lost) = pointing(true, Handled::Consumed);
    assert!(app.mouse_capture());
    app.push_overlay(Box::new(Popup));
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 1, "the overlay");

    let (mut app, _rx, _wants, _seen, lost) = pointing(true, Handled::Consumed);
    assert!(app.mouse_capture());
    app.help_visible = true;
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 1, "the help box");
}

/// MOD-74 D1: after a tab switch the tab holding the gesture is no longer the active one, and
/// it is still told.
#[test]
fn a_tab_switch_tells_the_tab_it_left() {
    let (mut app, _rx, _wants, _seen, lost) = pointing(true, Handled::Consumed);
    let (asker, _heard) = Asker::new("asker");
    app.register_tab(Box::new(asker));
    assert_eq!(app.tabs.active_id(), Some(TabId("pointer")));
    assert!(app.mouse_capture());
    app.update(Action::Tab(TabAction::Focus(TabId("asker"))));
    assert_eq!(app.tabs.active_id(), Some(TabId("asker")));
    assert!(!app.mouse_capture());
    assert_eq!(lost.get(), 1, "the inactive pointer is told");
}

/// MOD-74 D2: `Suspend::leave` turns capture off without the app knowing, so an editor
/// handoff under capture is a loss, and the next `mouse_capture` turns it back on with no
/// second broadcast.
#[test]
fn an_editor_handoff_under_capture_is_a_lost_capture() {
    let (mut app, _rx, _wants, _seen, lost) = pointing(true, Handled::Consumed);
    assert!(app.mouse_capture());
    app.pending_edit = Some((TabId("pointer"), asked()));
    assert!(app.take_external_edit().is_some());
    assert_eq!(lost.get(), 1, "the handoff is a loss");
    assert!(!app.mouse, "the editor's `leave` turns capture off");
    assert!(app.mouse_capture(), "back from the editor, on again");
    assert_eq!(lost.get(), 1, "with no second broadcast");
    assert!(app.take_external_edit().is_none());
    assert_eq!(lost.get(), 1, "nothing pending is no handoff");

    let (mut app, _rx, _wants, _seen, lost) = pointing(true, Handled::Consumed);
    app.pending_edit = Some((TabId("pointer"), asked()));
    assert!(app.take_external_edit().is_some());
    assert_eq!(lost.get(), 0, "capture never applied: nothing to lose");
}

/// The text a memory store holds.
fn stored(store: &crate::ui::state_file::UiStore) -> Option<String> {
    let crate::ui::state_file::UiStore::Memory(text) = store else {
        panic!("a memory store");
    };
    text.lock().expect("unpoisoned").clone()
}

/// MOD-122 D5: a logging setting applies through the control and is saved in
/// `ui-state.toml` beside what was there; nothing else moves.
#[test]
fn a_logging_action_applies_and_saves() {
    use crate::app::LoggingAction;
    use crate::logging::LoggingPrefs;
    use crate::ui::shell::{ListSize, TabLayout};
    use crate::ui::state_file::UiStore;

    let (mut app, _rx, _seen) = shell();
    let store = UiStore::memory();
    app.ui_store = store.clone();
    let layout = TabLayout {
        list: ListSize::Percent(55),
        ..TabLayout::DEFAULT
    };
    app.ui.layouts.insert("backlog".to_owned(), layout);

    app.update(Action::Logging(LoggingAction::Filter("debug".to_owned())));
    assert_eq!(app.status, None);
    assert_eq!(app.logging.control().state().filter, "debug");
    let saved = store.load().state;
    assert_eq!(
        saved.logging,
        Some(LoggingPrefs {
            filter: Some("debug".to_owned()),
            file: None,
        })
    );
    assert_eq!(saved.layouts.get("backlog"), Some(&layout));

    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("htui.log");
    app.update(Action::Logging(LoggingAction::File(Some(file.clone()))));
    assert_eq!(
        app.logging.control().state().file.as_deref(),
        Some(file.as_path())
    );
    assert_eq!(
        store.load().state.logging,
        Some(LoggingPrefs {
            filter: Some("debug".to_owned()),
            file: Some(file),
        })
    );

    app.update(Action::Logging(LoggingAction::File(None)));
    assert_eq!(app.logging.control().state().file, None);
    let saved = store.load().state;
    assert_eq!(
        saved.logging,
        Some(LoggingPrefs {
            filter: Some("debug".to_owned()),
            file: None,
        })
    );
    assert_eq!(saved.layouts.get("backlog"), Some(&layout));
}

/// MOD-122 D5: a setting that cannot apply says why on the status line; nothing changes and
/// nothing is saved.
#[test]
fn a_refused_logging_action_says_why_and_saves_nothing() {
    use crate::app::LoggingAction;
    use crate::ui::state_file::UiStore;

    let (mut app, _rx, _seen) = shell();
    let store = UiStore::memory();
    app.ui_store = store.clone();
    let dir = tempfile::tempdir().expect("a temp dir");

    app.update(Action::Logging(LoggingAction::File(Some(
        dir.path().to_path_buf(),
    ))));
    let status = app.status.clone().expect("the refusal is said");
    assert!(
        status.contains(&dir.path().display().to_string()),
        "{status}"
    );
    assert_eq!(app.logging.control().state().file, None);
    assert_eq!(stored(&store), None, "nothing is saved");

    app.update(Action::Logging(LoggingAction::Filter("htui=[".to_owned())));
    let status = app.status.clone().expect("the refusal is said");
    assert!(
        status.starts_with("`htui=[` is not a log filter: "),
        "{status}"
    );
    assert_eq!(app.logging.control().state().filter, "info");
    assert_eq!(stored(&store), None, "nothing is saved");
    assert_eq!(app.ui.logging, None);
}
