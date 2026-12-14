# 0010. Alerting: integrations, alert rules and a transactional outbox

- Status: Accepted
- Date: 2026-12-14

## Context

Issue #10 asks CSP Scout to notify people (first via ntfy, later by email in #11) when something matters: a new or regressed issue, a never-seen blocked host, a filter above a threshold, a volume anomaly. Teams want several targets (two ntfy topics, a webhook into their own automation), some only for certain projects, and one rule may send to several targets at once.

What is in place:

- The ingest writer already knows per batch which issues are new or regressed (`Summary` in `backend/src/ingest/writer.rs`) and publishes that on Valkey, but only best effort: a failed `PUBLISH` is logged and dropped.
- Several backend instances may run behind Envoy ([0003](0003-rust-axum-backend-with-batched-ingest.md)); `jobs::retention` already uses `pg_try_advisory_lock` so only one of them deletes.
- `LISTEN/NOTIFY` is not allowed ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)).
- Stored data is privacy-reduced ([0006](0006-privacy-by-default-for-report-data.md)); messages leave the system to third parties such as ntfy.sh.
- The backend has no HTTP client and no encryption at rest; the `reporter_secret` is plain text in `settings`.

## Decision

We will store alert events in an outbox table written in the ingest transaction, and send them from one dispatcher job under an advisory lock, to targets configured as generic **integrations** that **alert rules** reference.

- **Integrations** (`integrations`): `kind` is `ntfy` or `webhook` (email adds a kind later). They are global, optionally limited to a list of projects (`project_ids`, empty = all). Only admins manage them.
- **Alert rules** (`alert_rules`): one project, one trigger (`issue.new`, `issue.regressed`, `host.new`, `threshold`, `anomaly`), a filter in the saved-view filter format (copied, not referenced), a severity, and 1–10 integrations (`alert_rule_targets`). Analysts and admins manage them; viewers read them.
- **Outbox** (`alert_events`): the writer inserts one row per new/regressed issue and per new blocked host in the same transaction as the reports. The dispatcher matches, writes deliveries and deletes the events in one transaction, so an event is neither lost nor sent twice. Rows are deleted rather than read with an id cursor, because parallel writers commit out of id order.
- **Dispatcher**: every 10 s, under its own `pg_try_advisory_lock`. Events per rule and target are bundled into one message per tick. `threshold` and `anomaly` rules keep an `ok`/`firing` state and send on change only. Each integration has an hourly cap (`ALERT_MAX_PER_HOUR`, default 30).
- **Deliveries** (`alert_deliveries`): a log with status, attempts and the last error. 429, 5xx and network errors are retried with backoff (30 s, 2 min, 10 min, 30 min, 1 h). Rows are kept 30 days.
- **Secrets** (ntfy token or password, webhook signing secret, webhook auth header value) are encrypted with AES-256-GCM under `SECRETS_KEY` from the environment. The API never returns them, and the audit log only gets an allowlist of non-secret fields. Changing an integration's server or URL drops its stored credentials, so they must be entered again and cannot be read back by pointing the integration at another host.
- **Webhook contract**: versioned JSON (`"version": 1`), signed per [Standard Webhooks](https://www.standardwebhooks.com/) (`webhook-id`, `webhook-timestamp`, `webhook-signature`).
- **Content**: project, trigger, directive, blocked kind, hosts and counts. No paths, URLs, samples or query strings. Links back use `PUBLIC_URL`; without it, messages carry no link.
- **Targets are not restricted**: any http(s) URL an admin enters is called, including private addresses (self-hosted ntfy is often internal). Requests have a 10 s timeout, follow no redirects and read at most 64 KiB of the answer.
- New dependencies: `reqwest` (rustls, no default features), `aes-gcm`, `base64`.

## Consequences

- Positive: alerts survive restarts and Valkey outages, and go out once with any number of instances. Ingest never waits for an HTTP call. A new channel (#11) or trigger (#12–#14) adds a `kind` value, not a new model.
- Positive: a database dump alone does not reveal integration secrets.
- Negative: every new or regressed issue and every new blocked host adds one insert to the ingest transaction, and `upsert_dim_values` returns its rows to detect new hosts.
- Negative: losing `SECRETS_KEY` means re-entering every integration secret; key rotation is not supported yet.
- Negative: alerts are up to ~10 s late (dispatcher tick); anomaly alerts are evaluated once per closed hour.
- Negative (accepted risk): an admin account can make the backend call internal services (Valkey, the database host, cloud metadata). This relies on admin accounts being protected ([0005](0005-server-side-sessions-no-jwt.md)).
- Follow-ups: key rotation (`SECRETS_KEY_OLD`), an optional target allowlist if deployments need SSRF protection, email (#11), triggers from #12–#14.

## Alternatives considered

- **Valkey pub/sub with a per-event lock** – no new table, but `PUBLISH` is best effort, so events are lost when Valkey or a subscriber is briefly down.
- **Polling `issues` / `dim_values` by timestamp or id** – no change to the writer, but report timestamps and out-of-order commits make a cursor skip events.
- **Secrets in plain text, write-only API** – simpler and consistent with `reporter_secret`, but every database backup would leak third-party tokens.
- **Secrets referenced by environment variable name** – safest, but every new integration needs a redeploy, which defeats managing them in the UI.
- **Rules referencing saved views** – one place to edit, but changing or deleting a view would silently change or break alerts, and private views of other users are a permission problem.
- **Blocking private target addresses by default** – safer, but breaks the common self-hosted ntfy case; the user decided against it for now.
