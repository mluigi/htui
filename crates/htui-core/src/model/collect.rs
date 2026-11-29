//! MOD-132 M2 (P5): bringing a driven run's work home from its target.
//!
//! A **driven** run ([`Run::is_driven`](crate::model::Run::is_driven)) works in a push-disabled
//! clone of each repo of its scope on its target. Its `prepare` stage seeds each clone and writes
//! one [`RunCollect`] row per repo ([`NewRunCollect`]); after its last node the run parks at its
//! `collect` stage, every row `waiting`. A person's collect request moves the rows to `requested`
//! (with a [`CollectConsent`] where one was asked for), and the driving box settles each one
//! ([`CollectSettle`]). The run ends `done` only when every row is home
//! ([`CollectState::is_home`]).
//!
//! `run_collect` is a Postgres table (`0043_run_collect.sql`) and is not mirrored: its reads and
//! writes are on [`WriteStore`](crate::store::WriteStore), not
//! [`ReadStore`](crate::store::ReadStore).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{RepoId, RunId, UserId};

str_enum!(
    /// `run_collect.state` (MOD-132 M2 P5; `chk_run_collect_state`), in the order a row moves.
    CollectState {
        /// Seeded at prepare; the run has not reached its `collect` stage yet.
        Prepared => "prepared",
        /// The run is parked at `collect`; nothing was asked for yet.
        Waiting => "waiting",
        /// A person asked for the collect; the driving box has not run it yet.
        Requested => "requested",
        /// Nothing moved: the person must consent to `tip` (and `config_paths`) first.
        NeedsConsent => "needs_consent",
        /// The collect was refused for `refusal`; it can be asked for again.
        Refused => "refused",
        /// The local branch holds `tip`.
        Collected => "collected",
        /// The run branch never moved from the base: there was nothing to collect.
        Nothing => "nothing",
    }
);

impl CollectState {
    /// Whether this repo's work is home: [`Self::Collected`] or [`Self::Nothing`]. A run ends
    /// `done` only when every row of it is.
    #[must_use]
    pub const fn is_home(self) -> bool {
        matches!(self, Self::Collected | Self::Nothing)
    }

    /// Whether a collect request moves a row in this state to [`Self::Requested`]:
    /// [`Self::Waiting`], [`Self::NeedsConsent`] or [`Self::Refused`].
    #[must_use]
    pub const fn is_requestable(self) -> bool {
        matches!(self, Self::Waiting | Self::NeedsConsent | Self::Refused)
    }
}

/// A person's consent to one repo's collect, stored in `run_collect.consent` (`JSONB`) until the
/// collect settles. Field for field the orchestrator's `target::collect::Consent`; a consent that
/// does not match the outcome found at collect time is ignored there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectConsent {
    /// The tip consented to.
    pub tip: String,
    /// The local branch's tip when the person was asked; `None` when the branch did not exist.
    #[serde(default)]
    pub from: Option<String>,
    /// The local branch may be rewritten.
    #[serde(default)]
    pub force: bool,
    /// The host-executing paths consented to.
    #[serde(default)]
    pub config_paths: Vec<String>,
}

impl CollectConsent {
    /// MOD-132 M3 P1: the consent that answers `row` as it asks, built from what the collect
    /// found: its tip, from the local tip it was asked over, forcing exactly when it rewrites,
    /// naming its host-executing paths. `None` unless `row` is `needs_consent` with a tip.
    #[must_use]
    pub fn asked(row: &RunCollect) -> Option<Self> {
        if row.state != CollectState::NeedsConsent {
            return None;
        }
        Some(Self {
            tip: row.tip.clone()?,
            // R1 F3: a row settled before 0045 has no `local_tip`; its rewrite's origin is the
            // same tip (M2 writes `rewritten_from = local.filter(rewritten)`).
            from: row.local_tip.clone().or_else(|| row.rewritten_from.clone()),
            force: row.rewritten_from.is_some(),
            config_paths: row.config_paths.clone(),
        })
    }
}

