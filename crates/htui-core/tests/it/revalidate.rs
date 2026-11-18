//! MOD-166 M2 T1: the re-validation core (plan D6, D7). Pure: the evidence pack built from the
//! project's suspect entries, the fixed prompt it is given, and the parser for the light model's
//! answer.
#![cfg(feature = "test-support")]

use chrono::{DateTime, Utc};
use htui_core::model::memory::{
    MemoryCitation, MemoryEntry, MemoryEvidence, MemoryFreshness, MemoryKind, MemoryPin,
    MemorySource, MemoryState, MemorySuspicion, MemoryUsage, SuspectReason,
};
use htui_core::model::{
    MemoryBaseline, MemoryEntryId, ProjectId, RepoId, RequirementId, RequirementStamp, StepId,
    UserId,
};
use htui_core::prompt::digest::{canonical, sha256_hex};
use htui_core::prompt::{SectionName, TokenEstimator, fixtures};
use htui_core::revalidate::{
    Answer, DropReason, MEMORY_REVALIDATE_CAP, PinViewText, REVALIDATE_INPUT_TOKEN_CAP,
    REVALIDATE_OUTPUT_TOKEN_CAP, RevalidationCitation, RevalidationInput, RevalidationPack,
    RevalidationRefusal, StampedText, parse_revalidation, revalidation_prompt,
};
use htui_core::scrub::MinimalScrubber;
use serde_json::{Value, json};
use uuid::Uuid;

fn at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-13T10:00:00Z")
        .expect("a fixed instant")
        .with_timezone(&Utc)
}

fn since() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-16T08:30:00Z")
        .expect("a fixed instant")
        .with_timezone(&Utc)
}

fn plain() -> MinimalScrubber {
    MinimalScrubber::new(Vec::<String>::new())
}

/// A run's entry, suspect for `reason`, with fixed ids so a pack is reproducible.
fn entry(n: u128, subject: &str, reason: SuspectReason) -> MemoryEntry {
    MemoryEntry {
        id: MemoryEntryId::from_uuid(Uuid::from_u128(0x2000 + n)),
        project_id: ProjectId::from_uuid(Uuid::from_u128(0x77)),
        kind: MemoryKind::Gotcha,
        subject: subject.to_owned(),
        body: format!("The body of {subject}."),
        state: MemoryState::Suspect,
        version: 3,
        confirmed_at: at(),
        superseded_by: None,
        created_by: UserId::from_uuid(Uuid::from_u128(0x55)),
        created_at: at(),
        updated_at: at(),
        source: MemorySource::Run,
        provenance: None,
        evidence: Some(MemoryEvidence {
            citations: vec![MemoryCitation {
                step_id: StepId::from_uuid(Uuid::from_u128(0x1000 + n)),
                quote: format!("the original quote of {subject}"),
            }],
        }),
        usage: MemoryUsage::default(),
        freshness: MemoryFreshness {
            suspect: Some(MemorySuspicion {
                reason,
                since: since(),
            }),
            ..MemoryFreshness::default()
        },
    }
}

fn pinned(mut entry: MemoryEntry) -> MemoryEntry {
    entry.freshness.pin = Some(MemoryPin {
        repo_id: Some(RepoId::from_uuid(Uuid::from_u128(0x88))),
        commit: "aaaa111".to_owned(),
        paths: vec!["src/lib.rs".to_owned(), "src/model.rs".to_owned()],
        box_id: None,
    });
    entry
}

const DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n-pub fn old_name() {}\n+pub fn renamed_thing() {}\n";

fn pin_input(n: u128, subject: &str) -> RevalidationInput {
    RevalidationInput {
        entry: pinned(entry(n, subject, SuspectReason::Pin)),
        pin_view: Some(PinViewText {
            head: "bbbb222".to_owned(),
            diff: DIFF.to_owned(),
            truncated: false,
        }),
        requirement_texts: Vec::new(),
    }
}

fn requirement_input(n: u128, subject: &str) -> RevalidationInput {
    let mut entry = entry(n, subject, SuspectReason::Requirement);
    entry.freshness.stamps = vec![RequirementStamp {
        requirement_id: RequirementId::from_uuid(Uuid::from_u128(0x3000 + n)),
        key: "R-MEM-1".to_owned(),
        version: 2,
    }];
    RevalidationInput {
        entry,
        pin_view: None,
        requirement_texts: vec![StampedText {
            key: "R-MEM-1".to_owned(),
            stamped_version: 2,
            stamped_body: Some("A memory entry is shown to every step.".to_owned()),
            current_version: Some(4),
            current_body: Some("A memory entry is shown to a step that cites it.".to_owned()),
        }],
    }
}

