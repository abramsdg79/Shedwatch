import type { ConfigResponse, SettingsSection } from './types'

/** An error reply. `body` is its JSON, or null if it had none. */
export class ApiError extends Error {
  readonly status: number
  readonly body: unknown

  constructor(message: string, status: number, body: unknown) {
    super(message)
    this.status = status
    this.body = body
  }
}

/** Calls for the Settings tab. Writes carry JSON (or a file as it is) and
 *  X-Shedwatch, which the server requires (it blocks cross-site requests that
 *  way). */
export async function call<T>(method: string, url: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const write = method !== 'GET'
  const file = body instanceof Blob
  const res = await fetch(url, {
    method,
    credentials: 'same-origin',
    headers: write
      ? { 'Content-Type': file ? 'application/octet-stream' : 'application/json', 'X-Shedwatch': '1' }
      : undefined,
    body: write ? (file ? body : JSON.stringify(body ?? {})) : undefined,
    signal,
  })
  const data = await res.json().catch(() => null)
  if (!res.ok) throw new ApiError((data as { error?: string } | null)?.error ?? `HTTP ${res.status}`, res.status, data)
  return data as T
}

export type Role = 'admin' | 'user'

export interface AuthStatus {
  setup_needed: boolean
  /** A User password exists, so viewing needs a login. */
  locked: boolean
  role: Role | null
}

export const settingsApi = {
  status: () => call<AuthStatus>('GET', '/api/auth'),
  setup: (password: string, code: string) => call<{ ok: true }>('POST', '/api/auth/setup', { password, code }),
  login: (password: string) => call<{ ok: true }>('POST', '/api/auth/login', { password }),
  logout: () => call<{ ok: true }>('POST', '/api/auth/logout'),
  setUserPassword: (password: string) => call<{ ok: true }>('PUT', '/api/auth/user-password', { password }),
  removeUserPassword: () => call<{ ok: true }>('DELETE', '/api/auth/user-password'),
  logoutUsers: () => call<{ ok: true }>('DELETE', '/api/auth/user-sessions'),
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
