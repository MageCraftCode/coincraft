//! MCP server at `/mcp`: Streamable HTTP, JSON-RPC 2.0, bearer API tokens only. The public tunnel reaches it only with an OAuth-issued token (and `PUBLIC_URL` set).
//! Hand-written (initialize, tools/list, tools/call; no resources/prompts) instead of `rmcp`: the
//! protocol surface is three methods, and rmcp would add a large dependency tree plus its own
//! auth and session layers beside ours. Most read tools call the existing `/api` routes in-process
//! with the caller's own token (same extractors, scopes, RLS, money and date code); `entry`,
//! `fx_rate` and `review` call service functions directly because no token-readable route exists.
use crate::{
    AppState,
    db::as_user,
    error::AppError,
    routes::entries::parse_time,
    routes::{bank_import, entries::EntryOut},
    session::{AuthUser, McpCall, bearer},
    sharing::{self, Filter},
    state, tokens,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

/// Newest first; the client's version is echoed when we know it.
// 2025-03-26 is left out: it requires JSON-RPC batches.
const VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];
/// Calls per token per minute.
const RATE: usize = 120;

#[derive(Clone)]
struct Mcp {
    st: AppState,
    /// The `/api` router, called in-process by the tools.
    api: Router,
}

#[allow(clippy::disallowed_methods)] // JSON-RPC endpoint, not a REST operation: outside the OpenAPI spec on purpose
pub fn router(st: AppState, api: Router) -> Router {
    Router::new()
        .route("/mcp", any(handle))
        .with_state(Mcp { st, api })
}

/// A failed tool: `{code}` as the API reports it, never internals.
struct ToolErr(Value);
impl From<AppError> for ToolErr {
    fn from(e: AppError) -> Self {
        bad(match e.into_response().status() {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "bad_request",
            _ => "internal",
        })
    }
}
fn bad(code: &'static str) -> ToolErr {
    ToolErr(json!({ "code": code }))
}

fn period() -> Value {
    json!({
        "month": {"type": "string", "description": "YYYY-MM: the financial month that starts in that month (the user picks its start day, default the 1st; or use from+to)"},
        "from": {"type": "string", "description": "YYYY-MM-DD in the user's timezone, or RFC 3339"},
        "to": {"type": "string", "description": "exclusive end, same formats; at most 400 days"},
        "exclude": {"type": "string", "description": "comma-separated account ids to leave out; default: the accounts the user switched off (see `hidden` in accounts); pass empty to include all"}
    })
}
fn period_and(extra: Value) -> Value {
    let mut p = period();
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    p
}

/// (name, description, input properties). Every v1 tool needs the `read` scope.
fn tools() -> Vec<(&'static str, &'static str, Value)> {
    raw_tools()
        .into_iter()
        .map(|(n, d, p)| (n, d, with_names(with_enums(p))))
        .collect()
}

/// Category and tag arguments accept an id or a name (see `resolve_names`).
fn with_names(mut p: Value) -> Value {
    for (field, doc) in [
        ("category_id", "category id or name"),
        ("category", "category id or name"),
        ("tag", "tag id or name"),
        ("tag_ids", "tag ids or names"),
    ] {
        if let Some(f) = p.get_mut(field).and_then(Value::as_object_mut) {
            f.insert("description".into(), doc.into());
            if field == "tag_ids" {
                f.insert("items".into(), json!({"type": "string"}));
            }
        }
    }
    p
}

/// Enums for fields every tool shares (the values the server accepts); an explicit enum wins.
fn with_enums(mut p: Value) -> Value {
    let enums = [
        ("kind", json!(["expense", "income"])),
        ("freq", json!(["weekly", "monthly", "yearly"])),
        ("review_state", json!(["none", "unreviewed", "guessed"])),
    ];
    for (field, values) in enums {
        if let Some(f) = p.get_mut(field).and_then(Value::as_object_mut) {
            f.entry("enum").or_insert(values);
        }
    }
    p
}

/// Arguments a tool cannot run without.
fn required_of(tool: &str) -> &'static [&'static str] {
    match tool {
        "create_entry" | "create_planned_entry" => &[
            "account_id",
            "kind",
            "amount",
            "occurred_at",
            "idempotency_key",
        ],
        "create_transfer" => &[
            "from_account",
            "to_account",
            "amount",
            "occurred_at",
            "idempotency_key",
        ],
        "adjust_balance" => &["account_id", "target_balance", "idempotency_key"],
        "create_budget" => &["name", "category_id", "limit", "idempotency_key"],
        "create_account" => &["name", "currency", "idempotency_key"],
        "create_category" => &["name", "kind"],
        "create_tag" => &["name"],
        "create_recurring" => &[
            "account_id",
            "kind",
            "amount",
            "freq",
            "anchor",
            "idempotency_key",
        ],
        "review_set_category" => &["id", "category_id"],
        "entry"
        | "update_entry"
        | "update_account"
        | "review_accept"
        | "update_budget"
        | "update_recurring"
        | "delete_entry"
        | "delete_budget"
        | "delete_recurring"
        | "delete_installment_plan" => &["id"],
        "convert_to_installments" => &["id", "installments", "idempotency_key"],
        "pay_off_installments" => &["id", "date"],
        "fx_rate" => &["currency"],
        "bank_rule_preview" => &["pattern"],
        _ => &[],
    }
}

