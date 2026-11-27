//! MOD-9 M1 templates and M3 skills.

use super::*;

// ------------------------------------------------------------------------------------------------
// MOD-9 milestone 1: the template writer (plan D1-D4, blueprint D16-D18)
// ------------------------------------------------------------------------------------------------
//
// The bodies below are plain `const`s and never a `format!`-style string: `{{` is an escape
// there. The two-writer race at one head needs two sessions, so it is not a case here: it is the
// Postgres race case in `htui-store`'s tests (blueprint D30).

/// A template to append with a fresh id, authored by the fixture user.
pub(super) fn new_template(project: ProjectId, name: &str, body: &str) -> NewPromptTemplate {
    NewPromptTemplate {
        id: PromptTemplateId::new(),
        project_id: project,
        name: name.to_owned(),
        body: body.to_owned(),
        created_by: ids::USER,
    }
}

/// MOD-9 plan D1, D3, blueprint D16: the head version is the token. A save at the head appends
/// `head + 1` with the caller's body and author; a second save from the same token finds the new
/// head; a token on a name with no row is `NotFound`, `Some(0)` included (F-B's regression: the
/// first SQL shape inserted v1 there while `MemStore` refused).
pub(super) async fn prompt_template_append_is_a_cas_on_the_head<S: WriteStore>(store: &S) {
    const CASE: &str = "prompt_template_append_is_a_cas_on_the_head";
    const A: &str = "Implement {{item_key}}, edit A.\n\n{{item}}\n";
    const B: &str = "Implement {{item_key}}, edit B.\n\n{{item}}\n";

    let v2 = applied(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", A), Some(1))
            .await
            .expect(CASE),
    );
    assert_eq!(v2.version, 2, "{CASE}: a save at head v1 appends v2");
    assert_eq!(v2.body, A, "{CASE}: v2 carries the saved body");
    assert_eq!(v2.name, "implement", "{CASE}: under the saved name");
    assert_eq!(
        v2.project_id,
        ids::PROJECT_HTUI,
        "{CASE}: in the saved project"
    );
    assert_eq!(v2.created_by, ids::USER, "{CASE}: authored by the caller");

    let head = stale(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", B), Some(1))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (head.version, head.body.as_str()),
        (2, A),
        "{CASE}: a spent token finds v2 with the first body"
    );

    let v3 = applied(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", B), Some(2))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v3.version, v3.body.as_str()),
        (3, B),
        "{CASE}: a save at head v2 appends v3"
    );

    for token in [7, 0] {
        let missing = store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "no-such", A), Some(token))
            .await;
        assert!(
            matches!(
                missing,
                Err(StoreError::NotFound {
                    entity: "prompt_template",
                    ..
                })
            ),
            "{CASE}: Some({token}) on a name with no row is NotFound, got {missing:?}"
        );
    }
}

/// MOD-9 plan D1: a name with no row starts at version 1 under `None`, and `None` is itself a
/// token - "I expect no row" - so it is `Stale` once the name has one, a seeded reserved name
/// included.
pub(super) async fn prompt_template_new_name_starts_at_one<S: WriteStore>(store: &S) {
    const CASE: &str = "prompt_template_new_name_starts_at_one";
    const TRIAGE: &str = "Triage {{item_key}}.\n\n{{item}}\n";
    const AGAIN: &str = "Triage {{item_key}} again.\n\n{{item}}\n";
    const JUDGE: &str = "Pick one.\n\n{{candidates}}\n";

    let v1 = applied(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "triage", TRIAGE), None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v1.version, v1.name.as_str(), v1.body.as_str()),
        (1, "triage", TRIAGE),
        "{CASE}: a new name starts at v1"
    );

    let head = stale(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "triage", AGAIN), None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (head.version, head.body.as_str()),
        (1, TRIAGE),
        "{CASE}: `None` on a name that now has a row finds v1"
    );

    let judge = stale(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "judge", JUDGE), None)
            .await
            .expect(CASE),
    );
    assert_eq!(judge.version, 1, "{CASE}: the seeded judge is at v1");
    assert_eq!(
        Some(judge.body.as_str()),
        crate::prompt::body_of("judge"),
        "{CASE}: and carries the seeded body"
    );
}

