//! `/api/exports`: CSV / XLSX (optionally zipped with the attachments) of the caller's visible
//! entries, stored under `<attachment_dir>/exports/<id>` for 30 days. Owner only, in the query
//! and in RLS; the bytes are built inside one `as_user` transaction.

use crate::{
    AppState,
    db::{as_user, as_user_snapshot},
    error::{ApiJson, ApiPath, AppError},
    export::{self, ExportKind, Lang},
    files,
    routes::{attachments::FileBytes, entries::bound},
    session::{AuthUser, SessionUser},
    sharing::Filter,
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, io::Write, path::PathBuf};
use time::Date;
use time::OffsetDateTime;
use uuid::Uuid;

const MAX_ROWS: usize = 100_000;
const MAX_FILES: i64 = 20;

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportIn {
    /// `csv` or `xlsx`.
    format: String,
    /// At least one of `expense`, `income`, `transfer`, `adjustment`.
    kinds: Vec<String>,
    /// Zip the file with the entries' attachment files.
    attachments: bool,
    /// Local dates `YYYY-MM-DD`, both inclusive; at most 10 years.
    from: String,
    to: String,
    /// Account ids to leave out.
    #[serde(default)]
    exclude: Vec<Uuid>,
    /// Keep entries of these categories (empty = no filter).
    #[serde(default)]
    categories: Vec<Uuid>,
    /// Keep entries having any of these tags (empty = no filter).
    #[serde(default)]
    tags: Vec<Uuid>,
    /// Include planned incomes and expenses. Omit to export recorded entries regardless of date.
    include_planned: Option<bool>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ExportOut {
    pub id: Uuid,
    pub filename: String,
    /// `csv`, `xlsx`, or `zip` when the attachments are included.
    pub format: String,
    pub size: i64,
    /// Entry rows in the file.
    pub count: i32,
    /// RFC 3339, UTC.
    pub created_at: String,
}

fn dir(st: &AppState) -> PathBuf {
    st.attachment_dir.join("exports")
}

fn day(s: &str) -> Result<Date, AppError> {
    crate::dates::try_parse_iso(s)
        .ok()
        .filter(|_| s.len() == 10)
        .ok_or(AppError::Validation("invalid_date"))
}

fn ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "pdf",
    }
}

fn zip_err(e: impl std::fmt::Display) -> AppError {
    tracing::error!(error = %e, "export zip");
    AppError::Internal
}

