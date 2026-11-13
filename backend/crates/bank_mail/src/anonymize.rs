//! Turns a raw captured mail into a committable fixture: same MIME transport, no personal data.
//! Fails closed: every digit run of 5+ digits that is not an amount, date or time is replaced,
//! and what could not be judged is reported in `Residual`.
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::OnceLock;

#[derive(Debug, Default, Deserialize)]
pub struct Map {
    /// Seeds every fake; keep it in the (secret) map so reruns are byte-identical.
    pub seed: u64,
    /// A full 256-bit secret (the app's per-user key): when set, every fake is keyed by SHA-256(secret ‖ key) and
    /// `seed` is ignored. The CLI keeps the 64-bit `seed`, so committed fixtures stay byte-identical.
    #[serde(skip)]
    pub secret: Option<[u8; 32]>,
    #[serde(default)]
    pub emails: Vec<String>,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub numbers: Vec<(String, String)>,
    #[serde(default)]
    pub merchants: Vec<(String, String)>,
}

/// What the scrubber could not judge; counts and candidates only, never a real value except candidates.
#[derive(Debug, Default)]
pub struct Residual {
    /// 4-digit runs left unchanged that are not a year, amount, date or time.
    pub digit_runs: usize,
    /// Capitalised multi-word sequences not in the map (names, merchants, banks): review by eye.
    pub candidates: BTreeSet<String>,
}

#[derive(Debug)]
pub enum AnonError {
    Parse(&'static str),
    Charset(String),
}

impl fmt::Display for AnonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "cannot anonymize: {m}"),
            Self::Charset(c) => write!(f, "unsupported charset {c}"),
        }
    }
}

impl std::error::Error for AnonError {}

const FAKE_EMAIL: &str = "titular@example.com";
const FAKE_NAME: &str = "TITULAR PRUEBA";

pub fn anonymize(raw: &[u8], map: &Map) -> Result<Vec<u8>, AnonError> {
    anonymize_report(raw, map).map(|r| r.0)
}

/// Same output as `anonymize`, plus what was left for the human reviewer.
pub fn anonymize_report(raw: &[u8], map: &Map) -> Result<(Vec<u8>, Residual), AnonError> {
    let cx = Cx::new(map)?;
    let out = entity(raw, true, &cx)?;
    Ok((out, cx.res.into_inner()))
}

struct Pat {
    re: Regex,
    fake: String,
    bounded: bool, // no letter/digit may touch the match
}

struct Cx {
    pats: Vec<Pat>,
    last4: HashMap<String, String>, // real last 4 -> fake last 4, from map numbers
    seed: Seed,
    res: RefCell<Residual>,
}

/// Bank/UI words that make a capitalised phrase uninteresting for the reviewer.
const STOP: &[&str] = &[
    "banco",
    "bac",
    "credomatic",
    "promerica",
    "davibank",
    "scotiabank",
    "estimado",
    "estimada",
    "cliente",
    "notificación",
    "notificacion",
    "compra",
    "transacción",
    "transaccion",
    "tarjeta",
    "cuenta",
    "crédito",
    "credito",
    "débito",
    "debito",
    "monto",
    "fecha",
    "hora",
    "comercio",
    "autorización",
    "autorizacion",
    "referencia",
    "saldo",
    "disponible",
    "total",
    "pago",
    "gracias",
    "servicio",
    "aviso",
    "avisos",
    "información",
    "informacion",
    "costa",
    "rica",
    "ejemplo",
    "movimiento",
    "estado",
    "mensaje",
    "importante",
    "confidencial",
    "usuario",
    "banca",
    "línea",
    "linea",
    "internet",
    "transferencia",
    "depósito",
    "deposito",
    "retiro",
    "número",
    "numero",
    "detalle",
    "de",
    "la",
    "el",
    "del",
    "en",
];

const SEP: &str = r"(?:\s|&nbsp;|&#160;|_|<br\s*/?>)+";

/// One char of a name: accent- and entity-insensitive (`é`, `e`, `&eacute;`, `&#233;`).
fn char_pat(c: char) -> String {
    let lc = c.to_lowercase().next().unwrap_or(c);
    let (base, acc) = match lc {
        'a' | 'á' | 'à' | 'â' | 'ä' | 'ã' => ('a', "áàâäã"),
        'e' | 'é' | 'è' | 'ê' | 'ë' => ('e', "éèêë"),
        'i' | 'í' | 'ì' | 'î' | 'ï' => ('i', "íìîï"),
        'o' | 'ó' | 'ò' | 'ô' | 'ö' | 'õ' => ('o', "óòôöõ"),
        'u' | 'ú' | 'ù' | 'û' | 'ü' => ('u', "úùûü"),
        'n' | 'ñ' => ('n', "ñ"),
        'c' | 'ç' => ('c', "ç"),
        _ => return regex::escape(&c.to_string()),
    };
    format!("(?:[{base}{acc}]|&{base}(?:acute|grave|circ|uml|tilde|cedil);|&#x?[0-9a-fA-F]+;)")
}

fn words_pat(s: &str) -> String {
    let w: Vec<String> = s
        .split_whitespace()
        .map(|w| w.chars().map(char_pat).collect())
        .collect();
    format!("(?i){}", w.join(SEP))
}

fn email_pat(s: &str) -> String {
    let p: String = s
        .chars()
        .map(|c| {
            if c == '@' {
                "(?:@|%40|&#64;)".into()
            } else {
                regex::escape(&c.to_string())
            }
        })
        .collect();
    format!("(?i){p}")
}

/// Digits match with optional space/dash/dot between them, so `200-01-123` and `20001123` are one number.
fn num_pat(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_digit() || " -.".contains(c)) {
        let d: Vec<String> = s
            .chars()
            .filter(char::is_ascii_digit)
            .map(String::from)
            .collect();
        d.join(r"[ .\-]?")
    } else {
        regex::escape(s)
    }
}

fn sentinel(i: usize) -> String {
    format!(
        "\u{E000}{}",
        char::from_u32(0xE100 + i as u32).unwrap_or('\u{E100}')
    )
}