fn usage_input(n: u128, subject: &str) -> RevalidationInput {
    let mut entry = entry(n, subject, SuspectReason::Usage);
    entry.usage = MemoryUsage {
        shown: 14,
        done: 5,
        failed: 7,
    };
    entry.freshness.baseline = MemoryBaseline {
        shown: 4,
        failed: 1,
    };
    RevalidationInput {
        entry,
        pin_view: None,
        requirement_texts: Vec::new(),
    }
}

/// E1 pin, E2 requirement, E3 usage.
fn sample_pack() -> RevalidationPack {
    RevalidationPack::build(&[
        pin_input(1, "Rename cache"),
        requirement_input(2, "Shown to all"),
        usage_input(3, "Flaky gate"),
    ])
}

// ---- Pack (D6) ---------------------------------------------------------------------------------

#[test]
fn blocks_are_labelled_e1_to_en_in_input_order() {
    let pack = sample_pack();
    let labels: Vec<&str> = pack
        .blocks()
        .iter()
        .map(|block| block.label.as_str())
        .collect();
    assert_eq!(labels, ["E1", "E2", "E3"]);
    assert_eq!(
        pack.entry_of("E2"),
        Some(MemoryEntryId::from_uuid(Uuid::from_u128(0x2002)))
    );
    assert_eq!(pack.block("E3").map(|block| block.version), Some(3));
    assert!(pack.block("e1").is_none(), "labels are exact");
    assert!(pack.block("E4").is_none());
    assert_eq!(pack.dropped_entries(), 0);
    assert!(!pack.is_empty());
    assert_eq!(pack.text().matches("<block label=").count(), 3);
    assert!(RevalidationPack::build(&[]).is_empty());
}

#[test]
fn every_block_shows_the_entry_its_reason_and_its_quotes() {
    let pack = sample_pack();
    let block = pack.block("E1").expect("E1");
    for needle in [
        "<block label=\"E1\">",
        "subject: Rename cache",
        "kind: gotcha",
        "source: run",
        "suspect: pin since 2026-11-16T08:30:00Z",
        "The body of Rename cache.",
        "- the original quote of Rename cache",
        "</block>",
    ] {
        assert!(
            block.text.contains(needle),
            "missing {needle:?} in {}",
            block.text
        );
    }
}

#[test]
fn a_pin_block_carries_the_diff_of_the_pinned_paths() {
    let pack = sample_pack();
    let block = pack.block("E1").expect("E1");
    for needle in [
        "pin: aaaa111 -> bbbb222 (src/lib.rs, src/model.rs)",
        "diff:",
        "+pub fn renamed_thing() {}",
    ] {
        assert!(
            block.text.contains(needle),
            "missing {needle:?} in {}",
            block.text
        );
    }
    assert!(
        !block.text.contains("R-MEM-1"),
        "only the reason's evidence"
    );
    assert!(!block.text.contains("since the baseline"));
}

#[test]
fn a_pin_block_without_a_view_says_it_could_not_be_read() {
    let mut input = pin_input(1, "Rename cache");
    input.pin_view = None;
    let pack = RevalidationPack::build(&[input]);
    let block = pack.block("E1").expect("E1");
    assert!(block.text.contains("diff: unavailable"), "{}", block.text);
    assert!(!block.text.contains("renamed_thing"));
}

#[test]
fn a_diff_cut_at_its_source_says_so() {
    let mut input = pin_input(1, "Rename cache");
    input.pin_view.as_mut().expect("a view").truncated = true;
    let pack = RevalidationPack::build(&[input]);
    assert!(
        pack.block("E1")
            .expect("E1")
            .text
            .contains("[diff cut at its source]"),
    );
}

#[test]
fn a_requirement_block_sets_the_stamped_body_beside_the_current_one() {
    let pack = sample_pack();
    let block = pack.block("E2").expect("E2");
    for needle in [
        "suspect: requirement since",
        "requirement R-MEM-1",
        "stamped at v2: A memory entry is shown to every step.",
        "now at v4: A memory entry is shown to a step that cites it.",
    ] {
        assert!(
            block.text.contains(needle),
            "missing {needle:?} in {}",
            block.text
        );
    }
    assert!(!block.text.contains("diff:"));
}