/// A row of `run_collect` (MOD-132 M2 P5): one driven run's collect of one repo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCollect {
    /// `run_collect.run_id`.
    pub run_id: RunId,
    /// `run_collect.repo_id`.
    pub repo_id: RepoId,
    /// `run_collect.target_dir`: the clone's directory, relative to the target's run root
    /// (`htui-runs/<run>/<repo>`).
    pub target_dir: String,
    /// `run_collect.run_branch`: the clone's run branch (`htui/run/<run>`).
    pub run_branch: String,
    /// `run_collect.base`: the commit the clone was seeded at (40 lowercase hex).
    pub base: String,
    /// `run_collect.local_branch`: the branch the collect moves on this box.
    pub local_branch: String,
    /// `run_collect.state`.
    pub state: CollectState,
    /// `run_collect.tip`: the collected tip, or the tip to consent to; set exactly on
    /// `collected` and `needs_consent`.
    pub tip: Option<String>,
    /// `run_collect.rewritten_from`: on `needs_consent`, the local tip a rewrite would drop.
    pub rewritten_from: Option<String>,
    /// `run_collect.local_tip` (MOD-132 M3 P1): on `needs_consent`, the local branch's tip when
    /// the consent was asked; `None` when the branch did not exist. A consent must name it
    /// ([`CollectConsent::asked`]).
    pub local_tip: Option<String>,
    /// `run_collect.config_paths`: on `needs_consent`, the host-executing paths to consent to.
    pub config_paths: Vec<String>,
    /// `run_collect.refusal`: the sentence, `Some` exactly when `state` is `refused`.
    pub refusal: Option<String>,
    /// `run_collect.consent`: the request's consent, until the collect settles.
    pub consent: Option<CollectConsent>,
    /// `run_collect.requested_by`: who asked last.
    pub requested_by: Option<UserId>,
    /// `run_collect.requested_at`: when they asked last.
    pub requested_at: Option<DateTime<Utc>>,
    /// `run_collect.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// What [`WriteStore::record_prepared`](crate::store::WriteStore::record_prepared) inserts: a
/// `prepared` row with the seed's facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRunCollect {
    /// `run_collect.run_id`.
    pub run_id: RunId,
    /// `run_collect.repo_id`.
    pub repo_id: RepoId,
    /// `run_collect.target_dir`.
    pub target_dir: String,
    /// `run_collect.run_branch`.
    pub run_branch: String,
    /// `run_collect.base`: 40 lowercase hex.
    pub base: String,
    /// `run_collect.local_branch`.
    pub local_branch: String,
}

impl NewRunCollect {
    /// Why both stores refuse this row before writing it, or `None`: a blank `target_dir`,
    /// `run_branch` or `local_branch`, or a `base` that is not 40 lowercase hex
    /// (`chk_run_collect_base`).
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        for (column, value) in [
            ("target_dir", &self.target_dir),
            ("run_branch", &self.run_branch),
            ("local_branch", &self.local_branch),
        ] {
            if value.trim().is_empty() {
                return Some(collect_column_is_blank(column));
            }
        }
        (!is_commit_hash(&self.base)).then(|| collect_hash_refused("base", &self.base))
    }
}

/// What one repo's collect answered, written by
/// [`WriteStore::settle_collect`](crate::store::WriteStore::settle_collect) over a `requested`
/// row. Each variant overwrites every outcome fact of the row and clears its consent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CollectSettle {
    /// The local branch holds `tip`: `collected`.
    Collected {
        /// The collected tip.
        tip: String,
    },
    /// The run branch is still at the base: `nothing`.
    Nothing,
    /// Nothing moved; the person must consent: `needs_consent`.
    NeedsConsent {
        /// The tip to consent to.
        tip: String,
        /// The local tip a rewrite would drop.
        rewritten_from: Option<String>,
        /// The local branch's tip when asked; `None` when the branch did not exist.
        local_tip: Option<String>,
        /// The changed host-executing paths.
        config_paths: Vec<String>,
    },
    /// The collect was refused: `refused`, with the sentence.
    Refused {
        /// Why, naming the repo; never blank.
        reason: String,
    },
}

