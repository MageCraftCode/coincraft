use std::time::Duration;
use url::Url;

#[allow(clippy::result_unit_err)]
pub fn next_link(link: &str, request: &str, base: &str) -> Result<Option<String>, ()> {
    let mut in_url = false;
    for part in link.split(|c| match c {
        '<' => {
            in_url = true;
            false
        }
        '>' => {
            in_url = false;
            false
        }
        ',' => !in_url,
        _ => false,
    }) {
        let mut parts = part.trim().split(';');
        let url = parts.next().unwrap_or("").trim();
        let next = parts.any(|v| {
            v.trim()
                .strip_prefix("rel=")
                .map(|rels| {
                    rels.trim_matches('"')
                        .split_ascii_whitespace()
                        .any(|rel| rel == "next")
                })
                .unwrap_or(false)
        });
        if next {
            let url = url
                .strip_prefix('<')
                .and_then(|v| v.strip_suffix('>'))
                .ok_or(())?;
            return resolve(url, request, base).map(Some);
        }
    }
    Ok(None)
}
/// RFC 3986 resolution of a `Link` reference (the real source sends relative ones) against the
/// request URL; the NORMALIZED result must lie under the normalized `base` + "/".
fn resolve(reference: &str, request: &str, base: &str) -> Result<String, ()> {
    if reference
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(());
    }
    let url = Url::parse(request)
        .and_then(|r| r.join(reference))
        .map_err(|_| ())?;
    let mut root = Url::parse(base).map_err(|_| ())?.to_string();
    if !root.ends_with('/') {
        root.push('/');
    }
    if url.as_str().starts_with(&root) {
        Ok(url.into())
    } else {
        Err(())
    }
}

pub fn retry_after(v: Option<&str>, attempt: u32) -> Duration {
    let fallback = 1_u64.checked_shl(attempt).unwrap_or(u64::MAX);
    Duration::from_secs(v.and_then(|v| v.parse().ok()).unwrap_or(fallback).min(60))
}
