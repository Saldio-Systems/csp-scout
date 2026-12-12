import type { SavedView } from '~/utils/types'

export const useViewList = () => useState<SavedView[]>('views', () => [])

export async function loadViews() {
  useViewList().value = await api<SavedView[]>('/api/views')
}

/** Applies a saved view to the scope and opens its page. */
export async function openView(v: SavedView) {
  const state = useScopeState()
  const d = v.definition
  state.value = {
    project: v.project_id ?? state.value.project,
    range: d.range ?? '24h',
    from: d.from,
    to: d.to,
    conds: d.filter ?? [],
    noise: d.noise ?? false,
  }
  await nextTick()
  await navigateTo(useScopedLink()(d.page ?? '/explorer'))
}
