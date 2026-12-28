export type Role = 'viewer' | 'analyst' | 'admin'
export interface Me { id: number; username: string; role: Role; must_change_password: boolean }

export type Op = 'eq' | 'neq' | 'in' | 'not_in' | 'contains' | 'starts_with' | 'exists'
export interface Cond { field: string; op: Op; value?: unknown }
export type Filter = Cond | { and: Filter[] } | { or: Filter[] } | { not: Filter }

export interface FieldDef {
  name: string; label: string; rollup: boolean; kind: 'text' | 'bool' | 'int'; pick: boolean
  /** Exists on issues only (alert rules on issue events), not on reports. */
  issue_only?: boolean
}

export interface Project {
  id: number; slug: string; name: string; allowed_hosts: string[]; sensitive_paths: string[]; privacy_level: 'strict' | 'identified'
  escalation_interval_minutes: number
  created_at: string; archived_at: string | null
}
export interface ApiToken {
  id: number; name: string; projects: number[]; scopes: string[]; created_by: string | null
  created_at: string; last_used_at: string | null; revoked_at: string | null
}
export interface ServiceAccountToken {
  id: number; name: string; scopes: string[]; created_by: string | null; created_at: string
  expires_at: string | null; last_used_at: string | null; revoked_at: string | null
}
export interface ServiceAccount {
  id: number; name: string; description: string; created_by: string | null; created_at: string; disabled_at: string | null
  tokens: ServiceAccountToken[]
}
export interface IngestKey {
  id: number; project_id: number; key: string; label: string | null; created_at: string; revoked_at: string | null
}

export interface Kpi {
  reports: number; enforce: number; blocked_hosts: number; document_hosts: number; reporters: number
  issues: number; new_hosts: number; noise: number; total_with_noise: number
}
/** Per-kind counts next to the reports. */
export interface EventCounts { errors: number; feedback: number; logs: number; spans: number; sessions: number }
export interface Series { name: string; data: number[] }
export interface Anomaly { t: string; value: number; baseline: number }
export interface TimeSeries {
  step: number; buckets: string[]; series: Series[]; total: number[]; anomalies: Anomaly[]; source: string
}
export interface TopRow { value: string; count: number; reporters?: number }
export interface NewValue { field: string; value: string; first_seen: string; last_seen: string; count: number }

export interface ReportRow {
  id: number; received_at: string; report_type: ReportType; directive: string; blocked_kind: string; blocked_host: string; blocked_uri: string
  document_host: string; document_path: string; source_file: string; disposition: string; browser: string
  browser_version: string; os: string; device: string; env: string; release: string; is_noise: boolean
  issue_id: number | null; sample: string | null
}
export interface CampaignKpi {
  reports: number; campaign_reports: number; enforce: number; campaigns: number; sources: number
  blocked_hosts: number; pages: number; issues: number; reporters: number
}
export interface CampaignRow {
  campaign: string; source: string; medium: string; reports: number; enforce: number; blocked_hosts: number
  pages: number; issues: number; reporters: number; first_seen: string; last_seen: string
}
export interface CampaignsResponse { current: CampaignKpi; previous: CampaignKpi; rows: CampaignRow[] }
export interface ReportDetail extends ReportRow {
  project_id: number; format: string; referrer: string | null; line_no: number | null; column_no: number | null
  status_code: number | null; user_agent: string; language: string; age_ms: number | null
  tags: Record<string, string>; raw: unknown; policy: string | null; issue_status: string | null; reporter: string | null
  utm_source: string; utm_medium: string; utm_campaign: string
}

