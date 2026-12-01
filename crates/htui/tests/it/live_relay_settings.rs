//! `Settings > Live relay`, the section half (MOD-47 M4 T6c; D9, D10): the URL row over the database-wide
//! `live_relay_url` setting and the read-only status row, drawn through a [`SectionBench`].
//!
//! Every snapshot the section is fed is its own reply built as a literal, so no case reaches a
//! database (the worker half is `live_relay_settings_pg.rs`'s). The frame's clock is fixed
//! ([`LiveRelaySection::with_clock`]), so a `live since` line is the same on every run.
#![cfg(feature = "testkit")]

use std::time::Duration;

use chrono::{DateTime, Local, TimeZone, Utc};
use htui::app::{Action, Handled};
use htui::live_relay::LiveLink;
use htui::live_relay_settings::{LiveRelaySnapshot, OFFLINE_WRITE};
use htui::secrets_settings::DEMO_SESSION;
use htui::store_worker::{StoreReply, StoreRequest};
use htui::testkit::SectionBench;
use htui::ui::tabs::settings::live_relay::status_line;
use htui::ui::tabs::settings::{LiveRelaySection, SettingsSection};
use htui_core::model::{LiveRelayUrl, StoredLiveRelayUrl};
use tokio::time::Instant;

const URL: &str = "https://relay.example:7433";
const OTHER: &str = "https://other.example:7433";

fn url(text: &str) -> LiveRelayUrl {
    LiveRelayUrl::parse(text).expect("a valid URL")
}

fn token() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH
}

fn later() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH + chrono::Duration::seconds(1)
}

/// A fixed moment on both clocks: 09:41 local, 5 minutes after the link came up.
fn moment() -> (Instant, DateTime<Local>) {
    static AT: std::sync::OnceLock<(Instant, DateTime<Local>)> = std::sync::OnceLock::new();
    *AT.get_or_init(|| {
        let wall = Local
            .with_ymd_and_hms(2026, 12, 1, 9, 41, 0)
            .single()
            .expect("a local time");
        (Instant::now(), wall)
    })
}

fn up_five_minutes_ago(now: Instant) -> LiveLink {
    LiveLink::Up {
        since: now - Duration::from_secs(5 * 60),
    }
}

/// A writable snapshot with the row `row` (token `token()`) and `link`.
fn snapshot(row: Option<&str>, link: LiveLink) -> LiveRelaySnapshot {
    LiveRelaySnapshot {
        applicable: true,
        writable: true,
        url: row.map(|text| StoredLiveRelayUrl {
            url: Ok(url(text)),
            token: token(),
        }),
        link,
    }
}

fn section() -> LiveRelaySection {
    let (now, wall) = moment();
    LiveRelaySection::new().with_clock(now, wall)
}

async fn bench_with(snapshot: LiveRelaySnapshot) -> (SectionBench, LiveRelaySection) {
    let bench = SectionBench::new().await;
    let mut section = section();
    bench.reply(&mut section, &StoreReply::LiveRelay(snapshot));
    let _ = bench.drained();
    (bench, section)
}

fn typed(bench: &SectionBench, section: &mut LiveRelaySection, text: &str) {
    for c in text.chars() {
        assert_eq!(bench.key(section, &c.to_string()), Handled::Consumed);
    }
}

