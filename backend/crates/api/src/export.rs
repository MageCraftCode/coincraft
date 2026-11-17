//! CoinCraft's own export format: pure row building plus CSV and XLSX writers.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, XlsxError};
use time::macros::format_description;
use uuid::Uuid;

use crate::sharing::ViewEntry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    pub fn from_code(s: &str) -> Lang {
        if s == "es" { Lang::Es } else { Lang::En }
    }

    fn pick(self, es: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Es => es,
            Lang::En => en,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Expense,
    Income,
    Transfer,
    Adjustment,
}

impl ExportKind {
    // Not `FromStr`: the brief wants an Option, not a Result.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<ExportKind> {
        Some(match s {
            "expense" => ExportKind::Expense,
            "income" => ExportKind::Income,
            "transfer" => ExportKind::Transfer,
            "adjustment" => ExportKind::Adjustment,
            _ => return None,
        })
    }

    fn label(self, lang: Lang) -> &'static str {
        match self {
            ExportKind::Expense => lang.pick("Gasto", "Expense"),
            ExportKind::Income => lang.pick("Ingreso", "Income"),
            ExportKind::Transfer => lang.pick("Transferencia", "Transfer"),
            ExportKind::Adjustment => lang.pick("Ajuste", "Adjustment"),
        }
    }

    fn sheet(self, lang: Lang) -> &'static str {
        match self {
            ExportKind::Expense => lang.pick("Gastos", "Expenses"),
            ExportKind::Income => lang.pick("Ingresos", "Incomes"),
            ExportKind::Transfer => lang.pick("Transferencias", "Transfers"),
            ExportKind::Adjustment => lang.pick("Ajustes", "Adjustments"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: ExportKind,
    pub local: NaiveDateTime,
    pub time_known: bool,
    pub account: String,
    pub category: String,
    pub tags: String,
    pub amount: Decimal,
    pub currency: String,
    pub amount_main: Option<Decimal>,
    pub main_currency: String,
    pub description: String,
    /// (no, n, paid) of an installment entry; its label is added at write time, in the export's language.
    pub installment: Option<(i32, i32, i32)>,
    pub planned: bool,
    pub to_review: bool,
    pub latitude: Option<Decimal>,
    pub longitude: Option<Decimal>,
    pub id: Uuid,
    pub attachments: Vec<String>,
}

pub fn rows(
    entries: &[ViewEntry],
    accounts: &HashMap<Uuid, String>,
    tz: &chrono_tz::Tz,
    kinds: &[ExportKind],
    now: DateTime<Utc>,
) -> Vec<Row> {
    let mut sorted: Vec<&ViewEntry> = entries.iter().filter(|e| !e.is_split_parent).collect();
    sorted.sort_by_key(|e| (e.occurred_at, e.id));
    sorted
        .into_iter()
        .filter_map(|e| {
            // Only the request's explicit `exclude` applies here (the UI always sends it), never the stored set.
            // Like the totals: a transfer into an excluded account is an expense or income.
            let kind = match (e.pair_excluded, e.amount.is_sign_negative()) {
                (true, true) => "expense",
                (true, false) => "income",
                _ => e.kind.as_str(),
            };
            let kind = ExportKind::from_str(kind).filter(|k| kinds.contains(k))?;
            Some(Row {
                kind,
                local: tz
                    .from_utc_datetime(&e.occurred_at.naive_utc())
                    .naive_local(),
                time_known: e.time_known,
                account: accounts.get(&e.account_id).cloned().unwrap_or_default(),
                category: e
                    .category
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
                tags: e
                    .tags
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                amount: e.amount,
                currency: e.currency.clone(),
                amount_main: e
                    .amount_main
                    .map(|a| a.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)),
                main_currency: e.main_currency.clone(),
                description: e.description.clone(),
                installment: e.installment.as_ref().map(|i| (i.no, i.n, i.paid)),
                planned: e.occurred_at > now,
                to_review: matches!(e.review_state.as_str(), "unreviewed" | "guessed"),
                latitude: e.latitude,
                longitude: e.longitude,
                id: e.id,
                attachments: Vec::new(),
            })
        })
        .collect()
}

