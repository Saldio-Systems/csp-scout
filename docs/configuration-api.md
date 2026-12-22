# Configuration API

Create and configure projects from scripts and tools such as OpenTofu. The endpoints on this page are a supported contract: they change only by addition ([ADR 0030](adr/0030-service-accounts-and-configuration-api.md)). Every other endpoint under `/api` is internal and may change with any release.

## Authentication

1. An admin creates a service account under **Settings → Service accounts** and a token for it. The token is shown once.
2. Send it with every request: `Authorization: Bearer cspsa_…`

A token stops working with the next request when it is revoked or expired, or when its account is disabled. To rotate it, create a second token, switch over, then revoke the first.

A Bearer header decides alone: with an invalid token, a session cookie in the same request does not help.

### Scopes

They are chosen per token and apply to all projects.

| Scope | Allows |
|---|---|
| `projects:create` | `POST /api/projects`, nothing else |
| `config:write` | every other endpoint on this page |

A tool that manages whole projects needs both. `config:write` is powerful: it can shorten the global retention, which deletes data, and send alerts somewhere else.

No token can reach users, service accounts, tokens, the audit log, collected data (reports, issues, events, logs, traces), test messages or delivery histories.

## Example

```sh
export URL=https://cspscout.example.org TOKEN=cspsa_…

curl -sS "$URL/api/projects" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"slug": "shop", "name": "Shop", "allowed_hosts": ["shop.example.org"], "privacy_level": "strict"}'

curl -sS "$URL/api/projects/1" -H "Authorization: Bearer $TOKEN"

curl -sS -X PATCH "$URL/api/projects/1" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"name": "Web shop"}'
```

## Conventions

- Bodies are JSON with `Content-Type: application/json`. Times are RFC 3339 in UTC.
- `PATCH` changes only the fields that are sent. A missing field and `null` mean the same: keep the value.
- Unknown fields are ignored, so check the spelling.
- Text length limits count bytes in UTF-8.
- Values are normalized before they are stored, as described per field. Compare with what `GET` returns, or send values that are already normalized. Sending the stored values again changes nothing but `updated_at`, and adds an audit entry.

### Errors

```json
{ "error": "insufficient_scope", "message": "the token needs the scope config:write" }
```

| Status | `error` | Meaning |
|---|---|---|
| `400` | `bad_request`, `invalid_project`, `secrets_key_missing`, `smtp_not_configured` | invalid value, or the server lacks a setting; see `message` |
| `401` | `invalid_token` | malformed, unknown, expired or revoked token, or disabled account |
| `401` | `unauthenticated` | no Bearer header and no session |
| `403` | `insufficient_scope` | the token lacks the scope |
| `404` | `not_found` | no such resource |
| `409` | `conflict` | the slug or the name is taken |
| `503` | `timeout` | the database took too long |

Rely on `error`, not on `message`. A body that is not valid JSON, or has a field of the wrong type or a required field missing, is answered with `400`, `415` or `422` and plain text.

## Projects

| Request | Answer |
|---|---|
| `GET /api/projects` | `200` `{ "projects": [project], "keys": [ingest key] }`, archived projects included |
| `POST /api/projects` | `200` the project, plus `key` and `key_id` of its first ingest key |
| `GET /api/projects/{id}` | `200` the project, plus `keys` (all its ingest keys) |
| `PATCH /api/projects/{id}` | `204` |

| Field | Create | Update | Rules |
|---|---|---|---|
| `slug` | required | no | trimmed, lowercased; `a-z`, `0-9`, `-`, not first; 1 to 63 |
| `name` | required | yes | trimmed; 1 to 120 |
| `allowed_hosts` | optional, `[]` | yes | `host` or `*.host`; trimmed, lowercased, empty entries dropped, order kept; at most 100 |
| `sensitive_paths` | optional | yes | words `a-z`, `0-9`, up to 40 characters; trimmed, lowercased, empty entries dropped, order kept; at most 50. Not sent on create: a default list. `[]`: none |
| `privacy_level` | optional, `strict` | yes | `strict` or `identified` |
| `escalation_interval_minutes` | optional, `15` | yes | `1`, `3`, `5`, `10`, `15`, `30` or `60`: how often the project's issues are checked for an escalation |
| `archived` | no | yes | `true` archives, `false` restores. Read it back as `archived_at` (time or `null`) |

Read-only: `id`, `created_at`, `archived_at`.

**Projects cannot be deleted**, because that would remove all collected data. To destroy one, archive it: its ingest keys stop accepting reports, the data stays until the retention ends. The slug stays taken, so creating it again gives `409`. Restore the archived project with `"archived": false` instead.

## Ingest keys