fn flattened(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sent_by(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_section_names_itself() {
    let section = LiveRelaySection::new();
    assert_eq!(section.id(), LiveRelaySection::ID);
    assert_eq!(section.title(), "Live relay");
    assert!(
        matches!(
            section
                .wants_requests(&htui_core::model::Scope {
                    workspace_id: htui_core::model::WorkspaceId::new(),
                    project_ids: Vec::new(),
                })
                .as_slice(),
            [StoreRequest::LiveRelayInfo]
        ),
        "the section asks for its own read"
    );
}

/// The URL and the link, at the narrowest width the app supports.
#[tokio::test]
async fn the_section_at_80_columns() {
    let (now, _) = moment();
    let (bench, section) = bench_with(snapshot(Some(URL), up_five_minutes_ago(now))).await;
    let frame = bench.render_section(&section, 80);
    assert!(frame.contains(URL), "{frame}");
    assert!(frame.contains("live since 09:36"), "{frame}");
    assert!(
        flattened(&frame).contains("speeds up enrolled boxes only"),
        "{frame}"
    );
    insta::assert_snapshot!("section_80", frame);
}

#[tokio::test]
async fn an_unset_url_reads_off() {
    let (bench, section) = bench_with(snapshot(None, LiveLink::Off)).await;
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("not set"), "{frame}");
    assert!(frame.contains("off \u{2014} no URL set"), "{frame}");
    assert!(!section.captures_input(), "no editor opens by itself");
}

#[tokio::test]
async fn a_typed_url_is_sent_with_its_token() {
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Off)).await;
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input());
    typed(&bench, &mut section, OTHER);
    assert_eq!(bench.key(&mut section, "Enter"), Handled::Consumed);
    match sent_by(&bench).as_slice() {
        [
            StoreRequest::SetLiveRelayUrl {
                url: sent,
                expected,
            },
        ] => {
            assert_eq!(sent, &url(OTHER));
            assert_eq!(*expected, Some(token()));
        }
        other => panic!("one URL write, got {other:?}"),
    }
    assert!(!section.captures_input(), "the field closed");
    bench.reply(
        &mut section,
        &StoreReply::LiveRelay(snapshot(Some(OTHER), LiveLink::Connecting)),
    );
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("the live relay URL is set"), "{frame}");
    assert!(frame.contains("connecting"), "{frame}");

    // Over no row, the write expects none.
    let (bench, mut section) = bench_with(snapshot(None, LiveLink::Off)).await;
    bench.key(&mut section, "e");
    typed(&bench, &mut section, URL);
    bench.key(&mut section, "Enter");
    assert!(
        matches!(
            sent_by(&bench).as_slice(),
            [StoreRequest::SetLiveRelayUrl { expected: None, .. }]
        ),
        "no row, no token"
    );
}

#[tokio::test]
async fn a_refused_url_says_why_and_sends_nothing() {
    let (bench, mut section) = bench_with(snapshot(None, LiveLink::Off)).await;
    bench.key(&mut section, "e");
    typed(&bench, &mut section, "http://relay.example");
    bench.key(&mut section, "Enter");
    assert!(sent_by(&bench).is_empty(), "nothing was sent");
    assert!(section.captures_input(), "the field stays open");
    let why = LiveRelayUrl::parse("http://relay.example")
        .expect_err("plain http beyond loopback")
        .to_string();
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains(&flattened(&why)), "{frame}");

    // An empty submit changes nothing and says so.
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Off)).await;
    bench.key(&mut section, "e");
    bench.key(&mut section, "Enter");
    assert!(sent_by(&bench).is_empty());
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("nothing typed"), "{frame}");
}

#[tokio::test]
async fn clear_sends_the_token() {
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Off)).await;
    assert_eq!(bench.key(&mut section, "c"), Handled::Consumed);
    match sent_by(&bench).as_slice() {
        [StoreRequest::ClearLiveRelayUrl { expected }] => assert_eq!(*expected, token()),
        other => panic!("one clear, got {other:?}"),
    }
    assert!(
        bench.key_hint(&section).contains('\u{2026}'),
        "the write is in flight"
    );
    bench.reply(
        &mut section,
        &StoreReply::LiveRelay(snapshot(None, LiveLink::Off)),
    );
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("the live relay URL is cleared"), "{frame}");

    // No row: nothing to clear, nothing sent.
    bench.key(&mut section, "c");
    assert!(sent_by(&bench).is_empty());
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("nothing to clear"), "{frame}");
}

#[tokio::test]
async fn a_stale_reply_rereads_and_says_so() {
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Off)).await;
    bench.key(&mut section, "e");
    typed(&bench, &mut section, "https://mine.example:7433");
    bench.key(&mut section, "Enter");
    let _ = sent_by(&bench);
    let mut moved = snapshot(Some(OTHER), LiveLink::Off);
    if let Some(row) = moved.url.as_mut() {
        row.token = later();
    }
    bench.reply(&mut section, &StoreReply::LiveRelayStale(Box::new(moved)));
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("changed elsewhere"), "{frame}");
    assert!(frame.contains(OTHER), "the row now: {frame}");

    bench.key(&mut section, "e");
    typed(&bench, &mut section, "https://mine.example:7433");
    bench.key(&mut section, "Enter");
    assert!(
        matches!(
            sent_by(&bench).as_slice(),
            [StoreRequest::SetLiveRelayUrl { expected: Some(at), .. }] if *at == later()
        ),
        "the fresh token"
    );
}

