//! The Live relay section of the Settings tab (MOD-47 M4 D9, D10): the database-wide
//! `live_relay_url` setting and a read-only status row for this TUI's relay link.
//!
//! It mirrors the URL row of [`QdrantSection`](super::QdrantSection) and nothing else: no key row,
//! no adoption and no probe. It holds no store handle (`R-NF-3`): it names one read
//! ([`StoreRequest::LiveRelayInfo`]), is handed the [`LiveRelaySnapshot`] that comes back, and
//! every write leaves through `ctx.request`. A set or a clear carries the row's compare-and-set
//! token from the snapshot; a miss comes back as [`StoreReply::LiveRelayStale`] and the section
//! takes the fresh token from it.
//!
//! The status row is the only place the relay's state is shown (D10): the relay fails open, so no
//! error of it ever reaches another tab.

use chrono::{DateTime, Local, Utc};
use crossterm::event::KeyEvent;
use htui_core::model::{LiveRelayUrl, Scope};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::borrow::Cow;
use std::cell::Cell;
use tokio::time::Instant;

use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::live_relay::LiveLink;
use crate::live_relay_settings::{LiveRelaySnapshot, OFFLINE_WRITE};
use crate::secrets_settings::DEMO_SESSION;
use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::chips::key_line;
use crate::ui::kit::form::{self, Form, Value};
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::pane::ScrollSpan;
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::tabs::settings::{CHANGED_ELSEWHERE_CLOSED, SectionId, SettingsSection};
use crate::ui::{FieldOutcome, TextField, Theme};

const NOT_READ: &str = "not read yet";
const DEMO_ROW: &str = "n/a in a demo session";
const OFFLINE_ROW: &str = "cannot be read while Postgres is offline";
const NOT_SET: &str = "not set";
const UNAVAILABLE: &str = "the live relay setting is unavailable";

const URL_LABEL: &str = "Server URL";
const NEW_URL_LABEL: &str = "new URL";
const STATUS_LABEL: &str = "Status";
const LABEL_WIDTH: u16 = 10;

/// What the section says about itself under the URL row: what the relay is for, and that it
/// changes nothing about where the truth lives.
const GUIDE: &str = "speeds up enrolled boxes only; Postgres stays the source of truth";
const EMPTY_URL: &str = "nothing typed; the live relay URL is unchanged";
const NOTHING_TO_CLEAR: &str = "no live relay URL is set; nothing to clear";
const URL_SET: &str = "the live relay URL is set for every box";
const URL_CLEARED: &str = "the live relay URL is cleared for every box";
const URL_CHANGED_ELSEWHERE: &str =
    "the live relay URL changed elsewhere; nothing was cleared \u{2014} the row shows it now";

const HINT_BROWSE: HintSpec = &[
    Hint::One(Act::Edit, "edit"),
    Hint::One(Act::Clear, "clear"),
    Hint::One(Act::Reload, "reload"),
];
const HINT_NO_SNAPSHOT: HintSpec = &[Hint::One(Act::Reload, "reload")];
const HINT_EDITING: HintSpec = &[
    Hint::One(Act::FieldSubmit, "store"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The status row's sentence for `link` (D10), one per state. `now` and `wall` are the
/// same moment on the monotonic and the wall clock, so `Up { since }` reads as a clock time.
#[must_use]
pub fn status_line(link: &LiveLink, now: Instant, wall: DateTime<Local>) -> String {
    match link {
        LiveLink::Off => "off \u{2014} no URL set".to_owned(),
        LiveLink::Stopped => "stopped \u{2014} the store is offline".to_owned(),
        LiveLink::Unusable(why) => format!("unusable: {why}"),
        LiveLink::Connecting => "connecting".to_owned(),
        LiveLink::Up { since } => {
            let ago = chrono::Duration::from_std(now.saturating_duration_since(*since))
                .unwrap_or_else(|_| chrono::Duration::zero());
            format!("live since {}", (wall - ago).format("%H:%M"))
        }
        LiveLink::Down { reason, retry_in } => {
            format!(
                "down: {reason}; retrying in {} s",
                retry_in.as_secs_f64().ceil()
            )
        }
    }
}

#[derive(Default)]
enum Mode {
    #[default]
    Browse,
    EditingUrl(TextField),
}

#[derive(Clone, PartialEq, Eq)]
struct Notice {
    text: String,
    error: bool,
}

/// Live relay section of Settings tab
pub struct LiveRelaySection {
    mode: Mode,
    notice: Option<Notice>,
    snapshot: Option<LiveRelaySnapshot>,
    unavailable: Option<String>,
    busy: Option<&'static str>,
    /// An `r` re-read is out: the next snapshot is its answer, never a write's.
    read_out: bool,
    scroll: Cell<Option<ScrollSpan>>,
    /// A fixed `(now, wall clock)` pair, for a test's frame; `None` reads both clocks.
    clock: Option<(Instant, DateTime<Local>)>,
}

impl std::fmt::Debug for LiveRelaySection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveRelaySection").finish_non_exhaustive()
    }
}

