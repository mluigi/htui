//! Tests of `chat`.
#![cfg(test)]

use super::*;
use crate::app::{Action, Emit, TopBarState};
use crate::keys::Keys;
use crate::store_worker::Origin;
use crate::ui::Theme;
use crate::ui::shell::PaneId;
use chrono::{TimeZone as _, Utc};
use crossterm::event::{KeyCode, KeyModifiers};
use htui_agent::event::{DriverEnvelope, DriverEvent, TextChunk};
use htui_core::fixtures::ids;
use htui_core::model::{
    CoordinatorOwner, EventKind, EventRole, ProjectRef, Scope, SessionEvent, StepId, WorkspaceId,
};
use ratatui::style::{Color, Modifier};
use serde_json::json;

/// Everything a [`Ctx`] borrows, kept alive for the length of a test — and the [`Emit`] that
/// makes "the tab sent nothing" an assertion rather than a claim.
struct Shell {
    scope: Scope,
    projects: Vec<ProjectRef>,
    top_bar: TopBarState,
    keys: Keys,
    theme: Theme,
    emit: Emit,
}

impl Shell {
    fn new() -> Self {
        Self {
            scope: Scope {
                workspace_id: WorkspaceId::default(),
                project_ids: Vec::new(),
            },
            projects: Vec::new(),
            top_bar: TopBarState::default(),
            keys: Keys::compiled().clone(),
            theme: Theme::default(),
            emit: Emit::default(),
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &self.projects,
            &self.top_bar,
            &self.keys,
            &self.theme,
            Origin::Tab(ChatTab::ID),
            &self.emit,
        )
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::from(code)
}

fn row(seq: i32, kind: EventKind, payload: serde_json::Value) -> SessionEvent {
    SessionEvent {
        run_step_id: ids::STEP_PLAN,
        seq,
        turn: 0,
        kind,
        role: EventRole::Agent,
        tool_call_id: None,
        payload,
        raw: None,
        at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
    }
}

/// MOD-11 D18 (adversarial review T9-ADV-3): a CLI session keeps the row's all-false caps, but
/// with `htui`'s prompt port it does announce and answer permission requests — so the banner
/// names only what it still cannot do.
#[test]
fn a_session_with_a_prompt_port_is_not_bannered_for_permission_requests() {
    let shell = Shell::new();
    for (prompts, banner) in [
        (
            false,
            "this agent cannot: permission requests, edit proposals, plans",
        ),
        (true, "this agent cannot: edit proposals, plans"),
    ] {
        let mut tab = ChatTab::new();
        tab.on_reply(
            &StoreReply::ChatAccepted {
                step_id: StepId::new(),
                session_ref: None,
                caps: DriverCaps::default(),
                prompts,
            },
            &mut shell.ctx(),
        );
        assert_eq!(
            tab.caps_banner().as_deref(),
            Some(banner),
            "prompts: {prompts}"
        );
    }
}

/// A tab with a live, unfinished chat on screen: what a replay must leave exactly as it is.
fn live(shell: &Shell) -> ChatTab {
    let mut tab = ChatTab::new();
    tab.on_reply(
        &StoreReply::ChatAccepted {
            step_id: StepId::new(),
            session_ref: Some(AgentSessionRef::new("live-1")),
            caps: DriverCaps {
                permission_requests: true,
                edit_proposals: true,
                plans: true,
                thoughts: true,
                follow_up_in_session: true,
                resume: true,
                usage: true,
                usage_mid_turn: true,
                authenticate: true,
                mcp_stdio: true,
                mcp_http: false,
            },
            prompts: false,
        },
        &mut shell.ctx(),
    );
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::AssistantChunk(TextChunk {
                text: "still talking".to_owned(),
                message_id: Some("m1".to_owned()),
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }))),
        &mut shell.ctx(),
    );
    // Starting a chat is not what these tests are about: the queue starts empty at the key.
    drop(shell.emit.take());
    tab
}

/// Opens a replay of two rows on the tab, as the `StepEvents` reply does.
fn replay(tab: &mut ChatTab, shell: &Shell, events: Option<Vec<SessionEvent>>) {
    tab.on_reply(
        &StoreReply::StepEvents {
            step_id: ids::STEP_PLAN,
            events,
        },
        &mut shell.ctx(),
    );
}

fn two_rows() -> Option<Vec<SessionEvent>> {
    Some(vec![
        row(
            0,
            EventKind::Prompt,
            json!({ "text": "what happened here" }),
        ),
        row(1, EventKind::AssistantText, json!({ "text": "this did" })),
    ])
}

/// D40, the property the whole mode exists for: while a replay is open the tab issues no
/// request at all — not a `ChatStart` from `i`/`Enter`, not a `ChatAnswer` from a digit, not
/// a `ChatCancel` from `Esc`. The `Emit` is empty afterwards, which is the same thing the
/// shell would have turned into a `StoreRequest`.
#[test]
fn every_key_the_live_tab_acts_on_sends_nothing_in_replay() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());

    let keys = [
        key(KeyCode::Char('i')),
        key(KeyCode::Enter),
        key(KeyCode::Char('1')),
        key(KeyCode::Char('2')),
        key(KeyCode::Char('9')),
        key(KeyCode::Char('a')),
        key(KeyCode::Char('c')),
    ];
    for pressed in keys {
        assert_eq!(
            tab.on_key(pressed, &mut shell.ctx()),
            Handled::Consumed,
            "{pressed:?} must not fall through to the global table either"
        );
        assert!(
            shell.emit.is_empty(),
            "{pressed:?} sent something while a finished step was open"
        );
    }
    assert!(
        !tab.composer.is_active(),
        "the composer never opens over a step that can take no more turns"
    );
    assert!(tab.replay().is_some(), "and none of them left replay");

    // What replay *can* do is read: scrolling and folding are the transcript's own keys, and
    // they reach it unchanged.
    for pressed in [key(KeyCode::Char('t')), key(KeyCode::Char('j'))] {
        assert_eq!(
            tab.on_key(pressed, &mut shell.ctx()),
            Handled::Consumed,
            "{pressed:?} is the transcript's, and a replay is still a transcript"
        );
    }
    assert!(shell.emit.is_empty(), "reading sends nothing either");
}

/// A followed step's tail, as the store worker sends it (MOD-43 M2 P8).
fn tail(tab: &mut ChatTab, shell: &Shell, step_id: StepId, events: Vec<SessionEvent>, live: bool) {
    tab.on_reply(
        &StoreReply::StepTail {
            step_id,
            events,
            live,
        },
        &mut shell.ctx(),
    );
}

fn text(seq: i32, text: &str) -> SessionEvent {
    row(seq, EventKind::AssistantText, json!({ "text": text }))
}

/// The header the pane is titled with while the replay is open.
fn header(tab: &ChatTab) -> String {
    ChatTab::replay_header(tab.replay().expect("a replay is open"))
}

/// MOD-43 M2 P10: rows above the highest held go through `Transcript::apply`, the live
/// path, and the header says the step is followed.
#[test]
fn a_tail_appends_through_the_live_path() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "and then")],
        true,
    );

    let mut all = two_rows().expect("rows");
    all.push(text(2, "and then"));
    let replay = tab.replay().expect("still open");
    assert_eq!(replay.transcript.rows(), Transcript::from_rows(&all).rows());
    assert!(replay.following);
    let id = ids::STEP_PLAN.to_string();
    let step = &id[id.len() - STEP_TAIL..];
    assert_eq!(
        header(&tab),
        format!("replay \u{b7} step \u{2026}{step} \u{b7} 3 rows \u{b7} following")
    );
}

/// MOD-43 M2 P10: a tail is for the replay of its own step only.
#[test]
fn a_tail_for_another_step_is_ignored() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(0, "nobody reads")],
        true,
    );
    assert!(tab.replay().is_none(), "a tail opens no replay");

    replay(&mut tab, &shell, two_rows());
    tail(
        &mut tab,
        &shell,
        StepId::new(),
        vec![text(2, "elsewhere")],
        true,
    );
    let replay = tab.replay().expect("still open");
    assert_eq!(replay.transcript.len(), 2);
    assert!(!replay.following);
    assert!(header(&tab).ends_with("read-only"), "{}", header(&tab));
}

