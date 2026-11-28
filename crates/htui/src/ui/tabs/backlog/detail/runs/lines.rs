//! The `lines` topic of `runs`.

use super::*;

/// The style a run status renders with. `Theme::status_style` is about items, not runs.
pub(super) fn run_style(theme: &Theme, status: RunStatus) -> Style {
    match status {
        RunStatus::Queued => theme.base,
        // MOD-143 S2: a waiting run's progress is its children's, so it reads as running.
        RunStatus::Running | RunStatus::Waiting => theme.running,
        RunStatus::AwaitingApproval => theme.warning,
        // MOD-125: a stopped run waits for a deliberate resume, not an answer, so it is dim.
        RunStatus::Done | RunStatus::Stopped => theme.dim,
        RunStatus::Failed | RunStatus::Cancelled => theme.error,
    }
}

/// The style a step status renders with: the run palette, plus the two states only a step has.
pub(super) fn step_style(theme: &Theme, status: StepStatus) -> Style {
    match status {
        StepStatus::Pending | StepStatus::Superseded => theme.dim,
        StepStatus::Running => theme.running,
        StepStatus::AwaitingApproval => theme.warning,
        StepStatus::Done | StepStatus::Stopped => theme.dim,
        StepStatus::Failed | StepStatus::Cancelled => theme.error,
    }
}

/// D106's token figure, which leads line 2's tail.
///
/// Under a thousand is exact (`~812`), thousands are whole and **rounded** (`~36k`), and a million
/// or more takes one decimal (`~1.2M`). The `~` is not decoration: every number in a `trim_record`
/// is an estimate by a named estimator, and a step row has no room to say which one.
///
/// Total over the whole of `i32`, including the negatives a malformed `JSONB` document can put in
/// `estimated_after`: a list must render a nonsense figure, not panic on it.
pub(super) fn figure(tokens: i32) -> String {
    let tokens = i64::from(tokens);
    let thousands = (tokens + 500 * tokens.signum()) / 1_000;
    if tokens.abs() < 1_000 {
        format!("~{tokens}")
    } else if thousands.abs() < 1_000 {
        format!("~{thousands}k")
    } else {
        // Rounded tenths of a million, so `999 500` reads `~1.0M` rather than `~1000k`.
        let tenths = (tokens + 50_000 * tokens.signum()) / 100_000;
        format!("~{}.{}M", tenths / 10, (tenths % 10).abs())
    }
}

/// D106's prompt indicator, or `None` for a step no assembler wrote a record for.
///
/// The two `RunStepSummary` fields are independent — a record can carry a trim and no readable
/// `estimated_after` — so the marker renders alone rather than suppressing itself for want of a
/// number it never needed.
pub(super) fn indicator(step: &RunStepSummary) -> Option<String> {
    match (step.prompt_tokens, step.trimmed) {
        (None, false) => None,
        (None, true) => Some(TRIMMED.to_owned()),
        (Some(tokens), false) => Some(figure(tokens)),
        (Some(tokens), true) => Some(format!("{} {TRIMMED}", figure(tokens))),
    }
}

/// A blank cell of `width` columns.
pub(super) fn blank(width: usize) -> String {
    " ".repeat(width)
}

/// Four cells on [`RUN_GRID`], single-spaced.
pub(super) fn run_grid(values: [(&str, Style); 4]) -> Line<'static> {
    let mut spans = Vec::with_capacity(7);
    for (at, ((text, style), width)) in values.into_iter().zip(RUN_GRID).enumerate() {
        if at > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(cells::fit(text, width), style));
    }
    Line::from(spans)
}

/// The run grid's line 2: the mode's word under the kind and status columns ([`MODE_WIDTH`]),
/// the box column blank, then `finished` under `started`.
pub(super) fn mode_line(mode: &str, finished: &str, style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(cells::fit(mode, MODE_WIDTH), style),
        Span::raw(" "),
        Span::styled(blank(RUN_GRID[2]), style),
        Span::raw(" "),
        Span::styled(cells::fit(finished, RUN_GRID[3]), style),
    ])
}