#[test]
fn a_deleted_or_unreadable_requirement_is_said_so() {
    let mut input = requirement_input(2, "Shown to all");
    input.requirement_texts = vec![
        StampedText {
            key: "R-MEM-1".to_owned(),
            stamped_version: 2,
            stamped_body: Some("The stamped body.".to_owned()),
            current_version: None,
            current_body: None,
        },
        StampedText {
            key: "R-MEM-2".to_owned(),
            stamped_version: 1,
            stamped_body: None,
            current_version: Some(3),
            current_body: Some("The current body.".to_owned()),
        },
    ];
    let pack = RevalidationPack::build(&[input]);
    let text = &pack.block("E1").expect("E1").text;
    assert!(text.contains("now: deleted"), "{text}");
    assert!(text.contains("stamped at v1: not recorded"), "{text}");
    assert!(text.contains("now at v3: The current body."), "{text}");
}

#[test]
fn a_usage_block_shows_the_counters_since_the_baseline() {
    let pack = sample_pack();
    let text = &pack.block("E3").expect("E3").text;
    assert!(text.contains("suspect: usage since"), "{text}");
    assert!(
        text.contains("since the baseline: shown in 10 steps, 6 of them failed"),
        "{text}"
    );
    assert!(!text.contains("diff:"));
}

#[test]
fn a_held_entry_says_only_a_person_may_change_it() {
    let mut person = pin_input(1, "By hand");
    person.entry.source = MemorySource::Person;
    person.entry.evidence = None;
    let mut touched = pin_input(2, "Touched");
    touched.entry.freshness.person_touched = true;
    let mut trusted = pin_input(3, "Trusted");
    trusted.entry.freshness.trusted = true;
    let free = pin_input(4, "Free");
    let pack = RevalidationPack::build(&[person, touched, trusted, free]);
    let held: Vec<bool> = pack.blocks().iter().map(|b| b.held).collect();
    assert_eq!(held, [true, true, true, false]);
    for label in ["E1", "E2", "E3"] {
        assert!(
            pack.block(label)
                .expect("a block")
                .text
                .contains("held: only a person may change this entry"),
            "{label}"
        );
    }
    assert!(!pack.block("E4").expect("E4").text.contains("held:"));
}

#[test]
fn at_most_the_cap_of_entries_are_offered() {
    let inputs: Vec<RevalidationInput> = (0..7)
        .map(|n| usage_input(n, &format!("Subject {n}")))
        .collect();
    let pack = RevalidationPack::build(&inputs);
    assert_eq!(MEMORY_REVALIDATE_CAP, 5);
    assert_eq!(pack.blocks().len(), 5);
    assert_eq!(pack.dropped_entries(), 2);
    assert_eq!(pack.blocks()[4].label, "E5");
}

#[test]
fn the_caps_are_the_plans() {
    assert_eq!(REVALIDATE_INPUT_TOKEN_CAP, 8_000);
    assert_eq!(REVALIDATE_OUTPUT_TOKEN_CAP, 2_000);
}

fn fits(pack: &RevalidationPack) {
    assert!(
        pack.tokens() <= REVALIDATE_INPUT_TOKEN_CAP,
        "{}",
        pack.tokens()
    );
    assert_eq!(
        pack.tokens(),
        TokenEstimator::DEFAULT.estimate(&pack.text())
    );
}

/// MOD-166 M2 R1b (E1): a block says whether the model saw its pin's whole diff, so a re-confirm
/// moves a pin only to a head whose diff was shown in full.
#[test]
fn a_block_says_whether_its_diff_was_shown_in_full() {
    let in_full = |pack: &RevalidationPack| -> Vec<bool> {
        pack.blocks()
            .iter()
            .map(|block| block.diff_in_full)
            .collect()
    };
    assert_eq!(
        in_full(&sample_pack()),
        [true, false, false],
        "a pin block's whole diff; a requirement or usage block shows none"
    );

    let mut empty = pin_input(1, "Rename cache");
    empty.pin_view.as_mut().expect("a view").diff = String::new();
    let mut unread = pin_input(2, "Unread");
    unread.pin_view = None;
    let mut source_cut = pin_input(3, "Source cut");
    source_cut.pin_view.as_mut().expect("a view").truncated = true;
    let mut usage_with_a_view = usage_input(4, "Usage");
    usage_with_a_view.entry = pinned(usage_with_a_view.entry);
    usage_with_a_view.pin_view = pin_input(4, "Usage").pin_view;
    assert_eq!(
        in_full(&RevalidationPack::build(&[
            empty,
            unread,
            source_cut,
            usage_with_a_view
        ])),
        [true, false, false, false],
        "an empty diff is whole; none read, one cut at its source, or one never shown is not"
    );

    let huge = format!("{DIFF}{}", "+let filler_line = 1;\n".repeat(4_000));
    let mut cut = pin_input(5, "Cut by the pack");
    cut.pin_view.as_mut().expect("a view").diff = huge;
    let pack = RevalidationPack::build(&[pin_input(6, "Short"), cut]);
    assert!(pack.diffs_cut());
    assert_eq!(
        in_full(&pack),
        [true, false],
        "the pack's cut takes the long diff's tail, never the short one's"
    );
}