/// MOD-43 M2 P10: a `seq` the replay already holds is not drawn again.
#[test]
fn a_repeated_seq_is_dropped() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(1, "this did")],
        true,
    );
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "new"), text(2, "new")],
        true,
    );
    let mut all = two_rows().expect("rows");
    all.push(text(2, "new"));
    assert_eq!(
        tab.replay().expect("open").transcript.rows(),
        Transcript::from_rows(&all).rows()
    );
}

/// MOD-43 M2 P10: a row below the highest held rebuilds the transcript from the whole log in
/// `seq` order, and the reader's `t` survives the rebuild.
#[test]
fn a_late_seq_rebuilds_in_seq_order() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    let thought = |seq: i32, text: &str| row(seq, EventKind::Thought, json!({ "text": text }));
    replay(
        &mut tab,
        &shell,
        Some(vec![thought(0, "hmm"), text(1, "one"), text(3, "three")]),
    );
    assert!(tab.replay().expect("open").transcript.thoughts_folded());
    assert_eq!(
        tab.on_key(key(KeyCode::Char('t')), &mut shell.ctx()),
        Handled::Consumed
    );
    tail(&mut tab, &shell, ids::STEP_PLAN, vec![text(2, "two")], true);

    let all = [
        thought(0, "hmm"),
        text(1, "one"),
        text(2, "two"),
        text(3, "three"),
    ];
    let replay = tab.replay().expect("open");
    assert_eq!(replay.transcript.rows(), Transcript::from_rows(&all).rows());
    assert!(
        !replay.transcript.thoughts_folded(),
        "`t` survives the rebuild"
    );
    assert!(replay.following);
}

/// MOD-43 M2 P10: the follow's last frame puts the header back to `read-only`.
#[test]
fn a_dead_tail_goes_back_to_read_only() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), true);
    assert!(header(&tab).ends_with("following"), "{}", header(&tab));
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "last")],
        false,
    );
    let replay = tab.replay().expect("still open: only `Esc` closes it");
    assert!(!replay.following);
    assert_eq!(
        replay.transcript.len(),
        3,
        "the last frame's rows are drawn too"
    );
    assert!(
        header(&tab).ends_with("3 rows \u{b7} read-only"),
        "{}",
        header(&tab)
    );
}

/// MOD-43 M3 R1a (carried M2 low): a `step_events` read that failed ends the follow, since
/// the store worker dropped this origin's follower with it, so the open replay stops saying
/// `following` and reads as a non-live replay. Another request's failure leaves it be, and a
/// failure with no replay open opens none.
#[test]
fn a_failed_step_events_read_ends_following() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    let failed = |request: &'static str| StoreReply::Failed {
        request,
        message: "database unreachable".to_owned(),
    };
    tab.on_reply(&failed("step_events"), &mut shell.ctx());
    assert!(tab.replay().is_none(), "a failure opens no replay");

    replay(&mut tab, &shell, two_rows());
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), true);
    assert!(header(&tab).ends_with("following"), "{}", header(&tab));

    tab.on_reply(&failed("tool_calls"), &mut shell.ctx());
    assert!(
        tab.replay().expect("open").following,
        "another read's failure is not the follow's"
    );

    tab.on_reply(&failed("step_events"), &mut shell.ctx());
    let replay = tab.replay().expect("still open: only `Esc` closes it");
    assert!(!replay.following, "the worker follows the step no more");
    assert_eq!(replay.transcript.len(), 2, "the rows on screen stay");
    assert!(
        header(&tab).ends_with("2 rows \u{b7} read-only"),
        "{}",
        header(&tab)
    );
    assert!(shell.emit.is_empty(), "and nothing is asked for again");
}

/// MOD-43 M2 P-FC 1 (R1b finding 5): a running step with no rows yet opens as "not on this
/// box", and its first live tail, rows or none, says the worker has seen the step: it recorded
/// nothing yet. The first tail with rows makes it a conversation.
#[test]
fn a_live_tail_clears_missing() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, None);
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), true);
    let replay_state = tab.replay().expect("open");
    assert!(!replay_state.missing, "the step is on the server");
    assert_eq!(
        replay_body(replay_state),
        Some("this step recorded nothing"),
        "no rows yet, nothing to draw"
    );
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(0, "first")],
        true,
    );
    let replay = tab.replay().expect("open");
    assert!(!replay.missing);
    assert_eq!(replay_body(replay), None);
    assert_eq!(replay.transcript.len(), 1);
}

/// R1b finding 5: the last frame of a follow whose step is gone (`live: false`, no rows) is
/// no proof the step is anywhere, so an unknown step stays unknown.
#[test]
fn an_ended_follow_with_no_rows_leaves_missing() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, None);
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), false);
    let replay_state = tab.replay().expect("open");
    assert!(replay_state.missing);
    assert_eq!(
        replay_body(replay_state),
        Some("this step is not on this box")
    );
}

/// D40 still holds under a follow: the merge sends nothing.
#[test]
fn a_tail_sends_nothing() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(3, "late")],
        true,
    );
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "early")],
        true,
    );
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), false);
    assert!(shell.emit.is_empty(), "a followed replay asks for nothing");
}

/// MOD-115 M2 D7: the replay swallows what the live tab binds in force (its `[chat]` and
/// `[answer]` chords), not a fixed list: a rebound answer or compose key is swallowed, and the
/// old letter or digit is the shell's again.
#[test]
fn the_replay_swallows_what_the_live_tab_binds_in_force() {
    let mut shell = Shell::new();
    shell.keys = crate::keys::load_str(
        "version = 2\n[answer]\noption_1 = \"f8\"\n[chat]\ncompose = \"I\"\n",
    )
    .expect("the keys load");
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    for (pressed, handled) in [
        (key(KeyCode::F(8)), Handled::Consumed),
        (key(KeyCode::Char('I')), Handled::Consumed),
        (key(KeyCode::Char('2')), Handled::Consumed),
        (key(KeyCode::Char('i')), Handled::Pass),
        (key(KeyCode::Char('1')), Handled::Pass),
    ] {
        assert_eq!(
            tab.on_key(pressed, &mut shell.ctx()),
            handled,
            "{pressed:?}"
        );
    }
    assert!(shell.emit.is_empty(), "a replay sends nothing");
    assert!(tab.replay().is_some(), "and is still open");
}

/// MOD-115 M2 RV1 H2, M3 MD-A: the open composer's hint names the submit and the cancel keys
/// in force through `CAPTURE` (`Enter` and `Esc` under the compiled keys).
#[test]
fn the_compose_hint_names_the_submit_key_in_force() {
    let mut shell = Shell::new();
    let mut tab = live(&shell);
    tab.on_key(KeyEvent::from(KeyCode::Char('i')), &mut shell.ctx());
    assert!(tab.composer.is_active(), "`i` opens the composer");
    assert_eq!(tab.stack(), views::CAPTURE);
    assert_eq!(
        tab.hint_text(Keys::compiled()),
        "Enter send \u{b7} Esc leave"
    );
    shell.keys = crate::keys::load_str("version = 2\n[field]\nsubmit = \"ctrl-t\"\n")
        .expect("the keys load");
    assert_eq!(tab.hint_text(&shell.keys), "Ctrl+t send \u{b7} Esc leave");
    shell.keys = crate::keys::load_str("version = 2\n[field]\ncancel = \"ctrl-o\"\n")
        .expect("the keys load");
    assert_eq!(
        tab.hint_text(&shell.keys),
        "Enter send \u{b7} Ctrl+o leave",
        "the leave key is `field.cancel`'s, not a literal `Esc` (MD-A)"
    );
}

