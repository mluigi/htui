//! The `columns` topic of `settings`.

use super::*;

/// [`default_at`], [`quota_at`] and [`on_box_at`] at that same width, which is where all but one of
/// this file's cases look.
const DEFAULT_AT: usize = default_at(SECTION_WIDE as usize);

const QUOTA_AT: usize = quota_at(SECTION_WIDE as usize);

/// One registry row whose `agent_box` carries a `quota` blob, for the quota column's own table
/// (MOD-2 D73).
///
/// Written onto a [`probed_row`] rather than through a parameter of it, so the twenty-odd cases
/// that only care about `probe` keep the four-argument helper they were written against.
fn quota_row(name: &str, quota: Option<Value>) -> AgentSummary {
    let mut summary = probed_row(
        name,
        true,
        Some("0.48.0"),
        Some(json!({ "status": "ready", "source": "probe" })),
    );
    summary
        .on_box
        .as_mut()
        .expect("`probed_row` always writes an `agent_box` row")
        .quota = quota;
    summary
}

/// The `quota` cell of one row, taken by character offset.
///
/// By offset and not by counting words, because a quota cell holds spaces of its own
/// (`62% to 09-08`), so nothing after it can be found by splitting a line on whitespace.
fn quota_cell(rendered: &str, name: &str) -> String {
    row_line(rendered, name)
        .chars()
        .skip(QUOTA_AT)
        .take(ON_BOX_AT - QUOTA_AT)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// The `default` cell of one row, taken by character offset for [`quota_cell`]'s reason: a model
/// id is one word, but the columns on either side of it are not, so the cell is found by where it
/// starts and not by counting.
fn default_cell(rendered: &str, name: &str) -> String {
    row_line(rendered, name)
        .chars()
        .skip(DEFAULT_AT)
        .take(DEFAULT_WIDTH)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// D76: the `default` column holds the whole `default_model` string, not a prefix of it.
///
/// `gemini-3.7-flash-high` is `agy`'s seeded default and 21 characters long; at `Length(9)` the
/// cell read `gemini-3.`, which names no model at all — the id *is* the coordinate
/// `docs/ANA-4.md` §4.4 selects a model by, so a truncated one is not a shorter answer but a wrong
/// one. The eight headers are asserted beside it because the 12 columns this needed came out of
/// the other seven, and the floor D76 set on that trade is that every header still reads.
#[tokio::test]
async fn the_default_column_holds_the_whole_model_id() {
    let bench = SectionBench::new().await;
    let mut row = quota_row("seeded", None);
    row.agent.default_model = Some(SEEDED_MODEL.to_owned());

    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(vec![row]));
    let rendered = render_section(&section, &bench.ctx());

    assert_eq!(
        default_cell(&rendered, "seeded"),
        SEEDED_MODEL,
        "the `default` column renders the id whole:\n{rendered}"
    );

    let header = rendered
        .lines()
        .next()
        .expect("the table draws a header row");
    for label in HEADERS {
        assert!(
            header.contains(label),
            "the `{label}` header is drawn whole: {header}"
        );
    }
}

/// D89's trade, both ends of it, at the [`SECTION_BORDERED`] width the running app draws in.
///
/// **This case inverts D76's.** It used to assert that `on this box` held `unauthenticated` whole,
/// which is what `name`'s 12 → 8 narrowing had bought. D89 reverses the ranking: `name` is first
/// now, `on this box` is the donor, and what this case pins is the new bargain rather than the old
/// one.
///
/// - `claude-cli` — the registry name MOD-2 milestone 8 adds, and the longest in the tree —
///   renders **whole** at 98. That is what the 10-cell minimum is for, and 10 is not a round
///   number: it is that name's length, with nothing to spare. Since MOD-115 M3 `kit::list`'s
///   gutter costs one cell of the 98, and `enabled`'s header gave it back: it starts in the blank
///   gap before its 6-cell column (MOD-81).
/// - the verdict reads `⚠ needs login` (MOD-83, the maintainer's answer of 2026-10-21): 13 cells,
///   the column whole, where D89's `unauthenticated` (15) had clipped to `unauthenticat`. The
///   column stays 13 (D-18: never the donor again).
/// - the model id still costs nothing, which is the half of D76 that D89 left standing.
///
/// Asserted on **one row and one render**, because the three claims are the ends of one trade: a
/// change that took width back off any of them would pass one of these and fail another, and this
/// is where that shows up as a test rather than as a screen.
#[tokio::test]
async fn the_name_column_holds_the_whole_row_name_and_on_this_box_pays() {
    let bench = SectionBench::new().await;
    let mut row = probed_row(
        "claude-cli",
        true,
        Some("1.1.26"),
        Some(json!({ "status": "unauthenticated", "source": "probe" })),
    );
    row.agent.default_model = Some(SEEDED_MODEL.to_owned());

    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(vec![row]));
    let rendered = render_section_at(&section, &bench.ctx(), SECTION_BORDERED);
    let bordered = SECTION_BORDERED as usize;

    assert_eq!(
        cell_at(&rendered, "claude-cli", bordered, 0, name_width(bordered)),
        "claude-cli",
        "the `name` column renders the whole row name at the width the app actually \
         draws:\n{rendered}"
    );
    assert_eq!(
        cell_at(
            &rendered,
            "claude-cli",
            bordered,
            on_box_at(bordered),
            ON_BOX_WIDTH
        ),
        NEEDS_LOGIN,
        "and `on this box` holds its whole verdict:\n{rendered}"
    );
    assert_eq!(
        cell_at(
            &rendered,
            "claude-cli",
            bordered,
            default_at(bordered),
            DEFAULT_WIDTH
        ),
        SEEDED_MODEL,
        "the model id still costs nothing — D76's #1 survives D89 untouched:\n{rendered}"
    );
}

