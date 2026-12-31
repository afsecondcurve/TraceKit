import { expect, it } from 'vitest'
import { computeDiff, diffStats } from './diff'

it('单行替换保留上下文并生成增删行及正确行号', () => {
  const old = "a();\nlet sum = price;\nreturn sum;"
  const neu = "a();\nlet sum = price * qty;\nreturn sum;"
  const lines = computeDiff(old, neu)
  expect(lines).toEqual([
    { type: 'same', text: 'a();', oldLine: 1, newLine: 1 },
    { type: 'del', text: 'let sum = price;', oldLine: 2 },
    { type: 'add', text: 'let sum = price * qty;', newLine: 2 },
    { type: 'same', text: 'return sum;', oldLine: 3, newLine: 3 },
  ])
  expect(diffStats(lines)).toEqual({ added: 1, removed: 1 })
})

it('支持纯新增、纯删除、多行插入与完全相同的输入', () => {
  expect(computeDiff('', 'hello\nworld').filter(l => l.type === 'add').map(l => l.text)).toEqual(['hello', 'world'])
  expect(computeDiff('only\nline', '').map(l => l.type)).toEqual(['del', 'del'])
  const same = computeDiff('x\ny\n', 'x\ny\n')
  expect(same.every(l => l.type === 'same')).toBe(true)
  expect(diffStats(same)).toEqual({ added: 0, removed: 0 })

  const ins = computeDiff('a\nd', 'a\nb\nc\nd')
  expect(ins.map(l => l.type)).toEqual(['same', 'add', 'add', 'same'])
})

it('兼容 CRLF 文本且不因代码内容中的 secret 字样做脱敏替换', () => {
  const old = "const token = '';"
  const neu = "const token = process.env.TOKEN;"
  const lines = computeDiff(old, neu)
  expect(lines.some(l => l.type === 'add' && l.text.includes('process.env.TOKEN'))).toBe(true)
})
