use crate::{AppState, email::valid_email, error::AppError};
use uuid::Uuid;

fn read_secret(var: &str, path: &std::path::Path) -> Result<zeroize::Zeroizing<String>, String> {
    let pw = zeroize::Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|e| format!("{var} ({}): cannot read: {e}", path.display()))?,
    );
    if pw.trim().is_empty() {
        return Err(format!("{var} ({}): file is empty", path.display()));
    }
    Ok(pw)
}

/// ALTER ROLE takes no bind parameters; a doubled quote keeps any password inside the literal.
fn set_app_password_sql(pw: &str) -> String {
    format!(
        "ALTER ROLE coincraft_app PASSWORD '{}'",
        pw.replace('\'', "''")
    )
}

/// First-run and upgrade step: all migrations as the DB owner (the superuser of `postgres:17`;
/// 0003/0005/0014 create BYPASSRLS roles), then the app role's password from its secret file.
/// Reads owner and app passwords from files so neither reaches argv or the app container.
pub async fn migrate(
    db_url: &str,
    owner: &str,
    owner_pw_file: &std::path::Path,
    app_pw_file: &std::path::Path,
) -> Result<(), String> {
    use sqlx::{ConnectOptions, Connection, postgres::PgConnectOptions};
    let owner_pw = read_secret("COINCRAFT_DB_OWNER_PASSWORD_FILE", owner_pw_file)?;
    let app_pw = read_secret("COINCRAFT_DB_APP_PASSWORD_FILE", app_pw_file)?;
    let opts = <PgConnectOptions as std::str::FromStr>::from_str(db_url)
        .map_err(|_| "DATABASE_URL: not a valid postgres URL".to_string())?
        .username(owner)
        .password(owner_pw.trim())
        .disable_statement_logging();
    let mut c = opts.connect().await.map_err(|e| {
        // The sqlx error names the cause (TLS verification, refused connection) and carries no credentials.
        format!(
            "owner login failed: {}",
            e.as_database_error()
                .map_or_else(|| e.to_string(), |d| d.message().to_string())
        )
    })?;
    sqlx::migrate!("../../migrations")
        .run(&mut c)
        .await
        .map_err(|e| format!("migrations failed: {e}"))?;
    sqlx::query(sqlx::AssertSqlSafe(set_app_password_sql(app_pw.trim())))
        .execute(&mut c)
        .await
        .map_err(|e| format!("setting the app role password failed: {e}"))?;
    let _ = c.close().await;
    Ok(())
}

#[derive(Debug)]
pub enum CreateAdmin {
    Created(Uuid),
    Exists,
}

pub async fn create_admin(
    st: &AppState,
    email: &str,
    password: &str,
    if_missing: bool,
) -> Result<CreateAdmin, AppError> {
    let email = valid_email(email)?;
    if sqlx::query_scalar!("SELECT id FROM app_user WHERE email = $1", email)
        .fetch_optional(&st.pool)
        .await?
        .is_some()
    {
        return existing(st, &email, if_missing).await;
    }
    auth::check_policy(password, &[&email])?;
    let h = st.hash_pw(password).await?;
    // ON CONFLICT covers a concurrent insert between the check above and here.
    match sqlx::query_scalar!(
        "INSERT INTO app_user (email, password_hash, is_admin) VALUES ($1, $2, true) ON CONFLICT (email) DO NOTHING RETURNING id",
        email,
        h
    )
    .fetch_optional(&st.pool)
    .await?
    {
        Some(id) => Ok(CreateAdmin::Created(id)),
        None => existing(st, &email, if_missing).await,
    }
}

/// For a locked-out admin (or anyone): new password from stdin, same policy as everywhere,
/// every session and API token of that user revoked. TOTP stays.
pub async fn reset_password(st: &AppState, email: &str, password: &str) -> Result<Uuid, AppError> {
    let email = valid_email(email)?;
    let id = sqlx::query_scalar!("SELECT id FROM app_user WHERE email = $1", email)
        .fetch_optional(&st.pool)
        .await?
        .ok_or(AppError::NotFound)?;
    crate::routes::admin::replace_password(st, id, &email, password).await?;
    Ok(id)
}