#[tokio::test]
async fn demo_and_offline_refuse_writes_in_words() {
    let (bench, mut section) = bench_with(LiveRelaySnapshot {
        applicable: false,
        writable: false,
        url: None,
        link: LiveLink::Off,
    })
    .await;
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("n/a in a demo session"), "{frame}");
    bench.key(&mut section, "e");
    assert!(!section.captures_input());
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains(&flattened(DEMO_SESSION)), "{frame}");

    let (bench, mut section) = bench_with(LiveRelaySnapshot {
        applicable: true,
        writable: false,
        url: None,
        link: LiveLink::Off,
    })
    .await;
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(
        frame.contains("cannot be read while Postgres is offline"),
        "{frame}"
    );
    bench.key(&mut section, "e");
    assert!(!section.captures_input());
    bench.key(&mut section, "c");
    assert!(sent_by(&bench).is_empty(), "nothing was sent");
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains(&flattened(OFFLINE_WRITE)), "{frame}");
}

#[test]
fn every_link_state_has_a_status_line() {
    let (now, wall) = moment();
    let cases = [
        (LiveLink::Off, "off \u{2014} no URL set"),
        (LiveLink::Stopped, "stopped \u{2014} the store is offline"),
        (
            LiveLink::Unusable("this machine is not a registered box".to_owned()),
            "unusable: this machine is not a registered box",
        ),
        (LiveLink::Connecting, "connecting"),
        (up_five_minutes_ago(now), "live since 09:36"),
        (
            LiveLink::Down {
                reason: "the server refused the ticket".to_owned(),
                retry_in: Duration::from_millis(4200),
            },
            "down: the server refused the ticket; retrying in 5 s",
        ),
    ];
    for (link, want) in cases {
        assert_eq!(status_line(&link, now, wall), want);
    }
}

/// F2 M2: the relay's link moving on its own reaches an open section: the status row follows, and
/// the URL row, the token and a half-typed edit stay as they were.
#[tokio::test]
async fn an_unasked_link_update_moves_only_the_status() {
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Connecting)).await;
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("connecting"), "{frame}");
    bench.reply(&mut section, &StoreReply::LiveLink(LiveLink::Stopped));
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("stopped"), "{frame}");
    assert!(!frame.contains("connecting"), "{frame}");
    assert!(frame.contains(URL), "the URL row is kept: {frame}");
    assert!(sent_by(&bench).is_empty(), "a push is not asked back");

    // A write in flight keeps its attribution: the push is not its answer.
    bench.key(&mut section, "c");
    let _ = sent_by(&bench);
    bench.reply(&mut section, &StoreReply::LiveLink(LiveLink::Connecting));
    bench.reply(
        &mut section,
        &StoreReply::LiveRelay(snapshot(None, LiveLink::Off)),
    );
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("cleared"), "{frame}");
}

/// A failed read is the outage, a failed write reads the row again, and `r` re-reads.
#[tokio::test]
async fn a_failed_write_reads_again_and_r_rereads() {
    let (bench, mut section) = bench_with(snapshot(Some(URL), LiveLink::Off)).await;
    bench.key(&mut section, "c");
    let _ = sent_by(&bench);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "clear_live_relay_url",
            message: "the database refused".to_owned(),
        },
    );
    assert!(matches!(
        sent_by(&bench).as_slice(),
        [StoreRequest::LiveRelayInfo]
    ));
    let frame = flattened(&bench.render_section(&section, 100));
    assert!(frame.contains("the database refused"), "{frame}");

    assert_eq!(bench.key(&mut section, "r"), Handled::Consumed);
    assert!(matches!(
        sent_by(&bench).as_slice(),
        [StoreRequest::LiveRelayInfo]
    ));
}
