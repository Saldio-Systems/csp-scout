import { KIND_LABEL, riskReason } from './format'
import { t } from './i18n'
import type { Breadcrumb, Frame, Issue, IssueDetail, LogRow, PolicyEntry, ReportDetail, StoredEvent, TraceResponse, TraceSpan } from './types'

/*
 * Copy for LLM (#84): one stored case as a Markdown prompt in the UI language.
 * Ingest keys are public, so reported values may be forged: they only go into the fenced data block,
 * never into the text around it. The prompt probably ends up at an external service: no personal data.
 */

/** One line, without control and invisible characters or email addresses, cut to `max` characters. */
function safe(v: unknown, max = 500): string {
  const s = String(v ?? '').slice(0, max * 2).replace(/[\s\p{Cc}]+/gu, ' ').replace(/\p{Cf}/gu, '')
    .replace(/[\w.+-]{1,64}@[a-z][\w-]*(?:\.[\w-]+)*\.[a-z]{2,}/gi, '[email]').trim()
  return s.length > max || String(v ?? '').length > max * 2 ? `${s.slice(0, max)} ${t('llm.cut')}` : s
}
/** `safe`, and URLs in it lose their query and fragment (KEEP_QUERY_STRINGS may have stored them). */
const clean = (v: unknown, max?: number) => safe(v, max).replace(/(\/[^\s?#'"`]*)[?#][^\s'"`]*/g, '$1')

const row = (label: string, value: unknown) => (value == null || value === '' ? [] : [`- ${label}: ${value}`])
/** A list below its label; what is over `max` is counted, not dropped silently. */
function list(label: string, lines: string[], max = 10) {
  if (!lines.length) return []
  const more = lines.length > max ? [`  - ${t('llm.more', { n: lines.length - max })}`] : []
  return [`- ${label}:`, ...lines.slice(0, max).map((l) => `  - ${l}`), ...more]
}

interface Parts { title: string; task: string; what: string; why: string; assessment?: string; data: string[]; rules: string; answer: string }

function prompt(p: Parts): string {
  const data = p.data.join('\n')
  // Longer than any run of backticks in the data, so no value can close the block.
  const fence = '`'.repeat(Math.max(3, ...[...data.matchAll(/`+/g)].map((m) => m[0].length + 1)))
  const section = (key: string, body: string) => `## ${t(`llm.heading.${key}`)}\n\n${body}`
  return [
    `# ${p.title}`, t(`llm.task.${p.task}`),
    section('what', p.what), section('why', p.why),
    ...(p.assessment ? [section('assessment', p.assessment)] : []),
    section('details', `${t('llm.untrusted')}\n\n${fence}\n${data}\n${fence}`),
    section('rules', t(`llm.rules.${p.rules}`)), section('answer', t(`llm.answer.${p.answer}`)),
  ].join('\n\n') + '\n'
}

export type Tendency = 'noise' | 'attack' | 'suspicious' | 'strict' | 'unclear'

/** What the stored risk (ADR 0029) points to; there is no scoring of its own here. */
export function tendency(noise: boolean, issue?: Pick<Issue, 'risk_level' | 'risk_reasons'>): Tendency {
  if (noise) return 'noise'
  if (issue?.risk_level === 'high') return 'attack'
  if (issue?.risk_level === 'medium') return 'suspicious'
  const misconfigured = issue?.risk_reasons?.some((r) => r === 'own-host' || r === 'allowed-host')
  return issue?.risk_level === 'low' && misconfigured ? 'strict' : 'unclear'
}

function assessment(type: string, noise: boolean, issue: Issue | undefined, missing: boolean): string {
  if (!noise && type !== 'csp' && type !== 'integrity') return t('llm.tendency.unscored')
  return [
    t(`llm.tendency.${tendency(noise, issue)}`), ...(missing ? [t('llm.riskUnavailable')] : []),
    ...(issue?.risk_reasons ?? []).map((r) => `- ${safe(riskReason(r), 200)}`),
  ].join('\n') + `\n\n${t('llm.estimate')}`
}

const mode = (r?: ReportDetail) => t(`llm.what.${r?.disposition === 'enforce' || r?.disposition === 'report' ? r.disposition : 'unknown'}`)
const kind = (type: string, k: string) => (type === 'csp' && KIND_LABEL[k] ? ` ${t('llm.what.kind', { kind: KIND_LABEL[k] })}` : '')

function policyLines(policy: string | null | undefined) {
  // report-uri and report-to say nothing about the case and hold the ingest key.
  const directives = (policy ?? '').split(';').map((d) => d.trim()).filter((d) => d && !/^report-(uri|to)\b/i.test(d))
  return list(t('llm.field.policy'), directives.map((d) => safe(d, 1500)), 40)
}

const reportRows = (r: ReportDetail) => [
  ...row(t('report.received'), r.received_at),
  ...row(t(`violated.${r.report_type}`), safe(r.directive)),
  ...row(t('report.blocked'), clean(r.blocked_uri || r.blocked_kind)),
  ...row(t('report.page'), clean(`${r.document_host}${r.document_path}`)),
  ...row(t('report.source'), r.source_file && [clean(r.source_file), r.line_no, r.column_no].filter(Boolean).join(':')),
  ...row(t('field.status_code'), r.status_code),
  ...row(t('field.browser'), [r.browser_version || r.browser, r.os].filter(Boolean).map((v) => safe(v)).join(' · ')),
  ...row(t('field.env'), safe(r.env)),
  ...row(t('field.release'), safe(r.release)),
  ...row(t('field.sample'), safe(r.sample)),
  ...policyLines(r.policy),
]

const security = (type: string) => ({ task: 'security', why: t(`llm.why.${type}`), rules: type === 'csp' ? 'csp' : 'other', answer: 'security' })

/** One report. `issue` carries its risk; undefined although the report has an issue: it could not be loaded. */
export function reportPrompt(r: ReportDetail, issue?: Issue): string {
  return prompt({
    ...security(r.report_type),
    title: t('llm.title.report', { type: t(`reportType.${r.report_type}`) }),
    what: mode(r) + kind(r.report_type, r.blocked_kind),
    assessment: assessment(r.report_type, r.is_noise, issue, r.issue_id != null && !issue),
    data: reportRows(r),
  })
}

/** An issue made of reports. `latest` has what the issue lacks: disposition and policy. */
export function issuePrompt(d: IssueDetail, latest?: ReportDetail): string {
  const i = d.issue
  const counts = (label: string, rows: { value: string; count: number }[]) =>
    list(label, rows.map((x) => `${clean(x.value)} (${x.count})`), 5)
  return prompt({
    ...security(i.report_type),
    title: t('llm.title.issue', { type: t(`reportType.${i.report_type}`) }),
    what: `${mode(latest)}${kind(i.report_type, i.blocked_kind)} ${t('llm.what.issue', { n: i.report_count })}`,
    assessment: assessment(i.report_type, latest?.is_noise ?? i.blocked_kind === 'extension', i, false),
    data: [
      ...row(t('issues.count'), i.report_count),
      ...row(t('issues.visitors'), i.reporters),
      ...row(t('issues.firstSeen'), i.first_seen),
      ...row(t('issues.lastSeen'), i.last_seen),
      ...(latest ? reportRows(latest) : [
        ...row(t(`violated.${i.report_type}`), safe(i.directive)),
        ...row(t('report.blocked'), clean(i.blocked_host || i.blocked_kind)),
        ...row(t('report.page'), clean(i.document_host)),
        ...row(t('report.source'), clean(i.source_file)),
      ]),
      ...counts(t('dashboard.pages'), d.pages),
      ...counts(t('field.browser'), d.browsers),
      ...counts(t('issue.envs'), d.envs),
      ...counts(t('issue.releases'), d.releases),
      ...list(t('llm.field.samples'), d.samples.map((s) =>
        [s.received_at, clean(s.document_path), clean(s.blocked_uri), safe(s.sample)].filter(Boolean).join(' · ')), 5),
    ],
  })
}

const frame = (f: Frame) => {
  const at = [clean(f.filename || f.abs_path || f.module || '?'), f.lineno, f.colno].filter(Boolean).join(':')
  return `${at}${f.function ? ` in ${safe(f.function, 200)}` : ''}${f.context_line ? ` → ${safe(f.context_line, 200)}` : ''}`
}
/** Only the technical fields of `data`: the rest may be form input or a request body. */
const crumb = (b: Breadcrumb) => [
  b.timestamp, safe(b.category), safe(b.level), clean(b.message, 200),
  safe(b.data?.method), clean(b.data?.url), safe(b.data?.status_code),
].filter(Boolean).join(' · ')

/** An error or feedback issue with the event on show. */
export function eventPrompt(d: IssueDetail, ev: StoredEvent | null): string {
  const i = d.issue
  const type = i.report_type === 'feedback' ? 'feedback' : 'error'
  const version = (key: string) => safe([ev?.contexts?.[key]?.name, ev?.contexts?.[key]?.version].filter(Boolean).join(' '))
  const common = [
    ...row(t('field.release'), safe(ev?.release)),
    ...row(t('field.env'), safe(ev?.environment)),
    ...row(t('field.browser'), [version('browser'), version('os')].filter(Boolean).join(' · ')),
  ]
  const fb = ev?.feedback
  return prompt({
    task: 'debug', rules: 'debug', answer: 'debug',
    title: t(`llm.title.${type}`), what: t(`llm.what.${type}`, { n: i.report_count }), why: t(`llm.why.${type}`),
    assessment: t('llm.tendency.unscored'),
    data: type === 'feedback' ? [
      ...row(t('llm.field.message'), clean(fb?.message ?? i.title, 2000)),
      ...row(t('report.page'), clean(fb?.url)),
      ...row(t('issues.lastSeen'), i.last_seen),
      ...common,
    ] : [
      ...row(t('issues.count'), i.report_count),
      ...row(t('issues.visitors'), i.reporters),
      ...row(t('issues.firstSeen'), i.first_seen),
      ...row(t('issues.lastSeen'), i.last_seen),
      ...row(t('field.level'), safe(i.level)),
      ...row(t('issue.culprit'), clean(i.culprit)),
      ...row(t('issue.platform'), safe(i.platform)),
      ...common,
      ...row(t('report.page'), clean([ev?.request?.method, ev?.request?.url].filter(Boolean).join(' '))),
      ...row(t('llm.field.message'), clean(ev?.message, 1000)),
      // Newest exception first, frames callee first, vendor frames only when there are no others.
      ...[...(ev?.exception?.values ?? [])].reverse().slice(0, 5).flatMap((e) => {
        const frames = [...(e.stacktrace?.frames ?? [])].reverse()
        const app = frames.filter((f) => f.in_app)
        return [
          ...row(t('llm.field.exception'), clean([e.type, e.value].filter(Boolean).join(': '), 1000)),
          ...list(t('llm.field.stack'), (app.length ? app : frames).map(frame), 20),
        ]
      }),
      ...list(t('issue.breadcrumbs'), [...(ev?.breadcrumbs?.values ?? [])].reverse().map(crumb), 15),
    ],
  })
}

/** Attributes that are technical by definition. Every other one may be personal and is only counted. */
const ATTRIBUTES = new Set([
  'http.request.method', 'http.method', 'http.response.status_code', 'http.status_code', 'http.response.body.size',
  'network.protocol.name', 'network.protocol.version', 'server.address', 'server.port', 'url.scheme', 'url.domain',
  'db.system', 'db.system.name', 'db.operation', 'db.operation.name', 'db.collection.name', 'rpc.system', 'rpc.service', 'rpc.method',
  'error.type', 'exception.type', 'code.function', 'code.function.name', 'code.filepath', 'code.file.path', 'code.lineno', 'code.line.number',
  'sentry.op', 'sentry.origin', 'sentry.sdk.name', 'sentry.sdk.version', 'browser.name', 'browser.version', 'os.name', 'os.version',
])
function attributes(a: Record<string, string>): string[] {
  const kept = Object.entries(a).filter(([k]) => ATTRIBUTES.has(k)).map(([k, v]) => `${k}=${clean(v, 200)}`)
  const left = Object.keys(a).length - kept.length
  return left ? [...kept, t('llm.omitted', { n: left })] : kept
}

export function logPrompt(l: LogRow): string {
  return prompt({
    task: 'debug', rules: 'debug', answer: 'debug',
    title: t('llm.title.log'), what: t('llm.what.log', { level: l.level }), why: t('llm.why.log'), assessment: t('llm.tendency.unscored'),
    data: [
      ...row(t('explorer.time'), l.occurred_at),
      ...row(t('llm.field.message'), clean(l.body, 4000)),
      ...row(t('logs.template'), clean(l.template, 1000)),
      ...row(t('field.release'), safe(l.release)),
      ...row(t('field.env'), safe(l.environment)),
      ...row(t('field.trace_id'), safe(l.trace_id)),
      ...list(t('logs.attributes'), attributes(l.attributes), 40),
    ],
  })
}

export function tracePrompt(id: string, data: TraceResponse): string {
  const spans = [...data.spans].sort((a, b) => b.duration_ms - a.duration_ms)
  const failed = spans.filter((s) => s.status !== 'ok')
  const start = Math.min(...spans.map((s) => Date.parse(s.start_at)))
  const root = data.spans.find((s) => s.is_segment) ?? data.spans[0]
  const span = (s: TraceSpan) => [
    safe(s.op), clean(s.name, 300), safe(s.status), `${s.duration_ms} ms`, `+${Date.parse(s.start_at) - start} ms`, ...attributes(s.attributes),
  ].filter(Boolean).join(' · ')
  // Failed first; the slowest ones fill up to 20.
  const shown = [...failed, ...spans.filter((s) => s.status === 'ok')]
  return prompt({
    task: 'debug', rules: 'debug', answer: 'debug',
    title: t('llm.title.trace'), why: t('llm.why.trace'), assessment: t('llm.tendency.unscored'),
    what: t('llm.what.trace', { n: spans.length, failed: failed.length, errors: data.errors.length })
      + (data.truncated ? ` ${t('llm.what.traceTruncated')}` : ''),
    data: [
      ...row(t('field.trace_id'), safe(id)),
      ...row(t('llm.field.started'), root?.start_at),
      ...row(t('field.release'), safe(root?.release)),
      ...row(t('field.env'), safe(root?.environment)),
      ...list(t('llm.field.errors'), data.errors.map((e) => [e.occurred_at, safe(e.level), clean(e.title), clean(e.culprit)].filter(Boolean).join(' · '))),
      ...list(t('llm.field.spans'), shown.map(span), 20),
    ],
  })
}

export function policyPrompt(p: PolicyEntry): string {
  return prompt({
    task: 'policy', rules: 'csp', answer: 'policy',
    title: t('llm.title.policy'), what: t('llm.what.policy', { n: p.report_count }),
    // Same rule and severity texts as the policies page. The source is a reported value: it is in the policy below.
    why: p.findings.length
      ? `${t('llm.why.policy')}\n\n${[...new Set(p.findings.map((f) => `- ${t(`policies.severity.${f.severity}`)}: ${t(`policies.rule.${f.rule}`)}`))].join('\n')}`
      : `${t('llm.why.policy')} ${t('policies.noFindings')}`,
    data: policyLines(p.policy),
  })
}