#[test]
fn an_over_cap_pack_cuts_the_diffs_first() {
    let huge = format!("{DIFF}{}", "+let filler_line = 1;\n".repeat(4_000));
    let inputs: Vec<RevalidationInput> = (0..3)
        .map(|n| {
            let mut input = pin_input(n, &format!("Rename {n}"));
            input.pin_view.as_mut().expect("a view").diff = huge.clone();
            input
        })
        .collect();
    let pack = RevalidationPack::build(&inputs);
    fits(&pack);
    assert_eq!(pack.blocks().len(), 3, "every entry survives");
    assert_eq!(pack.dropped_entries(), 0);
    assert!(pack.diffs_cut());
    let first = &pack.block("E1").expect("E1").text;
    assert!(first.contains("characters of the diff cut"), "{first}");
    assert!(
        first.contains("diff --git a/src/lib.rs"),
        "the start of a diff is kept: {first}"
    );
    // The cut is the same for every diff, and as long as the cap allows.
    let lens: Vec<usize> = pack.blocks().iter().map(|b| b.text.len()).collect();
    assert!(
        lens.windows(2).all(|pair| pair[0].abs_diff(pair[1]) < 40),
        "{lens:?}"
    );
    assert!(lens[0] > 1_000, "{lens:?}");
}

#[test]
fn a_cut_diff_is_only_citable_as_shown() {
    let huge = format!("{DIFF}{}", "+let filler_line = 1;\n".repeat(4_000));
    let inputs: Vec<RevalidationInput> = (0..3)
        .map(|n| {
            let mut input = pin_input(n, &format!("Rename {n}"));
            input.pin_view.as_mut().expect("a view").diff =
                format!("{huge}+the_last_line_of_the_diff()\n");
            input
        })
        .collect();
    let pack = RevalidationPack::build(&inputs);
    let block = pack.block("E1").expect("E1");
    assert!(
        block
            .spans
            .iter()
            .any(|span| span.contains("pub fn renamed_thing()"))
    );
    assert!(
        !block
            .spans
            .iter()
            .any(|span| span.contains("the_last_line_of_the_diff")),
        "a quote can only come from what the model saw"
    );
}

#[test]
fn an_over_cap_pack_with_no_diff_left_to_cut_drops_entries_from_the_end() {
    let long = "x".repeat(1_900);
    let inputs: Vec<RevalidationInput> = (0..5)
        .map(|n| {
            let mut input = requirement_input(n, &format!("Subject {n}"));
            input.entry.body = format!("{long}{n}");
            input.requirement_texts[0].stamped_body = Some(format!("{long}s{n}"));
            input.requirement_texts[0].current_body = Some(format!("{long}c{n}"));
            input
        })
        .collect();
    let pack = RevalidationPack::build(&inputs);
    fits(&pack);
    assert!(pack.blocks().len() < 5, "{}", pack.blocks().len());
    assert!(!pack.is_empty());
    assert_eq!(pack.dropped_entries(), 5 - pack.blocks().len());
    let labels: Vec<String> = pack.blocks().iter().map(|b| b.label.clone()).collect();
    let expected: Vec<String> = (1..=labels.len()).map(|n| format!("E{n}")).collect();
    assert_eq!(
        labels, expected,
        "the labels stay E1.. and the last entries go"
    );
    assert!(pack.block("E1").expect("E1").text.contains("Subject 0"));
    assert!(!pack.text().contains("Subject 4"));
}

#[test]
fn the_pack_text_is_the_blocks_in_order() {
    let pack = sample_pack();
    let joined: String = pack.blocks().iter().map(|b| b.text.as_str()).collect();
    assert_eq!(pack.text(), joined);
}

