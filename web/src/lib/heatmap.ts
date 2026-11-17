import type { EnergyDay } from './types'

export const STEPS = [18, 38, 58, 78, 100]

/** Median per hour across days, ignoring nulls; null when no day has a value. */
export function typicalRow(days: EnergyDay[]): (number | null)[] {
  return Array.from({ length: 24 }, (_, h) => {
    const v = days.map((d) => d.load_hourly?.[h]).filter((x): x is number => x != null).sort((a, b) => a - b)
    if (!v.length) return null
    const m = v.length >> 1
    return v.length % 2 ? v[m] : (v[m - 1] + v[m]) / 2
  })
}

/** Step index 0..4 on the sequential scale. */
export function step(w: number, maxW: number): number {
  if (maxW <= 0) return 0
  return Math.min(STEPS.length - 1, Math.max(0, Math.floor((w / maxW) * STEPS.length)))
}

/** 5-step sequential scale from the --load token, light to dark. */
export function colour(w: number, maxW: number): string {
  return `color-mix(in srgb, var(--load) ${STEPS[step(w, maxW)]}%, transparent)`
}
