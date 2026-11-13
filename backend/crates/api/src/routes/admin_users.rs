//! Admin user management beyond enable/disable: what deleting a user would remove, handing accounts to
//! someone else, and deleting a user. Both writes re-authenticate the admin (password, second factor when
//! on) and run in one transaction; the audit row commits with them.
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    db::{act_as, as_user},
    error::{ApiJson, ApiPath, AppError},
    notify,
    routes::{
        auth::verify_current,
        purge::{PurgeCounts, counts_for, erase_user, unlink_attachments},
        totp::require_second_factor,
    },
    session::{AdminUser, AuthUser},
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Either word, whichever language the UI asked in (same rule as the purges).
const WORDS: [&str; 2] = ["ELIMINAR", "DELETE"];
/// A transfer or delete carries at most this many account ids.
const MAX_ACCOUNTS: usize = 500;

type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

/// Password, then (in the transaction) the active admins locked in id order and the second factor:
/// two admins acting on each other at once can neither leave none nor deadlock.
async fn gate(
    st: &AppState,
    a: &AuthUser,
    password: &str,
    code: Option<&str>,
) -> Result<(Tx, Vec<Uuid>), AppError> {
    verify_current(st, a, password).await?;
    let mut tx = as_user(&st.pool, a.id).await?;
    let admins = lock_admins(&mut tx, a.id).await?;
    require_second_factor(st, &mut tx, a, code).await?;
    Ok((tx, admins))
}

/// Locks every active admin row in id order. Delete and disable both take this lock, so two admins acting on
/// each other at once serialize, and the one that lost finds itself no longer an active admin (401) instead of
/// leaving none.
pub(crate) async fn lock_admins(
    tx: &mut sqlx::PgConnection,
    actor: Uuid,
) -> Result<Vec<Uuid>, AppError> {
    let admins = sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE is_admin AND NOT disabled ORDER BY id FOR UPDATE"
    )
    .fetch_all(&mut *tx)
    .await?;
    if !admins.contains(&actor) {
        return Err(AppError::Unauthorized);
    }
    Ok(admins)
}