/// MOD-9 plan D4, blueprint D18: the store refuses what `parse` refuses, in the name's role, and
/// an invalid name; a spent token answers `Stale` before any of that; an unknown project or
/// author is a `Constraint`. A save at the head after the refusals lands at v2, so none of them
/// wrote.
pub(super) async fn prompt_template_refuses_what_parse_refuses<S: WriteStore>(store: &S) {
    const CASE: &str = "prompt_template_refuses_what_parse_refuses";
    const TYPO: &str = "Implement {{itme}}.\n";
    const NO_CANDIDATES: &str = "no candidates here\n";
    const GOOD: &str = "Implement {{item_key}}.\n\n{{item}}\n";

    let constraint =
        |outcome: Result<CasOutcome<PromptTemplate>, StoreError>, needle: &str, what: &str| {
            match outcome {
                Err(StoreError::Constraint(message)) => assert!(
                    message.contains(needle),
                    "{CASE}: {what}: the refusal names `{needle}`, got {message:?}"
                ),
                other => panic!("{CASE}: {what} is Constraint, got {other:?}"),
            }
        };

    constraint(
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", TYPO), Some(1))
            .await,
        "unknown prompt placeholder",
        "a misspelt placeholder",
    );
    constraint(
        store
            .append_prompt_template(
                new_template(ids::PROJECT_HTUI, "judge", NO_CANDIDATES),
                Some(1),
            )
            .await,
        "must use candidates",
        "a judge body without its candidates",
    );
    for name in ["", " plan"] {
        constraint(
            store
                .append_prompt_template(new_template(ids::PROJECT_HTUI, name, GOOD), None)
                .await,
            "prompt_template.name",
            "a blank or untrimmed name",
        );
    }
    // Postgres `text` cannot hold U+0000 (`22021`), so both stores refuse it by rule, not by column.
    constraint(
        store
            .append_prompt_template(
                new_template(ids::PROJECT_HTUI, "implement", "Implement {{item}}.\0\n"),
                Some(1),
            )
            .await,
        "prompt_template.body",
        "a body with a NUL",
    );
    constraint(
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "a\0b", GOOD), None)
            .await,
        "prompt_template.name",
        "a name with a NUL",
    );
    // Under a token the head is read first (D18), and no row can be named with a NUL: the token's
    // answer, `NotFound`, never the name's. `PgStore` skips that read rather than bind the NUL
    // (`22021`).
    let missing = store
        .append_prompt_template(new_template(ids::PROJECT_HTUI, "a\0b", GOOD), Some(1))
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "prompt_template",
                ..
            })
        ),
        "{CASE}: a NUL name under a token is NotFound, got {missing:?}"
    );

    let head = stale(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", TYPO), Some(7))
            .await
            .expect(CASE),
    );
    assert_eq!(
        head.version, 1,
        "{CASE}: a spent token is Stale before the body is judged"
    );

    let v2 = applied(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", GOOD), Some(1))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v2.version, v2.body.as_str()),
        (2, GOOD),
        "{CASE}: the refusals wrote nothing, so the head was still v1"
    );

    let unknown = store
        .append_prompt_template(new_template(ProjectId::new(), "implement", GOOD), None)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::Constraint(_))),
        "{CASE}: a project that names no row is Constraint, got {unknown:?}"
    );

    // At the current head, so only the author can refuse it: `app_user`'s FK on Postgres,
    // `require_user` on `MemStore`.
    let mut stranger = new_template(ids::PROJECT_HTUI, "implement", GOOD);
    stranger.created_by = UserId::new();
    let unknown = store.append_prompt_template(stranger, Some(2)).await;
    assert!(
        matches!(unknown, Err(StoreError::Constraint(_))),
        "{CASE}: a created_by that names no app_user is Constraint, got {unknown:?}"
    );
    let head = stale(
        CASE,
        store
            .append_prompt_template(new_template(ids::PROJECT_HTUI, "implement", GOOD), Some(1))
            .await
            .expect(CASE),
    );
    assert_eq!(head.version, 2, "{CASE}: the unknown author wrote nothing");
}

// ------------------------------------------------------------------------------------------------
// MOD-9 milestone 3: the skill writers (plan D75-D79)
// ------------------------------------------------------------------------------------------------
//
// Every writer is a compare-and-set whose token is checked first (D75). The refusal sentences are
// the pure helpers of `store::traits` (blueprint D88), so each refusal below is asserted by a
// needle out of that sentence, the same on both stores. The two-session races (two appends at one
// head, two attaches of one key) need two sessions, so they are not cases here: they are the
// two-session tests in `htui-store`'s `tests/`.

/// A skill to create with a fresh id, an empty description and a `{}` source, authored by the
/// fixture user.
pub(super) fn new_skill(name: &str, body: &str) -> NewSkill {
    NewSkill {
        id: SkillId::new(),
        name: name.to_owned(),
        description: String::new(),
        body: body.to_owned(),
        source: json!({}),
        created_by: ids::USER,
    }
}

/// A version to append with a `{}` source, authored by the fixture user.
pub(super) fn version(body: &str) -> NewSkillVersion {
    NewSkillVersion {
        body: body.to_owned(),
        source: json!({}),
        created_by: ids::USER,
    }
}

/// An attachment with no pin, no globs and no languages.
pub(super) fn attachment(activation: Activation, position: i32) -> Attachment {
    Attachment {
        pinned_version: None,
        position,
        activation,
        globs: Vec::new(),
        languages: Vec::new(),
    }
}

/// The natural key of one attachment.
pub(super) fn key(
    skill: SkillId,
    project: Option<ProjectId>,
    phase: Option<PhaseId>,
) -> BindingKey {
    BindingKey {
        target: BindingRef::Skill(skill),
        workspace: None,
        project,
        item_kind: None,
        phase,
    }
}

/// The natural key of one attachment at any of the five levels (MOD-127 D2).
pub(super) fn key_at(
    skill: SkillId,
    workspace: Option<WorkspaceId>,
    project: Option<ProjectId>,
    item_kind: Option<ItemKindId>,
    phase: Option<PhaseId>,
) -> BindingKey {
    BindingKey {
        target: BindingRef::Skill(skill),
        workspace,
        project,
        item_kind,
        phase,
    }
}

/// A `Constraint` whose sentence carries `needle`, or a panic naming the case and what was tried.
pub(super) fn constraint_with<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    needle: &str,
    what: &str,
) {
    match outcome {
        Err(StoreError::Constraint(message)) => assert!(
            message.contains(needle),
            "{case}: {what}: the refusal names `{needle}`, got {message:?}"
        ),
        other => panic!("{case}: {what} is Constraint, got {other:?}"),
    }
}

