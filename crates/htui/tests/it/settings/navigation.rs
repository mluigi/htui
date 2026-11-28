//! The `navigation` topic of `settings`.

use super::*;

impl SettingsSection for ProbeSection {
    fn id(&self) -> SectionId {
        SectionId("probe")
    }

    fn title(&self) -> &str {
        "Probe"
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }

    fn on_scope_change(&mut self, _scope: &Scope) {}

    fn on_key(&mut self, _key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        Handled::Pass
    }

    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        frame.render_widget(
            notice("box profile arrives with MOD-7", Tone::Info, ctx.theme),
            area,
        );
    }
}

#[tokio::test]
async fn h_and_l_move_between_sections() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(ProbeSection),
    ])));
    harness.settle().await;

    assert!(
        harness.render().contains("claude"),
        "Agents is active first"
    );

    harness.key("l");
    harness.settle().await;
    let probe = harness.render();
    assert!(probe.contains("box profile arrives with MOD-7"), "{probe}");

    harness.key("h");
    harness.settle().await;
    assert!(
        harness.render().contains("claude"),
        "`h` comes back to Agents"
    );
}

/// A section that is taking typed text: every key is its own, `l` included (D2).
///
/// The counter is what makes the difference visible in a frame — a section that merely swallowed
/// `l` would render the same thing whether the tab cycled to it or not.
#[derive(Debug, Default)]
struct CapturingProbe {
    seen: Vec<KeyCode>,
    /// Every bracketed paste it was handed, whole (MOD-22 review M-1).
    pasted: Vec<String>,
}

impl SettingsSection for CapturingProbe {
    fn id(&self) -> SectionId {
        SectionId("capturing")
    }

    fn title(&self) -> &str {
        "Capturing"
    }

    fn captures_input(&self) -> bool {
        true
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        Vec::new()
    }

    fn on_scope_change(&mut self, _scope: &Scope) {}

    fn on_key(&mut self, key: KeyEvent, _ctx: &mut Ctx<'_>) -> Handled {
        self.seen.push(key.code);
        Handled::Consumed
    }

    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        self.pasted.push(text.to_owned());
        Handled::Consumed
    }

    fn on_reply(&mut self, _reply: &StoreReply, _ctx: &mut Ctx<'_>) {}

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let pasted = self.pasted.join("|").replace('\n', "\\n");
        frame.render_widget(
            notice(
                &format!("seen {} pasted [{pasted}]", self.seen.len()),
                Tone::Info,
                ctx.theme,
            ),
            area,
        );
    }
}

#[tokio::test]
async fn a_capturing_section_receives_l_and_a_plain_one_cycles() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(CapturingProbe::default()),
    ])));
    harness.settle().await;

    // Agents keeps the default `captures_input() == false`, so the tab still takes `l`.
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("seen 0"),
        "`l` cycled into Capturing: {frame}"
    );

    // From here `l` is a letter, not a cycle: the strip must not move.
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("seen 1"),
        "the capturing section received `l`: {frame}"
    );
    assert!(
        !frame.contains("claude"),
        "and the strip did not cycle back to Agents: {frame}"
    );

    // `h`, `[`, `]` and the arrows are the tab's the same way `l` is.
    harness.key("h");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("seen 2"), "`h` reached it too: {frame}");

    // A `Consumed` from a capturing section swallows the globals, which is the point of the gate
    // while a slug is half typed.
    harness.key("q");
    harness.settle().await;
    assert!(
        !harness.app().should_quit,
        "`q` is a letter while a section is taking text"
    );
}

/// MOD-22 review M-1: a bracketed paste while nothing captures input is dropped whole. Before the
/// terminal's paste mode it was replayed as keys, so the `2` of a pasted redirect switched tabs, a
/// `/` opened an unmasked filter and the code after it was echoed there in clear; as one
/// `Event::Paste` it reaches no keymap at all.
#[tokio::test]
async fn a_bracketed_paste_with_nothing_capturing_input_does_nothing() {
    let mut harness = Harness::demo()
        .with_tab(Box::new(SettingsTab::with_sections(vec![
            Box::new(AgentsSection::new()),
            Box::new(CapturingProbe::default()),
        ])))
        // MOD-118 M1 T5: the Backlog in the Requirements tab's place, a second tab for the
        // pasted `2` and a `/` filter of its own.
        .with_tab(Box::new(htui::ui::tabs::BacklogTab::new()));
    harness.settle().await;
    let before = harness.render();

    harness.paste(&format!("2/?code={CODE}&state={STATE}\nq"));
    harness.settle().await;
    let after = harness.render();
    assert_eq!(after, before, "no tab, section or state moved");
    assert!(!after.contains(CODE), "and nothing drew the pasted text");
    assert!(!harness.app().should_quit, "its `q` quit nothing");
}

/// MOD-22 review M-1: a section that is taking text gets the paste whole, as one event — the
/// tab's `l` and the shell's `q` inside it are characters, not a cycle and a quit.
#[tokio::test]
async fn a_bracketed_paste_reaches_a_capturing_section_whole() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(CapturingProbe::default()),
    ])));
    harness.settle().await;
    harness.key("l");
    harness.settle().await;

    harness.paste("l2q\n");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("seen 0 pasted [l2q\\n]"),
        "one paste, whole, and no key: {frame}"
    );
    assert!(!harness.app().should_quit);
}

