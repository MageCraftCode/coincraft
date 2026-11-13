//! Entry attachments: images and PDFs up to 10 MiB, at most 10 per
//! entry, typed by content, downloadable only by those who see the entry (RLS on `attachment`).

use super::entries::{locked_entry, writable_entry};
use crate::{
    AppState,
    db::as_user,
    error::{ApiPath, AppError},
    files,
    session::{AuthUser, WriteUser},
    state::fmt_local,
};
use axum::{
    Json,
    extract::{Multipart, State, multipart::MultipartRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

pub const MAX_PER_ENTRY: i64 = 10;
/// Served files never run as a page: no scripts, no plugins, sandboxed if opened directly.
const CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; sandbox";

#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct AttachmentOut {
    pub id: Uuid,
    pub entry_id: Uuid,
    pub mime: String,
    pub size: i32,
    /// Hex of the SHA-256 of the bytes.
    pub sha256: String,
    pub when: String,
}

impl AttachmentOut {
    fn new(
        id: Uuid,
        entry_id: Uuid,
        mime: String,
        size: i32,
        sha256: &[u8],
        at: DateTime<Utc>,
        tz: &str,
    ) -> Self {
        Self {
            id,
            entry_id,
            mime,
            size,
            sha256: hex::encode(sha256),
            when: fmt_local(at, tz),
        }
    }
}

/// Raw file bytes (download body).
#[derive(utoipa::ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)] // schema only
pub struct FileBytes(Vec<u8>);

/// Upload body: one part named `file` (JPEG, PNG, WebP or PDF, ≤ 10 MiB).
#[derive(utoipa::ToSchema)]
#[allow(dead_code)] // schema only: the handler reads the multipart stream itself
pub struct UploadForm {
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

/// `POST /api/entries/{id}/attachments`: multipart with one field `file`. The client's type
/// and file name are ignored; the bytes decide.
#[utoipa::path(post, path = "/entries/{id}/attachments", params(("id" = Uuid, Path)), request_body(content = UploadForm, content_type = "multipart/form-data"), responses((status = 201, body = AttachmentOut)))]
pub async fn upload(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(entry): ApiPath<Uuid>,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<AttachmentOut>), AppError> {
    let mut mp = mp.map_err(|_| AppError::Validation("bad_request"))?;
    // Authorized before any byte is written: a viewer or stranger never puts a file on disk.
    let mut tx = as_user(&st.pool, u.id).await?;
    writable_entry(&mut tx, entry).await?;
    tx.rollback().await?;

    let mut field = mp
        .next_field()
        .await
        .map_err(files::multipart)?
        .filter(|f| f.name() == Some("file"))
        .ok_or(AppError::Validation("bad_request"))?;
    let id = Uuid::new_v4();
    let part = st.attachment_dir.join(format!("{id}.part"));
    let mut file = files::Pending::new(part.clone());
    let s = files::receive(&mut field, &part).await?;
    drop(field);
    if mp.next_field().await.map_err(files::multipart)?.is_some() {
        return Err(AppError::Validation("bad_request"));
    }

    let mut tx = as_user(&st.pool, u.id).await?;
    // Row lock on the entry: concurrent uploads count one after the other.
    locked_entry(&mut tx, entry).await?;
    let n = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM attachment WHERE entry_id = $1"#,
        entry
    )
    .fetch_one(&mut *tx)
    .await?;
    if n >= MAX_PER_ENTRY {
        return Err(AppError::Conflict("too_many_attachments"));
    }
    let at = sqlx::query_scalar!(
        "INSERT INTO attachment (id, entry_id, created_by, mime, size, sha256)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING created_at",
        id,
        entry,
        u.id,
        s.mime,
        s.size,
        s.sha256
    )
    .fetch_one(&mut *tx)
    .await?;
    file.rename(files::path(&st, id)).await?;
    tx.commit().await?;
    file.keep();
    let out = AttachmentOut::new(id, entry, s.mime.into(), s.size, &s.sha256, at, &u.timezone);
    Ok((StatusCode::CREATED, Json(out)))
}

/// `GET /api/entries/{id}/attachments`, oldest first.
#[utoipa::path(get, path = "/entries/{id}/attachments", params(("id" = Uuid, Path)), responses((status = 200, body = Vec<AttachmentOut>)))]
pub async fn list(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(entry): ApiPath<Uuid>,
) -> Result<Json<Vec<AttachmentOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query_scalar!("SELECT pw_entry_account($1)", entry)
        .fetch_one(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let rows = sqlx::query!(
        "SELECT id, entry_id, mime, size, sha256, created_at FROM attachment
         WHERE entry_id = $1 ORDER BY created_at, id",
        entry
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| {
                AttachmentOut::new(
                    r.id,
                    r.entry_id,
                    r.mime,
                    r.size,
                    &r.sha256,
                    r.created_at,
                    &u.timezone,
                )
            })
            .collect(),
    ))
}