/// The run grid's two header lines, `kind status box started` over `mode … finished`.
pub(super) fn header_lines(theme: &Theme) -> [Line<'static>; 2] {
    let title = theme.title;
    [
        run_grid([
            ("kind", title),
            ("status", title),
            ("box", title),
            ("started", title),
        ]),
        mode_line("mode", "finished", title),
    ]
}

/// A status mark as one cell's text: the glyph, a space, the word (`⚠ needs you`; MOD-115 M4
/// E10). The cell's style stays the pane's ([`run_style`], [`step_style`]).
pub(super) fn mark_text(mark: Mark) -> String {
    format!("{} {}", mark.glyph, mark.word)
}

/// A timestamp in the pane's [`STAMP`] format, or [`PENDING`].
pub(super) fn stamp(at: Option<chrono::DateTime<chrono::Utc>>) -> String {
    at.map_or_else(|| PENDING.to_owned(), |at| at.format(STAMP).to_string())
}

/// A run's target line, `runs on {name} · from {source}` (MOD-130 M4 P1): where the cascade put
/// the run and which level chose it, dimmed and fitted to the pane. A run sent to a box from the
/// run-on picker reads `runs on {name} · picked for this run` (MOD-43 M1 P13). `None` when there is nothing
/// to explain: a chat run (no target, D17), and the built-in local target chosen by the default,
/// which is every run as it ran before targets. A target whose row no longer answers reads
/// `a removed target`.
pub(super) fn target_line(run: &RunSummary, theme: &Theme) -> Option<Line<'static>> {
    let id = run.target_id?;
    let source = run.target_source.unwrap_or(TargetSource::Default);
    if id == LOCAL_TARGET_ID && source == TargetSource::Default {
        return None;
    }
    let name = run.target_name.as_deref().unwrap_or("a removed target");
    let why = if source == TargetSource::Picked {
        "picked for this run".to_owned()
    } else {
        format!("from {}", source.as_str())
    };
    Some(Line::from(Span::styled(
        cells::fit(&format!("runs on {name} \u{b7} {why}"), PANE),
        theme.dim,
    )))
}

/// One run's lines: `kind status box started`, `mode … finished`, the target line (when the run
/// has one worth saying), `cancel requested` while a cancel of it is pending (MOD-42 plan D14),
/// and the failure when there is one, fitted to the pane.
pub(super) fn run_lines(
    run: &RunSummary,
    cancel_requested: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let started = stamp(run.started_at);
    let finished = stamp(run.finished_at);
    let status = mark_text(label::run_status(run.status));
    let mut lines = vec![
        run_grid([
            (label::run_kind(run.kind), theme.base),
            (&status, run_style(theme, run.status)),
            (&run.box_hostname, theme.base),
            (&started, theme.base),
        ]),
        mode_line(label::run_mode(run.mode), &finished, theme.dim),
    ];
    lines.extend(target_line(run, theme));
    if cancel_requested {
        lines.push(Line::from(Span::styled(
            cells::fit(CANCEL_REQUESTED_LINE, PANE),
            theme.warning,
        )));
    }
    if let Some(failure) = &run.failure {
        lines.push(Line::from(Span::styled(
            cells::fit(failure, PANE),
            theme.error,
        )));
    }
    lines
}

/// Where a step sits in its phase, in words (MOD-115 M4 E10, which retired the `p.a/i` slot id):
/// `try {attempt}` past the first attempt, `candidate {n}` (counted from one) in a fan-out slot
/// and `judge` for its judge, the try first when there are both (`try 2 · candidate 1`); empty
/// for a plain first try. Its position is the row order, so it is not repeated.
///
/// `siblings` are the steps of its run, which [`fanout_word`] reads.
pub(super) fn place(step: &RunStepSummary, siblings: &[RunStepSummary]) -> String {
    match (try_word(step), fanout_word(step, siblings)) {
        (Some(attempt), Some(candidate)) => format!("{attempt} \u{b7} {candidate}"),
        (Some(place), None) | (None, Some(place)) => place,
        (None, None) => String::new(),
    }
}

