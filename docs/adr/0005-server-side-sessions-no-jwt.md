# 0005. Server-side sessions with a `__Host-Http-` cookie, no JWT

- Status: Accepted
- Date: 2026-12-12

## Context

CSP Scout is self-hosted and has its own users with roles (viewer, analyst, admin). Its data shows where an application is vulnerable, so a stolen login is valuable. Sessions must be revocable immediately (logout, deactivated user, password reset). UI and API share one origin ([0004](0004-static-spa-behind-envoy-and-nginx.md)).

## Decision

- Passwords: Argon2id (64 MiB, 3 iterations, parallelism 1), at least 12 characters and a zxcvbn score of 3 or more. Lockout with exponential backoff after 5 failures per user and 20 per IP.
- Sessions: a 256-bit random token in the cookie `__Host-Http-session` (`Secure`, `HttpOnly`, `SameSite=Strict`, `Path=/`, no `Domain`). The database stores only its SHA-256 hash. Idle timeout 8 h, absolute 7 d, a new token on every login, logout deletes the row.
- CSRF: `SameSite=Strict` plus an `Origin` check on every write request.
- `COOKIE_SECURE=false` (plain HTTP on a host other than localhost) falls back to the unprefixed name `cspscout_session`; production runs over HTTPS.

Cookie details follow `.agents/skills/cookie-security/SKILL.md`.

## Consequences

- Positive: revocation is immediate; no token is readable by JavaScript, so XSS cannot exfiltrate the session; a database leak exposes no usable tokens.
- Negative: one database lookup per request; sessions need the database (they live there, not in Valkey).
- Follow-ups: second factor (TOTP, passkeys) and OIDC/SSO are on the "later" list in PLAN.md; each needs its own ADR.

## Alternatives considered

- **JWT in the browser** – stateless, but not revocable before expiry, and tokens in `localStorage` are readable by any injected script.
- **Sessions in Valkey** – faster lookups, but Valkey holds only data that may be lost ([0002](0002-valkey-for-pubsub-rate-limits-and-cache.md)).
