//! The `words` topic of `tests`.
#![cfg(test)]

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-115 M4 L-runs: the step in words (E10), the marks in their columns (D-18), the
// questions as kit modals (C7), the accents (E9) and the chord pressed (MD-A).
// -----------------------------------------------------------------------------------------

/// The fixture's first step at `(position, attempt, fanout_index)`, with a fresh id.
async fn at_slot(position: i32, attempt: i32, fanout_index: i32) -> RunStepSummary {
    RunStepSummary {
        id: StepId::new(),
        position,
        attempt,
        fanout_index,
        ..feat_1_runs().await[0].steps[0].clone()
    }
}

/// A fan-out slot at `(2, attempt)`: two candidates and their judge.
async fn fanned_out(attempt: i32) -> Vec<RunStepSummary> {
    vec![
        at_slot(2, attempt, 0).await,
        at_slot(2, attempt, 1).await,
        at_slot(2, attempt, -1).await,
    ]
}

/// E10: a step's place reads in words for every slot shape: nothing for a plain first try,
/// `try n` past the first attempt, `candidate n` (counted from one) in a fan-out slot and
/// `judge` for its judge, the try first when there are both. Its position is the row order.
#[tokio::test]
async fn every_slot_shape_reads_its_place_in_words() {
    let plain = at_slot(0, 1, 0).await;
    assert_eq!(place(&plain, std::slice::from_ref(&plain)), "");
    let retried = at_slot(0, 2, 0).await;
    assert_eq!(place(&retried, std::slice::from_ref(&retried)), "try 2");

    let slot = fanned_out(1).await;
    let places: Vec<String> = slot.iter().map(|step| place(step, &slot)).collect();
    assert_eq!(places, ["candidate 1", "candidate 2", "judge"]);

    let again = fanned_out(3).await;
    let places: Vec<String> = again.iter().map(|step| place(step, &again)).collect();
    assert_eq!(
        places,
        [
            "try 3 \u{b7} candidate 1",
            "try 3 \u{b7} candidate 2",
            "try 3 \u{b7} judge"
        ]
    );
    assert!(
        places.iter().all(|place| !place.contains('/')),
        "no slot id is left: {places:?}"
    );
}

/// E10: the step's name, its phase, leads its first line, and its second line opens with
/// its place in a column as wide as its run's widest place, so a fan-out's gates line up; a
/// run with no place opens the second line with the gate.
#[tokio::test]
async fn the_phase_leads_and_the_second_line_opens_with_the_place() {
    let theme = Theme::default();
    let slot = fanned_out(1).await;
    let lines: Vec<[String; 2]> = slot
        .iter()
        .map(|step| {
            step_lines(
                step,
                &slot,
                None,
                place_width(&slot),
                false,
                theme.accent,
                &theme,
            )
            .map(|l| text(&l))
        })
        .collect();
    assert!(lines[0][0].starts_with("  prd "), "{:?}", lines[0][0]);
    assert!(
        lines[0][1].starts_with("    candidate 1 approved"),
        "{:?}",
        lines[0][1]
    );
    assert!(
        lines[2][1].starts_with("    judge       approved"),
        "{:?}",
        lines[2][1]
    );
    let gates: Vec<Option<usize>> = lines
        .iter()
        .map(|[_, second]| column(second, "approved"))
        .collect();
    assert!(gates.iter().all(|gate| *gate == gates[0]), "{gates:?}");

    let plain = at_slot(0, 1, 0).await;
    let [_, second] = step_lines(
        &plain,
        std::slice::from_ref(&plain),
        None,
        place_width(std::slice::from_ref(&plain)),
        false,
        theme.accent,
        &theme,
    );
    assert!(
        text(&second).starts_with("    approved "),
        "{:?}",
        text(&second)
    );
}

