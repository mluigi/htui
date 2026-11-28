//! The `rows` topic of `tests`.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn a_runs_reply_puts_the_cursor_on_the_first_step() {
    let shell = Shell::new();
    let pane = pane(&shell).await;
    assert_eq!(pane.entries().len(), 4, "the FEAT-1 run has four steps");
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD));
}

#[tokio::test]
async fn the_step_cursor_moves_and_clamps_at_both_ends() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;

    assert_eq!(
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN));

    for _ in 0..8 {
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    }
    assert_eq!(
        pane.selected_step(),
        Some(ids::STEP_REVIEW),
        "the cursor stops on the last step rather than running off it"
    );

    for _ in 0..8 {
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
    }
    assert_eq!(
        pane.selected_step(),
        Some(ids::STEP_PRD),
        "and stops on the first going back"
    );
}

/// MOD-115 M2 §7: with the detail focused the list's motion moves the step cursor, a row as
/// `J` and `K` do, or to either end; nothing is asked of the store.
#[tokio::test]
async fn a_step_moves_the_step_cursor_as_j_and_k_do() {
    use crate::ui::kit::scroll::Step;

    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    assert_eq!(pane.step(Step::Down, &shell.ctx()), Handled::Consumed);
    assert_eq!(pane.selected_step(), Some(ids::STEP_PLAN), "a row, as `J`");
    assert_eq!(pane.step(Step::Bottom, &shell.ctx()), Handled::Consumed);
    assert_eq!(
        pane.selected_step(),
        Some(ids::STEP_REVIEW),
        "the last step"
    );
    assert_eq!(pane.step(Step::Down, &shell.ctx()), Handled::Consumed);
    assert_eq!(pane.selected_step(), Some(ids::STEP_REVIEW), "clamped");
    assert_eq!(pane.step(Step::Top, &shell.ctx()), Handled::Consumed);
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD), "the first step");
    assert_eq!(pane.step(Step::Up, &shell.ctx()), Handled::Consumed);
    assert_eq!(pane.selected_step(), Some(ids::STEP_PRD), "clamped");
    assert!(shell.emit.take().is_empty(), "a cursor move reads nothing");
}

#[tokio::test]
async fn enter_emits_a_replay_of_the_step_under_the_cursor() {
    let shell = Shell::new();
    let mut pane = pane(&shell).await;
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());

    assert_eq!(
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx()),
        Handled::Consumed
    );
    let emitted = shell.emit.take();
    assert_eq!(emitted.len(), 1);
    assert!(
        matches!(&emitted[0], Action::Replay { step_id } if *step_id == ids::STEP_PLAN),
        "the pane names the step and nothing else: {:?}",
        emitted[0]
    );
}

/// A pane with nothing to replay consumes neither `Enter` nor a cursor it does not have, so
/// the Backlog tab's own keys are what answer it.
#[tokio::test]
async fn a_pane_with_no_step_passes_enter_on() {
    let shell = Shell::new();
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_ANA_2));

    assert_eq!(pane.selected_step(), None);
    assert_eq!(
        pane.on_key(key(KeyCode::Enter), &mut shell.ctx()),
        Handled::Pass
    );
    assert!(shell.emit.is_empty());
    pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
    assert_eq!(pane.selected_step(), None, "nothing to move over");
}

/// D106: the fixture's `implement` step is the one with a `trim_record`, and its figure leads
/// the tail of the step's second line, after the gate (the run has no place column).
#[tokio::test]
async fn a_step_with_a_trim_record_takes_two_lines() {
    let shell = Shell::new();
    let pane = pane(&shell).await;
    let lines = lines(&pane, &shell);
    let at = lines
        .iter()
        .position(|line| line.contains("implement"))
        .expect("the `implement` step is listed");
    let second = lines
        .get(at + 1)
        .expect("the `implement` row has a second line");
    assert!(
        second.contains("~36k"),
        "the figure sits on the step's second line, not on the row above: {second:?}"
    );
    assert_eq!(
        column(second, "~36k"),
        Some(INDENT + GATE_WIDTH + 1),
        "and after the gate: the tail leads with the figure"
    );
}

/// MOD-80 D1: a running run or step is `running`, a parked one a `warning`; cyan is focus.
#[test]
fn run_and_step_statuses_take_the_running_and_warning_roles() {
    let theme = Theme::default();
    assert_eq!(run_style(&theme, RunStatus::Running), theme.running);
    assert_eq!(
        run_style(&theme, RunStatus::AwaitingApproval),
        theme.warning
    );
    assert_eq!(step_style(&theme, StepStatus::Running), theme.running);
    assert_eq!(
        step_style(&theme, StepStatus::AwaitingApproval),
        theme.warning
    );
}

/// The `!` is `trimmed`, the figure is `estimated_after`, and neither clips at [`PANE_WIDTH`]
/// (hazard H-26).
#[tokio::test]
async fn the_figure_is_thousands_with_a_bang_when_trimmed() {
    let shell = Shell::new();
    let pane = pane(&shell).await;
    assert!(
        lines(&pane, &shell)
            .iter()
            .any(|line| line.contains("~36k !")),
        "the demo record is 35 988 tokens with four dropped sections"
    );

    assert_eq!(figure(812), "~812", "under a thousand is exact");
    assert_eq!(figure(999), "~999");
    assert_eq!(figure(1_000), "~1k");
    assert_eq!(
        figure(35_988),
        "~36k",
        "thousands round rather than truncate"
    );
    assert_eq!(figure(35_499), "~35k");
    assert_eq!(figure(999_499), "~999k");
    assert_eq!(figure(999_500), "~1.0M", "and never render as `~1000k`");
    assert_eq!(figure(1_234_567), "~1.2M");
    assert_eq!(figure(0), "~0");
    assert_eq!(
        figure(-7),
        "~-7",
        "a malformed record renders, it does not panic"
    );
    assert_eq!(figure(35_988), "~36k");

    // Hazard H-26 over the whole domain, not just the plausible part of it: `estimated_after`
    // is an untyped `JSONB` number and the cell it lands in does not grow.
    for tokens in [0, 999, 1_000, 999_500, 35_988, i32::MAX, i32::MIN] {
        let step = RunStepSummary {
            prompt_tokens: Some(tokens),
            trimmed: true,
            ..feat_1_runs().await[0].steps[0].clone()
        };
        let rendered = indicator(&step).expect("a step with a figure has a second line");
        assert!(
            cell_width(&rendered) <= INDICATOR_WIDTH,
            "`{rendered}` does not fit the narrowest tail"
        );
    }
}

