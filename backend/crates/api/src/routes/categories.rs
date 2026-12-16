//! The caller's own categories and tags. Never another user's rows, shared or not.

use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    session::{AuthUser, CategoryUser, SessionUser},
};
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct CategoryOut {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub archived: bool,
    pub system: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TagOut {
    pub id: Uuid,
    pub name: String,
    pub archived: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    kind: Option<String>,
    archived: Option<bool>,
}

fn check_name(n: &str) -> Result<(), AppError> {
    if n != n.trim() || n.is_empty() || n.chars().count() > 60 || n.contains('\0') {
        return Err(AppError::Validation("invalid_name"));
    }
    Ok(())
}

fn check_kind(k: &str) -> Result<(), AppError> {
    if !matches!(k, "expense" | "income") {
        return Err(AppError::Validation("invalid_kind"));
    }
    Ok(())
}

/// Icons the picker offers (Lucide kebab-case names). Keep equal to CATEGORY_ICONS in
/// frontend/src/lib/categoryIcons.ts; frontend/tests/category-icons.test.mjs checks it.
/// Checked only when a write sets an icon, so categories imported with another name still list and patch.
const ICONS: &[&str] = &[
    "utensils",
    "shopping-cart",
    "coffee",
    "pizza",
    "beer",
    "wine",
    "cake",
    "apple",
    "cooking-pot",
    "ice-cream-cone",
    "sandwich",
    "croissant",
    "fish",
    "carrot",
    "cup-soda",
    "salad",
    "egg-fried",
    "house",
    "wifi",
    "wrench",
    "zap",
    "sofa",
    "bed-double",
    "lamp",
    "bath",
    "shower-head",
    "hammer",
    "paintbrush",
    "droplet",
    "flame",
    "trash",
    "key-round",
    "washing-machine",
    "refrigerator",
    "plug",
    "lightbulb",
    "sprout",
    "car",
    "bus",
    "fuel",
    "train-front",
    "tram-front",
    "bike",
    "motorbike",
    "car-taxi-front",
    "truck",
    "ship",
    "parking-meter",
    "circle-parking",
    "traffic-cone",
    "heart-pulse",
    "pill",
    "stethoscope",
    "syringe",
    "hospital",
    "ambulance",
    "bandage",
    "activity",
    "glasses",
    "eye",
    "scissors",
    "clapperboard",
    "tv",
    "dumbbell",
    "audio-lines",
    "gamepad-2",
    "book-open",
    "popcorn",
    "ticket",
    "palette",
    "camera",
    "headphones",
    "guitar",
    "trophy",
    "party-popper",
    "dices",
    "mic",
    "credit-card",
    "landmark",
    "banknote",
    "wallet",
    "arrow-left-right",
    "tag",
    "piggy-bank",
    "receipt",
    "percent",
    "hand-coins",
    "coins",
    "chart-line",
    "calculator",
    "shield-check",
    "badge-dollar-sign",
    "file-text",
    "repeat",
    "wallet-cards",
    "briefcase",
    "phone",
    "laptop",
    "monitor",
    "smartphone",
    "printer",
    "building",
    "store",
    "handshake",
    "package",
    "clipboard-list",
    "mail",
    "hard-hat",
    "graduation-cap",
    "book",
    "notebook-pen",
    "school",
    "library",
    "pencil",
    "backpack",
    "languages",
    "flask-conical",
    "baby",
    "users",
    "shirt",
    "heart",
    "hand-heart",
    "blocks",
    "puzzle",
    "paw-print",
    "dog",
    "cat",
    "bone",
    "bird",
    "rabbit",
    "turtle",
    "gift",
    "sparkles",
    "flower-2",
    "heart-handshake",
    "candy",
    "shopping-bag",
    "gem",
    "plane",
    "hotel",
    "luggage",
    "map",
    "tent",
    "mountain",
    "umbrella",
    "globe",
    "sailboat",
    "compass",
];

fn check_icon(i: &str) -> Result<(), AppError> {
    if !ICONS.contains(&i) {
        return Err(AppError::Validation("invalid_icon"));
    }
    Ok(())
}

fn check_color(c: &str) -> Result<(), AppError> {
    let ok = c.len() == 7
        && c.starts_with('#')
        && c[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !ok {
        return Err(AppError::Validation("invalid_color"));
    }
    Ok(())
}

/// Unique-name violations are `name_taken`; everything else keeps the generic mapping.
fn name_taken(e: sqlx::Error) -> AppError {
    match e.as_database_error().and_then(|d| d.code()).as_deref() {
        Some("23505") => AppError::Conflict("name_taken"),
        _ => e.into(),
    }
}

/// The caller's own category: 404 if not theirs (shared ones included), 403 if system.
async fn own_category(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<(), AppError> {
    match sqlx::query_scalar!(
        "SELECT is_system FROM category WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        None => Err(AppError::NotFound),
        Some(true) => Err(AppError::ForbiddenCode("system_category")),
        Some(false) => Ok(()),
    }
}

async fn category_out(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<CategoryOut, AppError> {
    let r = sqlx::query!(
        "SELECT id, name, kind, icon, color, archived, is_system FROM category
         WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(CategoryOut {
        id: r.id,
        name: r.name,
        kind: r.kind,
        icon: r.icon,
        color: r.color,
        archived: r.archived,
        system: r.is_system,
    })
}

#[utoipa::path(get, path = "/categories", params(ListQuery), responses((status = 200, body = Vec<CategoryOut>)))]
pub async fn list_categories(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<CategoryOut>>, AppError> {
    if let Some(k) = &q.kind {
        check_kind(k)?;
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        "SELECT id, name, kind, icon, color, archived, is_system FROM category
         WHERE owner_id = pw_uid() AND ($1::text IS NULL OR kind = $1)
           AND ($2::bool IS NULL OR archived = $2)
         ORDER BY is_system DESC, lower(name), kind, id",
        q.kind,
        q.archived
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| CategoryOut {
                id: r.id,
                name: r.name,
                kind: r.kind,
                icon: r.icon,
                color: r.color,
                archived: r.archived,
                system: r.is_system,
            })
            .collect(),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CategoryIn {
    name: String,
    kind: String,
    icon: Option<String>,
    color: Option<String>,
}

#[utoipa::path(post, path = "/categories", request_body = CategoryIn, responses((status = 201, body = CategoryOut)))]
pub async fn create_category(
    State(st): State<AppState>,
    CategoryUser(u): CategoryUser,
    ApiJson(r): ApiJson<CategoryIn>,
) -> Result<(StatusCode, Json<CategoryOut>), AppError> {
    check_name(&r.name)?;
    check_kind(&r.kind)?;
    r.icon.as_deref().map(check_icon).transpose()?;
    r.color.as_deref().map(check_color).transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind, icon, color) VALUES ($1, $2, $3, $4, $5)
         RETURNING id",
        u.id,
        r.name,
        r.kind,
        r.icon,
        r.color
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(name_taken)?;
    let out = category_out(&mut tx, id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CategoryPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    kind: Option<Option<Value>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    icon: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    color: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    archived: Option<Option<bool>>,
}

#[utoipa::path(patch, path = "/categories/{id}", params(("id" = Uuid, Path)), request_body = CategoryPatch, responses((status = 200, body = CategoryOut)))]
pub async fn update_category(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<CategoryPatch>,
) -> Result<Json<CategoryOut>, AppError> {
    if r.kind.is_some() {
        return Err(AppError::Validation("kind_immutable"));
    }
    let (name, archived) = (
        crate::util::present(r.name)?,
        crate::util::present(r.archived)?,
    );
    name.as_deref().map(check_name).transpose()?;
    r.color
        .as_ref()
        .and_then(|c| c.as_deref())
        .map(check_color)
        .transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    own_category(&mut tx, id).await?;
    // Re-sending the stored icon is not a change, so an imported name outside the list never blocks other edits.
    if let Some(i) = r.icon.as_ref().and_then(|i| i.as_deref())
        && category_out(&mut tx, id).await?.icon.as_deref() != Some(i)
    {
        check_icon(i)?;
    }
    sqlx::query!(
        "UPDATE category SET name = COALESCE($2, name),
                icon = CASE WHEN $3 THEN $4 ELSE icon END,
                color = CASE WHEN $5 THEN $6 ELSE color END,
                archived = COALESCE($7, archived)
         WHERE id = $1",
        id,
        name,
        r.icon.is_some(),
        r.icon.flatten(),
        r.color.is_some(),
        r.color.flatten(),
        archived
    )
    .execute(&mut *tx)
    .await
    .map_err(name_taken)?;
    let out = category_out(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Refused while any entry (split parts included) uses it: archive instead.
#[utoipa::path(delete, path = "/categories/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete_category(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    own_category(&mut tx, id).await?;
    sqlx::query!("DELETE FROM category WHERE id = $1", id)
        .execute(&mut *tx)
        .await
        .map_err(
            |e| match e.as_database_error().and_then(|d| d.code()).as_deref() {
                Some("23503") => AppError::Conflict("category_in_use"),
                _ => e.into(),
            },
        )?;
    tx.commit().await?;
    Ok(super::ok())
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TagQuery {
    archived: Option<bool>,
}

#[utoipa::path(get, path = "/tags", params(TagQuery), responses((status = 200, body = Vec<TagOut>)))]
pub async fn list_tags(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<TagQuery>,
) -> Result<Json<Vec<TagOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query_as!(
        TagOut,
        "SELECT id, name, archived FROM tag
         WHERE owner_id = pw_uid() AND ($1::bool IS NULL OR archived = $1)
         ORDER BY lower(name), id",
        q.archived
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

async fn tag_out(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<TagOut, AppError> {
    sqlx::query_as!(
        TagOut,
        "SELECT id, name, archived FROM tag WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TagIn {
    name: String,
}

#[utoipa::path(post, path = "/tags", request_body = TagIn, responses((status = 201, body = TagOut)))]
pub async fn create_tag(
    State(st): State<AppState>,
    CategoryUser(u): CategoryUser,
    ApiJson(r): ApiJson<TagIn>,
) -> Result<(StatusCode, Json<TagOut>), AppError> {
    check_name(&r.name)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, $2) RETURNING id",
        u.id,
        r.name
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(name_taken)?;
    let out = tag_out(&mut tx, id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TagPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    archived: Option<Option<bool>>,
}

#[utoipa::path(patch, path = "/tags/{id}", params(("id" = Uuid, Path)), request_body = TagPatch, responses((status = 200, body = TagOut)))]
pub async fn update_tag(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<TagPatch>,
) -> Result<Json<TagOut>, AppError> {
    let (name, archived) = (
        crate::util::present(r.name)?,
        crate::util::present(r.archived)?,
    );
    name.as_deref().map(check_name).transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    tag_out(&mut tx, id).await?;
    sqlx::query!(
        "UPDATE tag SET name = COALESCE($2, name), archived = COALESCE($3, archived) WHERE id = $1",
        id,
        name,
        archived
    )
    .execute(&mut *tx)
    .await
    .map_err(name_taken)?;
    let out = tag_out(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Its entry links go with it.
#[utoipa::path(delete, path = "/tags/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete_tag(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!("DELETE FROM tag WHERE id = $1 AND owner_id = pw_uid()", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    Ok(super::ok())
}

#[cfg(test)]
mod tests {
    use crate::testutil;
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tower::ServiceExt;

    async fn bearer_call(
        app: axum::Router,
        m: Method,
        uri: &str,
        t: &str,
        body: Option<Value>,
    ) -> StatusCode {
        let mut r = Request::builder()
            .method(m)
            .uri(uri)
            .header("host", "localhost")
            .header("authorization", format!("Bearer {t}"));
        if body.is_some() {
            r = r.header("content-type", "application/json");
        }
        let r = r
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        app.oneshot(r).await.unwrap().status()
    }

    fn names(b: &Value) -> Vec<&str> {
        b.as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn category_crud_round_trip(pool: PgPool) {
        let st = testutil::state(pool);
        let _ = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/categories",
            Some(&c),
            Some(json!({"name": "Bebidas", "kind": "expense", "icon": "cup-soda", "color": "#aabbcc"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        assert_eq!(
            (
                b["name"].as_str(),
                b["kind"].as_str(),
                b["icon"].as_str(),
                b["color"].as_str(),
                b["archived"].as_bool(),
                b["system"].as_bool()
            ),
            (
                Some("Bebidas"),
                Some("expense"),
                Some("cup-soda"),
                Some("#aabbcc"),
                Some(false),
                Some(false)
            )
        );
        let id = b["id"].as_str().unwrap().to_string();
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/categories",
            Some(&c),
            Some(json!({"name": "agua", "kind": "expense"})),
        )
        .await;
        assert!(b["icon"].is_null() && b["color"].is_null());
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=expense",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            names(&b),
            ["Shared", "agua", "Bebidas"],
            "system first, then lower(name)"
        );
        assert_eq!(b[0]["system"].as_bool(), Some(true));
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/categories/{id}"),
            Some(&c),
            Some(json!({"name": "Tragos", "icon": null, "color": "#000000", "archived": true})),
        )
        .await;
        assert_eq!(
            (
                s,
                b["name"].as_str(),
                b["icon"].is_null(),
                b["color"].as_str(),
                b["archived"].as_bool()
            ),
            (
                StatusCode::OK,
                Some("Tragos"),
                true,
                Some("#000000"),
                Some(true)
            )
        );
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=expense&archived=false",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(names(&b), ["Shared", "agua"]);
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=income",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(names(&b), ["Shared"]);
        assert_eq!(b[0]["kind"].as_str(), Some("income"));
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/categories/{id}"),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, _, b) = testutil::call(app, Method::GET, "/api/categories", Some(&c), None).await;
        assert_eq!(names(&b), ["Shared", "Shared", "agua"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn icon_is_checked_only_when_it_changes(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let _ = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/categories",
            Some(&c),
            Some(json!({"name": "Trips", "kind": "expense", "icon": "train-front"})),
        )
        .await;
        assert_eq!(
            (s, b["icon"].as_str()),
            (StatusCode::CREATED, Some("train-front"))
        );
        let id = b["id"].as_str().unwrap().to_string();
        // An imported category can carry a name outside the list: raw SQL, as the importer would have left it.
        sqlx::query("UPDATE category SET icon = 'toll-gate' WHERE id = $1::uuid")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        let url = format!("/api/categories/{id}");
        let patch =
            |body: Value| testutil::call(app.clone(), Method::PATCH, &url, Some(&c), Some(body));
        let (s, _, b) = patch(json!({"name": "Tolls"})).await;
        assert_eq!((s, b["icon"].as_str()), (StatusCode::OK, Some("toll-gate")));
        let (s, _, _) = patch(json!({"icon": "toll-gate"})).await;
        assert_eq!(s, StatusCode::OK, "re-sending the stored icon is no change");
        let (s, _, b) = patch(json!({"icon": "cup"})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_icon"))
        );
        let (s, _, b) = patch(json!({"icon": "sailboat"})).await;
        assert_eq!((s, b["icon"].as_str()), (StatusCode::OK, Some("sailboat")));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn category_rules(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let post = |body: Value| {
            testutil::call(
                app.clone(),
                Method::POST,
                "/api/categories",
                Some(&c),
                Some(body),
            )
        };
        let (s, _, b) = post(json!({"name": "comida", "kind": "expense"})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("name_taken"))
        );
        let (s, _, _) = post(json!({"name": "Comida", "kind": "income"})).await;
        assert_eq!(s, StatusCode::CREATED, "same name, other kind");
        for (body, code) in [
            (json!({"name": "", "kind": "expense"}), "invalid_name"),
            (json!({"name": " x", "kind": "expense"}), "invalid_name"),
            (
                json!({"name": "x".repeat(61), "kind": "expense"}),
                "invalid_name",
            ),
            (json!({"name": "x", "kind": "transfer"}), "invalid_kind"),
            (
                json!({"name": "x", "kind": "expense", "icon": "Cup!"}),
                "invalid_icon",
            ),
            (
                json!({"name": "x", "kind": "expense", "icon": "cup"}),
                "invalid_icon",
            ),
            (
                json!({"name": "x", "kind": "expense", "color": "#ABCDEF"}),
                "invalid_color",
            ),
            (
                json!({"name": "x", "kind": "expense", "color": "red"}),
                "invalid_color",
            ),
        ] {
            let (s, _, b) = post(body.clone()).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{body}"
            );
            assert!(
                !b.to_string().contains("Cup!") && !b.to_string().contains("red"),
                "no echo"
            );
        }
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=bogus",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_kind"))
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?archived=maybe",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("bad_request"))
        );
        let path = format!("/api/categories/{}", fx.own_cat);
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &path,
            Some(&c),
            Some(json!({"kind": "income"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("kind_immutable"))
        );
        // system Shared: listed, never changed
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=expense",
            Some(&c),
            None,
        )
        .await;
        let shared = b[0]["id"].as_str().unwrap().to_string();
        assert_eq!(b[0]["system"].as_bool(), Some(true));
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/categories/{shared}"),
            Some(&c),
            Some(json!({"name": "Mine"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("system_category"))
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/categories/{shared}"),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("system_category"))
        );
        // in use (by fx.entry): refuse delete, archiving works
        let (s, _, b) = testutil::call(app.clone(), Method::DELETE, &path, Some(&c), None).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("category_in_use"))
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &path,
            Some(&c),
            Some(json!({"archived": true})),
        )
        .await;
        assert_eq!((s, b["archived"].as_bool()), (StatusCode::OK, Some(true)));
        // rename onto another name of the same kind
        let (_, _, b) = post(json!({"name": "Bebidas", "kind": "expense"})).await;
        let bebidas = b["id"].as_str().unwrap().to_string();
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/categories/{bebidas}"),
            Some(&c),
            Some(json!({"name": "COMIDA"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("name_taken"))
        );
        // used only by split parts: still in use, nothing changes
        let bebidas: uuid::Uuid = bebidas.parse().unwrap();
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        for a in [
            rust_decimal::Decimal::new(-600, 0),
            rust_decimal::Decimal::new(-400, 0),
        ] {
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, category_id, created_by)
                 VALUES ($1, 'expense', $2, 'CRC', now(), $3, $4, $5)",
                fx.acc, a, fx.entry, bebidas, fx.owner
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/categories/{bebidas}"),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("category_in_use"))
        );
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry WHERE category_id = $1"#,
            bebidas
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(n, 2, "nothing changed");
        let (_, _, b) = testutil::call(
            app,
            Method::GET,
            "/api/categories?kind=expense",
            Some(&c),
            None,
        )
        .await;
        assert!(names(&b).contains(&"Bebidas"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn tag_crud_and_delete_removes_links(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/tags",
            Some(&c),
            Some(json!({"name": "SUPER"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("name_taken"))
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/tags",
            Some(&c),
            Some(json!({"name": "viaje"})),
        )
        .await;
        assert_eq!(
            (s, b["name"].as_str(), b["archived"].as_bool()),
            (StatusCode::CREATED, Some("viaje"), Some(false))
        );
        let id = b["id"].as_str().unwrap().to_string();
        for body in [
            json!({"name": ""}),
            json!({"name": "x ".repeat(31)}),
            json!({"name": "x".repeat(61)}),
        ] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/tags",
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_name")),
                "{body}"
            );
        }
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/tags/{id}"),
            Some(&c),
            Some(json!({"name": "Viajes", "archived": true})),
        )
        .await;
        assert_eq!(
            (s, b["name"].as_str(), b["archived"].as_bool()),
            (StatusCode::OK, Some("Viajes"), Some(true))
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/tags/{id}"),
            Some(&c),
            Some(json!({"name": "super"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("name_taken"))
        );
        let (_, _, b) = testutil::call(app.clone(), Method::GET, "/api/tags", Some(&c), None).await;
        assert_eq!(names(&b), ["super", "Viajes"]);
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/tags?archived=false",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(names(&b), ["super"]);
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/tags/{}", fx.tag),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry_tag WHERE entry_id = $1"#,
            fx.entry
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(n, 0, "tag links go with the tag");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn categories_and_tags_are_own_only(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let cat = format!("/api/categories/{}", fx.own_cat);
        let tag = format!("/api/tags/{}", fx.tag);
        for email in ["editor@x.io", "viewer@x.io", "stranger@x.io"] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (_, _, b) =
                testutil::call(app.clone(), Method::GET, "/api/categories", Some(&c), None).await;
            assert_eq!(
                names(&b),
                ["Shared", "Shared"],
                "{email} sees only their own"
            );
            let (_, _, b) =
                testutil::call(app.clone(), Method::GET, "/api/tags", Some(&c), None).await;
            assert_eq!(b, json!([]), "{email}");
            for (m, uri, body) in [
                (Method::PATCH, cat.clone(), Some(json!({"name": "X"}))),
                (Method::DELETE, cat.clone(), None),
                (Method::PATCH, tag.clone(), Some(json!({"name": "X"}))),
                (Method::DELETE, tag.clone(), None),
            ] {
                let (s, _, b) = testutil::call(app.clone(), m.clone(), &uri, Some(&c), body).await;
                assert_eq!(
                    (s, b["code"].as_str()),
                    (StatusCode::NOT_FOUND, Some("not_found")),
                    "{email} {m} {uri}"
                );
            }
        }
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        for (m, uri) in [
            (Method::PATCH, "/api/categories/nope"),
            (Method::DELETE, "/api/tags/nope"),
        ] {
            let (s, _, b) =
                testutil::call(app.clone(), m.clone(), uri, Some(&c), Some(json!({}))).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request")),
                "{m} {uri}"
            );
        }
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/me/tokens",
            Some(&c),
            Some(json!({"name": "t", "scopes": ["read", "entries:write"], "days": 30})),
        )
        .await;
        let t = b["token"].as_str().unwrap().to_string();
        for uri in ["/api/categories", "/api/tags"] {
            assert_eq!(
                bearer_call(app.clone(), Method::GET, uri, &t, None).await,
                StatusCode::OK,
                "{uri}"
            );
        }
        for (m, uri, body) in [
            (
                Method::POST,
                "/api/categories".to_string(),
                Some(json!({"name": "X", "kind": "expense"})),
            ),
            (Method::PATCH, cat.clone(), Some(json!({"name": "X"}))),
            (Method::DELETE, cat.clone(), None),
            (
                Method::POST,
                "/api/tags".to_string(),
                Some(json!({"name": "X"})),
            ),
            (Method::PATCH, tag.clone(), Some(json!({"name": "X"}))),
            (Method::DELETE, tag.clone(), None),
        ] {
            assert_eq!(
                bearer_call(app.clone(), m.clone(), &uri, &t, body).await,
                StatusCode::FORBIDDEN,
                "{m} {uri}"
            );
        }
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::GET,
            "/api/categories?kind=expense",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(names(&b), ["Shared", "Comida"], "nothing changed");
        let (_, _, b) = testutil::call(app, Method::GET, "/api/tags", Some(&c), None).await;
        assert_eq!(names(&b), ["super"]);
    }
}