/// D89's other half: every character a wider terminal adds goes to `name` first, uncapped.
///
/// This is the behaviour the maintainer asked for — "wider, like 128", then "increase it to maximum
/// or like 256, there is no need to optimize the length" — and `Fill(1)` is that instruction with
/// no number in it at all.
///
/// The widths below are the measured resolution of ratatui 0.30.2's solver, and the case exists
/// because the obvious literal reading of the instruction does the opposite of what it sounds like:
/// `Constraint::Min(256)` resolves to `[91, 0, 0, 0, 0, 0, 0, 0]` at 98 — one column of names and
/// seven of nothing. A floor larger than the width does not widen a column, it starves its
/// neighbours. `Max(256)` and `Fill(1)` are identical at every width, so the code says `Fill(1)`.
#[tokio::test]
async fn the_name_column_absorbs_every_character_a_wider_terminal_adds() {
    let bench = SectionBench::new().await;
    let row = probed_row("claude-cli", true, Some("1.1.26"), None);
    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(vec![row]));

    for (width, expected) in [
        (98usize, 10usize),
        (100, 12),
        (120, 32),
        (160, 72),
        (200, 112),
    ] {
        assert_eq!(
            name_width(width),
            expected,
            "the arithmetic D89 was decided on: width minus the gutter, the seven fixed \
             columns and their seven gaps, with no cap above it"
        );
        let rendered = render_section_at(
            &section,
            &bench.ctx(),
            u16::try_from(width).expect("a terminal width"),
        );
        assert!(
            rendered
                .lines()
                .any(|line| content(line).starts_with("claude-cli")),
            "and the name draws whole at {width} columns:\n{rendered}"
        );
    }
}