/// MOD-76 D3 (R-44): a trailing `-YYYYMMDD` goes, then a leading `{agent}-`.
#[test]
fn the_model_loses_its_date_and_its_agent_prefix() {
    assert_eq!(
        who(Some("claude"), Some("claude-sonnet-4-5-20250929")),
        "claude/sonnet-4-5"
    );
    assert_eq!(
        who(Some("x"), Some("sonnet-4-5-20250929")),
        "x/sonnet-4-5",
        "the date goes without a prefix to strip"
    );
    assert_eq!(
        who(Some("claude"), Some("claude-sonnet-4-5")),
        "claude/sonnet-4-5",
        "the prefix goes without a date to drop"
    );
}

/// MOD-76 D3.3 (R-44): a model no rule matches is kept, and so is one a rule would empty.
#[test]
fn a_model_no_rule_matches_or_would_empty_is_kept() {
    for (agent, model) in [
        ("claude", "sonnet"),
        ("agy", "default"),
        ("scripted", "sonnet"),
    ] {
        assert_eq!(who(Some(agent), Some(model)), format!("{agent}/{model}"));
    }
    assert_eq!(
        who(Some("claude"), Some("claude-")),
        "claude/claude-",
        "the prefix alone is kept"
    );
    assert_eq!(
        who(Some("claude"), Some("-20250929")),
        "claude/-20250929",
        "the date alone is kept"
    );
    for tail in ["-2025092", "-202509290", "-2025092x"] {
        let model = format!("sonnet{tail}");
        assert_eq!(
            who(Some("claude"), Some(&model)),
            format!("claude/{model}"),
            "`{tail}` is not eight digits"
        );
    }
}

/// MOD-76 D3.4 (R-44): a missing agent or model is still [`PENDING`].
#[test]
fn a_missing_agent_or_model_is_a_dash() {
    assert_eq!(who(None, Some("m")), "\u{2014}/m");
    assert_eq!(who(Some("a"), None), "a/\u{2014}");
    assert_eq!(who(None, None), "\u{2014}/\u{2014}");
}

/// MOD-76 D3 (R-44): `claude/sonnet-4-5` (17 columns) fits beside `~36k ! ` in the 24-column
/// tail, uncut.
#[tokio::test]
async fn an_abbreviated_model_fits_beside_the_widest_indicator() {
    let step = RunStepSummary {
        prompt_tokens: Some(35_988),
        trimmed: true,
        agent_name: Some("claude".to_owned()),
        model: Some("claude-sonnet-4-5-20250929".to_owned()),
        ..feat_1_runs().await[0].steps[0].clone()
    };
    let theme = Theme::default();
    let [_, second] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        false,
        theme.accent,
        &theme,
    );
    assert_eq!(second.width(), PANE, "{:?}", text(&second));
    let rendered = text(&second);
    assert!(
        rendered.trim_end().ends_with("~36k ! claude/sonnet-4-5"),
        "{rendered:?}"
    );
    assert!(
        !rendered.contains('\u{2026}'),
        "nothing is cut: {rendered:?}"
    );
}

/// Every step is two lines (D169), whether or not it has a prompt record: the second line
/// always carries the gate and the agent/model, so the figure no longer decides the height.
#[tokio::test]
async fn every_step_takes_two_lines() {
    let shell = Shell::new();
    let pane = pane(&shell).await;
    let lines = lines(&pane, &shell);
    for phase in ["prd", "plan", "implement", "review"] {
        let at = lines
            .iter()
            .position(|line| line.contains(phase))
            .unwrap_or_else(|| panic!("the `{phase}` step is listed"));
        let next = lines.get(at + 1).map_or("", String::as_str);
        let gate = next
            .chars()
            .skip(INDENT)
            .take(GATE_WIDTH)
            .collect::<String>();
        assert!(
            next.chars().take(INDENT).all(|c| c == ' ') && !gate.trim().is_empty(),
            "`{phase}`'s second line starts with its gate at the status column: {next:?}"
        );
    }
    assert_eq!(
        lines.iter().filter(|line| line.contains('~')).count(),
        1,
        "exactly one step carries a prompt figure"
    );
    assert_eq!(
        lines.iter().filter(|line| !line.is_empty()).count(),
        2 + 2 + 4 * 2,
        "the header, the run and four two-line steps (ANA-26 §8's browse row is the shell's \
             hint row since MOD-67 M6 T2)"
    );
}

/// R-3: a parked step's reason takes a third line under its two, indented to the status
/// column; a step without a note keeps two.
#[tokio::test]
async fn a_parked_step_shows_its_reason_on_a_third_line() {
    const NOTE: &str = "judge failed: orderings disagree";
    let shell = Shell::new();
    let mut runs = feat_1_runs().await;
    runs[0].steps[2].status = StepStatus::AwaitingApproval;
    runs[0].steps[2].gate_note = Some(NOTE.to_owned());
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    let _ = shell.emit.take();
    let lines = lines(&pane, &shell);
    let at = lines
        .iter()
        .position(|line| line.contains("implement"))
        .expect("the `implement` step is listed");
    let third = lines.get(at + 2).expect("the parked step has a third line");
    assert!(
        third.starts_with(&" ".repeat(INDENT)) && third.contains(NOTE),
        "the reason sits on the third line, indented: {third:?}"
    );
    assert!(
        !lines.get(at + 3).is_some_and(|line| line.contains(NOTE)),
        "once"
    );
    assert_eq!(
        lines.iter().filter(|line| !line.is_empty()).count(),
        2 + 2 + 4 * 2 + 1,
        "only the parked step with a note grew"
    );
}

