# 0030. Service accounts with scoped tokens, and a supported configuration API

- Status: Accepted
- Date: 2026-12-22

## Context

Automation (first of all a planned OpenTofu provider) has to configure CSP Scout (#80), but the configuration API accepts only a user's session cookie ([0005](0005-server-side-sessions-no-jwt.md)). A script would need a person's password.

- Upload tokens ([0014](0014-project-scoped-upload-tokens.md)) are limited to sentry-cli uploads. 0014 calls anything beyond that a new decision.
- The API was built for our own frontend. [0008](0008-hand-written-frontend-api-types.md) asks for a new ADR once it has external consumers.
- `audit_log` can only name a user as actor.
- Some installations sit behind a proxy with its own Basic auth, whose header the browser then sends with every request of the UI.

## Decision

We will add service accounts, whose tokens work on the configuration endpoints only, and support those endpoints as an external contract.

- **Service account:** an identity for machines without password, role or login. Admins manage it with a session. It can be disabled, which stops all its tokens, but not deleted, so the audit log keeps its actor.
- **Token:** `cspsa_` + 64 hex (256 random bits), shown once, stored as SHA-256, revocable, with an optional expiry date. Several per account, for rotation without downtime. Its own table: upload tokens and service account tokens cannot pass for each other.
- **Scopes**, for all projects: `projects:create` creates projects and reads nothing; `config:write` reads and changes existing projects, ingest keys, integrations, alert rules and the settings.
- **Closed by default:** a handler accepts tokens only if it takes the extractor `Caller`. All others take `Auth` and stay session-only, including the test message and the delivery history of integrations and alert rules (alert titles are collected data).
- **One credential per request:** on configuration endpoints an `Authorization: Bearer` header decides alone and never falls back to the cookie. Other schemes are ignored. Cookie requests keep the origin check. This narrows the rule in 0014 that session APIs never read the header; it still holds for all other endpoints.
- **Contract:** the endpoints in [configuration-api.md](../configuration-api.md) change only by addition. A breaking change needs a new ADR and a note in the release notes. There is no version prefix. All other endpoints stay internal. Destroying a project means archiving it.
- 0008 stays valid: the description is written by hand, there is no OpenAPI document.

## Consequences

- Positive: automation needs no person's password, and every audit entry of a token names the account and the token.
- Positive: a new endpoint is closed to tokens unless someone opens it on purpose.
- Negative: `config:write` covers the whole instance. A leaked token can shorten the retention, which deletes data, and redirect alerts.
- Negative: a token can point integrations at internal addresses, as admins can ([0010](0010-alerting-integrations-rules-and-outbox.md)). It never sees the answer: `last_error`, test results and delivery histories are for sessions only.
- Negative: the configuration endpoints can no longer change freely together with the frontend, and the written reference can drift from the code.
- Negative: service accounts pile up, because they can only be disabled.
- Follow-ups: the provider itself; limiting a token to single projects is left out.

## Alternatives considered

- **Extend the upload tokens with more scopes** – one table, but they belong to projects and are created by analysts; one mistake would turn a CI upload token into an admin token.
- **Personal tokens with the user's role** – end with the person's account and would also open users and collected data.
- **Any `Authorization` header decides** – simpler, but locks the UI's settings pages behind a proxy with Basic auth.
- **A separate `/api/v1`** – a clean cut, but every handler would exist twice for one consumer.
