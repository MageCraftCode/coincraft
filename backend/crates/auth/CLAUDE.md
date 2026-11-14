# auth — passwords, tokens, TOTP (ADR 0001)
- Argon2id params change only with an ADR; `needs_rehash` upgrades old hashes on login.
- Passwords are NFC-normalized before hashing; policy limits (12 chars, 1024 bytes, zxcvbn ≥3) live here only.
- Tokens: store `hash_token(t)` only; never log `t`.
- Pure crate: no IO, no DB.
