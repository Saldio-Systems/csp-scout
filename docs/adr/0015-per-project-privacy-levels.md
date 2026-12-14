# 0015. Per-project privacy levels for Sentry data

- Status: Accepted
- Date: 2026-12-14

## Context

[0006](0006-privacy-by-default-for-report-data.md) keeps CSP data privacy-reduced: no raw IPs, a daily HMAC per visitor, URLs without query strings. Sentry events carry much more personal data: `user.id`, `user.email`, `user.username`, `user.ip_address`, request headers, cookies and bodies, log attributes `user.*`, and replays that record the page itself. Internal applications sometimes need to know which user was affected; public websites usually must not store it.

## Decision

We will give each project a privacy level, `strict` (default) or `identified`, set by admins only and written to the audit log.

- `strict`: drop `user.email`, `user.username`, `user.ip_address`, request cookies, headers and bodies, and `user.*` log attributes; store `user.id` only as an HMAC (as for CSP visitors) so affected users can be counted; strip query strings unless `KEEP_QUERY_STRINGS` is set.
- `identified`: keep `user.id`, `user.email` and `user.username` in plain text.
- In both levels raw IP addresses and cookies are never stored, and credentials and fragments are removed from URLs.
- Replays are stored as the SDK sends them, in both levels. Masking text, inputs and media is the SDK's job (its defaults `maskAllText` and `blockAllMedia`); the docs ask operators to keep those defaults.

## Consequences

- Positive: the default stays as strict as 0006; internal apps can opt in to identify users.
- Negative (accepted risk): a site that turns off SDK masking sends personal data in replays, and CSP Scout stores it.
- Negative: data stored under `identified` stays identified after switching back to `strict`, until retention removes it.
- Follow-ups: an optional server-side scrub of network headers and bodies in replays if operators need it.

## Alternatives considered

- **One switch per field** – most flexible, but more UI, more tests and easier to misconfigure.
- **Store everything as sent** – what Sentry does with `sendDefaultPii`, but it contradicts 0006.
- **Accept replays only when enabled per project** – safer, but the user decided to accept them always.