impl Default for LiveRelaySection {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveRelaySection {
    /// The ID for the live relay settings section
    pub const ID: SectionId = SectionId("live_relay");

    /// Create a new LiveRelaySection
    #[must_use]
    pub fn new() -> Self {
        Self {
            mode: Mode::default(),
            notice: None,
            snapshot: None,
            unavailable: None,
            busy: None,
            read_out: false,
            scroll: Cell::new(None),
            clock: None,
        }
    }

    /// Reads the status row's clock from `now` and `wall` (one moment on both), so a frame
    /// that shows `live since` is the same on every run.
    #[must_use]
    pub fn with_clock(mut self, now: Instant, wall: DateTime<Local>) -> Self {
        self.clock = Some((now, wall));
        self
    }

    /// Why a write is refused right now, or `None` when it is taken. Silent (`Some(None)`) while
    /// nothing is read yet.
    fn refusal(&self) -> Option<Option<String>> {
        if let Some(busy) = self.busy {
            return Some(Some(in_flight(busy)));
        }
        if self.unavailable.is_some() {
            return Some(None);
        }
        match &self.snapshot {
            None => Some(None),
            Some(s) if !s.applicable => Some(Some(DEMO_SESSION.to_owned())),
            Some(s) if !s.writable => Some(Some(OFFLINE_WRITE.to_owned())),
            Some(_) => None,
        }
    }

    /// Whether a key that opens the editor or clears is refused; the refusal is said.
    fn blocked(&mut self) -> bool {
        match self.refusal() {
            None => false,
            Some(why) => {
                if let Some(why) = why {
                    self.refuse(why);
                }
                true
            }
        }
    }