/// MOD-80 review M1: what waits on a person reads as a warning, not as focus: a pending
/// cancel, a parked step's reason, the `asks:` line and the waiting-for-the-walk line.
#[tokio::test]
async fn the_lines_that_need_a_person_are_warnings() {
    let theme = Theme::default();
    // The styled, non-blank spans of `line`.
    let styles = |line: &Line<'static>| -> Vec<Style> {
        line.spans
            .iter()
            .filter(|span| !span.content.trim().is_empty())
            .map(|span| span.style)
            .collect()
    };
    let run = feat_1_runs().await.remove(0);
    let lines = run_lines(&run, true, &theme);
    let cancel = lines
        .iter()
        .find(|line| text(line).trim() == CANCEL_REQUESTED_LINE)
        .expect("a pending cancel has its line");
    assert_eq!(styles(cancel), [theme.warning], "cancel requested");

    let mut step = run.steps[0].clone();
    step.status = StepStatus::AwaitingApproval;
    step.gate_note = Some("needs a second look".to_owned());
    let note = note_line(&step, &theme).expect("a parked step with a note has a line");
    assert_eq!(styles(&note), [theme.warning], "the parked reason");

    let pending = pending_on(
        ids::RUN_1,
        ids::STEP_PRD,
        Some("execute: cargo test"),
        two_options(),
    );
    let [asks, _] = permission_lines(&pending, Keys::compiled(), &theme);
    assert_eq!(styles(&asks), [theme.warning], "the asks: line");

    let shell = Shell::new();
    let (mut pane, _) = driven(&shell, true).await;
    pane.on_reply(
        &StoreReply::RunStream(RunFrame {
            item: ids::HTUI_FEAT_1,
            run: Some(ids::RUN_1),
            kind: FrameKind::Waiting,
        }),
        &mut shell.ctx(),
    );
    let (listed, _) = pane.list_lines(Keys::compiled(), &theme);
    let waiting = listed
        .iter()
        .find(|line| text(line).trim() == WAITING_LINE)
        .expect("the list shows the wait");
    assert_eq!(waiting.style, theme.warning, "the list's waiting line");
    let run = pane
        .runs
        .iter()
        .find(|run| run.id == ids::RUN_1)
        .expect("RUN_1 is listed");
    let head = pane.flow_head(run, Keys::compiled(), &theme);
    let waiting = head
        .iter()
        .find(|line| text(line).trim() == WAITING_LINE)
        .expect("the flow head shows the wait");
    assert_eq!(waiting.style, theme.warning, "the flow head's waiting line");
}

/// R-3: the reason line is the pane's 43 columns whatever the note holds, cut with
/// `cells::ELLIPSIS`.
#[tokio::test]
async fn a_reason_line_is_forty_three_columns_whatever_the_note() {
    let theme = Theme::default();
    let mut step = feat_1_runs().await[0].steps[0].clone();
    step.status = StepStatus::AwaitingApproval;
    let note = format!("first\nsecond\tthird {}", "x".repeat(300));
    step.gate_note = Some(note);
    let line = note_line(&step, &theme).expect("a parked step with a note has a line");
    assert_eq!(line.width(), PANE);
    assert!(text(&line).ends_with(cells::ELLIPSIS), "{:?}", text(&line));
    assert!(text(&line).chars().all(|c| !c.is_control()));
    step.gate_note = Some(String::new());
    assert!(note_line(&step, &theme).is_none(), "an empty note is none");
    step.gate_note = Some("a note".to_owned());
    step.status = StepStatus::Running;
    assert!(note_line(&step, &theme).is_none(), "only a parked step");
}

/// The text of the list's lines, trailing blanks trimmed: every line, where [`lines`] stops at
/// the test terminal's sixteen rows.
fn list_text(pane: &RunsTab, theme: &Theme) -> Vec<String> {
    pane.list_lines(Keys::compiled(), theme)
        .0
        .iter()
        .map(|line| text(line).trim_end().to_owned())
        .collect()
}

/// MOD-37 M5 (ANA-27 T5): a step whose promoted chat opened without its context carries two
/// more lines, verbatim and indented to the status column, after R-3's reason when both exist.
/// `resumed` adds nothing, and the lines show at any status.
#[tokio::test]
async fn an_opening_without_its_context_adds_two_lines_under_the_step() {
    const NOTE: &str = "judge failed: orderings disagree";
    let shell = Shell::new();
    let mut runs = feat_1_runs().await;
    runs[0].steps[2].status = StepStatus::AwaitingApproval;
    runs[0].steps[2].gate_note = Some(NOTE.to_owned());
    runs[0].steps[2].opening = Some(StepOpening::ResumeFailed);
    runs[0].steps[1].opening = Some(StepOpening::Resumed);
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(runs.clone()), &mut shell.ctx());
    let _ = shell.emit.take();
    let lines = lines(&pane, &shell);
    let at = lines
        .iter()
        .position(|line| line.contains("implement"))
        .expect("the `implement` step is listed");
    assert!(
        lines[at + 2].contains(NOTE),
        "R-3's reason comes first: {lines:#?}"
    );
    assert_eq!(lines[at + 3], "    resume failed; context not carried;");
    assert_eq!(lines[at + 4], "    handoff prompt only");
    assert_eq!(
        lines.iter().filter(|line| !line.is_empty()).count(),
        2 + 2 + 4 * 2 + 1 + 2,
        "only the parked step grew: its reason and its two opening lines; `resumed` adds none"
    );

    // A step that is done still says how its chat opened. Seventeen lines are more than the
    // test terminal's rows, so the list itself is read.
    runs[0].steps[0].opening = Some(StepOpening::Handoff);
    pane.on_reply(&StoreReply::Runs(runs), &mut shell.ctx());
    let _ = shell.emit.take();
    let lines = list_text(&pane, &shell.theme);
    let at = lines
        .iter()
        .position(|line| line.contains("prd"))
        .expect("the `prd` step is listed");
    assert_eq!(lines[at + 2], "    context not carried;");
    assert_eq!(lines[at + 3], "    handoff prompt only");
    assert_eq!(lines.len(), 2 + 4 * 2 + 1 + 2 + 2, "{lines:#?}");
}

/// MOD-37 M5 (blueprint H-3, A-6): neither opening sentence fits the 35 free columns whole, so
/// each is two lines split at `; `, verbatim, and no line is cut or wider than the pane.
#[tokio::test]
async fn opening_lines_fit_the_pane_and_are_never_cut() {
    let theme = Theme::default();
    let mut step = feat_1_runs().await[0].steps[0].clone();
    for (opening, parts) in [
        (StepOpening::Handoff, OPENING_HANDOFF),
        (StepOpening::ResumeFailed, OPENING_RESUME_FAILED),
    ] {
        step.opening = Some(opening);
        let lines = opening_lines(&step, &theme);
        assert_eq!(lines.len(), 2, "{opening}: two lines");
        for (line, part) in lines.iter().zip(parts) {
            assert!(line.width() <= PANE, "{opening}: {:?}", text(line));
            let shown = text(line);
            assert!(!shown.trim_end().ends_with(cells::ELLIPSIS), "{shown:?}");
            assert_eq!(
                shown.trim_end(),
                format!("{}{part}", " ".repeat(INDENT)),
                "{opening}: verbatim, at the status column"
            );
        }
    }
    for opening in [Some(StepOpening::Resumed), None] {
        step.opening = opening;
        assert!(opening_lines(&step, &theme).is_empty(), "{opening:?}");
    }
    assert_eq!(
        OPENING_HANDOFF.join(" "),
        htui_orch::promote::CONTEXT_NOT_CARRIED
    );
    assert_eq!(
        OPENING_RESUME_FAILED.join(" "),
        format!("resume failed; {}", htui_orch::promote::CONTEXT_NOT_CARRIED)
    );
}