/// A `NotFound` on `entity`, or a panic naming the case and what was tried.
pub(super) fn not_found_on<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    entity: &str,
    what: &str,
) {
    match outcome {
        Err(StoreError::NotFound { entity: found, .. }) if found == entity => {}
        other => panic!("{case}: {what} is NotFound on `{entity}`, got {other:?}"),
    }
}

/// MOD-9 plan D75, D77: a skill is created with its version 1 in one write, and reads back
/// through the three readers in their orders (D91). A bad name, a taken name, a blank body and an
/// unknown author are each refused and write nothing.
pub(super) async fn skill_create_reads_back_with_version_one<S: WriteStore>(store: &S) {
    const CASE: &str = "skill_create_reads_back_with_version_one";
    const BODY: &str = "Write in the active voice.";

    let (skill, v1) = store
        .create_skill(new_skill("docs-style", BODY))
        .await
        .expect(CASE);
    assert_eq!(skill.name, "docs-style", "{CASE}: the name as given");
    assert_eq!(skill.description, "", "{CASE}: the description as given");
    assert_eq!(
        skill.created_by,
        ids::USER,
        "{CASE}: authored by the caller"
    );
    assert_eq!(
        skill.created_at, skill.updated_at,
        "{CASE}: a new row has not been edited"
    );
    assert_eq!(
        v1,
        SkillVersion {
            skill_id: skill.id,
            version: 1,
            body: BODY.to_owned(),
            source: json!({}),
            created_by: ids::USER,
            created_at: v1.created_at,
        },
        "{CASE}: version 1 carries the body, the source and the author"
    );

    let names = |skills: Vec<Skill>| skills.into_iter().map(|row| row.name).collect::<Vec<_>>();
    assert_eq!(
        names(store.skills().await.expect(CASE)),
        ["docs-style", "rust-style", "tests"],
        "{CASE}: the library in name byte order"
    );
    assert_eq!(
        store.skill_versions(skill.id).await.expect(CASE),
        [v1],
        "{CASE}: the new skill has exactly its version 1"
    );
    assert_eq!(
        store
            .skill_versions(ids::SKILL_RUST_STYLE)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        [1, 2],
        "{CASE}: a fixture skill's versions ascend"
    );
    assert!(
        store
            .skill_versions(SkillId::new())
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an unknown skill has no version"
    );

    constraint_with(
        CASE,
        store.create_skill(new_skill("Docs", BODY)).await,
        "skill.name",
        "an upper-case name",
    );
    constraint_with(
        CASE,
        store.create_skill(new_skill("tests", BODY)).await,
        "`tests` already exists",
        "a taken name",
    );
    constraint_with(
        CASE,
        store.create_skill(new_skill("blank", "  \n")).await,
        "a skill needs text",
        "a blank body",
    );
    let mut stranger = new_skill("stranger", BODY);
    stranger.created_by = UserId::new();
    let unknown = store.create_skill(stranger).await;
    assert!(
        matches!(unknown, Err(StoreError::Constraint(_))),
        "{CASE}: a created_by that names no app_user is Constraint, got {unknown:?}"
    );
    // The author is looked at before the name: a stranger taking a taken name is refused for the
    // author, on both stores.
    let mut stranger = new_skill("tests", BODY);
    stranger.created_by = UserId::new();
    constraint_with(
        CASE,
        store.create_skill(stranger).await,
        "references no app_user",
        "an unknown author with a taken name",
    );
    let mut twin = new_skill("docs-twin", BODY);
    twin.id = skill.id;
    constraint_with(
        CASE,
        store.create_skill(twin).await,
        &already_exists("skill", skill.id),
        "a taken id",
    );
    assert_eq!(
        store.skills().await.expect(CASE).len(),
        3,
        "{CASE}: the refusals wrote nothing"
    );
}