    /// The row's token as the snapshot read it.
    fn token(&self) -> Option<DateTime<Utc>> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.url.as_ref())
            .map(|stored| stored.token)
    }

    fn on_edit(&mut self) {
        self.mode = Mode::EditingUrl(TextField::new());
    }

    fn on_clear(&mut self, ctx: &Ctx<'_>) {
        match self.token() {
            Some(expected) => self.send(StoreRequest::ClearLiveRelayUrl { expected }, ctx),
            None => self.refuse(NOTHING_TO_CLEAR.to_owned()),
        }
    }

    fn submit_url(&mut self, text: &str, ctx: &Ctx<'_>) {
        if text.is_empty() {
            self.mode = Mode::Browse;
            self.say(EMPTY_URL);
            return;
        }
        let url = match LiveRelayUrl::parse(text) {
            Ok(url) => url,
            Err(why) => {
                self.refuse(why.to_string());
                return;
            }
        };
        // The row may have moved while the field was open: the token of the snapshot now.
        if self.blocked() {
            self.mode = Mode::Browse;
            return;
        }
        let expected = self.token();
        self.mode = Mode::Browse;
        self.send(StoreRequest::SetLiveRelayUrl { url, expected }, ctx);
    }

    /// Sends one write and remembers its name until the reply, so a snapshot can say what it did
    /// and a failure lands on this section.
    fn send(&mut self, request: StoreRequest, ctx: &Ctx<'_>) {
        self.busy = Some(request.name());
        self.notice = None;
        ctx.request(request);
    }

    fn stack(&self) -> Stack<'static> {
        match self.mode {
            Mode::Browse => views::LIVE_RELAY_BROWSE,
            Mode::EditingUrl(_) => views::CAPTURE,
        }
    }

    fn on_editor_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::EditingUrl(input) = &mut self.mode else {
            return Handled::Pass;
        };
        let outcome = input.on_key(key);
        let submitted = matches!(outcome, FieldOutcome::Submit)
            .then(|| input.text().unwrap_or("").trim().to_owned());
        match outcome {
            FieldOutcome::Consumed => Handled::Consumed,
            FieldOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
            FieldOutcome::Submit => {
                if let Some(text) = submitted {
                    self.submit_url(&text, ctx);
                }
                Handled::Consumed
            }
            // The field passed it: the editor keeps it unless the modal global layer admits it.
            FieldOutcome::Pass => modal_rest(views::CAPTURE, ctx.pressed(&key)),
        }
    }

    fn on_browse_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::LIVE_RELAY_BROWSE, chord) {
            match act {
                Act::Edit => {
                    if !self.blocked() {
                        self.on_edit();
                    }
                    return Handled::Consumed;
                }
                Act::Clear => {
                    if !self.blocked() {
                        self.on_clear(ctx);
                    }
                    return Handled::Consumed;
                }
                // A re-read, never refused: it is how the unavailable state recovers. It sets no
                // `busy`.
                Act::Reload => {
                    self.read_out = true;
                    ctx.request(StoreRequest::LiveRelayInfo);
                    return Handled::Consumed;
                }
                // One row takes a write, so there is no cursor to move; the keys are the list's
                // and are answered, not passed on.
                Act::ListDown | Act::ListUp => return Handled::Consumed,
                // A global act: the shell resolves the same stack and applies it.
                _ => continue,
            }
        }
        Handled::Pass
    }

    fn url_value(&self) -> Value<'static> {
        let text = match &self.snapshot {
            None => NOT_READ.to_owned(),
            Some(s) if !s.applicable => DEMO_ROW.to_owned(),
            Some(s) if !s.writable => OFFLINE_ROW.to_owned(),
            Some(s) => match &s.url {
                None => format!("{NOT_SET} \u{b7} off"),
                Some(stored) => match &stored.url {
                    Ok(url) => url.to_string(),
                    Err(why) => format!("not usable: {why}"),
                },
            },
        };
        Value::ReadOnly(Cow::Owned(text))
    }

    fn status_value(&self) -> Value<'static> {
        let text = match &self.snapshot {
            None => NOT_READ.to_owned(),
            Some(s) if !s.applicable => DEMO_ROW.to_owned(),
            Some(s) => {
                let (now, wall) = self.clock.unwrap_or_else(|| (Instant::now(), Local::now()));
                status_line(&s.link, now, wall)
            }
        };
        Value::ReadOnly(Cow::Owned(text))
    }

    fn form(&self, keys: &Keys) -> Form<'_> {
        let mut url = form::Field::new(URL_LABEL, self.url_value());
        let status = form::Field::new(STATUS_LABEL, self.status_value());
        let mut form = Form::new().label_width(LABEL_WIDTH);
        if let Mode::EditingUrl(input) = &self.mode {
            form = form.field(url);
            let submit = keys.label(views::CAPTURE, Act::FieldSubmit);
            let guide = match submit {
                Some(key) => {
                    format!("{key} stores it for every box; an empty line changes nothing")
                }
                None => "stores it for every box; an empty line changes nothing".to_owned(),
            };
            let field = form::Field::new(NEW_URL_LABEL, Value::Text(input));
            let field = match &self.notice {
                Some(Notice { text, error: true }) => field.error(text.as_str()),
                Some(Notice { text, error: false }) => field.help(text.as_str()),
                None => field.help(guide),
            };
            return form.field(field).field(status).focus(1).editing(true);
        }
        url = url.help(GUIDE);
        form.field(url).field(status).focus(0).editing(false)
    }

    fn notice_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let (Some(said), Mode::Browse) = (&self.notice, &self.mode) else {
            return Vec::new();
        };
        let tone = if said.error { Tone::Error } else { Tone::Info };
        wrapped(&said.text, usize::from(width).max(1))
            .into_iter()
            .map(|line| notice(&line, tone, theme))
            .collect()
    }

    fn hint_text(&self, keys: &Keys) -> String {
        let spec = match self.mode {
            Mode::EditingUrl(_) => HINT_EDITING,
            Mode::Browse if self.unavailable.is_some() || self.snapshot.is_none() => {
                HINT_NO_SNAPSHOT
            }
            Mode::Browse => HINT_BROWSE,
        };
        let text = keys.hint(self.stack(), spec);
        match self.busy {
            Some(busy) if matches!(self.mode, Mode::Browse) && self.notice.is_none() => {
                format!("{text} \u{b7} {}\u{2026}", doing(busy))
            }
            _ => text,
        }
    }

    fn say(&mut self, text: &str) {
        self.notice = Some(Notice {
            text: text.to_owned(),
            error: super::is_error(text),
        });
    }

    fn refuse(&mut self, text: String) {
        self.notice = Some(Notice { text, error: true });
    }

    fn take(&mut self, snapshot: &LiveRelaySnapshot) {
        self.unavailable = None;
        self.snapshot = Some(snapshot.clone());
    }

    /// A fresh snapshot, and the write that asked for it, if any, says what it did (a reply names
    /// no request, so attribution is by order, as the Qdrant section's).
    fn on_snapshot(&mut self, snapshot: &LiveRelaySnapshot) {
        let write = if std::mem::take(&mut self.read_out) {
            None
        } else {
            self.busy.take()
        };
        self.take(snapshot);
        let said = match write {
            Some("set_live_relay_url") => Some(URL_SET),
            Some("clear_live_relay_url") => Some(URL_CLEARED),
            _ => None,
        };
        if let Some(said) = said {
            self.mode = Mode::Browse;
            self.say(said);
        }
    }

    /// A compare-and-set miss: the row moved under the write, which did not apply. The fresh
    /// snapshot carries the token the next write presents.
    fn on_stale(&mut self, snapshot: &LiveRelaySnapshot) {
        let write = self.busy.take();
        self.take(snapshot);
        self.mode = Mode::Browse;
        self.say(match write {
            Some("set_live_relay_url") => CHANGED_ELSEWHERE_CLOSED,
            _ => URL_CHANGED_ELSEWHERE,
        });
    }

    /// A refused request. A refused write may have landed with its follow-up read failing, so the
    /// section reads itself again; the refusal's sentence stays. A refused read is the outage.
    fn on_failed(&mut self, request: &str, message: &str, ctx: &Ctx<'_>) {
        if self.busy == Some(request) {
            self.busy = None;
            self.refuse(message.to_owned());
            self.read_out = true;
            ctx.request(StoreRequest::LiveRelayInfo);
        } else if request == "live_relay_info" {
            self.read_out = false;
            self.unavailable = Some(message.to_owned());
        }
    }
}

