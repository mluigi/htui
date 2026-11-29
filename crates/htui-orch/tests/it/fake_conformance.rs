use htui_orch::conformance::{CASES, CaseHarness, run_all};
use htui_orch::fake::FakeOrchestrator;

struct Demo;

impl CaseHarness for Demo {
    type Orch = FakeOrchestrator;

    fn fresh(&self) -> FakeOrchestrator {
        FakeOrchestrator::demo()
    }
}

#[test]
fn cases_len_is_pinned() {
    assert_eq!(
        CASES.len(),
        351,
        "73 before MOD-41; CLEAN-4 makes it 74, T1's fenced capture (plan D1) 75, T9's eleven hand-back \
         cases (plan D12, OQ-6) 86, MOD-37 review L1's crashed rejection handed back 87, MOD-26's \
         five persona cases (plan D9, D12, D13) 92, MOD-37 M4's R-49 admission pin 93, MOD-73's \
         gate edit read by the next phase 94, MOD-11 T8's six command-queue cases (plan D16, \
         D17) 100, MOD-12 M1's three (criterion 23's two halves, criterion 24) 103, and MOD-12 \
         M2's four (the batch walk refusal, the batch remainder, the manual run, the run cap \
         across steps, plan D5, D6) 107, and review R1's snapshotted run cap against a lowered live \
         one 108, and CLEAN-9 T2's malformed cap refused at start 109, and MOD-138 M1's five \
         pinned-resume cases (plan D5) 114, and blueprint A6's \
         refused-v1 half split in two 115, and MOD-144's three (a queued cancel writing no item, a \
         stopped run holding its item, a rework run on a finished item) 118, and MOD-138 M2 T4's \
         nine loops over edges (plan D7, D10, Q-D: a `changes_requested` edge on a node not called \
         `review`, a `review` with none passing unread, a `fails` loop retiring its region, on a \
         human's reject, replayed after a crash and spent, a diamond's region, no progress on an \
         edge loop, and a graph with authored edges resolving) 127, and MOD-138 M2 T5's thirteen \
         `if` and `asks_you` cases (plan D6, D7, D8; blueprint A2, A3, A9: each `if` predicate, a \
         declined branch and its join, an undecided branch parked and resumed, a forward \
         `asks_you` approved and rejected, auto mode's stop, a back `asks_you` loop, its crash \
         replay and its spent budget, a decision read from its row after a restart, accept \
         declining, a verdict-reading `asks_you` node's reject looping, and a failed settle's park \
         rejected as ever) 140, and MOD-138 M3 T3's seventeen concurrency cases (plan D1-D5, \
         blueprint A2-A6, A11: a linear graph's call order, two branches live at once, a cap of two, \
         a fan-out heavier than the cap, a join waiting for both landings, two worktree landings, \
         shared_serialized never overlapping, in-place beside worktree, an owed selection before an \
         in-place node, a park draining its sibling, a sibling parking on a parked run, one answer of \
         two parks re-parking, a cut sibling, a park then an end, deferred cleanup, a loop on one branch, an owed loop \
         before its successor) 157, and T3 repair 1's two (cleanup deferred until a cut sibling \
         settled, a terminal end cancelling a sibling row created beside it) 159, and T3 repair \
         2's one (a rejection ending the run cancelling the other parked step) 160, and MOD-138 M3 \
         T4's ten recovery cases (plan D6, blueprint A7-A9: two unlanded branches, a reordered \
         chain, a done branch beside a running one, an already landed branch re-landed, the later of two \
         in-place landings, two running branches adjudicated, running branches parked each, a \
         re-run loop target beside an older side successor, a crash-cut unpark on a branching \
         run, an answer landing the other crashed answer's winner first) 170, and \
         T4's hand-back twin of T3 repair 2 (a rejection handed back cancelling the other parked \
         step) 171, and T4 repair 1's two (a looping rejection landing a crashed answer's \
         winner first, in process and resumed) 173, and T4 repair 2's looping hand-back twin \
         (a looping rejection handed back walking its loop as in process) 174, and MOD-138 M3 \
         R1's five input-order cases (review finding 1: a consumer waiting for an incomparable \
         producer, the reversed direction, a two-way pair, a cycle of waits, a skipped producer) \
         179, and R1's finding-6 hand-back twin (a rejection handed back beside an interrupted \
         park ending the run as in process) 180, and MOD-163 M2's six memory cases (plan D11, \
         D12, D18) 186, and MOD-139 M2 T3's eighteen divided-node cases (admission of revision 0 \
         from base refs, parts in their own trees with their own prompt and agent, part documents \
         out of input resolution, integrate only after every part, the session cap, \
         `shared_serialized` resets, a slotless `local` part, five admission refusals, \
         `command_run` beside live siblings and on a parallel branch, the operator verbs and stage \
         rows, and the resolve refusals) 204, and MOD-139 M2 T4's nine (a part retried alone, the \
         exhausted divided step, its `fails` loop and re-plan, and recovery per role) 213, and \
         MOD-139 M2 R1's four (a cancel, a lost lease and a refusal stopping a parts round's pulls, \
         and a failed planner on recovery) 217, and its two replays of a `fails` loop's cut-short \
         retirement 219, and MOD-139 M3 T3's twelve integrate cases (one integrate merge landed, \
         a conflicted pre-merge handed to the agent, an unmerged part retried and looped, a verify \
         failure, crashes mid-pre-merge, after an unmerged session and after integrate's `done`, \
         `shared_serialized` from base refs, a dirty in-place park, the refused approval and a \
         refused pre-merge) 231, and ruling R-1's refused promotion of an integrate row 232, \
         and T3 repair 2's skip refused over a park outranking the post-check 233, less the five \
         admission refusals MOD-139 M3 T4 folds into the resolve case 228, and MOD-139 M3 \
         R1's two (an exhausted `integrate_incomplete` park rejected, not retried, and a read \
         error in integrate's recovery failing the run as the walk does) 230, and MOD-125 \
         M2's four divided-step stops (plan D6) 234, and MOD-125 M3 T3's ten resumes and \
         stopped-run cancels (plan D3-D7, D9) 244, and MOD-125 M3 T4's three stopped \
         members resumed in their rounds (a part, a `shared_serialized` candidate, the judge) 247, and \
         MOD-125 M3 F1's stopped step beside a park resumed before the run parks again 248, and \
         its group of reopened members assembling no prompt 249, and MOD-164 T6's twelve capture \
         cases (plan D8, D9, D11) 261, and MOD-164 F1's three (a capture after a walk cut, a \
         sibling ending during a live capture, a live capture admitting nothing new) 264, and \
         MOD-150 M2's named canonical recorded at close-out (D7) 265, and MOD-132 M2 T3's \
         sixteen driven-run cases (plan P6, P8, P9) 281, and its repair's three (P8, P9: no \
         record for a repo collect brought nothing, a collect that died before the run ended, a \
         run left running over its parked collect row) 284, and MOD-132 M2 R1's four (F2, F3, F4, F5: a \
         collect that died before its unpark, a settled prepare row under a running run, a driven \
         `pull_request` run's walk, a prepared repo's checkout path) 288, and MOD-166 M1 T5's \
         four capture pin and stamp cases (D6, D7: paths pinned, missing paths dropped, cited keys \
         stamped, no pin without a commit) 292, and MOD-166 M1 F2's three (a pin in the repo \
         keeping the most paths, an isolator error as no pin, a refused pin written unpinned) 295, and MOD-166 M2 T4's twelve re-validation cases (plan D1-D10: a pin-suspect \
         entry re-confirmed, an amend superseding, a person's and a trusted entry kept suspect, no row \
         without a suspect entry, no light model, a malformed answer, a cancelled run, a cancel and a \
         crash during the turn, a diverged write, a declined entry not offered again) 307, and MOD-166 M2 \
         R1b's seven (a pin kept unless its whole diff was shown, a pack-cut diff, a path gone at \
         the head, an amend over a retired and over a re-confirmed entry, an unanswered and a too \
         large entry declined) 314, and MOD-135 M1's auto-mode close-out stop 315, and MOD-44 M1 \
         T6's ten run-host cases (plan P10, P11: an open before the first prepare, a release at \
         done, a refused open, a refused prepare, a cancel, a step's failure, a refused open at \
         collect, a local run, the sweep, a refused release) 325, and MOD-44 M2 T8's eleven \
         placed-run cases (plan P28, P29, P31: tree calls in the place only, a local run beside it \
         here, verify there, the recorded launch relayed, no launch, an open before each session, \
         a refused place, the placed shell, snapshot excerpts, env files and pins there, a `copy` \
         phase noted once) 336, and MOD-44 R1's driven run with no repo on its place (O-H1) 337, and \
         MOD-44 R1's multi-server run-host sweep isolation (C-H1) 338, and MOD-44 M3 T8's six \
         target-box cases (plan P47, P48: selection on the child's rows, a local run's on this \
         box's, a v1 resume resolved there, the child's prompt profile, the tools' work box, the \
         notes and lease kept here) 344, and MOD-145 T6's six folder and repo-less cases (plan \
         P15-P17, P19: a folder-only run copied back after each done step, a folder conflict \
         parked, a repo-less run's session folder and its promotion, a folder-only step finished \
         on recovery, a driven run over a folder refused) 350, \
         and MOD-24's one (a cancel pending when a lease lapses is applied by the adoption, not retried) 351"
    );
}

#[test]
fn case_names_are_unique() {
    let unique: std::collections::HashSet<_> = CASES.iter().collect();
    assert_eq!(unique.len(), CASES.len());
}

#[tokio::test]
async fn fake_orchestrator_passes_every_case() {
    run_all(&Demo).await;
}
