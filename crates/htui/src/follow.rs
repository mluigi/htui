//! The store worker's hint path, pure (MOD-43 M2 P4, P7, P8): the throttle that folds a burst of
//! `htui_hint` notifications into one flush, and the followers of the steps whose replays are
//! open over a server.
//!
//! Nothing here reads, writes, sends or sleeps. Every clock is an explicit `now`, so the tests
//! need no paused runtime, and `store_worker` owns every channel and every read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use htui_core::model::{ItemId, RunId, SessionEvent, StepId, StepStatus, StepTail};
use htui_store::Hint;
use tokio::time::Instant;

use crate::run_worker::{FrameKind, RunFrame};
use crate::store_worker::{Origin, Seq};

/// How long [`HintGate`] folds hints together after it flushed (MOD-43 M2 P7).
pub const HINT_WINDOW: Duration = Duration::from_millis(250);

/// How often every follower re-reads its step while the backend is online, with or without a
/// listener (MOD-43 M2 P8): the backstop for a hint the listener never heard.
pub const FOLLOW_POLL: Duration = Duration::from_secs(2);

/// How long a follower keeps reading from a `seq` gap that opened while it followed before it
/// abandons the gap (MOD-43 M2 R1b): `next` moves past it, so a wake reads only the rows after.
///
/// A gap usually fills within seconds: a tool call's row is held back until its outcome lands.
/// One that never fills is real (D77): a process that died mid-tool-call lost the held
/// `edit_proposal`, and `Recorder::continuing` resumes at `max(seq) + 1`. Read from forever, such
/// a gap would make every wake (the [`FOLLOW_POLL`] backstop and every hint flush) re-read the
/// rest of the step's log, inline in the store worker's loop. A row that lands after its gap was
/// abandoned is not shown; reopening the replay reads it.
pub const GAP_PATIENCE: Duration = Duration::from_secs(10 * 60);

/// Whether a step in `status` is followed (MOD-43 M2 P4): while it is `pending` or `running`.
///
/// Every other status ends the follow. `awaiting_approval` and `stopped` can sit for days, and
/// reopening the replay reads them again.
#[must_use]
pub const fn is_followed(status: StepStatus) -> bool {
    matches!(status, StepStatus::Pending | StepStatus::Running)
}

/// What one flush of [`HintGate`] covers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HintBatch {
    /// Items whose rows changed, with every run touched.
    pub rows: BTreeMap<ItemId, BTreeSet<RunId>>,
    /// Items whose steps recorded events, with the latest such step heard.
    pub events: BTreeMap<ItemId, StepId>,
    /// Every step with new events, an item's or a free-standing chat's.
    pub steps: BTreeSet<StepId>,
    /// Every run touched, an item's or a free-standing chat's.
    pub runs: BTreeSet<RunId>,
}

impl HintBatch {
    /// Folds one hint in. A hint with no item lands in `steps` and `runs` only: it reaches
    /// followers, never the Runs pane.
    pub fn add(&mut self, hint: Hint) {
        match hint {
            Hint::Events { item, run, step } => {
                self.steps.insert(step);
                self.runs.insert(run);
                if let Some(item) = item {
                    self.events.insert(item, step);
                }
            }
            Hint::Rows { item, run } => {
                self.runs.insert(run);
                if let Some(item) = item {
                    self.rows.entry(item).or_default().insert(run);
                }
            }
        }
    }

    /// The Runs pane's frames: `Hinted` for each item with rows changed, naming the run when only
    /// one was touched, and `Events` with the latest step for each other item with events.
    #[must_use]
    pub fn frames(&self) -> Vec<RunFrame> {
        let hinted = self.rows.iter().map(|(item, runs)| RunFrame {
            item: *item,
            run: match runs.iter().collect::<Vec<_>>().as_slice() {
                [run] => Some(**run),
                _ => None,
            },
            kind: FrameKind::Hinted,
        });
        let events = self
            .events
            .iter()
            .filter(|(item, _)| !self.rows.contains_key(item))
            .map(|(item, step)| RunFrame {
                item: *item,
                run: None,
                kind: FrameKind::Events { step: *step },
            });
        hinted.chain(events).collect()
    }

