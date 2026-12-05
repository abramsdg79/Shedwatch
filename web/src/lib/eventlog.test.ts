import { describe, expect, it } from 'vitest'
import { clock, eventDetail, eventStyle, eventText, groupByDay } from './eventlog'
import type { Event, EventKind } from './types'

const ev = (kind: EventKind, ts_ms: number, message = ''): Event => ({ id: ts_ms, ts_ms, kind, message, data: null })

describe('eventStyle', () => {
  it('colours by kind', () => {
    expect(eventStyle('grid_lost')).toEqual({ icon: 'grid', tone: 'bad' })
    expect(eventStyle('grid_restored')).toEqual({ icon: 'grid', tone: 'good' })
    expect(eventStyle('soc_below')).toEqual({ icon: 'battery', tone: 'warn' })
    expect(eventStyle('soc_above')).toEqual({ icon: 'battery', tone: 'good' })
    expect(eventStyle('fault_set')).toEqual({ icon: 'fault', tone: 'bad' })
    expect(eventStyle('fault_cleared')).toEqual({ icon: 'fault', tone: 'good' })
    expect(eventStyle('comms_lost')).toEqual({ icon: 'comms', tone: 'warn' })
    expect(eventStyle('comms_restored')).toEqual({ icon: 'comms', tone: 'good' })
    expect(eventStyle('runtime_low')).toEqual({ icon: 'battery', tone: 'bad' })
    expect(eventStyle('backup_short')).toEqual({ icon: 'battery', tone: 'warn' })
    expect(eventStyle('daily_summary').icon).toBe('summary')
    expect(eventStyle('daily_summary').tone).toBe('good')
    expect(eventStyle('meter_low')).toEqual({ icon: 'meter', tone: 'warn' })
    expect(eventStyle('meter_reminder')).toEqual({ icon: 'meter', tone: 'warn' })
    expect(eventStyle('meter_below_floor')).toEqual({ icon: 'meter', tone: 'bad' })
    expect(eventStyle('meter_ok')).toEqual({ icon: 'meter', tone: 'good' })
  })
})

describe('eventText', () => {
  it('drops the leading emoji the backend adds for Discord', () => {
    expect(eventText('⚡ Grid lost')).toBe('Grid lost')
    expect(eventText('✅ Grid restored after 2h 28m')).toBe('Grid restored after 2h 28m')
    expect(eventText('⚠️ Inverter fault: F17')).toBe('Inverter fault: F17')
    expect(eventText('🔋 Battery at 50% (below 50%)')).toBe('Battery at 50% (below 50%)')
    expect(eventText('📡 Lost contact with inverter')).toBe('Lost contact with inverter')
  })
  it('leaves plain text alone', () => expect(eventText('Grid lost')).toBe('Grid lost'))
})

describe('groupByDay', () => {
  const now = new Date(2026, 10, 13, 18, 0).getTime()
  const at = (d: number, h: number, m = 0) => new Date(2026, 10, d, h, m).getTime()
  it('groups newest first under day labels', () => {
    const groups = groupByDay(
      [ev('grid_lost', at(11, 9)), ev('grid_lost', at(13, 14, 2)), ev('grid_restored', at(13, 16, 30)), ev('soc_below', at(12, 20))],
      now,
    )
    expect(groups.map((g) => g.label)).toEqual(['Today', 'Yesterday', new Date(at(11, 9)).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' })])
    expect(groups[0].items.map((e) => e.ts_ms)).toEqual([at(13, 16, 30), at(13, 14, 2)])
    expect(groups[1].items).toHaveLength(1)
  })
  it('keeps the order of same-time events stable, newest id first', () => {
    const a = { ...ev('grid_lost', at(13, 10)), id: 1 }
    const b = { ...ev('soc_below', at(13, 10)), id: 2 }
    expect(groupByDay([a, b], now)[0].items.map((e) => e.id)).toEqual([2, 1])
  })
  it('empty input', () => expect(groupByDay([], now)).toEqual([]))
})

describe('clock', () => {
  it('24 h hours and minutes', () => expect(clock(new Date(2026, 10, 13, 7, 5).getTime())).toBe('07:05'))
})

describe('eventDetail', () => {
  it('returns data.text when it is a non-empty string', () => {
    const e = ev('daily_summary', 1)
    expect(eventDetail({ ...e, data: { text: 'Solar 10 kWh\nHome 8 kWh' } })).toBe('Solar 10 kWh\nHome 8 kWh')
    expect(eventDetail({ ...e, data: { text: '' } })).toBeNull()
    expect(eventDetail({ ...e, data: { text: 5 } })).toBeNull()
    expect(eventDetail({ ...e, data: { soc: 20 } })).toBeNull()
    expect(eventDetail({ ...e, data: null })).toBeNull()
    expect(eventDetail({ ...e, data: 'text' })).toBeNull()
  })
})
