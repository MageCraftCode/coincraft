//! Import from the external source: preview, start, and the latest run. Cookie sessions only.
use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, AppError},
    importer::{
        Source,
        provider::{PROVIDERS, ProviderOut},
        run::{self, Merge},
    },
    session::SessionUser,
    state::fmt_local,
};
use axum::{Json, extract::State, http::StatusCode};
use import_ext::{
    plan::marker_tags,
    source::{Account, Category, Tag, display_name},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct PreviewAccount {
    source_id: String,
    name: String,
    currency: String,
    supported: bool,
    imported: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PreviewCategory {
    source_id: String,
    name: String,
    kind: String,
    /// Source id of the category this one is already merged into.
    merged_into: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PreviewOut {
    accounts: Vec<PreviewAccount>,
    categories: Vec<PreviewCategory>,
    tags: usize,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct StartReq {
    merges: Vec<Merge>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct StartOut {
    id: Uuid,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ImportRunOut {
    id: Uuid,
    status: String,
    stage: String,
    error: Option<String>,
    #[schema(value_type = Object)]
    counts: serde_json::Value,
    #[schema(value_type = Option<Object>)]
    report: Option<serde_json::Value>,
    started: String,
    finished: Option<String>,
}

#[utoipa::path(get, path = "/import/providers", responses((status = 200, body = Vec<ProviderOut>)))]
pub async fn providers(State(st): State<AppState>, _: SessionUser) -> Json<Vec<ProviderOut>> {
    Json(
        PROVIDERS
            .iter()
            .map(|p| p.out(st.import_help_url.as_deref()))
            .collect(),
    )
}

#[utoipa::path(get, path = "/import/preview", responses((status = 200, body = PreviewOut)))]
pub async fn preview(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<PreviewOut>, AppError> {
    let src = Source::for_user(&st, u.id).await?;
    let accounts: Vec<Account> = src.get_all("/accounts").await?;
    let categories: Vec<Category> = src.get_all("/categories").await?;
    let tags: Vec<Tag> = src.get_all("/tags").await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let imported: Vec<String> = sqlx::query_scalar!(
        "SELECT r.source_id FROM source_ref r JOIN account a ON a.id = r.local_id AND a.owner_id = pw_uid()
         WHERE r.owner_id = pw_uid() AND r.kind = 'account'"
    )
    .fetch_all(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        "SELECT r.source_id, r.local_id, c.name FROM source_ref r JOIN category c ON c.id = r.local_id AND c.owner_id = pw_uid()
         WHERE r.owner_id = pw_uid() AND r.kind = 'category'"
    )
    .fetch_all(&mut *tx)
    .await?;
    let cat_refs: HashMap<&str, (Uuid, &str)> = rows
        .iter()
        .map(|r| (r.source_id.as_str(), (r.local_id, r.name.as_str())))
        .collect();
    // A merge target is resolved by its own name, so within a group sharing one local category
    // the member named like it is the target (first listed if the user renamed it).
    let shown = |c: &Category| display_name(&c.name, c.name_override.as_deref());
    let mut target: HashMap<Uuid, &str> = HashMap::new();
    for c in &categories {
        if let Some((l, local_name)) = cat_refs.get(c.id.as_str()) {
            if shown(c).to_lowercase() == local_name.to_lowercase() {
                target.insert(*l, &c.id);
            } else {
                target.entry(*l).or_insert(&c.id);
            }
        }
    }
    let mut out = Vec::new();
    for c in categories
        .iter()
        .filter(|c| matches!(c.r#type.as_str(), "expense" | "income"))
    {
        let merged_into = cat_refs.get(c.id.as_str()).and_then(|(l, _)| {
            let t = target[l];
            (t != c.id).then(|| t.to_owned())
        });
        out.push(PreviewCategory {
            source_id: c.id.clone(),
            name: shown(c),
            kind: c.r#type.clone(),
            merged_into,
        });
    }
    let m = marker_tags(&tags);
    Ok(Json(PreviewOut {
        accounts: accounts
            .iter()
            .map(|a| PreviewAccount {
                source_id: a.id.clone(),
                name: display_name(&a.name, a.name_override.as_deref()),
                supported: crate::money::CURRENCIES.contains(&a.currency.code.as_str()),
                currency: a.currency.code.clone(),
                imported: imported.contains(&a.id),
            })
            .collect(),
        categories: out,
        tags: tags
            .iter()
            .filter(|t| !m.unreviewed.contains(&t.id) && !m.guessed.contains(&t.id))
            .count(),
    }))
}

#[utoipa::path(post, path = "/import/runs", request_body = StartReq, responses((status = 202, body = StartOut)))]
pub async fn start(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(req): ApiJson<StartReq>,
) -> Result<(StatusCode, Json<StartOut>), AppError> {
    let id = run::start(&st, u.id, req.merges).await?;
    Ok((StatusCode::ACCEPTED, Json(StartOut { id })))
}

#[utoipa::path(get, path = "/import/runs/latest", responses((status = 200, body = ImportRunOut)))]
pub async fn latest(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<ImportRunOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let r = sqlx::query!(
        r#"SELECT id, status, stage, error, counts, report, started_at, finished_at,
                  (status = 'running' AND updated_at < now() - interval '10 minutes') AS "stale!"
           FROM import_run WHERE owner_id = pw_uid() ORDER BY started_at DESC LIMIT 1"#
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let (status, error) = if r.stale {
        ("failed".to_owned(), Some("interrupted".to_owned()))
    } else {
        (r.status, r.error)
    };
    Ok(Json(ImportRunOut {
        id: r.id,
        status,
        stage: r.stage,
        error,
        counts: r.counts,
        report: r.report,
        started: fmt_local(r.started_at, &u.timezone),
        finished: r.finished_at.map(|t| fmt_local(t, &u.timezone)),
    }))
}

#[cfg(test)]
mod tests {
    use crate::{
        importer::{mock::Script, run::tests::setup},
        testutil::*,
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    async fn wait_done(app: &axum::Router, cookie: &str) -> Value {
        for _ in 0..400 {
            let (s, _, b) = call(
                app.clone(),
                Method::GET,
                "/api/import/runs/latest",
                Some(cookie),
                None,
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            if b["status"] != "running" {
                return b;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("run did not finish");
    }

    async fn post(app: &axum::Router, cookie: &str, merges: Value) -> (StatusCode, Value) {
        let (s, _, b) = call(
            app.clone(),
            Method::POST,
            "/api/import/runs",
            Some(cookie),
            Some(json!({"merges": merges})),
        )
        .await;
        (s, b)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn routes_are_cookie_only(pool: PgPool) {
        let st = state(pool);
        let fx = shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        for (who, auth) in principals(app.clone()).await {
            for (method, uri, body) in [
                (Method::GET, "/api/import/preview", None),
                (
                    Method::POST,
                    "/api/import/runs",
                    Some(json!({"merges": []})),
                ),
                (Method::GET, "/api/import/runs/latest", None),
            ] {
                let (s, _) = call_as(app.clone(), method, uri, &auth, body).await;
                match who {
                    "anon" => assert_eq!(s, StatusCode::UNAUTHORIZED, "{who} {uri}"),
                    "bearer_read" | "bearer_write" => {
                        assert_eq!(s, StatusCode::FORBIDDEN, "{who} {uri}")
                    }
                    _ => assert!(
                        s.is_client_error() && s != StatusCode::UNAUTHORIZED,
                        "{who} {uri} {s}"
                    ),
                }
            }
        }
        let _ = fx;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn import_paused_notifies(pool: PgPool) {
        let (st, u, seen) = setup(pool.clone(), "a@x.io").await;
        let app = crate::app(st, "/nonexistent");
        let c = login(app.clone(), "a@x.io", PW).await;
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Status(401, None));
        post(&app, &c, json!([])).await;
        wait_done(&app, &c).await;
        // The notice is written right after the run is marked paused.
        let mut n = Vec::new();
        for _ in 0..100 {
            n = sqlx::query_scalar!(
                "SELECT name FROM notification WHERE owner_id = $1 AND kind = 'job_paused'",
                u
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            if !n.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(n, vec!["import".to_string()]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn providers_listed_with_a_token_saved_and_read_per_provider(pool: PgPool) {
        let (mut st, _, _) = setup(pool, "a@x.io").await;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = login(app.clone(), "a@x.io", PW).await;
        let (s, _, b) = call(
            app.clone(),
            Method::GET,
            "/api/import/providers",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b.as_array().unwrap().len(), 1);
        let kind = b[0]["secret_kind"].as_str().unwrap();
        assert_eq!(b[0]["id"], super::PROVIDERS[0].id);
        assert_eq!(b[0]["name"], super::PROVIDERS[0].name);
        assert!(b[0]["help_url"].as_str().unwrap().starts_with("https://"));
        let path = format!("/api/me/secrets/{kind}");
        let (s, _, _) = call(
            app.clone(),
            Method::PUT,
            &path,
            Some(&c),
            Some(json!({"value": "t"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, _, list) = call(app, Method::GET, "/api/me/secrets", Some(&c), None).await;
        assert!(list.as_array().unwrap().iter().any(|x| x["kind"] == kind));

        st.import_help_url = Some("https://help.example/token".into());
        let app = crate::app(st, "/nonexistent");
        let (_, _, b) = call(app, Method::GET, "/api/import/providers", Some(&c), None).await;
        assert_eq!(b[0]["help_url"], "https://help.example/token");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn start_refusals(pool: PgPool) {
        let (mut st, u, _) = setup(pool, "a@x.io").await;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = login(app, "a@x.io", PW).await;
        let url = st.import_url.take();
        let app = crate::app(st.clone(), "/nonexistent");
        let (s, b) = post(&app, &c, json!([])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("import_not_configured"))
        );

        st.import_url = url;
        crate::secrets::delete(&st, Some(u), "import_token")
            .await
            .unwrap();
        let app = crate::app(st.clone(), "/nonexistent");
        let (s, b) = post(&app, &c, json!([])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("import_token_missing"))
        );

        crate::secrets::put(&st, Some(u), "import_token", b"x")
            .await
            .unwrap();
        let mut tx = crate::db::as_user(&st.pool, u).await.unwrap();
        sqlx::query!("INSERT INTO import_run (owner_id) VALUES ($1)", u)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (s, b) = post(&app, &c, json!([])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("import_running"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rejected_token_pauses_run(pool: PgPool) {
        let (st, _, seen) = setup(pool, "a@x.io").await;
        let app = crate::app(st, "/nonexistent");
        let c = login(app.clone(), "a@x.io", PW).await;
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Status(401, None));
        let (s, _) = post(&app, &c, json!([])).await;
        assert_eq!(s, StatusCode::ACCEPTED);
        let r = wait_done(&app, &c).await;
        assert_eq!(
            (r["status"].as_str(), r["error"].as_str()),
            (Some("paused"), Some("import_token_rejected"))
        );
        assert_eq!(seen.log.lock().unwrap().len(), 1);
        let (s, b) = post(&app, &c, json!([])).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("import_token_rejected"))
        );
        let (s, _, _) = call(
            app.clone(),
            Method::PUT,
            "/api/me/secrets/import_token",
            Some(&c),
            Some(json!({"value": "fresh-token"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = post(&app, &c, json!([])).await;
        assert_eq!(s, StatusCode::ACCEPTED);
        let r = wait_done(&app, &c).await;
        assert_eq!(r["status"], "done");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn import_is_owner_scoped(pool: PgPool) {
        let (st, editor, _) = setup(pool, "editor@x.io").await;
        // `setup` made the editor; add the rest of the sharing fixture around them.
        let owner = make_user(&st, "owner@x.io", PW, false).await;
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        let acc = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Casa', 'CRC') RETURNING id",
            owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
            acc,
            editor
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st.clone(), "/nonexistent");
        let ce = login(app.clone(), "editor@x.io", PW).await;
        let co = login(app.clone(), "owner@x.io", PW).await;
        assert_eq!(
            post(&app, &ce, json!([{"from": "12", "into": "13"}]))
                .await
                .0,
            StatusCode::ACCEPTED
        );
        assert_eq!(wait_done(&app, &ce).await["status"], "done");

        let mut tx = crate::db::as_user(&st.pool, editor).await.unwrap();
        let mine = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM account WHERE owner_id = $1"#,
            editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(mine, 25);
        let foreign = sqlx::query_scalar!(
            r#"SELECT (SELECT count(*) FROM account WHERE owner_id <> $1)
                    + (SELECT count(*) FROM category WHERE owner_id <> $1 AND NOT is_system)
                    + (SELECT count(*) FROM tag WHERE owner_id <> $1) AS "n!""#,
            editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            foreign, 1,
            "only the shared account is visible, none created for the owner"
        );
        drop(tx);

        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        let seen = sqlx::query_scalar!(
            r#"SELECT (SELECT count(*) FROM source_ref) + (SELECT count(*) FROM import_run) AS "n!""#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(seen, 0);
        drop(tx);
        let (s, _, _) = call(
            app.clone(),
            Method::GET,
            "/api/import/runs/latest",
            Some(&co),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // The mapped category also shows in the owner-scoped preview of the importer only.
        let (s, _, p) = call(
            app.clone(),
            Method::GET,
            "/api/import/preview",
            Some(&ce),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let merged: Vec<_> = p["categories"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| !c["merged_into"].is_null())
            .collect();
        assert_eq!(merged.len(), 1);
        assert_eq!(
            (
                merged[0]["source_id"].as_str(),
                merged[0]["merged_into"].as_str()
            ),
            (Some("12"), Some("13"))
        );
        assert!(
            p["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|a| a["imported"] == true)
        );
    }
}