fn raw_tools() -> Vec<(&'static str, &'static str, Value)> {
    let none = json!({});
    vec![
        (
            "whoami",
            "The token's user: email, timezone, main currency, language, scopes.",
            none.clone(),
        ),
        (
            "accounts",
            "Visible accounts with balances (decimal strings), in the order the user set.",
            none.clone(),
        ),
        (
            "categories",
            "Categories of the user.",
            json!({"kind": {"type": "string", "enum": ["expense", "income"]}, "archived": {"type": "boolean"}}),
        ),
        (
            "tags",
            "Tags of the user.",
            json!({"archived": {"type": "boolean"}}),
        ),
        (
            "entries",
            "Entries of a period (month, or from+to), newest first, filtered and paged. A category or tag name matches every category/tag of that name, whatever its kind.",
            period_and(json!({
                "account": {"type": "string", "description": "account id"},
                "kind": {"type": "string", "enum": ["expense", "income", "transfer", "adjustment"]},
                "category": {"type": "string", "description": "category id"},
                "tag": {"type": "string", "description": "tag id"},
                "text": {"type": "string", "description": "case-insensitive description contains"},
                "limit": {"type": "integer", "description": "default 50, at most 200"},
                "offset": {"type": "integer"}
            })),
        ),
        (
            "entry",
            "One entry by id.",
            json!({"id": {"type": "string"}}),
        ),
        (
            "summary",
            "Totals of a period: income, expenses, by category, by day.",
            period(),
        ),
        (
            "graphs",
            "Category, tag and month aggregates of a period for one kind.",
            period_and(json!({
                "kind": {"type": "string", "enum": ["expense", "income"]},
                "category": {"type": "string", "description": "category id"}
            })),
        ),
        (
            "budgets",
            "Budget status of a financial month (limit, spent, available, carry); with `id`, one budget in detail.",
            json!({"month": {"type": "string", "description": "YYYY-MM, the financial month starting then; default current"}, "id": {"type": "string"}}),
        ),
        (
            "planning",
            "Projection by financial month and upcoming planned entries.",
            json!({
                "from": {"type": "string", "description": "first month YYYY-MM"},
                "months": {"type": "integer"},
                "exclude": {"type": "string", "description": "account ids to leave out; default: the accounts the user switched off; pass empty to include all"},
                "estimates": {"type": "boolean"}
            }),
        ),
        (
            "review",
            "Bank-import Review queue (no raw mail text).",
            json!({"tab": {"type": "string", "enum": ["pending", "unparsed", "unmapped", "ambiguous", "ignored"]}}),
        ),
        (
            "recurring_rules",
            "The recurring rules of every account the user can see, with the bank merchant each is linked to (`bank_merchant`, null = not linked: imported movements will not fulfil it).",
            json!({}),
        ),
        (
            "bank_rule_preview",
            "The bank-mail merchants a regex `pattern` would match (before linking it with `update_recurring` `bank_merchant_pattern`): `{matches:[{merchant, mails, last_at, exact_wins, overlaps}], more}`. The pattern must match the whole normalised merchant (lower case, single spaces), case-insensitive, at most 200 characters, never the empty text. `exact_wins`: an exact rule for that merchant exists; `overlaps`: another pattern rule matches it too (then nothing is guessed).",
            props(&[("pattern", "string")]),
        ),
        (
            "fx_rate",
            "CRC per unit of a currency on a Costa Rica day: `to_crc` converts the currency into CRC, `from_crc` is the divisor for CRC into the currency. Besides USD/EUR the BCCR reference currencies (GBP, JPY, CHF, CAD, MXN, SEK, KRW, GTQ, HNL, NIO, DKK, NOK, ARS, COP, BRL) are for reference only.",
            json!({
                "currency": {"type": "string", "enum": ["USD", "EUR", "GBP", "JPY", "CHF", "CAD", "MXN", "SEK", "KRW", "GTQ", "HNL", "NIO", "DKK", "NOK", "ARS", "COP", "BRL"]},
                "date": {"type": "string", "description": "YYYY-MM-DD, default today"}
            }),
        ),
        (
            "create_entry",
            "Create an expense or income. `amount` is positive (decimal string), the sign comes from `kind`. `occurred_at` is a local YYYY-MM-DDTHH:MM or RFC 3339. `idempotency_key` is required: a retry returns the same entry.",
            props(&[
                ("account_id", "string"),
                ("kind", "string"),
                ("amount", "string"),
                ("occurred_at", "string"),
                ("time_known", "boolean"),
                ("description", "string"),
                ("category_id", "string"),
                ("tag_ids", "array"),
                ("location", "object"),
                ("fx_override", "string"),
                ("remind_at", "string"),
                ("repeat", "object"),
                ("installments", "integer"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "update_entry",
            "Change fields of an entry by id; absent fields stay as they are. A category name is looked up among the categories of the entry's kind. `account_id` moves a plain expense or income to another account of the same owner and currency.",
            props(&[
                ("id", "string"),
                ("amount", "string"),
                ("occurred_at", "string"),
                ("time_known", "boolean"),
                ("description", "string"),
                ("category_id", "string"),
                ("tag_ids", "array"),
                ("location", "object"),
                ("review_state", "string"),
                ("remind_at", "string"),
                ("apply_always", "boolean"),
                ("account_id", "string"),
            ]),
        ),
        (
            "create_transfer",
            "Move money between two accounts. `amount_to` is required when the currencies differ. `idempotency_key` is required.",
            props(&[
                ("from_account", "string"),
                ("to_account", "string"),
                ("amount", "string"),
                ("amount_to", "string"),
                ("occurred_at", "string"),
                ("time_known", "boolean"),
                ("description", "string"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "adjust_balance",
            "Set an account's balance to `target_balance` (signed decimal string; a card in debt is negative) by writing one `adjustment` entry for the difference; nothing is written when it already matches (`created: false`). Adjustments count in balances but never in expense/income totals. `idempotency_key` is required: a retry returns the same entry.",
            props(&[
                ("account_id", "string"),
                ("target_balance", "string"),
                ("occurred_at", "string"),
                ("note", "string"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "review_accept",
            "Mark an entry of the bank-import Review as reviewed.",
            props(&[("id", "string")]),
        ),
        (
            "review_set_category",
            "Set the category of an entry from the Review (a category name is looked up among the categories of the entry's kind); `apply_always` also creates a rule for its merchant.",
            props(&[
                ("id", "string"),
                ("category_id", "string"),
                ("apply_always", "boolean"),
            ]),
        ),
        (
            "create_planned_entry",
            "Create a future-dated entry (planned, not counted until its day). Same fields as create_entry; `occurred_at` must be in the future.",
            props(&[
                ("account_id", "string"),
                ("kind", "string"),
                ("amount", "string"),
                ("occurred_at", "string"),
                ("time_known", "boolean"),
                ("description", "string"),
                ("category_id", "string"),
                ("tag_ids", "array"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "create_budget",
            "Create a budget per financial month for a category. `limit` is a decimal string. `idempotency_key` is required.",
            props(&[
                ("name", "string"),
                ("category_id", "string"),
                ("limit", "string"),
                ("carry", "boolean"),
                ("account_ids", "array"),
                ("start_month", "string"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "create_account",
            "Create an account. `currency` is CRC, USD or EUR and cannot be changed later. `type` is cash, bank, card, savings or other (default bank). `initial_balance` and `balance_limit` are signed decimal strings (a card in debt is negative). Optional `last4` (4 digits of the card, or of the IBAN for bank/savings; not for cash/other) and `bank` (BAC, Promerica, DAVIbank, Banco Nacional or Davivienda; needs `last4`) let the bank-mail import find the account. `idempotency_key` is required: a retry returns the same account.",
            props(&[
                ("name", "string"),
                ("currency", "string"),
                ("type", "string"),
                ("initial_balance", "string"),
                ("balance_limit", "string"),
                ("last4", "string"),
                ("bank", "string"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "create_category",
            "Create a category. `kind` is expense or income. `icon` is a Lucide icon name from the app's picker (for example shopping-cart, house, train-front, piggy-bank, paw-print; unknown names are refused with invalid_icon), `color` a lowercase #rrggbb hex. A name already in use for that kind returns name_taken: list the categories first.",
            props(&[
                ("name", "string"),
                ("kind", "string"),
                ("icon", "string"),
                ("color", "string"),
            ]),
        ),
        (
            "create_tag",
            "Create a tag. A name already in use returns name_taken: list the tags first.",
            props(&[("name", "string")]),
        ),
        (
            "update_account",
            "Change an account you own by id: `name`, `type` (cash, bank, card, savings, other), `initial_balance`, `balance_limit` (null clears it), `archived`, `last4` and `bank` (4 digits of the card or IBAN, and BAC, Promerica, DAVIbank, Banco Nacional or Davivienda; null clears; `bank` needs `last4`), `sort_order` (only a tiebreak: each user sets their own order in the app). The currency cannot change. Accounts shared with you are refused.",
            props(&[
                ("id", "string"),
                ("name", "string"),
                ("type", "string"),
                ("initial_balance", "string"),
                ("balance_limit", "string"),
                ("last4", "string"),
                ("bank", "string"),
                ("archived", "boolean"),
                ("sort_order", "integer"),
            ]),
        ),
        (
            "update_budget",
            "Change a budget by id; a new limit applies from the current financial month on.",
            props(&[
                ("id", "string"),
                ("name", "string"),
                ("category_id", "string"),
                ("account_ids", "array"),
                ("carry", "boolean"),
                ("limit", "string"),
            ]),
        ),
        (
            "create_recurring",
            "Create a recurring rule (freq: weekly, monthly or yearly). `kind` is expense, income or transfer; a transfer also needs `to_account_id` (same owner as `account_id`, no category, tags or `variable`): `amount` is what leaves `account_id`, and across currencies the received amount is converted at each occurrence's date rate and editable when confirming. `anchor` is the first YYYY-MM-DD. `match_days` (0-15, default 5): how many days off its date a bank-imported movement may be and still fulfil an occurrence. `amount_tolerance` (decimal string >= 0, absent = no limit): how far a bank-imported amount may be from the occurrence's and still fulfil it. `idempotency_key` is required.",
            {
                let mut p = props(&[
                    ("account_id", "string"),
                    ("kind", "string"),
                    ("to_account_id", "string"),
                    ("amount", "string"),
                    ("category_id", "string"),
                    ("tag_ids", "array"),
                    ("description", "string"),
                    ("variable", "boolean"),
                    ("freq", "string"),
                    ("interval", "integer"),
                    ("anchor", "string"),
                    ("end_date", "string"),
                    ("match_days", "integer"),
                    ("amount_tolerance", "string"),
                    ("idempotency_key", "string"),
                ]);
                p["kind"]["enum"] = json!(["expense", "income", "transfer"]);
                p
            },
        ),
        (
            "update_recurring",
            "Change a recurring rule by id. `bank_merchant` links it to the bank-mail merchant whose movements fulfil it; with `bank_merchant_pattern: true` it is a regex over the whole normalised merchant (see `bank_rule_preview`). `match_days` (0-15, default 5): how many days off its date a bank-imported movement may be and still fulfil an occurrence. `amount_tolerance` (decimal string >= 0, null = no limit): how far a bank-imported amount may be from the occurrence's and still fulfil it.",
            props(&[
                ("id", "string"),
                ("amount", "string"),
                ("category_id", "string"),
                ("tag_ids", "array"),
                ("description", "string"),
                ("variable", "boolean"),
                ("freq", "string"),
                ("interval", "integer"),
                ("anchor", "string"),
                ("end_date", "string"),
                ("match_days", "integer"),
                ("amount_tolerance", "string"),
                ("bank_merchant", "string"),
                ("bank_merchant_pattern", "boolean"),
            ]),
        ),
        (
            "convert_to_installments",
            "Turn an existing expense into N monthly 0 % installments (2-60): the entry becomes cuota 1 with the cuota amount, the rest are created as planned entries. `first_date` is YYYY-MM-DD (default the entry's date). `idempotency_key` is required.",
            props(&[
                ("id", "string"),
                ("installments", "integer"),
                ("first_date", "string"),
                ("idempotency_key", "string"),
            ]),
        ),
        (
            "pay_off_installments",
            "Early payoff of an installment plan (`id` = plan id, see `installment.plan_id` on its entries): cuotas after `date` (YYYY-MM-DD) are replaced by one entry for the remaining amount (needs the `delete` scope).",
            props(&[("id", "string"), ("date", "string")]),
        ),
        (
            "delete_installment_plan",
            "Delete an installment plan and all its entries by plan id (needs the `delete` scope).",
            props(&[("id", "string")]),
        ),
        (
            "delete_entry",
            "Delete an entry by id (needs the `delete` scope).",
            props(&[("id", "string")]),
        ),
        (
            "delete_budget",
            "Delete a budget by id (needs the `delete` scope).",
            props(&[("id", "string")]),
        ),
        (
            "delete_recurring",
            "Delete a recurring rule by id (needs the `delete` scope).",
            props(&[("id", "string")]),
        ),
    ]
}

/// Input properties from (name, JSON type) pairs.
fn props(fields: &[(&str, &str)]) -> Value {
    fields
        .iter()
        .map(|(k, t)| ((*k).to_owned(), json!({"type": t})))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Scopes a tool needs, all of them: reads need `read`; writes their domain scope; deletes also `delete`.
fn scopes_of(tool: &str) -> &'static [&'static str] {
    match tool {
        "create_entry"
        | "update_entry"
        | "create_transfer"
        | "adjust_balance"
        | "review_accept"
        | "review_set_category" => &["entries:write"],
        "create_planned_entry"
        | "create_budget"
        | "update_budget"
        | "create_recurring"
        | "update_recurring" => &["budgets:write"],
        "create_account" | "update_account" => &["accounts:write"],
        "create_category" | "create_tag" => &["categories:write"],
        "delete_entry" => &["entries:write", "delete"],
        "convert_to_installments" => &["entries:write", "budgets:write"],
        "pay_off_installments" | "delete_installment_plan" => {
            &["entries:write", "budgets:write", "delete"]
        }
        "delete_budget" | "delete_recurring" => &["budgets:write", "delete"],
        "whoami" | "accounts" | "categories" | "tags" | "entries" | "entry" | "summary"
        | "graphs" | "budgets" | "planning" | "review" | "fx_rate" | "recurring_rules"
        | "bank_rule_preview" => &["read"],
        // A tool added without a line here is callable by nobody.
        _ => &["none"],
    }
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    json_response(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}
fn rpc_err(id: &Value, code: i32, message: &str) -> Response {
    json_response(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
}
fn json_response(v: Value) -> Response {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        v.to_string(),
    )
        .into_response()
}

/// The public tunnel: refused by the TCP peer, which a client cannot forge (headers and Host are
/// never consulted).
fn is_public(st: &AppState, req: &Request) -> bool {
    peer_is_public(st, req.extensions().get::<ConnectInfo<SocketAddr>>())
}

async fn is_oauth_token(st: &AppState, token: &str) -> bool {
    sqlx::query_scalar!(
        r#"SELECT grant_id IS NOT NULL AS "g!" FROM api_token WHERE token_hash = $1"#,
        auth::hash_token(token)
    )
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Also what the admin diagnostics report.
pub(crate) fn peer_is_public(st: &AppState, peer: Option<&ConnectInfo<SocketAddr>>) -> bool {
    // No peer address (never in production) is treated as public: fail closed.
    peer.map(|c| c.0.ip().to_canonical())
        .is_none_or(|p| st.proxies.tunnel_peers.iter().any(|n| n.contains(&p)))
}

pub(crate) async fn enabled(st: &AppState) -> bool {
    sqlx::query_scalar!("SELECT mcp_enabled FROM instance_setting")
        .fetch_one(&st.pool)
        .await
        .unwrap_or(false)
}

/// With `PUBLIC_URL` set the challenge points OAuth clients at the protected-resource metadata (RFC 9728).
fn unauthorized(st: &AppState) -> Response {
    let challenge = st
        .public_url
        .as_ref()
        .and_then(|u| {
            HeaderValue::from_str(&format!(
                "Bearer resource_metadata=\"{u}/.well-known/oauth-protected-resource\""
            ))
            .ok()
        })
        .unwrap_or_else(|| HeaderValue::from_static("Bearer"));
    let mut r = AppError::Unauthorized.into_response();
    r.headers_mut().insert(header::WWW_AUTHENTICATE, challenge);
    r
}

async fn handle(State(m): State<Mcp>, req: Request) -> Response {
    // The tunnel check needs no DB; then the instance switch (Administración): a failed read answers like "off".
    // The tunnel is closed unless OAuth is on; with it, only OAuth-issued tokens pass (checked after auth).
    let public = is_public(&m.st, &req);
    if (public && m.st.public_url.is_none()) || !enabled(&m.st).await {
        return StatusCode::NOT_FOUND.into_response();
    }
    if req.method() != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    // MCP spec: check Origin (DNS rebinding). Like session::same_origin, but case-insensitive and default-port tolerant.
    let h = req.headers();
    let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if let Some(o) = origin {
        let host = h.get(header::HOST).and_then(|v| v.to_str().ok());
        let norm = |s: &str, scheme: &str| {
            let s = s.to_ascii_lowercase();
            let port = if scheme == "https" { ":443" } else { ":80" };
            s.strip_suffix(port).map(str::to_owned).unwrap_or(s)
        };
        let o = o.split_once("://").map(|(sc, a)| norm(a, sc));
        let scheme = if o.is_some() && origin.is_some_and(|x| x.starts_with("https")) {
            "https"
        } else {
            "http"
        };
        if host.map(|h| norm(h, scheme)) != o {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let ip = crate::audit::ClientIp::from_headers(
        req.headers(),
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>(),
        &m.st,
    );
    let Some(token) = bearer(req.headers()) else {
        return unauthorized(&m.st);
    };
    let user = match tokens::authenticate(&m.st, &token).await {
        Ok(u) => u,
        Err(AppError::Unauthorized) => return unauthorized(&m.st),
        Err(e) => return e.into_response(),
    };
    // Anything else over the tunnel answers 404, like the closed tunnel, so a stolen API token learns nothing.
    if public && !is_oauth_token(&m.st, &token).await {
        return StatusCode::NOT_FOUND.into_response();
    }
    let key = hex::encode(&auth::hash_token(&token)[..8]);
    if !m.st.rate_allowed(user.id, &format!("mcp:{key}"), RATE) {
        return AppError::TooManyAttempts.into_response();
    }
    let Ok(body) = to_bytes(req.into_body(), 1 << 20).await else {
        return rpc_err(&Value::Null, -32700, "parse error");
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return rpc_err(&Value::Null, -32700, "parse error");
    };
    let Some(method) = msg["method"].as_str() else {
        return rpc_err(&Value::Null, -32600, "invalid request");
    };
    let Some(id) = msg.get("id") else {
        // Notification (e.g. notifications/initialized): nothing to answer.
        return StatusCode::ACCEPTED.into_response();
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return rpc_err(&Value::Null, -32600, "invalid request");
    }
    let can = |tool: &str| {
        scopes_of(tool)
            .iter()
            .all(|n| user.scopes.iter().any(|s| s == n))
    };
    match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"]
                .as_str()
                .unwrap_or_default();
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[0]);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "coincraft", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => {
            let list: Vec<Value> = tools()
                .into_iter()
                .filter(|(n, ..)| can(n))
                .map(|(name, description, p)| {
                    json!({"name": name, "description": description,
                           "inputSchema": {"type": "object", "properties": p, "required": required_of(name), "additionalProperties": false}})
                })
                .collect();
            rpc_ok(id, json!({"tools": list}))
        }
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or_default();
            let Some((_, _, schema)) = tools().into_iter().find(|(n, ..)| *n == name) else {
                return rpc_err(id, -32602, "unknown tool");
            };
            let args = msg["params"]
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let out = if can(name) {
                call_tool(&m, &user, &token, name, &schema, &args).await
            } else {
                Err(bad("forbidden"))
            };
            // A write (any tool that needs more than `read`) leaves a trace: the tool and the row it touched.
            if let Ok(v) = &out
                && scopes_of(name) != ["read"]
            {
                let row = v["id"].as_str().or(args["id"].as_str());
                crate::audit::record_after(
                    &m.st,
                    crate::audit::Event::new(crate::audit::Kind::McpWrite)
                        .by(user.id)
                        .ip(ip)
                        .detail(json!({ "tool": name, "id": row })),
                )
                .await;
            }
            let (text, is_error) = match out {
                Ok(v) => (v, false),
                Err(ToolErr(v)) => (v, true),
            };
            rpc_ok(
                id,
                json!({"content": [{"type": "text", "text": text.to_string()}], "isError": is_error}),
            )
        }
        _ => rpc_err(id, -32601, "method not found"),
    }
}

/// Query string from the arguments named in `only`; an argument outside the tool's schema is refused.
fn query(args: &Value, schema: &Value, only: &[&str]) -> Result<String, ToolErr> {
    let obj = args.as_object().ok_or(bad("bad_request"))?;
    let allowed = schema.as_object().ok_or(bad("internal"))?;
    let mut u = reqwest::Url::parse("http://x/").map_err(|_| bad("internal"))?;
    for (k, v) in obj {
        if !allowed.contains_key(k) {
            return Err(bad("bad_request"));
        }
        if !only.contains(&k.as_str()) {
            continue;
        }
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => v.to_string(),
            _ => return Err(bad("bad_request")),
        };
        u.query_pairs_mut().append_pair(k, &s);
    }
    Ok(u.query().unwrap_or_default().to_owned())
}

fn uuid_arg(args: &Value, k: &str) -> Result<Uuid, ToolErr> {
    args[k]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or(bad("bad_request"))
}

/// Active rows of the token's user named `s` (case-insensitive) as (id, kind; empty for tags),
/// restricted to `kind` for categories. Direct query inside `as_user` (RLS).
async fn named(
    m: &Mcp,
    u: &AuthUser,
    s: &str,
    is_tag: bool,
    kind: Option<&str>,
) -> Result<Vec<(Uuid, String)>, ToolErr> {
    let mut tx = as_user(&m.st.pool, u.id).await?;
    let rows = if is_tag {
        sqlx::query!(
            r#"SELECT id, '' AS "kind!" FROM tag WHERE owner_id = pw_uid() AND NOT archived AND lower(name) = lower($1)"#,
            s
        )
        .fetch_all(&mut *tx)
        .await
        .map(|r| r.into_iter().map(|r| (r.id, r.kind)).collect())
    } else {
        sqlx::query!(
            "SELECT id, kind FROM category WHERE owner_id = pw_uid() AND NOT archived AND lower(name) = lower($1)
             AND ($2::text IS NULL OR kind = $2) ORDER BY kind",
            s,
            kind
        )
        .fetch_all(&mut *tx)
        .await
        .map(|r| r.into_iter().map(|r| (r.id, r.kind)).collect())
    };
    Ok(rows.map_err(AppError::from)?)
}

fn ambiguous(s: &str, rows: &[(Uuid, String)]) -> ToolErr {
    let kinds: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    ToolErr(json!({
        "code": "ambiguous_name",
        "message": format!("'{s}' matches several categories (kinds: {}); retry with `kind` or the id", kinds.join(", ")),
    }))
}

/// Replaces category and tag names in the arguments by ids. A value that parses as a uuid is an id
/// and costs no lookup; otherwise the trimmed name must match exactly one active row of the token's
/// user, case-insensitively. A category name shared by several kinds is picked by the call's `kind`,
/// else (update_entry, review_set_category) by the entry's own kind. The `entries` filters are left
/// alone: they match every row of that name (see `ids_named`). Needs no `read` scope.
async fn resolve_names(
    m: &Mcp,
    u: &AuthUser,
    tool: &str,
    schema: &Value,
    args: &Value,
) -> Result<Value, ToolErr> {
    let mut out = args.clone();
    let Some(o) = out.as_object_mut() else {
        return Ok(out);
    };
    if tool == "entries" {
        return Ok(out);
    }
    let mut kind = args["kind"]
        .as_str()
        .filter(|k| ["expense", "income"].contains(k))
        .map(str::to_owned);
    if let (None, true, Some(id)) = (
        &kind,
        ["update_entry", "review_set_category"].contains(&tool),
        args["id"].as_str().and_then(|s| s.parse::<Uuid>().ok()),
    ) {
        let mut tx = as_user(&m.st.pool, u.id).await?;
        kind = sqlx::query_scalar!("SELECT kind FROM entry WHERE id = $1", id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::from)?;
    }
    for (field, is_tag) in [
        ("category_id", false),
        ("category", false),
        ("tag", true),
        ("tag_ids", true),
    ] {
        if schema.get(field).is_none() {
            continue;
        }
        let names: Vec<&Value> = match o.get(field) {
            Some(Value::Array(a)) => a.iter().collect(),
            Some(v @ Value::String(_)) => vec![v],
            _ => continue,
        };
        let mut done = Vec::new();
        for v in names {
            let s = v.as_str().ok_or(bad("bad_request"))?.trim();
            if s.parse::<Uuid>().is_ok() {
                done.push(json!(s));
                continue;
            }
            let rows = named(m, u, s, is_tag, kind.as_deref()).await?;
            done.push(match &rows[..] {
                [(id, _)] => json!(id),
                [] => return Err(bad("not_found")),
                _ => return Err(ambiguous(s, &rows)),
            });
        }
        let r = if o[field].is_array() {
            Value::Array(done)
        } else {
            done.remove(0)
        };
        o.insert(field.into(), r);
    }
    Ok(out)
}

/// A read filter: an id, or every active category/tag of that name whatever its kind.
async fn ids_named(m: &Mcp, u: &AuthUser, v: &Value, is_tag: bool) -> Result<Vec<String>, ToolErr> {
    let s = v.as_str().ok_or(bad("bad_request"))?.trim();
    if s.parse::<Uuid>().is_ok() {
        return Ok(vec![s.to_lowercase()]);
    }
    let rows = named(m, u, s, is_tag, None).await?;
    if rows.is_empty() {
        return Err(bad("not_found"));
    }
    Ok(rows.into_iter().map(|r| r.0.to_string()).collect())
}

/// A write: the arguments minus `id` as the JSON body of the existing route, called in-process.
fn body(args: &Value, schema: &Value) -> Result<Value, ToolErr> {
    query(args, schema, &[])?;
    let mut b = args.as_object().cloned().ok_or(bad("bad_request"))?;
    b.remove("id");
    Ok(Value::Object(b))
}

/// Calls a write route with the token's own bearer plus the `McpCall` extension (scopes were checked
/// here; the extension also carries the `mcp:<token name>` source). Clients cannot set extensions.
async fn send(
    m: &Mcp,
    token: &str,
    u: &AuthUser,
    method: Method,
    path: &str,
    b: Option<Value>,
) -> Result<Value, ToolErr> {
    let name = sqlx::query_scalar!(
        "SELECT name FROM api_token WHERE token_hash = $1",
        auth::hash_token(token)
    )
    .fetch_optional(&m.st.pool)
    .await
    .map_err(AppError::from)?
    .ok_or(bad("forbidden"))?;
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(b.map(|b| b.to_string()).unwrap_or_default()))
        .map_err(|_| bad("internal"))?;
    req.extensions_mut().insert(McpCall {
        user: u.clone(),
        source: format!("mcp:{name}"),
    });
    let res = m
        .api
        .clone()
        .oneshot(req)
        .await
        .map_err(|_| bad("internal"))?;
    let ok = res.status().is_success();
    let bytes = to_bytes(res.into_body(), 16 << 20)
        .await
        .map_err(|_| bad("internal"))?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad("internal"))?;
    if ok {
        Ok(v)
    } else {
        Err(ToolErr(json!({"code": v["code"]})))
    }
}

async fn api_get(m: &Mcp, token: &str, path: &str, q: &str) -> Result<Value, ToolErr> {
    let uri = if q.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{q}")
    };
    let req = Request::get(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .map_err(|_| bad("internal"))?;
    let res = m
        .api
        .clone()
        .oneshot(req)
        .await
        .map_err(|_| bad("internal"))?;
    let ok = res.status().is_success();
    let bytes = to_bytes(res.into_body(), 16 << 20)
        .await
        .map_err(|_| bad("internal"))?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad("internal"))?;
    if ok {
        Ok(v)
    } else {
        Err(ToolErr(json!({"code": v["code"]})))
    }
}

async fn call_tool(
    m: &Mcp,
    u: &AuthUser,
    token: &str,
    name: &str,
    schema: &Value,
    args: &Value,
) -> Result<Value, ToolErr> {
    let args = &resolve_names(m, u, name, schema, args).await?;
    let all: Vec<&str> = schema
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    match name {
        "whoami" => {
            query(args, schema, &[])?;
            let me = api_get(m, token, "/me", "").await?;
            Ok(json!({
                "email": me["email"], "timezone": me["timezone"], "main_currency": me["main_currency"],
                "language": me["language"], "scopes": u.scopes,
            }))
        }
        "accounts" | "categories" | "tags" | "summary" | "graphs" | "planning" => {
            api_get(m, token, &format!("/{name}"), &query(args, schema, &all)?).await
        }
        "recurring_rules" => {
            query(args, schema, &[])?;
            api_get(m, token, "/rules", "").await
        }
        "bank_rule_preview" => {
            let pattern = args["pattern"].as_str().ok_or_else(|| bad("bad_request"))?;
            let out =
                crate::routes::bank_import::preview_pattern(&m.st, u.id, &u.timezone, pattern)
                    .await
                    .map_err(|e| match e {
                        AppError::Validation(c) => bad(c),
                        _ => bad("internal"),
                    })?;
            serde_json::to_value(out).map_err(|_| bad("internal"))
        }
        "budgets" => {
            let q = query(args, schema, &["month"])?;
            let path = match args.get("id") {
                Some(_) => format!("/budgets/{}", uuid_arg(args, "id")?),
                None => "/budgets".into(),
            };
            api_get(m, token, &path, &q).await
        }
        "entries" => {
            let q = query(args, schema, &["month", "from", "to", "exclude", "account"])?;
            let list = api_get(m, token, "/entries", &q).await?;
            let str_arg = |k: &str| match args.get(k) {
                None => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.as_str())),
                Some(_) => Err(bad("bad_request")),
            };
            let text = str_arg("text")?.map(str::to_lowercase);
            let kind = str_arg("kind")?;
            let cat = match args.get("category") {
                Some(v) => Some(ids_named(m, u, v, false).await?),
                None => None,
            };
            let tag = match args.get("tag") {
                Some(v) => Some(ids_named(m, u, v, true).await?),
                None => None,
            };
            let mut v: Vec<Value> = list.as_array().cloned().unwrap_or_default();
            v.retain(|e| {
                kind.is_none_or(|k| e["kind"] == k)
                    && cat
                        .as_ref()
                        .is_none_or(|c| c.iter().any(|c| e["category"]["id"] == c.as_str()))
                    && tag.as_ref().is_none_or(|t| {
                        e["tags"].as_array().is_some_and(|a| {
                            a.iter().any(|x| t.iter().any(|t| x["id"] == t.as_str()))
                        })
                    })
                    && text.as_deref().is_none_or(|t| {
                        e["description"]
                            .as_str()
                            .is_some_and(|d| d.to_lowercase().contains(t))
                    })
            });
            v.reverse();
            let n = |k: &str, d: usize| args[k].as_u64().map_or(d, |n| n as usize);
            let (limit, offset) = (n("limit", 50).min(200), n("offset", 0));
            let total = v.len();
            let items: Vec<Value> = v.into_iter().skip(offset).take(limit).collect();
            Ok(json!({"total": total, "offset": offset, "items": items}))
        }
        "entry" => {
            query(args, schema, &["id"])?;
            let f = Filter {
                ids: Some(vec![uuid_arg(args, "id")?]),
                ..Filter::default()
            };
            let mut tx = as_user(&m.st.pool, u.id).await?;
            let v = sharing::entries_where(&mut tx, &f).await?;
            tx.commit().await.map_err(AppError::from)?;
            let e = v.into_iter().next().ok_or(AppError::NotFound)?;
            serde_json::to_value(EntryOut::new(e, &u.timezone, OffsetDateTime::now_utc()))
                .map_err(|_| bad("internal"))
        }
        "review" => {
            query(args, schema, &[])?;
            let tab = serde_json::from_value(args.get("tab").cloned().unwrap_or(json!("pending")))
                .map_err(|_| bad("bad_request"))?;
            let items = bank_import::review_items(&m.st, u, tab).await?;
            let mut v = serde_json::to_value(items).map_err(|_| bad("internal"))?;
            strip_excerpts(&mut v);
            Ok(v)
        }
        "fx_rate" => {
            query(args, schema, &[])?;
            let cur = args["currency"]
                .as_str()
                .filter(|c| *c == "USD" || crate::fx::REFERENCE.iter().any(|r| r.0 == *c))
                .ok_or(bad("bad_request"))?;
            let day = match args["date"].as_str() {
                Some(d) => crate::dates::parse_iso(d).ok_or(bad("invalid_date"))?,
                None => crate::fx::cr_today(),
            };
            let at = state::local_midnight(day, "America/Costa_Rica").ok_or(bad("invalid_date"))?;
            let mut tx = as_user(&m.st.pool, u.id).await?;
            let rates = sharing::load_rates_for(&mut tx, day, day, &[cur]).await?;
            tx.commit().await.map_err(AppError::from)?;
            let (hi, lo) = sharing::rate_on(&rates, cur, "CRC", at).ok_or(AppError::NotFound)?;
            Ok(json!({"currency": cur, "date": day.to_string(),
                      "to_crc": hi.normalize().to_string(), "from_crc": lo.normalize().to_string()}))
        }
        "create_entry"
        | "create_planned_entry"
        | "create_transfer"
        | "create_budget"
        | "create_account"
        | "create_recurring" => {
            let path = match name {
                "create_account" => "/accounts",
                "create_transfer" => "/transfers",
                "create_budget" => "/budgets",
                "create_recurring" => "/rules",
                _ => "/entries",
            };
            if !args["idempotency_key"].is_string() {
                return Err(bad("invalid_idempotency_key"));
            }
            if name == "create_planned_entry" {
                let at = args["occurred_at"].as_str().ok_or(bad("bad_request"))?;
                let at = parse_time(at, &u.timezone)?;
                if at <= OffsetDateTime::now_utc() {
                    return Err(bad("not_future"));
                }
            }
            send(m, token, u, Method::POST, path, Some(body(args, schema)?)).await
        }
        "create_category" | "create_tag" => {
            let path = if name == "create_tag" {
                "/tags"
            } else {
                "/categories"
            };
            send(m, token, u, Method::POST, path, Some(body(args, schema)?)).await
        }
        "adjust_balance" => {
            if !args["idempotency_key"].is_string() {
                return Err(bad("invalid_idempotency_key"));
            }
            let mut b = body(args, schema)?;
            let acc = uuid_arg(args, "account_id")?;
            b.as_object_mut().map(|o| o.remove("account_id"));
            send(
                m,
                token,
                u,
                Method::POST,
                &format!("/accounts/{acc}/adjust"),
                Some(b),
            )
            .await
        }
        "update_entry" | "review_accept" | "review_set_category" => {
            let id = uuid_arg(args, "id")?;
            let b = match name {
                "review_accept" => {
                    query(args, schema, &[])?;
                    json!({"review_state": "none"})
                }
                _ => body(args, schema)?,
            };
            send(
                m,
                token,
                u,
                Method::PATCH,
                &format!("/entries/{id}"),
                Some(b),
            )
            .await
        }
        "convert_to_installments" | "pay_off_installments" => {
            let id = uuid_arg(args, "id")?;
            let path = if name == "pay_off_installments" {
                format!("/installment-plans/{id}/payoff")
            } else {
                if !args["idempotency_key"].is_string() {
                    return Err(bad("invalid_idempotency_key"));
                }
                format!("/entries/{id}/installments")
            };
            send(m, token, u, Method::POST, &path, Some(body(args, schema)?)).await
        }
        "delete_installment_plan" => {
            query(args, schema, &[])?;
            let id = uuid_arg(args, "id")?;
            send(
                m,
                token,
                u,
                Method::DELETE,
                &format!("/installment-plans/{id}"),
                None,
            )
            .await
        }
        "update_budget" | "update_account" => {
            let id = uuid_arg(args, "id")?;
            let base = if name == "update_account" {
                "accounts"
            } else {
                "budgets"
            };
            send(
                m,
                token,
                u,
                Method::PATCH,
                &format!("/{base}/{id}"),
                Some(body(args, schema)?),
            )
            .await
        }
        "update_recurring" => {
            let id = uuid_arg(args, "id")?;
            send(
                m,
                token,
                u,
                Method::PATCH,
                &format!("/rules/{id}"),
                Some(body(args, schema)?),
            )
            .await
        }
        "delete_entry" | "delete_budget" | "delete_recurring" => {
            query(args, schema, &[])?;
            let base = match name {
                "delete_entry" => "/entries",
                "delete_budget" => "/budgets",
                _ => "/rules",
            };
            send(
                m,
                token,
                u,
                Method::DELETE,
                &format!("{base}/{}", uuid_arg(args, "id")?),
                None,
            )
            .await
        }
        _ => Err(bad("not_found")),
    }
}

/// Raw mail text never leaves through MCP.
fn strip_excerpts(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.remove("excerpt");
            o.values_mut().for_each(strip_excerpts);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_excerpts),
        _ => {}
    }
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
