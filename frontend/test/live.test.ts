import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'

class FakeSource {
  static all: FakeSource[] = []
  listeners: Record<string, (e: { data: string }) => void> = {}
  onopen?: () => void
  onerror?: () => void
  closed = false
  constructor(public url: string) { FakeSource.all.push(this) }
  addEventListener(type: string, h: (e: { data: string }) => void) { this.listeners[type] = h }
  close() { this.closed = true }
  send(type: string, data: unknown) { this.listeners[type]!({ data: JSON.stringify(data) }) }
}

describe('live stream', () => {
  beforeEach(() => {
    FakeSource.all = []
    vi.stubGlobal('EventSource', FakeSource)
  })
  afterEach(() => {
    closeLive()
    vi.unstubAllGlobals()
  })

  it('opens one stream per project and reconnects on a switch', () => {
    openLive(1)
    openLive(1)
    expect(FakeSource.all.map((s) => s.url)).toEqual(['/api/stream?project=1'])
    openLive(2)
    expect(FakeSource.all).toHaveLength(2)
    expect(FakeSource.all[0]!.closed).toBe(true)
  })

  it('tracks connection state and reports per minute', () => {
    openLive(1)
    const s = FakeSource.all[0]!
    const status = useLiveStatus()
    s.onopen!()
    expect(status.value.connected).toBe(true)
    s.send('batch', { reports: 3 })
    s.send('batch', { reports: 4 })
    expect(status.value.perMinute).toBe(7)
    expect(status.value.lastAt).toBeGreaterThan(0)
    s.onerror!()
    expect(status.value.connected).toBe(false)
    closeLive()
    expect(status.value).toEqual({ connected: false, perMinute: 0, lastAt: 0 })
  })

  it('calls subscribers until their scope ends', () => {
    const got: unknown[] = []
    const scope = effectScope()
    scope.run(() => {
      onLive('issue.new', (d) => got.push(d))
      onLive('batch', (d) => got.push(d))
    })
    openLive(1)
    const s = FakeSource.all[0]!
    s.send('issue.new', { id: 5 })
    s.send('batch', { reports: 1 })
    scope.stop()
    s.send('issue.new', { id: 6 })
    expect(got).toEqual([{ id: 5 }, { reports: 1 }])
  })
})