/// `tab` drawn into a `width` by `height` bench under `theme`, the shell's focus on the
/// Chat's one pane (`PaneId::Detail`, C1) when `focused`; a bench without it focuses the list
/// (M2 B7), so the pane reads unfocused.
fn draw_with(
    tab: &ChatTab,
    shell: &Shell,
    (width, height): (u16, u16),
    focused: bool,
    theme: &Theme,
) -> ratatui::buffer::Buffer {
    let ctx = Ctx::new(
        &shell.scope,
        &shell.projects,
        &shell.top_bar,
        &shell.keys,
        theme,
        Origin::Tab(ChatTab::ID),
        &shell.emit,
    );
    let ctx = if focused {
        ctx.with_focus(PaneId::Detail)
    } else {
        ctx
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    terminal
        .draw(|frame| tab.render(frame, frame.area(), &ctx))
        .expect("the frame draws");
    terminal.backend().buffer().clone()
}

/// [`draw_with`] under the default theme.
fn draw(tab: &ChatTab, shell: &Shell, size: (u16, u16), focused: bool) -> ratatui::buffer::Buffer {
    draw_with(tab, shell, size, focused, &shell.theme)
}

fn rows_of(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

/// MOD-115 M3 D5: one rounded pane titled by the session; the `┌ Chat ─` box and the header
/// row inside it are gone, so the transcript starts on the first inner row, and the focused
/// pane carries the mode's hints on its bottom border.
#[test]
fn the_frame_is_one_rounded_pane_titled_by_the_session() {
    let shell = Shell::new();
    let tab = live(&shell);
    let rows = rows_of(&draw(&tab, &shell, (60, 8), true));
    assert!(
        rows[0].starts_with("\u{256d}\u{2500} \u{2014} \u{b7} default \u{b7} \u{2014} \u{b7} session live-1 \u{2500}"),
        "{rows:#?}"
    );
    assert!(rows[0].ends_with('\u{256e}'), "{rows:#?}");
    assert!(rows[1].contains("still talking"), "{rows:#?}");
    assert!(
        rows[7].starts_with("\u{2570}\u{2500}i compose \u{b7} Esc Esc end"),
        "{rows:#?}"
    );
    assert!(rows[7].ends_with('\u{256f}'), "{rows:#?}");
    assert!(
        rows.iter()
            .all(|row| !row.contains('\u{250c}') && !row.contains(" Chat ")),
        "no square box and no tab-name title: {rows:#?}"
    );
}

/// C1: on a bench nothing focuses the Chat's pane, so it carries no hints and a dim title.
#[test]
fn an_unfocused_chat_draws_no_hints() {
    let shell = Shell::new();
    let tab = live(&shell);
    let buffer = draw(&tab, &shell, (60, 8), false);
    let rows = rows_of(&buffer);
    assert!(!rows[7].contains("compose"), "{rows:#?}");
    assert_eq!(buffer[(3, 0)].style().fg, shell.theme.dim.fg, "a dim title");
}

/// MOD-115 M3 D5, MOD-85: the session header is the pane's title, in the tab accent and bold
/// while focused; without colour it is still bold.
#[test]
fn the_title_takes_the_tab_accent_bold_when_focused() {
    let shell = Shell::new();
    let tab = live(&shell);
    let buffer = draw(&tab, &shell, (60, 8), true);
    let title = buffer[(3, 0)].style();
    assert_eq!(buffer[(3, 0)].symbol(), "\u{2014}");
    assert_eq!(title.fg, shell.ctx().accent().fg, "the Chat's accent");
    assert!(title.add_modifier.contains(Modifier::BOLD));

    let mono = Theme::monochrome();
    let buffer = draw_with(&tab, &shell, (60, 8), true, &mono);
    let title = buffer[(3, 0)].style();
    assert_eq!(
        (title.fg, title.bg),
        (Some(Color::Reset), Some(Color::Reset)),
        "no colour"
    );
    assert!(title.add_modifier.contains(Modifier::BOLD));
}

/// MOD-115 M3 D-17, MOD-85: the open composer's `> ` takes the Chat's accent (the one focus
/// use left in the tab), not the theme's modal accent.
#[test]
fn the_composer_takes_the_tab_accent() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    let buffer = draw(&tab, &shell, (60, 8), true);
    // The composer is the pane's last inner row.
    assert_eq!(buffer[(1, 6)].symbol(), ">");
    assert_eq!(
        Some(buffer[(1, 6)].fg),
        shell.ctx().accent().fg,
        "the tab accent"
    );
}

/// MOD-115 M3 RV3 (review L2): the tab accent marks the focused pane alone, so the open
/// composer's `> ` and `_` are dim while the Chat's pane is not focused.
#[test]
fn the_composer_is_dim_while_the_pane_is_unfocused() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    let buffer = draw(&tab, &shell, (60, 8), false);
    // The composer is the pane's last inner row: `> `, no text yet, then the cursor.
    assert_eq!(buffer[(1, 6)].symbol(), ">");
    assert_eq!(Some(buffer[(1, 6)].fg), shell.theme.dim.fg, "a dim prompt");
    assert_eq!(buffer[(3, 6)].symbol(), "_");
    assert_eq!(Some(buffer[(3, 6)].fg), shell.theme.dim.fg, "a dim cursor");
}

/// MOD-115 M3: an empty Chat says what is missing and what to do next (audit item 2).
#[test]
fn the_empty_chat_names_a_next_step() {
    let shell = Shell::new();
    let tab = ChatTab::new();
    let rows = rows_of(&draw(&tab, &shell, (60, 10), true));
    let screen = rows.join("\n");
    assert!(
        screen.contains("no agent is registered on this box"),
        "{screen}"
    );
    assert!(
        screen.contains("Settings \u{203a} Agents adds one"),
        "{screen}"
    );
}

/// MOD-115 M3 D-11: the transcript's scrollbar sits on the right border beside the
/// transcript's rows only, never beside the banner, the permission strip or the composer.
#[test]
fn the_scrollbar_runs_beside_the_transcript_only() {
    use htui_agent::driver::PermissionRequestId;
    use htui_agent::event::{PermissionOption, PermissionOptionKind, PermissionRequestEvent};
    let shell = Shell::new();
    let mut tab = ChatTab::new();
    // All-false caps: a banner row above the transcript.
    tab.on_reply(
        &StoreReply::ChatAccepted {
            step_id: StepId::new(),
            session_ref: None,
            caps: DriverCaps::default(),
            prompts: false,
        },
        &mut shell.ctx(),
    );
    let event = |event: DriverEvent| {
        StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event,
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        })))
    };
    let text = (0..30)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    tab.on_reply(
        &event(DriverEvent::AssistantChunk(TextChunk {
            text,
            message_id: Some("m1".to_owned()),
        })),
        &mut shell.ctx(),
    );
    // A parked request: a strip row under the transcript.
    tab.on_reply(
        &event(DriverEvent::PermissionRequest(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: None,
            options: vec![PermissionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        })),
        &mut shell.ctx(),
    );
    // 12 rows: the top border, the banner (1), the transcript (2..=8), the strip (9), the
    // composer (10) and the bottom border.
    let buffer = draw(&tab, &shell, (40, 12), true);
    let thumb: Vec<u16> = (0..12)
        .filter(|&y| buffer[(39, y)].symbol() == "\u{2503}")
        .collect();
    assert!(!thumb.is_empty(), "{:#?}", rows_of(&buffer));
    assert!(
        thumb.iter().all(|y| (2..=8).contains(y)),
        "the thumb stays beside the transcript: {thumb:?} {:#?}",
        rows_of(&buffer)
    );
    assert_eq!(thumb.last(), Some(&8), "the tail is at the bottom of it");

    // Scrolled to the top, the thumb is at the top of the transcript's rows.
    let mut tab = tab;
    tab.transcript.on_act(Act::ChatTop);
    let buffer = draw(&tab, &shell, (40, 12), true);
    assert_eq!(buffer[(39, 2)].symbol(), "\u{2503}");
}