/// Every fixture step, plus the synthetic extremes of blueprint §9.6.
async fn extremes() -> Vec<RunStepSummary> {
    let mut steps = feat_1_runs().await[0].steps.clone();
    let base = steps[0].clone();
    steps.push(RunStepSummary {
        phase_name: "research:judge".to_owned(),
        position: 123,
        attempt: 45,
        fanout_index: -1,
        ..base.clone()
    });
    steps.push(RunStepSummary {
        status: StepStatus::AwaitingApproval,
        gate_outcome: Some(GateOutcome::Rejected),
        promoted_at: Some(demo_at(1, 0)),
        selected: Some(true),
        ..base.clone()
    });
    steps.push(RunStepSummary {
        prompt_tokens: Some(i32::MIN),
        trimmed: true,
        agent_name: Some(LONG_AGENT.to_owned()),
        model: Some(LONG_MODEL.to_owned()),
        ..base.clone()
    });
    steps.push(RunStepSummary {
        usage: Some(json!({ "cost_micros": i64::MAX })),
        started_at: Some(demo_at(0, 0)),
        finished_at: Some(demo_at(0, 0) + TimeDelta::hours(1_000)),
        ..base.clone()
    });
    steps.push(RunStepSummary {
        usage: Some(json!({ "input_tokens": i64::MAX, "output_tokens": i64::MAX })),
        status: StepStatus::Superseded,
        ..base.clone()
    });
    // MOD-76 D3 (R-44): the widest indicator beside a dated, agent-prefixed model.
    steps.push(RunStepSummary {
        prompt_tokens: Some(35_988),
        trimmed: true,
        agent_name: Some("claude".to_owned()),
        model: Some("claude-sonnet-4-5-20250929".to_owned()),
        ..base
    });
    steps
}

/// D169, D197: every step line is exactly the pane's 43 columns, with each field in its own
/// column (MOD-115 M4 E10): phase at 2, status mark at 18, usage at 31 and duration at 38;
/// the second line's place column as wide as the run's widest place.
#[tokio::test]
async fn every_step_row_fits_forty_three_columns() {
    let theme = Theme::default();
    let steps = extremes().await;
    let places = place_width(&steps);
    assert_eq!(
        places,
        cell_width("try 45 \u{b7} judge"),
        "the judge's place is the widest"
    );
    for step in &steps {
        for on_cursor in [false, true] {
            let [first, second] = step_lines(
                step,
                &steps,
                None,
                place_width(&steps),
                on_cursor,
                theme.accent,
                &theme,
            );
            let wrapped = tail_line(step, place_width(&steps), &theme);
            for line in [&first, &second].into_iter().chain(wrapped.as_ref()) {
                assert_eq!(
                    line.width(),
                    PANE,
                    "{:?} is not {PANE} columns wide",
                    text(line)
                );
            }
            let chars: Vec<char> = text(&first).chars().collect();
            for gap in [1, 17, 30, 37] {
                assert_eq!(
                    chars[gap], ' ',
                    "column {gap} separates two cells: {chars:?}"
                );
            }
            let cell = |from: usize, to: usize| -> String {
                chars[from..to].iter().collect::<String>().trim().to_owned()
            };
            assert_eq!(
                cell(2, 17),
                cells::fit(&step.phase_name, PHASE_WIDTH).trim(),
                "the phase starts at column 2"
            );
            assert_eq!(
                cell(18, 30),
                mark_text(label::step_status(step.status)),
                "the status mark starts at column 18"
            );
            assert_eq!(cell(31, 37), usage_cell(step.usage.as_ref()), "usage at 31");
            assert_eq!(cell(38, 43), duration_cell(step), "duration at 38");
            assert_eq!(chars[0], if on_cursor { '\u{25b8}' } else { ' ' });

            let tail: Vec<char> = text(&second).chars().collect();
            assert!(tail[..INDENT].iter().all(|c| *c == ' '), "{tail:?}");
            assert_eq!(tail[INDENT + places], ' ', "{tail:?}");
            assert_eq!(tail[INDENT + places + 1 + GATE_WIDTH], ' ', "{tail:?}");
        }
    }

    assert!(
        text(&judge_line(&steps, &theme)).starts_with("    try 45 \u{b7} judge"),
        "the judge's place opens its second line: {:?}",
        text(&judge_line(&steps, &theme))
    );
    let [_, gate] = step_lines(
        &steps[5],
        &steps,
        None,
        place_width(&steps),
        false,
        theme.accent,
        &theme,
    );
    assert!(
        text(&gate).contains("rejected*\u{2713}"),
        "promoted and selected both mark the gate: {:?}",
        text(&gate)
    );
    // Repair 1: beside the judge's 14-cell place the long tail wraps to its own line.
    let long = tail_line(&steps[6], place_width(&steps), &theme)
        .expect("a long tail beside a place wraps");
    assert!(
        text(&long).trim_end().ends_with('\u{2026}'),
        "a long agent/model is cut with `…`: {:?}",
        text(&long)
    );
    assert!(text(&long).contains("~-2147.5M !"), "{:?}", text(&long));
}

/// The second line of [`extremes`]'s judge.
fn judge_line(steps: &[RunStepSummary], theme: &Theme) -> Line<'static> {
    let [_, second] = step_lines(
        &steps[4],
        steps,
        None,
        place_width(steps),
        false,
        theme.accent,
        theme,
    );
    second
}