async fn email_of(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<String, AppError> {
    sqlx::query_scalar!("SELECT email FROM app_user WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFoundCode("user_not_found"))
}

/// What the user owns and who it is shared with: the figures of the delete and transfer dialogs.
#[utoipa::path(get, path = "/admin/users/{id}/purge-preview", params(("id" = Uuid, Path)), responses((status = 200, body = PurgeCounts)))]
pub async fn preview(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<PurgeCounts>, AppError> {
    let email = email_of(&mut *st.pool.acquire().await?, id).await?;
    let mut tx = as_user(&st.pool, id).await?;
    Ok(Json(counts_for(&mut tx, id, email).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct TransferReq {
    /// The new owner: an active user.
    to: Uuid,
    account_ids: Vec<Uuid>,
    /// The admin's own password.
    password: String,
    /// The admin's current code (or a recovery code) when their two-factor is on.
    totp_code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct TransferOut {
    transferred: i32,
}

/// Hands the accounts to `to`, in the caller's transaction (see `pw_admin_transfer_accounts`, 0039).
async fn move_accounts(
    tx: &mut sqlx::PgConnection,
    from: Uuid,
    to: Uuid,
    accounts: &[Uuid],
) -> Result<i32, AppError> {
    if accounts.is_empty() {
        return Err(AppError::Validation("no_accounts"));
    }
    if accounts.len() > MAX_ACCOUNTS {
        return Err(AppError::Validation("too_many_accounts"));
    }
    match sqlx::query_scalar!(
        r#"SELECT pw_admin_transfer_accounts($1, $2, $3) AS "n!""#,
        from,
        to,
        accounts
    )
    .fetch_one(&mut *tx)
    .await
    {
        Ok(n) => Ok(n),
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("P0001") => {
            Err(match e.message() {
                "account_not_owned" => AppError::NotFoundCode("account_not_found"),
                _ => AppError::Validation("transfer_target_unavailable"),
            })
        }
        Err(e) => Err(e.into()),
    }
}

/// Both people hear about it after the commit; a failed notice must not undo the move.
async fn tell(st: &AppState, user: Uuid, kind: notify::Kind, n: i32) {
    let r = notify::create_for(
        st,
        user,
        notify::New {
            kind,
            name: &n.to_string(),
            ref_kind: None,
            ref_id: None,
            dedup_key: format!("{}:{}", kind.as_str(), Uuid::new_v4()),
        },
        notify::Fanout::All,
    )
    .await;
    if let Err(e) = r {
        tracing::warn!(error = ?e, %user, "transfer notification failed");
    }
}

/// Accounts of `id` move to another active user with their movements, balances and shares; categories and
/// tags they use are copied to the new owner by name.
#[utoipa::path(post, path = "/admin/users/{id}/transfer", params(("id" = Uuid, Path)), request_body = TransferReq, responses((status = 200, body = TransferOut)))]
pub async fn transfer(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<TransferReq>,
) -> Result<Json<TransferOut>, AppError> {
    let (mut tx, _) = gate(&st, &a, &r.password, r.totp_code.as_deref()).await?;
    let from = email_of(&mut tx, id).await?;
    let to = email_of(&mut tx, r.to).await?;
    let n = move_accounts(&mut tx, id, r.to, &r.account_ids).await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::AdminAccountsTransferred)
            .actor(a.id)
            .subject(id)
            .ip(ip)
            .detail(serde_json::json!({ "count": n, "from": from, "to": to })),
    )
    .await?;
    tx.commit().await?;
    tell(&st, r.to, notify::Kind::AccountsReceived, n).await;
    tell(&st, id, notify::Kind::AccountsMoved, n).await;
    Ok(Json(TransferOut { transferred: n }))
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteTransfer {
    to: Uuid,
    account_ids: Vec<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteReq {
    password: String,
    totp_code: Option<String>,
    /// `ELIMINAR` or `DELETE`.
    confirmation: String,
    /// Hand these accounts over first; everything else of the user is deleted.
    transfer: Option<DeleteTransfer>,
}

/// Deletes the user and everything they own, after the optional transfer. Not yourself (use the purge in
/// your profile) and never the last active admin.
#[utoipa::path(post, path = "/admin/users/{id}/delete", params(("id" = Uuid, Path)), request_body = DeleteReq, responses((status = 200, body = super::OkOut)))]
pub async fn delete_user(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<DeleteReq>,
) -> Result<Json<super::OkOut>, AppError> {
    if !WORDS.contains(&r.confirmation.trim()) {
        return Err(AppError::Validation("confirmation_mismatch"));
    }
    if id == a.id {
        return Err(AppError::Validation("cannot_delete_self"));
    }
    let (mut tx, admins) = gate(&st, &a, &r.password, r.totp_code.as_deref()).await?;
    if admins.iter().all(|x| *x == id) {
        return Err(AppError::Conflict("last_admin"));
    }
    let email = email_of(&mut tx, id).await?;
    let mut detail = serde_json::json!({ "email": email });
    let mut moved = None;
    if let Some(t) = &r.transfer {
        let n = move_accounts(&mut tx, id, t.to, &t.account_ids).await?;
        detail["count"] = n.into();
        detail["to"] = email_of(&mut tx, t.to).await?.into();
        moved = Some((t.to, n));
    }
    // The admin's identity is spent; from here the transaction cleans up as the user (RLS scopes what it sees).
    audit::record(
        &mut *tx,
        Event::new(Kind::AdminUserDeleted)
            .actor(a.id)
            .ip(ip)
            .detail(detail),
    )
    .await?;
    act_as(&mut tx, id).await?;
    let (files, exports) = erase_user(&mut tx, id).await?;
    tx.commit().await?;
    unlink_attachments(&st, &files).await;
    for e in exports {
        super::exports::remove(&st, e).await;
    }
    if let Some((to, n)) = moved {
        tell(&st, to, notify::Kind::AccountsReceived, n).await;
    }
    Ok(super::ok())
}

#[derive(Serialize, ToSchema)]
pub struct PolicyUser {
    id: Uuid,
    name: String,
    email: String,
    disabled: bool,
}

#[derive(Serialize, ToSchema)]
pub struct PolicyOut {
    /// Everyone must have two-factor on: those without it are sent to the setup screen on their next request.
    require_2fa: bool,
    total_users: i64,
    /// Users with no two-factor today, disabled ones included (they meet the rule when re-enabled).
    without_2fa: Vec<PolicyUser>,
}

async fn policy_view(st: &AppState) -> Result<PolicyOut, AppError> {
    let require_2fa = sqlx::query_scalar!(r#"SELECT require_2fa AS "r!" FROM instance_setting"#)
        .fetch_optional(&st.pool)
        .await?
        .unwrap_or(false);
    let total_users = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM app_user"#)
        .fetch_one(&st.pool)
        .await?;
    let without_2fa = sqlx::query_as!(
        PolicyUser,
        r#"SELECT u.id, u.email, u.disabled, COALESCE(NULLIF(u.display_name, ''), split_part(u.email, '@', 1)) AS "name!"
           FROM app_user u
           WHERE NOT EXISTS (SELECT 1 FROM secret s WHERE s.owner_id = u.id AND s.kind = 'totp_seed')
           ORDER BY u.disabled, lower(u.email)"#
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(PolicyOut {
        require_2fa,
        total_users,
        without_2fa,
    })
}

#[utoipa::path(get, path = "/admin/policy", responses((status = 200, body = PolicyOut)))]
pub async fn policy(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<PolicyOut>, AppError> {
    Ok(Json(policy_view(&st).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct PolicyIn {
    require_2fa: bool,
    /// The admin's own password.
    password: String,
    /// The admin's current code (or a recovery code) when their two-factor is on.
    totp_code: Option<String>,
}

/// Needs the admin's password and second factor. Turning it on needs two-factor on the admin's own account, so the switch cannot lock its owner out.
#[utoipa::path(put, path = "/admin/policy", request_body = PolicyIn, responses((status = 200, body = PolicyOut)))]
pub async fn set_policy(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<PolicyIn>,
) -> Result<Json<PolicyOut>, AppError> {
    // Like delete and transfer: a hijacked admin session alone cannot change what protects everyone.
    verify_current(&st, &a, &r.password).await?;
    let mut tx = st.pool.begin().await?;
    require_second_factor(&st, &mut tx, &a, r.totp_code.as_deref()).await?;
    if r.require_2fa
        && !sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM secret WHERE owner_id = $1 AND kind = 'totp_seed') AS "e!""#,
            a.id
        )
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(AppError::Conflict("admin_needs_2fa"));
    }
    let was = sqlx::query_scalar!(r#"SELECT require_2fa AS "r!" FROM instance_setting FOR UPDATE"#)
        .fetch_one(&mut *tx)
        .await?;
    if was != r.require_2fa {
        sqlx::query!(
            "UPDATE instance_setting SET require_2fa = $1",
            r.require_2fa
        )
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut *tx,
            Event::new(Kind::AdminPolicyChanged)
                .by(a.id)
                .ip(ip)
                .detail(serde_json::json!({ "require_2fa": r.require_2fa })),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(policy_view(&st).await?))
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }

    struct World {
        st: crate::AppState,
        pool: PgPool,
        fx: Fx,
        admin: Uuid,
        cookie: String,
    }

    /// shared_fixture plus an admin; the owner also has "Ahorro" (own category "Ocio", tag "super"
    /// like the stranger's already existing one) and the stranger has an account with their own data.
    async fn world(pool: PgPool) -> World {
        let st = state(pool.clone());
        let fx = shared_fixture(&st).await;
        let admin = make_user(&st, "admin@x.io", PW, true).await;
        let cookie = login(app(&st), "admin@x.io", PW).await;
        World {
            st,
            pool,
            fx,
            admin,
            cookie,
        }
    }

    impl World {
        async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
            let (s, _, b) = call(
                app(&self.st),
                Method::POST,
                uri,
                Some(&self.cookie),
                Some(body),
            )
            .await;
            (s, b)
        }
        async fn n(&self, sql: &'static str, id: Uuid) -> i64 {
            sqlx::query_scalar(sql)
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .unwrap()
        }
        fn transfer(&self, to: Uuid, accts: &[Uuid]) -> Value {
            json!({"to": to, "account_ids": accts, "password": PW})
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_an_admin_session_reaches_these_routes(pool: PgPool) {
        let w = world(pool).await;
        let owner = login(app(&w.st), "owner@x.io", PW).await;
        let tok = token(app(&w.st), &w.cookie, &["read", "entries:write", "delete"]).await;
        let id = w.fx.owner;
        let body = json!({"to": w.fx.stranger, "account_ids": [w.fx.acc], "password": PW, "confirmation": "ELIMINAR"});
        for (m, uri) in [
            (Method::GET, format!("/api/admin/users/{id}/purge-preview")),
            (Method::POST, format!("/api/admin/users/{id}/transfer")),
            (Method::POST, format!("/api/admin/users/{id}/delete")),
        ] {
            let b = (m != Method::GET).then(|| body.clone());
            for (who, auth) in [
                ("user", Auth::Cookie(owner.clone())),
                ("bearer", Auth::Bearer(tok.clone())),
                ("anon", Auth::Anon),
            ] {
                let (s, _) = call_as(app(&w.st), m.clone(), &uri, &auth, b.clone()).await;
                let want = if who == "anon" {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::FORBIDDEN
                };
                assert_eq!(s, want, "{who} {m} {uri}");
            }
        }
        // nothing moved or deleted
        assert_eq!(
            w.n(
                "SELECT count(*) FROM account WHERE owner_id = $1",
                w.fx.owner
            )
            .await,
            1
        );
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", w.fx.owner)
                .await,
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_list_shows_name_two_factor_and_last_sign_in(pool: PgPool) {
        let w = world(pool).await;
        login(app(&w.st), "owner@x.io", PW).await;
        let (_, _, b) = call(
            app(&w.st),
            Method::GET,
            "/api/admin/users",
            Some(&w.cookie),
            None,
        )
        .await;
        let row = |e: &str| {
            b.as_array()
                .unwrap()
                .iter()
                .find(|u| u["email"] == e)
                .unwrap()
                .clone()
        };
        assert_eq!(
            (
                row("owner@x.io")["name"].as_str(),
                row("owner@x.io")["totp_enabled"].as_bool()
            ),
            (Some("owner"), Some(false))
        );
        assert!(row("owner@x.io")["last_login"].is_string());
        assert!(row("editor@x.io")["last_login"].is_null());
        assert!(row("admin@x.io")["last_login"].is_string());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn preview_lists_accounts_and_who_they_are_shared_with(pool: PgPool) {
        let w = world(pool).await;
        let (s, _, b) = call(
            app(&w.st),
            Method::GET,
            &format!("/api/admin/users/{}/purge-preview", w.fx.owner),
            Some(&w.cookie),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            (
                b["accounts"].as_i64(),
                b["movements"].as_i64(),
                b["last_admin"].as_bool()
            ),
            (Some(1), Some(1), Some(false))
        );
        assert_eq!(
            b["owned"][0]["shared_with"],
            json!([{"name": "editor", "permission": "edit"}, {"name": "viewer", "permission": "view"}])
        );
        let (s, ..) = call(
            app(&w.st),
            Method::GET,
            &format!("/api/admin/users/{}/purge-preview", Uuid::new_v4()),
            Some(&w.cookie),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_moves_accounts_remaps_categories_and_tags_and_keeps_shares(pool: PgPool) {
        let w = world(pool.clone()).await;
        let fx = &w.fx;
        // the stranger already has a "Super" tag (matched by name) and an own share row on Casa (dropped)
        let existing: Uuid = sqlx::query_scalar(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'Super') RETURNING id",
        )
        .bind(fx.stranger)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'view')",
        )
        .bind(fx.acc)
        .bind(fx.stranger)
        .execute(&pool)
        .await
        .unwrap();
        // a recurring rule of Casa with the owner's category and tag, and a bank mapping
        let mut tx = crate::db::as_user(&w.st.pool, fx.owner).await.unwrap();
        // the rule holds two live tags and one that is deleted afterwards (a stale id, no FK)
        let extra: Uuid = sqlx::query_scalar(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'extra') RETURNING id",
        )
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let ghost: Uuid = sqlx::query_scalar(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'ghost') RETURNING id",
        )
        .bind(fx.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, tag_ids, freq, anchor, created_by) VALUES ($1, 'expense', -50, 'CRC', $2, ARRAY[$3, $4, $5]::uuid[], 'monthly', '2026-10-01', $6)")
            .bind(fx.acc).bind(fx.own_cat).bind(fx.tag).bind(extra).bind(ghost).bind(fx.owner).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        sqlx::query("DELETE FROM tag WHERE id = $1")
            .bind(ghost)
            .execute(&pool)
            .await
            .unwrap();
        // bank-mail mappings to Casa: the old owner's goes with the transfer, the editor's own stays
        sqlx::query("INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id) VALUES ($1, 'BAC', 'card', '1234', 'CRC', $3), ($2, 'BAC', 'card', '1234', 'CRC', $3)").bind(fx.owner).bind(fx.editor).bind(fx.acc).execute(&pool).await.unwrap();
        let strangers_before: i64 = w
            .n(
                "SELECT count(*) FROM category WHERE owner_id = $1",
                fx.stranger,
            )
            .await;

        let mut body = w.transfer(fx.stranger, &[fx.acc]);
        body["password"] = json!("wrong wrong wrong");
        assert_eq!(
            w.post(&format!("/api/admin/users/{}/transfer", fx.owner), body)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM account WHERE owner_id = $1",
                fx.stranger
            )
            .await,
            0
        );

        let (s, b) = w
            .post(
                &format!("/api/admin/users/{}/transfer", fx.owner),
                w.transfer(fx.stranger, &[fx.acc]),
            )
            .await;
        assert_eq!(
            (s, b["transferred"].as_i64()),
            (StatusCode::OK, Some(1)),
            "{b}"
        );

        // owner changed, the entry kept its data; category and tag are now the stranger's, matched or created by name
        assert_eq!(w.n("SELECT count(*) FROM account WHERE id = $1 AND owner_id = (SELECT id FROM app_user WHERE email = 'stranger@x.io')", fx.acc).await, 1);
        let (amount, cat_owner, cat_name): (String, Uuid, String) = sqlx::query_as("SELECT e.amount::text, c.owner_id, c.name FROM entry e JOIN category c ON c.id = e.category_id WHERE e.id = $1")
            .bind(fx.entry).fetch_one(&pool).await.unwrap();
        assert_eq!(
            (amount.as_str(), cat_owner, cat_name.as_str()),
            ("-1000.0000", fx.stranger, "Comida")
        );
        let tag_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT tag_id FROM entry_tag WHERE entry_id = $1")
                .bind(fx.entry)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            tag_ids,
            [existing],
            "the stranger's own Super tag is reused"
        );
        let (rc, rt): (Uuid, Vec<Uuid>) = sqlx::query_as(
            "SELECT category_id, tag_ids FROM recurrence_rule WHERE account_id = $1",
        )
        .bind(fx.acc)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(w.n("SELECT count(*) FROM category WHERE id = $1 AND owner_id = (SELECT id FROM app_user WHERE email = 'stranger@x.io')", rc).await, 1);
        assert_eq!(rt.len(), 2, "the stale tag id drops out: {rt:?}");
        assert!(rt.contains(&existing));
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM tag WHERE id = ANY($1) AND owner_id = $2 ORDER BY name",
        )
        .bind(&rt)
        .bind(fx.stranger)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(names, ["extra", "Super"]);
        // the owner's own category and tag rows are untouched; the stranger got exactly one new category
        assert_eq!(w.n("SELECT count(*) FROM category WHERE id = $1 AND owner_id = (SELECT id FROM app_user WHERE email = 'owner@x.io')", fx.own_cat).await, 1);
        assert_eq!(
            w.n("SELECT count(*) FROM tag WHERE id = $1", fx.tag).await,
            1
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM category WHERE owner_id = $1",
                fx.stranger
            )
            .await,
            strangers_before + 1
        );
        // every entry's category belongs to the account owner (what the entry triggers enforce on write)
        let bad: i64 = w.n("SELECT count(*) FROM entry e JOIN account a ON a.id = e.account_id JOIN category c ON c.id = e.category_id WHERE a.id = $1 AND c.owner_id <> a.owner_id AND $1 IS NOT NULL", fx.acc).await;
        assert_eq!(bad, 0);
        // shares: the new owner's own row is gone, the others stay with the same permission
        let shares: Vec<(Uuid, String)> = sqlx::query_as("SELECT user_id, permission FROM account_share WHERE account_id = $1 ORDER BY permission").bind(fx.acc).fetch_all(&pool).await.unwrap();
        assert_eq!(
            shares,
            [
                (fx.editor, "edit".to_owned()),
                (fx.viewer, "view".to_owned())
            ]
        );
        let maps: Vec<Uuid> =
            sqlx::query_scalar("SELECT owner_id FROM account_map WHERE account_id = $1")
                .bind(fx.acc)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(maps, [fx.editor], "only the old owner's mapping goes");
        // access follows: the old owner lost it, the editor still writes, the new owner reads
        let owner = login(app(&w.st), "owner@x.io", PW).await;
        let (_, _, accts) =
            call(app(&w.st), Method::GET, "/api/accounts", Some(&owner), None).await;
        assert_eq!(accts.as_array().unwrap().len(), 0);
        let editor = login(app(&w.st), "editor@x.io", PW).await;
        let (s, _, _) = call(app(&w.st), Method::POST, "/api/entries", Some(&editor), Some(json!({"account_id": fx.acc, "kind": "expense", "amount": "5", "occurred_at": "2026-10-16T12:00", "idempotency_key": "after"}))).await;
        assert_eq!(s, StatusCode::CREATED);
        // both people are notified, the log has the event, and a second run finds nothing to move
        let kinds: Vec<(Uuid, String, String)> = sqlx::query_as("SELECT owner_id, kind, name FROM notification WHERE kind LIKE 'accounts_%' ORDER BY kind").fetch_all(&pool).await.unwrap();
        assert_eq!(
            kinds,
            [
                (fx.owner, "accounts_moved".into(), "1".into()),
                (fx.stranger, "accounts_received".into(), "1".into())
            ]
        );
        let d: Value = sqlx::query_scalar(
            "SELECT detail FROM audit_event WHERE kind = 'admin_accounts_transferred'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            d,
            json!({"count": 1, "from": "owner@x.io", "to": "stranger@x.io"})
        );
        let (s, b) = w
            .post(
                &format!("/api/admin/users/{}/transfer", fx.owner),
                w.transfer(fx.stranger, &[fx.acc]),
            )
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("account_not_found"))
        );
        let _ = w.admin;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_refuses_bad_targets_and_changes_nothing(pool: PgPool) {
        let w = world(pool).await;
        let fx = &w.fx;
        let other: Uuid = sqlx::query_scalar("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ajena', 'CRC') RETURNING id").bind(fx.stranger).fetch_one(&w.pool).await.unwrap();
        let url = format!("/api/admin/users/{}/transfer", fx.owner);
        // somebody else's account mixed in: all or nothing
        let (s, b) = w.post(&url, w.transfer(fx.viewer, &[fx.acc, other])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("account_not_found"))
        );
        assert_eq!(
            w.n("SELECT count(*) FROM account WHERE owner_id = $1", fx.owner)
                .await,
            1
        );
        // to the same person, to a disabled one, to nobody, with nothing selected
        let (s, b) = w.post(&url, w.transfer(fx.owner, &[fx.acc])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("transfer_target_unavailable"))
        );
        sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
            .bind(fx.viewer)
            .execute(&w.pool)
            .await
            .unwrap();
        assert_eq!(
            w.post(&url, w.transfer(fx.viewer, &[fx.acc])).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            w.post(&url, w.transfer(Uuid::new_v4(), &[fx.acc])).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.post(&url, w.transfer(fx.stranger, &[])).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            w.n("SELECT count(*) FROM account WHERE owner_id = $1", fx.owner)
                .await,
            1
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM category WHERE owner_id = $1 AND name = 'Comida'",
                fx.stranger
            )
            .await,
            0
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM notification WHERE kind LIKE 'accounts_%' AND owner_id = $1",
                fx.owner
            )
            .await,
            0
        );
        // the function itself refuses a caller that is not an admin (no admin in the setting)
        let mut tx = crate::db::as_user(&w.st.pool, fx.owner).await.unwrap();
        let e = sqlx::query("SELECT pw_admin_transfer_accounts($1, $2, $3)")
            .bind(fx.owner)
            .bind(fx.stranger)
            .bind(vec![fx.acc])
            .fetch_one(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            e.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_admin_with_two_factor_must_give_a_code_for_transfer_and_delete(pool: PgPool) {
        let w = world(pool).await;
        let (_, _, setup) = call(
            app(&w.st),
            Method::POST,
            "/api/me/totp/setup",
            Some(&w.cookie),
            None,
        )
        .await;
        let secret = setup["secret"].as_str().unwrap().to_owned();
        let code_at = |off: u64| {
            let raw = totp_rs::Secret::Encoded(secret.clone()).to_bytes().unwrap();
            totp_rs::TOTP::new(
                totp_rs::Algorithm::SHA1,
                6,
                1,
                30,
                raw,
                Some("CoinCraft".into()),
                "admin@x.io".into(),
            )
            .unwrap()
            .generate(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + off,
            )
        };
        let (s, ..) = w
            .post(
                "/api/me/totp/enable",
                json!({"code": code_at(0), "password": PW}),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        let fx = &w.fx;
        let url = format!("/api/admin/users/{}/transfer", fx.owner);
        let (s, b) = w.post(&url, w.transfer(fx.stranger, &[fx.acc])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        let mut body = w.transfer(fx.stranger, &[fx.acc]);
        body["totp_code"] = json!("000000");
        assert_eq!(w.post(&url, body).await.0, StatusCode::BAD_REQUEST);
        let del = format!("/api/admin/users/{}/delete", fx.stranger);
        let (s, b) = w
            .post(&del, json!({"password": PW, "confirmation": "ELIMINAR"}))
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", fx.stranger)
                .await,
            1
        );
        let mut body = w.transfer(fx.stranger, &[fx.acc]);
        body["totp_code"] = json!(code_at(30));
        assert_eq!(w.post(&url, body).await.0, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_with_transfer_keeps_the_handed_accounts_and_removes_the_rest(pool: PgPool) {
        let w = world(pool.clone()).await;
        let fx = &w.fx;
        // the owner also has Ahorro with an attachment on disk, an export, a private pattern-free profile
        let ahorro: Uuid = sqlx::query_scalar("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id").bind(fx.owner).fetch_one(&pool).await.unwrap();
        let e2: Uuid = sqlx::query_scalar("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by) VALUES ($1, 'income', 70, 'CRC', now(), $2) RETURNING id").bind(ahorro).bind(fx.owner).fetch_one(&pool).await.unwrap();
        let mut files = vec![];
        std::fs::create_dir_all(&w.st.attachment_dir).unwrap();
        for e in [e2, fx.entry] {
            let id: Uuid = sqlx::query_scalar("INSERT INTO attachment (entry_id, created_by, mime, size, sha256) VALUES ($1, $2, 'image/png', 1, $3) RETURNING id").bind(e).bind(fx.owner).bind(vec![0u8; 32]).fetch_one(&pool).await.unwrap();
            std::fs::write(crate::files::path(&w.st, id), b"x").unwrap();
            files.push(id);
        }
        let strangers_cats = w
            .n(
                "SELECT count(*) FROM category WHERE owner_id = $1",
                fx.stranger,
            )
            .await;
        let url = format!("/api/admin/users/{}/delete", fx.owner);
        let (s, b) = w
            .post(&url, json!({"password": PW, "confirmation": "nope"}))
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("confirmation_mismatch"))
        );
        let (s, b) = w
            .post(
                &format!("/api/admin/users/{}/delete", w.admin),
                json!({"password": PW, "confirmation": "DELETE"}),
            )
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("cannot_delete_self"))
        );
        assert_eq!(
            w.post(
                &url,
                json!({"password": "wrong wrong wrong", "confirmation": "ELIMINAR"})
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", fx.owner)
                .await,
            1
        );
        // an account the owner does not own aborts the whole delete
        let foreign: Uuid = sqlx::query_scalar("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ajena', 'CRC') RETURNING id").bind(fx.viewer).fetch_one(&pool).await.unwrap();
        let (s, _) = w.post(&url, json!({"password": PW, "confirmation": "DELETE", "transfer": {"to": fx.stranger, "account_ids": [fx.acc, foreign]}})).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", fx.owner)
                .await,
            1
        );

        let (s, b) = w.post(&url, json!({"password": PW, "confirmation": "DELETE", "transfer": {"to": fx.stranger, "account_ids": [fx.acc]}})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", fx.owner)
                .await,
            0
        );
        // Casa lives on with its entry, owned by the stranger, shares intact; Ahorro and its file are gone
        assert_eq!(w.n("SELECT count(*) FROM account WHERE id = $1 AND owner_id = (SELECT id FROM app_user WHERE email = 'stranger@x.io')", fx.acc).await, 1);
        assert_eq!(
            w.n("SELECT count(*) FROM entry WHERE account_id = $1", fx.acc)
                .await,
            1
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM account_share WHERE account_id = $1",
                fx.acc
            )
            .await,
            2
        );
        assert_eq!(
            w.n("SELECT count(*) FROM account WHERE id = $1", ahorro)
                .await,
            0
        );
        assert!(!crate::files::path(&w.st, files[0]).exists());
        assert!(
            crate::files::path(&w.st, files[1]).exists(),
            "the handed account keeps its attachment file"
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM attachment WHERE entry_id = $1",
                fx.entry
            )
            .await,
            1
        );
        // the stranger gained only what the transfer needed; the editor and others are untouched
        assert_eq!(
            w.n(
                "SELECT count(*) FROM category WHERE owner_id = $1",
                fx.stranger
            )
            .await,
            strangers_cats + 1
        );
        let alive: i64 = sqlx::query_scalar("SELECT count(*) FROM app_user WHERE id = ANY($1)")
            .bind(vec![fx.editor, fx.viewer, fx.stranger])
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(alive, 3);
        let ev: (Value, Option<Uuid>, Option<Uuid>) = sqlx::query_as("SELECT detail, actor_user_id, subject_user_id FROM audit_event WHERE kind = 'admin_user_deleted'").fetch_one(&pool).await.unwrap();
        assert_eq!(
            ev,
            (
                json!({"email": "owner@x.io", "count": 1, "to": "stranger@x.io"}),
                Some(w.admin),
                None
            )
        );
        let got: i64 = w.n("SELECT count(*) FROM notification WHERE kind = 'accounts_received' AND owner_id = $1", fx.stranger).await;
        assert_eq!(got, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_without_transfer_takes_shared_accounts_with_it_and_spares_everyone_else(
        pool: PgPool,
    ) {
        let w = world(pool.clone()).await;
        let fx = &w.fx;
        let mine: Uuid = sqlx::query_scalar("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ajena', 'CRC') RETURNING id").bind(fx.stranger).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by) VALUES ($1, 'expense', -5, 'CRC', now(), $2)").bind(mine).bind(fx.stranger).execute(&pool).await.unwrap();
        let (s, b) = w
            .post(
                &format!("/api/admin/users/{}/delete", fx.owner),
                json!({"password": PW, "confirmation": "ELIMINAR"}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            w.n("SELECT count(*) FROM account WHERE id = $1", fx.acc)
                .await,
            0
        );
        assert_eq!(
            w.n("SELECT count(*) FROM entry WHERE id = $1", fx.entry)
                .await,
            0
        );
        // the others and their data are untouched
        assert_eq!(
            w.n("SELECT count(*) FROM entry WHERE account_id = $1", mine)
                .await,
            1
        );
        assert_eq!(
            w.n(
                "SELECT count(*) FROM account_share WHERE user_id = $1",
                fx.editor
            )
            .await,
            0
        );
        let editor = login(app(&w.st), "editor@x.io", PW).await;
        let (_, _, accts) = call(
            app(&w.st),
            Method::GET,
            "/api/accounts",
            Some(&editor),
            None,
        )
        .await;
        assert_eq!(accts.as_array().unwrap().len(), 0);
        let (s, ..) = w
            .post(
                &format!("/api/admin/users/{}/delete", fx.owner),
                json!({"password": PW, "confirmation": "ELIMINAR"}),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_admin_can_delete_another_admin_but_never_the_last_one(pool: PgPool) {
        let w = world(pool.clone()).await;
        let second = make_user(&w.st, "second@x.io", PW, true).await;
        // the data of the deleted admin is theirs alone
        let (s, b) = w
            .post(
                &format!("/api/admin/users/{second}/delete"),
                json!({"password": PW, "confirmation": "DELETE"}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        // Race the session check cannot see: the acting admin got disabled after it, so the target
        // is the only active admin left and nothing may be deleted.
        let target = make_user(&w.st, "target@x.io", PW, true).await;
        sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
            .bind(w.admin)
            .execute(&pool)
            .await
            .unwrap();
        let actor = crate::session::AuthUser {
            id: w.admin,
            email: "admin@x.io".into(),
            is_admin: true,
            timezone: "UTC".into(),
            month_start_day: 1,
            session_id: None,
            scopes: vec![],
        };
        let r = super::delete_user(
            axum::extract::State(w.st.clone()),
            crate::session::AdminUser(actor),
            crate::audit::ClientIp::default(),
            crate::error::ApiPath(target),
            crate::error::ApiJson(super::DeleteReq {
                password: PW.into(),
                totp_code: None,
                confirmation: "DELETE".into(),
                transfer: None,
            }),
        )
        .await;
        assert_eq!(
            r.err(),
            Some(crate::error::AppError::Unauthorized),
            "the lock re-check finds the acting admin no longer active: refused before any delete"
        );
        assert_eq!(
            w.n("SELECT count(*) FROM app_user WHERE id = $1", target)
                .await,
            1
        );
    }

    fn totp_now(secret: &str, email: &str, off: u64) -> String {
        let raw = totp_rs::Secret::Encoded(secret.into()).to_bytes().unwrap();
        totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            6,
            1,
            30,
            raw,
            Some("CoinCraft".into()),
            email.into(),
        )
        .unwrap()
        .generate(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + off,
        )
    }
    /// Sets 2FA up through the API for the cookie's user; returns the secret and the recovery codes
    /// (a code per policy change: authenticator steps cannot be reused).
    async fn enable_2fa(st: &crate::AppState, cookie: &str, email: &str) -> (String, Vec<String>) {
        let (s, _, setup) = call(
            app(st),
            Method::POST,
            "/api/me/totp/setup",
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{setup}");
        let secret = setup["secret"].as_str().unwrap().to_owned();
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/me/totp/enable",
            Some(cookie),
            Some(json!({"code": totp_now(&secret, email, 0), "password": PW})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        (
            secret,
            serde_json::from_value(b["recovery_codes"].clone()).unwrap(),
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_policy_switch_is_admin_only_audited_and_cannot_lock_its_owner_out(pool: PgPool) {
        let w = world(pool.clone()).await;
        let user = login(app(&w.st), "owner@x.io", PW).await;
        for (m, body) in [
            (Method::GET, None),
            (
                Method::PUT,
                Some(json!({"require_2fa": true, "password": PW})),
            ),
        ] {
            let (s, ..) = call(app(&w.st), m, "/api/admin/policy", Some(&user), body).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
        }
        let (_, _, b) = call(
            app(&w.st),
            Method::GET,
            "/api/admin/policy",
            Some(&w.cookie),
            None,
        )
        .await;
        assert_eq!(
            (
                b["require_2fa"].as_bool(),
                b["total_users"].as_i64(),
                b["without_2fa"].as_array().unwrap().len()
            ),
            (Some(false), Some(5), 5)
        );
        // the admin has no 2FA yet: turning it on would lock them out
        let (s, b) = {
            let (s, _, b) = call(
                app(&w.st),
                Method::PUT,
                "/api/admin/policy",
                Some(&w.cookie),
                Some(json!({"require_2fa": true, "password": PW})),
            )
            .await;
            (s, b)
        };
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("admin_needs_2fa"))
        );
        let (_, rc) = enable_2fa(&w.st, &w.cookie, "admin@x.io").await;
        sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
            .bind(w.fx.viewer)
            .execute(&pool)
            .await
            .unwrap();
        // password and second factor are both required
        for (body, want) in [
            (
                json!({"require_2fa": true, "password": "wrong wrong wrong", "totp_code": rc[3]}),
                "invalid_credentials",
            ),
            (
                json!({"require_2fa": true, "password": PW}),
                "totp_required",
            ),
        ] {
            let (s, _, b) = call(
                app(&w.st),
                Method::PUT,
                "/api/admin/policy",
                Some(&w.cookie),
                Some(body),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::UNAUTHORIZED, Some(want))
            );
        }
        let (s, _, b) = call(
            app(&w.st),
            Method::PUT,
            "/api/admin/policy",
            Some(&w.cookie),
            Some(json!({"require_2fa": true, "password": PW, "totp_code": rc[0]})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["require_2fa"], true);
        let lacking: Vec<(&str, bool)> = b["without_2fa"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u["email"].as_str().unwrap(),
                    u["disabled"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            lacking,
            [
                ("editor@x.io", false),
                ("owner@x.io", false),
                ("stranger@x.io", false),
                ("viewer@x.io", true)
            ]
        );
        // same value again records nothing; turning it off records once more
        call(
            app(&w.st),
            Method::PUT,
            "/api/admin/policy",
            Some(&w.cookie),
            Some(json!({"require_2fa": true, "password": PW, "totp_code": rc[1]})),
        )
        .await;
        call(
            app(&w.st),
            Method::PUT,
            "/api/admin/policy",
            Some(&w.cookie),
            Some(json!({"require_2fa": false, "password": PW, "totp_code": rc[2]})),
        )
        .await;
        let ev: Vec<Value> = sqlx::query_scalar(
            "SELECT detail FROM audit_event WHERE kind = 'admin_policy_changed' ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            ev,
            [json!({"require_2fa": true}), json!({"require_2fa": false})]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn with_the_policy_on_a_user_without_2fa_may_only_set_it_up_and_sign_out(pool: PgPool) {
        let w = world(pool.clone()).await;
        let fx = &w.fx;
        let secure = login(app(&w.st), "editor@x.io", PW).await;
        enable_2fa(&w.st, &secure, "editor@x.io").await;
        let (_, rc) = enable_2fa(&w.st, &w.cookie, "admin@x.io").await;
        let owner = login(app(&w.st), "owner@x.io", PW).await;
        let tok = token(app(&w.st), &owner, &["read", "entries:write"]).await;
        let (s, ..) = call_as(
            app(&w.st),
            Method::GET,
            "/api/accounts",
            &Auth::Bearer(tok.clone()),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = call(
            app(&w.st),
            Method::PUT,
            "/api/admin/policy",
            Some(&w.cookie),
            Some(json!({"require_2fa": true, "password": PW, "totp_code": rc[0]})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // the open session works only for what setting it up takes
        let denied = |s: StatusCode, b: &Value| {
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("totp_required_by_policy")),
                "{b}"
            )
        };
        for (m, uri, body) in [
            (Method::GET, "/api/accounts", None),
            (Method::GET, "/api/summary?month=2026-10", None),
            (Method::GET, "/api/notifications", None),
            (Method::PATCH, "/api/me", Some(json!({"theme": "light"}))),
            (
                Method::POST,
                "/api/me/tokens",
                Some(json!({"name": "x", "scopes": ["read"], "days": 1})),
            ),
            (
                Method::POST,
                "/api/entries",
                Some(
                    json!({"account_id": fx.acc, "kind": "expense", "amount": "1", "occurred_at": "2026-10-16T12:00", "idempotency_key": "p"}),
                ),
            ),
            (
                Method::POST,
                "/api/me/totp/disable",
                Some(json!({"password": PW})),
            ),
        ] {
            let (s, _, b) = call(app(&w.st), m, uri, Some(&owner), body).await;
            denied(s, &b);
        }
        let (s, _, me) = call(app(&w.st), Method::GET, "/api/me", Some(&owner), None).await;
        assert_eq!(
            (
                s,
                me["two_factor_required"].as_bool(),
                me["totp_enabled"].as_bool()
            ),
            (StatusCode::OK, Some(true), Some(false))
        );
        // tokens and MCP stop too, with the same code
        let (s, b) = call_as(
            app(&w.st),
            Method::GET,
            "/api/accounts",
            &Auth::Bearer(tok.clone()),
            None,
        )
        .await;
        denied(s, &b);
        let req = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .body(axum::body::Body::from(
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
            ))
            .unwrap();
        let mut req = req;
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "192.0.2.9:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let res = tower::ServiceExt::oneshot(app(&w.st), req).await.unwrap();
        let (s, b) = (
            res.status(),
            serde_json::from_slice::<Value>(
                &http_body_util::BodyExt::collect(res.into_body())
                    .await
                    .unwrap()
                    .to_bytes(),
            )
            .unwrap(),
        );
        denied(s, &b);
        // a fresh sign-in still gets a session (the screen is the setup, not a lock-out), data stays closed
        let again = login(app(&w.st), "owner@x.io", PW).await;
        let (s, _, b) = call(app(&w.st), Method::GET, "/api/accounts", Some(&again), None).await;
        denied(s, &b);
        // users who have 2FA are untouched, and the whole forced setup works under the block
        let (s, ..) = call(
            app(&w.st),
            Method::GET,
            "/api/accounts",
            Some(&secure),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (secret, _) = enable_2fa(&w.st, &owner, "owner@x.io").await;
        let (s, _, accts) =
            call(app(&w.st), Method::GET, "/api/accounts", Some(&owner), None).await;
        assert_eq!((s, accts.as_array().unwrap().len()), (StatusCode::OK, 1));
        let (s, ..) = call_as(
            app(&w.st),
            Method::GET,
            "/api/accounts",
            &Auth::Bearer(tok),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "tokens work again once 2FA is on");
        // the operator turning 2FA off (CLI) brings the screen back; signing out is always allowed
        crate::cli::disable_totp(&w.st, "owner@x.io", "owner@x.io")
            .await
            .unwrap();
        let fresh = login(app(&w.st), "owner@x.io", PW).await;
        assert_eq!(
            call(app(&w.st), Method::GET, "/api/accounts", Some(&fresh), None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(
                app(&w.st),
                Method::POST,
                "/api/auth/logout",
                Some(&fresh),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        // switching the policy off frees everyone
        call(
            app(&w.st),
            Method::PUT,
            "/api/admin/policy",
            Some(&w.cookie),
            Some(json!({"require_2fa": false, "password": PW, "totp_code": rc[1]})),
        )
        .await;
        let free = login(app(&w.st), "owner@x.io", PW).await;
        assert_eq!(
            call(app(&w.st), Method::GET, "/api/accounts", Some(&free), None)
                .await
                .0,
            StatusCode::OK
        );
        let _ = secret;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn more_than_the_limit_is_its_own_error_and_a_disable_cannot_strand_the_instance(
        pool: PgPool,
    ) {
        let w = world(pool.clone()).await;
        let many: Vec<Uuid> = (0..501).map(|_| Uuid::new_v4()).collect();
        let (s, b) = w
            .post(
                &format!("/api/admin/users/{}/transfer", w.fx.owner),
                w.transfer(w.fx.stranger, &many),
            )
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("too_many_accounts"))
        );
        // the acting admin was disabled after the session check: the disable finds no active admin of its own
        let target = make_user(&w.st, "target@x.io", PW, true).await;
        sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
            .bind(w.admin)
            .execute(&pool)
            .await
            .unwrap();
        let actor = crate::session::AuthUser {
            id: w.admin,
            email: "admin@x.io".into(),
            is_admin: true,
            timezone: "UTC".into(),
            month_start_day: 1,
            session_id: None,
            scopes: vec![],
        };
        let r = crate::routes::admin::disable_user(
            axum::extract::State(w.st.clone()),
            crate::session::AdminUser(actor),
            crate::audit::ClientIp::default(),
            crate::error::ApiPath(target),
        )
        .await;
        assert_eq!(r.err(), Some(crate::error::AppError::Unauthorized));
        assert_eq!(
            w.n(
                "SELECT count(*) FROM app_user WHERE id = $1 AND NOT disabled",
                target
            )
            .await,
            1
        );
    }
}
