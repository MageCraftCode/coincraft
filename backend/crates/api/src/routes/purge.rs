//! Purge options (Perfil, "Zona de peligro"): delete my user, all my movements, or the movements
//! of one account I own. Each needs the password, a 2FA code when 2FA is on, and a typed word,
//! and runs in one transaction; files are unlinked after the commit. Bank mails and legacy-import
//! mappings are never deleted, so neither job can re-create a purged movement.
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    routes::{auth::verify_current, totp::require_second_factor},
    session::{self, AuthUser, SessionUser},
};
use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The UI asks for the word in the user's language; either one is accepted.
const WORDS: [&str; 2] = ["ELIMINAR", "DELETE"];

#[derive(Deserialize, utoipa::ToSchema)]
pub struct PurgeReq {
    password: String,
    /// Required when two-factor is on; a recovery code works too.
    totp_code: Option<String>,
    /// `ELIMINAR` or `DELETE`, or the account's exact name for one account.
    confirmation: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SharedWith {
    name: String,
    /// `view` or `edit`.
    permission: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct OwnedAccount {
    id: Uuid,
    name: String,
    movements: i64,
    plans: i64,
    attachments: i64,
    shared_with: Vec<SharedWith>,
}

/// What each purge would remove, for the confirmation dialogs.
#[derive(Serialize, utoipa::ToSchema)]
pub struct PurgeCounts {
    email: String,
    movements: i64,
    accounts: i64,
    plans: i64,
    attachments: i64,
    /// Deleting the user would leave the instance without an active admin.
    last_admin: bool,
    /// Accounts I own, with the people they are shared with.
    owned: Vec<OwnedAccount>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PurgeOut {
    movements: i64,
    accounts: i64,
}

#[utoipa::path(get, path = "/me/purge", responses((status = 200, body = PurgeCounts)))]
pub async fn counts(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<PurgeCounts>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    Ok(Json(counts_for(&mut tx, u.id, u.email).await?))
}

/// What deleting user `id` would remove. `tx` must come from `db::as_user(id)` (or `act_as`).
pub(crate) async fn counts_for(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    email: String,
) -> Result<PurgeCounts, AppError> {
    let rows = sqlx::query!(
        r#"SELECT a.id, a.name,
                  (SELECT count(*) FROM entry e WHERE e.account_id = a.id AND e.split_parent_id IS NULL) AS "movements!",
                  (SELECT count(*) FROM installment_plan p WHERE p.account_id = a.id) AS "plans!",
                  (SELECT count(*) FROM attachment t JOIN entry e ON e.id = t.entry_id
                    WHERE e.account_id = a.id) AS "attachments!"
           FROM account a WHERE a.owner_id = $1 ORDER BY lower(a.name), a.id"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let shares = sqlx::query!(
        r#"SELECT s.account_id, s.permission,
                  COALESCE(NULLIF(p.display_name, ''), split_part(p.email, '@', 1)) AS "name!"
           FROM account_share s JOIN app_user p ON p.id = s.user_id
           WHERE s.account_id IN (SELECT id FROM account WHERE owner_id = $1)
           ORDER BY lower(p.email)"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let last_admin = sqlx::query_scalar!(
        r#"SELECT (pw.is_admin AND NOT EXISTS (SELECT 1 FROM app_user o
                    WHERE o.is_admin AND NOT o.disabled AND o.id <> pw.id)) AS "last!"
           FROM app_user pw WHERE pw.id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let owned: Vec<OwnedAccount> = rows
        .into_iter()
        .map(|a| OwnedAccount {
            shared_with: shares
                .iter()
                .filter(|s| s.account_id == a.id)
                .map(|s| SharedWith {
                    name: s.name.clone(),
                    permission: s.permission.clone(),
                })
                .collect(),
            id: a.id,
            name: a.name,
            movements: a.movements,
            plans: a.plans,
            attachments: a.attachments,
        })
        .collect();
    Ok(PurgeCounts {
        email,
        movements: owned.iter().map(|a| a.movements).sum(),
        accounts: i64::try_from(owned.len()).map_err(|_| AppError::Internal)?,
        plans: owned.iter().map(|a| a.plans).sum(),
        attachments: owned.iter().map(|a| a.attachments).sum(),
        last_admin,
        owned,
    })
}

pub(crate) struct Purged {
    pub movements: i64,
    pub accounts: i64,
    /// Attachment files to unlink after the commit.
    pub files: Vec<Uuid>,
}

async fn attachment_ids(
    tx: &mut sqlx::PgConnection,
    accounts: &[Uuid],
) -> Result<Vec<Uuid>, AppError> {
    Ok(sqlx::query_scalar!(
        "SELECT t.id FROM attachment t JOIN entry e ON e.id = t.entry_id WHERE e.account_id = ANY($1)",
        accounts
    )
    .fetch_all(&mut *tx)
    .await?)
}

/// Deletes the movements (entries, transfer legs, installment plans, attachment rows) of the
/// accounts `owner` owns, or of just `account`. `tx` must come from `db::as_user(owner)`. Keeps
/// accounts, categories, tags, budgets, rules, `inbound_message` and `source_ref`: their
/// "already booked / already imported" marks are what stop the jobs from re-creating anything.
pub(crate) async fn delete_movements(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    account: Option<Uuid>,
) -> Result<Purged, AppError> {
    let accounts = sqlx::query_scalar!(
        "SELECT id FROM account WHERE owner_id = $1 AND ($2::uuid IS NULL OR id = $2)",
        owner,
        account
    )
    .fetch_all(&mut *tx)
    .await?;
    let movements = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM entry WHERE account_id = ANY($1) AND split_parent_id IS NULL"#,
        &accounts
    )
    .fetch_one(&mut *tx)
    .await?;
    // shortcut: an attachment uploaded after this read is cascaded but keeps its file; files::sweep removes it within an hour.
    let files = attachment_ids(tx, &accounts).await?;
    // Notices that link to an entry about to vanish leave the inbox (the app role cannot DELETE them).
    sqlx::query!(
        "UPDATE notification SET dismissed_at = COALESCE(dismissed_at, now()) WHERE ref_kind = 'entry'
           AND ref_id IN (SELECT id FROM entry WHERE account_id = ANY($1))",
        &accounts
    )
    .execute(&mut *tx)
    .await?;
    // A transfer leg in another account of mine loses its pair and stays as a one-sided movement.
    sqlx::query!("DELETE FROM entry WHERE account_id = ANY($1)", &accounts)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM installment_plan WHERE account_id = ANY($1)",
        &accounts
    )
    .execute(&mut *tx)
    .await?;
    // limit_below is left to the limits job: it bumps limit_epoch when the balance is back above the limit.
    Ok(Purged {
        movements,
        accounts: i64::try_from(accounts.len()).map_err(|_| AppError::Internal)?,
        files,
    })
}

