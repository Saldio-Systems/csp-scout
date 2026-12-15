import { defineConfig, loadEnv } from 'vite'

// The page's response headers. The ingest key of the DSN is also the key of the report endpoint.
export default defineConfig(({ mode }) => {
  const dsn = loadEnv(mode, process.cwd()).VITE_SENTRY_DSN
  if (!dsn) throw new Error('VITE_SENTRY_DSN is missing: copy .env.example to .env')
  const { origin, username } = new URL(dsn)
  const endpoint = `${origin}/r/${username}`
  const headers = {
    'Reporting-Endpoints': `cspscout="${endpoint}"`,
    'Content-Security-Policy': [
      "default-src 'self'",
      "script-src 'self' 'report-sample'",
      "style-src 'self'",
      "img-src 'self'",
      `connect-src 'self' ${origin}`,
      `report-uri ${endpoint}`,
      'report-to cspscout',
    ].join('; '),
    'Content-Security-Policy-Report-Only': "require-trusted-types-for 'script'; report-to cspscout",
    'Permissions-Policy': 'geolocation=();report-to=cspscout, camera=();report-to=cspscout',
  }
  return {
    server: { headers },
    preview: { headers },
    build: { sourcemap: true },
  }
})
