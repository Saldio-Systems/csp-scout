// Writes the session and feedback envelopes @sentry/browser sends to backend/tests/fixtures/
// (#20). Run with `npm run capture-health`. A custom transport captures the envelopes; nothing is sent.
//
// Sessions (application mode, release demo@1.0.0, environment test), what the SDK does on each step:
//   S1 user u-1: init; a handled error (errors 1); the next startSession sends it as exited
//   S2 user u-2: init; an unhandled error (`unhandled`, SDK 11+); the next startSession sends it again
//   S3 user u-1: init; ended (exited)
//   S4 no user:  init; an unhandled error; setUser(u-3) puts u-3 on its resend by the next startSession
//   S5 user u-3: init
// Hand-computed: 5 sessions, 2 crashed → 60 % crash-free sessions; users u-1, u-2, u-3, of which
// u-2 crashed (S4 had no user when it crashed) → 66.67 % crash-free users.
//
// The server fixture (request mode) is serialized by the SDK's own createSessionEnvelope from the
// aggregates the Node SDK sends: 7 + 2 + 1 + 5 = 15 sessions, 1 crashed → 93.33 % crash-free.
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import * as Sentry from '@sentry/browser'
import { createSessionEnvelope, serializeEnvelope } from '@sentry/core'

const out = new URL('../../backend/tests/fixtures/', import.meta.url)
const sent = []
const transport = () => ({
  send: async (env) => {
    sent.push(env)
    return { statusCode: 200 }
  },
  flush: async () => true,
})
const dsn = 'https://AbCdEfGhIjKlMnOpQrStUvWxYz012345@scout.example.com/42'

Sentry.init({ dsn, release: 'demo@1.0.0', environment: 'test', defaultIntegrations: false, transport })
// What browserSessionIntegration does on every page or route.
const session = (user) => {
  Sentry.setUser(user)
  Sentry.startSession({ ignoreDuration: true })
  Sentry.captureSession()
}
const unhandled = (msg) => Sentry.captureException(new Error(msg), { mechanism: { type: 'onerror', handled: false } })

session({ id: 'u-1', email: 'anna@example.com' })
Sentry.captureException(new Error('handled'))
session({ id: 'u-2' })
unhandled('crash 1')
session({ id: 'u-1' })
Sentry.endSession()
session(null)
unhandled('crash 2')
session({ id: 'u-3' })
await Sentry.flush(2000)

const dir = new URL('sentry-browser-sessions/', out)
rmSync(dir, { recursive: true, force: true })
mkdirSync(dir)
const sessions = sent.filter((env) => env[1][0][0].type === 'session')
sessions.forEach((env, i) => writeFileSync(new URL(`${String(i + 1).padStart(2, '0')}.envelope`, dir), serializeEnvelope(env)))

const aggregates = {
  attrs: { release: 'api@2.0.0', environment: 'production' },
  aggregates: [
    { started: '2026-12-14T16:00:00.000Z', exited: 7, errored: 2, crashed: 1 },
    { started: '2026-12-14T16:01:00.000Z', exited: 5 },
  ],
}
writeFileSync(
  new URL('sentry-server-sessions.envelope', out),
  serializeEnvelope(createSessionEnvelope(aggregates, Sentry.getClient().getDsn(), { name: 'sentry.javascript.node', version: '11.27.0' })),
)

// Feedback from the widget: the form calls sendFeedback with the screenshot as an attachment.
sent.length = 0
const png = Uint8Array.from(Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64'))
const errorId = Sentry.captureException(new Error('checkout failed'))
Sentry.captureFeedback(
  {
    message: 'The pay button does nothing.\nI tried twice.',
    name: 'Anna',
    email: 'anna@example.com',
    url: 'https://shop.example.com/checkout?token=s3cret',
    source: 'widget',
    associatedEventId: errorId,
  },
  { attachments: [{ filename: 'screenshot.png', data: png, contentType: 'application/png' }] },
)
await Sentry.flush(2000)
const write = (name, env) => writeFileSync(new URL(name, out), serializeEnvelope(env))
write('sentry-browser-feedback-error.envelope', sent.find((env) => env[1][0][0].type === 'event'))
write('sentry-browser-feedback.envelope', sent.find((env) => env[1][0][0].type === 'feedback'))
