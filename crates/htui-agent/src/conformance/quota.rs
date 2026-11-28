//! The `quota` topic of `conformance`.

use super::*;

// ---------------------------------------------------------------------------------------------
// Usage, `other`, edit proposals and the flush bound
// ---------------------------------------------------------------------------------------------

/// `usage` rows are deltas and `run_step.usage` is their sum; the prompt digest reaches the same
/// write exactly once (`docs/ANA-4.md` §11 criteria 3 and 7, §4.1).
///
/// **This case reads a column its twelve siblings cannot.** `run_step.usage` and
/// `run_step.prompt_digest` are returned by no [`ReadStore`] method, and D15(a) defers adding one
/// to milestone 9, so the assertion is made on the `set_step_usage` calls a [`UsageSpy`] wrapping
/// the case's store recorded - the device T4's `tests/recorder.rs` already uses. Every other case
/// asserts on `step_events` rows; this exception is deliberate, and weakening it to something
/// `step_events` happens to expose would assert nothing about `run_step`.
///
/// **Two arms, one case** (plan D91, blueprint E-4), gated on `caps.usage_mid_turn`, and the
/// **script is the same**: what changes is how many rows the transport needs to report the same
/// spend. A dialect whose cost exists only on the message that ends the turn (`docs/ANA-4.md` §7)
/// reports it once, so the arm asserts **one** `usage` row instead of three — and then asserts the
/// criterion in its strongest form, because with one row the sum has nowhere to hide: the row's
/// own `cost_micros` *is* the total, and `cost_micros_total` must agree with it. Everything about
/// `run_step.usage` and the digest is shared, which is the point: criterion 7 is one statement.
pub(super) async fn usage_deltas_sum_to_step_usage<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    // **The script reports no token counts, on purpose** (amended in milestone 3). ANA-4 §7 is
    // explicit that ACP carries no per-turn token fields — `usage_update` has `used`, `size` and
    // `cost`, and nothing else — so a script asking for `input_tokens` would be asking one
    // transport to invent a number the protocol does not have, and criterion 1 ("adding a
    // transport adds no case") would be bought by making the case untrue. The recorder's token
    // summing is still covered, by `tests/recorder.rs`, where the events are authored directly.
    let usage = |used: i64, cost: i64| {
        ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
            cost_micros: Some(cost),
            context_used: Some(used),
            context_size: Some(200_000),
            ..UsageEvent::default()
        }))
    };
    let script = Script::one_turn(vec![
        usage(1_000, 100),
        usage(2_000, 250),
        usage(2_100, 1),
        done(StopReason::EndTurn),
    ]);
    let scrubber = scrubber();
    let (chat, mut session, caps) = open_case(harness, store, script, false).await;
    let spy = UsageSpy::new(store);
    let mut recorder = Recorder::new(&spy, &scrubber, chat.step_id, false, None);
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("usage_deltas_sum_to_step_usage: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("usage_deltas_sum_to_step_usage: the turn must reach done");
    let summary = recorder
        .finish()
        .await
        .expect("usage_deltas_sum_to_step_usage: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let reports: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Usage)
        .collect();
    if caps.usage_mid_turn {
        assert_eq!(
            reports.len(),
            3,
            "usage_deltas_sum_to_step_usage: each usage report is its own row"
        );
    } else {
        assert_eq!(
            reports.len(),
            1,
            "usage_deltas_sum_to_step_usage: a transport that reports cost once, on the message \
             that ends the turn, writes one row for the turn (plan D91): {:?}",
            kinds(&log)
        );
        assert_eq!(
            reports[0].payload.get("cost_micros"),
            Some(&json!(351)),
            "usage_deltas_sum_to_step_usage: and that row's delta is the whole turn's spend"
        );
        assert_eq!(
            reports[0].payload.get("cost_micros_total"),
            Some(&json!(351)),
            "usage_deltas_sum_to_step_usage: on a first turn the delta and the running total are \
             the same number, and a transport that reported the vendor's cumulative figure as the \
             delta would fail here rather than in a second turn nobody scripted"
        );
    }

    let expected = json!({
        "input_tokens": Value::Null,
        "output_tokens": Value::Null,
        "cache_read_tokens": Value::Null,
        "cache_write_tokens": Value::Null,
        "cost_micros": 351,
    });
    assert_eq!(
        summary.usage, expected,
        "usage_deltas_sum_to_step_usage: the summary carries the sum"
    );
    let calls = spy.calls();
    assert_eq!(
        calls.last().map(|call| call.usage.clone()),
        Some(expected),
        "usage_deltas_sum_to_step_usage: run_step.usage is the sum of the step's usage rows"
    );

    let digest = htui_core::prompt::digest::sha256_hex(PROMPT);
    let carried: Vec<String> = calls
        .into_iter()
        .filter_map(|call| call.prompt_digest)
        .collect();
    assert_eq!(
        carried,
        vec![digest.clone()],
        "usage_deltas_sum_to_step_usage: the digest is written once and later writes pass None \
         (plan D15(b), X8)"
    );
    assert_eq!(
        str_at(&log[0], "digest"),
        Some(digest.as_str()),
        "usage_deltas_sum_to_step_usage: the prompt payload digest equals run_step.prompt_digest \
         (criterion 3)"
    );
}

/// The vendor rate-limit value of `crates/htui-agent/tests/fixtures/claude_acp_turn.jsonl` line 5,
/// verbatim: the one real blob milestone 7 was designed against.
///
/// A **payload** value and not a wire shape. `UsageEvent.quota` carries whatever a transport's own
/// vendor-extension slot held, and where that slot is belongs to the binding — over ACP it is
/// `_meta` of the `usage_update`, which `crate::acp::map` names once. This suite therefore names
/// no key, which is what keeps the case transport-neutral (criterion 1).
pub(super) fn rate_limit_blob() -> Value {
    json!({
        "status": "allowed",
        "resetsAt": 1_788_801_600_i64,
        "rateLimitType": "five_hour",
        "overageStatus": "rejected",
        "overageDisabledReason": "org_level_disabled",
        "isUsingOverage": false,
        "unifiedWindows": {
            "five_hour": { "utilization": 0.11, "resetsAt": 1_788_801_600_i64 },
            "seven_day": { "utilization": 0.62, "resetsAt": 1_788_854_400_i64 },
        },
    })
}

/// A `usage` row's vendor rate-limit blob becomes `agent_box.quota`: the passive latch of
/// `docs/ANA-4.md` §7 (`:1110-1135`, plan D66-D68), one write per row that has something to say.
///
/// **This case reads a column its siblings cannot**, like `usage_deltas_sum_to_step_usage` above:
/// the store suite is generic over [`WriteStore`] and has no `agent_box` read, so the latch is
/// observed as the [`UsageSpy`] saw it made. `crates/htui/tests/chat_usage_pg.rs` is where it is
/// read back out of a real `agent_box` row.
///
/// Two scripts, because §7 has two shapes and the *row* decides which:
///
/// - a source that reports an allowance publishes status, windows and spend — and says nothing at
///   all until its first blob arrives, since a turn's first report carries none and an empty
///   window list would erase the standing document (blueprint H-3);
/// - a source that reports none publishes spend alone, on every costed row, which is the seeded
///   live-ACP row's shape (plan D65).
///
/// Both are selected by `agent.settings.quota.source`, which the latch carries. Nothing here
/// reads an agent's name (`R-AGT-5`), and the blob is a payload value both transports move
/// unchanged.
///
/// **Two arms, one case** (plan D91, blueprint E-4), gated on `caps.usage_mid_turn`, with both
/// scripts unchanged. A transport that reports cost once, at the end of the turn, has one row to
/// carry the blob and one latch to make — so H-3's "says nothing until a blob arrives" has no
/// second report to be visible in, and the first *costed* row is also the blob's row. What the arm
/// still asserts is everything that makes the latch a latch: the blob reaches the row verbatim,
/// the document carries the turn's whole spend, and `quota_at` is the capture time of the row that
/// produced it.
pub(super) async fn quota_blob_latches_agent_box<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    // The row the latch writes into. `quota` is NULL on a fresh row and is the narrow setter's
    // alone (plan D74), so there is nothing to plant: what this case pins is that the latch puts
    // §7's document where there was none.
    let probe = json!({ "status": "ready", "source": "probe" });
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("agent".to_owned()),
            probed_at: Some(epoch()),
            quota: None,
            quota_at: None,
            updated_at: epoch(),
            probe: Some(probe),
        })
        .await
        .expect("quota_blob_latches_agent_box: the probed row must land");

    // The same three reports `usage_deltas_sum_to_step_usage` uses — deltas 100, 250, 1, so the
    // session spend runs 100, 350, 351 — with a vendor blob on whichever row the script says.
    let usage = |used: i64, cost: i64, quota: Option<Value>| {
        ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
            cost_micros: Some(cost),
            context_used: Some(used),
            context_size: Some(200_000),
            quota,
            ..UsageEvent::default()
        }))
    };
    let scrubber = scrubber();

    // --- Script A: the blob arrives on the second report ---------------------------------------
    let script = Script::one_turn(vec![
        usage(1_000, 100, None),
        usage(2_000, 250, Some(rate_limit_blob())),
        usage(2_100, 1, None),
        done(StopReason::EndTurn),
    ]);
    let (chat, mut session, caps) = open_case(harness, store, script, false).await;
    let spy = UsageSpy::new(store);
    let mut recorder =
        Recorder::new(&spy, &scrubber, chat.step_id, false, None).with_quota_latch(QuotaLatch {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            source: QuotaSource::AcpMetaRateLimit,
            billing: Billing::Subscription,
        });
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("quota_blob_latches_agent_box: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("quota_blob_latches_agent_box: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("quota_blob_latches_agent_box: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let reports: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Usage)
        .collect();
    let calls = spy.quota_calls();
    if caps.usage_mid_turn {
        assert_eq!(
            reports.len(),
            3,
            "quota_blob_latches_agent_box: each usage report is its own row"
        );
        assert_eq!(
            reports
                .iter()
                .map(|row| row.payload.get("quota"))
                .collect::<Vec<_>>(),
            vec![None, Some(&rate_limit_blob()), None],
            "quota_blob_latches_agent_box: the persisted row carries the blob exactly as the \
             report did — verbatim where there was one, absent where there was not (plan D66)"
        );
        assert_eq!(
            calls.len(),
            2,
            "quota_blob_latches_agent_box: the first report has no allowance to publish and its \
             spend alone would empty the column, so only the two rows after it latch (blueprint \
             H-3), got {calls:?}"
        );
        assert_eq!(
            calls[0].quota,
            normalize(
                QuotaSource::AcpMetaRateLimit,
                Billing::Subscription,
                Some(&rate_limit_blob()),
                Some(350),
                reports[1].at,
            )
            .to_value(),
            "quota_blob_latches_agent_box: the blob's own row publishes it with the spend so far"
        );
        assert_eq!(
            calls[1].quota,
            normalize(
                QuotaSource::AcpMetaRateLimit,
                Billing::Subscription,
                Some(&rate_limit_blob()),
                Some(351),
                reports[2].at,
            )
            .to_value(),
            "quota_blob_latches_agent_box: and the report after it refreshes the spend while the \
             windows stand"
        );
        assert_eq!(
            calls[1].quota_at, reports[2].at,
            "quota_blob_latches_agent_box: `quota_at` is the capture time of the row that produced \
             the document, which its `observed_at` mirrors (§7)"
        );
    } else {
        // The turn-end form (plan D91): one report, so the blob's row and the turn's only costed
        // row are the same row and there is one latch to make. H-3's "publish nothing until a blob
        // arrives" has no second report to be visible in — what is left of it is that the one call
        // carries the blob, which a transport reporting spend with no allowance would fail.
        assert_eq!(
            reports.len(),
            1,
            "quota_blob_latches_agent_box: a transport that reports cost once writes one row for \
             the turn (plan D91): {:?}",
            kinds(&log)
        );
        assert_eq!(
            reports[0].payload.get("quota"),
            Some(&rate_limit_blob()),
            "quota_blob_latches_agent_box: the persisted row carries the blob verbatim (plan D66)"
        );
        assert_eq!(
            calls.len(),
            1,
            "quota_blob_latches_agent_box: one report that has something to say is one latch, got \
             {calls:?}"
        );
        assert_eq!(
            calls[0].quota,
            normalize(
                QuotaSource::AcpMetaRateLimit,
                Billing::Subscription,
                Some(&rate_limit_blob()),
                Some(351),
                reports[0].at,
            )
            .to_value(),
            "quota_blob_latches_agent_box: the turn's one row publishes the blob with the turn's \
             whole spend"
        );
        assert_eq!(
            calls[0].quota_at, reports[0].at,
            "quota_blob_latches_agent_box: `quota_at` is the capture time of the row that produced \
             the document, which its `observed_at` mirrors (§7)"
        );
    }
    assert!(
        calls
            .iter()
            .all(|call| call.agent_id == ids::AGENT_CLAUDE && call.box_id == ids::BOX),
        "quota_blob_latches_agent_box: every latch names the row the chat runs on"
    );
    // The document the *last* latch published, which is the one the Settings cell would read:
    // whether it took two calls or one, it says the same thing about the same turn.
    let last = calls
        .last()
        .expect("quota_blob_latches_agent_box: the blob's row latches");
    let document = Quota::from_value(&last.quota)
        .expect("quota_blob_latches_agent_box: the latched document parses back");
    assert_eq!(
        document
            .windows
            .iter()
            .map(|window| window.id.as_str())
            .collect::<Vec<_>>(),
        ["five_hour", "seven_day"],
        "quota_blob_latches_agent_box: both windows, sorted by id"
    );
    assert_eq!(document.status.as_deref(), Some("allowed"));
    assert!(!document.exhausted);
    assert_eq!(document.spend.session_micros, Some(351));

    // --- Script B: a source that reports no allowance, so spend is the whole document ----------
    let script = Script::one_turn(vec![
        usage(1_000, 100, None),
        usage(2_000, 250, None),
        usage(2_100, 1, None),
        done(StopReason::EndTurn),
    ]);
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let spy = UsageSpy::new(store);
    let mut recorder =
        Recorder::new(&spy, &scrubber, chat.step_id, false, None).with_quota_latch(QuotaLatch {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            source: QuotaSource::None,
            billing: Billing::PerToken,
        });
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("quota_blob_latches_agent_box: the prompt row must land");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("quota_blob_latches_agent_box: the turn must reach done");
    recorder
        .finish()
        .await
        .expect("quota_blob_latches_agent_box: the recorder must close cleanly");

    let log = rows(store, chat.step_id).await;
    let reports: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Usage)
        .collect();
    assert!(
        reports.iter().all(|row| row.payload.get("quota").is_none()),
        "quota_blob_latches_agent_box: a report that carried no blob persists none"
    );
    let calls = spy.quota_calls();
    // One latch per costed row, whichever arm this is: over a mid-turn transport that is the three
    // running spends, over a turn-end one the single report is the turn's whole spend. The
    // expected list is built from `reports` rather than from a literal, so the only thing the two
    // arms disagree about is how many rows carried the same money (plan D91).
    let spends: &[i64] = if caps.usage_mid_turn {
        &[100, 350, 351]
    } else {
        &[351]
    };
    assert_eq!(
        reports.len(),
        spends.len(),
        "quota_blob_latches_agent_box: one costed row per report this transport makes: {:?}",
        kinds(&log)
    );
    assert_eq!(
        calls
            .iter()
            .map(|call| call.quota.clone())
            .collect::<Vec<_>>(),
        spends
            .iter()
            .enumerate()
            .map(|(index, spend)| normalize(
                QuotaSource::None,
                Billing::PerToken,
                None,
                Some(*spend),
                reports[index].at,
            )
            .to_value())
            .collect::<Vec<_>>(),
        "quota_blob_latches_agent_box: a source that reports no allowance latches every costed \
         row, and each document is spend plus the two row-side facts"
    );
    for call in &calls {
        let document = Quota::from_value(&call.quota)
            .expect("quota_blob_latches_agent_box: the latched document parses back");
        assert_eq!(document.source, QuotaSource::None);
        assert_eq!(document.billing, Billing::PerToken);
        assert_eq!(document.status, None, "no status is reported");
        assert!(document.windows.is_empty(), "and no windows");
        assert!(!document.exhausted);
        assert_eq!(document.spend.currency.as_deref(), Some("USD"));
    }
}

