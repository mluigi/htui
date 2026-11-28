//! The `checks` topic of `secrets_settings`.

use super::*;

#[tokio::test]
async fn a_provider_check_shows_on_the_health_row() {
    let (bench, mut section, _) = loaded(configured()).await;
    for (outcome, expected) in [
        (
            Ok(ProviderHealth {
                base_url: STORED_URL.to_owned(),
                server_ok: true,
            }),
            "last check 14:02:11: server ok \u{b7} login ok".to_owned(),
        ),
        (
            Ok(ProviderHealth {
                base_url: STORED_URL.to_owned(),
                server_ok: false,
            }),
            "last check 14:02:11: server status not ok \u{b7} login ok".to_owned(),
        ),
        (
            Err(SecretError::NoIdentity),
            format!("last check 14:02:11: {}", SecretError::NoIdentity),
        ),
    ] {
        bench.reply(
            &mut section,
            &StoreReply::SecretCheck(SecretCheck::Provider {
                at: at(14, 2, 11),
                generation: 0,
                outcome,
            }),
        );
        let shown = frame(&bench, &section);
        let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains(&expected), "`{expected}` in {shown}");
    }
}

#[tokio::test]
async fn a_latching_refusal_shows_the_latch_line() {
    let latch = "the last login was refused";
    for (error, latches) in [
        (SecretError::BadCredentials, true),
        (SecretError::IdentityLocked, true),
        (SecretError::LoginRefusedEarlier, true),
        (
            SecretError::Unreachable {
                endpoint: "/api/status",
                cause: "connection refused".to_owned(),
            },
            false,
        ),
    ] {
        let (bench, mut section, _) = loaded(configured()).await;
        bench.reply(
            &mut section,
            &StoreReply::SecretCheck(SecretCheck::Provider {
                at: at(14, 2, 11),
                generation: 0,
                outcome: Err(error.clone()),
            }),
        );
        let shown = frame(&bench, &section);
        assert_eq!(shown.contains(latch), latches, "{error:?}: {shown}");
    }
}

#[tokio::test]
async fn a_landed_identity_write_lifts_the_latch_line_until_the_next_check() {
    // A-4: every landed keyring write rebuilds the provider, so the latch the last check saw is
    // gone; the Health row keeps the check's own outcome, and the next check speaks again.
    let latch = "the last login was refused";
    let refused = |generation| {
        StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation,
            outcome: Err(SecretError::BadCredentials),
        })
    };
    let (bench, mut section, _) = loaded(configured()).await;
    bench.reply(&mut section, &refused(0));
    assert!(frame(&bench, &section).contains(latch));

    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::SetMachineIdentity(_)]
    ));
    assert!(
        frame(&bench, &section).contains(latch),
        "the write has not landed yet"
    );
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    let shown = frame(&bench, &section);
    assert!(!shown.contains(latch), "{shown}");
    assert!(shown.contains("last check 14:02:11"), "{shown}");

    bench.reply(&mut section, &refused(1));
    assert!(frame(&bench, &section).contains(latch));
}