/// MOD-9 plan D76 (OQ-17): a rename is a compare-and-set on `updated_at`. A spent token is
/// `Stale` even for a name that would be refused; a fresh one into a taken or invalid name is
/// `Constraint`; an unknown id is `NotFound`. Versions do not move.
pub(super) async fn skill_update_is_a_compare_and_set_and_refuses_a_taken_name<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "skill_update_is_a_compare_and_set_and_refuses_a_taken_name";
    let rename = |name: &str| SkillPatch {
        name: Some(name.to_owned()),
        description: None,
    };

    let row = store
        .skills()
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.name == "rust-style")
        .expect("the fixture holds rust-style");

    let renamed = applied(
        CASE,
        store
            .update_skill(row.id, row.updated_at, rename("rust-house"))
            .await
            .expect(CASE),
    );
    assert_eq!(renamed.name, "rust-house", "{CASE}: the name changed");
    assert_eq!(
        renamed.description, row.description,
        "{CASE}: a `None` description is left alone"
    );
    assert!(
        renamed.updated_at > row.updated_at,
        "{CASE}: the edit moved the token"
    );

    let now = stale(
        CASE,
        store
            .update_skill(
                row.id,
                row.updated_at,
                SkillPatch {
                    name: None,
                    description: Some("x".to_owned()),
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(now, renamed, "{CASE}: a spent token finds the renamed row");

    constraint_with(
        CASE,
        store
            .update_skill(row.id, renamed.updated_at, rename("tests"))
            .await,
        "`tests` already exists",
        "a rename into a taken name",
    );
    let spent = store
        .update_skill(row.id, row.updated_at, rename("A B"))
        .await
        .expect(CASE);
    assert!(
        matches!(spent, CasOutcome::Stale(_)),
        "{CASE}: a spent token is Stale before the name is judged, got {spent:?}"
    );
    constraint_with(
        CASE,
        store
            .update_skill(row.id, renamed.updated_at, rename("a--b"))
            .await,
        "skill.name",
        "a doubled hyphen",
    );
    not_found_on(
        CASE,
        store
            .update_skill(SkillId::new(), row.updated_at, rename("x"))
            .await,
        "skill",
        "an unknown id",
    );
    assert_eq!(
        store
            .skill_versions(row.id)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        [1, 2],
        "{CASE}: a rename writes no version"
    );
}

/// MOD-9 plan D75, D77, blueprint D89: the head version is the token of an append. A spent head
/// is `Stale` with the head as it is, even for a blank body; a blank body at the head and an
/// unknown author are `Constraint`; an unknown skill is `NotFound`. (A skill with no version at
/// all needs a hand-written row, so that arm is `a_skill_with_no_version_takes_version_one_at_zero`
/// in `mem.rs`.)
pub(super) async fn skill_version_append_is_a_compare_and_set_on_the_head<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "skill_version_append_is_a_compare_and_set_on_the_head";

    let v3 = applied(
        CASE,
        store
            .add_skill_version(ids::SKILL_RUST_STYLE, 2, version("v3 body"))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (v3.skill_id, v3.version, v3.body.as_str()),
        (ids::SKILL_RUST_STYLE, 3, "v3 body"),
        "{CASE}: an append at head v2 writes v3"
    );
    assert_eq!(v3.source, json!({}), "{CASE}: the source as given");
    assert_eq!(v3.created_by, ids::USER, "{CASE}: authored by the caller");

    let head = stale(
        CASE,
        store
            .add_skill_version(ids::SKILL_RUST_STYLE, 2, version("other"))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (head.version, head.body.as_str()),
        (3, "v3 body"),
        "{CASE}: a spent head finds v3"
    );
    let spent = store
        .add_skill_version(ids::SKILL_RUST_STYLE, 2, version(" "))
        .await
        .expect(CASE);
    assert!(
        matches!(spent, CasOutcome::Stale(_)),
        "{CASE}: a spent head is Stale before the body is judged, got {spent:?}"
    );
    constraint_with(
        CASE,
        store
            .add_skill_version(ids::SKILL_RUST_STYLE, 3, version("\t\n"))
            .await,
        "a skill needs text",
        "a blank body at the head",
    );
    let mut stranger = version("v4 body");
    stranger.created_by = UserId::new();
    let unknown = store
        .add_skill_version(ids::SKILL_RUST_STYLE, 3, stranger)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::Constraint(_))),
        "{CASE}: a created_by that names no app_user is Constraint, got {unknown:?}"
    );
    not_found_on(
        CASE,
        store
            .add_skill_version(SkillId::new(), 0, version("body"))
            .await,
        "skill",
        "an unknown skill",
    );
    assert_eq!(
        store
            .skill_versions(ids::SKILL_RUST_STYLE)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        [1, 2, 3],
        "{CASE}: one append landed, the refusals wrote nothing"
    );
}

