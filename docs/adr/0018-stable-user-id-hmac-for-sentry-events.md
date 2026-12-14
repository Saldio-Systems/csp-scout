# 0018. Stable HMAC for Sentry `user.id`, with its own secret

- Status: Accepted
- Date: 2026-12-14

## Context

[0015](0015-per-project-privacy-levels.md) stores `user.id` in `strict` projects "only as an HMAC (as for CSP visitors)". The CSP visitor hash ([0006](0006-privacy-by-default-for-report-data.md), `Ingest::reporter`) uses `reporter_secret` and changes every day, so it can count visitors per day but not link them across days. An error issue lives for weeks: "affected users" must count the same user once over the issue's whole life, and the list must not show a different count after midnight.

## Decision

We will hash `user.id` with a stable HMAC-SHA256 under a separate secret, `user_secret`, which never rotates.

- `user_secret` is generated on first start and stored in `settings` like `reporter_secret`; the settings API never returns it.
- Input is the project id plus `user.id`, so the same user gets different hashes in different projects. The first 16 bytes are stored in `events.user_hash`; under `strict` the event data holds only its hex form (`user.id_hash`).
- Affected users of an error issue are `COUNT(DISTINCT events.user_hash)`.

## Consequences

- Positive: affected-user counts are exact and stable for the issue's lifetime.
- Negative: anyone with database access and the secret can test a guessed `user.id` against the stored hashes; unlike the CSP hash this works for every day the events are kept (90 days).
- Follow-ups: none.

## Alternatives considered

- **Reuse the daily CSP hash** – no new secret, but users are counted again every day.
- **Plain `user.id` in `strict`** – simplest, but `strict` would then store an identifier as sent, which 0015 rules out.
