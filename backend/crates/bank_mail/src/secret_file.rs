//! Unattended app-password source: a private `KEY=value` file. Errors name path and key only.
use secrecy::SecretString;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use zeroize::Zeroizing;

pub fn read_password(path: &Path, key: &str) -> Result<SecretString, String> {
    let p = path.display();
    let mut f = std::fs::File::open(path).map_err(|e| format!("{p}: cannot open: {}", e.kind()))?;
    let md = f
        .metadata()
        .map_err(|e| format!("{p}: cannot stat: {}", e.kind()))?;
    if !md.is_file() {
        return Err(format!("{p}: not a regular file"));
    }
    if md.mode() & 0o177 != 0 {
        return Err(format!(
            "{p}: mode allows group/other access (need 0600 or 0400)"
        ));
    }
    // /proc/self is owned by the effective uid: std has no geteuid
    let me = std::fs::metadata("/proc/self")
        .map_err(|e| format!("cannot determine uid: {}", e.kind()))?
        .uid();
    if md.uid() != me {
        return Err(format!("{p}: not owned by the current user"));
    }
    // presized from fstat so reading never reallocates and leaves unzeroed copies
    let mut buf = Zeroizing::new(String::with_capacity(md.len() as usize + 1));
    f.read_to_string(&mut buf)
        .map_err(|e| format!("{p}: cannot read: {}", e.kind()))?;
    let mut hits = buf
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| *k == key);
    let (_, v) = hits
        .next()
        .ok_or_else(|| format!("{p}: key {key} is missing"))?;
    if hits.next().is_some() {
        return Err(format!("{p}: key {key} appears more than once"));
    }
    let v: Zeroizing<String> =
        Zeroizing::new(v.trim().chars().filter(|c| !c.is_whitespace()).collect());
    if v.is_empty() {
        return Err(format!("{p}: key {key} is empty"));
    }
    Ok(SecretString::from(v.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;
    use std::os::unix::fs::PermissionsExt;

    fn file(mode: u32, body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.env");
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        (d, p)
    }

    #[test]
    fn reads_right_key_and_strips_spaces() {
        let (_d, p) = file(0o600, "A=aaa\nGMAIL=abcd efgh ijkl mnop \nGMAIL_X=zzz\n");
        assert_eq!(
            read_password(&p, "GMAIL").unwrap().expose_secret(),
            "abcdefghijklmnop"
        );
    }

    #[test]
    fn refuses_loose_mode_without_leaking() {
        let (_d, p) = file(0o644, "K=sekret-value\n");
        let e = read_password(&p, "K").unwrap_err();
        assert!(e.contains("mode") && !e.contains("sekret"));
    }

    #[test]
    fn refuses_executable_mode() {
        let (_d, p) = file(0o700, "K=v\n");
        assert!(read_password(&p, "K").unwrap_err().contains("mode"));
    }

    #[test]
    fn symlink_is_judged_by_its_target() {
        let (d, ok) = file(0o600, "K=v1\n");
        let l = d.path().join("l");
        std::os::unix::fs::symlink(&ok, &l).unwrap();
        assert!(read_password(&l, "K").is_ok());
        std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_password(&l, "K").unwrap_err().contains("mode"));
    }

    #[test]
    fn refuses_non_regular_file() {
        let d = tempfile::tempdir().unwrap();
        assert!(
            read_password(d.path(), "K")
                .unwrap_err()
                .contains("regular")
        );
    }

    #[test]
    fn missing_empty_and_duplicate_key() {
        let (_d, p) = file(0o600, "K=one\nK=two\nE=\nO=other-secret\n");
        let dup = read_password(&p, "K").unwrap_err();
        assert!(dup.contains("more than once") && !dup.contains("one") && !dup.contains("two"));
        assert!(read_password(&p, "E").unwrap_err().contains("empty"));
        let miss = read_password(&p, "NOPE").unwrap_err();
        assert!(miss.contains("missing") && !miss.contains("other-secret"));
    }
    // wrong owner: needs chown (root); the uid check is a plain comparison, untested here.
}
