export interface CompanionStreamSnapshot {
  msgId: string | null
  content: string
  reasoning: string
}

export interface CompanionStreamStore {
  getSnapshot: () => CompanionStreamSnapshot
  subscribe: (listener: () => void) => () => void
  set: (next: CompanionStreamSnapshot) => void
  reset: () => void
}

const EMPTY_STREAM: CompanionStreamSnapshot = { msgId: null, content: '', reasoning: '' }

/** External store isolating 60fps streaming token deltas from `<App>` and sibling message bubbles. */
export function createCompanionStreamStore(): CompanionStreamStore {
  let state: CompanionStreamSnapshot = EMPTY_STREAM
  const listeners = new Set<() => void>()
  const emit = () => { for (const fn of listeners) fn() }
  return {
    getSnapshot: () => state,
    subscribe: (fn) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    set: (next) => { state = next; emit() },
    reset: () => { if (state !== EMPTY_STREAM) { state = EMPTY_STREAM; emit() } },
  }
}
