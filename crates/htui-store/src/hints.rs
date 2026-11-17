//! Hints that another writer moved a run's rows (MOD-43 M2, plan P1, P2).
//!
//! `0047_run_hints.sql` makes every write to a run's rows send a short notification on
//! [`HINT_CHANNEL`]. A [`HintListener`] receives them on a connection of its own, and [`listen`]
//! is the task that keeps one alive and forwards what it hears. A hint carries addresses only,
//! never data: the hearer re-reads, so a hint lost to a dropped connection costs nothing the
//! poll would not repair, and [`Heard::Listening`] after every (re)connect tells the hearer to
//! catch up.

use std::time::Duration;

use htui_core::model::{ItemId, RunId, StepId};
use htui_core::store::Result;
use sqlx::postgres::{PgListener, PgPoolOptions};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::error::map_sqlx;
use crate::pg::{CONNECT_TIMEOUT, PgStore};

/// The `LISTEN` channel `0047_run_hints.sql`'s triggers notify on.
pub const HINT_CHANNEL: &str = "htui_hint";

/// How long [`listen`] waits after a failed connect or receive before it connects again.
pub const HINT_RETRY: Duration = Duration::from_secs(5);

/// One notification on [`HINT_CHANNEL`], parsed.
///
/// `item` is `None` for a free-standing chat run, whose `run.item_id` is `NULL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// Rows of `session_event` landed for `step` (payload `e <item> <run> <step>`), one hint per
    /// step a statement inserted rows for.
    Events {
        /// The run's item, `None` for a free-standing chat.
        item: Option<ItemId>,
        /// The step's run.
        run: RunId,
        /// The step the rows belong to.
        step: StepId,
    },
    /// A row of `run`, `run_step`, `step_permission`, `run_command` or `follow_up_window` of
    /// `run` was inserted or updated (payload `r <item> <run>`).
    Rows {
        /// The run's item, `None` for a free-standing chat.
        item: Option<ItemId>,
        /// The run whose rows moved.
        run: RunId,
    },
}

impl Hint {
    /// Parses a payload of exactly `0047_run_hints.sql`'s grammar: the kind letter `e` or `r`,
    /// then three or two space-separated UUIDs, where only the item may be `-` (no item). Anything
    /// else is `None`.
    #[must_use]
    pub fn parse(payload: &str) -> Option<Self> {
        let mut fields = payload.split(' ');
        let kind = fields.next()?;
        let item = match fields.next()? {
            "-" => None,
            item => Some(ItemId::from_uuid(uuid(item)?)),
        };
        let run = RunId::from_uuid(uuid(fields.next()?)?);
        let hint = match kind {
            "e" => Self::Events {
                item,
                run,
                step: StepId::from_uuid(uuid(fields.next()?)?),
            },
            "r" => Self::Rows { item, run },
            _ => return None,
        };
        fields.next().is_none().then_some(hint)
    }
}

/// One UUID field, in the hyphenated form `uuid::text` writes.
fn uuid(field: &str) -> Option<Uuid> {
    Uuid::try_parse(field).ok()
}

/// What [`HintListener::next`] and [`listen`] report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// The listener is (again) listening. Hints sent while it was not are lost, so the hearer
    /// re-reads whatever it follows.
    Listening,
    /// One hint.
    Hint(Hint),
    /// The listener lost its connection and could not get one back: the sentence says why.
    /// [`listen`] tries again after [`HINT_RETRY`].
    Lost(String),
}

/// A `LISTEN` on [`HINT_CHANNEL`] over a dedicated connection.
///
/// The connection comes from a pool of its own, of at most one connection, so the store's pool
/// is never touched: a TUI holds its pool's connections plus this one.
#[derive(Debug)]
pub struct HintListener {
    listener: PgListener,
}

