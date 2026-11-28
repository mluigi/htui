//! The `form_keys` topic of `secrets_settings`.

use super::*;

#[tokio::test]
async fn wants_requests_names_the_keyring_read_and_the_tree() {
    let bench = SectionBench::new().await;
    let section = SecretsSection::new();
    let scope = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    };
    let wanted = section.wants_requests(&scope);
    assert!(
        matches!(
            wanted.as_slice(),
            [StoreRequest::SecretsInfo, StoreRequest::SecretsTree(ws)] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "{wanted:?}"
    );
    assert_eq!(section.title(), "Secrets");
    assert_eq!(section.id(), SecretsSection::ID);
    let _ = bench.drained();
}

#[tokio::test]
async fn rows_come_from_the_snapshot_and_the_tree() {
    let (bench, section, _) = loaded(keyring(
        UrlState::Stored(STORED_URL.to_owned()),
        IdentityState::NotStored,
    ))
    .await;
    let shown = frame(&bench, &section);
    for expected in [
        "infisical",
        "stored \u{b7} https://infisical.example.com",
        "not stored",
        "not checked this session",
        "Projects",
        "vulkan-tutorials",
        "no secret provider",
    ] {
        assert!(shown.contains(expected), "`{expected}` in {shown}");
    }
}

#[tokio::test]
async fn e_on_url_sends_the_normalised_url() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    assert!(section.captures_input());
    type_text(&bench, &mut section, " https://Infisical.Example.com/api/ ");
    bench.key(&mut section, "Enter");

    match requests(&bench).as_slice() {
        [StoreRequest::SetInfisicalUrl(url)] => assert_eq!(url, STORED_URL),
        other => panic!("exactly one URL write, got {other:?}"),
    }
    assert!(!section.captures_input(), "back to the rows");
}

#[tokio::test]
async fn a_refused_url_emits_nothing_and_the_notice_never_repeats_it() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, URL_WITH_PASSWORD);
    bench.key(&mut section, "Enter");

    assert!(bench.drained().is_empty(), "a refusal emits nothing (D3)");
    assert!(section.captures_input(), "the field stays open");
    let refusal = htui_secrets::normalise_base_url(URL_WITH_PASSWORD)
        .expect_err("a URL with a password is refused")
        .to_string();
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains(&refusal), "{refusal} in {shown}");
    // The field itself shows what was typed (it is a plain field); the notice does not repeat it.
    assert!(!refusal.contains("hunter2"), "{refusal}");
    let printed = format!("{section:?}");
    assert!(!printed.contains("hunter2"), "{printed}");
}

#[tokio::test]
async fn the_identity_form_sends_one_redacted_entry() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);

    let before = frame(&bench, &section);
    assert!(!before.contains(SECRET), "{before}");
    assert!(before.contains('\u{2022}'), "{before}");
    assert!(before.contains("(28)"), "{before}");
    assert!(bench.drained().is_empty(), "nothing before Enter");

    bench.key(&mut section, "Enter");
    match requests(&bench).as_slice() {
        [StoreRequest::SetMachineIdentity(entry)] => {
            assert_eq!(entry.client_id(), CLIENT_ID);
            assert_eq!(entry.expose_client_secret(), SECRET);
            let shown = format!("{entry:?}");
            assert!(
                !shown.contains(SECRET) && !shown.contains(CLIENT_ID),
                "{shown}"
            );
        }
        other => panic!("exactly one identity write, got {other:?}"),
    }
    assert!(!section.captures_input());
}

#[tokio::test]
async fn a_blank_identity_half_emits_nothing() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);

    // No secret.
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Enter");
    assert!(bench.drained().is_empty());
    assert!(section.captures_input(), "the form stays open");
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("both the client ID and the client secret are required"),
        "{shown}"
    );
    bench.key(&mut section, "Esc");

    // No client ID.
    bench.key(&mut section, "e");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    assert!(bench.drained().is_empty());
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("(0)"),
        "the secret field was replaced: {shown}"
    );
}

#[tokio::test]
async fn tab_and_backtab_move_between_the_identity_fields() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "s");
    bench.key(&mut section, "BackTab");
    type_text(&bench, &mut section, "i");
    bench.key(&mut section, "Down");
    type_text(&bench, &mut section, "t");
    bench.key(&mut section, "Up");
    type_text(&bench, &mut section, "d");
    bench.key(&mut section, "Enter");

    match requests(&bench).as_slice() {
        [StoreRequest::SetMachineIdentity(entry)] => {
            assert_eq!(entry.client_id(), "id");
            assert_eq!(entry.expose_client_secret(), "st");
        }
        other => panic!("exactly one identity write, got {other:?}"),
    }
}

#[tokio::test]
async fn esc_drops_the_identity_form() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    assert_eq!(bench.key(&mut section, "Esc"), Handled::Consumed);

    assert!(!section.captures_input());
    assert!(bench.drained().is_empty());
    let shown = frame(&bench, &section);
    assert!(!shown.contains("client secret"), "{shown}");
    // Reopening starts empty.
    bench.key(&mut section, "e");
    let shown = frame(&bench, &section);
    assert!(
        !shown.contains(CLIENT_ID) && shown.contains("(0)"),
        "{shown}"
    );
}