/// MOD-9 plan D75, D78, blueprint D90: attach, change and detach at one natural key, each a
/// compare-and-set on the row's `updated_at`, with `None` meaning "I expect no row". A spent
/// token is `Stale` with the row as it is (or `None` when it is gone); a change keeps the id.
pub(super) async fn skill_binding_attach_change_detach_are_compare_and_set<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "skill_binding_attach_change_detach_are_compare_and_set";
    let global = key(ids::SKILL_TESTS, None, None);

    let row = applied(
        CASE,
        store
            .set_skill_binding(
                global,
                None,
                BindingChange::Attach(attachment(Activation::Always, 3)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        (row.target, row.project_id, row.phase_id),
        (BindingRef::Skill(ids::SKILL_TESTS), None, None),
        "{CASE}: a global row"
    );
    assert_eq!(
        (row.position, row.activation, row.pinned_version),
        (3, Activation::Always, None),
        "{CASE}: the attachment as given"
    );
    assert_eq!(
        store.skill_bindings(BindingHome::Global).await.expect(CASE),
        std::slice::from_ref(&row),
        "{CASE}: the global rows"
    );

    let again = stale(
        CASE,
        store
            .set_skill_binding(
                global,
                None,
                BindingChange::Attach(attachment(Activation::Always, 5)),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(again.as_ref(), Some(&row), "{CASE}: `None` finds the row");

    let row2 = applied(
        CASE,
        store
            .set_skill_binding(
                global,
                Some(row.updated_at),
                BindingChange::Attach(attachment(Activation::Off, 4)),
            )
            .await
            .expect(CASE),
    )
    .expect("a change carries its row");
    assert_eq!(row2.id, row.id, "{CASE}: a change keeps the row's id");
    assert_eq!(
        (row2.position, row2.activation),
        (4, Activation::Off),
        "{CASE}: the change landed"
    );
    assert!(
        row2.updated_at > row.updated_at,
        "{CASE}: the change moved the token"
    );

    for change in [
        BindingChange::Attach(attachment(Activation::Always, 9)),
        BindingChange::Detach,
    ] {
        let now = stale(
            CASE,
            store
                .set_skill_binding(global, Some(row.updated_at), change.clone())
                .await
                .expect(CASE),
        );
        assert_eq!(
            now.as_ref(),
            Some(&row2),
            "{CASE}: a spent token finds the changed row ({change:?})"
        );
    }

    let gone = applied(
        CASE,
        store
            .set_skill_binding(global, Some(row2.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(gone, None, "{CASE}: a detach carries no row");
    assert!(
        store
            .skill_bindings(BindingHome::Global)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the global row is gone"
    );
    let none = stale(
        CASE,
        store
            .set_skill_binding(global, Some(row2.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(
        none, None,
        "{CASE}: a token on a key with no row is Stale(None)"
    );
    let nothing = applied(
        CASE,
        store
            .set_skill_binding(global, None, BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(
        nothing, None,
        "{CASE}: detaching nothing under `None` applies"
    );

    let phase = key(
        ids::SKILL_RUST_STYLE,
        Some(ids::PROJECT_HTUI),
        Some(ids::PHASE_HTUI_IMPLEMENT),
    );
    let demo = stale(
        CASE,
        store
            .set_skill_binding(
                phase,
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    )
    .expect("the fixture's phase row");
    assert_eq!(
        demo.id,
        ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE,
        "{CASE}: `None` on the fixture's phase key finds its row"
    );
    let token = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE)
        .expect("the fixture's phase row reads back")
        .updated_at;
    let pinned = applied(
        CASE,
        store
            .set_skill_binding(
                phase,
                Some(token),
                BindingChange::Attach(Attachment {
                    pinned_version: Some(2),
                    ..Attachment::of(&demo)
                }),
            )
            .await
            .expect(CASE),
    )
    .expect("a change carries its row");
    assert_eq!(pinned.pinned_version, Some(2), "{CASE}: re-pinned to v2");
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [
            ids::BINDING_HTUI_RUST_STYLE,
            ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE,
            ids::BINDING_HTUI_TESTS,
        ],
        "{CASE}: a project's rows by skill id, then phase id with the project row first (D91)"
    );
}

/// MOD-9 plan D78, D79: every rule of the attachment writer refuses with its sentence and writes
/// nothing; an unknown skill, project or phase is `NotFound`; a spent token is `Stale` before the
/// input is judged; and a qualified glob naming a repo of the project lands.
pub(super) async fn skill_binding_refuses_by_rule<S: WriteStore>(store: &S) {
    const CASE: &str = "skill_binding_refuses_by_rule";
    store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE);
    let read_all = || async {
        (
            store.skill_bindings(BindingHome::Global).await.expect(CASE),
            store
                .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
                .await
                .expect(CASE),
            store
                .skill_bindings(BindingHome::Project(ids::PROJECT_AGY))
                .await
                .expect(CASE),
        )
    };
    let before = read_all().await;

    let agy = key(ids::SKILL_TESTS, Some(ids::PROJECT_AGY), None);
    let with = |edit: fn(&mut Attachment)| {
        let mut change = attachment(Activation::Always, 0);
        edit(&mut change);
        BindingChange::Attach(change)
    };
    let refusals: [(BindingKey, BindingChange, &str, &str); 15] = [
        (
            key_at(
                ids::SKILL_TESTS,
                Some(ids::WORKSPACE_PLATFORM),
                Some(ids::PROJECT_HTUI),
                None,
                None,
            ),
            with(|_| {}),
            "takes no other scope",
            "a workspace key with a project key",
        ),
        (
            key_at(
                ids::SKILL_TESTS,
                Some(ids::WORKSPACE_PLATFORM),
                None,
                Some(ids::KIND_HTUI_FEAT),
                None,
            ),
            with(|_| {}),
            "takes no other scope",
            "a workspace key with an item-kind key",
        ),
        (
            key_at(
                ids::SKILL_TESTS,
                None,
                Some(ids::PROJECT_AGY),
                Some(ids::KIND_HTUI_FEAT),
                None,
            ),
            with(|_| {}),
            "is not in project",
            "an item kind of another project",
        ),
        (
            key_at(
                ids::SKILL_TESTS,
                None,
                None,
                Some(ids::KIND_HTUI_FEAT),
                None,
            ),
            with(|_| {}),
            "needs its project",
            "an item kind without its project",
        ),
        (
            key_at(
                ids::SKILL_TESTS,
                None,
                Some(ids::PROJECT_HTUI),
                Some(ids::KIND_HTUI_FEAT),
                Some(ids::PHASE_HTUI_IMPLEMENT),
            ),
            with(|_| {}),
            "not both",
            "an item kind with a phase",
        ),
        (
            key_at(
                ids::SKILL_TESTS,
                Some(ids::WORKSPACE_PLATFORM),
                None,
                None,
                None,
            ),
            with(|a| a.globs = vec!["core:**/*.rs".to_owned()]),
            "workspace attachment",
            "a qualified glob on a workspace row",
        ),
        (
            key(
                ids::SKILL_TESTS,
                Some(ids::PROJECT_AGY),
                Some(ids::PHASE_HTUI_IMPLEMENT),
            ),
            with(|_| {}),
            "is not in project",
            "a phase of another project",
        ),
        (
            key(ids::SKILL_TESTS, None, Some(ids::PHASE_HTUI_IMPLEMENT)),
            with(|_| {}),
            "needs its project",
            "a phase without its project",
        ),
        (
            agy,
            with(|a| a.pinned_version = Some(9)),
            "pinned_version",
            "a pin to a missing version",
        ),
        (
            agy,
            with(|a| a.languages = vec!["klingon".to_owned()]),
            "klingon",
            "an unknown language",
        ),
        (
            agy,
            with(|a| a.globs = vec!["src/[a".to_owned()]),
            "src/[a",
            "a glob that does not compile",
        ),
        (
            key(ids::SKILL_TESTS, None, None),
            with(|a| a.globs = vec!["core:**/*.rs".to_owned()]),
            "global attachment",
            "a qualified glob on a global row",
        ),
        (
            agy,
            with(|a| a.globs = vec!["nosuchrepo:**/*.rs".to_owned()]),
            "nosuchrepo",
            "a qualifier naming no repo of the project",
        ),
        (
            agy,
            with(|a| a.activation = Activation::Glob),
            "needs at least one glob",
            "activation glob without a glob",
        ),
        (
            agy,
            with(|a| a.position = -1),
            "0 or more",
            "a negative position",
        ),
    ];
    for (at, change, needle, what) in refusals {
        constraint_with(
            CASE,
            store.set_skill_binding(at, None, change).await,
            needle,
            what,
        );
    }

    let fine = || BindingChange::Attach(attachment(Activation::Always, 0));
    not_found_on(
        CASE,
        store
            .set_skill_binding(key(SkillId::new(), None, None), None, fine())
            .await,
        "skill",
        "an unknown skill",
    );
    not_found_on(
        CASE,
        store
            .set_skill_binding(
                key(ids::SKILL_TESTS, Some(ProjectId::new()), None),
                None,
                fine(),
            )
            .await,
        "project",
        "an unknown project",
    );
    not_found_on(
        CASE,
        store
            .set_skill_binding(
                key(
                    ids::SKILL_TESTS,
                    Some(ids::PROJECT_HTUI),
                    Some(PhaseId::new()),
                ),
                None,
                fine(),
            )
            .await,
        "step_graph_phase",
        "an unknown phase",
    );
    not_found_on(
        CASE,
        store
            .set_skill_binding(
                key_at(ids::SKILL_TESTS, Some(WorkspaceId::new()), None, None, None),
                None,
                fine(),
            )
            .await,
        "workspace",
        "an unknown workspace",
    );
    not_found_on(
        CASE,
        store
            .set_skill_binding(
                key_at(
                    ids::SKILL_TESTS,
                    None,
                    Some(ids::PROJECT_HTUI),
                    Some(ItemKindId::new()),
                    None,
                ),
                None,
                fine(),
            )
            .await,
        "item_kind",
        "an unknown item kind",
    );
    let spent = store
        .set_skill_binding(
            key(ids::SKILL_TESTS, Some(ids::PROJECT_HTUI), None),
            None,
            with(|a| a.globs = vec!["src/[a".to_owned()]),
        )
        .await
        .expect(CASE);
    assert!(
        matches!(spent, CasOutcome::Stale(Some(_))),
        "{CASE}: `None` on the fixture's project row is Stale before the glob is judged, got \
         {spent:?}"
    );

    assert_eq!(
        read_all().await,
        before,
        "{CASE}: the refusals wrote nothing"
    );

    let landed = applied(
        CASE,
        store
            .set_skill_binding(
                key(
                    ids::SKILL_TESTS,
                    Some(ids::PROJECT_HTUI),
                    Some(ids::PHASE_HTUI_IMPLEMENT),
                ),
                None,
                with(|a| {
                    a.activation = Activation::Glob;
                    a.globs = vec!["core:**/*.rs".to_owned()];
                }),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        landed.globs,
        ["core:**/*.rs"],
        "{CASE}: a qualifier naming a repo of the project lands"
    );
    let on_kind = applied(
        CASE,
        store
            .set_skill_binding(
                key_at(
                    ids::SKILL_TESTS,
                    None,
                    Some(ids::PROJECT_HTUI),
                    Some(ids::KIND_HTUI_FEAT),
                    None,
                ),
                None,
                with(|a| {
                    a.activation = Activation::Glob;
                    a.globs = vec!["core:**/*.rs".to_owned()];
                }),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        on_kind.globs,
        ["core:**/*.rs"],
        "{CASE}: a qualifier naming a repo of the project lands on an item-kind row too"
    );
}

/// MOD-127 D2, D6: a workspace row and an item-kind row attach, change and detach as the older
/// levels do (compare-and-set on `updated_at`, the id kept), each lists at its own home and not at
/// the others, and a project's listing orders item-kind rows after the phase rows of one skill.
pub(super) async fn skill_binding_workspace_and_item_kind_levels_attach_change_detach<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "skill_binding_workspace_and_item_kind_levels_attach_change_detach";
    let workspace = key_at(
        ids::SKILL_TESTS,
        Some(ids::WORKSPACE_PLATFORM),
        None,
        None,
        None,
    );
    let on_kind = key_at(
        ids::SKILL_TESTS,
        None,
        Some(ids::PROJECT_HTUI),
        Some(ids::KIND_HTUI_FEAT),
        None,
    );

    let ws_row = applied(
        CASE,
        store
            .set_skill_binding(
                workspace,
                None,
                BindingChange::Attach(attachment(Activation::Always, 3)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        (
            ws_row.target,
            ws_row.workspace_id,
            ws_row.project_id,
            ws_row.item_kind_id,
            ws_row.phase_id
        ),
        (
            BindingRef::Skill(ids::SKILL_TESTS),
            Some(ids::WORKSPACE_PLATFORM),
            None,
            None,
            None
        ),
        "{CASE}: a workspace row carries only its workspace"
    );
    assert_eq!(
        store
            .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
            .await
            .expect(CASE),
        std::slice::from_ref(&ws_row),
        "{CASE}: the workspace lists it"
    );
    assert!(
        store
            .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_GRAPHICS))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: another workspace does not"
    );
    assert!(
        store
            .skill_bindings(BindingHome::Global)
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the global listing does not"
    );
    assert!(
        !store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == ws_row.id),
        "{CASE}: a project's listing does not"
    );
    let again = stale(
        CASE,
        store
            .set_skill_binding(
                workspace,
                None,
                BindingChange::Attach(attachment(Activation::Always, 5)),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        again.as_ref(),
        Some(&ws_row),
        "{CASE}: `None` finds the workspace row"
    );
    let ws_row2 = applied(
        CASE,
        store
            .set_skill_binding(
                workspace,
                Some(ws_row.updated_at),
                BindingChange::Attach(attachment(Activation::Off, 4)),
            )
            .await
            .expect(CASE),
    )
    .expect("a change carries its row");
    assert_eq!(ws_row2.id, ws_row.id, "{CASE}: a change keeps the id");
    assert_eq!(
        (ws_row2.position, ws_row2.activation),
        (4, Activation::Off),
        "{CASE}: the change landed"
    );
    let spent = stale(
        CASE,
        store
            .set_skill_binding(workspace, Some(ws_row.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent.as_ref(),
        Some(&ws_row2),
        "{CASE}: a spent token finds the changed row"
    );
    let gone = applied(
        CASE,
        store
            .set_skill_binding(workspace, Some(ws_row2.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(gone, None, "{CASE}: a detach carries no row");
    assert!(
        store
            .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the workspace row is gone"
    );

    let kind_row = applied(
        CASE,
        store
            .set_skill_binding(
                on_kind,
                None,
                BindingChange::Attach(attachment(Activation::Always, 3)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        (
            kind_row.workspace_id,
            kind_row.project_id,
            kind_row.item_kind_id,
            kind_row.phase_id
        ),
        (
            None,
            Some(ids::PROJECT_HTUI),
            Some(ids::KIND_HTUI_FEAT),
            None
        ),
        "{CASE}: an item-kind row carries its project and its kind"
    );
    // The fixture's `tests` row sits at the project level, so the same skill now has a project
    // row, a phase row and an item-kind row; the listing puts NULL item kinds first, then the
    // phase rows' NULL kind among them (D6).
    let phase_row = applied(
        CASE,
        store
            .set_skill_binding(
                key(
                    ids::SKILL_TESTS,
                    Some(ids::PROJECT_HTUI),
                    Some(ids::PHASE_HTUI_IMPLEMENT),
                ),
                None,
                BindingChange::Attach(attachment(Activation::Always, 1)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .into_iter()
            .filter(|row| row.target == BindingRef::Skill(ids::SKILL_TESTS))
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [ids::BINDING_HTUI_TESTS, phase_row.id, kind_row.id],
        "{CASE}: one skill's rows by item kind then phase, NULLs first (D6)"
    );
    assert!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_AGY))
            .await
            .expect(CASE)
            .iter()
            .all(|row| row.item_kind_id != Some(ids::KIND_HTUI_FEAT)),
        "{CASE}: another project does not list it"
    );
    let kind_row2 = applied(
        CASE,
        store
            .set_skill_binding(
                on_kind,
                Some(kind_row.updated_at),
                BindingChange::Attach(attachment(Activation::Off, 7)),
            )
            .await
            .expect(CASE),
    )
    .expect("a change carries its row");
    assert_eq!(kind_row2.id, kind_row.id, "{CASE}: a change keeps the id");
    let spent = stale(
        CASE,
        store
            .set_skill_binding(on_kind, Some(kind_row.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent.as_ref(),
        Some(&kind_row2),
        "{CASE}: a spent token finds the changed item-kind row"
    );
    let gone = applied(
        CASE,
        store
            .set_skill_binding(on_kind, Some(kind_row2.updated_at), BindingChange::Detach)
            .await
            .expect(CASE),
    );
    assert_eq!(gone, None, "{CASE}: a detach carries no row");
    assert!(
        !store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == kind_row.id),
        "{CASE}: the item-kind row is gone and the phase row stays"
    );
}

/// MOD-127 D3: `toolbox_binding.workspace_id ... ON DELETE CASCADE`: deleting a workspace takes
/// its attachments and no other level's, and the reach it reports counts them: the count shown
/// before the delete is the count the delete takes.
pub(super) async fn workspace_delete_takes_its_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "workspace_delete_takes_its_bindings";
    let workspace = store
        .create_workspace(new_workspace("doomed"))
        .await
        .expect(CASE);
    let global_before = store.skill_bindings(BindingHome::Global).await.expect(CASE);
    let project_before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    for skill in [ids::SKILL_TESTS, ids::SKILL_RUST_STYLE] {
        applied(
            CASE,
            store
                .set_skill_binding(
                    key_at(skill, Some(workspace.id), None, None, None),
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 0)),
                )
                .await
                .expect(CASE),
        );
    }
    assert_eq!(
        store
            .skill_bindings(BindingHome::Workspace(workspace.id))
            .await
            .expect(CASE)
            .len(),
        2,
        "{CASE}: the workspace holds two attachments"
    );
    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a workspace that exists has a reach"));
    assert_eq!(
        reach.skill_bindings, 2,
        "{CASE}: the reach counts the workspace's own two attachments"
    );

    let report = store.delete_workspace(workspace.id).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before the act are the counts the act took (PRD D13)"
    );

    assert!(
        store
            .skill_bindings(BindingHome::Workspace(workspace.id))
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: the delete took them"
    );
    assert_eq!(
        store.skill_bindings(BindingHome::Global).await.expect(CASE),
        global_before,
        "{CASE}: the global rows stand"
    );
    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE),
        project_before,
        "{CASE}: a project's rows stand"
    );
}

/// MOD-127 D3: `toolbox_binding.item_kind_id ... ON DELETE CASCADE`: deleting an item kind takes
/// its attachments and leaves the project's other rows alone.
pub(super) async fn item_kind_delete_takes_its_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "item_kind_delete_takes_its_bindings";
    let fresh = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "SPEC",
            "specification",
            ids::GRAPH_HTUI_ANA,
        ))
        .await
        .expect(CASE);
    let before = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE);
    let row = applied(
        CASE,
        store
            .set_skill_binding(
                key_at(
                    ids::SKILL_TESTS,
                    None,
                    Some(ids::PROJECT_HTUI),
                    Some(fresh.id),
                    None,
                ),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .iter()
            .any(|other| other.id == row.id),
        "{CASE}: the kind's row lists under its project"
    );

    store.delete_item_kind(fresh.id).await.expect(CASE);

    assert_eq!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE),
        before,
        "{CASE}: the delete took the kind's row and no other"
    );
}

/// MOD-127 D3, D6: an item-kind row carries its project, so the project's delete reach counts it
/// and the delete takes it.
pub(super) async fn project_delete_reach_counts_item_kind_bindings<S: WriteStore>(store: &S) {
    const CASE: &str = "project_delete_reach_counts_item_kind_bindings";
    let before = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_AGY))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a project that exists has a reach"));
    applied(
        CASE,
        store
            .set_skill_binding(
                key_at(
                    ids::SKILL_TESTS,
                    None,
                    Some(ids::PROJECT_AGY),
                    Some(ids::KIND_AGY_FEAT),
                    None,
                ),
                None,
                BindingChange::Attach(attachment(Activation::Always, 0)),
            )
            .await
            .expect(CASE),
    );
    let after = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_AGY))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a project that exists has a reach"));
    assert_eq!(
        after.skill_bindings,
        before.skill_bindings + 1,
        "{CASE}: the reach counts the item-kind row"
    );
    let done = store.delete_project(ids::PROJECT_AGY).await.expect(CASE);
    assert_eq!(
        done.skill_bindings, after.skill_bindings,
        "{CASE}: the counts shown before the act are the counts the act took"
    );
}

/// MOD-9 plan D73, D74, D78: the writer stores the canonical globs (typed, trimmed, empties
/// dropped, then the languages' globs, first of each kept) and the languages trimmed, lowercased
/// and deduplicated. Re-saving a stored row as typed (the clone's shape, D80) changes neither.
pub(super) async fn skill_binding_stores_expanded_globs_and_languages_as_typed<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "skill_binding_stores_expanded_globs_and_languages_as_typed";
    store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", true))
        .await
        .expect(CASE);
    let at = key(
        ids::SKILL_TESTS,
        Some(ids::PROJECT_HTUI),
        Some(ids::PHASE_HTUI_IMPLEMENT),
    );
    let typed = |list: &[&str]| list.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();

    let row = applied(
        CASE,
        store
            .set_skill_binding(
                at,
                None,
                BindingChange::Attach(Attachment {
                    globs: typed(&[" core:src/** ", "", "**/*.rs"]),
                    languages: typed(&[" Rust ", "rust", "toml"]),
                    ..attachment(Activation::Glob, 0)
                }),
            )
            .await
            .expect(CASE),
    )
    .expect("an attach carries its row");
    assert_eq!(
        row.globs,
        ["core:src/**", "**/*.rs", "**/Cargo.toml", "**/*.toml"],
        "{CASE}: typed globs first, then the languages' globs, each once"
    );
    assert_eq!(
        row.languages,
        ["rust", "toml"],
        "{CASE}: languages trimmed, lowercased, each once"
    );

    let again = applied(
        CASE,
        store
            .set_skill_binding(
                at,
                Some(row.updated_at),
                BindingChange::Attach(Attachment::of(&row)),
            )
            .await
            .expect(CASE),
    )
    .expect("a change carries its row");
    assert_eq!(
        (&again.globs, &again.languages),
        (&row.globs, &row.languages),
        "{CASE}: a stored row re-saved as typed is the same attachment"
    );
}
