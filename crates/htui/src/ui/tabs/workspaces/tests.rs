//! Tests of `workspaces`.
#![cfg(test)]

use htui_core::fixtures::ids;
use htui_core::model::Scope;
use htui_core::store::MemStore;

use super::*;
use crate::app::{Emit, TopBarState};
use crate::keys::{KeyChord, Keys};
use crate::store_worker::Origin;
use crate::testkit::SectionBench;
use crate::ui::shell::TabLoc;

/// `requests` as [`Bench::sent`] writes them.
fn want(requests: &[StoreRequest]) -> String {
    format!("{requests:?}")
}

/// What a [`Ctx`] borrows, owned: the demo's Graphics open.
struct Bench {
    scope: Scope,
    top_bar: TopBarState,
    keys: Keys,
    theme: Theme,
    emit: Emit,
}

impl Bench {
    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &[],
            &self.top_bar,
            &self.keys,
            &self.theme,
            Origin::Tab(WorkspacesTab::ID),
            &self.emit,
        )
    }

    fn key(&self, tab: &mut WorkspacesTab, chord: &str) {
        let parsed = KeyChord::parse(chord).expect("a chord");
        let _ = tab.on_key(parsed.to_event(), &mut self.ctx());
    }

    /// The requests sent since the last drain, as their `Debug` (`StoreRequest` has no
    /// `PartialEq`).
    fn sent(&self) -> String {
        format!("{:?}", self.requests())
    }

    fn requests(&self) -> Vec<StoreRequest> {
        self.emit
            .take()
            .into_iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }
}

/// The tab over the demo's workspaces, the cursor landed on Graphics' group.
async fn listed() -> (Bench, WorkspacesTab) {
    let workspaces = MemStore::demo().workspaces().await.expect("a memory read");
    let bench = Bench {
        scope: Scope::from_workspace(&workspaces[0]),
        top_bar: TopBarState::default(),
        keys: Keys::compiled().clone(),
        theme: Theme::default(),
        emit: Emit::default(),
    };
    let mut tab = WorkspacesTab::new().with_home(None);
    tab.on_reply(&StoreReply::Workspaces(workspaces), &mut bench.ctx());
    let _ = bench.emit.take();
    assert_eq!(tab.cursor, Some(Entry::Workspace(ids::WORKSPACE_GRAPHICS)));
    (bench, tab)
}

/// MOD-117 M2 D13 / MOD-118 M1: `l`/`h` cycle the detail's sub-tabs on the group, the
/// `overview` and a project row alike, and the stack follows.
#[tokio::test]
async fn l_and_h_switch_sub_tabs_on_any_row() {
    let (bench, mut tab) = listed().await;
    // Graphics' group, its `overview` row, then its one project.
    for row in 0..3 {
        assert_eq!(tab.subtab, SubTab::Overview);
        assert_eq!(tab.key_stack(), Some(views::WORKSPACES_BROWSE));
        bench.key(&mut tab, "l");
        assert_eq!(tab.subtab, SubTab::Components, "{:?}", tab.cursor);
        assert_eq!(tab.key_stack(), Some(views::WORKSPACES_COMPONENTS));
        bench.key(&mut tab, "l");
        assert_eq!(tab.subtab, SubTab::Requirements, "{:?}", tab.cursor);
        bench.key(&mut tab, "l");
        assert_eq!(tab.subtab, SubTab::Overview, "{:?}", tab.cursor);
        bench.key(&mut tab, "h");
        assert_eq!(tab.subtab, SubTab::Requirements, "{:?}", tab.cursor);
        bench.key(&mut tab, "[");
        assert_eq!(tab.subtab, SubTab::Components, "{:?}", tab.cursor);
        bench.key(&mut tab, "]");
        assert_eq!(tab.subtab, SubTab::Requirements, "{:?}", tab.cursor);
        bench.key(&mut tab, "]");
        assert_eq!(tab.subtab, SubTab::Overview, "{:?}", tab.cursor);
        if row < 2 {
            bench.key(&mut tab, "j");
        }
    }
    assert!(
        matches!(tab.cursor, Some(Entry::Project(..))),
        "{:?}",
        tab.cursor
    );
}

