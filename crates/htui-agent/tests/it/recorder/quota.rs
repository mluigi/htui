//! The `quota` topic of `recorder`.

use super::*;

// ---------------------------------------------------------------------------------------------
// The passive quota latch (`docs/ANA-4.md` §7 `:1131-1135`, plan D66-D68)
// ---------------------------------------------------------------------------------------------

/// The `_meta` rate-limit value of `tests/fixtures/claude_acp_turn.jsonl` line 5, verbatim: the
/// one real blob this milestone was designed against.
fn quota_blob() -> Value {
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

/// The §4.6 probe snapshot the latched row already carries: the document
/// `set_agent_box_quota` must leave byte-identical (plan D67).
fn probe_snapshot() -> Value {
    json!({ "status": "ready", "source": "probe" })
}

/// The probed `agent_box` row a latch writes into, with `quota` NULL as a fresh row has it (D74).
async fn probe_agent_box(store: &SpyStore) {
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("agent".to_owned()),
            probed_at: Some(at()),
            quota: None,
            quota_at: None,
            updated_at: at(),
            probe: Some(probe_snapshot()),
        })
        .await
        .expect("the probed row lands");
}

/// The latch the worker builds at chat start: which row to write, plus the two row-side facts the
/// document carries. `source` is `agent.settings.quota.source` and `billing` is `agent.billing` —
/// never the agent's name (`R-AGT-5`).
fn latch(source: QuotaSource, billing: Billing) -> QuotaLatch {
    QuotaLatch {
        agent_id: ids::AGENT_CLAUDE,
        box_id: ids::BOX,
        source,
        billing,
    }
}

/// `agent_box` of this box, read back through the registry projection.
async fn on_box(store: &SpyStore) -> AgentBox {
    store
        .inner
        .agents()
        .await
        .expect("the registry reads")
        .into_iter()
        .find(|row| row.agent.id == ids::AGENT_CLAUDE)
        .expect("the agent is registered")
        .on_box
        .expect("this box has an agent_box row")
}

/// A `usage` row carrying a vendor rate-limit blob leaves `agent_box.quota` equal to §7's
/// seven-key document, with `quota_at` mirroring its `observed_at` (`docs/ANA-4.md:1112-1127`).
///
/// The document is compared against `htui_core::model::normalize` rather than against a literal:
/// the normalizer's own cases pin what the seven keys contain (`model/quota.rs`), and what this
/// case owns is that the recorder latches *that* document, for *that* row, at the capture time of
/// the row that produced it.
#[tokio::test]
async fn a_usage_row_carrying_a_blob_latches_the_seven_key_document() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::Subscription));

    recorder
        .record(usage(Some(351), Some(quota_blob())))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let expected = normalize(
        QuotaSource::AcpMetaRateLimit,
        Billing::Subscription,
        Some(&quota_blob()),
        Some(351),
        at(),
    );
    assert_eq!(
        store.quota_calls(),
        vec![QuotaCall {
            key: (ids::AGENT_CLAUDE, ids::BOX),
            quota: expected.to_value(),
            quota_at: at(),
        }],
        "one usage row, one latch, on the row the latch named"
    );
    assert_eq!(
        expected.observed_at,
        at(),
        "`observed_at` is the row's capture time, so `quota_at` mirrors it (§7)"
    );

    let row = on_box(&store).await;
    assert_eq!(
        row.quota.as_ref(),
        Some(&expected.to_value()),
        "the document reached the column"
    );
    assert_eq!(row.quota_at, Some(at()));
    assert_eq!(
        row.probe.as_ref(),
        Some(&probe_snapshot()),
        "and the §4.6 snapshot beside it is byte-identical (D67)"
    );
    assert_eq!(
        Quota::from_value(row.quota.as_ref().expect("a document"))
            .expect("the stored document parses")
            .windows
            .iter()
            .map(|window| window.id.as_str())
            .collect::<Vec<_>>(),
        ["five_hour", "seven_day"],
        "both windows, sorted by id"
    );

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log[0].payload.get("quota"),
        Some(&quota_blob()),
        "and the `usage` row still carries the vendor blob verbatim (D66): the keys §7 does not \
         normalize are recorded rather than discarded"
    );
}

