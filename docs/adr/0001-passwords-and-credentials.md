# ADR 0001 — Login passwords and third-party credentials

- Status: accepted (M2)
- Code: `backend/crates/auth` (passwords, tokens), `backend/crates/vault` (credentials)

## Context
CoinCraft stores two very different secrets:
1. **Login passwords** — only ever need to be *verified*, never recovered.
2. **Third-party credentials** (IMAP app passwords, external API tokens) — the server must
   *decrypt* them to use them, so they cannot be hashed.

A stolen database dump (backup leak, misplaced file) must not expose either one on its own.

## Decision

### Login passwords — Argon2id + pepper
- Argon2id (RFC 9106), `m = 65536 KiB` (64 MiB), `t = 3`, `p = 1`, 16-byte random salt,
  stored as a PHC string. Target cost ~300–500 ms on the host CPU.
- A server **pepper** (48 random bytes) is passed as Argon2's `secret` input. It lives in a
  file (`COINCRAFT_PEPPER_FILE`, default `/run/secrets/coincraft_pepper`), never in the DB or env values,
  so a DB dump alone cannot be brute-forced offline.
- The pepper is the file's contents with surrounding whitespace trimmed, used as raw bytes:
  never decoded or re-encoded. Changing this rule invalidates every stored password hash.
- Passwords are NFC-normalized before hashing (iOS sends NFD, Android NFC).
- Policy: ≥ 12 characters, ≤ 1024 bytes (checked before Argon2 runs), zxcvbn score ≥ 3.
- On successful login, `needs_rehash` compares stored params with the current ones and
  re-hashes when they differ, so a param change upgrades users transparently.
- Losing the pepper invalidates every login password (admin resets via `coincraft-cli`).

### Third-party credentials — envelope encryption
- AEAD: XChaCha20-Poly1305 (RustCrypto), 24-byte random nonces (safe to generate randomly).
- Each secret gets a fresh random 256-bit **DEK**. The plaintext is encrypted with the DEK;
  the DEK is wrapped (encrypted) with the current **KEK** version.
- Stored per secret: `ciphertext, nonce, wrapped_dek, dek_nonce, key_version`.
- Two AADs (`owner` = user UUID, or `instance` for instance-wide settings):
  - data AAD = `owner|kind|secret_id`
  - wrap AAD = `owner|kind|secret_id|key_version`

  Binding owner, kind and row id means a ciphertext copied to another user or row fails to
  decrypt. `key_version` is only in the **wrap** AAD: KEK rotation re-wraps the DEK under a
  new version but never touches the data ciphertext, so the data AAD must not change with
  the version. Putting the version in the wrap AAD stops an attacker from relabelling a row
  to point at a different KEK.

### KEK file format
`COINCRAFT_KEK_FILE` (default `/run/secrets/coincraft_kek`): one `version:base64(32 bytes)` line per key,
e.g. `1:…=`. Versions are integers; the highest one encrypts, older ones only decrypt.
Blank lines and CRLF endings are tolerated; anything else (bad base64, wrong length,
duplicate version, empty file) stops startup with a clear error, never a panic.

### Rotation runbook
1. Generate a key: `printf 'N+1:%s\n' "$(openssl rand -base64 32)"` and **append** it to the
   KEK file (keep the old line).
2. Restart the app — new secrets are now wrapped with `N+1`.
3. Run `coincraft-cli rotate-kek` — re-wraps every stored DEK under `N+1` (data untouched).
4. Verify: no row still has `key_version = N`; credentials still work.
5. Remove the old line from the KEK file and restart.

## Consequences
- Lost KEK ⇒ stored credentials are unrecoverable; users re-enter them on their
  Configuration page. Nothing else is lost.
- KEK and pepper are backed up in the password manager, **never** next to DB dumps
  (a dump plus its key would defeat the design).
- Keys, peppers and decrypted plaintext live in memory as `Zeroizing` buffers; key
  material and plaintext are never logged, Debug-printed or returned by the API.
- The `secret` table has no row-level security (M3 decision): `coincraft-cli rotate-kek` walks every
  user's secrets, and the API scopes every query by user id; the AAD binding above also stops
  a row copied to another user from decrypting.
- Any change to algorithms, AAD layout, Argon2 params or the key file format needs a new
  ADR and a migration path for existing rows.
