// Writes the nginx CSP header for the built UI: inline scripts of the generated HTML are allowed by hash.
// Usage: node scripts/csp.mjs .output/public > csp.conf
import { createHash } from 'node:crypto'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'

const root = process.argv[2]
const hashes = new Set()
const walk = (dir) => {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) walk(p)
    else if (name.endsWith('.html')) collect(readFileSync(p, 'utf8'))
  }
}
function collect(html) {
  for (const [, attrs, body] of html.matchAll(/<script([^>]*)>([\s\S]*?)<\/script>/g)) {
    if (/\bsrc=/.test(attrs) || /type="application\/json"/.test(attrs) || !body) continue
    hashes.add(`'sha256-${createHash('sha256').update(body, 'utf8').digest('base64')}'`)
  }
}
walk(root)
if (!hashes.size) throw new Error('no inline scripts found: check the build output')

const policy = [
  "default-src 'self'",
  `script-src 'self' ${[...hashes].sort().join(' ')}`,
  // Vue and the chart library set style attributes at runtime.
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self'",
  "connect-src 'self'",
  "object-src 'none'",
  "base-uri 'self'",
  "form-action 'self'",
  "frame-ancestors 'none'",
  // CSPScout watches its own UI: reports go to the built-in "CSPScout UI" project.
  'report-uri /r/cspscout-ui-reports',
].join('; ')
process.stdout.write(`add_header Content-Security-Policy "${policy}" always;\n`)
