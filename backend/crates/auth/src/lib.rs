//! Login passwords (Argon2id + pepper), opaque tokens, TOTP. Pure: no IO.
use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordVerifier, Version,
    password_hash::{PasswordHasher as _, SaltString},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use totp_rs::TOTP;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    PasswordTooShort,
    PasswordTooLong,
    PasswordTooWeak,
    Hash,
    Rng,
    Totp,
    PepperTooShort,
}
impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AuthError {}

pub const MIN_CHARS: usize = 12;
pub const MAX_BYTES: usize = 1024;
pub const MIN_PEPPER_BYTES: usize = 32;

pub struct PasswordHasher {
    pepper: Zeroizing<Vec<u8>>,
    params: Params,
    dummy: String,
}

impl PasswordHasher {
    pub fn new(pepper: Vec<u8>) -> Result<Self, AuthError> {
        Self::with_params(pepper, 65536, 3, 1)
    }

    pub fn with_params(pepper: Vec<u8>, m_kib: u32, t: u32, p: u32) -> Result<Self, AuthError> {
        let pepper = Zeroizing::new(pepper);
        if pepper.len() < MIN_PEPPER_BYTES {
            return Err(AuthError::PepperTooShort);
        }
        let params = Params::new(m_kib, t, p, None).map_err(|_| AuthError::Hash)?;
        let mut h = Self {
            pepper,
            params,
            dummy: String::new(),
        };
        h.dummy = h.hash("timing-equalizer-not-a-password")?;
        Ok(h)
    }

    fn argon(&self) -> Result<Argon2<'_>, AuthError> {
        Argon2::new_with_secret(
            &self.pepper,
            Algorithm::Argon2id,
            Version::V0x13,
            self.params.clone(),
        )
        .map_err(|_| AuthError::Hash)
    }

    pub fn hash(&self, pw: &str) -> Result<String, AuthError> {
        if pw.len() > MAX_BYTES {
            return Err(AuthError::PasswordTooLong);
        }
        let salt_bytes = vault::random_bytes::<16>().map_err(|_| AuthError::Rng)?;
        let salt = SaltString::encode_b64(&salt_bytes).map_err(|_| AuthError::Hash)?;
        let pw = Zeroizing::new(pw.nfc().collect::<String>());
        Ok(self
            .argon()?
            .hash_password(pw.as_bytes(), &salt)
            .map_err(|_| AuthError::Hash)?
            .to_string())
    }

    pub fn verify(&self, pw: &str, phc: &str) -> bool {
        if pw.len() > MAX_BYTES {
            self.verify_dummy(""); // keep timing uniform; never feed the huge input to Argon2
            return false;
        }
        let Ok(parsed) = PasswordHash::new(phc) else {
            return false;
        };
        let pw = Zeroizing::new(pw.nfc().collect::<String>());
        self.argon()
            .is_ok_and(|a| a.verify_password(pw.as_bytes(), &parsed).is_ok())
    }

    /// Same cost as a real verify, for unknown emails.
    pub fn verify_dummy(&self, pw: &str) {
        let _ = self.verify(pw, &self.dummy);
    }

    /// SHA-256(pepper || 0x00 || data): a pepper-keyed digest for lookup keys, never for passwords.
    pub fn keyed_digest(&self, data: &[u8]) -> Vec<u8> {
        let mut d = Sha256::new();
        d.update(&*self.pepper);
        d.update([0u8]);
        d.update(data);
        d.finalize().to_vec()
    }

    pub fn needs_rehash(&self, phc: &str) -> bool {
        let Ok(parsed) = PasswordHash::new(phc) else {
            return true;
        };
        match Params::try_from(&parsed) {
            Ok(p) => {
                (p.m_cost(), p.t_cost(), p.p_cost())
                    != (
                        self.params.m_cost(),
                        self.params.t_cost(),
                        self.params.p_cost(),
                    )
                    || parsed.algorithm != Algorithm::Argon2id.ident()
                    || parsed.version != Some(Version::V0x13.into())
            }
            Err(_) => true,
        }
    }
}

