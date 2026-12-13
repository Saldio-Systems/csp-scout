# 0004. Static Nuxt SPA served by nginx behind Envoy

- Status: Accepted
- Date: 2026-12-12

## Context

The UI is an analyst tool behind a login: no SEO, no public pages, but many tables, filters and charts. The UI should run under a strict CSP of its own and report its own violations. In production one host serves the UI, the API (`/api/`), the report endpoint (`/r/`) and a long-lived SSE stream, over TLS.

## Decision

- The frontend is Nuxt 4 in SPA mode (`ssr: false`), built statically with `nuxt generate`, with Nuxt UI v4 and Apache ECharts. An unprivileged nginx serves the files with SPA fallback, caching and security headers.
- Envoy is the single entry point: it terminates TLS (production: TLS 1.2+, HTTP/2, HSTS, redirect from port 80), routes `/api/` and `/r/` to the backend and everything else to nginx. The SSE route has no overall timeout.
- The UI's CSP allows `script-src 'self'` plus hashes of the few inline scripts, computed at build time, and reports to the built-in project "CSPScout UI".

## Consequences

- Positive: no Node.js process in production; the frontend image is static files. Same origin for UI and API, so no CORS for the UI and `SameSite=Strict` cookies work ([0005](0005-server-side-sessions-no-jwt.md)). Strict CSP is possible because there is no server-rendered inline state.
- Negative: two proxies (Envoy and nginx) to configure. No server-side rendering, so the first paint waits for the JavaScript bundle.
- Follow-ups: none.

## Alternatives considered

- **Nuxt with SSR (Node.js server)** – no benefit behind a login, adds a runtime and makes a hash-based CSP harder.
- **nginx alone as edge proxy** – possible. Envoy was chosen for per-route stream timeouts and certificate reload without a restart (SDS); nginx stays for what it does best, serving static files.
