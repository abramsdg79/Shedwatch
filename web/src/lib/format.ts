export function power(w: number): string {
  const a = Math.abs(w)
  return a < 1000 ? `${Math.round(a)} W` : `${(a / 1000).toFixed(2)} kW`
}

/** Battery power for the legend; positive W is discharging. */
export function batteryPower(w: number): string {
  if (Math.abs(w) < 20) return 'idle'
  return `${power(w)} ${w > 0 ? 'discharging' : 'charging'}`
}

export function kwh(x: number): string {
  return `${x.toFixed(1)} kWh`
}

export function ago(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  if (s < 60) return `${s}s ago`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ago`
  const h = Math.floor(m / 60)
  if (h < 24) return `${h}h ago`
  return `${Math.floor(h / 24)}d ago`
}

/** Tick labels for a power axis: W below 1 kW, kW (up to 2 decimals) above. */
export function axisPower(splits: number[]): string[] {
  return splits.map((v) => {
    if (v === 0) return '0'
    const sign = v < 0 ? '−' : ''
    const a = Math.abs(v)
    return a < 1000 ? `${sign}${Math.round(a)} W` : `${sign}${+(a / 1000).toFixed(2)} kW`
  })
}