// ---- Prompt (D6, D10) --------------------------------------------------------------------------

#[test]
fn the_prompt_digest_is_stable() {
    let one = revalidation_prompt(&sample_pack());
    let two = revalidation_prompt(&sample_pack());
    assert_eq!(one, two);
    assert_eq!(one.text, canonical(&one.text), "the text is canonical");
    assert_eq!(one.digest_text, one.text, "nothing is undigested");
    assert_eq!(one.digest, sha256_hex(&one.digest_text));
    assert_eq!(one.digest.len(), 64);
    let other = RevalidationPack::build(&[usage_input(9, "Another")]);
    assert_ne!(revalidation_prompt(&other).digest, one.digest);
    assert_eq!(
        one.digest, DIGEST,
        "a change to the fixed text changes every digest"
    );
}

/// Pinned: a change to the fixed text is a change to every re-validation step's digest.
const DIGEST: &str = "41ecd4273cdc7662ff45513f9ff0dfc6c78a1c35ab5efc7a7638b1bc7fe1fa98";

#[test]
fn the_prompt_has_assembles_record_shape() {
    let prompt = revalidation_prompt(&sample_pack());
    assert_eq!(prompt.sections.len(), 1);
    assert_eq!(prompt.sections[0].name, SectionName::Template);
    assert_eq!(prompt.sections, prompt.trim.sections);
    assert_eq!(
        prompt.trim.sections[0].tokens_after,
        TokenEstimator::DEFAULT.estimate(&prompt.text)
    );
    assert_eq!(
        prompt.trim.estimated_after,
        prompt.trim.sections[0].tokens_after
    );
    assert_eq!(prompt.trim.template.name, "revalidate");
    assert_eq!(prompt.trim.template.version, 1);
    assert_eq!(prompt.trim.estimator, "chars-v2");
    assert_eq!(
        prompt.trim.budget,
        REVALIDATE_INPUT_TOKEN_CAP + REVALIDATE_OUTPUT_TOKEN_CAP
    );
    assert!(prompt.trim.target >= prompt.trim.estimated_after);
    assert_eq!(prompt.trim.v, fixtures::demo_trim_record().v);
    let sections = prompt.payload_sections_value();
    assert_eq!(sections[0]["name"], json!("template"));
    let record = prompt.trim.to_value(&plain()).expect("a clean record");
    assert_eq!(record["template"]["name"], json!("revalidate"));
}

#[test]
fn the_prompt_carries_the_pack_and_the_rules() {
    let pack = sample_pack();
    let text = revalidation_prompt(&pack).text;
    assert!(text.contains(pack.text().trim_end()), "{text}");
    for needle in [
        "labelled E1 to E3",
        "reconfirm",
        "amend",
        "retire",
        "at least 12 characters",
        "2000 characters",
        "only a person may change",
        "document_write",
        r#"{"answers":[{"entry":"E1","action":"#,
    ] {
        assert!(text.contains(needle), "missing {needle:?} in {text}");
    }
}

#[test]
fn the_prompt_notes_the_entries_the_cap_dropped() {
    let inputs: Vec<RevalidationInput> = (0..7)
        .map(|n| usage_input(n, &format!("Subject {n}")))
        .collect();
    let prompt = revalidation_prompt(&RevalidationPack::build(&inputs));
    assert_eq!(prompt.trim.notes.len(), 1, "{:?}", prompt.trim.notes);
    assert!(
        prompt.trim.notes[0].contains("revalidate:"),
        "{:?}",
        prompt.trim.notes
    );
    assert!(
        prompt.trim.notes[0].contains('2'),
        "{:?}",
        prompt.trim.notes
    );
    assert!(revalidation_prompt(&sample_pack()).trim.notes.is_empty());
}

// ---- Parse (D7) --------------------------------------------------------------------------------

fn answer_of(answers: Value) -> String {
    json!({ "answers": answers }).to_string()
}

fn parse(body: &str) -> Result<htui_core::revalidate::RevalidationOutput, RevalidationRefusal> {
    parse_revalidation(body, &sample_pack(), &plain())
}

