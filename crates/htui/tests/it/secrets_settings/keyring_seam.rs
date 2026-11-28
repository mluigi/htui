//! The `keyring_seam` topic of `secrets_settings`.

use super::*;

// ---------------------------------------------------------------------------------------------
// Demo: no keyring at all (D10)
// ---------------------------------------------------------------------------------------------

/// Under a broken fake keyring (R1 L-2): a `Memory` backend must not read a keyring, and a
/// regression that does reads the fake, never the real OS keyring, and answers `Unreadable`
/// instead of `NotApplicable`.
#[tokio::test]
async fn demo_rows_are_not_applicable_and_read_no_keyring() {
    let _keyring = common::mock_keyring_broken().await;
    let snapshot = info(&demo()).await;
    assert_eq!(
        snapshot,
        SecretsSnapshot {
            url: UrlState::NotApplicable,
            identity: IdentityState::NotApplicable,
        }
    );
}

/// Under a broken fake keyring, as above: every write is refused before the keyring is reached,
/// and a regression that reaches it is refused with the keyring's sentence, not the demo one.
#[tokio::test]
async fn demo_refuses_every_keyring_write() {
    let _keyring = common::mock_keyring_broken().await;
    for request in [
        StoreRequest::SetInfisicalUrl("https://x.example".to_owned()),
        StoreRequest::ClearInfisicalUrl,
        StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET)),
        StoreRequest::ClearMachineIdentity,
    ] {
        let name = request.name();
        let (request, message) = failed_of(serve(&demo(), &request).await);
        assert_eq!(request, name);
        assert_eq!(message, DEMO_SESSION);
    }
}

// ---------------------------------------------------------------------------------------------
// The keyring rows (D2, A-7)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_empty_keyring_is_not_stored_on_both_rows() {
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-empty").await;
    assert_eq!(
        info(&backend).await,
        SecretsSnapshot {
            url: UrlState::NotStored,
            identity: IdentityState::NotStored,
        }
    );
}

#[tokio::test]
async fn a_stored_url_is_shown_normalised() {
    let _keyring = common::mock_keyring().await;
    secret::set_infisical_url("https://Infisical.Example.com/api/").expect("the fake stores");
    let (_root, backend) = offline("secrets-url").await;
    assert_eq!(
        info(&backend).await.url,
        UrlState::Stored("https://infisical.example.com".to_owned())
    );
}

#[tokio::test]
async fn a_stored_url_that_does_not_normalise_is_unusable_and_never_echoed() {
    let _keyring = common::mock_keyring().await;
    secret::set_infisical_url(URL_WITH_PASSWORD).expect("the fake stores");
    let (_root, backend) = offline("secrets-unusable").await;
    let reply = serve(&backend, &StoreRequest::SecretsInfo).await;
    let shown = format!("{reply:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(
        matches!(snapshot_of(reply).url, UrlState::Unusable(_)),
        "{shown}"
    );
}

#[tokio::test]
async fn a_half_stored_identity_is_half_stored_not_unreadable() {
    let _keyring = common::mock_keyring().await;
    // A blank half reads as absent: a half identity.
    secret::set_machine_identity(&MachineIdentity::new("   ", SECRET)).expect("the fake stores");
    let (_root, backend) = offline("secrets-half").await;
    let reply = serve(&backend, &StoreRequest::SecretsInfo).await;
    let shown = format!("{reply:?}");
    assert!(!shown.contains(SECRET), "{shown}");
    match snapshot_of(reply).identity {
        IdentityState::HalfStored(message) => {
            assert!(message.contains("infisical-client-id"), "{message}");
            assert!(
                message.starts_with(secret::HALF_STORED_IDENTITY),
                "{message}"
            );
        }
        other => panic!("expected a half-stored identity, got {other:?}"),
    }
}