/// Blueprint H-3: a turn's **first** `usage` report carries no `_meta`, so a latch that fired on
/// every row would overwrite last session's windows with an empty document at the top of every
/// turn.
///
/// A costed first report is the sharp half of that, and the reason the rule is not "write once
/// anything is known": row 2 below *has* a spend figure and still says nothing, because a row
/// whose source reports an allowance has not reported one yet, and publishing `windows: []`
/// alongside a spend would erase what the column holds to add a number the `usage` rows already
/// carry. Once a blob has arrived it is remembered: the last row has no `_meta` of its own and
/// refreshes the spend with the windows left standing.
#[tokio::test]
async fn a_bare_first_row_latches_nothing_and_a_later_one_keeps_the_last_blob() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::Subscription));

    // Context only: no blob, no cost, nothing to publish.
    recorder
        .record(usage(None, None))
        .await
        .expect("recording must land");
    assert!(
        store.quota_calls().is_empty(),
        "a bare first report writes nothing at all, so the standing document survives it"
    );
    assert_eq!(
        on_box(&store).await.quota,
        None,
        "and the column is untouched, not emptied"
    );

    // Costed, still no `_meta`: a spend figure is not worth an empty window list.
    recorder
        .record(usage(Some(100), None))
        .await
        .expect("recording must land");
    assert!(
        store.quota_calls().is_empty(),
        "a source that reports an allowance has said nothing until its first blob, whatever the \
         row spent (H-3)"
    );

    recorder
        .record(usage(Some(250), Some(quota_blob())))
        .await
        .expect("recording must land");
    recorder
        .record(usage(Some(1), None))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let calls = store.quota_calls();
    assert_eq!(calls.len(), 2, "the two rows that had something to say");
    assert_eq!(
        calls[0].quota,
        normalize(
            QuotaSource::AcpMetaRateLimit,
            Billing::Subscription,
            Some(&quota_blob()),
            Some(350),
            at()
        )
        .to_value(),
        "the blob's row publishes the spend the two rows before it accumulated"
    );
    assert_eq!(
        calls[1].quota,
        normalize(
            QuotaSource::AcpMetaRateLimit,
            Billing::Subscription,
            Some(&quota_blob()),
            Some(351),
            at()
        )
        .to_value(),
        "and the `_meta`-less row after it refreshed the spend and kept the windows"
    );
    let stored = Quota::from_value(&calls[1].quota).expect("the document parses");
    assert_eq!(stored.windows.len(), 2, "the windows are still there");
    assert_eq!(stored.spend.session_micros, Some(351));
}

/// A row whose `agent.settings.quota.source` is `none` latches **spend only**: no status, no
/// windows, not exhausted — and, with nothing spent, nothing at all.
///
/// This is the seeded live-ACP row that reports no allowance (plan D65): its quota column shows a
/// spend figure once it has cost something and `—` until then, by design rather than by omission.
/// The blob on the row is ignored because the *row* says its source reports none, which is D66's
/// selection rule: declared, never sniffed.
#[tokio::test]
async fn a_row_declaring_source_none_latches_spend_only() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::None, Billing::PerToken));

    recorder
        .record(usage(None, None))
        .await
        .expect("recording must land");
    assert!(
        store.quota_calls().is_empty(),
        "context-only reports and no declared source: nothing to say, so nothing written"
    );

    recorder
        .record(usage(Some(100), Some(quota_blob())))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let calls = store.quota_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].quota,
        json!({
            "source": "none",
            "billing": "per_token",
            "status": Value::Null,
            "exhausted": false,
            "windows": [],
            "spend": { "session_micros": 100, "currency": "USD" },
            "observed_at": at(),
        }),
        "spend and the two row-side facts; the blob the transport sent is not this row's source"
    );
}

/// Review M-2 / plan D78: a row whose **billing is per-token** publishes its spend on the first
/// costed report, whatever its declared `quota.source` says.
///
/// The realistic instance is a `claude` row switched to API-key billing while
/// `settings.quota.source` still reads `acp_meta_rate_limit`. No allowance blob ever arrives on
/// that transport, so the source-based H-3 guard would wait for one forever and the column would
/// read `—` while the recorder holds the exact number `docs/ANA-4.md` §7 asks it to publish. §7
/// gives a per-token agent no `windows` at all, so there is nothing for H-3 to protect here and
/// nothing to wait for: the document is `windows: []` plus the spend, which is the
/// [`QuotaSource::None`] shape.
///
/// The subscription half of the same combination is asserted beside it, because the whole point of
/// D78 is that only `billing` moved: a subscription row with the same declared source still says
/// nothing until its blob arrives.
#[tokio::test]
async fn a_per_token_row_publishes_its_spend_without_waiting_for_an_allowance() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::PerToken));

    // Context only: nothing spent yet, so nothing to say — the `QuotaSource::None` rule, which is
    // what a per-token row now follows.
    recorder
        .record(usage(None, None))
        .await
        .expect("recording must land");
    assert!(
        store.quota_calls().is_empty(),
        "a per-token row with nothing spent has nothing to publish either"
    );

    // The first costed row, still with no `_meta` of any kind: it publishes.
    recorder
        .record(usage(Some(100), None))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let calls = store.quota_calls();
    assert_eq!(
        calls.len(),
        1,
        "the first costed row publishes rather than waiting for a blob that never comes (D78)"
    );
    assert_eq!(
        calls[0].quota,
        json!({
            "source": "acp_meta_rate_limit",
            "billing": "per_token",
            "status": Value::Null,
            "exhausted": false,
            "windows": [],
            "spend": { "session_micros": 100, "currency": "USD" },
            "observed_at": at(),
        }),
        "§7: a per-token agent carries `spend` and no `windows`, so the declared source costs the \
         document nothing"
    );
    assert_eq!(
        on_box(&store).await.quota,
        Some(calls[0].quota.clone()),
        "and it reached the column"
    );

    // The same declared source under a subscription still waits, which is the half D78 left alone.
    let chat = chat_spec();
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::Subscription));
    recorder
        .record(usage(Some(100), None))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");
    assert!(
        store.quota_calls().is_empty(),
        "a subscription row that reports an allowance has said nothing until its first blob (H-3)"
    );
}

