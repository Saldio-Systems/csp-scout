# Policy demo page

A small page that runs next to CSP Scout and breaks its own policies on purpose. Every element sends a report to CSP Scout, so you can see on a real example how events arrive and how they are shown. It sets a Content Security Policy, a report-only policy and a Permissions-Policy, reports errors with the Sentry browser SDK, and uploads its source maps with sentry-cli. No framework: Vite only builds the page and sets the response headers.

Prerequisites: Node 22 or newer, Chrome or Edge, and CSP Scout running locally on <http://localhost:8080> (`just dev-deps`, `just dev-backend`, `just dev-frontend`, or `just up`).

1. In CSP Scout, copy the project's DSN from **Settings → Projects**, and create a token under **Settings → Upload tokens**.
2. Copy `.env.example` to `.env` and fill in the DSN, the token and the project slug. The report endpoint `/r/<key>` is built from the DSN.
3. Run `just demo` in the repository root (or `npm install && npm run build && npm run upload && npm run preview` here).
4. Open <http://localhost:5181>, click the button and send the text.

| Element | What it does | What arrives in CSP Scout |
|---|---|---|
| Image | loads from `picsum.photos` | CSP `img-src`, blocked host `picsum.photos` |
| Button "Where am I?" | asks for the location | Permissions-Policy `geolocation` |
| Text and Send | shows the text with `innerHTML` | Trusted Types `require-trusted-types-for` (report-only); the default text `<img src=x onerror=…>` also gives CSP `script-src-attr` with a sample |
| | posts the text to `httpbin.org` | CSP `connect-src`, blocked host `httpbin.org` |
| | the failed request throws | Sentry error `Message not sent` with frames in `src/main.js` |

The headers are in `vite.config.js`. `npm run dev` serves the same headers without a build, but the Sentry frames are then not from uploaded source maps.

- The Reporting API (Permissions-Policy, Trusted Types, and CSP through `report-to`) works in Chromium browsers only, and the browser sends its reports in batches: they can take up to a minute. Firefox and Safari send the CSP reports through `report-uri` right away.
- If the project has allowed hosts, add `localhost`, otherwise the reports are dropped.
- A browser started by test automation (Playwright, Puppeteer) runs with `--disable-background-networking` and sends no reports at all. Use a normal browser window.
