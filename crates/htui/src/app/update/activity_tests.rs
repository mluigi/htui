//! The `activity_tests` module of `update`.
#![cfg(test)]

use htui_core::fixtures::{demo_at, ids};
use htui_core::model::activity::{ActivityEvent, ActivityKind, ActivityPage};
use tokio::sync::mpsc::{self, UnboundedReceiver};

use super::{SWEEP_TICKS, TICKS_PER_REFRESH};
use crate::app::Action;
use crate::app::state::App;
use crate::app::state::shell_tests::{SPLIT, SPLIT_LAYOUT, SplitTab};
use crate::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};
use crate::ui::shell::{Preset, TabLayout};

/// A shell whose one list + detail tab is laid out in `preset`, and the worker's inbox.
fn shell(preset: Preset) -> (App, UnboundedReceiver<RequestEnvelope>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.register_tab(Box::new(SplitTab::new(SPLIT, "Backlog")));
    app.ui.layouts.insert(
        SPLIT.0.to_owned(),
        TabLayout {
            preset,
            ..SPLIT_LAYOUT
        },
    );
    (app, rx)
}

/// Everything sent since the last look.
fn sent(rx: &mut UnboundedReceiver<RequestEnvelope>) -> Vec<RequestEnvelope> {
    let mut out = Vec::new();
    while let Ok(envelope) = rx.try_recv() {
        out.push(envelope);
    }
    out
}

/// The activity reads among `sent`: their `seq` and cursor.
fn reads(sent: &[RequestEnvelope]) -> Vec<(u64, Option<i64>)> {
    sent.iter()
        .filter_map(|envelope| match envelope.request {
            StoreRequest::Activity { after } => {
                assert_eq!(envelope.origin, Origin::App, "the shell's own read");
                Some((envelope.seq, after))
            }
            _ => None,
        })
        .collect()
}

/// How many sweeps are among `sent`.
fn sweeps(sent: &[RequestEnvelope]) -> usize {
    sent.iter()
        .filter(|envelope| matches!(envelope.request, StoreRequest::SweepRetention))
        .count()
}

/// One shell refresh.
fn refresh(app: &mut App) {
    for _ in 0..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
}

/// Event `id`: a gate on htui `ANA-2` in Platform.
fn event(id: i64) -> ActivityEvent {
    ActivityEvent {
        id,
        at: demo_at(0, 0),
        kind: ActivityKind::Gate,
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: Some(ids::PROJECT_HTUI),
        project_slug: "htui".to_owned(),
        item: Some(ids::HTUI_ANA_2),
        item_key: Some("ANA-2".to_owned()),
        run: Some(ids::RUN_1),
        chat: false,
        step: Some(ids::STEP_PLAN),
        step_name: Some("plan".to_owned()),
        permission: None,
        text: String::new(),
    }
}

/// The shell's reply to read `seq`.
fn reply(seq: u64, reply: StoreReply) -> Action {
    Action::Reply(ReplyEnvelope {
        seq,
        origin: Origin::App,
        reply,
    })
}

/// A page holding `events`, none pinned.
fn page(events: Vec<ActivityEvent>) -> StoreReply {
    StoreReply::Activity {
        page: ActivityPage {
            events,
            pinned: Vec::new(),
        },
        workspaces: Vec::new(),
    }
}

/// D8: shown, the pane is read on the refresh tick, the newest page first, then from the
/// highest id held minus the overlap; never a second read while one is out.
#[test]
fn the_shown_activity_pane_is_read_on_the_refresh_tick_one_read_at_a_time() {
    let (mut app, mut rx) = shell(Preset::IdeActivity);
    let _ = sent(&mut rx);
    refresh(&mut app);
    let first = reads(&sent(&mut rx));
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].1, None, "the first read takes the newest page");

    refresh(&mut app);
    assert!(
        reads(&sent(&mut rx)).is_empty(),
        "one read in flight at most"
    );

    app.update(reply(first[0].0, page(vec![event(300), event(299)])));
    assert_eq!(app.activity.rows(&app.scope).len(), 2);
    refresh(&mut app);
    let next = reads(&sent(&mut rx));
    assert_eq!(next.len(), 1, "{next:?}");
    assert_eq!(next[0].1, Some(100), "max id minus the overlap");
}