/// The try half of a [`place`]: `try {attempt}` past the first attempt, `None` for a first try.
pub(in crate::ui::tabs::backlog::detail) fn try_word(step: &RunStepSummary) -> Option<String> {
    (step.attempt > 1).then(|| format!("try {}", step.attempt))
}

/// The fan-out half of a [`place`]: `candidate {n}` (counted from one) in a fan-out slot and
/// `judge` for its judge, `None` for a step alone in its slot. `siblings` are the steps of its
/// run: a fan-out slot is known by a sibling at the same `(position, attempt)` with a non-zero
/// `fanout_index`.
pub(in crate::ui::tabs::backlog::detail) fn fanout_word(
    step: &RunStepSummary,
    siblings: &[RunStepSummary],
) -> Option<String> {
    let fanned = siblings.iter().any(|sibling| {
        sibling.position == step.position
            && sibling.attempt == step.attempt
            && sibling.fanout_index != 0
    });
    match (fanned, step.fanout_index) {
        (false, _) => None,
        (true, index) if index < 0 => Some("judge".to_owned()),
        (true, index) => Some(format!("candidate {}", i64::from(index) + 1)),
    }
}

/// The place column of a run's step lines: its widest [`place`], at most [`PLACE_MAX`]; `0` when
/// no step of it has one.
pub(super) fn place_width(siblings: &[RunStepSummary]) -> usize {
    siblings
        .iter()
        .map(|step| cell_width(&place(step, siblings)))
        .max()
        .unwrap_or(0)
        .min(PLACE_MAX)
}

/// The gate cell: the outcome's word or `—`, then `*` for a promoted step and `✓` for a selected
/// one.
pub(super) fn gate(step: &RunStepSummary) -> String {
    let mut gate = step
        .gate_outcome
        .map_or(PENDING, label::gate_outcome)
        .to_owned();
    if step.promoted_at.is_some() {
        gate.push('*');
    }
    if step.selected == Some(true) {
        gate.push('\u{2713}');
    }
    gate
}

/// Line 2's tail: D106's indicator, then [`who`].
pub(super) fn tail(step: &RunStepSummary) -> String {
    let who = who(step.agent_name.as_deref(), step.model.as_deref());
    match indicator(step) {
        Some(figure) => format!("{figure} {who}"),
        None => who,
    }
}

/// MOD-76 D3 (R-44): `agent/model`, the model shortened before it is fitted: a trailing
/// `-YYYYMMDD` goes, then a leading `{agent}-`, each skipped when it would leave the model empty.
/// A missing agent or model is [`PENDING`], and the rules run only when both are present.
pub(super) fn who(agent: Option<&str>, model: Option<&str>) -> String {
    let (Some(agent), Some(model)) = (agent, model) else {
        return format!("{}/{}", agent.unwrap_or(PENDING), model.unwrap_or(PENDING));
    };
    let model = match model.rsplit_once('-') {
        Some((head, date))
            if !head.is_empty()
                && date.len() == 8
                && date.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            head
        }
        _ => model,
    };
    let model = model
        .strip_prefix(agent)
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(model);
    format!("{agent}/{model}")
}

/// MOD-132 M3 P7: the collect stage's title in the list and the flow.
pub(super) const COLLECT_TITLE: &str = "collect branch";

/// MOD-132 M3 P7: the stage a step at `position` is, by [`STAGE_KEYS`]: -5..=-1 are revalidate,
/// capture, pick, prepare and collect, and no other position is a stage. `RunStepSummary` carries no role or
/// key, so the position names it: the store holds a stage to exactly a negative position
/// (`chk_run_step_stage`, `run_step_refusal`), and the engine writes each key at its own
/// `*_POSITION`, which `htui-core`'s `run.rs` pins.
pub(super) fn stage_of(position: i32) -> Option<&'static str> {
    let at = usize::try_from(position.checked_add(5)?).ok()?;
    STAGE_KEYS.get(at).copied()
}

