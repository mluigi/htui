//! The `reads` topic of `secrets_settings`.

use super::*;

#[tokio::test]
async fn a_refused_read_is_unavailable_and_r_recovers() {
    let bench = SectionBench::new().await;
    let mut section = SecretsSection::new();
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "secrets_info",
            message: "keyring task failed: boom".to_owned(),
        },
    );
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("secret settings are unavailable: keyring task failed: boom"),
        "{shown}"
    );
    assert_eq!(bench.key_hint(&section), "r reload");

    bench.key(&mut section, "r");
    assert_eq!(requests(&bench).len(), 2);
    bench.reply(&mut section, &configured());
    let shown = frame(&bench, &section);
    assert!(!shown.contains("unavailable"), "{shown}");
    assert!(shown.contains(STORED_URL), "{shown}");
}

#[tokio::test]
async fn a_refused_write_lands_on_the_section() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "clear_infisical_url",
            message: "store backend error: cannot remove the keyring entry".to_owned(),
        },
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains("cannot remove the keyring entry"), "{shown}");
    // Not busy any more: `c` asks again.
    bench.key(&mut section, "c");
    assert!(section.captures_input());
    bench.key(&mut section, "Esc");

    // A refused check clears its flight and is not a result.
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    let _ = requests(&bench);
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: CHECK_SECRET_PROVIDER,
            message: NO_SOURCE_TO_CHECK.to_owned(),
        },
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains(NO_SOURCE_TO_CHECK), "{shown}");
    assert!(shown.contains("not checked this session"), "{shown}");
    bench.key(&mut section, "t");
    assert_eq!(requests(&bench).len(), 1, "the check is free again");

    // Another section's refusal is not this one's.
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "set_dsn",
            message: "not ours".to_owned(),
        },
    );
    assert!(!frame(&bench, &section).contains("not ours"));
}

#[tokio::test]
async fn a_read_sent_before_a_write_is_not_its_answer() {
    // R1 M-1: the loop serves in order, so a `SecretsInfo` sent before the write answers first,
    // from the keyring the write is about to replace. It is fresh rows, never the write's answer.
    let latch = "the last login was refused";
    let (bench, mut section, _) = loaded(configured()).await;
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation: 0,
            outcome: Err(SecretError::BadCredentials),
        }),
    );
    bench.key(&mut section, "r");
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    let sent = requests(&bench);
    assert!(
        matches!(sent.last(), Some(StoreRequest::SetMachineIdentity(_))),
        "{sent:?}"
    );

    // The read's answer.
    bench.reply(&mut section, &configured());
    let shown = frame(&bench, &section);
    assert!(!shown.contains("identity stored"), "{shown}");
    assert!(
        bench
            .key_hint(&section)
            .contains("\u{b7} storing the machine identity\u{2026}"),
        "{shown}"
    );
    assert!(shown.contains(latch), "nothing was rebuilt yet: {shown}");
    bench.key(&mut section, "e");
    assert!(!section.captures_input(), "the write is still in flight");
    assert!(
        frame(&bench, &section)
            .contains("still storing the machine identity \u{2014} wait for the store's answer"),
        "{}",
        frame(&bench, &section)
    );

    // The write's own answer.
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains("identity stored"), "{shown}");
    assert!(!shown.contains(latch), "{shown}");
    bench.key(&mut section, "e");
    assert!(section.captures_input(), "the write is free again");
}

