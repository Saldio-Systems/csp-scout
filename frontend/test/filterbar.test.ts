import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { byText, mountInApp, settle, stubApi, type, unmountAll } from './mount'
import FilterBar from '~/components/FilterBar.vue'
import type { Cond, FieldDef } from '~/utils/types'

const FIELDS: FieldDef[] = [
  { name: 'blocked_host', label: 'Blocked host', kind: 'text', pick: true, rollup: true },
  { name: 'document_path', label: 'Document path', kind: 'text', pick: false, rollup: false },
  { name: 'status_code', label: 'Status', kind: 'int', pick: false, rollup: false },
  { name: 'is_noise', label: 'Noise', kind: 'bool', pick: false, rollup: true },
  { name: 'level', label: 'Level', kind: 'text', pick: true, rollup: true, issue_only: true },
]

let api: ReturnType<typeof stubApi>
const conds = () => useScopeState().value.conds
const button = (text: string) => byText('button', text)
const input = () => document.body.querySelector<HTMLInputElement>('[role=dialog] input')!

async function mount(start: Cond[] = [], props: Record<string, unknown> = {}) {
  useScopeState().value = { project: 1, range: '24h', conds: start, noise: false }
  const w = await mountInApp(FilterBar, props)
  await settle()
  return w
}

describe('FilterBar', () => {
  beforeEach(() => {
    useFieldList().value = []
    api = stubApi({
      '/api/fields': FIELDS,
      '/api/facets/': [{ value: 'a.example', count: 10 }, { value: 'b.example', count: 4 }],
    })
    vi.stubGlobal('fetch', api.fetch)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    unmountAll()
  })

  it('shows conditions as chips and removes them', async () => {
    await mount([
      { field: 'blocked_host', op: 'in', value: ['x.example', 'y.example', 'z.example'] },
      { field: 'document_path', op: 'exists' },
    ])
    expect(button('Blocked host').textContent).toContain('x.example, y.example +1')
    byText('button[aria-label^="Remove filter"]', '').click()
    await settle(1)
    expect(conds()).toEqual([{ field: 'document_path', op: 'exists' }])
    button(t('filter.removeAll')).click()
    await settle(1)
    expect(conds()).toEqual([])
  })

  it('adds a text condition in three steps', async () => {
    await mount()
    button(t('filter.add')).click()
    await settle()
    // Step 1 lists the fields, without noise (own switch) and issue-only fields.
    const options = [...document.body.querySelectorAll('[role=option]')].map((o) => o.textContent)
    expect(options.join()).not.toContain('Level')
    byText('[role=option]', fieldLabel('document_path')).click()
    await settle()
    const add = button(t('common.add'))
    expect(add.hasAttribute('disabled')).toBe(true)
    type(input(), '  /checkout ')
    await settle()
    add.click()
    await settle()
    expect(conds()).toEqual([{ field: 'document_path', op: 'eq', value: '/checkout' }])
  })

  it('offers every issue type in alert rules, also those without reports', async () => {
    useFieldList().value = [{ name: 'report_type', label: 'Type', kind: 'text', pick: true, rollup: false }]
    await mount([{ field: 'report_type', op: 'in', value: ['error'] }], { conds: [{ field: 'report_type', op: 'in', value: ['error'] }], only: ['report_type'] })
    button(fieldLabel('report_type')).click()
    await settle()
    expect(byText('[role=option]', t('reportType.error')).getAttribute('aria-selected')).toBe('true')
    expect(byText('[role=option]', t('reportType.feedback'))).toBeTruthy()
    expect(byText('[role=option]', t('reportType.integrity'))).toBeTruthy()
  })

  it('picks values from the facets of the current scope', async () => {
    await mount([{ field: 'blocked_host', op: 'in', value: ['a.example'] }])
    button(fieldLabel('blocked_host')).click()
    await settle()
    const facets = api.calls.filter((c) => c.path === '/api/facets/blocked_host')
    expect(facets.at(-1)!.body).toMatchObject({ project: 1, limit: 50 })
    expect(byText('[role=option]', 'a.example').getAttribute('aria-selected')).toBe('true')
    byText('[role=option]', 'b.example').click()
    await settle()
    button(t('common.apply')).click()
    await settle()
    expect(conds()).toEqual([{ field: 'blocked_host', op: 'in', value: ['a.example', 'b.example'] }])
  })

  it('searches the facets after a pause', async () => {
    await mount([{ field: 'blocked_host', op: 'in', value: ['a.example'] }])
    button(fieldLabel('blocked_host')).click()
    await settle()
    type(input(), 'b.')
    type(input(), 'b.ex')
    // Debounced: only the last search term is sent.
    await vi.waitFor(() => expect(api.calls.at(-1)!.body).toMatchObject({ q: 'b.ex' }))
    expect(api.calls.filter((c) => (c.body as { q?: string })?.q === 'b.')).toEqual([])
  })

  it('edits a number condition and keeps its position', async () => {
    await mount([
      { field: 'status_code', op: 'eq', value: 404 },
      { field: 'document_path', op: 'exists' },
    ])
    button(fieldLabel('status_code')).click()
    await settle()
    expect(input().value).toBe('404')
    type(input(), '500')
    await settle()
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    await settle()
    expect(conds()[0]).toEqual({ field: 'status_code', op: 'eq', value: 500 })
    expect(conds()).toHaveLength(2)
  })

  it('offers a tag field for a typed tag key', async () => {
    await mount()
    button(t('filter.add')).click()
    await settle()
    expect(byText('[role=option]', t('filter.tagHint')).hasAttribute('disabled')).toBe(true)
    type(input(), 'tag.Team!')
    await vi.waitFor(() => byText('[role=option]', t('filter.tag', { tag: 'team' })))
    byText('[role=option]', t('filter.tag', { tag: 'team' })).click()
    await settle()
    expect(api.calls.at(-1)!.path).toBe('/api/facets/tag.team')
  })

  it('edits its own list with v-model, limited to the given fields', async () => {
    const update = vi.fn()
    await mount([], {
      conds: [{ field: 'is_noise', op: 'eq', value: true }],
      only: ['is_noise', 'level'],
      hideNoiseToggle: true,
      'onUpdate:conds': update,
    })
    expect(document.body.textContent).not.toContain(t('filter.showNoise'))
    button(fieldLabel('is_noise')).click()
    await settle()
    button(t('common.apply')).click()
    await settle()
    expect(update).toHaveBeenCalledWith([{ field: 'is_noise', op: 'eq', value: true }])
    expect(conds()).toEqual([])
  })
})