/// MOD-115 M3 D5: a replay is titled by its step, its rows counted in words; the key that
/// leaves it is on the bottom border (`REPLAY_HINT`), no longer in the title.
#[test]
fn a_replay_is_titled_by_its_step_and_its_hint_names_the_way_out() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    let rows = rows_of(&draw(&tab, &shell, (80, 8), true));
    let id = ids::STEP_PLAN.to_string();
    let tail = &id[id.len() - STEP_TAIL..];
    assert!(
        rows[0].starts_with(&format!(
            "\u{256d}\u{2500} replay \u{b7} step \u{2026}{tail} \u{b7} 2 rows \u{b7} read-only \u{2500}"
        )),
        "{rows:#?}"
    );
    assert!(
        rows[7].starts_with("\u{2570}\u{2500}Esc leave replay"),
        "{rows:#?}"
    );

    replay(
        &mut tab,
        &shell,
        Some(vec![row(0, EventKind::Prompt, json!({ "text": "one" }))]),
    );
    assert!(
        ChatTab::replay_header(tab.replay().expect("open")).contains(" \u{b7} 1 row \u{b7} "),
        "one row, not `1 rows`"
    );
}

/// The plain header is fitted to the title's room the way the promoted one is: the
/// `session ` label goes first, then the fields before the ref are cut, never the ref.
#[test]
fn a_narrow_plain_header_keeps_the_whole_session_ref() {
    let shell = Shell::new();
    let tab = live(&shell);
    let text = |width: u16| tab.header(&shell.ctx(), width);
    assert_eq!(
        text(200),
        "\u{2014} \u{b7} default \u{b7} \u{2014} \u{b7} session live-1"
    );
    assert_eq!(
        text(30),
        "\u{2014} \u{b7} default \u{b7} \u{2014} \u{b7} live-1",
        "the label goes first"
    );
    assert_eq!(text(15), "\u{2014} \u{b7} d\u{2026} \u{b7} live-1");
    assert_eq!(cell_width(&text(15)), 15, "and the line fits");
}

/// MOD-115 M2 D7: a parked request answers on `answer.option_*`: a rebound option answers,
/// and the old digit no longer does (it is the tab select's again).
#[test]
fn a_rebound_answer_answers_the_parked_request() {
    use htui_agent::driver::PermissionRequestId;
    use htui_agent::event::{PermissionOption, PermissionOptionKind, PermissionRequestEvent};
    let mut shell = Shell::new();
    shell.keys =
        crate::keys::load_str("version = 2\n[answer]\noption_1 = \"f8\"\n").expect("the keys load");
    let mut tab = live(&shell);
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::PermissionRequest(PermissionRequestEvent {
                request_id: PermissionRequestId::new("req-1"),
                tool_call_id: Some("call-1".to_owned()),
                options: vec![PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                }],
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }))),
        &mut shell.ctx(),
    );
    assert!(tab.transcript.parked().is_some(), "the agent asks");
    // T5 repair: the hint names the keys that answer, not the digits.
    assert!(
        tab.hint_text(&shell.keys)
            .starts_with("F8/2/3/4/5/6/7/8/9 answer · "),
        "{}",
        tab.hint_text(&shell.keys)
    );
    assert!(
        tab.hint_text(Keys::compiled()).starts_with("1-9 answer · "),
        "the defaults read as before"
    );
    drop(shell.emit.take());
    assert_eq!(
        tab.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Pass,
        "`1` selects a tab now"
    );
    assert!(shell.emit.is_empty(), "`1` answers nothing");
    assert_eq!(
        tab.on_key(key(KeyCode::F(8)), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(
        matches!(
            shell.emit.take().as_slice(),
            [Action::Store(StoreRequest::ChatAnswer { .. })]
        ),
        "`F8` answers"
    );
}

/// A parked-looking row is history, not a question (D41): the digit that would have answered
/// it live answers nothing here, and the row keeps saying nobody answered.
#[test]
fn an_unanswered_permission_replays_parked_and_stays_unanswered() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(
        &mut tab,
        &shell,
        Some(vec![
            row(0, EventKind::Prompt, json!({ "text": "remove the build" })),
            row(
                1,
                EventKind::PermissionRequest,
                json!({ "request_id": "req-1", "tool_call_id": "call-1",
                        "options": [{ "id": "allow", "label": "Allow once",
                                      "kind": "allow_once" }] }),
            ),
        ]),
    );

    let open = tab.replay().expect("the replay is open");
    assert!(
        open.transcript.parked().is_some(),
        "the log says the agent asked and nobody answered"
    );

    tab.on_key(key(KeyCode::Char('1')), &mut shell.ctx());
    assert!(shell.emit.is_empty(), "a finished step is not answerable");
    assert!(
        tab.replay()
            .expect("still open")
            .transcript
            .parked()
            .is_some()
    );
}

/// The live session is a state the replay reads over, never one it writes to.
#[test]
fn esc_leaves_replay_and_the_live_chat_is_exactly_as_it_was() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    let before = tab.transcript.rows().to_vec();
    let session = tab.session().expect("a live session").step_id;

    replay(&mut tab, &shell, two_rows());
    assert_eq!(
        tab.session().map(|state| state.step_id),
        Some(session),
        "entering replay does not touch the session underneath"
    );
    assert_eq!(tab.transcript.rows(), before.as_slice());

    assert_eq!(
        tab.on_key(key(KeyCode::Esc), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(tab.replay().is_none(), "`Esc` leaves replay");
    assert!(
        shell.emit.is_empty(),
        "and does not cancel the chat on the way out"
    );
    assert_eq!(
        tab.transcript.rows(),
        before.as_slice(),
        "the live transcript is back, unchanged"
    );
}

/// An `Esc` pressed to leave a replay must not be read as the second half of `Esc Esc`.
///
/// The arming is a two-key sequence over the *live* view, and a replay opening between the two
/// keys breaks the sequence: the `Esc` that closes the replay is navigation, and treating it as
/// a confirmation would end the conversation the user opened the replay over. Entering replay
/// therefore disarms.
#[test]
fn entering_replay_disarms_the_cancel() {
    let shell = Shell::new();
    let mut tab = live(&shell);

    assert_eq!(
        tab.on_key(key(KeyCode::Esc), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(
        shell.emit.is_empty(),
        "the first `Esc` only arms the cancel"
    );

    replay(&mut tab, &shell, two_rows());
    tab.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(tab.replay().is_none(), "`Esc` leaves the replay");
    assert!(shell.emit.is_empty(), "and cancels nothing on the way out");

    tab.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(
        shell.emit.is_empty(),
        "the next `Esc` arms afresh: it is the first of a new pair, not the second of a pair \
             a replay interrupted",
    );

    tab.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(
        matches!(
            shell.emit.take().as_slice(),
            [Action::Store(StoreRequest::ChatCancel { .. })]
        ),
        "and `Esc Esc` over the live view still ends the chat",
    );
}

/// A live frame that arrives while a past step is on screen belongs to the live session and
/// is applied to it — the replay is a second view, not a takeover.
#[test]
fn a_live_frame_keeps_applying_under_an_open_replay() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());

    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::AssistantChunk(TextChunk {
                text: " and more".to_owned(),
                message_id: Some("m1".to_owned()),
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }))),
        &mut shell.ctx(),
    );

    tab.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert_eq!(
        tab.transcript.rows(),
        &[TranscriptRow::Assistant {
            text: "still talking and more".to_owned(),
            message_id: Some("m1".to_owned()),
        }]
    );
}

fn api() -> CoordinatorOwner {
    CoordinatorOwner::Project(ids::PROJECT_HTUI)
}

/// Types `text` into the open composer and submits it.
fn say(tab: &mut ChatTab, shell: &Shell, text: &str) {
    for ch in text.chars() {
        tab.on_key(key(KeyCode::Char(ch)), &mut shell.ctx());
    }
    tab.on_key(key(KeyCode::Enter), &mut shell.ctx());
}

fn coordinator_reply(step: StepId, via: TurnVia) -> StoreReply {
    StoreReply::CoordinatorTurn {
        owner: api(),
        key: "api coordinator".to_owned(),
        run: htui_core::model::RunId::new(),
        step,
        via,
    }
}