#[tokio::test]
async fn c_on_identity_asks_then_clears() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "c");
    let shown = frame(&bench, &section);
    assert!(shown.contains("Remove the machine identity"), "{shown}");
    bench.key(&mut section, "n");
    assert!(bench.drained().is_empty(), "`n` sends nothing");
    assert!(!section.captures_input());

    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ClearMachineIdentity]
    ));
    bench.reply(
        &mut section,
        &keyring_landed(
            "clear_machine_identity",
            keyring(
                UrlState::Stored(STORED_URL.to_owned()),
                IdentityState::NotStored,
            ),
        ),
    );
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("the machine identity is gone from the keyring"),
        "{shown}"
    );
}

#[tokio::test]
async fn c_on_url_asks_then_clears() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "c");
    let shown = frame(&bench, &section);
    assert!(shown.contains("Remove the Infisical URL"), "{shown}");
    bench.key(&mut section, "Esc");
    assert!(bench.drained().is_empty());

    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ClearInfisicalUrl]
    ));
    bench.reply(
        &mut section,
        &keyring_landed(
            "clear_infisical_url",
            keyring(UrlState::NotStored, IdentityState::Stored),
        ),
    );
    let shown = frame(&bench, &section);
    assert!(
        shown.contains("the Infisical URL is gone from the keyring"),
        "{shown}"
    );
}

#[tokio::test]
async fn c_on_a_row_with_nothing_stored_is_refused_by_its_row_text() {
    let (bench, mut section, _) = loaded(not_configured()).await;
    for row in [ROW_URL, ROW_IDENTITY] {
        go_to(&bench, &mut section, row);
        bench.key(&mut section, "c");
        assert!(!section.captures_input(), "no question over nothing");
        assert!(bench.drained().is_empty());
        let shown = frame(&bench, &section);
        let hint = shown.lines().last().unwrap_or_default().to_owned();
        assert!(hint.contains("not stored"), "{hint}");
        bench.key(&mut section, "Esc");
    }

    let unreadable = "the keyring is locked";
    let (bench, mut section, _) = loaded(keyring(
        UrlState::Unreadable(unreadable.to_owned()),
        IdentityState::NotStored,
    ))
    .await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "c");
    assert!(
        !section.captures_input(),
        "an unreadable URL is not offered"
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains(unreadable), "{shown}");
}

#[tokio::test]
async fn c_on_a_half_stored_identity_is_offered() {
    let half = format!(
        "{}: infisical-client-secret is missing",
        secret::HALF_STORED_IDENTITY
    );
    let (bench, mut section, _) = loaded(keyring(
        UrlState::NotStored,
        IdentityState::HalfStored(half.clone()),
    ))
    .await;
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(&half),
        "the seam's sentence verbatim: {shown}"
    );
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "c");
    assert!(section.captures_input(), "clearing a half is the fix");
    bench.key(&mut section, "y");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::ClearMachineIdentity]
    ));
}

#[tokio::test]
async fn one_write_in_flight_refuses_e_and_c_but_not_r_or_t() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_URL);
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    assert_eq!(requests(&bench).len(), 1);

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
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "e");
    assert!(!section.captures_input(), "a project edit waits too");

    bench.key(&mut section, "r");
    let reads = requests(&bench);
    assert!(
        matches!(
            reads.as_slice(),
            [StoreRequest::SecretsInfo, StoreRequest::SecretsTree(ws)] if *ws == ids::WORKSPACE_GRAPHICS
        ),
        "{reads:?}"
    );
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::CheckSecretProvider]
    ));
}

#[tokio::test]
async fn t_on_a_keyring_row_sends_one_provider_check() {
    let (bench, mut section, _) = loaded(configured()).await;
    for row in [0, ROW_URL, ROW_IDENTITY, ROW_HEALTH] {
        go_to(&bench, &mut section, row);
        bench.key(&mut section, "t");
        assert!(
            matches!(
                requests(&bench).as_slice(),
                [StoreRequest::CheckSecretProvider]
            ),
            "row {row}"
        );
        assert!(frame(&bench, &section).contains("checking\u{2026}"));
        bench.reply(
            &mut section,
            &StoreReply::SecretCheck(SecretCheck::Provider {
                at: at(14, 2, 11),
                generation: 0,
                outcome: Err(SecretError::NoIdentity),
            }),
        );
    }
}

#[tokio::test]
async fn a_second_t_while_checking_is_refused() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    assert_eq!(requests(&bench).len(), 1);
    bench.key(&mut section, "t");
    assert!(bench.drained().is_empty());
    assert!(frame(&bench, &section).contains("a check is still running"));

    // The answer frees it.
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation: 0,
            outcome: Ok(ProviderHealth {
                base_url: STORED_URL.to_owned(),
                server_ok: true,
            }),
        }),
    );
    bench.key(&mut section, "t");
    assert_eq!(requests(&bench).len(), 1);
}

#[tokio::test]
async fn t_on_a_provider_less_project_emits_nothing() {
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "t");
    assert!(bench.drained().is_empty());
    assert!(frame(&bench, &section).contains("this project has no secret scope to check"));
}

#[tokio::test]
async fn t_on_a_scoped_project_sends_a_scope_check() {
    let (bench, mut section, _) = loaded_over(&scoped_store(), configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "t");
    match requests(&bench).as_slice() {
        [StoreRequest::CheckSecretScope { project }] => assert_eq!(*project, ids::PROJECT_VULKAN),
        other => panic!("exactly one scope check, got {other:?}"),
    }
    assert!(frame(&bench, &section).contains("\u{b7} checking\u{2026}"));
}
