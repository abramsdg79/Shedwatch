import { afterEach, describe, expect, it, vi } from 'vitest'
import { settingsApi, waitForRestart } from './settingsApi'

afterEach(() => vi.unstubAllGlobals())

function stubFetch(status: number, body: unknown) {
  const f = vi.fn(async () => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } }))
  vi.stubGlobal('fetch', f)
  return f
}

describe('settingsApi', () => {
  it('sends writes as same-site JSON with the X-Shedwatch header', async () => {
    const f = stubFetch(200, { restarting: true })
    await settingsApi.save('system', { name: 'Home' })
    const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('/api/config/system')
    expect(init.method).toBe('PUT')
    expect(init.credentials).toBe('same-origin')
    expect(new Headers(init.headers).get('X-Shedwatch')).toBe('1')
    expect(new Headers(init.headers).get('Content-Type')).toBe('application/json')
    expect(init.body).toBe('{"name":"Home"}')
  })
  it('throws the server message', async () => {
    stubFetch(400, { error: 'system battery 1 kwh must be > 0' })
    await expect(settingsApi.save('system', {})).rejects.toThrow('system battery 1 kwh must be > 0')
  })
  it('sends the setup code with the new password', async () => {
    const f = stubFetch(200, { ok: true })
    await settingsApi.setup('longenough', '7F3A-91C2')
    expect((f.mock.calls[0] as unknown as [string, RequestInit])[1].body).toBe('{"password":"longenough","code":"7F3A-91C2"}')
  })
  it('sets the User password with PUT and the guard headers', async () => {
    const f = stubFetch(200, { ok: true })
    await settingsApi.setUserPassword('longenough')
    const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('/api/auth/user-password')
    expect(init.method).toBe('PUT')
    expect(init.body).toBe('{"password":"longenough"}')
    expect(new Headers(init.headers).get('X-Shedwatch')).toBe('1')
  })
  it('logs out Users with DELETE', async () => {
    const f = stubFetch(200, { ok: true })
    await settingsApi.logoutUsers()
    const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('/api/auth/user-sessions')
    expect(init.method).toBe('DELETE')
  })
  it('resets a section with DELETE', async () => {
    const f = stubFetch(200, { restarting: true })
    expect(await settingsApi.reset('alerts')).toEqual({ restarting: true })
    expect((f.mock.calls[0] as unknown as [string, RequestInit])[1].method).toBe('DELETE')
  })
})

describe('waitForRestart', () => {
  it('waits until a new process answers', async () => {
    const answers = [{ started_ms: 1 }, null, { started_ms: 1 }, { started_ms: 2 }]
    const f = vi.fn(async () => {
      const a = answers.shift()
      if (!a) throw new TypeError('connection refused')
      return new Response(JSON.stringify(a), { status: 200 })
    })
    vi.stubGlobal('fetch', f)
    expect(await waitForRestart(1, async () => {})).toBe(true)
    expect(f).toHaveBeenCalledTimes(4)
  })
  it('gives up after a minute', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ started_ms: 1 }), { status: 200 })))
    expect(await waitForRestart(1, async () => {})).toBe(false)
  })
})
