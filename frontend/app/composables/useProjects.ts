import type { IngestKey, Project } from '~/utils/types'

const STORE = 'cspscout.project'

export const useProjectList = () => useState<Project[]>('projects', () => [])
export const useProjectKeys = () => useState<IngestKey[]>('project-keys', () => [])

export async function loadProjects() {
  const r = await api<{ projects: Project[]; keys: IngestKey[] }>('/api/projects')
  useProjectList().value = r.projects
  useProjectKeys().value = r.keys
  return r.projects
}

/** Last used project, else the first active one. */
export function defaultProject(): number | undefined {
  const list = useProjectList().value.filter((p) => !p.archived_at).sort((a, b) => a.id - b.id)
  const stored = Number(localStorage.getItem(STORE))
  return (list.find((p) => p.id === stored) ?? list[0])?.id
}

export function rememberProject(id: number) {
  localStorage.setItem(STORE, String(id))
}
