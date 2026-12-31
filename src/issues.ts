export interface Issue {
  id: number
  title: string
  evidence: string
  resolved: boolean
  count: number
  lastSeen: number
  analysis: string
}

export type Status = 'open' | 'resolved' | 'all'

export function filterIssues(issues: Issue[], query = '', status: Status = 'open') {
  const term = query.trim().toLowerCase()
  return issues.filter(issue => {
    if (status !== 'all' && issue.resolved !== (status === 'resolved')) return false
    return !term || `#${issue.id}`.includes(term) || issue.title.toLowerCase().includes(term)
      || issue.evidence.toLowerCase().includes(term)
  })
}
