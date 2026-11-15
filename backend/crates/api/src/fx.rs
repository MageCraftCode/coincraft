//! USD/CRC and EUR/CRC rates from the admin-configured source (BCCR preset, any JSON API, or manual only):
//! an SSRF-guarded HTTP client, the parsers, the fetch job and its bookkeeping in `job`.
use crate::{AppState, error::AppError};
use chrono::{Days, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};
use zeroize::Zeroizing;

pub const BCCR_URL: &str = "https://apim.bccr.fi.cr/SDDE/api/Bccr.Ge.SDDE.Publico.Indicadores.API";
pub const BCCR_BUY: &str = "317";
pub const BCCR_SELL: &str = "318";
/// BCCR currency indicators kept as CRC-per-unit reference rates: (currency, indicator, quoted as
/// USD per unit). Anything else is units per USD. 329 (DEG) is deliberately absent.
/// EUR is the one that also feeds conversions (it preempts Hacienda).
pub const REFERENCE: &[(&str, &str, bool)] = &[
    ("EUR", "333", true),
    ("GBP", "330", true),
    ("JPY", "325", false),
    ("CHF", "326", false),
    ("CAD", "328", false),
    ("MXN", "332", false),
    ("SEK", "335", false),
    ("KRW", "337", false),
    ("GTQ", "338", false),
    ("HNL", "339", false),
    ("NIO", "340", false),
    ("DKK", "342", false),
    ("NOK", "343", false),
    ("ARS", "344", false),
    ("COP", "345", false),
    ("BRL", "346", false),
];

/// CRC per unit from the USD/CRC rate and the indicator value `v` (> 0, parse_bccr guarantees it).
fn cross(usd: Decimal, v: Decimal, usd_per_unit: bool) -> Decimal {
    if usd_per_unit { usd * v } else { usd / v }.round_dp(4)
}

pub const HACIENDA_URL: &str = "https://api.hacienda.go.cr/indicadores/tc/euro";
pub const HACIENDA_URL_ENV: &str = "COINCRAFT_FX_HACIENDA_URL";

const MAX_BODY: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
/// Days fetched back from today, so a few missed runs fill themselves in.
const WINDOW_DAYS: u64 = 7;

/// Unit variants only: `job.last_error` stores `name()`, never upstream text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxError {
    /// The source needs the `fx_token` secret and there is none.
    NoToken,
    /// 401/403 from upstream; the job pauses until the admin replaces the token or source.
    Unauthorized,
    /// BCCR answered `estado: false`.
    Rejected,
    /// Network error, timeout, non-2xx, redirect, body over 1 MiB, or a shape we cannot read.
    Unavailable,
    /// The URL is not https or resolves to an internal address.
    Blocked,
    Internal,
}

impl FxError {
    pub fn name(self) -> &'static str {
        match self {
            FxError::NoToken => "NoToken",
            FxError::Unauthorized => "Unauthorized",
            FxError::Rejected => "Rejected",
            FxError::Unavailable => "Unavailable",
            FxError::Blocked => "Blocked",
            FxError::Internal => "Internal",
        }
    }
}

impl From<AppError> for FxError {
    fn from(_: AppError) -> Self {
        FxError::Internal
    }
}

impl From<sqlx::Error> for FxError {
    fn from(e: sqlx::Error) -> Self {
        AppError::from(e).into()
    }
}

impl From<FxError> for AppError {
    fn from(e: FxError) -> Self {
        match e {
            FxError::NoToken => AppError::Conflict("fx_token_missing"),
            FxError::Unauthorized => AppError::Conflict("fx_token_rejected"),
            FxError::Rejected | FxError::Unavailable => AppError::BadGateway("fx_unavailable"),
            FxError::Blocked => AppError::Validation("fx_source_blocked"),
            FxError::Internal => AppError::Internal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FxSource {
    Bccr {
        url: String,
    },
    Json {
        /// With `{from}` and `{to}`, filled in `date_format`.
        url: String,
        date_format: String,
        auth: Auth,
        auth_header: Option<String>,
        items_path: String,
        date_field: String,
        buy_field: String,
        sell_field: Option<String>,
    },
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    None,
    Bearer,
    Header,
}

impl Auth {
    fn as_str(self) -> &'static str {
        match self {
            Auth::None => "none",
            Auth::Bearer => "bearer",
            Auth::Header => "header",
        }
    }
}

impl FxSource {
    /// 400 `invalid_fx_source` unless every field is in shape (URL rules in `url_ok`).
    pub fn validate(&self, allow_private: bool) -> Result<(), AppError> {
        let ok = match self {
            FxSource::Manual => true,
            FxSource::Bccr { url } => url_ok(url, allow_private),
            FxSource::Json {
                url,
                date_format,
                auth,
                auth_header,
                items_path,
                date_field,
                buy_field,
                sell_field,
            } => {
                let d = NaiveDate::MIN;
                url.contains("{from}")
                    && url.contains("{to}")
                    && url.len() <= 500
                    && date_format_ok(date_format)
                    && fill(url, d, d, date_format).is_some_and(|u| url_ok(&u, allow_private))
                    && (*auth != Auth::Header || auth_header.as_deref().is_some_and(header_ok))
                    && [items_path, date_field, buy_field]
                        .into_iter()
                        .chain(sell_field)
                        .all(|p| path_ok(p))
            }
        };
        ok.then_some(())
            .ok_or(AppError::Validation("invalid_fx_source"))
    }

    fn needs_token(&self) -> bool {
        match self {
            FxSource::Bccr { .. } => true,
            FxSource::Json { auth, .. } => *auth != Auth::None,
            FxSource::Manual => false,
        }
    }
}

/// ≤ 500 chars, https (http too with `allow_private`), a host, no userinfo.
pub(crate) fn url_ok(s: &str, allow_private: bool) -> bool {
    s.len() <= 500
        && reqwest::Url::parse(s).is_ok_and(|u| {
            (u.scheme() == "https" || (allow_private && u.scheme() == "http"))
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        })
}

/// Only literals and date items (year, month, day, weekday, ordinal, week): a bare date
/// cannot format time or zone items.
fn date_format_ok(f: &str) -> bool {
    use chrono::format::{Fixed as F, Item, Numeric as N, StrftimeItems};
    !f.is_empty()
        && f.chars().count() <= 20
        && StrftimeItems::new(f).all(|i| match i {
            Item::Literal(_) | Item::OwnedLiteral(_) | Item::Space(_) | Item::OwnedSpace(_) => true,
            Item::Numeric(n, _) => matches!(
                n,
                N::Year
                    | N::YearDiv100
                    | N::YearMod100
                    | N::IsoYear
                    | N::IsoYearDiv100
                    | N::IsoYearMod100
                    | N::Month
                    | N::Day
                    | N::WeekFromSun
                    | N::WeekFromMon
                    | N::IsoWeek
                    | N::NumDaysFromSun
                    | N::WeekdayFromMon
                    | N::Ordinal
            ),
            Item::Fixed(x) => matches!(
                x,
                F::ShortMonthName | F::LongMonthName | F::ShortWeekdayName | F::LongWeekdayName
            ),
            _ => false,
        })
}

/// A plain header name that is not hop-by-hop, framing, routing or a credential header
/// (Bearer auth is its own mode).
fn header_ok(h: &str) -> bool {
    const DENY: [&str; 10] = [
        "host",
        "cookie",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
        "te",
        "trailer",
        "keep-alive",
        "authorization",
    ];
    (1..=64).contains(&h.len())
        && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !DENY.iter().any(|x| h.eq_ignore_ascii_case(x))
        && !h.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("proxy-"))
}

fn path_ok(p: &str) -> bool {
    p.len() <= 200
        && p.split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// `{from}`/`{to}` formatted with `f` and percent-encoded (all but unreserved bytes), so a
/// date can never change the URL's structure. `None` if `f` cannot format a date.
fn fill(url: &str, from: NaiveDate, to: NaiveDate, f: &str) -> Option<String> {
    use std::fmt::Write;
    let enc = |d: NaiveDate| -> Option<String> {
        let mut s = String::new();
        // write! reports an unformattable item as fmt::Error; to_string would panic.
        write!(s, "{}", d.format(f)).ok()?;
        Some(s.bytes().fold(String::new(), |mut o, b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                o.push(b as char);
            } else {
                let _ = write!(o, "%{b:02X}");
            }
            o
        }))
    };
    Some(
        url.replace("{from}", &enc(from)?)
            .replace("{to}", &enc(to)?),
    )
}

pub async fn load_source(pool: &sqlx::PgPool) -> Result<FxSource, AppError> {
    let r = sqlx::query!(
        "SELECT kind, url, date_format, auth, auth_header, items_path, date_field, buy_field, sell_field FROM fx_source"
    )
    .fetch_one(pool)
    .await?;
    let need = |v: Option<String>| v.ok_or(AppError::Internal);
    Ok(match r.kind.as_str() {
        "bccr" => FxSource::Bccr { url: need(r.url)? },
        "json" => FxSource::Json {
            url: need(r.url)?,
            date_format: need(r.date_format)?,
            auth: match r.auth.as_str() {
                "none" => Auth::None,
                "header" => Auth::Header,
                _ => Auth::Bearer,
            },
            auth_header: r.auth_header,
            items_path: need(r.items_path)?,
            date_field: need(r.date_field)?,
            buy_field: need(r.buy_field)?,
            sell_field: r.sell_field,
        },
        _ => FxSource::Manual,
    })
}

/// Saves a validated source and unpauses the job (a new source deserves a new try).
pub async fn save_source(st: &AppState, src: &FxSource) -> Result<(), AppError> {
    src.validate(st.fx_allow_private)?;
    let none = || None::<String>;
    let (kind, url, df, auth, ah, ip, dfl, bf, sf) = match src.clone() {
        FxSource::Bccr { url } => (
            "bccr",
            Some(url),
            none(),
            "bearer",
            none(),
            none(),
            none(),
            none(),
            none(),
        ),
        FxSource::Json {
            url,
            date_format,
            auth,
            auth_header,
            items_path,
            date_field,
            buy_field,
            sell_field,
        } => (
            "json",
            Some(url),
            Some(date_format),
            auth.as_str(),
            auth_header,
            Some(items_path),
            Some(date_field),
            Some(buy_field),
            sell_field,
        ),
        FxSource::Manual => (
            "manual",
            none(),
            none(),
            "bearer",
            none(),
            none(),
            none(),
            none(),
            none(),
        ),
    };
    let mut tx = st.pool.begin().await?;
    sqlx::query!(
        "UPDATE fx_source SET kind = $1, url = $2, date_format = $3, auth = $4, auth_header = $5,
                items_path = $6, date_field = $7, buy_field = $8, sell_field = $9, updated_at = now()",
        kind,
        url,
        df,
        auth,
        ah,
        ip,
        dfl,
        bf,
        sf
    )
    .execute(&mut *tx)
    .await?;
    unpause(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn unpause(conn: &mut sqlx::PgConnection) -> Result<(), AppError> {
    sqlx::query!("UPDATE job SET paused = false WHERE kind = 'fx'")
        .execute(conn)
        .await?;
    Ok(())
}

/// A JSON number (from its text, so no float rounding) or numeric string; rounded to 8 dp;
/// must be > 0 and fit NUMERIC(19,8).
fn rate(v: &Value) -> Option<Decimal> {
    let s = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return None,
    };
    let d = s
        .parse::<Decimal>()
        .or_else(|_| Decimal::from_scientific(&s))
        .ok()?
        .round_dp_with_strategy(8, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    (d > Decimal::ZERO && d < Decimal::from(100_000_000_000_i64)).then_some(d)
}

/// `fmt` if given, else RFC 3339 (its own local date), else a leading `YYYY-MM-DD`.
fn day(s: &str, fmt: Option<&str>) -> Option<NaiveDate> {
    fmt.and_then(|f| NaiveDate::parse_from_str(s, f).ok())
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|d| d.date_naive())
        })
        .or_else(|| NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok())
}

fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |v, k| v.get(k))
}

/// BCCR SDDE `{estado, mensaje, datos:[{series:[{fecha, valorDatoPorPeriodo}]}]}`.
/// `mensaje` is never read: it is upstream text and could echo anything.
pub fn parse_bccr(body: &[u8]) -> Result<Vec<(NaiveDate, Decimal)>, FxError> {
    use FxError::Unavailable;
    let v: Value = serde_json::from_slice(body).map_err(|_| Unavailable)?;
    match v.get("estado") {
        Some(Value::Bool(true)) => {}
        Some(Value::Bool(false)) => return Err(FxError::Rejected),
        _ => return Err(Unavailable),
    }
    let mut out = Vec::new();
    for d in v["datos"].as_array().ok_or(Unavailable)? {
        for s in d["series"].as_array().ok_or(Unavailable)? {
            let when = s["fecha"].as_str().and_then(|f| day(f, None));
            out.push((
                when.ok_or(Unavailable)?,
                rate(&s["valorDatoPorPeriodo"]).ok_or(Unavailable)?,
            ));
        }
    }
    Ok(out)
}

/// One `fx-probe` line body: indicator name (control characters dropped, it is upstream text
/// printed to a terminal) and the last point of the series.
pub type Probed = (Option<String>, Option<(NaiveDate, Decimal)>);

pub fn parse_probe(body: &[u8]) -> Result<Probed, FxError> {
    let last = parse_bccr(body)?.into_iter().max_by_key(|p| p.0);
    let v: Value = serde_json::from_slice(body).map_err(|_| FxError::Unavailable)?;
    let name = v["datos"][0]["nombreIndicador"]
        .as_str()
        .map(|n| n.chars().filter(|c| !c.is_control()).collect());
    Ok((name, last))
}

/// Looks up BCCR indicator `code` over the last week with the stored token; the line carries
/// no token. `code` must be digits only (it goes into the URL path).
pub async fn probe(st: &AppState, code: &str, today: NaiveDate) -> Result<String, FxError> {
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(FxError::Blocked);
    }
    let token = crate::secrets::get(st, None, "fx_token")
        .await?
        .ok_or(FxError::NoToken)?;
    let bearer = Zeroizing::new([b"Bearer ".as_slice(), &token].concat());
    let from = today - Days::new(WINDOW_DAYS);
    let u = format!(
        "{BCCR_URL}/indicadoresEconomicos/{code}/series?fechaInicio={}&fechaFin={}&idioma=ES",
        from.format("%Y/%m/%d"),
        today.format("%Y/%m/%d")
    );
    let body = guarded_get(st, &u, Some(("Authorization", bearer.as_slice()))).await?;
    let (name, last) = parse_probe(&body)?;
    let last = last.map_or("no data".into(), |(d, v)| format!("{d} {v}"));
    Ok(format!(
        "{code}\t{}\t{last}",
        name.as_deref().unwrap_or("-")
    ))
}

/// Hacienda `{fecha, dolares, colones}`: CRC per EUR is `colones`, one reference value for buy and sell.
pub fn parse_hacienda(body: &[u8]) -> Result<(NaiveDate, Decimal), FxError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| FxError::Unavailable)?;
    let when = v["fecha"].as_str().and_then(|f| day(f, None));
    when.zip(rate(&v["colones"])).ok_or(FxError::Unavailable)
}

/// `(day, buy, sell)` from a `json` source's response; sell = buy without `sell_field`.
pub fn parse_json(
    body: &[u8],
    src: &FxSource,
) -> Result<Vec<(NaiveDate, Decimal, Decimal)>, FxError> {
    use FxError::Unavailable;
    let FxSource::Json {
        date_format,
        items_path,
        date_field,
        buy_field,
        sell_field,
        ..
    } = src
    else {
        return Err(FxError::Internal);
    };
    let v: Value = serde_json::from_slice(body).map_err(|_| Unavailable)?;
    let items = at(&v, items_path)
        .and_then(Value::as_array)
        .ok_or(Unavailable)?;
    items
        .iter()
        .map(|it| {
            let when = at(it, date_field)
                .and_then(Value::as_str)
                .and_then(|s| day(s, Some(date_format)))
                .ok_or(Unavailable)?;
            let buy = at(it, buy_field).and_then(rate).ok_or(Unavailable)?;
            let sell = match sell_field {
                Some(f) => at(it, f).and_then(rate).ok_or(Unavailable)?,
                None => buy,
            };
            Ok((when, buy, sell))
        })
        .collect()
}

/// v4: loopback, private, link-local, CGNAT, this-net, multicast, reserved/broadcast,
/// benchmarking 198.18/15, IETF 192.0.0/24, documentation nets. v6: v4-mapped/compat forms
/// of those, loopback, unspecified, multicast, ULA, link- and site-local, and every
/// translation/tunnel prefix that can reach v4 (NAT64, 6to4, Teredo), refused outright.
pub(crate) fn internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_multicast()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || matches!(
                    [o[0], o[1], o[2]],
                    [192, 0, 0] | [192, 0, 2] | [198, 51, 100] | [203, 0, 113]
                )
        }
        // to_ipv4 covers ::ffff:a.b.c.d and ::a.b.c.d (so :: and ::1 land in 0/8).
        IpAddr::V6(v) => match v.to_ipv4() {
            Some(m) => internal(IpAddr::V4(m)),
            None => {
                let s = v.segments();
                v.is_multicast()
                    || (s[0] & 0xfe00) == 0xfc00
                    || (s[0] & 0xffc0) == 0xfe80
                    || (s[0] & 0xffc0) == 0xfec0
                    || s[0] == 0x2002
                    || (s[0] == 0x2001 && s[1] == 0)
                    || (s[0] == 0x64 && s[1] == 0xff9b && (s[2] == 1 || s[2..6] == [0; 4]))
            }
        },
    }
}

/// A fetched page. `body` is empty for 429.
pub struct Fetched {
    pub status: u16,
    pub link: Option<String>,
    pub retry_after: Option<String>,
    pub body: Vec<u8>,
}

/// GET with SSRF guards: https only and every resolved address public (both lifted by
/// `allow_private`), connection pinned to the checked address, no redirects, no proxy,
/// 15 s overall timeout (DNS + request + body), body ≤ 1 MiB. `auth` = (header name, full
/// header value), sent marked sensitive; nothing here logs. GET only. 2xx and 429 are `Ok`.
pub async fn guarded_fetch(
    allow_private: bool,
    url: &str,
    auth: Option<(&str, &[u8])>,
) -> Result<Fetched, FxError> {
    tokio::time::timeout(TIMEOUT, fetch_inner(allow_private, url, auth))
        .await
        .unwrap_or(Err(FxError::Unavailable))
}

/// `guarded_fetch` for the FX job: a 429 is just unavailable.
pub async fn guarded_get(
    st: &AppState,
    url: &str,
    auth: Option<(&str, &[u8])>,
) -> Result<Vec<u8>, FxError> {
    let f = guarded_fetch(st.fx_allow_private, url, auth).await?;
    if f.status == 429 {
        return Err(FxError::Unavailable);
    }
    Ok(f.body)
}

/// The SSRF guard shared by every outbound call: URL rules (`url_ok`), one DNS lookup, every
/// address public (unless `allow_private`), and a client pinned to the checked address with no
/// redirects, no proxy and a 15 s timeout.
pub(crate) async fn pinned_client(
    allow_private: bool,
    url: &str,
) -> Result<(reqwest::Client, reqwest::Url), FxError> {
    use FxError::{Blocked, Unavailable};
    let u = reqwest::Url::parse(url).map_err(|_| Blocked)?;
    if !url_ok(url, allow_private) {
        return Err(Blocked);
    }
    let port = u.port_or_known_default().ok_or(Blocked)?;
    let host = u.host_str().ok_or(Blocked)?.to_owned();
    let literal = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .ok();
    let addrs: Vec<SocketAddr> = match literal {
        Some(ip) => vec![(ip, port).into()],
        None => tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?
        .collect(),
    };
    let first = *addrs.first().ok_or(Unavailable)?;
    if !allow_private && addrs.iter().any(|a| internal(a.ip())) {
        return Err(Blocked);
    }
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .no_proxy();
    if literal.is_none() {
        b = b.resolve(&host, first);
    }
    Ok((b.build().map_err(|_| FxError::Internal)?, u))
}

async fn fetch_inner(
    allow_private: bool,
    url: &str,
    auth: Option<(&str, &[u8])>,
) -> Result<Fetched, FxError> {
    use FxError::Unavailable;
    let (client, u) = pinned_client(allow_private, url).await?;
    let mut req = client.get(u);
    if let Some((name, value)) = auth {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| FxError::Internal)?;
        // A token with control characters cannot be sent; the admin must replace it.
        let mut v =
            reqwest::header::HeaderValue::from_bytes(value).map_err(|_| FxError::Unauthorized)?;
        v.set_sensitive(true);
        req = req.header(name, v);
    }
    let mut res = req.send().await.map_err(|_| Unavailable)?;
    let status = res.status().as_u16();
    if status == 401 || status == 403 {
        return Err(FxError::Unauthorized);
    }
    let hdr = |n| {
        res.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (link, retry_after) = (hdr("link"), hdr("retry-after"));
    if status == 429 {
        return Ok(Fetched {
            status,
            link,
            retry_after,
            body: Vec::new(),
        });
    }
    if !res.status().is_success() || res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
        return Err(Unavailable);
    }
    let mut body = Vec::new();
    while let Some(c) = res.chunk().await.map_err(|_| Unavailable)? {
        if body.len() + c.len() > MAX_BODY {
            return Err(Unavailable);
        }
        body.extend_from_slice(&c);
    }
    Ok(Fetched {
        status,
        link,
        retry_after,
        body,
    })
}