/// `POST /api/exports`: builds and stores the file; 400 `range_too_long` (> 10 years),
/// `too_many_rows` (> 100 000), `bad_request` (unknown/no kind, bad format).
#[utoipa::path(post, path = "/exports", request_body = ExportIn, responses((status = 201, body = ExportOut)))]
pub async fn create(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(r): ApiJson<ExportIn>,
) -> Result<(StatusCode, Json<ExportOut>), AppError> {
    let xlsx = match r.format.as_str() {
        "csv" => false,
        "xlsx" => true,
        _ => return Err(AppError::Validation("bad_request")),
    };
    let mut kinds = Vec::new();
    for k in &r.kinds {
        let k = ExportKind::from_str(k).ok_or(AppError::Validation("bad_request"))?;
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    if kinds.is_empty() {
        return Err(AppError::Validation("bad_request"));
    }
    let (from_day, to_day) = (day(&r.from)?, day(&r.to)?);
    if to_day < from_day {
        return Err(AppError::Validation("invalid_range"));
    }
    if crate::tz::add_months(from_day, 120).is_none_or(|limit| to_day >= limit) {
        return Err(AppError::Validation("range_too_long"));
    }
    let tz = &u.timezone;
    let from = bound(&r.from, tz)?;
    let to = to_day
        .next_day()
        .and_then(|d| crate::state::local_midnight(d, tz))
        .ok_or(AppError::Validation("invalid_date"))?;
    let tzp = crate::tz::Tz::parse_or_utc(tz);
    let now = OffsetDateTime::now_utc();

    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let lang = Lang::from_code(
        &sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", u.id)
            .fetch_one(&mut *tx)
            .await?,
    );
    let mut entries = super::planned_entries::load(
        &mut tx,
        &Filter {
            from: Some(from),
            to: Some(to),
            // The explicit list only: the UI always sends it, so the stored switched-off set must not apply.
            exclude: Some(r.exclude).filter(|x| !x.is_empty()),
            ..Filter::default()
        },
        now,
        r.include_planned,
    )
    .await?;
    if !r.categories.is_empty() {
        // Per kind, as the screen's two panes: a pane with nothing picked keeps all of its kind.
        let picked: HashMap<Uuid, String> = sqlx::query!(
            "SELECT id, kind FROM category WHERE id = ANY($1)",
            &r.categories
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|c| (c.id, c.kind))
        .collect();
        let has = |kind: &str| picked.values().any(|k| k == kind);
        let (any_exp, any_inc) = (has("expense"), has("income"));
        entries.retain(|e| {
            let narrowed = match e.kind.as_str() {
                "expense" => any_exp,
                "income" => any_inc,
                _ => false,
            };
            !narrowed
                || e.category
                    .as_ref()
                    .is_some_and(|c| picked.contains_key(&c.id))
        });
    }
    if !r.tags.is_empty() {
        entries.retain(|e| e.tags.iter().any(|t| r.tags.contains(&t.id)));
    }
    let accounts: HashMap<Uuid, String> = sqlx::query!("SELECT id, name FROM account")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|a| (a.id, a.name))
        .collect();
    let mut rows = export::rows(&entries, &accounts, &tzp, &kinds, now);
    if rows.len() > MAX_ROWS {
        return Err(AppError::Validation("too_many_rows"));
    }

    // shortcut: attachment bytes are held in memory until zipped; stream if exports get big.
    let mut files_in: Vec<(String, Vec<u8>)> = Vec::new();
    if r.attachments {
        let ids: Vec<Uuid> = rows.iter().map(|x| x.id).collect();
        let atts = sqlx::query!(
            "SELECT id, entry_id, mime FROM attachment WHERE entry_id = ANY($1) ORDER BY created_at, id",
            &ids
        )
        .fetch_all(&mut *tx)
        .await?;
        let at: HashMap<Uuid, usize> = rows.iter().enumerate().map(|(i, x)| (x.id, i)).collect();
        for a in atts {
            match tokio::fs::read(files::path(&st, a.id)).await {
                Ok(bytes) => {
                    let name = format!("{}-{}.{}", a.entry_id, a.id, ext(&a.mime));
                    rows[at[&a.entry_id]].attachments.push(name.clone());
                    files_in.push((name, bytes));
                }
                Err(e) => {
                    tracing::warn!(attachment = %a.id, error = %e, "export: attachment file missing")
                }
            }
        }
    }

    let inner_ext = if xlsx { "xlsx" } else { "csv" };
    let data = if xlsx {
        export::xlsx(&rows, lang, &kinds, r.attachments).map_err(zip_err)?
    } else {
        export::csv(&rows, lang, r.attachments)
    };
    let inner = export::file_name(from_day, to_day, inner_ext);
    let (format, filename, data) = if r.attachments {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file(&inner, opts).map_err(zip_err)?;
        z.write_all(&data).map_err(zip_err)?;
        for (name, bytes) in &files_in {
            z.start_file(format!("adjuntos/{name}"), opts)
                .map_err(zip_err)?;
            z.write_all(bytes).map_err(zip_err)?;
        }
        let zipped = z.finish().map_err(zip_err)?.into_inner();
        ("zip", export::file_name(from_day, to_day, "zip"), zipped)
    } else {
        (inner_ext, inner, data)
    };

    // The file lands before the row commits; `Pending` removes it if anything below fails.
    let id = Uuid::new_v4();
    tokio::fs::create_dir_all(dir(&st))
        .await
        .map_err(files::io)?;
    let part = dir(&st).join(format!("{id}.part"));
    let mut pending = files::Pending::new(part.clone());
    {
        use tokio::io::AsyncWriteExt;
        let mut f = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)
            .await
            .map_err(files::io)?;
        f.write_all(&data).await.map_err(files::io)?;
        f.sync_all().await.map_err(files::io)?;
    }
    pending.rename(dir(&st).join(id.to_string())).await?;
    // Serializes concurrent exports of one user so the cap trim below sees every row.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(u.id.to_string())
        .execute(&mut *tx)
        .await?;
    let created_at = sqlx::query_scalar!(
        "INSERT INTO export (id, owner_id, filename, format, size, row_count)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING created_at",
        id,
        u.id,
        filename,
        format,
        data.len() as i64,
        rows.len() as i32
    )
    .fetch_one(&mut *tx)
    .await?;
    let dropped = sqlx::query_scalar!(
        "DELETE FROM export WHERE owner_id = $1 AND id IN
            (SELECT id FROM export WHERE owner_id = $1 ORDER BY created_at DESC, id OFFSET $2)
         RETURNING id",
        u.id,
        MAX_FILES
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    pending.keep();
    for old in dropped {
        remove(&st, old).await;
    }
    Ok((
        StatusCode::CREATED,
        Json(ExportOut {
            id,
            filename,
            format: format.into(),
            size: data.len() as i64,
            count: rows.len() as i32,
            created_at: crate::dates::rfc3339_si(created_at, false),
        }),
    ))
}

pub(crate) async fn remove(st: &AppState, id: Uuid) {
    if let Err(e) = tokio::fs::remove_file(dir(st).join(id.to_string())).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(export = %id, error = %e, "export file remove");
    }
}

