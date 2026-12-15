import { describe, expect, it } from 'vitest'
import { has, locale, t } from '~/utils/i18n'

describe('i18n', () => {
  it('falls back to English for a non-German browser', () => {
    expect(locale).toBe('en')
  })

  it('looks up dotted keys and fills params', () => {
    expect(t('common.save')).toBe('Save')
    expect(t('timeseries.chartLabel', { title: 'X' })).toBe('X: stacked bars per time interval')
  })

  it('keeps unknown params and shows a missing key as itself', () => {
    expect(t('timeseries.chartLabel')).toBe('{title}: stacked bars per time interval')
    expect(t('no.such.key')).toBe('no.such.key')
  })

  it('has() is true only for messages, not for groups', () => {
    expect(has('common.save')).toBe(true)
    expect(has('common')).toBe(false)
    expect(has('nope')).toBe(false)
  })
})