/// D8, F9: a refused read says nothing on the status line, keeps the rows, and lets the next
/// read go.
#[test]
fn a_refused_read_says_nothing_and_keeps_the_rows() {
    let (mut app, mut rx) = shell(Preset::IdeActivity);
    refresh(&mut app);
    let (seq, _) = reads(&sent(&mut rx))[0];
    app.update(reply(seq, page(vec![event(7)])));

    refresh(&mut app);
    let (seq, _) = reads(&sent(&mut rx))[0];
    app.update(reply(
        seq,
        StoreReply::Failed {
            request: "activity",
            message: "the database is down".to_owned(),
        },
    ));
    assert_eq!(app.status, None, "absorbed");
    assert_eq!(app.activity.rows(&app.scope).len(), 1, "the rows stay");

    refresh(&mut app);
    assert_eq!(reads(&sent(&mut rx)).len(), 1, "the next read goes");
}

/// D8: a hidden pane is not read; a layout that shows it reads at once, before any tick.
#[test]
fn a_hidden_pane_is_not_read_and_showing_it_reads_at_once() {
    let (mut app, mut rx) = shell(Preset::Ide);
    refresh(&mut app);
    assert!(reads(&sent(&mut rx)).is_empty(), "hidden: no read");

    app.update(Action::Layout(crate::app::LayoutAction::NextPreset));
    let layout = app.layout_of(app.tabs.active().expect("a tab"));
    assert_eq!(layout.map(|l| l.preset), Some(Preset::IdeActivity));
    assert_eq!(reads(&sent(&mut rx)).len(), 1, "read at once");
}

/// D6, F10: the retention sweep goes on the first refresh tick, shown pane or not, then not
/// again before `SWEEP_TICKS` more ticks; its answer and its refusal say nothing. Review M2:
/// not while the store is still connecting (or down): the first sweep goes on the first
/// refresh after it is up.
#[test]
fn the_sweep_goes_on_the_first_refresh_once_up_and_then_hourly() {
    let (mut app, mut rx) = shell(Preset::Ide);
    app.top_bar.store = "connecting".to_owned();
    refresh(&mut app);
    assert_eq!(sweeps(&sent(&mut rx)), 0, "not to a store still connecting");
    app.top_bar.store = "offline \u{b7} 3m".to_owned();
    refresh(&mut app);
    assert_eq!(sweeps(&sent(&mut rx)), 0, "nor to one that is down");

    app.top_bar.store = "online".to_owned();
    for _ in 1..TICKS_PER_REFRESH {
        app.update(Action::Tick);
    }
    assert_eq!(sweeps(&sent(&mut rx)), 0, "not before the next refresh");
    app.update(Action::Tick);
    let first = sent(&mut rx);
    assert_eq!(sweeps(&first), 1, "the first refresh once up sweeps");
    let seq = first
        .iter()
        .find(|envelope| matches!(envelope.request, StoreRequest::SweepRetention))
        .map(|envelope| envelope.seq)
        .expect("the sweep");
    app.update(reply(seq, StoreReply::RetentionSwept(3)));
    assert_eq!(app.status, None);

    for _ in 1..SWEEP_TICKS {
        app.update(Action::Tick);
    }
    assert_eq!(sweeps(&sent(&mut rx)), 0, "not again within the hour");
    app.update(Action::Tick);
    let again = sent(&mut rx);
    assert_eq!(sweeps(&again), 1, "an hour on, again");
    let seq = again
        .iter()
        .find(|envelope| matches!(envelope.request, StoreRequest::SweepRetention))
        .map(|envelope| envelope.seq)
        .expect("the sweep");
    app.update(reply(
        seq,
        StoreReply::Failed {
            request: "sweep_retention",
            message: "the database is down".to_owned(),
        },
    ));
    assert_eq!(app.status, None, "a refused sweep is absorbed");
}

/// Review M2: the in-memory store is up from the start, so it is swept on the first refresh.
#[test]
fn a_memory_store_is_swept_on_the_first_refresh() {
    let (mut app, mut rx) = shell(Preset::Ide);
    app.top_bar.store = "memory".to_owned();
    refresh(&mut app);
    assert_eq!(sweeps(&sent(&mut rx)), 1);
}

