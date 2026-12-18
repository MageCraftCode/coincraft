//! Transfers: two legs written, changed and deleted in one transaction. Legs may be
//! in different currencies, each in its own account's. An editor may move money between a
//! shared account and their own; the owner then sees a one-sided expense or income.

use super::entries::{
    EntryOut, check_description, check_key, existing, locked_entry, parse_time, require_plan, view,
    writable_account, writable_entry,
};
use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    money,
    session::{AuthUser, Source, WriteUser},
    util::present,
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

fn yes() -> bool {
    true
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TransferIn {
    from_account: Uuid,
    to_account: Uuid,
    amount: String,
    /// Required when the currencies differ; else it may only repeat `amount`.
    amount_to: Option<String>,
    occurred_at: String,
    #[serde(default = "yes")]
    time_known: bool,
    #[serde(default)]
    description: String,
    idempotency_key: String,
}

/// Either leg is null when the caller can't see it (a one-sided transfer).
#[derive(Serialize, utoipa::ToSchema)]
pub struct TransferOut {
    out: Option<EntryOut>,
    #[serde(rename = "in")]
    inn: Option<EntryOut>,
}

/// Both legs of the transfer `leg` belongs to, as the caller sees them.
async fn transfer_out(
    tx: &mut sqlx::PgConnection,
    leg: Uuid,
    pair: Option<Uuid>,
    tz: &str,
) -> Result<TransferOut, AppError> {
    let ids = std::iter::once(leg).chain(pair).collect();
    let (out, inn): (Vec<_>, Vec<_>) = view(tx, ids, tz)
        .await?
        .into_iter()
        .partition(|e| e.amount.starts_with('-'));
    Ok(TransferOut {
        out: out.into_iter().next(),
        inn: inn.into_iter().next(),
    })
}

/// The in-leg amount: `amount_to` when the currencies differ (required), else `amount`.
fn amount_in(
    same_currency: bool,
    amount: Option<Decimal>,
    amount_to: Option<Decimal>,
) -> Result<Option<Decimal>, AppError> {
    match (same_currency, amount, amount_to) {
        (true, Some(a), Some(b)) if a != b => Err(AppError::Validation("amount_to_mismatch")),
        (true, a, b) => Ok(b.or(a)),
        (false, _, b) => Ok(b),
    }
}

/// What `insert_pair` writes: `amount`s are positive, in each account's own currency.
pub(crate) struct NewPair<'a> {
    pub from: (Uuid, &'a str, Decimal),
    pub to: (Uuid, &'a str, Decimal),
    pub at: OffsetDateTime,
    pub time_known: bool,
    pub description: &'a str,
    pub key: Option<&'a str>,
    pub source: Option<String>,
    pub by: Uuid,
    /// The recurring rule occurrence this pair is; the outgoing leg carries it (the rule's account).
    pub rule: Option<(Uuid, Date)>,
    pub review_state: &'a str,
}

/// Writes both legs and links them: `(out, in)`, or None when the outgoing leg already exists (same idempotency
/// key, or same rule occurrence), in which case nothing is written. Shared by POST /transfers and the rule job.
pub(crate) async fn insert_pair(
    tx: &mut sqlx::PgConnection,
    p: &NewPair<'_>,
) -> Result<Option<(Uuid, Uuid)>, AppError> {
    // Bare ON CONFLICT: the outgoing leg can only hit entry_idempotency (a retried POST) or entry_occurrence (a rule
    // date already made); both mean "already written". Any other unique index added to entry must be named here.
    let out = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known,
                            description, idempotency_key, created_by, source, rule_id, occurrence_date, review_state)
         VALUES ($1, 'transfer', $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT DO NOTHING
         RETURNING id",
        p.from.0,
        money::outflow(p.from.2),
        p.from.1,
        p.at,
        p.time_known,
        p.description,
        p.key,
        p.by,
        p.source.clone(),
        p.rule.map(|r| r.0),
        p.rule.map(|r| r.1),
        p.review_state
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(out) = out else { return Ok(None) };
    // Insert, insert, link: the deferred pair check sees both ways at commit.
    let inn = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known,
                            description, transfer_pair_id, created_by, source)
         VALUES ($1, 'transfer', $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        p.to.0,
        p.to.2,
        p.to.1,
        p.at,
        p.time_known,
        p.description,
        out,
        p.by,
        p.source
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
        out,
        inn
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some((out, inn)))
}

/// `POST /api/transfers`: 201 new pair, 200 the pair already written with this key (the key
/// lives on the outgoing leg).
#[utoipa::path(post, path = "/transfers", request_body = TransferIn, responses((status = 201, body = TransferOut), (status = 200, description = "Retry: the transfer already written with this idempotency key", body = TransferOut)))]
pub async fn create(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    Source(source): Source,
    ApiJson(r): ApiJson<TransferIn>,
) -> Result<(StatusCode, Json<TransferOut>), AppError> {
    let amount = money::parse_amount(&r.amount)?;
    let amount_to = r
        .amount_to
        .as_deref()
        .map(money::parse_amount)
        .transpose()?;
    let at = parse_time(&r.occurred_at, &u.timezone)?;
    if at > OffsetDateTime::now_utc() {
        require_plan(&u)?;
    }
    check_description(&r.description)?;
    check_key(&r.idempotency_key)?;
    if r.from_account == r.to_account {
        return Err(AppError::Validation("same_account"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    let from_currency = writable_account(&mut tx, r.from_account).await?;
    let to_currency = writable_account(&mut tx, r.to_account).await?;
    let amount_in = amount_in(from_currency == to_currency, Some(amount), amount_to)?
        .ok_or(AppError::Validation("amount_to_required"))?;
    if let Some(out) = existing(&mut tx, r.from_account, &r.idempotency_key, true).await? {
        return retried(tx, out, &u.timezone).await;
    }
    let Some((out, inn)) = insert_pair(
        &mut tx,
        &NewPair {
            from: (r.from_account, &from_currency, amount),
            to: (r.to_account, &to_currency, amount_in),
            at,
            time_known: r.time_known,
            description: &r.description,
            key: Some(&r.idempotency_key),
            source,
            by: u.id,
            rule: None,
            review_state: "none",
        },
    )
    .await?
    else {
        // A racing retry with the same key waited for the first insert, which then won.
        let out = existing(&mut tx, r.from_account, &r.idempotency_key, true)
            .await?
            .ok_or(AppError::Internal)?;
        return retried(tx, out, &u.timezone).await;
    };
    let t = transfer_out(&mut tx, out, Some(inn), &u.timezone).await?;
    tx.commit().await?;
    crate::notify::entry::announce(&st, u.id, out, None).await;
    Ok((StatusCode::CREATED, Json(t)))
}

/// 200 with the pair an earlier request wrote (`out` is its outgoing leg).
async fn retried(
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    out: Uuid,
    tz: &str,
) -> Result<(StatusCode, Json<TransferOut>), AppError> {
    let pair = sqlx::query_scalar!("SELECT transfer_pair_id FROM entry WHERE id = $1", out)
        .fetch_one(&mut *tx)
        .await?;
    let t = transfer_out(&mut tx, out, pair, tz).await?;
    tx.commit().await?;
    Ok((StatusCode::OK, Json(t)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TransferPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    amount: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    amount_to: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    occurred_at: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    time_known: Option<Option<bool>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    description: Option<Option<String>>,
}

/// `PATCH /api/transfers/{leg}`: either leg addresses the pair; both change in one tx.
/// `amount` is the outgoing side, `amount_to` the incoming one (same rules as create).
#[utoipa::path(patch, path = "/transfers/{id}", params(("id" = Uuid, Path)), request_body = TransferPatch, responses((status = 200, body = TransferOut)))]
pub async fn update(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<TransferPatch>,
) -> Result<Json<TransferOut>, AppError> {
    let parse = |s: Option<Option<String>>| -> Result<Option<Decimal>, AppError> {
        present(s)?.as_deref().map(money::parse_amount).transpose()
    };
    let (amount, amount_to) = (parse(r.amount)?, parse(r.amount_to)?);
    let at = present(r.occurred_at)?
        .as_deref()
        .map(|s| parse_time(s, &u.timezone))
        .transpose()?;
    if at.is_some_and(|a| a > OffsetDateTime::now_utc()) {
        require_plan(&u)?;
    }
    let time_known = present(r.time_known)?;
    let description = present(r.description)?;
    description.as_deref().map(check_description).transpose()?;

    let mut tx = as_user(&st.pool, u.id).await?;
    let t = writable_entry(&mut tx, id).await?;
    if t.kind != "transfer" {
        return Err(AppError::Conflict("not_a_transfer"));
    }
    // A pair the caller can't write (an editor's own account) would leave the legs unequal.
    // 403 vs 200 tells the owner whether that private leg still exists: accepted (they saw it
    // as a one-sided transfer already).
    let same_currency = match t.pair {
        Some(p) => {
            let r = sqlx::query!(
                r#"SELECT pw_can_write(pw_entry_account($2)) AS "w!",
                          COALESCE((SELECT currency FROM entry WHERE id = $1)
                                   = (SELECT currency FROM entry WHERE id = $2), false) AS "same!""#,
                id,
                p
            )
            .fetch_one(&mut *tx)
            .await?;
            if !r.w {
                return Err(AppError::ForbiddenCode("pair_not_writable"));
            }
            r.same
        }
        None => true,
    };
    let inn = amount_in(same_currency, amount, amount_to)?;
    // Same currency (or a one-sided leg): one amount, whichever field carries it.
    let out = if same_currency { inn } else { amount };
    let ids: Vec<Uuid> = std::iter::once(id).chain(t.pair).collect();
    sqlx::query!(
        "UPDATE entry SET amount = CASE WHEN amount < 0 THEN COALESCE($2, amount)
                                        ELSE COALESCE($3, amount) END,
                occurred_at = COALESCE($4, occurred_at), time_known = COALESCE($5, time_known),
                description = COALESCE($6, description)
         WHERE id = ANY($1)",
        &ids,
        out.map(money::outflow),
        inn,
        at,
        time_known,
        description
    )
    .execute(&mut *tx)
    .await?;
    // Editing an occurrence of a recurring transfer confirms it (as editing a rule's entry does); an empty patch is
    // Revisar's "Accept" and confirms any pair, such as one a bank mail booked without a rule.
    let accept = amount.is_none()
        && amount_to.is_none()
        && at.is_none()
        && time_known.is_none()
        && description.is_none();
    sqlx::query!(
        "UPDATE entry SET review_state = 'none'
         WHERE id = ANY($1) AND review_state IN ('unreviewed', 'guessed') AND (rule_id IS NOT NULL OR $2)",
        &ids,
        accept
    )
    .execute(&mut *tx)
    .await?;
    let res = transfer_out(&mut tx, id, t.pair, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(res))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SuggestQuery {
    from: String,
    to: String,
    amount: String,
    /// `YYYY-MM-DD`, Costa Rica date; the latest rate on or before it is used.
    date: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SuggestOut {
    /// `amount` in `to` at that day's rate, 2 decimals; null when no rate covers the pair (only CRC with USD/EUR does).
    amount: Option<String>,
    /// CRC per 1 unit of the foreign currency, the one applied (the higher buy/sell going to CRC, the lower coming
    /// from it); null with `amount`.
    rate: Option<String>,
    /// `YYYY-MM-DD` of the rate used: the latest day on or before the requested one.
    rate_date: Option<String>,
    /// `bccr`, `hacienda`, `json` or `manual`: where that day's rate came from.
    source: Option<String>,
}

/// `GET /api/transfers/suggest`: the received amount a cross-currency transfer would get at the day's rate.
#[utoipa::path(get, path = "/transfers/suggest", params(SuggestQuery), responses((status = 200, body = SuggestOut)))]
pub async fn suggest(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<SuggestQuery>,
) -> Result<Json<SuggestOut>, AppError> {
    let amount = money::parse_amount(&q.amount)?;
    let day = crate::dates::parse_iso(&q.date).ok_or(AppError::Validation("invalid_date"))?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let rates = crate::sharing::load_rates(&mut tx, day, day).await?;
    let at = crate::state::local_midnight(day, crate::tz::DEFAULT_TZ)
        .ok_or(AppError::Validation("invalid_date"))?;
    let rate = crate::sharing::rate_on(&rates, &q.from, &q.to, at);
    let none = SuggestOut {
        amount: None,
        rate: None,
        rate_date: None,
        source: None,
    };
    let Some(converted) = money::convert(amount, &q.from, &q.to, None, rate) else {
        return Ok(Json(none));
    };
    let amount = Some(money::fmt2_round(converted));
    if q.from == q.to {
        return Ok(Json(SuggestOut { amount, ..none }));
    }
    // convert() succeeded across two currencies: one side is CRC and the other has a rate.
    let base = if q.from == "CRC" { &q.to } else { &q.from };
    let (used, hi, lo) = crate::sharing::rate_at(&rates, base, day).ok_or(AppError::Internal)?;
    let source = sqlx::query_scalar!(
        "SELECT source FROM fx_rate WHERE day = $1 AND base = $2 AND quote = 'CRC'",
        used,
        base
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(SuggestOut {
        amount,
        rate: Some(money::fmt2_round(if q.from == "CRC" { lo } else { hi })),
        rate_date: Some(crate::dates::fmt_iso(used)),
        source: Some(source),
    }))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConvertToTransferIn {
    to_account: Uuid,
    /// Required when the destination's currency differs from the entry's; else it may only repeat the amount.
    amount_to: Option<String>,
}

/// `POST /api/entries/{id}/convert-to-transfer`: an expense becomes the outgoing leg of a transfer to `to_account`,
/// keeping its id; the incoming leg is created. Category, tags, the foreign-currency note and the fx override are
/// dropped (a transfer has none). 201 converted; an entry that already is a transfer gets 409 `already_transfer`
/// and nothing changes.
#[utoipa::path(post, path = "/entries/{id}/convert-to-transfer", params(("id" = Uuid, Path)), request_body = ConvertToTransferIn,
    responses((status = 201, body = TransferOut), (status = 409, description = "Already a transfer: nothing changed")))]
pub async fn convert(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<ConvertToTransferIn>,
) -> Result<(StatusCode, Json<TransferOut>), AppError> {
    let amount_to = r
        .amount_to
        .as_deref()
        .map(money::parse_amount)
        .transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let t = locked_entry(&mut tx, id).await?;
    let to_currency = writable_account(&mut tx, r.to_account).await?;
    if t.kind == "transfer" {
        // Converting is not retried as a success: a second request changes nothing and says why.
        return Err(AppError::Conflict("already_transfer"));
    }
    let cur = sqlx::query!(
        "SELECT installment_plan_id, rule_id, currency FROM entry WHERE id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if t.kind != "expense" {
        return Err(AppError::Conflict("not_convertible"));
    }
    if cur.installment_plan_id.is_some() {
        return Err(AppError::Conflict("already_installment"));
    }
    if t.split_parent.is_some() || t.is_parent {
        return Err(AppError::Conflict("split_entry"));
    }
    // A rule would keep making the expense next period.
    if cur.rule_id.is_some() {
        return Err(AppError::Conflict("rule_entry"));
    }
    if r.to_account == t.account_id {
        return Err(AppError::Validation("same_account"));
    }
    let amount = t.amount.abs();
    let amount_in = amount_in(cur.currency == to_currency, Some(amount), amount_to)?
        .ok_or(AppError::Validation("amount_to_required"))?;
    // Out leg first: the in leg's pair check wants a transfer to point at.
    sqlx::query!(
        "UPDATE entry SET kind = 'transfer', category_id = NULL, foreign_category = NULL, original_amount = NULL,
                original_currency = NULL, fx_override = NULL, review_state = 'none'
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM entry_tag WHERE entry_id = $1", id)
        .execute(&mut *tx)
        .await?;
    let inn = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known, description,
                            transfer_pair_id, created_by, source)
         SELECT $2, 'transfer', $3, $4, occurred_at, time_known, description, id, $5, source
         FROM entry WHERE id = $1 RETURNING id",
        id,
        r.to_account,
        amount_in,
        to_currency,
        u.id
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
        id,
        inn
    )
    .execute(&mut *tx)
    .await?;
    let res = transfer_out(&mut tx, id, Some(inn), &u.timezone).await?;
    tx.commit().await?;
    crate::notify::entry::announce(&st, u.id, id, None).await;
    Ok((StatusCode::CREATED, Json(res)))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth};
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

    const MONTH: &str = "from=2026-10-01&to=2026-11-01";

    /// A new account of `owner`, shared edit→editor and view→viewer when `shared`.
    pub(crate) async fn account(
        st: &crate::AppState,
        fx: &testutil::Fx,
        owner: Uuid,
        name: &str,
        currency: &str,
        shared: bool,
    ) -> Uuid {
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, $3) RETURNING id",
            owner,
            name,
            currency
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        if shared {
            sqlx::query!(
                "INSERT INTO account_share (account_id, user_id, permission)
                 VALUES ($1, $2, 'edit'), ($1, $3, 'view')",
                id,
                fx.editor,
                fx.viewer
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        id
    }

    fn transfer(from: Uuid, to: Uuid, amount: &str, key: &str) -> Value {
        json!({"from_account": from, "to_account": to, "amount": amount,
               "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": key})
    }

    async fn post(app: &axum::Router, a: &Auth, body: Value) -> (StatusCode, Value) {
        testutil::call_as(app.clone(), Method::POST, "/api/transfers", a, Some(body)).await
    }

    async fn balances(app: &axum::Router, a: &Auth) -> Vec<(String, String)> {
        let (_, b) = testutil::call_as(app.clone(), Method::GET, "/api/accounts", a, None).await;
        b.as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_string(),
                    a["balance"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    async fn list(app: &axum::Router, a: &Auth) -> Vec<Value> {
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/entries?{MONTH}"),
            a,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        b.as_array().unwrap().clone()
    }

    async fn cookie(app: &axum::Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    fn pair(v: &[(String, String)]) -> Vec<(&str, &str)> {
        v.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
    }

    async fn convert(app: &axum::Router, a: &Auth, id: Uuid, to: Uuid) -> (StatusCode, Value) {
        let uri = format!("/api/entries/{id}/convert-to-transfer");
        testutil::call_as(
            app.clone(),
            Method::POST,
            &uri,
            a,
            Some(json!({"to_account": to})),
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn converting_an_expense_keeps_its_id_and_leaves_the_reports(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let get = |uri: &'static str| {
            let (app, o) = (app.clone(), o.clone());
            async move { testutil::call_as(app, Method::GET, uri, &o, None).await.1 }
        };
        let (s, b) = testutil::call_as(app.clone(), Method::POST, "/api/budgets", &o,
            Some(json!({"name": "Comida", "category_id": fx.own_cat, "limit": "2000", "carry": false, "start_month": "2026-10"}))).await;
        assert!(s.is_success(), "{b}");
        assert_eq!(
            get("/api/summary?month=2026-10").await["expenses"],
            "1000.00"
        );
        assert_eq!(
            get("/api/budgets?month=2026-10").await[0]["spent"],
            "1000.00"
        );
        let before = balances(&app, &o).await;

        let (s, t) = convert(&app, &o, fx.entry, ahorro).await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        assert_eq!(t["out"]["id"].as_str(), Some(fx.entry.to_string().as_str()));
        assert_eq!(
            (
                t["out"]["kind"].as_str(),
                t["out"]["amount"].as_str(),
                t["in"]["amount"].as_str()
            ),
            (Some("transfer"), Some("-1000.0000"), Some("1000.0000"))
        );
        assert!(t["out"]["category"].is_null() && t["out"]["tags"] == json!([]));
        assert_eq!(t["out"]["transfer_pair_id"], t["in"]["id"]);
        assert_eq!(t["in"]["transfer_pair_id"], t["out"]["id"]);
        // Same balances as the equivalent transfer: the source is unchanged, the destination gains the amount.
        let after = balances(&app, &o).await;
        assert_eq!(
            pair(&before),
            [("Ahorro", "0.0000"), ("Casa", "-1000.0000")]
        );
        assert_eq!(
            pair(&after),
            [("Ahorro", "1000.0000"), ("Casa", "-1000.0000")]
        );
        assert_eq!(get("/api/summary?month=2026-10").await["expenses"], "0.00");
        assert_eq!(
            get("/api/graphs?kind=expense&month=2026-10").await["total"],
            "0.00"
        );
        assert_eq!(get("/api/budgets?month=2026-10").await[0]["spent"], "0.00");

        // A second request changes nothing, whatever the destination.
        let (s, again) = convert(&app, &o, fx.entry, ahorro).await;
        assert_eq!(
            (s, again["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_transfer"))
        );
        assert_eq!(balances(&app, &o).await, after);
        let other = account(&st, &fx, fx.owner, "Otra", "CRC", false).await;
        let (s, e) = convert(&app, &o, fx.entry, other).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_transfer"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn converting_needs_both_accounts_and_a_plain_expense(pool: PgPool) {
        let raw = pool.clone();
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mine = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let strangers = account(&st, &fx, fx.stranger, "Ajena", "CRC", false).await;
        let usd = account(&st, &fx, fx.owner, "Dolares", "USD", false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let (o, viewer, stranger) = (
            cookie(&app, "owner@x.io").await,
            cookie(&app, "viewer@x.io").await,
            cookie(&app, "stranger@x.io").await,
        );
        // Destination the caller cannot see: 404, nothing written.
        let (s, _) = convert(&app, &o, fx.entry, strangers).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // Source the caller cannot see or only views.
        assert_eq!(
            convert(&app, &stranger, fx.entry, strangers).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            convert(&app, &viewer, fx.entry, mine).await.0,
            StatusCode::FORBIDDEN
        );
        // Same account, and a currency change without the received amount.
        let (_, e) = convert(&app, &o, fx.entry, fx.acc).await;
        assert_eq!(e["code"], "same_account");
        let (_, e) = convert(&app, &o, fx.entry, usd).await;
        assert_eq!(e["code"], "amount_to_required");
        let uri = format!("/api/entries/{}/convert-to-transfer", fx.entry);
        let (s, t) = testutil::call_as(
            app.clone(),
            Method::POST,
            &uri,
            &o,
            Some(json!({"to_account": usd, "amount_to": "2.50"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        assert_eq!(
            (t["in"]["amount"].as_str(), t["in"]["currency"].as_str()),
            (Some("2.5000"), Some("USD"))
        );
        // The suggested received amount follows the day's rate, in either direction; no rate for the day, no suggestion.
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-10', 'USD', 'CRC', 500, 510, 'bccr')"
        )
        .execute(&raw)
        .await
        .unwrap();
        let suggest = |q: &'static str| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let uri = format!("/api/transfers/suggest?{q}");
                testutil::call_as(app, Method::GET, &uri, &o, None).await.1["amount"].clone()
            }
        };
        assert_eq!(
            suggest("from=CRC&to=USD&amount=1000&date=2026-10-10").await,
            "2.00"
        );
        assert_eq!(
            suggest("from=USD&to=CRC&amount=2&date=2026-10-12").await,
            "1020.00"
        );
        assert!(
            suggest("from=CRC&to=USD&amount=1000&date=2026-09-01")
                .await
                .is_null()
        );
        // The rate applied, the day it is from (an earlier one when the date has none) and its source.
        let full = |q: &'static str| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let uri = format!("/api/transfers/suggest?{q}");
                testutil::call_as(app, Method::GET, &uri, &o, None).await.1
            }
        };
        let b = full("from=USD&to=CRC&amount=2&date=2026-10-12").await;
        assert_eq!(
            (
                b["rate"].as_str(),
                b["rate_date"].as_str(),
                b["source"].as_str()
            ),
            (Some("510.00"), Some("2026-10-10"), Some("bccr"))
        );
        let b = full("from=CRC&to=USD&amount=1000&date=2026-10-10").await;
        assert_eq!(b["rate"].as_str(), Some("500.00"));
        // No pair rate: nothing to show.
        let b = full("from=USD&to=EUR&amount=1&date=2026-10-10").await;
        assert_eq!(
            (&b["amount"], &b["rate"], &b["source"]),
            (&Value::Null, &Value::Null, &Value::Null)
        );
        // An adjustment is not spending.
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let adj = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'adjustment', -50, 'CRC', '2026-10-20T12:00:00Z', $2) RETURNING id",
            mine,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (s, e) = convert(&app, &o, adj, fx.acc).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("not_convertible"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn conversion_refusals_write_nothing_and_a_retry_needs_a_converted_pair(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let mk = |n: &'static str, extra: Value| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let mut b = json!({"account_id": fx.acc, "kind": "expense", "amount": "100",
                    "occurred_at": "2026-10-12T15:00:00Z", "idempotency_key": n});
                b.as_object_mut()
                    .unwrap()
                    .extend(extra.as_object().unwrap().clone());
                let (s, e) =
                    testutil::call_as(app, Method::POST, "/api/entries", &o, Some(b)).await;
                assert!(s.is_success(), "{e}");
                e
            }
        };
        let id = |e: &Value| e["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        let plan = mk("p", json!({})).await;
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::POST,
            &format!("/api/entries/{}/installments", plan["id"].as_str().unwrap()),
            &o,
            Some(json!({"installments": 2, "idempotency_key": "plan"})),
        )
        .await;
        assert!(s.is_success());
        let split = mk("s", json!({})).await;
        let (s, b) = testutil::call_as(app.clone(), Method::PUT, &format!("/api/entries/{}/split", split["id"].as_str().unwrap()), &o,
            Some(json!({"parts": [{"amount": "60", "category_id": fx.own_cat}, {"amount": "40", "category_id": fx.own_cat}]}))).await;
        assert!(s.is_success(), "{b}");
        let ruled = mk("r", json!({"repeat": {"freq": "monthly", "interval": 1, "end_date": null, "variable": false}})).await;
        assert!(ruled["rule_id"].is_string(), "{ruled}");
        let before = list(&app, &o).await;
        for (e, code) in [
            (&plan, "already_installment"),
            (&split, "split_entry"),
            (&ruled, "rule_entry"),
        ] {
            let (s, b) = convert(&app, &o, id(e), ahorro).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::CONFLICT, Some(code)),
                "{b}"
            );
        }
        assert_eq!(list(&app, &o).await, before, "a refusal writes nothing");

        // Category, tags and the fx override go with the conversion.
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query("UPDATE entry SET fx_override = 510 WHERE id = $1")
            .bind(fx.entry)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (s, t) = convert(&app, &o, fx.entry, ahorro).await;
        assert_eq!(s, StatusCode::CREATED);
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let left: (Option<Uuid>, Option<rust_decimal::Decimal>, i64) = sqlx::query_as(
            "SELECT category_id, fx_override, (SELECT count(*) FROM entry_tag WHERE entry_id = $1) FROM entry WHERE id = $1")
            .bind(fx.entry).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(left, (None, None, 0));

        // Every leg of every transfer answers 409, converted or not.
        let (s, e) = convert(&app, &o, fx.entry, fx.acc).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_transfer"))
        );
        let inn: Uuid = t["in"]["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(convert(&app, &o, inn, fx.acc).await.0, StatusCode::CONFLICT);
        let (_, plain) = post(&app, &o, transfer(fx.acc, ahorro, "5", "plain")).await;
        let out: Uuid = plain["out"]["id"].as_str().unwrap().parse().unwrap();
        let (s, e) = convert(&app, &o, out, ahorro).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_transfer"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn empty_patch_accepts_an_unreviewed_pair_without_a_rule(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, t) = post(&app, &o, transfer(fx.acc, ahorro, "500", "t1")).await;
        let (out, inn) = (
            t["out"]["id"].as_str().unwrap(),
            t["in"]["id"].as_str().unwrap(),
        );
        let states = || async {
            let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
            sqlx::query_scalar::<_, String>(
                "SELECT review_state FROM entry WHERE kind = 'transfer' ORDER BY id",
            )
            .fetch_all(&mut *tx)
            .await
            .unwrap()
        };
        // a bank mail books both legs unreviewed, with no rule
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query("UPDATE entry SET review_state = 'unreviewed' WHERE kind = 'transfer'")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        // an edit alone does not accept it
        let uri = format!("/api/transfers/{out}");
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &uri,
            &o,
            Some(json!({"description": "x"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(states().await, ["unreviewed", "unreviewed"]);
        // the empty patch (Revisar's Accept), addressed by either leg, accepts both
        let uri = format!("/api/transfers/{inn}");
        let (s, _) = testutil::call_as(app.clone(), Method::PATCH, &uri, &o, Some(json!({}))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(states().await, ["none", "none"]);
        // a viewer of one side cannot accept it
        let viewer = cookie(&app, "viewer@x.io").await;
        let (s, _) =
            testutil::call_as(app.clone(), Method::PATCH, &uri, &viewer, Some(json!({}))).await;
        assert!(
            matches!(s, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{s}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_moves_money_and_nets_zero(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, t) = post(&app, &o, transfer(fx.acc, ahorro, "500", "t1")).await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        assert_eq!(
            (
                t["out"]["amount"].as_str(),
                t["in"]["amount"].as_str(),
                t["out"]["kind"].as_str(),
                t["in"]["kind"].as_str()
            ),
            (
                Some("-500.0000"),
                Some("500.0000"),
                Some("transfer"),
                Some("transfer")
            )
        );
        assert_eq!(t["out"]["transfer_pair_id"], t["in"]["id"]);
        assert_eq!(t["in"]["transfer_pair_id"], t["out"]["id"]);
        assert_eq!(t["out"]["when"].as_str(), Some("20/10/26 09:00"));
        assert_eq!(
            pair(&balances(&app, &o).await),
            [("Ahorro", "500.0000"), ("Casa", "-1500.0000")]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_between_currencies_needs_amount_to(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let usd = account(&st, &fx, fx.owner, "Dolares", "USD", false).await;
        let crc = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, e) = post(&app, &o, transfer(fx.acc, usd, "500", "x")).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("amount_to_required"))
        );
        let mut b = transfer(fx.acc, usd, "500", "x");
        b["amount_to"] = json!("1.00");
        let (s, t) = post(&app, &o, b).await;
        assert_eq!(s, StatusCode::CREATED);
        assert_eq!(
            (
                t["out"]["amount"].as_str(),
                t["out"]["currency"].as_str(),
                t["in"]["amount"].as_str(),
                t["in"]["currency"].as_str()
            ),
            (Some("-500.0000"), Some("CRC"), Some("1.0000"), Some("USD"))
        );
        // Same currency: amount_to may repeat the amount, never differ from it.
        let mut b = transfer(fx.acc, crc, "500", "y");
        b["amount_to"] = json!("500.00");
        assert_eq!(post(&app, &o, b.clone()).await.0, StatusCode::CREATED);
        b["amount_to"] = json!("499");
        b["idempotency_key"] = json!("z");
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("amount_to_mismatch"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_retry_is_idempotent(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s1, a) = post(&app, &o, transfer(fx.acc, ahorro, "500", "k")).await;
        let (s2, b) = post(&app, &o, transfer(fx.acc, ahorro, "500", "k")).await;
        assert_eq!((s1, s2), (StatusCode::CREATED, StatusCode::OK));
        assert_eq!(a, b);
        let (r1, r2) = tokio::join!(
            post(&app, &o, transfer(fx.acc, ahorro, "7", "race")),
            post(&app, &o, transfer(fx.acc, ahorro, "7", "race"))
        );
        let mut codes = [r1.0, r2.0];
        codes.sort();
        assert_eq!(codes, [StatusCode::OK, StatusCode::CREATED]);
        assert_eq!(r1.1, r2.1);
        assert_eq!(list(&app, &o).await.len(), 5, "fixture + two pairs");
        // The key belongs to a transfer: reusing it for a plain entry is refused.
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/entries",
            &o,
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "1",
                        "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": "k"}),
            ),
        )
        .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("idempotency_key_reused"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_a_transfer_leg_deletes_both(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for (key, leg) in [("a", "out"), ("b", "in")] {
            let (_, t) = post(&app, &o, transfer(fx.acc, ahorro, "500", key)).await;
            let id = t[leg]["id"].as_str().unwrap();
            let (s, _) = testutil::call_as(
                app.clone(),
                Method::DELETE,
                &format!("/api/entries/{id}"),
                &o,
                None,
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{leg}");
            assert_eq!(list(&app, &o).await.len(), 1, "only the fixture is left");
            assert_eq!(
                pair(&balances(&app, &o).await),
                [("Ahorro", "0.0000"), ("Casa", "-1000.0000")]
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editor_transfer_to_own_account_is_one_sided_for_owner(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mia = account(&st, &fx, fx.editor, "Mia", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let (o, ed) = (
            cookie(&app, "owner@x.io").await,
            cookie(&app, "editor@x.io").await,
        );
        let (s, t) = post(&app, &ed, transfer(fx.acc, mia, "300", "e")).await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        let out = t["out"]["id"].as_str().unwrap().to_string();
        let v = list(&app, &o).await;
        let mine: Vec<_> = v.iter().filter(|e| e["id"] == out.as_str()).collect();
        assert_eq!(v.len(), 2, "the editor's own leg stays private");
        assert_eq!(
            (
                mine[0]["kind"].as_str(),
                mine[0]["one_sided_transfer"].as_bool(),
                mine[0]["transfer_pair_id"].is_null()
            ),
            (Some("expense"), Some(true), true)
        );
        let v = list(&app, &ed).await;
        assert_eq!(
            v.iter().filter(|e| e["kind"] == "transfer").count(),
            2,
            "{v:?}"
        );
        // The owner can't change the editor's side, so they can't change the amount either…
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/transfers/{out}"),
            &o,
            Some(json!({"amount": "1"})),
        )
        .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("pair_not_writable"))
        );
        // …but may delete their side; the editor's leg stays, one-sided.
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::DELETE,
            &format!("/api/entries/{out}"),
            &o,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v = list(&app, &ed).await;
        let inn = find(&v, t["in"]["id"].as_str().unwrap());
        assert_eq!(
            (inn["kind"].as_str(), inn["one_sided_transfer"].as_bool()),
            (Some("income"), Some(true))
        );
        assert_eq!(
            pair(&balances(&app, &ed).await),
            [("Casa", "-1000.0000"), ("Mia", "300.0000")]
        );
    }

    fn find<'a>(v: &'a [Value], id: &str) -> &'a Value {
        v.iter().find(|e| e["id"] == id).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_authz(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let casa2 = account(&st, &fx, fx.owner, "Casa2", "CRC", true).await;
        let private = account(&st, &fx, fx.owner, "Privada", "CRC", false).await;
        let stranger = account(&st, &fx, fx.stranger, "Ajena", "CRC", false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let who = testutil::principals(app.clone()).await;
        for (name, a) in &who {
            let (s, _) = post(&app, a, transfer(fx.acc, casa2, "5", name)).await;
            assert_eq!(
                s,
                testutil::write_status(name, StatusCode::CREATED),
                "POST {name}"
            );
        }
        let o = cookie(&app, "owner@x.io").await;
        for (name, a) in &who {
            let (_, t) = post(&app, &o, transfer(fx.acc, casa2, "5", &format!("p-{name}"))).await;
            let leg = t["in"]["id"].as_str().unwrap();
            let (s, _) = testutil::call_as(
                app.clone(),
                Method::PATCH,
                &format!("/api/transfers/{leg}"),
                a,
                Some(json!({"amount": "6"})),
            )
            .await;
            assert_eq!(
                s,
                testutil::write_status(name, StatusCode::OK),
                "PATCH {name}"
            );
        }
        let (ed, vw) = (
            cookie(&app, "editor@x.io").await,
            cookie(&app, "viewer@x.io").await,
        );
        let code = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(str::to_string));
        let c = |s: StatusCode, c: &str| (s, Some(c.to_string()));
        // Each side is checked on its own: not visible ⇒ 404, view only ⇒ 403.
        for (a, from, to, want) in [
            (&ed, fx.acc, private, c(StatusCode::NOT_FOUND, "not_found")),
            (&ed, private, fx.acc, c(StatusCode::NOT_FOUND, "not_found")),
            (&o, fx.acc, stranger, c(StatusCode::NOT_FOUND, "not_found")),
            (&vw, fx.acc, casa2, c(StatusCode::FORBIDDEN, "forbidden")),
            (
                &o,
                fx.acc,
                fx.acc,
                c(StatusCode::BAD_REQUEST, "same_account"),
            ),
        ] {
            assert_eq!(
                code(post(&app, a, transfer(from, to, "5", "z")).await),
                want
            );
        }
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "UPDATE account_share SET permission = 'view' WHERE account_id = $1 AND user_id = $2",
            casa2,
            fx.editor
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            code(post(&app, &ed, transfer(fx.acc, casa2, "5", "v")).await),
            c(StatusCode::FORBIDDEN, "forbidden"),
            "to-account view only"
        );
        // A transfer leg isn't edited through the entry endpoint, nor an entry through this one.
        let (_, t) = post(&app, &o, transfer(fx.acc, casa2, "5", "q")).await;
        let leg = t["out"]["id"].as_str().unwrap();
        let r = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{leg}"),
            &o,
            Some(json!({"description": "x"})),
        )
        .await;
        assert_eq!(code(r), c(StatusCode::CONFLICT, "use_transfer_endpoint"));
        let r = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/transfers/{}", fx.entry),
            &o,
            Some(json!({"description": "x"})),
        )
        .await;
        assert_eq!(code(r), c(StatusCode::CONFLICT, "not_a_transfer"));
        let r = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/transfers/{}", Uuid::new_v4()),
            &o,
            Some(json!({"description": "x"})),
        )
        .await;
        assert_eq!(code(r).0, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patch_transfer_updates_both_legs(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ahorro = account(&st, &fx, fx.owner, "Ahorro", "CRC", false).await;
        let usd = account(&st, &fx, fx.owner, "Dolares", "USD", false).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, t) = post(&app, &o, transfer(fx.acc, ahorro, "500", "t")).await;
        let patch = |leg: &str, body: Value| {
            let (app, o, uri) = (app.clone(), o.clone(), format!("/api/transfers/{leg}"));
            async move { testutil::call_as(app, Method::PATCH, &uri, &o, Some(body)).await }
        };
        // Either leg addresses the pair.
        let (s, p) = patch(
            t["in"]["id"].as_str().unwrap(),
            json!({"amount": "750", "description": "ahorro", "occurred_at": "2026-10-21T15:00:00Z"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{p}");
        assert_eq!(
            (
                p["out"]["amount"].as_str(),
                p["in"]["amount"].as_str(),
                p["in"]["description"].as_str(),
                p["out"]["when"].as_str()
            ),
            (
                Some("-750.0000"),
                Some("750.0000"),
                Some("ahorro"),
                Some("21/10/26 09:00")
            )
        );
        assert_eq!(
            pair(&balances(&app, &o).await),
            [
                ("Ahorro", "750.0000"),
                ("Casa", "-1750.0000"),
                ("Dolares", "0.0000")
            ]
        );
        let (s, e) = patch(
            t["out"]["id"].as_str().unwrap(),
            json!({"amount": "1", "amount_to": "2"}),
        )
        .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("amount_to_mismatch"))
        );
        let (s, p) = patch(
            t["out"]["id"].as_str().unwrap(),
            json!({"amount_to": "760"}),
        )
        .await;
        assert_eq!(
            (s, p["out"]["amount"].as_str(), p["in"]["amount"].as_str()),
            (StatusCode::OK, Some("-760.0000"), Some("760.0000")),
            "same currency: either field moves both legs"
        );
        // Different currencies: each side changes on its own.
        let mut b = transfer(fx.acc, usd, "500", "u");
        b["amount_to"] = json!("1");
        let (_, t) = post(&app, &o, b).await;
        let (s, p) = patch(
            t["out"]["id"].as_str().unwrap(),
            json!({"amount_to": "1.25"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            (p["out"]["amount"].as_str(), p["in"]["amount"].as_str()),
            (Some("-500.0000"), Some("1.2500"))
        );
        for (body, code) in [
            (json!({"amount": "-5"}), "invalid_amount"),
            (json!({"amount": null}), "bad_request"),
            (json!({"category_id": fx.own_cat}), "bad_request"),
        ] {
            let (s, e) = patch(t["out"]["id"].as_str().unwrap(), body.clone()).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{body}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editor_cannot_delete_a_leg_whose_pair_they_cannot_write(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let private = account(&st, &fx, fx.owner, "Privada", "CRC", false).await;
        let app = crate::app(st, "/nonexistent");
        let (o, ed) = (
            cookie(&app, "owner@x.io").await,
            cookie(&app, "editor@x.io").await,
        );
        let (_, t) = post(&app, &o, transfer(fx.acc, private, "500", "p")).await;
        let out = t["out"]["id"].as_str().unwrap();
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::DELETE,
            &format!("/api/entries/{out}"),
            &ed,
            None,
        )
        .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("pair_not_writable"))
        );
        assert_eq!(list(&app, &o).await.len(), 3, "nothing deleted");
    }
}
