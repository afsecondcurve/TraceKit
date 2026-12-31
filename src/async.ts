/** 单调递增请求序号门：旧请求的迟到响应不得覆盖新请求或已清空的视图。 */
export class RequestGate {
  private seq = 0

  begin(): number {
    return ++this.seq
  }

  isCurrent(token: number): boolean {
    return token === this.seq
  }

  invalidate(): void {
    this.seq++
  }
}

/**
 * 同步准入门闩：在第一个 await 之前同步占位，双击或重叠调用在忙时直接返回 null 且绝不执行 fn。
 * 同步 throw 或 Promise reject 都会在 finally 中释放门闩。
 */
export class ActionLatch {
  private active = false
  private runningKey = ''

  get busy(): boolean {
    return this.active
  }

  get key(): string {
    return this.runningKey
  }

  async tryRun<T>(key: string, fn: () => Promise<T> | T): Promise<T | null> {
    if (this.active) return null
    this.active = true
    this.runningKey = key
    try {
      return await fn()
    } finally {
      this.active = false
      this.runningKey = ''
    }
  }
}

/**
 * 异步资源加载器：把「请求序号 + 归属 id」绑在一起。
 * 只有最后一次 load 且 id 未变化时的结果才会回调 onResult，切换选中项或 clear 后旧结果直接丢弃。
 */
export class OwnedResourceLoader<T> {
  private gate = new RequestGate()
  private currentId: number | null = null

  load(
    id: number,
    fetcher: (id: number) => Promise<T>,
    onResult: (value: T | null, error: string | null) => void,
  ): Promise<void> {
    this.currentId = id
    const token = this.gate.begin()
    return Promise.resolve()
      .then(() => fetcher(id))
      .then(
        value => {
          if (this.currentId === id && this.gate.isCurrent(token)) onResult(value, null)
        },
        error => {
          if (this.currentId === id && this.gate.isCurrent(token)) onResult(null, String(error))
        },
      )
  }

  clear(): void {
    this.currentId = null
    this.gate.invalidate()
  }
}