pub(crate) async fn unlink_attachments(st: &AppState, ids: &[Uuid]) {
    for id in ids {
        if let Err(e) = tokio::fs::remove_file(crate::files::path(st, *id)).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(attachment = %id, error = %e, "purge: attachment file not removed");
        }
    }
}

fn confirmed(typed: &str, expected: &[&str]) -> Result<(), AppError> {
    if expected.contains(&typed.trim()) {
        Ok(())
    } else {
        Err(AppError::Validation("confirmation_mismatch"))
    }
}

/// Password, then (in the caller's transaction) the second factor.
async fn reauth(
    st: &AppState,
    u: &AuthUser,
    r: &PurgeReq,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, AppError> {
    verify_current(st, u, &r.password).await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    require_second_factor(st, &mut tx, u, r.totp_code.as_deref()).await?;
    Ok(tx)
}

/// `POST /api/me/purge/movements`: every movement of every account I own.
#[utoipa::path(post, path = "/me/purge/movements", request_body = PurgeReq, responses((status = 200, body = PurgeOut)))]
pub async fn all_movements(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<PurgeReq>,
) -> Result<Json<PurgeOut>, AppError> {
    confirmed(&r.confirmation, &WORDS)?;
    let mut tx = reauth(&st, &u, &r).await?;
    let p = delete_movements(&mut tx, u.id, None).await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::PurgeMovements)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "movements": p.movements, "accounts": p.accounts })),
    )
    .await?;
    tx.commit().await?;
    unlink_attachments(&st, &p.files).await;
    Ok(Json(PurgeOut {
        movements: p.movements,
        accounts: p.accounts,
    }))
}