/// E10: the place names the fan-out candidates from one, and the judge by its word; a step
/// alone in its slot has none, and its line opens with the phase.
#[tokio::test]
async fn a_fanout_slot_names_its_candidates() {
    let base = feat_1_runs().await[0].steps[0].clone();
    let steps: Vec<RunStepSummary> = [0, 1, -1]
        .into_iter()
        .map(|fanout_index| RunStepSummary {
            position: 2,
            attempt: 1,
            fanout_index,
            ..base.clone()
        })
        .collect();
    let theme = Theme::default();
    let places: Vec<String> = steps
        .iter()
        .map(|step| {
            let [_, second] = step_lines(
                step,
                &steps,
                None,
                place_width(&steps),
                false,
                theme.accent,
                &theme,
            );
            text(&second)
                .chars()
                .skip(INDENT)
                .take(place_width(&steps))
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    assert_eq!(places, ["candidate 1", "candidate 2", "judge"]);

    let [single, second] = step_lines(
        &base,
        std::slice::from_ref(&base),
        None,
        place_width(std::slice::from_ref(&base)),
        false,
        theme.accent,
        &theme,
    );
    assert!(
        text(&single).starts_with("  prd      "),
        "a step alone in its slot leads with its phase: {:?}",
        text(&single)
    );
    assert!(
        text(&second).starts_with("    approved"),
        "and has no place: {:?}",
        text(&second)
    );
}

/// D169: a run with a `failure` gains a third header line, fitted to the pane.
#[tokio::test]
async fn a_run_with_a_failure_gets_a_third_line_that_fits() {
    let theme = Theme::default();
    let run = feat_1_runs().await.remove(0);
    assert_eq!(
        run_lines(&run, false, &theme).len(),
        2,
        "no failure, two lines"
    );

    let failed = RunSummary {
        status: RunStatus::Failed,
        failure: Some(format!(
            "stage 3 refused the prompt:\n{}",
            "a sentence far too long for the pane ".repeat(3)
        )),
        ..run
    };
    let lines = run_lines(&failed, false, &theme);
    assert_eq!(lines.len(), 3);
    let third = text(&lines[2]);
    assert_eq!(lines[2].width(), PANE, "{third:?}");
    assert!(
        third.starts_with("stage 3 refused the prompt: a"),
        "{third:?}"
    );
    assert!(third.ends_with('\u{2026}'), "{third:?}");
}

/// The run grid (MOD-115 M4 E10): the status column holds the widest run mark, and the mode
/// runs under the kind and the status; `awaiting_approval` reads `⚠ needs you`.
#[tokio::test]
async fn the_run_lines_keep_the_run_grid() {
    let theme = Theme::default();
    let [kind, mode] = header_lines(&theme);
    assert_eq!(
        text(&kind).trim_end(),
        "kind   status      box          started"
    );
    assert_eq!(
        text(&mode).trim_end(),
        format!("mode{}finished", " ".repeat(28))
    );

    let run = feat_1_runs().await.remove(0);
    let lines = run_lines(&run, false, &theme);
    assert_eq!(
        text(&lines[0]).trim_end(),
        "graph  \u{25cf} done      DESKTOP-HTUI 09-02 08:00"
    );
    assert_eq!(
        text(&lines[1]).trim_end(),
        format!("manual{}09-02 12:00", " ".repeat(26))
    );

    let parked = RunSummary {
        status: RunStatus::AwaitingApproval,
        finished_at: None,
        ..run
    };
    let lines = run_lines(&parked, false, &theme);
    assert!(
        text(&lines[0]).starts_with("graph  \u{26a0} needs you DESKTOP-HTUI"),
        "{:?}",
        text(&lines[0])
    );
    assert_eq!(
        text(&lines[1]).trim_end(),
        format!("manual{}\u{2014}", " ".repeat(26))
    );
}

/// MOD-130 M4 P1: a plain local run (the default target, the default source), a chat run and
/// a run queued before M2 read exactly as they did: no target line.
#[tokio::test]
async fn a_local_default_run_adds_no_target_line() {
    let theme = Theme::default();
    let run = feat_1_runs().await.remove(0);
    assert_eq!(run_lines(&run, false, &theme).len(), 2, "no target: chat");
    let local = placed(
        run,
        LOCAL_TARGET_ID,
        LOCAL_TARGET_NAME,
        TargetSource::Default,
    );
    assert!(target_line(&local, &theme).is_none());
    assert_eq!(run_lines(&local, false, &theme).len(), 2);
}

/// P1: a local run a level pinned names its target and the level.
#[tokio::test]
async fn a_pinned_local_run_names_its_target_and_level() {
    let theme = Theme::default();
    let run = placed(
        feat_1_runs().await.remove(0),
        LOCAL_TARGET_ID,
        LOCAL_TARGET_NAME,
        TargetSource::Project,
    );
    let lines = run_lines(&run, false, &theme);
    assert_eq!(lines.len(), 3);
    assert_eq!(
        text(&lines[2]).trim_end(),
        "runs on this box \u{b7} from project"
    );
}

/// P1: a child-box run reads its target and the level, dimmed, under the mode line.
#[tokio::test]
async fn a_child_box_run_names_its_target() {
    let theme = Theme::default();
    let run = placed(
        feat_1_runs().await.remove(0),
        TargetId::new(),
        "docker-here",
        TargetSource::Item,
    );
    let lines = run_lines(&run, false, &theme);
    assert_eq!(lines.len(), 3);
    assert_eq!(
        text(&lines[2]).trim_end(),
        "runs on docker-here \u{b7} from item"
    );
    assert_eq!(lines[2].spans[0].style, theme.dim);
}

/// P1: a long target name is clipped to the pane like the lines around it.
#[tokio::test]
async fn a_long_target_name_is_clipped_to_the_pane() {
    let theme = Theme::default();
    let run = placed(
        feat_1_runs().await.remove(0),
        TargetId::new(),
        &"a-target-with-a-very-long-name ".repeat(3),
        TargetSource::Workspace,
    );
    let line = target_line(&run, &theme).expect("a child target names itself");
    assert_eq!(line.width(), PANE, "{:?}", text(&line));
    assert!(text(&line).ends_with('\u{2026}'), "{:?}", text(&line));
    assert!(text(&line).starts_with("runs on a-target-with"));
}

/// P1: a target whose row no longer answers still shows the line.
#[tokio::test]
async fn a_missing_target_row_reads_a_removed_target() {
    let theme = Theme::default();
    let run = RunSummary {
        target_id: Some(TargetId::new()),
        target_name: None,
        target_source: Some(TargetSource::Settings),
        ..feat_1_runs().await.remove(0)
    };
    let line = target_line(&run, &theme).expect("the line stays");
    assert_eq!(
        text(&line).trim_end(),
        "runs on a removed target \u{b7} from settings"
    );
}

/// D17: a chat run has no target, so nothing is shown for it.
#[tokio::test]
async fn a_chat_run_adds_no_target_line() {
    let theme = Theme::default();
    let run = RunSummary {
        target_id: None,
        target_name: None,
        target_source: None,
        ..feat_1_runs().await.remove(0)
    };
    assert!(target_line(&run, &theme).is_none());
}

/// A failed run reads header, mode, target, failure.
#[tokio::test]
async fn a_failed_run_reads_the_target_before_the_failure() {
    let theme = Theme::default();
    let run = RunSummary {
        status: RunStatus::Failed,
        failure: Some("stage 3 refused the prompt".to_owned()),
        ..placed(
            feat_1_runs().await.remove(0),
            TargetId::new(),
            "docker-here",
            TargetSource::Item,
        )
    };
    let lines = run_lines(&run, true, &theme);
    let rows: Vec<String> = lines
        .iter()
        .map(|line| text(line).trim_end().to_owned())
        .collect();
    assert_eq!(lines.len(), 5, "{rows:#?}");
    assert!(rows[2].starts_with("runs on docker-here"), "{rows:#?}");
    assert_eq!(rows[3], "cancel requested", "{rows:#?}");
    assert_eq!(rows[4], "stage 3 refused the prompt", "{rows:#?}");
}

/// A Runs pane over `FEAT-1`'s run, placed on a child box's target.
async fn child_box_pane(shell: &Shell) -> RunsTab {
    let run = placed(
        feat_1_runs().await.remove(0),
        TargetId::new(),
        "docker-here",
        TargetSource::Item,
    );
    let mut pane = RunsTab::new();
    pane.on_item_change(Some(ids::HTUI_FEAT_1));
    pane.on_reply(&StoreReply::Runs(vec![run]), &mut shell.ctx());
    let _ = shell.emit.take();
    pane
}

/// The list with a child-box run, snapshot.
#[tokio::test]
async fn the_list_names_a_child_box_target() {
    let shell = Shell::new();
    let pane = child_box_pane(&shell).await;
    insta::assert_snapshot!(
        "the_list_names_a_child_box_target",
        drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
    );
}

/// The flow head with a child-box run, snapshot.
#[tokio::test]
async fn the_flow_head_names_a_child_box_target() {
    let shell = Shell::new();
    let mut pane = child_box_pane(&shell).await;
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::Flow);
    insta::assert_snapshot!(
        "the_flow_head_names_a_child_box_target",
        drawn_at(&pane, &shell, PANE_WIDTH, 16).join("\n")
    );
}

/// MOD-132 M3 P7: each reserved position names its stage, pinned against the engine's
/// constants; no other position names one.
#[test]
fn stage_of_maps_each_reserved_position_to_its_key() {
    assert_eq!(stage_of(CAPTURE_POSITION), Some(CAPTURE_KEY));
    assert_eq!(stage_of(PREPARE_POSITION), Some(PREPARE_KEY));
    assert_eq!(stage_of(COLLECT_POSITION), Some(COLLECT_KEY));
    assert_eq!(stage_of(REVALIDATE_POSITION), Some(REVALIDATE_KEY));
    for (at, key) in (-5..).zip(STAGE_KEYS) {
        assert_eq!(stage_of(at), Some(key), "position {at}");
    }
    for position in [i32::MIN, -6, 0, 1, i32::MAX] {
        assert_eq!(stage_of(position), None, "position {position}");
    }
}

/// MOD-166 M2 D1, A6: revalidate is drawn after capture, which is after collect, after the
/// nodes, after pick and prepare.
#[test]
fn stage_band_puts_revalidate_after_capture() {
    let bands = [
        stage_band(-3),
        stage_band(PREPARE_POSITION),
        stage_band(0),
        stage_band(COLLECT_POSITION),
        stage_band(CAPTURE_POSITION),
        stage_band(REVALIDATE_POSITION),
    ];
    assert_eq!(bands, [0, 0, 1, 2, 3, 4]);
}

/// The titles [`staged_run`]'s steps are drawn under, in drawn order: prepare first, the
/// nodes, collect after the last node, capture last.
async fn staged_titles() -> Vec<String> {
    let nodes = feat_1_runs().await.remove(0).steps;
    let mut titles = vec![format!("prepare \u{b7} {STAGED_TARGET}")];
    titles.extend(nodes.into_iter().map(|step| step.phase_name));
    titles.extend(["collect branch".to_owned(), "capture".to_owned()]);
    titles
}

/// MOD-132 M3 P7: a driven run lists prepare first, collect after the last node and capture
/// last, whatever the store's order; snapshot.
#[tokio::test]
async fn a_driven_run_lists_prepare_first_and_collect_last() {
    let shell = Shell::new();
    let pane = pane_over(&shell, staged_run().await);
    let titles: Vec<String> = pane.runs[0]
        .steps
        .iter()
        .map(|step| step_title(step, Some(STAGED_TARGET)))
        .collect();
    assert_eq!(titles, staged_titles().await);
    let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 24);
    let rows: Vec<&String> = drawn
        .iter()
        .filter(|row| {
            ["prepare", "collect branch", "capture"]
                .iter()
                .any(|title| row.contains(title))
        })
        .collect();
    assert_eq!(rows.len(), 3, "{drawn:#?}");
    assert!(rows[0].contains("prepare \u{b7} box-2"), "{drawn:#?}");
    assert!(rows[1].contains("collect branch"), "{drawn:#?}");
    assert!(rows[2].contains("capture"), "{drawn:#?}");
    insta::assert_snapshot!("the_list_names_the_stages", drawn.join("\n"));
}

