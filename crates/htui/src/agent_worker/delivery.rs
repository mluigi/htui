//! The login flow and the frame stream a reply address hears, and the failure replies.

use super::*;

/// One login, in its own task: the method list, the user's choice, the stream, and the re-probe
/// that decides what any of it meant (MOD-21 D18, D6).
///
/// **Two addresses, one stream.** Frames before the choice answer the `AuthStart`; from the
/// choice onwards they answer the `AuthChoose`, because `App::is_fresh` keys on the request kind
/// and a stale start must not out-rank the answer the user just gave (blueprint P-3: a local
/// `addr`, since `Frames` owns its own).
///
/// **The probe is the sole authority** (`R-AGT-6`, D6). On [`AuthOutcome::Completed`] — and only
/// there — the row is re-probed through `probe_agent` and **written before** the terminal frame,
/// exactly as [`run_install`] documents: the section issues a [`StoreRequest::Agents`] the moment
/// it sees [`AuthFrame::Done`], and a read that overtook the write would show the box as it was
/// before the login. Tier 2 only ([`ProbeEnv::without_versions`]) because a login changes no
/// version string. Every other outcome writes **nothing at all**, `probed_at` included: a refusal,
/// a cancel and an abandoned flow each leave `agent_box` exactly as they found it.
///
/// **The command channel is the caller's last word.** A `None` from it cancels the flow (review
/// M-1): the only thing that closes it is the runtime letting go of this login, and a login nobody
/// can choose for, open a link for or cancel is one that has to end itself. In the other direction,
/// the channel is closed and drained the instant the loop breaks (review L-1), so a command that
/// arrives during the re-probe is refused rather than carried down with the task.
///
/// **A pasted redirect is delivered from here** (MOD-22 D269). It is validated against the flow's
/// own record of the advertised redirect, never the pane's, and its one `GET` runs beside the
/// flow, so the wire, stderr and `x` are served while it is in flight. Every `AuthDeliver` is
/// answered once, before the flow's own last frame. The address is a credential for the length
/// of that `GET`: the credential rule of `htui_agent::auth::loopback` binds everything here, and
/// nothing on this path is logged.
///
/// Nothing here touches `agent`. A login is a fact about a box (`R-AGT-9`).
pub(super) async fn run_auth(args: AuthArgs) {
    let AuthArgs {
        driver,
        agent,
        existing,
        box_id,
        writer,
        cwd,
        cancel,
        mut commands,
        opener,
        deliver_limits,
        frames,
    } = args;
    // The `AuthStart`'s address until the choice arrives, and the `AuthChoose`'s afterwards.
    let mut addr = frames.addr();

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let (choice_tx, choice_rx) = oneshot::channel();
    // Taken by the first choice; a second one is refused rather than dropped, so the pane hears
    // back exactly once for every request it spent.
    let mut choice_tx = Some(choice_tx);

    let running = driver.authenticate(AuthFlow {
        cwd: cwd.clone(),
        events: events_tx,
        choice: choice_rx,
        // Cloned, not moved: the arm below needs a way to end a flow no caller can reach any more.
        cancel: cancel.clone(),
        idle: AUTH_IDLE_CAP,
        browser: BrowserPolicy::Neutralised,
    });
    tokio::pin!(running);

    let mut listening = true;
    let mut serving = true;
    // The loopback redirect the newest link advertised, if any, and the one delivery allowed in
    // flight (MOD-22 D269).
    let mut advertised: Option<Advertised> = None;
    let mut delivering: Option<Delivering> = None;
    let outcome = loop {
        tokio::select! {
            // Biased towards the flow: the moment it has answered there is nothing left to
            // forward that the drain below will not pick up.
            biased;
            outcome = &mut running => break outcome,
            event = events_rx.recv(), if listening => match event {
                Some(event) => {
                    // Read before `auth_frame` consumes it. Newest wins; a link that advertises
                    // no loopback redirect leaves the previous one standing.
                    if let AuthEvent::Url(link) = &event
                        && let Some(found) = Advertised::from_auth_url(link)
                    {
                        advertised = Some(found);
                    }
                    frames.reply(&addr, StoreReply::Auth(auth_frame(event)));
                }
                None => listening = false,
            },
            command = commands.recv(), if serving => match command {
                Some(AuthCommand::Choose { choice, reply }) => match choice_tx.take() {
                    Some(sender) => {
                        addr = reply;
                        let _ = sender.send(choice);
                    }
                    None => frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "auth_choose",
                            message: AUTH_ALREADY_CHOSEN.to_owned(),
                        },
                    ),
                },
                Some(AuthCommand::Open { url, reply }) => {
                    // The opener is spawned and never waited on, so this arm costs the flow one
                    // `fork`/`exec` and not a browser's lifetime (MOD-21 D17).
                    let answer = match open_url(&url, &opener).await {
                        Ok(()) => StoreReply::Auth(AuthFrame::Opened),
                        Err(err) => StoreReply::Failed {
                            request: "auth_open",
                            message: err.to_string(),
                        },
                    };
                    frames.reply(&reply, answer);
                }
                Some(AuthCommand::Deliver { url, reply }) => {
                    let refusal = accept_delivery(
                        url,
                        &reply,
                        advertised.as_ref(),
                        &mut delivering,
                        deliver_limits,
                    );
                    if let Some(message) = refusal {
                        frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "auth_deliver",
                                message,
                            },
                        );
                    }
                }
                // The runtime let go of this login **without** cancelling it: a panic on the worker
                // loop, or any drop of `AgentRuntime` that never reached `shutdown`, closes this
                // channel and drops the token clone rather than tripping it. A closed channel means
                // no caller can ever reach this flow again — its `AuthCancel` has nowhere to go —
                // so cancelling is the only correct reading. Without it the child, and the OAuth
                // loopback listener it is holding open, would wait on a human nobody can answer for
                // until the idle cap; and since every stderr line restarts that clock
                // (`htui-agent`'s `auth/run.rs`), an adapter that prints anything periodically
                // would never reach it at all.
                None => {
                    serving = false;
                    cancel.cancel();
                }
            },
            Some((reply, answer)) = settle(&mut delivering), if delivering.is_some() => {
                frames.reply(&reply, delivered(answer));
            }
        }
    };

    // Closed **before** the drain, the re-probe and the row write, which are seconds a caller could
    // otherwise spend a request into: from here on `auth_command` fails to send and refuses the
    // request itself, which is the answer it already has words for.
    commands.close();
    // A delivery still in flight is answered before the queue, the re-probe and the last frame
    // (MOD-22 D269(d), D277), so its answer never trails the login's result (R-10). A flow that
    // ended — `x`, a shutdown, the idle clock, a declined chooser — drops it at once: by now the
    // child is reaped (`acp::auth::run`), so its own listener's socket has already ended, and a
    // listener that is not the child's would otherwise hold `Cancelled` for the whole response
    // deadline. Any other end waits for it, and `x` still cuts that wait short.
    if let Some(pending) = delivering.take() {
        let ended = cancel.is_cancelled()
            || matches!(
                outcome,
                Ok(AuthOutcome::Cancelled | AuthOutcome::Declined | AuthOutcome::Idle { .. })
            );
        let answer = if ended {
            ended_reply("auth_deliver")
        } else {
            tokio::select! {
                biased;
                () = cancel.cancelled() => ended_reply("auth_deliver"),
                answer = pending.answer => delivered(answer),
            }
        };
        frames.reply(&pending.reply, answer);
    }
    // What was already in the queue when the loop broke is answered at its own address rather than
    // dropped with the task: a `Served::Deferred` the pane never hears back from is the shape
    // MOD-20's review rejected, and this flow has nothing left to do for any of them.
    while let Ok(command) = commands.try_recv() {
        let (request, reply) = match command {
            AuthCommand::Choose { reply, .. } => ("auth_choose", reply),
            AuthCommand::Open { reply, .. } => ("auth_open", reply),
            AuthCommand::Deliver { reply, .. } => ("auth_deliver", reply),
        };
        frames.reply(&reply, ended_reply(request));
    }

    // The events sender lived inside the future that has just returned, so this drains what it
    // wrote on its way out and then ends — the last stderr line an adapter prints is often the
    // one that says why.
    while let Some(event) = events_rx.recv().await {
        frames.reply(&addr, StoreReply::Auth(auth_frame(event)));
    }

    let frame = match outcome {
        Ok(AuthOutcome::Completed { call }) => {
            let ctx = ProbeContext {
                env: ProbeEnv::host(cwd).without_versions(),
                now: Utc::now(),
            };
            match probe_agent(
                &agent,
                box_id,
                existing.as_ref(),
                &ctx,
                &SpawnTier2::default(),
            )
            .await
            {
                ProbeOutcome::Row(row) => match writer.upsert_agent_box(&row).await {
                    Ok(()) => AuthFrame::Done {
                        call,
                        // Read back off the row this task just wrote, never decided here.
                        status: ProbeSnapshot::from_row(&row)
                            .map_or(ProbeStatus::Failed, |snapshot| snapshot.status),
                    },
                    Err(err) => AuthFrame::Failed {
                        message: err.to_string(),
                    },
                },
                // Plan D51: a hand-written row the probe could not confirm is left exactly as it
                // is, and what the box says about itself is still what it said before.
                ProbeOutcome::Kept { reason } => {
                    tracing::info!(agent = %agent.name, reason, "the login left a row alone");
                    AuthFrame::Done {
                        call,
                        status: existing
                            .as_ref()
                            .and_then(ProbeSnapshot::from_row)
                            .map_or(ProbeStatus::Unauthenticated, |snapshot| snapshot.status),
                    }
                }
            }
        }
        Ok(AuthOutcome::Refused { message, .. }) => AuthFrame::Refused { message },
        // Blueprint H-23: a `Declined` is this task's own exit — the sender dropped by a shutdown
        // mid-chooser — and reads to a user as exactly what a cancel does.
        Ok(AuthOutcome::Cancelled | AuthOutcome::Declined) => AuthFrame::Cancelled,
        Ok(AuthOutcome::Idle { after }) => AuthFrame::Idle { after },
        Err(err) => AuthFrame::Failed {
            message: err.to_string(),
        },
    };
    frames.reply(&addr, StoreReply::Auth(frame));
}