#[tokio::test]
async fn a_refused_write_mark_shows_until_a_write_stores_one() {
    // MOD-90 D3, R1 M-1: the write landed, so its own line says so and nothing is refused; the
    // refused mark is a line under the rows, as the latch line is. A re-read keeps it (it cannot
    // tell whether another process has seen the write); the next landed write that stores a mark
    // drops it, since that mark carries every write before it.
    let notice = "the keyring refused htui/infisical-write-mark";
    let landed = |generation, mark_stored| match configured() {
        StoreReply::Secrets(snapshot) => StoreReply::SecretsWritten {
            request: "set_machine_identity",
            generation,
            mark_stored,
            snapshot,
        },
        other => panic!("expected a keyring snapshot, got {other:?}"),
    };
    let store_identity = |bench: &SectionBench, section: &mut SecretsSection| {
        go_to(bench, section, ROW_IDENTITY);
        bench.key(section, "e");
        type_text(bench, section, CLIENT_ID);
        bench.key(section, "Tab");
        type_text(bench, section, SECRET);
        bench.key(section, "Enter");
        assert!(matches!(
            requests(bench).as_slice(),
            [StoreRequest::SetMachineIdentity(_)]
        ));
    };
    let (bench, mut section, _) = loaded(configured()).await;
    assert!(!frame(&bench, &section).contains(notice));

    store_identity(&bench, &mut section);
    bench.reply(&mut section, &landed(1, false));
    let shown = frame(&bench, &section);
    assert!(shown.contains(notice), "{shown}");
    assert!(
        shown.contains("identity stored"),
        "the write landed: {shown}"
    );
    assert!(bench.errors().is_empty(), "a refused mark is not a failure");

    bench.key(&mut section, "r");
    let _ = bench.drained();
    bench.reply(&mut section, &configured());
    let shown = frame(&bench, &section);
    assert!(shown.contains(notice), "a re-read keeps it: {shown}");

    store_identity(&bench, &mut section);
    bench.reply(&mut section, &landed(2, true));
    let shown = frame(&bench, &section);
    assert!(!shown.contains(notice), "{shown}");
    assert!(shown.contains("identity stored"), "{shown}");
}

#[tokio::test]
async fn a_check_answered_after_a_later_identity_write_does_not_bring_the_latch_back() {
    // The check was sent first, so the loop served it against the identity the write replaced;
    // the write lands before the answer, and A-4 rebuilds on the next `provider()`. Its refusal
    // stays on the Health row as history, and is no latch.
    let latch = "the last login was refused";
    let refused = |generation| {
        StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation,
            outcome: Err(SecretError::BadCredentials),
        })
    };
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::CheckSecretProvider]
    ));
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::SetMachineIdentity(_)]
    ));
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    // Built before the write: generation 0.
    bench.reply(&mut section, &refused(0));
    let shown = frame(&bench, &section);
    assert!(!shown.contains(latch), "{shown}");
    assert!(shown.contains("last check 14:02:11"), "{shown}");

    // The next check speaks again.
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    bench.reply(&mut section, &refused(1));
    assert!(frame(&bench, &section).contains(latch));
}

#[tokio::test]
async fn a_check_sent_after_an_identity_write_latches_on_its_answer() {
    // The write was sent first, so the loop served the check against the new identity: the
    // write landing before the answer does not lift what that answer says.
    let latch = "the last login was refused";
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    assert!(matches!(
        requests(&bench).as_slice(),
        [
            StoreRequest::SetMachineIdentity(_),
            StoreRequest::CheckSecretProvider
        ]
    ));
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation: 1,
            outcome: Err(SecretError::BadCredentials),
        }),
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains(latch), "{shown}");
}

#[tokio::test]
async fn a_check_that_built_after_a_later_write_latches_on_its_answer() {
    // R1 L-1: the check is served first but runs in a spawned task, which can wait out a walk's
    // keyring read and build its provider after the write sent later has landed. Its answer
    // carries that provider's generation, the write's own: the shared provider is latched now.
    let latch = "the last login was refused";
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    assert!(matches!(
        requests(&bench).as_slice(),
        [
            StoreRequest::CheckSecretProvider,
            StoreRequest::SetMachineIdentity(_)
        ]
    ));
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation: 1,
            outcome: Err(SecretError::BadCredentials),
        }),
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains(latch), "{shown}");
}

#[tokio::test]
async fn a_write_answered_after_a_check_that_built_after_it_keeps_the_latch() {
    // R1 L-1: the write lands first, but its answer waits on the keyring read-back, so the
    // check's answer can come first. Both carry generation 1: the provider the check latched is
    // the write's own, and the write arriving after does not lift its latch line.
    let latch = "the last login was refused";
    let (bench, mut section, _) = loaded(configured()).await;
    go_to(&bench, &mut section, ROW_IDENTITY);
    bench.key(&mut section, "e");
    type_text(&bench, &mut section, CLIENT_ID);
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, SECRET);
    bench.key(&mut section, "Enter");
    go_to(&bench, &mut section, ROW_HEALTH);
    bench.key(&mut section, "t");
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Provider {
            at: at(14, 2, 11),
            generation: 1,
            outcome: Err(SecretError::BadCredentials),
        }),
    );
    assert!(frame(&bench, &section).contains(latch));
    bench.reply(
        &mut section,
        &keyring_landed("set_machine_identity", configured()),
    );
    let shown = frame(&bench, &section);
    assert!(shown.contains("identity stored"), "{shown}");
    assert!(shown.contains(latch), "{shown}");
}