/// MOD-132 M3 P7: the flow draws the stages in the list's order, under the same titles;
/// snapshot.
#[tokio::test]
async fn the_flow_names_the_stages() {
    let shell = Shell::new();
    let mut pane = pane_over(&shell, staged_run().await);
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::Flow);
    let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 72);
    let at = |title: &str| {
        drawn
            .iter()
            .position(|row| row.contains(title))
            .unwrap_or_else(|| panic!("{title} is drawn: {drawn:#?}"))
    };
    let (prepare, collect, capture) = (
        at("prepare \u{b7} box-2"),
        at("collect branch"),
        at("capture"),
    );
    let node = at(&staged_titles().await[1]);
    assert!(
        prepare < node && node < collect && collect < capture,
        "{drawn:#?}"
    );
    insta::assert_snapshot!("the_flow_names_the_stages", drawn.join("\n"));
}

/// [`staged_run`] with a `revalidate` row after its `capture` row, the store's order (by
/// position): `status` and `note` are the new row's (MOD-166 M2 T5).
async fn revalidated_run(status: StepStatus, note: Option<&str>) -> RunSummary {
    let run = staged_run().await;
    let base = run.steps[0].clone();
    let mut row = stage_step(&base, REVALIDATE_POSITION, status);
    row.gate_note = note.map(str::to_owned);
    let mut steps = vec![row];
    steps.extend(run.steps.iter().cloned());
    RunSummary { steps, ..run }
}