/// MOD-117 M2 D13: a switch to the components sub-tab reads them once: a second switch while
/// the read is out, or a move inside the same workspace once it landed, asks nothing more; a
/// move onto another workspace does.
#[tokio::test]
async fn switching_to_components_reads_once() {
    let (bench, mut tab) = listed().await;
    bench.key(&mut tab, "l");
    // MOD-117 M3 D13: the instance states beside the rows.
    assert_eq!(
        bench.sent(),
        want(&[
            StoreRequest::WorkspaceComponents(ids::WORKSPACE_GRAPHICS),
            StoreRequest::ComponentStatus(ids::WORKSPACE_GRAPHICS),
        ])
    );
    bench.key(&mut tab, "h");
    bench.key(&mut tab, "l");
    assert!(bench.requests().is_empty(), "one read in flight");
    let store = MemStore::demo();
    let set = {
        use htui_core::store::ComponentStore as _;
        store
            .workspace_components(ids::WORKSPACE_GRAPHICS)
            .await
            .expect("a memory read")
    };
    let read = crate::components::ComponentsRead {
        set,
        folder: None,
        files: crate::components::FilesOutcome::NoFolder(None),
    };
    tab.on_reply(
        &StoreReply::WorkspaceComponents(Box::new(read)),
        &mut bench.ctx(),
    );
    assert!(bench.requests().is_empty(), "held: nothing more to read");
    bench.key(&mut tab, "j");
    assert!(
        !bench
            .requests()
            .iter()
            .any(|request| matches!(request, StoreRequest::WorkspaceComponents(_))),
        "the same workspace"
    );
    for _ in 0..3 {
        bench.key(&mut tab, "j");
    }
    assert!(
        bench.requests().iter().any(|request| matches!(
            request,
            StoreRequest::WorkspaceComponents(id) if *id == ids::WORKSPACE_PLATFORM
        )),
        "{:?}",
        tab.cursor
    );
}

/// MOD-117 M3: Graphics' instance states, nothing running.
fn graphics_status() -> StoreReply {
    StoreReply::ComponentStatus(Box::new(crate::component_host::StatusRead {
        workspace: ids::WORKSPACE_GRAPHICS,
        states: Vec::new(),
        orphans: Vec::new(),
        docker: None,
    }))
}

/// MOD-117 M3: Graphics' components, as the store reads them.
async fn graphics_components() -> StoreReply {
    use htui_core::store::ComponentStore as _;

    let set = MemStore::demo()
        .workspace_components(ids::WORKSPACE_GRAPHICS)
        .await
        .expect("a memory read");
    StoreReply::WorkspaceComponents(Box::new(crate::components::ComponentsRead {
        set,
        folder: None,
        files: crate::components::FilesOutcome::NoFolder(None),
    }))
}

/// The `ComponentStatus` requests among those sent since the last drain.
fn status_reads(bench: &Bench) -> usize {
    bench
        .requests()
        .iter()
        .filter(|request| matches!(request, StoreRequest::ComponentStatus(_)))
        .count()
}