/// Clears exactly one retained OIDC identity. A retry after success is a no-op.
pub async fn clear_deleted_oidc_identity(
    st: &AppState,
    issuer: &str,
    subject: &str,
) -> Result<bool, AppError> {
    if crate::oidc::issuer_url(issuer.to_owned()).is_none() || !crate::oidc::valid_subject(subject)
    {
        return Err(AppError::Validation("invalid_oidc_identity"));
    }
    let mut tx = st.pool.begin().await?;
    let cleared = sqlx::query_scalar!(
        r#"SELECT oidc_clear_deleted_identity($1, $2) AS "cleared!""#,
        issuer,
        subject,
    )
    .fetch_one(&mut *tx)
    .await?;
    if cleared {
        use crate::audit::{Event, Kind, record};
        record(&mut *tx, Event::new(Kind::OidcDeletedIdentityCleared)).await?;
    }
    tx.commit().await?;
    Ok(cleared)
}

/// The line typed at the prompt must be the normalized email: case and surrounding whitespace
/// (the newline included) do not matter, anything else does.
pub fn confirmation_matches(email: &str, typed: &str) -> bool {
    crate::email::normalize_email(typed) == email
}

#[derive(Debug, PartialEq, Eq)]
pub enum DisableTotp {
    Disabled(Uuid),
    /// The user had no two-factor rows: nothing was changed.
    NotEnabled(Uuid),
}

