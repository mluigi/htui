//! The `drafts` topic of `migrations`.

use super::*;

/// MOD-112 M5 plan D1: `0050_item_drafts.sql` over a v49 schema holding a project, a kind, an
/// item, its run and a step. A pending draft is admitted and numbered in order; each CHECK refuses
/// the one bad row it names (`23514`), and one item is minted by at most one draft; deleting the
/// accepted item clears `item_id`, and deleting the run deletes its drafts. The table's comment
/// says it is not mirrored, and every column carries a `MOD-112 M5 D1:` comment.
#[tokio::test]
async fn migration_0050_creates_item_draft() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(49, &db.pool)
        .await
        .expect("apply 0001 through 0049");
    let pool = &db.pool;
    let user = insert_user(pool, "mod112m5").await;
    let pk = plant_project_kind(pool, user, "drafts").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let minted = plant_item(pool, pk, 2, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-18T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v49 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v49 step");

    MIGRATOR.run_to(50, pool).await.expect("apply 0050");

    let (first, first_number) = insert_draft(pool, pk, (run, step), "a draft", "why")
        .await
        .expect("a pending draft is admitted");
    let (second, second_number) = insert_draft(pool, pk, (run, step), "another", "")
        .await
        .expect("a second pending draft is admitted");
    assert!(
        second_number > first_number,
        "number increases: {first_number}, then {second_number}"
    );
    let (status, created): (String, bool) =
        sqlx::query_as("SELECT status, created_at IS NOT NULL FROM item_draft WHERE id = $1")
            .bind(first)
            .fetch_one(pool)
            .await
            .expect("read the draft");
    assert_eq!(
        (status.as_str(), created),
        ("pending", true),
        "a new row is pending and stamped"
    );

    let update = async |sql: &'static str, extra: Option<uuid::Uuid>| {
        sqlx::query(sql)
            .bind(first)
            .bind(extra)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for (sql, extra, constraint, what) in [
        (
            "UPDATE item_draft SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            Some(user),
            "chk_item_draft_status",
            "an unknown status",
        ),
        (
            "UPDATE item_draft SET status = 'rejected' WHERE id = $1 AND $2::uuid IS NULL",
            None,
            "chk_item_draft_decided",
            "a decided draft with no decider or time",
        ),
        (
            "UPDATE item_draft SET decided_by = $2 WHERE id = $1",
            Some(user),
            "chk_item_draft_decided",
            "a pending draft with a decider",
        ),
        (
            "UPDATE item_draft SET item_id = $2 WHERE id = $1",
            Some(minted),
            "chk_item_draft_item",
            "a pending draft with an item",
        ),
        (
            "UPDATE item_draft SET reason = 'no' WHERE id = $1 AND $2::uuid IS NULL",
            None,
            "chk_item_draft_reason",
            "a pending draft with a reason",
        ),
    ] {
        let err = update(sql, extra).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    for (title, body, constraint, what) in [
        (
            "   ".to_owned(),
            String::new(),
            "chk_item_draft_title",
            "a blank title (btrim trims spaces only; the store trims the rest)",
        ),
        (
            "x".repeat(257),
            String::new(),
            "chk_item_draft_title",
            "a 257-byte title",
        ),
        (
            "fine".to_owned(),
            "x".repeat(16 * 1024 + 1),
            "chk_item_draft_body",
            "a body over 16 KiB",
        ),
    ] {
        let err = insert_draft(pool, pk, (run, step), &title, &body)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    insert_draft(
        pool,
        pk,
        (run, step),
        &"x".repeat(256),
        &"x".repeat(16 * 1024),
    )
    .await
    .expect("a title and body at their caps are admitted");

    let accept = async |draft: uuid::Uuid, item: uuid::Uuid| {
        sqlx::query(
            "UPDATE item_draft SET status = 'accepted', item_id = $2, decided_by = $3, \
             decided_at = clock_timestamp() WHERE id = $1",
        )
        .bind(draft)
        .bind(item)
        .bind(user)
        .execute(pool)
        .await
        .map(|_| ())
    };
    accept(first, minted)
        .await
        .expect("an acceptance is admitted");
    let err = accept(second, minted)
        .await
        .expect_err("a second draft naming the same item");
    assert_refused_by(err, "uq_item_draft_item", "two drafts minting one item");

    let item_of = async |draft: uuid::Uuid| -> Option<uuid::Uuid> {
        sqlx::query_scalar("SELECT item_id FROM item_draft WHERE id = $1")
            .bind(draft)
            .fetch_one(pool)
            .await
            .expect("read the draft's item")
    };
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(minted)
        .execute(pool)
        .await
        .expect("delete the minted item");
    assert_eq!(item_of(first).await, None, "a deleted item clears item_id");

    let table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('item_draft'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("read the table comment");
    assert!(
        table
            .as_deref()
            .is_some_and(|text| text.ends_with("Not mirrored.")),
        "the table comment says it is not mirrored, got {table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'item_draft'::regclass AND a.attnum > 0 AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-112 M5 D1: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("read the column comments");
    assert!(
        uncommented.is_empty(),
        "every column's comment starts `MOD-112 M5 D1: `, these do not: {uncommented:?}"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM item_draft")
        .fetch_one(pool)
        .await
        .expect("count drafts");
    assert_eq!(left, 0, "the run's drafts went with it");

    db.drop_db().await;
}

/// A raw `requirement_draft` row for `0058_requirement_drafts.sql`'s test: the columns a case
/// varies; `project`, the run and the step are the insert's arguments.
#[derive(Clone)]
struct RawRequirementDraft {
    op: String,
    target: Option<uuid::Uuid>,
    base: Option<i32>,
    body: Option<String>,
    rationale: Option<String>,
    priority: Option<String>,
    why: String,
}

impl RawRequirementDraft {
    /// A row of `op` with a why and nothing else.
    fn of(op: &str) -> Self {
        Self {
            op: op.to_owned(),
            target: None,
            base: None,
            body: None,
            rationale: None,
            priority: None,
            why: "because".to_owned(),
        }
    }

    /// An `amend` of `target` at version 1 that sets the body.
    fn amend(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            base: Some(1),
            body: Some("a better body".to_owned()),
            ..Self::of("amend")
        }
    }

    /// A `withdraw` of `target` at version 1.
    fn withdraw(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            base: Some(1),
            ..Self::of("withdraw")
        }
    }

    /// A `split` of `target`.
    fn split(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            ..Self::of("split")
        }
    }
}

/// Inserts `draft` as a pending `requirement_draft` of `project`, proposed by `run`'s `step`, and
/// answers its id and number.
async fn insert_requirement_draft(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    (run, step): (uuid::Uuid, uuid::Uuid),
    draft: &RawRequirementDraft,
) -> Result<(uuid::Uuid, i64), sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO requirement_draft (id, op, project_id, target_id, base_version, body, \
                                        rationale, priority, why, run_id, step_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id, number",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(&draft.op)
    .bind(project)
    .bind(draft.target)
    .bind(draft.base)
    .bind(&draft.body)
    .bind(&draft.rationale)
    .bind(&draft.priority)
    .bind(&draft.why)
    .bind(run)
    .bind(step)
    .fetch_one(pool)
    .await
}

/// Inserts a part of `draft` at `position` in `area` with `body`, `rationale` and `priority`
/// (the columns' defaults when `None`).
async fn insert_requirement_draft_part(
    pool: &sqlx::PgPool,
    draft: uuid::Uuid,
    position: i16,
    area: uuid::Uuid,
    (body, rationale, priority): (&str, Option<&str>, Option<&str>),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO requirement_draft_part (draft_id, position, area_id, body, rationale, \
                                             priority) \
         VALUES ($1, $2, $3, $4, COALESCE($5, ''), COALESCE($6, 'must'))",
    )
    .bind(draft)
    .bind(position)
    .bind(area)
    .bind(body)
    .bind(rationale)
    .bind(priority)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-118 M4 D1: `0058_requirement_drafts.sql` over a v57 schema holding a project, an item
/// run and its step, requirements and areas in two projects. Each operation's shape is admitted;
/// every CHECK refuses the one bad row it names (`23514`); the draft numbers come from
/// `item_draft`'s sequence, so an item draft and a requirement draft never share a number;
/// a part's position, texts, priority and minted requirement are checked and its minted
/// requirement is unique; the cascades (the target, the area, the minted requirement, the run
/// and the project) hold; and the comments say it is not mirrored and every column carries a
/// `MOD-118 M4 D1:` comment.
#[tokio::test]
async fn migration_0058_creates_requirement_draft() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(57, &db.pool)
        .await
        .expect("apply 0001 through 0057");
    let pool = &db.pool;
    let user = insert_user(pool, "mod118m4").await;
    let pk = plant_project_kind(pool, user, "drafts").await;
    let other = plant_project_kind(pool, user, "others").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-25T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v57 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v57 step");
    let area = insert_requirement_area(pool, pk.0, "ENT").await;
    let other_area = insert_requirement_area(pool, other.0, "DRV").await;
    let head = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("plant a requirement");
    let minted = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(2),
        "R-ENT-2",
        None,
        None,
        user,
    )
    .await
    .expect("plant a second requirement");

    MIGRATOR.run_to(58, pool).await.expect("apply 0058");
    let proposer = (run, step);

    // The shared number space: an item draft, a requirement draft, an item draft.
    let (_, item_one) = insert_draft(pool, pk, proposer, "an item draft", "why")
        .await
        .expect("an item draft is admitted");
    let (new_draft, number) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::of("new"))
            .await
            .expect("a new draft with no target is admitted");
    let (_, item_two) = insert_draft(pool, pk, proposer, "another item draft", "why")
        .await
        .expect("a second item draft is admitted");
    assert_eq!(
        (number, item_two),
        (item_one + 1, item_one + 2),
        "one sequence numbers both kinds of draft: draft:<n> names one draft"
    );
    let (status, created): (String, bool) = sqlx::query_as(
        "SELECT status, created_at IS NOT NULL FROM requirement_draft WHERE id = $1",
    )
    .bind(new_draft)
    .fetch_one(pool)
    .await
    .expect("read the draft");
    assert_eq!(
        (status.as_str(), created),
        ("pending", true),
        "a new row is pending and stamped"
    );

    // Each operation's shape is admitted.
    let refining = RawRequirementDraft {
        target: Some(head),
        ..RawRequirementDraft::of("new")
    };
    insert_requirement_draft(pool, pk.0, proposer, &refining)
        .await
        .expect("a new draft that refines a requirement");
    let (amend, _) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::amend(head))
            .await
            .expect("an amend of the body");
    for (what, draft) in [
        (
            "an amend of the rationale alone",
            RawRequirementDraft {
                body: None,
                rationale: Some(String::new()),
                ..RawRequirementDraft::amend(head)
            },
        ),
        (
            "an amend of the priority alone",
            RawRequirementDraft {
                body: None,
                priority: Some("later".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
        ),
        ("a withdraw", RawRequirementDraft::withdraw(head)),
    ] {
        insert_requirement_draft(pool, pk.0, proposer, &draft)
            .await
            .unwrap_or_else(|err| panic!("{what} is admitted: {err}"));
    }
    let (split, _) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::split(head))
            .await
            .expect("a split of a requirement");

    // Each CHECK refuses the one bad row it names; Postgres tests them in name order.
    for (draft, constraint, what) in [
        (
            RawRequirementDraft::of("merge"),
            "chk_requirement_draft_op",
            "an unknown op",
        ),
        (
            RawRequirementDraft {
                body: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with nothing to change",
        ),
        (
            RawRequirementDraft {
                base: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with no base version",
        ),
        (
            RawRequirementDraft {
                target: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with no target",
        ),
        (
            RawRequirementDraft {
                body: Some("x".to_owned()),
                ..RawRequirementDraft::withdraw(head)
            },
            "chk_requirement_draft_shape",
            "a withdraw with a body",
        ),
        (
            RawRequirementDraft {
                base: None,
                ..RawRequirementDraft::withdraw(head)
            },
            "chk_requirement_draft_shape",
            "a withdraw with no base version",
        ),
        (
            RawRequirementDraft {
                base: Some(1),
                ..RawRequirementDraft::split(head)
            },
            "chk_requirement_draft_shape",
            "a split with a base version",
        ),
        (
            RawRequirementDraft {
                target: None,
                ..RawRequirementDraft::split(head)
            },
            "chk_requirement_draft_shape",
            "a split with no target",
        ),
        (
            RawRequirementDraft {
                base: Some(1),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_shape",
            "a new draft with a base version",
        ),
        (
            RawRequirementDraft {
                body: Some("x".to_owned()),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_shape",
            "a new draft with a body beside its part",
        ),
        (
            RawRequirementDraft {
                priority: Some("urgent".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_priority",
            "an unknown priority",
        ),
        (
            RawRequirementDraft {
                body: Some("   ".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_body",
            "a blank body",
        ),
        (
            RawRequirementDraft {
                body: Some("x".repeat(16 * 1024 + 1)),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_body",
            "a body over 16 KiB",
        ),
        (
            RawRequirementDraft {
                rationale: Some("x".repeat(16 * 1024 + 1)),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_rationale",
            "a rationale over 16 KiB",
        ),
        (
            RawRequirementDraft {
                why: "   ".to_owned(),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_why",
            "a blank why",
        ),
        (
            RawRequirementDraft {
                why: "x".repeat(2049),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_why",
            "a why over 2 KiB",
        ),
    ] {
        let err = insert_requirement_draft(pool, pk.0, proposer, &draft)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    insert_requirement_draft(
        pool,
        pk.0,
        proposer,
        &RawRequirementDraft {
            body: Some("x".repeat(16 * 1024)),
            rationale: Some("x".repeat(16 * 1024)),
            why: "x".repeat(2048),
            ..RawRequirementDraft::amend(head)
        },
    )
    .await
    .expect("texts at their caps are admitted");

    // The decision columns: a status moves with its decider and time, `applied_version` follows
    // an accepted amend or withdraw, `reason` a rejection.
    let update = async |sql: &'static str, id: uuid::Uuid, extra: Option<uuid::Uuid>| {
        sqlx::query(sql)
            .bind(id)
            .bind(extra)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for (sql, id, extra, constraint, what) in [
        (
            "UPDATE requirement_draft SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_status",
            "an unknown status",
        ),
        (
            "UPDATE requirement_draft SET status = 'rejected' WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_decided",
            "a decided draft with no decider or time",
        ),
        (
            "UPDATE requirement_draft SET decided_by = $2 WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_decided",
            "a pending draft with a decider",
        ),
        (
            "UPDATE requirement_draft SET applied_version = 2 WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_applied",
            "a pending draft with an applied version",
        ),
        (
            "UPDATE requirement_draft SET reason = 'no' WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_reason",
            "a pending draft with a reason",
        ),
        (
            "UPDATE requirement_draft SET status = 'accepted', applied_version = 2, \
             decided_by = $2, decided_at = clock_timestamp() WHERE id = $1",
            new_draft,
            Some(user),
            "chk_requirement_draft_applied",
            "an accepted new draft with an applied version",
        ),
        (
            "UPDATE requirement_draft SET status = 'rejected', decided_by = $2, \
             decided_at = clock_timestamp(), reason = repeat('x', 1025) WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_reason",
            "a reason over 1 KiB",
        ),
        (
            "UPDATE requirement_draft SET status = 'accepted', reason = 'no', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_reason",
            "an accepted draft with a reason",
        ),
    ] {
        let err = update(sql, id, extra).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    update(
        "UPDATE requirement_draft SET status = 'accepted', applied_version = 2, decided_by = $2, \
         decided_at = clock_timestamp() WHERE id = $1",
        amend,
        Some(user),
    )
    .await
    .expect("an accepted amend with an applied version is admitted");
    update(
        "UPDATE requirement_draft SET status = 'rejected', decided_by = $2, \
         decided_at = clock_timestamp(), reason = repeat('x', 1024) WHERE id = $1",
        split,
        Some(user),
    )
    .await
    .expect("a rejection with a 1 KiB reason is admitted");

    // Parts: the defaults, the position, the texts, the priority, one row per position, and a
    // minted requirement named by at most one part.
    insert_requirement_draft_part(pool, new_draft, 0, area, ("a requirement", None, None))
        .await
        .expect("a part with the defaults is admitted");
    let (rationale, priority, minted_id): (String, String, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT rationale, priority, minted_id FROM requirement_draft_part WHERE draft_id = $1",
    )
    .bind(new_draft)
    .fetch_one(pool)
    .await
    .expect("read the part");
    assert_eq!(
        (rationale.as_str(), priority.as_str(), minted_id),
        ("", "must", None),
        "a part defaults to no rationale, `must` and nothing minted"
    );
    for (position, area_id, texts, constraint, what) in [
        (
            8,
            area,
            ("x".to_owned(), "", "must"),
            "chk_requirement_draft_part_position",
            "a ninth position",
        ),
        (
            -1,
            area,
            ("x".to_owned(), "", "must"),
            "chk_requirement_draft_part_position",
            "a negative position",
        ),
        (
            1,
            area,
            ("  ".to_owned(), "", "must"),
            "chk_requirement_draft_part_body",
            "a blank body",
        ),
        (
            1,
            area,
            ("x".repeat(16 * 1024 + 1), "", "must"),
            "chk_requirement_draft_part_body",
            "a body over 16 KiB",
        ),
        (
            1,
            area,
            ("x".to_owned(), "", "urgent"),
            "chk_requirement_draft_part_priority",
            "an unknown priority",
        ),
        (
            0,
            area,
            ("x".to_owned(), "", "must"),
            "requirement_draft_part_pkey",
            "a second part at one position",
        ),
        (
            1,
            uuid::Uuid::now_v7(),
            ("x".to_owned(), "", "must"),
            "requirement_draft_part_area_id_fkey",
            "a part naming no area",
        ),
    ] {
        let err = insert_requirement_draft_part(
            pool,
            new_draft,
            position,
            area_id,
            (&texts.0, Some(texts.1), Some(texts.2)),
        )
        .await
        .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    let long_rationale = "x".repeat(16 * 1024 + 1);
    let err =
        insert_requirement_draft_part(pool, new_draft, 1, area, ("x", Some(&long_rationale), None))
            .await
            .expect_err("a rationale over 16 KiB");
    assert_refused_by(
        err,
        "chk_requirement_draft_part_rationale",
        "a rationale over 16 KiB",
    );
    insert_requirement_draft_part(pool, split, 0, area, ("first", Some("why"), Some("later")))
        .await
        .expect("a split's first part");
    insert_requirement_draft_part(pool, split, 1, other_area, ("second", None, None))
        .await
        .expect("a split's part in another project's area");
    insert_requirement_draft_part(pool, split, 7, area, ("eighth", None, None))
        .await
        .expect("a part at the last position");

    let mint = async |draft: uuid::Uuid, position: i16, requirement: uuid::Uuid| {
        sqlx::query(
            "UPDATE requirement_draft_part SET minted_id = $3 \
              WHERE draft_id = $1 AND position = $2",
        )
        .bind(draft)
        .bind(position)
        .bind(requirement)
        .execute(pool)
        .await
        .map(|_| ())
    };
    mint(split, 0, minted)
        .await
        .expect("a part naming its minted requirement");
    let err = mint(split, 1, minted)
        .await
        .expect_err("two parts minting one requirement");
    assert_refused_by(
        err,
        "uq_requirement_draft_part_minted",
        "two parts minting one requirement",
    );

    let comments = async |table: &str| -> (Option<String>, Vec<String>) {
        let on_table = sqlx::query_scalar("SELECT obj_description($1::regclass, 'pg_class')")
            .bind(table)
            .fetch_one(pool)
            .await
            .expect("read the table comment");
        let uncommented = sqlx::query_scalar(
            "SELECT a.attname::text FROM pg_attribute a \
              WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped \
                AND coalesce(col_description(a.attrelid, a.attnum), '') \
                    NOT LIKE 'MOD-118 M4 D1: %' \
              ORDER BY a.attnum",
        )
        .bind(table)
        .fetch_all(pool)
        .await
        .expect("read the column comments");
        (on_table, uncommented)
    };
    for table in ["requirement_draft", "requirement_draft_part"] {
        let (on_table, uncommented) = comments(table).await;
        assert!(
            on_table
                .as_deref()
                .is_some_and(|text| text.ends_with("Not mirrored.")),
            "{table}'s comment says it is not mirrored, got {on_table:?}"
        );
        assert!(
            uncommented.is_empty(),
            "every column of {table} has a comment starting `MOD-118 M4 D1: `, these do not: \
             {uncommented:?}"
        );
    }

    // The cascades. A part follows its area; a minted requirement's deletion clears `minted_id`.
    let parts_of = async |draft: uuid::Uuid| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM requirement_draft_part WHERE draft_id = $1")
            .bind(draft)
            .fetch_one(pool)
            .await
            .expect("count parts")
    };
    assert_eq!(parts_of(split).await, 3, "the split has three parts");
    sqlx::query("DELETE FROM requirement_area WHERE id = $1")
        .bind(other_area)
        .execute(pool)
        .await
        .expect("delete the other project's area");
    assert_eq!(
        parts_of(split).await,
        2,
        "deleting a part's area deletes the part"
    );
    sqlx::query("DELETE FROM requirement WHERE id = $1")
        .bind(minted)
        .execute(pool)
        .await
        .expect("delete the minted requirement");
    let minted_after: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT minted_id FROM requirement_draft_part WHERE draft_id = $1 AND position = 0",
    )
    .bind(split)
    .fetch_one(pool)
    .await
    .expect("read the part");
    assert_eq!(
        minted_after, None,
        "deleting the minted requirement clears minted_id and keeps the part"
    );

    let drafts = async |sql: &'static str, id: uuid::Uuid| -> i64 {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("count drafts")
    };
    let of_target = "SELECT count(*) FROM requirement_draft WHERE target_id = $1";
    assert!(
        drafts(of_target, head).await > 0,
        "drafts name the head as their target"
    );
    sqlx::query("DELETE FROM requirement WHERE id = $1")
        .bind(head)
        .execute(pool)
        .await
        .expect("delete the target requirement");
    assert_eq!(
        drafts(of_target, head).await,
        0,
        "deleting a target deletes the drafts that name it"
    );
    assert_eq!(
        parts_of(split).await,
        0,
        "and the parts of a draft that went"
    );

    // The owner project: a draft goes with it.
    let (owned, _) =
        insert_requirement_draft(pool, other.0, proposer, &RawRequirementDraft::of("new"))
            .await
            .expect("a draft of the other project");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(other.0)
        .execute(pool)
        .await
        .expect("delete the other project");
    assert_eq!(
        drafts(
            "SELECT count(*) FROM requirement_draft WHERE id = $1",
            owned
        )
        .await,
        0,
        "deleting the project deletes its drafts"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM requirement_draft")
        .fetch_one(pool)
        .await
        .expect("count drafts");
    assert_eq!(left, 0, "the run's drafts went with it");

    db.drop_db().await;
}