/// `GET /api/attachments/{id}`: the bytes, with headers that keep a browser from running them.
#[utoipa::path(get, path = "/attachments/{id}", params(("id" = Uuid, Path)), responses((status = 200, description = "The file bytes, typed from its content", content((FileBytes = "image/jpeg"), (FileBytes = "image/png"), (FileBytes = "image/webp"), (FileBytes = "application/pdf")))))]
pub async fn download(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Response, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let mime = sqlx::query_scalar!("SELECT mime FROM attachment WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    // shortcut: reads the whole file (≤ 10 MiB) into memory; stream it if downloads get busy.
    let bytes = tokio::fs::read(files::path(&st, id)).await.map_err(|e| {
        tracing::warn!(attachment = %id, error = %e, "attachment file missing");
        AppError::NotFound
    })?;
    let disposition = if mime == "application/pdf" {
        format!("attachment; filename=\"{id}.pdf\"")
    } else {
        "inline".to_string()
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CONTENT_SECURITY_POLICY, CSP.to_string()),
            (header::CACHE_CONTROL, "private, no-store".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response())
}

/// `DELETE /api/attachments/{id}`: the row, then the file (a missing file is only logged).
#[utoipa::path(delete, path = "/attachments/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let writable = sqlx::query_scalar!(
        r#"SELECT pw_can_write(pw_entry_account(entry_id)) AS "w!" FROM attachment WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if !writable {
        return Err(AppError::Forbidden);
    }
    sqlx::query!("DELETE FROM attachment WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if let Err(e) = tokio::fs::remove_file(files::path(&st, id)).await {
        tracing::warn!(attachment = %id, error = %e, "attachment file not removed");
    }
    Ok(super::ok())
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth};
    use axum::{
        Router,
        body::Body,
        http::{HeaderMap, Method, Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use serde_json::Value;
    use sha2::Digest;
    use sqlx::PgPool;
    use std::time::{Duration, SystemTime};
    use tower::ServiceExt;
    use uuid::Uuid;

    const BOUNDARY: &str = "pwTESTboundary7f3a";

    fn png() -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.resize(67, 1);
        b
    }

    fn pdf(size: usize) -> Vec<u8> {
        let mut b = b"%PDF-1.4\n".to_vec();
        b.resize(size, b'x');
        b
    }

    /// Multipart body of (field name, file name, content type, bytes) parts.
    fn form(parts: &[(&str, &str, &str, &[u8])]) -> Vec<u8> {
        let mut b = Vec::new();
        for (name, file, ctype, bytes) in parts {
            b.extend(format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\nContent-Type: {ctype}\r\n\r\n"
            ).as_bytes());
            b.extend(*bytes);
            b.extend(b"\r\n");
        }
        b.extend(format!("--{BOUNDARY}--\r\n").as_bytes());
        b
    }

    async fn send(
        app: &Router,
        method: Method,
        uri: &str,
        auth: &Auth,
        body: Option<Vec<u8>>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("host", "localhost");
        match auth {
            Auth::Cookie(c) => req = req.header("cookie", c),
            Auth::Bearer(t) => req = req.header("authorization", format!("Bearer {t}")),
            Auth::Anon => {}
        }
        if method != Method::GET && !matches!(auth, Auth::Bearer(_)) {
            req = req.header("origin", "http://localhost");
        }
        let req = match body {
            Some(b) => req
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(b)),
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

    fn json(b: &[u8]) -> Value {
        serde_json::from_slice(b).unwrap_or(Value::Null)
    }

    async fn upload(app: &Router, a: &Auth, entry: Uuid, bytes: &[u8]) -> (StatusCode, Value) {
        upload_as(app, a, entry, bytes, "image/png", "x.png").await
    }

    async fn upload_as(
        app: &Router,
        a: &Auth,
        entry: Uuid,
        bytes: &[u8],
        ctype: &str,
        file: &str,
    ) -> (StatusCode, Value) {
        let body = form(&[("file", file, ctype, bytes)]);
        let uri = format!("/api/entries/{entry}/attachments");
        let (s, _, b) = send(app, Method::POST, &uri, a, Some(body)).await;
        (s, json(&b))
    }

    /// File names in the attachment dir.
    fn on_disk(st: &crate::AppState) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&st.attachment_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    /// State with its attachment dir created; drop the guard to remove it.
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

    async fn cookie(app: &Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn upload_list_download_delete(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let bytes = png();
        let (s, a) = upload(&app, &o, fx.entry, &bytes).await;
        assert_eq!(s, StatusCode::CREATED, "{a}");
        assert_eq!(
            (a["mime"].as_str(), a["size"].as_i64(), a["sha256"].as_str()),
            (
                Some("image/png"),
                Some(67),
                Some(hex::encode(sha2::Sha256::digest(&bytes)).as_str())
            )
        );
        assert_eq!(a["entry_id"], fx.entry.to_string());
        assert!(a["when"].is_string());
        let id = a["id"].as_str().unwrap().to_string();
        assert_eq!(on_disk(&st), [id.as_str()], "stored by id, no .part left");
        let (s, _, l) = send(
            &app,
            Method::GET,
            &format!("/api/entries/{}/attachments", fx.entry),
            &o,
            None,
        )
        .await;
        assert_eq!((s, json(&l)), (StatusCode::OK, Value::Array(vec![a])));
        let uri = format!("/api/attachments/{id}");
        let (s, _, got) = send(&app, Method::GET, &uri, &o, None).await;
        assert_eq!((s, got), (StatusCode::OK, bytes));
        let (s, _, b) = send(&app, Method::DELETE, &uri, &o, None).await;
        assert_eq!(
            (s, json(&b)),
            (StatusCode::OK, serde_json::json!({"ok": true}))
        );
        assert!(on_disk(&st).is_empty());
        assert_eq!(
            send(&app, Method::GET, &uri, &o, None).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn upload_is_content_sniffed(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, a) = upload_as(&app, &o, fx.entry, &png(), "application/pdf", "x.pdf").await;
        assert_eq!(
            (s, a["mime"].as_str()),
            (StatusCode::CREATED, Some("image/png"))
        );
        let mut heic = b"\0\0\0\x18ftypheic".to_vec();
        heic.resize(64, 0);
        for (bytes, code) in [
            (
                &b"<html><script>alert(1)</script></html>"[..],
                "unsupported_type",
            ),
            (
                &b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>"[..],
                "unsupported_type",
            ),
            (&heic[..], "unsupported_type"),
            (&b""[..], "empty_file"),
        ] {
            let (s, e) = upload_as(&app, &o, fx.entry, bytes, "image/png", "x.jpg").await;
            let want = if code == "empty_file" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            };
            assert_eq!((s, e["code"].as_str()), (want, Some(code)), "{bytes:?}");
        }
        let uri = format!("/api/entries/{}/attachments", fx.entry);
        let p = png();
        for body in [
            form(&[("other", "x.png", "image/png", &p)]),
            form(&[
                ("file", "x.png", "image/png", &p),
                ("file", "y.png", "image/png", &p),
            ]),
            form(&[]),
            b"not multipart".to_vec(),
        ] {
            let (s, _, b) = send(&app, Method::POST, &uri, &o, Some(body)).await;
            assert_eq!(
                (s, json(&b)["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request"))
            );
        }
        assert_eq!(
            on_disk(&st),
            [a["id"].as_str().unwrap()],
            "refused uploads stored nothing"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn upload_size_limit(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, e) = upload(&app, &o, fx.entry, &pdf(crate::files::MAX_BYTES + 1)).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::PAYLOAD_TOO_LARGE, Some("too_large"))
        );
        assert!(on_disk(&st).is_empty(), "no .part left");
        let (s, a) = upload(&app, &o, fx.entry, &pdf(crate::files::MAX_BYTES)).await;
        assert_eq!(
            (s, a["mime"].as_str(), a["size"].as_i64()),
            (
                StatusCode::CREATED,
                Some("application/pdf"),
                Some(10 * 1024 * 1024)
            )
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn too_many_attachments(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for _ in 0..10 {
            assert_eq!(
                upload(&app, &o, fx.entry, &png()).await.0,
                StatusCode::CREATED
            );
        }
        let (s, e) = upload(&app, &o, fx.entry, &png()).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("too_many_attachments"))
        );
        assert_eq!(on_disk(&st).len(), 10);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn attachment_of_another_user_is_not_downloadable(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let who = testutil::principals(app.clone()).await;
        let by = |n: &str| who.iter().find(|(w, _)| *w == n).unwrap().1.clone();
        let (o, ed, vw, x) = (by("owner"), by("editor"), by("viewer"), by("stranger"));
        let (_, a) = upload(&app, &o, fx.entry, &png()).await;
        let id = a["id"].as_str().unwrap().to_string();
        let file = format!("/api/attachments/{id}");
        let list = format!("/api/entries/{}/attachments", fx.entry);
        let get = |a: Auth, uri: String| {
            let app = app.clone();
            async move { send(&app, Method::GET, &uri, &a, None).await.0 }
        };
        let del = |a: Auth, uri: String| {
            let app = app.clone();
            async move { send(&app, Method::DELETE, &uri, &a, None).await.0 }
        };
        let nf = StatusCode::NOT_FOUND;
        assert_eq!(get(x.clone(), file.clone()).await, nf);
        assert_eq!(get(x.clone(), list.clone()).await, nf);
        assert_eq!(del(x.clone(), file.clone()).await, nf);
        assert_eq!(upload(&app, &x, fx.entry, &png()).await.0, nf);
        assert_eq!(get(vw.clone(), file.clone()).await, StatusCode::OK);
        assert_eq!(get(vw.clone(), list.clone()).await, StatusCode::OK);
        assert_eq!(
            upload(&app, &vw, fx.entry, &png()).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(del(vw.clone(), file.clone()).await, StatusCode::FORBIDDEN);
        let (s, b) = upload(&app, &ed, fx.entry, &png()).await;
        assert_eq!(s, StatusCode::CREATED);
        let edited = format!("/api/attachments/{}", b["id"].as_str().unwrap());
        assert_eq!(del(ed.clone(), edited).await, StatusCode::OK);
        assert_eq!(get(by("bearer_read"), file.clone()).await, StatusCode::OK);
        assert_eq!(
            upload(&app, &by("bearer_read"), fx.entry, &png()).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            upload(&app, &by("bearer_write"), fx.entry, &png()).await.0,
            StatusCode::CREATED
        );
        assert_eq!(
            get(by("anon"), file.clone()).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            get(o.clone(), format!("/api/attachments/{}", Uuid::new_v4())).await,
            nf
        );
        assert_eq!(
            upload(&app, &o, Uuid::new_v4(), &png()).await.0,
            nf,
            "random entry"
        );
        let unshare = format!("/api/accounts/{}/shares/{}", fx.acc, fx.viewer);
        assert_eq!(del(o.clone(), unshare).await, StatusCode::OK);
        assert_eq!(get(vw.clone(), file.clone()).await, nf, "share revoked");
        assert_eq!(get(vw, list).await, nf);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn download_headers_are_safe(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, png_a) = upload(&app, &o, fx.entry, &png()).await;
        let (_, pdf_a) = upload(&app, &o, fx.entry, &pdf(100)).await;
        let h = |m: &HeaderMap, k: &str| m.get(k).unwrap().to_str().unwrap().to_string();
        for (a, ctype) in [(&png_a, "image/png"), (&pdf_a, "application/pdf")] {
            let id = a["id"].as_str().unwrap();
            let (s, m, _) = send(
                &app,
                Method::GET,
                &format!("/api/attachments/{id}"),
                &o,
                None,
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(h(&m, "content-type"), ctype);
            assert_eq!(h(&m, "x-content-type-options"), "nosniff");
            assert!(h(&m, "content-security-policy").contains("sandbox"));
            assert!(h(&m, "content-security-policy").starts_with("default-src 'none'"));
            assert_eq!(h(&m, "cache-control"), "private, no-store");
            let want = if ctype == "application/pdf" {
                format!("attachment; filename=\"{id}.pdf\"")
            } else {
                "inline".into()
            };
            assert_eq!(h(&m, "content-disposition"), want);
        }
    }

    fn age(p: &std::path::Path, by: Duration) {
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(SystemTime::now() - by)
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn orphan_files_are_swept(pool: PgPool) {
        let (st, _d) = state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, kept) = upload(&app, &o, fx.entry, &png()).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let other = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', -5, 'CRC', now(), $2) RETURNING id",
            fx.acc,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (_, a) = upload(&app, &o, other, &png()).await;
        let (s, _, _) = send(
            &app,
            Method::DELETE,
            &format!("/api/entries/{other}"),
            &o,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let orphan = st.attachment_dir.join(a["id"].as_str().unwrap());
        assert!(orphan.exists(), "the cascade leaves the file");
        let live = st.attachment_dir.join(kept["id"].as_str().unwrap());
        age(&orphan, Duration::from_secs(7200));
        age(&live, Duration::from_secs(7200));
        let fresh = st.attachment_dir.join(Uuid::new_v4().to_string());
        std::fs::write(&fresh, b"x").unwrap();
        // Only our own names are ever swept, however old.
        let foreign: Vec<_> = ["notes.txt", &format!("{}.bak", Uuid::new_v4())]
            .iter()
            .map(|n| st.attachment_dir.join(n))
            .collect();
        for f in &foreign {
            std::fs::write(f, b"x").unwrap();
            age(f, Duration::from_secs(7200));
        }
        assert_eq!(crate::files::sweep(&st).await.unwrap(), 1);
        assert!(!orphan.exists() && fresh.exists() && live.exists());
        assert!(foreign.iter().all(|f| f.exists()), "foreign names kept");
        let part = st.attachment_dir.join(format!("{}.part", Uuid::new_v4()));
        std::fs::write(&part, b"x").unwrap();
        assert_eq!(
            crate::files::sweep(&st).await.unwrap(),
            0,
            "young .part kept"
        );
        age(&part, Duration::from_secs(7200));
        assert_eq!(crate::files::sweep(&st).await.unwrap(), 1);
        assert!(!part.exists());
    }
}
