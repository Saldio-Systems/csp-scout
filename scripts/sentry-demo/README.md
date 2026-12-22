# Sentry demo app

A small Vite app with the Sentry browser SDK. It throws an error on a button click, and its source maps are uploaded with sentry-cli. Use it to see a symbolicated stack trace in a local CSP Scout. The fixtures in `backend/tests/fixtures/sentry-demo/` come from this app.

Prerequisites: Node 22 or newer, and CSP Scout running locally (`just dev`, or the compose stack).

1. In CSP Scout, copy the project's DSN from **Settings → Projects**. Then create a token under **Settings → Upload tokens**.
2. Build the app with the DSN. The build also writes debug IDs into the bundles:

   ```sh
   npm install
   VITE_SENTRY_DSN="http://<key>@localhost:8080/<project id>" npm run build
   ```

3. Upload the source maps:

   ```sh
   export SENTRY_URL=http://localhost:8080 SENTRY_AUTH_TOKEN=sntryu_… SENTRY_ORG=default SENTRY_PROJECT=<project slug>
   npm run upload
   ```

4. Run `npm run preview`, open <http://localhost:5180> and click the button.

5. Under **Issues**, the error `TypeError: Cart is empty` shows `src/cart.js` and `totalPrice`, with the lines of code around them.

If you trigger the error before the upload, the issue keeps the minified frames. The frames of later events are rewritten.

`@sentry/cli` 4 prints a note that it is now `sentry`. The `sentry-cli` commands still work.

## Tracing fixtures

The tracing fixtures in `backend/tests/fixtures/` come from two scripts. Nothing is sent to a server.

- `npm run capture-tracing-node` runs one HTTP request through `@sentry/node`, once as a transaction and once as span v2, and writes `sentry-node-transaction/` and `sentry-node-span-v2/`.
- `npm run capture-tracing-browser` serves `tracing.html` on <http://localhost:5181> and writes every tracing envelope it receives through the SDK `tunnel`. Open `tracing.html?lifecycle=static`, click **Add to cart (slow)**, click **Go to cart**, wait two seconds and leave the page. Then do the same with `?lifecycle=stream`. This writes `sentry-browser-tracing-static/` and `sentry-browser-tracing-stream/`.
