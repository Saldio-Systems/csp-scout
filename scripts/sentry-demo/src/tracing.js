// Page for `capture-tracing-browser.mjs`: pageload, a slow click (INP), a layout shift (CLS)
// and a client-side navigation. `?lifecycle=static` sends transactions, else span v2.
import * as Sentry from '@sentry/browser'

const lifecycle = new URLSearchParams(location.search).get('lifecycle') === 'static' ? 'static' : 'stream'
Sentry.init({
  dsn: 'https://AbCdEfGhIjKlMnOpQrStUvWxYz012345@scout.example.com/42',
  release: 'demo@1.0.0',
  environment: 'test',
  tunnel: `/tunnel?lifecycle=${lifecycle}`,
  tracesSampleRate: 1,
  traceLifecycle: lifecycle,
  integrations: [Sentry.browserTracingIntegration()],
})
Sentry.setUser({ id: 'u-17', email: 'anna@example.com' })

// A banner that pushes the page down: a layout shift.
setTimeout(() => {
  const banner = document.createElement('div')
  banner.style.height = '120px'
  banner.textContent = 'Free shipping today'
  document.body.prepend(banner)
}, 300)

document.querySelector('#slow').addEventListener('click', () => {
  const end = performance.now() + 300
  while (performance.now() < end) {
    // Busy: the next paint waits, so the interaction is slow.
  }
  fetch('/api/cart?token=s3cret', { method: 'POST' }).catch(() => {})
})

document.querySelector('#cart').addEventListener('click', (e) => {
  e.preventDefault()
  history.pushState({}, '', `/cart?lifecycle=${lifecycle}`)
  document.querySelector('h1').textContent = 'Cart'
})