/// For a user who lost the authenticator and the recovery codes (or the KEK, so nothing can be
/// decrypted). Deletes rows only, never reads the seed. `typed` is the email typed again at the
/// prompt; unknown emails and mismatches get the same generic refusal.
pub async fn disable_totp(
    st: &AppState,
    email: &str,
    typed: &str,
) -> Result<DisableTotp, AppError> {
    let email = valid_email(email)?;
    if !confirmation_matches(&email, typed) {
        return Err(AppError::NotFound);
    }
    let id = sqlx::query_scalar!("SELECT id FROM app_user WHERE email = $1", email)
        .fetch_optional(&st.pool)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut tx = crate::db::as_user(&st.pool, id).await?;
    let seeds = sqlx::query!(
        "DELETE FROM secret WHERE owner_id = $1 AND kind IN ('totp_seed', 'totp_pending')",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let codes = sqlx::query!("DELETE FROM recovery_code WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if seeds + codes == 0 {
        return Ok(DisableTotp::NotEnabled(id));
    }
    sqlx::query!(
        "UPDATE app_user SET totp_last_step = NULL WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM session WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    crate::session::forget_trusted(&mut tx, id).await?;
    sqlx::query!("DELETE FROM api_token WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM login_throttle WHERE key = ANY($1)",
        &[
            crate::throttle::email_key(st, &email),
            format!("2fa:{id}"),
            format!("email-change:{id}"),
        ]
    )
    .execute(&mut *tx)
    .await?;
    crate::notify::create(
        &mut tx,
        crate::notify::New {
            kind: crate::notify::Kind::TotpDisabled,
            name: "",
            ref_kind: None,
            ref_id: None,
            dedup_key: format!("totp_disabled:{}", Uuid::new_v4()),
        },
        crate::notify::Fanout::All,
    )
    .await?;
    crate::audit::record(
        &mut *tx,
        crate::audit::Event::new(crate::audit::Kind::TotpDisabledByOperator).subject(id),
    )
    .await?;
    tx.commit().await?;
    tracing::info!(user = %id, "audit: totp disabled by operator");
    Ok(DisableTotp::Disabled(id))
}

async fn existing(st: &AppState, email: &str, if_missing: bool) -> Result<CreateAdmin, AppError> {
    if !if_missing {
        return Err(AppError::Conflict("email_taken"));
    }
    let admin = sqlx::query_scalar!("SELECT is_admin FROM app_user WHERE email = $1", email)
        .fetch_one(&st.pool)
        .await?;
    if admin {
        Ok(CreateAdmin::Exists)
    } else {
        Err(AppError::Conflict("user_not_admin"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use sqlx::PgPool;

    #[test]
    fn app_password_literal_survives_quotes() {
        assert_eq!(
            set_app_password_sql("a'b\\c"),
            "ALTER ROLE coincraft_app PASSWORD 'a''b\\c'"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_admin_once(pool: PgPool) {
        let st = state(pool);
        assert!(matches!(
            create_admin(&st, " Root@X.io ", PW, false).await.unwrap(),
            CreateAdmin::Created(_)
        ));
        assert_eq!(
            create_admin(&st, "root@x.io", PW, false).await.unwrap_err(),
            AppError::Conflict("email_taken")
        );
        assert!(matches!(
            create_admin(&st, "root@x.io", PW, true).await.unwrap(),
            CreateAdmin::Exists
        ));
        assert_eq!(
            create_admin(&st, "b@x.io", "short", false)
                .await
                .unwrap_err(),
            AppError::Validation("password_too_short")
        );
        assert_eq!(
            create_admin(&st, "not an email", PW, false)
                .await
                .unwrap_err(),
            AppError::Validation("invalid_email")
        );
        let r = sqlx::query!("SELECT email, is_admin FROM app_user")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!((r.email.as_str(), r.is_admin), ("root@x.io", true));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reset_password_revokes_sessions_and_applies_policy(pool: PgPool) {
        let st = state(pool.clone());
        let id = make_user(&st, "ana@x.io", PW, true).await;
        sqlx::query!(
            "INSERT INTO trusted_device (user_id, token_hash, expires_at) VALUES ($1, '\\x01', now() + interval '1 day')",
            id
        )
        .execute(&pool)
        .await
        .unwrap();
        let (_, hash) = auth::new_token("").unwrap();
        sqlx::query!(
            "INSERT INTO session (user_id, token_hash) VALUES ($1, $2)",
            id,
            hash
        )
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(
            reset_password(&st, "ana@x.io", "short").await.unwrap_err(),
            AppError::Validation("password_too_short")
        );
        assert_eq!(
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM session"#)
                .fetch_one(&st.pool)
                .await
                .unwrap(),
            1,
            "a refused password revokes nothing"
        );
        assert_eq!(
            reset_password(&st, "nobody@x.io", PW).await.unwrap_err(),
            AppError::NotFound
        );
        reset_password(&st, " Ana@X.io ", "orange piano river ninety")
            .await
            .unwrap();
        let phc = sqlx::query_scalar!("SELECT password_hash FROM app_user WHERE id = $1", id)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert!(
            st.hasher
                .verify("orange piano river ninety", phc.as_deref().unwrap())
        );
        let trusted = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM trusted_device"#)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(trusted, 0, "trusted devices go with the password");
        assert_eq!(
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM session"#)
                .fetch_one(&st.pool)
                .await
                .unwrap(),
            0
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn if_missing_refuses_existing_non_admin(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "ana@x.io", PW, false).await;
        assert_eq!(
            create_admin(&st, "ana@x.io", PW, true).await.unwrap_err(),
            AppError::Conflict("user_not_admin")
        );
    }

    async fn count(st: &AppState, table: &str, id: Uuid) -> i64 {
        // test-only raw SQL: table name is a literal from this module
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE {} = $1",
            if table == "secret" {
                "owner_id"
            } else {
                "user_id"
            }
        )))
        .bind(id)
        .fetch_one(&st.pool)
        .await
        .unwrap()
    }

    async fn with_totp(st: &AppState, email: &str) -> Uuid {
        let id = make_user(st, email, PW, false).await;
        crate::secrets::put(st, Some(id), "totp_seed", b"seed")
            .await
            .unwrap();
        crate::secrets::put(st, Some(id), "totp_pending", b"pend")
            .await
            .unwrap();
        crate::secrets::put(st, Some(id), "other", b"keep")
            .await
            .unwrap();
        sqlx::query!(
            "INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, '\\x01'), ($1, '\\x02')",
            id
        )
        .execute(&st.pool)
        .await
        .unwrap();
        sqlx::query!("UPDATE app_user SET totp_last_step = 7 WHERE id = $1", id)
            .execute(&st.pool)
            .await
            .unwrap();
        let (_, h1) = auth::new_token("").unwrap();
        let (_, h2) = auth::new_token("").unwrap();
        sqlx::query!(
            "INSERT INTO session (user_id, token_hash) VALUES ($1, $2)",
            id,
            h1
        )
        .execute(&st.pool)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at)
             VALUES ($1, 't', $2, '{}', now() + interval '1 day')",
            id,
            h2
        )
        .execute(&st.pool)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures) VALUES ($1, 3), ($2, 3)",
            crate::throttle::email_key(st, email),
            format!("2fa:{id}")
        )
        .execute(&st.pool)
        .await
        .unwrap();
        id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_totp_clears_everything_and_password_login_works(pool: PgPool) {
        let st = state(pool.clone());
        let id = with_totp(&st, "ana@x.io").await;
        let other = with_totp(&st, "bo@x.io").await;
        assert_eq!(
            disable_totp(&st, " Ana@X.io ", "ana@x.io").await.unwrap(),
            DisableTotp::Disabled(id)
        );
        assert_eq!(count(&st, "recovery_code", id).await, 0);
        assert_eq!(count(&st, "session", id).await, 0);
        assert_eq!(count(&st, "api_token", id).await, 0);
        assert_eq!(count(&st, "secret", id).await, 1, "only the totp kinds go");
        assert_eq!(
            sqlx::query_scalar!("SELECT totp_last_step FROM app_user WHERE id = $1", id)
                .fetch_one(&st.pool)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM login_throttle"#)
                .fetch_one(&st.pool)
                .await
                .unwrap(),
            2,
            "only the other user's throttle rows stay"
        );
        let mut tx = crate::db::as_user(&st.pool, id).await.unwrap();
        let n = sqlx::query!(
            "SELECT kind, name FROM notification WHERE owner_id = $1",
            id
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!((n.kind.as_str(), n.name.as_str()), ("totp_disabled", ""));
        // the operator leaves an audit row about the user, with no actor and no address
        let ev: (Option<Uuid>, Option<Uuid>, Option<String>) = sqlx::query_as(
            "SELECT actor_user_id, subject_user_id, host(ip) FROM audit_event WHERE kind = 'totp_disabled_by_operator'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(ev, (None, Some(id), None));
        // the other user is untouched
        assert_eq!(count(&st, "recovery_code", other).await, 2);
        assert_eq!(count(&st, "session", other).await, 1);
        // password alone signs in now
        crate::testutil::login(crate::app(st.clone(), "/nonexistent"), "ana@x.io", PW).await;
    }

    #[test]
    fn confirmation_line_parsing() {
        assert!(confirmation_matches("a@x.io", "a@x.io\n"));
        assert!(confirmation_matches("a@x.io", " A@X.io \r\n"));
        assert!(!confirmation_matches("a@x.io", ""));
        assert!(!confirmation_matches("a@x.io", "b@x.io\n"));
        assert!(!confirmation_matches("a@x.io", "a@x.io extra"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_totp_never_touches_the_vault(pool: PgPool) {
        let mut st = state(pool);
        let id = with_totp(&st, "ana@x.io").await;
        // a ring that cannot open anything stored, as when the KEK is lost
        st.keys = std::sync::Arc::new(
            vault::KeyRing::parse("1:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=").unwrap(),
        );
        assert_eq!(
            disable_totp(&st, "ana@x.io", "ana@x.io").await.unwrap(),
            DisableTotp::Disabled(id)
        );
        assert_eq!(count(&st, "recovery_code", id).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_totp_refuses_unknown_and_wrong_confirmation(pool: PgPool) {
        let st = state(pool);
        let id = with_totp(&st, "ana@x.io").await;
        assert_eq!(
            disable_totp(&st, "nobody@x.io", "nobody@x.io")
                .await
                .unwrap_err(),
            AppError::NotFound
        );
        assert_eq!(
            disable_totp(&st, "ana@x.io", "bo@x.io").await.unwrap_err(),
            AppError::NotFound
        );
        assert_eq!(count(&st, "recovery_code", id).await, 2);
        assert_eq!(count(&st, "session", id).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_totp_without_2fa_changes_nothing(pool: PgPool) {
        let st = state(pool);
        let id = make_user(&st, "ana@x.io", PW, false).await;
        let (_, h) = auth::new_token("").unwrap();
        sqlx::query!(
            "INSERT INTO session (user_id, token_hash) VALUES ($1, $2)",
            id,
            h
        )
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(
            disable_totp(&st, "ana@x.io", "ana@x.io").await.unwrap(),
            DisableTotp::NotEnabled(id)
        );
        assert_eq!(count(&st, "session", id).await, 1, "sessions stay");
    }
}