#[tokio::test]
async fn a_refused_read_does_not_free_a_write_in_flight() {
    // R1 M-1: only a real `SecretsInfo` is refused as `secrets_info`; a write whose read-back
    // fails is refused under its own name.
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ClearInfisicalUrl]
    ));
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "secrets_info",
            message: "keyring task failed: boom".to_owned(),
        },
    );
    // `r` recovers the rows; the write is still out.
    bench.reply(&mut section, &configured());
    for key in ["e", "c"] {
        bench.key(&mut section, key);
        assert!(!section.captures_input(), "`{key}` opens nothing");
        assert!(bench.drained().is_empty(), "`{key}` sends nothing");
        let shown = frame(&bench, &section);
        assert!(
            shown.contains("still clearing the Infisical URL \u{2014} wait for the store's answer"),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn a_secrets_reload_reads_its_own_tree() {
    // R1 L-3: `r` re-reads the tree under the section's own name, and the section adopts it.
    let (bench, mut section, tree) = loaded(configured()).await;
    bench.key(&mut section, "r");
    let reads = requests(&bench);
    assert!(
        matches!(
            reads.as_slice(),
            [StoreRequest::SecretsInfo, StoreRequest::SecretsTree(ws)] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "{reads:?}"
    );
    let mut renamed = tree.clone();
    renamed.projects[0].project.slug = "vulkan-renamed".to_owned();
    bench.reply(&mut section, &secrets_tree_reply(&renamed));
    let shown = frame(&bench, &section);
    assert!(shown.contains("vulkan-renamed"), "{shown}");
}

#[tokio::test]
async fn the_hierarchy_section_adopts_a_secrets_tree_without_taking_it_as_its_write() {
    // R1 L-3: a Secrets reload answered while a Hierarchy write is in flight is fresh rows for
    // the Hierarchy section, never the answer that closes its editor.
    let bench = SectionBench::new().await;
    let mut hierarchy_section = HierarchySection::new();
    let tree = graphics(&MemStore::demo()).await;
    bench.reply(&mut hierarchy_section, &tree_reply(&tree));
    let _ = bench.drained();

    // A project's editor: the workspace row's `e` names the Workspaces tab (MOD-116 M3 D17).
    bench.key(&mut hierarchy_section, "j");
    bench.key(&mut hierarchy_section, "e");
    for c in "-2".chars() {
        bench.key(&mut hierarchy_section, &c.to_string());
    }
    bench.key(&mut hierarchy_section, "Enter");
    let sent = bench.drained();
    assert!(
        matches!(
            sent.as_slice(),
            [Action::Store(StoreRequest::UpdateProject { .. })]
        ),
        "{sent:?}"
    );

    let mut renamed = tree.clone();
    renamed.workspace.name = "Graphics Renamed".to_owned();
    bench.reply(&mut hierarchy_section, &secrets_tree_reply(&renamed));
    assert!(bench.drained().is_empty(), "nothing emitted");
    assert!(
        hierarchy_section.captures_input(),
        "the editor waits for its own write's answer"
    );
    let shown = bench.render_section(&hierarchy_section, 100);
    assert!(
        shown.contains("Graphics Renamed"),
        "the tree is adopted: {shown}"
    );

    // Its own write's answer still closes it.
    bench.reply(&mut hierarchy_section, &tree_reply(&renamed));
    assert!(!hierarchy_section.captures_input());
}

#[tokio::test]
async fn a_scope_write_refused_for_a_deleted_project_closes_the_form_on_the_re_read() {
    // R1 L-4: a project deleted elsewhere is refused before the CAS write (`NotFound`), never
    // answered `Stale`. The refusal re-reads the tree; the tree without the project closes the
    // form, rather than leaving every `Enter` to be refused again.
    let (bench, mut section, tree) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "dev");
    bench.key(&mut section, "Enter");
    let _ = the_scope_write(&requests(&bench));

    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: SET_PROJECT_SECRET_SCOPE,
            message: StoreError::NotFound {
                entity: "workspace_project",
                id: ids::PROJECT_VULKAN.to_string(),
            }
            .to_string(),
        },
    );
    assert!(section.captures_input(), "a refusal alone keeps the text");
    let reread = requests(&bench);
    assert!(
        matches!(
            reread.as_slice(),
            [StoreRequest::SecretsTree(ws)] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "{reread:?}"
    );

    bench.reply(
        &mut section,
        &secrets_tree_reply(&without(&tree, ids::PROJECT_VULKAN)),
    );
    assert!(!section.captures_input(), "the form closed");
    let shown = frame(&bench, &section);
    assert!(shown.contains("deleted elsewhere"), "{shown}");
    assert!(!shown.contains("vulkan-tutorials"), "{shown}");
}

#[tokio::test]
async fn a_tree_without_the_open_project_closes_its_form_or_question() {
    // R1 L-4: any fresh tree of the scope's workspace that no longer holds the project ends the
    // form or the question; its token could only be refused.
    let (bench, mut section, tree) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, "p-graphics");
    bench.reply(
        &mut section,
        &tree_reply(&without(&tree, ids::PROJECT_VULKAN)),
    );
    assert!(!section.captures_input(), "the form closed");
    assert!(frame(&bench, &section).contains("deleted elsewhere"));
    assert!(bench.drained().is_empty());

    let (bench, mut section, tree) = loaded_over(&scoped_store(), configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "c");
    assert!(section.captures_input(), "the question is open");
    bench.reply(
        &mut section,
        &secrets_tree_reply(&without(&tree, ids::PROJECT_VULKAN)),
    );
    assert!(!section.captures_input(), "the question closed");
    bench.key(&mut section, "y");
    assert!(bench.drained().is_empty(), "nothing is cleared");
    assert!(frame(&bench, &section).contains("deleted elsewhere"));
}

#[tokio::test]
async fn demo_refuses_keyring_edits_and_checks_but_edits_scopes() {
    let (bench, mut section, _) = loaded(demo_keyring()).await;
    let shown = frame(&bench, &section);
    assert!(shown.contains("n/a in a demo session"), "{shown}");

    for row in [ROW_URL, ROW_IDENTITY] {
        go_to(&bench, &mut section, row);
        bench.key(&mut section, "e");
        assert!(!section.captures_input(), "row {row}");
        assert!(
            frame(&bench, &section).contains("a demo session never reads or writes the keyring")
        );
        bench.key(&mut section, "Esc");
    }
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    assert!(bench.drained().is_empty(), "no check in a demo");
    assert!(frame(&bench, &section).contains("a demo session has no secret provider to check"));
    bench.key(&mut section, "Esc");

    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    assert!(
        section.captures_input(),
        "scopes live in the store, not the keyring"
    );
}
