# 0014. Project-scoped API tokens for sentry-cli uploads

- Status: Accepted
- Date: 2026-12-14

## Context

Readable stack traces need source maps, and later native debug files. The common tools that upload them (sentry-cli and the Sentry bundler plugins for Vite, webpack and others) call `GET /api/0/organizations/{org}/chunk-upload/`, post chunks, then `POST …/artifactbundle/assemble/` (or `difs/assemble/`), authenticated with a Bearer token.

CSP Scout authenticates people only, with server-side sessions in a cookie ([0005](0005-server-side-sessions-no-jwt.md)). A CI pipeline cannot use those.

## Decision

We will add API tokens that are bound to one or more projects and carry the single scope `uploads:write`.

- Admins and analysts create tokens; the token is shown once and stored as SHA-256, like session tokens. Its format is `sntryu_` + 64 hex, which sentry-cli recognises as a user token.
- Tokens are checked by their own extractor (`Authorization: Bearer`) on the upload endpoints only; session-authenticated APIs never read the header, and the upload endpoints never read the session cookie.
- A token can only upload artifacts and debug files for its projects. It cannot read any data and cannot call other API endpoints.
- Tokens can be revoked, record `last_used_at`, and every create and revoke goes to the audit log.
- The organization slug in the path is accepted and ignored: CSP Scout has one implicit organization. `projects` in the assemble request may name a project by slug or id.
- Only artifact bundles with debug IDs are accepted (`sentry-cli sourcemaps inject`); release-based matching is not supported. Verified with sentry-cli 4.8 (`scripts/sentry-demo`).

## Consequences

- Positive: existing build pipelines work by changing the URL and the token.
- Positive: a leaked CI token cannot read reports or change settings.
- Negative: a second authentication path that must stay separate from session auth and be tested on its own.
- Follow-ups: if tokens ever need read access (for example an API for scripts), that is a new decision.

## Alternatives considered

- **Personal user tokens with the user's role** – more flexible, but a leaked CI token exposes everything the user can do.
- **Own upload endpoint and UI upload** – no tokens, but every user would have to change their build pipeline.
