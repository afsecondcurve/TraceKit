export interface DiffLine {
  type: 'same' | 'add' | 'del'
  text: string
  oldLine?: number
  newLine?: number
}

export function computeDiff(oldText: string, newText: string): DiffLine[] {
  const a = oldText === '' ? [] : oldText.replace(/\r\n/g, '\n').split('\n')
  const b = newText === '' ? [] : newText.replace(/\r\n/g, '\n').split('\n')
  // 最后一行若因末尾换行产生空串，保留它能让行号与原文件一致；仅在两端都有行尾换行时一致处理。
  const aLines = trimTrailingEmpty(a, oldText)
  const bLines = trimTrailingEmpty(b, newText)

  let prefix = 0
  while (prefix < aLines.length && prefix < bLines.length && aLines[prefix] === bLines[prefix]) prefix++
  let suffix = 0
  while (
    suffix < aLines.length - prefix &&
    suffix < bLines.length - prefix &&
    aLines[aLines.length - 1 - suffix] === bLines[bLines.length - 1 - suffix]
  ) suffix++

  const out: DiffLine[] = []
  for (let i = 0; i < prefix; i++) out.push({ type: 'same', text: aLines[i], oldLine: i + 1, newLine: i + 1 })

  const midA = aLines.slice(prefix, aLines.length - suffix)
  const midB = bLines.slice(prefix, bLines.length - suffix)
  const mid = lcsMiddle(midA, midB, prefix + 1, prefix + 1)
  out.push(...mid)

  for (let i = 0; i < suffix; i++) {
    const oldIdx = aLines.length - suffix + i + 1
    const newIdx = bLines.length - suffix + i + 1
    out.push({ type: 'same', text: aLines[aLines.length - suffix + i], oldLine: oldIdx, newLine: newIdx })
  }
  return out
}

function trimTrailingEmpty(lines: string[], raw: string): string[] {
  if (lines.length > 0 && raw.endsWith('\n') && lines[lines.length - 1] === '') return lines.slice(0, -1)
  return lines
}

function lcsMiddle(a: string[], b: string[], oldStart: number, newStart: number): DiffLine[] {
  const m = a.length
  const n = b.length
  if (m === 0) return b.map((text, i) => ({ type: 'add', text, newLine: newStart + i }))
  if (n === 0) return a.map((text, i) => ({ type: 'del', text, oldLine: oldStart + i }))
  if (m * n > 4_000_000) {
    return [
      ...a.map((text, i) => ({ type: 'del' as const, text, oldLine: oldStart + i })),
      ...b.map((text, i) => ({ type: 'add' as const, text, newLine: newStart + i })),
    ]
  }

  // dp[(i)*(n+1)+j] = LCS length of a[i..] and b[j..]
  const width = n + 1
  const dp = new Uint32Array((m + 1) * width)
  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      dp[i * width + j] = a[i] === b[j]
        ? dp[(i + 1) * width + (j + 1)] + 1
        : Math.max(dp[(i + 1) * width + j], dp[i * width + (j + 1)])
    }
  }

  const out: DiffLine[] = []
  let i = 0
  let j = 0
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      out.push({ type: 'same', text: a[i], oldLine: oldStart + i, newLine: newStart + j })
      i++
      j++
    } else if (dp[(i + 1) * width + j] >= dp[i * width + (j + 1)]) {
      out.push({ type: 'del', text: a[i], oldLine: oldStart + i })
      i++
    } else {
      out.push({ type: 'add', text: b[j], newLine: newStart + j })
      j++
    }
  }
  while (i < m) {
    out.push({ type: 'del', text: a[i], oldLine: oldStart + i })
    i++
  }
  while (j < n) {
    out.push({ type: 'add', text: b[j], newLine: newStart + j })
    j++
  }
  return out
}

export function diffStats(lines: DiffLine[]): { added: number; removed: number } {
  let added = 0
  let removed = 0
  for (const l of lines) {
    if (l.type === 'add') added++
    else if (l.type === 'del') removed++
  }
  return { added, removed }
}
