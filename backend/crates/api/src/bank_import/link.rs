//! "Ligar a cobro planificado" in Review: a mail flagged `posible_duplicado` (planned charges tie, or its amount is
//! outside every margin) is linked by hand to one occurrence, fulfilling it the way the importer would; the change
//! is recorded on the mail (`link_undo`, 0045) so "Deshacer" can put back exactly what it changed.

use super::{importer::account_key, store};
use crate::{error::AppError, money};
use bank_mail::parse::{Kind, ParsedTxn};
use chrono::{DateTime, Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

/// Charges up to this many days before or after the movement's local day are offered.
const WINDOW: u64 = 15;

#[derive(Serialize, ToSchema)]
pub struct LinkCandidatesOut {
    /// The account the movement's card or account maps to (absent: not mapped, nothing to offer).
    pub account_name: Option<String>,
    /// `expense` | `income`.
    pub kind: Option<String>,
    /// Why the import could not link it by itself; absent when no charge linked to its merchant explains it.
    pub reason: Option<LinkReason>,
    /// Pending and created occurrences of the account and kind within 15 days, nearest date first.
    pub candidates: Vec<LinkCandidate>,
}

#[derive(Serialize, ToSchema, Debug, PartialEq)]
pub struct LinkReason {
    /// `tie` (`count` charges fit equally well) | `out_of_margin` (`rule`'s margin is `min`–`max`).
    pub code: String,
    pub count: i32,
    pub rule: Option<String>,
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct LinkCandidate {
    pub rule_id: Uuid,
    /// `YYYY-MM-DD`.
    pub occurrence_date: String,
    /// Occurrence day minus the movement's local day.
    pub days: i64,
    pub description: String,
    pub category_name: Option<String>,
    pub category_icon: Option<String>,
    pub category_color: Option<String>,
    /// Planned, positive (a variable charge: its latest amount).
    pub amount: String,
    pub currency: String,
    pub variable: bool,
    /// `pending` (not made yet) | `created` (made, no bank movement yet).
    pub status: String,
    /// Linked to the caller's merchant rule for this movement's merchant.
    pub linked: bool,
    /// Linked to another merchant rule: "remember" would be refused.
    pub linked_elsewhere: bool,
    /// Bank amount minus planned amount, both positive.
    pub difference: String,
}

struct Mail {
    id: Uuid,
    msgid: i64,
    booked: bool,
    flag: Option<String>,
    related: Vec<i64>,
    txn: Option<ParsedTxn>,
}

async fn mail(tx: &mut PgConnection, id: Uuid) -> Result<Mail, AppError> {
    let r = sqlx::query!(
        "SELECT id, x_gm_msgid, booked_at, flag, related, parsed FROM inbound_message
         WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(tx)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(Mail {
        id: r.id,
        msgid: r.x_gm_msgid,
        booked: r.booked_at.is_some(),
        flag: r.flag,
        related: r.related,
        txn: r.parsed.as_ref().and_then(store::txn_from_json),
    })
}

struct Candidate {
    rule_id: Uuid,
    day: NaiveDate,
    days: i64,
    description: String,
    category_name: Option<String>,
    category_icon: Option<String>,
    category_color: Option<String>,
    /// Positive.
    planned: Decimal,
    variable: bool,
    /// The occurrence entry, when already made.
    entry: Option<Uuid>,
    bank_rule_id: Option<Uuid>,
    tolerance: Option<Decimal>,
    match_days: i16,
}

struct Found {
    account_name: String,
    kind: money::Kind,
    /// The caller's merchant rule for the movement's merchant.
    merchant_rule: Option<Uuid>,
    list: Vec<Candidate>,
}

/// The occurrences the movement may fulfil: same account (one the caller owns, as the importer's account map only
/// maps those) and kind, within `WINDOW` days; made ones only while no bank movement fulfils them.
async fn find(tx: &mut PgConnection, tz: &str, txn: &ParsedTxn) -> Result<Option<Found>, AppError> {
    let kind = match txn.kind {
        Kind::Expense => money::Kind::Expense,
        Kind::Income => money::Kind::Income,
        _ => return Ok(None),
    };
    let Some(key) = account_key(txn) else {
        return Ok(None);
    };
    let account = match store::account_map(tx).await?.get(&key) {
        Some((id, currency)) if currency == txn.currency => *id,
        _ => return Ok(None),
    };
    let account_name = sqlx::query_scalar!(
        "SELECT name FROM account WHERE id = $1 AND owner_id = pw_uid()",
        account
    )
    .fetch_one(&mut *tx)
    .await?;
    let rules = sqlx::query!(
        r#"SELECT r.id, r.description, r.variable, r.bank_rule_id, r.amount_tolerance, r.match_days,
                  c.name AS "category_name?", c.icon AS "category_icon?", c.color AS "category_color?"
           FROM recurrence_rule r JOIN account a ON a.id = r.account_id LEFT JOIN category c ON c.id = r.category_id
           WHERE r.account_id = $1 AND r.kind = $2 AND a.owner_id = pw_uid()"#,
        account,
        kind.as_str()
    )
    .fetch_all(&mut *tx)
    .await?;
    let merchant_rule = sqlx::query_scalar!(
        "SELECT id FROM bank_rule WHERE owner_id = pw_uid() AND merchant_norm = $1",
        store::normalise_merchant(&txn.merchant)
    )
    .fetch_optional(&mut *tx)
    .await?;
    let day = crate::state::local_date(crate::chrono_bridge::dt_out(txn.occurred_at), tz);
    let (from, to) = (day - Days::new(WINDOW), day + Days::new(WINDOW));
    let ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
    let made = store::made_occurrences(tx, &ids, from, to, account, kind.as_str()).await?;
    let pending =
        crate::routes::planning::rule_occurrences(tx, tz, None, Some(account), from, to).await?;
    let occurrences = made
        .into_iter()
        .filter(|m| m.open)
        .map(|m| (m.rule_id, m.day, m.amount.abs(), Some(m.id)))
        .chain(
            pending
                .into_iter()
                .map(|o| (o.rule_id, o.day, o.amount, None)),
        );
    let mut list: Vec<Candidate> = occurrences
        .filter_map(|(rule, d, planned, entry)| {
            let r = rules.iter().find(|r| r.id == rule)?;
            Some(Candidate {
                rule_id: rule,
                day: d,
                days: (d - day).num_days(),
                description: r.description.clone(),
                category_name: r.category_name.clone(),
                category_icon: r.category_icon.clone(),
                category_color: r.category_color.clone(),
                planned,
                variable: r.variable,
                entry,
                bank_rule_id: r.bank_rule_id,
                tolerance: r.amount_tolerance,
                match_days: r.match_days,
            })
        })
        .collect();
    list.sort_by(|a, b| {
        (a.days.abs(), a.days, &a.description, a.rule_id).cmp(&(
            b.days.abs(),
            b.days,
            &b.description,
            b.rule_id,
        ))
    });
    Ok(Some(Found {
        account_name,
        kind,
        merchant_rule,
        list,
    }))
}

/// What the importer saw among the charges linked to the merchant (see `importer::pick`): every one in its date
/// margin is outside its amount margin (the closest named), or several fit equally well.
fn reason(list: &[Candidate], amount: Decimal, merchant_rule: Option<Uuid>) -> Option<LinkReason> {
    let gap = |c: &Candidate| (c.planned - amount).abs();
    let fits: Vec<&Candidate> = list
        .iter()
        .filter(|c| {
            merchant_rule.is_some()
                && c.bank_rule_id == merchant_rule
                && c.days.abs() <= i64::from(c.match_days.max(0))
        })
        .collect();
    let inside: Vec<&&Candidate> = fits
        .iter()
        .filter(|c| c.tolerance.is_none_or(|t| gap(c) <= t))
        .collect();
    if inside.is_empty() {
        let c = fits.iter().min_by_key(|c| gap(c))?;
        let t = c.tolerance?;
        return Some(LinkReason {
            code: "out_of_margin".into(),
            count: 1,
            rule: Some(c.description.clone()),
            min: Some(money::fmt2((c.planned - t).max(Decimal::ZERO))),
            max: Some(money::fmt2(c.planned + t)),
        });
    }
    let key = |c: &Candidate| (gap(c), c.days.abs());
    let best = inside.iter().map(|c| key(c)).min()?;
    let count = inside.iter().filter(|c| key(c) == best).count();
    (count >= 2).then(|| LinkReason {
        code: "tie".into(),
        count: count as i32,
        rule: None,
        min: None,
        max: None,
    })
}

pub async fn candidates(
    tx: &mut PgConnection,
    tz: &str,
    id: Uuid,
) -> Result<LinkCandidatesOut, AppError> {
    let m = mail(tx, id).await?;
    let none = LinkCandidatesOut {
        account_name: None,
        kind: None,
        reason: None,
        candidates: Vec::new(),
    };
    let Some(txn) = m.txn.filter(|_| !m.booked) else {
        return Ok(none);
    };
    let Some(f) = find(tx, tz, &txn).await? else {
        return Ok(none);
    };
    Ok(LinkCandidatesOut {
        account_name: Some(f.account_name),
        kind: Some(f.kind.as_str().to_owned()),
        reason: reason(&f.list, txn.amount, f.merchant_rule),
        candidates: f
            .list
            .into_iter()
            .map(|c| LinkCandidate {
                rule_id: c.rule_id,
                occurrence_date: c.day.to_string(),
                days: c.days,
                linked: f.merchant_rule.is_some() && c.bank_rule_id == f.merchant_rule,
                linked_elsewhere: c.bank_rule_id.is_some() && c.bank_rule_id != f.merchant_rule,
                description: c.description,
                category_name: c.category_name,
                category_icon: c.category_icon,
                category_color: c.category_color,
                amount: money::fmt2(c.planned),
                currency: txn.currency.to_owned(),
                variable: c.variable,
                status: if c.entry.is_some() {
                    "created"
                } else {
                    "pending"
                }
                .into(),
                difference: money::fmt2(txn.amount - c.planned),
            })
            .collect(),
    })
}

/// What a link changed, kept on the mail until undone.
#[derive(Serialize, Deserialize)]
struct Undo {
    entry: Uuid,
    /// The occurrence entry as it was; absent when the link made it.
    before: Option<Before>,
    /// Every mail it booked, with its `related` cluster and `wait_reason`.
    mails: Vec<(Uuid, Vec<i64>, Option<String>)>,
    rule: Uuid,
    /// The merchant rule the link joined the charge to, when it was not linked before.
    linked: Option<Uuid>,
    /// That merchant rule was made by the link, with this category (removed on undo only while still so).
    made_rule: bool,
    made_category: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Before {
    amount: Decimal,
    /// Microseconds since the epoch (timestamptz precision).
    occurred_at: i64,
    time_known: bool,
    review_state: String,
    import_sig: Option<String>,
}

/// Fulfils the occurrence of `rule` on `day` with the mail's movement (and, with `remember`, links the charge to
/// the merchant's rule, made if missing). One transaction: the caller commits.
pub async fn link(
    tx: &mut PgConnection,
    tz: &str,
    id: Uuid,
    rule: Uuid,
    day: NaiveDate,
    remember: bool,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let m = mail(tx, id).await?;
    if m.booked {
        return Err(AppError::Conflict("already_booked"));
    }
    let own = sqlx::query_scalar!(
        r#"SELECT a.owner_id = pw_uid() AS "own!" FROM recurrence_rule r JOIN account a ON a.id = r.account_id
           WHERE r.id = $1"#,
        rule
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if !own {
        return Err(AppError::Forbidden);
    }
    let txn = m
        .txn
        .filter(|_| m.flag.as_deref() == Some("posible_duplicado"))
        .ok_or(AppError::Validation("not_linkable"))?;
    let f = find(tx, tz, &txn)
        .await?
        .ok_or(AppError::Validation("not_linkable"))?;
    let c = f
        .list
        .iter()
        .find(|c| c.rule_id == rule && c.day == day)
        .ok_or(AppError::Validation("not_a_candidate"))?;
    let (merchant_rule, made_rule) = match (remember, f.merchant_rule) {
        (false, b) => (b, None),
        (true, Some(b)) => (Some(b), None),
        (true, None) => {
            let merchant = store::normalise_merchant(&txn.merchant);
            if merchant.is_empty() || merchant.chars().count() > 200 || merchant.contains('\0') {
                return Err(AppError::Validation("invalid_merchant"));
            }
            // The charge's category goes with it, when it is one the merchant rule may have. Without one the rule
            // only holds the link, which the importer accepts (it books by link, not by category).
            let b = sqlx::query!(
                "INSERT INTO bank_rule (owner_id, merchant_norm, origin, category_id)
                 VALUES (pw_uid(), $1, 'manual',
                         (SELECT c.id FROM recurrence_rule r JOIN category c ON c.id = r.category_id
                          WHERE r.id = $2 AND c.owner_id = pw_uid() AND NOT c.archived))
                 RETURNING id, category_id",
                merchant,
                rule
            )
            .fetch_one(&mut *tx)
            .await?;
            (Some(b.id), Some(b.category_id))
        }
    };
    let linked = match (remember, c.bank_rule_id) {
        (false, _) => None,
        (true, Some(b)) if Some(b) == merchant_rule => None,
        (true, Some(_)) => return Err(AppError::Conflict("linked_elsewhere")),
        (true, None) => merchant_rule,
    };
    if let Some(b) = linked {
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            rule,
            b
        )
        .execute(&mut *tx)
        .await?;
    }
    // this mail and the other mails of its movement still waiting flagged with it
    let mails = sqlx::query!(
        "SELECT id, related, wait_reason FROM inbound_message
         WHERE owner_id = pw_uid() AND booked_at IS NULL
           AND (id = $1 OR (flag = 'posible_duplicado' AND x_gm_msgid = ANY($2)))
         ORDER BY x_gm_msgid FOR UPDATE",
        m.id,
        &m.related
    )
    .fetch_all(&mut *tx)
    .await?;
    let ids: Vec<Uuid> = mails.iter().map(|r| r.id).collect();
    if !ids.contains(&m.id) || !store::claim(tx, &ids, now).await? {
        return Err(AppError::Conflict("already_booked"));
    }
    let amount = money::signed(f.kind, txn.amount);
    let (entry, before) = match c.entry {
        Some(e) => {
            let b = sqlx::query!(
                "SELECT amount, occurred_at, time_known, review_state, import_sig FROM entry
                 WHERE id = $1 AND inbound_message_id IS NULL FOR UPDATE",
                e
            )
            .fetch_optional(&mut *tx)
            .await?
            .map(|b| Before {
                amount: b.amount,
                occurred_at: b.occurred_at.timestamp_micros(),
                time_known: b.time_known,
                review_state: b.review_state,
                import_sig: b.import_sig,
            })
            .ok_or(AppError::Conflict("occurrence_taken"))?;
            // the user chose it: reviewed, whatever the amount
            store::fulfil_occurrence(
                tx,
                e,
                amount,
                crate::chrono_bridge::dt_out(txn.occurred_at),
                Some(m.id),
                "none",
            )
            .await?;
            (e, Some(b))
        }
        None => {
            let key = Some(format!("mail:{}", store::msg_id(m.msgid)));
            let e = store::insert_occurrence(
                tx,
                rule,
                day,
                amount,
                crate::chrono_bridge::dt_out(txn.occurred_at),
                key,
                Some(m.id),
                "none",
            )
            .await?;
            (e, None)
        }
    };
    // the fingerprint undo checks: any change to the entry after this refuses it
    store::seal(tx, &[entry]).await?;
    store::mark_booked(tx, &ids, Some(entry), now).await?;
    let undo = Undo {
        entry,
        before,
        mails: mails
            .into_iter()
            .map(|r| (r.id, r.related, r.wait_reason))
            .collect(),
        rule,
        linked,
        made_rule: made_rule.is_some(),
        made_category: made_rule.flatten(),
    };
    sqlx::query!(
        "UPDATE inbound_message SET flag = NULL, link_undo = CASE WHEN id = $2 THEN $3::jsonb END
         WHERE owner_id = pw_uid() AND id = ANY($1)",
        &ids,
        m.id,
        serde_json::to_value(&undo).map_err(|_| AppError::Internal)?
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// "Deshacer": puts back what `link` changed. 409 when there is nothing to undo, the entry is no longer the one
/// the link booked the mail into, or it changed since (`entry_changed`: undo it by hand).
pub async fn unlink(tx: &mut PgConnection, id: Uuid) -> Result<(), AppError> {
    let r = sqlx::query!(
        "SELECT entry_id, link_undo FROM inbound_message WHERE id = $1 AND owner_id = pw_uid() FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let u: Undo = r
        .link_undo
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| AppError::Internal)?
        .ok_or(AppError::Conflict("not_linked"))?;
    if r.entry_id != Some(u.entry) {
        return Err(AppError::Conflict("not_linked"));
    }
    let same = sqlx::query_scalar!(
        r#"SELECT import_sig IS NOT DISTINCT FROM pw_entry_sig(id) AS "same!" FROM entry WHERE id = $1 FOR UPDATE"#,
        u.entry
    )
    .fetch_optional(&mut *tx)
    .await?;
    if same != Some(true) {
        return Err(AppError::Conflict("entry_changed"));
    }
    for (mail, related, wait) in &u.mails {
        sqlx::query!(
            "UPDATE inbound_message SET booked_at = NULL, entry_id = NULL, flag = 'posible_duplicado', related = $2,
                    wait_reason = $3, link_undo = NULL
             WHERE id = $1 AND owner_id = pw_uid()",
            mail,
            related,
            wait.as_deref()
        )
        .execute(&mut *tx)
        .await?;
    }
    match u.before {
        Some(b) => {
            let at =
                DateTime::<Utc>::from_timestamp_micros(b.occurred_at).ok_or(AppError::Internal)?;
            sqlx::query!(
                "UPDATE entry SET amount = $2, occurred_at = $3, time_known = $4, review_state = $5,
                        import_sig = $6, inbound_message_id = NULL
                 WHERE id = $1",
                u.entry,
                b.amount,
                at,
                b.time_known,
                b.review_state,
                b.import_sig
            )
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query!("DELETE FROM entry WHERE id = $1", u.entry)
                .execute(&mut *tx)
                .await?;
        }
    }
    if let Some(b) = u.linked {
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = NULL WHERE id = $1 AND bank_rule_id = $2",
            u.rule,
            b
        )
        .execute(&mut *tx)
        .await?;
        // a rule the link made goes only while nothing else uses it and it is as the link made it
        if u.made_rule {
            sqlx::query!(
                "DELETE FROM bank_rule b WHERE b.id = $1 AND b.owner_id = pw_uid() AND b.tag_ids = '{}'
                   AND b.category_id IS NOT DISTINCT FROM $2
                   AND NOT EXISTS (SELECT 1 FROM recurrence_rule r WHERE r.bank_rule_id = b.id)",
                b,
                u.made_category
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(planned: &str, days: i64, tolerance: Option<&str>, linked: bool) -> Candidate {
        Candidate {
            rule_id: Uuid::nil(),
            day: NaiveDate::MIN,
            days,
            description: "Internet".into(),
            category_name: None,
            category_icon: None,
            category_color: None,
            planned: planned.parse().unwrap(),
            variable: false,
            entry: None,
            bank_rule_id: linked.then(Uuid::nil),
            tolerance: tolerance.map(|t| t.parse().unwrap()),
            match_days: 3,
        }
    }

    #[test]
    fn the_reason_is_what_the_importer_saw() {
        let m = Some(Uuid::nil());
        let amount: Decimal = "20000".parse().unwrap();
        // two equal fits tie; an unlinked or out-of-days charge does not count
        let tie = [
            c("19000", 1, None, true),
            c("21000", -1, None, true),
            c("20000", 0, None, false),
            c("20000", 5, None, true),
        ];
        assert_eq!(reason(&tie, amount, m).map(|r| r.count), Some(2));
        // all outside their margin: the closest one is named with its range
        let out = [
            c("27415", 0, Some("2000"), true),
            c("1000", 0, Some("500"), true),
        ];
        assert_eq!(
            reason(&out, amount, m),
            Some(LinkReason {
                code: "out_of_margin".into(),
                count: 1,
                rule: Some("Internet".into()),
                min: Some("25415.00".into()),
                max: Some("29415.00".into()),
            })
        );
        // one clear winner, or no merchant rule: nothing to explain
        assert_eq!(reason(&tie[..1], amount, m), None);
        assert_eq!(reason(&tie, amount, None), None);
    }
}
