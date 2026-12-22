import { afterEach, expect, it, vi } from 'vitest'
import { issue, report } from './fixtures'

// In its own file: the UI language is fixed when the modules load, and resetting them breaks mounted components.
afterEach(() => localStorage.removeItem('locale'))

it('writes a German prompt with English technical terms', async () => {
  localStorage.setItem('locale', 'de')
  vi.resetModules()
  const { reportPrompt } = await import('~/utils/llm')
  const p = reportPrompt(report(), issue({ risk_level: 'low', risk_reasons: ['allowed-host'] }))
  for (const s of ['## Was passiert ist', 'Antworte auf Deutsch', 'in einer anderen Directive: vermutlich eine Misconfiguration', 'Least Privilege']) expect(p).toContain(s)
  expect(p).not.toMatch(/What happened|Direktive|Fehlkonfiguration|Verstoss|Rauschen|Umgebung|\bllm\./)
})