/// `GET /api/exports`: the caller's files, newest first.
#[utoipa::path(get, path = "/exports", responses((status = 200, body = Vec<ExportOut>)))]
pub async fn list(
    State(st): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<ExportOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let out = sqlx::query!(
        "SELECT id, filename, format, size, row_count, created_at FROM export
         WHERE owner_id = $1 ORDER BY created_at DESC, id",
        u.id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| ExportOut {
        id: r.id,
        filename: r.filename,
        format: r.format,
        size: r.size,
        count: r.row_count,
        created_at: crate::dates::rfc3339_si(r.created_at, false),
    })
    .collect();
    tx.commit().await?;
    Ok(Json(out))
}

/// `GET /api/exports/{id}/file`: the bytes as an attachment download; 404 for another user's id.
#[utoipa::path(get, path = "/exports/{id}/file", params(("id" = Uuid, Path)), responses((status = 200, description = "The file bytes", content((FileBytes = "text/csv; charset=utf-8"), (FileBytes = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), (FileBytes = "application/zip")))))]
pub async fn file(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Response, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let r = sqlx::query!(
        "SELECT filename, format FROM export WHERE id = $1 AND owner_id = $2",
        id,
        u.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    // shortcut: whole file in memory (bounded by the row cap); stream if it grows.
    let bytes = tokio::fs::read(dir(&st).join(id.to_string()))
        .await
        .map_err(|e| {
            tracing::warn!(export = %id, error = %e, "export file missing");
            AppError::NotFound
        })?;
    let mime = match r.format.as_str() {
        "csv" => "text/csv; charset=utf-8",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/zip",
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", r.filename),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response())
}

/// `DELETE /api/exports/{id}`: the row, then the file; 404 for another user's id.
#[utoipa::path(delete, path = "/exports/{id}", params(("id" = Uuid, Path)), responses((status = 204)))]
pub async fn delete(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query_scalar!(
        "DELETE FROM export WHERE id = $1 AND owner_id = $2 RETURNING id",
        id,
        u.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    remove(&st, id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes rows and files older than 30 days (all owners); returns how many.
pub async fn sweep(st: &AppState) -> Result<u64, AppError> {
    let ids = sqlx::query_scalar!(r#"SELECT id AS "id!" FROM pw_sweep_exports() AS id"#)
        .fetch_all(&st.pool)
        .await?;
    for id in &ids {
        remove(st, *id).await;
    }
    // Files with no row (crash between rename and commit, failed remove, deleted user).
    let now = std::time::SystemTime::now();
    if let Ok(mut rd) = tokio::fs::read_dir(dir(st)).await {
        while let Ok(Some(f)) = rd.next_entry().await {
            let max = if f.path().extension().is_some_and(|x| x == "part") {
                3600
            } else {
                30 * 86400
            };
            let old = f
                .metadata()
                .await
                .and_then(|m| m.modified())
                .is_ok_and(|t| now.duration_since(t).is_ok_and(|d| d.as_secs() > max));
            if old && let Err(e) = tokio::fs::remove_file(f.path()).await {
                tracing::warn!(path = ?f.path(), error = %e, "export orphan remove");
            }
        }
    }
    Ok(ids.len() as u64)
}

#[cfg(test)]
mod tests {
    use crate::routes::graphs::tests::{api, cookie, seed};
    use crate::testutil::{self, Auth, Fx};
    use axum::{
        Router,
        body::Body,
        http::{HeaderMap, Method, Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::{collections::BTreeSet, io::Read};
    use tower::ServiceExt;
    use uuid::Uuid;

    /// Removes the per-test attachment dir (it also holds `exports/`).
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn state(pool: PgPool) -> (crate::AppState, Dir) {
        let st = testutil::state(pool);
        std::fs::create_dir_all(&st.attachment_dir).unwrap();
        let d = Dir(st.attachment_dir.clone());
        (st, d)
    }

    async fn raw(
        app: &Router,
        a: &Auth,
        m: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(m.clone())
            .uri(uri)
            .header("host", "localhost");
        if let Auth::Cookie(c) = a {
            req = req.header("cookie", c);
        }
        if m != Method::GET {
            req = req.header("origin", "http://localhost");
        }
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let (s, h) = (res.status(), res.headers().clone());
        (
            s,
            h,
            res.into_body().collect().await.unwrap().to_bytes().to_vec(),
        )
    }

    fn req(from: &str, to: &str, kinds: Value) -> Value {
        json!({"format": "csv", "kinds": kinds, "attachments": false, "from": from, "to": to})
    }

    const ALL: [&str; 4] = ["expense", "income", "transfer", "adjustment"];

    /// POST, expecting 201: the `ExportOut`.
    async fn make(app: &Router, a: &Auth, body: Value) -> Value {
        let (s, _, b) = raw(app, a, Method::POST, "/api/exports", Some(body)).await;
        assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
        serde_json::from_slice(&b).unwrap()
    }

    async fn download(app: &Router, a: &Auth, id: &Value) -> (StatusCode, HeaderMap, Vec<u8>) {
        raw(
            app,
            a,
            Method::GET,
            &format!("/api/exports/{}/file", id.as_str().unwrap()),
            None,
        )
        .await
    }

    /// Records of a CSV file (BOM stripped), header included.
    fn parse(bytes: &[u8]) -> Vec<Vec<String>> {
        assert_eq!(&bytes[..3], b"\xEF\xBB\xBF");
        csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(&bytes[3..])
            .records()
            .map(|r| r.unwrap().iter().map(String::from).collect())
            .collect()
    }

    /// Body rows of the CSV export of `body` (as `a`).
    async fn rows_of(app: &Router, a: &Auth, body: Value) -> Vec<Vec<String>> {
        let out = make(app, a, body).await;
        let (s, _, bytes) = download(app, a, &out["id"]).await;
        assert_eq!(s, StatusCode::OK);
        let mut r = parse(&bytes);
        assert_eq!(r.remove(0)[14], "Id");
        r
    }

    fn ids(rows: &[Vec<String>]) -> BTreeSet<Uuid> {
        rows.iter().map(|r| r[14].parse().unwrap()).collect()
    }

    async fn id_of(app: &Router, a: &Auth, path: &str, name: &str) -> Uuid {
        let l = api(app, a, Method::GET, path, None).await;
        l.as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// seed plus a planned entry, a no-time entry and (straight in SQL, no API makes one) an adjustment.
    async fn seeded(pool: &PgPool) -> (Router, Fx, Auth, Dir) {
        let (st, d) = state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let mk = |extra: Value| {
            let mut b = json!({"account_id": fx.acc, "kind": "expense", "amount": "9",
                "occurred_at": "2026-10-05T10:00:00-06:00", "idempotency_key": extra["k"]});
            for (k, v) in extra.as_object().unwrap().iter().filter(|(k, _)| *k != "k") {
                b[k] = v.clone();
            }
            b
        };
        for b in [
            mk(json!({"k": "planned", "occurred_at": "2035-06-01T10:00:00-06:00"})),
            mk(json!({"k": "notime", "time_known": false, "description": "sin hora"})),
        ] {
            api(&app, &o, Method::POST, "/api/entries", Some(b)).await;
        }
        sqlx::query("INSERT INTO entry (account_id, kind, amount, currency, occurred_at, idempotency_key, created_by)
                     VALUES ($1, 'adjustment', 30, 'CRC', '2026-10-06T12:00:00-06:00', 'adj', $2)")
            .bind(fx.acc)
            .bind(fx.owner)
            .execute(pool)
            .await
            .unwrap();
        (app, fx, o, d)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn csv_export_roundtrip_seeded(pool: PgPool) {
        let (app, fx, o, _d) = seeded(&pool).await;
        let rows = rows_of(&app, &o, req("2026-01-01", "2035-12-31", json!(ALL))).await;
        // Independent of entries_where: entries of accounts the owner owns or has a share on.
        let want: BTreeSet<Uuid> = sqlx::query_scalar(
            "SELECT e.id FROM entry e JOIN account a ON a.id = e.account_id
             WHERE (a.owner_id = $1 OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = a.id AND s.user_id = $1))
               AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)",
        )
        .bind(fx.owner)
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .collect();
        assert_eq!(ids(&rows), want);
        assert_eq!(rows.len(), want.len());
        let kinds: BTreeSet<&str> = rows.iter().map(|r| r[1].as_str()).collect();
        assert_eq!(
            kinds,
            ["Adjustment", "Expense", "Income", "Transfer"].into()
        );
        assert!(
            rows.iter()
                .any(|r| r[0] == "05/10/26" && r[9] == "sin hora")
        );
        assert!(rows.iter().any(|r| r[10] == "yes"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn totals_equal_summary_and_graphs(pool: PgPool) {
        let (app, _fx, o, _d) = seeded(&pool).await;
        let usd = id_of(&app, &o, "/api/accounts", "Dolares").await;
        let sum = |rows: &[Vec<String>], kind: &str| -> Decimal {
            rows.iter()
                .filter(|r| r[1] == kind && r[10].is_empty())
                .map(|r| r[7].parse::<Decimal>().unwrap().abs())
                .sum()
        };
        let dec = |v: &Value| v.as_str().unwrap().parse::<Decimal>().unwrap();
        for exclude in [None, Some(usd)] {
            let mut body = req("2026-10-01", "2026-10-31", json!(ALL));
            let mut q = "month=2026-10".to_string();
            if let Some(x) = exclude {
                body["exclude"] = json!([x]);
                q += &format!("&exclude={x}");
            }
            let rows = rows_of(&app, &o, body).await;
            let g = |k: &str| format!("/api/graphs?kind={k}&{q}");
            let ge = api(&app, &o, Method::GET, &g("expense"), None).await;
            let gi = api(&app, &o, Method::GET, &g("income"), None).await;
            let sm = api(&app, &o, Method::GET, &format!("/api/summary?{q}"), None).await;
            let (want_e, want_i) = (sum(&rows, "Expense"), sum(&rows, "Income"));
            assert_eq!(dec(&ge["total"]), want_e, "{exclude:?}");
            assert_eq!(dec(&sm["expenses"]), want_e, "{exclude:?}");
            assert_eq!(dec(&gi["total"]), want_i);
            assert_eq!(dec(&sm["incomes"]), want_i);
            assert!(want_i > Decimal::ZERO);
            // The view turns a one-sided transfer into an expense/income, so the seed's
            // 150 sent to the editor's private account is an Expense row the summary counts.
            let one: Vec<_> = rows
                .iter()
                .filter(|r| r[2] == "Casa" && r[7] == "-150.00")
                .collect();
            assert_eq!(one.len(), 1, "{exclude:?}");
            assert_eq!(one[0][1], "Expense");
            assert!(want_e >= Decimal::from(150));
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn financial_month_starting_on_the_15th_agrees_across_screens(pool: PgPool) {
        let (st, _d) = state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o =
            testutil::Auth::Cookie(testutil::login(app.clone(), "owner@x.io", testutil::PW).await);
        let me = api(
            &app,
            &o,
            Method::PATCH,
            "/api/me",
            Some(json!({"month_start_day": 15})),
        )
        .await;
        assert_eq!(me["month_start_day"], 15);
        let dec = |v: &Value| v.as_str().unwrap().parse::<Decimal>().unwrap();
        let spent = |m: &'static str| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let q = format!("/api/summary?month={m}");
                dec(&api(&app, &o, Method::GET, &q, None).await["expenses"])
            }
        };
        let before = [
            spent("2026-09").await,
            spent("2026-10").await,
            spent("2026-08").await,
        ];
        let rows = rows_of(&app, &o, req("2026-10-15", "2026-11-14", json!(ALL))).await;
        let exported_before: Decimal = rows
            .iter()
            .filter(|r| r[1] == "Expense")
            .map(|r| r[7].parse::<Decimal>().unwrap().abs())
            .sum();
        // 10 Oct is September's period; 20 Oct and 10 Nov are October's; 20 Aug is August's.
        for (k, at, amount) in [
            ("a", "2026-10-10T10:00:00-06:00", "7"),
            ("b", "2026-10-20T10:00:00-06:00", "100"),
            ("c", "2026-11-10T10:00:00-06:00", "40"),
            ("d", "2026-08-20T10:00:00-06:00", "3"),
        ] {
            let b = json!({"account_id": fx.acc, "kind": "expense", "amount": amount,
                "occurred_at": at, "idempotency_key": k});
            api(&app, &o, Method::POST, "/api/entries", Some(b)).await;
        }
        let after = [
            spent("2026-09").await,
            spent("2026-10").await,
            spent("2026-08").await,
        ];
        let d = |i: usize| after[i] - before[i];
        assert_eq!((d(0), d(1), d(2)), (7.into(), 140.into(), 3.into()));
        let rows = rows_of(&app, &o, req("2026-10-15", "2026-11-14", json!(ALL))).await;
        let exported: Decimal = rows
            .iter()
            .filter(|r| r[1] == "Expense")
            .map(|r| r[7].parse::<Decimal>().unwrap().abs())
            .sum();
        assert_eq!(exported - exported_before, Decimal::from(140));
        assert_eq!(exported, after[1]);
        let sm = api(&app, &o, Method::GET, "/api/summary?month=2026-10", None).await;
        assert_eq!(
            (sm["from"].as_str(), sm["to"].as_str()),
            (Some("2026-10-15"), Some("2026-11-15"))
        );
        let g = api(
            &app,
            &o,
            Method::GET,
            "/api/graphs?kind=expense&month=2026-10",
            None,
        )
        .await;
        assert_eq!(dec(&g["total"]), after[1]);
        let months = g["months"].as_array().unwrap();
        assert_eq!(months[0]["month"], "2026-05");
        assert_eq!(
            (months[4]["month"].as_str(), dec(&months[4]["sum"])),
            (Some("2026-09"), after[0])
        );
        assert_eq!(dec(&months[5]["sum"]), after[1]);
        let list = api(&app, &o, Method::GET, "/api/entries?month=2026-10", None).await;
        let n = list
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| [Decimal::from(100), Decimal::from(40)].contains(&dec(&e["amount"]).abs()))
            .count();
        assert_eq!(n, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn filters_narrow_rows(pool: PgPool) {
        let (app, _fx, o, _d) = seeded(&pool).await;
        let (from, to) = ("2026-01-01", "2035-12-31");
        let all = rows_of(&app, &o, req(from, to, json!(ALL))).await;
        let by = |f: &dyn Fn(&Vec<String>) -> bool| -> BTreeSet<Uuid> {
            all.iter()
                .filter(|r| f(r))
                .map(|r| r[14].parse().unwrap())
                .collect()
        };
        let mut b = req(from, to, json!(["income"]));
        assert_eq!(
            ids(&rows_of(&app, &o, b.clone()).await),
            by(&|r| r[1] == "Income")
        );
        b["kinds"] = json!(["transfer", "adjustment", "transfer"]);
        assert_eq!(
            ids(&rows_of(&app, &o, b).await),
            by(&|r| r[1] == "Transfer" || r[1] == "Adjustment")
        );

        let usd = id_of(&app, &o, "/api/accounts", "Dolares").await;
        let mut b = req(from, to, json!(ALL));
        b["exclude"] = json!([usd]);
        assert_eq!(ids(&rows_of(&app, &o, b).await), by(&|r| r[2] != "Dolares"));

        let ocio = id_of(&app, &o, "/api/categories", "Ocio").await;
        let mut b = req(from, to, json!(ALL));
        b["categories"] = json!([ocio]);
        let got = ids(&rows_of(&app, &o, b.clone()).await);
        // Ocio is an expense category: its expense rows, every income row, transfers, adjustments.
        assert_eq!(got, by(&|r| r[1] != "Expense" || r[3] == "Ocio"));
        assert!(got.len() > 2);

        let sueldo = id_of(&app, &o, "/api/categories", "Sueldo").await;
        b["categories"] = json!([ocio, sueldo]);
        assert_eq!(
            ids(&rows_of(&app, &o, b).await),
            by(&|r| match r[1].as_str() {
                "Expense" => r[3] == "Ocio",
                "Income" => r[3] == "Sueldo",
                _ => true,
            })
        );

        let fun = id_of(&app, &o, "/api/tags", "fun").await;
        let mut b = req(from, to, json!(ALL));
        b["tags"] = json!([fun]);
        let got = ids(&rows_of(&app, &o, b).await);
        assert_eq!(
            got,
            by(&|r| r[4].split(", ").any(|t| t.eq_ignore_ascii_case("fun")))
        );
        assert_eq!(got.len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn viewer_exports_shared_rows(pool: PgPool) {
        let (app, fx, _o, _d) = seeded(&pool).await;
        let v = cookie(&app, "viewer@x.io").await;
        let rows = rows_of(&app, &v, req("2026-01-01", "2035-12-31", json!(ALL))).await;
        assert!(ids(&rows).contains(&fx.entry), "shared row present");
        assert!(rows.iter().all(|r| r[2] == "Casa"));
        let s = cookie(&app, "stranger@x.io").await;
        assert!(
            rows_of(&app, &s, req("2026-01-01", "2035-12-31", json!(ALL)))
                .await
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn export_of_another_user_is_404(pool: PgPool) {
        let (app, _fx, o, _d) = seeded(&pool).await;
        let s = cookie(&app, "stranger@x.io").await;
        let b = req("2026-10-01", "2026-10-31", json!(ALL));
        let mine = make(&app, &o, b.clone()).await;
        let theirs = make(&app, &s, b).await;
        assert_eq!(mine["filename"], theirs["filename"]);
        let (_, _, a) = download(&app, &o, &mine["id"]).await;
        let (_, _, c) = download(&app, &s, &theirs["id"]).await;
        assert_ne!(a, c, "same name, own bytes");
        let uri = format!("/api/exports/{}", mine["id"].as_str().unwrap());
        assert_eq!(
            download(&app, &s, &mine["id"]).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            raw(&app, &s, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        let l = api(&app, &s, Method::GET, "/api/exports", None).await;
        assert_eq!(l.as_array().unwrap().len(), 1);
        assert_eq!(l[0]["id"], theirs["id"]);
        // still the owner's after the stranger's attempts
        assert_eq!(download(&app, &o, &mine["id"]).await.2, a);
        assert_eq!(
            raw(&app, &o, Method::DELETE, &uri, None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            download(&app, &o, &mine["id"]).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn download_headers(pool: PgPool) {
        let (app, _fx, o, _d) = seeded(&pool).await;
        for (format, mime) in [
            ("csv", "text/csv; charset=utf-8"),
            (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
        ] {
            let mut b = req("2026-10-01", "2026-10-31", json!(ALL));
            b["format"] = json!(format);
            let out = make(&app, &o, b).await;
            assert_eq!(
                out["filename"],
                format!("coincraft-2026-10-01_2026-10-31.{format}")
            );
            let (s, h, bytes) = download(&app, &o, &out["id"]).await;
            let get = |k: &str| h[k].to_str().unwrap().to_string();
            assert_eq!(s, StatusCode::OK);
            assert_eq!(get("content-type"), mime);
            assert_eq!(
                get("content-disposition"),
                format!("attachment; filename=\"coincraft-2026-10-01_2026-10-31.{format}\"")
            );
            assert_eq!(get("x-content-type-options"), "nosniff");
            assert_eq!(get("cache-control"), "no-store");
            assert_eq!(out["size"], bytes.len());
        }
    }

    /// Attachment rows + files on the seeded Casa entry; the second file is not written.
    async fn attach(
        pool: &PgPool,
        st_dir: &std::path::Path,
        entry: Uuid,
        owner: Uuid,
    ) -> (Uuid, Uuid) {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        for id in [a, b] {
            sqlx::query("INSERT INTO attachment (id, entry_id, created_by, mime, size, sha256) VALUES ($1, $2, $3, 'image/png', 4, $4)")
                .bind(id).bind(entry).bind(owner).bind(vec![0u8; 32])
                .execute(pool).await.unwrap();
        }
        std::fs::write(st_dir.join(a.to_string()), b"PNG!").unwrap();
        (a, b)
    }

    fn unzip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        (0..z.len())
            .map(|i| {
                let mut f = z.by_index(i).unwrap();
                let mut v = Vec::new();
                f.read_to_end(&mut v).unwrap();
                (f.name().unwrap().to_string(), v)
            })
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn zip_with_attachments(pool: PgPool) {
        let (app, fx, o, d) = seeded(&pool).await;
        let (a, _) = attach(&pool, &d.0, fx.entry, fx.owner).await;
        std::fs::write(
            d.0.join(other_attachment(&pool, fx.entry, a).await.to_string()),
            b"PNG2",
        )
        .unwrap();
        let mut b = req("2026-10-01", "2026-10-31", json!(ALL));
        b["attachments"] = json!(true);
        let out = make(&app, &o, b).await;
        assert_eq!(
            (out["format"].as_str(), out["filename"].as_str()),
            (Some("zip"), Some("coincraft-2026-10-01_2026-10-31.zip"))
        );
        let (s, h, bytes) = download(&app, &o, &out["id"]).await;
        assert_eq!(
            (s, h["content-type"].to_str().unwrap()),
            (StatusCode::OK, "application/zip")
        );
        let files = unzip(&bytes);
        assert_eq!(files[0].0, "coincraft-2026-10-01_2026-10-31.csv");
        let names: Vec<&str> = files[1..].iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(
            names
                .iter()
                .all(|n| n.starts_with(&format!("adjuntos/{}-", fx.entry)))
        );
        let rows = parse(&files[0].1);
        assert_eq!(rows[0][15], "Attachments");
        let cell = &rows.iter().find(|r| r[14] == fx.entry.to_string()).unwrap()[15];
        assert!(
            names
                .iter()
                .all(|n| cell.contains(n.trim_start_matches("adjuntos/")))
        );
    }

    /// The id of the entry's attachment other than `not`.
    async fn other_attachment(pool: &PgPool, entry: Uuid, not: Uuid) -> Uuid {
        sqlx::query_scalar("SELECT id FROM attachment WHERE entry_id = $1 AND id <> $2")
            .bind(entry)
            .bind(not)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn zip_skips_missing_attachment_file(pool: PgPool) {
        let (app, fx, o, d) = seeded(&pool).await;
        let (a, missing) = attach(&pool, &d.0, fx.entry, fx.owner).await;
        let mut b = req("2026-10-01", "2026-10-31", json!(ALL));
        b["attachments"] = json!(true);
        let out = make(&app, &o, b).await;
        let files = unzip(&download(&app, &o, &out["id"]).await.2);
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].0, format!("adjuntos/{}-{a}.png", fx.entry));
        assert_eq!(files[1].1, b"PNG!");
        let rows = parse(&files[0].1);
        let cell = &rows.iter().find(|r| r[14] == fx.entry.to_string()).unwrap()[15];
        assert!(
            cell.contains(&a.to_string()) && !cell.contains(&missing.to_string()),
            "{cell}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn twenty_first_export_drops_oldest(pool: PgPool) {
        let (app, _fx, o, d) = seeded(&pool).await;
        let b = req("2026-10-01", "2026-10-31", json!(["income"]));
        let first = make(&app, &o, b.clone()).await;
        for _ in 0..19 {
            make(&app, &o, b.clone()).await;
        }
        assert_eq!(
            api(&app, &o, Method::GET, "/api/exports", None)
                .await
                .as_array()
                .unwrap()
                .len(),
            20
        );
        let last = make(&app, &o, b).await;
        let l = api(&app, &o, Method::GET, "/api/exports", None).await;
        let l = l.as_array().unwrap();
        assert_eq!(l.len(), 20);
        assert_eq!(l[0]["id"], last["id"], "newest first");
        assert!(l.iter().all(|x| x["id"] != first["id"]));
        let on_disk = std::fs::read_dir(d.0.join("exports")).unwrap().count();
        assert_eq!(on_disk, 20);
        assert_eq!(
            download(&app, &o, &first["id"]).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bad_requests_are_400(pool: PgPool) {
        let (app, _fx, o, _d) = seeded(&pool).await;
        let code = |b: Value| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let (s, _, bytes) = raw(&app, &o, Method::POST, "/api/exports", Some(b)).await;
                (
                    s,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)["code"]
                        .as_str()
                        .map(String::from),
                )
            }
        };
        let bad = |c: &str| (StatusCode::BAD_REQUEST, Some(c.to_string()));
        assert_eq!(
            code(req("2020-01-01", "2030-01-01", json!(ALL))).await,
            bad("range_too_long")
        );
        assert_eq!(
            code(req("2026-01-01", "2025-01-01", json!(ALL))).await,
            bad("invalid_range")
        );
        assert_eq!(
            code(req("2026-01-01", "2026-13-01", json!(ALL))).await,
            bad("invalid_date")
        );
        assert_eq!(
            code(req("2026-01-01", "2026-02-01", json!(["expense", "bogus"]))).await,
            bad("bad_request")
        );
        assert_eq!(
            code(req("2026-01-01", "2026-02-01", json!([]))).await,
            bad("bad_request")
        );
        let mut b = req("2026-01-01", "2026-02-01", json!(ALL));
        b["format"] = json!("pdf");
        assert_eq!(code(b).await, bad("bad_request"));
        // ten years minus a day is the longest accepted
        make(&app, &o, req("2020-01-01", "2029-12-31", json!(["income"]))).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sweep_removes_old(pool: PgPool) {
        let (st, d) = state(pool.clone());
        testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let b = req("2026-10-01", "2026-10-31", json!(ALL));
        let (old, fresh) = (make(&app, &o, b.clone()).await, make(&app, &o, b).await);
        sqlx::query("UPDATE export SET created_at = now() - interval '31 days' WHERE id = $1")
            .bind(old["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(super::sweep(&st).await.unwrap(), 1);
        let l = api(&app, &o, Method::GET, "/api/exports", None).await;
        assert_eq!(l.as_array().unwrap().len(), 1);
        assert_eq!(l[0]["id"], fresh["id"]);
        assert_eq!(std::fs::read_dir(d.0.join("exports")).unwrap().count(), 1);
        // the attachment sweep leaves the exports directory alone
        assert_eq!(crate::files::sweep(&st).await.unwrap(), 0);
        assert_eq!(std::fs::read_dir(d.0.join("exports")).unwrap().count(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sweep_removes_orphan_files(pool: PgPool) {
        let (st, d) = state(pool);
        let ex = d.0.join("exports");
        std::fs::create_dir_all(&ex).unwrap();
        let age = |name: &str, secs: u64| {
            let f = std::fs::File::create(ex.join(name)).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
                .unwrap();
        };
        let day = 86400;
        age("old", 31 * day);
        age("recent", 29 * day);
        age("old.part", 2 * 3600);
        age("fresh.part", 600);
        assert_eq!(super::sweep(&st).await.unwrap(), 0);
        let mut left: Vec<_> = std::fs::read_dir(&ex)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["fresh.part", "recent"]);
    }

    /// An entry at 23:59 local on the `to` day is in, 00:00 the next local day is out.
    #[sqlx::test(migrations = "../../migrations")]
    async fn to_day_is_inclusive(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for (k, at) in [
            ("in", "2026-10-31T23:59:00-06:00"),
            ("out", "2026-11-01T00:00:00-06:00"),
        ] {
            let b = json!({"account_id": fx.acc, "kind": "expense", "amount": "9",
                "occurred_at": at, "idempotency_key": k});
            api(&app, &o, Method::POST, "/api/entries", Some(b)).await;
        }
        let rows = rows_of(
            &app,
            &o,
            req("2026-10-31", "2026-10-31", json!(["expense"])),
        )
        .await;
        let at: Vec<&str> = rows.iter().map(|r| r[0].as_str()).collect();
        assert_eq!(at, ["31/10/26 23:59"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unauthenticated_is_401(pool: PgPool) {
        let (st, _d) = state(pool);
        let app = crate::app(st, "/nonexistent");
        let id = Uuid::new_v4();
        for (m, uri, body) in [
            (
                Method::POST,
                "/api/exports".to_string(),
                Some(req("2026-10-01", "2026-10-31", json!(ALL))),
            ),
            (Method::GET, "/api/exports".into(), None),
            (Method::GET, format!("/api/exports/{id}/file"), None),
            (Method::DELETE, format!("/api/exports/{id}"), None),
        ] {
            assert_eq!(
                raw(&app, &Auth::Anon, m, &uri, body).await.0,
                StatusCode::UNAUTHORIZED,
                "{uri}"
            );
        }
    }
}
