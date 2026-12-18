//! Authz matrix and integrity, proven by RLS alone: every statement runs as `coincraft_app`
//! inside `as_user`. Refused INSERT / WITH CHECK = 42501, refused UPDATE/DELETE = 0 rows,
//! trigger refusal = 23514. Entry moves, authorship, category kind, transfer pairs and user
//! deletes are covered in `db::tests`.

use crate::{
    db::as_user,
    testutil::{self, Fx},
};
use sqlx::PgPool;
use uuid::Uuid;

fn code(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Who {
    Owner,
    Editor,
    Viewer,
    Stranger,
}

fn uid(fx: &Fx, w: Who) -> Uuid {
    match w {
        Who::Owner => fx.owner,
        Who::Editor => fx.editor,
        Who::Viewer => fx.viewer,
        Who::Stranger => fx.stranger,
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn authz_matrix(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    use Who::*;
    // (who, sees, writes entries, manages account/shares)
    for (w, sees, writes, manages) in [
        (Owner, true, true, true),
        (Editor, true, true, false),
        (Viewer, true, false, false),
        (Stranger, false, false, false),
    ] {
        let u = uid(&fx, w);
        let n = |b: bool| if b { 1i64 } else { 0 };

        // read: account, entry, its tag link, the owner's category and tag through the entry
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let reads = [
            (
                "account",
                sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM account WHERE id = $1"#,
                    fx.acc
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            ),
            (
                "entry",
                sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM entry WHERE id = $1"#,
                    fx.entry
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            ),
            (
                "entry_tag",
                sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM entry_tag WHERE entry_id = $1"#,
                    fx.entry
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            ),
            (
                "category",
                sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM category WHERE id = $1"#,
                    fx.own_cat
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            ),
            (
                "tag",
                sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM tag WHERE id = $1"#, fx.tag)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap(),
            ),
        ];
        for (table, got) in reads {
            assert_eq!(got, n(sees), "{w:?} read {table}");
        }
        // grants: the owner sees both, a grantee only their own row
        let mut grants = sqlx::query_scalar!(
            "SELECT user_id FROM account_share WHERE account_id = $1",
            fx.acc
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        grants.sort();
        let mut want = match w {
            Owner => vec![fx.editor, fx.viewer],
            Editor => vec![fx.editor],
            Viewer => vec![fx.viewer],
            Stranger => vec![],
        };
        want.sort();
        assert_eq!(grants, want, "{w:?} read account_share");
        tx.rollback().await.unwrap();

        // insert entry
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let r = sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', -1, 'CRC', now(), $2)",
            fx.acc,
            u
        )
        .execute(&mut *tx)
        .await;
        if writes {
            assert!(r.is_ok(), "{w:?} insert entry: {r:?}");
        } else {
            assert_eq!(
                code(&r.unwrap_err()).as_deref(),
                Some("42501"),
                "{w:?} insert entry"
            );
        }
        tx.rollback().await.unwrap();

        // add a tag link (the owner's tag, so only RLS decides)
        let mut tx = as_user(&st.pool, uid(&fx, Owner)).await.unwrap();
        let t2 = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'otro') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let r = sqlx::query!(
            "INSERT INTO entry_tag (entry_id, tag_id) VALUES ($1, $2)",
            fx.entry,
            t2
        )
        .execute(&mut *tx)
        .await;
        if writes {
            assert!(r.is_ok(), "{w:?} link tag: {r:?}");
        } else {
            assert_eq!(
                code(&r.unwrap_err()).as_deref(),
                Some("42501"),
                "{w:?} link tag"
            );
        }
        tx.rollback().await.unwrap();
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!("DELETE FROM tag WHERE id = $1", t2)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // update / delete entry, remove its tag link
        for (what, sql) in [
            (
                "update entry",
                "UPDATE entry SET description = 'x' WHERE id = $1",
            ),
            ("delete entry", "DELETE FROM entry WHERE id = $1"),
            ("unlink tag", "DELETE FROM entry_tag WHERE entry_id = $1"),
        ] {
            let mut tx = as_user(&st.pool, u).await.unwrap();
            // test-only raw SQL: same statement shape for every case in the table
            let r = sqlx::query(sql)
                .bind(fx.entry)
                .execute(&mut *tx)
                .await
                .unwrap();
            assert_eq!(r.rows_affected(), n(writes) as u64, "{w:?} {what}");
            tx.rollback().await.unwrap();
        }

        // account rename / delete, share change / remove: owner only
        for (what, sql) in [
            (
                "rename account",
                "UPDATE account SET name = 'X' WHERE id = $1",
            ),
            (
                "change share",
                "UPDATE account_share SET permission = 'view' WHERE account_id = $1",
            ),
            (
                "remove shares",
                "DELETE FROM account_share WHERE account_id = $1",
            ),
            ("delete account", "DELETE FROM account WHERE id = $1"),
        ] {
            let mut tx = as_user(&st.pool, u).await.unwrap();
            // test-only raw SQL: same statement shape for every case in the table
            let r = sqlx::query(sql)
                .bind(fx.acc)
                .execute(&mut *tx)
                .await
                .unwrap();
            assert_eq!(r.rows_affected() > 0, manages, "{w:?} {what}");
            tx.rollback().await.unwrap();
        }

        // the owner's category and tag: only the owner renames or deletes them
        for (what, sql, id) in [
            (
                "rename category",
                "UPDATE category SET name = 'X' WHERE id = $1",
                fx.own_cat,
            ),
            (
                "rename tag",
                "UPDATE tag SET name = 'X' WHERE id = $1",
                fx.tag,
            ),
            ("delete tag", "DELETE FROM tag WHERE id = $1", fx.tag),
            (
                "delete category",
                "DELETE FROM category WHERE id = $1",
                fx.own_cat,
            ),
        ] {
            let mut tx = as_user(&st.pool, u).await.unwrap();
            // test-only raw SQL: same statement shape for every case in the table
            let r = sqlx::query(sql).bind(id).execute(&mut *tx).await;
            match r {
                Ok(r) => assert_eq!(r.rows_affected() > 0, manages, "{w:?} {what}"),
                // The fixture entry still uses the category: the owner reaches the row and
                // the FK stops the delete; nobody else gets that far.
                Err(e) => assert!(
                    manages && what == "delete category" && code(&e).as_deref() == Some("23503"),
                    "{w:?} {what}: {e:?}"
                ),
            }
            tx.rollback().await.unwrap();
        }

        let mut tx = as_user(&st.pool, u).await.unwrap();
        let r = sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'view')",
            fx.acc,
            fx.stranger
        )
        .execute(&mut *tx)
        .await;
        if manages {
            assert!(r.is_ok(), "owner shares: {r:?}");
        } else {
            assert_eq!(
                code(&r.unwrap_err()).as_deref(),
                Some("42501"),
                "{w:?} adds share"
            );
        }
        tx.rollback().await.unwrap();
    }
}

/// Runs `allowed` then `refused` as `user`, each in its own rolled-back transaction:
/// the first must succeed, the second fail with 42501.
macro_rules! pair {
    ($st:expr, $user:expr, $what:literal, $allowed:expr, $refused:expr) => {{
        let mut tx = as_user(&$st.pool, $user).await.unwrap();
        let r = $allowed.execute(&mut *tx).await;
        assert!(r.is_ok(), "{} (allowed): {r:?}", $what);
        tx.rollback().await.unwrap();
        let mut tx = as_user(&$st.pool, $user).await.unwrap();
        let r = $refused.execute(&mut *tx).await;
        assert_eq!(code(&r.unwrap_err()).as_deref(), Some("42501"), $what);
        tx.rollback().await.unwrap();
    }};
}

