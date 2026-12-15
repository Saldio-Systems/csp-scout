# 0026. Email alerts: an integration kind, one SMTP server from the environment, digests

- Status: Accepted
- Date: 2026-12-15

## Context

Issue #11 asks for alerts by email. [ADR 0010](0010-alerting-integrations-rules-and-outbox.md) already decided how alerts are made and sent (alert rules, the outbox, one dispatcher under an advisory lock, retries, `ALERT_MAX_PER_HOUR`, a delivery log) and said email would add an integration `kind`. What is still open:

- **Where the SMTP server is configured.** An SMTP server is infrastructure. Its password is a credential for the organisation's mail system, not for a third-party service an admin signs up for.
- **Who receives the mail.** Users have only a username, no email address, and roles are global: there is no "users of a project" ([0005](0005-server-side-sessions-no-jwt.md), `users` in `0001_init.sql`).
- **Floods.** The dispatcher bundles the events of one rule per 10 s tick. During an incident that is still one message per rule every 10 s, up to the cap of 30 per hour. A phone notification can take that; an inbox cannot.
- The backend has an HTTP client but no SMTP client.

## Decision

We will add `email` as an integration kind that sends plain text through one SMTP server set in the environment, to a fixed list of addresses per integration, optionally collected into a digest.

- **SMTP server**: `SMTP_HOST`, `SMTP_PORT`, `SMTP_TLS` (`starttls` default, `tls`, `none`), `SMTP_USERNAME`, `SMTP_PASSWORD`, `SMTP_FROM`. An invalid value stops the start. Without `SMTP_HOST`, email integrations cannot be created and their deliveries fail with "SMTP is not configured". The password is not stored in the database and is not logged.
- **Integration config**: `to` (1–20 addresses, checked as addresses) and `digest_minutes` (0 = off, or 5–1440). Email integrations have no secrets. Only admins manage them, as for every integration.
- **Recipients**: all addresses go into `To` of one mail. They are a team list an admin set up, so each recipient can see the others. To opt out, a recipient asks an admin to remove the address; the footer of every mail says so.
- **Digest**: the first alert for an email integration with a digest opens a delivery of kind `digest` that is due `digest_minutes` later. Further alerts before that are added to it (at most 50 listed, the rest counted). The digest takes the highest severity of its alerts. It is one mail, so it counts once against `ALERT_MAX_PER_HOUR`. Only the dispatcher writes digests, under its lock, so there is no race. A digest belongs to no single rule (`rule_id` is null).
- **Content**: subject = message title, body = message body and link, the same channel-neutral `Message` as ntfy and webhooks, so the privacy rules of [0006](0006-privacy-by-default-for-report-data.md) and 0010 apply unchanged. No HTML.
- **Errors**: a permanent SMTP error (5xx) fails the delivery. Everything else (4xx, timeouts, connection errors) is retried with the backoff from 0010. The delivery log stores the SMTP reply code where it stores HTTP status codes.
- New dependency: `lettre` (SMTP and message builder, rustls with ring and the system root certificates, as for `sqlx`).

## Consequences

- Positive: email reuses rules, outbox, retries, the cap, the test button and the delivery log. The only schema change is two CHECK constraints.
- Positive: an admin cannot point the backend's SMTP credentials at another server, and a database dump holds no SMTP password.
- Negative: one SMTP server and one sender address for the whole installation. Teams with different senders need separate installations, or a follow-up.
- Negative: the opt-out is manual, through an admin. There is no unsubscribe link.
- Negative: alerts in a digest do not show up in the delivery log of their rule, only in the integration's log. A digest that fails after its retries fails for all alerts in it at once.
- Negative: with `SMTP_TLS=none` mail and credentials go over the network in plain text; it is meant for a relay on the same host or network.
- Follow-ups: email addresses on user accounts, then "users of a project" as recipients and a self-service opt-out; an HTML part; a per-integration sender.

## Alternatives considered

- **SMTP server and credentials per integration, encrypted like ntfy tokens** – flexible, but an admin could make the backend log in to any SMTP server, and every integration repeats the same infrastructure settings.
- **Recipients from user accounts** – needs email addresses on users and project membership, neither of which exists; left as a follow-up.
- **One mail per recipient, or recipients in `Bcc`** – hides the list, but per-recipient sends make a partial failure hard to retry, and `Bcc` alone leaves the mail without a recipient header.
- **Digest as a fixed clock window (e.g. every full hour)** – simpler to state, but the first alert would wait anywhere between zero and the full window.
- **No digest, only the per-tick bundling and the hourly cap** – less code, but a long incident still sends up to 30 mails an hour.
- **An HTTP mail API (SendGrid, SES API)** – no new SMTP library, but ties the installation to one provider; SMTP works with all of them and with on-premise servers.