#[test]
fn it_accepts_the_three_actions() {
    let body = answer_of(json!([
        {"entry": "E1", "action": "reconfirm", "reason": "The path still holds the function."},
        {"entry": "E2", "action": "amend", "reason": "The requirement narrowed.",
         "body": "A memory entry is shown to a step that cites it.",
         "evidence": [{"block": "E2", "quote": "A memory entry is shown to a step that cites it."}]},
        {"entry": "E3", "action": "retire", "reason": "The gate was rewritten."},
    ]));
    let output = parse(&body).expect("accepted");
    assert!(output.dropped.is_empty(), "{:?}", output.dropped);
    assert_eq!(output.answers.len(), 3);
    let ids = [0x2001u128, 0x2002, 0x2003].map(|n| MemoryEntryId::from_uuid(Uuid::from_u128(n)));
    for (answer, id) in output.answers.iter().zip(ids) {
        assert_eq!(answer.entry(), id);
        assert_eq!(answer.version(), 3);
    }
    assert!(matches!(output.answers[0], Answer::Reconfirm { .. }));
    assert!(matches!(output.answers[2], Answer::Retire { .. }));
    assert_eq!(
        output.answers[0].reason().as_str(),
        "The path still holds the function."
    );
    let Answer::Amend {
        body,
        evidence,
        reason,
        ..
    } = &output.answers[1]
    else {
        panic!("expected an amend: {:?}", output.answers[1]);
    };
    assert_eq!(
        body.as_str(),
        "A memory entry is shown to a step that cites it."
    );
    assert_eq!(reason.as_str(), "The requirement narrowed.");
    assert_eq!(
        evidence,
        &[RevalidationCitation {
            block: "E2".to_owned(),
            quote: "A memory entry is shown to a step that cites it.".to_owned(),
        }]
    );
}

