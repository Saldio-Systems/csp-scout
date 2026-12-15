import * as Sentry from '@sentry/browser'

Sentry.init({
  dsn: import.meta.env.VITE_SENTRY_DSN,
  release: import.meta.env.VITE_RELEASE || 'policy-demo@1.0.0',
})

const out = document.querySelector('#out')

// Permissions-Policy: geolocation=() blocks this and sends a permissions-policy report.
document.querySelector('#locate').addEventListener('click', () => {
  navigator.geolocation.getCurrentPosition(
    (p) => (out.textContent = `${p.coords.latitude}, ${p.coords.longitude}`),
    (e) => (out.textContent = `Geolocation blocked: ${e.message}`),
  )
})

document.querySelector('#message').addEventListener('submit', (e) => {
  e.preventDefault()
  const text = new FormData(e.target).get('text')
  // Unsafe on purpose: innerHTML breaks require-trusted-types-for (report-only), an inline
  // onerror in the text breaks script-src (enforced).
  out.innerHTML = `Sending: ${text}`
  sendMessage(text)
})

// connect-src blocks the request; the error goes to Sentry as an unhandled rejection.
async function sendMessage(text) {
  try {
    await fetch('https://httpbin.org/post', { method: 'POST', body: text })
  } catch (cause) {
    throw new Error('Message not sent', { cause })
  }
}