    /// Whether `follower`'s step or run is in the batch.
    #[must_use]
    pub fn wakes(&self, follower: &Follower) -> bool {
        self.steps.contains(&follower.step)
            || follower.run.is_some_and(|run| self.runs.contains(&run))
    }
}

/// The throttle (MOD-43 M2 P7): a hint after a quiet [`HINT_WINDOW`] flushes at once (the leading
/// edge); hints inside the window fold into one [`HintBatch`] that flushes when it ends (the
/// trailing edge). A flush opens the next window, so a steady stream flushes once per window.
#[derive(Debug, Default)]
pub struct HintGate {
    /// When the window the last flush opened ends.
    until: Option<Instant>,
    /// What was heard since, if anything.
    pending: Option<HintBatch>,
}

impl HintGate {
    /// One hint, heard at `now`: the batch to flush now, or `None` while the window is open.
    pub fn heard(&mut self, hint: Hint, now: Instant) -> Option<HintBatch> {
        let mut batch = self.pending.take().unwrap_or_default();
        batch.add(hint);
        if self.until.is_some_and(|until| now < until) {
            self.pending = Some(batch);
            return None;
        }
        self.until = Some(now + HINT_WINDOW);
        Some(batch)
    }

    /// When the held batch is due, or `None` when nothing is held.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().and(self.until)
    }

    /// The held batch, once its window has ended at `now`; it opens the next window.
    pub fn flush(&mut self, now: Instant) -> Option<HintBatch> {
        if self.until.is_some_and(|until| now < until) {
            return None;
        }
        let batch = self.pending.take()?;
        self.until = Some(now + HINT_WINDOW);
        Some(batch)
    }
}

/// One followed step (MOD-43 M2 P8): what its replay holds and where its frames go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follower {
    /// The `seq` of the `StepEvents` that opened the replay: every frame answers it.
    pub seq: Seq,
    /// The step.
    pub step: StepId,
    /// Its run, once a read has said which.
    pub run: Option<RunId>,
    /// The first `seq` the replay lacks and a wake reads from.
    pub next: i32,
    /// The `seq`s already sent past a gap, each with when it was first read: re-read until the gap
    /// fills, never sent again. A gap has been open since the earliest row read past it, and is
    /// abandoned once that is [`GAP_PATIENCE`] ago.
    pub above: BTreeMap<i32, Instant>,
    /// The status the last frame reported, `None` before the first and after a listener
    /// (re)connect: the next read then always sends (MOD-43 M2 P-FC 2).
    pub status: Option<StepStatus>,
}

impl Follower {
    /// A follower of `step` whose replay opened with `events`: `next` is one past their highest
    /// `seq`, 0 when there is none.
    ///
    /// A gap in the opening read is taken as permanent (MOD-43 M2 R1b, D77): whatever was going
    /// to fill it has had the step's whole life to land, and reading from it would re-read every
    /// row past it on every wake. A row that lands in it later is not shown.
    #[must_use]
    pub fn new(seq: Seq, step: StepId, events: &[SessionEvent]) -> Self {
        let next = events
            .iter()
            .map(|row| row.seq)
            .max()
            .map_or(0, |highest| highest.saturating_add(1));
        Self {
            seq,
            step,
            run: None,
            next,
            above: BTreeMap::new(),
            status: None,
        }
    }

    /// The rows of `rows` not yet sent, read at `now`, in `seq` order; `next` advances over the
    /// contiguous run, `above` keeps what lies past a gap, and a gap open for [`GAP_PATIENCE`] is
    /// abandoned.
    pub fn take(&mut self, rows: Vec<SessionEvent>, now: Instant) -> Vec<SessionEvent> {
        let mut fresh: Vec<SessionEvent> = rows
            .into_iter()
            .filter(|row| row.seq >= self.next && !self.above.contains_key(&row.seq))
            .collect();
        fresh.sort_by_key(|row| row.seq);
        fresh.dedup_by_key(|row| row.seq);
        for row in &fresh {
            self.above.insert(row.seq, now);
        }
        self.settle(now);
        fresh
    }

