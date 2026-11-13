//! In-app notifications: the viewer's own inbox (RLS owner-only).

use super::{OkOut, ok};
use crate::{
    AppState,
    db::as_user,
    error::{ApiPath, AppError},
    notify::{Kind, message},
    session::SessionUser,
    state::fmt_local,
};
use axum::{Json, extract::State};
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct NotificationOut {
    pub id: Uuid,
    pub kind: String,
    /// Rendered in the viewer's language.
    pub text: String,
    /// In-app link, when the notice has one.
    pub path: Option<String>,
    pub when: String,
    pub read: bool,
}

/// `GET /api/notifications`: not dismissed, newest first, at most 50.
#[utoipa::path(get, path = "/notifications", responses((status = 200, body = Vec<NotificationOut>)))]
pub async fn list(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<NotificationOut>>, AppError> {
    let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", u.id)
        .fetch_one(&st.pool)
        .await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        "SELECT id, kind, name, created_at, read_at FROM notification
         WHERE dismissed_at IS NULL ORDER BY created_at DESC, id LIMIT 50"
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|r| {
                let k = Kind::parse(&r.kind)?;
                Some(NotificationOut {
                    id: r.id,
                    kind: r.kind,
                    text: message::render(k, &r.name, &lang),
                    path: message::path(k, &r.name),
                    when: fmt_local(r.created_at, &u.timezone),
                    read: r.read_at.is_some(),
                })
            })
            .collect(),
    ))
}

/// `POST /api/notifications/{id}/read`: marks it read (the first time only).
#[utoipa::path(post, path = "/notifications/{id}/read", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn read(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!(
        "UPDATE notification SET read_at = COALESCE(read_at, now()) WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(ok())
}