impl CollectSettle {
    /// The state this outcome writes.
    #[must_use]
    pub const fn state(&self) -> CollectState {
        match self {
            Self::Collected { .. } => CollectState::Collected,
            Self::Nothing => CollectState::Nothing,
            Self::NeedsConsent { .. } => CollectState::NeedsConsent,
            Self::Refused { .. } => CollectState::Refused,
        }
    }

    /// Why both stores refuse this outcome before writing it, or `None`: a blank reason
    /// (`chk_run_collect_refusal` holds a `refused` row to one), or a tip, `rewritten_from` or
    /// `local_tip` that is not 40 lowercase hex (`chk_run_collect_local_tip`).
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        match self {
            Self::Nothing => None,
            Self::Collected { tip } => {
                (!is_commit_hash(tip)).then(|| collect_hash_refused("tip", tip))
            }
            Self::NeedsConsent {
                tip,
                rewritten_from,
                local_tip,
                ..
            } => {
                if !is_commit_hash(tip) {
                    return Some(collect_hash_refused("tip", tip));
                }
                [("rewritten_from", rewritten_from), ("local_tip", local_tip)]
                    .into_iter()
                    .find_map(|(column, hash)| {
                        hash.as_deref()
                            .filter(|hash| !is_commit_hash(hash))
                            .map(|hash| collect_hash_refused(column, hash))
                    })
            }
            Self::Refused { reason } => reason
                .trim()
                .is_empty()
                .then(|| collect_column_is_blank("refusal")),
        }
    }
}

/// What [`WriteStore::request_collect`](crate::store::WriteStore::request_collect) did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestCollect {
    /// This many rows moved to `requested`.
    Requested(usize),
    /// The run is not `awaiting_approval`; nothing was written.
    RunNotWaiting,
    /// The run is waiting, but no row of it is `waiting`, `needs_consent` or `refused`.
    NothingToCollect,
}

/// The `project.settings` key [`collect_confirm_paths`] reads.
pub const COLLECT_CONFIRM_PATHS: &str = "collect_confirm_paths";

/// MOD-132 M2 P5: the project's extra host-executing paths a collect asks consent for, read
/// **strictly and on its own** out of a `project.settings` document (as
/// [`IntegrateMode::project_default`](crate::model::IntegrateMode::project_default) reads
/// `integrate`), so a bad value never resets the other keys. Absent or `null` (and a document that
/// is not an object) is empty; an array of strings is that list, in order.
///
/// The writer is the settings registry's
/// [`SettingKey::CollectConfirmPaths`](crate::prompt::SettingKey::CollectConfirmPaths) (MOD-44 M3
/// P44, `Settings › Prompt`), whose [`validate`](crate::prompt::validate) accepts a subset of what
/// this reads, so nothing written there is refused here.
///
/// # Errors
/// The sentence for anything else: a value that is not an array, or an array holding a
/// non-string.
pub fn collect_confirm_paths(settings: &Value) -> Result<Vec<String>, String> {
    match settings.get(COLLECT_CONFIRM_PATHS) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(path) => Ok(path.clone()),
                other => Err(confirm_paths_refused(other)),
            })
            .collect(),
        Some(other) => Err(confirm_paths_refused(other)),
    }
}

/// The sentence for an unreadable `collect_confirm_paths` value.
fn confirm_paths_refused(value: &Value) -> String {
    format!(
        "the project setting `{COLLECT_CONFIRM_PATHS}` must be a list of paths, and holds `{value}`"
    )
}

/// The sentence for a blank `run_collect` column.
#[must_use]
pub fn collect_column_is_blank(column: &str) -> String {
    format!("run_collect.{column} may not be blank")
}

/// The sentence for a `run_collect` hash column that is not 40 lowercase hex.
#[must_use]
pub fn collect_hash_refused(column: &str, value: &str) -> String {
    format!("run_collect.{column} `{value}` is not a 40-character lowercase hex commit hash")
}