export type IssueStatus = 'new' | 'investigating' | 'resolved' | 'archived' | 'regressed' | 'escalating'
export type ReportType = 'csp' | 'integrity' | 'coep' | 'coop' | 'permissions-policy' | 'error' | 'feedback'
export type Level = 'fatal' | 'error' | 'warning' | 'info' | 'debug'
export type Priority = 'high' | 'medium' | 'low'
export type Risk = 'high' | 'medium' | 'low'
export interface Issue {
  id: number; project_id: number; report_type: ReportType; title: string; culprit: string; level: Level
  platform: string; priority: Priority; assignee_id: number | null
  directive: string; blocked_kind: string; blocked_host: string; document_host: string
  source_file: string; status: IssueStatus; first_seen: string; last_seen: string; report_count: number
  resolved_at: string | null; resolved_next_release: boolean; resolved_in_release: string | null
  regressed_at: string | null; archived_at: string | null; archived_until: string | null
  archived_until_count: number | null; first_release: string; last_release: string
  /** CSP: distinct visitors (daily hash); errors and feedback: distinct users (hashed user.id). */
  reporters: number
  archived_until_escalating?: boolean
  /** Last escalation (ADR 0031); count and limit are null once someone set a status. */
  escalated_at?: string | null; escalated_count?: number | null; escalated_limit?: number | null
  /** null: not scored. Reasons are `signal` or `signal:value` (ADR 0029). */
  risk_level?: Risk | null; risk_reasons?: string[]
}
/** `GET /api/issues/{id}`. */
export interface IssueDetail {
  issue: Issue
  history: { t: string; count: number }[]
  pages: { value: string; count: number }[]
  browsers: { value: string; count: number }[]
  envs: { value: string; count: number }[]
  releases: { value: string; count: number }[]
  samples: { id: number; received_at: string; document_path: string; blocked_uri: string; sample: string | null; browser_version: string; os: string; env: string; release: string; line_no: number | null }[]
  comments: { id: number; body: string; created_at: string; author: string | null }[]
  latest_event: StoredEvent | null
  tags: TagCount[]
  /** Feedback: the issue of the error it was sent about, while that event is kept. */
  associated_issue_id: number | null
  suspect_commits?: SuspectCommit[]
}
/** Live stream payload for `issue.new` / `issue.regressed`. */
export interface LiveIssue { id: number; project_id: number; report_type: ReportType; title: string; culprit: string; level: Level }
/** Ownership rules of a project (ADR 0032). */
export interface Ownership {
  rules: string; codeowners: string
  /** Name in the CODEOWNERS file -> user id. */
  owners: Record<string, number>
  names: string[]; ignored_lines: number[]
}
export interface Assignee { id: number; username: string }

export interface SavedView {
  id: number; owner_id: number; owner: string; project_id: number | null; name: string
  definition: { filter?: Cond[]; range?: string; from?: string; to?: string; noise?: boolean; page?: string }
  shared: boolean; favorite: boolean; updated_at: string
}

export interface User {
  id: number; username: string; role: Role; must_change_password: boolean; disabled_at: string | null
  created_at: string; last_login_at: string | null
}

export type IntegrationKind = 'ntfy' | 'webhook' | 'email'
export interface Integration {
  id: number; name: string; kind: IntegrationKind
  /** Admins only; null for other roles. Never holds a secret. */
  config: Record<string, unknown> | null
  has_secret: boolean; project_ids: number[]; enabled: boolean
  last_success_at: string | null; last_error_at: string | null; last_error: string | null; updated_at: string
}

export type AlertTrigger = 'issue.new' | 'issue.regressed' | 'issue.high_risk' | 'issue.escalating' | 'host.new' | 'threshold' | 'anomaly'
export type Severity = 'info' | 'warning' | 'critical'
export interface AlertRule {
  id: number; project_id: number; name: string; enabled: boolean; trigger: AlertTrigger
  filter: { and?: Cond[] }; threshold: number | null; window_minutes: number | null; severity: Severity
  notify_resolved: boolean; state: 'ok' | 'firing'; state_changed_at: string | null; created_by: string | null
  updated_at: string; last_delivery_at: string | null; targets: number[]
}
export interface Delivery {
  id: number; rule_id: number | null; rule: string | null; integration_id: number; integration: string
  kind: 'event' | 'firing' | 'resolved' | 'throttled' | 'digest'; title: string | null; status: 'pending' | 'sent' | 'failed'
  attempts: number; created_at: string; sent_at: string | null; next_attempt_at: string
  http_status: number | null; error: string | null
}