fn digits_of(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

impl Cx {
    fn new(map: &Map) -> Result<Self, AnonError> {
        let by_len = |mut v: Vec<(String, String)>| {
            v.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
            v
        };
        let mut specs: Vec<(String, String, bool)> = Vec::new();
        let one = |v: &[String], f: &str| {
            v.iter()
                .map(|a| (a.clone(), f.to_owned()))
                .collect::<Vec<_>>()
        };
        for (a, f) in by_len(one(&map.emails, FAKE_EMAIL)) {
            specs.push((email_pat(&a), f, false));
        }
        for (a, f) in by_len(one(&map.names, FAKE_NAME)) {
            specs.push((words_pat(&a), f, true));
        }
        for (a, f) in by_len(map.merchants.clone()) {
            specs.push((words_pat(&a), f, true));
        }
        let mut last4 = HashMap::new();
        for (a, f) in by_len(map.numbers.clone()) {
            let (da, df) = (digits_of(&a), digits_of(&f));
            if da.len() >= 4 && df.len() >= 4 {
                last4.insert(da[da.len() - 4..].to_owned(), df[df.len() - 4..].to_owned());
            }
            specs.push((num_pat(&a), f, true));
        }
        let mut pats = Vec::new();
        for (p, fake, bounded) in specs.into_iter().filter(|s| !s.0.is_empty()) {
            let re = Regex::new(&p).map_err(|_| AnonError::Parse("map entry too complex"))?;
            pats.push(Pat { re, fake, bounded });
        }
        Ok(Self {
            pats,
            last4,
            seed: Seed {
                legacy: map.seed,
                secret: map.secret,
            },
            res: RefCell::default(),
        })
    }

    /// Mapped values -> sentinels, so later scrubbing never touches a map-provided fake.
    fn apply_map(&self, s: &str) -> String {
        let mut s = s.to_owned();
        for (i, p) in self.pats.iter().enumerate() {
            let (mut out, mut last) = (String::new(), 0);
            for m in p.re.find_iter(&s) {
                if p.bounded
                    && (s[..m.start()]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_alphanumeric)
                        || s[m.end()..]
                            .chars()
                            .next()
                            .is_some_and(char::is_alphanumeric))
                {
                    continue;
                }
                out.push_str(&s[last..m.start()]);
                out.push_str(&sentinel(i));
                last = m.end();
            }
            out.push_str(&s[last..]);
            s = out;
        }
        s
    }

    fn restore(&self, s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c == '\u{E000}' {
                let i = it
                    .next()
                    .and_then(|c| (c as usize).checked_sub(0xE100))
                    .unwrap_or(0);
                out.push_str(self.pats.get(i).map_or("", |p| p.fake.as_str()));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Headers that must keep their structure (Content-*, Date, From): only mapped values change.
    fn map_only(&self, s: &str) -> String {
        self.restore(&self.apply_map(s))
    }

    /// Content-* headers: mapped values, any email, and digits of file names (boundaries must stay intact).
    fn structural(&self, raw: &str) -> String {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| {
            Regex::new(r#"(?i)(name(?:\*\d*)?\*?=)("[^"]*"|[^;\s"]+)"#).expect("static regex")
        });
        // 5+ digit runs anywhere but in a boundary value (it must still match the body delimiters)
        static RUNS: OnceLock<Regex> = OnceLock::new();
        let runs = RUNS.get_or_init(|| {
            Regex::new(r#"(?i)boundary\s*=\s*(?:"[^"]*"|[^;\s"]+)|\d{5,}"#).expect("static regex")
        });
        let s = emails(&self.map_only(raw));
        let s = runs.replace_all(&s, |c: &regex::Captures| {
            let m = &c[0];
            if m.as_bytes()[0].is_ascii_digit() {
                self.fake_run(m)
            } else {
                m.to_owned()
            }
        });
        re.replace_all(&s, |c: &regex::Captures| {
            let v = &c[2];
            let end = v
                .rfind('.')
                .filter(|&i| v.len() - i <= 6)
                .unwrap_or(v.len());
            format!(
                "{}{}{}",
                &c[1],
                fake_digits(&v[..end], &format!("fn{v}"), self.seed),
                &v[end..]
            )
        })
        .into_owned()
    }

    /// Path segments that look like tokens and every query value are replaced (tracking ids identify the user).
    fn scrub_urls(&self, t: &str) -> String {
        url_re()
            .replace_all(t, |c: &regex::Captures| {
                let u = &c[0];
                let (head, q) = u.split_once('?').map_or((u, None), |(b, q)| (b, Some(q)));
                let from = head.find("://").map_or(0, |i| i + 3);
                let host_end = head[from..].find('/').map_or(head.len(), |i| from + i);
                let path: Vec<String> = head[host_end..]
                    .split('/')
                    .map(|seg| {
                        let alnum = seg.chars().filter(|c| c.is_alphanumeric()).count();
                        let digits = seg.chars().filter(char::is_ascii_digit).count();
                        if alnum >= 12 || digits >= 5 {
                            fake_alnum(seg, &format!("seg{seg}"), self.seed)
                        } else {
                            seg.to_owned()
                        }
                    })
                    .collect();
                let mut out = format!("{}{}", &head[..host_end], path.join("/"));
                if let Some(q) = q {
                    let q: Vec<String> = q
                        .split('&')
                        .map(|p| {
                            p.split_once('=')
                                .map_or(p.to_owned(), |(k, _)| format!("{k}=x"))
                        })
                        .collect();
                    out.push('?');
                    out.push_str(&q.join("&"));
                }
                out
            })
            .into_owned()
    }

    /// Full pass for body text and Subject.
    fn text(&self, s: &str, html: bool) -> String {
        let s = self.scrub_urls(&emails(&self.apply_map(s)));
        let s = self.scrub(&s, html);
        self.candidates(&s, html);
        self.restore(&s)
    }

    fn fake4(&self, tail: &str) -> String {
        self.last4
            .get(tail)
            .cloned()
            .unwrap_or_else(|| fake_digits(tail, &format!("last4{tail}"), self.seed))
    }

    /// 5+ digit run: random prefix, last four keyed on the real last four (one card, one fake everywhere).
    fn fake_run(&self, tok: &str) -> String {
        let d = digits_of(tok);
        let (pre, tail) = d.split_at(d.len() - 4);
        let new = fake_digits(pre, &format!("run{d}"), self.seed) + &self.fake4(tail);
        let mut nd = new.chars();
        tok.chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    nd.next().unwrap_or(c)
                } else {
                    c
                }
            })
            .collect()
    }

    fn scrub(&self, text: &str, html: bool) -> String {
        let mut tags = if html { tag_ranges(text) } else { vec![] };
        if html {
            tags.extend(style_ranges(text));
        }
        let in_tag = |p: usize| tags.iter().any(|&(a, b)| p >= a && p <= b);
        // scrub_urls already replaced the token-like parts of every URL; its fakes must not count as residual
        let urls: Vec<(usize, usize)> = url_re()
            .find_iter(text)
            .map(|m| (m.start(), m.end()))
            .collect();
        let in_url = |p: usize| urls.iter().any(|&(a, b)| p >= a && p < b);
        let (mut out, mut last) = (String::new(), 0);
        for c in pattern().captures_iter(text) {
            let (g, new) = if let Some(g) = c.name("iban") {
                (g, self.fake_run(g.as_str()))
            } else if c.name("date").is_some() {
                continue;
            } else if let Some(g) = c.name("m4") {
                (g, self.fake4(g.as_str()))
            } else if let Some(g) = c.name("run") {
                let tok = g.as_str();
                let d = digits_of(tok);
                let prev = text[..g.start()].chars().next_back();
                let tagged = in_tag(g.start());
                let before = &text[..g.start()];
                if html
                    && text[g.end()..].starts_with(';')
                    && (before.ends_with("&#") || before.to_ascii_lowercase().ends_with("&#x"))
                {
                    continue; // numeric character reference, not data
                }
                let month_day_year = tok.split_once(',').is_some_and(|(day, year)| {
                    day.len() <= 2
                        && year.len() == 4
                        && (year.starts_with("19") || year.starts_with("20"))
                }) && prev == Some(' ')
                    && before.trim_end().ends_with(|c: char| c.is_alphabetic());
                if regexes().0.is_match(tok) || month_day_year {
                    continue; // date or time ("Nov 27,2025")
                } else if regexes().1.is_match(tok) {
                    if tagged {
                        continue; // width="60.00"
                    }
                    (g, fake_digits(tok, &format!("amt{tok}"), self.seed))
                } else if d.len() >= 5 {
                    if tagged && (prev == Some('#') || rgb_before(before)) {
                        continue; // color codes
                    }
                    (g, self.fake_run(tok))
                } else if d.len() == 4 && tok.len() == 4 && label_before(text, g.start()) {
                    (g, self.fake4(tok))
                } else {
                    let year = matches!(d.get(..2), Some("19" | "20"));
                    if d.len() == 4
                        && !year
                        && !in_url(g.start())
                        && !layout_attr(text, g.start(), g.end(), tagged, prev)
                    {
                        self.res.borrow_mut().digit_runs += 1;
                    }
                    continue;
                }
            } else {
                continue;
            };
            out.push_str(&text[last..g.start()]);
            out.push_str(&new);
            last = g.end();
        }
        out.push_str(&text[last..]);
        out
    }

    fn candidates(&self, text: &str, html: bool) {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| {
            Regex::new(r"\p{Lu}\p{Ll}+(?: \p{Lu}\p{Ll}+)+|\p{Lu}{2,}(?: \p{Lu}{2,})+")
                .expect("static regex")
        });
        let mut plain = text.to_owned();
        if html {
            for (a, b) in tag_ranges(text).into_iter().rev() {
                plain.replace_range(a..=b, "\n");
            }
        }
        let plain = decode_entities(&plain);
        let mut r = self.res.borrow_mut();
        r.candidates.extend(
            re.find_iter(&plain)
                .map(|m| m.as_str())
                .filter(|p| {
                    !p.split(' ')
                        .all(|w| STOP.contains(&w.to_lowercase().as_str()))
                })
                .map(str::to_owned),
        );
    }
}

