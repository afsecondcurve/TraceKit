import { describe, expect, it } from 'vitest'
import { canAnalyzeStatus, filterIssues, STATUS_LABELS, type Issue, type IssueStatus } from './issues'

const base: Issue = {
  id: 12, title: '数据库连接失败', evidence: 'Connection Timeout', contextLogs: '',
  count: 3, logTime: '', firstSeen: 100, lastSeen: 123, status: 'open', statusLabel: '待确认',
  analysis: '', rootCause: '', confidence: null, suggestions: [], verification: '', patchError: '',
  contextHash: '', hasPatch: false, patch: null,
}

const make = (id: number, status: IssueStatus, title = base.title): Issue => ({
  ...base, id, status, statusLabel: STATUS_LABELS[status], title,
})

const closed = make(34, 'resolved', '请求失败')
const open = make(12, 'open')
const ignored = make(56, 'ignored')
const verifying = make(78, 'verifying')

describe('filterIssues', () => {
  it('默认待办筛选排除已解决和已忽略，并包含疑似解决待确认项', () => {
    const likely = make(90, 'likely_resolved')
    const applied = make(91, 'applied')
    expect(filterIssues([closed, open, ignored, likely, applied])).toEqual([open, likely])
  })

  it('按具体状态筛选、预设分组筛选互不混淆且保留顺序', () => {
    const items = [closed, open, ignored, verifying]
    expect(filterIssues(items, '', 'resolved')).toEqual([closed])
    expect(filterIssues(items, '', 'open')).toEqual([open])
    expect(filterIssues(items, '', 'verifying')).toEqual([verifying])
    expect(filterIssues(items, '', 'closed')).toEqual([closed, ignored])
    expect(filterIssues(items, '  ', 'all')).toEqual(items)
  })

  it('可按标题、编号、证据或中文状态名搜索', () => {
    expect(filterIssues([open, closed], ' 数据库 ')).toEqual([open])
    expect(filterIssues([open, closed], 'timeOUT', 'all')).toEqual([open, closed])
    expect(filterIssues([open, closed], '#34', 'all')).toEqual([closed])
    expect(filterIssues([open, closed], '已解决', 'all')).toEqual([closed])
  })

  it('搜索不会绕过状态筛选', () => {
    expect(filterIssues([open, closed], '请求')).toEqual([])
    expect(filterIssues([open, closed], '12', 'resolved')).toEqual([])
  })

  it('仅允许待确认、分析失败、需复核、复发、疑似解决进入 AI 分析', () => {
    expect(canAnalyzeStatus('open')).toBe(true)
    expect(canAnalyzeStatus('needs_review')).toBe(true)
    expect(canAnalyzeStatus('applied')).toBe(false)
    expect(canAnalyzeStatus('verifying')).toBe(false)
    expect(canAnalyzeStatus('resolved')).toBe(false)
    expect(canAnalyzeStatus('ignored')).toBe(false)
  })
})