/// MOD-132 M3 P7: the band a step at `position` is drawn in, in the order the run does it: 0 for
/// pick and prepare, 1 for the nodes, 2 for collect (after the last node), 3 for capture (after
/// collect), 4 for revalidate (after capture). The list, the cursor and the flow all order a run's steps by it first.
pub(super) fn stage_band(position: i32) -> u8 {
    match stage_of(position) {
        None => 1,
        Some(COLLECT_KEY) => 2,
        Some(CAPTURE_KEY) => 3,
        Some(REVALIDATE_KEY) => 4,
        Some(_) => 0,
    }
}

/// MOD-132 M3 P7: what a step is called in the list and the flow: `prepare · <target>` (or
/// `prepare` when the run's target has no name), `collect branch`, `capture` and `pick` for the
/// stages, and every other step its phase.
pub(super) fn step_title(step: &RunStepSummary, target: Option<&str>) -> String {
    match stage_of(step.position) {
        None => step.phase_name.clone(),
        Some(PREPARE_KEY) => target.map_or_else(
            || PREPARE_KEY.to_owned(),
            |name| format!("{PREPARE_KEY} \u{b7} {name}"),
        ),
        Some(COLLECT_KEY) => COLLECT_TITLE.to_owned(),
        Some(key) => key.to_owned(),
    }
}

/// One step's two lines (D197, MOD-115 M4 E10): the phase (the step's [`step_title`], `target` the
/// run's target name, MOD-132 M3 P7), its status mark, its
/// usage and duration; then its [`place`] in the run's place column, its gate and the tail, the
/// tail left blank when it wraps to [`tail_line`]. `siblings` are the steps of its run, which the
/// place is read against, and `places` their [`place_width`], computed once per run (RV2-L2).
///
/// The cursor's `▸` and the phase take `accent` on the step under the cursor (the tab's accent,
/// `Ctx::accent`: focus, MOD-85), dim elsewhere; the glyph carries the cursor without colour.
pub(super) fn step_lines(
    step: &RunStepSummary,
    siblings: &[RunStepSummary],
    target: Option<&str>,
    places: usize,
    on_cursor: bool,
    accent: Style,
    theme: &Theme,
) -> [Line<'static>; 2] {
    let name = if on_cursor { accent } else { theme.dim };
    let mark = if on_cursor { CURSOR } else { " " };
    let first = Line::from(vec![
        Span::styled(mark, name),
        Span::raw(" "),
        Span::styled(cells::fit(&step_title(step, target), PHASE_WIDTH), name),
        Span::raw(" "),
        Span::styled(
            cells::fit(&mark_text(label::step_status(step.status)), STATUS_WIDTH),
            step_style(theme, step.status),
        ),
        Span::raw(" "),
        Span::styled(
            cells::pad_left(&usage_cell(step.usage.as_ref()), USAGE_WIDTH),
            theme.dim,
        ),
        Span::raw(" "),
        Span::styled(
            cells::pad_left(&duration_cell(step), DURATION_WIDTH),
            theme.dim,
        ),
    ]);
    let mut second = vec![Span::raw(blank(INDENT))];
    if places > 0 {
        second.push(Span::styled(
            cells::fit(&place(step, siblings), places),
            theme.dim,
        ));
        second.push(Span::raw(" "));
    }
    let room = tail_room(places);
    let tail = if wraps(step, places) {
        String::new()
    } else {
        tail(step)
    };
    second.extend([
        Span::styled(cells::fit(&gate(step), GATE_WIDTH), theme.dim),
        Span::raw(" "),
        Span::styled(cells::fit(&tail, room), theme.dim),
    ]);
    [first, Line::from(second)]
}

/// The cells line 2 leaves its tail beside a place column `places` wide (`0`: none).
pub(super) fn tail_room(places: usize) -> usize {
    let place = if places > 0 { places + 1 } else { 0 };
    PANE - INDENT - GATE_WIDTH - 1 - place
}