fn chunk_frame(text: &str, message_id: &str) -> StoreReply {
    StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
        event: DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some(message_id.to_owned()),
        }),
        raw: None,
        at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
    })))
}

/// A tab in coordinator mode whose turn the host opened: what the digits and `Esc Esc` act on.
fn coordinating(shell: &Shell) -> (ChatTab, StepId) {
    let mut tab = ChatTab::new();
    tab.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    say(&mut tab, shell, "hi");
    let step = StepId::new();
    tab.on_reply(&coordinator_reply(step, TurnVia::Opened), &mut shell.ctx());
    drop(shell.emit.take());
    (tab, step)
}

/// MOD-136 M3 T6 (D7): `c` enters coordinator mode and opens the composer; nothing is sent
/// until the submit, which names the scope's one project, or none for a wider scope.
#[test]
fn the_coordinator_key_sends_the_scope_target_on_submit() {
    let project = ids::PROJECT_HTUI;
    for (project_ids, wanted) in [
        (vec![project], Some(project)),
        (Vec::new(), None),
        (vec![project, htui_core::model::ProjectId::new()], None),
    ] {
        let mut shell = Shell::new();
        shell.scope.project_ids = project_ids;
        let mut tab = ChatTab::new();
        assert_eq!(
            tab.on_key(key(KeyCode::Char('c')), &mut shell.ctx()),
            Handled::Consumed
        );
        assert!(tab.composer.is_active(), "`c` opens the composer");
        assert!(shell.emit.is_empty(), "and sends nothing yet");
        say(&mut tab, &shell, "hi");
        let workspace_id = shell.scope.workspace_id;
        match shell.emit.take().as_slice() {
            [Action::Store(StoreRequest::CoordinatorSend { target, text })] => {
                assert_eq!(text, "hi");
                assert_eq!(
                    *target,
                    CoordinatorTarget::Scope {
                        workspace: workspace_id,
                        project: wanted
                    }
                );
            }
            other => panic!("one coordinator_send expected, got {other:?}"),
        }
    }
}

/// MOD-136 M3 T6: a coordinator row's reveal enters the mode for that owner, and the next
/// submit sends it. It takes the target, starts nothing and sends nothing by itself.
#[test]
fn a_coordinator_reveal_opens_its_conversation() {
    let shell = Shell::new();
    let target = RevealTarget::Coordinator {
        owner: api(),
        run: htui_core::model::RunId::new(),
        step: None,
        key: "api coordinator".to_owned(),
    };
    let mut tab = ChatTab::new();
    assert!(tab.reveal(&target, &mut shell.ctx()));
    assert!(tab.composer.is_active(), "the composer is open");
    assert!(shell.emit.is_empty(), "nothing is sent by the reveal");
    assert!(
        tab.refusal.is_none() && !tab.pending_start,
        "nothing starts"
    );
    assert!(
        tab.header(&shell.ctx(), 80).starts_with("api coordinator"),
        "{}",
        tab.header(&shell.ctx(), 80)
    );
    say(&mut tab, &shell, "hello");
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::CoordinatorSend {
            target: CoordinatorTarget::Owner(owner),
            text,
        })] if *owner == api() && text == "hello"
    ));
}

/// An opened turn's frames render under the coordinator header, a second turn is told from
/// the first by a rule, and the first reply's owner is what the next message names.
#[test]
fn an_opened_turn_streams_under_the_coordinator_header() {
    let shell = Shell::new();
    let (mut tab, step) = coordinating(&shell);
    assert_eq!(tab.session().map(|session| session.step_id), Some(step));
    tab.on_reply(&chunk_frame("looking", "m1"), &mut shell.ctx());
    assert_eq!(
        tab.transcript.rows(),
        &[TranscriptRow::Assistant {
            text: "looking".to_owned(),
            message_id: Some("m1".to_owned()),
        }]
    );
    assert!(
        tab.header(&shell.ctx(), 80)
            .starts_with("api coordinator · session"),
        "{}",
        tab.header(&shell.ctx(), 80)
    );
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Ended {
            stop_reason: htui_agent::event::StopReason::EndTurn,
        }),
        &mut shell.ctx(),
    );
    // The composer stays usable after the turn ends, and names the resolved owner.
    tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    say(&mut tab, &shell, "again");
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::CoordinatorSend {
            target: CoordinatorTarget::Owner(owner),
            ..
        })] if *owner == api()
    ));
    tab.on_reply(
        &coordinator_reply(StepId::new(), TurnVia::Opened),
        &mut shell.ctx(),
    );
    assert_eq!(tab.transcript.len(), 2, "the first turn stays, then a rule");
    assert!(matches!(
        tab.transcript.rows().last(),
        Some(TranscriptRow::Other { update }) if update == "next turn"
    ));
}

/// A follow-up of a turn this tab is not streaming reads its tail (one `StepEvents`) and
/// renders it in the live view; the composer stays usable and the mode is kept.
#[test]
fn a_follow_up_of_another_turn_follows_its_tail() {
    let shell = Shell::new();
    let mut tab = ChatTab::new();
    tab.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    say(&mut tab, &shell, "hi");
    drop(shell.emit.take());
    let step = StepId::new();
    tab.on_reply(
        &coordinator_reply(step, TurnVia::FollowUp),
        &mut shell.ctx(),
    );
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::StepEvents(seen))] if *seen == step
    ));
    let mut one = text(0, "from elsewhere");
    one.run_step_id = step;
    tab.on_reply(
        &StoreReply::StepEvents {
            step_id: step,
            events: Some(vec![one]),
        },
        &mut shell.ctx(),
    );
    assert!(tab.replay().is_none(), "the live view stays");
    assert_eq!(tab.transcript.len(), 1);
    let mut two = text(1, "and more");
    two.run_step_id = step;
    tail(&mut tab, &shell, step, vec![two], true);
    assert_eq!(tab.transcript.len(), 2, "the tail merges in");
    tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    assert!(tab.composer.is_active(), "the composer is usable");
    say(&mut tab, &shell, "more");
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::CoordinatorSend {
            target: CoordinatorTarget::Owner(_),
            ..
        })]
    ));
}

/// A follow-up of the turn this tab streams moves its frames to the new request's address
/// (`ChatFollow`): a later `coordinator_send` would otherwise make them stale.
#[test]
fn a_follow_up_of_the_streamed_turn_follows_the_chat() {
    let shell = Shell::new();
    let (mut tab, step) = coordinating(&shell);
    tab.on_reply(
        &coordinator_reply(step, TurnVia::FollowUp),
        &mut shell.ctx(),
    );
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::ChatFollow { step_id })] if *step_id == step
    ));
}

/// A digit on a parked request answers through the coordinator's own request (a chat frame
/// has no store `PermissionId`), and `Esc Esc` cancels the streamed turn.
#[test]
fn a_digit_answers_through_the_coordinator_and_esc_esc_cancels() {
    use htui_agent::driver::PermissionRequestId;
    use htui_agent::event::{PermissionOption, PermissionOptionKind, PermissionRequestEvent};
    let shell = Shell::new();
    let (mut tab, step) = coordinating(&shell);
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::PermissionRequest(PermissionRequestEvent {
                request_id: PermissionRequestId::new("req-1"),
                tool_call_id: Some("call-1".to_owned()),
                options: vec![PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                }],
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }))),
        &mut shell.ctx(),
    );
    assert!(tab.transcript.parked().is_some());
    assert_eq!(
        tab.on_key(key(KeyCode::Char('1')), &mut shell.ctx()),
        Handled::Consumed
    );
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::CoordinatorAnswer { owner, step_id, option_id })]
            if *owner == api() && *step_id == step && option_id == "allow"
    ));
    let mut idle = coordinating(&shell).0;
    idle.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(shell.emit.is_empty());
    let streamed = idle.session().expect("a turn").step_id;
    idle.on_key(key(KeyCode::Esc), &mut shell.ctx());
    assert!(matches!(
        shell.emit.take().as_slice(),
        [Action::Store(StoreRequest::ChatCancel { step_id })] if *step_id == streamed
    ));
}

