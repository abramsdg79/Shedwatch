import type { Event, EventKind } from './types'

export type Tone = 'bad' | 'good' | 'warn'
export type Icon = 'grid' | 'battery' | 'fault' | 'comms' | 'summary' | 'meter'

const STYLE: Record<EventKind, { icon: Icon; tone: Tone }> = {
  grid_lost: { icon: 'grid', tone: 'bad' },
  grid_restored: { icon: 'grid', tone: 'good' },
  soc_below: { icon: 'battery', tone: 'warn' },
  soc_above: { icon: 'battery', tone: 'good' },
  fault_set: { icon: 'fault', tone: 'bad' },
  fault_cleared: { icon: 'fault', tone: 'good' },
  comms_lost: { icon: 'comms', tone: 'warn' },
  comms_restored: { icon: 'comms', tone: 'good' },
  runtime_low: { icon: 'battery', tone: 'bad' },
  backup_short: { icon: 'battery', tone: 'warn' },
  daily_summary: { icon: 'summary', tone: 'good' },
  meter_low: { icon: 'meter', tone: 'warn' },
  meter_reminder: { icon: 'meter', tone: 'warn' },
  meter_below_floor: { icon: 'meter', tone: 'bad' },
  meter_ok: { icon: 'meter', tone: 'good' },
}

export function eventStyle(kind: EventKind): { icon: Icon; tone: Tone } {
  return STYLE[kind]
}

/** Event messages start with an emoji for Discord; the log draws its own icon. */
export function eventText(message: string): string {
  return message.replace(/^\p{Extended_Pictographic}️?\s*/u, '')
}

const pad = (n: number) => String(n).padStart(2, '0')

export function clock(ms: number): string {
  const d = new Date(ms)
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`
}

function dayStart(ms: number): number {
  const d = new Date(ms)
  d.setHours(0, 0, 0, 0)
  return d.getTime()
}

function dayLabel(start: number, now: number): string {
  const today = dayStart(now)
  if (start === today) return 'Today'
  // Not today - 86.4M ms: that is wrong across a DST change.
  if (start === dayStart(today - 1)) return 'Yesterday'
  return new Date(start).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' })
}

export interface DayGroup {
  key: number
  label: string
  items: Event[]
}

/** Events newest first, grouped by local day. */
export function groupByDay(events: Event[], now: number): DayGroup[] {
  const sorted = [...events].sort((a, b) => b.ts_ms - a.ts_ms || (b.id ?? 0) - (a.id ?? 0))
  const groups: DayGroup[] = []
  for (const e of sorted) {
    const key = dayStart(e.ts_ms)
    let g = groups.at(-1)
    if (!g || g.key !== key) groups.push((g = { key, label: dayLabel(key, now), items: [] }))
    g.items.push(e)
  }
  return groups
}

/** The event's detail text (`data.text`), if it has one. */
export function eventDetail(e: Event): string | null {
  const d = e.data
  if (typeof d !== 'object' || d === null) return null
  const text = (d as { text?: unknown }).text
  return typeof text === 'string' && text.trim() ? text : null
}
