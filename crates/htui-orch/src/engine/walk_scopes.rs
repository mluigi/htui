//! The `WalkScopes` registry's tests: a walk's control scope lives as long as its guard.

use htui_agent::record::{Control, RELAY_GRACE, Signal, control_channel};
use htui_core::model::{RunId, RunStatus};

use super::{EngineError, Rest, WalkEnd, WalkScopes};

/// The scope lives as long as its guard; a run with no open walk has no walk control.
#[test]
fn a_scope_lives_as_long_as_its_guard() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    assert!(scopes.control(run).is_none());
    let guard = scopes.open(run);
    assert!(scopes.control(run).is_some());
    drop(guard);
    assert!(scopes.control(run).is_none());
}

/// MOD-164 F1 (review H2): a second end of a run waits until the first returns; another
/// run's end waits for nothing.
#[tokio::test]
async fn a_second_end_of_a_run_waits_for_the_first() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    let first = scopes.end(run).await;
    let other = scopes.end(RunId::new()).await;
    let mut second = Box::pin(scopes.end(run));
    assert!(
        futures::poll!(second.as_mut()).is_pending(),
        "the first end is in progress"
    );
    drop(first);
    let second = second.await;
    let mut third = Box::pin(scopes.end(run));
    assert!(futures::poll!(third.as_mut()).is_pending());
    drop(second);
    drop(third.await);
    drop(other);
}

/// A run cancel is forwarded once, its grace kept; the cut then changes nothing. A cut alone
/// is `RELAY_GRACE`'s cancel.
#[test]
fn a_cancel_is_forwarded_once_and_a_cut_is_a_cancel() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    let _guard = scopes.open(run);
    let walk = scopes.control(run).expect("an open walk");
    let (sender, own) = control_channel();
    scopes.forward(run, &own);
    assert_eq!(walk.signal(), Signal::Run, "nothing to forward yet");
    let grace = std::time::Duration::from_secs(7);
    sender.send_replace(Signal::Cancel { grace });
    scopes.forward(run, &own);
    scopes.cut(run);
    assert_eq!(
        walk.signal(),
        Signal::Cancel { grace },
        "the run's cancel came first"
    );

    let other = RunId::new();
    let _guard = scopes.open(other);
    scopes.cut(other);
    assert_eq!(
        scopes
            .control(other)
            .map(|control: Control| control.signal()),
        Some(Signal::Cancel { grace: RELAY_GRACE })
    );
}

/// MOD-138 M3 R1 (review finding 2): a sibling's error that returns before the real ender's
/// terminal rest does not name the cut notes' ender; the terminal rest does. A terminal rest
/// first keeps its position against a later error, and a second terminal rest is handed back.
#[test]
fn a_terminal_rest_names_the_ender_over_an_earlier_error() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    let _guard = scopes.open(run);
    let failed = || Rest {
        run: RunStatus::Failed,
        position: Some(1),
        failure: None,
    };
    let mut end = WalkEnd::default();
    end.error(EngineError::Stalled { run, passes: 1 }, run);
    end.end_at(Some(2), true, &scopes, run);
    assert_eq!(end.ender, Some(2));
    assert!(
        end.terminal_at(failed(), 1, true, &scopes, run).is_none(),
        "the first terminal rest is kept"
    );
    assert_eq!(end.ender, Some(1), "the terminal rest's node ended the run");
    assert!(end.cut);

    let mut end = WalkEnd::default();
    assert!(end.terminal_at(failed(), 1, true, &scopes, run).is_none());
    end.error(EngineError::Stalled { run, passes: 1 }, run);
    end.end_at(Some(2), false, &scopes, run);
    assert_eq!(end.ender, Some(1), "a later error names nothing");
    assert_eq!(
        end.terminal_at(failed(), 3, false, &scopes, run),
        Some(failed()),
        "a further terminal rest is dropped"
    );
    assert_eq!(end.ender, Some(1));
}

/// MOD-138 M3 R1 (review finding 5): a scope dropped with a deferred cleanup still owed (the
/// walk `heartbeaten`'s `Expired` arm abandons) is observed on the drop path, and warned; one
/// whose cleanup was taken, or never owed, is not.
#[test]
fn a_scope_dropped_with_its_cleanup_owed_is_observed() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    let guard = scopes.open(run);
    scopes.set_in_flight(run, 2);
    assert!(scopes.defer_cleanup(run));
    drop(guard);
    assert_eq!(
        scopes.owed_dropped(),
        1,
        "the abandoned walk owed a cleanup"
    );
    assert!(scopes.control(run).is_none(), "the scope is gone");

    let guard = scopes.open(run);
    scopes.set_in_flight(run, 2);
    assert!(scopes.defer_cleanup(run));
    assert!(scopes.take_cleanup_owed(run), "the walk drained and ran it");
    drop(guard);
    let alone = scopes.open(RunId::new());
    drop(alone);
    assert_eq!(scopes.owed_dropped(), 1, "nothing more was owed");
}

/// A4: the cleanup is deferred only beside a sibling, and owed once.
#[test]
fn a_cleanup_defers_only_beside_a_sibling() {
    let scopes = WalkScopes::new();
    let run = RunId::new();
    assert!(!scopes.defer_cleanup(run), "no walk: clean up now");
    let _guard = scopes.open(run);
    scopes.set_in_flight(run, 1);
    assert!(!scopes.defer_cleanup(run), "alone: clean up now");
    scopes.set_in_flight(run, 2);
    assert!(scopes.defer_cleanup(run), "a sibling is live");
    assert!(scopes.shares_park(run));
    assert!(scopes.take_cleanup_owed(run));
    assert!(!scopes.take_cleanup_owed(run), "owed once");
    scopes.set_in_flight(run, 1);
    assert!(!scopes.shares_park(run), "alone and unparked");
    scopes.mark_parked(run);
    assert!(scopes.shares_park(run), "a future of the walk parked it");
}
