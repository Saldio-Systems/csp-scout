export type Role = 'viewer' | 'analyst' | 'admin'
export interface Me { id: number; username: string; role: Role; must_change_password: boolean }

export type Op = 'eq' | 'neq' | 'in' | 'not_in' | 'contains' | 'starts_with' | 'exists'
export interface Cond { field: string; op: Op; value?: unknown }
export type Filter = Cond | { and: Filter[] } | { or: Filter[] } | { not: Filter }

export interface FieldDef { name: string; label: string; rollup: boolean; kind: 'text' | 'bool' | 'int'; pick: boolean }

export interface Project {
  id: number; slug: string; name: string; allowed_hosts: string[]; created_at: string; archived_at: string | null
}
export interface IngestKey {
  id: number; project_id: number; key: string; label: string | null; created_at: string; revoked_at: string | null
}

export interface Kpi {
  reports: number; enforce: number; blocked_hosts: number; document_hosts: number; reporters: number
  issues: number; new_hosts: number; noise: number; total_with_noise: number
}
export interface Series { name: string; data: number[] }
export interface Anomaly { t: string; value: number; baseline: number }
export interface TimeSeries {
  step: number; buckets: string[]; series: Series[]; total: number[]; anomalies: Anomaly[]; source: string
}
export interface TopRow { value: string; count: number; reporters?: number }
export interface NewValue { field: string; value: string; first_seen: string; last_seen: string; count: number }

export interface ReportRow {
  id: number; received_at: string; directive: string; blocked_kind: string; blocked_host: string; blocked_uri: string
  document_host: string; document_path: string; source_file: string; disposition: string; browser: string
  browser_version: string; os: string; device: string; env: string; release: string; is_noise: boolean
  issue_id: number | null; sample: string | null
}
export interface ReportDetail extends ReportRow {
  project_id: number; format: string; referrer: string | null; line_no: number | null; column_no: number | null
  status_code: number | null; user_agent: string; language: string; age_ms: number | null
  tags: Record<string, string>; raw: unknown; policy: string | null; issue_status: string | null; reporter: string | null
}

export type IssueStatus = 'new' | 'investigating' | 'resolved' | 'ignored' | 'regressed'
export interface Issue {
  id: number; project_id: number; directive: string; blocked_kind: string; blocked_host: string; document_host: string
  source_file: string; status: IssueStatus; first_seen: string; last_seen: string; report_count: number
  resolved_at: string | null; regressed_at: string | null; reporters: number
}

export interface SavedView {
  id: number; owner_id: number; owner: string; project_id: number | null; name: string
  definition: { filter?: Cond[]; range?: string; from?: string; to?: string; noise?: boolean; page?: string }
  shared: boolean; favorite: boolean; updated_at: string
}

export interface User {
  id: number; username: string; role: Role; must_change_password: boolean; disabled_at: string | null
  created_at: string; last_login_at: string | null
}