/// MOD-166 M2 T5: the list names the re-validation row `revalidate` and draws it last, after
/// `capture`, whether it is done or was skipped; snapshot. The list does not show a stage
/// row's note (the detail does), so a skipped row draws as a done one (R1b E7): one snapshot.
#[tokio::test]
async fn the_list_names_the_revalidate_row_after_capture() {
    let mut done_drawn = None;
    for (name, status, note) in [
        ("done", StepStatus::Done, None),
        (
            "skipped",
            StepStatus::Done,
            Some("skipped: no light model configured"),
        ),
    ] {
        let shell = Shell::new();
        let run = revalidated_run(status, note).await;
        let pane = pane_over(&shell, run);
        let titles: Vec<String> = pane.runs[0]
            .steps
            .iter()
            .map(|step| step_title(step, Some(STAGED_TARGET)))
            .collect();
        let mut expected = staged_titles().await;
        expected.push("revalidate".to_owned());
        assert_eq!(titles, expected, "{name}");
        let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 26);
        let at = |title: &str| {
            drawn
                .iter()
                .position(|row| row.contains(title))
                .unwrap_or_else(|| panic!("{title} is drawn ({name}): {drawn:#?}"))
        };
        assert!(at("capture") < at("revalidate"), "{name}: {drawn:#?}");
        match &done_drawn {
            None => {
                insta::assert_snapshot!("the_list_names_the_revalidate_row_done", drawn.join("\n"));
                done_drawn = Some(drawn);
            }
            Some(done) => assert_eq!(&drawn, done, "{name}: the list shows no note"),
        }
    }
}

/// MOD-166 M2 T5: the flow draws `revalidate` after `capture`, under its key.
#[tokio::test]
async fn the_flow_draws_the_revalidate_row_after_capture() {
    let shell = Shell::new();
    let mut pane = pane_over(&shell, revalidated_run(StepStatus::Done, None).await);
    pane.on_key(key(KeyCode::Char('v')), &mut shell.ctx());
    assert_eq!(pane.view, View::Flow);
    let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 90);
    let at = |title: &str| {
        drawn
            .iter()
            .position(|row| row.contains(title))
            .unwrap_or_else(|| panic!("{title} is drawn: {drawn:#?}"))
    };
    assert!(at("collect branch") < at("capture"), "{drawn:#?}");
    assert!(at("capture") < at("revalidate"), "{drawn:#?}");
    insta::assert_snapshot!(
        "the_flow_draws_the_revalidate_row_after_capture",
        drawn.join("\n")
    );
}

/// MOD-132 M3 P7: a prepare whose target has no name reads `prepare`; every stage reads its
/// title and a node its phase.
#[tokio::test]
async fn a_prepare_without_a_target_name_reads_prepare() {
    let run = staged_run().await;
    let at = |position: i32| {
        run.steps
            .iter()
            .find(|step| step.position == position)
            .expect("the stage is in the run")
    };
    assert_eq!(step_title(at(PREPARE_POSITION), None), "prepare");
    assert_eq!(
        step_title(at(PREPARE_POSITION), Some("box-2")),
        "prepare \u{b7} box-2"
    );
    assert_eq!(step_title(at(COLLECT_POSITION), None), "collect branch");
    assert_eq!(step_title(at(CAPTURE_POSITION), None), "capture");
    let base = at(CAPTURE_POSITION);
    let revalidate = stage_step(base, REVALIDATE_POSITION, StepStatus::Pending);
    assert_eq!(step_title(&revalidate, None), "revalidate");
    let pick = RunStepSummary {
        position: -3,
        ..at(PREPARE_POSITION).clone()
    };
    assert_eq!(step_title(&pick, Some("box-2")), "pick");
    let node = at(0);
    assert_eq!(step_title(node, Some("box-2")), node.phase_name);

    let shell = Shell::new();
    let pane = pane_over(
        &shell,
        RunSummary {
            target_name: None,
            ..run.clone()
        },
    );
    let drawn = drawn_at(&pane, &shell, PANE_WIDTH, 24);
    let row = drawn
        .iter()
        .find(|row| row.contains("prepare"))
        .unwrap_or_else(|| panic!("prepare is drawn: {drawn:#?}"));
    assert!(!row.contains('\u{b7}'), "{row:?}");
}

/// MOD-132 M3 P7: `J` and `K` walk the steps in the order they are drawn, stages included.
#[tokio::test]
async fn the_cursor_walks_the_stages_in_drawn_order() {
    let shell = Shell::new();
    let mut pane = pane_over(&shell, staged_run().await);
    let expected = staged_titles().await;
    let title = |pane: &RunsTab| {
        let (_, step) = pane.entry_step().expect("a step is under the cursor");
        step_title(step, Some(STAGED_TARGET))
    };
    let mut down = vec![title(&pane)];
    for _ in 1..expected.len() {
        pane.on_key(key(KeyCode::Char('J')), &mut shell.ctx());
        down.push(title(&pane));
        let drawn = lines(&pane, &shell);
        let fitted = cells::fit(&title(&pane), PHASE_WIDTH);
        assert!(
            drawn
                .iter()
                .any(|row| row.starts_with(CURSOR) && row.contains(fitted.trim_end())),
            "the cursor row is the step's: {drawn:#?}"
        );
    }
    assert_eq!(down, expected);
    let mut up = vec![title(&pane)];
    for _ in 1..expected.len() {
        pane.on_key(key(KeyCode::Char('K')), &mut shell.ctx());
        up.push(title(&pane));
    }
    up.reverse();
    assert_eq!(up, expected);
}

/// D170: no clock is read in `render`, so a step still running has no duration yet.
#[tokio::test]
async fn a_running_step_shows_no_duration() {
    let running = RunStepSummary {
        status: StepStatus::Running,
        finished_at: None,
        ..feat_1_runs().await[0].steps[0].clone()
    };
    assert_eq!(duration_cell(&running), "\u{2026}");
    let theme = Theme::default();
    let [first, _] = step_lines(
        &running,
        std::slice::from_ref(&running),
        None,
        place_width(std::slice::from_ref(&running)),
        false,
        theme.accent,
        &theme,
    );
    assert!(text(&first).ends_with("    \u{2026}"), "{:?}", text(&first));

    let unstarted = RunStepSummary {
        started_at: None,
        ..running
    };
    assert_eq!(duration_cell(&unstarted), PENDING);
}