fn header(lang: Lang, with_attachments: bool) -> Vec<&'static str> {
    let mut h = vec![
        lang.pick("Fecha", "Date"),
        lang.pick("Tipo", "Type"),
        lang.pick("Cuenta", "Account"),
        lang.pick("Categoría", "Category"),
        lang.pick("Etiquetas", "Tags"),
        lang.pick("Monto", "Amount"),
        lang.pick("Divisa", "Currency"),
        lang.pick("Monto en divisa principal", "Amount in main currency"),
        lang.pick("Divisa principal", "Main currency"),
        lang.pick("Descripción", "Description"),
        lang.pick("Planificado", "Planned"),
        lang.pick("Por revisar", "To review"),
        lang.pick("Latitud", "Latitude"),
        lang.pick("Longitud", "Longitude"),
        "Id",
    ];
    if with_attachments {
        h.push(lang.pick("Adjuntos", "Attachments"));
    }
    h
}

fn flag(on: bool, lang: Lang) -> &'static str {
    if on { lang.pick("sí", "yes") } else { "" }
}

/// Two decimals, four when the stored value has more.
fn amount_text(a: Decimal) -> String {
    let n = a.normalize();
    if n.scale() > 2 {
        n.to_string()
    } else {
        format!("{a:.2}")
    }
}

/// Stops a spreadsheet from running a text cell as a formula.
fn guard(s: &str) -> String {
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_owned()
    }
}

fn date_text(r: &Row) -> String {
    let l = crate::chrono_bridge::naive_in(r.local);
    let f = if r.time_known {
        format_description!("[day]/[month]/[year repr:last_two] [hour]:[minute]")
    } else {
        format_description!("[day]/[month]/[year repr:last_two]")
    };
    l.format(f).expect("a local date formats")
}

/// The description plus the installment label ("Cuota 3/12", "Cancelación anticipada 3/12") in `lang`.
fn description_of(r: &Row, lang: Lang) -> String {
    let Some((no, n, paid)) = r.installment else {
        return r.description.clone();
    };
    let label = if no == 0 {
        format!(
            "{} {paid}/{n}",
            lang.pick("Cancelación anticipada", "Early payoff")
        )
    } else {
        format!("{} {no}/{n}", lang.pick("Cuota", "Installment"))
    };
    if r.description.is_empty() {
        label
    } else {
        format!("{} · {label}", r.description)
    }
}

pub fn csv(rows: &[Row], lang: Lang, with_attachments: bool) -> Vec<u8> {
    let mut w = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(vec![0xEF, 0xBB, 0xBF]);
    // Writing to a Vec cannot fail.
    let _ = w.write_record(header(lang, with_attachments));
    for r in rows {
        let mut rec = vec![
            date_text(r),
            r.kind.label(lang).to_owned(),
            guard(&r.account),
            guard(&r.category),
            guard(&r.tags),
            amount_text(r.amount),
            r.currency.clone(),
            r.amount_main.map(amount_text).unwrap_or_default(),
            r.main_currency.clone(),
            guard(&description_of(r, lang)),
            flag(r.planned, lang).to_owned(),
            flag(r.to_review, lang).to_owned(),
            r.latitude.map(|d| d.to_string()).unwrap_or_default(),
            r.longitude.map(|d| d.to_string()).unwrap_or_default(),
            r.id.to_string(),
        ];
        if with_attachments {
            rec.push(guard(&r.attachments.join(", ")));
        }
        let _ = w.write_record(rec);
    }
    w.into_inner().unwrap_or_default()
}

/// Excel rejects text cells over 32,767 characters.
fn cap(s: &str) -> &str {
    s.char_indices().nth(32_767).map_or(s, |(i, _)| &s[..i])
}

fn num(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}