/// `POST /api/notifications/{id}/dismiss`: hides it from the list and the unread count.
#[utoipa::path(post, path = "/notifications/{id}/dismiss", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn dismiss(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!(
        "UPDATE notification SET dismissed_at = COALESCE(dismissed_at, now()) WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use crate::{
        notify::{Fanout, Kind, New, create, create_for},
        testutil::{self, Auth},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

    fn new<'a>(key: &str, name: &'a str) -> New<'a> {
        New {
            kind: Kind::Reminder,
            name,
            ref_kind: None,
            ref_id: None,
            dedup_key: key.into(),
        }
    }

    async fn setup(pool: PgPool) -> (crate::AppState, axum::Router, Uuid, Uuid, String, String) {
        let st = testutil::state(pool);
        let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let ca = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let cb = testutil::login(app.clone(), "b@x.io", testutil::PW).await;
        (st, app, a, b, ca, cb)
    }

    async fn get(app: &axum::Router, c: &str, uri: &str) -> Value {
        let (s, _, b) = testutil::call(app.clone(), Method::GET, uri, Some(c), None).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        b
    }

    async fn post(app: &axum::Router, c: &str, uri: &str) -> StatusCode {
        testutil::call(app.clone(), Method::POST, uri, Some(c), None)
            .await
            .0
    }

    async fn channel(st: &crate::AppState, owner: Uuid, kind: &str, enabled: bool, status: &str) {
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO notification_channel (owner_id, kind, enabled, status)
             VALUES (pw_uid(), $1, $2, $3)",
            kind,
            enabled,
            status
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn deliveries(st: &crate::AppState, owner: Uuid) -> Vec<String> {
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        let v = sqlx::query_scalar!("SELECT channel FROM delivery ORDER BY channel")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        v
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn list_newest_first_not_dismissed(pool: PgPool) {
        let (st, app, a, _, ca, _) = setup(pool).await;
        sqlx::query!("UPDATE app_user SET language = 'es' WHERE id = $1", a)
            .execute(&st.pool)
            .await
            .unwrap();
        let mut ids = vec![];
        for (k, n) in [("1", "Uno"), ("2", "Electricidad"), ("3", "Tres")] {
            ids.push(
                create_for(&st, a, new(k, n), Fanout::None)
                    .await
                    .unwrap()
                    .unwrap(),
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(
            post(&app, &ca, &format!("/api/notifications/{}/dismiss", ids[0])).await,
            StatusCode::OK
        );
        let l = get(&app, &ca, "/api/notifications").await;
        let l = l.as_array().unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0]["text"], "Recordatorio: Tres");
        assert_eq!(l[1]["text"], "Recordatorio: Electricidad");
        assert_eq!(l[1]["id"], ids[1].to_string());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn read_then_dismiss(pool: PgPool) {
        let (st, app, a, _, ca, _) = setup(pool).await;
        let id = create_for(&st, a, new("1", "X"), Fanout::None)
            .await
            .unwrap()
            .unwrap();
        create_for(&st, a, new("2", "Y"), Fanout::None)
            .await
            .unwrap();
        let sum = "/api/summary?month=2026-10";
        assert_eq!(get(&app, &ca, sum).await["unread"], 2);
        assert_eq!(
            post(&app, &ca, &format!("/api/notifications/{id}/read")).await,
            StatusCode::OK
        );
        assert_eq!(get(&app, &ca, sum).await["unread"], 1);
        let l = get(&app, &ca, "/api/notifications").await;
        assert!(l.as_array().unwrap().iter().any(|n| n["read"] == true));
        assert_eq!(
            post(&app, &ca, &format!("/api/notifications/{id}/dismiss")).await,
            StatusCode::OK
        );
        let l = get(&app, &ca, "/api/notifications").await;
        assert_eq!(l.as_array().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn other_user_404(pool: PgPool) {
        let (st, app, a, _, ca, cb) = setup(pool).await;
        let id = create_for(&st, a, new("1", "X"), Fanout::None)
            .await
            .unwrap()
            .unwrap();
        for act in ["read", "dismiss"] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                &format!("/api/notifications/{id}/{act}"),
                Some(&cb),
                None,
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("not_found"))
            );
        }
        assert_eq!(get(&app, &cb, "/api/notifications").await, json!([]));
        let l = get(&app, &ca, "/api/notifications").await;
        assert_eq!(l[0]["read"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn malformed_id_400(pool: PgPool) {
        let (_, app, _, _, ca, _) = setup(pool).await;
        for act in ["read", "dismiss"] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                &format!("/api/notifications/nope/{act}"),
                Some(&ca),
                None,
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request"))
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bearer_forbidden(pool: PgPool) {
        let (st, app, a, _, ca, _) = setup(pool).await;
        let id = create_for(&st, a, new("1", "X"), Fanout::None)
            .await
            .unwrap()
            .unwrap();
        let t = Auth::Bearer(testutil::token(app.clone(), &ca, &["entries:write"]).await);
        for (m, uri) in [
            (Method::GET, "/api/notifications".to_string()),
            (Method::POST, format!("/api/notifications/{id}/read")),
            (Method::POST, format!("/api/notifications/{id}/dismiss")),
        ] {
            let (s, _) = testutil::call_as(app.clone(), m, &uri, &t, None).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_dedups(pool: PgPool) {
        let (st, _, a, _, _, _) = setup(pool).await;
        channel(&st, a, "email", true, "ok").await;
        let first = create_for(&st, a, new("k", "X"), Fanout::All)
            .await
            .unwrap();
        let second = create_for(&st, a, new("k", "X"), Fanout::All)
            .await
            .unwrap();
        assert!(first.is_some() && second.is_none());
        assert_eq!(deliveries(&st, a).await, ["email"]);
        let mut tx = crate::db::as_user(&st.pool, a).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM notification"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_fanout(pool: PgPool) {
        let (st, _, a, b, _, _) = setup(pool).await;
        channel(&st, a, "email", true, "ok").await;
        channel(&st, a, "telegram", true, "failing").await;
        channel(&st, a, "push", false, "ok").await;
        create_for(&st, a, new("1", "X"), Fanout::All)
            .await
            .unwrap();
        assert_eq!(deliveries(&st, a).await, ["email"]);
        create_for(&st, a, new("2", "X"), Fanout::None)
            .await
            .unwrap();
        assert_eq!(deliveries(&st, a).await, ["email"]);
        channel(&st, b, "email", true, "ok").await;
        channel(&st, b, "telegram", true, "ok").await;
        let mut tx = crate::db::as_user(&st.pool, b).await.unwrap();
        create(&mut tx, new("3", "X"), Fanout::EmailOnly)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(deliveries(&st, b).await, ["email"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn me_monthly_report(pool: PgPool) {
        let (_, app, _, _, ca, _) = setup(pool).await;
        assert_eq!(get(&app, &ca, "/api/me").await["monthly_report"], false);
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::PATCH,
            "/api/me",
            Some(&ca),
            Some(json!({"monthly_report": true})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(get(&app, &ca, "/api/me").await["monthly_report"], true);
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            "/api/me",
            Some(&ca),
            Some(json!({"monthly_report": "yes"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("bad_request"))
        );
    }
}
