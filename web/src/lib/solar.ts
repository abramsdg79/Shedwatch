import { median } from './analysis'
import type { EnergyDay } from './types'

/** A day whose PV2/PV1 ratio is off its median over the range. */
export interface StringFlag {
  start: number
  ratio: number
  median: number
  /** ratio against the median, in percent (negative: PV2 lower than usual) */
  offPct: number
}

/** PV1 below this (kWh) makes the ratio too noisy to use. */
const MIN_PV1_KWH = 0.5
/** Flag a day when its ratio is more than this share off the median. */
const OFF_SHARE = 0.2
/** Days needed before anything is flagged. */
const MIN_DAYS = 3

/**
 * Days whose PV2/PV1 ratio is more than 20% off its own median over the range.
 * The strings may differ in size or orientation, so only deviation from the
 * norm is flagged, never the raw difference.
 */
export function stringFlags(days: EnergyDay[]): StringFlag[] {
  const usable = days
    .filter((d) => d.pv1_kwh >= MIN_PV1_KWH)
    .map((d) => ({ start: d.start, ratio: d.pv2_kwh / d.pv1_kwh }))
  if (usable.length < MIN_DAYS) return []
  const m = median(usable.map((d) => d.ratio))
  if (!m) return []
  return usable
    .map((d) => ({ ...d, median: m, offPct: (d.ratio / m - 1) * 100 }))
    .filter((d) => Math.abs(d.offPct) > OFF_SHARE * 100)
}