/// Plain view for the candidate scan: `&nbsp;`/NBSP as space, named accents and numeric references as chars.
pub(crate) fn decode_entities(t: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)&(?:([a-z])(acute|grave|circ|uml|tilde|cedil)|#x([0-9a-f]+)|#(\d+)|(nbsp|amp));",
        )
        .expect("static regex")
    });
    re.replace_all(t, |c: &regex::Captures| {
        if let (Some(l), Some(k)) = (c.get(1), c.get(2)) {
            let (l, upper) = (l.as_str(), l.as_str().chars().all(char::is_uppercase));
            let r = match (
                l.to_ascii_lowercase().as_str(),
                k.as_str().to_ascii_lowercase().as_str(),
            ) {
                ("a", "acute") => 'á',
                ("e", "acute") => 'é',
                ("i", "acute") => 'í',
                ("o", "acute") => 'ó',
                ("u", "acute") => 'ú',
                ("n", "tilde") => 'ñ',
                ("u", "uml") => 'ü',
                _ => return l.to_string(),
            };
            return if upper {
                r.to_uppercase().collect()
            } else {
                r.to_string()
            };
        }
        let code = c
            .get(3)
            .and_then(|m| u32::from_str_radix(m.as_str(), 16).ok())
            .or_else(|| c.get(4).and_then(|m| m.as_str().parse().ok()));
        match (code.and_then(char::from_u32), c.get(5)) {
            (Some('\u{a0}'), _) | (_, Some(_)) => {
                if c.get(5)
                    .is_some_and(|m| m.as_str().eq_ignore_ascii_case("amp"))
                {
                    "&".into()
                } else {
                    " ".into()
                }
            }
            (Some(ch), _) => ch.to_string(),
            _ => String::new(),
        }
    })
    .replace('\u{a0}', " ")
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

#[derive(Clone, Copy)]
struct Seed {
    legacy: u64,
    secret: Option<[u8; 32]>,
}

impl Seed {
    /// The generator state for one value kind.
    fn mix(&self, key: &str) -> u64 {
        match self.secret {
            Some(s) => {
                use sha2::{Digest, Sha256};
                let h = Sha256::new().chain_update(s).chain_update(key).finalize();
                u64::from_le_bytes(h[..8].try_into().unwrap_or_default())
            }
            None => fnv(key) ^ self.legacy,
        }
    }
}

fn rng(key: &str, seed: Seed) -> impl FnMut() -> u64 {
    let mut x = seed.mix(key);
    move || {
        // splitmix64
        x = x.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}

/// Random chars of the same length and class (digit, lower, upper); other chars stay.
fn fake_alnum(s: &str, key: &str, seed: Seed) -> String {
    let mut next = rng(key, seed);
    s.chars()
        .map(|c| {
            let n = (next() % 26) as u8;
            if c.is_ascii_digit() {
                char::from(b'0' + n % 10)
            } else if c.is_ascii_lowercase() {
                char::from(b'a' + n)
            } else if c.is_ascii_uppercase() {
                char::from(b'A' + n)
            } else {
                c
            }
        })
        .collect()
}

/// Same digits-with-separators shape, random digits keyed on `key`; always differs from `s`.
fn fake_digits(s: &str, key: &str, seed: Seed) -> String {
    let mut next = rng(key, seed);
    let mut first = true;
    let mut out: Vec<char> = s
        .chars()
        .map(|c| match c.to_digit(10) {
            Some(d) => {
                let n = if first && d != 0 {
                    1 + next() % 9
                } else {
                    next() % 10
                };
                first = false;
                char::from_digit(n as u32, 10).unwrap_or('1')
            }
            None => c,
        })
        .collect();
    if let (true, Some(i)) = (
        out.iter().collect::<String>() == s,
        out.iter().position(char::is_ascii_digit),
    ) {
        let d = out[i].to_digit(10).unwrap_or(0);
        out[i] = char::from_digit(if d == 0 { 1 } else { d % 9 + 1 }, 10).unwrap_or('1');
    }
    out.into_iter().collect()
}

fn pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"\b(?P<iban>CR\d{2}(?:[ -]?\d{4}){4}[ -]?\d{2})",
            r"|(?:[Xx]{2,}|\*{2,})[ -]?(?P<m4>\d{4})\b",
            // a date is its own token: "10/11/2026 1234" must not merge into one digit run
            r"|(?P<date>\b(?:0?[1-9]|[12]\d|3[01])[/.\-](?:0?[1-9]|1[0-2])[/.\-](?:\d{4}|\d{2})\b)",
            // digit groups joined by . , / : - ; space/&nbsp; only before a 3-4 digit group, so "10/11/2026 10:35" stays two runs
            "|(?P<run>\\d+(?:[.,/:\\-]\\d+)*(?:(?: |\u{a0}|\u{202f}|&nbsp;)\\d{3,4}(?:[.,\\-]\\d+)*)*)",
        ))
        .expect("static regex")
    })
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https?://[^\s"'<>]+"#).expect("static regex"))
}

/// (date or time, amount), anchored on a whole run.
fn regexes() -> &'static (Regex, Regex) {
    static RE: OnceLock<(Regex, Regex)> = OnceLock::new();
    RE.get_or_init(|| {
        (
            Regex::new(
                r"^(?:(?:0?[1-9]|[12]\d|3[01])[/.\-](?:0?[1-9]|1[0-2])[/.\-](?:\d{2}|\d{4})|\d{4}[/.\-](?:0?[1-9]|1[0-2])[/.\-](?:0?[1-9]|[12]\d|3[01])|\d{1,2}:\d{1,2}(?::\d{1,2})?)$",
            )
            .expect("static regex"),
            Regex::new("^(?:\\d{1,3}(?:[.,\u{a0}\u{202f} ]|&nbsp;)\\d{3}(?:(?:[.,\u{a0}\u{202f} ]|&nbsp;)\\d{3})*[.,]\\d{2}|\\d+[.,]\\d{2})$")
                .expect("static regex"),
        )
    })
}