pub fn xlsx(
    rows: &[Row],
    lang: Lang,
    kinds: &[ExportKind],
    with_attachments: bool,
) -> Result<Vec<u8>, XlsxError> {
    let money = Format::new().set_num_format("0.00");
    let bold = Format::new().set_bold();
    let date_time = Format::new().set_num_format("dd/mm/yy hh:mm");
    let date = Format::new().set_num_format("dd/mm/yy");
    let mut wb = Workbook::new();
    let mut seen = Vec::new();
    for &kind in kinds {
        if seen.contains(&kind) {
            continue;
        }
        seen.push(kind);
        let ws = wb.add_worksheet();
        ws.set_name(kind.sheet(lang))?;
        for (c, h) in header(lang, with_attachments).into_iter().enumerate() {
            ws.write_string_with_format(0, c as u16, h, &bold)?;
        }
        let mut total = Decimal::ZERO;
        let mut line = 0u32;
        for r in rows.iter().filter(|r| r.kind == kind) {
            line += 1;
            let l = r.local;
            let dt = ExcelDateTime::from_ymd(l.year() as u16, l.month() as u8, l.day() as u8)?
                .and_hms(l.hour() as u16, l.minute() as u8, 0)?;
            ws.write_datetime_with_format(
                line,
                0,
                &dt,
                if r.time_known { &date_time } else { &date },
            )?;
            ws.write_string(line, 1, r.kind.label(lang))?;
            ws.write_string(line, 2, cap(&r.account))?;
            ws.write_string(line, 3, cap(&r.category))?;
            ws.write_string(line, 4, cap(&r.tags))?;
            ws.write_number_with_format(line, 5, num(r.amount), &money)?;
            ws.write_string(line, 6, &r.currency)?;
            if let Some(a) = r.amount_main {
                ws.write_number_with_format(line, 7, num(a), &money)?;
                if !r.planned {
                    total += a;
                }
            }
            ws.write_string(line, 8, &r.main_currency)?;
            ws.write_string(line, 9, cap(&description_of(r, lang)))?;
            ws.write_string(line, 10, flag(r.planned, lang))?;
            ws.write_string(line, 11, flag(r.to_review, lang))?;
            if let Some(d) = r.latitude {
                ws.write_number(line, 12, num(d))?;
            }
            if let Some(d) = r.longitude {
                ws.write_number(line, 13, num(d))?;
            }
            ws.write_string(line, 14, cap(&r.id.to_string()))?;
            if with_attachments {
                ws.write_string(line, 15, cap(&r.attachments.join(", ")))?;
            }
        }
        ws.write_string_with_format(line + 1, 0, "Total", &bold)?;
        ws.write_number_with_format(line + 1, 7, num(total), &money)?;
    }
    wb.save_to_buffer()
}

