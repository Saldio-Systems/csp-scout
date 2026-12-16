# 0027. Store policies with masked nonces, and delete them with their reports

- Status: Accepted
- Date: 2026-12-15

## Context

Ingest stores every report's `original-policy` once per project in `policies`, keyed by `(project_id, sha256(text))`; `reports.policy_hash` points to it (`backend/migrations/0001_init.sql`). A site that sends a fresh nonce on every response (`script-src 'nonce-r4nd0m' …`, the recommended setup) gets one `policies` row per page view that reports (issue #62).

- Retention (`backend/src/jobs.rs`) never deleted from `policies`, so the table grew without bound.
- The Policy page (#12) reads at most the newest 5000 rows (`MAX_ROWS` in `backend/src/api/policies.rs`) and groups nonce variants on read with `policy::canonical`. Beyond 5000 rows older policies drop out of the history and the page shows a "truncated" warning.
- Migrations are forward-only ([ADR 0007](0007-forward-only-embedded-sql-migrations.md)), so existing hashes stay as they are.

## Decision

We will replace every nonce source in `original-policy` with `'nonce-…'` before it is cut to 16 KB, hashed and stored, and keep the rest of the text byte for byte. Retention deletes a `policies` row when its `last_seen` is older than the raw-data retention.

- Masking works on the tokens `policy::parse` sees (split at ASCII whitespace, `;` and `,`): a token that starts with `'nonce-`, case-insensitively, becomes `'nonce-…'`. The masked text parses to the same policy as the original.
- A policy without a nonce keeps its text and so its hash. Rows stored before this change keep their hashes; the read-side grouping from #12 still folds them. There is no backfill.
- `last_seen` is the newest `received_at` of the reports with that hash. Reports are deleted by `received_at` with the same cutoff in the same run, so a deleted policy has no report left that points to it. A report arriving during the delete inserts its row again (`ON CONFLICT`).

## Consequences

- Positive: a policy is one row however many responses carried it, so `policies` grows with real policy changes, and the history stays complete below 5000 entries. Nonce values, which are secrets for the life of a response, are no longer stored.
- Positive: `policies` has a retention story; old per-nonce rows of existing installations go after the raw retention (30 days by default).
- Negative: the policy history only reaches back as far as the raw-data retention; before, it kept every policy ever seen.
- Negative: the first retention run on an installation with many per-nonce rows deletes them in one statement, which takes a while and writes WAL once.
- Follow-ups: none required. `MAX_ROWS` and the read-side grouping stay for rows stored before this change and for policies that differ only in order, case or spacing.

## Alternatives considered

- **Hash `policy::canonical(&policy::parse(text))`** – also folds order, case and spacing, but it is lossy (a repeated directive keeps only its first copy, original spelling and order are gone), so the stored text would no longer be what the browser enforced, and every existing policy would get a new hash and a second history row for new reports.
- **Delete policies no `reports` row references (`NOT EXISTS`)** – the same result, but there is no index on `reports.policy_hash`, so it would scan the largest table every hour.
- **A one-off migration that rewrites existing rows** – rehashing changes the primary key that `reports.policy_hash` points to; retention removes those rows anyway.