/// Plays one script through a recorder carrying `cap` (`None` = unbounded) and reports what it
/// wrote.
///
/// The grace is **zero**, which is what [`RunCap::grace`] carrying it rather than [`pump`] taking
/// it is for: a suite that waited out a real cancel window would pay for it once per case, and the
/// fake owns no child process to wait for (`cancel_answers_parked_permissions` passes zero for the
/// same reason).
pub(super) async fn play_capped<H: CaseHarness, S: WriteStore + htui_core::store::RecorderStore>(
    harness: &H,
    store: &S,
    cap: Option<i64>,
    script: Script,
) -> Played {
    let scrubber = scrubber();
    let (chat, mut session, _caps) = open_case(harness, store, script, false).await;
    let session_ref = session.session_ref().cloned();
    let spy = UsageSpy::new(store);
    let mut recorder = Recorder::new(&spy, &scrubber, chat.step_id, false, None);
    if let Some(micros) = cap {
        recorder = recorder.with_run_cap(RunCap {
            micros,
            grace: Duration::from_millis(0),
            basis: CapBasis::Run,
        });
    }
    recorder
        .record_prompt(PROMPT, prompt_sections(), epoch())
        .await
        .expect("run_cap_breach_cancels_within_one_event: the prompt row must land");
    let stop = pump(session.as_mut(), &mut recorder)
        .await
        .expect("run_cap_breach_cancels_within_one_event: the turn must reach an end");
    let summary = recorder
        .finish()
        .await
        .expect("run_cap_breach_cancels_within_one_event: the recorder must close cleanly");
    Played {
        log: rows(store, chat.step_id).await,
        summary,
        stop,
        usage_calls: spy.calls(),
        step: chat.step_id,
        session: session_ref,
    }
}