/// Consecutive failed attempts (hourly ticks) before the admins are told.
const NOTIFY_AFTER_ATTEMPTS: i32 = 3;

pub fn cr_today() -> NaiveDate {
    crate::sharing::cr_date(chrono::Utc::now())
}

/// One fetch with today's Costa Rica date.
pub async fn run_once(st: &AppState) -> Result<usize, FxError> {
    run_for(st, cr_today(), None).await
}

/// Fetches `[today − 7, today]` from the active source and upserts the rows (a manual row
/// is never overwritten); `record` also writes the raw bodies there (rates only).
/// Manual source ⇒ `Ok(0)`, no request. Paused job ⇒ `Unauthorized`, no request.
pub async fn run_for(
    st: &AppState,
    today: NaiveDate,
    record: Option<&Path>,
) -> Result<usize, FxError> {
    run_from(st, today - Days::new(WINDOW_DAYS), today, record).await
}

/// `run_for` over `[from, today]`; the backfill calls it per chunk.
pub async fn run_from(
    st: &AppState,
    from: NaiveDate,
    today: NaiveDate,
    record: Option<&Path>,
) -> Result<usize, FxError> {
    let src = load_source(&st.pool).await?;
    if src == FxSource::Manual {
        return Ok(0);
    }
    let paused = sqlx::query_scalar!("SELECT paused FROM job WHERE kind = 'fx'")
        .fetch_optional(&st.pool)
        .await?;
    if paused == Some(true) {
        crate::notify::triggers::fx_failing(st, today).await;
        return Err(FxError::Unauthorized);
    }
    sqlx::query!(
        "INSERT INTO job (kind, last_run_at, attempts) VALUES ('fx', now(), 1)
         ON CONFLICT (kind) DO UPDATE SET last_run_at = now(), attempts = job.attempts + 1"
    )
    .execute(&st.pool)
    .await?;
    let r = async {
        let kind = if matches!(src, FxSource::Bccr { .. }) {
            "bccr"
        } else {
            "json"
        };
        let usd = ("USD", BCCR_BUY, BCCR_SELL);
        let rows = fetch(st, &src, from, today, record, usd).await?;
        let mut n = store(st, "USD", rows.clone(), from, today, kind).await?;
        // The other currencies are best-effort (and BCCR-only; a JSON source is one URL): a failure
        // never marks the job failing, alerts or pauses it. The USD result is what the job reports.
        let mut eur = 0;
        if matches!(src, FxSource::Bccr { .. }) {
            eur = reference(st, &src, from, today, record, &rows).await;
            n += eur;
        }
        Ok::<_, FxError>((n, eur > 0))
    }
    .await;
    match &r {
        Ok(_) => {
            sqlx::query!(
                "UPDATE job SET last_ok_at = now(), last_error = NULL, attempts = 0 WHERE kind = 'fx'"
            )
            .execute(&st.pool)
            .await?;
        }
        Err(e) => {
            let j = sqlx::query!(
                "UPDATE job SET last_error = $1, paused = paused OR $2 WHERE kind = 'fx'
                 RETURNING paused, attempts",
                e.name(),
                *e == FxError::Unauthorized
            )
            .fetch_one(&st.pool)
            .await?;
            // The hourly tick retries all day, so one transient miss stays silent.
            if j.paused || j.attempts >= NOTIFY_AFTER_ATTEMPTS {
                crate::notify::triggers::fx_failing(st, today).await;
            }
        }
    }
    match r {
        // Hacienda only fills EUR in when BCCR did not.
        Ok((n, true)) => Ok(n),
        Ok((n, false)) => Ok(n + hacienda_eur(st, today, record).await),
        Err(e) => Err(e),
    }
}

/// Hacienda EUR with its own job row (`fx_eur`): its outage never marks the USD job failing, but
/// alerts the admins like it (third miss, once per day). Returns the rows stored (0 on failure).
async fn hacienda_eur(st: &AppState, today: NaiveDate, record: Option<&Path>) -> usize {
    let Some(url) = st.fx_hacienda_url.as_deref() else {
        return 0;
    };
    let run = async {
        sqlx::query!(
            "INSERT INTO job (kind, last_run_at, attempts) VALUES ('fx_eur', now(), 1)
             ON CONFLICT (kind) DO UPDATE SET last_run_at = now(), attempts = job.attempts + 1"
        )
        .execute(&st.pool)
        .await?;
        let from = today - Days::new(WINDOW_DAYS);
        fetch_hacienda(st, url, from, today, record).await
    }
    .await;
    let (n, err) = match run {
        Ok(n) => (n, None),
        Err(e) => (0, Some(e)),
    };
    let u = sqlx::query!(
        "UPDATE job SET last_error = $1,
           last_ok_at = CASE WHEN $1::text IS NULL THEN now() ELSE last_ok_at END,
           attempts = CASE WHEN $1::text IS NULL THEN 0 ELSE attempts END
         WHERE kind = 'fx_eur' RETURNING attempts",
        err.map(FxError::name)
    )
    .fetch_optional(&st.pool)
    .await;
    match u {
        Ok(Some(j)) if err.is_some() && j.attempts >= NOTIFY_AFTER_ATTEMPTS => {
            crate::notify::triggers::fx_failing(st, today).await
        }
        Ok(_) => {}
        Err(e) => drop(AppError::from(e)),
    }
    if let Some(e) = err {
        tracing::warn!(error = e.name(), "fx EUR (Hacienda) fetch failed");
    }
    n
}

/// Hacienda's current EUR/CRC reference rate. 401/403 is just unavailable: the API has no secret,
/// so it must never pause the USD job.
async fn fetch_hacienda(
    st: &AppState,
    url: &str,
    from: NaiveDate,
    today: NaiveDate,
    record: Option<&Path>,
) -> Result<usize, FxError> {
    let body = guarded_get(st, url, None).await.map_err(|e| match e {
        FxError::Unauthorized => FxError::Unavailable,
        e => e,
    })?;
    if let Some(dir) = record {
        std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(dir.join("recorded_eur_hacienda.json"), &body))
            .map_err(|_| FxError::Internal)?;
    }
    let (day, colones) = parse_hacienda(&body)?;
    let rows = plausible_eur(st, vec![(day, colones, colones)]).await?;
    store(st, "EUR", rows, from, today, "hacienda").await
}

/// Fetches each `REFERENCE` indicator and stores CRC per unit for the days both it and USD have;
/// EUR rows far from the USD rate (a wrong indicator) are dropped. Returns the EUR rows stored.
async fn reference(
    st: &AppState,
    src: &FxSource,
    from: NaiveDate,
    today: NaiveDate,
    record: Option<&Path>,
    usd: &[(NaiveDate, Decimal, Decimal)],
) -> usize {
    let mut eur = 0;
    for &(cur, code, per_unit) in REFERENCE {
        let r = async {
            let series = fetch_indicator(st, src, from, today, record, code).await?;
            let rows = usd
                .iter()
                .filter_map(|(d, b, s)| {
                    let v = *series.get(d)?;
                    Some((*d, cross(*b, v, per_unit), cross(*s, v, per_unit)))
                })
                .collect();
            let rows = if cur == "EUR" {
                plausible_eur(st, rows).await?
            } else {
                rows
            };
            store(st, cur, rows, from, today, "bccr").await
        }
        .await;
        match r {
            Ok(n) if cur == "EUR" => eur = n,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    error = e.name(),
                    currency = cur,
                    "fx reference fetch failed"
                )
            }
        }
    }
    eur
}

/// One BCCR indicator's daily series.
async fn fetch_indicator(
    st: &AppState,
    src: &FxSource,
    from: NaiveDate,
    today: NaiveDate,
    record: Option<&Path>,
    code: &str,
) -> Result<BTreeMap<NaiveDate, Decimal>, FxError> {
    let FxSource::Bccr { url } = src else {
        return Err(FxError::Blocked);
    };
    let token = crate::secrets::get(st, None, "fx_token")
        .await?
        .ok_or(FxError::NoToken)?;
    let bearer = Zeroizing::new([b"Bearer ".as_slice(), &token].concat());
    let u = format!(
        "{}/indicadoresEconomicos/{code}/series?fechaInicio={}&fechaFin={}&idioma=ES",
        url.trim_end_matches('/'),
        from.format("%Y/%m/%d"),
        today.format("%Y/%m/%d")
    );
    let body = guarded_get(st, &u, Some(("Authorization", bearer.as_slice()))).await?;
    if let Some(dir) = record {
        std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(dir.join(format!("recorded_{code}.json")), &body))
            .map_err(|_| FxError::Internal)?;
    }
    Ok(parse_bccr(&body)?.into_iter().collect())
}

async fn plausible_eur(
    st: &AppState,
    mut rows: Vec<(NaiveDate, Decimal, Decimal)>,
) -> Result<Vec<(NaiveDate, Decimal, Decimal)>, FxError> {
    let usd = sqlx::query_scalar!(
        "SELECT greatest(buy, sell) FROM fx_rate WHERE base = 'USD' AND quote = 'CRC' ORDER BY day DESC LIMIT 1"
    )
    .fetch_optional(&st.pool)
    .await?
    .flatten();
    if let Some(usd) = usd {
        let before = rows.len();
        rows.retain(|r| eur_plausible(r.1, r.2, usd));
        if rows.len() < before {
            tracing::warn!("fx EUR rates outside the plausible band were not stored");
        }
    }
    Ok(rows)
}

/// EUR/CRC within 0.5x..2x of USD/CRC: catches a wrong indicator, not market moves.
fn eur_plausible(buy: Decimal, sell: Decimal, usd: Decimal) -> bool {
    let band = usd / Decimal::TWO..=usd * Decimal::TWO;
    band.contains(&buy) && band.contains(&sell)
}