/// `POST /api/accounts/{id}/purge`: the movements of one account I own.
#[utoipa::path(post, path = "/accounts/{id}/purge", params(("id" = Uuid, Path)), request_body = PurgeReq, responses((status = 200, body = PurgeOut)))]
pub async fn account_movements(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<PurgeReq>,
) -> Result<Json<PurgeOut>, AppError> {
    let mut peek = as_user(&st.pool, u.id).await?;
    let name = sqlx::query_scalar!(
        "SELECT name FROM account WHERE id = $1 AND owner_id = $2",
        id,
        u.id
    )
    .fetch_optional(&mut *peek)
    .await?
    .ok_or(AppError::NotFound)?;
    drop(peek);
    confirmed(&r.confirmation, &[&name])?;
    let mut tx = reauth(&st, &u, &r).await?;
    let p = delete_movements(&mut tx, u.id, Some(id)).await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::PurgeAccount)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "account": name, "movements": p.movements })),
    )
    .await?;
    tx.commit().await?;
    unlink_attachments(&st, &p.files).await;
    Ok(Json(PurgeOut {
        movements: p.movements,
        accounts: p.accounts,
    }))
}

/// Deletes user `id` and everything they own, inside a transaction opened with `db::as_user(id)` (or
/// `act_as`). Accounts handed to someone else earlier in the same transaction are no longer theirs, so
/// they and their files stay. Returns the attachment and export ids whose files the caller unlinks
/// after the commit.
pub(crate) async fn erase_user(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<(Vec<Uuid>, Vec<Uuid>), AppError> {
    let accounts = sqlx::query_scalar!("SELECT id FROM account WHERE owner_id = $1", id)
        .fetch_all(&mut *tx)
        .await?;
    let files = attachment_ids(tx, &accounts).await?;
    let exports = sqlx::query_scalar!("SELECT id FROM export WHERE owner_id = $1", id)
        .fetch_all(&mut *tx)
        .await?;
    // Private patterns would be unreachable; shared ones outlive their creator (created_by -> NULL).
    sqlx::query!(
        "DELETE FROM bank_pattern WHERE created_by = $1 AND NOT shared",
        id
    )
    .execute(&mut *tx)
    .await?;
    // Everything else goes by ON DELETE CASCADE (sessions, tokens, secrets, accounts, ...).
    sqlx::query!("DELETE FROM app_user WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    Ok((files, exports))
}

/// `POST /api/me/purge/user`: my user and everything it owns; the session ends.
#[utoipa::path(post, path = "/me/purge/user", request_body = PurgeReq, responses((status = 200, body = super::OkOut)))]
pub async fn user(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<PurgeReq>,
) -> Result<Response, AppError> {
    confirmed(&r.confirmation, &WORDS)?;
    verify_current(&st, &u, &r.password).await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    // Locked (in id order, before the 2FA code touches my own row) so two admins deleting
    // each other at once cannot leave none and cannot deadlock.
    let admins = sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE is_admin AND NOT disabled ORDER BY id FOR UPDATE"
    )
    .fetch_all(&mut *tx)
    .await?;
    if admins == [u.id] {
        return Err(AppError::Conflict("last_admin"));
    }
    require_second_factor(&st, &mut tx, &u, r.totp_code.as_deref()).await?;
    let (files, exports) = erase_user(&mut tx, u.id).await?;
    tx.commit().await?;
    // The user row is gone, so the event keeps the address in `detail`.
    audit::record_after(
        &st,
        Event::new(Kind::PurgeUser)
            .ip(ip)
            .detail(serde_json::json!({ "email": u.email })),
    )
    .await;
    unlink_attachments(&st, &files).await;
    for id in exports {
        super::exports::remove(&st, id).await;
    }
    Ok(([(header::SET_COOKIE, session::clear_cookie())], super::ok()).into_response())
}

#[cfg(test)]
mod tests {
    use super::confirmed;
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

    const WORD: &str = "ELIMINAR";

    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }

    #[test]
    fn the_word_is_accepted_in_either_language_and_nothing_else() {
        let w = &super::WORDS;
        assert!(confirmed(" ELIMINAR ", w).is_ok());
        assert!(confirmed("DELETE", w).is_ok());
        assert!(confirmed("delete", w).is_err());
        assert!(confirmed("", w).is_err());
    }

    // Test-only raw SQL on the superuser pool: fixture rows and counts that bypass RLS.
    async fn n(pool: &PgPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }
    async fn exec(pool: &PgPool, sql: &'static str, id: Uuid) {
        sqlx::query(sql).bind(id).execute(pool).await.unwrap();
    }

    struct World {
        st: crate::AppState,
        pool: PgPool,
        fx: Fx,
        savings: Uuid,
        strangers: Uuid,
        files: Vec<Uuid>,
    }

    /// shared_fixture plus: owner's second account with a transfer pair against Casa, an
    /// installment plan, two attachments (files on disk), an entry the editor wrote in Casa, and a
    /// stranger account with one entry. `inbound_message` rows are booked ones.
    async fn world(pool: PgPool) -> World {
        let st = state(pool.clone());
        let fx = shared_fixture(&st).await;
        let savings: Uuid = sqlx::query_scalar(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id",
        )
        .bind(fx.owner)
        .fetch_one(&pool)
        .await
        .unwrap();
        let strangers: Uuid = sqlx::query_scalar(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ajena', 'CRC') RETURNING id",
        )
        .bind(fx.stranger)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by) VALUES ($1, 'expense', -5, 'CRC', now(), $2)")
            .bind(strangers)
            .bind(fx.stranger)
            .execute(&pool)
            .await
            .unwrap();
        let (s, _, t) = call(
            app(&st),
            Method::POST,
            "/api/transfers",
            Some(&login(app(&st), "owner@x.io", PW).await),
            Some(
                json!({"from_account": fx.acc, "to_account": savings, "amount": "300",
                "occurred_at": "2026-10-16T12:00:00Z", "idempotency_key": "t1"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        let a: Uuid = t["in"]["id"].as_str().unwrap().parse().unwrap();
        // the editor's own entry in Casa, an income in Ahorro, an installment plan on Casa
        sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by) VALUES ($1, 'expense', -7, 'CRC', now(), $2), ($3, 'income', 50, 'CRC', now(), $4)")
            .bind(fx.acc).bind(fx.editor).bind(savings).bind(fx.owner)
            .execute(&pool).await.unwrap();
        let plan: Uuid = sqlx::query_scalar("INSERT INTO installment_plan (account_id, total, currency, n, first_date, created_by) VALUES ($1, 200, 'CRC', 2, '2026-10-01', $2) RETURNING id")
            .bind(fx.acc).bind(fx.owner).fetch_one(&pool).await.unwrap();
        for k in 1..=2 {
            sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, installment_plan_id, installment_no, created_by) VALUES ($1, 'expense', -100, 'CRC', now(), $2, $3, $4)")
                .bind(fx.acc).bind(plan).bind(k).bind(fx.owner).execute(&pool).await.unwrap();
        }
        std::fs::create_dir_all(&st.attachment_dir).unwrap();
        let mut files = vec![];
        // one attachment per account: Casa's entry and the Ahorro leg
        for e in [fx.entry, a] {
            let id: Uuid = sqlx::query_scalar("INSERT INTO attachment (entry_id, created_by, mime, size, sha256) VALUES ($1, $2, 'image/png', 10, $3) RETURNING id")
                .bind(e).bind(fx.owner).bind(vec![0u8; 32]).fetch_one(&pool).await.unwrap();
            std::fs::write(crate::files::path(&st, id), b"x").unwrap();
            files.push(id);
        }
        World {
            st,
            pool,
            fx,
            savings,
            strangers,
            files,
        }
    }

    impl World {
        async fn owner_cookie(&self) -> String {
            login(app(&self.st), "owner@x.io", PW).await
        }
        fn files_left(&self) -> usize {
            self.files
                .iter()
                .filter(|f| crate::files::path(&self.st, **f).exists())
                .count()
        }
        async fn movements_of(&self, acc: Uuid) -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM entry WHERE account_id = $1")
                .bind(acc)
                .fetch_one(&self.pool)
                .await
                .unwrap()
        }
    }

    async fn post(
        w: &World,
        uri: &str,
        cookie: &str,
        body: Value,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        call(app(&w.st), Method::POST, uri, Some(cookie), Some(body)).await
    }
    fn req(word: &str) -> Value {
        json!({"password": PW, "confirmation": word})
    }
    fn code_for(secret_b32: &str) -> String {
        let raw = totp_rs::Secret::Encoded(secret_b32.into())
            .to_bytes()
            .unwrap();
        totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            6,
            1,
            30,
            raw,
            Some("CoinCraft".into()),
            "owner@x.io".into(),
        )
        .unwrap()
        .generate(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
    }
    /// Turns 2FA on for the cookie's user; returns the recovery codes.
    async fn enable_2fa(w: &World, c: &str) -> Vec<String> {
        let (_, _, setup) = call(
            app(&w.st),
            Method::POST,
            "/api/me/totp/setup",
            Some(c),
            None,
        )
        .await;
        let code = code_for(setup["secret"].as_str().unwrap());
        let (s, _, b) = post(
            w,
            "/api/me/totp/enable",
            c,
            json!({"code": code, "password": PW}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        serde_json::from_value(b["recovery_codes"].clone()).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn counts_list_owned_accounts_and_partners(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let (s, _, b) = call(app(&w.st), Method::GET, "/api/me/purge", Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["accounts"], 2);
        // Casa: entry, 1 transfer leg, editor's, 2 cuotas; Ahorro: leg + income
        assert_eq!(
            (
                b["movements"].as_i64(),
                b["plans"].as_i64(),
                b["attachments"].as_i64()
            ),
            (Some(7), Some(1), Some(2))
        );
        assert_eq!(b["last_admin"], false);
        let casa = b["owned"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "Casa")
            .unwrap();
        assert_eq!(casa["movements"], 5);
        assert_eq!(
            casa["shared_with"],
            json!([{"name": "editor", "permission": "edit"}, {"name": "viewer", "permission": "view"}])
        );
        // a bearer token is refused
        let tok = token(app(&w.st), &c, &["entries:write"]).await;
        let (s, _) = call_as(
            app(&w.st),
            Method::GET,
            "/api/me/purge",
            &Auth::Bearer(tok.clone()),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        for uri in ["/api/me/purge/movements", "/api/me/purge/user"] {
            let (s, _) = call_as(
                app(&w.st),
                Method::POST,
                uri,
                &Auth::Bearer(tok.clone()),
                Some(req(WORD)),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
        }
        assert_eq!(w.movements_of(w.fx.acc).await, 5);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn all_movements_goes_and_everything_else_stays(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let msg: Uuid = sqlx::query_scalar("INSERT INTO mail_source (owner_id, address, state, since) VALUES ($1, 'm@x.io', 'active', '2025-01-01') RETURNING id")
            .bind(w.fx.owner).fetch_one(&w.pool).await.unwrap();
        sqlx::query("INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, entry_id, booked_at) VALUES ($1, $2, 1, now(), 'txn', $3, now())")
            .bind(w.fx.owner).bind(msg).bind(w.fx.entry).execute(&w.pool).await.unwrap();
        sqlx::query("INSERT INTO source_ref (owner_id, kind, source_id, local_id) VALUES ($1, 'entry', '42', $2)")
            .bind(w.fx.owner).bind(w.fx.entry).execute(&w.pool).await.unwrap();
        let (s, _, b) = post(&w, "/api/me/purge/movements", &c, req(WORD)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            (b["movements"].as_i64(), b["accounts"].as_i64()),
            (Some(7), Some(2))
        );
        for acc in [w.fx.acc, w.savings] {
            assert_eq!(w.movements_of(acc).await, 0);
        }
        assert_eq!(n(&w.pool, "SELECT count(*) FROM installment_plan").await, 0);
        assert_eq!(n(&w.pool, "SELECT count(*) FROM attachment").await, 0);
        assert_eq!(w.files_left(), 0, "files unlinked after the commit");
        // kept: accounts, shares, categories, tags, the user; the re-booking marks
        assert_eq!(n(&w.pool, "SELECT count(*) FROM account").await, 3);
        assert_eq!(n(&w.pool, "SELECT count(*) FROM account_share").await, 2);
        assert_eq!(
            n(
                &w.pool,
                "SELECT count(*) FROM category WHERE name = 'Comida'"
            )
            .await,
            1
        );
        assert_eq!(
            n(&w.pool, "SELECT count(*) FROM tag WHERE name = 'super'").await,
            1
        );
        assert_eq!(
            n(&w.pool, "SELECT count(*) FROM inbound_message WHERE booked_at IS NOT NULL AND entry_id IS NULL").await,
            1
        );
        assert_eq!(
            n(
                &w.pool,
                "SELECT count(*) FROM source_ref WHERE kind = 'entry'"
            )
            .await,
            1
        );
        // other people's data untouched
        assert_eq!(w.movements_of(w.strangers).await, 1);
        // balance is back to the initial one
        let (_, _, accs) = call(app(&w.st), Method::GET, "/api/accounts", Some(&c), None).await;
        for a in accs.as_array().unwrap() {
            assert_eq!(a["balance"], a["initial_balance"]);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_account_leaves_the_other_transfer_leg_one_sided(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let uri = format!("/api/accounts/{}/purge", w.fx.acc);
        let (s, _, b) = post(&w, &uri, &c, req("casa")).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("confirmation_mismatch"))
        );
        assert_eq!(w.movements_of(w.fx.acc).await, 5);
        let (s, _, b) = post(&w, &uri, &c, req("Casa")).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            (b["movements"].as_i64(), b["accounts"].as_i64()),
            (Some(5), Some(1))
        );
        // the editor's entry in my account went too; the other leg and the income stay
        assert_eq!(w.movements_of(w.fx.acc).await, 0);
        assert_eq!(w.movements_of(w.savings).await, 2);
        assert_eq!(
            n(
                &w.pool,
                "SELECT count(*) FROM entry WHERE kind = 'transfer' AND transfer_pair_id IS NULL"
            )
            .await,
            1
        );
        assert_eq!(n(&w.pool, "SELECT count(*) FROM installment_plan").await, 0);
        assert_eq!(
            w.files_left(),
            1,
            "only the other account's attachment file is left"
        );
        assert_eq!(n(&w.pool, "SELECT count(*) FROM account").await, 3);
        assert_eq!(w.movements_of(w.strangers).await, 1);
        // an account the caller does not own is not found, shared edit or not
        let ed = login(app(&w.st), "editor@x.io", PW).await;
        let (s, _, _) = post(&w, &uri, &ed, req("Casa")).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _, _) = post(
            &w,
            &format!("/api/accounts/{}/purge", w.strangers),
            &c,
            req("Ajena"),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(w.movements_of(w.strangers).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn wrong_password_or_word_deletes_nothing_and_locks_out(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let (s, _, b) = post(&w, "/api/me/purge/movements", &c, req("eliminar")).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("confirmation_mismatch"))
        );
        for _ in 0..4 {
            let (s, _, _) = post(
                &w,
                "/api/me/purge/movements",
                &c,
                json!({"password": "nope nope nope", "confirmation": WORD}),
            )
            .await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
        }
        // the typo above cost nothing: this is failure number 5, which locks
        let (s, _, _) = post(
            &w,
            "/api/me/purge/user",
            &c,
            json!({"password": "nope nope nope", "confirmation": WORD}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _, b) = post(&w, "/api/me/purge/movements", &c, req(WORD)).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts"))
        );
        assert_eq!(w.movements_of(w.fx.acc).await, 5);
        assert_eq!(
            n(
                &w.pool,
                "SELECT count(*) FROM app_user WHERE email = 'owner@x.io'"
            )
            .await,
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn second_factor_is_required_and_failures_lock(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let recovery = enable_2fa(&w, &c).await;
        let (s, _, b) = post(&w, "/api/me/purge/movements", &c, req(WORD)).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        for _ in 0..5 {
            let (s, _, b) = post(
                &w,
                "/api/me/purge/movements",
                &c,
                json!({"password": PW, "confirmation": WORD, "totp_code": "000000"}),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("totp_invalid"))
            );
        }
        // locked per user even with the right password and a good code
        let (s, _, _) = post(
            &w,
            "/api/me/purge/movements",
            &c,
            json!({"password": PW, "confirmation": WORD, "totp_code": recovery[0]}),
        )
        .await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(w.movements_of(w.fx.acc).await, 5);
        sqlx::query("DELETE FROM login_throttle")
            .execute(&w.pool)
            .await
            .unwrap();
        let (s, _, b) = post(
            &w,
            "/api/me/purge/movements",
            &c,
            json!({"password": PW, "confirmation": WORD, "totp_code": recovery[0]}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(w.movements_of(w.fx.acc).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_user_removes_what_is_mine_and_nothing_else(pool: PgPool) {
        let w = world(pool).await;
        let o = w.fx.owner;
        make_user(&w.st, "boss@x.io", PW, true).await;
        let c = w.owner_cookie().await;
        // I am a viewer/editor elsewhere and wrote there
        sqlx::query(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
        )
        .bind(w.strangers)
        .bind(o)
        .execute(&w.pool)
        .await
        .unwrap();
        let theirs: Uuid = sqlx::query_scalar("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by) VALUES ($1, 'expense', -9, 'CRC', now(), $2) RETURNING id")
            .bind(w.strangers).bind(o).fetch_one(&w.pool).await.unwrap();
        // secrets, a token, a bank source, an export with its file, patterns
        crate::secrets::put(&w.st, Some(o), "imap_password", b"pw")
            .await
            .unwrap();
        token(app(&w.st), &c, &["entries:write"]).await;
        sqlx::query("INSERT INTO mail_source (owner_id, address, state, since) VALUES ($1, 'm@x.io', 'active', '2025-01-01')")
            .bind(o).execute(&w.pool).await.unwrap();
        let export: Uuid = sqlx::query_scalar("INSERT INTO export (owner_id, filename, format, size, row_count) VALUES ($1, 'x.zip', 'zip', 1, 1) RETURNING id")
            .bind(o).fetch_one(&w.pool).await.unwrap();
        let exports = w.st.attachment_dir.join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        std::fs::write(exports.join(export.to_string()), b"zip").unwrap();
        for (domain, shared) in [("a.example", true), ("b.example", false)] {
            sqlx::query("INSERT INTO bank_pattern (domain, pattern, created_by, shared) VALUES ($1, '{}', $2, $3)")
                .bind(domain).bind(o).bind(shared).execute(&w.pool).await.unwrap();
        }
        let (s, h, b) = post(&w, "/api/me/purge/user", &c, req(WORD)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(h["set-cookie"].to_str().unwrap().contains("Max-Age=0"));
        let gone = |sql: &'static str| {
            let p = w.pool.clone();
            async move { n(&p, sql).await }
        };
        assert_eq!(
            gone("SELECT count(*) FROM app_user WHERE email = 'owner@x.io'").await,
            0
        );
        assert_eq!(
            gone("SELECT count(*) FROM account WHERE name IN ('Casa', 'Ahorro')").await,
            0
        );
        assert_eq!(
            gone("SELECT count(*) FROM entry WHERE account_id NOT IN (SELECT id FROM account)")
                .await,
            0
        );
        // partners lose the account; their own accounts and the stranger's stay
        assert_eq!(gone("SELECT count(*) FROM account_share").await, 0);
        assert_eq!(gone("SELECT count(*) FROM app_user").await, 4);
        for sql in [
            "SELECT count(*) FROM session WHERE user_id NOT IN (SELECT id FROM app_user)",
            "SELECT count(*) FROM secret WHERE kind = 'imap_password'",
            "SELECT count(*) FROM api_token",
            "SELECT count(*) FROM mail_source",
            "SELECT count(*) FROM export",
            "SELECT count(*) FROM installment_plan",
            "SELECT count(*) FROM attachment",
            "SELECT count(*) FROM category WHERE name = 'Comida'",
            "SELECT count(*) FROM bank_pattern WHERE domain = 'b.example'",
        ] {
            assert_eq!(gone(sql).await, 0, "{sql}");
        }
        assert_eq!(w.files_left(), 0);
        assert!(!exports.join(export.to_string()).exists());
        // the shared pattern outlives me; what I wrote in the stranger's account stays, author unset
        assert_eq!(gone("SELECT count(*) FROM bank_pattern WHERE domain = 'a.example' AND created_by IS NULL").await, 1);
        assert_eq!(w.movements_of(w.strangers).await, 2);
        let by: Option<Uuid> = sqlx::query_scalar("SELECT created_by FROM entry WHERE id = $1")
            .bind(theirs)
            .fetch_one(&w.pool)
            .await
            .unwrap();
        assert_eq!(by, None);
        // the old cookie is dead
        let (s, _, _) = call(app(&w.st), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last_active_admin_cannot_delete_their_user(pool: PgPool) {
        let w = world(pool).await;
        exec(
            &w.pool,
            "UPDATE app_user SET is_admin = true WHERE id = $1",
            w.fx.owner,
        )
        .await;
        let c = w.owner_cookie().await;
        let (_, _, b) = call(app(&w.st), Method::GET, "/api/me/purge", Some(&c), None).await;
        assert_eq!(b["last_admin"], true);
        let refused = || async {
            let (s, _, b) = post(&w, "/api/me/purge/user", &c, req(WORD)).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::CONFLICT, Some("last_admin"))
            );
            assert_eq!(
                n(
                    &w.pool,
                    "SELECT count(*) FROM app_user WHERE email = 'owner@x.io'"
                )
                .await,
                1
            );
        };
        refused().await;
        // a disabled admin is not "another admin"
        let other = make_user(&w.st, "boss@x.io", PW, true).await;
        exec(
            &w.pool,
            "UPDATE app_user SET disabled = true WHERE id = $1",
            other,
        )
        .await;
        refused().await;
        // ...an active one is, and a retry is not blocked by the earlier refusals
        exec(
            &w.pool,
            "UPDATE app_user SET disabled = false WHERE id = $1",
            other,
        )
        .await;
        let (_, _, b) = call(app(&w.st), Method::GET, "/api/me/purge", Some(&c), None).await;
        assert_eq!(b["last_admin"], false);
        let (s, _, b) = post(&w, "/api/me/purge/user", &c, req(WORD)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn user_purge_needs_the_word_and_the_password(pool: PgPool) {
        let w = world(pool).await;
        let c = w.owner_cookie().await;
        let (s, _, _) = post(&w, "/api/me/purge/user", &c, req("")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = post(
            &w,
            "/api/me/purge/user",
            &c,
            json!({"password": "wrong wrong wrong", "confirmation": WORD}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(
            n(
                &w.pool,
                "SELECT count(*) FROM app_user WHERE email = 'owner@x.io'"
            )
            .await,
            1
        );
    }
}