/// The `quota` column, one row per shape plan D73 names (`R-TUI-8`, `docs/ANA-4.md` §7).
///
/// The four rows are the four answers this column has: the ANA-4 §7 document, whose tightest
/// window is the seven-day one; a source that reports no allowance at all and so carries only what
/// the session has spent; a box with a row but no blob; and a blob that parses as JSON and says
/// nothing this build understands — which is the `agy` fixture's shape, and is `—` rather than a
/// guess.
#[tokio::test]
async fn the_quota_column_renders_windows_spend_and_nothing() {
    let bench = SectionBench::new().await;
    let rows = vec![
        quota_row(
            "windows",
            Some(json!({
                "source": "acp_meta_rate_limit",
                "billing": "subscription",
                "status": "allowed",
                "exhausted": false,
                "windows": [
                    { "id": "five_hour", "utilization": 0.26, "resets_at": "2026-09-05T13:20:00Z" },
                    { "id": "seven_day", "utilization": 0.62, "resets_at": "2026-09-08T08:00:00Z" },
                ],
                "spend": { "session_micros": 394_692, "currency": "USD" },
                "observed_at": "2026-09-05T12:31:07Z",
            })),
        ),
        quota_row(
            "spend-only",
            Some(json!({
                "source": "none",
                "billing": "per_token",
                "status": "unknown",
                "exhausted": false,
                "windows": [],
                "spend": { "session_micros": 394_692, "currency": "USD" },
                "observed_at": "2026-09-05T12:31:07Z",
            })),
        ),
        quota_row("no-blob", None),
        quota_row("unparsable", Some(json!({ "remaining": 100 }))),
    ];

    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(rows));
    let rendered = render_section(&section, &bench.ctx());

    for (row, expected) in [
        // The reset without its clock time: D76 spent ` %H:%M` on the `default` column, and the
        // date is what a window's own doc comment calls the true half of the warning.
        ("windows", "62% to 09-08"),
        ("spend-only", "$0.39 spent"),
        ("no-blob", "\u{2014}"),
        ("unparsable", "\u{2014}"),
    ] {
        assert_eq!(
            quota_cell(&rendered, row),
            expected,
            "the `quota` column of `{row}` reads `{expected}`:\n{rendered}"
        );
    }

    insta::assert_snapshot!("agents_quota", rendered);
}

/// Review L-3: a window at `0.996` reads **`99%`**, not `100%`.
///
/// `{:.0}` rounded `0.995..0.999` up, and `100%` in this column is a claim about the *other* reader
/// of the same document: `quota::available` skips a row on `utilization >= 1.0` and this window is
/// below it, so the cell announced an exhausted allowance the predicate would still have selected —
/// two readers of one blob disagreeing, with the pessimistic one on screen.
///
/// The second row is the other half of the trade: `0.57` still reads `57%`, which a plain
/// `floor` of the product would render `56%` (`0.57 * 100.0` is `56.99999999999999289`). A window
/// that genuinely is full still reads `100%`, and the availability verdicts are asserted beside the
/// cells so a future change to either side fails here rather than on a screen.
#[tokio::test]
async fn a_window_short_of_full_is_not_rounded_up_to_a_full_one() {
    use htui_core::model::{Availability, quota};

    let window = |utilization: f64| {
        json!({
            "source": "acp_meta_rate_limit",
            "billing": "subscription",
            "status": "allowed",
            "exhausted": false,
            "windows": [
                { "id": "five_hour", "utilization": utilization,
                  "resets_at": "2026-09-08T08:00:00Z" },
            ],
            "spend": { "session_micros": 394_692, "currency": "USD" },
            "observed_at": "2026-09-05T12:31:07Z",
        })
    };

    let bench = SectionBench::new().await;
    let rows = vec![
        quota_row("nearly", Some(window(0.996))),
        quota_row("mid", Some(window(0.57))),
        quota_row("full", Some(window(1.0))),
    ];

    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(rows));
    let rendered = render_section(&section, &bench.ctx());

    for (row, utilization, expected) in [
        ("nearly", 0.996, "99% to 09-08"),
        ("mid", 0.57, "57% to 09-08"),
        ("full", 1.0, "100% to 09-08"),
    ] {
        assert_eq!(
            quota_cell(&rendered, row),
            expected,
            "the `quota` column of `{row}` reads `{expected}`:\n{rendered}"
        );
        let full = matches!(
            quota::available(Some(&window(utilization)), None, None),
            Availability::Skip(_)
        );
        assert_eq!(
            full,
            expected.starts_with("100%"),
            "the cell and the predicate agree about `{row}`: only a full window reads `100%`"
        );
    }
}

/// `docs/ANA-4.md` §7 requires the refresh limit be "stated in the UI rather than implied": a
/// probe handshake reports no allowance, so `r` re-probes every row and moves this column on none
/// of them. The hint line is where the section says so, because it is where every other key it
/// binds is written (MOD-20 D19).
#[tokio::test]
async fn the_idle_hint_says_r_cannot_refresh_quota() {
    let bench = SectionBench::new().await;
    let section = section_over(&bench, vec![registry_row("declared", true)]);

    let rendered = render_section(&section, &bench.ctx());
    let hint = rendered
        .lines()
        .last()
        .expect("the section always draws a hint line");
    assert!(
        hint.contains("r cannot refresh"),
        "the idle hint says `r` cannot refresh quota: `{hint}`"
    );
}