/// `fanned_out(attempt)` with `who` as every step's agent/model and the `~36k !` indicator
/// when `figure`.
async fn fanned_out_by(attempt: i32, model: &str, figure: bool) -> Vec<RunStepSummary> {
    let mut slot = fanned_out(attempt).await;
    for step in &mut slot {
        step.agent_name = Some("claude".to_owned());
        step.model = Some(model.to_owned());
        step.prompt_tokens = figure.then_some(35_988);
        step.trimmed = figure;
    }
    slot
}

/// Repair 1 (review): no slot shape cuts its place or its tail. A retried fan-out's place
/// (`try 2 \u{b7} candidate 1`, 19 cells) reads whole, so its candidates stay told apart; a
/// tail that does not fit whole beside the place and the gate (`~36k ! claude/opus`, whole
/// at the old fixed 24 cells) wraps to a line of its own under the place, whole.
#[tokio::test]
async fn a_fanout_keeps_its_place_and_its_tail_whole() {
    let theme = Theme::default();
    for attempt in [1, 2, 12] {
        let slot = fanned_out_by(attempt, "claude-opus", true).await;
        for step in &slot {
            let lines = drawn(step, &slot, &theme);
            let whole = place(step, &slot);
            assert!(
                lines[1].starts_with(&format!("    {whole} ")),
                "the place whole: {lines:#?}"
            );
            assert_eq!(tail(step), "~36k ! claude/opus");
            assert!(
                lines.iter().any(|line| line.contains("~36k ! claude/opus")),
                "the tail whole: {lines:#?}"
            );
            assert!(
                lines.iter().all(|line| !line.contains('\u{2026}')),
                "nothing is cut: {lines:#?}"
            );
        }
    }
}

/// Repair 1: a tail that fits beside the place stays on the place's line (two lines, as
/// before the port), and a step with no place never wraps: its tail has the line's 28 cells.
#[tokio::test]
async fn a_tail_wraps_only_beside_a_place_it_does_not_fit() {
    let theme = Theme::default();
    let slot = fanned_out_by(1, "claude-opus", false).await;
    let lines = drawn(&slot[0], &slot, &theme);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert!(lines[1].contains("claude/opus"), "{lines:#?}");

    let wide = fanned_out_by(1, "claude-opus", true).await;
    let lines = drawn(&wide[0], &wide, &theme);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    assert!(
        lines[2].starts_with("    ~36k ! claude/opus"),
        "under the place: {lines:#?}"
    );
    assert!(
        !lines[1].contains("claude"),
        "not twice, nor cut on the place's line: {lines:#?}"
    );

    let mut plain = at_slot(0, 1, 0).await;
    plain.agent_name = Some(LONG_AGENT.to_owned());
    plain.model = Some(LONG_MODEL.to_owned());
    let lines = drawn(&plain, std::slice::from_ref(&plain), &theme);
    assert_eq!(lines.len(), 2, "no place, no wrap: {lines:#?}");
}

/// D-18, E10: every step status reads its mark (glyph and word) whole in the status column,
/// `↷ superseded` being the widest, and both of every step's lines stay the pane's 43 cells:
/// the phase at 2, the mark at 18, the usage at 31 and the duration at 38.
#[tokio::test]
async fn every_step_status_mark_fits_its_column() {
    let theme = Theme::default();
    let base = feat_1_runs().await[0].steps[0].clone();
    let widest = StepStatus::ALL
        .iter()
        .map(|&status| {
            let mark = label::step_status(status);
            cell_width(mark.glyph) + 1 + cell_width(mark.word)
        })
        .max();
    assert_eq!(widest, Some(STATUS_WIDTH), "the column is the widest mark");
    for &status in StepStatus::ALL {
        let mark = label::step_status(status);
        let step = RunStepSummary {
            status,
            ..base.clone()
        };
        for on_cursor in [false, true] {
            let lines = step_lines(
                &step,
                std::slice::from_ref(&step),
                None,
                place_width(std::slice::from_ref(&step)),
                on_cursor,
                theme.accent,
                &theme,
            );
            for line in &lines {
                assert_eq!(line.width(), PANE, "{status}: {:?}", text(line));
            }
            let chars: Vec<char> = text(&lines[0]).chars().collect();
            let cell = |from: usize, to: usize| -> String {
                chars[from..to].iter().collect::<String>().trim().to_owned()
            };
            assert_eq!(cell(2, 17), "prd", "{status}");
            assert_eq!(
                cell(18, 30),
                format!("{} {}", mark.glyph, mark.word),
                "{status}"
            );
            assert_eq!(cell(31, 37), usage_cell(step.usage.as_ref()), "{status}");
            assert_eq!(cell(38, 43), duration_cell(&step), "{status}");
            assert!(
                !text(&lines[0]).contains(status.as_str()) || status.as_str() == mark.word,
                "no raw status: {:?}",
                text(&lines[0])
            );
        }
    }
}

