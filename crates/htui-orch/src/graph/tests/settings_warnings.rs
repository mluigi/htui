//! The `settings_warnings` topic of `tests`.
#![cfg(test)]

use super::*;

/// CLEAN-11: a malformed document is first for its `(project, updated_at)` and not again; an
/// edit that is still malformed is news. Over a local set, so no other test is in it.
#[test]
fn a_decode_failure_is_first_once_per_project_and_edit() {
    let seen = std::sync::Mutex::default();
    let project = ProjectId::new();
    assert!(first_decode_failure(&seen, project, 1), "a new document");
    assert!(!first_decode_failure(&seen, project, 1), "the same one");
    assert!(first_decode_failure(&seen, project, 2), "an edit");
    assert!(first_decode_failure(&seen, ProjectId::new(), 1), "another");
    assert_eq!(
        seen.lock().expect("unpoisoned").len(),
        2,
        "one entry per project"
    );
}

/// A `tracing` writer into a shared buffer, for a case that asserts a line was logged.
#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    /// The captured lines that mention `needle`.
    fn lines_with(&self, needle: &str) -> Vec<String> {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| line.contains(needle))
            .map(str::to_owned)
            .collect()
    }
}

/// CLEAN-11 (CLEAN-9 review): every resolve of a project whose settings do not decode used to
/// warn. It warns once per `(project, updated_at)`, then at `debug`.
#[test]
fn a_malformed_project_settings_blob_warns_once_per_edit() {
    // Its own project id: the once-set is process-wide, and a shared id would make the
    // outcome depend on test order.
    let mut project = demo_data().projects.remove(0);
    project.id = ProjectId::new();
    project.settings = json!([1]);
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    {
        let _guard = tracing::subscriber::set_default(subscriber);
        project_settings(&project);
        project_settings(&project);
        project.updated_at += chrono::Duration::seconds(1);
        project_settings(&project);
    }

    let warned = logs.lines_with("its non-cap keys read as defaults");
    assert_eq!(warned.len(), 2, "once per edit: {warned:?}");
    assert!(
        warned.iter().all(|line| line.contains(" WARN ")),
        "{warned:?}"
    );
    let again = logs.lines_with("still does not fully decode");
    assert_eq!(again.len(), 1, "the repeat: {again:?}");
    assert!(again[0].contains(" DEBUG "), "{again:?}");
}