#[tokio::test]
async fn a_scope_check_shows_a_count() {
    let (bench, mut section, _) = loaded_over(&scoped_store(), configured()).await;
    for (count, expected) in [(12, "12 keys visible"), (1, "1 key visible")] {
        bench.reply(
            &mut section,
            &StoreReply::SecretCheck(SecretCheck::Scope {
                project: ids::PROJECT_VULKAN,
                at: at(14, 3, 5),
                outcome: Ok(count),
            }),
        );
        let shown = frame(&bench, &section);
        let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(&format!("checked 14:03:05: {expected}")),
            "{shown}"
        );
    }
    // A project not in the tree is not stored.
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Scope {
            project: ProjectId::new(),
            at: at(14, 4, 0),
            outcome: Ok(99),
        }),
    );
    assert!(!frame(&bench, &section).contains("99 keys"));
}

#[tokio::test]
async fn a_scope_check_answered_after_a_later_scope_write_is_not_kept() {
    // The check was sent first, so the loop read the scope the write replaced: its count is not
    // the new scope's, and the row says nothing until the next check.
    let store = scoped_store();
    let backend = Backend::memory(store.clone());
    let (bench, mut section, _) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "t");
    assert!(matches!(
        requests(&bench).as_slice(),
        [StoreRequest::CheckSecretScope { .. }]
    ));
    bench.key(&mut section, "e");
    bench.key(&mut section, "Tab");
    bench.key(&mut section, "Tab");
    type_text(&bench, &mut section, "/v2");
    bench.key(&mut section, "Enter");
    let request = requests(&bench).pop().expect("the write");
    let reply = serve(&backend, &request).await;
    assert!(matches!(
        reply,
        StoreReply::SecretScopeWritten {
            outcome: ScopeWrite::Applied,
            ..
        }
    ));
    bench.reply(&mut section, &reply);
    let check = |count| {
        StoreReply::SecretCheck(SecretCheck::Scope {
            project: ids::PROJECT_VULKAN,
            at: at(14, 3, 5),
            outcome: Ok(count),
        })
    };
    bench.reply(&mut section, &check(12));
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("/app/v2"), "the new scope: {shown}");
    assert!(!flat.contains("12 keys"), "{shown}");
    assert!(!flat.contains("checking"), "{shown}");

    // The next check is kept.
    bench.key(&mut section, "t");
    bench.reply(&mut section, &check(3));
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("checked 14:03:05: 3 keys visible"), "{shown}");
}

#[tokio::test]
async fn a_scope_check_sent_after_a_scope_write_is_kept() {
    // The clear was sent first, so the loop read the cleared row: the answer is the current one.
    let store = scoped_store();
    let backend = Backend::memory(store.clone());
    let (bench, mut section, _) = loaded_over(&store, configured()).await;
    go_to(&bench, &mut section, ROW_FIRST_PROJECT);
    bench.key(&mut section, "c");
    bench.key(&mut section, "y");
    bench.key(&mut section, "t");
    let sent = requests(&bench);
    assert!(
        matches!(
            sent.as_slice(),
            [
                StoreRequest::SetProjectSecretScope { scope: None, .. },
                StoreRequest::CheckSecretScope { .. }
            ]
        ),
        "{sent:?}"
    );
    let reply = serve(&backend, &sent[0]).await;
    bench.reply(&mut section, &reply);
    bench.reply(
        &mut section,
        &StoreReply::SecretCheck(SecretCheck::Scope {
            project: ids::PROJECT_VULKAN,
            at: at(14, 3, 5),
            outcome: Err(SecretError::Config("no provider".to_owned())),
        }),
    );
    let shown = frame(&bench, &section);
    let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("checked 14:03:05"), "{shown}");
}