/// E10: a run reads its status mark and its kind and mode as words, and its two grid lines
/// are the pane's 43 cells for every status, kind and mode (`⚠ needs you`, `automatic`).
#[tokio::test]
async fn every_run_status_kind_and_mode_reads_as_words() {
    let theme = Theme::default();
    let run = feat_1_runs().await.remove(0);
    for &status in RunStatus::ALL {
        for &kind in RunKind::ALL {
            for &mode in RunMode::ALL {
                let lines = run_lines(
                    &RunSummary {
                        status,
                        kind,
                        mode,
                        ..run.clone()
                    },
                    false,
                    &theme,
                );
                let mark = label::run_status(status);
                for line in &lines[..2] {
                    assert_eq!(line.width(), PANE, "{:?}", text(line));
                }
                let first = text(&lines[0]);
                assert!(first.starts_with(label::run_kind(kind)), "{first:?}");
                assert!(
                    first.contains(&format!(" {} {} ", mark.glyph, mark.word)),
                    "{first:?}"
                );
                assert!(
                    text(&lines[1]).starts_with(label::run_mode(mode)),
                    "{:?}",
                    text(&lines[1])
                );
            }
        }
    }
}

/// E10: the gate cell reads the outcome's word, then `*` for a promoted step and `✓` for a
/// selected one; no outcome yet is `—`.
#[tokio::test]
async fn the_gate_cell_reads_the_outcome_in_words() {
    let base = feat_1_runs().await[0].steps[0].clone();
    for &outcome in GateOutcome::ALL {
        let step = RunStepSummary {
            gate_outcome: Some(outcome),
            promoted_at: Some(demo_at(1, 0)),
            selected: Some(true),
            ..base.clone()
        };
        assert_eq!(
            gate(&step),
            format!("{}*\u{2713}", label::gate_outcome(outcome))
        );
        assert!(cell_width(&gate(&step)) <= GATE_WIDTH);
    }
    let open = RunStepSummary {
        gate_outcome: None,
        ..base
    };
    assert_eq!(gate(&open), PENDING);
}

/// E10: the close-out's summary names the resolution's word and counts with `plural`: never
/// `1 runs` or `1 commit rows`.
#[test]
fn the_close_out_summary_counts_in_words() {
    assert_eq!(
        close_out_summary(&preview(), None, 0, 0),
        "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2"
    );
    let other = Preview {
        resolution: Resolution::Duplicate,
        runs: 2,
        rows: 1,
        ..preview()
    };
    assert_eq!(
        close_out_summary(&other, None, 0, 0),
        "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2"
    );
    // MOD-150 M2 D8: the standing canonical wins over a typed name; other resolutions name
    // no link at all.
    let standing = Preview {
        duplicate_of: Some("agy:FIX-1".to_owned()),
        ..other.clone()
    };
    assert_eq!(
        close_out_summary(&standing, Some("FIX-17"), 0, 0),
        "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2 \
             \u{b7} duplicate of agy:FIX-1"
    );
    assert_eq!(
        close_out_summary(&other, Some("FIX-17"), 0, 0),
        "close FEAT-1 as duplicate \u{b7} 2 runs \u{b7} 1 commit row \u{b7} summary v2 \
             \u{b7} duplicate of FIX-17"
    );
    let done = Preview {
        duplicate_of: Some("FIX-17".to_owned()),
        superseded_by: vec!["FIX-2".to_owned()],
        ..preview()
    };
    assert_eq!(
        close_out_summary(&done, None, 0, 0),
        close_out_summary(&preview(), None, 0, 0)
    );
    // MOD-135 M3 D8: accepted follow-ups come after the re-confirms; none adds nothing.
    assert_eq!(
        close_out_summary(&preview(), None, 1, 2),
        "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             re-confirms 1 citation \u{b7} creates 2 follow-ups"
    );
    assert_eq!(
        close_out_summary(&preview(), None, 0, 1),
        "close FEAT-1 as done \u{b7} 1 run \u{b7} 3 commit rows \u{b7} summary v2 \u{b7} \
             creates 1 follow-up"
    );
}

