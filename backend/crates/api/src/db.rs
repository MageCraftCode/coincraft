//! Row-level security context. Every query on owned/shared tables runs inside `as_user`.

use crate::error::AppError;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Transaction with the RLS user set. `set_config(..., true)` is transaction-local, so the id
/// is cleared at commit/rollback and a pooled connection never carries it into another request.
pub async fn as_user(
    pool: &PgPool,
    user: Uuid,
) -> Result<Transaction<'static, Postgres>, AppError> {
    with_user(pool.begin().await?, user).await
}

/// Keep recurring rules, their recorded occurrences and the movement list on the same snapshot.
pub async fn as_user_snapshot(
    pool: &PgPool,
    user: Uuid,
) -> Result<Transaction<'static, Postgres>, AppError> {
    let mut tx = pool.begin().await?;
    // Install the rollback guard before changing isolation so cancellation cannot leave
    // a repeatable-read transaction on a pooled connection.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    with_user(tx, user).await
}

async fn with_user(
    mut tx: Transaction<'static, Postgres>,
    user: Uuid,
) -> Result<Transaction<'static, Postgres>, AppError> {
    sqlx::query!(
        "SELECT set_config('app.user_id', $1, true)",
        user.to_string()
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(tx)
}

/// Re-targets an open `as_user` transaction at another user. The admin routes use it, after
/// `AdminUser` and the password and second factor: an admin acting for a user they delete.
/// Budget grants must go through `as_owner` (READ ONLY + identity check), never through this directly.
pub(crate) async fn act_as(tx: &mut sqlx::PgConnection, user: Uuid) -> Result<(), AppError> {
    sqlx::query!(
        "SELECT set_config('app.user_id', $1, true)",
        user.to_string()
    )
    .fetch_one(tx)
    .await?;
    Ok(())
}