#[tokio::test]
async fn a_broken_keyring_is_unreadable_never_not_stored() {
    let _keyring = common::mock_keyring_broken().await;
    let (_root, backend) = offline("secrets-broken").await;
    let snapshot = info(&backend).await;
    match (&snapshot.url, &snapshot.identity) {
        (UrlState::Unreadable(url), IdentityState::Unreadable(identity)) => {
            assert!(url.contains(common::BROKEN_KEYRING), "{url}");
            assert!(identity.contains(common::BROKEN_KEYRING), "{identity}");
            assert!(
                !url.starts_with("store backend error"),
                "the seam's sentence, without the shell's prefix: {url}"
            );
        }
        other => panic!("both rows are unreadable, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// The keyring writes (D2, D3, D4)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn set_infisical_url_stores_the_normalised_form_and_answers_a_fresh_snapshot() {
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-set-url").await;
    let reply = serve(
        &backend,
        &StoreRequest::SetInfisicalUrl("https://Infisical.Example.com/api/".to_owned()),
    )
    .await;
    assert_eq!(
        keyring_written_of(reply, "set_infisical_url").url,
        UrlState::Stored("https://infisical.example.com".to_owned())
    );
    assert_eq!(
        secret::get_infisical_url().expect("the fake reads"),
        Some("https://infisical.example.com".to_owned()),
        "the normalised form is what is stored"
    );
}

/// The generation a keyring write's own answer carries, or a panic.
#[track_caller]
fn generation_of(reply: &StoreReply) -> u64 {
    match reply {
        StoreReply::SecretsWritten { generation, .. } => *generation,
        other => panic!("expected a keyring write's answer, got {other:?}"),
    }
}

/// Whether a keyring write's own answer says its write mark was stored (MOD-90 D3, R1 M-1), or a
/// panic.
#[track_caller]
fn mark_stored_of(reply: &StoreReply) -> bool {
    match reply {
        StoreReply::SecretsWritten { mark_stored, .. } => *mark_stored,
        other => panic!("expected a keyring write's answer, got {other:?}"),
    }
}

#[tokio::test]
async fn every_landed_keyring_write_answers_a_higher_generation() {
    // R1 L-1: the section compares a provider check's generation with these.
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-generation").await;
    let mut last = 0;
    for request in [
        StoreRequest::SetInfisicalUrl(STORED_URL.to_owned()),
        StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET)),
        StoreRequest::ClearMachineIdentity,
        StoreRequest::ClearInfisicalUrl,
    ] {
        let generation = generation_of(&serve(&backend, &request).await);
        assert!(
            generation > last,
            "{}: {generation} after {last}",
            request.name()
        );
        last = generation;
    }
}

/// The four Settings keyring writes.
fn the_four_writes() -> [StoreRequest; 4] {
    [
        StoreRequest::SetInfisicalUrl(STORED_URL.to_owned()),
        StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET)),
        StoreRequest::ClearMachineIdentity,
        StoreRequest::ClearInfisicalUrl,
    ]
}

/// The write mark the fake holds now (MOD-90 D1).
fn mark_now() -> Option<String> {
    secret::get_infisical_write_mark().expect("the fake reads")
}

#[tokio::test]
async fn every_landed_keyring_write_stores_a_new_mark() {
    // MOD-90 D1: another process (`htui worker`) sees a landed write by its new mark alone.
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-mark").await;
    let mut last = mark_now();
    assert_eq!(last, None, "an empty keyring has no mark");
    for request in the_four_writes() {
        let name = request.name();
        let reply = serve(&backend, &request).await;
        assert!(
            mark_stored_of(&reply),
            "{name}: the reply says the mark landed (R1 M-1)"
        );
        keyring_written_of(reply, name);
        let mark = mark_now();
        assert!(mark.is_some(), "{name} stores a mark");
        assert_ne!(mark, last, "{name} stores a new mark");
        last = mark;
    }

    // A refused write stores no mark: a blank half, a URL normalisation refuses, a demo session.
    let blank = StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, "  "));
    failed_of(serve(&backend, &blank).await);
    assert_eq!(mark_now(), last, "a blank half stores no mark");
    let lan = StoreRequest::SetInfisicalUrl("http://192.168.1.10".to_owned());
    failed_of(serve(&backend, &lan).await);
    assert_eq!(mark_now(), last, "a refused URL stores no mark");
    for request in the_four_writes() {
        failed_of(serve(&demo(), &request).await);
        assert_eq!(mark_now(), last, "a demo {} stores no mark", request.name());
    }

    // MOD-90 D2: the mark is written last, so a write the keyring refuses leaves it as it was.
    common::refuse_fake_store(secret::INFISICAL_CLIENT_SECRET_USER);
    let refused = StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET));
    failed_of(serve(&backend, &refused).await);
    assert_eq!(mark_now(), last, "a keyring-refused write stores no mark");
}