    /// Advances `next` over the contiguous rows held, and past each gap that has been open for
    /// [`GAP_PATIENCE`] at `now`. Every `seq` left in `above` is past a gap at `next`.
    fn settle(&mut self, now: Instant) {
        loop {
            while self.above.remove(&self.next).is_some() {
                self.next = self.next.saturating_add(1);
            }
            let Some(opened) = self.above.values().min().copied() else {
                return;
            };
            if now.saturating_duration_since(opened) < GAP_PATIENCE {
                return;
            }
            // Abandoned: on from the first row past the gap, which the next round takes.
            if let Some(first) = self.above.keys().next().copied() {
                self.next = first;
            }
        }
    }

    /// One read of the step at `now`: the frame to send, as its rows and whether the follow goes
    /// on, or `None` when no row is new and the status did not move.
    pub fn answer(&mut self, tail: StepTail, now: Instant) -> Option<(Vec<SessionEvent>, bool)> {
        self.run = Some(tail.run);
        let events = self.take(tail.events, now);
        let live = is_followed(tail.status);
        let moved = self.status != Some(tail.status);
        self.status = Some(tail.status);
        (moved || !events.is_empty() || !live).then_some((events, live))
    }
}

/// Every followed step, one per [`Origin`]: a new replay from an origin replaces its follower.
#[derive(Debug, Default)]
pub struct Followers {
    by_origin: HashMap<Origin, Follower>,
}

impl Followers {
    /// Follows `follower` for `origin`, in place of whatever it followed.
    pub fn start(&mut self, origin: Origin, follower: Follower) {
        self.by_origin.insert(origin, follower);
    }