/// One `AuthCommand::Deliver` inside the running login (MOD-22 D269): the paste checked against
/// the newest advertised redirect and, when it passes and no delivery is in flight, its `GET` put
/// in `slot`. `Some` is the refusal the request is owed; `None` means the slot's answer is.
///
/// The `GET` is not awaited here, as `Open` is: a response deadline of seconds would stop the wire
/// and `x` for all of them. The pasted text ends in this function; the delivery holds only what
/// its `GET` needs.
pub(super) fn accept_delivery(
    url: RedirectUrl,
    reply: &ReplyAddr,
    advertised: Option<&Advertised>,
    slot: &mut Option<Delivering>,
    limits: DeliverLimits,
) -> Option<String> {
    let Some(found) = advertised else {
        return Some(NO_LOOPBACK_REDIRECT.to_owned());
    };
    if slot.is_some() {
        return Some(DELIVERY_IN_FLIGHT.to_owned());
    }
    match loopback::validate(&url, found) {
        Ok(delivery) => {
            *slot = Some(Delivering {
                reply: reply.clone(),
                answer: Box::pin(loopback::deliver(delivery, limits)),
            });
            None
        }
        Err(err) => Some(err.to_string()),
    }
}

/// The in-flight delivery's answer, or never.
///
/// `tokio::select!` evaluates a branch's expression even while its precondition is false, so this
/// is an `async fn` that touches the slot only when polled. It takes the slot **after** the answer,
/// never before: when another arm wins, this future is dropped, and the delivery must still be
/// there. `None` only if the slot emptied under the await, which nothing can do while this future
/// holds it; the arm's pattern then disables itself instead of the worker panicking (review L-4).
pub(super) async fn settle(
    slot: &mut Option<Delivering>,
) -> Option<(ReplyAddr, Result<ListenerReply, DeliverError>)> {
    let Some(delivering) = slot.as_mut() else {
        return std::future::pending().await;
    };
    let answer = delivering.answer.as_mut().await;
    slot.take().map(|delivering| (delivering.reply, answer))
}