/// `chat.next_agent` leaves coordinator mode once no turn is live (one session per tab); a
/// refused `coordinator_send` is shown.
#[test]
fn next_agent_leaves_coordinator_mode_and_a_refusal_is_shown() {
    let shell = Shell::new();
    let mut tab = ChatTab::new();
    tab.on_key(key(KeyCode::Char('c')), &mut shell.ctx());
    say(&mut tab, &shell, "hi");
    tab.on_reply(
        &StoreReply::Failed {
            request: "coordinator_send",
            message: "api has no coordinator agent: Settings sets one".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert_eq!(
        tab.refusal.as_deref(),
        Some("api has no coordinator agent: Settings sets one")
    );
    tab.on_key(key(KeyCode::Char('a')), &mut shell.ctx());
    assert!(tab.coordinator().is_none(), "`a` leaves coordinator mode");
}

/// MOD-4 plan D165: a promotion clears the finished conversation and waits for the promoted
/// step's acceptance; a refused promotion is the tab's to show; and a chat the tab starts
/// itself afterwards is not the promoted step's.
#[test]
fn a_promotion_opens_on_its_step_and_a_later_chat_forgets_it() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    let promoted = StepId::new();
    tab.on_reply(
        &StoreReply::Orch(OrchReply::Promoted {
            step: promoted,
            run: htui_core::model::RunId::new(),
            phase: "research".to_owned(),
            agent: "scripted".to_owned(),
            model: None,
            via: Via::Resumed,
        }),
        &mut shell.ctx(),
    );
    assert!(tab.session().is_none(), "the old conversation is history");
    assert!(tab.transcript.is_empty());
    assert!(
        tab.pending_start,
        "the promoted step's acceptance is awaited"
    );
    assert_eq!(tab.promoted().map(|header| header.step), Some(promoted));

    tab.on_reply(
        &StoreReply::Failed {
            request: PROMOTE_STEP,
            message: "the step's log is not on this box".to_owned(),
        },
        &mut shell.ctx(),
    );
    assert!(!tab.pending_start);
    assert_eq!(
        tab.refusal.as_deref(),
        Some("the step's log is not on this box")
    );

    let fresh = live(&shell);
    tab.on_reply(
        &StoreReply::ChatAccepted {
            step_id: fresh.session().expect("a session").step_id,
            session_ref: None,
            caps: fresh.session().expect("a session").caps,
            prompts: false,
        },
        &mut shell.ctx(),
    );
    assert!(
        tab.promoted().is_none(),
        "a chat on another step is the tab's own, and its header names the agent again"
    );
}

/// T7: the follow is asked for when the promotion answers, so no chat frame can arrive between
/// the acceptance and the follow; the first acceptance of that step adds none, and one sent
/// again by a refused promotion (D185) follows as before.
#[test]
fn a_promoted_reply_asks_for_the_follow_at_once() {
    let shell = Shell::new();
    let mut tab = ChatTab::new();
    let step = StepId::new();
    tab.on_reply(
        &StoreReply::Orch(OrchReply::Promoted {
            step,
            run: htui_core::model::RunId::new(),
            phase: "research".to_owned(),
            agent: "scripted".to_owned(),
            model: None,
            via: Via::Resumed,
        }),
        &mut shell.ctx(),
    );
    assert!(
        matches!(
            shell.emit.take().as_slice(),
            [Action::Store(StoreRequest::ChatFollow { step_id })] if *step_id == step
        ),
        "the promotion's answer asks for the follow",
    );
    let accepted = StoreReply::ChatAccepted {
        step_id: step,
        session_ref: None,
        caps: live(&shell).session().expect("a session").caps,
        prompts: false,
    };
    drop(shell.emit.take());
    tab.on_reply(&accepted, &mut shell.ctx());
    assert!(
        shell.emit.is_empty(),
        "the first acceptance adds no second follow"
    );
    tab.on_reply(&accepted, &mut shell.ctx());
    assert!(
        matches!(
            shell.emit.take().as_slice(),
            [Action::Store(StoreRequest::ChatFollow { step_id })] if *step_id == step
        ),
        "an acceptance sent again follows",
    );
}

/// MOD-37 M5 (ANA-27 T5): a promotion that asked to resume says `resumed` until the worker's
/// `resume_failed` notice arrives; then the chat opened with the handoff, and the header says
/// so for the rest of the chat. The transcript shows the sentence once. The notice on a chat
/// no promotion opened changes no header.
#[test]
fn a_resume_failed_event_turns_the_header_to_handoff() {
    use htui_agent::event::OtherEvent;
    use htui_orch::promote::CONTEXT_NOT_CARRIED;

    const REASON: &str = "session/load failed: gone";
    let shell = Shell::new();
    let other = |update: &str, body: serde_json::Value| {
        StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::Other(OtherEvent {
                update: update.to_owned(),
                body,
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        })))
    };
    let resume_failed = other(
        htui_agent::event::RESUME_FAILED,
        json!({ "session_id": "s1", "reason": REASON, "note": CONTEXT_NOT_CARRIED }),
    );
    let header = |tab: &ChatTab| -> String { tab.header(&shell.ctx(), 200) };

    let mut tab = ChatTab::new();
    let step = StepId::new();
    tab.on_reply(
        &StoreReply::Orch(OrchReply::Promoted {
            step,
            run: htui_core::model::RunId::new(),
            phase: "research".to_owned(),
            agent: "scripted".to_owned(),
            model: None,
            via: Via::Resumed,
        }),
        &mut shell.ctx(),
    );
    tab.on_reply(
        &StoreReply::ChatAccepted {
            step_id: step,
            session_ref: None,
            prompts: false,
            caps: live(&shell).session().expect("a session").caps,
        },
        &mut shell.ctx(),
    );
    assert!(header(&tab).contains(" · resumed · "), "{}", header(&tab));

    tab.on_reply(&resume_failed, &mut shell.ctx());
    assert_eq!(tab.promoted().map(|header| header.via), Some(Via::Handoff));
    let text = header(&tab);
    assert!(
        text.contains(" · handoff · ") && !text.contains("resumed"),
        "{text}"
    );
    assert_eq!(
        tab.transcript.rows(),
        &[TranscriptRow::ResumeFailed {
            reason: REASON.to_owned(),
            note: CONTEXT_NOT_CARRIED.to_owned(),
        }],
        "the sentence, once"
    );

    tab.on_reply(
        &other("follow_up", json!({ "text": "the handoff prompt" })),
        &mut shell.ctx(),
    );
    assert_eq!(
        tab.promoted().map(|header| header.via),
        Some(Via::Handoff),
        "the handoff's opening leaves the header where the notice put it"
    );

    let mut fresh = live(&shell);
    let before = header(&fresh);
    fresh.on_reply(&resume_failed, &mut shell.ctx());
    assert!(
        fresh.promoted().is_none(),
        "no promotion, no promoted header"
    );
    assert_eq!(header(&fresh), before);
}

