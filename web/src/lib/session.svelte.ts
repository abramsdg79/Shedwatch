import { coalesce } from './coalesce'
import { settingsApi, type AuthStatus } from './settingsApi'

/** Who the server says we are. `status` is null until the first answer. */
export const session = $state<{ status: AuthStatus | null; error: string | null }>({
  status: null,
  error: null,
})

export const loadSession = coalesce(async () => {
  try {
    session.status = await settingsApi.status()
    session.error = null
  } catch (err) {
    session.error = err instanceof Error ? err.message : String(err)
  }
})

/** A data call came back 401: find out whether the session ended. */
export function unauthorized(): void {
  void loadSession()
}

export function canView(s: AuthStatus | null): boolean {
  return s !== null && (!s.locked || s.role !== null)
}
