// Writes the log envelopes @sentry/browser sends for `Sentry.logger.*` and `consoleLoggingIntegration`
// to backend/tests/fixtures/ (the console fixture's stack trace path is replaced by hand afterwards).
// Run with `npm run capture-logs`. A custom transport captures the envelopes; nothing is sent.
import { writeFileSync } from 'node:fs'
import * as Sentry from '@sentry/browser'
import { serializeEnvelope } from '@sentry/core'

const out = new URL('../../backend/tests/fixtures/', import.meta.url)
const sent = []
const transport = () => ({
  send: async (env) => {
    sent.push(serializeEnvelope(env))
    return { statusCode: 200 }
  },
  flush: async () => true,
})

Sentry.init({
  dsn: 'https://AbCdEfGhIjKlMnOpQrStUvWxYz012345@scout.example.com/42',
  release: 'demo@1.0.0',
  environment: 'test',
  enableLogs: true,
  defaultIntegrations: false,
  integrations: [Sentry.consoleLoggingIntegration({ levels: ['log', 'warn', 'error'] })],
  transport,
})
Sentry.setUser({ id: 'u-17', email: 'anna@example.com', username: 'anna', ip_address: '203.0.113.9' })

Sentry.logger.info(Sentry.logger.fmt`Cart loaded with ${3} items for ${'anna@example.com'}`, { 'cart.id': 'c-9', 'page.url': 'https://shop.example.com/cart?token=s3cret' })
Sentry.logger.warn('Payment retry', { attempt: 2, 'http.status_code': 503, ok: false, ratio: 0.5 })
Sentry.logger.error('Checkout failed', { 'order.id': 'o-1' })
Sentry.logger.trace('trace detail')
Sentry.logger.debug('debug detail')
Sentry.logger.fatal('fatal detail')
await Sentry.flush(2000)
writeFileSync(new URL('sentry-browser-logs.envelope', out), sent.join(''))

sent.length = 0
console.log('Console message %s with %d', 'text', 42)
console.warn('Console warning', { a: 1 })
console.error(new Error('Console error'))
await Sentry.flush(2000)
writeFileSync(new URL('sentry-browser-console-logs.envelope', out), sent.join(''))