/// Whether `step`'s tail wraps to [`tail_line`]: only beside a place, and only when it does not
/// fit there whole (repair 1: a fan-out's `~36k ! claude/opus` kept the old fixed 24 cells whole,
/// and a place must not cut it). A step with no place keeps one line and its tail is fitted.
pub(super) fn wraps(step: &RunStepSummary, places: usize) -> bool {
    places > 0 && cell_width(&tail(step)) > tail_room(places)
}

/// A step's tail on a line of its own under its place, when it does not fit beside it
/// ([`wraps`]): the indicator and agent/model at the indent, fitted to the pane's other cells.
pub(super) fn tail_line(
    step: &RunStepSummary,
    places: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    wraps(step, places).then(|| {
        Line::from(vec![
            Span::raw(blank(INDENT)),
            Span::styled(cells::fit(&tail(step), PANE - INDENT), theme.dim),
        ])
    })
}

/// A parked step's reason on a third line (R-3): `Some` only for an awaiting step with a
/// non-empty `gate_note`, indented to the status column and fitted to the pane.
pub(super) fn note_line(step: &RunStepSummary, theme: &Theme) -> Option<Line<'static>> {
    if step.status != StepStatus::AwaitingApproval {
        return None;
    }
    let note = step.gate_note.as_deref().filter(|note| !note.is_empty())?;
    Some(Line::from(vec![
        Span::raw(blank(INDENT)),
        Span::styled(cells::fit(note, PANE - INDENT), theme.warning),
    ]))
}

/// MOD-43 M3 P-FC 1: what an *unknown* says offline, under `? unknown · offline`.
pub(super) const OFFLINE_DETAIL: &str = "the database is offline";

/// MOD-43 M3 P8, P-FC 1: a liveness label's two lines. Line 1 at [`INDENT`] is the mark and the
/// age, `⊗ no worker · 6 min`, in the mark's tone; line 2 at [`DETAIL_INDENT`] is the detail,
/// dim, cut to the pane with `…`.
pub(super) fn liveness_lines(
    mark: Mark,
    age: Option<String>,
    detail: &str,
    theme: &Theme,
) -> [Line<'static>; 2] {
    let head = match age {
        Some(age) => format!("{} \u{b7} {age}", mark_text(mark)),
        None => mark_text(mark),
    };
    [
        Line::from(vec![
            Span::raw(blank(INDENT)),
            Span::styled(
                cells::fit(&head, PANE - INDENT),
                label::tone_style(mark.tone, theme),
            ),
        ]),
        Line::from(vec![
            Span::raw(blank(DETAIL_INDENT)),
            Span::styled(cells::fit(detail, PANE - DETAIL_INDENT), theme.dim),
        ]),
    ]
}

/// A deadline, exact: its non-zero units from days down to seconds (`1 h 30 min`, `2 h`,
/// `1 min 59 s`, `45 s`), where [`seen_ago`] rounds an age down to one. Zero reads `0 s`.
pub(super) fn exact_duration(seconds: u32) -> String {
    let units = [
        (seconds / 86_400, "d"),
        (seconds % 86_400 / 3_600, "h"),
        (seconds % 3_600 / 60, "min"),
        (seconds % 60, "s"),
    ];
    let parts: Vec<String> = units
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count} {unit}"))
        .collect();
    if parts.is_empty() {
        "0 s".to_owned()
    } else {
        parts.join(" ")
    }
}

/// The age and the detail of an *unknown* (P6 rule 1, P7).
pub(super) fn why_parts(why: &Why) -> (Option<String>, String) {
    match why {
        Why::GivenBack { ago } => (
            Some(seen_ago(*ago)),
            format!("lease given back {} ago", seen_ago(*ago)),
        ),
        Why::Lapsed { ago } => (
            Some(seen_ago(*ago)),
            format!("lease lapsed {} ago", seen_ago(*ago)),
        ),
        Why::NoLease => (None, "no lease held".to_owned()),
        Why::Offline => (Some("offline".to_owned()), OFFLINE_DETAIL.to_owned()),
    }
}