/// MOD-37 review L-6: when the resume and its handoff both fail, the body shows the
/// `resume_failed` line above the refusal, so the header's `handoff` is explained.
#[test]
fn a_chat_whose_resume_and_handoff_both_failed_shows_why_above_the_refusal() {
    use htui_agent::event::OtherEvent;
    use htui_orch::promote::CONTEXT_NOT_CARRIED;

    let shell = Shell::new();
    let mut tab = ChatTab::new();
    tab.on_reply(
        &StoreReply::Orch(OrchReply::Promoted {
            step: StepId::new(),
            run: htui_core::model::RunId::new(),
            phase: "research".to_owned(),
            agent: "scripted".to_owned(),
            model: None,
            via: Via::Resumed,
        }),
        &mut shell.ctx(),
    );
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Event(Box::new(DriverEnvelope {
            event: DriverEvent::Other(OtherEvent {
                update: htui_agent::event::RESUME_FAILED.to_owned(),
                body: json!({
                    "session_id": "s1",
                    "reason": "session/load failed: gone",
                    "note": CONTEXT_NOT_CARRIED,
                }),
            }),
            raw: None,
            at: Utc.timestamp_opt(0, 0).single().expect("epoch is a time"),
        }))),
        &mut shell.ctx(),
    );
    tab.on_reply(
        &StoreReply::Failed {
            request: PROMOTE_STEP,
            message: "second refusal".to_owned(),
        },
        &mut shell.ctx(),
    );
    tab.on_reply(
        &StoreReply::Chat(ChatFrame::Failed {
            message: "second refusal".to_owned(),
        }),
        &mut shell.ctx(),
    );

    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 10)).expect("terminal");
    terminal
        .draw(|frame| tab.render(frame, frame.area(), &shell.ctx()))
        .expect("the frame draws");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect();
    let row_of = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("`{needle}` is drawn: {rows:#?}"))
    };
    // MOD-115 M3 D5: the header is the pane's title, on the top border.
    assert!(rows[0].contains(" · handoff · "), "{rows:#?}");
    let reason = row_of("resume failed  session/load failed: gone");
    let note = row_of(CONTEXT_NOT_CARRIED);
    let refusal = row_of("second refusal");
    assert!(
        reason < note && note < refusal,
        "the reason, its note, then the refusal: {rows:#?}"
    );
}

/// Verifier finding (D165): the session ref is what a later `session/load` reads back, so a
/// header too wide for its line drops the `session ` label, then cuts the fields before the
/// ref — never the ref itself.
#[test]
fn a_narrow_promoted_header_keeps_the_whole_session_ref() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tab.promoted = Some(PromotedHeader {
        step: StepId::new(),
        phase: "implementation".to_owned(),
        agent: "scripted".to_owned(),
        model: Some("sonnet".to_owned()),
        via: Via::Handoff,
    });
    let text = |width: u16| -> String { tab.header(&shell.ctx(), width) };

    assert_eq!(
        text(200),
        "promoted · implementation · handoff · scripted · sonnet · session live-1"
    );
    assert_eq!(
        text(66),
        "promoted · implementation · handoff · scripted · sonnet · live-1",
        "the label goes first"
    );
    assert_eq!(text(40), "promoted · implementation · ha\u{2026} · live-1");
    assert_eq!(cell_width(&text(40)), 40, "and the line fits");
}

/// The promoted header's text at `width`, for a step with these fields.
fn promoted_text(phase: &str, agent: &str, width: u16) -> String {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tab.promoted = Some(PromotedHeader {
        step: StepId::new(),
        phase: phase.to_owned(),
        agent: agent.to_owned(),
        model: Some("sonnet".to_owned()),
        via: Via::Handoff,
    });
    tab.header(&shell.ctx(), width)
}

/// MOD-60 D9: a halfwidth sound mark is a cell of its own, as `ratatui` draws it. `Span::width`
/// calls `ｶﾞ` one cell, so the header measured that way ran ten cells past its width.
#[test]
fn a_halfwidth_phase_keeps_the_promoted_header_within_its_width() {
    let phase = "\u{ff76}\u{ff9e}".repeat(10);
    assert_eq!(cell_width(&phase), 20);
    let text = promoted_text(&phase, "scripted", 40);
    assert!(cell_width(&text) <= 40, "{text:?} against 40");
    assert!(
        text.ends_with(" · live-1"),
        "{text:?} keeps the session ref"
    );
}

/// MOD-60 D9: a phase cut through a wide cluster comes back a cell short of its room, and that
/// lone leftover cell is not handed to the fields after it — one ellipsis marks the cut, not
/// two in a row.
#[test]
fn a_wide_phase_cut_short_marks_the_cut_once() {
    let phase = "\u{6f22}".repeat(8);
    for width in 20..=40 {
        let text = promoted_text(&phase, "scripted", width);
        assert!(
            !text.contains("\u{2026}\u{2026}"),
            "{text:?} at {width} doubles the ellipsis"
        );
        assert!(
            cell_width(&text) <= usize::from(width),
            "{text:?} against {width}"
        );
        assert!(
            text.ends_with(" · live-1"),
            "{text:?} keeps the session ref"
        );
    }
}

/// MOD-60 D9: the header is cut at a grapheme boundary, so a ZWJ family is drawn whole or not
/// at all — never a lone joiner left dangling at the cut.
#[test]
fn a_family_emoji_is_never_split_in_the_header() {
    const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let agent = FAMILY.repeat(10);
    for width in 20..=80 {
        let text = promoted_text("p", &agent, width);
        assert!(
            !text.replace(FAMILY, "").contains('\u{200d}'),
            "{text:?} splits a family at {width}"
        );
        assert!(
            cell_width(&text) <= usize::from(width),
            "{text:?} against {width}"
        );
    }
}

/// D38's two answers are two different facts and must not read as one.
#[test]
fn a_step_not_on_this_box_does_not_read_as_a_step_that_said_nothing() {
    let shell = Shell::new();
    let mut tab = live(&shell);

    replay(&mut tab, &shell, None);
    assert_eq!(
        replay_body(tab.replay().expect("open")),
        Some("this step is not on this box")
    );

    replay(&mut tab, &shell, Some(Vec::new()));
    assert_eq!(
        replay_body(tab.replay().expect("open")),
        Some("this step recorded nothing")
    );

    replay(&mut tab, &shell, two_rows());
    assert_eq!(
        replay_body(tab.replay().expect("open")),
        None,
        "a step with rows shows the rows"
    );
}

/// MOD-64 F7 (D256): with the composer open, a chord is the shell's (`Ctrl+F` opens the
/// concepts search, `Ctrl+C` quits), never composer text.
#[test]
fn a_chord_passes_to_the_shell_with_the_composer_open() {
    let shell = Shell::new();
    let mut tab = ChatTab::new();
    assert_eq!(
        tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx()),
        Handled::Consumed
    );
    tab.on_key(key(KeyCode::Char('h')), &mut shell.ctx());
    assert!(tab.composer.is_active(), "`i` opens the composer");

    for chord in [
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT),
    ] {
        assert_eq!(
            tab.on_key(chord, &mut shell.ctx()),
            Handled::Pass,
            "{chord:?} reaches the shell"
        );
    }
    assert_eq!(tab.composer.text(), "h", "no chord typed into the composer");
    assert!(tab.composer.is_active(), "and the composer stays open");
    assert!(shell.emit.is_empty(), "the tab sent nothing");
}

/// MOD-67 M5 R1 L3: an open composer never lets a key on to the live dispatch: the live
/// view's letters and a digit are composer text, a named key the composer has no use for is
/// swallowed, and nothing folds, scrolls, arms the end or is sent.
#[test]
fn an_open_composer_never_lets_a_key_reach_the_live_view() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    tab.on_key(key(KeyCode::Char('i')), &mut shell.ctx());
    assert!(tab.composer.is_active(), "`i` opens the composer");
    let before = format!("{:?}", tab.transcript);
    for code in [
        KeyCode::Char('t'),
        KeyCode::Char('j'),
        KeyCode::Char('G'),
        KeyCode::Char('a'),
        KeyCode::Char('1'),
        KeyCode::Down,
        KeyCode::Home,
    ] {
        assert_eq!(
            tab.on_key(key(code), &mut shell.ctx()),
            Handled::Consumed,
            "{code:?} is the composer's"
        );
    }
    assert_eq!(tab.composer.text(), "tjGa1");
    assert_eq!(
        format!("{:?}", tab.transcript),
        before,
        "nothing folded or scrolled"
    );
    assert!(!tab.cancel_armed, "nothing armed the end");
    assert!(shell.emit.is_empty(), "the tab sent nothing");
}

