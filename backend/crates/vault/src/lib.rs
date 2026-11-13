//! Envelope encryption for third-party credentials (ADR 0001).
//! Data is sealed with a fresh DEK; the DEK is wrapped by the current KEK version.
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use std::{collections::BTreeMap, fmt};
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum VaultError {
    BadKeyFile(String),
    UnknownKeyVersion(i32),
    Crypto,
    Rng,
}
impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadKeyFile(m) => write!(f, "bad KEK file: {m}"),
            Self::UnknownKeyVersion(v) => write!(f, "KEK version {v} not loaded"),
            Self::Crypto => f.write_str("decryption failed"),
            Self::Rng => f.write_str("OS random generator failed"),
        }
    }
}
impl std::error::Error for VaultError {}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|_| VaultError::Rng)?;
    Ok(b)
}

pub struct KeyRing {
    keys: BTreeMap<i32, Zeroizing<[u8; 32]>>,
}
impl fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRing")
            .field("versions", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub ciphertext: Vec<u8>,
    pub nonce: Vec<u8>,
    pub wrapped_dek: Vec<u8>,
    pub dek_nonce: Vec<u8>,
    pub key_version: i32,
}

impl KeyRing {
    /// One `version:base64(32 bytes)` per line; blank lines and CR ignored; highest version encrypts.
    pub fn parse(text: &str) -> Result<Self, VaultError> {
        let mut keys = BTreeMap::new();
        let lines = text.lines().map(str::trim).enumerate();
        for (n, line) in lines.filter(|(_, l)| !l.is_empty()) {
            let bad = |m: &str| VaultError::BadKeyFile(format!("line {}: {m}", n + 1));
            let (v, k) = line
                .split_once(':')
                .ok_or_else(|| bad("expected version:key"))?;
            let v: i32 = v.parse().map_err(|_| bad("version is not a number"))?;
            if v < 1 {
                return Err(bad("version must be >= 1"));
            }
            let raw = Zeroizing::new(STANDARD.decode(k).map_err(|_| bad("key is not base64"))?);
            let key: [u8; 32] = raw
                .as_slice()
                .try_into()
                .map_err(|_| bad("key must be 32 bytes"))?;
            if keys.insert(v, Zeroizing::new(key)).is_some() {
                return Err(bad("duplicate version"));
            }
        }
        if keys.is_empty() {
            return Err(VaultError::BadKeyFile("no keys".into()));
        }
        Ok(Self { keys })
    }

    pub fn current_version(&self) -> i32 {
        *self.keys.keys().next_back().unwrap_or(&0) // parse guarantees non-empty
    }

    fn key(&self, v: i32) -> Result<&[u8; 32], VaultError> {
        self.keys
            .get(&v)
            .map(|k| &**k)
            .ok_or(VaultError::UnknownKeyVersion(v))
    }

    pub fn seal(
        &self,
        plaintext: &[u8],
        owner: &str,
        kind: &str,
        id: &str,
    ) -> Result<Sealed, VaultError> {
        let dek = Zeroizing::new(random_bytes::<32>()?);
        let (ciphertext, nonce) = encrypt(&dek, plaintext, &data_aad(owner, kind, id))?;
        self.wrap(&dek, ciphertext, nonce, owner, kind, id)
    }

    pub fn open(
        &self,
        s: &Sealed,
        owner: &str,
        kind: &str,
        id: &str,
    ) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        let dek = self.unwrap_dek(s, owner, kind, id)?;
        let aad = data_aad(owner, kind, id);
        Ok(Zeroizing::new(decrypt(
            &dek,
            &s.ciphertext,
            &s.nonce,
            &aad,
        )?))
    }

    /// Re-wraps the DEK under the current KEK; data ciphertext is untouched.
    pub fn rewrap(
        &self,
        s: &Sealed,
        owner: &str,
        kind: &str,
        id: &str,
    ) -> Result<Sealed, VaultError> {
        let dek = self.unwrap_dek(s, owner, kind, id)?;
        self.wrap(&dek, s.ciphertext.clone(), s.nonce.clone(), owner, kind, id)
    }

    fn wrap(
        &self,
        dek: &[u8; 32],
        ciphertext: Vec<u8>,
        nonce: Vec<u8>,
        owner: &str,
        kind: &str,
        id: &str,
    ) -> Result<Sealed, VaultError> {
        let v = self.current_version();
        let (wrapped_dek, dek_nonce) = encrypt(self.key(v)?, dek, &wrap_aad(owner, kind, id, v))?;
        Ok(Sealed {
            ciphertext,
            nonce,
            wrapped_dek,
            dek_nonce,
            key_version: v,
        })
    }

    fn unwrap_dek(
        &self,
        s: &Sealed,
        owner: &str,
        kind: &str,
        id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, VaultError> {
        let kek = self.key(s.key_version)?;
        let aad = wrap_aad(owner, kind, id, s.key_version);
        let raw = Zeroizing::new(decrypt(kek, &s.wrapped_dek, &s.dek_nonce, &aad)?);
        let dek: [u8; 32] = raw.as_slice().try_into().map_err(|_| VaultError::Crypto)?;
        Ok(Zeroizing::new(dek))
    }
}