/// D170 over the whole domain: the two cells never outgrow their width.
#[test]
fn usage_and_duration_cells_never_exceed_their_width() {
    assert_eq!(usage_cell(None), PENDING);
    assert_eq!(usage_cell(Some(&json!({}))), PENDING);
    assert_eq!(usage_cell(Some(&json!("not an object"))), PENDING);
    assert_eq!(
        usage_cell(Some(&json!({ "cost_micros": 420_000 }))),
        "$0.42"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "cost_micros": 12_340_000 }))),
        "$12.34"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "cost_micros": 123_000_000 }))),
        "$123"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "cost_micros": 100_000_000_000_i64 }))),
        ">$99k"
    );
    assert_eq!(
        usage_cell(Some(
            &json!({ "cost_micros": 0, "input_tokens": 700, "output_tokens": 112 })
        )),
        "812",
        "no cost falls back to tokens"
    );
    assert_eq!(usage_cell(Some(&json!({ "input_tokens": 12_000 }))), "12k");
    assert_eq!(
        usage_cell(Some(&json!({ "output_tokens": 1_234_567 }))),
        "1.2M"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "output_tokens": 999_500 }))),
        "1.0M"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "output_tokens": 45_000_000 }))),
        "45M"
    );
    assert_eq!(
        usage_cell(Some(&json!({ "output_tokens": 1_000_000_000 }))),
        ">999M"
    );
    assert_eq!(usage_cell(Some(&json!({ "input_tokens": -5 }))), PENDING);

    let mut figures = vec![i64::MIN, -1, 0, 1, i64::MAX];
    for exponent in 0..19 {
        let power = 10_i64.pow(exponent);
        figures.extend([power - 1, power, power + power / 2, 5 * power - 1]);
    }
    for figure in figures {
        for document in [
            json!({ "cost_micros": figure }),
            json!({ "input_tokens": figure, "output_tokens": figure }),
            json!({ "input_tokens": figure }),
        ] {
            let cell = usage_cell(Some(&document));
            assert!(
                cell_width(&cell) <= USAGE_WIDTH,
                "`{cell}` from {document} is wider than {USAGE_WIDTH}"
            );
        }
    }

    let base = RunStepSummary {
        id: StepId::new(),
        position: 0,
        attempt: 1,
        fanout_index: 0,
        phase_name: "prd".to_owned(),
        agent_id: None,
        model: None,
        status: StepStatus::Done,
        gate_outcome: None,
        started_at: Some(demo_at(0, 0)),
        finished_at: None,
        prompt_tokens: None,
        trimmed: false,
        usage: None,
        selected: None,
        exit_code: None,
        verify_outcome: None,
        promoted_at: None,
        agent_name: None,
        gate_note: None,
        opening: None,
    };
    let span = |seconds: i64| RunStepSummary {
        finished_at: Some(demo_at(0, 0) + TimeDelta::seconds(seconds)),
        ..base.clone()
    };
    assert_eq!(duration_cell(&span(45)), "45s");
    assert_eq!(duration_cell(&span(12 * 60 + 59)), "12m");
    assert_eq!(duration_cell(&span(3_600 + 4 * 60)), "1h04");
    assert_eq!(duration_cell(&span(99 * 3_600 + 59 * 60 + 59)), "99h59");
    assert_eq!(duration_cell(&span(100 * 3_600)), ">99h");
    assert_eq!(
        duration_cell(&span(-30)),
        "0s",
        "a negative span is no time at all"
    );
    let mut seconds = vec![
        0,
        59,
        60,
        3_599,
        3_600,
        359_999,
        360_000,
        i64::from(i32::MAX),
    ];
    // Up to about 25 000 years: `chrono`'s own range ends not far past that.
    seconds.extend((0..26).map(|exponent| 3_i64.pow(exponent) / 7));
    for seconds in seconds {
        let cell = duration_cell(&span(seconds));
        assert!(
            cell_width(&cell) <= DURATION_WIDTH,
            "`{cell}` for {seconds}s is wider than {DURATION_WIDTH}"
        );
    }
}

/// MOD-60 D1: the phase is fitted in cells, so a CJK phase name leaves the first line
/// exactly the pane wide and the usage figure in its column at cell 31.
#[tokio::test]
async fn a_wide_phase_name_keeps_the_usage_column() {
    let theme = Theme::default();
    let step = RunStepSummary {
        phase_name: "\u{5b9f}\u{88c5}".repeat(6),
        ..feat_1_runs().await[0].steps[0].clone()
    };
    let [first, _] = step_lines(
        &step,
        std::slice::from_ref(&step),
        None,
        place_width(std::slice::from_ref(&step)),
        false,
        theme.accent,
        &theme,
    );
    let widths: Vec<usize> = first
        .spans
        .iter()
        .map(|span| cell_width(&span.content))
        .collect();
    assert_eq!(widths.iter().sum::<usize>(), PANE, "{first:?}");
    assert_eq!(widths[..6].iter().sum::<usize>(), 31, "{first:?}");
    assert_eq!(
        first.spans[6].content.trim_start(),
        usage_cell(step.usage.as_ref())
    );
}

/// MOD-60 D1: the summary and the strip are cut in cells, so CJK in either keeps both
/// lines exactly the pane wide.
#[test]
fn a_wide_permission_summary_is_forty_three_cells() {
    let theme = Theme::default();
    let summary = "\u{6f22}".repeat(40);
    let options = vec![
        option(
            "allow",
            &"\u{8a31}\u{53ef}".repeat(10),
            RelayOptionKind::AllowOnce,
        ),
        option("reject", "Reject once", RelayOptionKind::RejectOnce),
    ];
    let pending = pending_on(ids::RUN_1, ids::STEP_PRD, Some(&summary), options);
    for line in permission_lines(&pending, Keys::compiled(), &theme) {
        let used: usize = line
            .spans
            .iter()
            .map(|span| cell_width(&span.content))
            .sum();
        assert_eq!(used, PANE, "{line:?}");
    }
}

/// MOD-60 D4: an artifact's body wraps by cells, so no row of a CJK document is wider
/// than the pane and its last character is still on a row.
#[test]
fn a_wide_document_wraps_by_cells() {
    let body = format!("{}\u{7d42}", "\u{6f22}".repeat(49));
    let rows = artifact_rows(&document(DocumentId::new(), &body), 20);
    for (_, row) in &rows {
        assert!(cell_width(row) <= 20, "{row:?} against 20");
    }
    let kept: String = rows
        .iter()
        .filter(|(title, _)| !title)
        .map(|(_, row)| row.as_str())
        .collect();
    assert_eq!(kept, body);
}