/** A stored Sentry error event as far as the UI reads it (normalised at ingest, privacy level applied). */
export interface Frame {
  filename?: string; abs_path?: string; function?: string; module?: string; lineno?: number; colno?: number
  context_line?: string; pre_context?: string[]; post_context?: string[]; in_app?: boolean
}
export interface Breadcrumb {
  timestamp?: string; type?: string; category?: string; level?: string; message?: string; data?: Record<string, string>
}
export interface StoredEvent {
  event_id?: string; timestamp?: string; level?: string; platform?: string; message?: string
  release?: string; environment?: string; dist?: string; transaction?: string; logger?: string
  exception?: { values: { type?: string; value?: string; stacktrace?: { frames: Frame[] } }[] }
  breadcrumbs?: { values: Breadcrumb[] }
  tags?: Record<string, string>
  contexts?: Record<string, Record<string, unknown>>
  request?: { url?: string; method?: string; query_string?: string }
  user?: Record<string, string>
  sdk?: { name?: string; version?: string }
  /** User feedback (#20); name and contact_email only under the privacy level `identified`. */
  feedback?: {
    message: string; url?: string; source?: string; associated_event_id?: string; replay_id?: string
    name?: string; contact_email?: string; screenshot?: { content_type: string; size: number }
  }
}
export interface EventRow {
  id: number; event_id: string; received_at: string; level: Level; release: string; environment: string
  browser: string; os: string; message: string | null
}
/** A commit of the release an error first appeared in that changed a file of its stack trace (ADR 0033). */
export interface SuspectCommit { sha: string; author: string; message: string; committed_at: string; files: string[] }
export interface TagCount { key: string; total: number; values: { value: string; count: number }[] }

/** A stored Sentry log (privacy level applied at ingest; attribute values are text). */
export type LogLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error' | 'fatal'
export interface LogRow {
  id: number; occurred_at: string; level: LogLevel; severity_number: number | null; body: string
  template: string | null; trace_id: string | null; span_id: string | null; release: string; environment: string
  attributes: Record<string, string>
}
export interface LogHistogram {
  step: number; buckets: string[]; series: { name: LogLevel; data: number[] }[]; total: number[]; source: 'rollups' | 'logs'
}

/** One span of a trace (#21). Times are the span's own; `duration_ms` may be 0. */
export interface TraceSpan {
  span_id: string; parent_span_id: string | null; segment_id: string | null; is_segment: boolean
  op: string; name: string; description: string; status: string; start_at: string; duration_ms: number
  release: string; environment: string; measurements: Partial<Record<Vital, number>> | null
  attributes: Record<string, string>
}
export interface TraceError { event_id: number; issue_id: number; title: string; culprit: string; level: string; occurred_at: string }
export interface TraceResponse { spans: TraceSpan[]; errors: TraceError[]; logs: number; truncated: boolean }

/** A group of the span explorer; `description` is null when grouped by op. */
export interface SpanGroup { op: string; description: string | null; count: number; avg_ms: number; p75_ms: number; p95_ms: number; total_ms: number }
export interface SpanSample { trace_id: string; span_id: string; op: string; name: string; status: string; start_at: string; duration_ms: number; release: string }

export type Vital = 'lcp' | 'inp' | 'cls' | 'fcp' | 'ttfb'
export type VitalStats = Partial<Record<Vital, { p75: number; count: number }>>
export interface VitalsResponse { items: { page: string; release: string; vitals: VitalStats }[]; totals: VitalStats }

/** Release health of one release in a range (#20). Rates are 0–1; null when there is nothing to divide by. */
export interface ReleaseHealth {
  release: string; first_seen: string | null; last_seen: string | null; sessions: number; crashes: number; abnormal: number
  crash_free_sessions: number | null
  /** null when the user estimates (Valkey) are unavailable. */
  users: number | null; crashed_users: number | null; crash_free_users: number | null
  adoption: number | null; errors: number
}
export interface ReleasesResponse {
  items: ReleaseHealth[]; environments: string[]
  totals: { sessions: number; crashes: number; crash_free_sessions: number | null; users: number | null; crash_free_users: number | null }
}

/** #12: stored CSP policies with lint findings, history diffs and report-only coverage. */
export type FindingSeverity = 'high' | 'medium' | 'low' | 'info'
export interface PolicyFinding { severity: FindingSeverity; rule: string; directive: string; source?: string }
export interface PolicyEntry {
  /** Hash (hex) of the newest stored variant. */
  id: string; policy: string; first_seen: string; last_seen: string; report_count: number
  /** Stored variants that differ only in nonce, order or case. */
  variants: number
  findings: PolicyFinding[]
}
export interface PoliciesResponse { items: PolicyEntry[]; truncated: boolean }
export interface PolicyChange { directive: string; status: 'added' | 'removed' | 'changed'; added: string[]; removed: string[] }
export interface CoverageRow { host: string; path: string; enforce: number; report: number }
export interface CoverageResponse { items: CoverageRow[]; truncated: boolean }
