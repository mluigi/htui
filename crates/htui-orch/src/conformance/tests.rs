//! The suite's own tests: the case list is unique and counted, and every name in it dispatches.

use super::{CASES, CaseHarness, FakeOrchestrator, run_all};

/// The suite's own binding, and the one `tests/fake_conformance.rs` mirrors out of crate (T5).
struct Demo;

impl CaseHarness for Demo {
    type Orch = FakeOrchestrator;

    fn fresh(&self) -> FakeOrchestrator {
        FakeOrchestrator::demo()
    }
}

/// The list is the suite's API, and its length is a claim a binding is allowed to check.
#[test]
fn cases_are_unique_and_counted() {
    let mut sorted: Vec<&&str> = CASES.iter().collect();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), CASES.len(), "case names are the suite's API");
    assert_eq!(
        CASES.len(),
        351,
        "18 + 5 + 13 + 6 + 10 + 18 + 2 + 1 + 1 + 1 + 11 + 1 + 5 + 1 + 1 + 6 + 3 + 5 + 1 + 6 + 3 + 9 + 13 + 17 + 2 + 1 + 10 + 1 + 2 + 1 + 5 + 1 + 6 + 13 + 9 + 6 + 14 + 2 + 4 + 10 + 3 + 2 + 12 + 3 + 1 + 16 + 3 + 4 + 4 + 10 + 11 + 1 + 1 + 6 + 1: eighteen before milestone 4 (six ANA-2 §12 criteria, four §4.2 \
             contract lines, the `finish_run` seam, the three gate-table cells only an edited \
             gate reaches, plan D5's intermediate position, milestone 3's two verify outcomes \
             and `CancelRun`), milestone 4's five stage-1 cases (the `allowed_warning` \
             selection, the fall-through to the next candidate, the rung-4 refusal at \
             `StartRun`, the stage-1 walk that skips every candidate, and the second attempt's \
             forwarded `verify_failure` and `previous_diff`), its thirteen fan-out cases \
             (criteria 8, 9 twice and 10 twice, the gated and judgeless human selections, a \
             failed candidate, a group with no survivor, the review loop over a group, the two \
             caps, and a `shared_serialized` sibling's own deadline), and milestone 5's six \
             (criterion 15's serialised overlap, its two repos and its undeclared item, \
             criterion 16's slot and parked overlap, a park's released lease taken by another \
             process's answer, and a live lease refusing that answer), and milestone 5's ten \
             recovery cases (criterion 18's finished and unfinished steps, the out-of-budget \
             park, criterion 12's dirty tree, two lost merges, an interrupted candidate and \
             judge, a half-written park, and the runs no sweep adopts), and milestone 6's \
             eighteen (ANA-5 criterion 3's refused prompt at `walk_step` and at `drive_group`, \
             criterion 3's running run parked on a topology mismatch, a cancel meeting a live \
             lease, four promotions, five accepts, `Unblock`'s three cases, and criterion \
             20's close-out and its refusal), and MOD-7 milestone 3's two (criterion 14's \
             capability half and §4.10's claim-time half), and MOD-40 milestone 1's one (a \
             suspended walk fenced after adoption), CLEAN-4's one (identical reviews stop \
             the loop on `no_progress_review`), and MOD-41 T1's fenced capture (a walk \
             woken after `Done` records no commits, plan D1), and MOD-41 T9's eleven hand-back cases (plan D12: \
             one per walking command and retry route walked by the adopter, the changed-graph \
             park of OQ-6, and the window that writes nothing past itself), and MOD-37 review L1's \
             one (a crashed rejection's `u` handed back and failed by the adopter), and MOD-26's five \
             persona cases (plan D9, D12, D13, OQ-2: the persona frame, an edit that does not \
             reach a started run, the judge without a persona, `command_run` dropping the \
             `command_queue` section, and the agent row left untouched), and MOD-37 milestone \
             4's one (a promoted `shared_serialized` step's run refusing another claim, R-49), \
             and MOD-73's one (a gate edit read by the next phase, plan D2), and MOD-11 T8's six \
             (plan D16, D17: `fan_out_only` at one agent, at two and on a `heavy_build` item, \
             the denials with and without a persona, and the judge never exposed), and MOD-12 \
             M1's three (criterion 23's two halves, criterion 24), and MOD-12 M2's five (the \
             batch walk refusal, the batch remainder, the manual run, the run cap across steps, \
             and review R1's snapshotted run cap against a lowered live one), and CLEAN-9 T2's one \
             (a malformed cap key refused at start), and MOD-138 M1's six pinned-resume cases \
             (plan D5: a v2 run walking on after a live edit on the three resume paths, a \
             tampered v2 snapshot parked; blueprint A6: a v1 run on a refused live graph \
             walking on, and parked once its phases moved), and MOD-144's three (a queued cancel \
             writing no item, a stopped run holding its item, a rework run on a finished item), \
             and MOD-138 M2 T4's nine loops over edges (plan D7, D10, Q-D: a `changes_requested` \
             edge on a node not called `review`, a `review` with none passing unread, a `fails` \
             loop retiring its region, on a human's reject, replayed after a crash and spent, a \
             diamond's region, no progress on an edge loop, and a graph with authored edges \
             resolving), and MOD-138 M2 T5's thirteen `if` and `asks_you` cases (plan D6, D7, D8; \
             blueprint A2, A3, A9: each `if` predicate, a declined branch and its join, an \
             undecided branch parked and resumed, a forward `asks_you` approved and rejected, \
             auto mode's stop, a back `asks_you` loop, its crash replay and its spent budget, a \
             decision read from its row after a restart, accept declining, a verdict-reading \
             `asks_you` node's reject looping, and a failed settle's park rejected as ever), and \
             MOD-138 M3 T3's seventeen concurrency cases (plan D1-D5, blueprint A2-A6, A11: a linear \
             graph's isolator call order unchanged, two branches live at once, a cap of two over three \
             branches, a fan-out heavier than the cap alone, a join waiting for both landings, two \
             worktree landings into one repository, shared_serialized branches never overlapping, \
             an in-place node never overlapping a worktree node, an owed selection landing before an \
             in-place node, a park draining its sibling, a sibling parking on a parked run, one answer \
             of two parks re-parking, a node ending the run cutting its live sibling, a park then \
             an end cancelling the parked step, cleanup deferred until the sibling settled, a loop on one branch retiring only its region, and \
             an owed loop running before its successor), and T3 repair 1's two (cleanup deferred \
             until a cut sibling settled, and a terminal end cancelling a sibling row created \
             beside it), and T3 repair 2's one (a rejection ending the run cancelling the other \
             parked step), and MOD-138 M3 T4's ten recovery cases (plan D6, blueprint A7-A9: two \
             unlanded branches landed in order, a reordered chain landing the node walked last, a \
             done branch landed beside a running one, an already landed branch reconciled \
             again, only the later of two shared_serialized landings re-landed, two running \
             branches both adjudicated, running branches recovered into a park each, and a re-run \
             loop target re-landed beside an older side successor, and a crash-cut unpark on a \
             branching run landing every frontier member, and an answer to one of two parks \
             landing the other, crashed answer's winner first), and T4's hand-back twin of T3 \
             repair 2 (a rejection handed back cancelling the other parked step), and T4 repair \
             1's two (a looping rejection landing a crashed answer's winner first, in process \
             and resumed), and T4 repair 2's one (a looping rejection handed back walking its \
             loop as in process), and MOD-138 M3 R1's five input-order cases (review finding 1: \
             a consumer waiting for an incomparable producer, the reversed direction, a two-way \
             pair, a cycle of waits, and a skipped producer), and R1's finding-6 one (a \
             rejection handed back beside an interrupted park ending the run as in process), \
             and MOD-163 M2's six memory cases (plan D11, D12, D18: an entry reaching every \
             phase of its project, closed entries kept out, an edit after `StartRun`, fan-out \
             siblings alike, a pre-MOD-163 snapshot, no entries no row), and MOD-139 M2 T3's \
             thirteen divided-node cases (plan D1-D5, D7, D8, D10, D13, D15-D17, with the resolve \
             refusals and what admission would refuse folded into one case by MOD-139 M3 T4), and MOD-139 M2 \
             T4's nine (a part retried alone, the exhausted divided step, its `fails` loop and \
             re-plan, and recovery per role), and MOD-139 M2 R1's six (a cancel, a lost lease \
             and a refusal stopping a parts round's pulls, a failed planner on recovery, and a \
             `fails` loop's cut-short retirement replayed twice over), and MOD-139 M3 T3's \
             fourteen integrate cases (plan D1-D9, Confirm 2(a), 3, ruling R-1, and T3 repair 2's \
             skip refused over a park that outranks the post-check), and MOD-139 M3 R1's two \
             (rulings R-5, R-6: an exhausted `integrate_incomplete` park rejected, not retried, \
             and a read error in integrate's recovery failing the run as the walk does), and \
             MOD-125 M2's four divided-step stops (plan D6), and MOD-125 M3 T3's ten (plan D3-D7, \
             D9: a stopped step's saved session reopened, a failed resume's fallback, no caps, no \
             rows, no banner, the planner, the pre-merge, integrate, and a stopped run's cancel on \
             this box and on none), and MOD-125 M3 T4's three (plan D4, D9: a stopped part before \
             its queued sibling, a `shared_serialized` candidate reacquired, the judge re-run), and MOD-125 M3 F1's two (review L3: a \
             stopped step beside a park resumed before the run parks again; review L6: a group of \
             reopened members assembling no prompt), and MOD-164 T6's twelve capture cases \
             (plan D8, D9, D11: no trigger, a capture with provenance, no light model, the switch \
             off, a failed capture, a failed run, a cancelled run, a cancel during the capture, \
             an uncited quote, a person's entry kept, a crash during the capture, and a \
             pre-MOD-164 snapshot), and MOD-164 F1's three (a capture after a walk cut still \
             finishing the run, a sibling ending during a live capture leaving it be, and a live \
             capture admitting nothing new) 264, and MOD-150 M2's named canonical recorded at \
             close-out (D7) 265, and MOD-132 M2 T3's sixteen driven-run cases (plan P6, P8, \
             P9: no stage row on a local run, prepare before the first node, the park at \
             collect, every repo collected, consent asked and given, a refusal retried, one \
             refused repo of two, a refused prepare, a stop and a crash during prepare, a \
             stopped collect re-parked, a cancel, the collect verb's refusals, the refused gate \
             answer, and capture after collect) 281, and its repair's three (no record for a \
             repo collect brought nothing, a collect that died before the run ended finished by \
             recovery, and a run left running over its parked collect row re-parked) 284, and MOD-132 \
             M2 R1's four (a collect that died before its unpark finished by a request, a running \
             run over a settled prepare row ended on recovery, a driven `pull_request` run's walk \
             making no run branch, and a prepared repo's checkout path registered again) 288, \
             and MOD-166 M1 T5's four capture pin and stamp cases (paths pinned at the run's \
             newest commit, missing paths dropped and no pin when none survive, only the item's \
             cited keys stamped, and no pin without a commit) 292, and MOD-166 M1 F2's three (a \
             pin in the repo keeping the most paths, an isolator error as no pin, a refused pin \
             written unpinned) 295, and MOD-166 M2 T4's twelve re-validation cases (plan D1-D10: a pin-suspect \
             entry re-confirmed, an amend superseding, a person's and a trusted entry kept suspect, no row \
             without a suspect entry, no light model, a malformed answer, a cancelled run, a cancel and a \
             crash during the turn, a diverged write, a declined entry not offered again) 307, and MOD-166 M2 \
             R1b's seven (a pin kept unless its whole diff was shown, a pack-cut diff, a path gone at \
             the head, an amend over a retired and over a re-confirmed entry, an unanswered and a too \
             large entry declined) 314, and MOD-135 M1's auto-mode close-out stop 315, and \
             MOD-44 M1 T6's ten run-host cases (plan P10, P11: an open before the first prepare, \
             a release at done, a refused open, a refused prepare, a cancel, a step's failure, a \
             refused open at collect, a local run, the sweep, a refused release) 325, and MOD-44 \
             M2 T8's eleven placed-run cases (plan P28, P29, P31: tree calls in the place only, a \
             local run beside it here, verify there, the recorded launch relayed, no launch, an \
             open before each session, a refused place, the placed shell, snapshot excerpts, \
             env files and pins there, a `copy` phase noted once) 336, and MOD-44 R1's driven \
             run with no repo on its place (O-H1) 337, and MOD-44 R1's multi-server run-host sweep \
             isolation (C-H1) 338, and MOD-44 M3 T8's six target-box cases (plan P47, P48: \
             selection on the child's rows, a local run's on this box's, a v1 resume resolved \
             there, the child's prompt profile, the tools' work box, the notes and lease kept \
             here) 344, and MOD-145 T6's six folder and repo-less cases (plan P15-P17, P19: a \
             folder-only run copied back after each done step, a folder conflict parked, a \
             repo-less run's session folder and its promotion, a folder-only step finished on \
             recovery, a driven run over a folder refused) 350, \
         and MOD-24's one (a cancel pending when a lease lapses is applied by the adoption, not retried) 351"
    );
}

/// `run_case` panics on a name it does not know, which is the whole point of its `match`:
/// running the list through it is what keeps [`CASES`] and the dispatcher in step. It is also
/// what makes T5's work mechanical — replacing a stub body cannot silently orphan its name.
/// Through [`run_all`], the loop a binding actually calls, which is that same walk.
#[tokio::test]
async fn every_case_name_dispatches() {
    run_all(&Demo).await;
}
