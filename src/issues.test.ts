import { expect, it } from 'vitest'
import { filterIssues } from './issues'

const open = { id: 12, title: '数据库连接失败', evidence: 'Connection Timeout', resolved: false, count: 3, analysis: '', lastSeen: 123 }
const closed = { ...open, id: 34, title: '请求失败', resolved: true }
const issues = [closed, open]

it('默认不显示已解决的问题', () => {
  expect(filterIssues(issues)).toEqual([open])
})
it('全部和仅已解决筛选保留原有顺序', () => {
  expect(filterIssues(issues, '', 'resolved')).toEqual([closed])
  expect(filterIssues(issues, '  ', 'all')).toEqual([closed, open])
})
it('可按标题、编号或脱敏证据搜索', () => {
  expect(filterIssues(issues, ' 数据库 ')).toEqual([open])
  expect(filterIssues(issues, 'timeOUT', 'all')).toEqual(issues)
  expect(filterIssues(issues, '#34', 'all')).toEqual([closed])
})
it('搜索不会绕过状态筛选', () => {
  expect(filterIssues(issues, '请求')).toEqual([])
  expect(filterIssues(issues, '12', 'resolved')).toEqual([])
})