/// MOD-117 M3 D13: the instance states are read again every fifth refresh while the
/// components sub-tab is shown, and never on another sub-tab.
#[tokio::test]
async fn status_is_read_every_fifth_refresh_on_the_components_sub_tab_only() {
    let (bench, mut tab) = listed().await;
    for _ in 0..10 {
        tab.on_refresh(&mut bench.ctx());
    }
    assert_eq!(status_reads(&bench), 0, "the overview reads no state");
    bench.key(&mut tab, "l");
    assert_eq!(status_reads(&bench), 1);
    tab.on_reply(&graphics_status(), &mut bench.ctx());
    for round in 0..2 {
        for _ in 0..4 {
            tab.on_refresh(&mut bench.ctx());
        }
        assert_eq!(status_reads(&bench), 0, "round {round}");
        tab.on_refresh(&mut bench.ctx());
        assert_eq!(
            bench.sent(),
            want(&[StoreRequest::ComponentStatus(ids::WORKSPACE_GRAPHICS)]),
            "round {round}"
        );
        tab.on_reply(&graphics_status(), &mut bench.ctx());
    }
    // An unanswered read is not asked again on top of itself.
    for _ in 0..10 {
        tab.on_refresh(&mut bench.ctx());
    }
    assert_eq!(status_reads(&bench), 1);
    tab.on_reply(&graphics_status(), &mut bench.ctx());
    let _ = bench.requests();
    bench.key(&mut tab, "l");
    for _ in 0..10 {
        tab.on_refresh(&mut bench.ctx());
    }
    assert_eq!(
        status_reads(&bench),
        0,
        "the requirements sub-tab reads no state"
    );
}

/// MOD-117 M3 D13: entering the components sub-tab reads the states once; refreshes short of
/// the fifth and leaving ask nothing, and coming back reads them again.
#[tokio::test]
async fn entering_the_components_sub_tab_reads_status_once() {
    let (bench, mut tab) = listed().await;
    bench.key(&mut tab, "l");
    assert_eq!(status_reads(&bench), 1);
    tab.on_reply(&graphics_components().await, &mut bench.ctx());
    tab.on_reply(&graphics_status(), &mut bench.ctx());
    for _ in 0..3 {
        tab.on_refresh(&mut bench.ctx());
    }
    bench.key(&mut tab, "h");
    assert_eq!(status_reads(&bench), 0);
    bench.key(&mut tab, "l");
    assert_eq!(status_reads(&bench), 1, "back on the sub-tab");
}

/// MOD-117 M3 D12: a workspace deleted here has its containers retired by label, on the
/// store's reply.
#[tokio::test]
async fn a_deleted_workspace_retires_its_containers() {
    use htui_core::store::DeleteTarget;

    let (bench, mut tab) = listed().await;
    let (deleting, _) = Deleting::begin(ids::WORKSPACE_GRAPHICS, "graphics".to_owned(), None);
    tab.mode = Mode::Deleting(Box::new(deleting));
    tab.on_reply(
        &StoreReply::Deleted {
            target: DeleteTarget::Workspace(ids::WORKSPACE_GRAPHICS),
            reach: Box::default(),
            mirror: crate::hierarchy::MirrorAfterDelete::NoMirror,
        },
        &mut bench.ctx(),
    );
    let sent = bench.requests();
    assert!(
        sent.iter().any(|request| matches!(
            request,
            StoreRequest::RetireComponents(crate::component_host::Retire::Workspace(id))
                if *id == ids::WORKSPACE_GRAPHICS
        )),
        "{sent:?}"
    );
    assert!(matches!(tab.mode, Mode::Browse));
}

/// MOD-118 M1 D6: every sub-tab's id parses back, sits at its chip, and the cycle wraps
/// both ways.
#[test]
fn a_sub_tab_s_id_parses_back_and_cycles_both_ways() {
    for subtab in SubTab::ALL {
        assert_eq!(SubTab::parse(subtab.id()), Some(subtab), "{subtab:?}");
        assert_eq!(SUB_TABS[subtab.index()], subtab.id(), "{subtab:?}");
        assert_eq!(subtab.next().prev(), subtab, "{subtab:?}");
    }
    assert_eq!(SUB_TABS.len(), SubTab::ALL.len());
    assert_eq!(SubTab::default(), SubTab::Overview);
    assert_eq!(SubTab::Overview.next(), SubTab::Components);
    assert_eq!(SubTab::Components.next(), SubTab::Requirements);
    assert_eq!(SubTab::Requirements.next(), SubTab::Overview);
    assert_eq!(SubTab::Overview.prev(), SubTab::Requirements);
    assert_eq!(SubTab::parse(""), None);
}

