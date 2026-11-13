# DAVIbank / Scotiabank fixtures

Anonymized real mails (`mail-anonymize`, residual 0), except:
- `rejected-1`, `rejected-2`, `rejected-3`, `failed-1` and `returned-1` are SYNTHETIC: hand-written in the transport
  shape of the real notices (single-part base64 html, encoded-word subject) with invented dates, amounts, accounts and
  references. The real rejected-debit, failed-transfer and returned-debit mails hint at funds and personal finances
  and are never committed; do not swap a real one in.

The loan, financing-offer, case-tracking and disbursement mails are not fixtured at all (subject-only tests).
Dates of the other fixtures are real. Sender and fake addresses are allowed in `.leak-allow` for this directory only.