/// MOD-43 M3 P8: a running step's label lines (`◉ working · 12 s` over `last event 12 s ago`).
pub(super) fn step_liveness_lines(live: &Liveness, theme: &Theme) -> [Line<'static>; 2] {
    let (age, detail) = match live {
        Liveness::Working { ago } | Liveness::Quiet(Since::LastEvent { ago }) => (
            Some(seen_ago(*ago)),
            format!("last event {} ago", seen_ago(*ago)),
        ),
        Liveness::Quiet(Since::Started { ago }) => (
            Some(seen_ago(*ago)),
            format!("no event in {}", seen_ago(*ago)),
        ),
        Liveness::Quiet(Since::Nothing) => (None, "no event yet".to_owned()),
        Liveness::WaitingOnYou { count, tool, ago } => {
            let requests = plural(*count, "request", "requests");
            (
                Some(seen_ago(*ago)),
                match tool {
                    Some(tool) => format!("{requests} \u{b7} {tool}"),
                    None => requests,
                },
            )
        }
        Liveness::Overdue { past, deadline } => (
            Some(seen_ago(*past)),
            format!("past its {} deadline", exact_duration(*deadline)),
        ),
        Liveness::Unknown(why) => why_parts(why),
    };
    liveness_lines(label::liveness(live), age, &detail, theme)
}

/// MOD-43 M3 P8: a run's own label lines (`⊗ no worker · 6 min` over `worker on build-1 not
/// seen`). The age is line 1's; an executor this build does not know reads `` unknown `cron` on
/// build-1 ``.
pub(super) fn run_liveness_lines(live: &RunLiveness, theme: &Theme) -> [Line<'static>; 2] {
    let (age, detail) = match live {
        RunLiveness::Waiting {
            host,
            executor,
            ago,
        } => (
            Some(seen_ago(*ago)),
            on_host(
                executor.as_str(),
                host,
                &format!("seen {} ago", seen_ago(*ago)),
            ),
        ),
        RunLiveness::NoWorker {
            host,
            executor,
            ago: Some(ago),
        } => (
            Some(seen_ago(*ago)),
            on_host(executor.as_str(), host, "not seen"),
        ),
        RunLiveness::NoWorker {
            host,
            executor,
            ago: None,
        } => (None, on_host(executor.as_str(), host, "never seen")),
        RunLiveness::UnknownExecutor { host, executor } => {
            (None, on_host(&format!("unknown `{executor}`"), host, ""))
        }
        RunLiveness::Unknown(why) => why_parts(why),
        RunLiveness::Offline => why_parts(&Why::Offline),
    };
    liveness_lines(label::run_liveness(live), age, &detail, theme)
}

/// `<who> on <host> <what>` (no `what`: `<who> on <host>`), the host cut first (P8) so `who`
/// and `what` stay whole in a detail line's cells; [`liveness_lines`] then fits the whole.
pub(super) fn on_host(who: &str, host: &str, what: &str) -> String {
    let tail = if what.is_empty() {
        String::new()
    } else {
        format!(" {what}")
    };
    let rest = cell_width(who) + cell_width(" on ") + cell_width(&tail);
    let room = (PANE - DETAIL_INDENT).saturating_sub(rest).max(1);
    format!("{who} on {}{tail}", cells::clip(host, room))
}

/// MOD-132 M3 P10: the line under a parked collect step ([`collect_next`]), at the indent and
/// wrapped to the pane, so [`COLLECT_UNBOUND`] is whole on two; none for any other step.
pub(super) fn collect_key_lines(
    step: &RunStepSummary,
    keys: &Keys,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if step.status != StepStatus::AwaitingApproval || stage_of(step.position) != Some(COLLECT_KEY) {
        return Vec::new();
    }
    cells::wrap(&collect_next(keys), PANE - INDENT)
        .into_iter()
        .map(|row| {
            Line::from(vec![
                Span::raw(blank(INDENT)),
                Span::styled(cells::fit(&row, PANE - INDENT), theme.warning),
            ])
        })
        .collect()
}