/// What a second write is told while the first is still out, in words (no request name).
fn in_flight(busy: &str) -> String {
    format!("still {} \u{2014} wait for the store's answer", doing(busy))
}

/// What the request `busy` is doing, as the user reads it.
fn doing(busy: &str) -> &'static str {
    match busy {
        "set_live_relay_url" => "setting the live relay URL for every box",
        "clear_live_relay_url" => "clearing the live relay URL for every box",
        "live_relay_info" => "reading the live relay setting",
        _ => "writing",
    }
}

impl SettingsSection for LiveRelaySection {
    fn id(&self) -> SectionId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Live relay"
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        vec![StoreRequest::LiveRelayInfo]
    }

    fn on_scope_change(&mut self, _scope: &Scope) {
        self.mode = Mode::Browse;
        self.notice = None;
    }

    fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
    }

    fn on_paste(&mut self, text: &str, ctx: &mut Ctx<'_>) -> Handled {
        let Mode::EditingUrl(input) = &mut self.mode else {
            return Handled::Pass;
        };
        if !input.on_paste(text) {
            ctx.emit(crate::app::Action::Error(
                crate::ui::text_field::PASTE_DOES_NOT_FIT.to_owned(),
            ));
        }
        Handled::Consumed
    }

    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        match self.mode {
            Mode::EditingUrl(_) => self.on_editor_key(key, ctx),
            Mode::Browse => self.on_browse_key(key, ctx),
        }
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::LiveRelay(snapshot) => self.on_snapshot(snapshot),
            StoreReply::LiveRelayStale(snapshot) => self.on_stale(snapshot),
            // F2 M2: the relay's state moved on its own; nothing else about the section does.
            StoreReply::LiveLink(link) => {
                if let Some(snapshot) = self.snapshot.as_mut() {
                    snapshot.link = link.clone();
                }
            }
            StoreReply::Failed { request, message } => self.on_failed(request, message, ctx),
            _ => {}
        }
    }

    fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        key_line(self.hint_text(keys), theme)
    }

    fn scroll(&self) -> Option<ScrollSpan> {
        self.scroll.get()
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let said = self.notice_lines(area.width, theme);
        let [rows, notice_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(u16::try_from(said.len()).unwrap_or(u16::MAX)),
        ])
        .areas(area);
        self.scroll.set(None);
        if let Some(why) = &self.unavailable {
            let lines: Vec<Line<'static>> = wrapped(
                &format!("{UNAVAILABLE}: {why}"),
                usize::from(rows.width).max(1),
            )
            .into_iter()
            .map(|line| notice(&line, Tone::Error, theme))
            .collect();
            frame.render_widget(Paragraph::new(lines), rows);
        } else {
            let mut laid = self
                .form(ctx.keys())
                .layout(rows.width, ctx.accent(), theme);
            let offset = laid.offset(rows.height);
            let total = laid.lines.len();
            let shown: Vec<Line<'static>> = laid.lines.drain(offset.min(total)..).collect();
            frame.render_widget(Paragraph::new(shown), rows);
            self.scroll
                .set(Some(ScrollSpan::new(total, offset).rows(rows)));
        }
        if !said.is_empty() {
            frame.render_widget(Paragraph::new(said), notice_area);
        }
    }
}