#[tokio::test]
async fn a_refused_mark_write_still_answers_written() {
    // MOD-90 D3: the write landed; only the mark is lost, so the reply is still the write's own.
    let _keyring = common::mock_keyring().await;
    common::refuse_fake_store(secret::INFISICAL_WRITE_MARK_USER);
    let (_root, backend) = offline("secrets-mark-refused").await;
    let mut last = 0;
    for request in the_four_writes() {
        let name = request.name();
        let reply = serve(&backend, &request).await;
        let generation = generation_of(&reply);
        assert!(
            !mark_stored_of(&reply),
            "{name}: the reply says the mark was refused (R1 M-1)"
        );
        keyring_written_of(reply, name);
        assert!(generation > last, "{name}: {generation} after {last}");
        last = generation;
        if matches!(request, StoreRequest::SetMachineIdentity(_)) {
            assert!(
                common::fake_machine_identity()
                    == (Some(CLIENT_ID.to_owned()), Some(SECRET.to_owned())),
                "the identity landed"
            );
        }
    }
    assert_eq!(mark_now(), None, "the refused mark was never stored");
}

#[tokio::test]
async fn set_infisical_url_refuses_what_does_not_normalise_and_stores_nothing() {
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-bad-url").await;
    let (request, message) = failed_of(
        serve(
            &backend,
            &StoreRequest::SetInfisicalUrl(URL_WITH_PASSWORD.to_owned()),
        )
        .await,
    );
    assert_eq!(request, "set_infisical_url");
    assert!(!message.contains("hunter2"), "{message}");
    assert_eq!(secret::get_infisical_url().expect("the fake reads"), None);
}

#[tokio::test]
async fn set_machine_identity_stores_both_halves_and_answers_a_fresh_snapshot() {
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-set-identity").await;
    let reply = serve(
        &backend,
        &StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET)),
    )
    .await;
    let shown = format!("{reply:?}");
    assert!(
        !shown.contains(SECRET) && !shown.contains(CLIENT_ID),
        "{shown}"
    );
    assert_eq!(
        keyring_written_of(reply, "set_machine_identity").identity,
        IdentityState::Stored
    );
    assert_eq!(
        common::fake_machine_identity(),
        (Some(CLIENT_ID.to_owned()), Some(SECRET.to_owned()))
    );
}

#[tokio::test]
async fn set_machine_identity_stores_the_trimmed_halves() {
    // CLEAN-8 #4: spaces around either half are dropped before the keyring sees them.
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-trimmed").await;
    let reply = serve(
        &backend,
        &StoreRequest::SetMachineIdentity(identity_entry(
            " cid-typed-1\t",
            "  zq7-client-secret-0123456789 ",
        )),
    )
    .await;
    assert_eq!(
        keyring_written_of(reply, "set_machine_identity").identity,
        IdentityState::Stored
    );
    assert!(
        common::fake_machine_identity() == (Some(CLIENT_ID.to_owned()), Some(SECRET.to_owned())),
        "both halves are stored trimmed"
    );
}

#[tokio::test]
async fn set_machine_identity_refuses_a_blank_half_and_stores_nothing() {
    let _keyring = common::mock_keyring().await;
    let (_root, backend) = offline("secrets-blank-half").await;
    for (client_id, client_secret) in [("   ", SECRET), (CLIENT_ID, " \t "), ("", "")] {
        let (request, message) = failed_of(
            serve(
                &backend,
                &StoreRequest::SetMachineIdentity(identity_entry(client_id, client_secret)),
            )
            .await,
        );
        assert_eq!(request, "set_machine_identity");
        assert_eq!(message, IDENTITY_INCOMPLETE);
    }
    assert_eq!(common::fake_machine_identity(), (None, None));
}

#[tokio::test]
async fn a_failed_secret_write_is_failed_and_leaves_no_half() {
    let _keyring = common::mock_keyring().await;
    common::refuse_fake_store(secret::INFISICAL_CLIENT_SECRET_USER);
    let (_root, backend) = offline("secrets-refused").await;
    let (request, message) = failed_of(
        serve(
            &backend,
            &StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET)),
        )
        .await,
    );
    assert_eq!(request, "set_machine_identity");
    assert!(message.contains("infisical-client-secret"), "{message}");
    assert!(!message.contains(SECRET), "{message}");
    assert_eq!(common::fake_machine_identity(), (None, None));
}

#[tokio::test]
async fn clear_machine_identity_removes_both_halves() {
    let _keyring = common::mock_keyring().await;
    secret::set_machine_identity(&MachineIdentity::new(CLIENT_ID, SECRET)).expect("stores");
    let (_root, backend) = offline("secrets-clear-identity").await;
    let reply = serve(&backend, &StoreRequest::ClearMachineIdentity).await;
    assert_eq!(
        keyring_written_of(reply, "clear_machine_identity").identity,
        IdentityState::NotStored
    );
    assert_eq!(common::fake_machine_identity(), (None, None));
}