/// Plan D68: the latch is best-effort. A store that refuses it neither fails the turn nor gets
/// asked again — the `usage` rows are what durability rests on (`R-HIS-1`), and an advisory
/// allowance figure must not cost a session.
///
/// The two refusals that mean *stop asking* are answered by switching the latch off for the
/// session: `Unreachable` is the offline backend's refusal (`REGISTRY_ON_SERVER_ONLY`), and
/// `NotFound` means no `agent_box` row exists to latch into, which no later row of this session
/// will change. Anything else is retried per row, because it may well be transient.
#[tokio::test]
async fn a_refused_latch_neither_fails_the_turn_nor_retries() {
    /// Three costed `usage` rows through a recorder whose store answers every latch with `error`.
    async fn play(error: StoreError) -> (SpyStore, usize) {
        let chat = chat_spec();
        let scrubber = scrubber();
        let store = open_chat(&chat).await;
        probe_agent_box(&store).await;
        store.refuse_quota_with(error);
        let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
            .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::Subscription));
        for cost in [100, 250, 1] {
            recorder
                .record(usage(Some(cost), Some(quota_blob())))
                .await
                .expect("a refused latch is not a recording failure");
        }
        let summary = recorder.finish().await.expect("nor a failed session");
        assert_eq!(
            summary.usage["cost_micros"], 351,
            "the usage rows and their sum are unaffected"
        );
        let rows = rows(&store, chat.step_id).await;
        assert_eq!(rows.len(), 3, "three usage rows, none of them an error row");
        (store, 3)
    }

    let (store, rows) = play(StoreError::Unreachable(
        "the agent registry is written on the server only".to_owned(),
    ))
    .await;
    assert_eq!(
        store.quota_calls().len(),
        1,
        "an unreachable registry is asked once and then left alone for the session"
    );

    let (store, _) = play(StoreError::NotFound {
        entity: "agent_box",
        id: "unprobed".to_owned(),
    })
    .await;
    assert_eq!(
        store.quota_calls().len(),
        1,
        "a row that does not exist will not exist on the next report either"
    );

    let (store, _) = play(StoreError::Backend("the pool is busy".to_owned())).await;
    assert_eq!(
        store.quota_calls().len(),
        rows,
        "anything else may be transient, so the next report tries again"
    );
}

/// A `usage` row masking made unreadable is summed into `run_step.usage` and **not** latched: a
/// masked document is not a document to publish.
///
/// The row itself is still persisted verbatim, so the blob it carried is not lost — a later,
/// readable report of the same session republishes it. Latching a document assembled out of a
/// masked payload is the one thing that would put `[REDACTED]` into a column three readers render.
#[tokio::test]
async fn a_masked_usage_row_is_summed_but_not_latched() {
    let chat = chat_spec();
    // A masked `output_tokens` is a string where an `Option<i64>` belongs, so the payload stops
    // reading back as a `UsageEvent` and the row takes the recorder's unreadable path.
    let scrubber = MaskKey("output_tokens");
    let store = open_chat(&chat).await;
    probe_agent_box(&store).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None)
        .with_quota_latch(latch(QuotaSource::AcpMetaRateLimit, Billing::Subscription));

    recorder
        .record(env(DriverEvent::Usage(UsageEvent {
            output_tokens: Some(5),
            cost_micros: Some(100),
            quota: Some(quota_blob()),
            ..UsageEvent::default()
        })))
        .await
        .expect("a masked usage key is not a recording failure");
    let summary = recorder.finish().await.expect("close");

    assert_eq!(
        summary.usage["cost_micros"], 100,
        "the keys masking left readable are still summed (plan D36)"
    );
    assert!(
        store.quota_calls().is_empty(),
        "and the masked row publishes no allowance document"
    );
    assert_eq!(on_box(&store).await.quota, None);
    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log[0].payload.get("quota"),
        Some(&quota_blob()),
        "the row keeps the blob, so a later readable report can still publish it"
    );
}