/// MOD-132 M3 P9: the collect question's lines: per repo, `` `web` changes <paths> `` when it
/// runs host-executing paths and `` `web` replaces <branch> at <short> `` when it rewrites the
/// branch, then [`COLLECT_QUESTION`]. Each path is escaped as the orchestrator shows it.
pub(super) fn collect_lines(ask: &CollectAsk) -> Vec<String> {
    let mut lines: Vec<String> = ask.questions.iter().flat_map(question_lines).collect();
    lines.push(COLLECT_QUESTION.to_owned());
    lines
}

/// One repo's lines in [`collect_lines`].
pub(super) fn question_lines(question: &CollectQuestion) -> Vec<String> {
    let name = &question.repo_name;
    let consent = &question.consent;
    let mut lines = Vec::new();
    if !consent.config_paths.is_empty() {
        let paths: Vec<String> = consent
            .config_paths
            .iter()
            .map(|path| display_path(path))
            .collect();
        lines.push(format!("`{name}` changes {}", paths.join(", ")));
    }
    if consent.force
        && let Some(from) = &consent.from
    {
        lines.push(format!(
            "`{name}` replaces {} at {}",
            question.local_branch,
            short_hash(from)
        ));
    }
    lines
}

/// MOD-37 M5 (ANA-27 T5): the two lines under a step whose promoted chat opened without its
/// context, split at `; ` so neither is cut at the pane's 35 free columns. Joined with a space they
/// are `promote::CONTEXT_NOT_CARRIED`, and `resume failed; ` before it.
pub(super) const OPENING_HANDOFF: [&str; 2] = ["context not carried;", "handoff prompt only"];

/// See [`OPENING_HANDOFF`].
pub(super) const OPENING_RESUME_FAILED: [&str; 2] =
    ["resume failed; context not carried;", "handoff prompt only"];

/// MOD-37 M5: [`OPENING_HANDOFF`] or [`OPENING_RESUME_FAILED`] under a step whose `opening` says
/// the context was not carried, at any status; nothing for `resumed` or no opening.
pub(super) fn opening_lines(step: &RunStepSummary, theme: &Theme) -> Vec<Line<'static>> {
    let parts = match step.opening {
        Some(StepOpening::Handoff) => OPENING_HANDOFF,
        Some(StepOpening::ResumeFailed) => OPENING_RESUME_FAILED,
        Some(StepOpening::Resumed) | None => return Vec::new(),
    };
    parts
        .iter()
        .map(|part| {
            Line::from(vec![
                Span::raw(blank(INDENT)),
                Span::styled(cells::fit(part, PANE - INDENT), theme.dim),
            ])
        })
        .collect()
}

/// A relayed request's options as the strip takes them (MOD-42 blueprint F-19: the orphan rule
/// forbids a `From` between core's and the agent crate's types).
pub(super) fn strip_options(options: &[RelayOption]) -> Vec<PermissionOption> {
    options
        .iter()
        .map(|option| PermissionOption {
            id: option.id.clone(),
            label: option.label.clone(),
            kind: match option.kind {
                RelayOptionKind::AllowOnce => PermissionOptionKind::AllowOnce,
                RelayOptionKind::AllowAlways => PermissionOptionKind::AllowAlways,
                RelayOptionKind::RejectOnce => PermissionOptionKind::RejectOnce,
                RelayOptionKind::RejectAlways => PermissionOptionKind::RejectAlways,
            },
        })
        .collect()
}

/// MOD-42 plan D14: the two lines under a step with a pending request, each exactly [`PANE`]
/// wide: `asks: <summary>` from the status column, then the answer strip.
pub(super) fn permission_lines(
    pending: &StepPermission,
    keys: &Keys,
    theme: &Theme,
) -> [Line<'static>; 2] {
    let summary = pending.summary.as_deref().unwrap_or(NO_SUMMARY);
    let asks = Line::from(vec![
        Span::raw(blank(INDENT)),
        Span::styled(
            cells::fit(&format!("asks: {summary}"), PANE - INDENT),
            theme.warning,
        ),
    ]);
    let mut spans = cells::clip_spans(
        &PermissionStrip::line(
            &strip_options(&pending.options),
            keys,
            views::RUNS_BROWSE,
            theme,
        )
        .spans,
        PANE,
    );
    let used: usize = spans.iter().map(|span| cell_width(&span.content)).sum();
    spans.push(Span::raw(blank(PANE.saturating_sub(used))));
    [asks, Line::from(spans)]
}

