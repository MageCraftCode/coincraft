//! Auth throttle counters, keyed by purpose and the client IP or a keyed account identifier.
use crate::error::AppError;
use sqlx::PgPool;
use time::OffsetDateTime;

pub const EMAIL: i32 = 5;
pub const IP: i32 = 20;

/// Throttle key for a normalized email, keyed with the pepper so a DB dump plus a list of
/// candidate emails cannot confirm who was attempted.
pub fn email_key(st: &crate::AppState, email: &str) -> String {
    let hex: String = st
        .hasher
        .keyed_digest(email.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("email:{hex}")
}

pub async fn check(pool: &PgPool, key: &str) -> Result<(), AppError> {
    let locked = sqlx::query_scalar!(
        r#"SELECT locked_until > now() AS "l!" FROM login_throttle WHERE key = $1 AND locked_until IS NOT NULL"#,
        key
    )
    .fetch_optional(pool)
    .await?
    .unwrap_or(false);
    if locked {
        Err(AppError::TooManyAttempts)
    } else {
        Ok(())
    }
}

/// Counts every admitted request in a one-minute window starting at the first request.
/// Use a separate key namespace from failure-based throttles.
pub async fn count_per_minute(pool: &PgPool, key: &str, limit: i32) -> Result<(), AppError> {
    prune(pool).await?;
    let count = sqlx::query!(
        "INSERT INTO login_throttle (key, failures, locked_until)
         VALUES ($1, 1, now() + interval '1 minute')
         ON CONFLICT (key) DO UPDATE SET
           failures = CASE WHEN login_throttle.locked_until <= now() THEN 1 ELSE login_throttle.failures + 1 END,
           locked_until = CASE WHEN login_throttle.locked_until <= now() THEN EXCLUDED.locked_until ELSE login_throttle.locked_until END,
           updated_at = now()
         WHERE login_throttle.locked_until <= now() OR login_throttle.failures < $2",
        key,
        limit,
    )
    .execute(pool)
    .await?
    .rows_affected();
    if count == 0 {
        return Err(AppError::TooManyAttempts);
    }
    Ok(())
}

async fn prune(pool: &PgPool) -> Result<(), AppError> {
    // Full scan: add an index on updated_at or schedule the purge if the table grows past ~100k rows.
    sqlx::query!(
        "DELETE FROM login_throttle WHERE updated_at < now() - interval '1 day'
           AND (locked_until IS NULL OR locked_until < now() - interval '1 day')"
    )
    .execute(pool)
    .await?;
    Ok(())
}

type Ts = OffsetDateTime;

/// What one `fail` saw and wrote, so `undo` can take back exactly that attempt.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub key: String,
    prev_locked_until: Option<Ts>,
    /// `None` when this attempt created the row.
    prev_updated_at: Option<Ts>,
    pub locked_until: Option<Ts>,
    updated_at: Ts,
}

/// After `threshold` failures within an hour: lock 30 s, doubling per further failure, max 15 min.
/// Email keys use 5; IP keys use 20 (a household or NAT shares one IP).
pub async fn fail(pool: &PgPool, key: &str, threshold: i32) -> Result<Recorded, AppError> {
    prune(pool).await?;
    let mut tx = pool.begin().await?;
    let prev = sqlx::query!(
        "SELECT locked_until, updated_at FROM login_throttle WHERE key = $1 FOR UPDATE",
        key
    )
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO login_throttle (key, failures) VALUES ($1, 1)
           ON CONFLICT (key) DO UPDATE SET
             failures = CASE WHEN login_throttle.updated_at < now() - interval '1 hour' THEN 1 ELSE login_throttle.failures + 1 END,
             updated_at = now()"#,
        key
    )
    .execute(&mut *tx)
    .await?;
    // Exponent capped: 30 s * 2^5 already exceeds 15 min, and an uncapped one overflows
    // `interval` after ~57 failures, which would error out and stop locking.
    let now = sqlx::query!(
        r#"UPDATE login_throttle SET locked_until = CASE WHEN failures >= $2
             THEN now() + LEAST(interval '15 minutes', interval '30 seconds' * power(2, LEAST(failures - $2, 5)))
             ELSE locked_until END
           WHERE key = $1 RETURNING locked_until, updated_at"#,
        key,
        threshold
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Recorded {
        key: key.to_string(),
        prev_locked_until: prev.as_ref().and_then(|p| p.locked_until),
        prev_updated_at: prev.map(|p| p.updated_at),
        locked_until: now.locked_until,
        updated_at: now.updated_at,
    })
}

