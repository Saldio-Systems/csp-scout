// Serves tracing.html and writes the tracing envelopes @sentry/browser sends through its tunnel to
// backend/tests/fixtures/sentry-browser-tracing-{static,stream}/. Run with
// `npm run capture-tracing-browser`, then in a browser for each of `?lifecycle=static` and
// `?lifecycle=stream`: open http://localhost:5181/tracing.html?lifecycle=…, click "Add to cart",
// click "Go to cart", wait two seconds and close the tab (the SDK sends INP and CLS on hide).
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'vite'

const out = new URL('../../backend/tests/fixtures/', import.meta.url)
const counts = {}
const tracing = /"type":"(transaction|span)"/

const tunnel = {
  name: 'tunnel',
  configureServer(server) {
    server.middlewares.use((req, res, next) => {
      const url = new URL(req.url, 'http://localhost')
      if (url.pathname === '/api/cart') return res.end('{}')
      if (url.pathname !== '/tunnel') return next()
      const lifecycle = url.searchParams.get('lifecycle') === 'static' ? 'static' : 'stream'
      const chunks = []
      req.on('data', (c) => chunks.push(c))
      req.on('end', () => {
        const body = Buffer.concat(chunks)
        res.end('{}')
        if (!tracing.test(body.toString())) return
        const dir = new URL(`sentry-browser-tracing-${lifecycle}/`, out)
        if (!counts[lifecycle]) {
          rmSync(dir, { recursive: true, force: true })
          mkdirSync(dir)
        }
        counts[lifecycle] = (counts[lifecycle] ?? 0) + 1
        const file = `${String(counts[lifecycle]).padStart(2, '0')}.envelope`
        writeFileSync(new URL(file, dir), body)
        console.log(`${lifecycle}/${file}`)
      })
    })
  },
}

const server = await createServer({ configFile: false, root: new URL('.', import.meta.url).pathname, server: { port: 5181, strictPort: true }, plugins: [tunnel] })
await server.listen()
server.printUrls()