/// MOD-70 D14, blueprint B-7: the lines under a step with a follow-up, each exactly [`PANE`] wide
/// from [`FOLLOW_UP_INDENT`]: queued (a warning: it waits on the turn), sent, or refused and its
/// reason wrapped to at most two lines. Never the text (OQ-6): the view has none.
pub(super) fn follow_up_lines(view: &FollowUpView, theme: &Theme) -> Vec<Line<'static>> {
    let line = |text: &str, style: Style| {
        Line::from(vec![
            Span::raw(blank(FOLLOW_UP_INDENT)),
            Span::styled(cells::fit(text, PANE - FOLLOW_UP_INDENT), style),
        ])
    };
    match view.status {
        RunCommandStatus::Pending => vec![line(FOLLOW_UP_QUEUED, theme.warning)],
        RunCommandStatus::Applied => vec![line(FOLLOW_UP_SENT, theme.dim)],
        RunCommandStatus::Refused => {
            let mut lines = vec![line(FOLLOW_UP_REFUSED, theme.dim)];
            if let Some(reason) = &view.resolution {
                lines.extend(
                    cells::wrap(reason, PANE - FOLLOW_UP_INDENT)
                        .iter()
                        .take(2)
                        .map(|row| line(row, theme.dim)),
                );
            }
            lines
        }
    }
}

/// D170's usage cell: dollars when the usage document carries a cost, else tokens, else `—`. At
/// most [`USAGE_WIDTH`] characters over the whole of `i64`.
///
/// Computed in `i128`, so rounding `i64::MAX` cannot overflow.
pub(super) fn usage_cell(usage: Option<&Value>) -> String {
    let Some(totals) =
        usage.and_then(|usage| serde_json::from_value::<UsageTotals>(usage.clone()).ok())
    else {
        return PENDING.to_owned();
    };
    let cost = i128::from(totals.cost_micros.unwrap_or(0));
    if cost > 0 {
        let cents = (cost + 5_000) / 10_000;
        if cents < 10_000 {
            return format!("${}.{:02}", cents / 100, cents % 100);
        }
        let dollars = (cost + 500_000) / 1_000_000;
        return if dollars < 100_000 {
            format!("${dollars}")
        } else {
            ">$99k".to_owned()
        };
    }
    let tokens = i128::from(totals.input_tokens.unwrap_or(0))
        + i128::from(totals.output_tokens.unwrap_or(0));
    if tokens <= 0 {
        return PENDING.to_owned();
    }
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let thousands = (tokens + 500) / 1_000;
    if thousands < 1_000 {
        return format!("{thousands}k");
    }
    // Tenths of a million below ten million, so `999 500` reads `1.0M` rather than `1000k`.
    let tenths = (tokens + 50_000) / 100_000;
    if tenths < 100 {
        return format!("{}.{}M", tenths / 10, tenths % 10);
    }
    let millions = (tokens + 500_000) / 1_000_000;
    if millions < 1_000 {
        format!("{millions}M")
    } else {
        ">999M".to_owned()
    }
}

/// D170's duration cell: `finished_at - started_at`, `…` while running, `—` before starting. At
/// most [`DURATION_WIDTH`] characters.
pub(super) fn duration_cell(step: &RunStepSummary) -> String {
    let Some(started) = step.started_at else {
        return PENDING.to_owned();
    };
    let Some(finished) = step.finished_at else {
        return RUNNING.to_owned();
    };
    let seconds = (finished - started).num_seconds().max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3_600 {
        return format!("{}m", seconds / 60);
    }
    let hours = seconds / 3_600;
    if hours < 100 {
        format!("{hours}h{:02}", (seconds % 3_600) / 60)
    } else {
        ">99h".to_owned()
    }
}