#[tokio::test]
async fn clear_infisical_url_removes_the_url() {
    let _keyring = common::mock_keyring().await;
    secret::set_infisical_url("https://x.example").expect("stores");
    let (_root, backend) = offline("secrets-clear-url").await;
    let reply = serve(&backend, &StoreRequest::ClearInfisicalUrl).await;
    assert_eq!(
        keyring_written_of(reply, "clear_infisical_url").url,
        UrlState::NotStored
    );
    assert_eq!(secret::get_infisical_url().expect("the fake reads"), None);
}

// ---------------------------------------------------------------------------------------------
// Debug never prints what was typed (D4, D9, A-6)
// ---------------------------------------------------------------------------------------------

#[test]
fn no_secret_request_prints_what_was_typed() {
    let identity = StoreRequest::SetMachineIdentity(identity_entry(CLIENT_ID, SECRET));
    let qdrant = StoreRequest::SetQdrantApiKey(Redacted::new(QDRANT_KEY.to_owned()));
    for shown in [
        format!("{identity:?}"),
        format!("{qdrant:?}"),
        format!("{:?}", envelope(1, identity.clone())),
        format!("{:?}", envelope(2, qdrant.clone())),
    ] {
        for value in [SECRET, CLIENT_ID, QDRANT_KEY] {
            assert!(!shown.contains(value), "{shown}");
        }
        assert!(shown.contains("<redacted>"), "{shown}");
    }
}

/// A-6: the key field is masked, so `text()` is `None` and the old submit sent `""`, which the
/// worker reads as "clear". The typed key is now what is sent.
#[tokio::test]
async fn a_typed_qdrant_key_is_sent_whole_and_redacted() {
    let bench = SectionBench::new().await;
    let mut section = QdrantSection::new();
    bench.reply(&mut section, &StoreReply::Qdrant(qdrant_stored()));
    let _ = bench.drained();

    bench.key(&mut section, "j");
    assert_eq!(bench.key(&mut section, "e"), Handled::Consumed);
    for c in QDRANT_KEY.chars() {
        bench.key(&mut section, &c.to_string());
    }
    bench.key(&mut section, "Enter");

    let requests: Vec<StoreRequest> = bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect();
    match requests.as_slice() {
        [StoreRequest::SetQdrantApiKey(key)] => {
            assert_eq!(key.expose(), QDRANT_KEY);
            let shown = format!("{key:?}");
            assert!(!shown.contains(QDRANT_KEY), "{shown}");
        }
        other => panic!("exactly one key write, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// The provider check (D5, A-2, A-5)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn check_secret_provider_answers_server_ok() {
    let source = FakeSecretSource::new(Arc::new(FakeSecretProvider::resolving(&[])));
    let (served, reply) = check_through(Some(Arc::new(source))).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    match provider_outcome(reply) {
        Ok(ProviderHealth { server_ok, .. }) => assert!(server_ok),
        Err(err) => panic!("the fake is healthy: {err}"),
    }
}

#[tokio::test]
async fn check_secret_provider_passes_a_refused_login_through() {
    let source = FakeSecretSource::new(Arc::new(RefusingHealth));
    let (_, reply) = check_through(Some(Arc::new(source))).await;
    assert_eq!(provider_outcome(reply), Err(SecretError::BadCredentials));
}

#[tokio::test]
async fn check_secret_provider_passes_a_source_refusal_through() {
    let source = FakeSecretSource::failing(SecretError::NoIdentity);
    let (_, reply) = check_through(Some(Arc::new(source))).await;
    assert_eq!(provider_outcome(reply), Err(SecretError::NoIdentity));
}

#[tokio::test]
async fn check_secret_provider_without_a_source_is_failed_with_one_sentence() {
    let (served, reply) = check_through(None).await;
    assert!(reply.is_none(), "nothing deferred");
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, CHECK_SECRET_PROVIDER);
            assert_eq!(message, NO_SOURCE_TO_CHECK);
        }
        other => panic!("a runtime with no source refuses: {other:?}"),
    }
}

#[tokio::test]
async fn a_harness_without_an_agent_runtime_refuses_the_provider_check_by_name() {
    let mut harness = Harness::demo();
    harness.drive().await;
    harness
        .app()
        .update(Action::Store(StoreRequest::CheckSecretProvider));
    harness.drive().await;
    assert_eq!(
        harness.app().status.as_deref(),
        Some("check_secret_provider: no agent runtime in this harness")
    );
}