| Request | Answer |
|---|---|
| `POST /api/projects/{id}/keys` | `200` `{ "id", "key", "label" }` |
| `DELETE /api/projects/{id}/keys/{key_id}` | `204`; revokes the key, also when it already was |

`label` is optional, trimmed and cut to 120. Keys cannot be changed. Read them with the project: `id`, `project_id`, `key`, `label`, `created_at`, `revoked_at`. Revoked keys stay listed.

## Integrations

| Request | Answer |
|---|---|
| `GET /api/integrations` | `200` list; `?project={id}` only those usable in that project |
| `POST /api/integrations` | `200` `{ "id", "signing_secret" }` |
| `GET /api/integrations/{id}` | `200` the integration |
| `PATCH /api/integrations/{id}` | `200` `{ "signing_secret" }`, `null` unless rotated |
| `DELETE /api/integrations/{id}` | `204` |

| Field | Rules |
|---|---|
| `name` | required on create; trimmed; 1 to 120; unique |
| `kind` | required on create; `ntfy`, `webhook` or `email`; cannot change |
| `config` | required on create; replaced as a whole, see below |
| `secrets` | write-only, see below |
| `project_ids` | default `[]` (all projects); sorted, duplicates removed; at most 100 |
| `enabled` | default `true` |
| `rotate_signing_secret` | `PATCH` only, webhooks only: `true` creates a new signing secret |

Read-only: `id`, `has_secret`, `last_success_at`, `last_error_at`, `last_error` (always `null` for tokens, because it can quote the answer of the target), `updated_at`.

| Kind | `config` | `secrets` |
|---|---|---|
| `ntfy` | `server` (http(s) URL), `topic` (`A-Z a-z 0-9 _ -`, 1 to 64), `tags` (up to 10, default `[]`), `auth` (`none`, `token` or `basic`, default `none`), `username` (with `basic`) | `token` with `token`, `password` with `basic` |
| `webhook` | `url` (http(s) URL), `auth_header` (optional header name) | `header_value` with `auth_header` |
| `email` | `to` (1 to 20 addresses; sorted, duplicates removed), `digest_minutes` (`0` or 5 to 1440, default `0`) | none |

Text values are trimmed, defaults are filled in and unknown keys are dropped, so `GET` can return more or fewer keys than were sent.

**Secrets are never returned**; `has_secret` only says that one is stored. In `secrets`, a missing field keeps the stored value, `""` removes it. When `server` or `url` changes, the stored credentials are dropped and must be sent again. The `signing_secret` of a webhook is returned only on creation and rotation. A tool has to keep these values itself, as sensitive state.

## Alert rules

| Request | Answer |
|---|---|
| `GET /api/alerts?project={id}` | `200` list of the project's rules |
| `POST /api/alerts` | `200` `{ "id" }` |
| `GET /api/alerts/{id}` | `200` the rule |
| `PATCH /api/alerts/{id}` | `204` |
| `DELETE /api/alerts/{id}` | `204` |

| Field | Rules |
|---|---|
| `project_id` | required on create; cannot change; at most 100 rules per project |
| `name` | required on create; trimmed; 1 to 120 |
| `trigger` | required on create; `issue.new`, `issue.regressed`, `issue.high_risk`, `issue.escalating`, `host.new`, `threshold` or `anomaly` |
| `targets` | required on create; 1 to 10 integration ids that are allowed for the project; sorted, duplicates removed |
| `filter` | default `{"and": []}` (everything); conditions like `{"field": "blocked_host", "op": "eq", "value": "evil.example"}`, combined with `and`, `or` and `not` |
| `threshold`, `window_minutes` | required with `threshold`: 1 to 1000000000 reports in 5 to 1440 minutes. Stored as `null` with other triggers |
| `severity` | `info`, `warning` (default) or `critical` |
| `notify_resolved` | default `true` |
| `enabled` | default `true` |

Read-only: `id`, `state`, `state_changed_at`, `created_by` (name of the user or service account), `updated_at`, `last_delivery_at`. Changing the trigger, filter, threshold or window resets `state` to `ok`.

## Settings

One object for the whole instance.

| Request | Answer |
|---|---|
| `GET /api/settings` | `200` `{ "settings": settings, "environment": {…} }`; `environment` is read-only information |
| `PUT /api/settings` | `200` the stored settings; send the content of `settings`, not the wrapper |

| Field | Rules |
|---|---|
| `retention_raw_days` | required; 1 to 3650 |
| `retention_hourly_days` | required; 7 to 3650 |
| `retention_logs_days` | 1 to 365; not sent: the stored value stays |
| `retention_spans_days` | 1 to 365; not sent: the stored value stays |
| `noise_hosts` | required; rules as for `allowed_hosts` |

Shorter retention deletes older data.