/// A delivery's answer as the reply its request is owed (D268): what the listener said, or why
/// nothing usable came back. Neither carries a byte of the pasted address.
pub(super) fn delivered(answer: Result<ListenerReply, DeliverError>) -> StoreReply {
    match answer {
        Ok(reply) => StoreReply::Auth(AuthFrame::Delivered(reply)),
        Err(err) => StoreReply::Failed {
            request: "auth_deliver",
            message: err.to_string(),
        },
    }
}

/// The refusal of a request this login can no longer serve ([`LOGIN_ENDED`]).
pub(super) fn ended_reply(request: &'static str) -> StoreReply {
    StoreReply::Failed {
        request,
        message: LOGIN_ENDED.to_owned(),
    }
}

/// One flow event as the frame the section renders. A total map, and deliberately dull: the two
/// enums are the same vocabulary either side of the crate boundary.
pub(super) fn auth_frame(event: AuthEvent) -> AuthFrame {
    match event {
        AuthEvent::Methods {
            methods,
            logout,
            hidden,
        } => AuthFrame::Methods {
            methods,
            logout,
            hidden,
        },
        AuthEvent::Line(line) => AuthFrame::Line(line),
        AuthEvent::Url(url) => AuthFrame::Url(url),
    }
}

impl Stream {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`StoreRequest::ChatFollow`]: every frame from now on goes to `addr`.
    pub(super) fn follow(&self, addr: ReplyAddr) {
        self.lock().addr = addr;
    }

    /// A refused promotion (blueprint D185): `refusal` answers `addr`, then the stream moves there
    /// and the acceptance, once there is one, is sent again, because the asker's view of the chat
    /// was reset since it was first sent. One lock for all three, so no frame lands between them.
    pub(super) fn hand_over(
        &self,
        tx: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refusal: StoreReply,
    ) {
        let send = |reply: StoreReply| {
            // A UI that has gone away is not an error, as in `Frames::send`.
            let _ = tx.send(ReplyEnvelope {
                seq: addr.seq,
                origin: addr.origin.clone(),
                reply,
            });
        };
        let mut state = self.lock();
        send(refusal);
        if let Some(accepted) = state.accepted.clone() {
            send(accepted);
        }
        state.addr = addr.clone();
    }
}