/// MOD-22 review M-1: a paste into an open unmasked field lands there as typed text would, and
/// its trailing newline does not submit the form.
#[tokio::test]
async fn a_bracketed_paste_fills_an_unmasked_form_field() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(ProbeSection),
    ])));
    harness.settle().await;
    harness.key("n");
    harness.paste("pasted-agent\n");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("pasted-agent"), "the paste landed: {frame}");

    // Still open: `l` is a letter, not a cycle to the next section.
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("pasted-agentl"),
        "the form is still open: {frame}"
    );
}

/// Review round 2, test gap: a modal overlay over an open field takes a paste the way it takes a
/// key it has no use for — it swallows it. The paste is dropped, never reaches the field under
/// the overlay, and nothing renders it, before or after the overlay closes.
#[tokio::test]
async fn a_bracketed_paste_under_a_modal_overlay_reaches_no_field() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(ProbeSection),
    ])));
    harness.settle().await;
    harness.key("n");
    harness.settle().await;
    let form = harness.render();
    harness
        .app()
        .push_overlay(Box::new(htui::ui::overlay::WaitingList::new()));
    harness.settle().await;
    assert_ne!(harness.render(), form, "the overlay is up");

    harness.paste("pasted-under-overlay");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("pasted-under-overlay"),
        "the overlay swallowed it: {frame}"
    );

    harness.key("esc");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !frame.contains("pasted-under-overlay"),
        "and the field under it never got it: {frame}"
    );
    for key in ["z", "q", "x"] {
        harness.key(key);
    }
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("zqx"),
        "the form is still open under where the overlay was, and empty before: {frame}"
    );
}

/// The Settings pane's bottom border in `frame`: the last row that opens with its rounded
/// corner.
fn settings_bottom_border(frame: &str) -> &str {
    frame
        .lines()
        .rfind(|line| line.starts_with('\u{2570}'))
        .expect("the Settings pane has a bottom border")
}

/// MOD-115 M3 T3 (repair 1): an overlay holds the keys, so the Settings pane under it draws
/// unfocused and its bottom border carries no section hint, as the M2 shell blanked the hint row
/// under an overlay (MOD-67 M6 T2). Closing it brings the hints back.
#[tokio::test]
async fn under_an_overlay_the_settings_pane_carries_no_section_hint() {
    let mut harness = Harness::demo().with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(ProbeSection),
    ])));
    harness.settle().await;
    let frame = harness.render();
    let hinted = settings_bottom_border(&frame).to_owned();
    assert!(hinted.contains("j/k"), "the section's hints: {frame}");

    harness
        .app()
        .push_overlay(Box::new(htui::ui::overlay::WaitingList::new()));
    harness.settle().await;
    let frame = harness.render();
    let bottom = settings_bottom_border(&frame);
    assert!(
        bottom
            .trim_start_matches('\u{2570}')
            .trim_end_matches('\u{256f}')
            .chars()
            .all(|c| c == '\u{2500}'),
        "a bare rule under the overlay: {frame}"
    );

    harness.key("esc");
    harness.settle().await;
    let frame = harness.render();
    assert_eq!(settings_bottom_border(&frame), hinted, "{frame}");
}

/// The strip has to show every section, whole, in the frame it is drawn in (D4; PRD risk "strip
/// overflow at 100 columns").
///
/// The Settings pane draws one top-border chip (`Pane::sub_tabs`) per registered section, each chip
/// ` {title} `, so the joined width is `Σ (title chars + 2)`. The pin is over the sections the
/// product registers, not over a test fixture.
///
/// The eleven, each appended last as `register_all` appends it (`Agents`, `Hierarchy`, `Kinds`,
/// `Prompt`, `Connection`, `Qdrant`, MOD-7 M2's `Boxes`, MOD-26 M2's `Personas`, MOD-10 M4's
/// `Secrets`, MOD-12 M2's `Queue` and MOD-146 D8's `Project types`), make the strip 102 columns
/// wide, wider than the 98 inside the Settings border at 100. The kit's `chip_strip` windows a
/// strip wider than its area around the active chip and marks the cut ones with `‹`/`›`, so the
/// law is the window, not the sum: at 98 columns, with each section active in turn, the active
/// section's whole ` title ` chip is shown.
#[test]
fn the_section_strip_width_is_pinned() {
    let sections: Vec<Box<dyn SettingsSection>> = vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
        Box::new(PromptSection::new()),
        Box::new(ConnectionSection::new()),
        Box::new(QdrantSection::new()),
        Box::new(BoxesSection::new()),
        Box::new(PersonasSection::new()),
        Box::new(SecretsSection::new()),
        Box::new(QueueSection::new()),
        Box::new(ProjectTypesSection::new()),
    ];
    assert_eq!(sections.len(), 11);
    let titles: Vec<&str> = sections.iter().map(|section| section.title()).collect();
    let width: usize = titles.iter().map(|title| title.chars().count() + 2).sum();
    assert_eq!(width, 102, "the strip's full width, for the doc above");
    let area = Rect::new(0, 0, SECTION_BORDERED, 1);
    for (active, title) in titles.iter().enumerate() {
        let strip = chip_strip(area, &titles, active);
        let chip = strip.chips[active];
        assert_eq!(
            usize::from(chip.width),
            title.chars().count() + 2,
            "with {title} active its whole chip is shown in {SECTION_BORDERED} columns"
        );
    }
}