#[sqlx::test(migrations = "../../migrations")]
async fn forged_ownership_is_refused(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let other = fx.owner;
    for me in [fx.editor, fx.viewer, fx.stranger] {
        // An account `me` writes: the shared one for the editor, else their own.
        let acc = if me == fx.editor {
            fx.acc
        } else {
            let mut tx = as_user(&st.pool, me).await.unwrap();
            let a = sqlx::query_scalar!(
                "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Mine', 'CRC') RETURNING id",
                me
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            a
        };
        pair!(
            st,
            me,
            "category for someone else",
            sqlx::query!(
                "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'N', 'expense')",
                me
            ),
            sqlx::query!(
                "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'N', 'expense')",
                other
            )
        );
        pair!(
            st,
            me,
            "system category",
            sqlx::query!(
                "INSERT INTO category (owner_id, name, kind, is_system) VALUES ($1, 'N', 'expense', false)",
                me
            ),
            sqlx::query!(
                "INSERT INTO category (owner_id, name, kind, is_system) VALUES ($1, 'N', 'expense', true)",
                me
            )
        );
        pair!(
            st,
            me,
            "tag for someone else",
            sqlx::query!("INSERT INTO tag (owner_id, name) VALUES ($1, 'n')", me),
            sqlx::query!("INSERT INTO tag (owner_id, name) VALUES ($1, 'n')", other)
        );
        pair!(
            st,
            me,
            "account for someone else",
            sqlx::query!(
                "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'N', 'CRC')",
                me
            ),
            sqlx::query!(
                "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'N', 'CRC')",
                other
            )
        );
        pair!(
            st,
            me,
            "entry authored as someone else",
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
                 VALUES ($1, 'expense', -1, 'CRC', now(), $2)",
                acc,
                me
            ),
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
                 VALUES ($1, 'expense', -1, 'CRC', now(), $2)",
                acc,
                other
            )
        );
    }
    pair!(
        st,
        fx.owner,
        "give the account away",
        sqlx::query!("UPDATE account SET name = 'N' WHERE id = $1", fx.acc),
        sqlx::query!(
            "UPDATE account SET owner_id = $2 WHERE id = $1",
            fx.acc,
            fx.editor
        )
    );

    // Move a grant to another account: to the owner's own one is fine, to a stranger's not.
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let mine = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'B', 'CRC') RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let theirs = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'S', 'CRC') RETURNING id",
        fx.stranger
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let move_share = |to: Uuid| {
        sqlx::query!(
            "UPDATE account_share SET account_id = $2 WHERE account_id = $1 AND user_id = $3",
            fx.acc,
            to,
            fx.viewer
        )
    };
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = move_share(mine).execute(&mut *tx).await.unwrap();
    assert_eq!(r.rows_affected(), 1, "move grant to own account");
    tx.rollback().await.unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = move_share(theirs).execute(&mut *tx).await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("42501"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn viewer_sees_only_own_share_row(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let rows = sqlx::query_scalar!(
        "SELECT user_id FROM account_share WHERE account_id = $1",
        fx.acc
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows, [fx.viewer]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn nobody_shares_with_themselves(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = sqlx::query!(
        "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
        fx.acc,
        fx.owner
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("42501"));
    tx.rollback().await.unwrap();
    // nor turns an existing grant into one for themselves
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = sqlx::query!(
        "UPDATE account_share SET user_id = $2 WHERE account_id = $1 AND user_id = $3",
        fx.acc,
        fx.owner,
        fx.viewer
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("42501"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn editor_cannot_move_entry_to_unwritable_account(pool: PgPool) {
    // Moving to another owner's account (trigger, 23514) is in
    // db::tests::editor_cannot_move_owner_entries_to_own_account; this is the same-owner
    // account the editor may only view, which only RLS stops.
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let ro = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'RO', 'CRC') RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'view')",
        ro,
        fx.editor
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let r = sqlx::query!(
        "UPDATE entry SET account_id = $2 WHERE id = $1",
        fx.entry,
        ro
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("42501"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn category_and_tag_must_belong_to_account_owner(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let mine = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Mía', 'expense') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let r = sqlx::query!(
        "UPDATE entry SET category_id = $2 WHERE id = $1",
        fx.entry,
        mine
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("23514"));
    tx.rollback().await.unwrap();

    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let t = sqlx::query_scalar!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, 'mío') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let r = sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id) VALUES ($1, $2)",
        fx.entry,
        t
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("23514"));
    tx.rollback().await.unwrap();

    // income category on an expense entry
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let inc = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Salario', 'income') RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let r = sqlx::query!(
        "UPDATE entry SET category_id = $2 WHERE id = $1",
        fx.entry,
        inc
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("23514"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn sign_rules_hold(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    for (kind, amount) in [("expense", "5"), ("income", "-5"), ("transfer", "0")] {
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let amount: rust_decimal::Decimal = amount.parse().unwrap();
        let r = sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, $2, $3, 'CRC', now(), $4)",
            fx.acc,
            kind,
            amount,
            fx.owner
        )
        .execute(&mut *tx)
        .await;
        assert_eq!(
            code(&r.unwrap_err()).as_deref(),
            Some("23514"),
            "{kind} {amount}"
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn revoked_share_disappears_on_next_request(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let before = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM entry) AS "e!",
                  (SELECT count(*) FROM category WHERE id = $1) AS "c!""#,
        fx.own_cat
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        (before.e, before.c),
        (1, 1),
        "viewer saw entry and category"
    );
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    sqlx::query!(
        "DELETE FROM account_share WHERE account_id = $1 AND user_id = $2",
        fx.acc,
        fx.viewer
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let n = sqlx::query_scalar!(
        r#"SELECT (SELECT count(*) FROM account) + (SELECT count(*) FROM entry)
                + (SELECT count(*) FROM entry_tag) + (SELECT count(*) FROM tag)
                + (SELECT count(*) FROM category WHERE owner_id <> $1) AS "n!""#,
        fx.viewer
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(n, 0);
}

/// What is left of the fixture owner's data (their rows, the fixture account's shares and
/// entries, the fixture entry's tag links), as the superuser.
async fn left_of(pool: &PgPool, fx: &Fx) -> Vec<(&'static str, i64)> {
    let mut out = Vec::new();
    for sql in [
        "SELECT count(*) FROM account WHERE owner_id = $1",
        "SELECT count(*) FROM category WHERE owner_id = $1 AND NOT is_system",
        "SELECT count(*) FROM tag WHERE owner_id = $1",
        "SELECT count(*) FROM account_share WHERE account_id = $2",
        "SELECT count(*) FROM entry WHERE account_id = $2 OR id = $3",
        "SELECT count(*) FROM entry_tag WHERE entry_id = $3",
    ] {
        // test-only raw SQL on the superuser pool: count what is left, same binds per row
        let n: i64 = sqlx::query_scalar(sql)
            .bind(fx.owner)
            .bind(fx.acc)
            .bind(fx.entry)
            .fetch_one(pool)
            .await
            .unwrap();
        out.push((sql, n));
    }
    out
}

/// Fixture before any delete: account, category, tag, 2 shares, entry, tag link.
const FIXTURE_ROWS: [i64; 6] = [1, 1, 1, 2, 1, 1];

fn counts(left: &[(&str, i64)]) -> Vec<i64> {
    left.iter().map(|(_, n)| *n).collect()
}

#[sqlx::test(migrations = "../../migrations")]
async fn owner_account_delete_cascades_for_everyone(pool: PgPool) {
    let st = testutil::state(pool.clone());
    let fx = testutil::shared_fixture(&st).await;
    assert_eq!(counts(&left_of(&pool, &fx).await), FIXTURE_ROWS);
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = sqlx::query!("DELETE FROM account WHERE id = $1", fx.acc)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r.rows_affected(), 1);
    tx.commit().await.unwrap();
    // Account, shares, entries and links gone; the owner keeps their category and tag.
    let left = left_of(&pool, &fx).await;
    assert_eq!(counts(&left), [0, 1, 1, 0, 0, 0], "{left:?}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn owner_delete_cascades_for_everyone(pool: PgPool) {
    let st = testutil::state(pool.clone());
    let fx = testutil::shared_fixture(&st).await;
    assert_eq!(counts(&left_of(&pool, &fx).await), FIXTURE_ROWS);
    // Whole user deleted (admin path), as the app role with no RLS context.
    sqlx::query!("DELETE FROM app_user WHERE id = $1", fx.owner)
        .execute(&st.pool)
        .await
        .unwrap();
    let left = left_of(&pool, &fx).await;
    assert!(left.iter().all(|(_, n)| *n == 0), "{left:?}");
    let system = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM category WHERE owner_id = $1"#,
        fx.owner
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(system, 0, "Shared categories go too");
}

#[sqlx::test(migrations = "../../migrations")]
async fn stranger_sees_zero_rows_everywhere(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    for sql in [
        "SELECT count(*) FROM account",
        "SELECT count(*) FROM account_share",
        "SELECT count(*) FROM entry",
        "SELECT count(*) FROM entry_tag",
        "SELECT count(*) FROM tag",
    ] {
        // test-only raw SQL: one count per table
        let n: i64 = sqlx::query_scalar(sql).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(n, 0, "stranger: {sql}");
    }
    let foreign_cats = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM category WHERE owner_id <> $1"#,
        fx.stranger
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(foreign_cats, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn entry_currency_must_match_account(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = sqlx::query!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
         VALUES ($1, 'expense', -1, 'USD', now(), $2)",
        fx.acc,
        fx.owner
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("23514"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn transfer_pair_must_point_both_ways_at_commit(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let out = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
         VALUES ($1, 'transfer', -5, 'CRC', now(), $2) RETURNING id",
        fx.acc,
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, transfer_pair_id, created_by)
         VALUES ($1, 'transfer', 5, 'CRC', now(), $2, $3)",
        fx.acc,
        out,
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // `out` never points back: commit must fail.
    assert_eq!(
        code(&tx.commit().await.unwrap_err()).as_deref(),
        Some("23514")
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn split_parts_must_sum_at_commit(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await; // fx.entry = expense -1000.0000 in "Comida"
    for (parts, ok) in [
        (vec!["-600", "-400"], true),
        (vec!["-600", "-300"], false),
        (vec!["-1000"], false),
    ] {
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        for a in &parts {
            let a: rust_decimal::Decimal = a.parse().unwrap();
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, category_id, created_by)
                 VALUES ($1, 'expense', $2, 'CRC', now(), $3, $4, $5)",
                fx.acc,
                a,
                fx.entry,
                fx.own_cat,
                fx.owner
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        let r = tx.commit().await;
        assert_eq!(r.is_ok(), ok, "{parts:?}");
        if ok {
            // undo for the next case
            let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
            sqlx::query!("DELETE FROM entry WHERE split_parent_id = $1", fx.entry)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn split_part_rules(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    // income part under an expense parent
    let r = sqlx::query!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, created_by)
         VALUES ($1, 'income', 5, 'CRC', now(), $2, $3)",
        fx.acc,
        fx.entry,
        fx.owner
    )
    .execute(&mut *tx)
    .await;
    assert_eq!(code(&r.unwrap_err()).as_deref(), Some("23514"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn map_category_and_tags_for_editor(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await; // owner has expense "Comida", tag "super"
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let mine = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'comida', 'expense') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let other = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Gym', 'expense') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let t1 = sqlx::query_scalar!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, 'SUPER') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let t2 = sqlx::query_scalar!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, 'solo-mio') RETURNING id",
        fx.editor
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let m = sqlx::query_scalar!("SELECT pw_map_category($1, $2)", fx.acc, mine)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(m, Some(fx.own_cat));
    let shared = sqlx::query_scalar!("SELECT pw_map_category($1, $2)", fx.acc, other)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .unwrap();
    // owner's Shared (system): the editor can't read it by RLS, only gets the id
    assert_ne!(shared, fx.own_cat);
    let tags = sqlx::query_scalar!("SELECT pw_map_tags($1, $2)", fx.acc, &[t1, t2][..])
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tags, vec![fx.tag]);
    tx.rollback().await.unwrap();
    // viewer can't write ⇒ NULL; owner's own category id passed by the editor ⇒ NULL
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let vcat = sqlx::query_scalar!(
        "SELECT id FROM category WHERE owner_id = $1 AND is_system AND kind = 'expense'",
        fx.viewer
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let r = sqlx::query_scalar!("SELECT pw_map_category($1, $2)", fx.acc, vcat)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r, None);
    // viewer and stranger: tags map to '{}', their own category to NULL
    for who in [fx.viewer, fx.stranger] {
        let mut tx = as_user(&st.pool, who).await.unwrap();
        let t = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'super') RETURNING id",
            who
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let tags = sqlx::query_scalar!("SELECT pw_map_tags($1, $2)", fx.acc, &[t][..])
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(tags, Some(vec![]), "{who}");
        let cat = sqlx::query_scalar!(
            "SELECT pw_map_category($1, (SELECT id FROM category
                                         WHERE owner_id = $2 AND is_system AND kind = 'expense'))",
            fx.acc,
            who
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(cat, None, "{who}");
    }
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let r = sqlx::query_scalar!("SELECT pw_map_category($1, $2)", fx.acc, fx.own_cat)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r, None);
}

#[sqlx::test(migrations = "../../migrations")]
async fn account_balance_only_for_those_who_see_the_account(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    for (w, want) in [
        (fx.owner, Some(rust_decimal::Decimal::new(-1000, 0))),
        (fx.editor, Some(rust_decimal::Decimal::new(-1000, 0))),
        (fx.viewer, Some(rust_decimal::Decimal::new(-1000, 0))),
        (fx.stranger, None),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let b = sqlx::query_scalar!("SELECT pw_account_balance($1)", fx.acc)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(b, want, "{w}");
    }
}

async fn attach(st: &crate::AppState, w: Uuid, entry: Uuid, by: Uuid) -> Result<Uuid, sqlx::Error> {
    let mut tx = as_user(&st.pool, w).await.unwrap();
    let id = sqlx::query_scalar!(
        "INSERT INTO attachment (entry_id, created_by, mime, size, sha256)
         VALUES ($1, $2, 'image/png', 67, $3) RETURNING id",
        entry,
        by,
        &[7u8; 32][..]
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await.unwrap();
    Ok(id)
}

#[sqlx::test(migrations = "../../migrations")]
async fn attachment_rls(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let a = attach(&st, fx.owner, fx.entry, fx.owner).await.unwrap();
    for (w, n) in [
        (fx.owner, 1),
        (fx.editor, 1),
        (fx.viewer, 1),
        (fx.stranger, 0),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let got = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM attachment"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(got, n, "{w}");
    }
    for w in [fx.viewer, fx.stranger] {
        let e = attach(&st, w, fx.entry, w).await.unwrap_err();
        assert_eq!(code(&e).as_deref(), Some("42501"), "{w}");
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let del = sqlx::query!("DELETE FROM attachment WHERE id = $1", a)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(del.rows_affected(), 0, "{w}");
    }
    let e = attach(&st, fx.editor, fx.entry, fx.owner)
        .await
        .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "created_by must be the caller"
    );
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query!("UPDATE attachment SET size = 1 WHERE id = $1", a)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"), "no UPDATE grant");
    let b = attach(&st, fx.editor, fx.entry, fx.editor).await.unwrap();
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let del = sqlx::query!("DELETE FROM attachment WHERE id = ANY($1)", &[a, b][..])
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(del.rows_affected(), 2, "editor deletes");
}

#[sqlx::test(migrations = "../../migrations")]
async fn export_rls_is_owner_only(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let id = sqlx::query_scalar!(
        "INSERT INTO export (owner_id, filename, format, size, row_count)
         VALUES ($1, 'a.csv', 'csv', 1, 1) RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // shares reach accounts, never exports
    for (w, n) in [
        (fx.owner, 1),
        (fx.editor, 0),
        (fx.viewer, 0),
        (fx.stranger, 0),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let got = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM export"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(got, n, "{w}");
        let del = sqlx::query!("DELETE FROM export WHERE id = $1", id)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(del.rows_affected(), n as u64, "{w}");
        tx.rollback().await.unwrap();
    }
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let e = sqlx::query!(
        "INSERT INTO export (owner_id, filename, format, size, row_count) VALUES ($1, 'b.csv', 'csv', 1, 1)",
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "cannot insert for another owner"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn trusted_device_rls_is_owner_only(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let id = sqlx::query_scalar!(
        "INSERT INTO trusted_device (user_id, token_hash, expires_at)
         VALUES ($1, '\\x01', now() + interval '1 day') RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for (w, n) in [(fx.owner, 1), (fx.editor, 0), (fx.stranger, 0)] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let got = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM trusted_device"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(got, n, "{w}");
        let del = sqlx::query!("DELETE FROM trusted_device WHERE id = $1", id)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(del.rows_affected(), n as u64, "{w}");
        tx.rollback().await.unwrap();
    }
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let e = sqlx::query!(
        "INSERT INTO trusted_device (user_id, token_hash, expires_at) VALUES ($1, '\\x02', now())",
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "cannot insert for another user"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn oauth_grant_and_code_rls_is_owner_only(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    sqlx::query!(
        "INSERT INTO oauth_client (id, name, redirect_uris) VALUES ('c', 'Claude', '{u}')"
    )
    .execute(&st.pool)
    .await
    .unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let grant = sqlx::query_scalar!(
        "INSERT INTO oauth_grant (user_id, client_id, scopes, refresh_hash, expires_at)
         VALUES ($1, 'c', '{read}', '\\x01', now() + interval '1 day') RETURNING id",
        fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO oauth_code (code_hash, user_id, client_id, redirect_uri, code_challenge, scopes, expires_at)
         VALUES ('\\x01', $1, 'c', 'u', 'x', '{read}', now() + interval '1 day')",
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for (w, n) in [(fx.owner, 1), (fx.editor, 0), (fx.stranger, 0)] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let seen = sqlx::query_scalar!(
            r#"SELECT (SELECT count(*) FROM oauth_grant) + (SELECT count(*) FROM oauth_code) AS "n!""#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(seen, 2 * n, "{w}");
        let del = sqlx::query!("DELETE FROM oauth_grant WHERE id = $1", grant)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(del.rows_affected(), n as u64, "{w}");
        tx.rollback().await.unwrap();
    }
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let e = sqlx::query!(
        "INSERT INTO oauth_grant (user_id, client_id, scopes, refresh_hash, expires_at)
         VALUES ($1, 'c', '{read}', '\\x02', now())",
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "cannot insert for another user"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn convert_rules(pool: PgPool) {
    use rust_decimal::Decimal;
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let at = |s: &str| crate::testutil::at(s);
    let conv = |amount: i64, cur: &'static str, target: &'static str, t: &str, o: Option<i64>| {
        let (st, t) = (st.clone(), at(t));
        async move {
            sqlx::query_scalar!(
                "SELECT pw_convert($1, $2, $3, $4, $5)",
                Decimal::from(amount),
                cur,
                target,
                t,
                o.map(Decimal::from)
            )
            .fetch_one(&st.pool)
            .await
            .unwrap()
            .map(|d| d.to_string())
        }
    };
    assert_eq!(
        conv(-10, "USD", "CRC", "2026-10-16T12:00:00Z", None).await,
        None,
        "no rate yet"
    );
    sqlx::query!(
        "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES
         ('2026-10-15', 'USD', 'CRC', 505.10, 512.00, 'bccr'),
         ('2026-10-17', 'USD', 'CRC', 506.00, 513.50, 'bccr')"
    )
    .execute(&st.pool)
    .await
    .unwrap();
    let s = |v: &str| Some(v.to_string());
    assert_eq!(
        conv(-10, "USD", "CRC", "2026-10-16T12:00:00Z", None).await,
        s("-5120.0000")
    );
    // 23:30 on the 17th in Costa Rica is already the 18th in UTC.
    assert_eq!(
        conv(10000, "CRC", "USD", "2026-10-18T05:30:00Z", None).await,
        s("19.7628")
    );
    assert_eq!(
        conv(10, "USD", "CRC", "2026-10-16T12:00:00Z", Some(500)).await,
        s("5000.0000")
    );
    assert_eq!(
        conv(10000, "CRC", "USD", "2026-10-18T05:30:00Z", Some(500)).await,
        s("20.0000")
    );
    assert_eq!(
        conv(7, "CRC", "CRC", "2020-01-01T00:00:00Z", None).await,
        s("7")
    );
    assert_eq!(
        conv(-10, "USD", "CRC", "2026-10-14T12:00:00Z", None).await,
        None,
        "before any row"
    );
    assert_eq!(
        conv(10, "EUR", "CRC", "2026-10-16T12:00:00Z", None).await,
        None
    );
    assert_eq!(
        conv(10, "USD", "EUR", "2026-10-16T12:00:00Z", None).await,
        None
    );
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Pounds', 'GBP')",
        fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"));
}

/// money::convert + sharing's rate lookup (the entry list) must equal pw_convert (reports,
/// checks) on every direction, override and day boundary, so the two can't drift.
#[sqlx::test(migrations = "../../migrations")]
async fn rust_convert_matches_pw_convert(pool: PgPool) {
    use rust_decimal::Decimal;
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    sqlx::query!(
        "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES
         ('2026-10-15', 'USD', 'CRC', 505.10, 512.00, 'bccr'),
         ('2026-10-17', 'USD', 'CRC', 506.00, 513.50, 'bccr'),
         ('2026-10-20', 'USD', 'CRC', 520.33333333, 519.1, 'manual'),
         ('2026-10-15', 'EUR', 'CRC', 590.5, 601.25, 'bccr'),
         ('2026-10-19', 'EUR', 'CRC', 600, 598.7, 'manual')"
    )
    .execute(&st.pool)
    .await
    .unwrap();
    let d = |s: &str| s.parse::<Decimal>().unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let mut n = 0;
    for amount in [
        "-10",
        "10000",
        "1",
        "-0.0001",
        "123456.7891",
        "999999999999.9999",
    ] {
        for (cur, target) in [
            ("USD", "CRC"),
            ("CRC", "USD"),
            ("CRC", "CRC"),
            ("USD", "EUR"),
            ("EUR", "CRC"),
            ("CRC", "EUR"),
        ] {
            for o in [None, Some("500"), Some("512.12345678"), Some("0.00000001")] {
                for t in [
                    "2026-10-14T12:00:00Z",
                    "2026-10-16T12:00:00Z",
                    "2026-10-18T05:30:00Z",
                    "2026-10-18T06:00:00Z",
                    "2026-10-21T05:59:59Z",
                    "2026-10-21T06:00:00Z",
                    "2027-01-01T00:00:00Z",
                ] {
                    let at = crate::testutil::at(t);
                    let (amount, o) = (d(amount), o.map(d));
                    let sql = sqlx::query_scalar!(
                        "SELECT pw_convert($1, $2, $3, $4, $5)",
                        amount,
                        cur,
                        target,
                        at,
                        o
                    )
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                    let day = crate::sharing::cr_date(at);
                    let rates = crate::sharing::load_rates(&mut tx, day, day).await.unwrap();
                    let rust = crate::money::convert(
                        amount,
                        cur,
                        target,
                        o,
                        crate::sharing::rate_on(&rates, cur, target, at),
                    );
                    assert_eq!(rust, sql, "{amount} {cur}->{target} at {t} override {o:?}");
                    n += 1;
                }
            }
        }
    }
    assert_eq!(n, 6 * 6 * 4 * 7);
}

#[sqlx::test(migrations = "../../migrations")]
async fn import_tables_rls(pool: PgPool) {
    let st = testutil::state(pool);
    let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
    let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
    let ins_ref = |who: Uuid, owner: Uuid| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query!(
                "INSERT INTO source_ref (owner_id, kind, source_id, local_id) VALUES ($1, 'tag', 's1', $2)",
                owner,
                Uuid::nil()
            )
            .execute(&mut *tx)
            .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    let ins_run = |who: Uuid, owner: Uuid| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query!("INSERT INTO import_run (owner_id) VALUES ($1)", owner)
                .execute(&mut *tx)
                .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    ins_ref(a, a).await.unwrap();
    ins_run(a, a).await.unwrap();
    // B sees nothing and cannot write as A.
    let mut tx = as_user(&st.pool, b).await.unwrap();
    for n in [
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM source_ref"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM import_run"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
    ] {
        assert_eq!(n, 0);
    }
    drop(tx);
    assert_eq!(
        code(&ins_ref(b, a).await.unwrap_err()).as_deref(),
        Some("42501")
    );
    assert_eq!(
        code(&ins_run(b, a).await.unwrap_err()).as_deref(),
        Some("42501")
    );
    let mut tx = as_user(&st.pool, b).await.unwrap();
    let u = sqlx::query!("UPDATE source_ref SET source_id = 'x'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let d = sqlx::query!("DELETE FROM source_ref")
        .execute(&mut *tx)
        .await
        .unwrap();
    let u2 = sqlx::query!("UPDATE import_run SET status = 'failed'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        (u.rows_affected(), d.rows_affected(), u2.rows_affected()),
        (0, 0, 0)
    );
    drop(tx);
    // One running run per owner.
    assert_eq!(
        code(&ins_run(a, a).await.unwrap_err()).as_deref(),
        Some("23505")
    );
    ins_run(b, b).await.unwrap();
    // The app role may not delete runs, and `error` is a bare code.
    let mut tx = as_user(&st.pool, a).await.unwrap();
    let e = sqlx::query!("DELETE FROM import_run")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"));
    let mut tx = as_user(&st.pool, a).await.unwrap();
    let e = sqlx::query!("UPDATE import_run SET status = 'failed', error = 'Bad Error'")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"));
    let mut tx = as_user(&st.pool, a).await.unwrap();
    let done =
        sqlx::query!("UPDATE import_run SET status = 'failed', error = 'import_unavailable'")
            .execute(&mut *tx)
            .await
            .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn notification_tables_rls(pool: PgPool) {
    let st = testutil::state(pool);
    let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
    let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
    // Each insert runs as `who` with the given owner; returns the new notification id on success.
    let ins_notif = |who: Uuid, owner: Uuid| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query_scalar!(
                "INSERT INTO notification (owner_id, kind, dedup_key) VALUES ($1, 'reminder', 'k1') RETURNING id",
                owner
            )
            .fetch_one(&mut *tx)
            .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    let ins_chan = |who: Uuid, owner: Uuid| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query!(
                "INSERT INTO notification_channel (owner_id, kind) VALUES ($1, 'push')",
                owner
            )
            .execute(&mut *tx)
            .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    let ins_sub = |who: Uuid, owner: Uuid, ep: &'static str| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query!(
                "INSERT INTO push_subscription (owner_id, endpoint, p256dh, auth, label) VALUES ($1, $2, 'p', 'a', 'phone')",
                owner,
                ep
            )
            .execute(&mut *tx)
            .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    let ins_del = |who: Uuid, owner: Uuid, notif: Uuid| {
        let st = st.clone();
        async move {
            let mut tx = as_user(&st.pool, who).await.unwrap();
            let r = sqlx::query!(
                "INSERT INTO delivery (owner_id, notification_id, channel) VALUES ($1, $2, 'push')",
                owner,
                notif
            )
            .execute(&mut *tx)
            .await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            }
            r
        }
    };
    let n = ins_notif(a, a).await.unwrap();
    ins_chan(a, a).await.unwrap();
    ins_sub(a, a, "https://push.example/a").await.unwrap();
    ins_del(a, a, n).await.unwrap();
    // B sees nothing, changes nothing.
    let mut tx = as_user(&st.pool, b).await.unwrap();
    for c in [
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM notification"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM notification_channel"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM push_subscription"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM delivery"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
    ] {
        assert_eq!(c, 0);
    }
    let rows = [
        sqlx::query!("UPDATE notification SET read_at = now()")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("UPDATE notification_channel SET enabled = false")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("DELETE FROM notification_channel")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("UPDATE push_subscription SET label = 'x'")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("DELETE FROM push_subscription")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("UPDATE delivery SET attempts = 9")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        sqlx::query!("DELETE FROM delivery")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
    ];
    assert_eq!(rows, [0; 7]);
    drop(tx);
    // B cannot write as A, nor attach a delivery of its own to A's notification.
    for e in [
        ins_notif(b, a).await.unwrap_err(),
        ins_chan(b, a).await.unwrap_err(),
        ins_sub(b, a, "https://push.example/b").await.unwrap_err(),
        ins_del(b, a, n).await.unwrap_err(),
        ins_del(b, b, n).await.unwrap_err(),
    ] {
        assert_eq!(code(&e).as_deref(), Some("42501"));
    }
    // One notification per (owner, dedup_key).
    assert_eq!(
        code(&ins_notif(a, a).await.unwrap_err()).as_deref(),
        Some("23505")
    );
    // B cannot hand its own rows to A.
    let nb = ins_notif(b, b).await.unwrap();
    ins_chan(b, b).await.unwrap();
    ins_sub(b, b, "https://push.example/b2").await.unwrap();
    ins_del(b, b, nb).await.unwrap();
    for e in [
        {
            let mut tx = as_user(&st.pool, b).await.unwrap();
            sqlx::query!(
                "UPDATE notification SET owner_id = $1 WHERE owner_id = $2",
                a,
                b
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, b).await.unwrap();
            sqlx::query!(
                "UPDATE notification_channel SET owner_id = $1 WHERE owner_id = $2",
                a,
                b
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, b).await.unwrap();
            sqlx::query!(
                "UPDATE push_subscription SET owner_id = $1 WHERE owner_id = $2",
                a,
                b
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, b).await.unwrap();
            sqlx::query!(
                "UPDATE delivery SET owner_id = $1 WHERE owner_id = $2",
                a,
                b
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
    ] {
        assert_eq!(code(&e).as_deref(), Some("42501"));
    }
    // CHECK constraints.
    for e in [
        {
            let mut tx = as_user(&st.pool, a).await.unwrap();
            sqlx::query!(
                "INSERT INTO notification (owner_id, kind, dedup_key) VALUES ($1, 'test', 'c1')",
                a
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, a).await.unwrap();
            sqlx::query!(
                "INSERT INTO notification (owner_id, kind, dedup_key) VALUES ($1, 'reminder', '')",
                a
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, a).await.unwrap();
            sqlx::query!(
                "INSERT INTO notification_channel (owner_id, kind) VALUES ($1, 'sms')",
                a
            )
            .execute(&mut *tx)
            .await
            .unwrap_err()
        },
        {
            let mut tx = as_user(&st.pool, a).await.unwrap();
            sqlx::query!("UPDATE notification_channel SET last_error_code = 'Bad Code'")
                .execute(&mut *tx)
                .await
                .unwrap_err()
        },
    ] {
        assert_eq!(code(&e).as_deref(), Some("23514"));
    }
}

const RULE_INS: &str = "INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, freq, anchor, created_by)
    VALUES ($1, 'expense', -5.0000, 'CRC', $2, 'monthly', '2026-11-01', $3) RETURNING id";

const TRANSFER_RULE_INS: &str = "INSERT INTO recurrence_rule (account_id, to_account_id, kind, amount, currency, freq, anchor, created_by)
    VALUES ($1, $2, 'transfer', 5.0000, 'CRC', 'monthly', '2026-11-01', $3) RETURNING id";

/// Transfer rules at the SQL level (no handler checks in front): both accounts must be writable, and both
/// must have the same owner.
#[sqlx::test(migrations = "../../migrations")]
async fn recurrence_rule_transfer_rls(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    // owner: Casa (fx.acc, editor edit), Ahorros (editor view only), Libre (editor edit)
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let mut mk = async |name: &str, perm: &str| {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, 'CRC') RETURNING id",
        )
        .bind(fx.owner)
        .bind(name)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(fx.editor)
        .bind(perm)
        .execute(&mut *tx)
        .await
        .unwrap();
        id
    };
    let ahorros = mk("Ahorros", "view").await;
    let libre = mk("Libre", "edit").await;
    let rule: Uuid = sqlx::query_scalar(TRANSFER_RULE_INS)
        .bind(fx.acc)
        .bind(ahorros)
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // the stranger's own account, shared to the owner with edit: writable by the owner, owned by someone else
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let ajena: Uuid = sqlx::query_scalar(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ajena', 'CRC') RETURNING id",
    )
    .bind(fx.stranger)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
    )
    .bind(ajena)
    .bind(fx.owner)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // insert: an editor who can write the source but only view the target is refused
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let e = sqlx::query_scalar::<_, Uuid>(TRANSFER_RULE_INS)
        .bind(fx.acc)
        .bind(ahorros)
        .bind(fx.editor)
        .fetch_one(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"), "view-only target");
    drop(tx);
    // ... and cannot reach a target it cannot see at all
    for (w, from, to) in [
        (fx.editor, fx.acc, ajena),
        (fx.viewer, fx.acc, libre),
        (fx.stranger, fx.acc, ajena),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let e = sqlx::query_scalar::<_, Uuid>(TRANSFER_RULE_INS)
            .bind(from)
            .bind(to)
            .bind(w)
            .fetch_one(&mut *tx)
            .await
            .unwrap_err();
        assert!(
            matches!(code(&e).as_deref(), Some("42501" | "23514")),
            "insert {w}: {e}"
        );
    }
    // an editor who writes both accounts of one owner may
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let ok_rule: Uuid = sqlx::query_scalar(TRANSFER_RULE_INS)
        .bind(fx.acc)
        .bind(libre)
        .bind(fx.editor)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    // ... but cannot repoint it to the account it only views, nor change the source to one it only views
    let e = sqlx::query("UPDATE recurrence_rule SET to_account_id = $2 WHERE id = $1")
        .bind(ok_rule)
        .bind(ahorros)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "update to a view-only target"
    );
    drop(tx);
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let ok_rule: Uuid = sqlx::query_scalar(TRANSFER_RULE_INS)
        .bind(fx.acc)
        .bind(libre)
        .bind(fx.editor)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let e = sqlx::query("UPDATE recurrence_rule SET account_id = $2 WHERE id = $1")
        .bind(ok_rule)
        .bind(ahorros)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(
        code(&e).as_deref(),
        Some("42501"),
        "update to a view-only source"
    );
    drop(tx);

    // update / delete of the owner's rule (target view-only for the editor): no row is visible to write
    for (w, want) in [(fx.editor, 0u64), (fx.viewer, 0), (fx.stranger, 0)] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let r = sqlx::query("UPDATE recurrence_rule SET description = 'x' WHERE id = $1")
            .bind(rule)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(r.rows_affected(), want, "update {w}");
        let r = sqlx::query("DELETE FROM recurrence_rule WHERE id = $1")
            .bind(rule)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(r.rows_affected(), 0, "delete {w}");
    }
    // the same-owner trigger: the owner may write both accounts yet they belong to two people
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query_scalar::<_, Uuid>(TRANSFER_RULE_INS)
        .bind(fx.acc)
        .bind(ajena)
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"), "insert across owners");
    drop(tx);
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query("UPDATE recurrence_rule SET to_account_id = $2 WHERE id = $1")
        .bind(rule)
        .bind(ajena)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"), "update across owners");
    drop(tx);
    // shape: no self-transfer, no transfer without a target, no target on an expense
    for (sql, who) in [
        (
            "INSERT INTO recurrence_rule (account_id, to_account_id, kind, amount, currency, freq, anchor, created_by)
             VALUES ($1, $1, 'transfer', 5, 'CRC', 'monthly', '2026-11-01', $2)",
            "self",
        ),
        (
            "INSERT INTO recurrence_rule (account_id, kind, amount, currency, freq, anchor, created_by)
             VALUES ($1, 'transfer', 5, 'CRC', 'monthly', '2026-11-01', $2)",
            "no target",
        ),
    ] {
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let e = sqlx::query(sql)
            .bind(fx.acc)
            .bind(fx.owner)
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(code(&e).as_deref(), Some("23514"), "{who}");
    }
    // the owner updates and deletes their own transfer rule
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let r = sqlx::query("UPDATE recurrence_rule SET description = 'y' WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r.rows_affected(), 1);
    let r = sqlx::query("DELETE FROM recurrence_rule WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r.rows_affected(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn recurrence_rule_rls(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let rule: Uuid = sqlx::query_scalar(RULE_INS)
        .bind(fx.acc)
        .bind(fx.own_cat)
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // viewer and editor see it, stranger does not
    for (w, want) in [
        (fx.owner, 1i64),
        (fx.editor, 1),
        (fx.viewer, 1),
        (fx.stranger, 0),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM recurrence_rule")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, want, "{w}");
    }
    // writes: viewer and stranger touch 0 rows; editor updates
    for (w, want) in [(fx.viewer, 0u64), (fx.stranger, 0), (fx.editor, 1)] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let r = sqlx::query("UPDATE recurrence_rule SET description = 'x' WHERE id = $1")
            .bind(rule)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(r.rows_affected(), want, "update {w}");
    }
    for w in [fx.viewer, fx.stranger] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let r = sqlx::query("DELETE FROM recurrence_rule WHERE id = $1")
            .bind(rule)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(r.rows_affected(), 0, "delete {w}");
    }
    // inserts: viewer / stranger refused; editor cannot forge authorship
    for (w, by) in [
        (fx.viewer, fx.viewer),
        (fx.stranger, fx.stranger),
        (fx.editor, fx.owner),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let e = sqlx::query_scalar::<_, Uuid>(RULE_INS)
            .bind(fx.acc)
            .bind(None::<Uuid>)
            .bind(by)
            .fetch_one(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(code(&e).as_deref(), Some("42501"), "insert {w}");
    }
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let e = sqlx::query(
        "INSERT INTO recurrence_rule (account_id, kind, amount, currency, freq, anchor, created_by)
         VALUES ($1, 'expense', -5, 'USD', 'monthly', '2026-11-01', $2)",
    )
    .bind(fx.acc)
    .bind(fx.stranger)
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"), "no currency oracle");
    drop(tx);
    // an editor's rule cannot use a currency other than the account's
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let e = sqlx::query(
        "INSERT INTO recurrence_rule (account_id, kind, amount, currency, freq, anchor, created_by)
         VALUES ($1, 'expense', -5, 'USD', 'monthly', '2026-11-01', $2)",
    )
    .bind(fx.acc)
    .bind(fx.editor)
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"));
    drop(tx);
    // occurrence uniqueness and delete keeps entries
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let ins = "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, rule_id, occurrence_date)
               VALUES ($1, 'expense', -5, 'CRC', '2026-11-01T18:00:00Z', $2, $3, '2026-11-01')";
    sqlx::query(ins)
        .bind(fx.acc)
        .bind(fx.owner)
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query(ins)
        .bind(fx.acc)
        .bind(fx.owner)
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23505"));
    drop(tx);
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    sqlx::query("DELETE FROM recurrence_rule WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entry WHERE occurrence_date IS NOT NULL AND rule_id IS NULL",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn budget_tables_owner_only(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let ins = "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES ($1, 'Comida', $2, '2026-11-01') RETURNING id";
    // forged owner / foreign category refused
    for (w, owner) in [
        (fx.stranger, fx.owner),
        (fx.editor, fx.owner),
        (fx.stranger, fx.stranger),
    ] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let r = sqlx::query_scalar::<_, Uuid>(ins)
            .bind(owner)
            .bind(fx.own_cat)
            .fetch_one(&mut *tx)
            .await;
        assert!(r.is_err(), "{w} as {owner}");
    }
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let b: Uuid = sqlx::query_scalar(ins)
        .bind(fx.owner)
        .bind(fx.own_cat)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id) VALUES ($1, '2026-11-01', 100, false, (SELECT category_id FROM budget WHERE id = $1))",
    )
    .bind(b)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO budget_carry_override (budget_id, month, amount) VALUES ($1, '2026-12-01', 5)",
    )
    .bind(b)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for w in [fx.editor, fx.viewer, fx.stranger] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        for t in [
            "SELECT count(*) FROM budget",
            "SELECT count(*) FROM budget_limit",
            "SELECT count(*) FROM budget_carry_override",
        ] {
            let n: i64 = sqlx::query_scalar(t).fetch_one(&mut *tx).await.unwrap();
            assert_eq!(n, 0, "{w} {t}");
        }
        let e = sqlx::query(
            "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id) VALUES ($1, '2026-12-01', 1, false, (SELECT category_id FROM budget WHERE id = $1))",
        )
        .bind(b)
        .execute(&mut *tx)
        .await
        .unwrap_err();
        assert_eq!(code(&e).as_deref(), Some("42501"), "{w}");
    }
    // limits only on the 1st of a month
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let e = sqlx::query(
        "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id) VALUES ($1, '2026-12-02', 1, false, (SELECT category_id FROM budget WHERE id = $1))",
    )
    .bind(b)
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn budget_share_gives_no_read_access_and_cascades(pool: PgPool) {
    let st = testutil::state(pool.clone());
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES ($1, 'Comida', $2, '2026-11-01') RETURNING id",
    )
    .bind(fx.owner)
    .bind(fx.own_cat)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let grant = "INSERT INTO budget_share (budget_id, user_id) VALUES ($1, $2)";
    // the owner cannot grant themself
    let e = sqlx::query(grant)
        .bind(b)
        .bind(fx.owner)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"));
    tx.rollback().await.unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES ($1, 'Comida', $2, '2026-11-01') RETURNING id",
    )
    .bind(fx.owner)
    .bind(fx.own_cat)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(grant)
        .bind(b)
        .bind(fx.stranger)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // The grantee reads their own grant and the owner's id, and nothing else of the owner's.
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    for (t, want) in [
        ("SELECT count(*) FROM budget_share", 1),
        ("SELECT count(*) FROM budget", 0),
        ("SELECT count(*) FROM budget_limit", 0),
        ("SELECT count(*) FROM budget_carry_override", 0),
        ("SELECT count(*) FROM entry", 0),
        ("SELECT count(*) FROM account", 0),
        (
            "SELECT count(*) FROM category WHERE owner_id <> pw_uid()",
            0,
        ),
        ("SELECT count(*) FROM tag WHERE owner_id <> pw_uid()", 0),
    ] {
        let n: i64 = sqlx::query_scalar(t).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(n, want, "{t}");
    }
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT pw_budget_owner($1)")
        .bind(b)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(owner, Some(fx.owner));
    // no regrant, no revoke, no edit of the grant by the grantee
    let e = sqlx::query(grant)
        .bind(b)
        .bind(fx.viewer)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("42501"));
    tx.rollback().await.unwrap();
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    // the grantee may drop their own grant, but not edit it nor touch the budget
    for (q, want) in [
        ("UPDATE budget_share SET user_id = budget_id", 0),
        ("DELETE FROM budget", 0),
        ("DELETE FROM budget_share", 1),
    ] {
        assert_eq!(
            sqlx::query(q)
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected(),
            want,
            "{q}"
        );
    }
    tx.rollback().await.unwrap();

    // Everyone else sees no grant and the function answers NULL for them; the owner is not "granted".
    for w in [fx.editor, fx.viewer, fx.owner] {
        let mut tx = as_user(&st.pool, w).await.unwrap();
        let owner: Option<Uuid> = sqlx::query_scalar("SELECT pw_budget_owner($1)")
            .bind(b)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(owner, None, "{w}");
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM budget_share")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, i64::from(w == fx.owner), "{w}");
    }
    // an unset identity gets nothing
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT pw_budget_owner($1)")
        .bind(b)
        .fetch_one(&st.pool)
        .await
        .unwrap();
    assert_eq!(owner, None);

    // a disabled owner answers nothing
    sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
        .bind(fx.owner)
        .execute(&st.pool)
        .await
        .unwrap();
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT pw_budget_owner($1)")
        .bind(b)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(owner, None);
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE app_user SET disabled = false WHERE id = $1")
        .bind(fx.owner)
        .execute(&st.pool)
        .await
        .unwrap();

    // The owner revokes: the grant and the answer are gone.
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let n = sqlx::query("DELETE FROM budget_share WHERE budget_id = $1 AND user_id = $2")
        .bind(b)
        .bind(fx.stranger)
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(n, 1);
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT pw_budget_owner($1)")
        .bind(b)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(owner, None);
    tx.rollback().await.unwrap();

    // Cascades: the budget, the recipient and the owner each take the grant with them.
    let shares = "SELECT count(*) FROM budget_share";
    for victim in ["budget", "recipient", "owner"] {
        sqlx::query(
            "INSERT INTO budget_share (budget_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(b)
        .bind(if victim == "owner" {
            fx.editor
        } else {
            fx.stranger
        })
        .execute(&pool)
        .await
        .unwrap();
        let n: i64 = sqlx::query_scalar(shares).fetch_one(&pool).await.unwrap();
        assert_eq!(n, 1, "{victim}");
        let (q, id) = match victim {
            "budget" => ("DELETE FROM budget WHERE id = $1", b),
            "recipient" => ("DELETE FROM app_user WHERE id = $1", fx.stranger),
            _ => ("DELETE FROM app_user WHERE id = $1", fx.owner),
        };
        sqlx::query(q).bind(id).execute(&pool).await.unwrap();
        let n: i64 = sqlx::query_scalar(shares).fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0, "{victim}");
        if victim == "budget" {
            // put the budget back for the next round
            sqlx::query("INSERT INTO budget (id, owner_id, name, category_id, start_month) VALUES ($1, $2, 'Comida', $3, '2026-11-01')")
                .bind(b)
                .bind(fx.owner)
                .bind(fx.own_cat)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn acting_as_the_owner_is_read_only_and_ends_as_the_viewer(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES ($1, 'Comida', $2, '2026-11-01') RETURNING id",
    )
    .bind(fx.owner)
    .bind(fx.own_cat)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO budget_share (budget_id, user_id) VALUES ($1, $2)")
        .bind(b)
        .bind(fx.stranger)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // a write while acting as the owner fails with its own error, not a generic one
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let r = crate::db::as_owner(&mut tx, fx.stranger, fx.owner, &[b], |c| {
        Box::pin(async move {
            let w = sqlx::query("UPDATE budget SET name = 'x'")
                .execute(&mut *c)
                .await;
            match w {
                Err(e) if code(&e).as_deref() == Some("25006") => {
                    Err(crate::error::AppError::Conflict("read_only"))
                }
                _ => Ok(()),
            }
        })
    })
    .await;
    assert!(
        matches!(r, Err(crate::error::AppError::Conflict("read_only"))),
        "{r:?}"
    );
    drop(tx);

    // a read sees the owner's budget, and the identity is the viewer's again afterwards
    let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
    let seen = crate::db::as_owner(&mut tx, fx.stranger, fx.owner, &[b], |c| {
        Box::pin(async move {
            Ok(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM budget")
                .fetch_one(&mut *c)
                .await?)
        })
    })
    .await
    .unwrap();
    assert_eq!(seen, 1);
    let me: Option<Uuid> = sqlx::query_scalar("SELECT pw_uid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(me, Some(fx.stranger));
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM budget")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 0);

    // no grant, no switch
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let r = crate::db::as_owner(&mut tx, fx.viewer, fx.owner, &[b], |_| {
        Box::pin(async { Ok(()) })
    })
    .await;
    assert!(matches!(r, Err(crate::error::AppError::NotFound)), "{r:?}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn balance_ignores_future_entries(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    sqlx::query(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
         VALUES ($1, 'expense', -50, 'CRC', now() + interval '10 days', $2)",
    )
    .bind(fx.acc)
    .bind(fx.owner)
    .execute(&mut *tx)
    .await
    .unwrap();
    let b: rust_decimal::Decimal = sqlx::query_scalar("SELECT pw_account_balance($1)")
        .bind(fx.acc)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(b, rust_decimal::Decimal::new(-1000, 0));
}

#[sqlx::test(migrations = "../../migrations")]
async fn rule_and_budget_triggers_only_check_what_changes(pool: PgPool) {
    let st = testutil::state(pool);
    let fx = testutil::shared_fixture(&st).await;
    let mk = "INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, tag_ids, freq, anchor, created_by)
              VALUES ($1, 'expense', -5, 'CRC', $2, $3, 'monthly', '2026-11-01', $4) RETURNING id";
    // 1. deleting a tag and then its category must not trip the trigger on the SET NULL update
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let tag: Uuid =
        sqlx::query_scalar("INSERT INTO tag (owner_id, name) VALUES ($1, 'tmp') RETURNING id")
            .bind(fx.owner)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Tmp', 'expense') RETURNING id",
    )
    .bind(fx.owner)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let rule: Uuid = sqlx::query_scalar(mk)
        .bind(fx.acc)
        .bind(cat)
        .bind(vec![tag])
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tag WHERE id = $1")
        .bind(tag)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM category WHERE id = $1")
        .bind(cat)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE recurrence_rule SET description = 'still editable' WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    // tag ownership: a missing/foreign tag id and a NULL element are refused
    for bad in [vec![Some(Uuid::new_v4())], vec![None]] {
        let e = sqlx::query(mk)
            .bind(fx.acc)
            .bind(None::<Uuid>)
            .bind(bad)
            .bind(fx.owner)
            .fetch_one(&mut *tx)
            .await;
        assert!(e.is_err());
        drop(e);
        tx.rollback().await.unwrap();
        tx = as_user(&st.pool, fx.owner).await.unwrap();
    }
    drop(tx);
    // 2. an editor's rule survives the editor's user being deleted
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    let r2: Uuid = sqlx::query_scalar(mk)
        .bind(fx.acc)
        .bind(None::<Uuid>)
        .bind(Vec::<Uuid>::new())
        .bind(fx.editor)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
    // 3. an editor can't move the rule into their own account (another owner)
    let own: Uuid = sqlx::query_scalar(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Mine', 'CRC') RETURNING id",
    )
    .bind(fx.editor)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let e = sqlx::query("UPDATE recurrence_rule SET account_id = $2 WHERE id = $1")
        .bind(r2)
        .bind(own)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23514"));
    drop(tx);
    // composite FK: an entry cannot point at a rule of another account
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Otra', 'CRC') RETURNING id",
    )
    .bind(fx.owner)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let e = sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, rule_id, occurrence_date)
                         VALUES ($1, 'expense', -5, 'CRC', now(), $2, $3, '2026-11-01')")
        .bind(other).bind(fx.owner).bind(r2).execute(&mut *tx).await.unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("23503"));
    drop(tx);
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(fx.editor)
        .execute(&st.pool)
        .await
        .unwrap();
    let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
    let by: Option<Uuid> =
        sqlx::query_scalar("SELECT created_by FROM recurrence_rule WHERE id = $1")
            .bind(r2)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    drop(tx);
    assert_eq!(by, None);
    // 4. budget edits survive a revoked share and a deleted account
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let vcat: Uuid = sqlx::query_scalar(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'V', 'expense') RETURNING id",
    )
    .bind(fx.viewer)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let vacc: Uuid = sqlx::query_scalar(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'V', 'CRC') RETURNING id",
    )
    .bind(fx.viewer)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let b: Uuid = sqlx::query_scalar(
        "INSERT INTO budget (owner_id, name, category_id, account_ids, start_month)
                                      VALUES ($1, 'b', $2, $3, '2026-11-01') RETURNING id",
    )
    .bind(fx.viewer)
    .bind(vcat)
    .bind(vec![fx.acc, vacc])
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("DELETE FROM account_share WHERE account_id = $1 AND user_id = $2")
        .bind(fx.acc)
        .bind(fx.viewer)
        .execute(&st.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM account WHERE id = $1")
        .bind(vacc)
        .execute(&st.pool)
        .await
        .unwrap();
    let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
    let r = sqlx::query("UPDATE budget SET name = 'renamed' WHERE id = $1")
        .bind(b)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(r.rows_affected(), 1);
}