/// MOD-86 D5: a follow-up the runtime refused for a credential shows on the hint line, and
/// the session stays live: nothing is added to the transcript and nothing is sent again (the
/// refused text is not kept, so the user retypes it without the secret).
#[test]
fn a_refused_follow_up_shows_on_the_hint_and_keeps_the_session_live() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    let rows = tab.transcript.len();
    let sentence = "not sent: the follow-up matches the github_token rule";

    tab.on_reply(
        &StoreReply::Failed {
            request: "chat_send",
            message: sentence.to_owned(),
        },
        &mut shell.ctx(),
    );

    assert_eq!(tab.hint_text(Keys::compiled()), sentence);
    assert!(
        tab.session().is_some_and(|session| session.ended.is_none()),
        "the session is still live"
    );
    assert_eq!(tab.transcript.len(), rows, "nothing joins the transcript");
    assert!(shell.emit.take().is_empty(), "nothing is sent again");
}

/// A live delta, as the store worker forwards it (MOD-47 M4 T6b).
fn delta(
    tab: &mut ChatTab,
    shell: &Shell,
    step_id: StepId,
    base_seq: i32,
    offset: u32,
    text: &str,
) {
    tab.on_reply(
        &StoreReply::StepLive {
            step_id,
            delta: htui_core::model::LiveDelta {
                run_id: htui_core::model::RunId::new(),
                step_id,
                base_seq,
                message_id: None,
                thought: false,
                offset,
                text: text.to_owned(),
            },
        },
        &mut shell.ctx(),
    );
}

/// The replay's body as drawn, one string per row, borders trimmed away.
fn body_of(tab: &ChatTab, shell: &Shell) -> Vec<String> {
    rows_of(&draw(tab, shell, (60, 10), true))
}

fn shows(tab: &ChatTab, shell: &Shell, needle: &str) -> bool {
    body_of(tab, shell).iter().any(|row| row.contains(needle))
}

/// A followed replay of two rows (seq 0 and 1), so the next row is 2.
fn followed(shell: &Shell) -> ChatTab {
    let mut tab = live(shell);
    replay(&mut tab, shell, two_rows());
    tail(&mut tab, shell, ids::STEP_PLAN, Vec::new(), true);
    assert!(tab.replay().expect("open").following);
    tab
}

/// MOD-47 M4 T6b: a delta is drawn after the rows, before the row it belongs to is flushed, and
/// it never enters the log or the rows.
#[test]
fn a_delta_shows_as_a_tail_before_its_rows() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "half a sent");
    let rows = body_of(&tab, &shell);
    let tail_at = rows
        .iter()
        .position(|row| row.contains("half a sent"))
        .expect("the tail");
    let last_at = rows
        .iter()
        .position(|row| row.contains("this did"))
        .expect("the last row");
    assert!(tail_at > last_at, "the tail follows the rows: {rows:#?}");
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 11, "ence");
    assert!(shows(&tab, &shell, "half a sentence"));
    let replay = tab.replay().expect("open");
    assert_eq!(replay.transcript.len(), 2, "the rows are untouched");
    assert_eq!(replay.log.len(), 2, "and so is the log");
}

/// MOD-47 M4 T6b: the flushed row supersedes the tail, with no double text.
#[test]
fn the_flushed_rows_replace_the_tail() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "half a sentence");
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "half a sentence, whole")],
        true,
    );
    let rows = body_of(&tab, &shell);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("half a sentence"))
            .count(),
        1,
        "{rows:#?}"
    );
    assert!(shows(&tab, &shell, "half a sentence, whole"));
    // The row that arrived is at or above the tail's `base_seq`: the tail is stale now.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "ghost");
    assert!(!shows(&tab, &shell, "ghost"));
}

/// MOD-47 M4 T6b: a delta whose `base_seq` is at or below a `seq` the log holds is ignored.
#[test]
fn a_stale_delta_is_ignored() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 1, 0, "old news");
    delta(&mut tab, &shell, ids::STEP_PLAN, 0, 0, "older news");
    assert!(!shows(&tab, &shell, "old news"));
    assert!(!shows(&tab, &shell, "older news"));
    assert!(tab.replay().expect("open").live_tail.is_none());
}

/// MOD-47 M4 T6b: `offset > len` drops the tail, and an offset-0 delta restores one; `offset <
/// len` truncates before appending.
#[test]
fn a_gap_drops_the_tail_and_a_reset_restores_it() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "abcdef");
    assert!(shows(&tab, &shell, "abcdef"));
    // A hole: bytes 6..20 never arrived.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 20, "tail");
    assert!(
        !shows(&tab, &shell, "abcdef"),
        "{:#?}",
        body_of(&tab, &shell)
    );
    assert!(!shows(&tab, &shell, "tail"));
    // Without a tail, a delta that does not start at 0 cannot start one.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 6, "more");
    assert!(tab.replay().expect("open").live_tail.is_none());
    // A reset restores it.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "restored");
    assert!(shows(&tab, &shell, "restored"));
    // The scrubbed prefix changed under the tail: truncate, then append.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 4, "XY");
    assert!(
        shows(&tab, &shell, "restXY"),
        "{:#?}",
        body_of(&tab, &shell)
    );
    assert!(!shows(&tab, &shell, "restored"));
}

/// MOD-47 M4 T6b: after a seam the open row is the next one: its tail starts again at offset 0
/// and the old tail goes with the flushed row.
#[test]
fn a_seam_moves_the_tail_to_the_next_row() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "first part");
    // A higher `base_seq` at offset 0 replaces the tail without a merge in between.
    delta(&mut tab, &shell, ids::STEP_PLAN, 3, 0, "second part");
    assert!(shows(&tab, &shell, "second part"));
    assert!(!shows(&tab, &shell, "first part"));
    // The old row flushes (seq 2): the tail of seq 3 is still ahead of the log.
    tail(
        &mut tab,
        &shell,
        ids::STEP_PLAN,
        vec![text(2, "first part, flushed")],
        true,
    );
    assert!(shows(&tab, &shell, "first part, flushed"));
    assert!(shows(&tab, &shell, "second part"));
    // A delta for the old row is stale now.
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 19, "late");
    assert!(!shows(&tab, &shell, "late"));
}

/// MOD-47 M4 T6b: a replay the store worker does not follow ignores deltas.
#[test]
fn a_replay_that_is_not_following_ignores_deltas() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, two_rows());
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "nobody follows");
    assert!(!shows(&tab, &shell, "nobody follows"));
    assert!(tab.replay().expect("open").live_tail.is_none());
    // No replay at all: nothing opens.
    let mut bare = live(&shell);
    delta(&mut bare, &shell, ids::STEP_PLAN, 2, 0, "nobody follows");
    assert!(bare.replay().is_none());
}

/// MOD-47 M4 T6b: the replay of another step is none of this delta's business.
#[test]
fn a_delta_for_another_step_is_ignored() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, StepId::new(), 2, 0, "elsewhere");
    assert!(!shows(&tab, &shell, "elsewhere"));
    assert!(tab.replay().expect("open").live_tail.is_none());
}

/// MOD-47 M4 T6b: the follow's last frame drops what was pending: the step rested, and rows are
/// the record.
#[test]
fn the_end_of_the_follow_drops_the_tail() {
    let shell = Shell::new();
    let mut tab = followed(&shell);
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "unfinished");
    assert!(shows(&tab, &shell, "unfinished"));
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), false);
    assert!(
        !shows(&tab, &shell, "unfinished"),
        "{:#?}",
        body_of(&tab, &shell)
    );
    assert!(tab.replay().expect("open").live_tail.is_none());
    delta(&mut tab, &shell, ids::STEP_PLAN, 2, 0, "after the end");
    assert!(!shows(&tab, &shell, "after the end"));
}

/// MOD-47 M4 T6b: a followed step with no rows yet still shows its first tail.
#[test]
fn a_tail_alone_is_a_body() {
    let shell = Shell::new();
    let mut tab = live(&shell);
    replay(&mut tab, &shell, Some(Vec::new()));
    tail(&mut tab, &shell, ids::STEP_PLAN, Vec::new(), true);
    delta(&mut tab, &shell, ids::STEP_PLAN, 0, 0, "first words");
    assert!(shows(&tab, &shell, "first words"));
    assert!(!shows(&tab, &shell, "recorded nothing"));
}