/// Takes back one attempt recorded before a hash that turned out fine.
/// The count is a pure decrement of this request's own increment: writing back an absolute
/// count (the earlier exact-restore) overwrote concurrent requests' increments, since with no
/// row yet `FOR UPDATE` locks nothing and racing first attempts all saw 0; that let correct
/// logins hide password spraying from the same IP.
/// Lock and timestamp are compare-and-set: restored only if they are still what this attempt
/// wrote, so a concurrent attacker's lock survives and the lock we set is always reverted.
/// When attempts interleave, `updated_at` can stay at a later value than strictly needed
/// (errs toward a longer counting window); that is acceptable.
pub async fn undo(pool: &PgPool, r: &Recorded) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE login_throttle SET
           failures = GREATEST(failures - 1, 0),
           locked_until = CASE WHEN locked_until IS NOT DISTINCT FROM $2 THEN $3 ELSE locked_until END,
           updated_at = CASE WHEN updated_at = $4 THEN $5 ELSE updated_at END
         WHERE key = $1",
        r.key,
        r.locked_until,
        r.prev_locked_until,
        r.updated_at,
        r.prev_updated_at.unwrap_or(r.updated_at)
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear(pool: &PgPool, key: &str) -> Result<(), AppError> {
    sqlx::query!("DELETE FROM login_throttle WHERE key = $1", key)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrations = "../../migrations")]
    async fn lock_is_capped_at_15_minutes_after_many_failures(pool: PgPool) {
        sqlx::query!("INSERT INTO login_throttle (key, failures) VALUES ('k', 500)")
            .execute(&pool)
            .await
            .unwrap();
        fail(&pool, "k", EMAIL).await.unwrap();
        let s: f64 = sqlx::query_scalar!(
            r#"SELECT EXTRACT(EPOCH FROM locked_until - now())::float8 AS "s!" FROM login_throttle"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(s > 890.0 && s <= 900.0, "{s}");
        assert_eq!(check(&pool, "k").await, Err(AppError::TooManyAttempts));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stale_rows_are_purged_on_write(pool: PgPool) {
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until, updated_at) VALUES
               ('stale', 9, now() - interval '2 days', now() - interval '2 days'),
               ('stale-unlocked', 1, NULL, now() - interval '2 days'),
               ('recent', 1, NULL, now() - interval '1 hour')"
        )
        .execute(&pool)
        .await
        .unwrap();
        fail(&pool, "new", EMAIL).await.unwrap();
        let mut keys: Vec<String> = sqlx::query_scalar!("SELECT key FROM login_throttle")
            .fetch_all(&pool)
            .await
            .unwrap();
        keys.sort();
        assert_eq!(keys, ["new", "recent"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn undo_keeps_a_lock_set_by_a_concurrent_failure(pool: PgPool) {
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until, updated_at) VALUES ('k', 25, now() - interval '1 second', now() - interval '10 minutes')"
        )
        .execute(&pool)
        .await
        .unwrap();
        let before: (Option<OffsetDateTime>, OffsetDateTime) =
            sqlx::query!("SELECT locked_until, updated_at FROM login_throttle")
                .fetch_one(&pool)
                .await
                .map(|r| (r.locked_until, r.updated_at))
                .unwrap();
        let ours = fail(&pool, "k", IP).await.unwrap();
        undo(&pool, &ours).await.unwrap();
        let r = sqlx::query!("SELECT failures, locked_until, updated_at FROM login_throttle")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            (r.failures, r.locked_until, r.updated_at),
            (25, before.0, before.1),
            "undo alone restores"
        );
        let ours = fail(&pool, "k", IP).await.unwrap();
        let theirs = fail(&pool, "k", IP).await.unwrap(); // attacker fails meanwhile
        undo(&pool, &ours).await.unwrap();
        let r = sqlx::query!("SELECT failures, locked_until FROM login_throttle")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(r.failures, 26);
        assert_eq!(
            r.locked_until, theirs.locked_until,
            "attacker's lock survives"
        );
        assert_eq!(check(&pool, "k").await, Err(AppError::TooManyAttempts));
    }

    /// N wrong + M correct attempts racing on one key: exactly N failures remain.
    async fn race(pool: &PgPool, wrong: usize, correct: usize) -> i32 {
        sqlx::query!("DELETE FROM login_throttle WHERE key = 'race'")
            .execute(pool)
            .await
            .unwrap();
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(wrong + correct));
        let tasks: Vec<_> = (0..wrong + correct)
            .map(|i| {
                let (pool, barrier) = (pool.clone(), barrier.clone());
                tokio::spawn(async move {
                    barrier.wait().await;
                    let rec = fail(&pool, "race", IP).await.unwrap();
                    if i >= wrong {
                        undo(&pool, &rec).await.unwrap();
                    }
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        sqlx::query_scalar!("SELECT failures FROM login_throttle WHERE key = 'race'")
            .fetch_optional(pool)
            .await
            .unwrap()
            .unwrap_or(0)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_undo_never_loses_or_invents_failures(pool: PgPool) {
        for round in 0..20 {
            assert_eq!(race(&pool, 0, 4).await, 0, "round {round}: correct only");
            assert_eq!(
                race(&pool, 2, 3).await,
                2,
                "round {round}: 2 wrong + 3 correct"
            );
        }
    }

    #[tokio::test]
    async fn email_key_is_peppered_hex() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let st = crate::testutil::state(pool);
        let k = email_key(&st, "a@x.io");
        assert!(k.starts_with("email:") && k.len() == 6 + 64, "{k}");
        assert!(!k.contains("a@x.io"));
        let unpeppered: String = auth::hash_token("a@x.io")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_ne!(
            k,
            format!("email:{unpeppered}"),
            "a DB dump plus an email list must not confirm attempts"
        );
    }
}
