export type IssueStatus =
  | 'open'
  | 'applied'
  | 'verifying'
  | 'likely_resolved'
  | 'resolved'
  | 'ignored'
  | 'analysis_failed'
  | 'needs_review'
  | 'regressed'

export const STATUS_LABELS: Record<IssueStatus, string> = {
  open: '待确认',
  applied: '待部署',
  verifying: '待验证',
  likely_resolved: '疑似解决',
  resolved: '已解决',
  ignored: '已忽略',
  analysis_failed: '分析失败',
  needs_review: '需复核',
  regressed: '复发',
}

export interface PatchInfo {
  id: number
  state: 'proposed' | 'applied'
  relPath: string
  startLine: number
  oldText: string
  newText: string
}

export interface Issue {
  id: number
  title: string
  evidence: string
  contextLogs: string
  count: number
  logTime: string
  firstSeen: number
  lastSeen: number
  status: IssueStatus
  statusLabel: string
  analysis: string
  rootCause: string
  confidence: number | null
  suggestions: string[]
  verification: string
  patchError: string
  contextHash: string
  hasPatch: boolean
  patch: PatchInfo | null
}

export interface Workspace {
  id: number
  name: string
  dir: string
  logPath: string
  lastScanComplete: boolean
  issues: Issue[]
  history: { time: number; summary: string; complete: boolean }[]
}

export interface Settings {
  gateway: string
  model: string
  hasKey: boolean
}

export interface SourceSnippet {
  path: string
  startLine: number
  endLine: number
  content: string
  sha256: string
}

export interface ContextView {
  id: number
  evidence: string
  contextLogs: string
  source: SourceSnippet[]
  warnings: string[]
  contextHash: string
  analysisKey: string
  hasSource: boolean
}

export interface PatchCheck {
  hasPatch: boolean
  canApply: boolean
  canUndo: boolean
  blocker?: string
  applyBlocker?: string
  undoBlocker?: string
  patchId?: number
  relPath?: string
  oldText?: string
  newText?: string
  startLine?: number
  state?: string
  currentSha256?: string
  matches?: number
}

export interface IssueEvent {
  id: number
  time: number
  kind: string
  detail: string
}

export interface Snapshot {
  workspaces: Workspace[]
  settings: Settings
}

export type StatusFilter = 'pending' | 'verifying' | 'attention' | 'closed' | 'all' | IssueStatus

export const FILTER_OPTIONS: { value: StatusFilter; label: string }[] = [
  { value: 'pending', label: '待办处理' },
  { value: 'verifying', label: '部署验证' },
  { value: 'attention', label: '异常/复发' },
  { value: 'closed', label: '已关闭' },
  { value: 'all', label: '全部' },
]

const PENDING_STATUSES: readonly IssueStatus[] = ['open', 'analysis_failed', 'needs_review', 'regressed', 'likely_resolved']
const VERIFY_STATUSES: readonly IssueStatus[] = ['applied', 'verifying', 'likely_resolved']
const ATTENTION_STATUSES: readonly IssueStatus[] = ['analysis_failed', 'needs_review', 'regressed']
const CLOSED_STATUSES: readonly IssueStatus[] = ['resolved', 'ignored']

export const ANALYZABLE_STATUSES: readonly IssueStatus[] = ['open', 'analysis_failed', 'needs_review', 'regressed', 'likely_resolved']

export function canAnalyzeStatus(status: IssueStatus): boolean {
  return ANALYZABLE_STATUSES.includes(status)
}

export function statusTone(status: IssueStatus): string {
  switch (status) {
    case 'open':
    case 'likely_resolved':
      return 'warn'
    case 'analysis_failed':
    case 'regressed':
      return 'bad'
    case 'applied':
    case 'verifying':
    case 'needs_review':
      return 'info'
    case 'resolved':
      return ''
    default:
      return 'muted'
  }
}

export function filterIssues(issues: Issue[], query = '', filter: StatusFilter = 'pending'): Issue[] {
  const term = query.trim().toLowerCase()
  return issues.filter(issue => {
    if (filter === 'pending' && !PENDING_STATUSES.includes(issue.status)) return false
    else if (filter === 'verifying' && !VERIFY_STATUSES.includes(issue.status)) return false
    else if (filter === 'attention' && !ATTENTION_STATUSES.includes(issue.status)) return false
    else if (filter === 'closed' && !CLOSED_STATUSES.includes(issue.status)) return false
    else if (filter !== 'all' && filter !== 'pending' && filter !== 'verifying' && filter !== 'attention' && filter !== 'closed' && issue.status !== filter) return false
    const label = (issue.statusLabel || STATUS_LABELS[issue.status] || '').toLowerCase()
    return !term || `#${issue.id}`.includes(term) || issue.title.toLowerCase().includes(term)
      || issue.evidence.toLowerCase().includes(term) || label.includes(term)
  })
}

export const EVENT_LABELS: Record<string, string> = {
  scan: '日志扫描',
  analyze: 'AI 分析',
  analysis_failed: '分析失败',
  apply: '应用补丁',
  undo: '撤销补丁',
  conflict: '冲突阻断',
  verify: '开始验证',
  close: '确认解决',
  still_present: '问题仍存在',
  likely: '疑似解决',
  recur: '日志复发',
  needs_review: '标记需复核',
  review_restored: '恢复待确认',
  ignore: '忽略',
  reopen: '重新打开',
  migrate: '数据迁移',
}
