export function power(w: number): string {
  const a = Math.abs(w)
  return a < 1000 ? `${Math.round(a)} W` : `${(a / 1000).toFixed(2)} kW`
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