/// MOD-118 M1 D6: the location names the sub-tab (id and chip title) beside the row, and
/// `restore` takes both back; an unknown sub-tab id is refused, as an unknown row is.
#[tokio::test]
async fn location_names_the_sub_tab_and_restore_takes_it_back() {
    let bench = SectionBench::new().await;
    let mut tab = WorkspacesTab::new();
    let entry = Entry::Project(ids::WORKSPACE_PLATFORM, ids::PROJECT_AGY);
    tab.cursor = Some(entry);
    tab.subtab = SubTab::Requirements;
    let here = tab.location();
    assert_eq!(here.subtab, Some("requirements"));
    assert_eq!(here.subtab_title.as_deref(), Some("requirements"));
    assert_eq!(here.cursor, Some(entry.cursor()));

    let mut fresh = WorkspacesTab::new();
    assert_eq!(fresh.location().subtab, Some("overview"));
    assert_eq!(fresh.location().subtab_title.as_deref(), Some("overview"));
    assert!(fresh.restore(&here, &mut bench.ctx()));
    assert_eq!(fresh.subtab, SubTab::Requirements);
    assert_eq!(fresh.location(), here);

    let unknown = TabLoc {
        subtab: Some("nowhere"),
        subtab_title: Some("nowhere".to_owned()),
        cursor: Some(Entry::Overview(ids::WORKSPACE_GRAPHICS).cursor()),
    };
    assert!(!fresh.restore(&unknown, &mut bench.ctx()));
    assert_eq!(fresh.location(), here, "a refused place moves nothing");

    // MOD-118 M2 D9: the requirements graph is part of the place, `<entry>|graph`.
    let graph = TabLoc {
        cursor: Some(format!("{}{ROW_SEPARATOR}graph", entry.cursor())),
        ..here.clone()
    };
    let mut drawn = WorkspacesTab::new();
    assert!(drawn.restore(&graph, &mut bench.ctx()));
    assert_eq!(drawn.location(), graph);
}

#[test]
fn an_entry_s_cursor_parses_back() {
    for entry in [
        Entry::Workspace(ids::WORKSPACE_PLATFORM),
        Entry::Overview(ids::WORKSPACE_GRAPHICS),
        Entry::Project(ids::WORKSPACE_PLATFORM, ids::PROJECT_AGY),
    ] {
        assert_eq!(Entry::parse(&entry.cursor()), Some(entry), "{entry:?}");
    }
    assert_eq!(Entry::parse("workspace:not-an-id"), None);
    assert_eq!(Entry::parse("nothing"), None);
    assert_eq!(Entry::parse("project:only-one"), None);
}

#[tokio::test]
async fn failed_component_write_re_reads_components() {
    let (bench, mut tab) = listed().await;
    bench.key(&mut tab, "l");
    let _ = bench.emit.take();
    let store = MemStore::demo();
    let set = {
        use htui_core::store::ComponentStore as _;
        store
            .workspace_components(ids::WORKSPACE_GRAPHICS)
            .await
            .expect("a memory read")
    };
    let read = crate::components::ComponentsRead {
        set,
        folder: None,
        files: crate::components::FilesOutcome::NoFolder(None),
    };
    tab.on_reply(
        &StoreReply::WorkspaceComponents(Box::new(read)),
        &mut bench.ctx(),
    );
    let _ = bench.emit.take();

    tab.on_reply(
        &StoreReply::Failed {
            request: components::REMOVE_COMPONENT,
            message: "not found".to_owned(),
        },
        &mut bench.ctx(),
    );
    assert!(
        bench.requests().iter().any(|request| matches!(
            request,
            StoreRequest::WorkspaceComponents(id) if *id == ids::WORKSPACE_GRAPHICS
        )),
        "a failed remove re-reads the workspace's components"
    );
}