impl Frames {
    /// Frames answering at `addr`, the address of the request that opened the task.
    pub(super) fn new(tx: mpsc::UnboundedSender<ReplyEnvelope>, addr: ReplyAddr) -> Self {
        Self {
            tx,
            stream: Stream(Arc::new(Mutex::new(StreamState {
                addr,
                accepted: None,
            }))),
        }
    }

    /// Where the stream goes now.
    pub(super) fn addr(&self) -> ReplyAddr {
        self.stream.lock().addr.clone()
    }

    /// Sends `reply` at the stream's address, under the lock a move takes.
    pub(super) fn to_stream(&self, reply: StoreReply) {
        let state = self.stream.lock();
        self.send(state.addr.clone(), reply);
    }

    /// The chat's acceptance, at the stream's address, kept for a move to re-send.
    pub(super) fn accept(&self, reply: StoreReply) {
        let mut state = self.stream.lock();
        state.accepted = Some(reply.clone());
        self.send(state.addr.clone(), reply);
    }

    /// One recorded, scrubbed envelope.
    pub(super) fn event(&self, envelope: DriverEnvelope) {
        self.to_stream(StoreReply::Chat(ChatFrame::Event(Box::new(envelope))));
    }

    /// One of the three rows `htui` authors itself, shaped as an `other` event for transport only.
    ///
    /// The recorder has already written the real row with its real kind; this is the copy the tab
    /// renders, and shaping it as `other` is what keeps [`ChatFrame`] one type instead of four.
    pub(super) fn local(&self, update: &str, body: Value, at: DateTime<Utc>) {
        self.event(DriverEnvelope {
            event: DriverEvent::Other(OtherEvent {
                update: update.to_owned(),
                body,
            }),
            raw: None,
            at,
        });
    }

    /// The session is over.
    pub(super) fn ended(&self, stop_reason: StopReason) {
        self.to_stream(StoreReply::Chat(ChatFrame::Ended { stop_reason }));
    }

    /// The session died.
    pub(super) fn failed(&self, message: String) {
        self.to_stream(StoreReply::Chat(ChatFrame::Failed { message }));
    }

    /// Answers one request by its own address.
    pub(super) fn reply(&self, addr: &ReplyAddr, reply: StoreReply) {
        self.send(addr.clone(), reply);
    }

    pub(super) fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error: the rows still matter, the frames do not.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

/// The replies a task owes its request if it panics: the ones that end the request (MOD-53).
///
/// A plain `fn` so every spawn site names its own, and so the answer carries no state of the task
/// it outlives; a fresh chat's answer carries copies of the run's ids and a writer (MOD-24 D4).
/// More than one because a chat's stream ends the way its own failures end it: `Failed`, then
/// `Ended`.
pub(super) type LastWord = fn(String) -> Vec<StoreReply>;

/// MOD-24 review L2: how long a panicked chat's answer waits for its run's close before its last
/// word goes out anyway. A stalled store must not leave the tab's pending start set for ever.
pub(super) const PANICKED_CHAT_CLOSE: Duration = Duration::from_secs(5);

impl Answer {
    /// An answer at a fixed `addr`, for a task that sends through something other than [`Frames`].
    pub(super) fn at(
        tx: mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        last_word: LastWord,
    ) -> Self {
        Frames::new(tx, addr).answer(last_word)
    }