async fn fetch(
    st: &AppState,
    src: &FxSource,
    from: NaiveDate,
    today: NaiveDate,
    record: Option<&Path>,
    (_, buy_ind, sell_ind): (&str, &str, &str),
) -> Result<Vec<(NaiveDate, Decimal, Decimal)>, FxError> {
    src.validate(st.fx_allow_private)
        .map_err(|_| FxError::Blocked)?;
    let token = match src.needs_token() {
        true => Some(
            crate::secrets::get(st, None, "fx_token")
                .await?
                .ok_or(FxError::NoToken)?,
        ),
        false => None,
    };
    let bearer = token
        .as_ref()
        .map(|t| Zeroizing::new([b"Bearer ".as_slice(), t].concat()));
    let save = |name: &str, body: &[u8]| -> Result<(), FxError> {
        if let Some(dir) = record {
            std::fs::create_dir_all(dir)
                .and_then(|_| std::fs::write(dir.join(name), body))
                .map_err(|_| FxError::Internal)?;
        }
        Ok(())
    };
    match src {
        FxSource::Bccr { url } => {
            let auth = bearer.as_deref().map(|b| ("Authorization", b.as_slice()));
            let q = format!(
                "fechaInicio={}&fechaFin={}&idioma=ES",
                from.format("%Y/%m/%d"),
                today.format("%Y/%m/%d")
            );
            let mut series = Vec::new();
            for ind in [buy_ind, sell_ind] {
                let u = format!(
                    "{}/indicadoresEconomicos/{ind}/series?{q}",
                    url.trim_end_matches('/')
                );
                let body = guarded_get(st, &u, auth).await?;
                save(&format!("recorded_{ind}.json"), &body)?;
                series.push(parse_bccr(&body)?.into_iter().collect::<BTreeMap<_, _>>());
            }
            let (buy, sell) = (&series[0], &series[1]);
            Ok(buy
                .iter()
                .filter_map(|(d, b)| sell.get(d).map(|s| (*d, *b, *s)))
                .collect())
        }
        FxSource::Json {
            url,
            date_format,
            auth,
            auth_header,
            ..
        } => {
            let header = match (auth, &token) {
                (Auth::Bearer, _) => bearer.as_deref().map(|b| ("Authorization", b.as_slice())),
                (Auth::Header, Some(t)) => {
                    Some((auth_header.as_deref().unwrap_or_default(), t.as_slice()))
                }
                _ => None,
            };
            let u = fill(url, from, today, date_format).ok_or(FxError::Blocked)?;
            let body = guarded_get(st, &u, header).await?;
            save("recorded.json", &body)?;
            parse_json(&body, src)
        }
        FxSource::Manual => Ok(Vec::new()),
    }
}

/// Upserts `base`/CRC rows inside `[from, today]` (one per day); rows already `manual` stay.
async fn store(
    st: &AppState,
    base: &str,
    rows: Vec<(NaiveDate, Decimal, Decimal)>,
    from: NaiveDate,
    today: NaiveDate,
    kind: &str,
) -> Result<usize, FxError> {
    let rows: BTreeMap<_, _> = rows
        .into_iter()
        .filter(|r| (from..=today).contains(&r.0))
        .map(|(d, b, s)| (d, (b, s)))
        .collect();
    let days: Vec<NaiveDate> = rows.keys().copied().collect();
    let buys: Vec<Decimal> = rows.values().map(|r| r.0).collect();
    let sells: Vec<Decimal> = rows.values().map(|r| r.1).collect();
    let n = sqlx::query!(
        "INSERT INTO fx_rate (day, base, quote, buy, sell, source)
         SELECT d, $5, 'CRC', b, s, $4 FROM unnest($1::date[], $2::numeric[], $3::numeric[]) AS t(d, b, s)
         ON CONFLICT (day, base, quote) DO UPDATE
           SET buy = EXCLUDED.buy, sell = EXCLUDED.sell, source = EXCLUDED.source, updated_at = now()
           WHERE fx_rate.source <> 'manual' AND NOT (EXCLUDED.source = 'hacienda' AND fx_rate.source = 'bccr')",
        &days,
        &buys,
        &sells,
        kind,
        base
    )
    .execute(&st.pool)
    .await?
    .rows_affected();
    Ok(n as usize)
}

/// One run of the hourly task: fetch only when the source fetches, the job is not paused and
/// today's rate is missing. Never panics; outcomes are logged by variant name only.
pub async fn tick(st: &AppState) {
    let due = sqlx::query_scalar!(
        r#"SELECT coalesce((SELECT kind FROM fx_source) <> 'manual', false)
             AND NOT coalesce((SELECT paused FROM job WHERE kind = 'fx'), false)
             AND NOT EXISTS (SELECT 1 FROM fx_rate WHERE day = $1 AND base = 'USD' AND quote = 'CRC')
             AS "due!""#,
        cr_today()
    )
    .fetch_one(&st.pool)
    .await;
    match due {
        Ok(true) => match run_once(st).await {
            Ok(n) => tracing::info!(fetched = n, "fx fetch"),
            Err(e) => tracing::warn!(error = e.name(), "fx fetch failed"),
        },
        Ok(false) => hacienda_tick(st).await,
        // The conversion logs the SQLSTATE.
        Err(e) => drop(AppError::from(e)),
    }
}