/// The per-run cap of `docs/ANA-4.md` §7 (`:1143-1150`, as amended by plan D69) and §11 criterion
/// 8: the session is cancelled **within one event** of the breach and the step's last two rows are
/// `error{code:"cap_exceeded"}` then `done{stop_reason:"cancelled"}`.
///
/// "Within one event" is asserted as adjacency — the row after the breaching `usage` row is the
/// `error` — which is the strongest form of the claim and the one this script can make: no tool
/// call is open, so the cancel synthesizes nothing to sit in between. The interleaving where it
/// does (an open call gets a `tool_result` between the two) is `tests/recorder.rs`'s, because the
/// row it inserts is a property of a transport's cancel and not of the cap.
///
/// Transport-neutral by construction (criterion 1): the *detection* is the recorder's, the
/// *cancel* is [`crate::record::enforce_breach`]'s, and neither knows which transport is on the
/// other side of the [`AgentSession`] it holds. Four runs, because a guard rail has to be provably
/// off as well as on.
///
/// **Two arms, one case** (plan D91, blueprint E-4), gated on `caps.usage_mid_turn`, and this is
/// the gate where the *script* changes and **not one assertion does**. Runs (a) and (d) end in
/// [`ScriptEvent::ExpectCancel`] over a transport that reports cost mid-turn — the marker is what
/// makes a build that detected the breach and forgot to cancel fail instead of hang. Over a
/// transport whose cost report *is* the message that ends the turn there is nothing after the
/// breach for the marker to guard: the report and the `done` arrive together, so the script ends
/// in `done { end_turn }` and the cap still has to answer it. That the verdict is unchanged —
/// `stop_reason: cancelled`, `error` then `done` as the last two rows, exactly one `done` — is the
/// whole point of the arm: the transport's own `end_turn` is **withheld** by
/// [`enforce_breach`](crate::record::enforce_breach) rather than recorded beside the cap's
/// (milestone 7 H-4), and this is where a real transport exercises it.
pub(super) async fn run_cap_breach_cancels_within_one_event<
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
>(
    harness: &H,
    store: &S,
) {
    // Runs (b) and (c) are under their cap and end in a `done` already, so only (a) and (d) move.
    let unfinished = || {
        if harness.caps().usage_mid_turn {
            ScriptEvent::ExpectCancel
        } else {
            done(StopReason::EndTurn)
        }
    };
    // The deltas `usage_deltas_sum_to_step_usage` uses, so the running spend is 100 then 350: a
    // cap of 300 is crossed by the second report and by no other number in the script.
    let usage = |used: i64, cost: i64| {
        ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
            cost_micros: Some(cost),
            context_used: Some(used),
            context_size: Some(200_000),
            ..UsageEvent::default()
        }))
    };

    // --- (a) the cap is reached by the second report -------------------------------------------
    // The turn has no `done` of its own: only the cap's cancel can end it, so a build that
    // detected the breach and forgot to cancel reaches `ExpectCancel` and fails as a transport
    // error rather than hanging (`ScriptEvent::ExpectCancel`).
    let breached = play_capped(
        harness,
        store,
        Some(300),
        Script::one_turn(vec![usage(1_000, 100), usage(2_000, 250), unfinished()]),
    )
    .await;

    assert_eq!(
        breached.stop.stop_reason,
        StopReason::Cancelled,
        "run_cap_breach_cancels_within_one_event: a capped turn ends `cancelled`, whatever the \
         transport's own `done` said"
    );
    let breaching = breached
        .log
        .iter()
        .rposition(|row| row.kind == EventKind::Usage)
        .expect("run_cap_breach_cancels_within_one_event: the breaching usage row is persisted");
    assert_eq!(
        breached.summary.cap_breach,
        Some(CapBreach {
            cap_micros: 300,
            spent_micros: 350,
            at: breached.log[breaching].at,
        }),
        "run_cap_breach_cancels_within_one_event: the verdict names the cap, the spend that \
         reached it and the row that did"
    );
    assert_eq!(
        breached.log[breaching + 1].kind,
        EventKind::Error,
        "run_cap_breach_cancels_within_one_event: `within one event of the breach` is the row \
         after the breaching one, with no open call for the cancel to synthesize a result for: \
         {:?}",
        kinds(&breached.log)
    );
    let error = &breached.log[breaching + 1];
    assert_eq!(str_at(error, "code"), Some(CAP_EXCEEDED));
    assert_eq!(
        error.role,
        EventRole::Htui,
        "run_cap_breach_cancels_within_one_event: `htui` authored this row, not the agent"
    );
    assert!(
        str_at(error, "message").is_some_and(|message| message.contains(PER_TOKEN_CAP_RUN)),
        "run_cap_breach_cancels_within_one_event: the message names the setting an operator \
         would go and change: {:?}",
        str_at(error, "message")
    );
    assert_eq!(
        kinds(&breached.log[breached.log.len() - 2..]),
        vec![EventKind::Error, EventKind::Done],
        "run_cap_breach_cancels_within_one_event: the step's last two rows (criterion 8)"
    );
    assert_eq!(
        breached
            .log
            .last()
            .and_then(|row| str_at(row, "stop_reason")),
        Some(StopReason::Cancelled.as_str()),
        "run_cap_breach_cancels_within_one_event: and the last of them says `cancelled`"
    );
    assert_eq!(
        breached
            .log
            .iter()
            .filter(|row| row.kind == EventKind::Done)
            .count(),
        1,
        "run_cap_breach_cancels_within_one_event: exactly one `done` per turn still holds (§4.1) \
         — the transport's own is withheld, not recorded beside this one"
    );
    assert_eq!(
        breached
            .usage_calls
            .last()
            .and_then(|call| call.usage.get("cost_micros").cloned()),
        Some(json!(350)),
        "run_cap_breach_cancels_within_one_event: the breaching row was summed exactly once, so \
         `run_step.usage` is the spend the verdict compared against"
    );

    // --- (b) the same script under a cap it never reaches --------------------------------------
    let under = play_capped(
        harness,
        store,
        Some(1_000),
        Script::one_turn(vec![
            usage(1_000, 100),
            usage(2_000, 250),
            done(StopReason::EndTurn),
        ]),
    )
    .await;
    assert_eq!(under.stop.stop_reason, StopReason::EndTurn);
    assert_eq!(
        under.summary.cap_breach, None,
        "run_cap_breach_cancels_within_one_event: a session under its cap reports no breach"
    );
    assert!(
        !under.log.iter().any(|row| row.kind == EventKind::Error),
        "run_cap_breach_cancels_within_one_event: and writes no `error` row: {:?}",
        kinds(&under.log)
    );

    // --- (c) the same script with no cap at all ------------------------------------------------
    let unbounded = play_capped(
        harness,
        store,
        None,
        Script::one_turn(vec![
            usage(1_000, 100),
            usage(2_000, 250),
            done(StopReason::EndTurn),
        ]),
    )
    .await;
    assert_eq!(unbounded.summary.cap_breach, None);
    assert_eq!(
        without_identity(&unbounded.log, unbounded.step, unbounded.session.as_ref()),
        without_identity(&under.log, under.step, under.session.as_ref()),
        "run_cap_breach_cancels_within_one_event: an absent cap is unbounded, not a cap of zero — \
         the rows are the ones a cap nobody reached produced, down to the `at`s (plan D70)"
    );

    // --- (d) a cap below the first report's own delta -------------------------------------------
    let immediate = play_capped(
        harness,
        store,
        Some(50),
        Script::one_turn(vec![usage(1_000, 100), unfinished()]),
    )
    .await;
    assert_eq!(immediate.stop.stop_reason, StopReason::Cancelled);
    assert_eq!(
        immediate
            .summary
            .cap_breach
            .map(|breach| breach.spent_micros),
        Some(100),
        "run_cap_breach_cancels_within_one_event: a cap under one report's delta is reached by \
         that report, not missed by it (`spent >= cap`)"
    );
    assert_eq!(
        immediate
            .log
            .iter()
            .filter(|row| row.kind == EventKind::Usage)
            .count(),
        1,
        "run_cap_breach_cancels_within_one_event: and nothing after it was pulled: {:?}",
        kinds(&immediate.log)
    );
    assert_eq!(
        kinds(&immediate.log[immediate.log.len() - 2..]),
        vec![EventKind::Error, EventKind::Done]
    );
}
