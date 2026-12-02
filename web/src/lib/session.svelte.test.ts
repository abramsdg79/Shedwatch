import { afterEach, describe, expect, it, vi } from 'vitest'
import { api } from './api'
import { canView, loadSession, session } from './session.svelte'

afterEach(() => vi.unstubAllGlobals())

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })

describe('canView', () => {
  const base = { setup_needed: false, locked: false, role: null } as const
  it('is false until the status is known', () => expect(canView(null)).toBe(false))
  it('is true when not locked', () => expect(canView({ ...base })).toBe(true))
  it('is false when locked and logged out', () => expect(canView({ ...base, locked: true })).toBe(false))
  it('is true when locked and logged in', () => expect(canView({ ...base, locked: true, role: 'user' })).toBe(true))
})

describe('loadSession', () => {
  it('stores the server status', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json(200, { setup_needed: false, locked: true, role: null })))
    await loadSession()
    expect(session.status?.locked).toBe(true)
    expect(session.error).toBeNull()
  })
  it('re-reads /api/auth after a 401 from a data call', async () => {
    const f = vi.fn(async (url: string) =>
      url === '/api/auth' ? json(200, { setup_needed: false, locked: true, role: null }) : json(401, { error: 'log in first' }),
    )
    vi.stubGlobal('fetch', f)
    await expect(api.latest()).rejects.toThrow()
    await vi.waitFor(() => expect(f.mock.calls.some((c) => c[0] === '/api/auth')).toBe(true))
  })
})
