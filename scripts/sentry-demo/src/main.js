import * as Sentry from '@sentry/browser'
import { checkout } from './cart.js'

Sentry.init({
  dsn: import.meta.env.VITE_SENTRY_DSN,
  release: import.meta.env.VITE_RELEASE || 'demo@1.0.0',
})

document.querySelector('#boom').addEventListener('click', () => checkout({ items: [] }))