/// Layout numbers that are not data: `width="1000"`, `1000px`, `z-index:9999`, `#0066cc`.
fn layout_attr(t: &str, start: usize, end: usize, tagged: bool, prev: Option<char>) -> bool {
    if !tagged {
        return false;
    }
    let after = &t[end..];
    if ["px", "%", "pt", "em"].iter().any(|u| after.starts_with(u)) {
        return true;
    }
    let before = t[..start].trim_end_matches(['"', '\'']).to_lowercase();
    // a hex colour (`#E4002B`, `bgcolor="c8102e"`) can start with a letter, so `prev` alone misses it
    let stem = before.trim_end_matches(|c: char| c.is_ascii_hexdigit());
    let hex_colour = before.len() - stem.len() <= 6
        && (stem.ends_with('#')
            || ["background=", "bgcolor="]
                .iter()
                .any(|a| stem.trim_end_matches(['"', '\'']).ends_with(a)));
    prev == Some('#')
        || hex_colour
        || before.ends_with("rect(")
        || before.ends_with("sha")
        || before.ends_with(':')
        || [
            "width=",
            "height=",
            "colspan=",
            "rowspan=",
            "cellpadding=",
            "cellspacing=",
            "border=",
            "size=",
        ]
        .iter()
        .any(|a| before.ends_with(a))
}

fn rgb_before(before: &str) -> bool {
    let b = before.to_ascii_lowercase();
    b.ends_with("rgb(") || b.ends_with("rgba(")
}

/// Content of `<style>` blocks counts as markup.
fn style_ranges(t: &str) -> Vec<(usize, usize)> {
    let l = t.to_ascii_lowercase();
    let mut v = Vec::new();
    let mut from = 0;
    while let Some(a) = l[from..].find("<style") {
        let a = from + a;
        let Some(b) = l[a..].find("</style>") else {
            break;
        };
        v.push((a, a + b));
        from = a + b;
    }
    v
}

/// A card/account word earlier on the same line with no digit between it and the run.
fn label_before(t: &str, start: usize) -> bool {
    let line = t[..start].rfind('\n').map_or(0, |i| i + 1);
    let w = t[line..start].to_lowercase();
    ["tarjeta", "cuenta", "card"]
        .iter()
        .filter_map(|l| w.rfind(l).map(|i| i + l.len()))
        .max()
        .is_some_and(|e| !w[e..].bytes().any(|b| b.is_ascii_digit()))
}

/// Every address not already replaced by the map (bodies, attributes, `%40` in URLs).
fn emails(t: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)[a-z0-9._%+\-]+(?:@|%40|&#64;)[a-z0-9\-]+(?:\.[a-z0-9\-]+)*\.[a-z]{2,}")
            .expect("static regex")
    });
    re.replace_all(t, FAKE_EMAIL).into_owned()
}

/// Byte ranges of `<...>` so amounts in markup attributes (`width="60.00"`) are left alone.
fn tag_ranges(t: &str) -> Vec<(usize, usize)> {
    let b = t.as_bytes();
    let mut v = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'<' && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'/' || b[i + 1] == b'!')
        {
            match t[i..].find('>') {
                Some(e) => {
                    v.push((i, i + e));
                    i += e;
                }
                None => break,
            }
        }
        i += 1;
    }
    v
}

