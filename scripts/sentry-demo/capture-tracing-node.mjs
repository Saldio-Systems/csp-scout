// Writes the tracing envelopes @sentry/node sends for one HTTP request to backend/tests/fixtures/:
// once as a transaction (`traceLifecycle: 'static'`) and once as span v2 (`'stream'`, the
// default). Both runs serve the same request, so they give the same waterfall.
// Run with `npm run capture-tracing-node`. A custom transport captures the envelopes; nothing is sent.
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import * as Sentry from '@sentry/node'
import { serializeEnvelope } from '@sentry/core'

const lifecycle = process.argv[2]
if (!['static', 'stream'].includes(lifecycle)) {
  // Each lifecycle needs a fresh process: the SDK is set up once per process.
  const { execFileSync } = await import('node:child_process')
  for (const l of ['static', 'stream']) {
    execFileSync(process.execPath, [new URL(import.meta.url).pathname, l], { stdio: 'inherit' })
  }
  process.exit(0)
}

const out = new URL('../../backend/tests/fixtures/', import.meta.url)
const sent = []
// Only the tracing envelopes (sessions and client reports have fixtures of their own).
const tracing = (env) => env[1].some(([h]) => h.type === 'transaction' || h.type === 'span')
Sentry.init({
  dsn: 'https://AbCdEfGhIjKlMnOpQrStUvWxYz012345@scout.example.com/42',
  release: 'shop-api@2.1.0',
  environment: 'test',
  tracesSampleRate: 1,
  traceLifecycle: lifecycle,
  // The test client's request must not hand a trace of its own to the shop.
  tracePropagationTargets: [],
  integrations: [Sentry.httpIntegration({ ignoreIncomingRequests: (url) => url.startsWith('/charge/') })],
  transport: () => ({
    send: async (env) => {
      if (tracing(env)) sent.push(serializeEnvelope(env))
      return { statusCode: 200 }
    },
    flush: async () => true,
  }),
})

const http = await import('node:http')
// Fixed ports: URLs in span names must be the same in both runs.
const listen = (server, port) => new Promise((ok) => server.listen(port, '127.0.0.1', () => ok(port)))
const pause = (ms) => new Promise((ok) => setTimeout(ok, ms))

// The payment service the shop calls; not traced itself (it stands for another process).
const payments = await listen(
  http.createServer((_req, res) => setTimeout(() => res.end('{"ok":true}'), 15)),
  41802,
)

const shop = await listen(
  http.createServer(async (req, res) => {
    Sentry.setUser({ id: 'u-17', email: 'anna@example.com', ip_address: '203.0.113.9' })
    await Sentry.startSpan(
      { op: 'db.query', name: "SELECT * FROM carts WHERE id = 42 AND owner = 'anna@example.com'", attributes: { 'db.system.name': 'postgresql' } },
      () => pause(5),
    )
    await Sentry.startSpan({ op: 'function', name: 'price cart' }, async () => {
      await Sentry.startSpan(
        { op: 'db.query', name: 'SELECT price FROM items WHERE id IN (1, 2, 3)', attributes: { 'db.system.name': 'postgresql' } },
        () => pause(3),
      )
      await Sentry.startSpan({ op: 'cache.get', name: 'prices:eur' }, (span) => {
        span.setStatus({ code: 2, message: 'internal_error' })
        return pause(1)
      })
    })
    await fetch(`http://127.0.0.1:${payments}/charge/9f3b2c1d-7e4a-4b8c-9d0e-1f2a3b4c5d6e?token=s3cret`)
    res.end('ok')
  }),
  41801,
)

// The test client is no part of the shop's trace.
await Sentry.suppressTracing(() => fetch(`http://127.0.0.1:${shop}/cart/42?token=s3cret`))
await pause(100)
await Sentry.flush(2000)
const name = lifecycle === 'static' ? 'transaction' : 'span-v2'
// One envelope per file: the tests read a file as one envelope. Streamed spans come in several.
const dir = new URL(`sentry-node-${name}/`, out)
rmSync(dir, { recursive: true, force: true })
mkdirSync(dir)
sent.forEach((env, i) => writeFileSync(new URL(`${String(i + 1).padStart(2, '0')}.envelope`, dir), env))
console.log(`${name}: ${sent.length} envelope(s)`)
process.exit(0)
