use crate::anonymize::decode_entities;
use regex::Regex;
use std::{collections::HashMap, sync::OnceLock};

/// Values of the declared `labels`, from a cell next to the label in the same row, or from the next
/// single-cell row when the label sits alone in its row. First occurrence wins; other text is ignored.
// shortcut: nested tables are read leaf cell by leaf cell, an outer cell's own text is dropped; upgrade if a template needs it.
pub fn labelled<'a>(html: &str, labels: &[&'a str]) -> HashMap<&'a str, String> {
    static RE: OnceLock<[Regex; 2]> = OnceLock::new();
    let [tag, strip] = RE.get_or_init(|| {
        [
            Regex::new(r"(?is)<(/?)(tr|td|th)\b[^>]*>").expect("static regex"),
            Regex::new(r"(?s)<[^>]*>").expect("static regex"),
        ]
    });
    let text = |s: &str| {
        let t = decode_entities(&strip.replace_all(s, " "));
        t.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let find = |cell: &str| {
        let c = cell.trim_end_matches(':').trim();
        labels.iter().copied().find(|l| l.eq_ignore_ascii_case(c))
    };
    let mut out = HashMap::new();
    let mut pending: Option<&'a str> = None;
    let (mut row, mut start): (Vec<String>, Option<usize>) = (vec![], None);
    let mut flush = |row: &mut Vec<String>, pending: &mut Option<&'a str>| {
        let cells = std::mem::take(row);
        match cells.as_slice() {
            [] => {}
            [one] if one.is_empty() => {}
            // a label in the value row means the pending label has no value
            [one] => match (pending.take(), find(one)) {
                (Some(l), None) => {
                    out.entry(l).or_insert_with(|| one.clone());
                }
                (_, label) => *pending = label,
            },
            _ => {
                *pending = None;
                for w in cells.windows(2) {
                    if let (Some(l), None) = (find(&w[0]), find(&w[1])) {
                        out.entry(l).or_insert_with(|| w[1].clone());
                    }
                }
            }
        }
    };
    for m in tag.captures_iter(html) {
        let (whole, close, name) = (m.get(0).unwrap(), &m[1] == "/", m[2].to_ascii_lowercase());
        if name == "tr" {
            flush(&mut row, &mut pending);
            start = None;
        } else if !close {
            start = Some(whole.end());
        } else if let Some(s) = start.take() {
            row.push(text(&html[s..whole.start()]));
        }
    }
    flush(&mut row, &mut pending);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labelled_same_row() {
        let h = "<table><tr><td>Comercio:</td><td>Tienda &amp; Co</td></tr><tr><td>Monto</td><td> 5.00 </td></tr></table>";
        let m = labelled(h, &["Comercio", "Monto"]);
        assert_eq!(m["Comercio"], "Tienda & Co");
        assert_eq!(m["Monto"], "5.00");
    }

    #[test]
    fn labelled_consecutive_rows() {
        let h = "<tr><td><b>Fecha</b></td></tr><tr><td>01/11/2026</td></tr><tr><td>Hora</td></tr><tr><td></td></tr><tr><td>10:00</td></tr>";
        let m = labelled(h, &["Fecha", "Hora"]);
        assert_eq!(m["Fecha"], "01/11/2026");
        assert_eq!(m["Hora"], "10:00");
    }

    #[test]
    fn label_is_never_a_value() {
        let h = "<tr><td>Monto</td></tr><tr><td>Saldo</td></tr><tr><td>5</td></tr><tr><td>Hora</td><td>Saldo</td></tr>";
        let m = labelled(h, &["Monto", "Saldo", "Hora"]);
        assert_eq!(m.get("Monto"), None);
        assert_eq!(m["Saldo"], "5");
        assert_eq!(m.get("Hora"), None);
    }

    #[test]
    fn undeclared_label_ignored() {
        let h = "<tr><td>Saldo</td><td>9</td></tr><tr><td>Monto</td><td>5</td></tr>";
        let m = labelled(h, &["Monto"]);
        assert_eq!(m.len(), 1);
        assert_eq!(m["Monto"], "5");
    }
}