/// Runs `f` as the owner of `budgets` for a viewer holding a grant on each of them, and nothing else.
/// The grant is checked by `pw_budget_owner` before the switch, the transaction is read-only for the
/// whole of it, and the identity is switched back and verified afterwards: any doubt fails closed.
/// `f` gets the owner's id; the error of `f`, if any, is the one returned.
pub async fn as_owner<T>(
    tx: &mut sqlx::PgConnection,
    viewer: Uuid,
    owner: Uuid,
    budgets: &[Uuid],
    f: impl for<'c> FnOnce(
        &'c mut sqlx::PgConnection,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<T, AppError>> + Send + 'c>,
    >,
) -> Result<T, AppError> {
    for b in budgets {
        let granted = sqlx::query_scalar!("SELECT pw_budget_owner($1)", b)
            .fetch_one(&mut *tx)
            .await?;
        if granted != Some(owner) {
            return Err(AppError::NotFound);
        }
    }
    sqlx::query!("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await?;
    act_as(tx, owner).await?;
    let result = f(&mut *tx).await;
    let result = match result {
        Ok(v) => v,
        Err(e) => {
            // the transaction may be aborted; the caller drops it, which clears the identity
            let _ = act_as(tx, viewer).await;
            return Err(e);
        }
    };
    let back = act_as(tx, viewer).await;
    let now = sqlx::query_scalar!("SELECT pw_uid()")
        .fetch_one(&mut *tx)
        .await;
    if back.is_err() || !matches!(now, Ok(Some(u)) if u == viewer) {
        return Err(AppError::Internal);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrations = "../../migrations")]
    async fn rls_guard(pool: PgPool) {
        // test-only catalog scan: every public table either has forced RLS or is on this list.
        let no_rls: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
             AND c.relkind IN ('r', 'p') AND NOT (c.relrowsecurity AND c.relforcerowsecurity) ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        // Identity/auth tables are guarded by the API layer (looked up before a user is known).
        // `secret` too: coincraft-cli rotate-kek walks every user's secrets, the API scopes by user id
        // (ADR 0001). FX rates, source and job state are instance data, not per user (0010).
        assert_eq!(
            no_rls,
            [
                "_sqlx_migrations",
                "api_token",
                "app_user",
                "fx_rate",
                "fx_source",
                "instance_setting",
                "invite",
                "job",
                "login_throttle",
                "oauth_client",
                "oidc_deleted_identity",
                "oidc_flow",
                "password_reset",
                "recovery_code",
                "secret",
                "session"
            ]
        );
        // test-only catalog scan: a view runs as its owner unless security_invoker is set.
        let definer_views: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
             AND c.relkind = 'v'
             AND NOT coalesce(c.reloptions && ARRAY['security_invoker=true', 'security_invoker=on'], false)",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(definer_views.is_empty(), "{definer_views:?}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unset_user_sees_nothing(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM account"#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM account"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn user_id_does_not_survive_commit(pool: PgPool) {
        // One connection only, so the second query is guaranteed to reuse it.
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let mut conn = st.pool.acquire().await.unwrap();
        let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
        sqlx::query!(
            "SELECT set_config('app.user_id', $1, true)",
            fx.owner.to_string()
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM account"#)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn snapshot_drop_restores_the_pooled_connection(pool: PgPool) {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let mut tx = as_user_snapshot(&pool, Uuid::new_v4()).await.unwrap();
        let isolation = "SHOW transaction_isolation";
        let in_snapshot: String = sqlx::query_scalar(isolation)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(in_snapshot, "repeatable read");
        drop(tx);

        let mut conn = pool.acquire().await.unwrap();
        let after_rollback: String = sqlx::query_scalar(isolation)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(after_rollback, "read committed");
        let user: bool = sqlx::query_scalar("SELECT pw_uid() IS NULL")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert!(user);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn every_user_gets_undeletable_shared_categories(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let u = crate::testutil::make_user(&st, "s@x.io", crate::testutil::PW, false).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let kinds = sqlx::query_scalar!("SELECT kind FROM category WHERE is_system ORDER BY kind")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(kinds, ["expense", "income"]);
        let del = sqlx::query!("DELETE FROM category WHERE is_system")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(del.rows_affected(), 0);
        let ren = sqlx::query!("UPDATE category SET name = 'Mine' WHERE is_system")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(ren.rows_affected(), 0);
    }

    /// SQLSTATE of a failed statement (panics if it succeeded).
    fn code<T: std::fmt::Debug>(r: Result<T, sqlx::Error>) -> String {
        r.unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .unwrap()
            .into_owned()
    }

    fn message<T: std::fmt::Debug>(r: Result<T, sqlx::Error>) -> String {
        r.unwrap_err()
            .as_database_error()
            .unwrap()
            .message()
            .to_owned()
    }

    async fn new_account(st: &crate::AppState, owner: Uuid) -> Uuid {
        let mut tx = as_user(&st.pool, owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Mine', 'CRC') RETURNING id",
            owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn new_entry(
        st: &crate::AppState,
        user: Uuid,
        acc: Uuid,
        kind: &str,
        amount: i32,
    ) -> Uuid {
        let mut tx = as_user(&st.pool, user).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, $2, $3, 'CRC', now(), $4) RETURNING id",
            acc,
            kind,
            rust_decimal::Decimal::from(amount),
            user
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editor_cannot_move_owner_entries_to_own_account(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let uncategorised = new_entry(&st, fx.owner, fx.acc, "expense", -1).await;
        let transfer = new_entry(&st, fx.owner, fx.acc, "transfer", -5).await;
        let mine = new_account(&st, fx.editor).await;
        for e in [uncategorised, transfer] {
            let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
            let r = sqlx::query!("UPDATE entry SET account_id = $2 WHERE id = $1", e, mine)
                .execute(&mut *tx)
                .await;
            assert_eq!(code(r), "23514");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editor_cannot_rewrite_entry_authorship(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
        let r = sqlx::query!(
            "UPDATE entry SET created_by = $2 WHERE id = $1",
            fx.entry,
            fx.editor
        )
        .execute(&mut *tx)
        .await;
        assert_eq!(code(r), "23514");
        let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
        let r = sqlx::query!(
            "UPDATE entry SET created_at = created_at - interval '1 day' WHERE id = $1",
            fx.entry
        )
        .execute(&mut *tx)
        .await;
        assert_eq!(code(r), "23514");
        let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
        let r = sqlx::query!("UPDATE entry SET created_by = NULL WHERE id = $1", fx.entry)
            .execute(&mut *tx)
            .await;
        assert_eq!(code(r), "23514", "NULL only when the creator is gone");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_the_creator_nulls_created_by(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let e = new_entry(&st, fx.editor, fx.acc, "expense", -3).await;
        sqlx::query!("DELETE FROM app_user WHERE id = $1", fx.editor)
            .execute(&st.pool)
            .await
            .unwrap();
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let by = sqlx::query_scalar!("SELECT created_by FROM entry WHERE id = $1", e)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(by, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn category_kind_is_immutable(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let r = sqlx::query!(
            "UPDATE category SET kind = 'income' WHERE id = $1",
            fx.own_cat
        )
        .execute(&mut *tx)
        .await;
        assert_eq!(code(r), "23514");
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let r = sqlx::query!(
            "UPDATE category SET name = 'Súper' WHERE id = $1",
            fx.own_cat
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(r.rows_affected(), 1, "renaming stays allowed");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_pair_must_be_a_writable_opposite_transfer(pool: PgPool) {
        let st = crate::testutil::state(pool);
        let fx = crate::testutil::shared_fixture(&st).await;
        let foreign_acc = new_account(&st, fx.stranger).await;
        let foreign = new_entry(&st, fx.stranger, foreign_acc, "transfer", 5).await;
        let out = new_entry(&st, fx.owner, fx.acc, "transfer", -5).await;
        let pair = |e: Uuid, kind: &'static str, amount: i32| {
            let st = st.clone();
            async move {
                let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
                sqlx::query_scalar!(
                    "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by,
                                        transfer_pair_id)
                     VALUES ($1, $2, $3, 'CRC', now(), $4, $5) RETURNING id",
                    fx.acc,
                    kind,
                    rust_decimal::Decimal::from(amount),
                    fx.owner,
                    e
                )
                .fetch_one(&mut *tx)
                .await
            }
        };
        // A stranger's entry and a random id fail alike: no existence oracle.
        let hidden = pair(foreign, "transfer", -5).await;
        let missing = pair(Uuid::new_v4(), "transfer", -5).await;
        assert_eq!(
            hidden
                .as_ref()
                .err()
                .and_then(|e| e.as_database_error())
                .and_then(|e| e.code())
                .as_deref(),
            Some("23514")
        );
        assert_eq!(message(hidden), message(missing));
        assert_eq!(code(pair(out, "transfer", -5).await), "23514", "same sign");
        assert_eq!(
            code(pair(out, "expense", 5).await),
            "23514",
            "not a transfer"
        );
        assert!(pair(out, "transfer", 5).await.is_ok());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rls_helpers_are_owned_by_a_nologin_bypassrls_role(pool: PgPool) {
        let owners = sqlx::query_scalar!(
            r#"SELECT DISTINCT pg_get_userbyid(proowner) AS "o!" FROM pg_proc
               WHERE pronamespace = 'public'::regnamespace AND proname LIKE 'pw\_%'"#
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(owners, ["coincraft_rls"]);
        let r = sqlx::query!(
            r#"SELECT rolcanlogin AS "l!", rolsuper AS "s!", rolbypassrls AS "b!",
                      rolreplication AS "rep!", rolcreaterole AS "r!", rolcreatedb AS "d!"
               FROM pg_roles WHERE rolname = 'coincraft_rls'"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!r.l && !r.s && r.b && !r.rep && !r.r && !r.d);
        let memberships = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_auth_members m
               WHERE 'coincraft_rls'::regrole IN (m.roleid, m.member)"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(memberships, 0);
    }

    /// coincraft_rls is BYPASSRLS and owns every pw_ SECURITY DEFINER function, so whatever it may write, any
    /// such function can write. Pinned so a new grant has to be a conscious change (see migrations/CLAUDE.md).
    #[sqlx::test(migrations = "../../migrations")]
    async fn coincraft_rls_write_grants_are_exactly_the_documented_ones(pool: PgPool) {
        let got: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname || CASE WHEN a.attname IS NULL THEN '' ELSE '.' || a.attname END || ' ' || x.privilege_type
             FROM pg_class c
             CROSS JOIN LATERAL (SELECT NULL::name AS attname, c.relacl AS acl
                                 UNION ALL SELECT att.attname, att.attacl FROM pg_attribute att WHERE att.attrelid = c.oid AND att.attacl IS NOT NULL) a
             CROSS JOIN LATERAL aclexplode(a.acl) x
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
               AND x.grantee = 'coincraft_rls'::regrole AND x.privilege_type <> 'SELECT'
             ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            got,
            [
                "account.owner_id UPDATE",
                "account_map DELETE",
                "account_share DELETE",
                "audit_event DELETE",
                "category INSERT",
                "entry.category_id UPDATE",
                "entry_tag DELETE",
                "entry_tag INSERT",
                "export DELETE",
                "recurrence_rule.category_id UPDATE",
                "recurrence_rule.tag_ids UPDATE",
                "tag INSERT"
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn roles_renamed(pool: PgPool) {
        // pwallet_* still exist in the cluster but hold nothing in this database.
        let old = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
               AND ((c.relkind = 'r' AND (has_table_privilege('pwallet_app', c.oid, 'SELECT,INSERT,UPDATE,DELETE')
                    OR has_table_privilege('pwallet_rls', c.oid, 'SELECT,INSERT,UPDATE,DELETE')))
                    OR (c.relkind = 'S' AND has_sequence_privilege('pwallet_app', c.oid, 'USAGE,SELECT,UPDATE')))"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(old, 0);
        let fns = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_proc p WHERE p.pronamespace = 'public'::regnamespace
               AND (p.proowner = 'pwallet_rls'::regrole OR EXISTS (SELECT 1 FROM aclexplode(p.proacl) x
                   WHERE x.grantee IN ('pwallet_app'::regrole, 'pwallet_rls'::regrole)))"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(fns, 0);
        // The new app role holds a privilege on every public table except migration bookkeeping.
        let missing = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
               AND c.relkind = 'r' AND c.relname <> '_sqlx_migrations'
               AND NOT has_table_privilege('coincraft_app', c.oid, 'SELECT')"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(missing, 0);
        let boot = sqlx::query_scalar!(
            r#"SELECT has_table_privilege('coincraft_app', '_sqlx_migrations', 'SELECT') AS "b!""#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!boot);
    }

    async fn categorised_entry(st: &crate::AppState, user: Uuid, acc: Uuid, cat: Uuid) -> Uuid {
        let mut tx = as_user(&st.pool, user).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, category_id, created_by)
             VALUES ($1, 'expense', -7, 'CRC', now(), $2, $3) RETURNING id",
            acc,
            cat,
            user
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn new_category(st: &crate::AppState, owner: Uuid) -> Uuid {
        let mut tx = as_user(&st.pool, owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Food', 'expense') RETURNING id",
            owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// Owner A, editor E (shared edit on A's account): E's delete keeps A's data, A's delete
    /// leaves nothing. `via` runs the deletes; `raw` (superuser) counts what is left.
    async fn delete_users_via(st: &crate::AppState, via: &PgPool, raw: &PgPool, tag: &str) {
        let a =
            crate::testutil::make_user(st, &format!("a-{tag}@x.io"), crate::testutil::PW, false)
                .await;
        let e =
            crate::testutil::make_user(st, &format!("e-{tag}@x.io"), crate::testutil::PW, false)
                .await;
        let acc_a = new_account(st, a).await;
        let mut tx = as_user(&st.pool, a).await.unwrap();
        sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
            acc_a,
            e
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let cat_a = new_category(st, a).await;
        categorised_entry(st, a, acc_a, cat_a).await;
        let acc_e = new_account(st, e).await;
        let cat_e = new_category(st, e).await;
        categorised_entry(st, e, acc_e, cat_e).await;
        let by_e_in_a = categorised_entry(st, e, acc_a, cat_a).await;

        sqlx::query!("DELETE FROM app_user WHERE id = $1", e)
            .execute(via)
            .await
            .unwrap();
        let left = |u: Uuid| async move {
            sqlx::query_scalar!(
                r#"SELECT (SELECT count(*) FROM account WHERE owner_id = $1)
                        + (SELECT count(*) FROM category WHERE owner_id = $1)
                        + (SELECT count(*) FROM entry e JOIN account a ON a.id = e.account_id
                           WHERE a.owner_id = $1)
                        + (SELECT count(*) FROM account_share WHERE user_id = $1) AS "n!""#,
                u
            )
            .fetch_one(raw)
            .await
            .unwrap()
        };
        assert_eq!(left(e).await, 0);
        let by = sqlx::query_scalar!("SELECT created_by FROM entry WHERE id = $1", by_e_in_a)
            .fetch_one(raw)
            .await
            .unwrap();
        assert_eq!(by, None, "E's entry in A's account stays, unattributed");

        sqlx::query!("DELETE FROM app_user WHERE id = $1", a)
            .execute(via)
            .await
            .unwrap();
        assert_eq!(left(a).await, 0);
        let entries = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry"#)
            .fetch_one(raw)
            .await
            .unwrap();
        assert_eq!(entries, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_a_user_with_entries_works(pool: PgPool) {
        let st = crate::testutil::state(pool.clone());
        // App role with no RLS context (as an admin delete runs), then the superuser.
        delete_users_via(&st, &st.pool, &pool, "app").await;
        delete_users_via(&st, &pool, &pool, "su").await;
    }
}
