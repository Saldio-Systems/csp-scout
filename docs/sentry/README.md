# Sentry SDK compatibility

CSP Scout accepts the data the official Sentry SDKs send to a DSN (epic #1). This page collects the protocol facts the implementation relies on, with their sources, and maps each Sentry product area to a phase. The decisions are in ADRs [0011](../adr/0011-sentry-envelope-ingest-in-the-same-binary.md)–[0018](../adr/0018-stable-user-id-hmac-for-sentry-events.md).

Sentry's develop docs moved from `develop.sentry.dev/sdk/data-model/*` to `develop.sentry.dev/sdk/foundations/*`; old links redirect. Where the docs and Relay's code disagree, Relay's code is taken as the authority.

## Feature matrix

| Sentry area | Envelope item(s) | CSP Scout | Issue |
|---|---|---|---|
| Errors and issues | `event`, `attachment` | Phase 1 | #18 |
| Logs | `log` | Phase 2, stored | #19 |
| Release health | `session`, `sessions` | Phase 3, stored | #20 |
| User feedback | `feedback`, `user_report` (deprecated) | Phase 3, stored | #20 |
| Tracing, Web Vitals | `transaction`, `span` | Phase 4, stored | #21 |
| Session replay | `replay_event`, `replay_recording` | Phase 5 | #22 |
| Server SDKs | `event` (threads, vars, request) | Phase 6 | #23 |
| Native crashes | `attachment` (`event.minidump`, …), `/minidump/` | Phase 7 | #24 |
| AI agents | spans with `gen_ai.*` | optional | #25 |
| MCP servers | spans with `mcp.*` | optional | #26 |
| Crons | `check_in` | optional | #27 |
| OpenTelemetry | `/integration/otlp/v1/{traces,logs}` | optional | #28 |
| Profiling | `profile_chunk`, `profile` | optional | #29 |
| Metrics | `trace_metric` | optional | #30 |
| `client_report` | SDK drop outcomes | counted in `/metrics` | #17 |

Item types that are not supported yet are accepted and dropped with `200`, so SDKs keep working.

## Transport

- **DSN**: `{protocol}://{public_key}@{host}/{project_id}`. The public key is an ingest key; ingest keys are alphanumeric, which the JS SDK's DSN parser requires. Source: <https://develop.sentry.dev/sdk/foundations/transport/authentication/>
- **Endpoints**: `POST /api/{project_id}/envelope/` (default), `/store/` (deprecated), `/security/` and `/csp-report/` (CSP reports), `/minidump/`, `/integration/otlp/v1/{traces,logs}`. Source: Relay [`endpoints/mod.rs`](https://github.com/getsentry/relay/blob/master/relay-server/src/endpoints/mod.rs)
- **Auth** (exactly one of): `X-Sentry-Auth: Sentry sentry_version=7, sentry_key=…, sentry_client=…`, `Authorization: Sentry …`, `Authorization: Basic base64(key:)`, query `?sentry_key=…&sentry_version=7`, or the envelope header `dsn` (used with the SDK's `tunnel` option). Several at once are rejected. Source: Relay [`request_meta.rs`](https://github.com/getsentry/relay/blob/master/relay-server/src/extractors/request_meta.rs), <https://docs.sentry.io/platforms/javascript/configuration/tunneling/>
- **Browser SDK**: posts the envelope as a string with auth in the query, so fetch sends `Content-Type: text/plain;charset=UTF-8` (no CORS preflight) and no compression. Source: [`browser/src/transports/fetch.ts`](https://github.com/getsentry/sentry-javascript/blob/develop/packages/browser/src/transports/fetch.ts)
- **Content types accepted**: `application/x-sentry-envelope` (assumed if missing), `text/plain`, `multipart/form-data`, `application/x-www-form-urlencoded`.
- **Content-Encoding**: `gzip`, `deflate` (zlib-wrapped), `br`, `zstd`; an empty value or `UTF-8` (sent by some Ruby and Android SDKs) is ignored. Source: <https://develop.sentry.dev/sdk/foundations/transport/compression/>, Relay [`decompression.rs`](https://github.com/getsentry/relay/blob/master/relay-server/src/middlewares/decompression.rs)
- **CORS**: any origin; allow `x-sentry-auth`, `content-type`, `content-encoding`, `authorization`; **expose** `x-sentry-error`, `x-sentry-rate-limits`, `retry-after`, or the browser SDK cannot read them. Source: Relay [`cors.rs`](https://github.com/getsentry/relay/blob/master/relay-server/src/middlewares/cors.rs)

## Responses

- `200` with `{"id": "<event_id>"}`.
- `400` with `X-Sentry-Error` and a JSON `detail`.
- `413`: the SDK drops the envelope and records `send_error`.
- `429` with `Retry-After` and `X-Sentry-Rate-Limits: <seconds>:<cat;cat>:<scope>:<reason>[, …]`. Empty categories mean all. The header is honored on any status. Without either header the SDK backs off 60 s.
- SDKs do **not** retry; dropped data is reported later in a `client_report`.
- Data categories: `default`, `error`, `transaction`, `monitor`, `span`, `log_item`, `log_byte`, `security`, `attachment`, `session`, `replay`, `feedback`, `trace_metric`, `profile`, `profile_chunk`, `internal`.

Sources: <https://develop.sentry.dev/sdk/foundations/transport/>, <https://develop.sentry.dev/sdk/expected-features/rate-limiting/>

## Envelope format

```
{"event_id":"…","dsn":"…","sdk":{…},"sent_at":"…"}\n
{"type":"event","length":1234}\n
<1234 bytes of payload>\n
{"type":"attachment","length":56,"filename":"a.txt"}\n
<56 bytes>\n
```

- One header line (UTF-8 JSON, no newlines inside), then items. Each item is a header line and a payload. `length` is optional; without it the payload runs to the next `\n`. Only `\n` separates lines.
- Item header fields: `type` (required), `length`, `content_type`, `filename`, `attachment_type`, `item_count`.
- At most one `event`, `transaction` or `feedback` per envelope, and never two of them together.
- `replay_event` and `replay_recording` arrive together in one envelope.

Sources: <https://develop.sentry.dev/sdk/foundations/envelopes/>, <https://develop.sentry.dev/sdk/foundations/envelopes/envelope-items/>, Relay [`item_type.rs`](https://github.com/getsentry/relay/blob/master/relay-server/src/envelope/item/item_type.rs)

## Size limits (Relay defaults)

| What | Limit |
|---|---|
| Envelope, decompressed | 200 MiB |
| Event, transaction | 1 MiB |
| Log item | 2 MiB (docs: 1 MiB) |
| Span item | 10 MiB (docs: 1 MiB) |
| Attachments | 200 MiB, max 30 |
| Check-in | 100 KiB |
| Profile | 50 MiB |
| Replay segment | 10 MiB compressed, 100 MiB decompressed |
| Sessions | 100 per envelope |

Source: Relay [`config.rs`](https://github.com/getsentry/relay/blob/master/relay-config/src/config.rs). CSP Scout uses its own, smaller caps (ADR 0011).

## Error events

- Required: `event_id` (32 lowercase hex), `timestamp` (RFC 3339 or epoch float), `platform`.
- Common: `level` (`fatal|error|warning|info|debug`), `release`, `dist`, `environment`, `transaction`, `tags` (map or list of pairs), `fingerprint`, `contexts`, `user`, `request`, `breadcrumbs`, `sdk`, `debug_meta`.
- `exception.values` is ordered oldest to newest: the **last** value is the primary exception. Each value has `type`, `value`, `module`, `mechanism` (`type`, `handled`, `synthetic`, `exception_id`, `parent_id`) and `stacktrace`.
- `stacktrace.frames` is ordered caller to callee: the **last** frame is where the error happened. Frame fields: `filename`, `abs_path`, `function`, `module`, `lineno`, `colno`, `context_line`, `pre_context`, `post_context`, `in_app`, `vars`, `instruction_addr`, `package`, `platform`.
- `debug_meta.images` of type `sourcemap` map a bundle's `code_file` (equal to a frame's `abs_path`) to a `debug_id`.

Sources: <https://develop.sentry.dev/sdk/foundations/envelopes/event-payloads/>, <https://develop.sentry.dev/sdk/telemetry/errors/>, [stacktrace](https://develop.sentry.dev/sdk/foundations/envelopes/event-payloads/stacktrace/), [debugmeta](https://develop.sentry.dev/sdk/foundations/envelopes/event-payloads/debugmeta/)

## Grouping (what Sentry does)

- Strategies in order: chained exception, threads, stack trace, template, CSP, message. The first that yields a result wins.
- A frame contributes `module` or file name (lowercased base name), `function` and `context_line`. **Line and column numbers never count.**
- JS: only the part of the function name after the last `.`; frames from `eval`, `[native code]` and `<anonymous>` are dropped; a file name is ignored when `abs_path` is a URL.
- The `app` variant uses only in-app frames; the `system` variant uses all frames.
- The exception value is ignored when a stack trace contributes; otherwise it is parameterized (e-mail, URL, host, UUID, hashes, dates, IPs, hex, numbers, quoted strings → placeholders).
- The SDK `fingerprint` overrides the default; `{{ default }}` inserts the default hash.

Sources: <https://docs.sentry.io/concepts/data-management/event-grouping/>, Sentry [`grouping/strategies/newstyle.py`](https://github.com/getsentry/sentry/blob/master/src/sentry/grouping/strategies/newstyle.py), [`parameterization.py`](https://github.com/getsentry/sentry/blob/master/src/sentry/grouping/parameterization.py). CSP Scout's own algorithm: ADR 0016.

## Source maps and uploads

- **Debug IDs**: each bundle ends with `//# debugId=<uuid>` and registers itself in `_sentryDebugIds`; the SDK sends `debug_meta.images` (JS SDK ≥ 7.47.0). The source map carries the same ID. Source: <https://develop.sentry.dev/sdk/platform-specifics/javascript-sdks/debug-ids/>
- **sentry-cli flow** (Bearer token):
  1. `GET /api/0/organizations/{org}/chunk-upload/` → `url`, `chunkSize`, `chunksPerRequest`, `maxRequestSize`, `hashAlgorithm: "sha1"`, `compression: ["gzip"]`, `accept: ["artifact_bundles", …]`. Required by the CLI: `url`, `chunkSize` (not 0), `chunksPerRequest`, `maxRequestSize`, `hashAlgorithm`, `concurrency`. A relative `url` is resolved against the CLI's base URL.
  2. `POST {url}` multipart, parts `file` or `file_gzip`, file name = chunk SHA-1.
  3. `POST /api/0/organizations/{org}/artifactbundle/assemble/` with `{checksum, chunks, projects}` → `{state: created|assembling|ok|error|not_found, missingChunks}`. The CLI calls it once, uploads the missing chunks, then polls until `ok` or `error` (at least one more call after the upload).
- Tokens: `sntryu_` + 64 hex is a user token to sentry-cli; other formats are sent unchanged, without the org and URL an org token (`sntrys_…`) embeds.
- sentry-cli 4 (`@sentry/cli` ≥ 4, a JavaScript rewrite) uses the same three endpoints and form fields; it also offers `zstd` when the server lists it. Verified against CSP Scout with `scripts/sentry-demo`.
- **Commits of a release** (`releases set-commits`, captured from sentry-cli 2.58.6 and 4.9.0; Bearer token, scope `releases:write`, ADR 0033):
  - Both send `PUT /api/0/organizations/{org}/releases/{version}/` with `{"commits": [{id, message, author_name, author_email, timestamp, patch_set: [{path, type}]}]}`, newest first, 20 by default. The body names **no project**. `{version}` is percent-encoded.
  - 4 with `--local` sends only that, always the last 20 commits. With `--auto` it first asks `GET …/repos/`, which must answer 200 (`[]`: no repository), and `GET …/releases/{version}/previous-with-commits/`, and falls back to the local history. Without new commits it only sends `GET …/releases/{version}/`, which must answer 200.
  - 2 asks `GET …/repos/?cursor=`, sends `POST /api/0/projects/{org}/{project}/releases/` with `{version, projects}`, then asks `previous-with-commits`. That answers `{}`, or a full release (`version`, `dateCreated`, `newGroups`, `projects`, …) with `lastCommit: {id}`.
  - `releases new` and `finalize` use `POST …/releases/` and `PUT …/releases/{version}/` with `dateReleased`, in 2 below `/projects/{org}/{project}/`.
- The bundle is a zip with a manifest of `minified_source` and `source_map` entries, each with a `debug-id` header.
- Symbolication: frame `abs_path` (browser SDKs send only `filename`, which then counts) = image `code_file` → image `debug_id` → source map → token at (line − 1, column − 1) → original file, line, column, context from `sourcesContent`, function name from scopes.

Sources: sentry-cli [`src/api/mod.rs`](https://github.com/getsentry/sentry-cli/blob/master/src/api/mod.rs), [`chunking/upload/options.rs`](https://github.com/getsentry/sentry-cli/blob/master/src/api/data_types/chunking/upload/options.rs), <https://docs.sentry.io/platforms/javascript/sourcemaps/troubleshooting_js/>

## Logs, spans and metrics

- `log`, `span` (v2) and `trace_metric` share one container: item header with `item_count` and `content_type` (`application/vnd.sentry.items.log+json`, `…span.v2+json`, `…trace-metric+json`), payload `{"version": 2, "ingest_settings": {…}, "items": […]}`.
- Typed attributes: `{"value": …, "type": "string|boolean|integer|double|array"}`, optional `unit`.
- A log: `timestamp`, `trace_id`, `span_id?`, `level` (`trace|debug|info|warn|error|fatal`), `body`, `severity_number?`, `attributes` (`sentry.environment`, `sentry.release`, `sentry.message.template`, `sentry.replay_id`, …). Up to 100 logs per envelope. JS: `Sentry.logger.*`, `consoleLoggingIntegration`.
- What CSP Scout stores of a log (#19): `timestamp` (never more than a minute ahead of receipt), `trace_id`, `span_id`, `level` (`warning` → `warn`, else from `severity_number`, else `info`), `severity_number`, `body` (up to 8 KiB), and `sentry.release`, `sentry.environment` and `sentry.message.template` as columns. Up to 100 other attributes, values as text (up to 1 KiB), with the privacy level applied: `strict` keeps only a hash of `user.id` of the `user.*` attributes; network addresses, HTTP headers and keys named like secrets are never stored; URLs lose their query string (and `url.query`, `url.fragment`, relative `http.target` and `url` theirs). At most 1 000 logs per item; a log without a body is dropped.
- Captured fixtures: `backend/tests/fixtures/sentry-browser-logs.envelope` (`Sentry.logger.*`) and `sentry-browser-console-logs.envelope` (`consoleLoggingIntegration`), from `npm run capture-logs` in `scripts/sentry-demo`.
- Transactions (`transaction` item with `contexts.trace`, `spans`, `measurements`) are still the default in most SDKs; span v2 (`traceLifecycle: 'stream'` in JS) will replace them. Both must be accepted.
- Web Vitals: `measurements.lcp|fcp|ttfb` (ms) and `cls` on the pageload transaction; INP as its own `ui.interaction.*` span.
- Trace propagation: `sentry-trace: <trace_id>-<span_id>[-<sampled>]` and `baggage` with `sentry-*` keys.
- JS SDK 11 streams span v2 by default (`traceLifecycle: 'stream'`); `'static'` sends transactions. Span v2 has only `ok` and `error` as status (the finer status is `sentry.status.message`), names a URL segment only by its method (`GET`) or kind (`Pageload`) with `sentry.segment.name.source: url` and `url.path`, and an HTTP client span only by its host (`url.full` has the URL). Spans of one trace can come in several envelopes. In stream mode LCP, CLS and INP are child spans (`ui.webvital.lcp`, `ui.webvital.cls`, `ui.interaction.*`) with `browser.web_vital.<name>.value`; FCP and TTFB are attributes of the pageload span. INP is a standalone span in both modes; the page it happened on is in `sentry.transaction`. SDK 8–10 sent standalone spans as one v1 span object per `span` item.
- What CSP Scout stores of a span (#21): trace, span, parent and segment ids, op, name, status, start and duration, release, environment, Web Vitals (`lcp`, `fcp`, `ttfb`, `inp`, `cls`) and up to 100 attributes with the same privacy rules as logs. Span v2 names are made the same as a transaction's: a URL segment becomes `<method> <url.path>` (`http.server`) or `url.path`, an HTTP client span `<method> <url.full>`, and the status the message. URLs in names (any `scheme://`, also inside a word such as `jdbc:postgresql://` or `url=https://`) lose credentials and fragment. Every word of a non-SQL name loses its query string unless `KEEP_QUERY_STRINGS` is set, and a query or fragment before a URL in a word takes the URL along. When a URL does not parse, or an `@` is left after cleaning (a password with `/`, `?` or `#`, an e-mail address in a kept query), only its scheme and the host after the last `@` stay. A description for grouping replaces SQL literals by `%s` (quoted strings with doubled-quote escapes, dollar-quoted strings, `"…"` unless the database treats it as an identifier; lists collapse to one). Outside standard SQL databases (PostgreSQL, SQLite, Oracle, SQL Server; there also in `E'…'`) a backslash right before a quote may or may not end a string, so the rest of the statement becomes `%s` and ids in URL paths (digits, UUIDs, hashes) by `*`. Under `strict`, SQL spans keep only that description, `db.statement` and `db.query.text` are scrubbed the same way and `db.query.parameter.*` is dropped. A span starting more than 30 days before or a day after its receipt is dropped. In every Sentry item, `\u0000` becomes `\uFFFD` before storage. A transaction's `user` becomes `user.*` attributes (hashed under `strict`). At most 1 000 spans per item; a span without trace id, span id or start time is dropped. Kept 14 days (Settings → General). Fixtures: `scripts/sentry-demo/capture-tracing-node.mjs` and `capture-tracing-browser.mjs`.

Sources: <https://develop.sentry.dev/sdk/telemetry/logs/>, <https://develop.sentry.dev/sdk/telemetry/spans/>, <https://develop.sentry.dev/sdk/telemetry/traces/>, <https://develop.sentry.dev/sdk/telemetry/traces/modules/web-vitals/>, <https://develop.sentry.dev/sdk/telemetry/metrics/>, <https://docs.sentry.io/platforms/javascript/logs/>

## Sessions and feedback

- `session`: `sid`, `did`, `seq`, `init`, `started`, `status` (`ok|exited|crashed|abnormal|unhandled`), `errors`, `attrs.release` (required), `attrs.environment`. `sessions`: pre-aggregated per-minute buckets from server SDKs.
- `feedback`: an event with `contexts.feedback` (`message`, `contact_email`, `name`, `url`, `associated_event_id`, `replay_id`); screenshots come as attachments with the same `event_id`.
- What the browser SDK 11 sends (captured): `did` is `user.id`, else the e-mail or user name. An unhandled error sets status `unhandled` (before SDK 11: `crashed`). A session that is no longer `ok` is sent again when the next session starts or the user changes, sometimes with a new `did`. The feedback widget sends the screenshot as an `attachment` item `screenshot.png` with `content_type: application/png` in the feedback's envelope.
- What CSP Scout stores (#20, [ADR 0024](../adr/0024-release-health-and-user-feedback.md)): per hour of the session's `started` time, release and environment the counts `started` (`init: true`, or the total of an aggregate bucket), `crashed`, `unhandled` and `abnormal`; a session's end counts once per `sid` (deduplicated in Valkey for 5 days). `exited` and `errored` are not stored; a session without a release is dropped. Users are counted as the `user.id` HMAC of `did` in Valkey sketches. Crash = `crashed` or `unhandled`; crash-free = 1 − crashes / started. Rollups are kept 13 months.
- Each feedback (and `user_report`) is an issue of type `feedback` with one event. The message is kept; `strict` drops `name` and `contact_email`; the URL loses its query string. The first PNG, JPEG or WebP attachment (by magic bytes, up to 5 MiB) is its screenshot, in the blob store at `attachments/<project>/<event_id>/screenshot` and removed with its event (90 days).
- Captured fixtures: `backend/tests/fixtures/sentry-browser-sessions/` (one envelope per update, application mode), `sentry-server-sessions.envelope` (request mode, serialized by the SDK's `createSessionEnvelope`), `sentry-browser-feedback.envelope` and `sentry-browser-feedback-error.envelope`, from `npm run capture-health` in `scripts/sentry-demo`; the hand-computed rates are in the script.

Sources: <https://develop.sentry.dev/sdk/telemetry/sessions/>, <https://develop.sentry.dev/sdk/telemetry/feedbacks/>, <https://docs.sentry.io/product/releases/health/>

## Session replay

- `replay_event`: `replay_id` (= `event_id`), `replay_type` (`session` or `buffer`), `segment_id`, `replay_start_timestamp`, `urls`, `trace_ids`, plus release, environment, SDK and request fields.
- `replay_recording`: item header with `length`; payload is a line `{"segment_id": N}`, `\n`, then the recording, which should be gzip but may be uncompressed. Detect by magic bytes (`1f 8b` gzip, `78 ..` zlib, `[` raw JSON).
- The recording is an array of rrweb events (`type`, `timestamp` in ms, `data`); type 5 custom events carry breadcrumbs, network spans and SDK options. Mobile SDKs send video segments (`replay_video`).
- Session mode sends a segment about every 5 s; buffer mode keeps the last 30–60 s and sends them on an error. Max 60 minutes; ends after 15 minutes idle.
- SDK defaults: mask all text, mask all inputs, block all media.
- Player: rrweb (MIT). Sentry records with its fork <https://github.com/getsentry/rrweb>; the matching player version is chosen in phase 5.
- Size per minute is not documented; phase 5 measures it.

Sources: <https://develop.sentry.dev/sdk/telemetry/replays/>, [replay-recording](https://develop.sentry.dev/sdk/foundations/envelopes/event-payloads/replay-recording/), <https://docs.sentry.io/platforms/javascript/session-replay/>

## Licenses

| Code | License | Use in CSP Scout (Apache-2.0) |
|---|---|---|
| Relay (`relay-*`), Symbolicator, sentry-cli, Sentry server | FSL-1.1 (Apache-2.0 or MIT two years after each release) | Not used, not copied. Docs and observable behavior only |
| `sentry-types` | MIT | Allowed (typed event access; its envelope parser rejects unknown item types) |
| `sourcemap` | BSD-3-Clause | Allowed |
| `symbolic` | MIT | Allowed (pin a stable version) |
| `js-source-scopes` | Apache-2.0 | Allowed |
| rrweb | MIT | Allowed |
| GlitchTip (MIT), Bugsink (PolyForm Shield), rustrak (AGPL-3.0), edde746/bugs (GPL-3.0) | – | Reference for behavior only, no code |

Source: Relay [`LICENSE.md`](https://github.com/getsentry/relay/blob/master/LICENSE.md)

## Open questions

- The exact compression framing the JS SDK uses for replay segments (gzip or zlib): handled by sniffing.
- The field that carries the replay ID on error events (`contexts.replay.replay_id` or a tag): checked against captured fixtures in phase 5.
- Escalating detection: only a summary of Sentry's formula is public (#31).