/// C7: the close-out's warning is a kit question over the Runs content: its summary inside
/// the box, its keys on the box's bottom border whole at the pane's 43 columns, and none on
/// the pane, nor a footer row under the list.
#[tokio::test]
async fn the_close_out_warning_asks_in_a_modal() {
    let shell = Shell::new();
    let pane = warned(&shell).await;
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
    let (inside, border) = asked(&rows, "Close out");
    assert!(
        inside.contains("close FEAT-1 as done") && inside.contains("commit rows"),
        "{rows:#?}"
    );
    assert!(
        border.contains("\u{2190}/\u{2192} resolution \u{b7} y next \u{b7} n cancel"),
        "the keys, whole, on the border: {border:?}"
    );
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
    assert!(pane.footer(PANE_WIDTH, &shell.theme).is_empty());
    assert!(
        rows.iter().any(|row| row.contains("kind   status")),
        "the list stays under it: {rows:#?}"
    );
}

/// C7: the typed stage asks for the key in the same box: the summary, then the line naming the
/// key and what is typed on its own row, `field.submit`'s keys on its border.
#[tokio::test]
async fn the_typed_close_out_asks_for_the_key_in_the_modal() {
    let shell = Shell::new();
    let mut pane = warned(&shell).await;
    pane.on_key(key(KeyCode::Char('y')), &mut shell.ctx());
    type_text(&mut pane, &shell, "FEAT");
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
    let (inside, border) = asked(&rows, "Close out");
    assert!(inside.contains("close FEAT-1 as done"), "{rows:#?}");
    assert!(inside.contains("type FEAT-1 to close it:"), "{rows:#?}");
    // What is typed is on its own row, the whole content width (MOD-81).
    assert!(
        rows.iter()
            .any(|row| row.split('\u{2502}').any(|cell| cell.trim() == "FEAT")),
        "{rows:#?}"
    );
    assert!(
        border.contains("Enter close \u{b7} Esc cancel"),
        "{border:?}"
    );
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
}

/// C7: `c` asks whether to cancel the run in a kit question, its answers on the border.
#[tokio::test]
async fn the_cancel_question_is_a_modal() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    let rows = drawn_at(&pane, &shell, PANE_WIDTH, 20);
    let (inside, border) = asked(&rows, "Cancel run");
    assert!(inside.contains("cancel this run?"), "{rows:#?}");
    assert!(
        border.contains("y cancel it \u{b7} n keep it"),
        "{border:?}"
    );
    assert!(pane.key_hint(Keys::compiled(), &shell.theme).is_none());
}

/// The questions name their keys through the keys in force: a rebound `confirm.yes` is on
/// the border.
#[tokio::test]
async fn the_questions_name_a_rebound_answer() {
    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    let rebound = crate::keys::load_str("version = 2\n[confirm]\nyes = \"Y\"\n").expect("loads");
    let question = pane.question(&rebound).expect("the cancel question");
    assert_eq!(question.hint, "Y cancel it \u{b7} n keep it");
}