/// AAD parts are joined with '|', so none may contain '|': owner is a user UUID or
/// "instance", kind comes from a fixed list, id is a UUID.
fn data_aad(owner: &str, kind: &str, id: &str) -> Vec<u8> {
    debug_assert!(![owner, kind, id].iter().any(|p| p.contains('|')));
    format!("{owner}|{kind}|{id}").into_bytes()
}
/// Same '|' rule as `data_aad`.
fn wrap_aad(owner: &str, kind: &str, id: &str, v: i32) -> Vec<u8> {
    debug_assert!(![owner, kind, id].iter().any(|p| p.contains('|')));
    format!("{owner}|{kind}|{id}|{v}").into_bytes()
}
fn encrypt(key: &[u8; 32], msg: &[u8], aad: &[u8]) -> Result<(Vec<u8>, Vec<u8>), VaultError> {
    let nonce = random_bytes::<24>()?;
    let ct = cipher(key)?
        .encrypt(&XNonce::from(nonce), Payload { msg, aad })
        .map_err(|_| VaultError::Crypto)?;
    Ok((ct, nonce.to_vec()))
}
fn decrypt(key: &[u8; 32], ct: &[u8], nonce: &[u8], aad: &[u8]) -> Result<Vec<u8>, VaultError> {
    let nonce: [u8; 24] = nonce.try_into().map_err(|_| VaultError::Crypto)?;
    cipher(key)?
        .decrypt(&XNonce::from(nonce), Payload { msg: ct, aad })
        .map_err(|_| VaultError::Crypto)
}
// new_from_slice borrows the key, so no un-zeroized copy lands on the stack.
fn cipher(key: &[u8; 32]) -> Result<XChaCha20Poly1305, VaultError> {
    XChaCha20Poly1305::new_from_slice(key).map_err(|_| VaultError::Crypto)
}

#[cfg(test)]
mod tests {
    use super::*;
    const K1: &str = "1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const K2: &str = "2:AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