pub fn file_name(from: NaiveDate, last: NaiveDate, ext: &str) -> String {
    format!("coincraft-{from}_{last}.{ext}")
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::str::FromStr;

    use calamine::{Data, Reader, Xlsx};

    use super::*;
    use crate::sharing::{ViewCategory, ViewTag};

    fn dd(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn ve(kind: &str, amount: &str, at: &str) -> ViewEntry {
        ViewEntry {
            id: Uuid::new_v4(),
            account_id: Uuid::nil(),
            kind: kind.into(),
            amount: dd(amount),
            currency: "CRC".into(),
            occurred_at: DateTime::parse_from_rfc3339(at).unwrap().to_utc(),
            time_known: true,
            description: String::new(),
            review_state: "none".into(),
            latitude: None,
            longitude: None,
            accuracy_m: None,
            fx_override: None,
            remind_at: None,
            amount_main: None,
            main_currency: "CRC".into(),
            transfer_pair_id: None,
            split_parent_id: None,
            is_split_parent: false,
            created_by_me: true,
            shared: false,
            one_sided_transfer: false,
            pair_excluded: false,
            source: None,
            original: None,
            installment: None,
            rule: None,
            category: None,
            tags: vec![],
        }
    }

    fn cr() -> chrono_tz::Tz {
        "America/Costa_Rica".parse().unwrap()
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-10T00:00:00Z")
            .unwrap()
            .to_utc()
    }

    const ALL: [ExportKind; 4] = [
        ExportKind::Expense,
        ExportKind::Income,
        ExportKind::Transfer,
        ExportKind::Adjustment,
    ];

    fn build(entries: &[ViewEntry]) -> Vec<Row> {
        rows(entries, &HashMap::new(), &cr(), &ALL, now())
    }

    fn parse(bytes: &[u8]) -> Vec<Vec<String>> {
        csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(&bytes[3..])
            .records()
            .map(|r| r.unwrap().iter().map(str::to_owned).collect())
            .collect()
    }

    #[test]
    fn csv_header_es_and_en() {
        let es = csv(&[], Lang::Es, false);
        assert_eq!(&es[..3], [0xEF, 0xBB, 0xBF]);
        assert_eq!(
            std::str::from_utf8(&es[3..]).unwrap(),
            "Fecha,Tipo,Cuenta,Categoría,Etiquetas,Monto,Divisa,Monto en divisa principal,Divisa principal,Descripción,Planificado,Por revisar,Latitud,Longitud,Id\r\n"
        );
        let en = csv(&[], Lang::from_code("fr"), true);
        assert_eq!(
            std::str::from_utf8(&en[3..]).unwrap(),
            "Date,Type,Account,Category,Tags,Amount,Currency,Amount in main currency,Main currency,Description,Planned,To review,Latitude,Longitude,Id,Attachments\r\n"
        );
    }

    #[test]
    fn row_values() {
        let mut e = ve("expense", "-1234.5", "2026-11-01T05:59:00Z");
        e.tags = vec![
            ViewTag {
                id: Uuid::nil(),
                name: "a".into(),
            },
            ViewTag {
                id: Uuid::nil(),
                name: "b,c".into(),
            },
        ];
        e.review_state = "unreviewed".into();
        let bytes = csv(&build(&[e.clone()]), Lang::Es, false);
        assert!(std::str::from_utf8(&bytes).unwrap().contains("\"a, b,c\""));
        let r = &parse(&bytes)[1];
        assert_eq!(r[0], "31/10/26 23:59");
        assert_eq!(r[1], "Gasto");
        assert_eq!(r[4], "a, b,c");
        assert_eq!(r[5], "-1234.50");
        assert_eq!(r[11], "sí");
        assert_eq!(r[14], e.id.to_string());
    }

    #[test]
    fn no_time_entry_shows_date_only() {
        let mut e = ve("expense", "-1", "2026-10-05T18:00:00Z");
        e.time_known = false;
        assert_eq!(parse(&csv(&build(&[e]), Lang::Es, false))[1][0], "05/10/26");
    }

    #[test]
    fn four_dp_amount_kept() {
        let mut e = ve("income", "1.2345", "2026-10-05T18:00:00Z");
        e.amount_main = Some(dd("10.005"));
        let r = &parse(&csv(&build(&[e]), Lang::En, false))[1];
        assert_eq!(r[5], "1.2345");
        assert_eq!(r[7], "10.01");
    }

    #[test]
    fn planned_flag() {
        let future = ve("expense", "-1", "2026-11-10T00:00:01Z");
        let same = ve("expense", "-1", "2026-11-10T00:00:00Z");
        let out = parse(&csv(&build(&[future, same]), Lang::Es, false));
        assert_eq!(out[1][10], "");
        assert_eq!(out[2][10], "sí");
    }

    #[test]
    fn split_parent_dropped_parts_kept() {
        let mut parent = ve("expense", "-10", "2026-10-05T18:00:00Z");
        parent.is_split_parent = true;
        let mut part = ve("expense", "-4", "2026-10-05T18:00:00Z");
        part.split_parent_id = Some(parent.id);
        let r = build(&[parent, part.clone()]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].id, part.id);
    }

    #[test]
    fn kinds_filter() {
        let es = [
            ve("expense", "-1", "2026-10-05T18:00:00Z"),
            ve("transfer", "-2", "2026-10-06T18:00:00Z"),
        ];
        let r = rows(&es, &HashMap::new(), &cr(), &[ExportKind::Transfer], now());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, ExportKind::Transfer);
    }

    #[test]
    fn installment_entries_get_a_label_in_the_export_language() {
        let inst = |no, paid| {
            Some(crate::sharing::ViewInstallment {
                plan_id: Uuid::nil(),
                no,
                n: 12,
                total: dd("100"),
                remaining_after: dd("50"),
                paid,
            })
        };
        let mut a = ve("expense", "-1", "2026-10-05T18:00:00Z");
        a.description = "nevera".into();
        a.installment = inst(3, 3);
        let mut b = ve("expense", "-1", "2026-10-06T18:00:00Z");
        b.installment = inst(4, 4);
        let mut c = ve("expense", "-1", "2026-10-07T18:00:00Z");
        c.description = "nevera".into();
        c.installment = inst(0, 4);
        let rows = build(&[a, b, c]);
        let es = parse(&csv(&rows, Lang::Es, false));
        assert_eq!(es[1][9], "nevera · Cuota 3/12");
        assert_eq!(es[2][9], "Cuota 4/12");
        assert_eq!(es[3][9], "nevera · Cancelación anticipada 4/12");
        let en = parse(&csv(&rows, Lang::En, false));
        assert_eq!(en[1][9], "nevera · Installment 3/12");
        assert_eq!(en[3][9], "nevera · Early payoff 4/12");
    }

    #[test]
    fn description_quoting_and_formula_guard() {
        let mut a = ve("expense", "-1", "2026-10-05T18:00:00Z");
        a.description = "=SUM(A1)".into();
        let mut b = ve("expense", "-1", "2026-10-06T18:00:00Z");
        b.description = "he said \"hi\", ok\nbye".into();
        let out = parse(&csv(&build(&[a, b]), Lang::Es, false));
        assert_eq!(out[1][9], "'=SUM(A1)");
        assert_eq!(out[2][9], "he said \"hi\", ok\nbye");
    }

    #[test]
    fn local_time_in_other_zone() {
        let tz: chrono_tz::Tz = "America/New_York".parse().unwrap();
        let es = [
            ve("expense", "-1", "2026-11-01T06:30:00Z"),
            ve("expense", "-1", "2026-11-01T05:30:00Z"),
        ];
        let r = rows(&es, &HashMap::new(), &tz, &ALL, now());
        let out = parse(&csv(&r, Lang::Es, false));
        assert_eq!(out[1][0], "01/11/26 01:30");
        assert_eq!(out[2][0], "01/11/26 01:30");
        assert!(r[0].local == r[1].local && es[1].id == r[0].id);
    }

    #[test]
    fn csv_round_trip() {
        let es: Vec<ViewEntry> = (0..6_i32)
            .map(|i| {
                let mut e = ve(
                    ["expense", "income", "transfer", "adjustment"][i as usize % 4],
                    &format!("{}.25", i * 7 - 9),
                    &format!("2026-10-0{}T12:00:00Z", i + 1),
                );
                e.category = Some(ViewCategory {
                    id: Uuid::nil(),
                    name: format!("C{i}"),
                    system: false,
                    original: None,
                    owner: None,
                });
                e
            })
            .collect();
        let out = parse(&csv(&build(&es), Lang::En, false));
        assert_eq!(out.len(), 7);
        for (e, r) in es.iter().zip(&out[1..]) {
            assert_eq!(r[14], e.id.to_string());
            assert_eq!(Decimal::from_str(&r[5]).unwrap(), e.amount);
            assert_eq!(r[0], format!("{} 06:00", e.occurred_at.format("%d/%m/%y")));
        }
    }

    #[test]
    fn xlsx_sheets_and_total() {
        let mut a = ve("expense", "-1234.5", "2026-10-05T18:00:00Z");
        a.amount_main = Some(dd("-1234.5"));
        let mut b = ve("expense", "-10", "2026-10-06T18:00:00Z");
        b.amount_main = Some(dd("-10.005"));
        let mut c = ve("expense", "-99", "2026-12-06T18:00:00Z");
        c.amount_main = Some(dd("-99"));
        let bytes = xlsx(
            &build(&[a, b, c]),
            Lang::Es,
            &[ExportKind::Expense, ExportKind::Income],
            false,
        )
        .unwrap();
        let mut wb: Xlsx<_> = calamine::open_workbook_from_rs(Cursor::new(bytes)).unwrap();
        assert_eq!(wb.sheet_names(), ["Gastos", "Ingresos"]);
        let g = wb.worksheet_range("Gastos").unwrap();
        assert!(matches!(g.get((1, 0)), Some(Data::DateTime(_))));
        assert_eq!(g.get((1, 5)), Some(&Data::Float(-1234.5)));
        assert_eq!(g.get((4, 0)), Some(&Data::String("Total".into())));
        assert_eq!(g.get((4, 7)), Some(&Data::Float(-1244.51)));
        let i = wb.worksheet_range("Ingresos").unwrap();
        assert_eq!(i.get((1, 7)), Some(&Data::Float(0.0)));
    }

    fn sheet_of(rows: &[Row], kinds: &[ExportKind], att: bool) -> calamine::Range<Data> {
        let bytes = xlsx(rows, Lang::En, kinds, att).unwrap();
        let mut wb: Xlsx<_> = calamine::open_workbook_from_rs(Cursor::new(bytes)).unwrap();
        wb.worksheet_range("Expenses").unwrap()
    }

    #[test]
    fn xlsx_long_text_truncated() {
        let mut e = ve("expense", "-1", "2026-10-05T18:00:00Z");
        e.description = "é".repeat(40_000);
        let g = sheet_of(&build(&[e]), &[ExportKind::Expense], false);
        match g.get((1, 9)) {
            Some(Data::String(t)) => assert_eq!(t.chars().count(), 32_767),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn xlsx_duplicate_kinds_one_sheet() {
        let k = [ExportKind::Expense, ExportKind::Expense];
        let bytes = xlsx(&[], Lang::En, &k, false).unwrap();
        let wb: Xlsx<_> = calamine::open_workbook_from_rs(Cursor::new(bytes)).unwrap();
        assert_eq!(wb.sheet_names(), ["Expenses"]);
    }

    #[test]
    fn attachments_column() {
        let mut r = build(&[ve("expense", "-1", "2026-10-05T18:00:00Z")]);
        r[0].attachments = vec!["x-a.pdf".into(), "x-b.png".into()];
        let out = parse(&csv(&r, Lang::En, true));
        assert_eq!(out[0][15], "Attachments");
        assert_eq!(out[1][15], "x-a.pdf, x-b.png");
        let g = sheet_of(&r, &[ExportKind::Expense], true);
        assert_eq!(g.get((0, 15)), Some(&Data::String("Attachments".into())));
        assert_eq!(
            g.get((1, 15)),
            Some(&Data::String("x-a.pdf, x-b.png".into()))
        );
    }

    #[test]
    fn guard_on_account_category_tags_and_lat_lon() {
        let mut e = ve("expense", "-1", "2026-10-05T18:00:00Z");
        e.category = Some(ViewCategory {
            id: Uuid::nil(),
            name: "+c".into(),
            system: false,
            original: None,
            owner: None,
        });
        e.tags = vec![ViewTag {
            id: Uuid::nil(),
            name: "@t".into(),
        }];
        e.latitude = Some(dd("9.9281"));
        e.longitude = Some(dd("-84.0907"));
        let acc = HashMap::from([(Uuid::nil(), "-acc".to_string())]);
        let r = rows(&[e], &acc, &cr(), &ALL, now());
        let out = parse(&csv(&r, Lang::Es, false));
        assert_eq!(out[1][2..5], ["'-acc", "'+c", "'@t"]);
        assert_eq!(out[1][12..14], ["9.9281", "-84.0907"]);
        let g = sheet_of(&r, &[ExportKind::Expense], false);
        assert_eq!(g.get((1, 2)), Some(&Data::String("-acc".into())));
        assert_eq!(g.get((1, 12)), Some(&Data::Float(9.9281)));
        assert_eq!(g.get((1, 13)), Some(&Data::Float(-84.0907)));
    }

    #[test]
    fn file_name_format() {
        let d = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        assert_eq!(
            file_name(d(10, 1), d(10, 31), "csv"),
            "coincraft-2026-10-01_2026-10-31.csv"
        );
    }
}
