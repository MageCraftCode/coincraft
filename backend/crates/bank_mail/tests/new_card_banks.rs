mod common;

use bank_mail::parse::{Outcome, classify};

#[test]
fn card_purchases_in_crc_and_usd() {
    for bank in ["bncr", "davivienda"] {
        for name in ["purchase-crc", "purchase-usd"] {
            common::check(bank, name);
        }
    }
}

#[test]
fn same_subject_without_purchase_marker_stays_unparsed() {
    for (bank, before, after) in [
        ("bncr", "*COMPRA*", "*ANULACION*"),
        ("davivienda", "realizada en:", "rechazada en:"),
    ] {
        let raw = common::raw(bank, "purchase-crc");
        let text = std::str::from_utf8(&raw).unwrap().replace(before, after);
        assert!(
            matches!(classify(text.as_bytes()), Outcome::Unparsed { .. }),
            "{bank}"
        );
    }
}

#[test]
fn malformed_or_zero_authorization_never_books() {
    for (bank, before, after) in [
        ("bncr", "7,230.50", "7.230,50"),
        ("davivienda", "3,420.50", "0.00"),
        (
            "davivienda",
            "3,420.50</strong>",
            "3,420.50</strong> fue rechazada",
        ),
    ] {
        let raw = common::raw(bank, "purchase-crc");
        let text = std::str::from_utf8(&raw).unwrap().replace(before, after);
        assert!(
            matches!(classify(text.as_bytes()), Outcome::Error { .. }),
            "{bank}"
        );
    }
}

#[test]
fn copied_notice_from_an_unrelated_sender_stays_unparsed() {
    for (bank, domain) in [("bncr", "bncr.fi.cr"), ("davivienda", "davivienda.cr")] {
        let raw = common::raw(bank, "purchase-crc");
        let text = std::str::from_utf8(&raw)
            .unwrap()
            .replace(domain, "example.test");
        assert!(
            matches!(classify(text.as_bytes()), Outcome::Unparsed { .. }),
            "{bank}"
        );
    }
}
