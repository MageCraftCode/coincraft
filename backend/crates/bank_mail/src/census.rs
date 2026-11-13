use crate::capture::clean;
use std::collections::HashMap;
use std::path::Path;

/// (domain, subject, count) from `index.tsv`, most frequent first.
pub fn census(dir: &Path) -> Result<Vec<(String, String, usize)>, std::io::Error> {
    let path = dir.join("index.tsv");
    let tsv = std::fs::read_to_string(&path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    let mut n: HashMap<(&str, &str), usize> = HashMap::new();
    for l in tsv.lines() {
        let mut c = l.splitn(4, '\t');
        if let (Some(dom), Some(subj)) = (c.nth(2), c.next()) {
            *n.entry((dom, subj)).or_default() += 1;
        }
    }
    let mut rows: Vec<_> = n
        .into_iter()
        .map(|((d, s), c)| (clean(d), clean(s), c))
        .collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| (&a.0, &a.1).cmp(&(&b.0, &b.1))));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    #[test]
    fn census_counts() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("index.tsv"),
            "1\td\tbac.cr\tAviso\n2\td\tbac.cr\tAviso\n3\td\tdavibank.cr\tOtro\n",
        )
        .unwrap();
        let rows = super::census(d.path()).unwrap();
        assert_eq!(
            rows,
            [
                ("bac.cr".into(), "Aviso".into(), 2),
                ("davibank.cr".into(), "Otro".into(), 1)
            ]
        );
    }
}