    #[test]
    fn round_trip() {
        let r = KeyRing::parse(K1).unwrap();
        let s = r.seal(b"hunter2", "u1", "imap_password", "s1").unwrap();
        assert_eq!(
            &*r.open(&s, "u1", "imap_password", "s1").unwrap(),
            b"hunter2"
        );
        assert_ne!(s.ciphertext, b"hunter2");
    }
    #[test]
    fn tamper_fails() {
        let r = KeyRing::parse(K1).unwrap();
        let mut s = r.seal(b"x", "u1", "k", "s1").unwrap();
        s.ciphertext[0] ^= 1;
        assert_eq!(r.open(&s, "u1", "k", "s1").unwrap_err(), VaultError::Crypto);
        let mut s = r.seal(b"x", "u1", "k", "s1").unwrap();
        s.wrapped_dek[0] ^= 1;
        assert_eq!(r.open(&s, "u1", "k", "s1").unwrap_err(), VaultError::Crypto);
    }
    #[test]
    fn aad_swap_between_users_fails() {
        let r = KeyRing::parse(K1).unwrap();
        let s = r.seal(b"x", "u1", "k", "s1").unwrap();
        assert!(r.open(&s, "u2", "k", "s1").is_err());
        assert!(r.open(&s, "u1", "other", "s1").is_err());
        assert!(r.open(&s, "u1", "k", "s2").is_err());
    }
    #[test]
    fn rotation_round_trip() {
        let old = KeyRing::parse(K1).unwrap();
        let s = old.seal(b"x", "u1", "k", "s1").unwrap();
        let both = KeyRing::parse(&format!("{K1}\n{K2}\n")).unwrap();
        assert_eq!(both.current_version(), 2);
        let r = both.rewrap(&s, "u1", "k", "s1").unwrap();
        assert_eq!(r.key_version, 2);
        assert_eq!(
            r.ciphertext, s.ciphertext,
            "rewrap must not touch data ciphertext"
        );
        let only_new = KeyRing::parse(K2).unwrap();
        assert_eq!(&*only_new.open(&r, "u1", "k", "s1").unwrap(), b"x");
        assert_eq!(
            only_new.open(&s, "u1", "k", "s1").unwrap_err(),
            VaultError::UnknownKeyVersion(1)
        );
    }
    #[test]
    fn version_in_wrap_aad() {
        let both = KeyRing::parse(&format!("{K1}\n{K2}")).unwrap();
        let mut s = both.seal(b"x", "u1", "k", "s1").unwrap();
        s.key_version = 1; // claim the other key
        assert!(both.open(&s, "u1", "k", "s1").is_err());
    }
    #[test]
    fn parse_tolerates_crlf_and_blank_lines() {
        assert_eq!(
            KeyRing::parse(&format!("{K1}\r\n\r\n{K2}\r\n\n"))
                .unwrap()
                .current_version(),
            2
        );
    }
    #[test]
    fn parse_rejects_bad_lines() {
        assert!(matches!(KeyRing::parse(""), Err(VaultError::BadKeyFile(_))));
        let short = KeyRing::parse("1:AAAAAAAAAAAAAAAAAAAAAA==").unwrap_err(); // 16 bytes
        assert_eq!(
            short,
            VaultError::BadKeyFile("line 1: key must be 32 bytes".into())
        );
        for v in ["0", "-1"] {
            let e = KeyRing::parse(&K1.replacen('1', v, 1)).unwrap_err();
            assert_eq!(
                e,
                VaultError::BadKeyFile("line 1: version must be >= 1".into())
            );
        }
        assert!(matches!(
            KeyRing::parse("1:short"),
            Err(VaultError::BadKeyFile(_))
        ));
        assert!(matches!(
            KeyRing::parse("x:AAAA"),
            Err(VaultError::BadKeyFile(_))
        ));
        assert!(matches!(
            KeyRing::parse(&format!("{K1}\n{K1}")),
            Err(VaultError::BadKeyFile(_))
        ));
    }
    #[test]
    fn parse_reports_no_keys_for_empty_files() {
        for t in ["", "\r\n\n  \n"] {
            assert_eq!(
                KeyRing::parse(t).unwrap_err(),
                VaultError::BadKeyFile("no keys".into()),
                "{t:?}"
            );
        }
    }
    #[test]
    fn parse_rejects_duplicate_version_with_other_key() {
        let k1_again = K2.replacen('2', "1", 1);
        assert_eq!(
            KeyRing::parse(&format!("{K1}\n{k1_again}")).unwrap_err(),
            VaultError::BadKeyFile("line 2: duplicate version".into())
        );
    }
    #[test]
    fn parse_rejects_malformed_lines_without_panic() {
        let key = &K1[2..];
        let cases = [
            (key.to_string(), "line 1: expected version:key"),
            (format!("x:{key}"), "line 1: version is not a number"),
            (
                format!("99999999999:{key}"),
                "line 1: version is not a number",
            ),
            ("1:!!!notbase64!!!".to_string(), "line 1: key is not base64"),
            (
                "1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string(), // 35 bytes
                "line 1: key must be 32 bytes",
            ),
        ];
        for (t, msg) in cases {
            assert_eq!(
                KeyRing::parse(&t).unwrap_err(),
                VaultError::BadKeyFile(msg.into()),
                "{t:?}"
            );
        }
    }
    #[test]
    fn tamper_any_field_fails() {
        let r = KeyRing::parse(&format!("{K1}\n{K2}")).unwrap();
        let s = r.seal(b"secret", "u1", "k", "s1").unwrap();
        let tampers: [fn(&mut Sealed); 6] = [
            |t| t.nonce[0] ^= 1,
            |t| t.wrapped_dek[0] ^= 1,
            |t| t.dek_nonce[0] ^= 1,
            |t| {
                t.ciphertext.pop();
            },
            |t| t.nonce.truncate(5),
            |t| t.dek_nonce.truncate(5),
        ];
        for (i, f) in tampers.iter().enumerate() {
            let mut t = s.clone();
            f(&mut t);
            assert_eq!(
                r.open(&t, "u1", "k", "s1").unwrap_err(),
                VaultError::Crypto,
                "tamper {i}"
            );
        }
        let mut t = s.clone();
        t.key_version = 7;
        assert_eq!(
            r.open(&t, "u1", "k", "s1").unwrap_err(),
            VaultError::UnknownKeyVersion(7)
        );
    }
    #[test]
    fn rotation_three_versions_unordered() {
        const K3: &str = "3:AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=";
        let s = KeyRing::parse(K1)
            .unwrap()
            .seal(b"x", "u", "k", "i")
            .unwrap();
        let all = KeyRing::parse(&format!("{K3}\n{K1}\n{K2}")).unwrap();
        assert_eq!(all.current_version(), 3);
        let s3 = all.rewrap(&s, "u", "k", "i").unwrap();
        assert_eq!(s3.key_version, 3);
        let only_new = KeyRing::parse(K3).unwrap();
        assert_eq!(&*only_new.open(&s3, "u", "k", "i").unwrap(), b"x");
        let again = all.rewrap(&s3, "u", "k", "i").unwrap();
        assert_eq!(again.key_version, 3);
        assert_eq!(again.ciphertext, s3.ciphertext);
        assert_eq!(&*only_new.open(&again, "u", "k", "i").unwrap(), b"x");
    }
    #[test]
    fn debug_never_shows_keys() {
        let r = KeyRing::parse(K2).unwrap();
        let d = format!("{r:?}");
        assert!(!d.contains("AQEB") && d.contains("versions"));
    }
}