pub fn check_policy(pw: &str, user_inputs: &[&str]) -> Result<(), AuthError> {
    if pw.len() > MAX_BYTES {
        return Err(AuthError::PasswordTooLong);
    }
    let pw = Zeroizing::new(pw.nfc().collect::<String>());
    if pw.chars().count() < MIN_CHARS {
        return Err(AuthError::PasswordTooShort);
    }
    if zxcvbn::zxcvbn(&pw, user_inputs).score() < zxcvbn::Score::Three {
        return Err(AuthError::PasswordTooWeak);
    }
    Ok(())
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn new_token(prefix: &str) -> Result<(String, Vec<u8>), AuthError> {
    let raw = vault::random_bytes::<32>().map_err(|_| AuthError::Rng)?;
    let t = format!("{prefix}{}", URL_SAFE_NO_PAD.encode(raw));
    let h = hash_token(&t);
    Ok((t, h))
}

pub fn new_totp_secret() -> Result<Vec<u8>, AuthError> {
    Ok(vault::random_bytes::<20>()
        .map_err(|_| AuthError::Rng)?
        .to_vec())
}
fn totp(secret: &[u8], account: &str) -> Result<TOTP, AuthError> {
    totp_with_skew(secret, account, 1)
}
fn totp_with_skew(secret: &[u8], account: &str, skew: u8) -> Result<TOTP, AuthError> {
    TOTP::new(
        totp_rs::Algorithm::SHA1,
        6,
        skew,
        30,
        secret.to_vec(),
        Some("CoinCraft".into()),
        account.into(),
    )
    .map_err(|_| AuthError::Totp)
}
pub fn totp_url(secret: &[u8], account: &str) -> Result<String, AuthError> {
    Ok(totp(secret, account)?.get_url())
}
pub fn totp_check(secret: &[u8], account: &str, code: &str) -> bool {
    totp(secret, account).is_ok_and(|t| t.check_current(code.trim()).unwrap_or(false))
}

/// Time step (unix/30) the code matches, within ±1 step of `unix`. Callers store the
/// step and refuse any code at or before the last accepted one (replay).
pub fn totp_step_at(secret: &[u8], account: &str, code: &str, unix: u64) -> Option<u64> {
    let t = totp_with_skew(secret, account, 0).ok()?;
    let now = unix / 30;
    (now.saturating_sub(1)..=now + 1).find(|s| t.check(code.trim(), s * 30))
}
pub fn totp_step(secret: &[u8], account: &str, code: &str) -> Option<u64> {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    totp_step_at(secret, account, code, unix)
}

pub fn new_recovery_codes() -> Result<Vec<String>, AuthError> {
    (0..10)
        .map(|_| {
            let h = hex::encode(vault::random_bytes::<8>().map_err(|_| AuthError::Rng)?);
            Ok(format!(
                "{}-{}-{}-{}",
                &h[0..4],
                &h[4..8],
                &h[8..12],
                &h[12..16]
            ))
        })
        .collect()
}
pub fn normalize_recovery(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cheap() -> PasswordHasher {
        PasswordHasher::with_params(b"pepper-pepper-pepper-pepper-32by".to_vec(), 1024, 1, 1)
            .unwrap()
    }

    #[test]
    fn production_params_are_rfc9106_choice() {
        let h = PasswordHasher::new(vec![7; 32]).unwrap();
        let phc = h.hash("correct horse battery staple").unwrap();
        assert!(phc.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"), "{phc}");
        assert!(!h.needs_rehash(&phc));
        assert!(h.needs_rehash(&cheap().hash("x-long-enough-pw").unwrap()));
    }
    #[test]
    fn verify_and_pepper_matters() {
        let h = cheap();
        let phc = h.hash("correct horse battery staple").unwrap();
        assert!(h.verify("correct horse battery staple", &phc));
        assert!(!h.verify("wrong", &phc));
        let other =
            PasswordHasher::with_params(b"another-pepper-another-pepper-32".to_vec(), 1024, 1, 1)
                .unwrap();
        assert!(!other.verify("correct horse battery staple", &phc));
        assert!(!h.verify("x", "not a phc"));
    }
    #[test]
    fn nfd_and_nfc_passwords_match() {
        let h = cheap();
        let phc = h.hash("contrase\u{00f1}a-del-perro-azul").unwrap(); // NFC ñ
        assert!(h.verify("contrasen\u{0303}a-del-perro-azul", &phc)); // NFD n + tilde
    }
    #[test]
    fn policy() {
        assert_eq!(check_policy("short", &[]), Err(AuthError::PasswordTooShort));
        assert_eq!(
            check_policy("aaaaaaaaaaaa", &[]),
            Err(AuthError::PasswordTooWeak)
        );
        assert_eq!(
            check_policy("ana@example.com1", &["ana@example.com"]),
            Err(AuthError::PasswordTooWeak)
        );
        assert_eq!(check_policy("violet tractor lagoon sixty", &[]), Ok(()));
    }
    #[test]
    fn policy_rejects_over_1024_bytes() {
        assert_eq!(
            check_policy(&"ab1!".repeat(300), &[]),
            Err(AuthError::PasswordTooLong)
        );
    }
    #[test]
    fn hash_and_verify_enforce_byte_cap() {
        let h = cheap();
        let huge = "a".repeat(MAX_BYTES + 1);
        assert_eq!(h.hash(&huge), Err(AuthError::PasswordTooLong));
        let phc = h.hash(&huge[..MAX_BYTES]).unwrap();
        assert!(h.verify(&huge[..MAX_BYTES], &phc));
        assert!(!h.verify(&huge, &phc));
    }
    #[test]
    fn byte_cap_is_inclusive() {
        let ascii = |n: usize| {
            let mut p = "violet tractor lagoon sixty ".repeat(40);
            p.truncate(n);
            p
        };
        let enye = |n: usize| "\u{00f1}".repeat(n); // 2 bytes each
        let h = cheap();
        for (pw, ok) in [
            (ascii(1024), true),
            (ascii(1025), false),
            (enye(512), true),
            (enye(513), false),
        ] {
            let too_long = Err(AuthError::PasswordTooLong);
            assert_eq!(check_policy(&pw, &[]) != too_long, ok, "{} bytes", pw.len());
            assert_eq!(h.hash(&pw).is_ok(), ok, "{} bytes", pw.len());
        }
        assert_eq!(check_policy(&ascii(1024), &[]), Ok(()));
    }
    #[test]
    fn nfc_password_verifies_against_nfd_hash() {
        let h = cheap();
        let phc = h.hash("contrasen\u{0303}a-del-perro-azul").unwrap(); // NFD
        assert!(h.verify("contrase\u{00f1}a-del-perro-azul", &phc)); // NFC
    }
    #[test]
    fn policy_counts_nfc_chars() {
        // 11 chars in NFC, 12 code points when typed as NFD (n + combining tilde).
        assert_eq!(
            check_policy("n\u{0303}abcdefghij", &[]),
            Err(AuthError::PasswordTooShort)
        );
        // 11 accented chars = 22 bytes: still too short; 12 chars pass the length rule.
        assert_eq!(
            check_policy(&"\u{00f1}".repeat(11), &[]),
            Err(AuthError::PasswordTooShort)
        );
        assert_ne!(
            check_policy(&"\u{00f1}".repeat(12), &[]),
            Err(AuthError::PasswordTooShort)
        );
    }
    #[test]
    fn short_pepper_rejected() {
        assert!(matches!(
            PasswordHasher::with_params(vec![1; 31], 1024, 1, 1),
            Err(AuthError::PepperTooShort)
        ));
        assert!(matches!(
            PasswordHasher::new(vec![]),
            Err(AuthError::PepperTooShort)
        ));
    }
    #[test]
    fn old_argon2_version_needs_rehash() {
        let h = cheap();
        let phc = h.hash("correct horse battery staple").unwrap();
        assert!(!h.needs_rehash(&phc));
        assert!(h.needs_rehash(&phc.replace("$v=19$", "$v=16$")));
    }
    #[test]
    fn tokens_hash_only() {
        let (t, h) = new_token("cc_").unwrap();
        assert!(t.starts_with("cc_") && t.len() >= 46);
        assert_eq!(h, hash_token(&t));
        assert_ne!(new_token("").unwrap().0, new_token("").unwrap().0);
    }
    #[test]
    fn totp_round_trip() {
        let s = new_totp_secret().unwrap();
        let url = totp_url(&s, "ana@example.com").unwrap();
        assert!(url.starts_with("otpauth://totp/CoinCraft:ana%40example.com?"));
        let code = totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            6,
            1,
            30,
            s.clone(),
            Some("CoinCraft".into()),
            "ana@example.com".into(),
        )
        .unwrap()
        .generate_current()
        .unwrap();
        assert!(totp_check(&s, "ana@example.com", &code));
        assert!(!totp_check(&s, "ana@example.com", "000000x"));
    }
    #[test]
    fn wrong_totp_code_is_rejected() {
        // Fixed secret and time: a random code could collide with a neighbouring window.
        let t = totp(&[7u8; 20], "ana@example.com").unwrap();
        let time = 1_000_000_020;
        let c = t.generate(time);
        let wrong: String = c
            .chars()
            .enumerate()
            .map(|(i, ch)| match (i, ch.to_digit(10)) {
                (0, Some(d)) => char::from_digit((d + 1) % 10, 10).unwrap(),
                _ => ch,
            })
            .collect();
        assert_ne!(wrong, c);
        assert!(t.check(&c, time));
        assert!(!t.check(&wrong, time));
    }
    #[test]
    fn totp_step_names_the_matched_window() {
        let s = [7u8; 20];
        let time = 1_000_000_020;
        let c = totp(&s, "ana@example.com").unwrap().generate(time);
        assert_eq!(
            totp_step_at(&s, "ana@example.com", &c, time),
            Some(time / 30)
        );
        assert_eq!(
            totp_step_at(&s, "ana@example.com", &c, time + 30),
            Some(time / 30)
        );
        assert_eq!(totp_step_at(&s, "ana@example.com", &c, time + 90), None);
        assert_eq!(totp_step_at(&s, "ana@example.com", "", time), None);
    }
    #[test]
    fn keyed_digest_depends_on_pepper() {
        let a = cheap();
        let b = PasswordHasher::with_params(vec![1; 32], 1024, 1, 1).unwrap();
        assert_eq!(a.keyed_digest(b"a@x.io"), a.keyed_digest(b"a@x.io"));
        assert_ne!(a.keyed_digest(b"a@x.io"), b.keyed_digest(b"a@x.io"));
        assert_ne!(a.keyed_digest(b"a@x.io"), hash_token("a@x.io"));
        assert_eq!(a.keyed_digest(b"x").len(), 32);
    }
    #[test]
    fn recovery_codes() {
        let c = new_recovery_codes().unwrap();
        assert_eq!(c.len(), 10);
        assert_eq!(c[0].len(), 19);
        assert_eq!(
            normalize_recovery(&c[0].to_uppercase().replace('-', " ")),
            normalize_recovery(&c[0])
        );
    }
}