    /// Whether nothing is followed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_origin.is_empty()
    }

    /// `origin`'s follower.
    pub fn get_mut(&mut self, origin: &Origin) -> Option<&mut Follower> {
        self.by_origin.get_mut(origin)
    }

    /// Stops following for `origin`.
    pub fn remove(&mut self, origin: &Origin) {
        self.by_origin.remove(origin);
    }

    /// Every origin with a follower.
    #[must_use]
    pub fn origins(&self) -> Vec<Origin> {
        self.by_origin.keys().cloned().collect()
    }

    /// The origins whose follower `batch` wakes.
    #[must_use]
    pub fn woken_by(&self, batch: &HintBatch) -> Vec<Origin> {
        self.by_origin
            .iter()
            .filter(|(_, follower)| batch.wakes(follower))
            .map(|(origin, _)| origin.clone())
            .collect()
    }

    /// Every follower of `step`, as the `(origin, seq)` its frames go to (MOD-47 M4 D10).
    #[must_use]
    pub fn of_step(&self, step: StepId) -> Vec<(Origin, Seq)> {
        self.by_origin
            .iter()
            .filter(|(_, follower)| follower.step == step)
            .map(|(origin, follower)| (origin.clone(), follower.seq))
            .collect()
    }

    /// Forgets every follower's last status, so each one's next read sends (MOD-43 M2 P-FC 2):
    /// the listener (re)connected, and what moved meanwhile was not heard.
    pub fn forget_states(&mut self) {
        for follower in self.by_origin.values_mut() {
            follower.status = None;
        }
    }

    /// Ends every follow: one `(origin, seq, step)` per follower, each owed a last frame, and
    /// none left. The server is being left (`SetDsn`, the shutdown); `go_offline` parks the
    /// followers instead (MOD-43 M2 R1b).
    pub fn end_all(&mut self) -> Vec<(Origin, Seq, StepId)> {
        self.by_origin
            .drain()
            .map(|(origin, follower)| (origin, follower.seq, follower.step))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone as _, Utc};
    use htui_core::model::{EventKind, EventRole};
    use serde_json::json;

    fn item(n: u128) -> ItemId {
        ItemId::from_uuid(uuid::Uuid::from_u128(n))
    }
    fn run(n: u128) -> RunId {
        RunId::from_uuid(uuid::Uuid::from_u128(0x100 + n))
    }
    fn step(n: u128) -> StepId {
        StepId::from_uuid(uuid::Uuid::from_u128(0x200 + n))
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    fn events(item_n: u128, step_n: u128) -> Hint {
        Hint::Events {
            item: Some(item(item_n)),
            run: run(item_n),
            step: step(step_n),
        }
    }
    fn rows(item_n: u128, run_n: u128) -> Hint {
        Hint::Rows {
            item: Some(item(item_n)),
            run: run(run_n),
        }
    }
    fn row(seq: i32) -> SessionEvent {
        SessionEvent {
            run_step_id: step(1),
            seq,
            turn: 0,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: json!({ "text": seq }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }
    }
    fn seqs(rows: &[SessionEvent]) -> Vec<i32> {
        rows.iter().map(|row| row.seq).collect()
    }

    #[test]
    fn of_step_lists_each_follower_of_the_step() {
        let follower = |n: u128, seq: Seq| Follower {
            seq,
            step: step(n),
            run: None,
            next: 0,
            above: BTreeMap::new(),
            status: None,
        };
        let mut followers = Followers::default();
        assert!(followers.of_step(step(1)).is_empty());
        followers.start(Origin::App, follower(1, 4));
        followers.start(
            Origin::Tab(crate::ui::tabs::chat::ChatTab::ID),
            follower(2, 5),
        );
        assert_eq!(followers.of_step(step(1)), [(Origin::App, 4)]);
        assert_eq!(
            followers.of_step(step(2)),
            [(Origin::Tab(crate::ui::tabs::chat::ChatTab::ID), 5)]
        );
        assert!(followers.of_step(step(3)).is_empty());
        // A second replay at the same origin replaces the follower, so the step moves with it.
        followers.start(Origin::App, follower(2, 6));
        let mut both = followers.of_step(step(2));
        both.sort_by_key(|(_, seq)| *seq);
        assert_eq!(both.len(), 2);
        assert!(followers.of_step(step(1)).is_empty());
    }

    #[test]
    fn the_first_hint_flushes_at_once_and_the_rest_wait_for_the_window() {
        let t0 = Instant::now();
        let mut gate = HintGate::default();
        assert_eq!(gate.deadline(), None);

        let first = gate
            .heard(events(1, 1), t0)
            .expect("the leading edge flushes");
        assert_eq!(first.steps, BTreeSet::from([step(1)]));
        assert_eq!(gate.deadline(), None, "nothing held");

        assert_eq!(gate.heard(events(2, 2), t0 + ms(50)), None);
        assert_eq!(gate.heard(rows(3, 3), t0 + ms(100)), None);
        assert_eq!(gate.deadline(), Some(t0 + HINT_WINDOW));
        assert_eq!(gate.flush(t0 + ms(200)), None, "the window is still open");

        let trailing = gate
            .flush(t0 + HINT_WINDOW)
            .expect("the trailing edge flushes what the window held");
        assert_eq!(trailing.steps, BTreeSet::from([step(2)]));
        assert_eq!(trailing.runs, BTreeSet::from([run(2), run(3)]));
        assert_eq!(gate.deadline(), None);
        assert_eq!(gate.flush(t0 + ms(400)), None, "nothing is flushed twice");

        // A hint inside the window the trailing flush opened waits for it too.
        assert_eq!(gate.heard(events(4, 4), t0 + ms(300)), None);
        assert_eq!(gate.deadline(), Some(t0 + HINT_WINDOW + HINT_WINDOW));
        assert!(gate.flush(t0 + ms(500)).is_some());

        // After a quiet window, the next hint flushes at once again.
        assert!(gate.heard(events(5, 5), t0 + ms(2000)).is_some());
    }

    #[test]
    fn a_window_folds_many_event_hints_of_an_item_into_one() {
        let t0 = Instant::now();
        let mut gate = HintGate::default();
        gate.heard(rows(9, 9), t0);
        for n in 0u64..20 {
            let hint = events(1, 1 + u128::from(n % 2));
            assert_eq!(gate.heard(hint, t0 + ms(10 + n)), None);
        }
        let batch = gate.flush(t0 + HINT_WINDOW).expect("flushed");
        let frames = batch.frames();
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].item, item(1));
        assert!(
            matches!(frames[0].kind, FrameKind::Events { step: latest } if latest == step(2)),
            "the latest step heard: {frames:?}"
        );
        assert_eq!(batch.steps, BTreeSet::from([step(1), step(2)]));
    }

    #[test]
    fn rows_beat_events_for_one_item() {
        let mut batch = HintBatch::default();
        batch.add(events(1, 1));
        batch.add(rows(1, 1));
        batch.add(events(2, 2));
        batch.add(rows(3, 3));
        batch.add(rows(3, 4));
        batch.add(Hint::Rows {
            item: None,
            run: run(7),
        });
        let frames = batch.frames();
        let shapes: Vec<(ItemId, Option<RunId>, &'static str)> = frames
            .iter()
            .map(|frame| {
                let kind = match frame.kind {
                    FrameKind::Hinted => "hinted",
                    FrameKind::Events { .. } => "events",
                    _ => "other",
                };
                (frame.item, frame.run, kind)
            })
            .collect();
        assert_eq!(
            shapes,
            vec![
                (item(1), Some(run(1)), "hinted"),
                (item(3), None, "hinted"),
                (item(2), None, "events"),
            ],
            "one frame per item; the run only when one was touched; no item, no frame"
        );
        assert!(
            batch.runs.contains(&run(7)),
            "a free-standing chat still wakes followers"
        );
    }

    fn held(follower: &Follower) -> Vec<i32> {
        follower.above.keys().copied().collect()
    }

    #[test]
    fn take_advances_over_a_contiguous_run() {
        let t0 = Instant::now();
        let mut follower = Follower::new(1, step(1), &[row(0), row(1)]);
        assert_eq!(follower.next, 2);
        let sent = follower.take(vec![row(1), row(2), row(3)], t0);
        assert_eq!(
            seqs(&sent),
            vec![2, 3],
            "a row the replay holds is not sent again"
        );
        assert_eq!(follower.next, 4);
        assert!(follower.above.is_empty());
        assert!(follower.take(vec![row(2), row(3)], t0).is_empty());
    }

    /// R1b finding 1: a gap that opens while following is read from, every wake, until it fills
    /// inside [`GAP_PATIENCE`].
    #[test]
    fn a_gap_opened_while_following_is_read_from_until_it_fills() {
        let t0 = Instant::now();
        let mut follower = Follower::new(1, step(1), &[]);
        assert_eq!(follower.next, 0);
        assert_eq!(
            seqs(&follower.take((0..5).map(row).collect(), t0)),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(follower.next, 5);
        assert_eq!(seqs(&follower.take(vec![row(6)], t0)), vec![6]);
        assert_eq!(follower.next, 5, "the gap holds `next`");
        assert_eq!(held(&follower), vec![6]);
        // Wakes inside the patience read from the gap and meet 6 again, never sending it twice.
        assert!(
            follower
                .take(vec![row(6)], t0 + GAP_PATIENCE / 2)
                .is_empty()
        );
        assert_eq!(follower.next, 5, "a young gap is still read from");
        // The late row fills it just before the patience runs out: only 5 is new.
        let late = t0 + GAP_PATIENCE - ms(1);
        assert_eq!(seqs(&follower.take(vec![row(5), row(6)], late)), vec![5]);
        assert_eq!(follower.next, 7);
        assert!(follower.above.is_empty(), "pruned below `next`");
    }

    /// R1b finding 1: a gap in the opening read is taken as permanent (D77: a process that died
    /// mid-tool-call lost the held row, and its successor resumed past it): the follower starts
    /// past the highest row the replay holds, and a row that lands in the hole is not shown.
    #[test]
    fn an_opening_read_with_a_hole_starts_past_it() {
        let t0 = Instant::now();
        let mut follower = Follower::new(1, step(1), &[row(0), row(2)]);
        assert_eq!(follower.next, 3);
        assert!(follower.above.is_empty(), "nothing is held past a gap");
        assert_eq!(
            seqs(&follower.take(vec![row(1), row(3)], t0)),
            vec![3],
            "the hole is not read from"
        );
        assert_eq!(follower.next, 4);
    }

    /// R1b finding 1: a gap that stays open for [`GAP_PATIENCE`] is abandoned: `next` moves past
    /// it, so later wakes read only the rows after it, and a row that lands in it then is not
    /// shown. A second gap keeps its own clock, from the first row read past it.
    #[test]
    fn an_unfilled_gap_is_abandoned_after_its_patience() {
        let tail = |events: Vec<SessionEvent>| StepTail {
            run: run(1),
            status: StepStatus::Running,
            events,
        };
        let t0 = Instant::now();
        let mut follower = Follower::new(1, step(1), &[row(0)]);
        assert_eq!(follower.next, 1);
        let first = follower.answer(tail(vec![row(2)]), t0).expect("sends");
        assert_eq!(seqs(&first.0), vec![2]);
        let t1 = t0 + ms(10);
        let second = follower
            .answer(tail(vec![row(2), row(4)]), t1)
            .expect("sends");
        assert_eq!(seqs(&second.0), vec![4]);
        assert_eq!((follower.next, held(&follower)), (1, vec![2, 4]));

        // The first gap ran out of patience: abandoned, and `next` runs on through 2 to the
        // second gap, which opened when 4 was read.
        assert_eq!(
            follower.answer(tail(vec![row(2), row(4)]), t0 + GAP_PATIENCE),
            None,
            "nothing new"
        );
        assert_eq!((follower.next, held(&follower)), (3, vec![4]));

        // The second runs out too: later wakes read from past every row held.
        assert_eq!(follower.answer(tail(vec![row(4)]), t1 + GAP_PATIENCE), None);
        assert_eq!(follower.next, 5);
        assert!(follower.above.is_empty());

        // A row landing in an abandoned gap is not shown; a new one is.
        let later = t1 + GAP_PATIENCE + ms(10);
        let third = follower
            .answer(tail(vec![row(1), row(3), row(5)]), later)
            .expect("sends");
        assert_eq!(seqs(&third.0), vec![5]);
        assert_eq!(follower.next, 6);
    }

    #[test]
    fn only_pending_and_running_are_followed() {
        for status in StepStatus::ALL {
            assert_eq!(
                is_followed(*status),
                matches!(status, StepStatus::Pending | StepStatus::Running),
                "{status}"
            );
        }
    }

    #[test]
    fn a_read_sends_on_the_first_wake_on_new_rows_and_on_a_moved_status() {
        let tail = |status, events: Vec<SessionEvent>| StepTail {
            run: run(1),
            status,
            events,
        };
        let t0 = Instant::now();
        let mut follower = Follower::new(1, step(1), &[row(0)]);
        assert_eq!(
            follower.answer(tail(StepStatus::Running, vec![]), t0),
            Some((vec![], true)),
            "the first wake always sends (P-FC 2)"
        );
        assert_eq!(follower.run, Some(run(1)));
        assert_eq!(follower.answer(tail(StepStatus::Running, vec![]), t0), None);
        assert_eq!(
            follower.answer(tail(StepStatus::Running, vec![row(1)]), t0),
            Some((vec![row(1)], true))
        );
        assert_eq!(
            follower.answer(tail(StepStatus::Done, vec![row(1)]), t0),
            Some((vec![], false)),
            "a rested step ends the follow"
        );
    }

    #[test]
    fn ending_every_follow_answers_each_once() {
        let mut followers = Followers::default();
        followers.start(Origin::App, Follower::new(3, step(1), &[]));
        followers.start(
            Origin::Tab(crate::ui::tabs::chat::ChatTab::ID),
            Follower::new(5, step(2), &[]),
        );
        followers.start(
            Origin::Tab(crate::ui::tabs::chat::ChatTab::ID),
            Follower::new(7, step(3), &[]),
        );
        let mut ended = followers.end_all();
        ended.sort_by_key(|(_, seq, _)| *seq);
        assert_eq!(
            ended,
            vec![
                (Origin::App, 3, step(1)),
                (Origin::Tab(crate::ui::tabs::chat::ChatTab::ID), 7, step(3)),
            ],
            "one per origin: a new replay replaced the old follower"
        );
        assert!(followers.is_empty());
        assert!(followers.end_all().is_empty());
    }

    #[test]
    fn a_batch_wakes_followers_by_step_or_by_run() {
        let mut followers = Followers::default();
        let mut by_run = Follower::new(1, step(5), &[]);
        by_run.run = Some(run(5));
        followers.start(Origin::App, by_run);
        followers.start(
            Origin::Tab(crate::ui::tabs::chat::ChatTab::ID),
            Follower::new(2, step(6), &[]),
        );
        let mut batch = HintBatch::default();
        batch.add(Hint::Rows {
            item: None,
            run: run(5),
        });
        assert_eq!(followers.woken_by(&batch), vec![Origin::App]);
        let mut batch = HintBatch::default();
        batch.add(events(6, 6));
        assert_eq!(
            followers.woken_by(&batch),
            vec![Origin::Tab(crate::ui::tabs::chat::ChatTab::ID)]
        );
    }
}
