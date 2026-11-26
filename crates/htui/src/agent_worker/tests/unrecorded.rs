//! A failed probe whose record fails too still answers with its own reason.

use super::super::unrecorded;

/// A failed probe whose record fails too answers with its own reason first.
#[test]
fn a_failed_probe_keeps_its_reason_when_the_record_fails() {
    let probe = "docker pull failed: no such image".to_owned();
    assert_eq!(
        unrecorded(Some(&probe), "the database is unreachable"),
        "docker pull failed: no such image \u{b7} the probe was not recorded: the \
                 database is unreachable"
    );
    assert_eq!(
        unrecorded(None, "the database is unreachable"),
        "the database is unreachable"
    );
}
