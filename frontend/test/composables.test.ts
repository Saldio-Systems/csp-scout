import { afterEach, describe, expect, it, vi } from 'vitest'
import type { FieldDef, Project, SavedView } from '~/utils/types'

const project = (id: number, archived = false): Project => ({
  id, slug: `p${id}`, name: `P${id}`, allowed_hosts: [], privacy_level: 'strict',
  created_at: '', archived_at: archived ? '2026-01-01' : null,
})

describe('projects', () => {
  afterEach(() => localStorage.clear())

  it('picks the remembered project, else the first active one', () => {
    useProjectList().value = [project(3), project(1, true), project(2)]
    expect(defaultProject()).toBe(2)
    rememberProject(3)
    expect(defaultProject()).toBe(3)
    rememberProject(1) // archived: ignored
    expect(defaultProject()).toBe(2)
    useProjectList().value = []
    expect(defaultProject()).toBeUndefined()
  })
})

describe('session', () => {
  it('ranks roles', () => {
    const can = useCan()
    useMe().value = null
    expect(can('viewer')).toBe(false)
    useMe().value = { id: 1, username: 'a', role: 'analyst', must_change_password: false }
    expect([can('viewer'), can('analyst'), can('admin')]).toEqual([true, true, false])
  })
})

describe('fields', () => {
  it('labels fields: tags, translated names, backend labels, else the name', () => {
    useFieldList().value = [{ name: 'custom', label: 'Custom label' } as FieldDef]
    expect(fieldLabel('tag.release')).toBe('Tag release')
    expect(fieldLabel('custom')).toBe('Custom label')
    expect(fieldLabel('unknown_field')).toBe('unknown_field')
  })

  it('labels values', () => {
    expect(valueLabel('x', '')).toBe(t('value.empty'))
    expect(valueLabel('x', null)).toBe(t('value.empty'))
    expect(valueLabel('is_noise', true)).toBe(t('common.yes'))
    expect(valueLabel('is_noise', false)).toBe(t('common.no'))
    expect(valueLabel('disposition', 'enforce')).toBe(t('value.enforce'))
    expect(valueLabel('disposition', 'report')).toBe(t('value.report'))
    expect(valueLabel('disposition', 'other')).toBe('other')
    expect(valueLabel('blocked_kind', 'no-such-kind')).toBe('no-such-kind')
    expect(valueLabel('port', 443)).toBe('443')
    expect(valueLabel('report_type', 'integrity')).toBe(t('reportType.integrity'))
    expect(valueLabel('report_type', 'no-such-type')).toBe('no-such-type')
  })
})

describe('alert rules', () => {
  it('limits filter fields per trigger as the backend does', () => {
    const fields = [{ name: 'directive', rollup: true }, { name: 'url', rollup: false }] as FieldDef[]
    expect(ruleFields('issue.new', fields)).toContain('blocked_host')
    expect(ruleFields('host.new', fields)).toEqual(['blocked_host'])
    expect(ruleFields('anomaly', fields)).toEqual(['directive'])
    expect(ruleFields('threshold', fields)).toBeUndefined()
    expect(TRIGGERS.filter(isEventTrigger)).toEqual(['issue.new', 'issue.regressed', 'issue.high_risk', 'issue.escalating', 'host.new'])
    expect(triggerLabel('issue.new')).not.toContain('alerts.triggers')
  })
})

describe('saved views', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('applies a view to the scope and opens its page', async () => {
    useMe().value = { id: 1, username: 'a', role: 'admin', must_change_password: false }
    useScopeState().value = { project: 9, range: '24h', conds: [], noise: false }
    const filter = [{ field: 'directive', op: 'eq' as const, value: 'img-src' }]
    const view = { project_id: null, definition: { filter, range: '7d', page: '/issues' } } as unknown as SavedView
    await openView(view)
    expect(useScopeState().value).toMatchObject({ project: 9, range: '7d', conds: filter, noise: false })
    await vi.waitFor(() => expect(useRouter().currentRoute.value.path).toBe('/issues'))
    await useRouter().replace('/')
  })

  it('loads the list from the API', async () => {
    vi.stubGlobal('fetch', async () => new Response('[{"id":1}]', { headers: { 'content-type': 'application/json' } }))
    await loadViews()
    expect(useViewList().value).toEqual([{ id: 1 }])
  })
})
