import type { Issue } from '~/utils/types'

export const issue = (over: Partial<Issue> = {}): Issue => ({
  id: 5, project_id: 1, report_type: 'csp', title: 'script-src evil.example', culprit: '', level: 'error',
  platform: '', priority: 'medium', assignee_id: null, directive: 'script-src', blocked_kind: 'external',
  blocked_host: 'evil.example', document_host: 'shop.example', source_file: 'app.js', status: 'new',
  first_seen: '2026-12-01T00:00:00Z', last_seen: '2026-12-14T00:00:00Z', report_count: 42,
  resolved_at: null, resolved_next_release: false, resolved_in_release: null, regressed_at: null,
  archived_at: null, archived_until: null, archived_until_count: null, first_release: '', last_release: '',
  reporters: 7, ...over,
})

export const detail = (i: Issue, over: Record<string, unknown> = {}) => ({
  issue: i, history: [{ t: '2026-12-14T00:00:00Z', count: 3 }], pages: [{ value: '/cart', count: 3 }],
  browsers: [{ value: 'Firefox', count: 2 }], envs: [], releases: [], comments: [], latest_event: null, tags: [],
  samples: [{ id: 9, received_at: '2026-12-14T00:00:00Z', document_path: '/cart', blocked_uri: '', sample: 'eval(x)', browser_version: 'Firefox 140', os: 'Linux', env: '', release: '', line_no: null }],
  ...over,
})

export const login = (role: 'viewer' | 'analyst' | 'admin') => {
  useMe().value = { id: 1, username: 'me', role, must_change_password: false }
}
