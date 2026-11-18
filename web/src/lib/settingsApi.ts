import type { ConfigResponse, SettingsSection } from './types'

/** Calls for the Settings tab. Writes carry JSON and X-Shedwatch, which the
 *  server requires (it blocks cross-site requests that way). */
async function call<T>(method: string, url: string, body?: unknown): Promise<T> {
  const write = method !== 'GET'
  const res = await fetch(url, {
    method,
    credentials: 'same-origin',
    headers: write ? { 'Content-Type': 'application/json', 'X-Shedwatch': '1' } : undefined,
    body: write ? JSON.stringify(body ?? {}) : undefined,
  })
  const data = await res.json().catch(() => null)
  if (!res.ok) throw new Error((data as { error?: string } | null)?.error ?? `HTTP ${res.status}`)
  return data as T
}

export interface AuthStatus {
  setup_needed: boolean
  logged_in: boolean
}

export const settingsApi = {
  status: () => call<AuthStatus>('GET', '/api/auth'),
  setup: (password: string, code: string) => call<{ ok: true }>('POST', '/api/auth/setup', { password, code }),
  login: (password: string) => call<{ ok: true }>('POST', '/api/auth/login', { password }),
  logout: () => call<{ ok: true }>('POST', '/api/auth/logout'),
  config: () => call<ConfigResponse>('GET', '/api/config'),
  save: (section: SettingsSection, value: unknown) => call<{ restarting: boolean }>('PUT', `/api/config/${section}`, value),
  reset: (section: SettingsSection) => call<{ restarting: boolean }>('DELETE', `/api/config/${section}`),
  testDiscord: (webhookUrl: string | null) =>
    call<{ ok: true }>('POST', '/api/config/discord/test', webhookUrl ? { webhook_url: webhookUrl } : {}),
}

/** After a save, waits for a new monitor process (a different `started_ms`
 *  from /api/info) to answer; false after about a minute. */
export async function waitForRestart(
  previousStartedMs: number,
  sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms)),
): Promise<boolean> {
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch('/api/info', { cache: 'no-store' })
      if (r.ok) {
        const info = (await r.json()) as { started_ms?: number }
        if (info.started_ms !== undefined && info.started_ms !== previousStartedMs) return true
      }
    } catch {
      // the monitor is restarting
    }
    await sleep(1000)
  }
  return false
}