/// Whether `text` is 40 lowercase hex digits (a SHA-1 commit hash as git prints it).
fn is_commit_hash(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use chrono::{DateTime, Utc};

    use super::{
        CollectConsent, CollectSettle, CollectState, NewRunCollect, RunCollect,
        collect_confirm_paths,
    };
    use crate::model::{RepoId, RunId};

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
    const LOCAL: &str = "89abcdef0123456789abcdef0123456789abcdef";

    /// MOD-132 M3 P1: the consent that answers a `needs_consent` row is its tip, from its local
    /// tip, forcing exactly when it rewrites, naming its paths; no other state asks one.
    #[test]
    fn asked_answers_only_a_needs_consent_row() {
        let row = RunCollect {
            run_id: RunId::new(),
            repo_id: RepoId::new(),
            target_dir: "htui-runs/r/x".to_owned(),
            run_branch: "htui/run/r".to_owned(),
            base: HASH.to_owned(),
            local_branch: "htui/item/MOD-1".to_owned(),
            state: CollectState::NeedsConsent,
            tip: Some(HASH.to_owned()),
            rewritten_from: None,
            local_tip: Some(LOCAL.to_owned()),
            config_paths: vec![".envrc".to_owned()],
            refusal: None,
            consent: None,
            requested_by: None,
            requested_at: None,
            updated_at: DateTime::<Utc>::default(),
        };
        assert_eq!(
            CollectConsent::asked(&row),
            Some(CollectConsent {
                tip: HASH.to_owned(),
                from: Some(LOCAL.to_owned()),
                force: false,
                config_paths: vec![".envrc".to_owned()],
            }),
            "a path over an existing branch: from its local tip, no force"
        );
        let rewrite = RunCollect {
            rewritten_from: Some(LOCAL.to_owned()),
            config_paths: Vec::new(),
            ..row.clone()
        };
        assert_eq!(
            CollectConsent::asked(&rewrite),
            Some(CollectConsent {
                tip: HASH.to_owned(),
                from: Some(LOCAL.to_owned()),
                force: true,
                config_paths: Vec::new(),
            }),
            "a rewrite forces"
        );
        let pre_0045 = RunCollect {
            local_tip: None,
            ..rewrite.clone()
        };
        assert_eq!(
            CollectConsent::asked(&pre_0045),
            Some(CollectConsent {
                tip: HASH.to_owned(),
                from: Some(LOCAL.to_owned()),
                force: true,
                config_paths: Vec::new(),
            }),
            "a row written before `local_tip` existed (0045) asks from its rewrite's origin"
        );
        let created = RunCollect {
            local_tip: None,
            ..row.clone()
        };
        assert_eq!(
            CollectConsent::asked(&created).map(|consent| consent.from),
            Some(None),
            "no branch yet: from none"
        );
        for &state in CollectState::ALL {
            if state != CollectState::NeedsConsent {
                assert_eq!(
                    CollectConsent::asked(&RunCollect {
                        state,
                        ..row.clone()
                    }),
                    None,
                    "{state:?} asks no consent"
                );
            }
        }
    }

    /// P5: every state's text round-trips through `FromStr`, and the two home states are the only
    /// home ones; the three requestable states are the only requestable ones.
    #[test]
    fn collect_state_round_trips_and_classifies() {
        assert_eq!(
            CollectState::ALL
                .iter()
                .map(|state| state.as_str())
                .collect::<Vec<_>>(),
            [
                "prepared",
                "waiting",
                "requested",
                "needs_consent",
                "refused",
                "collected",
                "nothing"
            ],
            "the CHECK order"
        );
        for &state in CollectState::ALL {
            assert_eq!(state.as_str().parse::<CollectState>(), Ok(state));
            assert_eq!(
                serde_json::to_value(state).expect("serialises"),
                json!(state.as_str())
            );
        }
        assert!("done".parse::<CollectState>().is_err());
        let home: Vec<_> = CollectState::ALL
            .iter()
            .filter(|state| state.is_home())
            .collect();
        assert_eq!(home, [&CollectState::Collected, &CollectState::Nothing]);
        let requestable: Vec<_> = CollectState::ALL
            .iter()
            .filter(|state| state.is_requestable())
            .collect();
        assert_eq!(
            requestable,
            [
                &CollectState::Waiting,
                &CollectState::NeedsConsent,
                &CollectState::Refused
            ]
        );
    }

    /// P5: absent and `null` are empty, a list of strings is that list, anything else a sentence.
    #[test]
    fn collect_confirm_paths_reads_its_key_strictly() {
        assert_eq!(collect_confirm_paths(&json!({})), Ok(Vec::new()), "absent");
        assert_eq!(
            collect_confirm_paths(&json!({ "collect_confirm_paths": null })),
            Ok(Vec::new()),
            "null"
        );
        assert_eq!(
            collect_confirm_paths(&json!(null)),
            Ok(Vec::new()),
            "no object"
        );
        assert_eq!(
            collect_confirm_paths(&json!({ "collect_confirm_paths": [".envrc", "tools/x.sh"] })),
            Ok(vec![".envrc".to_owned(), "tools/x.sh".to_owned()]),
            "a list"
        );
        let number = collect_confirm_paths(&json!({ "collect_confirm_paths": 3 }))
            .expect_err("a number is refused");
        assert!(
            number.contains("collect_confirm_paths") && number.contains('3'),
            "{number}"
        );
        let mixed = collect_confirm_paths(&json!({ "collect_confirm_paths": [".envrc", 4] }))
            .expect_err("a list holding a number is refused");
        assert!(
            mixed.contains("collect_confirm_paths") && mixed.contains('4'),
            "{mixed}"
        );
    }

    /// P5: the shape both stores refuse before writing.
    #[test]
    fn refusals_hold_the_check_shapes() {
        let row = NewRunCollect {
            run_id: RunId::new(),
            repo_id: RepoId::new(),
            target_dir: "htui-runs/r/x".to_owned(),
            run_branch: "htui/run/r".to_owned(),
            base: HASH.to_owned(),
            local_branch: "htui/item/MOD-1".to_owned(),
        };
        assert_eq!(row.refusal(), None);
        assert!(
            NewRunCollect {
                base: HASH.to_uppercase(),
                ..row.clone()
            }
            .refusal()
            .is_some()
        );
        assert!(
            NewRunCollect {
                local_branch: " ".to_owned(),
                ..row
            }
            .refusal()
            .is_some()
        );
        assert_eq!(CollectSettle::Nothing.refusal(), None);
        assert_eq!(
            CollectSettle::Collected {
                tip: HASH.to_owned()
            }
            .refusal(),
            None
        );
        assert!(
            CollectSettle::Collected {
                tip: "abc".to_owned()
            }
            .refusal()
            .is_some()
        );
        assert!(
            CollectSettle::NeedsConsent {
                tip: HASH.to_owned(),
                rewritten_from: Some("x".to_owned()),
                local_tip: Some(LOCAL.to_owned()),
                config_paths: Vec::new(),
            }
            .refusal()
            .is_some()
        );
        assert!(
            CollectSettle::NeedsConsent {
                tip: HASH.to_owned(),
                rewritten_from: None,
                local_tip: Some("abc".to_owned()),
                config_paths: Vec::new(),
            }
            .refusal()
            .is_some_and(|refusal| refusal.contains("local_tip")),
            "a local tip that is no hash"
        );
        assert_eq!(
            CollectSettle::NeedsConsent {
                tip: HASH.to_owned(),
                rewritten_from: Some(LOCAL.to_owned()),
                local_tip: Some(LOCAL.to_owned()),
                config_paths: Vec::new(),
            }
            .refusal(),
            None
        );
        assert!(
            CollectSettle::Refused {
                reason: String::new()
            }
            .refusal()
            .is_some()
        );
        assert_eq!(
            CollectSettle::Refused {
                reason: "unreachable".to_owned()
            }
            .state(),
            CollectState::Refused
        );
    }
}