/// Review L6 (D9): `Enter` on another workspace's row while an in-pane editor is open is
/// refused: the status line says why, and neither the scope nor the tab moves.
#[test]
fn enter_on_another_workspaces_row_under_an_open_editor_is_refused() {
    use htui_core::model::WorkspaceSummary;

    use crate::editor::pane::PaneChild;
    use crate::editor::{EditorCommand, ExternalEdit};
    use crate::keys::Act;

    /// A child that does nothing: the editor only has to be open.
    #[derive(Debug)]
    struct Idle;
    impl PaneChild for Idle {
        fn write(&mut self, _bytes: &[u8]) {}
        fn resize(&mut self, _size: crate::editor::pane::PaneSize) {}
        fn kill(&mut self) {}
    }

    let (mut app, _rx) = shell(Preset::IdeActivity);
    // The shell starts on no workspace, so Platform's row is another workspace's.
    let platform = WorkspaceSummary {
        workspace_id: ids::WORKSPACE_PLATFORM,
        slug: "platform".to_owned(),
        name: "Platform".to_owned(),
        projects: Vec::new(),
    };
    app.activity.merge(
        ActivityPage {
            events: vec![event(1)],
            pinned: Vec::new(),
        },
        vec![platform],
    );
    app.open_editor(
        SPLIT,
        &ExternalEdit {
            text: "body\n".to_owned(),
            stem: "implement".to_owned(),
        },
        EditorCommand::resolve(|key| (key == "VISUAL").then(|| "nvim".to_owned())),
        |_id, _command, _size| Ok(Box::new(Idle) as Box<dyn PaneChild>),
    );
    assert!(app.editor.is_some(), "the editor is open");
    let (scope, tab) = (app.scope.clone(), app.tabs.active_id());

    let jump = app
        .activity
        .on_act(Act::ActivityOpen, &app.scope)
        .expect("Enter on the row jumps");
    app.activity_jump(jump);
    let refusal = app.editor_steer_refusal().expect("an editor is open");
    assert_eq!(app.status.as_deref(), Some(refusal.as_str()));
    assert!(refusal.contains("finish or abort it first"), "{refusal}");
    assert_eq!(app.scope, scope, "the scope does not move");
    assert_eq!(app.tabs.active_id(), tab, "nor the tab");
}

/// Review L6 (D9): `Enter` on a row whose item went says `<KEY> was deleted` and moves
/// nothing.
#[test]
fn enter_on_a_deleted_items_row_says_so_and_moves_nothing() {
    use crate::keys::Act;

    let (mut app, _rx) = shell(Preset::IdeActivity);
    let gone = ActivityEvent {
        item: None,
        ..event(1)
    };
    app.activity.merge(
        ActivityPage {
            events: vec![gone],
            pinned: Vec::new(),
        },
        Vec::new(),
    );
    let (scope, tab) = (app.scope.clone(), app.tabs.active_id());
    let jump = app
        .activity
        .on_act(Act::ActivityOpen, &app.scope)
        .expect("Enter on the row jumps");
    app.activity_jump(jump);
    assert_eq!(app.status.as_deref(), Some("ANA-2 was deleted"));
    assert_eq!(app.scope, scope);
    assert_eq!(app.tabs.active_id(), tab);
}

/// Review L3: a refused sweep stays off the status line, but leaves a `warn` line.
#[test]
fn a_refused_sweep_is_a_warning_in_the_log() {
    use std::sync::{Arc, Mutex, PoisonError};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (mut app, mut rx) = shell(Preset::Ide);
    app.top_bar.store = "online".to_owned();
    refresh(&mut app);
    let seq = sent(&mut rx)
        .iter()
        .find(|envelope| matches!(envelope.request, StoreRequest::SweepRetention))
        .map(|envelope| envelope.seq)
        .expect("the sweep");
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let buffer = buffer.clone();
            move || buffer.clone()
        })
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        app.update(reply(
            seq,
            StoreReply::Failed {
                request: "sweep_retention",
                message: "the database is down".to_owned(),
            },
        ));
    });
    assert_eq!(app.status, None, "absorbed");
    let logged = String::from_utf8(
        buffer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    )
    .expect("utf-8 logs");
    assert!(logged.contains(" WARN "), "{logged}");
    assert!(logged.contains("the database is down"), "{logged}");
}
