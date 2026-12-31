import { describe, expect, it, vi } from 'vitest'
import { ActionLatch, OwnedResourceLoader, RequestGate } from './async'

function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

describe('ActionLatch 同步准入门闩', () => {
  it('第一个请求未完成前第二次调用被同步拒绝且绝不执行 fn（双击只执行一次）', async () => {
    const latch = new ActionLatch()
    const d = deferred<string>()
    const fn1 = vi.fn(() => d.promise)
    const fn2 = vi.fn(async () => 'second')

    const p1 = latch.tryRun('analyze', fn1)
    expect(latch.busy).toBe(true)
    expect(latch.key).toBe('analyze')

    const r2 = await latch.tryRun('analyze', fn2)
    expect(r2).toBeNull()
    expect(fn2).not.toHaveBeenCalled()
    expect(fn1).toHaveBeenCalledTimes(1)

    d.resolve('done')
    expect(await p1).toBe('done')
    expect(latch.busy).toBe(false)

    // 释放后可再次执行
    expect(await latch.tryRun('apply', async () => 'ok')).toBe('ok')
  })

  it('同步抛错与异步 reject 都会释放门闩', async () => {
    const latch = new ActionLatch()
    await expect(latch.tryRun('boom', () => { throw new Error('sync') })).rejects.toThrow('sync')
    expect(latch.busy).toBe(false)
    await expect(latch.tryRun('boom', async () => { throw new Error('async') })).rejects.toThrow('async')
    expect(latch.busy).toBe(false)
  })
})

describe('RequestGate 与 OwnedResourceLoader 异步归属', () => {
  it('乱序到达的旧响应不会覆盖新选中项的预览结果', async () => {
    const loader = new OwnedResourceLoader<string>()
    const da = deferred<string>()
    const db = deferred<string>()
    const results: string[] = []

    const pa = loader.load(1, () => da.promise, v => { if (v !== null) results.push(v) })
    const pb = loader.load(2, () => db.promise, v => { if (v !== null) results.push(v) })

    // 先完成新请求 B，再完成旧请求 A
    db.resolve('issue-2-preview')
    await pb
    da.resolve('issue-1-preview')
    await pa

    expect(results).toEqual(['issue-2-preview'])
  })

  it('同一 issue 连续刷新预览时也只采纳最新一次请求', async () => {
    const loader = new OwnedResourceLoader<string>()
    const first = deferred<string>()
    const second = deferred<string>()
    const results: string[] = []
    const p1 = loader.load(5, () => first.promise, v => { if (v !== null) results.push(v) })
    const p2 = loader.load(5, () => second.promise, v => { if (v !== null) results.push(v) })

    second.resolve('new-hash')
    await p2
    first.resolve('old-hash')
    await p1
    expect(results).toEqual(['new-hash'])
  })

  it('清空选中项后迟到的响应被丢弃，错误回调同样受归属门控', async () => {
    const loader = new OwnedResourceLoader<string>()
    const d = deferred<string>()
    const ok = vi.fn()
    const errCb = vi.fn()
    const p1 = loader.load(9, () => d.promise, (v, e) => { ok(v); errCb(e) })
    loader.clear()
    d.resolve('late')
    await p1
    expect(ok).not.toHaveBeenCalled()

    const de = deferred<string>()
    const onErr = vi.fn()
    const p2 = loader.load(9, () => de.promise, onErr)
    loader.load(10, async () => 'ten', () => {})
    de.reject(new Error('old failed'))
    await p2
    expect(onErr).not.toHaveBeenCalled()
  })

  it('RequestGate 基础语义正确', () => {
    const g = new RequestGate()
    const t1 = g.begin()
    expect(g.isCurrent(t1)).toBe(true)
    const t2 = g.begin()
    expect(g.isCurrent(t1)).toBe(false)
    expect(g.isCurrent(t2)).toBe(true)
    g.invalidate()
    expect(g.isCurrent(t2)).toBe(false)
  })
})