#[test]
fn no_answers_is_a_valid_answer() {
    let output = parse(r#"{"answers":[]}"#).expect("accepted");
    assert!(output.answers.is_empty());
    assert!(output.dropped.is_empty());
}

#[test]
fn an_oversize_answer_is_refused_whole() {
    let reason = "word ".repeat(2_500);
    let body = answer_of(json!([{"entry": "E1", "action": "reconfirm", "reason": reason}]));
    let tokens = TokenEstimator::DEFAULT.estimate(&body);
    assert!(tokens > REVALIDATE_OUTPUT_TOKEN_CAP);
    assert_eq!(
        parse(&body),
        Err(RevalidationRefusal::TooLarge {
            tokens,
            cap: REVALIDATE_OUTPUT_TOKEN_CAP
        })
    );
}

#[test]
fn a_malformed_answer_is_refused_whole() {
    for body in [
        "",
        "not json",
        "[]",
        r#"{"entries":[]}"#,
        r#"{"answers":[],"extra":1}"#,
        r#"{"answers":[{"entry":"E1","action":"reconfirm","reason":"ok","extra":1}]}"#,
        r#"{"answers":[{"action":"reconfirm","reason":"ok"}]}"#,
        r#"{"answers":[{"entry":"E1","reason":"ok"}]}"#,
        r#"{"answers":[{"entry":"E1","action":"reconfirm","reason":"ok","evidence":[{"block":"E1"}]}]}"#,
    ] {
        assert!(
            matches!(parse(body), Err(RevalidationRefusal::Malformed { .. })),
            "{body:?}: {:?}",
            parse(body)
        );
    }
    let Err(RevalidationRefusal::Malformed { line, column }) = parse("{\n  nope") else {
        panic!("expected malformed");
    };
    assert_eq!((line, column), (2, 3));
    let shown = parse("not json").expect_err("refused").to_string();
    assert!(!shown.contains("not json"), "{shown}");
}

fn dropped_by(answer: Value) -> DropReason {
    let output = parse(&answer_of(json!([answer]))).expect("accepted");
    assert!(output.answers.is_empty(), "{:?}", output.answers);
    assert_eq!(output.dropped.len(), 1);
    assert_eq!(output.dropped[0].0, 0);
    output.dropped[0].1.clone()
}

#[test]
fn an_unknown_label_drops_that_answer() {
    for label in ["E4", "e1", "S1", ""] {
        assert_eq!(
            dropped_by(json!({"entry": label, "action": "reconfirm", "reason": "ok"})),
            DropReason::UnknownEntry,
            "{label:?}"
        );
    }
}

#[test]
fn an_unknown_action_drops_that_answer() {
    assert_eq!(
        dropped_by(json!({"entry": "E1", "action": "delete", "reason": "ok"})),
        DropReason::BadAction
    );
}

#[test]
fn a_second_answer_for_an_entry_is_dropped() {
    let body = answer_of(json!([
        {"entry": "E1", "action": "reconfirm", "reason": "first"},
        {"entry": "E2", "action": "retire", "reason": "other"},
        {"entry": "E1", "action": "retire", "reason": "second"},
    ]));
    let output = parse(&body).expect("accepted");
    assert_eq!(output.answers.len(), 2);
    assert!(matches!(output.answers[0], Answer::Reconfirm { .. }));
    assert_eq!(output.dropped, [(2, DropReason::DuplicateEntry)]);
}

#[test]
fn a_dropped_answer_takes_no_slot_so_a_later_one_for_the_entry_stands() {
    let body = answer_of(json!([
        {"entry": "E1", "action": "delete", "reason": "bad action"},
        {"entry": "E1", "action": "reconfirm", "reason": "fine"},
    ]));
    let output = parse(&body).expect("accepted");
    assert_eq!(output.dropped, [(0, DropReason::BadAction)]);
    assert_eq!(output.answers.len(), 1);
}

#[test]
fn an_amend_needs_a_body() {
    for body in [json!(null), json!("   ")] {
        let reason = dropped_by(json!({
            "entry": "E1", "action": "amend", "reason": "ok", "body": body,
            "evidence": [{"block": "E1", "quote": "+pub fn renamed_thing() {}"}],
        }));
        assert!(
            matches!(reason, DropReason::NoBody | DropReason::Body(_)),
            "{reason:?}"
        );
    }
    assert_eq!(
        dropped_by(json!({
            "entry": "E1", "action": "amend", "reason": "ok",
            "evidence": [{"block": "E1", "quote": "+pub fn renamed_thing() {}"}],
        })),
        DropReason::NoBody
    );
}

#[test]
fn an_amend_body_over_the_cap_is_dropped() {
    let reason = dropped_by(json!({
        "entry": "E1", "action": "amend", "reason": "ok", "body": "b".repeat(2_001),
        "evidence": [{"block": "E1", "quote": "+pub fn renamed_thing() {}"}],
    }));
    assert!(matches!(reason, DropReason::Body(_)), "{reason:?}");
}

#[test]
fn an_amend_needs_a_citation_that_holds() {
    let amend = |evidence: Value| {
        json!({
            "entry": "E1", "action": "amend", "reason": "ok", "body": "A new body.",
            "evidence": evidence,
        })
    };
    assert_eq!(dropped_by(amend(json!([]))), DropReason::NoEvidence);
    assert_eq!(
        dropped_by(amend(
            json!([{"block": "E9", "quote": "+pub fn renamed_thing() {}"}])
        )),
        DropReason::UnknownBlock
    );
    assert_eq!(
        dropped_by(amend(json!([{"block": "E1", "quote": "+pub fn x"}]))),
        DropReason::ShortQuote
    );
    assert_eq!(
        dropped_by(amend(
            json!([{"block": "E1", "quote": "+pub fn something_else() {}"}])
        )),
        DropReason::QuoteNotFound
    );
    // One bad citation drops the answer, as in capture.
    assert_eq!(
        dropped_by(amend(json!([
            {"block": "E1", "quote": "+pub fn renamed_thing() {}"},
            {"block": "E1", "quote": "this was never in the block"},
        ]))),
        DropReason::QuoteNotFound
    );
}

#[test]
fn a_quote_is_found_in_the_evidence_never_in_the_label_lines() {
    let amend = |quote: &str| {
        json!({
            "entry": "E1", "action": "amend", "reason": "ok", "body": "A new body.",
            "evidence": [{"block": "E1", "quote": quote}],
        })
    };
    for label_line in [
        "suspect: pin since 2026-11-16T08:30:00Z",
        "subject: Rename cache",
        "pin: aaaa111 -> bbbb222",
    ] {
        assert_eq!(
            dropped_by(amend(label_line)),
            DropReason::QuoteNotFound,
            "{label_line}"
        );
    }
}

#[test]
fn a_quote_may_come_from_the_diff_the_old_quotes_and_the_requirement_texts() {
    let amend = |block: &str, quote: &str| {
        answer_of(json!([{
            "entry": "E1", "action": "amend", "reason": "ok", "body": "A new body.",
            "evidence": [{"block": block, "quote": quote}],
        }]))
    };
    for (block, quote) in [
        ("E1", "-pub fn old_name() {}\n+pub fn renamed_thing() {}"),
        ("E1", "the original quote of Rename cache"),
        ("E2", "A memory entry is shown to every step."),
        ("E2", "A memory entry is shown to a step that cites it."),
    ] {
        let output = parse(&amend(block, quote)).expect("accepted");
        assert_eq!(
            output.answers.len(),
            1,
            "{block}: {quote}: {:?}",
            output.dropped
        );
    }
}

#[test]
fn a_quote_is_trimmed_before_it_is_checked_and_scrubbed_after() {
    let body = answer_of(json!([{
        "entry": "E1", "action": "amend", "reason": "ok", "body": "A new body.",
        "evidence": [{"block": "E1", "quote": "  +pub fn renamed_thing() {}\n"}],
    }]));
    let output = parse(&body).expect("accepted");
    let Answer::Amend { evidence, .. } = &output.answers[0] else {
        panic!("expected an amend");
    };
    assert_eq!(evidence[0].quote, "+pub fn renamed_thing() {}");

    let mut input = pin_input(1, "Rename cache");
    input.pin_view.as_mut().expect("a view").diff =
        "+let key = sk-ant-api03-not-for-the-store;\n".to_owned();
    let pack = RevalidationPack::build(&[input]);
    let body = answer_of(json!([{
        "entry": "E1", "action": "amend", "reason": "ok", "body": "A new body.",
        "evidence": [{"block": "E1", "quote": "+let key = sk-ant-api03-not-for-the-store;"}],
    }]));
    let output = parse_revalidation(&body, &pack, &plain()).expect("accepted");
    assert_eq!(
        output.dropped,
        [(
            0,
            DropReason::UnscrubbableQuote {
                rule: "anthropic_api_key"
            }
        )]
    );
}

#[test]
fn an_unscrubbable_or_empty_reason_drops_that_answer() {
    let reason = dropped_by(json!({
        "entry": "E1", "action": "reconfirm", "reason": "key sk-ant-api03-do-not-print-me",
    }));
    assert!(matches!(reason, DropReason::Reason(_)), "{reason:?}");
    for reason in ["", "   "] {
        let dropped = dropped_by(json!({"entry": "E1", "action": "retire", "reason": reason}));
        assert!(matches!(dropped, DropReason::Reason(_)), "{dropped:?}");
    }
    let dropped = dropped_by(json!({
        "entry": "E1", "action": "reconfirm", "reason": "r".repeat(301),
    }));
    assert!(matches!(dropped, DropReason::Reason(_)), "{dropped:?}");
}

#[test]
fn an_unscrubbable_body_drops_that_answer() {
    let reason = dropped_by(json!({
        "entry": "E1", "action": "amend", "reason": "ok",
        "body": "key sk-ant-api03-do-not-print-me",
        "evidence": [{"block": "E1", "quote": "+pub fn renamed_thing() {}"}],
    }));
    assert!(matches!(reason, DropReason::Body(_)), "{reason:?}");
}

#[test]
fn a_reconfirm_or_retire_ignores_a_body_and_evidence() {
    let body = answer_of(json!([
        {"entry": "E1", "action": "reconfirm", "reason": "ok", "body": "ignored",
         "evidence": [{"block": "E9", "quote": "ignored"}]},
        {"entry": "E2", "action": "retire", "reason": "ok", "body": "ignored"},
    ]));
    let output = parse(&body).expect("accepted");
    assert_eq!(output.answers.len(), 2, "{:?}", output.dropped);
}

#[test]
fn the_text_of_a_drop_is_never_in_its_debug_or_name() {
    let reason = dropped_by(json!({
        "entry": "E1", "action": "reconfirm", "reason": "key sk-ant-api03-do-not-print-me",
    }));
    let shown = format!("{reason:?} {}", reason.as_str());
    assert!(!shown.contains("do-not-print-me"), "{shown}");
    let names: Vec<&str> = [
        DropReason::UnknownEntry,
        DropReason::DuplicateEntry,
        DropReason::BadAction,
        DropReason::NoBody,
        DropReason::NoEvidence,
        DropReason::UnknownBlock,
        DropReason::ShortQuote,
        DropReason::QuoteNotFound,
        DropReason::UnscrubbableQuote { rule: "x" },
    ]
    .iter()
    .map(DropReason::as_str)
    .collect();
    assert_eq!(
        names,
        [
            "unknown_entry",
            "duplicate_entry",
            "bad_action",
            "no_body",
            "no_evidence",
            "unknown_block",
            "short_quote",
            "quote_not_found",
            "unscrubbable_quote"
        ]
    );
}