fn decode_qp(b: &[u8]) -> Vec<u8> {
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    while i < b.len() {
        if b[i] == b'=' {
            if b[i + 1..].starts_with(b"\r\n") {
                i += 3;
                continue;
            }
            if b[i + 1..].starts_with(b"\n") {
                i += 2;
                continue;
            }
            if let (Some(h), Some(l)) = (
                b.get(i + 1).and_then(|&c| hex(c)),
                b.get(i + 2).and_then(|&c| hex(c)),
            ) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn encode_qp(b: &[u8], eol: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() * 2);
    for (n, line) in b.split(|&c| c == b'\n').enumerate() {
        if n > 0 {
            out.extend_from_slice(eol.as_bytes());
        }
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut col = 0;
        for (i, &c) in line.iter().enumerate() {
            let lit = (33..=126).contains(&c) && c != b'='
                || (c == b' ' || c == b'\t') && i + 1 < line.len();
            let w = if lit { 1 } else { 3 };
            if col + w > 75 {
                out.extend_from_slice(b"=");
                out.extend_from_slice(eol.as_bytes());
                col = 0;
            }
            if lit {
                out.push(c);
            } else {
                out.extend_from_slice(format!("={c:02X}").as_bytes());
            }
            col += w;
        }
    }
    out
}

struct Header {
    name: String,
    raw: String, // name, folding and trailing eol exactly as captured
}

impl Header {
    fn value(&self) -> String {
        let v = &self.raw[self.name.len() + 1..];
        v.replace("\r\n", "").replace('\n', "").trim().to_owned()
    }
}

fn parse_headers(block: &str) -> Vec<Header> {
    let mut v: Vec<Header> = Vec::new();
    for line in block.split_inclusive('\n') {
        match v.last_mut() {
            Some(h) if line.starts_with([' ', '\t']) => h.raw.push_str(line),
            _ => v.push(Header {
                name: line.split(':').next().unwrap_or("").trim().to_owned(),
                raw: line.to_owned(),
            }),
        }
    }
    v
}

fn param(value: &str, key: &str) -> Option<String> {
    let l = value.to_ascii_lowercase();
    let i = l.find(&format!("{key}="))? + key.len() + 1;
    let rest = &value[i..];
    Some(match rest.strip_prefix('"') {
        Some(q) => q[..q.find('"')?].to_owned(),
        None => rest.split(';').next()?.trim().to_owned(),
    })
}

fn decode_subject(v: &str) -> String {
    let m = format!("Subject: {v}\r\n\r\n");
    mail_parser::MessageParser::default()
        .parse(m.as_bytes())
        .and_then(|m| m.subject().map(str::to_owned))
        .unwrap_or_else(|| v.to_owned())
}

fn charset_decode(b: &[u8], cs: &str) -> Result<String, AnonError> {
    match cs.to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "us-ascii" | "ascii" => {
            String::from_utf8(b.to_vec()).map_err(|_| AnonError::Charset(cs.into()))
        }
        // shortcut: windows-1252 treated as latin1 (differs only in 0x80-0x9f); add encoding_rs if a fixture needs it
        "iso-8859-1" | "latin1" | "windows-1252" => Ok(b.iter().map(|&c| c as char).collect()),
        _ => Err(AnonError::Charset(cs.into())),
    }
}

fn charset_encode(s: &str, cs: &str) -> Result<Vec<u8>, AnonError> {
    match cs.to_ascii_lowercase().as_str() {
        "iso-8859-1" | "latin1" | "windows-1252" => s
            .chars()
            .map(|c| u8::try_from(u32::from(c)).map_err(|_| AnonError::Charset(cs.into())))
            .collect(),
        _ => Ok(s.as_bytes().to_vec()),
    }
}

fn split_eol(b: &[u8]) -> (&[u8], &[u8]) {
    if let Some(r) = b.strip_suffix(b"\r\n") {
        (r, b"\r\n")
    } else if let Some(r) = b.strip_suffix(b"\n") {
        (r, b"\n")
    } else {
        (b, b"")
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn encode_subject(s: &str, eol: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    // RFC 2047: encoded words of at most 30 UTF-8 bytes, folded so every header line stays under 76
    let (mut words, mut cur) = (Vec::new(), String::new());
    for c in s.chars() {
        if cur.len() + c.len_utf8() > 30 {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    words.push(cur);
    let w: Vec<String> = words
        .iter()
        .map(|w| format!("=?utf-8?B?{}?=", STANDARD.encode(w)))
        .collect();
    w.join(&format!("{eol} "))
}

fn entity(data: &[u8], top: bool, cx: &Cx) -> Result<Vec<u8>, AnonError> {
    let eol = match data.iter().position(|&c| c == b'\n') {
        Some(i) if i > 0 && data[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    };
    let sep = format!("{eol}{eol}");
    let (head, body): (&[u8], &[u8]) = if data.starts_with(eol.as_bytes()) {
        (b"", &data[eol.len()..])
    } else if let Some(p) = find(data, sep.as_bytes()) {
        (&data[..p + eol.len()], &data[p + sep.len()..])
    } else {
        (data, b"")
    };
    // shortcut: headers read as lossy UTF-8; raw 8-bit header bytes are not preserved
    let headers = parse_headers(&String::from_utf8_lossy(head));
    let get = |n: &str| {
        headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(n))
            .map(Header::value)
    };
    let ctype = get("content-type").unwrap_or_else(|| "text/plain".into());
    let main = ctype
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let cte = get("content-transfer-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let charset = param(&ctype, "charset").unwrap_or_else(|| "us-ascii".into());

    let mut out = String::new();
    for h in &headers {
        let n = h.name.to_ascii_lowercase();
        if !top {
            out.push_str(&cx.structural(&h.raw));
        } else if n == "to" || n == "delivered-to" {
            out.push_str(&format!("{}: {FAKE_EMAIL}{eol}", h.name));
        } else if n == "message-id" {
            out.push_str(&format!(
                "{}: <{:016x}@example.com>{eol}",
                h.name,
                cx.seed.mix(&h.value())
            ));
        } else if n == "subject" {
            let s = cx.text(&decode_subject(&h.value()), false);
            out.push_str(&format!("{}: {}{eol}", h.name, encode_subject(&s, eol)));
        } else if n.starts_with("content-") {
            out.push_str(&cx.structural(&h.raw));
        } else if n == "from" || n == "date" || n == "mime-version" {
            out.push_str(&cx.map_only(&h.raw));
        }
    }
    let mut out = out.into_bytes();
    out.extend_from_slice(eol.as_bytes());

    let (body, tail) = split_eol(body);
    if let Some(b) = main
        .strip_prefix("multipart/")
        .and(param(&ctype, "boundary"))
    {
        out.extend(multipart(body, &b, cx)?);
    } else if main.starts_with("text/") {
        let raw = match cte.as_str() {
            "quoted-printable" => decode_qp(body),
            "base64" => STANDARD
                .decode(
                    body.iter()
                        .copied()
                        .filter(|c| !c.is_ascii_whitespace())
                        .collect::<Vec<_>>(),
                )
                .map_err(|_| AnonError::Parse("bad base64 body"))?,
            "" | "7bit" | "8bit" | "binary" => body.to_vec(),
            _ => return Err(AnonError::Parse("unknown transfer encoding")),
        };
        let text = cx.text(&charset_decode(&raw, &charset)?, main == "text/html");
        let bytes = charset_encode(&text, &charset)?;
        out.extend(match cte.as_str() {
            "quoted-printable" => encode_qp(&bytes, eol),
            "base64" => STANDARD
                .encode(&bytes)
                .as_bytes()
                .chunks(76)
                .collect::<Vec<_>>()
                .join(eol.as_bytes()),
            _ => bytes,
        });
    } else if main.starts_with("multipart/") {
        return Err(AnonError::Parse("multipart without boundary"));
    }
    // other types (attachments, nested messages) keep their headers but lose their content
    out.extend_from_slice(tail);
    Ok(out)
}

fn multipart(body: &[u8], boundary: &str, cx: &Cx) -> Result<Vec<u8>, AnonError> {
    let (open, close) = (format!("--{boundary}"), format!("--{boundary}--"));
    let (mut out, mut part, mut seen, mut done) = (Vec::new(), Vec::new(), false, false);
    for line in body.split_inclusive(|&c| c == b'\n') {
        let (l, _) = split_eol(line);
        let l = String::from_utf8_lossy(l);
        let l = l.trim_end();
        let is_delim = !done && (l == open || l == close);
        if is_delim && seen {
            let (p, eol) = split_eol(&part);
            out.extend(entity(p, false, cx)?);
            out.extend_from_slice(eol);
            part.clear();
        }
        if is_delim {
            seen = true;
            done = l == close;
            out.extend_from_slice(line);
        } else if seen && !done {
            part.extend_from_slice(line);
        } else {
            out.extend_from_slice(line); // preamble and epilogue
        }
    }
    if !done {
        return Err(AnonError::Parse("multipart not closed"));
    }
    Ok(out)
}

pub struct Batch {
    pub files: Vec<(String, Residual)>,
    pub leftover: usize,
}

/// Anonymizes every input into `out`. With unreviewed digit runs left and no `allow_residual`,
/// outputs are written as `<name>.residual` only, so nothing committable appears.
pub fn anonymize_files(
    inputs: &[std::path::PathBuf],
    map: &Map,
    out: &std::path::Path,
    allow_residual: bool,
) -> Result<Batch, Box<dyn std::error::Error>> {
    let mut seen = std::collections::HashSet::new();
    let mut done = Vec::new();
    for i in inputs {
        let name = i
            .file_name()
            .ok_or("input without a file name")?
            .to_string_lossy()
            .into_owned();
        // `.eml` is forbidden by leak-check, so anonymized output is `<stem>.fixture.txt`
        let name = std::path::Path::new(&name)
            .file_stem()
            .map_or(name.clone(), |s| s.to_string_lossy().into_owned());
        if !seen.insert(name.clone()) {
            return Err(format!("two inputs named {name}").into());
        }
        let (bytes, r) = anonymize_report(&std::fs::read(i)?, map)?;
        done.push((name, bytes, r));
    }
    let leftover: usize = done.iter().map(|d| d.2.digit_runs).sum();
    std::fs::create_dir_all(out)?;
    let suffix = if leftover > 0 && !allow_residual {
        ".residual"
    } else {
        ""
    };
    let mut files = Vec::new();
    for (name, bytes, r) in done {
        std::fs::write(out.join(format!("{name}.fixture.txt{suffix}")), bytes)?;
        files.push((name, r));
    }
    Ok(Batch { files, leftover })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    fn syn(name: &str) -> Vec<u8> {
        let p = format!("{}/tests/synthetic/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(p)
            .unwrap()
            .replace('\n', "\r\n")
            .into_bytes()
    }

    // Built from parts so no address literal sits in the source.
    fn email() -> String {
        ["ana.prueba", "example.org"].join("@")
    }

    fn map() -> Map {
        Map {
            seed: 7,
            secret: None,
            emails: vec![email()],
            names: vec!["ANA PRUEBA LOPEZ".into(), "ANA PRUEBA".into()],
            numbers: vec![(["7777", "0000"].join(" "), "8888 1111".into())],
            merchants: vec![("TIENDA FICTICIA SA".into(), "COMERCIO DE PRUEBA".into())],
        }
    }

    fn text_of(out: &[u8]) -> String {
        let m = MessageParser::default()
            .parse(out)
            .expect("output re-parses");
        let h = m.html_body().len();
        if h > 0 {
            (0..h)
                .filter_map(|i| m.body_html(i))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            (0..m.text_body().len())
                .filter_map(|i| m.body_text(i))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    fn head(out: &[u8]) -> String {
        let s = String::from_utf8_lossy(out).into_owned();
        s[..s.find("\r\n\r\n").unwrap()].to_string()
    }

    // 'd' for each digit, other chars kept: the shape of a number.
    fn shape(s: &str) -> String {
        s.chars()
            .map(|c| if c.is_ascii_digit() { 'd' } else { c })
            .collect()
    }

    #[test]
    fn qp_html_replaced_and_reencoded() {
        let raw = syn("qp_table.txt");
        let out = anonymize(&raw, &map()).unwrap();
        let t = text_of(&out);
        for real in [
            email().as_str(),
            "ANA PRUEBA",
            "4321",
            "TIENDA FICTICIA",
            "987654",
            "2222-3333",
        ] {
            assert!(!t.contains(real), "{real} survived");
        }
        assert!(t.contains("TITULAR PRUEBA") && t.contains("COMERCIO DE PRUEBA"));
        assert!(
            t.contains("Autorización"),
            "accents survive the QP round trip"
        );
        let h = head(&out);
        assert!(h.contains("Content-Transfer-Encoding: quoted-printable"));
        assert!(h.contains("charset=\"utf-8\""));
        let body = String::from_utf8(out[h.len() + 4..].to_vec()).unwrap();
        assert!(body.lines().all(|l| l.len() <= 76), "QP line too long");
        assert!(body.contains("=C3=B3"));
        assert!(!body.contains("\r\n\r\n=") && !body.contains(" \r\n"));
    }

    #[test]
    fn base64_part_replaced() {
        let out = anonymize(&syn("base64.txt"), &map()).unwrap();
        let t = text_of(&out);
        assert!(!t.contains("ANA PRUEBA") && !t.contains("7777") && !t.contains("5.000,00"));
        assert!(t.contains("TITULAR PRUEBA") && t.contains('₡'));
        assert!(head(&out).contains("Content-Transfer-Encoding: base64"));
    }

    #[test]
    fn multipart_boundaries_kept() {
        let out = anonymize(&syn("multipart.txt"), &map()).unwrap();
        let s = String::from_utf8(out.clone()).unwrap();
        assert!(s.contains("boundary=\"=_fake_boundary_01\""));
        assert_eq!(s.matches("\r\n--=_fake_boundary_01\r\n").count(), 2);
        assert!(s.contains("\r\n--=_fake_boundary_01--"));
        assert!(s.contains("This is a multi-part message."));
        assert!(s.contains("charset=iso-8859-1") && s.contains("Content-Transfer-Encoding: 7bit"));
        let m = MessageParser::default().parse(&out).unwrap();
        assert_eq!(m.text_body().len(), 1);
        assert!(!s.contains("55667788") && !s.contains("ANA PRUEBA"));
    }

    #[test]
    fn amount_format_kept() {
        let out = anonymize(&syn("qp_table.txt"), &map()).unwrap();
        let t = text_of(&out);
        let at = t.find("USD ").unwrap() + 4;
        let new: String = t[at..].chars().take_while(|&c| c != '<').collect();
        assert_eq!(shape(&new), shape("1,234.56"));
        assert_ne!(new, "1,234.56");
    }

    #[test]
    fn qp_soft_break_amount() {
        let raw = b"From: a <a@banco-ejemplo.test>\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nMonto 1.2=\r\n34,56 CRC fin\r\n";
        let out = anonymize(raw, &Map::default()).unwrap();
        let t = MessageParser::default()
            .parse(&out)
            .unwrap()
            .body_text(0)
            .unwrap()
            .to_string();
        let n: String = t["Monto ".len()..]
            .chars()
            .take_while(|&c| c != ' ')
            .collect();
        assert_eq!(shape(&n), "d.ddd,dd");
        assert_ne!(n, "1.234,56");
        assert!(t.trim_end().ends_with("CRC fin"));
        let body = &out[head(&out).len() + 4..];
        assert!(body.split(|&b| b == b'\n').all(|l| l.len() <= 77));
    }

    #[test]
    fn same_number_same_fake() {
        let a = anonymize(&syn("qp_table.txt"), &map()).unwrap();
        let raw_b = b"From: a <a@banco-ejemplo.test>\r\nContent-Type: text/plain\r\n\r\nPago con tarjeta ****4321 ok\r\n";
        let b = anonymize(raw_b, &map()).unwrap();
        let fa = text_of(&a);
        let i = fa.find("**** ").unwrap() + 5;
        let fake = &fa[i..i + 4];
        assert_ne!(fake, "4321");
        assert!(text_of(&b).contains(&format!("****{fake}")));
    }

    #[test]
    fn headers_policy() {
        let out = anonymize(&syn("qp_table.txt"), &map()).unwrap();
        let h = head(&out);
        for gone in [
            "Received",
            "DKIM-",
            "ARC-",
            "Authentication-Results",
            "X-Mailer",
            "Reply-To",
            "real-id-123",
        ] {
            assert!(!h.contains(gone), "{gone} kept");
        }
        assert!(h.contains("\r\nTo: titular@example.com\r\n"));
        assert!(h.contains("\r\nDelivered-To: titular@example.com\r\n"));
        assert!(h.contains("Message-ID: <") && h.contains("@example.com>"));
        assert!(h.contains("From: Avisos Banco Ejemplo <avisos@banco-ejemplo.test>"));
        assert!(h.contains("Subject: Compra aprobada TITULAR PRUEBA"));
        assert!(
            h.contains("Date: Mon, 9 Nov 2026 10:00:00 -0600") && h.contains("MIME-Version: 1.0")
        );
    }

    #[test]
    fn deterministic() {
        let raw = syn("qp_table.txt");
        let a = anonymize(&raw, &map()).unwrap();
        assert_eq!(a, anonymize(&raw, &map()).unwrap());
        assert_ne!(a, anonymize(&raw, &Map { seed: 8, ..map() }).unwrap());
    }

    #[test]
    fn full_secret_keys_every_fake() {
        let raw = syn("qp_table.txt");
        let with = |b: u8| {
            anonymize(
                &raw,
                &Map {
                    secret: Some([b; 32]),
                    ..map()
                },
            )
            .unwrap()
        };
        assert_eq!(with(1), with(1));
        assert_ne!(with(1), with(2));
        // one differing byte anywhere in the 32 changes the fakes
        let mut k = [1u8; 32];
        k[31] = 9;
        assert_ne!(
            with(1),
            anonymize(
                &raw,
                &Map {
                    secret: Some(k),
                    ..map()
                }
            )
            .unwrap()
        );
        // and the secret replaces the 64-bit seed rather than adding to it
        assert_ne!(with(1), anonymize(&raw, &map()).unwrap());
    }

    // card-like groups built in code so no card-shaped literal sits in the source
    fn g(parts: &[&str]) -> String {
        parts.join(" ")
    }

    fn plain(body: &str) -> Vec<u8> {
        format!("From: a <a@banco-ejemplo.test>\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{body}\r\n").into_bytes()
    }

    fn run(body: &str, map: &Map) -> String {
        text_of(&anonymize(&plain(body), map).unwrap())
    }

    #[test]
    fn long_digit_runs_all_replaced() {
        let iban = format!(
            "IBAN {}",
            g(&["CR05", "0152", "0200", "1026", "2840", "66"])
        );
        let card = format!("Tarjeta {}", g(&["4111", "1111", "1111", "1234"]));
        let cases: [(&str, &str); 9] = [
            ("Cuenta 200123456789 saldo", "200123456789"),
            ("Cuenta 200-01-123-456789-1", "456789"),
            ("Cedula 112345678", "112345678"),
            ("Cedula 1-2345-6789", "2345"),
            ("SINPE a 88887777", "88887777"),
            (&iban, "0152"),
            (&iban, "66"),
            ("Referencia 12345678901234", "12345678901234"),
            (&card, "1234"),
        ];
        for (body, real) in cases {
            let t = run(body, &map());
            assert!(!t.contains(real), "{real} survived in {t}");
            assert_eq!(shape(t.trim_end()), shape(body), "shape changed: {t}");
        }
    }

    #[test]
    fn dates_times_and_amounts_survive_shape() {
        let t = run(
            "Fecha 10/11/2026 10:35 monto CRC5,000.00 <td width=\"60.00\">",
            &map(),
        );
        assert!(
            t.contains("10/11/2026 10:35") && t.contains("width=\"60.00\""),
            "{t}"
        );
        assert!(!t.contains("5,000.00") && t.contains("CRC") && !t.contains("CRC5,"));
    }

    #[test]
    fn date_then_digits_not_merged() {
        let (out, res) = anonymize_report(&plain("Fecha 10/11/2026 1234 fin"), &map()).unwrap();
        assert!(
            text_of(&out).contains("10/11/2026 1234"),
            "{}",
            text_of(&out)
        );
        assert_eq!(
            res.digit_runs, 1,
            "the 4-digit group is counted, not merged"
        );
    }

    #[test]
    fn implausible_dashed_triples_scrubbed() {
        let t = run("Ref 99-77-123456 y 10-11-2026", &map());
        assert!(!t.contains("99-77-123456"), "{t}");
        assert!(t.contains("10-11-2026"), "{t}");
    }

    #[test]
    fn month_13_run_is_not_a_date() {
        let t = run("Ref 12-13-2026 y 12-12-2026", &map());
        assert!(!t.contains("12-13-2026"), "{t}");
        assert!(t.contains("12-12-2026"), "{t}");
    }

    #[test]
    fn card_one_fake_in_every_context() {
        let body = format!(
            "Tarjeta {} / ****1234 / XXXX-1234 / Tarjeta terminada en 1234",
            g(&["4111", "1111", "1111", "1234"])
        );
        let t = run(&body, &map());
        let fake = &t[t.find("****").unwrap() + 4..][..4];
        assert_ne!(fake, "1234");
        assert_eq!(t.matches(fake).count(), 4, "{t}");
        let raw = b"From: a <a@banco-ejemplo.test>\r\nSubject: Compra ****1234\r\nContent-Type: text/plain\r\n\r\ncuerpo ****1234\r\n";
        let out = anonymize(raw, &map()).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(
            s.matches(&format!("****{}", &s[s.find("****").unwrap() + 4..][..4]))
                .count(),
            2
        );
    }

    #[test]
    fn map_fakes_kept_and_tie_to_masks() {
        let mut m = map();
        m.numbers = vec![(
            g(&["9876", "5432", "1098", "7654"]),
            g(&["4000", "1111", "2222", "3333"]),
        )];
        let t = run(
            &format!("Pago {} y ****7654", g(&["9876", "5432", "1098", "7654"])),
            &m,
        );
        assert!(
            t.contains(&g(&["4000", "1111", "2222", "3333"])) && t.contains("****3333"),
            "{t}"
        );
    }

    #[test]
    fn names_entities_order_accents() {
        let mut m = map();
        m.names = vec![
            "ANA".into(),
            "Pedro Pérez Solís".into(),
            "ANA PRUEBA LOPEZ".into(),
        ];
        let t = run(
            "A: ANA PRUEBA L&Oacute;PEZ, Pedro P&eacute;rez&nbsp;Sol&iacute;s, PEDRO PEREZ SOLIS, ana_prueba_lopez; Banana",
            &m,
        );
        assert!(
            !t.contains("PRUEBA L")
                && !t.contains("rez")
                && !t.contains("PEREZ")
                && !t.contains("ana_"),
            "{t}"
        );
        assert!(t.contains("Banana"), "word boundary");
    }

    #[test]
    fn urls_and_attributes_scrubbed() {
        let mut m = map();
        m.emails = vec![email()];
        let t = run(
            &format!(
                "<a href=\"https://track.banco-ejemplo.test/o?u=112345678&amp;t=AbC9xYz\">x</a><a href=\"tel:2222-3333\">t</a><img id=\"i987654321\"><a href=\"m?e={}%40example.org\">m</a>",
                "ana.prueba"
            ),
            &m,
        );
        for gone in [
            "AbC9xYz",
            "112345678",
            "2222-3333",
            "987654321",
            "ana.prueba",
        ] {
            assert!(!t.contains(gone), "{gone} survived: {t}");
        }
        assert!(t.contains("?u=x&amp;t=x"));
    }

    #[test]
    fn auth_code_behind_entity_label_and_inline_style() {
        let t = run(
            "Autorizaci&oacute;n</td><td style=\"padding:4px 8px;color:#333333\">987654</td>",
            &map(),
        );
        assert!(!t.contains("987654") && t.contains("color:#333333"), "{t}");
    }

    #[test]
    fn residual_reported() {
        let (_, r) = anonymize_report(
            &plain("Ref 7531, año 2026, <b>Juan Carlos Mora</b>"),
            &map(),
        )
        .unwrap();
        assert_eq!(r.digit_runs, 1);
        assert!(r.candidates.contains("Juan Carlos Mora"));
        let (_, r) = anonymize_report(&plain("todo limpio 10/11/2026"), &map()).unwrap();
        assert_eq!(r.digit_runs, 0);
    }

    #[test]
    fn long_subject_folds_and_decodes() {
        let subj =
            "Aviso de compra en establecimiento número uno con acentos áéíóú y más texto largo";
        let raw = format!(
            "From: a <a@banco-ejemplo.test>\r\nSubject: {subj}\r\nContent-Type: text/plain\r\n\r\nx\r\n"
        );
        let out = anonymize(raw.as_bytes(), &map()).unwrap();
        assert!(head(&out).split("\r\n").all(|l| l.len() <= 76));
        assert_eq!(
            MessageParser::default()
                .parse(&out)
                .unwrap()
                .subject()
                .unwrap(),
            subj
        );
    }

    #[test]
    fn unknown_transfer_encoding_refused() {
        let raw =
            b"Content-Type: text/plain\r\nContent-Transfer-Encoding: x-uuencode\r\n\r\nabc\r\n";
        assert!(anonymize(raw, &map()).is_err());
    }

    #[test]
    fn every_email_replaced() {
        let t = run(
            &format!(
                "<a href=\"mailto:{0}@{1}\">x</a> {2}@{1} <a href=\"https://t.banco-ejemplo.test/r?e={0}%40{1}\">m</a>",
                "otra.persona", "correo-ejemplo.test", "soporte"
            ),
            &map(),
        );
        assert!(
            !t.contains("otra.persona") && !t.contains("soporte") && !t.contains("correo-ejemplo"),
            "{t}"
        );
        assert_eq!(t.matches("titular@example.com").count(), 2);
        let out = anonymize(&syn("qp_table.txt"), &map()).unwrap();
        assert!(head(&out).contains("From: Avisos Banco Ejemplo <avisos@banco-ejemplo.test>"));
    }

    #[test]
    fn url_path_tokens_replaced() {
        let t = run(
            "<a href=\"https://t.banco-ejemplo.test/r/AbCdEfGhIjKlMnOp/ver/x123456/ok?u=1\">x</a>",
            &map(),
        );
        assert!(
            !t.contains("AbCdEfGhIjKlMnOp") && !t.contains("x123456"),
            "{t}"
        );
        assert!(t.contains("/ver/") && t.contains("/ok?u=x"));
    }

    #[test]
    fn attachment_filename_digits_randomised() {
        let raw = "From: a <a@banco-ejemplo.test>\r\nContent-Type: multipart/mixed; boundary=\"B1\"\r\n\r\n--B1\r\nContent-Type: application/pdf; name=\"Estado_20261110_123456.pdf\"\r\nContent-Disposition: attachment; filename=\"Estado_20261110_123456.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAA\r\n--B1--\r\n";
        let s = String::from_utf8(anonymize(raw.as_bytes(), &map()).unwrap()).unwrap();
        assert!(!s.contains("20261110") && !s.contains("123456"), "{s}");
        assert_eq!(s.matches("Estado_").count(), 2);
        assert_eq!(s.matches(".pdf\"").count(), 2);
        assert!(!s.contains("AAAA"));
    }

    #[test]
    fn four_digit_runs_in_tags_counted_but_layout_not() {
        let (_, r) = anonymize_report(
            &plain("<td width=\"1000\" style=\"top:1200px\" data-x=\"7531\">x</td>"),
            &map(),
        )
        .unwrap();
        assert_eq!(r.digit_runs, 1);
    }

    #[test]
    fn stopword_phrases_not_candidates() {
        let (_, r) =
            anonymize_report(&plain("Estimado Cliente, Juan Carlos Mora"), &map()).unwrap();
        assert!(
            !r.candidates.contains("Estimado Cliente") && r.candidates.contains("Juan Carlos Mora")
        );
    }

    #[test]
    fn residual_writes_nothing_committable() {
        let d = tempfile::tempdir().unwrap();
        let (i, o) = (d.path().join("in"), d.path().join("out"));
        std::fs::create_dir(&i).unwrap();
        std::fs::write(i.join("a.eml"), plain("Ref 7531")).unwrap();
        std::fs::write(i.join("b.eml"), plain("limpio")).unwrap();
        let inputs = [i.join("a.eml"), i.join("b.eml")];
        let b = anonymize_files(&inputs, &map(), &o, false).unwrap();
        assert_eq!(b.leftover, 1);
        let mut names: Vec<_> = std::fs::read_dir(&o)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["a.fixture.txt.residual", "b.fixture.txt.residual"]);
        let o2 = d.path().join("out2");
        let b = anonymize_files(&inputs, &map(), &o2, true).unwrap();
        assert_eq!(b.leftover, 1);
        assert!(o2.join("a.fixture.txt").exists() && o2.join("b.fixture.txt").exists());
    }

    #[test]
    fn hex_colour_with_leading_letter_not_residual() {
        let html = "<td style=\"color: #E4002B; background:#1075bb\">x</td>";
        let (_, r) = anonymize_report(&plain(html), &map()).unwrap();
        assert_eq!(r.digit_runs, 0);
    }

    #[test]
    fn masked_iban_tail_and_url_fakes() {
        let html = "<p>cuenta IBAN CR0301XXXXXXXXXXXX8723 por</p><div style=\"clip:rect(0,0,0,0)\"><a href=\"https://x.example/a/b3f9c1d2e4a5f6071829/r2287\">l</a></div>";
        let (out, r) = anonymize_report(&plain(html), &map()).unwrap();
        assert_eq!(r.digit_runs, 0);
        assert!(!text_of(&out).contains("8723"));
    }

    #[test]
    fn month_name_dates_and_loose_times_kept() {
        let out = text_of(
            &anonymize(
                &plain("<p>Fecha: Nov 27,2025, 00:00 y 21/11/2025 a las 16:22:1 y 15:2:39</p>"),
                &map(),
            )
            .unwrap(),
        );
        for k in ["Nov 27,2025", "16:22:1", "15:2:39"] {
            assert!(out.contains(k), "{k}: {out}");
        }
    }

    #[test]
    fn phone_shapes_scrubbed() {
        // assembled so no phone literal sits in the source (leak-check)
        let (a, b, c, d) = ("8742", "9595", "2295", "9797");
        let t = format!("<p>Llame {a}-{b} o {a} {b} o +506 {a} {b} o (506) {c}-{d}</p>");
        let out = text_of(&anonymize(&plain(&t), &map()).unwrap());
        for real in ["8742", "9595", "2295", "9797"] {
            assert!(!out.contains(real), "{real}: {out}");
        }
    }

    #[test]
    fn layout_noise_not_residual() {
        let html = "<style>td{width:1000px;z-index:9999;color:#3366ff}</style><table bgcolor=\"#0066cc\"><tr><td style=\"padding:12pt;font-size:1.5em;width:100%\">Monto &#8353;&nbsp;1,500.00 &#x20A1;</td><td width=\"1000\" style=\"color:rgb(255,255,255)\">Fecha 10/11/2026 &#128512;</td></tr></table>";
        let (_, r) = anonymize_report(&plain(html), &map()).unwrap();
        assert_eq!(r.digit_runs, 0);
        let out = anonymize(&plain(html), &map()).unwrap();
        let t = text_of(&out);
        assert!(
            t.contains("&#8353;")
                && t.contains("#0066cc")
                && t.contains("1000px")
                && t.contains("&#128512;"),
            "{t}"
        );
    }

    #[test]
    fn entity_encoded_names_are_candidates() {
        let (_, r) = anonymize_report(&plain("<p>Pedro P&eacute;rez</p><p>PEDRO&nbsp;PEREZ</p><p>Mar&iacute;a&#160;Sol&iacute;s</p>"), &map()).unwrap();
        for n in ["Pedro Pérez", "PEDRO PEREZ", "María Solís"] {
            assert!(
                r.candidates.contains(n),
                "{n} missing in {:?}",
                r.candidates
            );
        }
    }

    #[test]
    fn long_digits_scrubbed_in_style_id_and_style_block() {
        for html in [
            "<td style=\"margin:0 98765432\">x</td>",
            "<td id=\"98765432\">x</td>",
            "<style>.c{content:\"98765432\"}</style><p>x</p>",
        ] {
            assert!(!run(html, &map()).contains("98765432"), "{html}");
        }
    }

    #[test]
    fn entity_skip_needs_html_and_semicolon() {
        assert!(!run("ref &#12345678 fin", &map()).contains("12345678"));
        let plain_txt = b"From: a\r\nContent-Type: text/plain\r\n\r\nref &#12345678; fin\r\n";
        assert!(!text_of(&anonymize(plain_txt, &map()).unwrap()).contains("12345678"));
        assert!(run("x &#12345678; y", &map()).contains("&#12345678;"));
    }

    #[test]
    fn units_exempt_only_inside_markup() {
        let (_, r) = anonymize_report(&plain("<p>Ref 7531px</p>"), &map()).unwrap();
        assert_eq!(r.digit_runs, 1);
    }

    #[test]
    fn header_digit_runs_scrubbed_boundaries_kept() {
        let n = ["4000", "1234", "1234", "5678"].concat();
        let raw = format!(
            "From: a\r\nContent-Type: multipart/mixed; boundary=\"b{n}b\"\r\nContent-Description: Estado_{n}.pdf\r\n\r\n--b{n}b\r\nContent-Type: application/pdf\r\nContent-Description: {n}\r\nX-Ref: 99887766\r\n\r\nxx\r\n--b{n}b--\r\n"
        );
        let out = anonymize(raw.as_bytes(), &map()).unwrap();
        let t = String::from_utf8_lossy(&out);
        assert_eq!(t.matches(&n).count(), 3, "{t}"); // only boundary uses survive
        assert!(!t.contains("99887766"), "{t}");
    }
}