/// USD is current: refresh only EUR from Hacienda while today's row is missing, at most every 6 h
/// (a weekend never gets a row for today), without touching BCCR.
async fn hacienda_tick(st: &AppState) {
    if st.fx_hacienda_url.is_none() {
        return;
    }
    let due = sqlx::query_scalar!(
        r#"SELECT coalesce((SELECT kind FROM fx_source) <> 'manual', false)
             AND NOT EXISTS (SELECT 1 FROM fx_rate WHERE day = $1 AND base = 'EUR' AND quote = 'CRC')
             AND coalesce((SELECT last_run_at < now() - interval '6 hours' FROM job WHERE kind = 'fx_eur'), true)
             AS "due!""#,
        cr_today()
    )
    .fetch_one(&st.pool)
    .await;
    match due {
        Ok(true) => {
            let n = hacienda_eur(st, cr_today(), None).await;
            tracing::info!(fetched = n, "fx EUR fetch");
        }
        Ok(false) => {}
        Err(e) => drop(AppError::from(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, Auth, PW, call_as, login, make_user};
    use axum::{
        http::{HeaderMap, Method, StatusCode},
        response::{IntoResponse, Response},
    };
    use serde_json::json;
    use sqlx::PgPool;
    use std::sync::{Arc, Mutex};

    type Seen = Arc<Mutex<Vec<(String, HeaderMap)>>>;

    /// A local HTTP server answering `respond(path_and_query)`; records every request.
    async fn mock<F>(respond: F) -> (String, Seen)
    where
        F: Fn(&str) -> Response + Clone + Send + Sync + 'static,
    {
        let seen = Seen::default();
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let (s, respond) = (s.clone(), respond.clone());
            async move {
                let pq = req
                    .uri()
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                s.lock().unwrap().push((pq.clone(), req.headers().clone()));
                respond(&pq)
            }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (base, seen)
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    /// A BCCR series body; values are raw JSON numbers.
    fn series(points: &[(&str, &str)]) -> String {
        let items: Vec<String> = points
            .iter()
            .map(|(d, v)| format!(r#"{{"fecha":"{d}","valorDatoPorPeriodo":{v}}}"#))
            .collect();
        format!(
            r#"{{"estado":true,"mensaje":"ok","datos":[{{"series":[{}]}}]}}"#,
            items.join(",")
        )
    }

    /// Answers 317 with `buy` and 318 with `sell`.
    fn bccr(
        buy: &'static [(&'static str, &'static str)],
        sell: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Response + Clone + Send + Sync + 'static {
        move |pq: &str| {
            let pts = match pq {
                p if p.contains("/317/") => buy,
                p if p.contains("/318/") => sell,
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            series(pts).into_response()
        }
    }

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    const TODAY: &str = "2026-10-18";
    const TOKEN: &str = "tok-canary-1234";

    async fn setup(pool: PgPool, base: &str, token: bool) -> AppState {
        let mut st = testutil::state(pool);
        st.fx_allow_private = true;
        save_source(&st, &FxSource::Bccr { url: base.into() })
            .await
            .unwrap();
        if token {
            crate::secrets::put(&st, None, "fx_token", TOKEN.as_bytes())
                .await
                .unwrap();
        }
        st
    }

    async fn rates(st: &AppState) -> Vec<(NaiveDate, Decimal, Decimal, String)> {
        sqlx::query!("SELECT day, buy, sell, source FROM fx_rate ORDER BY day")
            .fetch_all(&st.pool)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.day, r.buy, r.sell, r.source))
            .collect()
    }

    async fn job(st: &AppState) -> (Option<String>, bool) {
        let r = sqlx::query!("SELECT last_error, paused FROM job WHERE kind = 'fx'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        (r.last_error, r.paused)
    }

    fn json_src(url: &str, auth: Auth_, header: Option<&str>, sell: Option<&str>) -> FxSource {
        FxSource::Json {
            url: url.into(),
            date_format: "%d-%m-%Y".into(),
            auth,
            auth_header: header.map(Into::into),
            items_path: "data.rates".into(),
            date_field: "d".into(),
            buy_field: "compra".into(),
            sell_field: sell.map(Into::into),
        }
    }
    use super::Auth as Auth_;

    #[test]
    fn parse_series_reads_recorded_shapes() {
        assert_eq!(
            parse_bccr(&fixture("bccr/series_ok.json")).unwrap(),
            vec![
                (d("2026-10-15"), dec("505.12")),
                (d("2026-10-16"), dec("504.9")),
                (d("2026-10-17"), dec("505.1")),
            ]
        );
        // Real responses recorded from the live API (public rates only).
        for f in ["bccr/recorded_317.json", "bccr/recorded_318.json"] {
            assert_eq!(parse_bccr(&fixture(f)).unwrap().len(), 8);
        }
        assert_eq!(
            parse_bccr(&fixture("bccr/series_empty.json")).unwrap(),
            vec![]
        );
        assert_eq!(
            parse_bccr(&fixture("bccr/series_error.json")),
            Err(FxError::Rejected)
        );
        for bad in [&b"<html>down</html>"[..], b"{}", br#"{"estado":true,"datos":[{"series":[{"fecha":"x","valorDatoPorPeriodo":1}]}]}"#,
            br#"{"estado":true,"datos":[{"series":[{"fecha":"2026-10-17","valorDatoPorPeriodo":0}]}]}"#] {
            assert_eq!(parse_bccr(bad), Err(FxError::Unavailable));
        }
        // Rounded to 8 dp from the JSON text, never through a float.
        assert_eq!(
            parse_bccr(series(&[("2026-10-17T00:00:00", "505.123456789")]).as_bytes()).unwrap(),
            vec![(d("2026-10-17"), dec("505.12345679"))]
        );
    }

    #[test]
    fn parse_probe_reads_name_and_last_point() {
        let (name, last) = parse_probe(&fixture("bccr/recorded_317.json")).unwrap();
        assert_eq!(name.as_deref(), Some("Tipo cambio compra"));
        assert_eq!(last, Some((d("2026-11-01"), dec("449.7"))));
        let body = br#"{"estado":true,"datos":[{"nombreIndicador":"X\u001b[2J","series":[]}]}"#;
        assert_eq!(parse_probe(body).unwrap(), (Some("X[2J".into()), None));
        let body = br#"{"estado":true,"datos":[]}"#;
        assert_eq!(parse_probe(body).unwrap(), (None, None));
        assert_eq!(parse_probe(b"{}"), Err(FxError::Unavailable));
    }

    #[test]
    fn rate_is_exact_beyond_f64() {
        // f64 would read this as 1.000000005 and round up to 1.00000001.
        let v: Value = serde_json::from_str("1.000000004999999999").unwrap();
        assert_eq!(rate(&v), Some(dec("1")));
        let v: Value = serde_json::from_str("450.123456789012345678").unwrap();
        assert_eq!(rate(&v), Some(dec("450.12345679")));
    }

    #[test]
    fn parse_json_maps_configured_fields() {
        let src = json_src("https://x/{from}/{to}", Auth_::None, None, Some("venta"));
        assert_eq!(
            parse_json(&fixture("fx_json/rates_ok.json"), &src).unwrap(),
            vec![
                (d("2026-10-16"), dec("504.9"), dec("511.75")),
                (d("2026-10-17"), dec("505.10"), dec("512")),
            ]
        );
        let no_sell = json_src("https://x/{from}/{to}", Auth_::None, None, None);
        let rows = parse_json(&fixture("fx_json/rates_ok.json"), &no_sell).unwrap();
        assert!(rows.iter().all(|r| r.1 == r.2), "sell = buy: {rows:?}");
        let mut other = no_sell.clone();
        if let FxSource::Json { items_path, .. } = &mut other {
            *items_path = "data.missing".into();
        }
        assert_eq!(
            parse_json(&fixture("fx_json/rates_ok.json"), &other),
            Err(FxError::Unavailable)
        );
        let bad = br#"{"data":{"rates":[{"d":"2026-10-17","compra":"abc"}]}}"#;
        assert_eq!(parse_json(bad, &no_sell), Err(FxError::Unavailable));
        let custom = br#"{"data":{"rates":[{"d":"17-10-2026","compra":506}]}}"#;
        assert_eq!(
            parse_json(custom, &no_sell).unwrap(),
            vec![(d("2026-10-17"), dec("506"), dec("506"))]
        );
    }

    #[test]
    fn fill_encodes_dates_and_allows_only_date_items() {
        let day = d("2026-10-18");
        assert_eq!(
            fill("https://x/r?f={from}&t={to}", day, day, "%Y&host=evil").as_deref(),
            Some("https://x/r?f=2026%26host%3Devil&t=2026%26host%3Devil")
        );
        assert_eq!(
            fill("https://x/{from}", day, day, "%Y/%m/%d #?").as_deref(),
            Some("https://x/2026%2F10%2F18%20%23%3F")
        );
        for ok in [
            "%Y-%m-%d",
            "%d/%m/%Y",
            "%F",
            "%D",
            "%x",
            "%b %e %Y",
            "%A %j %U %G-W%V-%u",
        ] {
            assert!(date_format_ok(ok), "{ok}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn json_source_with_header_auth(pool: PgPool) {
        let body = String::from_utf8(fixture("fx_json/rates_ok.json")).unwrap();
        let (base, seen) = mock(move |_: &str| body.clone().into_response()).await;
        let st = setup(pool, &base, true).await;
        let url = format!("{base}/rates?desde={{from}}&hasta={{to}}");
        save_source(
            &st,
            &json_src(&url, Auth_::Header, Some("X-Api-Key"), Some("venta")),
        )
        .await
        .unwrap();
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(2));
        {
            let s = seen.lock().unwrap();
            assert_eq!(s[0].0, "/rates?desde=11-10-2026&hasta=18-10-2026");
            assert_eq!(s[0].1["x-api-key"], TOKEN);
            assert!(s[0].1.get("authorization").is_none());
        }
        let r = rates(&st).await;
        assert_eq!(
            (r[1].0, r[1].1, r[1].2, r[1].3.as_str()),
            (d("2026-10-17"), dec("505.1"), dec("512"), "json")
        );
        // auth none: no credential header, and no token needed.
        crate::secrets::delete(&st, None, "fx_token").await.unwrap();
        save_source(&st, &json_src(&url, Auth_::None, None, None))
            .await
            .unwrap();
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(2));
        let s = seen.lock().unwrap();
        assert_eq!(s.len(), 2);
        assert!(s[1].1.get("x-api-key").is_none() && s[1].1.get("authorization").is_none());
    }

    #[tokio::test]
    async fn guarded_get_refuses_internal_hosts() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let mut st = testutil::state(pool);
        // A listener on loopback proves no connection is attempted to it.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        for url in [
            format!("https://127.0.0.1:{port}/"),
            format!("https://localhost:{port}/"),
            "https://[::1]/".into(),
            "https://10.0.0.5/".into(),
            "https://172.16.0.1/".into(),
            "https://192.168.1.1/".into(),
            "https://100.64.0.1/".into(),
            "https://169.254.169.254/".into(),
            "https://0.0.0.0/".into(),
            "https://224.0.0.1/".into(),
            "https://[::ffff:192.168.1.1]/".into(),
            "https://[::ffff:127.0.0.1]/".into(),
            "https://[fd00::1]/".into(),
            "https://[fe80::1]/".into(),
            "https://[::]/".into(),
            "https://[::7f00:1]/".into(),
            "https://[::127.0.0.1]/".into(),
            "https://[::a00:5]/".into(),
            "https://[64:ff9b::7f00:1]/".into(),
            "https://[64:ff9b:1::a00:1]/".into(),
            "https://[2002:7f00:1::]/".into(),
            "https://[2001::1]/".into(),
            "https://[fec0::1]/".into(),
            "https://198.18.0.1/".into(),
            "https://198.19.255.255/".into(),
            "https://192.0.0.1/".into(),
            "https://192.0.2.1/".into(),
            "https://198.51.100.1/".into(),
            "https://203.0.113.1/".into(),
            "https://240.0.0.1/".into(),
            "https://255.255.255.255/".into(),
            "http://example.com/".into(),
            "https://user:pw@example.com/".into(),
            "ftp://example.com/".into(),
        ] {
            assert_eq!(
                guarded_get(&st, &url, None).await,
                Err(FxError::Blocked),
                "{url}"
            );
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), l.accept())
                .await
                .is_err(),
            "a refused host must not be connected to"
        );
        assert!(
            !internal("8.8.8.8".parse().unwrap()) && !internal("2606:4700::1111".parse().unwrap())
        );
        // Redirects are not followed.
        st.fx_allow_private = true;
        let (base, seen) =
            mock(|_: &str| (StatusCode::FOUND, [("location", "/elsewhere")], "").into_response())
                .await;
        assert_eq!(
            guarded_get(&st, &format!("{base}/x"), None).await,
            Err(FxError::Unavailable)
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        // A token that is not a valid header value is never sent.
        let (base, seen) = mock(|_: &str| "{}".into_response()).await;
        assert_eq!(
            guarded_get(&st, &base, Some(("Authorization", b"a\r\nb"))).await,
            Err(FxError::Unauthorized)
        );
        assert!(seen.lock().unwrap().is_empty());
        // Body cap.
        let (base, _) = mock(|_: &str| vec![b'1'; MAX_BODY + 1].into_response()).await;
        assert_eq!(
            guarded_get(&st, &base, None).await,
            Err(FxError::Unavailable)
        );
    }

    async fn admin(st: &AppState) -> (axum::Router, Auth) {
        make_user(st, "root@x.io", PW, true).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = Auth::Cookie(login(app.clone(), "root@x.io", PW).await);
        (app, c)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fx_source_validation(pool: PgPool) {
        let st = testutil::state(pool);
        let (app, a) = admin(&st).await;
        let put = |b: Value| {
            call_as(
                app.clone(),
                Method::PUT,
                "/api/admin/fx/source",
                &a,
                Some(b),
            )
        };
        let good = json!({"kind": "json", "url": "https://bank.example/r?f={from}&t={to}", "date_format": "%Y-%m-%d",
            "auth": "header", "auth_header": "X-Api-Key", "items_path": "data.rates", "date_field": "d",
            "buy_field": "compra", "sell_field": null});
        let with = |k: &str, v: Value| {
            let mut b = good.clone();
            b[k] = v;
            b
        };
        // Time/zone items cannot format a bare date: refused, never a panic.
        for f in ["%H", "%z", "%s", "%Z", "%.3f", "%p", "%c", "%Y-%m-%dT%H"] {
            let (s, e) = put(with("date_format", json!(f))).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_fx_source")),
                "{f}"
            );
        }
        for h in [
            "Transfer-Encoding",
            "connection",
            "Upgrade",
            "TE",
            "Trailer",
            "Keep-Alive",
        ] {
            let (s, _) = put(with("auth_header", json!(h))).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{h}");
        }
        for (b, code) in [
            (
                with("url", json!("http://bank.example/r?f={from}&t={to}")),
                "invalid_fx_source",
            ),
            (
                with("url", json!("https://u:p@bank.example/r?f={from}&t={to}")),
                "invalid_fx_source",
            ),
            (
                with("url", json!("https://bank.example/r?f={from}")),
                "invalid_fx_source",
            ),
            (
                with(
                    "url",
                    json!(format!(
                        "https://bank.example/{}?f={{from}}&t={{to}}",
                        "a".repeat(500)
                    )),
                ),
                "invalid_fx_source",
            ),
            (with("auth_header", json!("Cookie")), "invalid_fx_source"),
            (with("auth_header", json!("X Api")), "invalid_fx_source"),
            (with("auth_header", Value::Null), "invalid_fx_source"),
            (with("items_path", json!("a..b")), "invalid_fx_source"),
            (with("buy_field", json!("$.x")), "invalid_fx_source"),
            (with("date_format", json!("%Q")), "invalid_fx_source"),
            (
                with("auth_header", json!("authorization")),
                "invalid_fx_source",
            ),
            (
                with("auth_header", json!("Proxy-Authorization")),
                "invalid_fx_source",
            ),
            (
                with("date_format", json!("%Y".repeat(11))),
                "invalid_fx_source",
            ),
            (with("extra", json!(1)), "bad_request"),
            (
                json!({"kind": "bccr", "url": "http://apim.bccr.fi.cr/"}),
                "invalid_fx_source",
            ),
            (json!({"kind": "ftp"}), "bad_request"),
        ] {
            let (s, e) = put(b.clone()).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{b}"
            );
        }
        let (s, e) = put(good.clone()).await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(e["source"], good);
        assert_eq!(
            load_source(&st.pool).await.unwrap(),
            serde_json::from_value(good).unwrap()
        );
        let (s, e) = put(json!({"kind": "bccr", "url": BCCR_URL})).await;
        assert_eq!(
            (s, e["source"]["url"].as_str()),
            (StatusCode::OK, Some(BCCR_URL))
        );
        // Manual: run_once makes no request and keeps no job row.
        let (s, _) = put(json!({"kind": "manual"})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(run_once(&st).await, Ok(0));
        let n: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM job"#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fetch_sends_bearer_and_dates(pool: PgPool) {
        let (base, seen) = mock(bccr(&[("2026-10-17", "505.1")], &[("2026-10-17", "512")])).await;
        let st = setup(pool, &format!("{base}/"), true).await;
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(1));
        let s = seen.lock().unwrap();
        let got: Vec<(&str, &str)> = s
            .iter()
            .take(2) // the currency indicators follow USD
            .map(|(pq, h)| (pq.as_str(), h["authorization"].to_str().unwrap()))
            .collect();
        let bearer = format!("Bearer {TOKEN}");
        assert_eq!(
            got,
            vec![
                (
                    "/indicadoresEconomicos/317/series?fechaInicio=2026/10/11&fechaFin=2026/10/18&idioma=ES",
                    bearer.as_str()
                ),
                (
                    "/indicadoresEconomicos/318/series?fechaInicio=2026/10/11&fechaFin=2026/10/18&idioma=ES",
                    bearer.as_str()
                ),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn run_from_stores_the_whole_custom_range(pool: PgPool) {
        let (base, seen) = mock(bccr(
            &[("2026-08-31", "500"), ("2026-10-17", "505")],
            &[("2026-08-31", "507"), ("2026-10-17", "512")],
        ))
        .await;
        let st = setup(pool, &base, true).await;
        assert_eq!(run_from(&st, d("2026-08-31"), d(TODAY), None).await, Ok(2));
        assert!(seen.lock().unwrap()[0].0.contains("fechaInicio=2026/08/31"));
        assert_eq!(rates(&st).await.len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn run_once_stores_buy_and_sell(pool: PgPool) {
        let (base, _) = mock(bccr(
            &[
                ("2026-10-16", "504"),
                ("2026-10-17", "505.10"),
                ("2026-09-01", "1"),
            ],
            &[("2026-10-17", "512.00"), ("2026-09-01", "1")],
        ))
        .await;
        let st = setup(pool, &base, true).await;
        let dir = std::env::temp_dir().join(format!("coincraft-fxrec-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            run_for(&st, d(TODAY), Some(&dir)).await,
            Ok(1),
            "16th only in 317, 1/9 outside the window"
        );
        assert_eq!(
            rates(&st).await,
            vec![(d("2026-10-17"), dec("505.1"), dec("512"), "bccr".into())]
        );
        assert_eq!(job(&st).await, (None, false));
        let rec = std::fs::read_to_string(dir.join("recorded_318.json")).unwrap();
        assert!(rec.contains("512.00") && !rec.contains(TOKEN));
        assert!(dir.join("recorded_317.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 333 is USD per EUR: EUR/CRC = USD/CRC × it, for buy and sell.
    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_is_derived_from_bccr_and_converted(pool: PgPool) {
        let (base, _) = mock(|pq: &str| match pq {
            p if p.contains("/317/") => series(&[("2026-10-17", "505")]).into_response(),
            p if p.contains("/318/") => series(&[("2026-10-17", "512")]).into_response(),
            p if p.contains("/333/") => series(&[("2026-10-17", "1.17")]).into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        })
        .await;
        let st = setup(pool, &base, true).await;
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(2));
        let r = sqlx::query!("SELECT base, buy, sell FROM fx_rate ORDER BY base")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            r.iter()
                .map(|r| (r.base.as_str(), r.buy, r.sell))
                .collect::<Vec<_>>(),
            vec![
                ("EUR", dec("590.85"), dec("599.04")),
                ("USD", dec("505"), dec("512"))
            ]
        );
        // A EUR entry converts with the EUR rate (× the higher of buy/sell), a USD one with its own.
        let (app, a) = admin(&st).await;
        let eur = account(&app, &a, "EUR").await;
        let e = usd_entry(&app, &a, &eur, "10", "2026-10-18T15:00:00Z").await;
        assert_eq!(
            main_of(&app, &a, &e["id"]).await,
            (Some("-5990.4000".into()), Some("CRC".into()))
        );
        let (_, v) = call_as(app.clone(), Method::GET, "/api/admin/fx", &a, None).await;
        assert_eq!(v["latest_eur"]["sell"], "599.04");
        assert_eq!(v["latest"]["sell"], "512");
        // Manual EUR rate: chosen by `currency`, never touches USD.
        let (s, _) = call_as(
            app.clone(),
            Method::PUT,
            "/api/admin/fx/rates/2026-10-18",
            &a,
            Some(json!({"currency": "EUR", "buy": "600", "sell": "610"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, v) = call_as(app.clone(), Method::GET, "/api/admin/fx", &a, None).await;
        assert_eq!(
            (
                v["latest_eur"]["source"].as_str(),
                v["latest"]["day"].as_str()
            ),
            (Some("manual"), Some("2026-10-17"))
        );
        let (s, _) = call_as(
            app,
            Method::PUT,
            "/api/admin/fx/rates/2026-10-18",
            &a,
            Some(json!({"currency": "GBP", "buy": "1"})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    /// USD answers; the euro indicator (333) answers with `eur`.
    async fn eur_run(pool: PgPool, eur: fn() -> Response) -> (AppState, Result<usize, FxError>) {
        let (base, _) = mock(move |pq: &str| {
            if pq.contains("/333/") {
                eur()
            } else if pq.contains("/317/") || pq.contains("/318/") {
                series(&[(
                    "2026-10-17",
                    if pq.contains("/317/") { "505" } else { "512" },
                )])
                .into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        })
        .await;
        let st = setup(pool, &base, true).await;
        let r = run_for(&st, d(TODAY), None).await;
        (st, r)
    }

    async fn eur_rows(st: &AppState) -> i64 {
        sqlx::query_scalar!("SELECT count(*) FROM fx_rate WHERE base = 'EUR'")
            .fetch_one(&st.pool)
            .await
            .unwrap()
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_unauthorized_does_not_touch_usd_or_the_job(pool: PgPool) {
        let (st, r) = eur_run(pool, || StatusCode::UNAUTHORIZED.into_response()).await;
        assert_eq!(r, Ok(1));
        assert_eq!(job(&st).await, (None, false));
        assert_eq!((rates(&st).await.len(), eur_rows(&st).await), (1, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_bad_code_does_not_touch_usd_or_the_job(pool: PgPool) {
        let (st, r) = eur_run(pool, || {
            r#"{"estado":false,"mensaje":"no","datos":[]}"#.into_response()
        })
        .await;
        assert_eq!(r, Ok(1));
        assert_eq!(job(&st).await, (None, false));
        assert_eq!(eur_rows(&st).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_far_from_usd_is_not_stored(pool: PgPool) {
        // 5.05 CRC per EUR is a unit slip, not a rate.
        let (st, r) = eur_run(pool, || series(&[("2026-10-17", "0.01")]).into_response()).await;
        assert_eq!((r, eur_rows(&st).await), (Ok(1), 0));
        assert!(eur_plausible(dec("590"), dec("601"), dec("505")));
    }

    const HACIENDA_BODY: &str = r#"{"fecha":"2026-10-17","dolares":1.1056,"colones":495.72}"#;

    /// USD from a BCCR mock; Hacienda answers `body` on its own server.
    async fn hacienda_run(
        pool: PgPool,
        body: fn() -> Response,
    ) -> (AppState, Result<usize, FxError>, Seen) {
        let (bccr_base, _) = mock(bccr(&[("2026-10-17", "505")], &[("2026-10-17", "512")])).await;
        let (hac, seen) = mock(move |_: &str| body()).await;
        let mut st = setup(pool, &bccr_base, true).await;
        st.fx_hacienda_url = Some(format!("{hac}/indicadores/tc/euro"));
        let r = run_for(&st, d(TODAY), None).await;
        (st, r, seen)
    }

    #[test]
    fn hacienda_parses_colones_exactly() {
        assert_eq!(
            parse_hacienda(HACIENDA_BODY.as_bytes()),
            Ok((d("2026-10-17"), dec("495.72")))
        );
        for bad in [
            "",
            "{}",
            r#"{"fecha":"2026-10-17"}"#,
            r#"{"fecha":"x","colones":1}"#,
            r#"{"fecha":"2026-10-17","colones":0}"#,
        ] {
            assert_eq!(
                parse_hacienda(bad.as_bytes()),
                Err(FxError::Unavailable),
                "{bad}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_euro_is_stored_for_its_date(pool: PgPool) {
        let (st, r, seen) = hacienda_run(pool, || HACIENDA_BODY.into_response()).await;
        assert_eq!(r, Ok(2));
        assert_eq!(seen.lock().unwrap()[0].0, "/indicadores/tc/euro");
        let r = sqlx::query!("SELECT day, buy, sell, source FROM fx_rate WHERE base = 'EUR'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            (r.day, r.buy, r.sell, r.source.as_str()),
            (d("2026-10-17"), dec("495.72"), dec("495.72"), "hacienda")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_date_outside_the_window_is_not_stored(pool: PgPool) {
        let (st, r, _) = hacienda_run(pool, || {
            r#"{"fecha":"2026-09-01","dolares":1.1,"colones":495.72}"#.into_response()
        })
        .await;
        assert_eq!((r, eur_rows(&st).await), (Ok(1), 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_failures_leave_usd_ok_and_are_recorded_apart(pool: PgPool) {
        let bodies: [fn() -> Response; 4] = [
            || "not json".into_response(),
            || vec![b'1'; MAX_BODY + 1].into_response(),
            || StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            || StatusCode::FORBIDDEN.into_response(),
        ];
        for body in bodies {
            let (st, r, _) = hacienda_run(pool.clone(), body).await;
            assert_eq!(r, Ok(1), "USD stored");
            assert_eq!(job(&st).await, (None, false));
            let e = sqlx::query_scalar!("SELECT last_error FROM job WHERE kind = 'fx_eur'")
                .fetch_one(&st.pool)
                .await
                .unwrap();
            // A Hacienda 403 must not pause anything (that is for the USD token).
            assert_eq!(e.as_deref(), Some("Unavailable"));
            assert_eq!(eur_rows(&st).await, 0);
            sqlx::query!("UPDATE job SET last_error = NULL WHERE kind = 'fx_eur'")
                .execute(&st.pool)
                .await
                .unwrap();
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_failure_notifies_admins_on_the_third_miss(pool: PgPool) {
        let (st, _, _) = hacienda_run(pool.clone(), || "x".into_response()).await;
        let a = make_user(&st, "a1@x.io", PW, true).await;
        let count = || async {
            sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM notification WHERE owner_id = $1 AND kind = 'fx_failing'"#,
                a
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(1));
        assert_eq!(count().await, 0, "two misses so far");
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(1));
        assert_eq!(count().await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_does_not_overwrite_manual(pool: PgPool) {
        let (bccr_base, _) = mock(bccr(&[("2026-10-17", "505")], &[("2026-10-17", "512")])).await;
        let (hac, _) = mock(|_: &str| HACIENDA_BODY.into_response()).await;
        let mut st = setup(pool, &bccr_base, true).await;
        st.fx_hacienda_url = Some(hac);
        sqlx::query!("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-17', 'EUR', 'CRC', 600, 610, 'manual')")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(run_for(&st, d(TODAY), None).await, Ok(1));
        let r = sqlx::query!("SELECT buy, source FROM fx_rate WHERE base = 'EUR'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!((r.buy, r.source.as_str()), (dec("600"), "manual"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hacienda_stale_fecha_is_stored_under_its_own_date(pool: PgPool) {
        // TODAY is 2026-10-18; Hacienda still publishes Friday's value.
        let (st, r, _) = hacienda_run(pool, || HACIENDA_BODY.into_response()).await;
        assert_eq!(r, Ok(2));
        let day = sqlx::query_scalar!("SELECT day FROM fx_rate WHERE base = 'EUR'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(day, d("2026-10-17"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn tick_refreshes_only_euro_when_usd_is_current(pool: PgPool) {
        let (bccr_base, bseen) = mock(bccr(&[], &[])).await;
        let (hac, hseen) = mock(|_: &str| {
            let t = cr_today();
            format!(r#"{{"fecha":"{t}","dolares":1.1,"colones":495.72}}"#).into_response()
        })
        .await;
        let mut st = setup(pool, &bccr_base, true).await;
        st.fx_hacienda_url = Some(hac);
        let today = cr_today();
        sqlx::query!("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, 'USD', 'CRC', 500, 510, 'manual')", today)
            .execute(&st.pool)
            .await
            .unwrap();
        tick(&st).await;
        assert_eq!(
            (bseen.lock().unwrap().len(), hseen.lock().unwrap().len()),
            (0, 1)
        );
        assert_eq!(eur_rows(&st).await, 1);
        tick(&st).await;
        assert_eq!(hseen.lock().unwrap().len(), 1, "EUR is current");
    }

    /// USD 500/510 on the 17th; `others` answers the currency indicators (by code in the path).
    async fn ref_run(
        pool: PgPool,
        others: &'static [(&'static str, &'static [(&'static str, &'static str)])],
    ) -> AppState {
        let (base, _) = mock(move |pq: &str| {
            match pq {
                p if p.contains("/317/") => Some(&[("2026-10-17", "500")][..]),
                p if p.contains("/318/") => Some(&[("2026-10-17", "510")][..]),
                p => others
                    .iter()
                    .find(|o| p.contains(&format!("/{}/", o.0)))
                    .map(|o| o.1),
            }
            .map_or(StatusCode::NOT_FOUND.into_response(), |s| {
                series(s).into_response()
            })
        })
        .await;
        let st = setup(pool, &base, true).await;
        run_for(&st, d(TODAY), None).await.unwrap();
        st
    }

    async fn crc(st: &AppState, base: &str) -> Vec<(NaiveDate, Decimal, Decimal, String)> {
        sqlx::query!(
            "SELECT day, buy, sell, source FROM fx_rate WHERE base = $1 ORDER BY day",
            base
        )
        .fetch_all(&st.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.day, r.buy, r.sell, r.source))
        .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reference_rates_follow_the_indicator_direction(pool: PgPool) {
        // EUR/GBP are USD per unit (multiply); JPY/MXN are units per USD (divide); 4 dp.
        let st = ref_run(
            pool,
            &[
                ("333", &[("2026-10-17", "1.1056")]),
                ("330", &[("2026-10-17", "1.3238")]),
                ("325", &[("2026-10-17", "159.92")]),
                ("332", &[("2026-10-17", "18.5515")]),
            ],
        )
        .await;
        let want = [
            ("EUR", "552.8", "563.856"),
            ("GBP", "661.9", "675.138"),
            ("JPY", "3.1266", "3.1891"),
            ("MXN", "26.952", "27.491"),
        ];
        for (cur, b, s) in want {
            assert_eq!(
                crc(&st, cur).await,
                vec![(d("2026-10-17"), dec(b), dec(s), "bccr".into())],
                "{cur}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_missing_indicator_or_day_is_tolerated(pool: PgPool) {
        // GBP only has a day USD lacks, JPY has no indicator at all: no rows, job still fine.
        let st = ref_run(
            pool,
            &[
                ("330", &[("2026-10-16", "1.3")]),
                ("332", &[("2026-10-17", "20")]),
            ],
        )
        .await;
        assert_eq!(crc(&st, "GBP").await, vec![]);
        assert_eq!(crc(&st, "JPY").await, vec![]);
        assert_eq!(crc(&st, "MXN").await.len(), 1);
        assert_eq!(job(&st).await, (None, false));
        // The admin panel lists the reference currencies that have a rate (never EUR or USD).
        let (app, a) = admin(&st).await;
        let (_, v) = call_as(app, Method::GET, "/api/admin/fx", &a, None).await;
        assert_eq!(
            v["reference"],
            json!([{"currency": "MXN", "day": "2026-10-17", "buy": "25", "sell": "25.5"}])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_precedence_manual_then_bccr_then_hacienda(pool: PgPool) {
        let (bccr_base, _) = mock(|pq: &str| {
            match pq {
                p if p.contains("/317/") => series(&[("2026-10-16", "500"), ("2026-10-17", "500")]),
                p if p.contains("/318/") => series(&[("2026-10-16", "510"), ("2026-10-17", "510")]),
                p if p.contains("/333/") => series(&[("2026-10-16", "1.1"), ("2026-10-17", "1.1")]),
                _ => return StatusCode::NOT_FOUND.into_response(),
            }
            .into_response()
        })
        .await;
        let (hac, hseen) = mock(|_: &str| HACIENDA_BODY.into_response()).await;
        let mut st = setup(pool, &bccr_base, true).await;
        st.fx_hacienda_url = Some(format!("{hac}/indicadores/tc/euro"));
        for (day, src) in [("2026-10-15", "hacienda"), ("2026-10-16", "manual")] {
            sqlx::query(
                "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1::date, 'EUR', 'CRC', 1, 1, $2)",
            )
            .bind(day)
            .bind(src)
            .execute(&st.pool)
            .await
            .unwrap();
        }
        run_for(&st, d(TODAY), None).await.unwrap();
        // BCCR wrote the 17th and replaced nothing manual; Hacienda was never asked.
        assert!(hseen.lock().unwrap().is_empty());
        let eur = crc(&st, "EUR").await;
        assert_eq!(
            eur.iter().map(|r| (r.0, r.3.as_str())).collect::<Vec<_>>(),
            vec![
                (d("2026-10-15"), "hacienda"),
                (d("2026-10-16"), "manual"),
                (d("2026-10-17"), "bccr")
            ]
        );
        // Hacienda (same day as the BCCR row) cannot replace it either.
        assert_eq!(hacienda_eur(&st, d(TODAY), None).await, 0);
        assert_eq!(crc(&st, "EUR").await, eur);
    }

    async fn usd_entry(app: &axum::Router, a: &Auth, acc: &Value, amount: &str, at: &str) -> Value {
        let (s, e) = call_as(
            app.clone(),
            Method::POST,
            "/api/entries",
            a,
            Some(json!({
            "account_id": acc["id"], "kind": "expense", "amount": amount, "occurred_at": at,
            "idempotency_key": uuid::Uuid::new_v4().to_string()})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e
    }

    async fn account(app: &axum::Router, a: &Auth, cur: &str) -> Value {
        let (s, acc) = call_as(
            app.clone(),
            Method::POST,
            "/api/accounts",
            a,
            Some(json!({"name": cur, "currency": cur})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{acc}");
        acc
    }

    async fn main_of(app: &axum::Router, a: &Auth, id: &Value) -> (Option<String>, Option<String>) {
        let (_, v) = call_as(
            app.clone(),
            Method::GET,
            "/api/entries?month=2026-10",
            a,
            None,
        )
        .await;
        let e = v
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == *id)
            .unwrap()
            .clone();
        (
            e["amount_main"].as_str().map(Into::into),
            e["main_currency"].as_str().map(Into::into),
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fx_fallback_without_token(pool: PgPool) {
        let st = setup(pool, "https://bank.invalid", false).await;
        assert_eq!(run_for(&st, d(TODAY), None).await, Err(FxError::NoToken));
        assert_eq!(job(&st).await, (Some("NoToken".into()), false));
        let (app, a) = admin(&st).await;
        let (s, e) = call_as(app.clone(), Method::POST, "/api/admin/fx/fetch", &a, None).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("fx_token_missing"))
        );
        let usd = account(&app, &a, "USD").await;
        let e = usd_entry(&app, &a, &usd, "10", "2026-10-18T15:00:00Z").await;
        assert!(e["amount_main"].is_null(), "saved, no conversion: {e}");
        let (s, r) = call_as(
            app.clone(),
            Method::PUT,
            "/api/admin/fx/rates/2026-10-17",
            &a,
            Some(json!({"buy": "506", "sell": "513.5"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r}");
        assert_eq!(
            main_of(&app, &a, &e["id"]).await,
            (Some("-5135.0000".into()), Some("CRC".into()))
        );
        let mut b = json!({"account_id": usd["id"], "kind": "expense", "amount": "10", "occurred_at": "2026-10-18T15:00:00Z",
            "idempotency_key": "ovr", "fx_override": "500"});
        let (_, o) = call_as(
            app.clone(),
            Method::POST,
            "/api/entries",
            &a,
            Some(b.take()),
        )
        .await;
        assert_eq!(o["amount_main"].as_str(), Some("-5000.0000"));
        // A USD-default user sees ₡10000 as 10000 / min(506, 513.5).
        make_user(&st, "u@x.io", PW, false).await;
        let u = Auth::Cookie(login(app.clone(), "u@x.io", PW).await);
        call_as(
            app.clone(),
            Method::PATCH,
            "/api/me",
            &u,
            Some(json!({"main_currency": "USD"})),
        )
        .await;
        let crc = account(&app, &u, "CRC").await;
        let e = usd_entry(&app, &u, &crc, "10000", "2026-10-18T15:00:00Z").await;
        assert_eq!(
            main_of(&app, &u, &e["id"]).await,
            (Some("-19.7628".into()), Some("USD".into()))
        );
        let (_, v) = call_as(app.clone(), Method::GET, "/api/admin/fx", &a, None).await;
        assert_eq!(
            v["latest"],
            json!({"day": "2026-10-17", "buy": "506", "sell": "513.5", "source": "manual"})
        );
        assert_eq!(
            (
                v["job"]["last_error"].as_str(),
                v["job"]["paused"].as_bool()
            ),
            (Some("NoToken"), Some(false))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rate_uses_latest_earlier_day(pool: PgPool) {
        let st = testutil::state(pool);
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES
             ('2026-10-15', 'USD', 'CRC', 500, 510, 'bccr'), ('2026-10-17', 'USD', 'CRC', 505, 512, 'bccr')"
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let (app, a) = admin(&st).await;
        let usd = account(&app, &a, "USD").await;
        // 16th 23:30 Costa Rica is the 17th UTC: still the 15th's rate.
        let e16 = usd_entry(&app, &a, &usd, "10", "2026-10-17T05:30:00Z").await;
        let e20 = usd_entry(&app, &a, &usd, "10", "2026-10-20T15:00:00Z").await;
        assert_eq!(
            main_of(&app, &a, &e16["id"]).await.0.as_deref(),
            Some("-5100.0000")
        );
        assert_eq!(
            main_of(&app, &a, &e20["id"]).await.0.as_deref(),
            Some("-5120.0000")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn viewers_see_their_own_default_currency(pool: PgPool) {
        let st = testutil::state(pool);
        sqlx::query!("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-17', 'USD', 'CRC', 505, 512, 'bccr')")
            .execute(&st.pool)
            .await
            .unwrap();
        let owner = make_user(&st, "o@x.io", PW, false).await;
        let viewer = make_user(&st, "v@x.io", PW, false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = Auth::Cookie(login(app.clone(), "o@x.io", PW).await);
        let v = Auth::Cookie(login(app.clone(), "v@x.io", PW).await);
        let usd = account(&app, &o, "USD").await;
        let acc: uuid::Uuid = usd["id"].as_str().unwrap().parse().unwrap();
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'view')",
            acc,
            viewer
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (s, _) = call_as(
            app.clone(),
            Method::PATCH,
            "/api/me",
            &v,
            Some(json!({"main_currency": "USD"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let e = usd_entry(&app, &o, &usd, "10", "2026-10-18T15:00:00Z").await;
        assert_eq!(
            main_of(&app, &o, &e["id"]).await,
            (Some("-5120.0000".into()), Some("CRC".into()))
        );
        assert_eq!(
            main_of(&app, &v, &e["id"]).await,
            (Some("-10.0000".into()), Some("USD".into()))
        );
        let (s, _) = call_as(
            app.clone(),
            Method::PATCH,
            "/api/me",
            &o,
            Some(json!({"main_currency": "USD"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            main_of(&app, &o, &e["id"]).await,
            (Some("-10.0000".into()), Some("USD".into()))
        );
        let (s, b) = call_as(
            app.clone(),
            Method::PATCH,
            "/api/me",
            &o,
            Some(json!({"main_currency": "GBP"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_currency"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manual_rate_is_not_overwritten_by_bccr(pool: PgPool) {
        let (base, _) = mock(bccr(
            &[("2026-10-16", "504"), ("2026-10-17", "600")],
            &[("2026-10-16", "511"), ("2026-10-17", "610")],
        ))
        .await;
        let st = setup(pool, &base, true).await;
        let (app, a) = admin(&st).await;
        let (s, _) = call_as(
            app,
            Method::PUT,
            "/api/admin/fx/rates/2026-10-17",
            &a,
            Some(json!({"buy": "506"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        run_for(&st, d(TODAY), None).await.unwrap();
        assert_eq!(
            rates(&st).await,
            vec![
                (d("2026-10-16"), dec("504"), dec("511"), "bccr".into()),
                (d("2026-10-17"), dec("506"), dec("506"), "manual".into()),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fx_failure_notifies_admins_once(pool: PgPool) {
        let st = setup(pool.clone(), "http://127.0.0.1:9", false).await;
        let a1 = make_user(&st, "a1@x.io", PW, true).await;
        let a2 = make_user(&st, "a2@x.io", PW, true).await;
        let u = make_user(&st, "u@x.io", PW, false).await;
        let count = |who: uuid::Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM notification WHERE owner_id = $1 AND kind = 'fx_failing'"#,
                    who
                )
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        for _ in 0..2 {
            assert_eq!(run_for(&st, d(TODAY), None).await, Err(FxError::NoToken));
        }
        assert_eq!(count(a1).await, 0, "transient misses stay silent");
        assert_eq!(run_for(&st, d(TODAY), None).await, Err(FxError::NoToken));
        assert_eq!(count(a1).await, 1, "third failure of the day notifies");
        assert_eq!(run_for(&st, d(TODAY), None).await, Err(FxError::NoToken));
        assert_eq!(count(a1).await, 1, "once per day");
        sqlx::query!("UPDATE job SET paused = true WHERE kind = 'fx'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            run_for(&st, d(TODAY), None).await,
            Err(FxError::Unauthorized)
        );
        for (who, n) in [(a1, 1), (a2, 1), (u, 0)] {
            let got = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM notification WHERE owner_id = $1 AND kind = 'fx_failing'"#,
                who
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(got, n);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transient_failure_then_success_is_silent(pool: PgPool) {
        let status = Arc::new(Mutex::new(StatusCode::INTERNAL_SERVER_ERROR));
        let s2 = status.clone();
        let ok = bccr(&[], &[]);
        let (base, _) = mock(move |q: &str| {
            let s = *s2.lock().unwrap();
            if s == StatusCode::OK {
                ok(q)
            } else {
                (s, "{}").into_response()
            }
        })
        .await;
        let st = setup(pool.clone(), &base, true).await;
        let a = make_user(&st, "a@x.io", PW, true).await;
        assert_eq!(
            run_for(&st, d(TODAY), None).await,
            Err(FxError::Unavailable)
        );
        *status.lock().unwrap() = StatusCode::OK;
        run_for(&st, d(TODAY), None).await.unwrap();
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM notification WHERE owner_id = $1 AND kind = 'fx_failing'"#,
            a
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rejected_token_pauses_job(pool: PgPool) {
        let status = Arc::new(Mutex::new(StatusCode::UNAUTHORIZED));
        let s2 = status.clone();
        let (base, seen) = mock(move |_: &str| (*s2.lock().unwrap(), "{}").into_response()).await;
        let st = setup(pool, &base, true).await;
        sqlx::query!("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-10', 'USD', 'CRC', 500, 510, 'bccr')")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            run_for(&st, d(TODAY), None).await,
            Err(FxError::Unauthorized)
        );
        assert_eq!(job(&st).await, (Some("Unauthorized".into()), true));
        assert_eq!(
            run_for(&st, d(TODAY), None).await,
            Err(FxError::Unauthorized)
        );
        assert_eq!(seen.lock().unwrap().len(), 1, "paused: no request");
        let (app, a) = admin(&st).await;
        let (s, e) = call_as(app.clone(), Method::POST, "/api/admin/fx/fetch", &a, None).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("fx_token_rejected"))
        );
        let (s, _) = call_as(
            app.clone(),
            Method::PUT,
            "/api/admin/settings/fx_token",
            &a,
            Some(json!({"value": "new-token"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(!job(&st).await.1, "new token unpauses");
        *status.lock().unwrap() = StatusCode::INTERNAL_SERVER_ERROR;
        let (s, e) = call_as(app, Method::POST, "/api/admin/fx/fetch", &a, None).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_GATEWAY, Some("fx_unavailable"))
        );
        assert_eq!(job(&st).await, (Some("Unavailable".into()), false));
        assert_eq!(
            rates(&st).await,
            vec![(d("2026-10-10"), dec("500"), dec("510"), "bccr".into())]
        );
        assert_eq!(
            seen.lock().unwrap()[1].1["authorization"],
            "Bearer new-token"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn tick_runs_only_when_due(pool: PgPool) {
        let (base, seen) = mock(bccr(&[], &[])).await;
        let st = setup(pool, &base, true).await;
        let today = cr_today();
        sqlx::query!("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, 'USD', 'CRC', 500, 510, 'manual')", today)
            .execute(&st.pool)
            .await
            .unwrap();
        tick(&st).await;
        assert_eq!(seen.lock().unwrap().len(), 0, "today's rate exists");
        sqlx::query!("UPDATE fx_rate SET day = day - 1")
            .execute(&st.pool)
            .await
            .unwrap();
        sqlx::query!("INSERT INTO job (kind, paused) VALUES ('fx', true)")
            .execute(&st.pool)
            .await
            .unwrap();
        tick(&st).await;
        assert_eq!(seen.lock().unwrap().len(), 0, "paused");
        save_source(&st, &FxSource::Manual).await.unwrap();
        tick(&st).await;
        assert_eq!(seen.lock().unwrap().len(), 0, "manual");
        save_source(&st, &FxSource::Bccr { url: base })
            .await
            .unwrap();
        tick(&st).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            2 + REFERENCE.len(),
            "due: USD pair + currency indicators"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_fx_authz(pool: PgPool) {
        let st = testutil::state(pool);
        let (app, a) = admin(&st).await;
        let Auth::Cookie(c) = &a else { unreachable!() };
        make_user(&st, "u@x.io", PW, false).await;
        let user = Auth::Cookie(login(app.clone(), "u@x.io", PW).await);
        let bearer = Auth::Bearer(testutil::token(app.clone(), c, &["read"]).await);
        let write = Auth::Bearer(testutil::token(app.clone(), c, &["entries:write"]).await);
        let routes = [
            (Method::GET, "/api/admin/fx", None),
            (
                Method::PUT,
                "/api/admin/fx/source",
                Some(json!({"kind": "manual"})),
            ),
            (
                Method::PUT,
                "/api/admin/fx/rates/2026-10-17",
                Some(json!({"buy": "506"})),
            ),
            (Method::POST, "/api/admin/fx/fetch", None),
        ];
        for who in [&user, &bearer, &write] {
            for (m, uri, b) in routes.clone() {
                assert_eq!(
                    call_as(app.clone(), m, uri, who, b).await.0,
                    StatusCode::FORBIDDEN,
                    "{uri}"
                );
            }
        }
        for (m, uri, b) in routes {
            assert_eq!(
                call_as(app.clone(), m, uri, &Auth::Anon, b).await.0,
                StatusCode::UNAUTHORIZED,
                "{uri}"
            );
        }
        let rate = |day: &str, b: Value| {
            let (app, a, uri) = (app.clone(), a.clone(), format!("/api/admin/fx/rates/{day}"));
            async move { call_as(app, Method::PUT, &uri, &a, Some(b)).await }
        };
        for (day, b, code) in [
            ("2026-10-17", json!({"buy": "0"}), "invalid_rate"),
            ("2026-10-17", json!({"buy": "abc"}), "invalid_rate"),
            (
                "2026-10-17",
                json!({"buy": "506", "sell": "-1"}),
                "invalid_rate",
            ),
            ("2026-13-01", json!({"buy": "506"}), "invalid_date"),
            ("17-10-2026", json!({"buy": "506"}), "invalid_date"),
        ] {
            let (s, e) = rate(day, b).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{day}"
            );
        }
        let (s, e) = rate("2026-10-17", json!({"buy": "506"})).await;
        assert_eq!(
            (s, &e),
            (
                StatusCode::OK,
                &json!({"day": "2026-10-17", "buy": "506", "sell": "506", "source": "manual"})
            )
        );
        let (s, e) = call_as(app, Method::GET, "/api/admin/fx", &a, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(e["source"], json!({"kind": "bccr", "url": BCCR_URL}));
        assert_eq!(
            e["job"],
            json!({"last_run": null, "last_ok": null, "last_error": null, "paused": false})
        );
    }
}
