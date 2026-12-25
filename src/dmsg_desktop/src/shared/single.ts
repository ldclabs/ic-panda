/**
 * `work`, one run at a time: calls arriving while a run is in flight coalesce
 * into a single follow-up run. Each run settles its own callers so a failure
 * on an explicit request is never silently masked by a queued background run.
 */
export function single(work: () => Promise<unknown>): () => Promise<void> {
  type Waiter = { resolve(): void; reject(error: unknown): void }
  let active = false
  let next: Waiter[] = []

  async function drain(initial: Waiter[]) {
    let batch = initial
    try {
      while (batch.length) {
        try {
          await work()
          for (const waiter of batch) waiter.resolve()
        } catch (error) {
          for (const waiter of batch) waiter.reject(error)
        }
        batch = next
        next = []
      }
    } finally {
      active = false
    }
  }

  return () =>
    new Promise<void>((resolve, reject) => {
      if (active) {
        next.push({ resolve, reject })
        return
      }
      active = true
      void drain([{ resolve, reject }])
    })
}

const MODE_PRIORITY = { local: 0, swr: 1, fresh: 2 } as const

/**
 * Mode-aware coalescing reader (`fresh > swr > local`): concurrent queued calls
 * upgrade the pending run to the highest requested freshness without losing errors.
 */
export function singleMode<M extends 'local' | 'swr' | 'fresh' = 'local' | 'swr' | 'fresh'>(
  work: (mode: M) => Promise<unknown>,
  fallback: M = 'swr' as M
): (mode?: M) => Promise<void> {
  type Waiter = { resolve(): void; reject(error: unknown): void }
  let active = false
  let queuedMode: M | null = null
  let next: Waiter[] = []

  async function drain(firstMode: M, firstBatch: Waiter[]) {
    let mode: M | null = firstMode
    let batch = firstBatch
    try {
      while (mode !== null && batch.length) {
        try {
          await work(mode)
          for (const waiter of batch) waiter.resolve()
        } catch (error) {
          for (const waiter of batch) waiter.reject(error)
        }
        mode = queuedMode
        queuedMode = null
        batch = next
        next = []
      }
    } finally {
      active = false
    }
  }

  return (requested?: M) => {
    const mode = requested ?? fallback
    return new Promise<void>((resolve, reject) => {
      if (active) {
        if (queuedMode === null || MODE_PRIORITY[mode] > MODE_PRIORITY[queuedMode]) queuedMode = mode
        next.push({ resolve, reject })
        return
      }
      active = true
      void drain(mode, [{ resolve, reject }])
    })
  }
}