    /// MOD-24 D4: this answer closes `chat`'s run first, unless `closed` says the session already
    /// did (review L3). Copies, not the task's state: the task is dropped before the answer is
    /// sent.
    pub(super) fn closing(
        mut self,
        writer: Writer,
        chat: ChatRunSpec,
        closed: Arc<AtomicBool>,
    ) -> Self {
        self.closes = Some((writer, chat, closed));
        self
    }

    /// Closes the run this answer owns, if any and if the session has not, within
    /// [`PANICKED_CHAT_CLOSE`]; then sends the last word for `message` at the stream's address as
    /// it is now.
    pub(super) async fn send(self, message: String) {
        // Awaited before the frames go out: a tab that re-reads runs on `Ended` must find the run
        // closed. Bounded, so a stalled store delays the last word but never withholds it (review
        // L2). `close_run` logs its own failure.
        if let Some((writer, chat, closed)) = &self.closes {
            if closed.load(Ordering::Acquire) {
                tracing::debug!(
                    run = %chat.run_id,
                    "a chat panicked after its run was closed; the close stands"
                );
            } else if tokio::time::timeout(
                PANICKED_CHAT_CLOSE,
                close_run(writer, chat, RunStatus::Failed),
            )
            .await
            .is_err()
            {
                tracing::warn!(
                    run = %chat.run_id,
                    limit_secs = PANICKED_CHAT_CLOSE.as_secs(),
                    "closing a panicked chat's run timed out; its last word goes out regardless"
                );
            }
        }
        let addr = self.stream.lock().addr.clone();
        for reply in (self.last_word)(message) {
            // A UI that has gone away is not an error, as in `Frames::send`.
            let _ = self.tx.send(ReplyEnvelope {
                seq: addr.seq,
                origin: addr.origin.clone(),
                reply,
            });
        }
    }
}

impl Frames {
    /// What a panic in the task that owns these frames answers with, at their stream (MOD-53).
    pub(super) fn answer(&self, last_word: LastWord) -> Answer {
        Answer {
            tx: self.tx.clone(),
            stream: self.stream.clone(),
            last_word,
            closes: None,
        }
    }
}

/// A panicked agent probe's last word: the `probe_agents` failure that clears the Agents
/// section's `probing` (MOD-53).
pub(super) fn probe_agents_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: "probe_agents",
        message,
    }]
}

/// A panicked `SetToolPaths`'s last word: the failure that clears the Agents section's `busy`
/// (MOD-53's shape, MOD-66 D10).
pub(super) fn tool_paths_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: SET_TOOL_PATHS,
        message,
    }]
}

/// A panicked `ProbeBox`'s last word: the `probe_box` failure its refusals already use, which
/// clears the Boxes section's `probing` and puts the sentence on its notice line (MOD-53).
pub(super) fn box_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: "probe_box",
        message,
    }]
}

/// A panicked target probe's last word (MOD-44 M3, P39): the `probe_target` failure that clears
/// the Targets section's `probing`.
pub(super) fn target_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: PROBE_TARGET,
        message,
    }]
}

/// A panicked registration probe's last word: a report with `box_failed` set. It answers at
/// `UNSOLICITED`, where the freshness gate drops a `Failed` unread; a `BoxProbed` is rendered above
/// the gate (`App::observe_reply`).
pub(super) fn registration_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::BoxProbed(BoxProbeReport {
        box_failed: Some(message),
        ..BoxProbeReport::default()
    })]
}

/// A panicked prompt preview's last word.
pub(super) fn preview_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: crate::store_worker::PROMPT_PREVIEW,
        message,
    }]
}

/// A panicked secret provider check's last word: the `check_secret_provider` failure that ends
/// the section's `checking` (MOD-10 M4 D5).
pub(super) fn provider_check_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: CHECK_SECRET_PROVIDER,
        message,
    }]
}

/// A panicked latest-version read's last word (MOD-179 M2-D2): the `tool_versions` failure the
/// Boxes section absorbs into its row, so the row is never left reading.
pub(super) fn tool_versions_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: TOOL_VERSIONS,
        message,
    }]
}

/// A panicked catalogue update's last word (MOD-117 M1 D12): the `update_component_catalogue`
/// failure that ends the Catalogue section's `busy`.
pub(super) fn catalogue_update_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: component_kind_settings::UPDATE_NAME,
        message,
    }]
}

/// What one component request's task does (MOD-117 M3 D10): its reply, or the store's error.
pub(super) type ComponentWork =
    Pin<Box<dyn Future<Output = Result<StoreReply, StoreError>> + Send>>;

