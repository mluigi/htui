//! Tests of `conformance`.
#![cfg(test)]

use super::{CASES, CaseHarness, Script, run_case};
use crate::driver::{AgentDriver, DriverCaps};
use crate::fake::{FAKE_AGENT_NAME, FakeDriver};
use htui_core::store::MemStore;

/// The in-crate binding, so the guard below needs no integration test to exist.
#[derive(Debug)]
struct FakeHarness;

impl CaseHarness for FakeHarness {
    fn driver(&self, script: Script) -> Box<dyn AgentDriver> {
        Box::new(FakeDriver::scripted(script))
    }

    fn caps(&self) -> DriverCaps {
        FakeDriver::full_caps()
    }
}

/// The fake reporting the capability profile `docs/ANA-4.md` §4.3 gives the CLI transport, so
/// the second arm of every capability gate is **run** and not merely compiled (plan D80, D91).
///
/// Not a fourth binding and not a case: it plays [`CASES`] through the same [`run_case`], and
/// its whole job is that the gate chooses the right column and the right column then holds.
/// The fake honours its own [`DriverCaps`] (`fake.rs` rule 6), so what it puts on the wire for
/// these three is the degradation the ANA describes rather than the script verbatim.
///
/// `crates/htui-agent/tests/extensibility.rs` makes the same run from the other direction and
/// is the stronger statement — its profile comes from a **registry row** it read back out of a
/// store, so nothing in this file chose it.
#[derive(Debug)]
struct DegradedHarness;

impl DegradedHarness {
    /// `full_caps` minus the three the CLI transport does not have. `permission_requests` and
    /// `edit_proposals` are §4.3's; `usage_mid_turn` is D91's.
    const fn profile() -> DriverCaps {
        DriverCaps {
            permission_requests: false,
            edit_proposals: false,
            usage_mid_turn: false,
            ..FakeDriver::full_caps()
        }
    }
}

impl CaseHarness for DegradedHarness {
    fn driver(&self, script: Script) -> Box<dyn AgentDriver> {
        Box::new(FakeDriver::new(FAKE_AGENT_NAME, Self::profile(), script))
    }

    fn caps(&self) -> DriverCaps {
        Self::profile()
    }
}

#[test]
fn case_names_are_unique() {
    let mut sorted = CASES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), CASES.len(), "case names are the suite's API");
}

#[tokio::test]
async fn run_case_accepts_every_name_in_cases() {
    // `run_case` panics on a name it does not know, which is the whole point of its `match`:
    // running the list through it is what keeps `CASES` and the dispatcher in step.
    for name in CASES {
        run_case(name, &FakeHarness, &MemStore::demo()).await;
    }
}

/// Every case again, over a transport missing three capabilities (plan D80, D91).
///
/// Every name here is already in [`CASES`] and stays there: what this asserts is that the arm
/// a missing capability selects is a *statement that holds*, not an escape hatch — a transport
/// that says it has no permission channel writes no permission row, a refusal its own policy
/// made still closes the call it settled, a write it can only report after the fact is still
/// one row per write, and a per-run cap still cancels a turn whose cost arrives on the message
/// that ends it.
#[tokio::test]
async fn a_transport_without_a_capability_takes_the_other_arm() {
    for name in CASES {
        run_case(name, &DegradedHarness, &MemStore::demo()).await;
    }
}