impl HintListener {
    /// Connects to `store`'s server with `store`'s options and listens on [`HINT_CHANNEL`].
    ///
    /// # Errors
    ///
    /// The connect's or the `LISTEN`'s error, mapped as every store error is.
    pub async fn connect(store: &PgStore) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .min_connections(0)
            .max_lifetime(None)
            .idle_timeout(None)
            .acquire_timeout(CONNECT_TIMEOUT)
            .connect_lazy_with((*store.pool().connect_options()).clone());
        let mut listener = PgListener::connect_with(&pool).await.map_err(map_sqlx)?;
        listener.listen(HINT_CHANNEL).await.map_err(map_sqlx)?;
        Ok(Self { listener })
    }

    /// Waits for the next hint.
    ///
    /// A payload that does not parse is logged at `debug` and skipped. A lost connection that
    /// was re-established, `LISTEN` included, answers [`Heard::Listening`]: hints sent in between
    /// are lost.
    ///
    /// # Errors
    ///
    /// When the connection is lost and no new one could be made, or the server answers an error.
    pub async fn next(&mut self) -> Result<Heard> {
        loop {
            match self.listener.try_recv().await.map_err(map_sqlx)? {
                None => return Ok(Heard::Listening),
                Some(notification) => match Hint::parse(notification.payload()) {
                    Some(hint) => return Ok(Heard::Hint(hint)),
                    None => tracing::debug!(
                        payload = notification.payload(),
                        "hints: a payload that does not parse is skipped"
                    ),
                },
            }
        }
    }
}

/// The listener task: connects, sends [`Heard::Listening`], then forwards every
/// [`HintListener::next`].
///
/// On an error it sends [`Heard::Lost`], waits [`HINT_RETRY`] and connects again, so it never
/// ends on its own. It ends when `tx`'s receiver is dropped.
pub async fn listen(store: PgStore, tx: mpsc::UnboundedSender<Heard>) {
    loop {
        let error = match HintListener::connect(&store).await {
            Ok(mut listener) => {
                if tx.send(Heard::Listening).is_err() {
                    return;
                }
                loop {
                    let heard = tokio::select! {
                        heard = listener.next() => heard,
                        () = tx.closed() => return,
                    };
                    match heard {
                        Ok(heard) => {
                            if tx.send(heard).is_err() {
                                return;
                            }
                        }
                        Err(error) => break error,
                    }
                }
            }
            Err(error) => error,
        };
        if tx
            .send(Heard::Lost(format!(
                "the hint listener is not listening: {error}"
            )))
            .is_err()
        {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep(HINT_RETRY) => {}
            () = tx.closed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "0190a5c4-1111-7000-8000-000000000001";
    const RUN: &str = "0190a5c4-2222-7000-8000-000000000002";
    const STEP: &str = "0190a5c4-3333-7000-8000-000000000003";

    fn item() -> ItemId {
        ItemId::from_uuid(Uuid::parse_str(ITEM).unwrap())
    }
    fn run() -> RunId {
        RunId::from_uuid(Uuid::parse_str(RUN).unwrap())
    }
    fn step() -> StepId {
        StepId::from_uuid(Uuid::parse_str(STEP).unwrap())
    }

    #[test]
    fn both_kinds_parse() {
        assert_eq!(
            Hint::parse(&format!("e {ITEM} {RUN} {STEP}")),
            Some(Hint::Events {
                item: Some(item()),
                run: run(),
                step: step()
            })
        );
        assert_eq!(
            Hint::parse(&format!("r {ITEM} {RUN}")),
            Some(Hint::Rows {
                item: Some(item()),
                run: run()
            })
        );
    }

    #[test]
    fn a_dash_is_no_item_for_both_kinds() {
        assert_eq!(
            Hint::parse(&format!("e - {RUN} {STEP}")),
            Some(Hint::Events {
                item: None,
                run: run(),
                step: step()
            })
        );
        assert_eq!(
            Hint::parse(&format!("r - {RUN}")),
            Some(Hint::Rows {
                item: None,
                run: run()
            })
        );
    }

    #[test]
    fn anything_outside_the_grammar_is_none() {
        for payload in [
            String::new(),
            format!("x {ITEM} {RUN}"),
            format!("E {ITEM} {RUN} {STEP}"),
            format!("e {ITEM} {RUN}"),
            format!("e {ITEM} {RUN} {STEP} {STEP}"),
            format!("r {ITEM}"),
            format!("r {ITEM} {RUN} {STEP}"),
            format!("r {ITEM} {RUN} "),
            format!("r  {ITEM} {RUN}"),
            format!("r nope {RUN}"),
            format!("r {ITEM} 12345"),
            format!("e {ITEM} {RUN} nope"),
            format!("r {ITEM} -"),
            format!("e {ITEM} - {STEP}"),
            format!("e {ITEM} {RUN} -"),
            "e - - -".to_owned(),
        ] {
            assert_eq!(Hint::parse(&payload), None, "{payload:?}");
        }
    }
}