/// A panicked component request's last word (MOD-117 M3 D10): the failure of
/// `component_host::REQUEST_NAMES[N]`, the request it served, so the view that asked is never
/// left waiting.
pub(super) fn component_failed<const N: usize>(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: crate::component_host::REQUEST_NAMES[N],
        message,
    }]
}

/// A panicked secret scope check's last word: the `check_secret_scope` failure that ends the
/// project row's `checking` (MOD-10 M4 D8).
pub(super) fn scope_check_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: CHECK_SECRET_SCOPE,
        message,
    }]
}

/// A panicked plan's or install's last word: the terminal frame that closes the section's pane.
pub(super) fn install_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Install(InstallFrame::Failed {
        message,
        manual: None,
    })]
}

/// A panicked login's last word: the terminal frame that returns the section to idle. Sent at the
/// `AuthStart`'s address: `run_auth` moves its stream to an `AuthChoose`'s in a local, not in
/// `Frames`, and the start's `seq` stays fresh for the whole flow because a choose is another
/// request kind.
pub(super) fn auth_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Auth(AuthFrame::Failed { message })]
}

/// A panicked chat's last words, as its transport failures end it: `Failed`, which clears a
/// pending start, then `Ended`, which tells an accepted session it is over so the tab stops
/// sending to a chat the runtime has already swept. `Cancelled`, because the last turn was cut.
/// Sent after the chat's run is closed `failed` (MOD-24 D4).
pub(super) fn chat_failed(message: String) -> Vec<StoreReply> {
    vec![
        StoreReply::Chat(ChatFrame::Failed { message }),
        StoreReply::Chat(ChatFrame::Ended {
            stop_reason: StopReason::Cancelled,
        }),
    ]
}

/// `task`, polled so that a panic inside it ends the request instead of the terminal (MOD-53).
///
/// Every task the runtime spawns goes through here. A panic used to be dropped twice over: tokio
/// kept it in a `JoinHandle` that [`sweep_finished`](AgentRuntime::sweep_finished) forgets
/// unread, so the flag the UI raised for the request (`probing`, a running install or login, a
/// chat's pending start) stayed set for the rest of the session; and the process hook
/// (`terminal::install_panic_hook`) ran first and gave the terminal back under a live event loop,
/// because nothing marked the panic as one the process survives.
///
/// So each poll runs inside [`contain`](htui_agent::excerpt::contain) and `catch_unwind`. On an
/// unwind the task is dropped, which runs whatever guards it still held (a `ChildGuard` kills its
/// child, a `ReprobeClaim` releases its row), the panic is logged, a fresh chat's run is closed
/// unless its session already closed it (MOD-24 D4, review L3), and `answer`, when the task owes
/// one, is sent. The reply goes out as soon as that close has answered, or after
/// [`PANICKED_CHAT_CLOSE`] at the latest (review L2), and not at the next sweep, because the
/// sweep only runs when another request arrives. Cancelling is untouched: an aborted task is
/// dropped at an await and never reaches the catch, so a superseded preview or a shutdown still
/// answers nothing.
///
/// A panic on a thread the task starts (a blocking thread, a spawned task, a provider thread) is
/// not caught here; it comes back to the task as an error, as it always did. It does not reach the
/// terminal either: every blocking thread and task `htui_agent` starts opens its own window
/// through [`htui_agent::contained`] (MOD-65), and a provider thread opens one in `run_providers`.
pub(super) async fn answering<F>(name: &'static str, task: F, answer: Option<Answer>)
where
    F: Future<Output = ()>,
{
    let mut task = Box::pin(task);
    let caught = std::future::poll_fn(|cx| {
        htui_agent::excerpt::contain(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.as_mut().poll(cx)))
        })
        .map_or_else(
            |payload| std::task::Poll::Ready(Err(payload)),
            |poll| poll.map(Ok),
        )
    })
    .await;
    // Before the answer: whatever the task still held is let go of first, so a request the answer
    // prompts finds the child reaped and the claim free.
    drop(task);
    let Err(payload) = caught else {
        return;
    };
    let message = format!("the {name} task panicked: {}", panic_text(payload.as_ref()));
    tracing::error!(task = name, %message, "a runtime task panicked; its request is answered as failed");
    if let Some(answer) = answer {
        answer.send(message).await;
    }
}

/// A panic payload as text: the `&str` or `String` `panic!` builds, else a placeholder.
pub(super) fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a non-text payload")
}
