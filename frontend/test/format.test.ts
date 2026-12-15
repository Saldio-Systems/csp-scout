import { describe, expect, it } from 'vitest'
import { ago, dateTime, delta, num, pct, short } from '~/utils/format'

describe('format', () => {
  it('shows a dash for missing values', () => {
    expect(num(null)).toBe('–')
    expect(short(undefined)).toBe('–')
    expect(dateTime(null)).toBe('–')
    expect(ago('')).toBe('–')
  })

  it('formats numbers, compact from 10 000', () => {
    expect(num(1234)).toBe('1,234')
    expect(short(9999)).toBe('9,999')
    expect(short(12_345)).toBe('12.3K')
  })

  it('computes percentages with one decimal below 10 %', () => {
    expect(pct(1, 0)).toBe('–')
    expect(pct(1, 20)).toBe('5.0 %')
    expect(pct(1, 2)).toBe('50 %')
  })

  it('describes the change against the previous period', () => {
    expect(delta(0, 0)).toEqual({ text: '±0', dir: 0 })
    expect(delta(5, 0)).toEqual({ text: 'new', dir: 1 })
    expect(delta(150, 100)).toEqual({ text: '+50 %', dir: 1 })
    expect(delta(95, 100)).toEqual({ text: '-5.0 %', dir: -1 })
  })

  it('tells relative time', () => {
    const before = (s: number) => new Date(Date.now() - s * 1000).toISOString()
    expect(ago(before(10))).toBe('just now')
    expect(ago(before(5 * 60))).toBe('5 minutes ago')
    expect(ago(before(3 * 3600))).toBe('3 hours ago')
    expect(ago(before(2 * 86400))).toBe('2 days ago')
  })
})
